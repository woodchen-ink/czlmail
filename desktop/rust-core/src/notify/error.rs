//! 通知的错误。码沿用 Go 版 `notify` 包: 4001 找不到可执行文件、4003 发送失败、
//! 4004 写通知登记失败、4010 macOS / 移动端显示失败。调用方一般只记日志 (收不到通知远不如收不到邮件严重)。

use crate::AppError;

#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    #[error("locate executable")]
    LocateExecutable(#[source] std::io::Error),
    #[cfg(windows)]
    #[error("register notification app")]
    Register(#[source] windows_result::Error),
    #[cfg(windows)]
    #[error("push notification")]
    Push(#[source] tauri_winrt_notification::Error),
    /// macOS 的 osascript 兜底或宿主的原生实现发送失败。
    #[error("display notification")]
    Display(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// 移动端宿主还没登记发送通知的原生实现。
    #[error("native notifier not registered")]
    NotRegistered,
}

impl NotifyError {
    pub fn code(&self) -> u16 {
        match self {
            Self::LocateExecutable(_) => 4001,
            #[cfg(windows)]
            Self::Register(_) => 4004,
            #[cfg(windows)]
            Self::Push(_) => 4003,
            Self::Display(_) | Self::NotRegistered => 4010,
        }
    }
}

impl From<NotifyError> for AppError {
    fn from(err: NotifyError) -> Self {
        tracing::warn!(error = %err, source = ?std::error::Error::source(&err), "notification");
        AppError::new(err.code(), err.to_string())
    }
}
