//! MCP 工具的公共部分 (Go `mcp_tools_util.go`): 工具声明与执行的包装、风险注解、权限开关、
//! 账号与文件夹解析、输出整形。各领域的工具在 `mcp_tools_<领域>.rs`, 经 [`register`] 登记。
//!
//! 工具的名称、说明、参数 schema 与输出 JSON 是已有用户的 AI 客户端在用的契约, 与 Go 版逐字一致
//! (`testdata/mcp_tools_go.json` 是 Go 版导出的清单, 测试逐项比对)。工具调用其它领域时一律经
//! [`App::call`] 按界面方法名走, 拿到的 JSON 与 Go 的返回值形状相同, 不依赖别的领域的内部函数。

use std::{collections::HashMap, fmt, future::Future, sync::Arc};

use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{App, ai_mcp_server::McpTool};
use crate::{
    AppError, gostrings, notes::NoteError, store::Address, store::EmailSummary, store::StoreError,
    syncer::SyncError,
};

/// 「允许 AI 发送邮件」(Go 的 `store.SettingMCPAllowSend`)。
pub(super) const SETTING_ALLOW_SEND: &str = "mcpAllowSend";
/// 「允许 AI 附上本机文件」。
pub(super) const SETTING_ALLOW_LOCAL_FILES: &str = crate::store::SETTING_MCP_ALLOW_LOCAL_FILES;
/// 「允许 AI 整理邮件与日程」(Go 的 `store.SettingMCPAllowModify`)。
pub(super) const SETTING_ALLOW_MODIFY: &str = "mcpAllowModify";

/// 本机时间的写法 (Go 的 `pim.LocalDateTime`)。
pub(super) const LOCAL_DATE_TIME: &str = "%Y-%m-%dT%H:%M:%S";

/// 登记全部工具, 笔记工具按 `notes` 列出。列出的顺序同 Go 版 (按名称排序)。
pub(super) fn register(tools: &mut Vec<McpTool>, notes: super::mcp_tools_notes::NoteAccess) {
    super::mcp_tools_mail::add(tools);
    super::mcp_tools_organize::add(tools);
    super::mcp_tools_smart::add(tools);
    super::mcp_tools_compose::add(tools);
    super::mcp_tools_calendar::add(tools);
    super::mcp_tools_contacts::add(tools);
    super::mcp_tools_notes::add(tools, notes);
    tools.sort_by(|a, b| a.tool.name.cmp(&b.tool.name));
}

/// 工具失败时交给模型的文字 (Go 的 `err.Error()`): 带码的错误是 "<码> <英文>", 其余是写给模型看的说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ToolError(pub(super) String);

pub(super) type ToolResult<T> = Result<T, ToolError>;

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<AppError> for ToolError {
    fn from(err: AppError) -> Self {
        Self(err.to_string())
    }
}

impl From<StoreError> for ToolError {
    fn from(err: StoreError) -> Self {
        AppError::from(err).into()
    }
}

impl From<NoteError> for ToolError {
    fn from(err: NoteError) -> Self {
        AppError::from(err).into()
    }
}

impl From<SyncError> for ToolError {
    fn from(err: SyncError) -> Self {
        AppError::from(err).into()
    }
}

/// 写给模型的错误说明。
pub(super) fn fail(msg: impl Into<String>) -> ToolError {
    ToolError(msg.into())
}

/// 结构化的结果: 同 go-sdk, structuredContent 是结果本身, 文本内容是它的 JSON。
pub(super) fn ok(value: Value) -> ToolResult<CallToolResult> {
    Ok(CallToolResult::structured(value))
}

