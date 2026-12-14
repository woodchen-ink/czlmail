#!/usr/bin/env bash
# Deliberately not invoked by the original build or releases.
# Run only in a separate, already provisioned Android candidate checkout.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
core="$root/desktop/rust-native-host"
abi="${1:?candidate Android ABI arm64-v8a or x86_64 required}"
out="${2:?existing empty output directory outside the original app required}"
case "$abi" in
  arm64-v8a) target=aarch64-linux-android; clang=aarch64-linux-android26-clang ;;
  x86_64) target=x86_64-linux-android; clang=x86_64-linux-android26-clang ;;
  *) echo "unsupported candidate ABI" >&2; exit 2 ;;
esac
: "${CZL_ORIGINAL_ANDROID_SIGNER_SHA256:?reviewed release signer required}"
: "${CZL_ORIGINAL_ANDROID_EXPORT_SHA256:?reviewed original asset manifest required}"
: "${CZL_ORIGINAL_ANDROID_BOOTSTRAP_SHA256:?reviewed Android bootstrap digest required}"
: "${CZL_ANDROID_NDK_BIN:?point to the existing pinned NDK bin directory}"
for pin in "$CZL_ORIGINAL_ANDROID_SIGNER_SHA256" "$CZL_ORIGINAL_ANDROID_EXPORT_SHA256" "$CZL_ORIGINAL_ANDROID_BOOTSTRAP_SHA256"; do
  [[ "$pin" =~ ^[a-f0-9]{64}$ ]] && [[ "$pin" != "$(printf '0%.0s' {1..64})" ]] ||
    { echo "invalid audited SHA-256 pin" >&2; exit 2; }
done
[[ -x "$CZL_ANDROID_NDK_BIN/$clang" && -f "$core/Cargo.lock" && -d "$out" ]] ||
  { echo "candidate needs a reviewed lock, existing NDK, and an explicit output dir" >&2; exit 2; }
out="$(cd "$out" && pwd -P)"
case "$out/" in "$root/android/native/app/src/main/"*) echo "refusing legacy output path" >&2; exit 2 ;; esac
archive="$out/$target/release/libczlmail_native_host.a"
[[ ! -e "$archive" ]] || { echo "existing candidate archive" >&2; exit 2; }
export CZL_ORIGINAL_ANDROID_SIGNER_SHA256 CZL_ORIGINAL_ANDROID_EXPORT_SHA256 CZL_ORIGINAL_ANDROID_BOOTSTRAP_SHA256
export CARGO_TARGET_DIR="$out"
uppercase="${target//-/_}"; uppercase="${uppercase^^}"
export "CARGO_TARGET_${uppercase}_LINKER=$CZL_ANDROID_NDK_BIN/$clang"
export "CC_${target//-/_}=$CZL_ANDROID_NDK_BIN/$clang"
CARGO_NET_OFFLINE=true cargo rustc --manifest-path "$core/Cargo.toml" --locked --offline --release \
  --target "$target" --no-default-features --features android-candidate-ffi --lib --crate-type staticlib
[[ -f "$archive" ]] || { echo "candidate archive produced no expected ABI artifact" >&2; exit 1; }
printf '%s\n' "$archive"

