//! 内核与原生壳之间的双向通道 (Go 版 `mobile_callbacks.go`)。
//!
//! - 事件: 内核经 [`Native::emit`] 推给原生壳, 再由插件交给界面 (`lib/native-bridge.ts`)。
//! - 宿主请求: 内核需要原生能力 (文件选择、打开链接、通知、凭据等) 时经 [`Native::host`] 发出,
//!   原生壳处理完以同一 id 调 `CzlHostReply` / `Native.hostReply`, 由 [`Bridge::deliver`] 交给等待者。
//!   **每个请求原生壳都必须答复一次**, 否则发起方一直等 (同 Go 版, 对话框可能开着很久, 不设超时)。
//!
//! 请求类型 (kind) 与 iOS 壳的 `HostHandler.swift`、Android 壳的 `HostHandler.java` 一一对应, 改动各端一起改。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};

use czlmail_core::AppError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 原生壳注册的回调 (C 函数指针或 JNI)。实现不能阻塞太久: 内核在同步与写操作的路径上调用。
/// 原生壳可以在 [`Native::host`] 返回之前就答复 (Android 的凭据请求在回调线程上直接答复)。
pub(crate) trait Native: Send + Sync {
    /// 事件推给界面: `args` 是参数数组的 JSON (与 Wails `EventsEmit` 的可变参数一致)。
    fn emit(&self, name: &str, args: &str);
    /// 向原生壳发起请求: `payload` 是 JSON。
    fn host(&self, id: i64, kind: &str, payload: &str);
}

/// 宿主请求的错误。
#[derive(Debug, thiserror::Error)]
pub(crate) enum HostError {
    /// 原生壳还没注册回调 (内核没启动)。
    #[error("native shell not ready")]
    Unavailable,
    /// 原生壳答复的错误, 原样是 `<码> <英文>` (如 `2265 unsupported url`)。
    #[error("{0}")]
    Native(String),
    /// 答复不是约定的 JSON, 或结果的形状不对。
    #[error("malformed native reply")]
    Malformed,
    /// 等待者还在, 答复的通道却断了 (原生壳不会这样, 只防万一)。
    #[error("native reply lost")]
    Lost,
}

impl HostError {
    /// 与 Go 版相同的码: 2261 原生壳没准备好, 2262 答复格式不对; 原生壳的错误取文本开头的码。
    pub(crate) fn code(&self) -> u16 {
        match self {
            Self::Unavailable | Self::Lost => 2261,
            Self::Malformed => 2262,
            Self::Native(text) => leading_code(text).unwrap_or(2266),
        }
    }
}

impl From<HostError> for AppError {
    fn from(err: HostError) -> Self {
        match err {
            // 原生壳的文本本来就是 `<码> <英文>`, 拆开后原样交给界面。
            HostError::Native(text) => match text.split_once(' ') {
                Some((code, rest)) if leading_code(&text).is_some() => {
                    AppError::new(code.parse().unwrap_or(2266), rest)
                }
                _ => AppError::new(2266, text),
            },
            other => {
                let code = other.code();
                AppError::new(code, other.to_string())
            }
        }
    }
}

/// `"2265 unsupported url"` 开头的数字码。
fn leading_code(text: &str) -> Option<u16> {
    let digits = text.split(' ').next()?;
    if digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
        digits.parse().ok()
    } else {
        None
    }
}

/// 原生壳对一次请求的答复 (Go 版 `hostReply`)。
#[derive(Debug, Default, Deserialize)]
struct Reply {
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: String,
}

impl Reply {
    fn into_result(self) -> Result<Value, HostError> {
        if self.error.is_empty() {
            Ok(self.result)
        } else {
            Err(HostError::Native(self.error))
        }
    }
}

/// 等答复的一方。
enum Waiter {
    /// 同步调用方 (凭据、打开文件) 在自己的线程上等。
    Blocking(mpsc::SyncSender<Reply>),
    /// 异步调用方 (对话框)。
    Async(tokio::sync::oneshot::Sender<Reply>),
    /// 不等结果 (通知、角标、打开链接): 失败只记日志, 同 Go 版里这些调用点的 `go func() {...}`。
    Log(&'static str),
}

/// 事件与宿主请求的通道。进程里只有一个 ([`BRIDGE`])。
pub(crate) struct Bridge {
    native: OnceLock<Arc<dyn Native>>,
    next: AtomicI64,
    pending: Mutex<BTreeMap<i64, Waiter>>,
}

/// 全进程共用的通道: C ABI 与 JNI 的入口都是无状态的函数, 只能经静态量找到它。
pub(crate) static BRIDGE: Bridge = Bridge::new();

impl Bridge {
    pub(crate) const fn new() -> Self {
        Self {
            native: OnceLock::new(),
            next: AtomicI64::new(0),
            pending: Mutex::new(BTreeMap::new()),
        }
    }

