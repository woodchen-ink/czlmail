//! 能签名的证书从哪里来。
//!
//! 桌面端用系统证书存储里带私钥的证书 (Windows: CurrentUser\My + NCrypt; macOS: 钥匙串里的身份 +
//! SecKeyCreateSignature), 私钥不导出, 签名经 [`super::KeySigner`] 交给系统完成。这部分需要平台 FFI,
//! 实现在 `smime/system.rs` (经 `rust-platform-ffi`), 本模块只定义接口。手机上只用导入的证书 ([`ImportedCertificates`]): iOS 的第三方程序取不到
//! 描述文件装进系统的身份, Android 的系统证书要经 KeyChain 逐个授权, 都不能像桌面那样直接列出来。

use jiff::Timestamp;

use super::{Certificate, ImportedCertificates, Signer, SmimeError};

/// 证书存储: 列出能签名的证书, 按指纹打开一张用于签名。
pub trait CertificateStore {
    /// 列出带私钥与邮箱地址的证书。没有证书存储的系统返回 [`SmimeError::Unsupported`]。
    fn list(&self, now: Timestamp) -> Result<Vec<Certificate>, SmimeError>;
    /// 打开一张证书用于签名; 不在存储里时返回 [`SmimeError::NotFound`]。
    fn open(&self, thumbprint: &str) -> Result<Signer, SmimeError>;
}

impl CertificateStore for ImportedCertificates {
    fn list(&self, now: Timestamp) -> Result<Vec<Certificate>, SmimeError> {
        ImportedCertificates::list(self, now)
    }

    fn open(&self, thumbprint: &str) -> Result<Signer, SmimeError> {
        ImportedCertificates::open(self, thumbprint)
    }
}
