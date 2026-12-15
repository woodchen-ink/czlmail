//! 平台专属的原生实现, 在内核启动前登记 (Go 版 `platformInit` 与 `CzlStart` 里的 `notify.SetPoster`、
//! `platform.Opener`)。
//!
//! - 凭据: iOS 直接调 Security 框架 (`ios_keychain`), Android 经宿主请求交给原生壳 (`secrets`)。
//! - 通知: 交给原生壳发, 用户点开时原生壳调 `CzlNotificationActivated` 把 ActionID 送回来。
//! - 打开文件: iOS 用 QuickLook / 分享面板, Android 经 FileProvider 交给系统程序。
//!
//! 本 crate 在桌面目标上也能编译 (只为编译检查与单元测试), 那里内核没有这些登记点, 什么也不做。

use crate::bridge::Bridge;

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn install(bridge: &'static Bridge) {
    use std::sync::Arc;

    #[cfg(target_os = "android")]
    let secrets: Arc<dyn czlmail_core::keychain::NativeSecrets> =
        Arc::new(crate::secrets::HostSecrets::new(bridge));
    #[cfg(target_os = "ios")]
    let secrets: Arc<dyn czlmail_core::keychain::NativeSecrets> =
        Arc::new(crate::ios_keychain::IosKeychain);
    if !czlmail_core::keychain::set_native(secrets) {
        tracing::warn!("native secret store registered twice");
    }

    czlmail_core::notify::set_poster(Arc::new(move |n: &czlmail_core::notify::Notification| {
        crate::host::post_notification(bridge, &n.title, &n.body, &n.action_id);
        Ok(())
    }));
    czlmail_core::platform::set_opener(move |path, reveal| {
        crate::host::open_path(bridge, path, reveal)
    });
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn install(_bridge: &'static Bridge) {
    tracing::warn!("mobile core built for a desktop target: native integrations are not installed");
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn notification_activated(action_id: &str) {
    czlmail_core::notify::activated(action_id);
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn notification_activated(_action_id: &str) {
    tracing::warn!("notification activation is only wired on iOS / Android");
}
