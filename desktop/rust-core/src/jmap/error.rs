use serde_json::Value;

use crate::AppError;
use crate::jmap::auth::AuthError;
use crate::jmap::response::MethodError;

pub type JmapResult<T> = Result<T, JmapError>;

/// 访问 JMAP 服务器的错误。
///
/// 码沿用 Go 版同步器给这些失败包的码 (`internal/syncer/errors.go`, 1101–1199 区段):
/// 请求失败 1102、方法错误 1103、响应形状不对 1104、推送流 1105。
/// 调用方按变体判断 (HTTP 状态码、方法错误类型), 不比文字。
#[derive(Debug, thiserror::Error)]
pub enum JmapError {
    #[error("invalid server address")]
    InvalidUrl,
    #[error("jmap request failed")]
    Transport(#[source] reqwest::Error),
    #[error("authorization failed")]
    Auth(#[source] AuthError),
    /// 服务器回了非成功的状态码。会话地址回 401 是凭据被拒, 上层据此区分
    /// 2060 凭据错 / 2061 非 JMAP 地址 / 2063 服务器异常 等 (见 `CLAUDE.md` 登录一节)。
    #[error("unexpected HTTP status")]
    Http {
        status: u16,
        /// JSON 形式的问题详情 (RFC 7807), 非 JSON 时为空。
        problem: Option<Problem>,
    },
    #[error("encode request failed")]
    Encode(#[source] serde_json::Error),
    #[error("decode response failed")]
    Decode(#[source] serde_json::Error),
    /// 请求用到的能力不在会话里, 请求没有发出 (与 go-jmap 的检查一致)。
    #[error("server does not support a required capability")]
    UnsupportedCapability(String),
    /// 方法级错误: 请求整体 200, 失败的方法在 methodResponses 里换成一个 `error` 调用。
    #[error("jmap method returned an error")]
    Method(MethodError),
    #[error("unexpected response")]
    UnexpectedResponse(&'static str),
    /// blob 超过上限 (下载时调用方给的上限, 上传时会话的 maxSizeUpload)。
    #[error("blob too large")]
    TooLarge { limit: u64 },
    /// 推送流里一个事件超过上限, 多半不是 EventSource。
    #[error("push event too large")]
    EventTooLarge,
    /// 推送流在约定的时间内没有任何数据 (连 ping 都没有), 当作已断开。
    #[error("push stream went silent")]
    StreamIdle,
}

impl JmapError {
    pub fn code(&self) -> u16 {
        match self {
            Self::InvalidUrl
            | Self::Transport(_)
            | Self::Auth(_)
            | Self::Http { .. }
            | Self::Encode(_)
            | Self::UnsupportedCapability(_)
            | Self::TooLarge { .. } => 1102,
            Self::Method(_) => 1103,
            Self::Decode(_) | Self::UnexpectedResponse(_) => 1104,
            Self::EventTooLarge | Self::StreamIdle => 1105,
        }
    }

    /// 非成功响应的 HTTP 状态码。
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// 方法级错误, 调用方据此判断 cannotCalculateChanges / stateMismatch 等。
    pub fn method_error(&self) -> Option<&MethodError> {
        match self {
            Self::Method(err) => Some(err),
            _ => None,
        }
    }

    /// 方法错误的类型名, 不是方法错误时为 None。
    pub fn method_error_type(&self) -> Option<&str> {
        self.method_error().map(|err| err.error_type.as_str())
    }
}

/// 给界面的只有码与固定短语; HTTP 原文、方法错误的描述记日志。
impl From<JmapError> for AppError {
    fn from(err: JmapError) -> Self {
        match &err {
            JmapError::Method(me) => tracing::warn!(method_error = %me, "jmap"),
            JmapError::Http { status, problem } => {
                tracing::warn!(status, problem = ?problem.as_ref().map(|p| &p.raw), "jmap")
            }
            other => {
                tracing::warn!(error = %other, cause = ?std::error::Error::source(other), "jmap")
            }
        }
        AppError::new(err.code(), err.to_string())
    }
}

/// 失败响应里的问题详情 (RFC 7807 / RFC 8620 §3.6.1)。原始 JSON 整个保留:
/// czlmail 网关在上游邮箱不可用时附 `czlUpstream`, 无上游邮箱时回 403 问题详情, 都由上层自己读。
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub raw: Value,
}

impl Problem {
    pub fn problem_type(&self) -> Option<&str> {
        self.raw.get("type").and_then(Value::as_str)
    }

    pub fn detail(&self) -> Option<&str> {
        self.raw.get("detail").and_then(Value::as_str)
    }

    /// `urn:ietf:params:jmap:error:limit` 时超出的是哪一项限制。
    pub fn limit(&self) -> Option<&str> {
        self.raw.get("limit").and_then(Value::as_str)
    }

    /// 内容类型含 json 且正文是 JSON 对象时解析, 否则为 None。
    pub(crate) fn parse(content_type: &str, body: &[u8]) -> Option<Self> {
        if !content_type.contains("json") {
            return None;
        }
        match serde_json::from_slice::<Value>(body) {
            Ok(raw @ Value::Object(_)) => Some(Self { raw }),
            _ => None,
        }
    }
}
