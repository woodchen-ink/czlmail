//! 删除本机的全部数据: 缓存库、配置、日志、界面偏好 (WebView 数据)、已打开的附件与网盘文件、
//! 系统钥匙串里的凭据与 AI 密钥、开机自启与协议登记。服务器上的邮件、日历、联系人不受影响。
//! 对应 Go 版 `purge.go`。
//!
//! 程序运行时缓存库和 WebView 数据目录都被占用删不掉, 因此由一个独立的清理进程
//! (`czlmail purge --wait-pid <pid>`) 等主程序退出后再删。卸载程序也调用同一个入口。

mod error;
mod remove;

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

pub use error::PurgeError;

use crate::AppError;
use crate::config::{Config, ConfigStore, password_key, token_key};
use crate::keychain::{Keychain, KeychainError};
use crate::platform::{self, INTEGRATION_SUPPORTED, Integration};

/// 清理进程的子命令名。
pub const PURGE_ARG: &str = "purge";

/// AI API Key 在钥匙串里的条目名 (同 Go 版 `api_ai.go` 的 `aiKeyringKey`)。
const AI_KEYRING_KEY: &str = "ai:apikey";
/// 附加登录同步口令推导出的本机密钥 (同 Go 版 `signin_sync.go` 的 `signInSyncKeyEntry`)。
const SIGN_IN_SYNC_KEY_ENTRY: &str = "sign-in-sync-key";

/// 主程序等清理进程等多久。
const WAIT_FOR_EXIT: Duration = Duration::from_secs(30);

/// 删掉系统通知的登记 (Windows 的 AppUserModelID 与唤起类 ID)。由壳经 `notify` 模块实现, 测试换成记录用的假实现。
pub trait NotificationRegistration {
    /// 删掉 `instance_id` 这个实例的通知登记; 没有登记过不算失败。
    fn unregister(&self, instance_id: &str) -> Result<(), AppError>;
}

/// 启动清理进程 (`<本程序> purge --wait-pid <本进程>`), 让它脱离本进程。
/// 调用方随后停止同步、关闭缓存库并退出程序 (Go 版 `DeleteAllData`)。
pub fn start_cleanup_process() -> Result<(), PurgeError> {
    let exe = std::env::current_exe().map_err(PurgeError::LocateExecutable)?;
    let mut cmd = Command::new(exe);
    cmd.args([PURGE_ARG, "--wait-pid", &std::process::id().to_string()]);
    platform::detach_process(&mut cmd);
    // 不等它: 它要等本进程先退出。
    cmd.spawn().map(drop).map_err(PurgeError::StartCleanup)
}

/// 清理进程的入口, 返回退出码。`args` 是 `purge` 之后的参数。
pub fn run_purge(args: &[String], notify: &dyn NotificationRegistration) -> i32 {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--wait-pid"
            && let Some(pid) = iter.next().and_then(|v| v.parse::<u32>().ok())
        {
            platform::wait_process_exit(pid, WAIT_FOR_EXIT);
        }
    }
    let errors = Targets::app().purge(notify);
    for err in &errors {
        match std::error::Error::source(err) {
            Some(cause) => eprintln!("purge: {} {err}: {cause}", err.code()),
            None => eprintln!("purge: {} {err}", err.code()),
        }
    }
    i32::from(!errors.is_empty())
}

/// WebView 的数据 (界面偏好的 localStorage、WebView 缓存), 只算本实例自己的:
///
/// - Windows: WebView2 用户数据目录 `%APPDATA%\<目录名>.exe` (壳与 Wails 同用, 开发实例是 `czlmail-<实例>.exe`)。
/// - macOS: WKWebView 默认数据存储按 bundle id 放在 `~/Library/WebKit/<id>`, 另有 `~/Library/Caches/<id>`
///   与 `~/Library/HTTPStorages/<id>` (实测 Go 版留下的是前两个)。开发实例的 id 是 `net.czl.mail.<实例>`,
///   只有用这个 id 打包的才有自己的目录; 用正式版 bundle 跑的开发实例数据在正式版目录里, 不删。
fn webview_dirs(
    dir_name: &str,
    instance_id: &str,
    appdata: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows)
        && let Some(base) = appdata
    {
        dirs.push(base.join(format!("{dir_name}.exe")));
    }
    if cfg!(target_os = "macos")
        && let Some(home) = home
    {
        let lib = home.join("Library");
        dirs.push(lib.join("WebKit").join(instance_id));
        dirs.push(lib.join("Caches").join(instance_id));
        dirs.push(lib.join("HTTPStorages").join(instance_id));
        dirs.push(
            lib.join("HTTPStorages")
                .join(format!("{instance_id}.binarycookies")),
        );
    }
    dirs
}

