//! S/MIME (Go `api_smime.go`): 签名证书的列表与导入、发送时的签名、收到邮件的验签。
//!
//! 桌面端用系统证书存储里的证书 (私钥由系统持有, 不导出, 平台 FFI 在 `rust-platform-ffi`):
//! 壳启动时经 [`App::set_certificate_store`] 挂上 `smime::SystemCertificates`, 没挂时 (测试) 列表与签名报 2170
//! (同 Go 在不支持的平台上的行为)。
//! 手机上用导入的 .p12 / .pfx, 私钥存在系统密钥库里 (服务名同登录凭据)。

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, OnceLock, PoisonError, RwLock},
};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use super::{App, Args, LocalMethod, args::reply};
use crate::{
    AppError, AppResult,
    gojson::null_default,
    gostrings,
    shell::{FileDialog, FileFilter},
    smime::{self, CertificateStore, ImportedCertificates, SmimeError},
    syncer::Signer,
};

/// 发件地址 (小写) → 签名设置的 JSON。
const SETTING_SMIME: &str = "smimeSigning";

/// 导入的 .p12 / .pfx 的大小上限; 正常的证书文件只有几 KB。
const MAX_CERTIFICATE_FILE: u64 = 1 << 20;

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "ListSigningCertificates" => |a, _| reply(a.list_signing_certificates()?),
        "ImportSigningCertificate" => |a, args| {
            let (path, password): (String, String) = (args.get(0)?, args.get(1)?);
            reply(a.import_signing_certificate(&path, &password)?)
        },
        "RemoveSigningCertificate" => |a, args| {
            a.remove_signing_certificate(&args.get::<String>(0)?)?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["PickSigningCertificate", "VerifySignature"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "PickSigningCertificate" => async { reply(app.pick_signing_certificate().await?) }.await,
        "VerifySignature" => {
            async {
                let (account, email): (String, String) = (args.get(0)?, args.get(1)?);
                reply(app.verify_signature(&account, &email).await?)
            }
            .await
        }
        _ => return None,
    })
}

/// 一个发件地址的签名设置 (只取签名要用的指纹)。
#[derive(Debug, Default, Deserialize)]
struct SmimeChoice {
    #[serde(default, deserialize_with = "null_default")]
    thumbprint: String,
}

type DynStore = Arc<dyn CertificateStore + Send + Sync>;

/// 证书来源: 系统证书存储 (桌面, 由壳挂上) 与导入的证书 (移动端)。
#[derive(Default)]
pub(crate) struct Certificates {
    system: RwLock<Option<DynStore>>,
    imported: OnceLock<Arc<ImportedCertificates>>,
}

/// 系统证书存储没有挂上时 (测试、移动端): 一律不支持。
struct NoStore;

impl CertificateStore for NoStore {
    fn list(&self, _: Timestamp) -> Result<Vec<smime::Certificate>, SmimeError> {
        Err(SmimeError::Unsupported)
    }

    fn open(&self, _: &str) -> Result<smime::Signer, SmimeError> {
        Err(SmimeError::Unsupported)
    }
}

/// 证书指纹统一成大写、去掉空格 (Windows 证书管理器里显示时带空格)。
fn normalize_thumbprint(t: &str) -> String {
    gostrings::to_upper(&t.replace(' ', ""))
}

impl App {
    /// 挂上桌面端的系统证书存储 (Windows 个人证书存储、macOS 钥匙串)。
    pub fn set_certificate_store(&self, store: Arc<dyn CertificateStore + Send + Sync>) {
        *self
            .compose
            .certificates
            .system
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(store);
    }

    /// 导入证书的管理: 移动端存进系统密钥库, 桌面端不支持导入。
    fn imported_certificates(&self) -> Arc<ImportedCertificates> {
        Arc::clone(self.compose.certificates.imported.get_or_init(|| {
            Arc::new(if cfg!(any(target_os = "ios", target_os = "android")) {
                ImportedCertificates::new(Box::new(self.credentials.keychain().clone()))
            } else {
                ImportedCertificates::unsupported()
            })
        }))
    }

    #[cfg(test)]
    pub(super) fn set_imported_certificates(&self, imported: ImportedCertificates) {
        let _ = self.compose.certificates.imported.set(Arc::new(imported));
    }

