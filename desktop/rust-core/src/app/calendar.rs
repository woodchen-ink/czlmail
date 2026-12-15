//! 日历: 读走本地缓存并在内核里展开重复事件 (Go `api_calendar.go` 的读取部分)。
//!
//! 也是日历、待办、通讯录、网盘这几个领域的方法分发入口: `app.rs` 只登记这里一处。

use std::{collections::BTreeMap, collections::HashMap, sync::Arc};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    App, Args, LocalMethod, args::reply, calendar_invite, calendar_support::local_text,
    calendar_write, contacts, files, files_local, tasks,
};
use crate::{
    AppError, AppResult, gostrings,
    pim::{self, Occurrence, datetime::parse_rfc3339, parse_event},
    store::{Calendar, Store, StoreError, normalize_address},
};

/// 一次展开的区间上限 (天): 界面传入一个超大区间时, 重复事件会被展开成几十万条。
const MAX_RANGE_DAYS: i64 = 400;
/// 「近期日程」看未来多少天。
const UPCOMING_DAYS: i64 = 90;
/// 「近期日程」最多列几条。
const UPCOMING_LIMIT: usize = 5;

/// 只读本地缓存的方法。
pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "ListEvents" => |a, args| {
            reply(list_events(
                a,
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
            )?)
        },
        "UpcomingEventsWith" => |a, args| reply(upcoming_events_with(a, &args.get::<String>(0)?)?),
        _ => return tasks::method(name),
    })
}

/// 要访问服务器 (或等会话) 的方法, 含待办、通讯录、网盘。
pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    if let Some(r) = calendar_write::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = calendar_invite::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = tasks::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = contacts::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = files::dispatch(app, method, args).await {
        return Some(r);
    }
    files_local::dispatch(app, method, args).await
}

/// 本领域 `dispatch` 认得的方法名。
#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "GetEvent",
    "SaveEvent",
    "DeleteEvent",
    "MoveEvent",
    "RespondEvent",
    "SetCalendarVisible",
    "SaveCalendar",
    "DeleteCalendar",
    "ImportCalendarFile",
    "ImportCalendarSource",
    "ImportContactsFile",
    "GetInvite",
    "AddInviteToCalendar",
    "OpenMeetingLink",
    "SaveTask",
    "DeleteTask",
    "SetTaskCompleted",
    "SetTaskProgress",
    "GetContact",
    "SaveContact",
    "DeleteContacts",
    "MoveContacts",
    "SaveAddressBook",
    "DeleteAddressBook",
    "CopyFiles",
    "CreateFolder",
    "CreateTextFile",
    "DeleteFiles",
    "DuplicateFile",
    "MoveFiles",
    "RenameFile",
    "UploadPaths",
    "OpenFile",
    "SaveFileAs",
    "UploadFiles",
    "UploadFolder",
];

/// 日程视图里的一格。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EventOccurrence {
    pub(crate) account_id: String,
    #[serde(flatten)]
    pub(crate) occurrence: Occurrence,
}

/// [from, to) 内的全部发生次, 时间为 RFC 3339。一个都没有时为 null (Go 的 nil 切片)。
fn list_events(a: &App, from: &str, to: &str) -> AppResult<Option<Vec<EventOccurrence>>> {
    let store = a.store()?;
    let (Some(start), Some(end)) = (parse_rfc3339(from), parse_rfc3339(to)) else {
        tracing::debug!(from, to, "invalid event range");
        return Err(AppError::new(2100, "invalid range"));
    };
    let (start, mut end) = (start.timestamp(), end.timestamp());
    if end <= start {
        return Err(AppError::new(2100, "invalid range"));
    }
    let max = SignedDuration::from_hours(MAX_RANGE_DAYS * 24);
    if end.duration_since(start) > max {
        end = start.checked_add(max).unwrap_or(end);
    }
    let out = expand_events(&store, &[], start, end)?;
    Ok((!out.is_empty()).then_some(out))
}

