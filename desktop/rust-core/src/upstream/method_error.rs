//! JMAP 方法级错误, 保留网关附带的上游原因。
//!
//! Go 版的 go-jmap 把方法错误解析成只留 type 与 description 的结构, czlUpstream 就丢了,
//! 所以 Go 版重新登记了 "error" 的响应工厂。这里直接按完整结构解析: 方法错误一律经
//! [`method_error_of`] 取, 不要自己只读 `type`。

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::UpstreamError;
use crate::gojson::null_as_default;

/// JMAP 方法级错误 (RFC 8620 §3.6.2), 网关因上游不可用而拒绝时带 `upstream`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodError {
    /// 错误类型名, 如 `serverUnavailable`。
    #[serde(
        rename = "type",
        default,
        deserialize_with = "null_as_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub kind: String,
    /// 部分错误 (如 invalidArguments) 附带的说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        rename = "czlUpstream",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub upstream: Option<UpstreamError>,
}

impl MethodError {
    /// 网关的上游原因, 不是上游不可用时为 `None`。
    pub fn upstream(&self) -> Option<&UpstreamError> {
        self.upstream.as_ref()
    }
}

/// 有上游原因时是 `<类型>: <网关码> <说明>`, 否则与 go-jmap 相同: `<类型>[: <说明>]`。
impl fmt::Display for MethodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.upstream, &self.description) {
            (Some(upstream), _) => write!(f, "{}: {upstream}", self.kind),
            (None, Some(description)) => write!(f, "{}: {description}", self.kind),
            (None, None) => f.write_str(&self.kind),
        }
    }
}

impl std::error::Error for MethodError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.upstream
            .as_ref()
            .map(|u| u as &(dyn std::error::Error + 'static))
    }
}

/// 一个方法响应 (`[名称, 参数, 调用 id]` 的前两项) 是方法错误时解析出它。
/// 参数读不懂时仍算方法错误, 类型名留空。
pub fn method_error_of(name: &str, args: &Value) -> Option<MethodError> {
    if name != "error" {
        return None;
    }
    Some(MethodError::deserialize(args).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解析响应时方法错误保留 czlUpstream, 也仍能取类型名。
    #[test]
    fn method_error_keeps_upstream() {
        let body: Value = serde_json::from_str(
            r#"{"methodResponses":[["error",{"type":"serverUnavailable","czlUpstream":{"status":"authRequired","code":40110}},"0"],
            ["error",{"type":"accountNotFound"},"1"]],"sessionState":"7"}"#,
        )
        .unwrap();
        let responses = body["methodResponses"].as_array().unwrap();
        let invocation = |i: usize| {
            let r = responses[i].as_array().unwrap();
            (r[0].as_str().unwrap().to_owned(), r[1].clone())
        };

        let (name, args) = invocation(0);
        let err = method_error_of(&name, &args).unwrap();
        assert_eq!(err.kind, "serverUnavailable");
        let upstream = err.upstream().unwrap();
        assert_eq!(upstream.code, 40110);
        assert_eq!(upstream.status, crate::upstream::STATUS_AUTH_REQUIRED);
        assert!(err.to_string().contains("40110 "), "{err}");

        let (name, args) = invocation(1);
        let err = method_error_of(&name, &args).unwrap();
        assert_eq!(err.kind, "accountNotFound");
        assert!(err.upstream().is_none());
        assert_eq!(err.to_string(), "accountNotFound");

        assert!(method_error_of("Email/get", &serde_json::json!({})).is_none());
    }
}
