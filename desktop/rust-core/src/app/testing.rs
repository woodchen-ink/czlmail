//! 测试用的 App: 临时数据目录、测试专用的密钥库服务名, 发出的事件记下来。
//!
//! 绝不碰正式服务名 `czlmail` 与真实数据目录 `%APPDATA%\czlmail`。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use serde_json::Value;

use super::{App, AppOptions, hooks::SourceLocale, state::SignIn};
use crate::{
    EventSink,
    config::Config,
    keychain::Keychain,
    store::{AccountRow, Email, Mailbox, Store, upsert_accounts, upsert_emails, upsert_mailboxes},
};

/// 测试专用的密钥库服务名 (前缀)。
pub(crate) const TEST_KEYCHAIN_SERVICE: &str = "czlmail-rust-test";

/// 每个测试 App 自己的服务名 (`czlmail-rust-test-<进程号>-<序号>`)。系统密钥库是全机共享的:
/// 共用一个服务名时, 一个测试的假服务器端口被释放后另一个测试 (本进程或别的测试进程) 拿到同一个端口,
/// 同一个用户名的密码条目就是同一条, 前一个测试收尾时会删掉后一个刚存的密码; 同步口令密钥、AI 密钥
/// 这类固定条目名更是直接互相覆盖。
fn unique_service() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("{TEST_KEYCHAIN_SERVICE}-{}-{n}", std::process::id())
}

/// 记下发出的事件名与参数。
#[derive(Default)]
pub(crate) struct Recorder {
    events: Mutex<Vec<(String, Vec<Value>)>>,
}

impl EventSink for Recorder {
    fn emit(&self, name: &str, args: Vec<Value>) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((name.to_owned(), args));
    }
}

impl Recorder {
    pub(crate) fn names(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// 某个事件每次发出时的参数, 按发出顺序。
    pub(crate) fn payloads(&self, name: &str) -> Vec<Vec<Value>> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, args)| args.clone())
            .collect()
    }

    pub(crate) fn clear(&self) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

pub(crate) struct TestApp {
    pub(crate) app: Arc<App>,
    pub(crate) events: Arc<Recorder>,
    pub(crate) dir: tempfile::TempDir,
}

impl TestApp {
    /// 空数据目录, 走一遍启动 (读配置、开库), 主登录没有配置。
    pub(crate) fn new() -> Self {
        Self::with_locales(Arc::new(SourceLocale))
    }

    /// 同上, 换一个词典 (要看译文的测试用随程序编进来的那个)。
    pub(crate) fn with_locales(locales: Arc<dyn super::LocaleCatalog>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Recorder::default());
        let keychain = Keychain::new(unique_service());
        assert_ne!(keychain.service(), "czlmail");
        let app = App::new(AppOptions {
            data_dir: dir.path().to_path_buf(),
            version: "v2026.12.0".to_owned(),
            events: events.clone(),
            keychain,
            locales,
        });
        let restore = app.startup();
        assert!(restore.is_empty());
        Self { app, events, dir }
    }

    /// 主登录 `https://mail.example/jmap` / `me@example`, 另加这些附加登录 (前缀, 会话地址, 用户名)。
    pub(crate) fn with_sign_ins(extra: &[(&str, &str, &str)]) -> Self {
        let t = Self::new();
        t.set_sign_ins("https://mail.example/jmap", "me@example", extra);
        t
    }

    /// 直接换掉内存里的登录 (不写 config.json)。
    pub(crate) fn set_sign_ins(&self, endpoint: &str, user: &str, extra: &[(&str, &str, &str)]) {
        let cfg = |endpoint: &str, user: &str| Config {
            session_endpoint: endpoint.to_owned(),
            username: user.to_owned(),
            ..Config::default()
        };
        let mut st = self.app.write_state();
        st.primary = SignIn::new("", cfg(endpoint, user));
        st.extra = extra
            .iter()
            .map(|(id, endpoint, user)| SignIn::new(id, cfg(endpoint, user)))
            .collect();
    }

    pub(crate) fn store(&self) -> Arc<Store> {
        self.app.store().unwrap()
    }

    /// 写入账号: (id, 个人, 默认邮箱)。
    pub(crate) fn accounts(&self, list: &[(&str, bool, bool)]) {
        let rows: Vec<AccountRow> = list
            .iter()
            .map(|(id, personal, primary)| AccountRow {
                id: (*id).to_owned(),
                name: (*id).to_owned(),
                is_personal: *personal,
                primary: *primary,
            })
            .collect();
        self.store()
            .write(|tx| upsert_accounts(tx, &rows, &HashMap::new()))
            .unwrap();
    }

    /// 写入账号的文件夹: (id, 名称, role)。
    pub(crate) fn mailboxes(&self, account: &str, list: &[(&str, &str, &str)]) {
        let boxes: Vec<Mailbox> = list
            .iter()
            .map(|(id, name, role)| Mailbox {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                role: (*role).to_owned(),
                ..Mailbox::default()
            })
            .collect();
        self.store()
            .write(|tx| upsert_mailboxes(tx, account, &boxes))
            .unwrap();
    }

    /// 写入邮件: (id, 文件夹, 收件时间 = 1700000000 + 秒, 关键字)。
    pub(crate) fn emails(&self, account: &str, list: &[(&str, &[&str], i64, &[&str])]) {
        let emails: Vec<Email> = list
            .iter()
            .map(|(id, boxes, at, keywords)| Email {
                id: (*id).to_owned(),
                mailbox_ids: boxes.iter().map(|b| (*b).to_owned()).collect(),
                received_at: jiff::Timestamp::from_second(1_700_000_000 + at).unwrap(),
                keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
                ..Email::default()
            })
            .collect();
        self.store()
            .write(|tx| upsert_emails(tx, account, &emails))
            .unwrap();
    }
}
