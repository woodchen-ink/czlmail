//! 调用 OpenAI 兼容的 Responses API (POST {base}/v1/responses), 流式取回文本 (Go `api_ai.go` 的请求部分)。
//!
//! 思考档位 (reasoning.effort) 的发送与回退见 [`effort_chain`]; 走通的那一档按 服务器+模型+设置 记在内存里。
//! 取消与超时由调用方丢弃这个 future 实现 (Go 里是 ctx), 这里不管。

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use reqwest::{
    StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::AppError;

/// 非流式响应与单行事件的上限 (Go `io.LimitReader(…, 4<<20)` 与 Scanner 的缓冲上限)。
const MAX_BODY: usize = 4 << 20;
/// 出错响应只读前 2000 字节。
const MAX_ERROR_BODY: usize = 2000;

/// AI 请求的错误。`Display` 与 Go 版给界面的文字相同 (`ai:stream` 的 error 字段原样显示)。
#[derive(Debug, thiserror::Error)]
pub(crate) enum AiError {
    #[error("2300 base URL must start with http:// or https://")]
    BadBaseUrl,
    #[error("2301 save api key to system keychain")]
    SaveKey(#[source] crate::keychain::KeychainError),
    #[error("2301 delete api key")]
    DeleteKey(#[source] crate::keychain::KeychainError),
    #[error("2302 AI is not configured")]
    NotConfigured,
    #[error("2302 AI API key is not set")]
    NoKey,
    #[error("2303 unknown AI task {0:?}")]
    UnknownTask(String),
    #[error("2304 AI request failed")]
    Request(#[source] reqwest::Error),
    /// 上游的错误说明原样带给用户: 「该模型始终思考, 请使用 low、high 或 max」这类话只有它说得清。
    #[error("2305 AI API returned HTTP {status}: {message}")]
    Status { status: u16, message: String },
    #[error("2306 AI error: {0}")]
    Stream(String),
    #[error("2307 unexpected AI response")]
    Decode(#[source] serde_json::Error),
    #[error("2308 invalid translation segments")]
    Segments,
    #[error("2309 AI returned no text (the model may have spent the reply on its reasoning)")]
    NoOutput,
    #[error("2304 AI stream interrupted")]
    Interrupted(#[source] Option<reqwest::Error>),
    /// 用户中止 (Go 的 `context.Canceled`, 界面收到的文字相同)。
    #[error("context canceled")]
    Canceled,
    /// 超时 (Go 的 `context.DeadlineExceeded`)。
    #[error("context deadline exceeded")]
    Timeout,
}

impl AiError {
    pub(crate) fn code(&self) -> u16 {
        match self {
            Self::BadBaseUrl => 2300,
            Self::SaveKey(_) | Self::DeleteKey(_) => 2301,
            Self::NotConfigured | Self::NoKey => 2302,
            Self::UnknownTask(_) => 2303,
            Self::Request(_) | Self::Interrupted(_) | Self::Canceled | Self::Timeout => 2304,
            Self::Status { .. } => 2305,
            Self::Stream(_) => 2306,
            Self::Decode(_) => 2307,
            Self::Segments => 2308,
            Self::NoOutput => 2309,
        }
    }
}

impl From<AiError> for AppError {
    fn from(err: AiError) -> Self {
        if let Some(cause) = std::error::Error::source(&err) {
            tracing::warn!(error = %err, %cause, "ai");
        }
        let text = err.to_string();
        let code = err.code();
        // Display 以码开头 (同 Go 的 error 文字); 码之后的部分作为 message。
        let message = text
            .strip_prefix(&format!("{code} "))
            .map_or_else(|| text.clone(), str::to_owned);
        AppError::new(code, message)
    }
}

/// 一次 Responses API 调用的参数。
pub(crate) struct AiCall<'a> {
    pub(crate) base_url: &'a str,
    pub(crate) model: &'a str,
    pub(crate) key: &'a str,
    /// 设置里的思考档位 (auto / none / low …)。
    pub(crate) reasoning: &'a str,
    pub(crate) instructions: &'a str,
    pub(crate) input: &'a str,
}

/// 记住每个 服务器+模型+设置 实际走通的那一档 (Go 的 `aiEffortPick`), 避免每次都从头试。
#[derive(Default)]
pub(crate) struct EffortMemo(Mutex<HashMap<String, usize>>);

impl EffortMemo {
    fn get(&self, key: &str) -> usize {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    fn set(&self, key: String, i: usize) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, i);
    }
}

/// 收敛历史写法: 0.1.18 短暂用过 off 表示"不带这个参数", 现在叫 auto。
pub(crate) fn normalize_effort(v: &str) -> String {
    let v = v.trim();
    if v == "off" {
        "auto".to_owned()
    } else {
        v.to_owned()
    }
}

/// 这次要依次尝试的 reasoning.effort 档位, 空字符串表示不带这个参数。
///
/// auto 就是不带参数: 思考与否由模型 (或中转的路由) 自己决定。
/// none 是"别思考", 但能不能关得看模型 —— 同一个模型名在中转后面还可能落到不同上游,
/// 各家实现参差不齐: 实测 glm-5.3-flash 的一条上游直接回「该模型始终思考，不支持关闭思考；
/// 请使用 low、high 或 max」, 另一条收下 none 却把整段思维链当正文吐出来。
/// 所以选 none 时关不掉 (报错, 或者思考完正文是空的) 就退回不带参数, 不至于整个功能不可用。
/// 点名中间档的照发不换 —— 否则用户看不出自己选的档位到底生没生效。
pub(crate) fn effort_chain(setting: &str) -> Vec<String> {
    match normalize_effort(setting).as_str() {
        "" | "auto" => vec![String::new()],
        "none" => vec!["none".to_owned(), String::new()],
        _ => vec![setting.to_owned()],
    }
}

/// 允许用户填到根地址、/v1 或完整的 /v1/responses。
pub(crate) fn endpoint(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/responses") {
        base.to_owned()
    } else if base.ends_with("/v1") {
        format!("{base}/responses")
    } else {
        format!("{base}/v1/responses")
    }
}

/// 调用 Responses API。优先流式; 服务端不支持流式时按普通 JSON 解析一次性回调。
/// 设置的档位关不掉 (400 / 422 或正文为空) 时按 [`effort_chain`] 换下一档重试。
pub(crate) async fn call_responses(
    client: &reqwest::Client,
    memo: &EffortMemo,
    call: &AiCall<'_>,
    on_delta: &mut (dyn FnMut(&str) + Send),
) -> Result<(), AiError> {
    let chain = effort_chain(call.reasoning);
    let key = format!("{}|{}|{}", call.base_url, call.model, call.reasoning);
    let mut i = memo.get(&key);
    if i >= chain.len() {
        i = 0;
    }
    loop {
        let effort = chain.get(i).map_or("", String::as_str);
        match post_responses(client, call, effort, on_delta).await {
            Ok(()) => {
                memo.set(key, i);
                return Ok(());
            }
            Err((err, retry)) => {
                if !retry || i + 1 >= chain.len() {
                    return Err(err);
                }
            }
        }
        i += 1;
    }
}

/// 发一次请求。错误旁的布尔为真表示服务端嫌参数不对 (HTTP 400/422) 或正文是空的,
/// 调用方可以换一档思考参数重试 —— 此时还没有向界面吐过任何内容。
async fn post_responses(
    client: &reqwest::Client,
    call: &AiCall<'_>,
    effort: &str,
    on_delta: &mut (dyn FnMut(&str) + Send),
) -> Result<(), (AiError, bool)> {
    let mut payload = Map::new();
    payload.insert("model".into(), call.model.into());
    payload.insert("instructions".into(), call.instructions.into());
    payload.insert("input".into(), call.input.into());
    payload.insert("stream".into(), true.into());
    if !effort.is_empty() {
        payload.insert("reasoning".into(), serde_json::json!({ "effort": effort }));
    }
    let mut resp = client
        .post(endpoint(call.base_url))
        .header(AUTHORIZATION, format!("Bearer {}", call.key))
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream")
        .body(Value::Object(payload).to_string())
        .send()
        .await
        .map_err(|e| (AiError::Request(e), false))?;
    let can_retry = !effort.is_empty();

    if resp.status() != StatusCode::OK {
        let status = resp.status();
        let body = read_limited(&mut resp, MAX_ERROR_BODY)
            .await
            .unwrap_or_default();
        let bad_param = can_retry
            && (status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY);
        return Err((
            AiError::Status {
                status: status.as_u16(),
                message: api_error_message(&body),
            },
            bad_param,
        ));
    }

    let streaming = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("event-stream"));
    if !streaming {
        let data = read_limited(&mut resp, MAX_BODY)
            .await
            .map_err(|e| (AiError::Interrupted(Some(e)), false))?;
        let text = response_text(&data).map_err(|e| (e, false))?;
        if text.trim().is_empty() {
            return Err((AiError::NoOutput, can_retry));
        }
        on_delta(&text);
        return Ok(());
    }

    let mut wrote = false;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| (AiError::Interrupted(Some(e)), false))?;
        let Some(chunk) = chunk else {
            // 流结束时最后一行可能没有换行。
            if !buf.is_empty() {
                let line = std::mem::take(&mut buf);
                if let Some(done) = handle_line(&line, &mut wrote, on_delta) {
                    return finish(done, wrote, can_retry);
                }
            }
            break;
        };
        buf.extend_from_slice(&chunk);
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            if let Some(done) = handle_line(&line, &mut wrote, on_delta) {
                return finish(done, wrote, can_retry);
            }
        }
        if buf.len() > MAX_BODY {
            // 单行超长 (Go 的 bufio.ErrTooLong)。
            return Err((AiError::Interrupted(None), false));
        }
    }
    if !wrote {
        return Err((AiError::NoOutput, can_retry));
    }
    Ok(())
}