/// 这些账号 (空为全部) 里与 [start, end) 有交集的事件发生次 (任务除外), 按开始时间排序, 全天的在前。
pub(crate) fn expand_events(
    store: &Store,
    account_ids: &[String],
    start: Timestamp,
    end: Timestamp,
) -> AppResult<Vec<EventOccurrence>> {
    // 查询下界放宽一天: 跨天事件与浮动时区事件的 start_at 可能早于视图起点。
    let lower = start
        .checked_sub(SignedDuration::from_hours(24))
        .unwrap_or(start);
    let raws = store.events_in_range(account_ids, lower.as_second(), end.as_second())?;
    let mut out = Vec::new();
    for r in raws {
        let Ok(e) = parse_event(&r.raw) else {
            continue;
        };
        if e.is_task() {
            continue;
        }
        let Ok(occs) = e.expand(start, end) else {
            continue;
        };
        out.extend(occs.into_iter().map(|o| EventOccurrence {
            account_id: r.account_id.clone(),
            occurrence: o,
        }));
    }
    out.sort_by(|x, y| {
        let (a, b) = (&x.occurrence, &y.occurrence);
        a.start
            .timestamp()
            .cmp(&b.start.timestamp())
            .then_with(|| b.all_day.cmp(&a.all_day))
    });
    Ok(out)
}

/// 事件编辑表单的数据。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EventDetail {
    pub(super) account_id: String,
    pub(super) id: String,
    pub(super) calendar_id: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) location: String,
    /// 本机时间 LocalDateTime。
    pub(super) start: String,
    /// 本机时间 LocalDateTime; 全天事件为结束日的次日零点。
    pub(super) end: String,
    pub(super) all_day: bool,
    pub(super) time_zone: String,
    pub(super) recurrence: Option<Recurrence>,
    pub(super) alert_minutes: Option<Vec<i64>>,
    pub(super) participants: Option<Vec<Participant>>,
    pub(super) read_only: bool,
    /// 会议链接。
    pub(super) virtual_location: String,
    /// 组织者邮箱; `is_organizer` 表示当前用户就是组织者 (可以编辑参加者)。
    pub(super) organizer: String,
    pub(super) is_organizer: bool,
    /// 当前用户作为受邀者的回复状态, 不是受邀者时为空。
    pub(super) my_status: String,
}

/// 界面支持的重复规则子集。更复杂的规则只读展示, 保存时原样保留。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Recurrence {
    /// daily weekly monthly yearly
    pub(super) frequency: String,
    pub(super) interval: i64,
    pub(super) count: i64,
    /// LocalDateTime 或空。
    pub(super) until: String,
    /// mo tu …
    pub(super) by_day: Option<Vec<String>>,
    /// 规则里有界面编辑不了的部分, 此时不允许修改重复设置。
    pub(super) complex: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Participant {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) email: String,
    pub(super) status: String,
    pub(super) role: String,
}

