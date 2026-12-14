//! 同步器的寿命跟着一次会话: 退出登录、凭据失效、重新登录 (换上新会话)、移除登录时停用。
//! 停用后它不再发请求、不再写库。只取消同步循环不够: 用户发起的后台拉取 (翻页补取、拉取整个文件夹、
//! 预取正文、按 id 补邮件) 不跟着同步循环, 会接着拿旧会话访问服务器并写库; 移除登录时它们写回的行
//! 落在已删掉的前缀下, 成了没有账号行的孤儿数据。

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{SyncError, SyncResult, Syncer};
use crate::store::{Store, StoreResult};

impl Syncer {
    /// 停用同步器, 不等在途的操作: 之后的请求与写库一律报 1106。
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    /// 停用同步器并等在途的写库做完。删这个会话的缓存之前调用, 删完之后不会再有迟到的写入。
    pub async fn close(&self) {
        self.stop();
        drop(self.writes.write().await);
    }

    /// 同步器是否已停用。
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// 在同步器未停用时执行一次写库。写库之间不能嵌套调用。
    pub(super) async fn writing<T, F>(&self, work: F) -> SyncResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> StoreResult<T> + Send + 'static,
    {
        let _guard = self.writes.read().await;
        if self.stopped() {
            return Err(SyncError::Stopped);
        }
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(|_| SyncError::Background)?
            .map_err(SyncError::Store)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::extract::State;
    use axum::routing::{get, post};
    use bytes::Bytes;
    use serde_json::{Value, json};
    use tokio::sync::Notify;

    use super::super::testing::{client_with, open_store, session_at};
    use super::super::{SyncError, Syncer};
    use crate::jmap::test_support::serve;

    /// 只会一个账号 "a" 的假服务器: Email/query 在 `release` 之前一直挂着。
    #[derive(Clone)]
    struct Blocking {
        calls: Arc<Mutex<Vec<String>>>,
        blocked: Arc<Notify>,
        release: Arc<Notify>,
        streams: Arc<AtomicUsize>,
    }

    async fn api(State(b): State<Blocking>, body: Bytes) -> axum::Json<Value> {
        let req: Value = serde_json::from_slice(&body).unwrap_or_default();
        let mut responses = Vec::new();
        for call in req["methodCalls"].as_array().cloned().unwrap_or_default() {
            let name = call[0].as_str().unwrap_or_default().to_owned();
            b.calls.lock().unwrap().push(name.clone());
            let args = match name.as_str() {
                "Mailbox/get" => json!({"accountId": "a", "state": "m1", "list": [
                    {"id": "inbox", "name": "Inbox", "role": "inbox"}]}),
                "Email/query" => {
                    b.blocked.notify_one();
                    b.release.notified().await;
                    json!({"accountId": "a", "queryState": "q", "ids": ["m1"]})
                }
                "Email/get" => json!({"accountId": "a", "state": "e1", "list": [
                    {"id": "m1", "threadId": "t", "mailboxIds": {"inbox": true}, "subject": "hello",
                     "receivedAt": "2026-01-01T00:00:00Z"}]}),
                _ => json!({"accountId": "a", "state": "s", "list": [], "ids": []}),
            };
            responses.push(json!([name, args, call[2].clone()]));
        }
        axum::Json(json!({"methodResponses": responses, "sessionState": "s1"}))
    }

    /// 推送流: 每 50 毫秒发一次注释; 连接断开时流被丢弃, 计数随之减一。
    async fn events(State(b): State<Blocking>) -> axum::response::Response {
        struct Open(Arc<AtomicUsize>);
        impl Drop for Open {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        b.streams.fetch_add(1, Ordering::SeqCst);
        let open = Open(b.streams.clone());
        let stream = futures_util::stream::unfold(open, |open| async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Some((
                Ok::<_, std::convert::Infallible>(Bytes::from_static(b": ping\n\n")),
                open,
            ))
        });
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from_stream(stream))
            .unwrap()
    }

    async fn blocking_server() -> (String, Blocking) {
        let b = Blocking {
            calls: Arc::new(Mutex::new(Vec::new())),
            blocked: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            streams: Arc::new(AtomicUsize::new(0)),
        };
        let app = Router::new()
            .route("/api", post(api))
            .route("/events", get(events))
            .with_state(b.clone());
        (serve(app).await, b)
    }

    fn account_a() -> Value {
        json!({"a": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}})
    }

    // 停用的同步器不再发请求; 停用前已发出、停用后才回来的请求不写库。
    #[tokio::test]
    async fn test_stopped_syncer_neither_calls_nor_writes() {
        let (base, srv) = blocking_server().await;
        let (st, _dir) = open_store();
        let s = Arc::new(Syncer::new(
            client_with(session_at(&base, account_a())),
            st.clone(),
        ));

        // 引导卡在服务器上时停用; 回来的结果不能落库。
        let syncing = {
            let s = s.clone();
            tokio::spawn(async move { s.sync_mail("a").await })
        };
        srv.blocked.notified().await;
        tokio::time::timeout(Duration::from_secs(5), s.close())
            .await
            .expect("close waited for a request, not just for writes");
        srv.release.notify_one();
        match syncing.await.unwrap() {
            Err(SyncError::Stopped) => {}
            other => panic!("sync_mail after close = {other:?}, want 1106"),
        }
        assert!(
            st.emails_by_mailbox("a", "inbox", 10, 0)
                .unwrap()
                .is_empty()
        );

        srv.calls.lock().unwrap().clear();
        match s.mark_read("a", &["m1".into()], true).await {
            Err(err) => assert_eq!(err.code(), 1106),
            Ok(()) => panic!("mark_read after close succeeded"),
        }
        assert!(
            srv.calls.lock().unwrap().is_empty(),
            "stopped syncer sent requests"
        );
    }

    // 同步循环被丢弃 (会话停掉) 时推送连接立即断开, 服务器上不留连接。
    #[tokio::test]
    async fn test_run_releases_push_stream_on_cancel() {
        let (base, srv) = blocking_server().await;
        srv.release.notify_one(); // 首轮同步的 Email/query 直接放行
        let (st, _dir) = open_store();
        let s = Arc::new(Syncer::new(client_with(session_at(&base, account_a())), st));
        let running = {
            let s = s.clone();
            tokio::spawn(async move { s.run().await })
        };
        let streams = srv.streams.clone();
        let wait = |want_open: bool| {
            let streams = streams.clone();
            async move {
                for _ in 0..500 {
                    if (streams.load(Ordering::SeqCst) > 0) == want_open {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("push stream open = {} never reached", want_open);
            }
        };
        wait(true).await;
        running.abort();
        let _ = running.await;
        wait(false).await;
    }
}
