//! 让一个会话同时在途的 JMAP API 请求不超过服务器公布的 maxConcurrentRequests (Go 版 `internal/jmaplimit`)。
//!
//! 超出上限时服务器直接回 400 (urn:ietf:params:jmap:error:limit), 不排队 (RFC 8620 §3.6.1)。
//! 重新读会话、连上后的全账号同步会同时发出好几个请求, 名额又按服务器上的用户计,
//! 同一个人的另一台设备或另一个客户端也占着名额, 所以本机先排队, 服务器仍说超限时稍等重试几次。
//! 只管 API 请求: 推送是长连接, 上传下载另有限额, 都不经过这里的名额 (客户端只在发 API 请求时取名额)。

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::oneshot;

/// 服务器没有公布上限时的并发数 (RFC 8620 建议至少 4)。
pub(crate) const DEFAULT_MAX: usize = 4;

/// 服务器回超限后最多重试的次数。
pub(crate) const MAX_RETRIES: u32 = 3;

/// 判断 400 是不是「同时进行的请求太多」。
pub(crate) fn is_concurrency_limit(content_type: &str, body: &[u8]) -> bool {
    if !content_type.contains("json") {
        return false;
    }
    #[derive(Deserialize)]
    struct Problem {
        #[serde(rename = "type", default)]
        problem_type: String,
        #[serde(default)]
        limit: String,
    }
    serde_json::from_slice::<Problem>(body).is_ok_and(|p| {
        p.problem_type == "urn:ietf:params:jmap:error:limit" && p.limit == "maxConcurrentRequests"
    })
}

/// 按先来后到分配的名额; 上限每次取用时传入, 会话换了上限也能跟着变。
pub(crate) struct Limiter {
    state: Mutex<State>,
    /// 退避的起点, 测试里设成 0 不等。
    backoff_unit: Duration,
}

#[derive(Default)]
struct State {
    active: usize,
    waiters: VecDeque<Waiter>,
    next_id: u64,
}

struct Waiter {
    id: u64,
    grant: oneshot::Sender<()>,
}

/// 占着的一个名额, 丢弃时交还。响应体读完才丢: 服务器写完响应才算这个请求结束。
pub(crate) struct Permit<'a> {
    limiter: &'a Limiter,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.limiter.release();
    }
}

/// 排队中的等待; 取消 (future 被丢弃) 时把自己从队里摘掉。
struct Queued<'a> {
    limiter: &'a Limiter,
    id: u64,
    granted: bool,
}

impl Drop for Queued<'_> {
    fn drop(&mut self) {
        if self.granted {
            return;
        }
        let mut state = self.limiter.lock();
        if let Some(pos) = state.waiters.iter().position(|w| w.id == self.id) {
            state.waiters.remove(pos);
            return;
        }
        drop(state);
        // 取消的同时已经被分到了名额: 交还给下一个。
        self.limiter.release();
    }
}

impl Limiter {
    pub(crate) fn new() -> Self {
        Self::with_backoff(Duration::from_millis(500))
    }

    pub(crate) fn with_backoff(backoff_unit: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            backoff_unit,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // 锁内只做计数与队列操作, 不会在持锁时 panic; 万一中毒也照常用里面的数据。
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 取一个名额, 满了就排队。`max` 为 0 时按 [`DEFAULT_MAX`]。
    pub(crate) async fn acquire(&self, max: usize) -> Permit<'_> {
        let max = if max == 0 { DEFAULT_MAX } else { max };
        let (id, granted) = {
            let mut state = self.lock();
            if state.active < max && state.waiters.is_empty() {
                state.active += 1;
                return Permit { limiter: self };
            }
            let (tx, rx) = oneshot::channel();
            let id = state.next_id;
            state.next_id += 1;
            state.waiters.push_back(Waiter { id, grant: tx });
            (id, rx)
        };
        // 声明在 granted 之后: future 被丢弃时先摘队 (此时接收端还在), 再丢接收端。
        let mut queued = Queued {
            limiter: self,
            id,
            granted: false,
        };
        // 发送端只会在 release 里被取出并发送, 或在 Queued::drop 里随摘队丢弃 (那时不再等),
        // 所以这里收到的总是名额; 万一出错也按拿到处理, 名额计数由 release 维护。
        let _ = granted.await;
        queued.granted = true;
        Permit { limiter: self }
    }