/// 流里一行事件的处理结果: 结束 (成功或失败)。
enum Done {
    Completed,
    Failed(String),
}

fn finish(done: Done, wrote: bool, can_retry: bool) -> Result<(), (AiError, bool)> {
    match done {
        Done::Failed(msg) => Err((AiError::Stream(msg), false)),
        // 全部输出都进了思考通道, 正文是空的。换一档 reasoning 再来一次。
        Done::Completed if !wrote => Err((AiError::NoOutput, can_retry)),
        Done::Completed => Ok(()),
    }
}

#[derive(Deserialize)]
struct StreamEvent {
    #[serde(
        default,
        rename = "type",
        deserialize_with = "crate::gojson::null_default"
    )]
    kind: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    delta: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    message: String,
}

/// 处理一行 SSE: 只看 `data:` 行; 解析不了的跳过。
fn handle_line(
    raw: &[u8],
    wrote: &mut bool,
    on_delta: &mut (dyn FnMut(&str) + Send),
) -> Option<Done> {
    let line = String::from_utf8_lossy(raw);
    let line = line.trim_end_matches(['\n', '\r']);
    let payload = line.strip_prefix("data:")?.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    let ev: StreamEvent = serde_json::from_str(payload).ok()?;
    match ev.kind.as_str() {
        "response.output_text.delta" => {
            if !ev.delta.is_empty() {
                *wrote = true;
                on_delta(&ev.delta);
            }
            None
        }
        "response.failed" | "error" => {
            let msg = if ev.message.is_empty() {
                api_error_message(payload.as_bytes())
            } else {
                ev.message
            };
            Some(Done::Failed(msg))
        }
        "response.completed" | "response.done" => Some(Done::Completed),
        _ => None,
    }
}