/// 要删除的东西。程序里用 [`Targets::app`], 测试全部换成临时目录与测试用的钥匙串服务名。
struct Targets {
    /// 开发实例与正式版共用开机自启与协议登记, 只删它自己的目录 (与通知登记)。
    dev_instance: bool,
    instance_id: String,
    config: Option<ConfigStore>,
    keychain: Keychain,
    /// 开机自启与协议登记; None 时不动 (测试)。
    integration: Option<Integration>,
    /// 数据目录、缓存目录、安装目录下的附件与网盘文件。
    dirs: Vec<PathBuf>,
}

impl Targets {
    fn app() -> Self {
        let dir_name = crate::paths::dir_name();
        let data_dir = dirs::config_dir().map(|base| base.join(&dir_name));
        let mut dirs: Vec<PathBuf> = data_dir.iter().cloned().collect();
        if let Some(base) = dirs::cache_dir() {
            dirs.push(base.join(&dir_name));
        }
        if let Some(install) = platform::install_dir() {
            dirs.push(platform::attachments_dir(&install));
            dirs.push(platform::files_dir(&install));
        }
        dirs.extend(webview_dirs(
            &dir_name,
            &crate::paths::instance_id(),
            std::env::var_os("APPDATA").map(PathBuf::from).as_deref(),
            dirs::home_dir().as_deref(),
        ));
        Self {
            // Go 版只看 CZLMAIL_INSTANCE; 这里也算上构建注入的默认实例: 测试构建与正式版共用
            // HKCU 的开机自启与协议登记, 不能替正式版删掉它们。
            dev_instance: crate::paths::instance_name().is_some(),
            instance_id: crate::paths::instance_id(),
            config: data_dir.map(|dir| ConfigStore::at(dir.join("config.json"))),
            keychain: Keychain::app(),
            integration: Some(Integration::app()),
            dirs,
        }
    }

    /// 尽量全部删掉, 返回途中遇到的错误。
    fn purge(&self, notify: &dyn NotificationRegistration) -> Vec<PurgeError> {
        let mut errs = Vec::new();

        // 通知登记按实例分开 (AppUserModelID 与唤起类 ID 各自一份), 开发实例也只删自己的那份。
        if let Err(err) = notify.unregister(&self.instance_id) {
            errs.push(PurgeError::Notify(err));
        }

        // 开发实例与正式版共用系统钥匙串和其余注册表项, 只删它自己的目录。
        if self.dev_instance {
            errs.extend(remove::remove_dirs(&self.dirs));
            return errs;
        }

        // 凭据的条目名取决于配置里的登录方式, 必须先读配置再删目录。每个登录各有一份。
        if let Some(file) = self.config.as_ref().and_then(|c| c.load_file().ok()) {
            self.delete_credentials("", &file.config, &mut errs);
            for s in &file.sign_ins {
                self.delete_credentials(&s.id, &s.config, &mut errs);
            }
        }
        self.delete_entry(AI_KEYRING_KEY, &mut errs);
        self.delete_entry(SIGN_IN_SYNC_KEY_ENTRY, &mut errs);

        if let Some(integration) = &self.integration {
            match integration.set_autostart(false) {
                Err(err) if INTEGRATION_SUPPORTED => errs.push(PurgeError::Integration(err)),
                _ => {}
            }
            if let Err(err) = integration.unregister_handlers() {
                errs.push(PurgeError::Integration(err));
            }
        }

        errs.extend(remove::remove_dirs(&self.dirs));
        errs
    }

