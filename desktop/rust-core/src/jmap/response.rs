//! 响应与标准方法的结果。

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use crate::jmap::error::{JmapError, JmapResult};
use crate::jmap::request::CallHandle;
use crate::jmap::serde_util::null_default;

/// 方法错误的类型名 (RFC 8620 §3.6.2 及各扩展)。
pub mod method_error {
    pub const SERVER_UNAVAILABLE: &str = "serverUnavailable";
    pub const SERVER_FAIL: &str = "serverFail";
    pub const SERVER_PARTIAL_FAIL: &str = "serverPartialFail";
    pub const UNKNOWN_METHOD: &str = "unknownMethod";
    pub const INVALID_ARGUMENTS: &str = "invalidArguments";
    pub const INVALID_RESULT_REFERENCE: &str = "invalidResultReference";
    pub const FORBIDDEN: &str = "forbidden";
    pub const ACCOUNT_NOT_FOUND: &str = "accountNotFound";
    pub const ACCOUNT_NOT_SUPPORTED_BY_METHOD: &str = "accountNotSupportedByMethod";
    pub const ACCOUNT_READ_ONLY: &str = "accountReadOnly";
    pub const REQUEST_TOO_LARGE: &str = "requestTooLarge";
    /// /changes 的 sinceState 太旧, 服务器算不出增量, 要重新引导。
    pub const CANNOT_CALCULATE_CHANGES: &str = "cannotCalculateChanges";
    /// 条件写 (ifInState) 时服务器上的 state 已经变了。
    pub const STATE_MISMATCH: &str = "stateMismatch";
    pub const TOO_MANY_CHANGES: &str = "tooManyChanges";
    pub const ANCHOR_NOT_FOUND: &str = "anchorNotFound";
    pub const UNSUPPORTED_SORT: &str = "unsupportedSort";
    pub const UNSUPPORTED_FILTER: &str = "unsupportedFilter";
    pub const FROM_ACCOUNT_NOT_FOUND: &str = "fromAccountNotFound";
}

/// /set 单项失败的类型名 (RFC 8620 §5.3、RFC 8621)。
pub mod set_error {
    pub const FORBIDDEN: &str = "forbidden";
    pub const OVER_QUOTA: &str = "overQuota";
    pub const TOO_LARGE: &str = "tooLarge";
    pub const RATE_LIMIT: &str = "rateLimit";
    pub const NOT_FOUND: &str = "notFound";
    pub const INVALID_PATCH: &str = "invalidPatch";
    pub const WILL_DESTROY: &str = "willDestroy";
    pub const INVALID_PROPERTIES: &str = "invalidProperties";
    pub const SINGLETON: &str = "singleton";
    pub const ALREADY_EXISTS: &str = "alreadyExists";
    pub const BLOB_NOT_FOUND: &str = "blobNotFound";
    pub const STATE_MISMATCH: &str = "stateMismatch";
}

/// 方法级错误。除 type / description 外的字段整个保留:
/// czlmail 网关在上游邮箱不可用时附 `czlUpstream`, 由上层读。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MethodError {
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub error_type: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl MethodError {
    pub fn is(&self, error_type: &str) -> bool {
        self.error_type == error_type
    }
}

/// 与 go-jmap 相同: `type: description`。
impl fmt::Display for MethodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.description {
            Some(description) => write!(f, "{}: {description}", self.error_type),
            None => f.write_str(&self.error_type),
        }
    }
}

/// /set 里单项的失败。其余字段 (如 alreadyExists 的 existingId) 保留在 `extra`。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SetError {
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub error_type: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub properties: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SetError {
    pub fn is(&self, error_type: &str) -> bool {
        self.error_type == error_type
    }
}

/// 与 jmapx.SetError 相同: `type: description (属性, ...)`。
impl fmt::Display for SetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.error_type)?;
        if let Some(description) = self.description.as_deref().filter(|d| !d.is_empty()) {
            write!(f, ": {description}")?;
        }
        if !self.properties.is_empty() {
            write!(f, " ({})", self.properties.join(", "))?;
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct Invocation(String, Box<RawValue>, String);

/// 一次请求的响应。方法结果按需解析: 调用方用 [`Response::get`] 取, 遇到方法错误返回
/// [`JmapError::Method`]。JMAP 的方法错误不体现在 HTTP 状态码上, 不检查就会当成空结果。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    method_responses: Vec<Invocation>,
    #[serde(default, deserialize_with = "null_default")]
    created_ids: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    session_state: String,
}

