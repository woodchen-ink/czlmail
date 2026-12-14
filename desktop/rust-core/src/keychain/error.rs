use crate::AppError;

/// 底层原因: 各平台密钥库的错误, 或移动端尚未接入的说明。只进日志。
pub(crate) type Cause = Box<dyn std::error::Error + Send + Sync>;

/// 密钥库错误。码与 Go 版 config 包包装密钥库错误时用的相同:
/// 读 2015、写 2018、删 2019; 条目不存在 2020 (调用方一般自己处理, 不报给界面)。
#[derive(Debug, thiserror::Error)]
pub enum KeychainError {
    #[error("secret not found in keychain")]
    NotFound,
    #[error("read credential from system keyring")]
    Read(#[source] Cause),
    #[error("write credential to system keyring")]
    Write(#[source] Cause),
    #[error("delete credential from system keyring")]
    Delete(#[source] Cause),
}

impl KeychainError {
    pub fn code(&self) -> u16 {
        match self {
            Self::NotFound => 2020,
            Self::Read(_) => 2015,
            Self::Write(_) => 2018,
            Self::Delete(_) => 2019,
        }
    }
}

impl From<KeychainError> for AppError {
    fn from(err: KeychainError) -> Self {
        if let Some(cause) = std::error::Error::source(&err) {
            tracing::error!(error = %err, %cause, "keychain");
        }
        AppError::new(err.code(), err.to_string())
    }
}