    /// 交还一个名额; 有人在等时直接转给排在最前的, active 不变。
    fn release(&self) {
        let mut state = self.lock();
        while let Some(waiter) = state.waiters.pop_front() {
            if waiter.grant.send(()).is_ok() {
                return;
            }
        }
        state.active = state.active.saturating_sub(1);
    }

    /// 第 attempt 次重试前的等待: 0.5 秒起翻倍, 加一点随机, 免得几个请求同时再撞上。
    pub(crate) fn backoff(&self, attempt: u32) -> Duration {
        let d = self.backoff_unit.saturating_mul(1 << attempt.min(16));
        let half = u64::try_from(d.as_nanos() / 2).unwrap_or(u64::MAX);
        let jitter = if half == 0 { 0 } else { fastrand::u64(0..half) };
        d + Duration::from_nanos(jitter)
    }

    #[cfg(test)]
    pub(crate) fn counts(&self) -> (usize, usize) {
        let state = self.lock();
        (state.active, state.waiters.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jmap::test_support::{TestAuth, serve, test_session};
    use crate::jmap::{Client, JmapError};
    use axum::extract::State as AxState;
    use axum::http::{StatusCode, Uri};
    use axum::response::IntoResponse;
    use axum::{Router, routing::post};
    use bytes::Bytes;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI32, Ordering};
    use tokio::sync::Notify;

    const LIMIT_BODY: &str = r#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxConcurrentRequests","status":400}"#;

    fn new_client(api_url: &str, max: u64) -> Client {
        let session = test_session(api_url, "", "", "", max);
        Client::with_session_for_test(
            Arc::new(TestAuth::default()),
            session,
            Limiter::with_backoff(Duration::ZERO),
        )
    }

    async fn post_api(c: &Client) -> Result<Bytes, JmapError> {
        c.post_api_raw(Bytes::from_static(br#"{"using":[],"methodCalls":[]}"#))
            .await
    }

    // 同时在途的 API 请求不超过上限, 多出来的排队, 最后都完成。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_concurrency_cap() {
        #[derive(Default)]
        struct Peak {
            cur: AtomicI32,
            peak: AtomicI32,
        }
        let state = Arc::new(Peak::default());
        let app = Router::new()
            .route(
                "/jmap/api",
                post(|AxState(s): AxState<Arc<Peak>>| async move {
                    let n = s.cur.fetch_add(1, Ordering::SeqCst) + 1;
                    s.peak.fetch_max(n, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    s.cur.fetch_sub(1, Ordering::SeqCst);
                    "{}"
                }),
            )
            .with_state(state.clone());
        let base = serve(app).await;
        let c = new_client(&format!("{base}/jmap/api"), 2);

        let mut tasks = Vec::new();
        for _ in 0..12 {
            let c = c.clone();
            tasks.push(tokio::spawn(async move { post_api(&c).await }));
        }
        for t in tasks {
            t.await.unwrap().unwrap();
        }
        let p = state.peak.load(Ordering::SeqCst);
        assert!(p <= 2, "peak concurrency {p}, want at most 2");
        assert_eq!(c.limiter_counts(), (0, 0));
    }

    // 服务器回超限时重试, 其它 400 原样交回且不重试。
    #[tokio::test]
    async fn test_retry_on_limit() {
        struct Srv {
            calls: AtomicI32,
            fail_first: AtomicI32,
        }
        let srv = Arc::new(Srv {
            calls: AtomicI32::new(0),
            fail_first: AtomicI32::new(2),
        });
        let handler = |AxState(s): AxState<Arc<Srv>>, uri: Uri, body: Bytes| async move {
            assert!(!body.is_empty(), "retried request has no body");
            let n = s.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let problem = [("content-type", "application/problem+json")];
            if uri.path() == "/other" {
                (
                    StatusCode::BAD_REQUEST,
                    problem,
                    r#"{"type":"urn:ietf:params:jmap:error:notRequest","status":400}"#,
                )
                    .into_response()
            } else if n <= s.fail_first.load(Ordering::SeqCst) {
                (StatusCode::BAD_REQUEST, problem, LIMIT_BODY).into_response()
            } else {
                "{}".into_response()
            }
        };
        let app = Router::new()
            .route("/jmap/api", post(handler))
            .route("/other", post(handler))
            .with_state(srv.clone());
        let base = serve(app).await;

        let c = new_client(&format!("{base}/jmap/api"), 4);
        let body = post_api(&c).await.unwrap();
        assert_eq!(&body[..], b"{}");
        assert_eq!(srv.calls.load(Ordering::SeqCst), 3);

        // 一直超限: 重试 MAX_RETRIES 次后把最后的 400 交回。
        srv.calls.store(0, Ordering::SeqCst);
        srv.fail_first.store(100, Ordering::SeqCst);
        match post_api(&c).await {
            Err(JmapError::Http {
                status: 400,
                problem: Some(p),
            }) => assert_eq!(
                p.raw,
                serde_json::from_str::<serde_json::Value>(LIMIT_BODY).unwrap()
            ),
            other => panic!("persistent limit: {other:?}"),
        }
        assert_eq!(srv.calls.load(Ordering::SeqCst), MAX_RETRIES as i32 + 1);

        // 其它 400 不重试, 原样交回。
        let c = new_client(&format!("{base}/other"), 4);
        srv.calls.store(0, Ordering::SeqCst);
        match post_api(&c).await {
            Err(JmapError::Http {
                status: 400,
                problem: Some(p),
            }) => assert!(p.problem_type().unwrap().contains("notRequest")),
            other => panic!("other 400: {other:?}"),
        }
        assert_eq!(srv.calls.load(Ordering::SeqCst), 1);
    }

    // 上传等非 API 请求不占名额; 排队时取消请求立即返回, 名额不泄漏。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_non_api_and_cancel() {
        let release = Arc::new(Notify::new());
        let app = Router::new()
            .route(
                "/jmap/api",
                post(|AxState(r): AxState<Arc<Notify>>| async move {
                    r.notified().await;
                    "{}"
                }),
            )
            .route(
                "/jmap/upload/{account}/",
                post(|| async { r#"{"accountId":"a","blobId":"B","type":"text/plain","size":1}"# }),
            )
            .with_state(release.clone());
        let base = serve(app).await;
        let session = test_session(
            &format!("{base}/jmap/api"),
            &format!("{base}/jmap/upload/{{accountId}}/"),
            "",
            "",
            1,
        );
        let c = Client::with_session_for_test(
            Arc::new(TestAuth::default()),
            session,
            Limiter::with_backoff(Duration::ZERO),
        );

        let first = {
            let c = c.clone();
            tokio::spawn(async move { post_api(&c).await })
        };
        // 等第一个请求占上名额。
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while c.limiter_counts().0 != 1 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "first request never started"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let up = c
            .upload("a", "text/plain", Bytes::from_static(b"x"), Some(1))
            .await;
        assert!(up.is_ok(), "upload blocked by the API limit: {up:?}");

        let queued = tokio::time::timeout(Duration::from_millis(50), post_api(&c)).await;
        assert!(queued.is_err(), "queued request should still be waiting");
        assert_eq!(c.limiter_counts(), (1, 0));

        release.notify_one();
        first.await.unwrap().unwrap();
        assert_eq!(c.limiter_counts(), (0, 0), "slots leaked");
    }

    #[test]
    fn test_concurrency_limit_detection() {
        assert!(is_concurrency_limit(
            "application/problem+json",
            LIMIT_BODY.as_bytes()
        ));
        assert!(!is_concurrency_limit("text/plain", LIMIT_BODY.as_bytes()));
        assert!(!is_concurrency_limit(
            "application/json",
            br#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxSizeRequest"}"#
        ));
    }

    // 名额按先来后到转给排队的, 取消的排队者不占名额。
    #[tokio::test]
    async fn test_slots_fifo_and_cancel() {
        let l = Limiter::with_backoff(Duration::ZERO);
        let a = l.acquire(1).await;
        {
            let waiting = l.acquire(1);
            tokio::pin!(waiting);
            assert!(futures_poll_once(waiting.as_mut()).await.is_none());
            assert_eq!(l.counts(), (1, 1));
        }
        // 排队的被取消后摘掉。
        assert_eq!(l.counts(), (1, 0));
        drop(a);
        assert_eq!(l.counts(), (0, 0));
        assert!(l.backoff(0) < Duration::from_nanos(1));
        let l = Limiter::new();
        let b = l.backoff(1);
        assert!(b >= Duration::from_millis(1000) && b < Duration::from_millis(1500));
    }

    async fn futures_poll_once<F: std::future::Future + Unpin>(f: F) -> Option<F::Output> {
        tokio::time::timeout(Duration::from_millis(10), f)
            .await
            .ok()
    }
}
