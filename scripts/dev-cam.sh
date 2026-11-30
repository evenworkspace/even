#!/usr/bin/env bash
# Run "Even Dev" with a stable signed identity so native OS permissions
# (camera, microphone) work in the dev build.
#
# Why this exists: `npm run tauri:dev` runs the app as a bare, ad-hoc /
# linker-signed binary with a random code-signing identifier and no
# entitlements. macOS TCC cannot attribute a camera/mic grant to such a binary,
# so getUserMedia (Google Meet, Zoom web, the WebRTC samples) hangs and never
# prompts. Packaged production builds are fine because the bundler applies the
# entitlements + a stable identifier at codesign time.
#
# This script builds the dev-configured binary, signs it with the stable
# identifier io.tryeven.app.dev plus the camera/mic entitlements, then runs it
# directly (the signature survives because we do not go back through cargo).
# It loads the built frontend from dist/, so there is no vite HMR here; use
# `npm run tauri:dev` for fast iteration and this script when you need to test
# camera, microphone, or other TCC-gated features.
set -euo pipefail
cd "$(dirname "$0")/.."

BIN="src-tauri/target/debug/app"
ENTS="src-tauri/Even.entitlements"
CONF="src-tauri/tauri.dev.conf.json"

echo "[dev-cam] building dev binary (no bundle)..."
npx tauri build --debug --no-bundle --config "$CONF"

echo "[dev-cam] signing $BIN with io.tryeven.app.dev + camera/mic entitlements..."
codesign --force --sign - --entitlements "$ENTS" --identifier io.tryeven.app.dev "$BIN"
codesign -dvvv "$BIN" 2>&1 | grep -E "Identifier|Signature=" || true

echo "[dev-cam] launching signed Even Dev..."
exec "$BIN"
