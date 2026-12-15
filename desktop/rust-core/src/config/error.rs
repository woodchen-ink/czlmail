use crate::AppError;
use crate::keychain::KeychainError;

/// 配置与凭据的错误, 码与 Go 版相同 (2010–2021)。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// 找不到或建不了数据目录 (2010 / 2011, 由 [`crate::paths`] 给出)。
    #[error("{}", .0.message)]
    DataDir(AppError),
    #[error("read config")]
    Read(#[source] std::io::Error),
    #[error("parse config")]
    Parse(#[source] serde_json::Error),
    #[error("encode config")]
    Encode(#[source] serde_json::Error),
    /// Go 版直接返回写文件的系统错误、不带码; 这里与编码失败共用 2014。
    #[error("write config")]
    Write(#[source] std::io::Error),
    #[error("parse stored credential")]
    ParseCredential(#[source] serde_json::Error),
    #[error("encode credential")]
    EncodeCredential(#[source] serde_json::Error),
    /// 读、写、删系统密钥库失败 (2015 / 2018 / 2019)。
    #[error(transparent)]
    Keychain(#[from] KeychainError),
    #[error("unknown sign-in {0:?}")]
    UnknownSignIn(String),
}

impl ConfigError {
    pub fn code(&self) -> u16 {
        match self {
            Self::DataDir(err) => err.code,
            Self::Read(_) => 2012,
            Self::Parse(_) => 2013,
            Self::Encode(_) | Self::Write(_) => 2014,
            Self::ParseCredential(_) => 2016,
            Self::EncodeCredential(_) => 2017,
            Self::Keychain(err) => err.code(),
            Self::UnknownSignIn(_) => 2021,
        }
    }
}

impl From<ConfigError> for AppError {
    fn from(err: ConfigError) -> Self {
        match err {
            ConfigError::DataDir(err) => err,
            ConfigError::Keychain(err) => err.into(),
            other => {
                if let Some(cause) = std::error::Error::source(&other) {
                    tracing::error!(error = %other, %cause, "config");
                }
                AppError::new(other.code(), other.to_string())
            }
        }
    }
}
