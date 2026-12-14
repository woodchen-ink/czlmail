//! 测试用的会话、同步器与假 JMAP 服务器。

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::routing::post;
use serde_json::{Value, json};

use super::Syncer;
use crate::jmap::test_support::{TestAuth, serve};
use crate::jmap::{Client, Session};
use crate::store::Store;

/// 会话级都公布的能力: 测试里请求只要不被客户端挡下, 是否支持看账号级能力。
const SESSION_CAPS: [&str; 6] = [
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:submission",
    "urn:ietf:params:jmap:calendars",
    "urn:ietf:params:jmap:contacts",
    "urn:ietf:params:jmap:filenode",
];

/// 只有给定账号的会话 (`accounts` 是 id → 账号对象, 缺的字段取零值)。
pub(crate) fn session_with(accounts: Value) -> Session {
    session_at("http://127.0.0.1:1", accounts)
}

/// 各地址指向 `base` 的会话: API `/api`, 上传 `/upload/{accountId}/`,
/// 下载 `/download/{accountId}/{blobId}/{name}?type={type}`。
pub(crate) fn session_at(base: &str, accounts: Value) -> Session {
    let caps: serde_json::Map<String, Value> = SESSION_CAPS
        .iter()
        .map(|uri| ((*uri).to_owned(), json!({})))
        .collect();
    let raw = json!({
        "capabilities": caps,
        "accounts": accounts,
        "primaryAccounts": {},
        "username": "u",
        "apiUrl": format!("{base}/api"),
        "uploadUrl": format!("{base}/upload/{{accountId}}/"),
        "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}?type={{type}}"),
        "eventSourceUrl": format!("{base}/events"),
        "state": "s1"
    });
    match Session::parse(raw.to_string().as_bytes()) {
        Ok(s) => s,
        Err(err) => panic!("test session: {err:?}"),
    }
}

/// 临时目录里的缓存库; 目录随返回值一起删除。
pub(crate) fn open_store() -> (Arc<Store>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("cache.db")).unwrap();
    (Arc::new(store), dir)
}

pub(crate) fn client_with(session: Session) -> Client {
    Client::with_session(
        "http://127.0.0.1:1/session",
        Arc::new(TestAuth::default()),
        session,
    )
    .unwrap()
}

/// 用给定会话与一个空缓存库建同步器。
pub(crate) fn syncer_with_session(session: Session, prefix: &str) -> (Syncer, tempfile::TempDir) {
    let (store, dir) = open_store();
    (
        Syncer::new(client_with(session), store).with_sign_in(prefix),
        dir,
    )
}

/// 按方法调用作答的假 API: `answer(名称, 参数)` 返回 `(响应名, 响应参数)`, 调用按顺序记下。
pub(crate) type Answer = dyn Fn(&str, &Value) -> (String, Value) + Send + Sync;

#[derive(Clone)]
pub(crate) struct FakeApi {
    pub(crate) calls: Arc<Mutex<Vec<(String, Value)>>>,
    answer: Arc<Answer>,
}

impl FakeApi {
    pub(crate) fn names(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(n, _)| n.clone())
            .collect()
    }
}

async fn api(State(fake): State<FakeApi>, body: axum::body::Bytes) -> axum::Json<Value> {
    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
    let mut responses = Vec::new();
    for call in req["methodCalls"].as_array().cloned().unwrap_or_default() {
        let name = call[0].as_str().unwrap_or_default().to_owned();
        let args = call[1].clone();
        fake.calls
            .lock()
            .unwrap()
            .push((name.clone(), args.clone()));
        let (resp_name, resp) = (fake.answer)(&name, &args);
        responses.push(json!([resp_name, resp, call[2].clone()]));
    }
    axum::Json(json!({"methodResponses": responses, "sessionState": "s1"}))
}

/// 起一个只有 `/api` 的假服务器, 返回基地址与记录。`extra` 可加别的路由 (上传、下载)。
pub(crate) async fn fake_server(
    answer: impl Fn(&str, &Value) -> (String, Value) + Send + Sync + 'static,
    extra: Router,
) -> (String, FakeApi) {
    let fake = FakeApi {
        calls: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(answer),
    };
    let app = Router::new()
        .route("/api", post(api))
        .with_state(fake.clone())
        .merge(extra);
    (serve(app).await, fake)
}
