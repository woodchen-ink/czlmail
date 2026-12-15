//! 签名用的私钥。私钥不经过签名代码本身: [`KeySigner`] 只要求"给 SHA-256 摘要、返回签名",
//! 系统证书存储里的密钥 (Windows CNG、macOS 钥匙串, 私钥不离开系统) 与导入的软件密钥都按它实现。
//!
//! 只支持 RSA (PKCS#1 v1.5) 与 ECDSA P-256 / P-384。

use p256::ecdsa::signature::hazmat::PrehashSigner;
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use sha2::Sha256;

use super::{KeyError, SmimeError};

/// 证书或私钥的公钥, 用来核对私钥与证书是否配对。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicKey {
    Rsa(rsa::PublicKey),
    P256(p256::ecdsa::VerifyingKey),
    P384(p384::ecdsa::VerifyingKey),
}

impl PublicKey {
    /// 从 SubjectPublicKeyInfo (DER) 读出公钥; 不支持的算法或曲线返回 `None`。
    pub fn from_spki_der(der: &[u8]) -> Option<Self> {
        if let Ok(k) = rsa::PublicKey::from_public_key_der(der) {
            return Some(Self::Rsa(k));
        }
        if let Ok(k) = p256::ecdsa::VerifyingKey::from_public_key_der(der) {
            return Some(Self::P256(k));
        }
        if let Ok(k) = p384::ecdsa::VerifyingKey::from_public_key_der(der) {
            return Some(Self::P384(k));
        }
        None
    }

    pub(super) fn is_rsa(&self) -> bool {
        matches!(self, Self::Rsa(_))
    }
}

/// 能签名的私钥。
pub trait KeySigner: Send + Sync {
    /// 私钥对应的公钥。
    fn public_key(&self) -> &PublicKey;

    /// 对 SHA-256 摘要签名: RSA 返回 PKCS#1 v1.5 签名, ECDSA 返回 DER 编码的 (r, s)。
    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, KeyError>;
}

/// 内存里的私钥 (导入的 .p12 / .pfx)。
pub struct SoftwareKey {
    key: Private,
    public: PublicKey,
}

enum Private {
    Rsa(Box<rsa::PrivateKey>),
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
}

impl SoftwareKey {
    /// 读 PKCS#8 (DER) 私钥。不支持的算法返回 [`SmimeError::NotSigning`], 读不出返回 [`SmimeError::BadFile`]。
    pub fn from_pkcs8_der(der: &[u8]) -> Result<Self, SmimeError> {
        if let Ok(k) = rsa::PrivateKey::from_pkcs8_der(der) {
            let public = PublicKey::Rsa(k.to_public_key());
            return Ok(Self {
                key: Private::Rsa(Box::new(k)),
                public,
            });
        }
        if let Ok(k) = p256::SecretKey::from_pkcs8_der(der) {
            let k = p256::ecdsa::SigningKey::from(k);
            let public = PublicKey::P256(*k.verifying_key());
            return Ok(Self {
                key: Private::P256(k),
                public,
            });
        }
        if let Ok(k) = p384::SecretKey::from_pkcs8_der(der) {
            let k = p384::ecdsa::SigningKey::from(k);
            let public = PublicKey::P384(*k.verifying_key());
            return Ok(Self {
                key: Private::P384(k),
                public,
            });
        }
        // 结构是 PKCS#8 但算法不认识 (Ed25519、P-521…): 证书不能用于签名; 连结构都不对: 文件坏了。
        if rsa::pkcs8::PrivateKeyInfoRef::try_from(der).is_ok() {
            Err(SmimeError::NotSigning)
        } else {
            Err(SmimeError::BadFile)
        }
    }
}

impl KeySigner for SoftwareKey {
    fn public_key(&self) -> &PublicKey {
        &self.public
    }

    fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, KeyError> {
        let boxed = |e: Box<dyn std::error::Error + Send + Sync>| KeyError(e);
        match &self.key {
            Private::Rsa(k) => k
                .pkcs1v15_sign_prehash::<Sha256>(digest)
                .map_err(|e| boxed(Box::new(e))),
            Private::P256(k) => {
                let sig: p256::ecdsa::Signature =
                    k.sign_prehash(digest).map_err(|e| boxed(Box::new(e)))?;
                Ok(sig.to_der().as_bytes().to_vec())
            }
            Private::P384(k) => {
                let sig: p384::ecdsa::Signature =
                    k.sign_prehash(digest).map_err(|e| boxed(Box::new(e)))?;
                Ok(sig.to_der().as_bytes().to_vec())
            }
        }
    }
}
