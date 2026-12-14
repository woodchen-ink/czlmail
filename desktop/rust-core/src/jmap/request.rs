//! 请求: 一次带多个方法调用, 调用之间可以用结果引用串起来 (RFC 8620 §3.7)。

use std::collections::BTreeSet;

use serde::Serialize;
use serde::ser::{SerializeSeq, Serializer};
use serde_json::{Map, Value};

use crate::jmap::capability;

/// 对象类型名, 也是推送 StateChange 里的 key。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataType {
    Mailbox,
    Thread,
    Email,
    EmailSubmission,
    Identity,
    SearchSnippet,
    VacationResponse,
    Calendar,
    CalendarEvent,
    AddressBook,
    ContactCard,
    FileNode,
    SieveScript,
    Principal,
    /// 推送订阅 (RFC 8620 §7.2), 不属于任何账号。
    PushSubscription,
    Blob,
}

impl DataType {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mailbox => "Mailbox",
            Self::Thread => "Thread",
            Self::Email => "Email",
            Self::EmailSubmission => "EmailSubmission",
            Self::Identity => "Identity",
            Self::SearchSnippet => "SearchSnippet",
            Self::VacationResponse => "VacationResponse",
            Self::Calendar => "Calendar",
            Self::CalendarEvent => "CalendarEvent",
            Self::AddressBook => "AddressBook",
            Self::ContactCard => "ContactCard",
            Self::FileNode => "FileNode",
            Self::SieveScript => "SieveScript",
            Self::Principal => "Principal",
            Self::PushSubscription => "PushSubscription",
            Self::Blob => "Blob",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Mailbox" => Self::Mailbox,
            "Thread" => Self::Thread,
            "Email" => Self::Email,
            "EmailSubmission" => Self::EmailSubmission,
            "Identity" => Self::Identity,
            "SearchSnippet" => Self::SearchSnippet,
            "VacationResponse" => Self::VacationResponse,
            "Calendar" => Self::Calendar,
            "CalendarEvent" => Self::CalendarEvent,
            "AddressBook" => Self::AddressBook,
            "ContactCard" => Self::ContactCard,
            "FileNode" => Self::FileNode,
            "SieveScript" => Self::SieveScript,
            "Principal" => Self::Principal,
            "PushSubscription" => Self::PushSubscription,
            "Blob" => Self::Blob,
            _ => return None,
        })
    }

    /// 该类型方法默认需要声明的能力 (个别方法另有要求, 见 [`method_requires`])。
    pub fn capabilities(self) -> &'static [&'static str] {
        match self {
            Self::Mailbox | Self::Thread | Self::Email | Self::SearchSnippet => &[capability::MAIL],
            Self::EmailSubmission => &[capability::SUBMISSION, capability::MAIL],
            Self::Identity => &[capability::SUBMISSION],
            Self::VacationResponse => &[capability::MAIL, capability::VACATION_RESPONSE],
            Self::Calendar | Self::CalendarEvent => &[capability::CALENDARS],
            Self::AddressBook | Self::ContactCard => &[capability::CONTACTS],
            Self::FileNode => &[capability::FILENODE],
            Self::SieveScript => &[capability::SIEVE],
            Self::Principal => &[capability::PRINCIPALS],
            // 订阅里带 emailPush 时必须声明该扩展; 调用方只在服务端公布了该扩展时才发这类方法。
            Self::PushSubscription => &[capability::MAIL, capability::EMAIL_PUSH],
            Self::Blob => &[capability::BLOB],
        }
    }
}

/// 按方法名推出要声明的能力 (go-jmap 各方法的 Requires 与 jmapx.Call.Requires)。
/// 不认识的类型不声明, 调用方用 [`Call::requires`] 补上。
fn method_requires(method: &str) -> &'static [&'static str] {
    match method {
        "CalendarEvent/parse" => &[capability::CALENDARS, capability::CALENDARS_PARSE],
        "ContactCard/parse" => &[capability::CONTACTS, capability::CONTACTS_PARSE],
        // Blob/copy 属于核心规范, 其余 Blob 方法属于 RFC 9404 的扩展。
        "Blob/copy" | "Core/echo" => &[],
        _ => method
            .split_once('/')
            .and_then(|(type_name, _)| DataType::from_name(type_name))
            .map_or(&[], DataType::capabilities),
    }
}

