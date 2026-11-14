#!/usr/bin/env bash
# Local build helper for muser.
# Usage: ./build.sh [debug|release]

set -euo pipefail
cd "$(dirname "$0")"

MODE="${1:-release}"
case "$MODE" in
  debug|release) ;;
  *) echo "[ERROR] mode must be 'debug' or 'release'"; exit 1 ;;
esac

if ! command -v cargo >/dev/null 2>&1; then
  echo "[ERROR] cargo not found. Install Rust from https://rustup.rs"
  exit 1
fi

echo "Building muser ($MODE)..."
if [ "$MODE" = "debug" ]; then
  cargo build
else
  cargo build --release
fi

echo
if [ "$MODE" = "release" ]; then
  echo "Build complete: target/release/muser.exe"
else
  echo "Build complete: target/debug/muser.exe"
fi
