#!/bin/bash
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
if [[ "$(uname -s)" != Darwin ]]; then echo 'Run this builder on your Mac.' >&2; exit 1; fi
if ! xcrun --find clang >/dev/null 2>&1; then
  echo 'Builder prerequisite: install Apple Command Line Tools with xcode-select --install.' >&2
  exit 1
fi
export PATH="$HOME/.cargo/bin:$PATH"
for tool in cargo rustup python3; do
  command -v "$tool" >/dev/null || { echo "Builder prerequisite missing: $tool" >&2; exit 1; }
done
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo test --locked --bin ultimate-antigravity-patcher --test socket_tests
cargo test --locked --bin ultimate-antigravity-patcher --test cli
python3 tests/verify_macos_bundle.py
python3 tests/verify_wrappers.py
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  case "$target" in
    aarch64-*) export MACOSX_DEPLOYMENT_TARGET=11.0 ;;
    *) export MACOSX_DEPLOYMENT_TARGET=10.12 ;;
  esac
  cargo build --release --locked --target "$target"
  case "$target" in aarch64-*) arch=arm64 ;; *) arch=x86_64 ;; esac
  lipo -verify_arch "$arch" "target/$target/release/ultimate-antigravity-patcher"
  codesign --force --sign - "target/$target/release/ultimate-antigravity-patcher"
  codesign --verify --strict "target/$target/release/ultimate-antigravity-patcher"
done
mkdir -p dist/macos-ready
python3 scripts/bundle_macos_launcher.py \
  --arm64 target/aarch64-apple-darwin/release/ultimate-antigravity-patcher \
  --x64 target/x86_64-apple-darwin/release/ultimate-antigravity-patcher \
  --output dist/macos-ready/unlock_and_restore.sh
bash -n dist/macos-ready/unlock_and_restore.sh
bash dist/macos-ready/unlock_and_restore.sh --version
(cd dist/macos-ready && shasum -a 256 unlock_and_restore.sh > SHA256SUMS.txt)
printf '\nReady: %s/dist/macos-ready/unlock_and_restore.sh\nUsers need neither Xcode, Rust nor Python.\n' "$PWD"
