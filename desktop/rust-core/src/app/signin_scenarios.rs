//! 登录与同步的场景测试 (Go `multi_signin_*_test.go`、`signin_password_test.go`、`signins_*_test.go` 的对应部分):
//! 用进程内假 JMAP 服务器 ([`crate::jmaptest`]), App 走真实的登录、恢复与同步路径。
//! 只换掉宿主能力: 数据目录 (临时目录)、发给界面的事件 (记下来)、系统通知 (假的, 记下来)。
//! 密钥库是真的, 服务名是测试专用的 `czlmail-rust-test`; 系统密钥库不可用时跳过, 结束时删掉写进去的密码。

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use serde_json::{Value, json};

use super::{signin_runtime::NotifySink, testing::TestApp};
use crate::{
    jmaptest::{Email, Server, User},
    notify::Notification,
    store::{self, DataType},
};

#[derive(Default)]
struct FakeNotifier(Mutex<Vec<Notification>>);

impl NotifySink for FakeNotifier {
    fn notify(&self, n: &Notification) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(n.clone());
    }
}

impl FakeNotifier {
    fn all(&self) -> Vec<Notification> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 结束时 (含断言失败) 删掉测试写进密钥库的密码。
struct Keys(Vec<(String, String)>, crate::config::Credentials);

impl Drop for Keys {
    fn drop(&mut self) {
        for (endpoint, user) in &self.0 {
            let _ = self.1.delete_password(endpoint, user);
        }
    }
}

struct Scenario {
    t: TestApp,
    notes: Arc<FakeNotifier>,
    keys: Keys,
}

impl Scenario {
    /// 系统密钥库不可用时为 `None` (测试跳过)。
    fn new() -> Option<Self> {
        if !crate::keychain::tests::system_keyring_available() {
            return None;
        }
        let t = TestApp::new();
        let notes = Arc::new(FakeNotifier::default());
        t.app.set_notifier(notes.clone());
        let keys = Keys(Vec::new(), t.app.credentials.clone());
        Some(Self { t, notes, keys })
    }

    async fn call(&self, method: &str, args: Vec<Value>) -> crate::AppResult<Value> {
        self.t.app.call(method, args).await
    }

    /// 用应用专用密码登录到 `srv` 上的 `user` (主登录, 或 `add` 时添加附加登录), 记下要清理的密钥库条目。
    async fn sign_in(
        &mut self,
        srv: &Server,
        user: &User,
        pass: &str,
        add: bool,
    ) -> crate::AppResult<Value> {
        self.keys.0.push((srv.session_url(), user.name()));
        let method = if add {
            "AddSignInWithPassword"
        } else {
            "SignInWithPassword"
        };
        self.call(
            method,
            vec![srv.url().into(), user.name().into(), pass.into()],
        )
        .await
    }

    fn count(&self, name: &str) -> usize {
        self.t.events.names().iter().filter(|n| *n == name).count()
    }