impl App {
    /// 读事件详情。本机没有时先增量同步日历再读一次 (从通知、邀请邮件打开刚建的日程)。
    pub(super) async fn get_event(
        &self,
        account_id: &str,
        event_id: &str,
    ) -> AppResult<EventDetail> {
        let read = || {
            let (acc, id) = (account_id.to_owned(), event_id.to_owned());
            self.with_store(move |st| Ok(st.event(&acc, &id)))
        };
        let mut raw = read().await?;
        if matches!(raw, Err(StoreError::NotFound))
            && self.resync_pim_type(account_id, "CalendarEvent").await
        {
            raw = read().await?;
        }
        let raw = raw?;
        let e = parse_event(&raw).map_err(|err| {
            tracing::warn!(error = %err, "parse event");
            AppError::new(2116, "event could not be read")
        })?;

        let mut d = EventDetail {
            account_id: account_id.to_owned(),
            id: e.id.clone(),
            title: e.title.clone(),
            description: e.description.clone(),
            location: e.location(),
            all_day: e.show_without_time,
            calendar_id: e.calendar_id_list().into_iter().next().unwrap_or_default(),
            time_zone: e.time_zone.clone().unwrap_or_default(),
            ..EventDetail::default()
        };
        // 界面一律使用本机时间; 写回时再换算到事件自己的时区。
        if let Ok(start) = e.start_time() {
            d.start = local_text(&start);
            d.end = local_text(&pim::datetime::add(&start, e.duration_value()));
        }
        d.recurrence = recurrence_of(&e);

        let full: serde_json::Map<String, Value> = serde_json::from_str(&raw).unwrap_or_default();
        d.alert_minutes = alert_minutes(full.get("alerts"));
        d.participants = participants(full.get("participants"));
        d.virtual_location = first_virtual_location(full.get("virtualLocations"));
        d.organizer = organizer_of(&full);

        let mine = self.my_addresses(account_id).await;
        let mut organizer = d.organizer.clone();
        for p in d.participants.iter().flatten() {
            if p.role == "owner" && organizer.is_empty() {
                organizer = gostrings::to_lower(&p.email);
            }
            if mine.contains(&gostrings::to_lower(&p.email)) && p.role != "owner" {
                d.my_status = if p.status.is_empty() {
                    "needs-action".to_owned()
                } else {
                    p.status.clone()
                };
            }
        }
        d.organizer = organizer;
        d.is_organizer =
            d.participants.as_ref().is_none_or(Vec::is_empty) || mine.contains(&d.organizer);

        let (acc, cal_id) = (account_id.to_owned(), d.calendar_id.clone());
        if let Some(cal) = self
            .with_store(move |st| Ok(calendar_of(st, &acc, &cal_id)))
            .await?
        {
            d.read_only = cal.my_rights.as_ref().is_some_and(|r| {
                !r.get("mayWriteAll").copied().unwrap_or(false)
                    && !r.get("mayWriteOwn").copied().unwrap_or(false)
            });
        }
        Ok(d)
    }
}

/// 界面能编辑的重复规则; 规则里有界面不支持的部分时标 `complex`。
fn recurrence_of(e: &pim::Event) -> Option<Recurrence> {
    let rules = e.rules();
    let r = rules.first()?;
    let mut rec = Recurrence {
        frequency: r.frequency.clone(),
        interval: r.interval,
        count: r.count,
        until: r.until.clone(),
        ..Recurrence::default()
    };
    for day in &r.by_day {
        rec.by_day
            .get_or_insert_with(Vec::new)
            .push(day.day.clone());
        if day.nth_of_period != 0 {
            rec.complex = true;
        }
    }
    let extra_parts = r.by_month_day.len()
        + r.by_month.len()
        + r.by_year_day.len()
        + r.by_week_no.len()
        + r.by_set_position.len()
        + r.by_hour.len()
        + r.by_minute.len();
    if rules.len() > 1
        || extra_parts > 0
        || !r.rscale.is_empty()
        || !matches!(
            r.frequency.as_str(),
            "daily" | "weekly" | "monthly" | "yearly"
        )
    {
        rec.complex = true;
    }
    Some(rec)
}

/// 组织者地址 (小写, 去掉 mailto:)。
pub(super) fn organizer_of(full: &serde_json::Map<String, Value>) -> String {
    let raw = full
        .get("organizerCalendarAddress")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let lower = gostrings::to_lower(raw);
    lower.strip_prefix("mailto:").unwrap_or(&lower).to_owned()
}

pub(super) fn calendar_of(store: &Store, account_id: &str, id: &str) -> Option<Calendar> {
    store
        .calendars()
        .ok()?
        .into_iter()
        .find(|c| c.account_id == account_id && c.id == id)
}

#[derive(Deserialize)]
struct RawAlert {
    #[serde(default)]
    trigger: Option<RawTrigger>,
}

#[derive(Deserialize)]
struct RawTrigger {
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    offset: String,
}