impl Response {
    pub(crate) fn parse(data: &[u8]) -> JmapResult<Self> {
        serde_json::from_slice(data).map_err(JmapError::Decode)
    }

    /// 服务器当前的会话 state, 与在用的会话不同时应重读会话 (RFC 8620 §3.4)。
    pub fn session_state(&self) -> &str {
        &self.session_state
    }

    /// 创建 id → 服务器分配的 id (请求里带了 createdIds 时才有)。
    pub fn created_ids(&self) -> &BTreeMap<String, String> {
        &self.created_ids
    }

    /// 取某个调用的结果。这个调用失败时返回 [`JmapError::Method`]。
    pub fn get<T: DeserializeOwned>(&self, call: &CallHandle) -> JmapResult<T> {
        self.get_named(call, call.name())
    }

    /// 取某个调用产生的、名为 `name` 的结果。一个调用可能产生不止一个响应
    /// (如 EmailSubmission/set 带 onSuccessUpdateEmail 时另有一个 Email/set), 它们共用调用 id。
    pub fn get_named<T: DeserializeOwned>(&self, call: &CallHandle, name: &str) -> JmapResult<T> {
        for Invocation(resp_name, args, id) in &self.method_responses {
            if id != call.id() {
                continue;
            }
            if resp_name == "error" {
                return Err(JmapError::Method(decode(args)?));
            }
            if resp_name == name {
                return decode(args);
            }
        }
        Err(JmapError::UnexpectedResponse("missing method response"))
    }

    /// 第一个方法错误及其调用 id。同步器对整批请求只要有一个方法失败就整体按失败处理。
    pub fn first_method_error(&self) -> JmapResult<Option<(&str, MethodError)>> {
        for Invocation(name, args, id) in &self.method_responses {
            if name == "error" {
                return Ok(Some((id.as_str(), decode(args)?)));
            }
        }
        Ok(None)
    }

    /// 有方法错误时返回它, 否则原样交回。
    pub fn into_checked(self) -> JmapResult<Self> {
        match self.first_method_error()? {
            Some((_, err)) => Err(JmapError::Method(err)),
            None => Ok(self),
        }
    }

    /// 全部方法响应: (方法名, 原始参数, 调用 id)。
    pub fn invocations(&self) -> impl Iterator<Item = (&str, &RawValue, &str)> {
        self.method_responses
            .iter()
            .map(|Invocation(name, args, id)| (name.as_str(), args.as_ref(), id.as_str()))
    }
}

fn decode<T: DeserializeOwned>(raw: &RawValue) -> JmapResult<T> {
    serde_json::from_str(raw.get()).map_err(JmapError::Decode)
}

/// T/get 的结果。`T` 默认是原始 JSON, 只需要几个字段的调用方用自己的结构体。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: DeserializeOwned"))]
pub struct GetResponse<T = Value> {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub state: String,
    #[serde(default = "Vec::new", deserialize_with = "null_default")]
    pub list: Vec<T>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_found: Vec<String>,
}

/// T/changes 的结果。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangesResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub old_state: String,
    #[serde(default, deserialize_with = "null_default")]
    pub new_state: String,
    #[serde(default, deserialize_with = "null_default")]
    pub has_more_changes: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub created: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub updated: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub destroyed: Vec<String>,
    /// Mailbox/changes 特有: 只有计数类属性变了。
    #[serde(default)]
    pub updated_properties: Option<Vec<String>>,
}

/// T/query 的结果。`total` 只在请求了 calculateTotal 时有。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub query_state: String,
    #[serde(default, deserialize_with = "null_default")]
    pub can_calculate_changes: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub position: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub ids: Vec<String>,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub limit: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct AddedItem {
    pub id: String,
    pub index: u64,
}

/// T/queryChanges 的结果。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryChangesResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub old_query_state: String,
    #[serde(default, deserialize_with = "null_default")]
    pub new_query_state: String,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default, deserialize_with = "null_default")]
    pub removed: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub added: Vec<AddedItem>,
}

