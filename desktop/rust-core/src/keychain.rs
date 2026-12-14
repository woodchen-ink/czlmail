//! 读写系统密钥库里的凭据。
//!
//! 桌面端走各平台的原生密钥库 (Windows 凭据管理器 / macOS 钥匙串 / Secret Service), 条目的位置与
//! 编码与 Go 版用的 go-keyring 相同, 升级后读得到旧版存的密码与令牌, 降级回 Go 版也读得到新存的。
//! iOS / Android 的密钥库由装载内核的一方 (`czlmail-mobile`) 经 `set_native` 登记, 见 `keychain/mobile.rs`。
//!
//! 凭据**没有明文回落路径**: 密钥库不可用时报错, 不写文件。
//! 调用方只依赖本模块, 不直接用 keyring 系列 crate。

mod error;

#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod desktop;
#[cfg(any(target_os = "macos", test))]
mod go_keyring;
// 测试时在桌面上也编译, 登记与转发的逻辑在本机就能测。
#[cfg(any(target_os = "ios", target_os = "android", test))]
mod mobile;

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use desktop as platform;
#[cfg(any(target_os = "ios", target_os = "android"))]
use mobile as platform;

pub use error::KeychainError;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub use mobile::{NativeSecretError, NativeSecrets, set_native};

/// 密钥库里一个服务名下的条目。服务名区分正式版与开发实例 (见 [`Keychain::app`]),
/// 测试用自己的服务名, 不会碰到本机正式版的条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keychain {
    service: String,
}

impl Keychain {
    /// 本程序的服务名: `czlmail`, 开发实例 `czlmail-<实例>` (与数据目录名相同)。
    pub fn app() -> Self {
        Self::new(crate::paths::dir_name())
    }

    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    /// 读取 `user` 条目的内容。条目不存在时是 [`KeychainError::NotFound`],
    /// 调用方据此区分"没存过"与"密钥库不可用"。
    pub fn get(&self, user: &str) -> Result<String, KeychainError> {
        platform::get(&self.service, user)
    }

    /// 写入或覆盖条目。
    pub fn set(&self, user: &str, secret: &str) -> Result<(), KeychainError> {
        platform::set(&self.service, user, secret)
    }

    /// 删除条目; 条目不存在时是 [`KeychainError::NotFound`]。
    pub fn delete(&self, user: &str) -> Result<(), KeychainError> {
        platform::delete(&self.service, user)
    }

    /// 删除条目, 不存在也算成功 (退出登录、清除数据时用)。
    pub fn delete_if_exists(&self, user: &str) -> Result<(), KeychainError> {
        match self.delete(user) {
            Err(KeychainError::NotFound) => Ok(()),
            other => other,
        }
    }
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
pub(crate) mod tests {
    use super::*;

    /// 测试专用的服务名, 绝不能是 `czlmail` 或开发实例的服务名:
    /// 测试会真的读写系统密钥库, 用正式服务名会删掉本机正式版的凭据。
    pub(crate) const TEST_SERVICE: &str = "czlmail-rust-test";

    /// 本测试进程独有的测试服务名 (`czlmail-rust-test-<用途>-<进程号>`)。
    ///
    /// 用固定条目名 (同步口令密钥、AI 密钥、证书指纹清单) 的测试用它: 系统密钥库是全机共享的,
    /// 同时跑的另一个测试进程 (另一个工作树、另一条 `cargo test`) 会读写同名条目, 互相删掉对方刚写的。
    /// 这些测试结束时 (含失败) 都删掉自己写的条目, 不会在密钥库里越积越多。
    pub(crate) fn process_service(purpose: &str) -> String {
        format!("{TEST_SERVICE}-{purpose}-{}", std::process::id())
    }

    /// 系统密钥库在这个会话里能不能写。SSH 会话里的 macOS 钥匙串、没有 Secret Service 的
    /// Linux 都写不了, 这时依赖真实密钥库的测试跳过; `CZLMAIL_TEST_KEYRING=1` 时不许跳过。
    pub(crate) fn system_keyring_available() -> bool {
        let keychain = Keychain::new(TEST_SERVICE);
        let user = format!("probe-{}", std::process::id());
        match keychain.set(&user, "probe") {
            Ok(()) => {
                let _ = keychain.delete(&user);
                true
            }
            Err(err) => {
                assert!(
                    std::env::var("CZLMAIL_TEST_KEYRING").as_deref() != Ok("1"),
                    "system keyring unavailable: {err:?}"
                );
                eprintln!("skipped: system keyring unavailable ({err:?})");
                false
            }
        }
    }

    /// 结束时 (含断言失败) 删掉测试写的条目。
    struct Cleanup<'a>(&'a Keychain, &'a str);

    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.delete(self.1);
        }
    }

    /// 真实系统密钥库的写入、读取、覆盖与删除。条目名带进程号, 并行的测试进程互不干扰。
    #[test]
    fn round_trip_in_system_keyring() {
        if !system_keyring_available() {
            return;
        }
        let keychain = Keychain::new(TEST_SERVICE);
        assert_ne!(keychain.service(), Keychain::app().service());
        assert!(!TEST_SERVICE.eq("czlmail") && !crate::paths::dir_name().eq(TEST_SERVICE));
        let user = format!("keychain-test-{}", std::process::id());
        let _cleanup = Cleanup(&keychain, &user);

        assert!(matches!(keychain.get(&user), Err(KeychainError::NotFound)));
        keychain.set(&user, "first 密码").unwrap();
        keychain.set(&user, "second 密码").unwrap();
        assert_eq!(keychain.get(&user).unwrap(), "second 密码");
        keychain.delete(&user).unwrap();
        assert!(matches!(keychain.get(&user), Err(KeychainError::NotFound)));
        assert!(matches!(
            keychain.delete(&user),
            Err(KeychainError::NotFound)
        ));
        keychain.delete_if_exists(&user).unwrap();
    }
}
