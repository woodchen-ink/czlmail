//! 非 Windows / macOS / 移动端的平台暂无实现。返回一个什么都不做的通知器而不是报错:
//! 通知缺失不应妨碍邮件客户端本身可用。

use super::error::NotifyError;
use super::{App, Callback, Notification};

pub(super) struct Platform;

impl Platform {
    pub(super) fn new(_app: &App) -> Result<Self, NotifyError> {
        Ok(Self)
    }

    pub(super) fn notify(&self, _n: &Notification) -> Result<(), NotifyError> {
        Ok(())
    }

    pub(super) fn on_activated(&self, _f: Callback) {}
}

/// 只在 Windows 上有事可做 (通知登记在注册表里)。
pub(super) fn unregister(_app_id: &str) -> Result<(), NotifyError> {
    Ok(())
}
