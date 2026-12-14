//! 通讯录与网盘的只读工具 (Go `mcp_tools_contacts.go`)。

use std::sync::Arc;

use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    App,
    ai_mcp_server::McpTool,
    mcp_tools::{ToolResult, account, array, call, fail, ok, read_only, str_of, tool},
    mcp_tools_calendar::require_capability,
    mcp_tools_mail::{is_textual, read_text_blob},
};
use crate::{capability, go_time};

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ContactsIn {
    query: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ContactIn {
    account_id: String,
    contact_id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct HistoryIn {
    email: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct FilesIn {
    account_id: String,
    folder_id: String,
    query: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ReadFileIn {
    account_id: String,
    file_id: String,
}

/// 前 n 个元素; 不是数组 (`null`) 时原样。
fn first_n(v: Value, n: usize) -> Value {
    match v {
        Value::Array(mut list) => {
            list.truncate(n);
            Value::Array(list)
        }
        other => other,
    }
}

async fn search_contacts(app: Arc<App>, input: ContactsIn) -> ToolResult<CallToolResult> {
    let list = call(
        &app,
        "ListContacts",
        vec![json!(""), json!(""), json!(input.query)],
    )
    .await?;
    // 目录只是补充, 服务器不支持或查询失败时照样返回通讯录结果。
    let dir = call(&app, "SearchDirectory", vec![json!(input.query)])
        .await
        .unwrap_or(Value::Null);
    ok(json!({"contacts": first_n(list, 50), "directory": first_n(dir, 20)}))
}

async fn get_contact(app: Arc<App>, input: ContactIn) -> ToolResult<CallToolResult> {
    let mut c = call(
        &app,
        "GetContact",
        vec![json!(input.account_id), json!(input.contact_id)],
    )
    .await?;
    // 照片是 data URI, 动辄几十 KB, 对模型没有用。
    if let Value::Object(c) = &mut c {
        c.insert("photo".into(), json!(""));
    }
    ok(c)
}

async fn contact_history(app: Arc<App>, input: HistoryIn) -> ToolResult<CallToolResult> {
    let addr = input.email.trim();
    if !addr.contains('@') {
        return Err(fail(
            "email must be an address; use search_contacts to find it",
        ));
    }
    let emails = array(call(&app, "RecentEmailsWith", vec![json!(addr)]).await?);
    let out: Vec<Value> = emails
        .iter()
        .map(|e| {
            json!({
                "accountId": e["accountId"], "id": e["id"], "threadId": e["threadId"], "subject": e["subject"],
                "from": e["from"], "receivedAt": e["receivedAt"], "preview": e["preview"], "isUnread": e["isUnread"],
            })
        })
        .collect();
    let events = call(&app, "UpcomingEventsWith", vec![json!(addr)])
        .await
        .unwrap_or(Value::Null);
    ok(json!({"emails": out, "upcomingEvents": events}))
}

async fn list_files(app: Arc<App>, input: FilesIn) -> ToolResult<CallToolResult> {
    let acc = account(&app, &input.account_id).await?;
    require_capability(&app, &acc, capability::FILE_NODE_URI).await?;
    let q = input.query.trim();
    let list = if q.is_empty() {
        array(call(&app, "ListFiles", vec![json!(acc), json!(input.folder_id)]).await?)
    } else {
        let mut list = array(call(&app, "SearchFiles", vec![json!(acc), json!(q)]).await?);
        list.truncate(100);
        list
    };
    let out: Vec<Value> = list.iter().map(file_entry).collect();
    // 同 Go: 没有条目时是 null。
    let files = if out.is_empty() {
        Value::Null
    } else {
        Value::Array(out)
    };
    ok(json!({"accountId": acc, "files": files}))
}

async fn read_file(app: Arc<App>, input: ReadFileIn) -> ToolResult<CallToolResult> {
    let acc = account(&app, &input.account_id).await?;
    require_capability(&app, &acc, capability::FILE_NODE_URI).await?;
    let (a2, id) = (acc.clone(), input.file_id.clone());
    let node = app
        .blocking(move |a| Ok(a.store()?.file_node_by_id(&a2, &id).ok()))
        .await?
        .ok_or_else(|| fail(format!("file {:?} not found", input.file_id)))?;
    if node.is_directory || node.blob_id.is_empty() {
        return Err(fail("this is a folder; use list_files"));
    }
    let text = read_text_blob(&app, &acc, &node.blob_id, &node.name, &node.content_type).await?;
    ok(json!({"name": node.name, "content": text}))
}

fn file_entry(n: &Value) -> Value {
    let dir = n["isDirectory"].as_bool().unwrap_or(false);
    let mut m = Map::new();
    m.insert("id".into(), n["id"].clone());
    m.insert("parentId".into(), n["parentId"].clone());
    m.insert("name".into(), n["name"].clone());
    m.insert("isDirectory".into(), json!(dir));
    if !dir {
        let (name, kind) = (str_of(&n["name"]), str_of(&n["contentType"]));
        m.insert("type".into(), json!(kind));
        m.insert("size".into(), n["size"].clone());
        m.insert("readable".into(), json!(is_textual(&name, &kind)));
    }
    if let Some(modified) = n["modified"].as_i64().filter(|m| *m > 0) {
        let at = go_time::from_unix(modified).to_zoned_datetime(jiff::tz::TimeZone::system());
        m.insert("modified".into(), json!(go_time::rfc3339(&at)));
    }
    Value::Object(m)
}

pub(super) fn add(tools: &mut Vec<McpTool>) {
    tools.extend([
        tool(
            "search_contacts",
            "搜索通讯录联系人, 同时查同一邮局的成员目录(directory, 如同事)。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "query": {
                        "description": "姓名、邮箱、电话或公司",
                        "type": "string"
                    }
                },
                "required": [
                    "query"
                ],
                "type": "object"
            }),
            read_only(),
            search_contacts,
        ),
        tool(
            "get_contact",
            "读取联系人详情: 全部邮箱、电话、地址、公司职位、备注等。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "contactId": {
                        "type": "string"
                    }
                },
                "required": [
                    "accountId",
                    "contactId"
                ],
                "type": "object"
            }),
            read_only(),
            get_contact,
        ),
        tool(
            "contact_history",
            "与某人的往来: 最近的邮件(对方发来或发给对方)与接下来有对方参加的日程。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "email": {
                        "description": "对方邮箱地址",
                        "type": "string"
                    }
                },
                "required": [
                    "email"
                ],
                "type": "object"
            }),
            read_only(),
            contact_history,
        ),
        tool(
            "list_files",
            "列出网盘目录内容, 或按文件名搜索整个网盘。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "folderId": {
                        "description": "省略时为根目录",
                        "type": "string"
                    },
                    "query": {
                        "description": "按文件名搜索整个网盘; 给了就忽略 folderId",
                        "type": "string"
                    }
                },
                "type": "object"
            }),
            read_only(),
            list_files,
        ),
        tool(
            "read_file",
            "读取网盘里文本类文件(txt/md/csv/json/xml/html 等)的内容。PDF、图片、Office 文档不支持。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "fileId": {
                        "type": "string"
                    }
                },
                "required": [
                    "fileId"
                ],
                "type": "object"
            }),
            read_only(),
            read_file,
        ),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_entries() {
        let dir = file_entry(
            &json!({"id": "d", "parentId": "", "name": "Docs", "isDirectory": true, "modified": 0}),
        );
        assert_eq!(
            dir,
            json!({"id": "d", "parentId": "", "name": "Docs", "isDirectory": true})
        );
        let file = file_entry(
            &json!({"id": "f", "parentId": "d", "name": "a.csv", "isDirectory": false,
            "contentType": "application/octet-stream", "size": 3, "modified": 1_700_000_000}),
        );
        assert_eq!(file["readable"], json!(true));
        assert_eq!(file["type"], json!("application/octet-stream"));
        let at = file["modified"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap();
        assert_eq!(at.as_second(), 1_700_000_000);
    }
}