    /// 能签名的证书从哪里来: 桌面端的系统存储 (挂上了的话), 移动端是导入的证书。
    fn certificate_store(&self) -> DynStore {
        if let Some(s) = self
            .compose
            .certificates
            .system
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            return s;
        }
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return self.imported_certificates();
        }
        Arc::new(NoStore)
    }

    /// 列出可用于邮件签名的证书 (带私钥与邮箱地址); 不支持的系统返回 2170。
    fn list_signing_certificates(&self) -> AppResult<Vec<smime::Certificate>> {
        match self.certificate_store().list(Timestamp::now()) {
            Ok(list) => Ok(list),
            Err(SmimeError::Unsupported) => Err(AppError::new(
                2170,
                "certificate store not supported on this platform",
            )),
            Err(err) => Err(err.into()),
        }
    }

    /// 选择要导入的证书文件 (.p12 / .pfx), 取消时返回空串。只在手机上有用: 桌面端用系统证书存储里的证书。
    async fn pick_signing_certificate(&self) -> AppResult<String> {
        let dialog = FileDialog {
            title: self.t("导入签名证书", &[]),
            default_filename: String::new(),
            filters: vec![FileFilter {
                name: self.t("证书文件 (.p12, .pfx)", &[]),
                pattern: "*.p12;*.pfx".to_owned(),
            }],
        };
        Ok(self
            .open_file_dialog(dialog)
            .await?
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default())
    }

    /// 导入 .p12 / .pfx: 私钥与证书链存进系统密钥库, 之后可在发件身份里选用。
    /// 密码不对 2407, 文件不能用 2408, 证书不能签名邮件 2409, 密钥库读写失败 2410。
    fn import_signing_certificate(
        &self,
        path: &str,
        password: &str,
    ) -> AppResult<smime::Certificate> {
        let read_failed = |err: std::io::Error| {
            tracing::warn!(%err, "read certificate file");
            AppError::new(2408, "read certificate file")
        };
        let meta = std::fs::metadata(Path::new(path)).map_err(read_failed)?;
        if meta.len() > MAX_CERTIFICATE_FILE {
            return Err(AppError::new(2408, "certificate file is too large"));
        }
        let data = std::fs::read(Path::new(path)).map_err(read_failed)?;
        let cert = match self
            .imported_certificates()
            .import(&data, password, Timestamp::now())
        {
            Ok(cert) => cert,
            Err(SmimeError::Unsupported) => {
                return Err(AppError::new(
                    2170,
                    "certificate import not supported on this platform",
                ));
            }
            Err(err) => return Err(err.into()),
        };
        // 手机上的文件选择器把文件复制进了本程序的缓存目录; 导入后私钥已在密钥库里, 删掉这份副本。
        if cfg!(any(target_os = "ios", target_os = "android")) {
            let _ = std::fs::remove_file(path);
        }
        Ok(cert)
    }

    /// 删除导入的证书 (私钥一并从密钥库删除)。
    fn remove_signing_certificate(&self, thumbprint: &str) -> AppResult<()> {
        match self
            .imported_certificates()
            .remove(&normalize_thumbprint(thumbprint))
        {
            Ok(()) => Ok(()),
            Err(SmimeError::Unsupported) => Err(AppError::new(
                2170,
                "certificate import not supported on this platform",
            )),
            Err(err) => {
                tracing::warn!(error = %err, "remove certificate");
                Err(AppError::new(2410, "remove certificate"))
            }
        }
    }

    /// 给 `from` 签名的函数; 地址没配置证书时返回 2400。
    /// 证书在每次发送时重新打开并检查: 程序运行期间证书可能过期或被删除。
    pub(super) async fn smime_signer(self: &Arc<Self>, from: &str) -> AppResult<Signer> {
        let key = gostrings::to_lower(from);
        let choice = self
            .blocking(move |a| {
                let raw = a.store()?.string_setting(SETTING_SMIME).unwrap_or_default();
                let all: BTreeMap<String, SmimeChoice> = if raw.is_empty() {
                    BTreeMap::new()
                } else {
                    serde_json::from_str(&raw).unwrap_or_default()
                };
                Ok(all.into_iter().find(|(k, _)| *k == key).map(|(_, c)| c))
            })
            .await?;
        let thumbprint = choice.map(|c| c.thumbprint).unwrap_or_default();
        if thumbprint.is_empty() {
            return Err(AppError::new(
                2400,
                format!("no signing certificate for {from}"),
            ));
        }
        let store = self.certificate_store();
        let from = from.to_owned();
        let open = move || -> AppResult<smime::Signer> {
            let s = match store.open(&thumbprint) {
                Ok(s) => s,
                Err(SmimeError::Unsupported) => {
                    return Err(AppError::new(
                        2170,
                        "certificate store not supported on this platform",
                    ));
                }
                Err(SmimeError::NotFound) => {
                    return Err(AppError::new(
                        2405,
                        "signing certificate not found in the certificate store",
                    ));
                }
                Err(err) => {
                    tracing::warn!(error = %err, "open signing certificate");
                    return Err(AppError::new(2406, "cannot open signing certificate"));
                }
            };
            smime::check_usable(&s.cert, &from, Timestamp::now())?;
            Ok(s)
        };
        // 发送前先检查一次, 证书不能用时不在服务器上建任何临时邮件。
        drop(open()?);
        Ok(Arc::new(move |msg: &[u8]| {
            let s = open()?;
            smime::sign_message(msg, |content| s.sign(content)).map_err(|err| {
                tracing::warn!(error = %err, "smime signing");
                AppError::new(2406, "signing failed")
            })
        }))
    }

    /// 核对邮件的 S/MIME 签名。不是签名邮件时返回 null。
    /// 需要下载原文, 离线且原文不在服务器可达时返回错误, 界面不显示结果。
    async fn verify_signature(
        self: &Arc<Self>,
        account_id: &str,
        email_id: &str,
    ) -> AppResult<Option<smime::Verification>> {
        let view = self.attachment_view(account_id, email_id).await?;
        let raw = self.raw_message(account_id, email_id).await?;
        let from = match view.from.as_slice() {
            [only] => only.email.clone(),
            _ => String::new(),
        };
        self.blocking(move |_| Ok(smime::verify_message(&raw, &from, Timestamp::now(), None)))
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use serde_json::json;

    use super::*;
    use crate::{
        app::testing::TestApp,
        smime::{SecretStore, SecretStoreError},
    };

    #[derive(Default)]
    struct MemSecrets(Mutex<HashMap<String, String>>);

    impl SecretStore for MemSecrets {
        fn get(&self, key: &str) -> Result<Option<String>, SecretStoreError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> Result<(), SecretStoreError> {
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), SecretStoreError> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[tokio::test]
    async fn desktop_without_certificate_store_reports_unsupported() {
        let t = TestApp::new();
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return;
        }
        let err = t
            .app
            .call("ListSigningCertificates", vec![])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2170);
        let path = t.dir.path().join("a.p12");
        std::fs::write(&path, b"not a p12").unwrap();
        let err = t
            .app
            .call("ImportSigningCertificate", vec![json!(path), json!("pw")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2170);
        let err = t
            .app
            .call("RemoveSigningCertificate", vec![json!("ab cd")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2170);
        // 没有宿主时对话框打不开。
        let err = t
            .app
            .call("PickSigningCertificate", vec![])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2993);
    }

    #[tokio::test]
    async fn import_checks_the_file_first() {
        let t = TestApp::new();
        t.app
            .set_imported_certificates(ImportedCertificates::new(Box::new(MemSecrets::default())));
        let missing = t.dir.path().join("missing.p12");
        let err = t
            .app
            .call(
                "ImportSigningCertificate",
                vec![json!(missing), json!("pw")],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2408);
        let big = t.dir.path().join("big.p12");
        std::fs::write(&big, vec![0u8; (MAX_CERTIFICATE_FILE + 1) as usize]).unwrap();
        let err = t
            .app
            .call("ImportSigningCertificate", vec![json!(big), json!("pw")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2408);
        let junk = t.dir.path().join("junk.p12");
        std::fs::write(&junk, b"junk").unwrap();
        let err = t
            .app
            .call("ImportSigningCertificate", vec![json!(junk), json!("pw")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2408);
        // 删除不存在的证书不报错。
        assert_eq!(
            t.app
                .call("RemoveSigningCertificate", vec![json!("ab cd")])
                .await
                .unwrap(),
            Value::Null
        );
    }

    /// 签名的邮件要整封原文; 不是签名邮件时返回 null (.eml 从内存取原文)。
    #[tokio::test]
    async fn verify_unsigned_email_is_null() {
        let t = TestApp::new();
        let raw = b"From: a@example.com\r\nSubject: hi\r\n\r\nbody\r\n".to_vec();
        let d = t.app.register_eml(raw, "acc".into()).unwrap();
        let got = t
            .app
            .call("VerifySignature", vec![json!("acc"), d["id"].clone()])
            .await
            .unwrap();
        assert_eq!(got, Value::Null);
    }

    #[test]
    fn thumbprints_are_normalized() {
        assert_eq!(normalize_thumbprint("ab cd ef"), "ABCDEF");
    }
}