async fn read_limited(
    resp: &mut reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, reqwest::Error> {
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        let room = limit.saturating_sub(data.len());
        data.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        if data.len() >= limit {
            break;
        }
    }
    Ok(data)
}

#[derive(Deserialize, Default)]
struct ResponseBody {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    output_text: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    output: Vec<OutputItem>,
}

#[derive(Deserialize, Default)]
struct OutputItem {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    content: Vec<OutputContent>,
}

#[derive(Deserialize, Default)]
struct OutputContent {
    #[serde(
        default,
        rename = "type",
        deserialize_with = "crate::gojson::null_default"
    )]
    kind: String,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    text: String,
}

/// 从非流式 Responses API 结果里取出文本。
pub(crate) fn response_text(data: &[u8]) -> Result<String, AiError> {
    let r: ResponseBody = serde_json::from_slice(data).map_err(AiError::Decode)?;
    if !r.output_text.is_empty() {
        return Ok(r.output_text);
    }
    Ok(r.output
        .iter()
        .flat_map(|o| &o.content)
        .filter(|c| c.kind == "output_text" || c.kind == "text")
        .map(|c| c.text.as_str())
        .collect())
}

#[derive(Deserialize, Default)]
struct ApiError {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    error: ApiErrorInner,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    message: String,
}

#[derive(Deserialize, Default)]
struct ApiErrorInner {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    message: String,
}

/// 上游错误响应里的说明; 不是 JSON 时取原文前 300 字。
pub(crate) fn api_error_message(raw: &[u8]) -> String {
    if let Ok(e) = serde_json::from_slice::<ApiError>(raw) {
        if !e.error.message.is_empty() {
            return e.error.message;
        }
        if !e.message.is_empty() {
            return e.message;
        }
    }
    truncate(&String::from_utf8_lossy(raw), 300)
}

