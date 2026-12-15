#!/usr/bin/env bash
# 把 desktop/rust-mobile (Rust 内核 + JNI 入口, 见 desktop/rust-mobile/src/jni_glue.rs) 编成 Android 用的 libczlcore.so,
# 按 ABI 放进 native/app/src/main/jniLibs/<abi>/ (不入库)。
#
# 依赖 Rust (版本见 desktop/rust-toolchain.toml, 脚本会补装 Android 目标)、cargo-ndk (`cargo install cargo-ndk`) 与 Android NDK:
# 按 ANDROID_NDK_HOME > ANDROID_NDK_ROOT > $ANDROID_HOME/ndk/<最新版本> 查找。
# 用法: scripts/build-core.sh [abi...]   默认 arm64-v8a (手机) 与 x86_64 (模拟器、x86 平板)。
# armeabi-v7a 可以编, 但没有验证过, 不放进发版包。
# SQLite 是 rusqlite 的 bundled (随内核编进来, 带 FTS5), 不再区分 modernc / mattn。
# 版本号取 VERSION 环境变量, 否则取最近的 git tag; 经 CZLMAIL_VERSION 编进内核。
# 默认用 desktop/Cargo.toml 的 release-mobile 配置 (偏体积: opt-level s + 完整 LTO);
# PROFILE=debug 时出调试构建 (编得快, 体积大), PROFILE=release 时用桌面的 release 配置 (对比体积用)。
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
core="$here/../desktop"
out="$here/native/app/src/main/jniLibs"
min_api=26
version="${VERSION:-$(git -C "$core" describe --tags --match 'v*' --abbrev=0 2>/dev/null || echo dev)}"
profile="${PROFILE:-release-mobile}"

ndk="${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-}}"
if [ -z "$ndk" ]; then
  sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
  [ -n "$sdk" ] && [ -d "$sdk/ndk" ] && ndk="$sdk/ndk/$(ls "$sdk/ndk" | sort -V | tail -n1)"
fi
[ -n "$ndk" ] && [ -d "$ndk" ] || { echo "Android NDK not found (set ANDROID_NDK_HOME)"; exit 1; }
export ANDROID_NDK_HOME="$ndk"
command -v cargo-ndk >/dev/null || { echo "cargo-ndk not found (cargo install cargo-ndk)"; exit 1; }

abis=("$@")
[ ${#abis[@]} -eq 0 ] && abis=(arm64-v8a x86_64)

targets=()
ndk_args=()
for abi in "${abis[@]}"; do
  case "$abi" in
    arm64-v8a) triple=aarch64-linux-android ;;
    armeabi-v7a) triple=armv7-linux-androideabi ;;
    x86_64) triple=x86_64-linux-android ;;
    *) echo "unknown abi $abi"; exit 1 ;;
  esac
  targets+=("$triple")
  ndk_args+=(-t "$abi")
  # max-page-size=16384: Android 15 起有 16KB 内存页的设备, 4KB 对齐的 .so 在上面加载失败。
  # soname 与 System.loadLibrary("czlcore") 对上。只给目标平台加, 不影响在宿主上运行的构建脚本。
  var="CARGO_TARGET_$(echo "$triple" | tr 'a-z-' 'A-Z_')_RUSTFLAGS"
  export "$var=-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-soname,libczlcore.so"
done

# 工具链由 desktop/rust-toolchain.toml 钉住; 首次在这台机器上编 Android 时补装目标。
(cd "$core" && rustup target add "${targets[@]}" >/dev/null)

cargo_args=(build -p czlmail-mobile --lib)
[ "$profile" != debug ] && cargo_args+=(--profile "$profile")

echo "==> ${abis[*]} ($profile, $version)"
mkdir -p "$out"
(cd "$core" && CZLMAIL_VERSION="$version" \
  cargo ndk "${ndk_args[@]}" --platform "$min_api" -o "$out" "${cargo_args[@]}")

for abi in "${abis[@]}"; do
  [ -f "$out/$abi/libczlcore.so" ] || { echo "missing $out/$abi/libczlcore.so"; exit 1; }
  echo "==> $out/$abi/libczlcore.so"
done