/// T/set 的结果。整体成功不代表每一项都成功: notCreated / notUpdated / notDestroyed 必须检查。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: DeserializeOwned"))]
pub struct SetResponse<T = Value> {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default)]
    pub old_state: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub new_state: String,
    /// 创建 id → 服务器补全的属性 (至少有 id)。
    #[serde(default = "BTreeMap::new", deserialize_with = "null_default")]
    pub created: BTreeMap<String, T>,
    /// id → 服务器改动的属性, 没有时为 null。
    #[serde(default, deserialize_with = "null_default")]
    pub updated: BTreeMap<String, Option<Value>>,
    #[serde(default, deserialize_with = "null_default")]
    pub destroyed: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_created: BTreeMap<String, SetError>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_updated: BTreeMap<String, SetError>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_destroyed: BTreeMap<String, SetError>,
}

impl<T> SetResponse<T> {
    /// 第一个失败项 (id 与原因), 按 notCreated、notUpdated、notDestroyed 的顺序找。
    pub fn first_error(&self) -> Option<(&str, &SetError)> {
        [&self.not_created, &self.not_updated, &self.not_destroyed]
            .into_iter()
            .flat_map(|m| m.iter())
            .map(|(id, err)| (id.as_str(), err))
            .next()
    }

    /// 每一项都成功了。
    pub fn is_complete(&self) -> bool {
        self.first_error().is_none()
    }

    /// 新建对象在服务器上的 id。
    pub fn created_id(&self, creation_id: &str) -> Option<&str>
    where
        T: CreatedId,
    {
        self.created
            .get(creation_id)
            .and_then(CreatedId::created_id)
    }
}

/// 从 /set 的 created 项里取服务器分配的 id。
pub trait CreatedId {
    fn created_id(&self) -> Option<&str>;
}

impl CreatedId for Value {
    fn created_id(&self) -> Option<&str> {
        self.get("id").and_then(Value::as_str)
    }
}

/// Email/import 的结果, 形状同 /set 的 created / notCreated 部分。
pub type ImportResponse<T = Value> = SetResponse<T>;

/// CalendarEvent/parse、ContactCard/parse 的结果: 每个 blob 解析出的对象 (ics / vcf 可含多条)。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParseResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub parsed: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_parsable: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_found: Vec<String>,
}

/// SieveScript/validate 的结果, `error` 为 None 表示脚本合法。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidateResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default)]
    pub error: Option<SetError>,
}

/// Blob/copy 的结果。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobCopyResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub from_account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    /// 原 blob id → 目标账号里的 blob id。
    #[serde(default, deserialize_with = "null_default")]
    pub copied: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_default")]
    pub not_copied: BTreeMap<String, SetError>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_set_response_partial_failure() {
        let raw = r#"{
            "accountId": "a", "oldState": "1", "newState": "2",
            "created": {"k1": {"id": "M9", "blobId": "B"}},
            "updated": {"u1": null, "u2": {"size": 3}},
            "destroyed": null,
            "notCreated": {"k2": {"type": "alreadyExists", "existingId": "F1"}},
            "notUpdated": null,
            "notDestroyed": {"d1": {"type": "notFound"}}
        }"#;
        let r: SetResponse = serde_json::from_str(raw).unwrap();
        assert_eq!(r.created_id("k1"), Some("M9"));
        assert!(!r.is_complete());
        let (id, err) = r.first_error().unwrap();
        assert_eq!(id, "k2");
        assert!(err.is(set_error::ALREADY_EXISTS));
        assert_eq!(err.extra["existingId"], "F1");
        assert!(r.not_destroyed["d1"].is(set_error::NOT_FOUND));
        assert_eq!(r.updated["u1"], None);
        assert!(r.destroyed.is_empty());

        let err: SetError = serde_json::from_str(
            r#"{"type":"invalidProperties","description":"bad","properties":["type","name"]}"#,
        )
        .unwrap();
        assert_eq!(err.to_string(), "invalidProperties: bad (type, name)");
    }

    #[test]
    fn test_method_error_keeps_extra_fields() {
        let err: MethodError = serde_json::from_str(
            r#"{"type":"serverUnavailable","czlUpstream":{"status":"authRequired","code":40110}}"#,
        )
        .unwrap();
        assert!(err.is(method_error::SERVER_UNAVAILABLE));
        assert_eq!(err.extra["czlUpstream"]["code"], 40110);
        assert_eq!(err.to_string(), "serverUnavailable");
    }
}
