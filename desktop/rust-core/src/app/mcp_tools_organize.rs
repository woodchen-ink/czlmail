//! 整理邮件的工具 (Go `mcp_tools_organize.go`)。已读、星标、标签不丢数据, 直接可用;
//! 移动 (含归档、移到回收站、标为垃圾邮件) 会让邮件离开用户视线, 需开「允许 AI 整理邮件与日程」。
//! 不提供彻底删除与清空文件夹: 回收站里的邮件还能找回, 这是提示注入时的最后一道保险。

use std::sync::Arc;

use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::json;

use super::{
    App,
    ai_mcp_server::McpTool,
    mcp_tools::{
        SETTING_ALLOW_MODIFY, ToolResult, account, call, fail, mailbox, ok, require, tool, write,
    },
};

/// 一次操作的邮件数上限, 避免一次调用改动整个邮箱。
const MAX_BATCH: usize = 200;

/// 参数校验并解析账号。
async fn batch(app: &Arc<App>, account_id: &str, ids: &Option<Vec<String>>) -> ToolResult<String> {
    let n = ids.as_ref().map_or(0, Vec::len);
    if n == 0 {
        return Err(fail("emailIds is empty"));
    }
    if n > MAX_BATCH {
        return Err(fail(format!("at most {MAX_BATCH} emails per call")));
    }
    account(app, account_id).await
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct MarkIn {
    account_id: String,
    email_ids: Option<Vec<String>>,
    read: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct FlagIn {
    account_id: String,
    email_ids: Option<Vec<String>>,
    flagged: bool,
    completed: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct LabelIn {
    account_id: String,
    email_ids: Option<Vec<String>>,
    label: String,
    remove: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct MoveIn {
    account_id: String,
    email_ids: Option<Vec<String>>,
    to: String,
}

async fn mark_read(app: Arc<App>, input: MarkIn) -> ToolResult<CallToolResult> {
    let acc = batch(&app, &input.account_id, &input.email_ids).await?;
    call(
        &app,
        "MarkRead",
        vec![json!(acc), json!(input.email_ids), json!(input.read)],
    )
    .await?;
    ok(json!({"ok": true}))
}

async fn flag_emails(app: Arc<App>, input: FlagIn) -> ToolResult<CallToolResult> {
    let acc = batch(&app, &input.account_id, &input.email_ids).await?;
    let task_flags = call(&app, "GetSettings", vec![])
        .await
        .is_ok_and(|s| s["taskFlags"].as_bool() == Some(true));
    // 待办旗标模式下取消要连 $completed 一起清, 与界面上「清除旗标」一致。
    if input.completed || task_flags {
        let state = if input.completed {
            "completed"
        } else if input.flagged {
            "flagged"
        } else {
            "none"
        };
        call(
            &app,
            "SetTaskFlag",
            vec![json!(acc), json!(input.email_ids), json!(state)],
        )
        .await?;
    } else {
        call(
            &app,
            "MarkFlagged",
            vec![json!(acc), json!(input.email_ids), json!(input.flagged)],
        )
        .await?;
    }
    ok(json!({"ok": true}))
}

async fn set_label(app: Arc<App>, input: LabelIn) -> ToolResult<CallToolResult> {
    let acc = batch(&app, &input.account_id, &input.email_ids).await?;
    call(
        &app,
        "SetLabel",
        vec![
            json!(acc),
            json!(input.email_ids),
            json!(input.label),
            json!(!input.remove),
        ],
    )
    .await?;
    ok(json!({"ok": true}))
}

async fn move_emails(app: Arc<App>, input: MoveIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_MODIFY).await?;
    let acc = batch(&app, &input.account_id, &input.email_ids).await?;
    let ids = json!(input.email_ids);
    match input.to.as_str() {
        "archive" => call(&app, "ArchiveEmails", vec![json!(acc), ids]).await?,
        "trash" => call(&app, "TrashEmails", vec![json!(acc), ids]).await?,
        // 与界面相同, 同时打 $junk 供服务端学习。
        "junk" => call(&app, "MarkJunk", vec![json!(acc), ids, json!(true)]).await?,
        other => {
            let mbox = mailbox(&app, &acc, other).await?;
            call(&app, "MoveEmails", vec![json!(acc), ids, json!(mbox)]).await?
        }
    };
    ok(json!({"ok": true, "moved": input.email_ids.map_or(0, |v| v.len())}))
}

pub(super) fn add(tools: &mut Vec<McpTool>) {
    tools.extend([
        tool(
            "mark_read",
            "标记邮件为已读或未读。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "emailIds": {
                        "description": "邮件 id, 一次最多 200 封",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "read": {
                        "description": "true 标为已读, false 标为未读",
                        "type": "boolean"
                    }
                },
                "required": [
                    "emailIds",
                    "read"
                ],
                "type": "object"
            }),
            write(false, true),
            mark_read,
        ),
        tool(
            "flag_emails",
            "给邮件加上或取消星标。用户在设置里开了待办旗标时星标显示为待办旗标, 还可以标为已完成 (isCompleted)。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "completed": {
                        "description": "true 时标为已完成的待办(去掉星标/旗标, 记为已完成); 只在用户开了待办旗标时用",
                        "type": "boolean"
                    },
                    "emailIds": {
                        "description": "邮件 id, 一次最多 200 封",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "flagged": {
                        "description": "true 加星标(待办), false 取消",
                        "type": "boolean"
                    }
                },
                "required": [
                    "emailIds",
                    "flagged"
                ],
                "type": "object"
            }),
            write(false, true),
            flag_emails,
        ),
        tool(
            "set_label",
            "给邮件添加或去掉标签。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "emailIds": {
                        "description": "邮件 id, 一次最多 200 封",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "label": {
                        "description": "标签名, 只能用可见 ASCII 字符(服务器不接受中文标签); 已有标签见 list_mailboxes",
                        "type": "string"
                    },
                    "remove": {
                        "description": "true 时去掉该标签",
                        "type": "boolean"
                    }
                },
                "required": [
                    "emailIds",
                    "label"
                ],
                "type": "object"
            }),
            write(false, true),
            set_label,
        ),
        tool(
            "move_emails",
            "移动邮件: 归档、移到回收站、标为垃圾邮件或移到指定文件夹。需要用户开启「允许 AI 整理邮件与日程」。不会彻底删除。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "省略时为主登录的个人账号",
                        "type": "string"
                    },
                    "emailIds": {
                        "description": "邮件 id, 一次最多 200 封",
                        "items": {
                            "type": "string"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "to": {
                        "description": "目标: archive(归档)、trash(回收站)、junk(垃圾邮件), 或文件夹 id/名称/类别",
                        "type": "string"
                    }
                },
                "required": [
                    "emailIds",
                    "to"
                ],
                "type": "object"
            }),
            write(true, true),
            move_emails,
        ),
    ]);
}
