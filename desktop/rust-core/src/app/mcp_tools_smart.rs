//! 筛选文件夹 (smart_folders.rs) 的工具 (Go `mcp_tools_smart.go`)。筛选文件夹只是一组条件,
//! 增删改都不动邮件, 所以都直接可用。

use std::sync::Arc;

use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    App,
    ai_mcp_server::McpTool,
    args::reply,
    mcp_tools::{ToolResult, array, call, clamp, fail, ok, read_only, summarize, tool, write},
    smart_folders::{SMART_VIEW_PREFIX, SmartFolder},
};

/// 统一视图与单个账号之间的分隔 (同 unified.rs 的 `VIEW_ACCOUNT_SEPARATOR`)。
const VIEW_ACCOUNT_SEPARATOR: char = '@';

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct NoInput {}

/// 新建与修改共用的条件; 修改时没给的条件保持原样。
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Fields {
    name: Option<String>,
    unread: Option<bool>,
    flag: Option<String>,
    tags: Option<Vec<String>>,
    attachment: Option<bool>,
    from: Option<String>,
    accounts: Option<Vec<String>>,
    scope: Option<String>,
}

impl Fields {
    fn apply(self, f: &mut SmartFolder) {
        if let Some(v) = self.name {
            f.name = v;
        }
        if let Some(v) = self.unread {
            f.unread = v;
        }
        if let Some(v) = self.flag {
            f.flag = v;
        }
        if let Some(v) = self.tags {
            f.tags = v;
        }
        if let Some(v) = self.attachment {
            f.attachment = v;
        }
        if let Some(v) = self.from {
            f.from = v;
        }
        if let Some(v) = self.accounts {
            f.accounts = v;
        }
        if let Some(v) = self.scope {
            f.scope = v;
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ListIn {
    id: String,
    account_id: String,
    limit: i64,
    offset: i64,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct UpdateIn {
    id: String,
    #[serde(flatten)]
    fields: Fields,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct IdIn {
    id: String,
}

async fn list_smart_folders(app: Arc<App>, _: NoInput) -> ToolResult<CallToolResult> {
    let folders = array(call(&app, "GetSmartFolders", vec![]).await?);
    let counts = call(&app, "SmartFolderCounts", vec![]).await?;
    let out: Vec<Value> = folders
        .into_iter()
        .map(|f| {
            let c = f["id"].as_str().map(|id| &counts[id]).unwrap_or(&Value::Null);
            json!({"folder": f, "total": c["total"].as_i64().unwrap_or(0), "unread": c["unread"].as_i64().unwrap_or(0)})
        })
        .collect();
    ok(json!({"smartFolders": out}))
}

async fn list_smart_folder_emails(app: Arc<App>, input: ListIn) -> ToolResult<CallToolResult> {
    let id = input.id.trim();
    if id.is_empty() {
        return Err(fail("id is empty"));
    }
    if input.offset <= 0 {
        call(&app, "RefreshSmartFolder", vec![json!(id)]).await?;
    }
    let mut view = format!("{SMART_VIEW_PREFIX}{id}");
    if !input.account_id.is_empty() {
        view.push(VIEW_ACCOUNT_SEPARATOR);
        view.push_str(&input.account_id);
    }
    let list = array(
        call(
            &app,
            "ListUnified",
            vec![
                json!(view),
                json!(clamp(input.limit, 20, 100)),
                json!(input.offset),
            ],
        )
        .await?,
    );
    ok(json!({"id": id, "emails": summarize(&list, None)}))
}

async fn save(app: &Arc<App>, f: SmartFolder) -> ToolResult<CallToolResult> {
    let saved = call(app, "SaveSmartFolder", vec![reply(f)?]).await?;
    ok(json!({"folder": saved}))
}

async fn create_smart_folder(app: Arc<App>, input: Fields) -> ToolResult<CallToolResult> {
    let mut f = SmartFolder::default();
    input.apply(&mut f);
    save(&app, f).await
}

async fn update_smart_folder(app: Arc<App>, input: UpdateIn) -> ToolResult<CallToolResult> {
    let mut f = smart_folder(&app, &input.id).await?;
    input.fields.apply(&mut f);
    save(&app, f).await
}

async fn delete_smart_folder(app: Arc<App>, input: IdIn) -> ToolResult<CallToolResult> {
    smart_folder(&app, &input.id).await?;
    call(&app, "DeleteSmartFolder", vec![json!(input.id)]).await?;
    ok(json!({"ok": true}))
}

/// 按 id 取一个筛选文件夹 (本机账号 id), 不存在时报 2253。
async fn smart_folder(app: &Arc<App>, id: &str) -> ToolResult<SmartFolder> {
    let id = id.trim().to_owned();
    Ok(app.blocking(move |a| a.smart_folder_by_id(&id)).await?)
}

pub(super) fn add(tools: &mut Vec<McpTool>) {
    tools.extend([
        tool(
            "list_smart_folders",
            "列出筛选文件夹 (用户按条件组合的跨账号视图, 侧栏「全部账号」里) 及其条件、本机缓存里的邮件数与未读数。",
            json!({
                "additionalProperties": false,
                "type": "object"
            }),
            read_only(),
            list_smart_folders,
        ),
        tool(
            "list_smart_folder_emails",
            "按时间倒序列出筛选文件夹里的邮件摘要, 每封带 accountId。条件里有旗标或标签时先让服务器补齐本机没有的旧邮件, 其它条件只看本机缓存。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "只看其中一个账号; 省略时合并筛选文件夹里的所有账号",
                        "type": "string"
                    },
                    "id": {
                        "description": "筛选文件夹 id (list_smart_folders)",
                        "type": "string"
                    },
                    "limit": {
                        "description": "条数, 默认 20, 最多 100",
                        "type": "integer"
                    },
                    "offset": {
                        "type": "integer"
                    }
                },
                "required": [
                    "id"
                ],
                "type": "object"
            }),
            read_only(),
            list_smart_folder_emails,
        ),
        tool(
            "create_smart_folder",
            "新建筛选文件夹: 各条件同时满足, 没给的条件不筛选。只是一个视图, 不移动邮件。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accounts": {
                        "description": "只看这些账号 (list_accounts 的 id); 省略或空数组为并入「全部账号」的所有账号",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "attachment": {
                        "description": "只列有附件的",
                        "type": [
                            "null",
                            "boolean"
                        ]
                    },
                    "flag": {
                        "description": "待办旗标: flagged(待办/星标)、completed(已完成), 空串不限",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "from": {
                        "description": "发件人名字或地址里包含的文字",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "name": {
                        "description": "名称, 显示在侧栏",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "scope": {
                        "description": "在哪些文件夹里找: 空串同「未读」(不含已发送、草稿、垃圾邮件、已删除), inbox 只在收件箱, all 除垃圾邮件与已删除外的全部",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "tags": {
                        "description": "标签关键字 (见 list_mailboxes 的 labels), 有其中任意一个即可; 修改时给空数组清掉",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "unread": {
                        "description": "只列未读",
                        "type": [
                            "null",
                            "boolean"
                        ]
                    }
                },
                "type": "object"
            }),
            write(false, false),
            create_smart_folder,
        ),
        tool(
            "update_smart_folder",
            "修改筛选文件夹的名称或条件, 没给的保持原样。不影响邮件。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accounts": {
                        "description": "只看这些账号 (list_accounts 的 id); 省略或空数组为并入「全部账号」的所有账号",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "attachment": {
                        "description": "只列有附件的",
                        "type": [
                            "null",
                            "boolean"
                        ]
                    },
                    "flag": {
                        "description": "待办旗标: flagged(待办/星标)、completed(已完成), 空串不限",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "from": {
                        "description": "发件人名字或地址里包含的文字",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "id": {
                        "description": "筛选文件夹 id (list_smart_folders)",
                        "type": "string"
                    },
                    "name": {
                        "description": "名称, 显示在侧栏",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "scope": {
                        "description": "在哪些文件夹里找: 空串同「未读」(不含已发送、草稿、垃圾邮件、已删除), inbox 只在收件箱, all 除垃圾邮件与已删除外的全部",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "tags": {
                        "description": "标签关键字 (见 list_mailboxes 的 labels), 有其中任意一个即可; 修改时给空数组清掉",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "unread": {
                        "description": "只列未读",
                        "type": [
                            "null",
                            "boolean"
                        ]
                    }
                },
                "required": [
                    "id"
                ],
                "type": "object"
            }),
            write(false, true),
            update_smart_folder,
        ),
        tool(
            "delete_smart_folder",
            "删除筛选文件夹 (只删条件, 里面列出的邮件不受影响)。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "id": {
                        "description": "筛选文件夹 id (list_smart_folders)",
                        "type": "string"
                    }
                },
                "required": [
                    "id"
                ],
                "type": "object"
            }),
            write(true, true),
            delete_smart_folder,
        ),
    ]);
}
