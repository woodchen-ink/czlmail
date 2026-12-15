//! 日历与任务工具 (Go `mcp_tools_calendar.go`)。新建日程/任务、勾选完成直接可用;
//! 修改删除已有日程与任务、回复邀请需开「允许 AI 整理邮件与日程」。
//! 不提供添加参加者: 那会由服务器向他人发邀请, 等于发信。
//! 时间一律是本机时间 YYYY-MM-DDTHH:MM:SS, 与界面相同, 写回时换算到事件自己的时区。

use std::{sync::Arc, time::Duration};

use jiff::{civil::DateTime, tz::TimeZone};
use rmcp::model::CallToolResult;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    App,
    ai_mcp_server::McpTool,
    mcp_tools::{
        LOCAL_DATE_TIME, SETTING_ALLOW_MODIFY, ToolError, ToolResult, account, array, call, fail,
        local_tz, ok, outward, parse_mcp_time, read_only, require, str_of, tool, write,
    },
};
use crate::{capability, go_time};

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct NoInput {}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct EventsIn {
    from: String,
    to: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct GetEventIn {
    account_id: String,
    event_id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CreateEventIn {
    title: String,
    start: String,
    end: String,
    all_day: bool,
    location: String,
    description: String,
    alert_minutes: Option<Vec<i64>>,
    account_id: String,
    calendar_id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct UpdateEventIn {
    account_id: String,
    event_id: String,
    recurrence_id: String,
    title: Option<String>,
    start: Option<String>,
    end: Option<String>,
    all_day: Option<bool>,
    location: Option<String>,
    description: Option<String>,
    alert_minutes: Option<Vec<i64>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DeleteEventIn {
    account_id: String,
    event_id: String,
    recurrence_id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RespondIn {
    account_id: String,
    event_id: String,
    status: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ListTasksIn {
    include_completed: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CreateTaskIn {
    title: String,
    description: String,
    due: String,
    due_all_day: bool,
    priority: i64,
    account_id: String,
    calendar_id: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CompleteTaskIn {
    account_id: String,
    task_id: String,
    completed: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct UpdateTaskIn {
    account_id: String,
    task_id: String,
    title: Option<String>,
    description: Option<String>,
    due: Option<String>,
    due_all_day: Option<bool>,
    priority: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct DeleteTaskIn {
    account_id: String,
    task_id: String,
}

async fn list_calendars(app: Arc<App>, _: NoInput) -> ToolResult<CallToolResult> {
    let cals = array(call(&app, "ListCalendars", vec![]).await?);
    let out: Vec<Value> = cals
        .iter()
        .map(|c| {
            json!({"accountId": c["accountId"], "id": c["id"], "name": c["name"], "isDefault": c["isDefault"],
                "readOnly": !can_write_calendar(c)})
        })
        .collect();
    ok(json!({"calendars": out}))
}

async fn list_events(app: Arc<App>, input: EventsIn) -> ToolResult<CallToolResult> {
    let from = parse_mcp_time(&input.from)?;
    let to = parse_mcp_time(&input.to)?;
    let rfc = |t: jiff::Timestamp| go_time::rfc3339(&t.to_zoned_datetime(local_tz()));
    let list = call(&app, "ListEvents", vec![json!(rfc(from)), json!(rfc(to))]).await?;
    ok(json!({"events": list}))
}

async fn get_event(app: Arc<App>, input: GetEventIn) -> ToolResult<CallToolResult> {
    ok(call(
        &app,
        "GetEvent",
        vec![json!(input.account_id), json!(input.event_id)],
    )
    .await?)
}

async fn create_event(app: Arc<App>, input: CreateEventIn) -> ToolResult<CallToolResult> {
    let (acc, cal) = calendar(&app, &input.account_id, &input.calendar_id).await?;
    let ev = json!({
        "accountId": acc, "id": "", "calendarId": cal, "title": input.title, "description": input.description,
        "location": input.location, "start": input.start, "end": input.end, "allDay": input.all_day,
        "timeZone": "", "recurrence": null, "alertMinutes": input.alert_minutes.unwrap_or_default(),
        "scope": "", "recurrenceId": "", "virtualLocation": "", "attendees": null,
    });
    let id = call(&app, "SaveEvent", vec![ev]).await?;
    ok(json!({"accountId": acc, "eventId": id}))
}

async fn update_event(app: Arc<App>, input: UpdateEventIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_MODIFY).await?;
    let d = call(
        &app,
        "GetEvent",
        vec![json!(input.account_id), json!(input.event_id)],
    )
    .await?;
    if d["readOnly"].as_bool() == Some(true) {
        return Err(fail("this calendar is read-only"));
    }
    let mut start = str_of(&d["start"]);
    let mut end = str_of(&d["end"]);
    let mut scope = "";
    if !input.recurrence_id.is_empty() {
        // 只改一次: 默认时间取这一次原本的时间, 而不是系列第一次的。
        (start, end) = occurrence_times(&d, &input.recurrence_id)?;
        scope = "this";
    }
    // 参加者传 null: 不改参加者, 否则会清掉参加者的回复状态。
    let ev = json!({
        "accountId": input.account_id, "id": d["id"], "calendarId": d["calendarId"],
        "title": input.title.unwrap_or_else(|| str_of(&d["title"])),
        "description": input.description.unwrap_or_else(|| str_of(&d["description"])),
        "location": input.location.unwrap_or_else(|| str_of(&d["location"])),
        "start": input.start.unwrap_or(start),
        "end": input.end.unwrap_or(end),
        "allDay": input.all_day.unwrap_or(d["allDay"].as_bool().unwrap_or(false)),
        "timeZone": d["timeZone"], "recurrence": d["recurrence"],
        "alertMinutes": input.alert_minutes.map_or_else(|| json!(array(d["alertMinutes"].clone())), |m| json!(m)),
        "scope": scope, "recurrenceId": input.recurrence_id,
        "virtualLocation": d["virtualLocation"], "attendees": null,
    });
    call(&app, "SaveEvent", vec![ev]).await?;
    ok(json!({"ok": true}))
}

async fn delete_event(app: Arc<App>, input: DeleteEventIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_MODIFY).await?;
    let scope = if input.recurrence_id.is_empty() {
        ""
    } else {
        "this"
    };
    call(
        &app,
        "DeleteEvent",
        vec![
            json!(input.account_id),
            json!(input.event_id),
            json!(input.recurrence_id),
            json!(scope),
        ],
    )
    .await?;
    ok(json!({"ok": true}))
}

async fn respond_event(app: Arc<App>, input: RespondIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_MODIFY).await?;
    call(
        &app,
        "RespondEvent",
        vec![
            json!(input.account_id),
            json!(input.event_id),
            json!(input.status),
        ],
    )
    .await?;
    ok(json!({"ok": true}))
}

async fn list_tasks(app: Arc<App>, input: ListTasksIn) -> ToolResult<CallToolResult> {
    let list = call(&app, "ListTasks", vec![]).await?;
    if input.include_completed {
        return ok(json!({"tasks": list}));
    }
    let open: Vec<Value> = array(list)
        .into_iter()
        .filter(|t| t["completed"].as_bool() != Some(true))
        .collect();
    ok(json!({"tasks": open}))
}

async fn create_task(app: Arc<App>, input: CreateTaskIn) -> ToolResult<CallToolResult> {
    let (acc, cal) = calendar(&app, &input.account_id, &input.calendar_id).await?;
    let task = json!({
        "accountId": acc, "id": "", "calendarId": cal, "title": input.title, "description": input.description,
        "due": input.due, "dueAllDay": input.due_all_day, "priority": input.priority,
        "completed": false, "progress": "",
    });
    let id = call(&app, "SaveTask", vec![task]).await?;
    ok(json!({"accountId": acc, "taskId": id}))
}

async fn complete_task(app: Arc<App>, input: CompleteTaskIn) -> ToolResult<CallToolResult> {
    call(
        &app,
        "SetTaskCompleted",
        vec![
            json!(input.account_id),
            json!(input.task_id),
            json!(input.completed),
        ],
    )
    .await?;
    ok(json!({"ok": true}))
}

async fn update_task(app: Arc<App>, input: UpdateTaskIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_MODIFY).await?;
    let t = find_task(&app, &input.account_id, &input.task_id).await?;
    let task = json!({
        "accountId": t["accountId"], "id": t["id"], "calendarId": t["calendarId"],
        "title": input.title.unwrap_or_else(|| str_of(&t["title"])),
        "description": input.description.unwrap_or_else(|| str_of(&t["description"])),
        "due": input.due.unwrap_or_else(|| str_of(&t["due"])),
        "dueAllDay": input.due_all_day.unwrap_or(t["dueAllDay"].as_bool().unwrap_or(false)),
        "priority": input.priority.unwrap_or(t["priority"].as_i64().unwrap_or(0)),
        "completed": t["completed"].as_bool().unwrap_or(false),
        "progress": str_of(&t["progress"]),
    });
    call(&app, "SaveTask", vec![task]).await?;
    ok(json!({"ok": true}))
}

async fn delete_task(app: Arc<App>, input: DeleteTaskIn) -> ToolResult<CallToolResult> {
    require(&app, SETTING_ALLOW_MODIFY).await?;
    call(
        &app,
        "DeleteTask",
        vec![json!(input.account_id), json!(input.task_id)],
    )
    .await?;
    ok(json!({"ok": true}))
}

/// 服务器明确不支持某能力时返回带码的英文说明 (Go 的 `requireCapability`), 而不是空列表或含糊的错误。
/// 不等会话恢复, 也不在离线时拦: 没连上时照常交给后面的调用报。
pub(super) async fn require_capability(
    app: &Arc<App>,
    account_id: &str,
    uri: &str,
) -> ToolResult<()> {
    let Ok(route) = app.route_within(account_id, Duration::ZERO).await else {
        return Ok(());
    };
    let Ok(s) = route.syncer() else {
        return Ok(());
    };
    s.require(account_id, uri).map_err(ToolError::from)
}

/// 新建日程/任务的日历: 指定了就用, 否则个人账号的默认日历 (没有标默认时取第一个)。
async fn calendar(
    app: &Arc<App>,
    account_id: &str,
    calendar_id: &str,
) -> ToolResult<(String, String)> {
    if !calendar_id.is_empty() {
        if account_id.is_empty() {
            return Err(fail("accountId is required together with calendarId"));
        }
        return Ok((account_id.to_owned(), calendar_id.to_owned()));
    }
    let acc = account(app, account_id).await?;
    require_capability(app, &acc, capability::CALENDARS_URI).await?;
    let cals = array(call(app, "ListCalendars", vec![]).await?);
    let mut cal = String::new();
    for c in &cals {
        if str_of(&c["accountId"]) == acc
            && can_write_calendar(c)
            && (cal.is_empty() || c["isDefault"].as_bool() == Some(true))
        {
            cal = str_of(&c["id"]);
        }
    }
    if cal.is_empty() {
        return Err(fail("no writable calendar in this account"));
    }
    Ok((acc, cal))
}

fn can_write_calendar(c: &Value) -> bool {
    let rights = &c["myRights"];
    rights.is_null()
        || rights["mayWriteAll"].as_bool() == Some(true)
        || rights["mayWriteOwn"].as_bool() == Some(true)
}

async fn find_task(app: &Arc<App>, account_id: &str, id: &str) -> ToolResult<Value> {
    array(call(app, "ListTasks", vec![]).await?)
        .into_iter()
        .find(|t| {
            str_of(&t["id"]) == id
                && (account_id.is_empty() || str_of(&t["accountId"]) == account_id)
        })
        .ok_or_else(|| fail(format!("task {id:?} not found")))
}

/// 重复日程某一次原本的本机开始与结束时间。
/// recurrenceId 是该次在事件自己时区里的 LocalDateTime, 时长沿用系列的。
fn occurrence_times(d: &Value, recurrence_id: &str) -> ToolResult<(String, String)> {
    let event_tz = str_of(&d["timeZone"]);
    let loc = if !event_tz.is_empty() && d["allDay"].as_bool() != Some(true) {
        TimeZone::get(&event_tz).unwrap_or_else(|_| local_tz())
    } else {
        local_tz()
    };
    let local = |s: &str, tz: TimeZone| {
        DateTime::strptime(LOCAL_DATE_TIME, s)
            .ok()
            .and_then(|dt| dt.to_zoned_datetime(tz).ok())
            .map(|z| z.timestamp())
    };
    let at = local(recurrence_id, loc)
        .ok_or_else(|| fail(format!("invalid recurrenceId {recurrence_id:?}")))?;
    let (Some(start), Some(end)) = (
        local(&str_of(&d["start"]), local_tz()),
        local(&str_of(&d["end"]), local_tz()),
    ) else {
        return Err(fail("event has no valid start time"));
    };
    let fmt = |t: jiff::Timestamp| {
        t.to_zoned_datetime(local_tz())
            .strftime(LOCAL_DATE_TIME)
            .to_string()
    };
    let until = at
        .checked_add(end.duration_since(start))
        .map_err(|_| fail("event has no valid start time"))?;
    Ok((fmt(at), fmt(until)))
}

pub(super) fn add(tools: &mut Vec<McpTool>) {
    tools.extend([
        tool(
            "list_calendars",
            "列出日历(含共享账号的日历)。isDefault 是新建日程的默认日历。",
            json!({
                "additionalProperties": false,
                "type": "object"
            }),
            read_only(),
            list_calendars,
        ),
        tool(
            "list_events",
            "列出时间段内的日程(已展开重复日程)。修改或删除重复日程的某一次时带上该次的 recurrenceId。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "from": {
                        "description": "开始, RFC 3339 或 YYYY-MM-DD",
                        "type": "string"
                    },
                    "to": {
                        "description": "结束(不含), RFC 3339 或 YYYY-MM-DD; 最多 400 天",
                        "type": "string"
                    }
                },
                "required": [
                    "from",
                    "to"
                ],
                "type": "object"
            }),
            read_only(),
            list_events,
        ),
        tool(
            "get_event",
            "读取日程详情: 描述、重复规则、提醒、参加者及其回复状态、我的回复状态。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "eventId": {
                        "type": "string"
                    }
                },
                "required": [
                    "accountId",
                    "eventId"
                ],
                "type": "object"
            }),
            read_only(),
            get_event,
        ),
        tool(
            "create_event",
            "新建日程(不邀请参加者)。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "与 calendarId 一起指定日历; 都省略时用主登录个人账号的默认日历",
                        "type": "string"
                    },
                    "alertMinutes": {
                        "description": "提前多少分钟提醒, 如 [15]",
                        "items": {
                            "type": "integer"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "allDay": {
                        "type": "boolean"
                    },
                    "calendarId": {
                        "description": "见 list_calendars",
                        "type": "string"
                    },
                    "description": {
                        "type": "string"
                    },
                    "end": {
                        "description": "本机时间; 全天日程为最后一天的次日零点",
                        "type": "string"
                    },
                    "location": {
                        "type": "string"
                    },
                    "start": {
                        "description": "本机时间 YYYY-MM-DDTHH:MM:SS; 全天日程取当天零点",
                        "type": "string"
                    },
                    "title": {
                        "type": "string"
                    }
                },
                "required": [
                    "title",
                    "start",
                    "end"
                ],
                "type": "object"
            }),
            write(false, false),
            create_event,
        ),
        tool(
            "update_event",
            "修改日程, 只改传入的字段。需要用户开启「允许 AI 整理邮件与日程」。有参加者的会议改动不会通知参加者。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "alertMinutes": {
                        "description": "替换提醒; 省略则不变",
                        "items": {
                            "type": "integer"
                        },
                        "type": [
                            "null",
                            "array"
                        ]
                    },
                    "allDay": {
                        "type": [
                            "null",
                            "boolean"
                        ]
                    },
                    "description": {
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "end": {
                        "description": "本机时间",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "eventId": {
                        "type": "string"
                    },
                    "location": {
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "recurrenceId": {
                        "description": "只改重复日程的这一次(取自 list_events); 省略则改整个系列",
                        "type": "string"
                    },
                    "start": {
                        "description": "本机时间 YYYY-MM-DDTHH:MM:SS",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "title": {
                        "type": [
                            "null",
                            "string"
                        ]
                    }
                },
                "required": [
                    "accountId",
                    "eventId"
                ],
                "type": "object"
            }),
            write(true, true),
            update_event,
        ),
        tool(
            "delete_event",
            "删除日程或重复日程的某一次。需要用户开启「允许 AI 整理邮件与日程」。删除有参加者的会议时服务器会通知参加者。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "eventId": {
                        "type": "string"
                    },
                    "recurrenceId": {
                        "description": "只删重复日程的这一次; 省略则删除整个系列",
                        "type": "string"
                    }
                },
                "required": [
                    "accountId",
                    "eventId"
                ],
                "type": "object"
            }),
            write(true, true),
            delete_event,
        ),
        tool(
            "respond_event",
            "以受邀者身份回复会议邀请, 服务器会把回复发给组织者。需要用户开启「允许 AI 整理邮件与日程」。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "eventId": {
                        "type": "string"
                    },
                    "status": {
                        "description": "accepted(接受)、tentative(暂定)、declined(拒绝)",
                        "type": "string"
                    }
                },
                "required": [
                    "accountId",
                    "eventId",
                    "status"
                ],
                "type": "object"
            }),
            outward(),
            respond_event,
        ),
        tool(
            "list_tasks",
            "列出任务(待办), 未完成的在前、按截止时间排序。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "includeCompleted": {
                        "description": "同时列出已完成的任务",
                        "type": "boolean"
                    }
                },
                "type": "object"
            }),
            read_only(),
            list_tasks,
        ),
        tool(
            "create_task",
            "新建任务(待办)。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "description": "与 calendarId 一起指定; 都省略时用主登录个人账号的默认日历",
                        "type": "string"
                    },
                    "calendarId": {
                        "type": "string"
                    },
                    "description": {
                        "type": "string"
                    },
                    "due": {
                        "description": "截止时间, 本机时间 YYYY-MM-DDTHH:MM:SS; 省略表示无截止",
                        "type": "string"
                    },
                    "dueAllDay": {
                        "description": "截止到某天而不是具体时刻",
                        "type": "boolean"
                    },
                    "priority": {
                        "description": "0 无, 1 最高 … 9 最低(常用 1 高 / 5 中 / 9 低)",
                        "type": "integer"
                    },
                    "title": {
                        "type": "string"
                    }
                },
                "required": [
                    "title"
                ],
                "type": "object"
            }),
            write(false, false),
            create_task,
        ),
        tool(
            "complete_task",
            "把任务标为完成或未完成。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "completed": {
                        "description": "true 标为完成, false 恢复为未完成",
                        "type": "boolean"
                    },
                    "taskId": {
                        "type": "string"
                    }
                },
                "required": [
                    "accountId",
                    "taskId",
                    "completed"
                ],
                "type": "object"
            }),
            write(false, true),
            complete_task,
        ),
        tool(
            "update_task",
            "修改任务, 只改传入的字段。需要用户开启「允许 AI 整理邮件与日程」。只是勾选完成请用 complete_task。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "description": {
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "due": {
                        "description": "本机时间 YYYY-MM-DDTHH:MM:SS; 空字符串表示去掉截止时间",
                        "type": [
                            "null",
                            "string"
                        ]
                    },
                    "dueAllDay": {
                        "type": [
                            "null",
                            "boolean"
                        ]
                    },
                    "priority": {
                        "type": [
                            "null",
                            "integer"
                        ]
                    },
                    "taskId": {
                        "type": "string"
                    },
                    "title": {
                        "type": [
                            "null",
                            "string"
                        ]
                    }
                },
                "required": [
                    "accountId",
                    "taskId"
                ],
                "type": "object"
            }),
            write(true, true),
            update_task,
        ),
        tool(
            "delete_task",
            "删除任务。需要用户开启「允许 AI 整理邮件与日程」。",
            json!({
                "additionalProperties": false,
                "properties": {
                    "accountId": {
                        "type": "string"
                    },
                    "taskId": {
                        "type": "string"
                    }
                },
                "required": [
                    "accountId",
                    "taskId"
                ],
                "type": "object"
            }),
            write(true, true),
            delete_task,
        ),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occurrence_times_keep_duration() {
        let d = json!({"start": "2026-09-01T09:00:00", "end": "2026-09-01T10:30:00", "timeZone": "", "allDay": false});
        let (start, end) = occurrence_times(&d, "2026-09-08T09:00:00").unwrap();
        assert_eq!(start, "2026-09-08T09:00:00");
        assert_eq!(end, "2026-09-08T10:30:00");
        assert!(occurrence_times(&d, "next week").is_err());
    }

    #[test]
    fn writable_calendars() {
        assert!(can_write_calendar(&json!({"myRights": null})));
        assert!(can_write_calendar(
            &json!({"myRights": {"mayWriteOwn": true}})
        ));
        assert!(!can_write_calendar(&json!({"myRights": {"mayRead": true}})));
    }
}