    fn emails(&self, account: &str) -> usize {
        self.t
            .store()
            .read(|db| {
                db.query_row(
                    "SELECT COUNT(*) FROM emails WHERE account_id = ?1",
                    [account],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(store::StoreError::query)
            })
            .unwrap_or(0) as usize
    }
}

/// 等条件成立, 最多 10 秒。
async fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..200 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

/// 服务器 + 一个用户 (个人账号 `c`) + 一封收件箱里的信。
async fn server(user: &str) -> (Server, User, crate::jmaptest::Account) {
    let srv = Server::new().await.unwrap();
    let u = srv.add_user(user, "app-pw");
    let acc = srv.add_account("c", user, &[]);
    u.grant(&acc, true);
    acc.add_email(Email {
        subject: "welcome".into(),
        from: "news@ext.test".into(),
        ..Email::default()
    });
    (srv, u, acc)
}

// 密码登录 → 引导同步 → 事件发出 → 新邮件通知 → 退出登录。
#[tokio::test(flavor = "multi_thread")]
async fn test_password_sign_in_bootstrap_and_sign_out() {
    let Some(mut s) = Scenario::new() else {
        return;
    };
    let (srv, user, acc) = server("me@one.test").await;

    assert_eq!(
        s.sign_in(&srv, &user, "wrong", false)
            .await
            .unwrap_err()
            .code,
        2060
    );
    assert_eq!(
        s.sign_in(&srv, &user, "app-pw", false).await.unwrap(),
        Value::Null
    );
    let status = s.call("GetSessionStatus", vec![]).await.unwrap();
    assert_eq!(status["connected"], json!(true));
    assert_eq!(status["username"], json!("me@one.test"));
    assert_eq!(status["authMethod"], json!("password"));

    eventually("bootstrap", || s.emails("c") == 1).await;
    eventually("mail:changed", || s.count("mail:changed") > 0).await;
    assert!(s.count("session:connected") == 1);
    eventually("round done", || {
        s.t.events.names().iter().any(|n| n == "mail:sync-status")
    })
    .await;
    let accounts = s.call("ListAccounts", vec![]).await.unwrap();
    assert_eq!(accounts[0]["id"], json!("c"));
    assert_eq!(
        s.call("ListSignIns", vec![]).await.unwrap()[0]["connected"],
        json!(true)
    );
    let own = s.call("OwnAddresses", vec![]).await.unwrap();
    assert_eq!(own, json!(["me@one.test"]));

    // 推送到达的新邮件: mail:new + 系统通知 (ActionID 定位到那封信); 自己发的不通知。
    let id = acc.add_email(Email {
        subject: "hello".into(),
        from: "friend@ext.test".into(),
        ..Email::default()
    });
    acc.add_email(Email {
        subject: "note to self".into(),
        from: "me@one.test".into(),
        ..Email::default()
    });
    eventually("notification", || !s.notes.all().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let notes = s.notes.all();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].title, "friend@ext.test");
    assert_eq!(notes[0].action_id, format!("c/{id}"));
    assert!(s.count("mail:new") >= 1);

    // 断线重连后整个账号同步一次: 关掉自动推送, 断线期间到的信在重连后补上。
    srv.set_auto_push(false);
    acc.add_email(Email {
        subject: "while offline".into(),
        from: "x@ext.test".into(),
        ..Email::default()
    });
    srv.drop_streams();
    eventually("resync after reconnect", || s.emails("c") == 4).await;

    let status_json = s.call("GetMailSyncStatus", vec![]).await.unwrap();
    assert_eq!(status_json["pending"], json!([]));

    assert_eq!(s.call("SignOut", vec![]).await.unwrap(), Value::Null);
    let status = s.call("GetSessionStatus", vec![]).await.unwrap();
    assert_eq!(
        (status["configured"].clone(), status["connected"].clone()),
        (json!(false), json!(false))
    );
    // 缓存保留, 凭据删掉。
    assert_eq!(s.emails("c"), 4);
    assert_eq!(
        s.t.app
            .credentials
            .load_password(&srv.session_url(), "me@one.test")
            .unwrap(),
        None
    );
}

// 服务器拒绝了保存的凭据 (401): 核实后停同步、置 signInRequired、发事件与通知; 配置与缓存不动。
#[tokio::test(flavor = "multi_thread")]
async fn test_rejected_credentials_require_sign_in() {
    let Some(mut s) = Scenario::new() else {
        return;
    };
    let (srv, user, _acc) = server("me@one.test").await;
    s.sign_in(&srv, &user, "app-pw", false).await.unwrap();
    eventually("bootstrap", || s.emails("c") == 1).await;

    user.reject(true);
    eventually("sign-in required", || {
        s.count("session:sign-in-required") == 1
    })
    .await;
    let status = s.call("GetSessionStatus", vec![]).await.unwrap();
    assert_eq!(status["signInRequired"], json!(true));
    assert_eq!(status["connected"], json!(false));
    assert!(
        status["signInReason"]
            .as_str()
            .unwrap()
            .starts_with("2060 ")
    );
    assert_eq!(status["configured"], json!(true));
    let notes = s.notes.all();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].action_id, "signin:");
    assert_eq!(s.emails("c"), 1);
    assert!(s.t.app.route_within("c", Duration::ZERO).await.is_err());

    // 重试时服务器仍拒绝: 报凭据错, 不重复提示。
    assert_eq!(s.call("RetrySession", vec![]).await.unwrap_err().code, 2060);
    // 密码恢复后重试即连上。
    user.reject(false);
    s.call("RetrySession", vec![]).await.unwrap();
    let status = s.call("GetSessionStatus", vec![]).await.unwrap();
    assert_eq!(
        (
            status["connected"].clone(),
            status["signInRequired"].clone()
        ),
        (json!(true), json!(false))
    );
    s.call("SignOut", vec![]).await.unwrap();
}

