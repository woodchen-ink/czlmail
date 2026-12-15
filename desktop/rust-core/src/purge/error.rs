use std::path::PathBuf;

use crate::AppError;
use crate::keychain::KeychainError;
use crate::platform::PlatformError;

/// 删除本机数据的错误。2230 / 2231 与 Go 版相同; 删目录失败在 Go 版不带码, 新编 2232。
#[derive(Debug, thiserror::Error)]
pub enum PurgeError {
    #[error("locate executable")]
    LocateExecutable(#[source] std::io::Error),
    #[error("start cleanup")]
    StartCleanup(#[source] std::io::Error),
    #[error("{0}")]
    Notify(AppError),
    #[error(transparent)]
    Keychain(KeychainError),
    #[error(transparent)]
    Integration(PlatformError),
    #[error("remove {}", .path.display())]
    RemoveDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl PurgeError {
    pub fn code(&self) -> u16 {
        match self {
            Self::LocateExecutable(_) => 2230,
            Self::StartCleanup(_) => 2231,
            Self::Notify(err) => err.code,
            Self::Keychain(err) => err.code(),
            Self::Integration(err) => err.code(),
            Self::RemoveDir { .. } => 2232,
        }
    }
}

impl From<PurgeError> for AppError {
    fn from(err: PurgeError) -> Self {
        match err {
            PurgeError::Notify(err) => err,
            PurgeError::Keychain(err) => err.into(),
            PurgeError::Integration(err) => err.into(),
            other => {
                if let Some(cause) = std::error::Error::source(&other) {
                    tracing::error!(error = %other, %cause, "purge");
                }
                // 删目录的错误不把本机路径带给界面。
                let message = match other {
                    PurgeError::RemoveDir { .. } => "remove data dir".to_owned(),
                    ref o => o.to_string(),
                };
                AppError::new(other.code(), message)
            }
        }
    }
}