    /// 注册原生壳的回调。只认第一次 (内核只启动一次), 之后的返回 `false`。
    pub(crate) fn set_native(&self, native: Arc<dyn Native>) -> bool {
        self.native.set(native).is_ok()
    }

    fn native(&self) -> Option<&Arc<dyn Native>> {
        self.native.get()
    }

    /// 推一个事件给界面; 原生壳还没注册时丢弃 (页面加载前的事件没有监听者)。
    pub(crate) fn emit(&self, name: &str, args: &str) {
        if let Some(native) = self.native() {
            native.emit(name, args);
        }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, BTreeMap<i64, Waiter>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 登记等待者并把请求交给原生壳, 返回请求 id。回调在锁外执行。
    fn send(&self, kind: &str, payload: &impl Serialize, waiter: Waiter) -> Result<i64, HostError> {
        let Some(native) = self.native() else {
            return Err(HostError::Unavailable);
        };
        let body = serde_json::to_string(payload).map_err(|err| {
            tracing::error!(%err, kind, "encode host request");
            HostError::Malformed
        })?;
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.pending().insert(id, waiter);
        native.host(id, kind, &body);
        Ok(id)
    }

    /// 发请求并在当前线程等答复 (Go 版 `hostRequest`, ctx 不会结束)。
    /// 在多线程 tokio 运行时的工作线程上调用时让出该线程 (`block_in_place`), 不卡住别的任务。
    pub(crate) fn request_blocking(
        &self,
        kind: &str,
        payload: &impl Serialize,
    ) -> Result<Value, HostError> {
        let (tx, rx) = mpsc::sync_channel(1);
        let id = self.send(kind, payload, Waiter::Blocking(tx))?;
        let wait = || rx.recv();
        let reply = match tokio::runtime::Handle::try_current() {
            Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(wait)
            }
            _ => wait(),
        };
        match reply {
            Ok(reply) => reply.into_result(),
            Err(_) => {
                self.pending().remove(&id);
                Err(HostError::Lost)
            }
        }
    }

    /// 发请求并异步等答复。调用方放弃等待 (future 被丢弃) 时撤掉等待者, 迟到的答复被丢弃。
    pub(crate) async fn request(
        &self,
        kind: &str,
        payload: &impl Serialize,
    ) -> Result<Value, HostError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let id = self.send(kind, payload, Waiter::Async(tx))?;
        let guard = Forget { bridge: self, id };
        let reply = rx.await;
        drop(guard);
        reply.map_err(|_| HostError::Lost)?.into_result()
    }

    /// 发请求不等结果, 失败只记日志。
    pub(crate) fn fire(&self, kind: &'static str, payload: &impl Serialize) {
        if let Err(err) = self.send(kind, payload, Waiter::Log(kind)) {
            tracing::debug!(%err, kind, "host request");
        }
    }

    /// 原生壳答复了 id 号请求 (Go 版 `deliverHostReply`)。等待者已放弃时丢弃。
    pub(crate) fn deliver(&self, id: i64, raw: &str) {
        let reply = serde_json::from_str::<Reply>(raw).unwrap_or_else(|err| {
            tracing::warn!(%err, id, "malformed native reply");
            Reply {
                error: "2262 malformed native reply".to_owned(),
                ..Reply::default()
            }
        });
        let Some(waiter) = self.pending().remove(&id) else {
            return;
        };
        match waiter {
            Waiter::Blocking(tx) => {
                let _ = tx.send(reply);
            }
            Waiter::Async(tx) => {
                let _ = tx.send(reply);
            }
            Waiter::Log(kind) => {
                if !reply.error.is_empty() {
                    tracing::debug!(kind, error = %reply.error, "host request failed");
                }
            }
        }
    }
}

