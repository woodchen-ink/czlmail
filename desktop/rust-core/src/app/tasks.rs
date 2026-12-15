//! 待办: Stalwart 把任务存为 `@type=Task` 的 CalendarEvent (Go `api_calendar_extra.go` 的任务部分)。

use std::sync::Arc;

use jiff::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{
    App, Args, LocalMethod,
    args::reply,
    calendar_support::{
        CALENDAR_EVENT, Creates, Updates, go_arg, id_set, local_text, local_time_zone, object,
        parse_form_time, set_pim, without_nulls,
    },
    reminders::start_of_local_day,
};
use crate::{
    AppError, AppResult,
    pim::{self, Event, parse_event, parse_local_in},
};

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "ListTasks" => |a, _| reply(list_tasks(a, Timestamp::now())?),
        _ => return None,
    })
}

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SaveTask" => {
            async {
                let input: TaskInput = go_arg(args, 0, method)?;
                reply(app.save_task(input).await?)
            }
            .await
        }
        "DeleteTask" => {
            async {
                app.delete_task(&args.get::<String>(0)?, &args.get::<String>(1)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        "SetTaskCompleted" => {
            async {
                let completed: bool = args.get(2)?;
                app.set_task_progress(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    progress_from_completed(completed),
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "SetTaskProgress" => {
            async {
                app.set_task_progress(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        _ => return None,
    })
}

/// 任务列表的一行。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskItem {
    pub(super) account_id: String,
    pub(super) id: String,
    pub(super) calendar_id: String,
    pub(super) title: String,
    pub(super) description: String,
    /// 本机时间 LocalDateTime, 没有截止时间时为空。
    pub(super) due: String,
    pub(super) due_all_day: bool,
    pub(super) completed: bool,
    /// JSCalendar 的 progress: needs-action / in-process / completed / failed / cancelled (看板按它分列)。
    pub(super) progress: String,
    pub(super) priority: i64,
    pub(super) updated: String,
    /// 任务按规则重复; `due` 是今天起的下一次截止 (都过了时是最后一次), 不是第一次。
    pub(super) recurring: bool,
}

/// 全部账号的任务: 未完成在前, 有截止的在前, 按截止排序。一个都没有时为 null。
fn list_tasks(a: &App, now: Timestamp) -> AppResult<Option<Vec<TaskItem>>> {
    let raws = a.store()?.all_event_objects()?;
    let mut out = Vec::new();
    for r in raws {
        let Ok(e) = parse_event(&r.raw) else {
            continue;
        };
        if !e.is_task() {
            continue;
        }
        let mut t = TaskItem {
            account_id: r.account_id,
            id: e.id.clone(),
            title: e.title.clone(),
            description: e.description.clone(),
            priority: e.priority,
            updated: e.updated.clone(),
            due_all_day: e.show_without_time,
            // 取消了的任务与完成的一样不再待办 (也不提醒)。
            completed: e.done(),
            progress: task_progress_of(&e),
            recurring: e.is_recurring(),
            calendar_id: e.calendar_id_list().into_iter().next().unwrap_or_default(),
            due: String::new(),
        };
        if let Some(due) = e.due.as_deref().filter(|d| !d.is_empty()) {
            if let Ok(at) = parse_local_in(due, &e.loc()) {
                t.due = local_text(&at);
            }
            // 重复的任务显示下一次截止, 否则第一次一过就永远停在「已过期」。
            if t.recurring
                && let Some(today) = start_of_local_day(now)
                && let Ok(year) = today.checked_add(1.year())
                && let Ok(next) = e.due_times(today.timestamp(), year.timestamp())
                && let Some(first) = next.first()
            {
                t.due = local_text(first);
            }
        }
        out.push(t);
    }
    out.sort_by(|x, y| {
        x.completed
            .cmp(&y.completed)
            .then_with(|| x.due.is_empty().cmp(&y.due.is_empty()))
            .then_with(|| x.due.cmp(&y.due))
    });
    Ok((!out.is_empty()).then_some(out))
}

/// 保存任务的表单。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct TaskInput {
    pub(super) account_id: String,
    pub(super) id: String,
    pub(super) calendar_id: String,
    pub(super) title: String,
    pub(super) description: String,
    /// 本机时间 LocalDateTime, 空表示无截止。
    pub(super) due: String,
    pub(super) due_all_day: bool,
    pub(super) priority: i64,
    pub(super) completed: bool,
    /// 非空时优先于 `completed`; 空时按 `completed` 取 completed / needs-action。
    /// 编辑表单带回原状态, 否则保存一次「进行中」就变回「待处理」。
    pub(super) progress: String,
}

impl App {
    /// 新建或修改任务, 返回 id。
    pub(super) async fn save_task(&self, input: TaskInput) -> AppResult<String> {
        let s = self.pim_syncer(&input.account_id).await?;
        if input.title.trim().is_empty() {
            return Err(AppError::new(2101, "title is required"));
        }
        let mut props = object(json!({
            "title": input.title,
            "description": input.description,
            "priority": input.priority,
            "showWithoutTime": input.due_all_day,
            "due": null,
            "timeZone": null,
        }));
        if !input.due.is_empty() {
            let Some(due) = parse_form_time(&input.due) else {
                return Err(AppError::new(2102, "invalid due time"));
            };
            props.insert("due".into(), json!(pim::format_local(&due)));
            if !input.due_all_day {
                let tz = local_time_zone();
                if !tz.is_empty() {
                    props.insert("timeZone".into(), json!(tz));
                }
            }
        }
        let progress = if input.progress.is_empty() {
            progress_from_completed(input.completed)
        } else {
            input.progress.as_str()
        };
        set_task_progress(&mut props, progress)?;
        let extra = object(json!({"sendSchedulingMessages": false}));

        if input.id.is_empty() {
            if input.calendar_id.is_empty() {
                return Err(AppError::new(2104, "calendar is required"));
            }
            props.insert("@type".into(), json!("Task"));
            props.insert("calendarIds".into(), id_set(&input.calendar_id));
            let mut create = Creates::new();
            create.insert("task".into(), Value::Object(without_nulls(&props)));
            let created = set_pim(
                &s,
                &input.account_id,
                CALENDAR_EVENT,
                &create,
                &Updates::new(),
                &[],
                &extra,
            )
            .await?;
            return Ok(created.get("task").cloned().unwrap_or_default());
        }
        // 编辑栏里换了清单: calendarIds 整体替换, 任务移到同一账号的另一个日历。
        if !input.calendar_id.is_empty() {
            props.insert("calendarIds".into(), id_set(&input.calendar_id));
        }
        let mut update = Updates::new();
        update.insert(input.id.clone(), props);
        set_pim(
            &s,
            &input.account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &update,
            &[],
            &extra,
        )
        .await?;
        Ok(input.id)
    }

    /// 改任务状态 (看板里拖动卡片、勾选完成): needs-action / in-process / completed / cancelled。
    async fn set_task_progress(&self, account_id: &str, id: &str, progress: &str) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        let mut props = Map::new();
        set_task_progress(&mut props, progress)?;
        let mut update = Updates::new();
        update.insert(id.to_owned(), props);
        set_pim(
            &s,
            account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &update,
            &[],
            &object(json!({"sendSchedulingMessages": false})),
        )
        .await?;
        Ok(())
    }

    async fn delete_task(&self, account_id: &str, id: &str) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        set_pim(
            &s,
            account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &Updates::new(),
            &[id.to_owned()],
            &object(json!({"sendSchedulingMessages": false})),
        )
        .await?;
        Ok(())
    }
}

/// 勾选完成为 completed, 取消完成回到「待处理」。
fn progress_from_completed(completed: bool) -> &'static str {
    if completed {
        "completed"
    } else {
        "needs-action"
    }
}

/// 任务状态; 没写 progress 的任务 (别的客户端建的) 按 needs-action, 与 `Event::done` 的判断一致。
fn task_progress_of(e: &Event) -> String {
    e.progress
        .as_deref()
        .filter(|p| !p.is_empty())
        .unwrap_or("needs-action")
        .to_owned()
}

/// 写 progress, 待处理与完成时一并写 percentComplete (0 / 100), 进行中不动它 (保留其它客户端记的进度)。
fn set_task_progress(props: &mut Map<String, Value>, progress: &str) -> AppResult<()> {
    match progress {
        "completed" => {
            props.insert("percentComplete".into(), json!(100));
        }
        "needs-action" => {
            props.insert("percentComplete".into(), json!(0));
        }
        "in-process" | "failed" | "cancelled" => {}
        _ => {
            tracing::debug!(progress, "invalid task progress");
            return Err(AppError::new(2115, "invalid task progress"));
        }
    }
    props.insert("progress".into(), json!(progress));
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        app::testing::TestApp,
        store::{EventRow, upsert_events},
    };

    #[test]
    fn test_set_task_progress() {
        let cases = [
            ("completed", Some(json!(100)), false),
            ("needs-action", Some(json!(0)), false),
            ("in-process", None, false),
            ("done", None, true),
        ];
        for (progress, percent, want_err) in cases {
            let mut props = Map::new();
            let err = set_task_progress(&mut props, progress);
            assert_eq!(err.is_err(), want_err, "{progress}");
            if want_err {
                assert!(props.is_empty(), "{progress}: wrote {props:?} on error");
                assert_eq!(err.unwrap_err().code, 2115);
                continue;
            }
            assert_eq!(props.get("progress"), Some(&json!(progress)));
            assert_eq!(props.get("percentComplete").cloned(), percent);
        }
    }

    fn put(t: &TestApp, id: &str, raw: Value) {
        let row = EventRow {
            id: id.into(),
            raw: raw.to_string(),
            ..EventRow::default()
        };
        t.store()
            .write(|tx| upsert_events(tx, "acc", &[row]))
            .unwrap();
    }

    #[tokio::test]
    async fn list_tasks_orders_and_shapes() {
        let t = TestApp::new();
        assert_eq!(t.app.call("ListTasks", vec![]).await.unwrap(), json!(null));
        put(
            &t,
            "done",
            json!({"@type": "Task", "id": "done", "title": "d", "progress": "completed", "due": "2030-01-01T09:00:00"}),
        );
        put(
            &t,
            "late",
            json!({"@type": "Task", "id": "late", "title": "l", "due": "2031-01-02T09:00:00", "calendarIds": {"c2": true, "c1": true}}),
        );
        put(
            &t,
            "early",
            json!({"@type": "Task", "id": "early", "title": "e", "due": "2031-01-01T09:00:00", "progress": "in-process", "priority": 1}),
        );
        put(
            &t,
            "nodue",
            json!({"@type": "Task", "id": "nodue", "title": "n"}),
        );
        put(
            &t,
            "event",
            json!({"@type": "Event", "id": "event", "title": "ev", "start": "2031-01-01T09:00:00"}),
        );
        let got = t.app.call("ListTasks", vec![]).await.unwrap();
        let ids: Vec<&str> = got
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["early", "late", "nodue", "done"]);
        assert_eq!(got[0]["progress"], json!("in-process"));
        assert_eq!(got[0]["priority"], json!(1));
        assert_eq!(got[1]["calendarId"], json!("c1"));
        assert_eq!(got[2]["progress"], json!("needs-action"));
        assert_eq!(got[3]["completed"], json!(true));
        for k in [
            "accountId",
            "description",
            "dueAllDay",
            "updated",
            "recurring",
        ] {
            assert!(got[0].get(k).is_some(), "missing {k}");
        }
    }

    /// 对应 Go TestTaskReminderRecurringAndAcknowledged 里 ListTasks 的部分: 重复任务显示今天起的下一次截止,
    /// 不是那个已过的第一次。
    #[test]
    fn recurring_task_shows_the_next_due() {
        let t = TestApp::new();
        put(
            &t,
            "weekly",
            json!({"@type": "Task", "id": "weekly", "title": "w", "due": "2026-11-09T10:00:00",
                "recurrenceRule": {"@type": "RecurrenceRule", "frequency": "weekly"}}),
        );
        let now = jiff::civil::date(2026, 11, 16)
            .at(8, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .unwrap()
            .timestamp();
        let list = list_tasks(&t.app, now).unwrap().unwrap();
        assert!(list[0].recurring);
        assert_eq!(list[0].due, "2026-11-16T10:00:00");
    }

    #[tokio::test]
    async fn writes_need_a_session() {
        let t = TestApp::new();
        let err = t
            .app
            .call(
                "SaveTask",
                vec![json!({"accountId": "acc", "title": "x", "due": null})],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2002);
    }
}