/// 结果引用: 参数名前加 `#`, 值取前面某个调用结果里的一段 (RFC 8620 §3.7)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultRef {
    pub result_of: String,
    pub name: String,
    pub path: String,
}

/// [`Request::invoke`] 返回的调用标识, 用来取响应、构造结果引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallHandle {
    id: String,
    name: String,
}

impl CallHandle {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// 引用这个调用结果里 `path` 处的值。
    pub fn result_ref(&self, path: &str) -> ResultRef {
        ResultRef {
            result_of: self.id.clone(),
            name: self.name.clone(),
            path: path.to_owned(),
        }
    }

    /// 引用 /query、/changes 等结果里的 `/ids`。
    pub fn ids(&self) -> ResultRef {
        self.result_ref("/ids")
    }
}

/// 一次方法调用。参数是 JSON 对象, 带类型的构造函数与设置方法只是往里写字段,
/// 不认识的参数用 [`Call::arg`] 直接写。
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    name: String,
    args: Map<String, Value>,
    using: Vec<&'static str>,
}

impl Call {
    /// 任意方法。需要的能力按方法名推出, 推不出的用 [`Call::requires`] 补。
    pub fn new(name: impl Into<String>, args: Map<String, Value>) -> Self {
        let name = name.into();
        let using = method_requires(&name).to_vec();
        Self { name, args, using }
    }

    fn for_account(data_type: DataType, method: &str, account_id: &str) -> Self {
        let mut args = Map::new();
        args.insert("accountId".into(), account_id.into());
        Self::new(format!("{}/{method}", data_type.name()), args)
    }

    /// T/get, 不设 ids 时取全部。
    pub fn get(data_type: DataType, account_id: &str) -> Self {
        Self::for_account(data_type, "get", account_id)
    }

    /// T/changes。`max_changes` 为 None 时由服务器决定。
    pub fn changes(
        data_type: DataType,
        account_id: &str,
        since_state: &str,
        max_changes: Option<u64>,
    ) -> Self {
        let call =
            Self::for_account(data_type, "changes", account_id).arg("sinceState", since_state);
        match max_changes {
            Some(max) => call.arg("maxChanges", max),
            None => call,
        }
    }

    /// T/query。
    pub fn query(data_type: DataType, account_id: &str) -> Self {
        Self::for_account(data_type, "query", account_id)
    }

    /// T/queryChanges。
    pub fn query_changes(data_type: DataType, account_id: &str, since_query_state: &str) -> Self {
        Self::for_account(data_type, "queryChanges", account_id)
            .arg("sinceQueryState", since_query_state)
    }

    /// T/set。create / update / destroy 用对应的方法加, 没加的不发。
    pub fn set(data_type: DataType, account_id: &str) -> Self {
        Self::for_account(data_type, "set", account_id)
    }

    /// CalendarEvent/parse、ContactCard/parse、Email/parse: 让服务器解析 blob (导入 ics / vcf / eml)。
    pub fn parse(data_type: DataType, account_id: &str, blob_ids: Vec<String>) -> Self {
        Self::for_account(data_type, "parse", account_id).arg("blobIds", blob_ids)
    }

    /// Email/import。`emails` 是 创建 id → EmailImport 对象 (blobId、mailboxIds、keywords、receivedAt)。
    pub fn email_import(account_id: &str, emails: Map<String, Value>) -> Self {
        Self::for_account(DataType::Email, "import", account_id).arg("emails", emails)
    }

    /// SieveScript/validate: 校验脚本 blob, 结果见 [`crate::jmap::ValidateResponse`]。
    pub fn sieve_validate(account_id: &str, blob_id: &str) -> Self {
        Self::for_account(DataType::SieveScript, "validate", account_id).arg("blobId", blob_id)
    }

    /// Blob/copy (RFC 8620 §6.3): 把 blob 复制到另一个账号。
    pub fn blob_copy(from_account_id: &str, account_id: &str, blob_ids: Vec<String>) -> Self {
        let mut args = Map::new();
        args.insert("fromAccountId".into(), from_account_id.into());
        args.insert("accountId".into(), account_id.into());
        args.insert("blobIds".into(), blob_ids.into());
        Self::new("Blob/copy", args)
    }

    /// 写一个参数, 已有时覆盖。
    pub fn arg(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.args.insert(key.to_owned(), value.into());
        self
    }

