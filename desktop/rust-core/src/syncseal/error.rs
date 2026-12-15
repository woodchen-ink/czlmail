use crate::AppError;

/// 同步口令加密的错误, 码与 Go 版相同 (2185–2188)。
#[derive(Debug, thiserror::Error)]
pub enum SyncsealError {
    /// 输入的口令解不开校验密文。
    #[error("the sync passphrase is wrong")]
    WrongPassphrase,
    #[error(
        "the sync passphrase must be at least {} characters",
        super::MIN_PASSPHRASE
    )]
    ShortPassphrase,
    /// 网盘里的参数不完整或超出范围 (被改坏、或来自不认识的版本)。
    #[error("the synced encryption settings are damaged")]
    BadParams,
    /// 推导库拒绝了参数。`BadParams` 的检查已挡住超出范围的值, 正常走不到。
    #[error("the synced encryption settings are damaged")]
    Kdf(argon2::Error),
    #[error("cannot decrypt a synced secret")]
    Decrypt,
    /// Go 版这两种失败 (取随机数、加密) 直接返回底层错误不带码; 这里归入 2188。
    #[error("cannot encrypt a synced secret")]
    Encrypt,
    #[error("cannot encrypt a synced secret")]
    Random(getrandom::Error),
}

impl SyncsealError {
    pub fn code(&self) -> u16 {
        match self {
            Self::WrongPassphrase => 2185,
            Self::ShortPassphrase => 2186,
            Self::BadParams | Self::Kdf(_) => 2187,
            Self::Decrypt | Self::Encrypt | Self::Random(_) => 2188,
        }
    }
}

impl From<SyncsealError> for AppError {
    fn from(err: SyncsealError) -> Self {
        match &err {
            SyncsealError::Kdf(cause) => tracing::error!(%cause, "derive sync key"),
            SyncsealError::Random(cause) => tracing::error!(%cause, "read random bytes"),
            _ => {}
        }
        AppError::new(err.code(), err.to_string())
    }
}
