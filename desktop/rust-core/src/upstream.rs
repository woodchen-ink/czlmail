//! 读 czlmail 网关公布的上游邮箱状态。
//!
//! 网关把 IMAP / Gmail / Microsoft 邮箱统一成 JMAP: 一个网关登录下每个上游邮箱是一个账号,
//! 账号级能力 `https://czl.net/jmap/upstream` 说明背后是哪种邮箱、现在能不能用。
//! 上游不可用时依赖它的方法返回 serverUnavailable, 附 `czlUpstream: {status, code}`; 网关自己的凭据错才回 401。
//! 客户端只读这两样, 不含任何服务商代码: 没有这个能力的账号 (普通 JMAP 服务器) 一切照旧。

mod method_error;

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AppError;
use crate::capability::Capabilities;
use crate::gojson::null_as_default;

pub use method_error::{MethodError, method_error_of};

/// 账号级能力名。放在账号上而不是会话上: 会话级能力里不认识的会被丢掉 (Go 版的 go-jmap)。
pub const URI: &str = "https://czl.net/jmap/upstream";

// 上游状态。
pub const STATUS_OK: &str = "ok";
/// 首次导入中。
pub const STATUS_SYNCING: &str = "syncing";
/// 要到网关后台重新授权。
pub const STATUS_AUTH_REQUIRED: &str = "authRequired";
/// 连不上邮箱服务器, 或被服务商限流。
pub const STATUS_UNREACHABLE: &str = "unreachable";
/// 用户或管理员暂停了。
pub const STATUS_PAUSED: &str = "paused";

/// 账号的上游状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    /// 上游类型: imap / gmail / microsoft, 未来可能更多, 界面不认识的按通用邮箱显示。
    #[serde(default, deserialize_with = "null_as_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub status: String,
    /// 状态最近一次变化的时间 (RFC 3339, UTC), 原样转给界面。
    #[serde(default, deserialize_with = "null_as_default")]
    pub status_since: String,
    /// 非 ok 状态的网关错误码, ok 时为 0。
    #[serde(default, deserialize_with = "null_as_default")]
    pub code: i64,
    /// 网关后台重新授权这个邮箱的页面, 只在 authRequired 时有。
    #[serde(default, deserialize_with = "null_as_default")]
    pub reauth_url: String,
    /// 首次导入的进度 (按邮件数), 导入完成后为空。
    #[serde(default)]
    pub initial_sync: Option<Progress>,
}

/// 首次导入的进度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    #[serde(default, deserialize_with = "null_as_default")]
    pub done: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub total: i64,
}

/// 报告上游是否正常; 不是网关账号 (`None`) 也算正常。
pub fn is_ok(info: Option<&Info>) -> bool {
    info.is_none_or(|i| i.status.is_empty() || i.status == STATUS_OK)
}

/// 从账号的原始能力表读出上游状态, 不是网关账号 (没有这个能力) 时为 `None`。
pub fn of(caps: &Capabilities) -> Option<Info> {
    let raw = caps.get(URI)?;
    // 能力在但读不出: 仍是网关账号, 状态未知, 当作正常, 真不可用时方法错误会说明。
    Some(Info::deserialize(raw).unwrap_or_default())
}

/// 从缓存库存的能力表 (`accounts.account_capabilities`) 读出上游状态;
/// 旧版存的 URI 数组没有能力对象, 读不出时为 `None`。
pub fn decode(stored: &str) -> Option<Info> {
    match serde_json::from_str::<Value>(stored) {
        Ok(Value::Object(caps)) => of(&caps),
        _ => None,
    }
}

/// 网关因为上游不可用而拒绝一次调用的原因 (方法错误里的 `czlUpstream`)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamError {
    #[serde(default, deserialize_with = "null_as_default")]
    pub status: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub code: i64,
}

impl UpstreamError {
    /// 网关错误码; 只给了状态没给码时按状态取。
    pub fn code(&self) -> i64 {
        if self.code == 0 {
            default_code(&self.status)
        } else {
            self.code
        }
    }

