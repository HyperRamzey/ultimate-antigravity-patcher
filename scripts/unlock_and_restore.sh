#!/bin/bash
# One patch/settings implementation on every platform: the Rust engine.
set -euo pipefail
export PATH="/usr/bin:/bin:/usr/sbin:/sbin${PATH:+:$PATH}"
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/.." && pwd)"
# Release file names: ultimate-antigravity-patcher-<system>-<cpu>.
case "$(uname -s):$(uname -m)" in
  Darwin:arm64) release_names=(ultimate-antigravity-patcher-macos-arm64) ;;
  Darwin:x86_64) release_names=(ultimate-antigravity-patcher-macos-x64) ;;
  Linux:x86_64) release_names=(ultimate-antigravity-patcher-linux-x64) ;;
  Linux:aarch64) release_names=(ultimate-antigravity-patcher-linux-arm64) ;;
  *) release_names=(ultimate-antigravity-patcher) ;;
esac
# A downloaded engine beside this launcher takes precedence over old builds.
for release_name in "${release_names[@]}"; do
  if [[ -x "$script_dir/$release_name" ]]; then exec "$script_dir/$release_name" "$@"; fi
done
if [[ -f "$repo_root/Cargo.toml" ]]; then
  # Older instructions used sudo. Build as the invoking user so rustup can find
  # their toolchain and Cargo does not leave root-owned files in the checkout.
  if [[ "$(id -u)" == 0 ]]; then
    if [[ "${SUDO_UID:-}" =~ ^[1-9][0-9]*$ ]]; then
      exec /usr/bin/sudo -H -u "#$SUDO_UID" -- /bin/bash "$script_dir/$(basename -- "${BASH_SOURCE[0]}")" "$@"
    fi
  else
    # CARGO_HOME is authoritative: prefer its cargo over a system-wide rustup
    # proxy that may have no default toolchain configured.
    cargo_bin=""
    cargo_candidate="${CARGO_HOME:-${HOME:-}/.cargo}/bin/cargo"
    if [[ -x "$cargo_candidate" ]]; then
      cargo_bin="$cargo_candidate"
      export PATH="$(cd -- "$(dirname -- "$cargo_bin")" && pwd):$PATH"
    else
      cargo_bin="$(command -v cargo || true)"
    fi
    if [[ -n "$cargo_bin" ]]; then
      "$cargo_bin" build --release --locked --manifest-path "$repo_root/Cargo.toml"
    fi
  fi
fi
for engine in "$repo_root/target/release/ultimate-antigravity-patcher" "${release_names[@]/#/$repo_root/}"; do
  if [[ -x "$engine" ]]; then exec "$engine" "$@"; fi
done
printf '%s\n' 'Rust engine not found. Download the standalone release for your platform:' >&2
printf '%s\n' '  Linux:  curl -fsSL https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest/download/ultimate-antigravity-patcher-linux-x64 -o ultimate-antigravity-patcher && chmod +x ultimate-antigravity-patcher && ./ultimate-antigravity-patcher' >&2
printf '%s\n' '  macOS:  curl -fsSL https://github.com/HyperRamzey/ultimate-antigravity-patcher/releases/latest/download/unlock_and_restore.sh -o unlock_and_restore.sh && chmod +x unlock_and_restore.sh && ./unlock_and_restore.sh' >&2
printf '%s\n' 'Or install Rust (https://rustup.rs) and run this repository script without sudo. The engine requests administrator privileges when needed.' >&2
exit 1