/// 异步等待被放弃时撤掉登记。
struct Forget<'a> {
    bridge: &'a Bridge,
    id: i64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.bridge.pending().remove(&self.id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    /// 记下收到的事件与请求; `auto` 里有的请求类型在回调里直接答复 (同 Android 的凭据请求)。
    #[derive(Default)]
    pub(crate) struct Recorder {
        pub(crate) events: Mutex<Vec<(String, String)>>,
        pub(crate) requests: Mutex<Vec<(i64, String, String)>>,
        pub(crate) auto: Mutex<HashMap<String, String>>,
        pub(crate) bridge: OnceLock<&'static Bridge>,
    }

    impl Native for Recorder {
        fn emit(&self, name: &str, args: &str) {
            self.events
                .lock()
                .unwrap()
                .push((name.to_owned(), args.to_owned()));
        }

        fn host(&self, id: i64, kind: &str, payload: &str) {
            self.requests
                .lock()
                .unwrap()
                .push((id, kind.to_owned(), payload.to_owned()));
            let auto = self.auto.lock().unwrap().get(kind).cloned();
            if let (Some(reply), Some(bridge)) = (auto, self.bridge.get()) {
                bridge.deliver(id, &reply);
            }
        }
    }

    /// 一个独立的通道与记录器 (测试之间不共用全局的 [`BRIDGE`])。
    pub(crate) fn bridge_with(auto: &[(&str, &str)]) -> (&'static Bridge, Arc<Recorder>) {
        let bridge: &'static Bridge = Box::leak(Box::new(Bridge::new()));
        let recorder = Arc::new(Recorder::default());
        for (kind, reply) in auto {
            recorder
                .auto
                .lock()
                .unwrap()
                .insert((*kind).to_owned(), (*reply).to_owned());
        }
        let _ = recorder.bridge.set(bridge);
        assert!(bridge.set_native(recorder.clone()));
        (bridge, recorder)
    }

    #[test]
    fn request_without_native_is_unavailable() {
        let bridge = Bridge::new();
        let err = bridge.request_blocking("saveDir", &json!({})).unwrap_err();
        assert_eq!(err.code(), 2261);
        // 事件被丢弃, 不报错。
        bridge.emit("mail:changed", "[]");
    }

    #[test]
    fn blocking_request_answered_inline() {
        let (bridge, rec) = bridge_with(&[("saveDir", r#"{"result":"/data/dl"}"#)]);
        let out = bridge.request_blocking("saveDir", &json!({})).unwrap();
        assert_eq!(out, json!("/data/dl"));
        let requests = rec.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1, "saveDir");
        assert_eq!(requests[0].2, "{}");
        drop(requests);
        assert!(bridge.pending().is_empty());
    }

    #[test]
    fn native_error_text_keeps_code() {
        let (bridge, _rec) = bridge_with(&[("openURL", r#"{"error":"2265 unsupported url"}"#)]);
        let err = bridge
            .request_blocking("openURL", &json!({"url": "javascript:x"}))
            .unwrap_err();
        assert_eq!(err.code(), 2265);
        let app: AppError = err.into();
        assert_eq!(app.to_string(), "2265 unsupported url");
    }

    #[test]
    fn malformed_reply_is_2262() {
        let (bridge, _rec) = bridge_with(&[("badge", "not json")]);
        let err = bridge
            .request_blocking("badge", &json!({"count": 1}))
            .unwrap_err();
        assert_eq!(err.code(), 2262);
        assert_eq!(
            AppError::from(err).to_string(),
            "2262 malformed native reply"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn async_request_waits_for_later_reply() {
        let (bridge, rec) = bridge_with(&[]);
        let task = tokio::spawn(async move { bridge.request("pickFiles", &json!({})).await });
        // 等请求发出, 再从"原生壳"答复。
        let id = loop {
            if let Some(r) = rec.requests.lock().unwrap().first() {
                break r.0;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };
        bridge.deliver(id, r#"{"result":["/tmp/a.eml"]}"#);
        assert_eq!(task.await.unwrap().unwrap(), json!(["/tmp/a.eml"]));
        assert!(bridge.pending().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn abandoned_request_is_forgotten() {
        let (bridge, rec) = bridge_with(&[]);
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            bridge.request("pickFiles", &json!({})),
        )
        .await;
        assert!(waited.is_err());
        assert!(bridge.pending().is_empty());
        // 迟到的答复被丢弃。
        let id = rec.requests.lock().unwrap()[0].0;
        bridge.deliver(id, r#"{"result":[]}"#);
    }

    #[test]
    fn fire_and_forget_logs_only() {
        let (bridge, rec) = bridge_with(&[("notify", r#"{"error":"2266 nope"}"#)]);
        bridge.fire("notify", &json!({"title": "t"}));
        assert_eq!(rec.requests.lock().unwrap().len(), 1);
        assert!(bridge.pending().is_empty());
    }

    #[test]
    fn ids_are_unique() {
        let (bridge, rec) = bridge_with(&[("badge", "{}")]);
        bridge.request_blocking("badge", &json!({})).unwrap();
        bridge.request_blocking("badge", &json!({})).unwrap();
        let requests = rec.requests.lock().unwrap();
        assert_ne!(requests[0].0, requests[1].0);
    }
}
