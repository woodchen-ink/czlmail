//! 邮件的 S/MIME 签名 (RFC 8551): 给待发邮件加分离式 multipart/signed 签名, 核对收到的签名邮件。
//! 签名是 CMS SignedData (RFC 5652), SHA-256, 附带签名证书及其证书链。只做签名, 不做加密。
//!
//! 私钥不经过签名代码: 调用方给一个 [`KeySigner`] (给摘要、返回签名)。桌面端的系统证书存储
//! (Windows 个人证书存储、macOS 钥匙串, 私钥由系统持有) 见 [`SystemCertificates`] (系统调用在 `czlmail-platform-ffi`);
//! 手机上用导入的 .p12 / .pfx ([`ImportedCertificates`]), 私钥存在系统密钥库里, 签名在本进程里做。

mod ber;
mod cert;
mod cms;
mod error;
mod imported;
mod key;
mod mime;
mod store;
mod system;
#[cfg(test)]
mod testkit;
mod verify;

pub use cert::{Certificate, Problem, Signer, check_usable, describe_der, thumbprint};
pub use cms::sign_detached;
pub use error::{KeyError, SecretStoreError, SmimeError};
pub use imported::{ImportedCertificates, SecretStore};
pub use key::{KeySigner, PublicKey, SoftwareKey};
pub use mime::sign_message;
pub use store::CertificateStore;
pub use system::SystemCertificates;
pub use verify::{Status, Verification, verify_message};
