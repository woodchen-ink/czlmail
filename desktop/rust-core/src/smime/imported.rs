//! 导入的证书: 手机上没有本程序能直接调用的系统证书存储, 用户导入 .p12 / .pfx,
//! 私钥与证书链存进系统密钥库 (iOS 钥匙串 / Android Keystore 加密), 签名在本进程里做。
//! 密钥库里每张证书一个条目 (`smime-imported:<指纹>`), 另有一个条目 (`smime-imported`) 记全部指纹, 供列表用。
//! 条目格式与 Go 版相同, 升级后已导入的证书照常可用。

use std::sync::{Mutex, PoisonError};

use base64::{Engine, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use p12_keystore::Pkcs12Archive;
use serde::{Deserialize, Serialize};

use super::{
    Certificate, KeySigner, PublicKey, SecretStoreError, Signer, SmimeError, SoftwareKey, cert,
};
use crate::keychain::{Keychain, KeychainError};

const INDEX_KEY: &str = "smime-imported";

fn entry_key(thumbprint: &str) -> String {
    format!("{INDEX_KEY}:{thumbprint}")
}

/// 存放导入证书的系统密钥库。移动端由 [`Keychain`] 实现 (服务名同登录凭据, 同 Go 版 `host_mobile.go`)。
pub trait SecretStore: Send + Sync {
    /// 读条目, 不存在时为 `None`。
    fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError>;
    fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError>;
    /// 删条目; 不存在时不报错。
    fn delete(&self, key: &str) -> Result<(), SecretStoreError>;
}

impl SecretStore for Keychain {
    fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError> {
        match Keychain::get(self, key) {
            Ok(v) => Ok(Some(v)),
            Err(KeychainError::NotFound) => Ok(None),
            Err(err) => Err(SecretStoreError(Box::new(err))),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
        Keychain::set(self, key, value).map_err(|err| SecretStoreError(Box::new(err)))
    }

    fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
        self.delete_if_exists(key)
            .map_err(|err| SecretStoreError(Box::new(err)))
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    /// PKCS#8 私钥 (base64)。
    key: String,
    /// DER 证书 (base64), 第一张是签名证书, 其后是 .p12 里附带的颁发者证书。
    certs: Vec<String>,
}

struct Decoded {
    leaf: Vec<u8>,
    issuers: Vec<Vec<u8>>,
    key: SoftwareKey,
}

/// 导入证书的管理。没有密钥库的平台 (桌面端用系统证书存储) 不支持导入, 各方法返回 [`SmimeError::Unsupported`]。
pub struct ImportedCertificates {
    secrets: Option<Box<dyn SecretStore>>,
    /// 读改写指纹清单时串行。
    lock: Mutex<()>,
}

impl ImportedCertificates {
    pub fn new(secrets: Box<dyn SecretStore>) -> Self {
        Self {
            secrets: Some(secrets),
            lock: Mutex::new(()),
        }
    }

    /// 不支持导入的平台。
    pub fn unsupported() -> Self {
        Self {
            secrets: None,
            lock: Mutex::new(()),
        }
    }

    fn store(&self) -> Result<&dyn SecretStore, SmimeError> {
        self.secrets.as_deref().ok_or(SmimeError::Unsupported)
    }

    /// 导入 .p12 / .pfx: 校验后把私钥与证书链存进密钥库。同一张证书再导入一次覆盖原条目。
    pub fn import(
        &self,
        data: &[u8],
        password: &str,
        now: Timestamp,
    ) -> Result<Certificate, SmimeError> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let s = self.store()?;
        let P12 {
            key: key_der,
            leaf,
            cas,
        } = decode_chain(data, password)?;
        let key = SoftwareKey::from_pkcs8_der(&key_der)?;
        let parsed = cert::parse(&leaf).ok_or(SmimeError::BadFile)?;
        let leaf_key = PublicKey::from_spki_der(parsed.public_key().raw);
        if leaf_key.as_ref() != Some(key.public_key()) {
            return Err(SmimeError::BadFile);
        }
        if cert::emails(&parsed).is_empty() {
            return Err(SmimeError::NotSigning);
        }
        let entry = Entry {
            key: STANDARD.encode(&key_der),
            certs: std::iter::once(&leaf)
                .chain(&cas)
                .map(|c| STANDARD.encode(c))
                .collect(),
        };
        let raw = serde_json::to_string(&entry).map_err(|_| SmimeError::BadFile)?;
        let thumb = cert::thumbprint(&leaf);
        s.set(&entry_key(&thumb), &raw)
            .map_err(SmimeError::SecretStore)?;
        let mut index = read_index(s)?;
        if !index.contains(&thumb) {
            index.push(thumb);
            write_index(s, &index)?;
        }
        Ok(cert::describe(&parsed, &leaf, now))
    }

    /// 从密钥库删除导入的证书; 不存在时不报错。
    pub fn remove(&self, thumbprint: &str) -> Result<(), SmimeError> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let s = self.store()?;
        s.delete(&entry_key(thumbprint))
            .map_err(SmimeError::SecretStore)?;
        let mut index = read_index(s)?;
        index.retain(|t| t != thumbprint);
        write_index(s, &index)
    }

    /// 列出导入的证书; 读不出的条目 (被系统清掉等) 跳过。
    pub fn list(&self, now: Timestamp) -> Result<Vec<Certificate>, SmimeError> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let s = self.store()?;
        let mut out = Vec::new();
        for thumb in read_index(s)? {
            if let Ok(e) = read_entry(s, &thumb)
                && let Some(c) = cert::describe_der(&e.leaf, now)
            {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// 取出导入证书的私钥, 返回签名用的 [`Signer`]。
    pub fn open(&self, thumbprint: &str) -> Result<Signer, SmimeError> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let s = self.store()?;
        let e = read_entry(s, thumbprint)?;
        let chain = cert::chain_for(&e.leaf, &e.issuers).unwrap_or_else(|| {
            // 系统信任库补不全 (私有 CA 等): 附上 .p12 里带的颁发者证书, 收件人信任那个根时就能核对。
            e.issuers
                .iter()
                .filter(|c| cert::parse(c).is_some_and(|p| !cert::self_signed(&p)))
                .cloned()
                .collect()
        });
        Ok(Signer {
            cert: e.leaf,
            chain,
            key: Box::new(e.key),
        })
    }
}

/// .p12 的内容 (都是 DER)。
struct P12 {
    /// PKCS#8 私钥。
    key: Vec<u8>,
    leaf: Vec<u8>,
    /// 其余证书 (颁发者)。
    cas: Vec<Vec<u8>>,
}

/// 解开 PKCS#12。签名证书是与私钥同一 localKeyId 的那张, 没有标注时取第一张。
fn decode_chain(data: &[u8], password: &str) -> Result<P12, SmimeError> {
    let archive = Pkcs12Archive::from_pkcs12(data, password).map_err(|e| match e {
        p12_keystore::error::Error::MacError(_) | p12_keystore::error::Error::UnpadError => {
            SmimeError::BadPassword
        }
        other => {
            tracing::debug!(error = %other, "decode PKCS#12");
            SmimeError::BadFile
        }
    })?;
    let [key] = archive.keys.as_slice() else {
        return Err(SmimeError::BadFile);
    };
    let leaf_at = key
        .local_key_id
        .as_ref()
        .and_then(|id| {
            archive
                .certs
                .iter()
                .position(|c| c.local_key_id.as_deref() == Some(id.as_ref()))
        })
        .unwrap_or(0);
    let leaf = archive
        .certs
        .get(leaf_at)
        .ok_or(SmimeError::BadFile)?
        .cert
        .as_der()
        .to_vec();
    let cas = archive
        .certs
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != leaf_at)
        .map(|(_, c)| c.cert.as_der().to_vec())
        .collect();
    Ok(P12 {
        key: key.key.as_der().to_vec(),
        leaf,
        cas,
    })
}

