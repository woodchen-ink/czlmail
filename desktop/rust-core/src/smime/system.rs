//! 桌面端的系统证书存储 (Go `store_windows.go` / `store_darwin.go` / `store_other.go`):
//! Windows 是当前用户的「个人」证书存储 (CurrentUser\MY, 私钥由 CNG 持有, 签名走 NCryptSignHash),
//! macOS 是钥匙串里的身份 (签名走 SecKeyCreateSignature)。私钥不导出, 签名交给系统完成;
//! 受 PIN 保护的密钥由系统弹出输入框。系统调用在 `czlmail-platform-ffi` 的 `cert_store` 里,
//! 这里只做证书的解析与筛选。其它桌面系统没有证书存储, 一律 [`SmimeError::Unsupported`]。

use jiff::Timestamp;

use super::{Certificate, CertificateStore, Signer, SmimeError};

/// 系统证书存储。由壳经 `App::set_certificate_store` 挂上。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCertificates;

impl SystemCertificates {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use std::collections::HashSet;

    use czlmail_platform_ffi::cert_store::{self, CertStoreError, KeyAlgorithm, SigningKey};
    use jiff::Timestamp;

    use crate::smime::{Certificate, KeyError, KeySigner, PublicKey, Signer, SmimeError, cert};

    fn store_error(err: CertStoreError) -> SmimeError {
        SmimeError::Key(KeyError(Box::new(err)))
    }

    fn algorithm(key: &PublicKey) -> KeyAlgorithm {
        if key.is_rsa() {
            KeyAlgorithm::Rsa
        } else {
            KeyAlgorithm::Ecdsa
        }
    }

