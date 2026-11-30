#!/usr/bin/env bash
# Run "Even Dev" with a STABLE code signature, keeping vite HMR.
#
# Why this exists: `tauri dev` runs the binary as the linker left it — ad-hoc
# signed, with a fresh cdhash on every rebuild. A keychain ACL for an ad-hoc
# binary is pinned to that cdhash, so "Always Allow" is void the moment anything
# is recompiled and the login-password prompt returns on the next restart.
# Signing with a real certificate makes the designated requirement identity
# based (identifier + leaf cert) rather than hash based, so a single
# "Always Allow" survives every future rebuild.
#
# It cannot be done inside `tauri dev`: cargo re-links, the linker re-signs, and
# tauri launches immediately with no hook in between. So this does what
# `tauri dev` does, with a signing step wedged between build and launch:
#   vite (HMR)  ->  tauri build --debug  ->  codesign  ->  run the binary
#
# The frontend is served from the vite dev server (frontendDist set to its URL),
# so hot reload behaves exactly as with `npm run tauri:dev`.
#
# Identity: $EVEN_DEV_IDENTITY, else the first "Apple Development" identity in
# the keychain. With none available it falls back to ad-hoc and says so.
set -euo pipefail
cd "$(dirname "$0")/.."

BIN="src-tauri/target/debug/app"
ENTS="src-tauri/Even.entitlements"
IDENT="io.tryeven.app.dev"
VITE_URL="http://localhost:1420"
CONF="$(mktemp -t even-dev-conf).json"

identity() {
  if [ -n "${EVEN_DEV_IDENTITY:-}" ]; then
    printf '%s' "$EVEN_DEV_IDENTITY"
    return
  fi
  security find-identity -v -p codesigning 2>/dev/null \
    | awk -F'"' '/Apple Development/ {print $2; exit}'
}

cleanup() {
  rm -f "$CONF"
  [ -n "${VITE_PID:-}" ] && kill "$VITE_PID" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

# 1. vite, for HMR. Reuse an already-running server if the port is taken.
if lsof -tiTCP:1420 -sTCP:LISTEN >/dev/null 2>&1; then
  echo "[dev] vite already listening on $VITE_URL"
else
  echo "[dev] starting vite..."
  npm run dev >/tmp/even-vite.log 2>&1 &
  VITE_PID=$!
  for _ in $(seq 1 60); do
    lsof -tiTCP:1420 -sTCP:LISTEN >/dev/null 2>&1 && break
    sleep 0.5
  done
fi

# 2. Dev config + frontend served from vite, so the built binary hot-reloads.
python3 - "$CONF" "$VITE_URL" <<'PY'
import json, sys
conf, url = sys.argv[1], sys.argv[2]
dev = json.load(open("src-tauri/tauri.dev.conf.json"))
dev.setdefault("build", {})["frontendDist"] = url
# beforeBuildCommand would rebuild dist/ for nothing; vite is already serving.
dev["build"]["beforeBuildCommand"] = ""
json.dump(dev, open(conf, "w"))
PY

echo "[dev] building..."
npx tauri build --debug --no-bundle --config "$CONF"

# 3. Sign it. This is the step `tauri dev` leaves no room for.
ID="$(identity)"
if [ -n "$ID" ]; then
  echo "[dev] signing as: $ID"
  codesign --force --sign "$ID" --entitlements "$ENTS" --identifier "$IDENT" "$BIN"
else
  echo "[dev] NO signing identity found; falling back to ad-hoc." >&2
  echo "[dev] keychain prompts will keep returning on every rebuild." >&2
  codesign --force --sign - --entitlements "$ENTS" --identifier "$IDENT" "$BIN"
fi
codesign -dv "$BIN" 2>&1 | grep -E "Identifier|Signature" || true

echo "[dev] launching Even Dev..."
exec "$BIN"