fn read_entry(s: &dyn SecretStore, thumbprint: &str) -> Result<Decoded, SmimeError> {
    let raw = s
        .get(&entry_key(thumbprint))
        .map_err(SmimeError::SecretStore)?
        .ok_or(SmimeError::NotFound)?;
    let e: Entry = serde_json::from_str(&raw).map_err(|_| SmimeError::CorruptEntry)?;
    let key_der = STANDARD
        .decode(&e.key)
        .map_err(|_| SmimeError::CorruptEntry)?;
    let key = SoftwareKey::from_pkcs8_der(&key_der).map_err(|_| SmimeError::CorruptEntry)?;
    let mut certs = Vec::with_capacity(e.certs.len());
    for b in &e.certs {
        let der = STANDARD.decode(b).map_err(|_| SmimeError::CorruptEntry)?;
        if cert::parse(&der).is_none() {
            return Err(SmimeError::CorruptEntry);
        }
        certs.push(der);
    }
    let mut certs = certs.into_iter();
    let leaf = certs.next().ok_or(SmimeError::CorruptEntry)?;
    Ok(Decoded {
        leaf,
        issuers: certs.collect(),
        key,
    })
}

fn read_index(s: &dyn SecretStore) -> Result<Vec<String>, SmimeError> {
    let Some(raw) = s.get(INDEX_KEY).map_err(SmimeError::SecretStore)? else {
        return Ok(Vec::new());
    };
    // 清单读不懂时当作空的 (与 Go 版相同), 之后的写入会重建它。
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

fn write_index(s: &dyn SecretStore, list: &[String]) -> Result<(), SmimeError> {
    if list.is_empty() {
        return s.delete(INDEX_KEY).map_err(SmimeError::SecretStore);
    }
    let raw = serde_json::to_string(list).map_err(|_| SmimeError::CorruptEntry)?;
    s.set(INDEX_KEY, &raw).map_err(SmimeError::SecretStore)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;
    use crate::smime::testkit::{self, Kind, NOW, SAMPLE};
    use crate::smime::{Status, sign_message, verify_message};

    /// 测试用的内存密钥库。
    #[derive(Clone, Default)]
    struct MemStore(Arc<Mutex<HashMap<String, String>>>);

    impl MemStore {
        fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl SecretStore for MemStore {
        fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError> {
            Ok(self.map().get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
            self.map().insert(key.to_owned(), value.to_owned());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
            self.map().remove(key);
            Ok(())
        }
    }

    #[test]
    fn import_list_open_remove() {
        let mem = MemStore::default();
        let store = ImportedCertificates::new(Box::new(mem.clone()));
        let chain = testkit::chain(Kind::Rsa, "martin@example.cz");
        let p12 = testkit::pkcs12(&chain.key, &chain.leaf, &[&chain.ca], "heslo");

        assert!(matches!(
            store.import(&p12, "spatne", NOW),
            Err(SmimeError::BadPassword)
        ));
        assert!(matches!(
            store.import(b"not a p12", "", NOW),
            Err(SmimeError::BadFile)
        ));

        let got = store.import(&p12, "heslo", NOW).expect("import");
        assert_eq!(got.thumbprint, cert::thumbprint(&chain.leaf));
        assert_eq!(got.subject, "Signer");
        // 再导入一次不重复列出。
        store.import(&p12, "heslo", NOW).expect("import again");
        let list = store.list(NOW).expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].thumbprint, got.thumbprint);

        let s = store.open(&got.thumbprint).expect("open");
        // 系统信任库里没有测试根: 附上 .p12 里的颁发者证书以外的 (根是自签名的, 不附)。
        assert!(
            s.chain.is_empty(),
            "chain should skip the self-signed root: {}",
            s.chain.len()
        );
        let msg = sign_message(SAMPLE, |c| {
            crate::smime::cms::sign_detached(c, &*s.key, &s.cert, &s.chain, NOW)
        })
        .expect("sign");
        let anchor = rustls_pki_types::CertificateDer::from(chain.ca.as_slice());
        let roots = [webpki::anchor_from_trusted_cert(&anchor)
            .expect("anchor")
            .to_owned()];
        let v = verify_message(&msg, "martin@example.cz", NOW, Some(&roots)).expect("signed");
        assert_eq!(
            v.status,
            Status::Valid,
            "signature from imported key: {v:?}"
        );

        store.remove(&got.thumbprint).expect("remove");
        assert!(matches!(
            store.open(&got.thumbprint),
            Err(SmimeError::NotFound)
        ));
        assert!(
            mem.map().is_empty(),
            "secrets left after remove: {:?}",
            mem.map()
        );
        store.remove(&got.thumbprint).expect("removing twice");
    }

    #[test]
    fn import_rejects() {
        let store = ImportedCertificates::new(Box::new(MemStore::default()));
        let chain = testkit::chain(Kind::Rsa, "martin@example.cz");

        // 私钥与证书不配对。
        let other = testkit::chain(Kind::Rsa, "martin@example.cz");
        let p12 = testkit::pkcs12(&other.key, &chain.leaf, &[], "x");
        assert!(matches!(
            store.import(&p12, "x", NOW),
            Err(SmimeError::BadFile)
        ));

        // 证书上没有邮箱地址 (自签一张只有名字的证书)。
        let no_mail = testkit::without_email(Kind::Rsa);
        let p12 = testkit::pkcs12(&no_mail.key, &no_mail.leaf, &[&chain.ca], "x");
        assert!(matches!(
            store.import(&p12, "x", NOW),
            Err(SmimeError::NotSigning)
        ));
    }

    #[test]
    fn import_ecdsa() {
        let store = ImportedCertificates::new(Box::new(MemStore::default()));
        for kind in [Kind::P256, Kind::P384] {
            let chain = testkit::chain(kind, "martin@example.cz");
            let p12 = testkit::pkcs12(&chain.key, &chain.leaf, &[&chain.ca], "x");
            let got = store.import(&p12, "x", NOW).expect("import");
            let s = store.open(&got.thumbprint).expect("open");
            assert!(s.sign(b"x").is_ok());
        }
        assert_eq!(store.list(NOW).expect("list").len(), 2);
    }

    #[test]
    fn import_unsupported_without_store() {
        let store = ImportedCertificates::unsupported();
        assert!(matches!(
            store.import(&[], "", NOW),
            Err(SmimeError::Unsupported)
        ));
        assert!(matches!(store.list(NOW), Err(SmimeError::Unsupported)));
        assert!(matches!(store.open("x"), Err(SmimeError::Unsupported)));
        assert!(matches!(store.remove("x"), Err(SmimeError::Unsupported)));
    }

    #[test]
    fn corrupt_entry_is_skipped_in_list() {
        let mem = MemStore::default();
        let store = ImportedCertificates::new(Box::new(mem.clone()));
        mem.set(INDEX_KEY, r#"["AA"]"#).expect("set");
        mem.set(&entry_key("AA"), "not json").expect("set");
        assert!(store.list(NOW).expect("list").is_empty());
        assert!(matches!(store.open("AA"), Err(SmimeError::CorruptEntry)));
    }

    /// 真实系统密钥库 (测试专用服务名) 作为导入证书的存放处: 导入、列出、取出、删除后不留条目。
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    fn keychain_secret_store() {
        if !crate::keychain::tests::system_keyring_available() {
            return;
        }
        let keychain = Keychain::new(crate::keychain::tests::process_service("smime"));
        // P-256: Windows 凭据管理器单条上限 2560 字节, RSA 私钥加证书链放不下 (桌面端本来也不导入证书)。
        let chain = testkit::chain(Kind::P256, "kc@example.cz");
        let thumbprint = cert::thumbprint(&chain.leaf);
        // 指纹清单是固定的条目名, 并行跑的测试进程可能同时读写它; 结束时 (含失败) 删掉本测试写的条目。
        struct Cleanup(Keychain, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.delete_if_exists(&entry_key(&self.1));
                let _ = self.0.delete_if_exists(INDEX_KEY);
            }
        }
        let _cleanup = Cleanup(keychain.clone(), thumbprint.clone());

        assert_eq!(
            SecretStore::get(&keychain, "smime-imported:absent").unwrap(),
            None
        );
        SecretStore::delete(&keychain, "smime-imported:absent").unwrap();

        let store = ImportedCertificates::new(Box::new(keychain.clone()));
        let p12 = testkit::pkcs12(&chain.key, &chain.leaf, &[&chain.ca], "heslo");
        let got = store.import(&p12, "heslo", NOW).expect("import");
        assert_eq!(got.thumbprint, thumbprint);
        assert!(
            store
                .list(NOW)
                .expect("list")
                .iter()
                .any(|c| c.thumbprint == thumbprint)
        );
        store.open(&thumbprint).expect("open");
        store.remove(&thumbprint).expect("remove");
        assert_eq!(
            SecretStore::get(&keychain, &entry_key(&thumbprint)).unwrap(),
            None
        );
    }
}