fn error_result(text: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

/// 声明一个工具。参数先按 schema 校验 (同 go-sdk: 缺必填、多出未声明的参数、类型不对都拒绝), 再解析成 `I`。
pub(super) fn tool<I, F, Fut>(
    name: &'static str,
    description: &'static str,
    schema: Value,
    annotations: ToolAnnotations,
    run: F,
) -> McpTool
where
    I: DeserializeOwned + Send + 'static,
    F: Fn(Arc<App>, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ToolResult<CallToolResult>> + Send + 'static,
{
    let schema = Arc::new(match schema {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    });
    let declared = Tool::new(name, description, Arc::clone(&schema)).with_annotations(annotations);
    let run = Arc::new(run);
    McpTool {
        tool: declared,
        call: Arc::new(move |app: Arc<App>, args: JsonObject| {
            let schema = Arc::clone(&schema);
            let run = Arc::clone(&run);
            Box::pin(async move {
                let args = Value::Object(args);
                if let Err(msg) = super::mcp_tools_schema::validate(&schema, &args) {
                    return Ok(error_result(format!("validating \"arguments\": {msg}")));
                }
                let mut args = args;
                super::mcp_tools_schema::normalize_numbers(&mut args);
                let input: I = match serde_json::from_value(args) {
                    Ok(input) => input,
                    Err(err) => return Ok(error_result(err.to_string())),
                };
                Ok(match run(app, input).await {
                    Ok(result) => result,
                    Err(err) => {
                        tracing::debug!(tool = name, error = %err, "mcp tool failed");
                        error_result(err.0)
                    }
                })
            })
        }),
    }
}

/* ---------------- 风险注解 ---------------- */

// 工具注解供 AI 客户端决定哪些调用要先征求用户同意。
// 除发信与回复邀请外, 所有工具只作用于用户自己的数据, openWorldHint 为 false。
// 写法同 go-sdk 的输出: readOnlyHint 与 idempotentHint 总是写出, destructiveHint 只在写工具上写出。

pub(super) fn read_only() -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(true)
        .idempotent(false)
        .open_world(false)
}

/// 写工具。`destructive` 表示会删除或覆盖已有数据; `idempotent` 表示重复调用结果相同。
pub(super) fn write(destructive: bool, idempotent: bool) -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(false)
        .destructive(destructive)
        .idempotent(idempotent)
        .open_world(false)
}

/// 会向他人发出消息的工具 (发信、回复邀请)。
pub(super) fn outward() -> ToolAnnotations {
    ToolAnnotations::new()
        .read_only(false)
        .destructive(false)
        .idempotent(false)
        .open_world(true)
}

/* ---------------- 调用别的领域 ---------------- */

/// 按界面方法名调 App, 结果是与 Go 相同形状的 JSON。
pub(super) async fn call(app: &Arc<App>, method: &str, args: Vec<Value>) -> ToolResult<Value> {
    Ok(app.call(method, args).await?)
}

/// 权限开关: 检查用户是否在 AI 助手页开了对应权限。执行时才读设置, 开关改了不必重启端点。
/// 错误信息写给模型看, 让它转告用户去哪里开, 而不是反复重试。设置项名称按界面语言写, 与用户看到的一致。
pub(super) async fn require(app: &Arc<App>, setting: &'static str) -> ToolResult<()> {
    let on = app
        .blocking(move |a| Ok(a.store()?.bool_setting(setting, false).unwrap_or(false)))
        .await?;
    if on {
        return Ok(());
    }
    Err(fail(if setting == SETTING_ALLOW_SEND {
        format!(
            "sending is disabled: the user must turn on «{}» in CZL Mail → {}. Save a draft with create_draft instead",
            app.t("允许 AI 发送邮件", &[]),
            app.t("AI 助手", &[])
        )
    } else if setting == SETTING_ALLOW_LOCAL_FILES {
        format!(
            "attaching files from this computer is disabled: the user must turn on «{}» in CZL Mail → {}. Content you already have can still be attached as data (base64) with name",
            app.t("允许 AI 附上本机文件", &[]),
            app.t("AI 助手", &[])
        )
    } else {
        format!(
            "this change is disabled: the user must turn on «{}» in CZL Mail → {}",
            app.t("允许 AI 整理邮件与日程", &[]),
            app.t("AI 助手", &[])
        )
    }))
}

/// 工具要用的账号: 指定了就用它, 否则是主登录的个人账号 (#15: 附加登录的账号要显式指定)。
pub(super) async fn account(app: &Arc<App>, id: &str) -> ToolResult<String> {
    if !id.is_empty() {
        return Ok(id.to_owned());
    }
    let acc = app
        .blocking(|a| Ok(a.personal_account_id(&*a.store()?)))
        .await?;
    if acc.is_empty() {
        return Err(fail("no account available"));
    }
    Ok(acc)
}

/// 全部账号 (`ListAccounts` 的结果, 按用户排的先后)。
pub(super) async fn all_accounts(app: &Arc<App>) -> ToolResult<Vec<Value>> {
    Ok(array(call(app, "ListAccounts", vec![]).await?))
}

/// 所有登录的个人账号, 主登录在前: list_emails / list_identities 不指定账号时覆盖所有登录用。
/// 一个登录可以有多个个人账号 (czlmail 网关每个上游邮箱一个), 都列上。
pub(super) async fn personal_accounts(app: &Arc<App>) -> ToolResult<Vec<String>> {
    let out: Vec<String> = all_accounts(app)
        .await?
        .iter()
        .filter(|a| a["isPersonal"].as_bool().unwrap_or(false))
        .map(|a| str_of(&a["id"]))
        .collect();
    if out.is_empty() {
        return Err(fail("no account available"));
    }
    Ok(out)
}

