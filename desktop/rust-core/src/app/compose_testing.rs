//! 写信相关测试的公共部分: 内存 JMAP 服务器 ([`crate::jmaptest`]) 与挂在 App 上的真实同步器。
//!
//! 会话的建立由别的领域实现; 这里只做测试需要的最小部分: 连上、把会话里的账号写进缓存库、
//! 挂上一个带同步器的会话, 再同步一遍邮件 (取回文件夹)。

use std::{collections::HashMap, sync::Arc};

use async_trait::async_trait;

use super::{state::ServerQuery, state::Session, testing::TestApp};
use crate::{
    AppResult, accountid,
    jmap::{Client, capability},
    jmaptest::{self, BasicAuth},
    store::{AccountRow, upsert_accounts},
    syncer::Syncer,
};

pub(super) const PASSWORD: &str = "pw";

/// 带真实同步器的会话。
pub(super) struct Live(pub(super) Arc<Syncer>);

#[async_trait]
impl Session for Live {
    fn stop(&self) {}

    fn syncer(&self) -> Option<Arc<Syncer>> {
        Some(Arc::clone(&self.0))
    }

    async fn fill_mailbox_page(&self, _: &str, _: &str, _: usize, _: usize) -> AppResult<()> {
        Ok(())
    }

    async fn fill_unread_page(&self, _: &str, _: &[String], _: usize, _: usize) -> AppResult<()> {
        Ok(())
    }

    async fn ensure_email(&self, _: &str, _: &str) -> AppResult<bool> {
        Ok(false)
    }

    async fn search_server(
        &self,
        _: &str,
        _: &[ServerQuery],
        _: &[String],
        _: usize,
    ) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }
}

/// 两台服务器 (账号 id 都是 a): 一号 alice@one.test, 二号 carol@two.test。
pub(super) struct Servers {
    pub(super) one: jmaptest::Server,
    pub(super) one_a: jmaptest::Account,
    pub(super) two: jmaptest::Server,
    pub(super) two_a: jmaptest::Account,
}

impl Servers {
    pub(super) async fn one() -> Self {
        let one = jmaptest::Server::new().await.unwrap();
        let alice = one.add_user("alice@one.test", PASSWORD);
        let one_a = one.add_account("a", "alice@one.test", jmaptest::DEFAULT_CAPS);
        alice.grant(&one_a, true);
        let two = jmaptest::Server::new().await.unwrap();
        let carol = two.add_user("carol@two.test", PASSWORD);
        let two_a = two.add_account("a", "carol@two.test", jmaptest::DEFAULT_CAPS);
        carol.grant(&two_a, true);
        Self {
            one,
            one_a,
            two,
            two_a,
        }
    }
}

/// 以 `user` 登录 `srv`, 作为前缀为 `prefix` 的登录挂到 App 上 (登录要已在状态里)。
pub(super) async fn attach(t: &TestApp, prefix: &str, srv: &jmaptest::Server, user: &str) {
    let client = Client::connect(&srv.session_url(), Arc::new(BasicAuth::new(user, PASSWORD)))
        .await
        .unwrap();
    let session = client.session();
    let primary = session
        .primary_account(capability::MAIL)
        .unwrap_or_default()
        .to_owned();
    let rows: Vec<AccountRow> = session
        .accounts
        .iter()
        .map(|(id, acc)| AccountRow {
            id: accountid::join(prefix, id),
            name: acc.name.clone(),
            is_personal: acc.is_personal,
            primary: *id == primary,
        })
        .collect();
    let store = t.store();
    store
        .write(|tx| upsert_accounts(tx, &rows, &HashMap::new()))
        .unwrap();
    let syncer = Arc::new(Syncer::new(client, Arc::clone(&store)).with_sign_in(prefix));
    t.app
        .attach_session(prefix, Arc::new(Live(Arc::clone(&syncer))))
        .unwrap();
    for row in &rows {
        syncer.sync_mail(&row.id).await.unwrap();
    }
}

/// 主登录是 `user`@`srv`。
pub(super) async fn sign_in_primary(t: &TestApp, srv: &jmaptest::Server, user: &str) {
    t.set_sign_ins(&srv.session_url(), user, &[]);
    attach(t, accountid::PRIMARY, srv, user).await;
}

/// 主登录 alice@一号, 附加登录 s2 = carol@二号。
pub(super) async fn sign_in_both(t: &TestApp, s: &Servers) {
    t.set_sign_ins(
        &s.one.session_url(),
        "alice@one.test",
        &[("s2", &s.two.session_url(), "carol@two.test")],
    );
    attach(t, accountid::PRIMARY, &s.one, "alice@one.test").await;
    attach(t, "s2", &s.two, "carol@two.test").await;
}

/// 假的桌面宿主: 对话框按预设的结果回答, 记下标题。
#[derive(Default)]
pub(super) struct FakeHost {
    pub(super) answer: std::sync::Mutex<Vec<std::path::PathBuf>>,
    pub(super) titles: std::sync::Mutex<Vec<String>>,
}

impl FakeHost {
    fn take(&self, dialog: &crate::shell::FileDialog) -> Vec<std::path::PathBuf> {
        self.titles.lock().unwrap().push(dialog.title.clone());
        self.answer.lock().unwrap().clone()
    }
}

#[async_trait]
impl crate::shell::DesktopHost for FakeHost {
    fn show_window(&self) {}
    fn quit(&self) {}
    fn reload_window(&self) {}
    fn open_url(&self, _: &str) {}
    fn set_tray_icon(&self, _: Option<Vec<u8>>) {}
    fn set_tray_tooltip(&self, _: &str) {}
    fn set_tray_menu_labels(&self, _: &str, _: &str) {}
    fn set_unread_badge(&self, _: u32) {}

    async fn save_file_dialog(
        &self,
        dialog: crate::shell::FileDialog,
    ) -> Result<Option<std::path::PathBuf>, crate::shell::DialogError> {
        Ok(self.take(&dialog).into_iter().next())
    }

    async fn open_file_dialog(
        &self,
        dialog: crate::shell::FileDialog,
    ) -> Result<Option<std::path::PathBuf>, crate::shell::DialogError> {
        Ok(self.take(&dialog).into_iter().next())
    }

    async fn open_files_dialog(
        &self,
        dialog: crate::shell::FileDialog,
    ) -> Result<Vec<std::path::PathBuf>, crate::shell::DialogError> {
        Ok(self.take(&dialog))
    }

    async fn open_directory_dialog(
        &self,
        dialog: crate::shell::FileDialog,
    ) -> Result<Option<std::path::PathBuf>, crate::shell::DialogError> {
        Ok(self.take(&dialog).into_iter().next())
    }
}
