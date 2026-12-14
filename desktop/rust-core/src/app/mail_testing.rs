//! 邮件领域的测试场景: 进程内假 JMAP 服务器 (`jmaptest`) + 挂着真实同步器的 TestApp。

use std::sync::Arc;

use async_trait::async_trait;

use super::{
    mail_server::server_query_filter,
    state::{ServerQuery, Session},
    testing::TestApp,
};
use crate::{
    AppResult,
    jmap::Client,
    jmaptest::{self, BasicAuth},
    syncer::Syncer,
};

/// 包着真实同步器的会话。翻页补取等方法照真实会话的做法直接交给同步器。
pub(crate) struct SyncerSession(pub(crate) Arc<Syncer>);

#[async_trait]
impl Session for SyncerSession {
    fn stop(&self) {
        self.0.stop();
    }

    fn syncer(&self) -> Option<Arc<Syncer>> {
        Some(Arc::clone(&self.0))
    }

    async fn fill_mailbox_page(
        &self,
        account_id: &str,
        mailbox_id: &str,
        offset: usize,
        limit: usize,
    ) -> AppResult<()> {
        Ok(self
            .0
            .fill_mailbox_page(account_id, mailbox_id, offset as u64, limit as u64)
            .await?)
    }

    async fn fill_unread_page(
        &self,
        account_id: &str,
        mailbox_ids: &[String],
        offset: usize,
        limit: usize,
    ) -> AppResult<()> {
        Ok(self
            .0
            .fill_unread_page(account_id, mailbox_ids, offset as u64, limit as u64)
            .await?)
    }

    async fn ensure_email(&self, account_id: &str, email_id: &str) -> AppResult<bool> {
        Ok(self.0.ensure_email(account_id, email_id).await?)
    }

    async fn search_server(
        &self,
        account_id: &str,
        queries: &[ServerQuery],
        mailbox_ids: &[String],
        limit: usize,
    ) -> AppResult<Vec<String>> {
        let filters: Vec<_> = queries.iter().map(server_query_filter).collect();
        Ok(self
            .0
            .search_server(account_id, &filters, mailbox_ids, limit as u64)
            .await?)
    }
}

/// 一台假服务器, 用户 `me@example.test` 的个人账号 `a`, 已作为主登录挂在 TestApp 上。
pub(crate) struct MailServer {
    pub(crate) srv: jmaptest::Server,
    pub(crate) acc: jmaptest::Account,
    pub(crate) syncer: Arc<Syncer>,
    pub(crate) t: TestApp,
}

impl MailServer {
    pub(crate) async fn start() -> Self {
        Self::start_with(jmaptest::DEFAULT_CAPS).await
    }

    pub(crate) async fn start_with(caps: &[&str]) -> Self {
        let srv = jmaptest::Server::new().await.unwrap();
        srv.set_auto_push(false);
        let user = srv.add_user("me@example.test", "pw");
        let acc = srv.add_account("a", "me@example.test", caps);
        user.grant(&acc, true);
        let t = TestApp::with_sign_ins(&[]);
        t.accounts(&[("a", true, true)]);
        let syncer = attach(&t, &srv, "", "me@example.test", "pw").await;
        Self {
            srv,
            acc,
            syncer,
            t,
        }
    }

    /// 把账号拉到最新 (首次即引导)。
    pub(crate) async fn sync(&self) {
        self.syncer.sync_account("a").await.unwrap();
    }
}

/// 以这个用户连上服务器, 作为前缀为 `sign_in` 的登录挂到 TestApp 上。
pub(crate) async fn attach(
    t: &TestApp,
    srv: &jmaptest::Server,
    sign_in: &str,
    user: &str,
    pass: &str,
) -> Arc<Syncer> {
    let client = Client::connect(&srv.session_url(), Arc::new(BasicAuth::new(user, pass)))
        .await
        .unwrap();
    let syncer = Arc::new(Syncer::new(client, t.store()).with_sign_in(sign_in));
    t.app
        .attach_session(sign_in, Arc::new(SyncerSession(Arc::clone(&syncer))))
        .unwrap();
    syncer
}
