use crate::AppError;

use super::Problem;

/// S/MIME 的错误, 码与 Go 版一致: 2170 不支持, 2401–2404 证书不能用, 2405 证书不在存储里,
/// 2406 打开证书或签名失败, 2407 密码不对, 2408 文件不能用, 2409 证书不能签邮件, 2410 密钥库读写失败。
#[derive(Debug, thiserror::Error)]
pub enum SmimeError {
    /// 这个平台没有可用的证书存储 / 导入证书用的密钥库。
    #[error("certificate store not supported on this platform")]
    Unsupported,
    /// 证书此刻不能为这个地址签名 (还没生效、过期、用途不对、没有这个地址)。
    #[error("signing certificate cannot sign for this address")]
    Unusable(Problem),
    /// 证书存储里没有这张证书。
    #[error("signing certificate not found in the certificate store")]
    NotFound,
    /// 存着的证书条目读不出来 (被改坏、格式不对)。
    #[error("cannot open signing certificate")]
    CorruptEntry,
    /// 私钥与证书不配对, 或密钥类型不支持。
    #[error("signing failed")]
    KeyMismatch,
    /// 私钥签名失败 (系统拒绝、设备拔出等), 原因进日志。
    #[error("signing failed")]
    Key(#[source] KeyError),
    /// 待签的邮件结构不对。
    #[error("signing failed")]
    Mime(&'static str),
    /// 取随机数失败 (生成分隔线)。
    #[error("signing failed")]
    Random,
    /// .p12 的密码不对。
    #[error("wrong certificate password")]
    BadPassword,
    /// 文件不是能用的 PKCS#12 (格式不对, 或里面没有私钥与证书)。
    #[error("not a usable PKCS#12 certificate file")]
    BadFile,
    /// 证书不能用于签名邮件 (不含邮箱地址, 或密钥类型不支持)。
    #[error("certificate cannot sign email")]
    NotSigning,
    /// 系统密钥库读写失败。
    #[error("store certificate failed")]
    SecretStore(#[source] SecretStoreError),
}

impl SmimeError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Unsupported => 2170,
            Self::Unusable(p) => p.code(),
            Self::NotFound => 2405,
            Self::CorruptEntry
            | Self::KeyMismatch
            | Self::Key(_)
            | Self::Mime(_)
            | Self::Random => 2406,
            Self::BadPassword => 2407,
            Self::BadFile => 2408,
            Self::NotSigning => 2409,
            Self::SecretStore(_) => 2410,
        }
    }
}

impl From<SmimeError> for AppError {
    fn from(err: SmimeError) -> Self {
        match &err {
            SmimeError::Mime(detail) => tracing::warn!(error = %err, detail, "smime"),
            _ => tracing::warn!(error = %err, cause = ?std::error::Error::source(&err), "smime"),
        }
        AppError::new(err.code(), err.to_string())
    }
}

/// 私钥签名的底层失败, 由签名方 ([`super::KeySigner`]) 给出。
#[derive(Debug, thiserror::Error)]
#[error("private key operation failed")]
pub struct KeyError(#[source] pub Box<dyn std::error::Error + Send + Sync>);

/// 系统密钥库的底层失败, 由宿主的 [`super::SecretStore`] 实现给出。
#[derive(Debug, thiserror::Error)]
#[error("secret store failed")]
pub struct SecretStoreError(#[source] pub Box<dyn std::error::Error + Send + Sync>);
