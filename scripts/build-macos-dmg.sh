#!/usr/bin/env bash
set -euo pipefail

# Build macOS .dmg installer for LocalConnect (Apple Silicon M-Series + Intel Universal or native arch)
# Must be executed on macOS with Xcode Command Line Tools, Rust, and Node.js installed.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT_DIR"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Error: macOS .dmg packaging requires a macOS host (or run GitHub Actions workflow '.github/workflows/release.yml')." >&2
  exit 1
fi

ARCH_MODE="${1:-universal}" # universal | arm64 | x64

echo "==> Installing frontend dependencies & building UI..."
npm install
npm run build

case "$ARCH_MODE" in
  arm64)
    rustup target add aarch64-apple-darwin
    npx tauri build --target aarch64-apple-darwin --bundles dmg
    ;;
  x64)
    rustup target add x86_64-apple-darwin
    npx tauri build --target x86_64-apple-darwin --bundles dmg
    ;;
  universal)
    rustup target add aarch64-apple-darwin x86_64-apple-darwin
    npx tauri build --target universal-apple-darwin --bundles dmg
    ;;
  *)
    echo "Usage: $0 [universal|arm64|x64]" >&2
    exit 1
    ;;
esac

echo "==> Build complete! Generated .dmg files:"
find target -name "*.dmg" -print