    /// 删掉一个登录在系统钥匙串里的凭据 (应用专用密码与 OAuth 令牌)。
    fn delete_credentials(&self, sign_in: &str, cfg: &Config, errs: &mut Vec<PurgeError>) {
        if !cfg.username.is_empty() && !cfg.session_endpoint.is_empty() {
            self.delete_entry(&password_key(&cfg.session_endpoint, &cfg.username), errs);
        }
        if !cfg.issuer.is_empty() {
            self.delete_entry(&token_key(sign_in, &cfg.issuer), errs);
        }
    }

    fn delete_entry(&self, user: &str, errs: &mut Vec<PurgeError>) {
        match self.keychain.delete(user) {
            Ok(()) | Err(KeychainError::NotFound) => {}
            Err(err) => errs.push(PurgeError::Keychain(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::config::{File, SignIn};
    use crate::keychain::tests::{process_service, system_keyring_available};

    /// 记下被删掉通知登记的实例, 不碰真实的注册表。
    #[derive(Default)]
    struct RecordingNotify(RefCell<Vec<String>>);

    impl NotificationRegistration for RecordingNotify {
        fn unregister(&self, instance_id: &str) -> Result<(), AppError> {
            self.0.borrow_mut().push(instance_id.to_owned());
            Ok(())
        }
    }

    /// 在临时目录里建出数据目录、缓存目录、附件与网盘文件目录, 带只读文件与多层子目录。
    fn fake_dirs(root: &std::path::Path) -> Vec<PathBuf> {
        let dirs: Vec<PathBuf> = ["data", "cache", "install/attachments", "install/files"]
            .iter()
            .map(|d| root.join(d))
            .collect();
        for d in &dirs {
            let deep = d.join("EBWebView").join("Default");
            std::fs::create_dir_all(&deep).unwrap();
            let file = deep.join("prefs");
            std::fs::write(&file, b"x").unwrap();
            let mut perms = std::fs::metadata(&file).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&file, perms).unwrap();
        }
        // 已经不存在的目录不算失败。
        let mut all = dirs;
        all.push(root.join("missing"));
        all
    }

    fn config(endpoint: &str, user: &str, issuer: &str) -> Config {
        Config {
            session_endpoint: endpoint.to_owned(),
            username: user.to_owned(),
            issuer: issuer.to_owned(),
            ..Default::default()
        }
    }

    /// 开发实例只删自己的目录与通知登记, 不读配置、不碰钥匙串与开机自启。
    #[test]
    fn dev_instance_only_removes_its_dirs() {
        let root = tempfile::tempdir().unwrap();
        let dirs = fake_dirs(root.path());
        let notify = RecordingNotify::default();
        let targets = Targets {
            dev_instance: true,
            instance_id: "net.czl.mail.rust-test".to_owned(),
            config: None,
            keychain: Keychain::new(process_service("purge")),
            integration: None,
            dirs: dirs.clone(),
        };
        let errs = targets.purge(&notify);
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(*notify.0.borrow(), vec!["net.czl.mail.rust-test"]);
        for d in &dirs {
            assert!(!d.exists(), "{} not removed", d.display());
        }
    }

    /// WebView 数据目录按本实例算: 正式版与开发实例各删各的, 开发实例不会算到正式版的目录。
    #[test]
    fn webview_dirs_are_per_instance() {
        let root = tempfile::tempdir().unwrap();
        let (appdata, home) = (root.path().join("AppData"), root.path().join("home"));
        let prod = webview_dirs("czlmail", "net.czl.mail", Some(&appdata), Some(&home));
        let dev = webview_dirs(
            "czlmail-dev",
            "net.czl.mail.dev",
            Some(&appdata),
            Some(&home),
        );
        if cfg!(windows) {
            assert_eq!(prod, vec![appdata.join("czlmail.exe")]);
            assert_eq!(dev, vec![appdata.join("czlmail-dev.exe")]);
        } else if cfg!(target_os = "macos") {
            assert!(prod.contains(&home.join("Library/WebKit/net.czl.mail")));
            assert!(dev.contains(&home.join("Library/WebKit/net.czl.mail.dev")));
        }
        for d in &dev {
            assert!(!prod.contains(d), "{} shared with production", d.display());
        }

        // 开发实例的清理删掉自己的 WebView 目录, 正式版的留着。
        for d in prod.iter().chain(&dev) {
            std::fs::create_dir_all(d.join("EBWebView").join("Default")).unwrap();
        }
        let targets = Targets {
            dev_instance: true,
            instance_id: "net.czl.mail.dev".to_owned(),
            config: None,
            keychain: Keychain::new(process_service("purge-webview")),
            integration: None,
            dirs: dev.clone(),
        };
        assert!(targets.purge(&RecordingNotify::default()).is_empty());
        assert!(dev.iter().all(|d| !d.exists()));
        assert!(prod.iter().all(|d| d.exists()));
    }

    /// 正式实例: 删掉每个登录的凭据、AI 密钥、同步口令密钥、开机自启与协议登记, 再删目录。
    #[test]
    fn purge_removes_credentials_integration_and_dirs() {
        let root = tempfile::tempdir().unwrap();
        let dirs = fake_dirs(root.path());
        let config_store = ConfigStore::at(root.path().join("data").join("config.json"));
        let file = File {
            config: config(
                "https://mail.example.test/jmap/session",
                "a@example.test",
                "",
            ),
            sign_ins: vec![SignIn {
                id: "s2".to_owned(),
                config: config(
                    "https://other.example.test/jmap",
                    "b@example.test",
                    "https://idp.example.test",
                ),
            }],
            last_sign_in: 2,
        };
        std::fs::write(config_store.path(), serde_json::to_vec(&file).unwrap()).unwrap();

        let keychain = Keychain::new(process_service("purge"));
        let password = password_key("https://mail.example.test/jmap/session", "a@example.test");
        let token = token_key("s2", "https://idp.example.test");
        let other_password = password_key("https://other.example.test/jmap", "b@example.test");
        let entries = [
            password.as_str(),
            token.as_str(),
            other_password.as_str(),
            AI_KEYRING_KEY,
            SIGN_IN_SYNC_KEY_ENTRY,
        ];
        let keyring = system_keyring_available();
        if keyring {
            for e in entries {
                keychain.set(e, "secret").unwrap();
            }
        }

        #[cfg(windows)]
        let integration = {
            let it = platform::test_integration("purge");
            it.set_autostart(true).unwrap();
            it.register_handlers(&|s| s.to_owned()).unwrap();
            Some(it)
        };
        #[cfg(not(windows))]
        let integration = None;

        let notify = RecordingNotify::default();
        let targets = Targets {
            dev_instance: false,
            instance_id: "net.czl.mail.rust-test".to_owned(),
            config: Some(config_store),
            keychain: keychain.clone(),
            integration,
            dirs: dirs.clone(),
        };
        let mut errs = targets.purge(&notify);
        if !keyring {
            // 没有系统密钥库的会话 (CI 的 Linux): 删凭据必然失败, 其余步骤照样要做完。
            errs.retain(|e| !format!("{e:?}").starts_with("Keychain("));
        }
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(notify.0.borrow().len(), 1);
        if keyring {
            for e in entries {
                assert!(
                    matches!(keychain.get(e), Err(KeychainError::NotFound)),
                    "{e} still in keychain"
                );
            }
        }
        if let Some(it) = &targets.integration {
            assert!(!it.autostart_enabled());
            assert!(!it.status().default_mail);
        }
        for d in &dirs {
            assert!(!d.exists(), "{} not removed", d.display());
        }
        // 再跑一次: 什么都不剩时也不报错。
        let mut again = targets.purge(&notify);
        if !keyring {
            again.retain(|e| !format!("{e:?}").starts_with("Keychain("));
        }
        assert!(again.is_empty(), "{again:?}");
    }
}