/// 按字符截断, 超长时注明。
pub(crate) fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((at, _)) => format!("{}\n…(truncated)", &s[..at]),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::{
        Router,
        body::Body,
        http::{HeaderMap, StatusCode as AxStatus, header},
        response::Response,
        routing::post,
    };

    use super::*;

    /// 起一个本地假服务器, 收到的请求体与头记下来交给 `respond` 决定回什么。
    async fn serve<F>(respond: F) -> (String, Arc<Mutex<Vec<(HeaderMap, Value)>>>)
    where
        F: Fn(&Value) -> Response + Clone + Send + Sync + 'static,
    {
        let seen: Arc<Mutex<Vec<(HeaderMap, Value)>>> = Arc::default();
        let log = Arc::clone(&seen);
        let app = Router::new().route(
            "/{*path}",
            post(move |headers: HeaderMap, body: String| {
                let respond = respond.clone();
                let log = Arc::clone(&log);
                async move {
                    let v: Value = serde_json::from_str(&body).unwrap_or_default();
                    let resp = respond(&v);
                    log.lock().unwrap().push((headers, v));
                    resp
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (url, seen)
    }

    fn reply(status: u16, content_type: &str, body: impl Into<String>) -> Response {
        Response::builder()
            .status(AxStatus::from_u16(status).unwrap())
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body.into()))
            .unwrap()
    }

    fn effort_of(v: &Value) -> String {
        v["reasoning"]["effort"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    async fn run(url: &str, memo: &EffortMemo, reasoning: &str) -> (Result<(), AiError>, String) {
        let mut out = String::new();
        let call = AiCall {
            base_url: url,
            model: "m",
            key: "k",
            reasoning,
            instructions: "i",
            input: "x",
        };
        let res = call_responses(&reqwest::Client::new(), memo, &call, &mut |d| {
            out.push_str(d)
        })
        .await;
        (res, out)
    }

    #[test]
    fn ai_endpoint() {
        for (input, want) in [
            (
                "https://api.openai.com",
                "https://api.openai.com/v1/responses",
            ),
            (
                "https://api.openai.com/v1",
                "https://api.openai.com/v1/responses",
            ),
            ("https://x.com/v1/responses", "https://x.com/v1/responses"),
            (
                "https://proxy.example.com/openai/v1",
                "https://proxy.example.com/openai/v1/responses",
            ),
        ] {
            assert_eq!(endpoint(input), want, "{input}");
        }
    }

    #[test]
    fn response_text_joins_output_parts() {
        let got = response_text(
            r#"{"output":[{"type":"message","content":[{"type":"output_text","text":"你好"},{"type":"output_text","text":"世界"}]}]}"#.as_bytes(),
        )
        .unwrap();
        assert_eq!(got, "你好世界");
    }

    /// 流式、非流式、错误三种响应。
    #[tokio::test]
    async fn call_responses_kinds() {
        let (stream, seen) = serve(|_| {
            let mut body = String::new();
            for d in ["Hel", "lo"] {
                body.push_str(&format!(
                    "event: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"{d}\"}}\n\n"
                ));
            }
            body.push_str("data: {\"type\":\"response.completed\"}\n\n");
            reply(200, "text/event-stream", body)
        })
        .await;
        let memo = EffortMemo::default();
        let (res, out) = run(&stream, &memo, "none").await;
        assert!(res.is_ok() && out == "Hello", "{res:?} {out}");
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen[0].0["authorization"], "Bearer k");
        }

        let (plain, _) =
            serve(|_| reply(200, "application/json", r#"{"output_text":"整段"}"#)).await;
        let (res, out) = run(&plain, &memo, "none").await;
        assert!(res.is_ok() && out == "整段", "{res:?} {out}");

        let (failing, _) = serve(|_| {
            reply(
                401,
                "application/json",
                r#"{"error":{"message":"bad key"}}"#,
            )
        })
        .await;
        let (res, _) = run(&failing, &memo, "none").await;
        let err = res.unwrap_err();
        assert_eq!(err.to_string(), "2305 AI API returned HTTP 401: bad key");
    }

    /// 请求打到 /v1/responses。
    #[tokio::test]
    async fn call_responses_path() {
        let paths: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = Arc::clone(&paths);
        let app = Router::new().fallback(move |uri: axum::http::Uri| {
            let log = Arc::clone(&log);
            async move {
                log.lock().unwrap().push(uri.path().to_owned());
                reply(200, "application/json", r#"{"output_text":"ok"}"#)
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (res, _) = run(&url, &EffortMemo::default(), "auto").await;
        assert!(res.is_ok());
        assert_eq!(*paths.lock().unwrap(), vec!["/v1/responses"]);
    }

    /// 关闭思考: 默认带 reasoning.effort=none; 上游嫌参数不对时逐级退回, 最后不带该参数。
    #[tokio::test]
    async fn call_responses_thinking_fallback() {
        let (url, seen) = serve(|v| {
            if effort_of(v).is_empty() {
                reply(200, "application/json", r#"{"output_text":"好"}"#)
            } else {
                reply(
                    400,
                    "application/json",
                    r#"{"error":{"message":"Unsupported parameter: reasoning.effort"}}"#,
                )
            }
        })
        .await;
        let memo = EffortMemo::default();
        let (res, out) = run(&url, &memo, "none").await;
        assert!(res.is_ok() && out == "好", "{res:?} {out}");
        let efforts: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, v)| effort_of(v))
            .collect();
        assert_eq!(efforts, vec!["none", ""]);

        // 记住能用的那一档, 后面的调用直接不带参数。
        seen.lock().unwrap().clear();
        let (res, _) = run(&url, &memo, "none").await;
        assert!(res.is_ok());
        let efforts: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, v)| effort_of(v))
            .collect();
        assert_eq!(efforts, vec![""]);
    }

    /// 支持关闭思考的服务端只收到一次请求, 参数是 none。
    #[tokio::test]
    async fn call_responses_thinking_off() {
        let (url, seen) =
            serve(|_| reply(200, "application/json", r#"{"output_text":"ok"}"#)).await;
        let (res, _) = run(&url, &EffortMemo::default(), "none").await;
        assert!(res.is_ok());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1["reasoning"], serde_json::json!({"effort":"none"}));
    }

    /// 翻译与写作用各自的档位; auto 才自动退回, 点了名的档位照发不换。
    #[test]
    fn effort_chains() {
        for (setting, want) in [
            ("auto", vec![""]),
            ("", vec![""]),
            ("off", vec![""]), // 0.1.18 的老写法
            ("low", vec!["low"]),
            ("none", vec!["none", ""]),
            ("max", vec!["max"]),
        ] {
            assert_eq!(effort_chain(setting), want, "{setting:?}");
        }
    }

    /// 上游收下了 effort=none 却把输出全花在思考上、正文一个字没有: 当作这一档不可用, 不带参数重来。
    #[tokio::test]
    async fn call_responses_empty_output_falls_back() {
        let (url, seen) = serve(|v| {
            let body = if effort_of(v).is_empty() {
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"答案\"}\n\ndata: {\"type\":\"response.completed\"}\n\n"
            } else {
                "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"想了半天\"}\n\ndata: {\"type\":\"response.completed\"}\n\n"
            };
            reply(200, "text/event-stream", body)
        })
        .await;
        let (res, out) = run(&url, &EffortMemo::default(), "none").await;
        assert!(res.is_ok() && out == "答案", "{res:?} {out}");
        let efforts: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, v)| effort_of(v))
            .collect();
        assert_eq!(efforts, vec!["none", ""]);

        // 点名中间档时不退回, 空正文直接报错 —— 用户才看得出自己选的档位没生效。
        seen.lock().unwrap().clear();
        let (res, _) = run(&url, &EffortMemo::default(), "low").await;
        assert_eq!(res.unwrap_err().code(), 2309);
        let efforts: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, v)| effort_of(v))
            .collect();
        assert_eq!(efforts, vec!["low"]);
    }

    /// 流里报错: 2306 带上上游的说明, 不重试。
    #[tokio::test]
    async fn stream_error_event() {
        let (url, seen) = serve(|_| {
            reply(
                200,
                "text/event-stream",
                "data: {\"type\":\"error\",\"message\":\"quota exceeded\"}\r\n\r\n",
            )
        })
        .await;
        let (res, _) = run(&url, &EffortMemo::default(), "none").await;
        let err = res.unwrap_err();
        assert_eq!(err.to_string(), "2306 AI error: quota exceeded");
        assert_eq!(seen.lock().unwrap().len(), 1);
        let app: AppError = err.into();
        assert_eq!(
            (app.code, app.message.as_str()),
            (2306, "AI error: quota exceeded")
        );
    }

    #[test]
    fn truncate_counts_characters() {
        assert_eq!(truncate("你好世界", 4), "你好世界");
        assert_eq!(truncate("你好世界", 2), "你好\n…(truncated)");
        assert_eq!(api_error_message(br#"{"message":"m"}"#), "m");
        assert_eq!(api_error_message(b"plain"), "plain");
    }
}
