#!/bin/bash
# Install a locally built Even (src-tauri/target/release/bundle/macos/Even.app)
# as your real /Applications/Even.app, keeping the current one as a backup.
#
# Run it from macOS Terminal, NOT from inside Even: it quits Even first.
#
# Build it signed with the release Developer ID so macOS keeps every
# permission you already granted (screen recording, keychain, camera):
#   npx tauri build --bundles app --config '{"version":"0.0.36-local.N",
#     "bundle":{"createUpdaterArtifacts":false,"macOS":{"signingIdentity":
#     "Developer ID Application: Anza Cloud Limited (UR67R8ZD7S)"}}}'
# The script refuses an unsigned or ad-hoc build for that reason.
#
#   scripts/install-local-build.sh            install the local build
#   scripts/install-local-build.sh --restore  put the backed-up Even back
#   scripts/install-local-build.sh --release [vX]  install a published release
#                                             (default: the latest), checksum
#                                             and notarization checked
set -euo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"
NEW="$HERE/src-tauri/target/release/bundle/macos/Even.app"
APP="/Applications/Even.app"
BACKUP_DIR="$HOME/Even-backups"

quit_even() {
  osascript -e 'tell application id "io.tryeven.app" to quit' >/dev/null 2>&1 || true
  for _ in $(seq 1 30); do
    pgrep -f "$APP/Contents/MacOS/app" >/dev/null || return 0
    sleep 1
  done
  echo "Even did not quit within 30s; quit it yourself and run this again." >&2
  exit 1
}

if [ "${1:-}" = "--restore" ]; then
  last="$(ls -1dt "$BACKUP_DIR"/Even-*.app 2>/dev/null | head -1 || true)"
  [ -n "$last" ] || { echo "No backup in $BACKUP_DIR" >&2; exit 1; }
  quit_even
  rm -rf "$APP"
  ditto "$last" "$APP"
  echo "Restored $(basename "$last")."
  open "$APP"
  exit 0
fi

if [ "${1:-}" = "--release" ]; then
  # Install a published release (default: the latest). Needed when a local
  # build like 0.0.36-local.8 sorts above the release (0.0.36-beta), so the
  # updater thinks you are already current.
  tag="${2:-$(curl -fsSL https://updates.even.dev/latest.json | /usr/bin/python3 -c 'import json,sys;print("v"+json.load(sys.stdin)["version"])')}"
  base="https://github.com/leox255/even-releases/releases/download/$tag"
  work="$(mktemp -d)"
  trap 'hdiutil detach "$work/mnt" -quiet 2>/dev/null || true; rm -rf "$work"' EXIT
  dmg="Even_${tag#v}_universal.dmg"
  echo "Downloading $dmg ..."
  curl -fL --progress-bar "$base/$dmg" -o "$work/$dmg"
  curl -fsSL "$base/SHA256SUMS" -o "$work/SHA256SUMS"
  want="$(awk -v f="$dmg" '{n=$2; sub(/^\*/,"",n)} n==f {print $1}' "$work/SHA256SUMS")"
  got="$(shasum -a 256 "$work/$dmg" | awk '{print $1}')"
  [ -n "$want" ] && [ "$want" = "$got" ] || { echo "Checksum mismatch for $dmg; not installing." >&2; exit 1; }
  echo "Checksum OK."
  hdiutil attach "$work/$dmg" -nobrowse -readonly -mountpoint "$work/mnt" -quiet
  NEW="$work/mnt/Even.app"
  spctl -a -t exec "$NEW" >/dev/null 2>&1 || { echo "Gatekeeper rejects the downloaded app; not installing." >&2; exit 1; }
fi

[ -d "$NEW" ] || { echo "No local build at $NEW. Build it first." >&2; exit 1; }
ver_new="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$NEW/Contents/Info.plist")"
# Read codesign's output first: `codesign | grep -q` under pipefail fails
# whenever grep stops early (codesign then dies writing to a closed pipe).
sig="$(codesign -dvv "$NEW" 2>&1 || true)"
if [[ "$sig" != *"TeamIdentifier=UR67R8ZD7S"* ]]; then
  echo "This build is not signed with the Anza Cloud Developer ID (UR67R8ZD7S)." >&2
  echo "Installing it would make macOS ask for every permission again. Rebuild signed (see the top of this script)." >&2
  exit 1
fi

# Even Dev from this worktree shares the phone pairing and Telegram in its
# sandbox; stop it so only one Even answers.
pkill -f "$HERE/src-tauri/target/debug/app" 2>/dev/null || true

quit_even
mkdir -p "$BACKUP_DIR"
if [ -d "$APP" ]; then
  ver_old="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$APP/Contents/Info.plist" 2>/dev/null || echo old)"
  dest="$BACKUP_DIR/Even-$ver_old-$(date +%Y%m%d-%H%M%S).app"
  mv "$APP" "$dest"
  echo "Backed up $ver_old to $dest"
fi
ditto "$NEW" "$APP"
echo "Installed Even $ver_new. Opening it."
open "$APP"
