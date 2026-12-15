//! `config.json` 的读写。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::{Config, ConfigError, File};

/// 串行化 `config.json` 的读改写: 两个登录同时刷新配置时不能互相覆盖。
/// 进程内全局一把锁: 同一个文件可能被多个 [`ConfigStore`] 值指着。
static FILE_LOCK: Mutex<()> = Mutex::new(());

/// 一份 `config.json`。程序里用 [`ConfigStore::app`], 测试指向临时目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    /// 数据目录下的 `config.json` (见 [`crate::paths::config_path`])。
    pub fn app() -> Result<Self, ConfigError> {
        crate::paths::config_path()
            .map(Self::at)
            .map_err(ConfigError::DataDir)
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 主登录的配置。首次启动时文件不存在, 返回零值而不是失败, 由界面引导用户登录。
    pub fn load(&self) -> Result<Config, ConfigError> {
        Ok(self.load_file()?.config)
    }

    /// 写入主登录的配置, 其余登录与不认识的字段原样保留。
    pub fn save(&self, config: Config) -> Result<(), ConfigError> {
        self.update_file(|f| {
            f.config = config;
            Ok::<(), ConfigError>(())
        })
    }

    /// 整个 `config.json`, 文件不存在时返回零值。
    pub fn load_file(&self) -> Result<File, ConfigError> {
        let _guard = lock();
        self.read()
    }

    /// 读出 `config.json`, 交给 `update` 修改后写回; `update` 返回错误时不写。
    pub fn update_file<E: From<ConfigError>>(
        &self,
        update: impl FnOnce(&mut File) -> Result<(), E>,
    ) -> Result<(), E> {
        let _guard = lock();
        let mut file = self.read()?;
        update(&mut file)?;
        self.write(&file)?;
        Ok(())
    }

    fn read(&self) -> Result<File, ConfigError> {
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(File::default()),
            Err(err) => return Err(ConfigError::Read(err)),
        };
        serde_json::from_slice(&data).map_err(ConfigError::Parse)
    }

    fn write(&self, file: &File) -> Result<(), ConfigError> {
        // 与 Go 的 json.MarshalIndent(f, "", "  ") 同样的缩进。
        let data = serde_json::to_vec_pretty(file).map_err(ConfigError::Encode)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // 权限 0600: 虽不含凭据, 但暴露了邮箱地址与服务器。
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(&self.path)
            .and_then(|mut f| f.write_all(&data))
            .map_err(ConfigError::Write)
    }
}

/// 锁里只有文件读写, 持锁时 panic 不会留下半改的内存状态, 中毒照常使用。
fn lock() -> std::sync::MutexGuard<'static, ()> {
    FILE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::AUTH_PASSWORD;
    use super::*;

    fn password_config(host: &str, user: &str) -> Config {
        Config {
            server_host: host.to_owned(),
            session_endpoint: format!("https://{host}/jmap"),
            auth_method: AUTH_PASSWORD.to_owned(),
            username: user.to_owned(),
            ..Config::default()
        }
    }

    /// 主登录照旧写在顶层 (旧版本只认这些字段); 只改主登录时附加登录原样保留。
    #[test]
    fn file_keeps_primary_at_top_level() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::at(dir.path().join("config.json"));

        store
            .update_file(|f| {
                f.config = password_config("a", "me@a");
                f.add_sign_in(password_config("b", "me@b"));
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        store.save(password_config("a2", "me@a")).unwrap();

        let data = std::fs::read(store.path()).unwrap();
        // 旧版本的读法: 只认主登录的字段。
        let old: Config = serde_json::from_slice(&data).unwrap();
        assert_eq!(old.server_host, "a2");
        assert_eq!(old.username, "me@a");

        let f = store.load_file().unwrap();
        assert_eq!(f.sign_ins.len(), 1, "{f:?}");
        assert_eq!(f.sign_ins[0].id, "s2");
        assert_eq!(f.sign_ins[0].config.server_host, "b");
        assert_eq!(f.last_sign_in, 2);
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::at(dir.path().join("config.json"));
        assert_eq!(store.load_file().unwrap(), File::default());
        assert!(!store.path().exists(), "loading must not create the file");
    }

    #[test]
    fn unreadable_file_reports_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::at(dir.path().join("config.json"));
        std::fs::write(store.path(), "{not json").unwrap();
        assert_eq!(store.load_file().unwrap_err().code(), 2013);
        // 读不懂时不改写文件
        let refused = store.save(Config::default()).unwrap_err();
        assert_eq!(refused.code(), 2013);
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), "{not json");
    }

    /// Go 版写出的文件 (nil 切片写成 null) 读得懂, 写回时字段与 Go 一致;
    /// 本版本不认识的字段 (顶层与附加登录里的) 原样保留。
    #[test]
    fn go_written_file_round_trips() {
        let go_file = json!({
            "serverHost": "mail.example.net",
            "authMethod": "oauth",
            "issuer": "https://idp.example.net",
            "sessionEndpoint": "https://mail.example.net/jmap/session",
            "clientId": "client-1",
            "redirectUri": "http://127.0.0.1:47821/callback",
            "scopes": null,
            "username": "me@example.net",
            "futureTopLevel": {"x": 1},
            "signIns": [{
                "id": "s2",
                "serverHost": "b",
                "authMethod": "password",
                "issuer": "",
                "sessionEndpoint": "https://b/jmap",
                "clientId": "",
                "redirectUri": "",
                "scopes": ["openid", "email"],
                "username": "me@b",
                "signedOut": true,
                "futureSignInField": "keep"
            }],
            "lastSignIn": 2
        });
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::at(dir.path().join("config.json"));
        std::fs::write(store.path(), serde_json::to_vec_pretty(&go_file).unwrap()).unwrap();

        let f = store.load_file().unwrap();
        assert_eq!(f.config.scopes, None);
        assert_eq!(f.config.extra.get("futureTopLevel"), Some(&json!({"x": 1})));
        assert!(f.sign_ins[0].config.signed_out);
        assert_eq!(
            f.sign_ins[0].config.scopes.as_deref(),
            Some(&["openid".to_owned(), "email".to_owned()][..])
        );

        store
            .update_file(|f| {
                f.config.username = "me2@example.net".to_owned();
                Ok::<(), ConfigError>(())
            })
            .unwrap();
        let written: Value = serde_json::from_slice(&std::fs::read(store.path()).unwrap()).unwrap();
        let mut want = go_file.clone();
        want["username"] = json!("me2@example.net");
        assert_eq!(written, want);
    }

    /// 与 Go 的 omitempty 相同: 没退出的登录不写 signedOut, 没有附加登录时不写 signIns / lastSignIn。
    #[test]
    fn omits_empty_fields_like_go() {
        let written = serde_json::to_value(File {
            config: password_config("a", "me@a"),
            ..File::default()
        })
        .unwrap();
        assert_eq!(
            written,
            json!({
                "serverHost": "a",
                "authMethod": "password",
                "issuer": "",
                "sessionEndpoint": "https://a/jmap",
                "clientId": "",
                "redirectUri": "",
                "scopes": null,
                "username": "me@a"
            })
        );
    }
}