/// 要遍历的账号: 指定了就只有它, 否则全部登录的全部账号。
pub(super) async fn accounts(app: &Arc<App>, id: &str) -> ToolResult<Vec<String>> {
    if !id.is_empty() {
        return Ok(vec![id.to_owned()]);
    }
    Ok(all_accounts(app)
        .await?
        .iter()
        .map(|a| str_of(&a["id"]))
        .collect())
}

/// 把文件夹 id、类别 (inbox/archive…) 或名称解析成 id, 空值为收件箱。
pub(super) async fn mailbox(app: &Arc<App>, account_id: &str, mailbox: &str) -> ToolResult<String> {
    let boxes = array(call(app, "ListMailboxes", vec![json!(account_id)]).await?);
    let want = if mailbox.is_empty() { "inbox" } else { mailbox };
    boxes
        .iter()
        .find(|b| {
            b["id"] == json!(want)
                || b["kind"] == json!(want)
                || gostrings::equal_fold(&str_of(&b["name"]), want)
        })
        .map(|b| str_of(&b["id"]))
        .ok_or_else(|| fail(format!("mailbox {want:?} not found")))
}

/// 文件夹 id → 名称, 让模型看到邮件在哪个文件夹而不是一串 id。取不到时为空。
pub(super) async fn mailbox_names(app: &Arc<App>, account_id: &str) -> HashMap<String, String> {
    let Ok(boxes) = call(app, "ListMailboxes", vec![json!(account_id)]).await else {
        return HashMap::new();
    };
    array(boxes)
        .iter()
        .map(|b| (str_of(&b["id"]), str_of(&b["name"])))
        .collect()
}

/// 把邮件摘要整形成给模型看的字段。`names` 非空时附上所在文件夹名。
pub(super) fn summarize(list: &[Value], names: Option<&HashMap<String, String>>) -> Vec<Value> {
    list.iter()
        .map(|e| {
            let mut m = Map::new();
            for key in [
                "id",
                "threadId",
                "subject",
                "from",
                "receivedAt",
                "preview",
                "isUnread",
                "isFlagged",
                "hasAttachment",
            ] {
                m.insert(key.to_owned(), e.get(key).cloned().unwrap_or(Value::Null));
            }
            if e["isCompleted"].as_bool() == Some(true) {
                m.insert("isCompleted".into(), Value::Bool(true));
            }
            if e["labels"].as_array().is_some_and(|l| !l.is_empty()) {
                m.insert("labels".into(), e["labels"].clone());
            }
            if e["threadCount"].as_i64().is_some_and(|n| n > 1) {
                m.insert("threadCount".into(), e["threadCount"].clone());
            }
            let boxes = e["mailboxIds"].as_array();
            if let Some(names) = names.filter(|n| !n.is_empty())
                && let Some(boxes) = boxes.filter(|b| !b.is_empty())
            {
                let folders: Vec<Value> = boxes
                    .iter()
                    .filter_map(|id| id.as_str().and_then(|id| names.get(id)))
                    .map(|n| json!(n))
                    .collect();
                m.insert("folders".into(), Value::Array(folders));
            }
            Value::Object(m)
        })
        .collect()
}

/// 缓存层的邮件摘要转成界面方法返回的 JSON。
pub(super) fn summaries_json(list: &[EmailSummary]) -> Vec<Value> {
    list.iter()
        .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
        .collect()
}

/// "张三 <a@x.com>" 或 "a@x.com" 的列表解析成地址。
pub(super) fn parse_address_list(list: &[String]) -> Vec<Address> {
    list.iter()
        .filter_map(|s| {
            let s = s.trim();
            if s.is_empty() {
                return None;
            }
            if let Some(i) = s.rfind('<')
                && s.ends_with('>')
            {
                let name = s[..i].trim_matches(['"', ' ']).trim();
                return Some(Address {
                    name: name.to_owned(),
                    email: s[i + 1..s.len() - 1].to_owned(),
                });
            }
            Some(Address {
                name: String::new(),
                email: s.to_owned(),
            })
        })
        .collect()
}

