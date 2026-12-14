//! iOS / Android 的密钥库: 由装载内核的一方 (`czlmail-mobile`) 在启动内核前登记实现。
//!
//! Go 版在 iOS 上直接调 Security 框架 (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`),
//! Android 上经宿主请求交给原生壳 (Android Keystore 里的密钥加密后存进私有 SharedPreferences)。
//! 两者都在 `czlmail-mobile` 里实现 [`NativeSecrets`], 内核只经这里读写。
//! 没登记时一律报"不可用", 绝不退回到写文件。

use std::fmt;
use std::sync::{Arc, OnceLock};

use super::KeychainError;

/// 原生密钥库报的底层错误, 只进日志。
pub type NativeSecretError = Box<dyn std::error::Error + Send + Sync>;

/// 原生壳提供的密钥库。调用会阻塞 (系统调用或与原生壳往返), 内核在阻塞线程上调。
pub trait NativeSecrets: Send + Sync {
    /// 读条目; 不存在时为 `None`。
    fn get(&self, service: &str, user: &str) -> Result<Option<String>, NativeSecretError>;
    /// 写入或覆盖条目。
    fn set(&self, service: &str, user: &str, secret: &str) -> Result<(), NativeSecretError>;
    /// 删除条目, 返回删之前是否存在。
    fn delete(&self, service: &str, user: &str) -> Result<bool, NativeSecretError>;
}

static NATIVE: OnceLock<Arc<dyn NativeSecrets>> = OnceLock::new();

/// 登记原生密钥库。只能登记一次 (进程里只有一个内核), 之后的登记被忽略并返回 `false`。
pub fn set_native(store: Arc<dyn NativeSecrets>) -> bool {
    NATIVE.set(store).is_ok()
}

#[derive(Debug)]
struct NativeStoreMissing;

impl fmt::Display for NativeStoreMissing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("native secret store not registered")
    }
}

impl std::error::Error for NativeStoreMissing {}

fn native() -> Option<&'static dyn NativeSecrets> {
    NATIVE.get().map(|store| store.as_ref())
}

pub(super) fn get(service: &str, user: &str) -> Result<String, KeychainError> {
    get_with(native(), service, user)
}

pub(super) fn set(service: &str, user: &str, secret: &str) -> Result<(), KeychainError> {
    set_with(native(), service, user, secret)
}

pub(super) fn delete(service: &str, user: &str) -> Result<(), KeychainError> {
    delete_with(native(), service, user)
}

fn get_with(
    store: Option<&dyn NativeSecrets>,
    service: &str,
    user: &str,
) -> Result<String, KeychainError> {
    let store = store.ok_or_else(|| KeychainError::Read(Box::new(NativeStoreMissing)))?;
    match store.get(service, user) {
        Ok(Some(secret)) => Ok(secret),
        Ok(None) => Err(KeychainError::NotFound),
        Err(err) => Err(KeychainError::Read(err)),
    }
}

fn set_with(
    store: Option<&dyn NativeSecrets>,
    service: &str,
    user: &str,
    secret: &str,
) -> Result<(), KeychainError> {
    let store = store.ok_or_else(|| KeychainError::Write(Box::new(NativeStoreMissing)))?;
    store
        .set(service, user, secret)
        .map_err(KeychainError::Write)
}

fn delete_with(
    store: Option<&dyn NativeSecrets>,
    service: &str,
    user: &str,
) -> Result<(), KeychainError> {
    let store = store.ok_or_else(|| KeychainError::Delete(Box::new(NativeStoreMissing)))?;
    match store.delete(service, user) {
        Ok(true) => Ok(()),
        Ok(false) => Err(KeychainError::NotFound),
        Err(err) => Err(KeychainError::Delete(err)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct MemSecrets {
        entries: Mutex<HashMap<(String, String), String>>,
        broken: bool,
    }

    impl NativeSecrets for MemSecrets {
        fn get(&self, service: &str, user: &str) -> Result<Option<String>, NativeSecretError> {
            if self.broken {
                return Err("locked".into());
            }
            let entries = self.entries.lock().map_err(|_| "poisoned")?;
            Ok(entries.get(&(service.to_owned(), user.to_owned())).cloned())
        }

        fn set(&self, service: &str, user: &str, secret: &str) -> Result<(), NativeSecretError> {
            if self.broken {
                return Err("locked".into());
            }
            let mut entries = self.entries.lock().map_err(|_| "poisoned")?;
            entries.insert((service.to_owned(), user.to_owned()), secret.to_owned());
            Ok(())
        }

        fn delete(&self, service: &str, user: &str) -> Result<bool, NativeSecretError> {
            if self.broken {
                return Err("locked".into());
            }
            let mut entries = self.entries.lock().map_err(|_| "poisoned")?;
            Ok(entries
                .remove(&(service.to_owned(), user.to_owned()))
                .is_some())
        }
    }

    /// 没登记原生密钥库时报读 / 写 / 删失败 (2015 / 2018 / 2019), 不是"没存过"。
    #[test]
    fn unregistered_store_is_unavailable() {
        assert_eq!(get_with(None, "czlmail", "u").unwrap_err().code(), 2015);
        assert_eq!(
            set_with(None, "czlmail", "u", "p").unwrap_err().code(),
            2018
        );
        assert_eq!(delete_with(None, "czlmail", "u").unwrap_err().code(), 2019);
    }

    /// 登记后按服务名与用户读写; 不存在的条目是 NotFound (2020), 同 Go 版 `ErrNotFound`。
    #[test]
    fn round_trip_through_native_store() {
        let mem = MemSecrets::default();
        let store: Option<&dyn NativeSecrets> = Some(&mem);
        assert!(matches!(
            get_with(store, "czlmail", "me"),
            Err(KeychainError::NotFound)
        ));
        set_with(store, "czlmail", "me", "密码 🔑").unwrap();
        assert_eq!(get_with(store, "czlmail", "me").unwrap(), "密码 🔑");
        assert!(matches!(
            get_with(store, "czlmail-dev", "me"),
            Err(KeychainError::NotFound)
        ));
        delete_with(store, "czlmail", "me").unwrap();
        assert!(matches!(
            delete_with(store, "czlmail", "me"),
            Err(KeychainError::NotFound)
        ));
    }

    /// 原生密钥库的错误照原来的分类报出, 原因只进日志。
    #[test]
    fn native_errors_keep_their_kind() {
        let mem = MemSecrets {
            broken: true,
            ..MemSecrets::default()
        };
        let store: Option<&dyn NativeSecrets> = Some(&mem);
        assert_eq!(get_with(store, "s", "u").unwrap_err().code(), 2015);
        assert_eq!(set_with(store, "s", "u", "p").unwrap_err().code(), 2018);
        assert_eq!(delete_with(store, "s", "u").unwrap_err().code(), 2019);
    }
}