    /// Windows: 列出个人证书存储里带私钥、带邮箱地址的证书。
    /// macOS: 列出密钥类型受支持、带邮箱地址的身份; 同一张证书导入多次时指纹相同, 只列一次。
    pub(super) fn list(now: Timestamp) -> Result<Vec<Certificate>, SmimeError> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for der in cert_store::list().map_err(store_error)? {
            let Some(c) = cert::parse(&der) else {
                continue;
            };
            if cfg!(target_os = "macos") && PublicKey::from_spki_der(c.public_key().raw).is_none() {
                continue;
            }
            if cert::emails(&c).is_empty() {
                continue;
            }
            let desc = cert::describe(&c, &der, now);
            if cfg!(target_os = "macos") && !seen.insert(desc.thumbprint.clone()) {
                continue;
            }
            out.push(desc);
        }
        Ok(out)
    }

    /// 按指纹打开证书与私钥 (只取私钥句柄, 从不取私钥本身)。
    pub(super) fn open(thumbprint: &str) -> Result<Signer, SmimeError> {
        let want = thumbprint.replace(' ', "").to_ascii_uppercase();
        if want.len() != 40 || !want.bytes().all(|b| b.is_ascii_hexdigit()) {
            tracing::warn!(thumbprint, "smime: invalid thumbprint");
            return Err(SmimeError::CorruptEntry);
        }
        let mut public = None;
        let mut unsupported = false;
        let identity = cert_store::open(|der| {
            if cert::thumbprint(der) != want {
                return None;
            }
            let key = cert::parse(der).and_then(|c| PublicKey::from_spki_der(c.public_key().raw));
            match key {
                Some(k) => {
                    let alg = algorithm(&k);
                    public = Some(k);
                    Some(alg)
                }
                None => {
                    unsupported = true;
                    None
                }
            }
        })
        .map_err(store_error)?;
        let (Some(identity), Some(public)) = (identity, public) else {
            // 证书在存储里但密钥类型不支持 (Ed25519、P-521…): 与 Go 一样算打开失败, 不算找不到。
            return Err(if unsupported {
                SmimeError::KeyMismatch
            } else {
                SmimeError::NotFound
            });
        };
        // 系统补全的链里去掉自签名的根: 收件人自己有根证书。
        let chain = identity
            .chain
            .into_iter()
            .filter(|der| cert::parse(der).is_some_and(|c| !cert::self_signed(&c)))
            .collect();
        Ok(Signer {
            cert: identity.cert,
            chain,
            key: Box::new(SystemKey {
                key: identity.key,
                public,
            }),
        })
    }

    /// 系统持有的私钥。
    struct SystemKey {
        key: SigningKey,
        public: PublicKey,
    }

    impl KeySigner for SystemKey {
        fn public_key(&self) -> &PublicKey {
            &self.public
        }

        fn sign_digest(&self, digest: &[u8; 32]) -> Result<Vec<u8>, KeyError> {
            self.key
                .sign_digest(digest)
                .map_err(|e| KeyError(Box::new(e)))
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use jiff::Timestamp;

    use crate::smime::{Certificate, Signer, SmimeError};

    pub(super) fn list(_: Timestamp) -> Result<Vec<Certificate>, SmimeError> {
        Err(SmimeError::Unsupported)
    }

    pub(super) fn open(_: &str) -> Result<Signer, SmimeError> {
        Err(SmimeError::Unsupported)
    }
}

impl CertificateStore for SystemCertificates {
    fn list(&self, now: Timestamp) -> Result<Vec<Certificate>, SmimeError> {
        platform::list(now)
    }

    fn open(&self, thumbprint: &str) -> Result<Signer, SmimeError> {
        platform::open(thumbprint)
    }
}

#[cfg(test)]
#[cfg(windows)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::smime::testkit::SAMPLE;
    use crate::smime::{Status, sign_message, verify_message};

    /// 测试里建到 CurrentUser\My 的自签证书, 用完按指纹删除 (连同私钥), 不碰存储里别的证书。
    struct TestCert {
        thumbprint: String,
    }

    impl TestCert {
        /// 用 PowerShell 的 New-SelfSignedCertificate 建一张邮件签名证书 (私钥不可导出, 存在 CNG 里)。
        /// 建不了 (没有 PKI 模块、策略禁止…) 时返回 `None`。
        fn create(key_algorithm: &str, email: &str) -> Option<Self> {
            let subject = format!("CN=czlmail-rust-test-{}", std::process::id());
            let script = format!(
                "$ErrorActionPreference='Stop'; \
                 $c = New-SelfSignedCertificate -Subject '{subject}' \
                 -CertStoreLocation Cert:\\CurrentUser\\My -KeyAlgorithm {key_algorithm} \
                 -KeyUsage DigitalSignature -KeyExportPolicy NonExportable \
                 -Provider 'Microsoft Software Key Storage Provider' \
                 -NotAfter (Get-Date).AddDays(2) \
                 -TextExtension @('2.5.29.37={{text}}1.3.6.1.5.5.7.3.4','2.5.29.17={{text}}email={email}'); \
                 $c.Thumbprint"
            );
            let out = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .ok()?;
            let thumbprint = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !out.status.success() || thumbprint.len() != 40 {
                eprintln!(
                    "skip: New-SelfSignedCertificate failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                return None;
            }
            Some(Self { thumbprint })
        }
    }

    impl Drop for TestCert {
        fn drop(&mut self) {
            // 只删本测试建的那一张 (按指纹), 连同它的私钥。
            let script = format!(
                "Remove-Item -Path 'Cert:\\CurrentUser\\My\\{}' -DeleteKey",
                self.thumbprint
            );
            let _ = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .status();
        }
    }

    /// Go 的 TestWindowsStoreSign: 用真实证书存储列出、打开并签名, 签出的邮件用纯 Rust 验签对拍。
    fn sign_with_store(key_algorithm: &str) {
        let email = "martin@example.cz";
        let Some(test) = TestCert::create(key_algorithm, email) else {
            return;
        };
        let store = SystemCertificates::new();

        let list = store.list(Timestamp::now()).expect("list");
        let listed = list
            .iter()
            .find(|c| c.thumbprint == test.thumbprint)
            .expect("test certificate listed");
        assert_eq!(listed.emails, vec![email]);
        assert_eq!(listed.problem, "");
        assert!(listed.subject.starts_with("czlmail-rust-test-"));

        // 指纹带空格、小写也能打开 (Windows 证书管理器里复制出来的样子)。
        let spaced = test
            .thumbprint
            .to_ascii_lowercase()
            .as_bytes()
            .chunks(2)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let signer = store.open(&spaced).expect("open");
        // 自签证书不附链。
        assert!(signer.chain.is_empty());
        crate::smime::check_usable(&signer.cert, email, Timestamp::now()).expect("usable");

        let msg = sign_message(SAMPLE, |c| signer.sign(c)).expect("sign");
        let anchor = rustls_pki_types::CertificateDer::from(signer.cert.as_slice());
        let roots = [webpki::anchor_from_trusted_cert(&anchor)
            .expect("anchor")
            .to_owned()];
        let v = verify_message(&msg, email, Timestamp::now(), Some(&roots)).expect("signed");
        assert_eq!(v.status, Status::Valid, "{}", v.detail);
        assert_eq!(
            v.signer.map(|s| s.thumbprint),
            Some(test.thumbprint.clone())
        );
    }

    #[test]
    fn windows_store_sign_rsa() {
        sign_with_store("RSA");
    }

    #[test]
    fn windows_store_sign_ecdsa() {
        sign_with_store("ECDSA_nistP256");
    }

    #[test]
    fn open_missing_and_invalid() {
        let store = SystemCertificates::new();
        // 存储里没有的指纹。
        assert!(matches!(
            store.open("00000000000000000000000000000000000000AB"),
            Err(SmimeError::NotFound)
        ));
        assert!(matches!(
            store.open("not a thumbprint"),
            Err(SmimeError::CorruptEntry)
        ));
    }
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests {
    use super::*;

    /// 只读: 列出钥匙串里的身份, 按不存在的指纹打开 (不取任何私钥)。钥匙串在 SSH / CI 里可能锁着,
    /// 读不了时只要求报成打开失败 (2406), 不要求有证书。
    #[test]
    fn keychain_list_and_open_missing() {
        let store = SystemCertificates::new();
        match store.list(Timestamp::now()) {
            Ok(list) => {
                for c in &list {
                    assert_eq!(c.thumbprint.len(), 40);
                    assert!(!c.emails.is_empty());
                }
                eprintln!("keychain identities with email: {}", list.len());
            }
            Err(err) => assert_eq!(err.code(), 2406, "{err}"),
        }
        match store.open("00000000000000000000000000000000000000AB") {
            Err(SmimeError::NotFound) => {}
            Err(err) => assert_eq!(err.code(), 2406, "{err}"),
            Ok(_) => panic!("opened a certificate that is not there"),
        }
        assert!(matches!(
            store.open("not a thumbprint"),
            Err(SmimeError::CorruptEntry)
        ));
    }
}
