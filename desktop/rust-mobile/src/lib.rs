//! CZL Mail 移动端的 FFI 层: 把内核 (`czlmail-core`) 装进 iOS / Android 的原生壳。
//!
//! 对原生壳的接口与 Go 版 (`desktop/mobile_core.go`、`mobile_jni_android.c`) 相同, 原生壳的改动最小:
//! - iOS: C ABI ([`ffi`], 头文件 `include/czlmail.h`), 编成静态库 `libczlcore.a`。
//! - Android: JNI (`jni_glue`, 对应 `net.czl.mail.core.Native`), 编成 `libczlcore.so`。
//!
//! 两套入口都落到 `kernel` 的同一组方法上; 内核需要原生能力时经 `bridge` 发宿主请求,
//! 宿主能力 (文件选择、通知、凭据、打开文件、授权页) 在 `host` / `platform` 里实现内核的 trait。
//!
//! 本 crate 允许 FFI 的 unsafe, 只在 `ffi`、`jni_glue`、`ios_keychain` 三个模块里, 每个 unsafe 块写明安全前提。

mod bridge;
#[allow(unsafe_code)]
pub mod ffi;
mod host;
#[cfg(target_os = "ios")]
#[allow(unsafe_code)]
mod ios_keychain;
#[cfg(not(target_os = "ios"))]
#[allow(unsafe_code)]
mod jni_glue;
mod kernel;
mod local;
mod logging;
mod platform;
// Android 的凭据经宿主请求; iOS 直接调 Security 框架 (ios_keychain)。
#[cfg(not(target_os = "ios"))]
mod secrets;