// 附加登录: 账号 id 带前缀, 与主登录的同名账号不撞车; 移除只删它自己的缓存与凭据。
#[tokio::test(flavor = "multi_thread")]
async fn test_add_and_remove_extra_sign_in() {
    let Some(mut s) = Scenario::new() else {
        return;
    };
    let (one, alice, _a) = server("alice@one.test").await;
    let (two, carol, _c) = server("carol@two.test").await;
    s.sign_in(&one, &alice, "app-pw", false).await.unwrap();
    // 同一个身份不能再加一次。
    assert_eq!(
        s.sign_in(&one, &alice, "app-pw", true)
            .await
            .unwrap_err()
            .code,
        2023
    );
    // 加失败的前缀作废, 下一个是 s3。
    let id = s.sign_in(&two, &carol, "app-pw", true).await.unwrap();
    assert_eq!(id, json!("s3"));
    eventually("both bootstrapped", || {
        s.emails("c") == 1 && s.emails("s3~c") == 1
    })
    .await;
    // 发到第二台服务器的请求用服务器账号 id。
    assert!(
        two.calls_to("Email/get")
            .iter()
            .all(|c| c.account_id == "c")
    );
    let list = s.call("ListSignIns", vec![]).await.unwrap();
    assert_eq!(list[1]["id"], json!("s3"));
    assert_eq!(list[1]["accounts"], json!(["s3~c"]));
    let mut own = s.call("OwnAddresses", vec![]).await.unwrap();
    own.as_array_mut().unwrap().sort_by_key(|v| v.to_string());
    assert_eq!(own, json!(["alice@one.test", "carol@two.test"]));
    assert!(
        !s.t.app
            .store()
            .unwrap()
            .state("s3~c", DataType::Email)
            .unwrap()
            .is_empty()
    );
    s.call("SyncNow", vec!["s3~c".into()]).await.unwrap();

    s.call("RemoveSignIn", vec!["s3".into()]).await.unwrap();
    assert_eq!(s.emails("s3~c"), 0);
    assert_eq!(s.emails("c"), 1);
    assert_eq!(
        s.call("SyncNow", vec!["s3~c".into()])
            .await
            .unwrap_err()
            .code,
        2002
    );
    assert_eq!(
        s.t.app
            .credentials
            .load_password(&two.session_url(), "carol@two.test")
            .unwrap(),
        None
    );
    assert!(s.t.app.config.load_file().unwrap().sign_ins.is_empty());
    s.call("SignOut", vec![]).await.unwrap();
}

// 启动时恢复: 配置与密钥库里有登录, 启动后在后台连上; 另一个登录被退出过的不连。
#[tokio::test(flavor = "multi_thread")]
async fn test_restore_on_startup() {
    let Some(mut s) = Scenario::new() else {
        return;
    };
    let (srv, user, _acc) = server("me@one.test").await;
    s.sign_in(&srv, &user, "app-pw", false).await.unwrap();
    eventually("bootstrap", || s.emails("c") == 1).await;
    s.t.app.detach_session("");

    let restore = s.t.app.startup();
    assert_eq!(restore, [""]);
    assert!(!s.t.app.read_state().primary.session.is_some());
    s.t.app.restore_sign_ins(restore);
    // 恢复期间需要会话的调用等它连上。
    s.call("SyncNow", vec!["c".into()]).await.unwrap();
    assert_eq!(
        s.call("GetSessionStatus", vec![]).await.unwrap()["connected"],
        json!(true)
    );
    s.call("SignOut", vec![]).await.unwrap();
}
