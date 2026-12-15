use crate::AppError;

/// 打开 .eml 的错误, 码与 Go 版一致 (2451 不是邮件, 2452 太大或读不了)。
#[derive(Debug, thiserror::Error)]
pub enum EmlError {
    /// 连邮件头都读不出来。
    #[error("not an email file")]
    NoHeaders,
    /// 超过 [`super::MAX_BYTES`]。
    #[error("email file larger than 64 MB")]
    TooLarge,
}

impl EmlError {
    pub fn code(&self) -> u16 {
        match self {
            Self::NoHeaders => 2451,
            Self::TooLarge => 2452,
        }
    }
}

impl From<EmlError> for AppError {
    fn from(err: EmlError) -> Self {
        tracing::warn!(error = %err, "open email file");
        AppError::new(err.code(), err.to_string())
    }
}