    /// 额外声明一项能力 (如 Email/get 取 S/MIME 验签结果时的 smimeverify)。
    pub fn requires(mut self, uri: &'static str) -> Self {
        if !self.using.contains(&uri) {
            self.using.push(uri);
        }
        self
    }

    pub fn ids(self, ids: Vec<String>) -> Self {
        self.without("#ids").arg("ids", ids)
    }

    /// `#ids`: ids 取前一个调用的结果。
    pub fn ids_ref(self, reference: ResultRef) -> Self {
        self.without("ids").arg_ref("ids", reference)
    }

    /// 任意参数的结果引用, 参数名不带 `#`。
    pub fn arg_ref(mut self, key: &str, reference: ResultRef) -> Self {
        self.args
            .insert(format!("#{key}"), reference_value(reference));
        self
    }

    pub fn properties<S: Into<String>>(self, properties: impl IntoIterator<Item = S>) -> Self {
        self.arg("properties", string_list(properties))
    }

    pub fn filter(self, filter: impl Into<Value>) -> Self {
        self.arg("filter", filter)
    }

    pub fn sort(self, comparators: impl IntoIterator<Item = impl Into<Value>>) -> Self {
        let sort: Vec<Value> = comparators.into_iter().map(Into::into).collect();
        self.arg("sort", sort)
    }

    pub fn position(self, position: i64) -> Self {
        self.arg("position", position)
    }

    pub fn anchor(self, anchor: &str, offset: i64) -> Self {
        self.arg("anchor", anchor).arg("anchorOffset", offset)
    }

    pub fn limit(self, limit: u64) -> Self {
        self.arg("limit", limit)
    }

    pub fn calculate_total(self, calculate: bool) -> Self {
        self.arg("calculateTotal", calculate)
    }

    /// 条件写: 服务器上的 state 不同时整个调用回 stateMismatch。
    pub fn if_in_state(self, state: &str) -> Self {
        self.arg("ifInState", state)
    }

    /// /set 新建一条, `creation_id` 是本请求内的临时 id。
    pub fn create(mut self, creation_id: &str, object: impl Into<Value>) -> Self {
        insert_entry(&mut self.args, "create", creation_id, object.into());
        self
    }

    /// /set 更新一条, `patch` 是 PatchObject (属性路径 → 新值, null 为删除)。
    pub fn update(mut self, id: &str, patch: impl Into<Value>) -> Self {
        insert_entry(&mut self.args, "update", id, patch.into());
        self
    }

    pub fn destroy<S: Into<String>>(mut self, ids: impl IntoIterator<Item = S>) -> Self {
        let mut list = match self.args.remove("destroy") {
            Some(Value::Array(list)) => list,
            _ => Vec::new(),
        };
        list.extend(ids.into_iter().map(|id| Value::String(id.into())));
        self.args.insert("destroy".into(), Value::Array(list));
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn args(&self) -> &Map<String, Value> {
        &self.args
    }

    fn without(mut self, key: &str) -> Self {
        self.args.remove(key);
        self
    }
}

fn reference_value(reference: ResultRef) -> Value {
    let mut map = Map::new();
    map.insert("resultOf".into(), reference.result_of.into());
    map.insert("name".into(), reference.name.into());
    map.insert("path".into(), reference.path.into());
    Value::Object(map)
}

fn string_list<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Value {
    Value::Array(items.into_iter().map(|s| Value::String(s.into())).collect())
}

/// 往参数里的对象 (create / update) 加一项, 没有或不是对象时从空对象开始。
fn insert_entry(args: &mut Map<String, Value>, key: &str, id: &str, value: Value) {
    let mut map = match args.remove(key) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    map.insert(id.to_owned(), value);
    args.insert(key.to_owned(), Value::Object(map));
}

/// 一次请求。调用 id 是调用序号的十六进制 (与 go-jmap 相同), `using` 自动收集。
#[derive(Debug, Clone, Default)]
pub struct Request {
    calls: Vec<(String, Map<String, Value>, String)>,
    using: BTreeSet<&'static str>,
}

impl Request {
    pub fn new() -> Self {
        Self::default()
    }