    /// 不带码的英文说明。
    pub fn message(&self) -> String {
        match self.code() {
            40110 => "the mailbox must be authorized again in the gateway admin".to_owned(),
            50210 => "the gateway cannot reach the mailbox server".to_owned(),
            50310 => "the gateway is still importing this mailbox".to_owned(),
            42910 => "the mailbox provider is throttling the gateway".to_owned(),
            42310 => "the mailbox is paused in the gateway".to_owned(),
            _ => format!("the gateway mailbox is unavailable ({})", self.status),
        }
    }
}

/// 以网关错误码开头, 界面按码显示本地化说明 (`lib/api.ts` 的 `ERROR_MESSAGES`)。
impl fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.code(), self.message())
    }
}

impl std::error::Error for UpstreamError {}

impl From<UpstreamError> for AppError {
    fn from(err: UpstreamError) -> Self {
        // 网关码都在 u16 范围内; 超出时 (网关新版本的码) 记日志, 按"连不上"报。
        let code = u16::try_from(err.code()).unwrap_or_else(|_| {
            tracing::warn!(code = err.code(), status = %err.status, "gateway error code out of range");
            50210
        });
        AppError::new(code, err.message())
    }
}

/// 只给了状态没给码时按状态取的码。
fn default_code(status: &str) -> i64 {
    match status {
        STATUS_AUTH_REQUIRED => 40110,
        STATUS_SYNCING => 50310,
        STATUS_PAUSED => 42310,
        _ => 50210,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes() {
        let cases = [
            (STATUS_AUTH_REQUIRED, 40110, "40110 "),
            (STATUS_UNREACHABLE, 50210, "50210 "),
            (STATUS_UNREACHABLE, 42910, "42910 "),
            (STATUS_SYNCING, 50310, "50310 "),
            (STATUS_PAUSED, 42310, "42310 "),
            (STATUS_PAUSED, 0, "42310 "),
            ("somethingNew", 50399, "50399 "),
        ];
        for (status, code, prefix) in cases {
            let e = UpstreamError {
                status: status.to_owned(),
                code,
            };
            let text = e.to_string();
            assert!(text.starts_with(prefix), "{e:?}: {text}");
            assert_eq!(AppError::from(e).to_string(), text);
        }
    }

    #[test]
    fn of_and_decode() {
        let caps: Capabilities = serde_json::from_str(
            r#"{
                "urn:ietf:params:jmap:mail": {},
                "https://czl.net/jmap/upstream": {"kind":"gmail","status":"syncing","statusSince":"2026-11-26T09:00:00Z","code":50310,"reauthUrl":null,"initialSync":{"done":5,"total":10}}
            }"#,
        )
        .unwrap();
        let info = of(&caps).unwrap();
        assert_eq!(info.kind, "gmail");
        assert!(!is_ok(Some(&info)));
        assert_eq!(info.initial_sync.map(|p| p.total), Some(10));

        let stored = serde_json::to_string(&caps).unwrap();
        assert_eq!(
            decode(&stored).map(|d| d.status),
            Some(STATUS_SYNCING.to_owned())
        );

        let plain: Capabilities =
            serde_json::from_str(r#"{"urn:ietf:params:jmap:mail": {}}"#).unwrap();
        assert!(
            of(&plain).is_none(),
            "non-gateway account has upstream info"
        );
        assert!(decode(r#"["urn:ietf:params:jmap:mail"]"#).is_none());
        assert!(is_ok(None));
    }

    /// 能力在但读不出时仍算网关账号, 状态未知当作正常。
    #[test]
    fn of_unreadable_capability() {
        let caps: Capabilities =
            serde_json::from_str(r#"{"https://czl.net/jmap/upstream": {"code":"x"}}"#).unwrap();
        let info = of(&caps).unwrap();
        assert_eq!(info, Info::default());
        assert!(is_ok(Some(&info)));
    }

    /// 给界面的字段名与 Go 的 json tag 相同。
    #[test]
    fn info_json_field_names() {
        let json = serde_json::to_value(Info::default()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind":"","status":"","statusSince":"","code":0,"reauthUrl":"","initialSync":null})
        );
    }
}