/// 提醒的提前分钟数 (正数为提前), 从小到大。读不懂时为 null。
pub(super) fn alert_minutes(raw: Option<&Value>) -> Option<Vec<i64>> {
    // `null` 的映射与没有一样 (Go 把 null 解进 map 得到 nil map)。
    let alerts: BTreeMap<String, Option<RawAlert>> =
        serde_json::from_value::<Option<_>>(raw?.clone())
            .ok()
            .flatten()?;
    let mut out = Vec::new();
    for al in alerts.values().flatten() {
        let offset = al
            .trigger
            .as_ref()
            .map(|t| t.offset.as_str())
            .unwrap_or_default();
        let neg = offset.starts_with('-');
        let Ok(d) = pim::parse_duration(offset.trim_start_matches(['+', '-'])) else {
            continue;
        };
        let m = d.as_secs() / 60;
        out.push(if neg { m } else { -m });
    }
    out.sort_unstable();
    (!out.is_empty()).then_some(out)
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawParticipant {
    #[serde(deserialize_with = "crate::gojson::null_default")]
    name: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    email: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    calendar_address: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    send_to: HashMap<String, String>,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    participation_status: String,
    #[serde(deserialize_with = "crate::gojson::null_default")]
    roles: HashMap<String, bool>,
}

/// 参加者, 组织者在前。读不懂时为 null。
pub(super) fn participants(raw: Option<&Value>) -> Option<Vec<Participant>> {
    let ps: BTreeMap<String, Option<RawParticipant>> =
        serde_json::from_value::<Option<_>>(raw?.clone())
            .ok()
            .flatten()?;
    let mut out: Vec<Participant> = ps
        .into_iter()
        .map(|(id, p)| {
            let p = p.unwrap_or_default();
            let mut email = p.email;
            if email.is_empty() {
                email = trim_mailto(&p.calendar_address);
            }
            if email.is_empty() {
                email = trim_mailto(p.send_to.get("imip").map_or("", String::as_str));
            }
            let role = if p.roles.get("owner").copied().unwrap_or(false) {
                "owner"
            } else {
                "attendee"
            };
            Participant {
                id,
                name: p.name,
                email,
                status: p.participation_status,
                role: role.to_owned(),
            }
        })
        .collect();
    out.sort_by_key(|p| p.role != "owner");
    (!out.is_empty()).then_some(out)
}

fn trim_mailto(s: &str) -> String {
    s.strip_prefix("mailto:").unwrap_or(s).to_owned()
}

/// 第一个会议链接 (按 key 排序)。
pub(super) fn first_virtual_location(raw: Option<&Value>) -> String {
    let Some(Value::Object(m)) = raw else {
        return String::new();
    };
    m.values()
        .filter_map(|v| v.get("uri").and_then(Value::as_str))
        .find(|uri| !uri.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// 未来 90 天内含该邮箱参与人的日程, 最多 5 条。地址为空时为 null。
fn upcoming_events_with(a: &App, address: &str) -> AppResult<Option<Vec<EventOccurrence>>> {
    let store = a.store()?;
    let addr = normalize_address(address);
    if addr.is_empty() {
        return Ok(None);
    }
    let now = Timestamp::now();
    let until = now
        .checked_add(SignedDuration::from_hours(UPCOMING_DAYS * 24))
        .unwrap_or(now);
    let all = expand_events(&store, &[], now, until)?;
    let mut matched: HashMap<String, bool> = HashMap::new();
    let mut out = Vec::new();
    for o in all {
        let key = format!("{}/{}", o.account_id, o.occurrence.event_id);
        let hit = *matched.entry(key).or_insert_with(|| {
            store
                .event(&o.account_id, &o.occurrence.event_id)
                .is_ok_and(|raw| gostrings::to_lower(&raw).contains(&addr))
        });
        if hit {
            out.push(o);
            if out.len() >= UPCOMING_LIMIT {
                break;
            }
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        app::testing::TestApp,
        store::{EventRow, upsert_events},
    };

    pub(crate) fn put_event(t: &TestApp, account: &str, id: &str, raw: Value, start_at: i64) {
        let row = EventRow {
            id: id.into(),
            calendar_ids: vec!["cal".into()],
            title: id.into(),
            start_at,
            raw: raw.to_string(),
            recurring: raw.get("recurrenceRule").is_some(),
            ..EventRow::default()
        };
        t.store()
            .write(|tx| upsert_events(tx, account, &[row]))
            .unwrap();
    }

    #[test]
    fn alert_minutes_like_go() {
        let raw = json!({
            "a": {"trigger": {"@type": "OffsetTrigger", "offset": "-PT15M"}},
            "b": {"trigger": {"offset": "PT10M"}},
            "c": {"trigger": {"@type": "AbsoluteTrigger", "when": "2026-01-01T00:00:00Z"}},
            "d": {"trigger": {"offset": "-P1D"}}
        });
        assert_eq!(alert_minutes(Some(&raw)), Some(vec![-10, 15, 1440]));
        assert_eq!(alert_minutes(Some(&json!(null))), None);
        assert_eq!(alert_minutes(None), None);
        assert_eq!(alert_minutes(Some(&json!("x"))), None);
    }

    #[test]
    fn participants_owner_first() {
        let raw = json!({
            "p2": {"name": "B", "calendarAddress": "mailto:b@example.org", "participationStatus": "accepted"},
            "p1": {"name": "A", "email": "a@example.org", "roles": {"owner": true}},
            "p3": {"sendTo": {"imip": "mailto:c@example.org"}}
        });
        let got = participants(Some(&raw)).unwrap();
        let emails: Vec<(&str, &str)> = got
            .iter()
            .map(|p| (p.email.as_str(), p.role.as_str()))
            .collect();
        assert_eq!(
            emails,
            [
                ("a@example.org", "owner"),
                ("b@example.org", "attendee"),
                ("c@example.org", "attendee")
            ]
        );
        assert_eq!(participants(Some(&json!({}))), None);
    }

    #[test]
    fn first_virtual_location_by_key() {
        let raw = json!({"b": {"uri": "https://b.example"}, "a": {"uri": ""}, "c": {"uri": "https://c.example"}});
        assert_eq!(first_virtual_location(Some(&raw)), "https://b.example");
        assert_eq!(first_virtual_location(None), "");
    }

    #[tokio::test]
    async fn list_events_expands_and_sorts() {
        let t = TestApp::new();
        put_event(
            &t,
            "acc",
            "weekly",
            json!({"@type": "Event", "id": "weekly", "title": "周会", "start": "2031-03-03T10:00:00",
                "timeZone": "Asia/Shanghai", "duration": "PT1H", "calendarIds": {"cal": true},
                "recurrenceRule": {"@type": "RecurrenceRule", "frequency": "weekly", "count": 4}}),
            1_930_000_000,
        );
        put_event(
            &t,
            "acc",
            "day",
            json!({"@type": "Event", "id": "day", "title": "全天", "start": "2031-03-03T00:00:00",
                "showWithoutTime": true, "duration": "P1D", "calendarIds": {"cal": true}}),
            1_930_000_000,
        );
        put_event(
            &t,
            "acc",
            "task",
            json!({"@type": "Task", "id": "task", "title": "任务", "due": "2031-03-05T10:00:00"}),
            1_930_000_000,
        );
        let got = t
            .app
            .call(
                "ListEvents",
                vec![
                    json!("2031-03-01T00:00:00+08:00"),
                    json!("2031-04-01T00:00:00+08:00"),
                ],
            )
            .await
            .unwrap();
        let ids: Vec<&str> = got
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["eventId"].as_str().unwrap())
            .collect();
        assert_eq!(ids.iter().filter(|i| **i == "weekly").count(), 4);
        assert!(!ids.contains(&"task"));
        let first = &got[0];
        assert_eq!(first["accountId"], json!("acc"));
        for k in [
            "recurrenceId",
            "title",
            "location",
            "start",
            "end",
            "allDay",
            "calendarIds",
            "recurring",
            "status",
        ] {
            assert!(first.get(k).is_some(), "missing {k}");
        }

        // 空区间为 null, 反向区间报 2100。
        assert_eq!(
            t.app
                .call(
                    "ListEvents",
                    vec![json!("2020-03-01T00:00:00Z"), json!("2020-03-02T00:00:00Z")]
                )
                .await
                .unwrap(),
            json!(null)
        );
        let err = t
            .app
            .call(
                "ListEvents",
                vec![json!("2031-03-02T00:00:00Z"), json!("2031-03-01T00:00:00Z")],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2100);
    }

    #[tokio::test]
    async fn get_event_reads_the_cache() {
        let t = TestApp::new();
        put_event(
            &t,
            "acc",
            "e1",
            json!({"@type": "Event", "id": "e1", "title": "会", "start": "2031-03-03T10:00:00",
                "timeZone": "UTC", "duration": "PT1H", "calendarIds": {"cal": true},
                "locations": {"l1": {"name": "会议室"}},
                "virtualLocations": {"v1": {"uri": "https://meet.example/x"}},
                "alerts": {"a1": {"trigger": {"offset": "-PT15M"}}},
                "recurrenceRule": {"frequency": "weekly", "byDay": [{"day": "mo"}]},
                "organizerCalendarAddress": "mailto:Boss@Example.org",
                "participants": {"o": {"email": "boss@example.org", "roles": {"owner": true}},
                                  "me": {"email": "me@example", "participationStatus": ""}}}),
            1_930_000_000,
        );
        t.set_sign_ins("https://mail.example/jmap", "me@example", &[]);
        let d = t
            .app
            .call("GetEvent", vec![json!("acc"), json!("e1")])
            .await
            .unwrap();
        assert_eq!(d["location"], json!("会议室"));
        assert_eq!(d["alertMinutes"], json!([15]));
        assert_eq!(d["virtualLocation"], json!("https://meet.example/x"));
        assert_eq!(d["organizer"], json!("boss@example.org"));
        assert_eq!(d["myStatus"], json!("needs-action"));
        assert_eq!(d["isOrganizer"], json!(false));
        assert_eq!(d["recurrence"]["byDay"], json!(["mo"]));
        assert_eq!(d["recurrence"]["complex"], json!(false));
        assert_eq!(d["readOnly"], json!(false));
        let start = parse_rfc3339("2031-03-03T10:00:00Z").unwrap();
        assert_eq!(d["start"], json!(local_text(&start)));

        // 本机没有、也没有会话可以补取: 找不到。
        let err = t
            .app
            .call("GetEvent", vec![json!("acc"), json!("nope")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 1007);
    }

    #[tokio::test]
    async fn upcoming_events_with_matches_the_address() {
        let t = TestApp::new();
        let soon = Timestamp::now()
            .checked_add(SignedDuration::from_hours(48))
            .unwrap();
        let start = pim::format_local(&soon.to_zoned_datetime(jiff::tz::TimeZone::UTC));
        put_event(
            &t,
            "acc",
            "with",
            json!({"@type": "Event", "id": "with", "title": "a", "start": start, "timeZone": "UTC",
                "duration": "PT1H", "participants": {"x": {"email": "Jana@Example.org"}}}),
            soon.as_second(),
        );
        put_event(
            &t,
            "acc",
            "without",
            json!({"@type": "Event", "id": "without", "title": "b", "start": start, "timeZone": "UTC", "duration": "PT1H"}),
            soon.as_second(),
        );
        let got = t
            .app
            .call("UpcomingEventsWith", vec![json!(" jana@example.org ")])
            .await
            .unwrap();
        assert_eq!(got.as_array().unwrap().len(), 1);
        assert_eq!(got[0]["eventId"], json!("with"));
        assert_eq!(
            t.app
                .call("UpcomingEventsWith", vec![json!(" ")])
                .await
                .unwrap(),
            json!(null)
        );
    }
}
