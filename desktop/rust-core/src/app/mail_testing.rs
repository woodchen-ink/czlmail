//! 邮件领域的测试场景: 进程内假 JMAP 服务器 (`jmaptest`) + 挂着真实同步器的 TestApp。

use std::sync::Arc;

use super::{signin_connect::LiveSession, testing::TestApp};
use crate::{
    jmap::Client,
    jmaptest::{self, BasicAuth},
    syncer::Syncer,
};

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
        .attach_session(sign_in, Arc::new(LiveSession::new(Arc::clone(&syncer))))
        .unwrap();
    syncer
}
