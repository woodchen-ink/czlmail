use crate::AppError;

/// 拼写检查的错误。Go 版这几处不带码, 新编 2243–2246。
#[derive(Debug, thiserror::Error)]
pub enum SpellError {
    #[error("spell checking through the system API is only available on Windows")]
    Unsupported,
    /// Windows 拼写检查 API 调用失败。
    #[cfg(windows)]
    #[error("spell checker failed")]
    System(#[source] czlmail_platform_ffi::spell::ComError),
    #[error("invalid spellcheck language")]
    InvalidLanguage,
    #[error("save spellcheck settings")]
    Save(#[source] std::io::Error),
}

impl SpellError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Unsupported => 2243,
            #[cfg(windows)]
            Self::System(_) => 2244,
            Self::InvalidLanguage => 2245,
            Self::Save(_) => 2246,
        }
    }
}

impl From<SpellError> for AppError {
    fn from(err: SpellError) -> Self {
        if let Some(cause) = std::error::Error::source(&err) {
            tracing::error!(error = %err, %cause, "spell");
        }
        AppError::new(err.code(), err.to_string())
    }
}
