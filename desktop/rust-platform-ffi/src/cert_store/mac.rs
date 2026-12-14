//! macOS 钥匙串里的身份 (证书 + 私钥)。列表只读证书, 不取私钥句柄; 签名时才取私钥句柄
//! (从不取私钥本身), 访问提示由 macOS 决定。
//!
//! **本文件只在 macOS 上编译**, 在 Windows 上写成, 由 Mac 上的构建验证。

use std::sync::{Mutex, PoisonError};

use core_foundation::base::TCFType;
use security_framework::identity::SecIdentity;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult};
use security_framework::key::{Algorithm, SecKey};
use security_framework::policy::SecPolicy;
use security_framework::trust::SecTrust;
use security_framework_sys::base::errSecItemNotFound;
use security_framework_sys::key::{SecKeyIsAlgorithmSupported, kSecKeyOperationTypeSign};

use super::{CertStoreError, Identity, KeyAlgorithm};

/// 用户钥匙串搜索列表里的全部身份; 一个都没有时为空。
fn identities() -> Result<Vec<SecIdentity>, CertStoreError> {
    let found = ItemSearchOptions::new()
        .class(ItemClass::identity())
        .limit(Limit::All)
        .load_refs(true)
        .search();
    match found {
        Ok(items) => Ok(items
            .into_iter()
            .filter_map(|r| match r {
                SearchResult::Ref(Reference::Identity(i)) => Some(i),
                _ => None,
            })
            .collect()),
        Err(e) if e.code() == errSecItemNotFound => Ok(Vec::new()),
        Err(e) => Err(CertStoreError::new("query keychain identities", e.code())),
    }
}

/// 列出钥匙串里身份的证书 (DER)。同一张证书导入多次时会出现多次, 由调用方按指纹去重。
pub fn list() -> Result<Vec<Vec<u8>>, CertStoreError> {
    Ok(identities()?
        .iter()
        .filter_map(|i| i.certificate().ok())
        .map(|c| c.to_der())
        .collect())
}

/// 按调用方的挑选打开一张证书与私钥: `select` 收到每张证书的 DER, 要的那张返回私钥的算法。
/// 钥匙串里没有时返回 `Ok(None)`; 有这张证书但取不到能用的私钥时返回最后一次的错误。
pub fn open(
    mut select: impl FnMut(&[u8]) -> Option<KeyAlgorithm>,
) -> Result<Option<Identity>, CertStoreError> {
    let mut key_err = None;
    for identity in identities()? {
        let Ok(cert) = identity.certificate() else {
            continue;
        };
        let der = cert.to_der();
        let Some(algorithm) = select(&der) else {
            continue;
        };
        let key = match identity.private_key() {
            Ok(k) => k,
            Err(e) => {
                key_err = Some(CertStoreError::new("keychain private key", e.code()));
                continue;
            }
        };
        let alg = sign_algorithm(algorithm);
        if !supports(&key, alg) {
            key_err = Some(CertStoreError::new(
                "key does not support SHA-256 signatures",
                0,
            ));
            continue;
        }
        return Ok(Some(Identity {
            chain: chain(&cert),
            cert: der,
            key: SigningKey {
                key: Mutex::new(key),
                algorithm: alg,
            },
        }));
    }
    match key_err {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

fn sign_algorithm(algorithm: KeyAlgorithm) -> Algorithm {
    match algorithm {
        KeyAlgorithm::Rsa => Algorithm::RSASignatureDigestPKCS1v15SHA256,
        KeyAlgorithm::Ecdsa => Algorithm::ECDSASignatureDigestX962SHA256,
    }
}

fn supports(key: &SecKey, alg: Algorithm) -> bool {
    // SAFETY: `key` 是有效的 SecKey (由 SecIdentityCopyPrivateKey 取得, 本函数借用期间不释放);
    // 算法常量是 Security 框架导出的静态 CFString。只读查询, 不转移所有权。
    unsafe {
        SecKeyIsAlgorithmSupported(
            key.as_concrete_TypeRef(),
            kSecKeyOperationTypeSign,
            alg.into(),
        ) != 0
    }
}

/// 用系统的信任设置补全证书链 (与 Go 版 x509.Verify 在 macOS 上一样走 SecTrust),
/// 返回签名证书之后的证书; 链不可信时为空。
fn chain(cert: &security_framework::certificate::SecCertificate) -> Vec<Vec<u8>> {
    let Ok(trust) =
        SecTrust::create_with_certificates(std::slice::from_ref(cert), &[SecPolicy::create_x509()])
    else {
        return Vec::new();
    };
    if trust.evaluate_with_error().is_err() {
        return Vec::new();
    }
    // SecTrustCopyCertificateChain 要 macOS 12, 本程序支持到 10.15, 只能用旧接口。
    #[allow(deprecated)]
    let n = trust.certificate_count();
    #[allow(deprecated)]
    let issuers = (1..n)
        .filter_map(|i| trust.certificate_at_index(i))
        .map(|c| c.to_der())
        .collect();
    issuers
}

/// 钥匙串私钥句柄 (不含私钥本身), 随本值释放。SecKey 不能跨线程共享, 签名串行进行。
pub struct SigningKey {
    key: Mutex<SecKey>,
    algorithm: Algorithm,
}

impl SigningKey {
    /// 对 SHA-256 摘要签名: RSA 返回 PKCS#1 v1.5 签名, ECDSA 返回 DER 编码的 (r, s)
    /// (X9.62 格式, 系统直接给出 DER)。
    pub fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, CertStoreError> {
        let key = self.key.lock().unwrap_or_else(PoisonError::into_inner);
        key.create_signature(self.algorithm, digest).map_err(|e| {
            CertStoreError::new(
                "keychain signature failed",
                i32::try_from(e.code()).unwrap_or(i32::MIN),
            )
        })
    }
}