/// 接受 RFC 3339、本机时间 YYYY-MM-DDTHH:MM:SS 与日期 YYYY-MM-DD (当天零点)。
pub(super) fn parse_mcp_time(s: &str) -> ToolResult<Timestamp> {
    let s = s.trim();
    if let Ok(t) = s.parse::<Timestamp>() {
        return Ok(t);
    }
    if let Ok(dt) = DateTime::strptime(LOCAL_DATE_TIME, s)
        && let Ok(z) = dt.to_zoned_datetime(TimeZone::system())
    {
        return Ok(z.timestamp());
    }
    if let Ok(dt) = DateTime::strptime("%Y-%m-%d", s)
        && let Ok(z) = dt.to_zoned_datetime(TimeZone::system())
    {
        return Ok(z.timestamp());
    }
    Err(fail(format!(
        "invalid time {s:?}: use RFC 3339 or YYYY-MM-DD"
    )))
}

/// 按字节截断且不切断多字节字符。
pub(super) fn truncate_text(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n…(已截断)", &s[..cut])
}

pub(super) fn clamp(v: i64, def: i64, max: i64) -> i64 {
    if v <= 0 {
        def
    } else if v > max {
        max
    } else {
        v
    }
}

/// JSON 数组的元素; 不是数组 (`null`) 时为空。
pub(super) fn array(v: Value) -> Vec<Value> {
    match v {
        Value::Array(list) => list,
        _ => Vec::new(),
    }
}

/// JSON 字符串的值; 不是字符串时为空串。
pub(super) fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

/// 本机时间 (Go 的 `time.Local`)。
pub(super) fn local_tz() -> TimeZone {
    TimeZone::system()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_text_keeps_runes_whole() {
        let s = "中".repeat(10); // 30 字节
        let got = truncate_text(&s, 10);
        assert!(got.starts_with("中中中\n"), "cut inside a rune: {got:?}");
        assert_eq!(truncate_text("abc", 10), "abc");
    }

    #[test]
    fn clamp_limits() {
        assert_eq!(clamp(0, 20, 100), 20);
        assert_eq!(clamp(-3, 20, 100), 20);
        assert_eq!(clamp(500, 20, 100), 100);
        assert_eq!(clamp(7, 20, 100), 7);
    }

    #[test]
    fn address_list() {
        let got = parse_address_list(&[
            " \"张三\" <a@x.test> ".into(),
            "b@x.test".into(),
            "  ".into(),
        ]);
        assert_eq!(
            got,
            vec![
                Address {
                    name: "张三".into(),
                    email: "a@x.test".into()
                },
                Address {
                    name: String::new(),
                    email: "b@x.test".into()
                },
            ]
        );
    }

    #[test]
    fn mcp_time_forms() {
        let utc = parse_mcp_time("2026-09-01T08:00:00Z").unwrap();
        assert_eq!(utc.as_second(), 1_788_249_600);
        let offset = parse_mcp_time("2026-09-01T16:00:00+08:00").unwrap();
        assert_eq!(offset, utc);
        let local = parse_mcp_time("2026-09-01T08:00:00").unwrap();
        let want = DateTime::strptime(LOCAL_DATE_TIME, "2026-09-01T08:00:00")
            .unwrap()
            .to_zoned_datetime(local_tz())
            .unwrap()
            .timestamp();
        assert_eq!(local, want);
        let day = parse_mcp_time("2026-09-01").unwrap();
        assert_eq!(
            day.to_zoned_datetime(local_tz())
                .strftime(LOCAL_DATE_TIME)
                .to_string(),
            "2026-09-01T00:00:00"
        );
        assert!(parse_mcp_time("next week").is_err());
    }

    #[test]
    fn summarize_shapes_like_go() {
        let list = vec![json!({
            "id": "m1", "threadId": "t1", "subject": "s", "from": [], "receivedAt": "2026-09-01T08:00:00Z",
            "preview": "p", "isUnread": true, "isFlagged": false, "hasAttachment": false,
            "isCompleted": false, "labels": [], "threadCount": 1, "mailboxIds": ["b1", "b2"],
        })];
        let plain = summarize(&list, None);
        assert_eq!(
            plain[0],
            json!({
                "id": "m1", "threadId": "t1", "subject": "s", "from": [], "receivedAt": "2026-09-01T08:00:00Z",
                "preview": "p", "isUnread": true, "isFlagged": false, "hasAttachment": false,
            })
        );
        let names = HashMap::from([("b1".to_owned(), "Inbox".to_owned())]);
        let with = summarize(&list, Some(&names));
        assert_eq!(with[0]["folders"], json!(["Inbox"]));
    }
}