    /// 加一个方法调用, 返回它的标识。
    pub fn invoke(&mut self, call: Call) -> CallHandle {
        let id = format!("{:x}", self.calls.len());
        self.using.extend(call.using);
        let handle = CallHandle {
            id: id.clone(),
            name: call.name.clone(),
        };
        self.calls.push((call.name, call.args, id));
        handle
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    /// 要声明的能力: 核心能力总在最前, 其余按字典序。
    pub fn using(&self) -> Vec<&'static str> {
        let mut out = vec![capability::CORE];
        out.extend(
            self.using
                .iter()
                .copied()
                .filter(|uri| *uri != capability::CORE),
        );
        out
    }
}

impl Serialize for Request {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            using: Vec<&'static str>,
            method_calls: Calls<'a>,
        }
        struct Calls<'a>(&'a [(String, Map<String, Value>, String)]);
        impl Serialize for Calls<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
                for (name, args, id) in self.0 {
                    seq.serialize_element(&(name, args, id))?;
                }
                seq.end()
            }
        }
        Wire {
            using: self.using(),
            method_calls: Calls(&self.calls),
        }
        .serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_request_serialization_and_using() {
        let mut req = Request::new();
        let q = req.invoke(
            Call::query(DataType::Email, "a")
                .filter(json!({"inMailbox": "m1"}))
                .sort([json!({"property": "receivedAt", "isAscending": false})])
                .limit(500),
        );
        let g = req.invoke(
            Call::get(DataType::Email, "a")
                .ids_ref(q.ids())
                .properties(["id", "subject"]),
        );
        req.invoke(Call::get(DataType::Identity, "a"));
        req.invoke(Call::parse(DataType::CalendarEvent, "a", vec!["B".into()]));
        assert_eq!(q.id(), "0");
        assert_eq!(g.id(), "1");

        let got = serde_json::to_value(&req).unwrap();
        assert_eq!(
            got["using"],
            json!([
                "urn:ietf:params:jmap:core",
                "urn:ietf:params:jmap:calendars",
                "urn:ietf:params:jmap:calendars:parse",
                "urn:ietf:params:jmap:mail",
                "urn:ietf:params:jmap:submission"
            ])
        );
        assert_eq!(
            got["methodCalls"][1],
            json!(["Email/get", {
                "accountId": "a",
                "#ids": {"resultOf": "0", "name": "Email/query", "path": "/ids"},
                "properties": ["id", "subject"]
            }, "1"])
        );
        assert_eq!(got["methodCalls"][0][1]["limit"], 500);
    }

    #[test]
    fn test_set_builder() {
        let call = Call::set(DataType::FileNode, "a")
            .if_in_state("s1")
            .create("n1", json!({"name": "x"}))
            .create("n2", json!({"name": "y"}))
            .update("f1", json!({"name": "z"}))
            .destroy(["d1"])
            .destroy(vec!["d2".to_string()])
            .arg("onDestroyRemoveChildren", true);
        assert_eq!(
            Value::Object(call.args().clone()),
            json!({
                "accountId": "a", "ifInState": "s1",
                "create": {"n1": {"name": "x"}, "n2": {"name": "y"}},
                "update": {"f1": {"name": "z"}},
                "destroy": ["d1", "d2"],
                "onDestroyRemoveChildren": true
            })
        );
        // ids 与 #ids 互斥, 后设的生效。
        let call = Call::get(DataType::Mailbox, "a").ids(vec!["x".into()]);
        let call = call.ids_ref(ResultRef {
            result_of: "0".into(),
            name: "Mailbox/query".into(),
            path: "/ids".into(),
        });
        assert!(!call.args().contains_key("ids") && call.args().contains_key("#ids"));
    }

    #[test]
    fn test_method_requires() {
        assert_eq!(
            method_requires("EmailSubmission/set"),
            [capability::SUBMISSION, capability::MAIL]
        );
        assert_eq!(
            method_requires("PushSubscription/get"),
            [capability::MAIL, capability::EMAIL_PUSH]
        );
        assert_eq!(
            method_requires("ContactCard/parse"),
            [capability::CONTACTS, capability::CONTACTS_PARSE]
        );
        assert_eq!(method_requires("ContactCard/get"), [capability::CONTACTS]);
        assert!(method_requires("Blob/copy").is_empty());
        assert_eq!(method_requires("Blob/get"), [capability::BLOB]);
        assert!(method_requires("Vendor/thing").is_empty());
        let call = Call::new("Vendor/thing", Map::new()).requires("https://example.com/x");
        let mut req = Request::new();
        req.invoke(call);
        assert_eq!(req.using(), vec![capability::CORE, "https://example.com/x"]);
    }
}
