//! 日历的写操作: 事件的新建、修改、改期、删除, 回复邀请, 日历容器的管理
//! (Go `api_calendar.go` 的写入部分与 `api_calendar_extra.go`)。写一律走 CalendarEvent/set, 不在本地先改。

use std::{collections::HashSet, sync::Arc};

use jiff::{SignedDuration, tz::TimeZone};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    App, Args,
    args::reply,
    calendar::Recurrence,
    calendar_support::{
        CALENDAR, CALENDAR_EVENT, Creates, Updates, go_arg, id_set, local_time_zone, object,
        parse_form_time, random_id, set_pim, without_nulls,
    },
};
use crate::{
    AppError, AppResult, gostrings,
    pim::{self, format_duration, parse_event},
};

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SaveEvent" => {
            async {
                let input: EventInput = go_arg(args, 0, method)?;
                reply(app.save_event(input).await?)
            }
            .await
        }
        "DeleteEvent" => {
            async {
                app.delete_event(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                    &args.get::<String>(3)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "MoveEvent" => {
            async {
                app.move_event(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                    &args.get::<String>(3)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "RespondEvent" => {
            async {
                app.respond_event(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    &args.get::<String>(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "GetEvent" => {
            async {
                reply(
                    app.get_event(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        "SetCalendarVisible" => {
            async {
                app.set_calendar_visible(
                    &args.get::<String>(0)?,
                    &args.get::<String>(1)?,
                    args.get(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "SaveCalendar" => {
            async {
                reply(
                    app.save_calendar(
                        &args.get::<String>(0)?,
                        &args.get::<String>(1)?,
                        &args.get::<String>(2)?,
                        &args.get::<String>(3)?,
                    )
                    .await?,
                )
            }
            .await
        }
        "DeleteCalendar" => {
            async {
                app.delete_calendar(&args.get::<String>(0)?, &args.get::<String>(1)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        _ => return None,
    })
}

/// 保存事件的表单。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct EventInput {
    pub(super) account_id: String,
    pub(super) id: String,
    pub(super) calendar_id: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) location: String,
    /// 本机时间 LocalDateTime。
    pub(super) start: String,
    pub(super) end: String,
    pub(super) all_day: bool,
    pub(super) time_zone: String,
    pub(super) recurrence: Option<Recurrence>,
    pub(super) alert_minutes: Vec<i64>,
    /// "this" 且 `recurrence_id` 非空时只修改重复事件的这一次。
    pub(super) scope: String,
    pub(super) recurrence_id: String,
    /// 会议链接。
    pub(super) virtual_location: String,
    /// 受邀者; 非 None 时覆盖事件原有的参加者, 并由服务器发送邀请。
    /// None 表示不修改参加者 (例如受邀者自己只改提醒): 否则会清掉参加者的回复状态。
    pub(super) attendees: Option<Vec<Attendee>>,
}

/// 受邀者。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Attendee {
    pub(super) name: String,
    pub(super) email: String,
}

fn send_scheduling(on: bool) -> Map<String, Value> {
    object(json!({ "sendSchedulingMessages": on }))
}

impl App {
    /// 本机缓存里事件的原文, 没有时报 1007。
    async fn event_raw(&self, account_id: &str, event_id: &str) -> AppResult<String> {
        let (acc, id) = (account_id.to_owned(), event_id.to_owned());
        self.with_store(move |st| Ok(st.event(&acc, &id)?)).await
    }

    /// 新建或修改事件, 返回事件 id。
    pub(super) async fn save_event(&self, mut input: EventInput) -> AppResult<String> {
        let s = self.pim_syncer(&input.account_id).await?;
        if input.title.trim().is_empty() {
            return Err(AppError::new(2101, "title is required"));
        }
        if input.time_zone.is_empty() && !input.all_day {
            input.time_zone = local_time_zone();
        }
        // 表单时间是本机时间; 有时区的事件按其时区存 LocalDateTime。
        let loc = if !input.time_zone.is_empty() && !input.all_day {
            TimeZone::get(&input.time_zone).unwrap_or_else(|_| TimeZone::system())
        } else {
            TimeZone::system()
        };
        let (Some(start), Some(end)) = (parse_form_time(&input.start), parse_form_time(&input.end))
        else {
            return Err(AppError::new(2102, "invalid start or end time"));
        };
        if end.timestamp() < start.timestamp() {
            return Err(AppError::new(2103, "end is before start"));
        }
        let mut duration = end.timestamp().duration_since(start.timestamp());
        if input.all_day && duration < SignedDuration::from_hours(24) {
            duration = SignedDuration::from_hours(24);
        }

        let mut props = object(json!({
            "title": input.title,
            "description": input.description,
            "start": pim::format_local(&start.with_time_zone(loc)),
            "duration": format_duration(duration),
            "showWithoutTime": input.all_day,
            "locations": null,
            "alerts": null,
        }));
        props.insert(
            "timeZone".into(),
            if input.all_day {
                Value::Null
            } else {
                Value::String(input.time_zone.clone())
            },
        );
        let place = input.location.trim();
        if !place.is_empty() {
            props.insert(
                "locations".into(),
                json!({"l1": {"@type": "Location", "name": place}}),
            );
        }
        let uri = input.virtual_location.trim();
        props.insert(
            "virtualLocations".into(),
            if uri.is_empty() {
                Value::Null
            } else {
                json!({"v1": {"@type": "VirtualLocation", "uri": uri}})
            },
        );

        // 有参加者时由服务器发 iTIP 邀请/更新/取消。
        let mut extra = Map::new();
        if let Some(attendees) = &input.attendees {
            let (participants, organizer) = self
                .build_participants(&input.account_id, attendees)
                .await?;
            if !participants.is_null() {
                extra.insert("sendSchedulingMessages".into(), Value::Bool(true));
            }
            props.insert("participants".into(), participants);
            props.insert("organizerCalendarAddress".into(), organizer);
        }
        props.insert("useDefaultAlerts".into(), Value::Bool(false));
        if !input.alert_minutes.is_empty() {
            let alerts: Map<String, Value> = input
                .alert_minutes
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let offset = format!("-{}", format_duration(SignedDuration::from_mins(*m)));
                    (
                        format!("a{}", i + 1),
                        json!({"@type": "Alert", "trigger": {"@type": "OffsetTrigger", "offset": offset}}),
                    )
                })
                .collect();
            props.insert("alerts".into(), Value::Object(alerts));
        }

        // 只改这一次: 写进 recurrenceOverrides, 主体不动。
        if !input.id.is_empty() && input.scope == "this" && !input.recurrence_id.is_empty() {
            let over: Map<String, Value> =
                ["title", "description", "start", "duration", "locations"]
                    .into_iter()
                    .map(|k| (k.to_owned(), props.get(k).cloned().unwrap_or(Value::Null)))
                    .collect();
            self.patch_override(&input.account_id, &input.id, &input.recurrence_id, over)
                .await?;
            return Ok(input.id);
        }

        if input.recurrence.as_ref().is_none_or(|r| !r.complex) {
            props.insert(
                "recurrenceRule".into(),
                recurrence_rule(input.recurrence.as_ref()),
            );
        }

        if input.id.is_empty() {
            if input.calendar_id.is_empty() {
                return Err(AppError::new(2104, "calendar is required"));
            }
            props.insert("@type".into(), json!("Event"));
            props.insert("calendarIds".into(), id_set(&input.calendar_id));
            let mut create = Creates::new();
            create.insert("new".into(), Value::Object(without_nulls(&props)));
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
            return Ok(created.get("new").cloned().unwrap_or_default());
        }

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

    /// 修改重复事件的单次。事件还没有 recurrenceOverrides 时必须整体写入:
    /// Stalwart 对不存在的父路径做 JSON Pointer 补丁会报 invalidProperties; 已有时才按路径补丁。
    async fn patch_override(
        &self,
        account_id: &str,
        event_id: &str,
        recurrence_id: &str,
        over: Map<String, Value>,
    ) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        let raw = self.event_raw(account_id, event_id).await?;
        let e = parse_event(&raw).map_err(|err| {
            tracing::warn!(error = %err, "parse event");
            AppError::new(2116, "event could not be read")
        })?;
        let mut patch = Map::new();
        if e.recurrence_overrides.is_empty() {
            patch.insert(
                "recurrenceOverrides".into(),
                Value::Object(Map::from_iter([(
                    recurrence_id.to_owned(),
                    Value::Object(over),
                )])),
            );
        } else {
            patch.insert(
                format!("recurrenceOverrides/{recurrence_id}"),
                Value::Object(over),
            );
        }
        let mut update = Updates::new();
        update.insert(event_id.to_owned(), patch);
        set_pim(
            &s,
            account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(())
    }

    /// 删除事件; scope 为 "this" 时只排除重复事件的这一次。
    pub(super) async fn delete_event(
        &self,
        account_id: &str,
        event_id: &str,
        recurrence_id: &str,
        scope: &str,
    ) -> AppResult<()> {
        if scope == "this" && !recurrence_id.is_empty() {
            return self
                .patch_override(
                    account_id,
                    event_id,
                    recurrence_id,
                    object(json!({"excluded": true})),
                )
                .await;
        }
        let s = self.pim_syncer(account_id).await?;
        // 有参加者的事件删除时让服务器发取消通知。
        let mut extra = Map::new();
        if let Ok(d) = self.get_event(account_id, event_id).await
            && d.participants.as_ref().is_some_and(|p| !p.is_empty())
            && d.is_organizer
        {
            extra.insert("sendSchedulingMessages".into(), Value::Bool(true));
        }
        set_pim(
            &s,
            account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &Updates::new(),
            &[event_id.to_owned()],
            &extra,
        )
        .await?;
        Ok(())
    }

    /// 拖动改期: 把事件 (或其中一次) 平移到新的开始时间, 时长不变。
    pub(super) async fn move_event(
        &self,
        account_id: &str,
        event_id: &str,
        recurrence_id: &str,
        new_start: &str,
    ) -> AppResult<()> {
        let raw = self.event_raw(account_id, event_id).await?;
        let e = parse_event(&raw).map_err(|err| {
            tracing::warn!(error = %err, "parse event");
            AppError::new(2116, "event could not be read")
        })?;
        let Some(local) = parse_form_time(new_start) else {
            return Err(AppError::new(2102, "invalid start time"));
        };
        let target = pim::format_local(&local.with_time_zone(e.loc()));
        if !recurrence_id.is_empty() {
            return self
                .patch_override(
                    account_id,
                    event_id,
                    recurrence_id,
                    object(json!({"start": target})),
                )
                .await;
        }
        let s = self.pim_syncer(account_id).await?;
        let mut update = Updates::new();
        update.insert(event_id.to_owned(), object(json!({"start": target})));
        set_pim(
            &s,
            account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(())
    }

    /// 生成 JSCalendar participants 与组织者地址。没有受邀者时两者都是 null (清除参加者)。
    ///
    /// 与 Bulwark 保持一致: 组织者只标 owner 不标 attendee (否则 Stalwart 发出的邀请里组织者会出现两次),
    /// 地址写 calendarAddress (jscalendarbis), 调度交给服务器 (scheduleAgent=server)。
    pub(super) async fn build_participants(
        &self,
        account_id: &str,
        attendees: &[Attendee],
    ) -> AppResult<(Value, Value)> {
        let mut seen = HashSet::new();
        let mut list = Vec::new();
        for at in attendees {
            let email = at.email.trim();
            let key = gostrings::to_lower(email);
            if key.is_empty() || seen.contains(&key) {
                continue;
            }
            if !email.contains('@') {
                tracing::debug!(email, "invalid attendee address");
                return Err(AppError::new(2105, "invalid attendee address"));
            }
            seen.insert(key);
            list.push(Attendee {
                name: at.name.trim().to_owned(),
                email: email.to_owned(),
            });
        }
        if list.is_empty() {
            return Ok((Value::Null, Value::Null));
        }

        let (mut org_name, mut org_email) = (String::new(), String::new());
        if let Ok(ids) = self.list_identities(account_id).await
            && let Some(first) = ids.first()
        {
            org_name.clone_from(&first.name);
            org_email.clone_from(&first.email);
        }
        if org_email.is_empty() {
            org_email = self.username_for(account_id);
        }
        if org_email.is_empty() {
            return Err(AppError::new(2106, "cannot determine organizer address"));
        }

        let mut participants = Map::new();
        participants.insert(
            random_id(),
            json!({
                "@type": "Participant", "name": org_name, "email": org_email,
                "calendarAddress": format!("mailto:{org_email}"),
                "roles": {"owner": true}, "participationStatus": "accepted",
                "scheduleAgent": "server", "expectReply": false, "kind": "individual",
            }),
        );
        for at in list
            .iter()
            .filter(|at| !gostrings::equal_fold(&at.email, &org_email))
        {
            participants.insert(
                random_id(),
                json!({
                    "@type": "Participant", "name": at.name, "email": at.email,
                    "calendarAddress": format!("mailto:{}", at.email),
                    "roles": {"attendee": true}, "participationStatus": "needs-action",
                    "scheduleAgent": "server", "expectReply": true, "kind": "individual",
                }),
            );
        }
        Ok((
            Value::Object(participants),
            Value::String(format!("mailto:{org_email}")),
        ))
    }

    /// 以受邀者身份回复邀请: accepted / tentative / declined。服务器负责给组织者发回复。
    pub(super) async fn respond_event(
        &self,
        account_id: &str,
        event_id: &str,
        status: &str,
    ) -> AppResult<()> {
        if !matches!(status, "accepted" | "tentative" | "declined") {
            tracing::debug!(status, "invalid reply status");
            return Err(AppError::new(2107, "invalid status"));
        }
        let d = self.get_event(account_id, event_id).await?;
        let mine = self.my_addresses(account_id).await;
        let Some(part) = d
            .participants
            .iter()
            .flatten()
            .find(|p| mine.contains(&gostrings::to_lower(&p.email)) && p.role != "owner")
        else {
            return Err(AppError::new(2108, "you are not an attendee of this event"));
        };
        let s = self.pim_syncer(account_id).await?;
        let mut update = Updates::new();
        update.insert(
            event_id.to_owned(),
            Map::from_iter([(
                format!("participants/{}/participationStatus", part.id),
                json!(status),
            )]),
        );
        set_pim(
            &s,
            account_id,
            CALENDAR_EVENT,
            &Creates::new(),
            &update,
            &[],
            &send_scheduling(true),
        )
        .await?;
        Ok(())
    }

    /// 切换日历在视图中是否显示。存服务端 isVisible, 多端一致。
    async fn set_calendar_visible(
        &self,
        account_id: &str,
        calendar_id: &str,
        visible: bool,
    ) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        let mut update = Updates::new();
        update.insert(
            calendar_id.to_owned(),
            object(json!({"isVisible": visible})),
        );
        set_pim(
            &s,
            account_id,
            CALENDAR,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(())
    }

    /// 新建或修改日历 (名称、颜色), 返回 id。
    async fn save_calendar(
        &self,
        account_id: &str,
        id: &str,
        name: &str,
        color: &str,
    ) -> AppResult<String> {
        let s = self.pim_syncer(account_id).await?;
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::new(2109, "calendar name is required"));
        }
        let mut props = object(json!({"name": name, "color": null}));
        if !color.is_empty() {
            props.insert("color".into(), json!(color));
        }
        if id.is_empty() {
            props.insert("isVisible".into(), Value::Bool(true));
            props.insert("isSubscribed".into(), Value::Bool(true));
            if color.is_empty() {
                props.remove("color");
            }
            let mut create = Creates::new();
            create.insert("cal".into(), Value::Object(props));
            let created = set_pim(
                &s,
                account_id,
                CALENDAR,
                &create,
                &Updates::new(),
                &[],
                &Map::new(),
            )
            .await?;
            return Ok(created.get("cal").cloned().unwrap_or_default());
        }
        let mut update = Updates::new();
        update.insert(id.to_owned(), props);
        set_pim(
            &s,
            account_id,
            CALENDAR,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(id.to_owned())
    }

    /// 删除日历及其中的全部日程。
    async fn delete_calendar(&self, account_id: &str, id: &str) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        set_pim(
            &s,
            account_id,
            CALENDAR,
            &Creates::new(),
            &Updates::new(),
            &[id.to_owned()],
            &object(json!({"onDestroyRemoveEvents": true})),
        )
        .await?;
        s.resync_pim(account_id, CALENDAR_EVENT).await;
        Ok(())
    }
}

/// 界面的重复规则写成 JSCalendar 的单数 `recurrenceRule` (Stalwart 只认单数, 写复数报 invalidProperties)。
/// 没有频率时为 null (去掉重复)。
pub(super) fn recurrence_rule(r: Option<&Recurrence>) -> Value {
    let Some(r) = r.filter(|r| !r.frequency.is_empty()) else {
        return Value::Null;
    };
    let mut rule = object(json!({"@type": "RecurrenceRule", "frequency": r.frequency}));
    if r.interval > 1 {
        rule.insert("interval".into(), json!(r.interval));
    }
    if r.count > 0 {
        rule.insert("count".into(), json!(r.count));
    } else if !r.until.is_empty() {
        rule.insert("until".into(), json!(r.until));
    }
    if let Some(days) = r.by_day.as_ref().filter(|d| !d.is_empty()) {
        let days: Vec<Value> = days
            .iter()
            .map(|d| json!({"@type": "NDay", "day": d}))
            .collect();
        rule.insert("byDay".into(), Value::Array(days));
    }
    Value::Object(rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recurrence_rule_is_singular_and_minimal() {
        assert_eq!(recurrence_rule(None), Value::Null);
        let r = Recurrence {
            frequency: "weekly".into(),
            interval: 2,
            count: 4,
            until: "2031-01-01T00:00:00".into(),
            by_day: Some(vec!["mo".into()]),
            complex: false,
        };
        assert_eq!(
            recurrence_rule(Some(&r)),
            json!({"@type": "RecurrenceRule", "frequency": "weekly", "interval": 2, "count": 4,
                "byDay": [{"@type": "NDay", "day": "mo"}]})
        );
        let r = Recurrence {
            frequency: "daily".into(),
            interval: 1,
            until: "2031-01-01T00:00:00".into(),
            ..Recurrence::default()
        };
        assert_eq!(
            recurrence_rule(Some(&r)),
            json!({"@type": "RecurrenceRule", "frequency": "daily", "until": "2031-01-01T00:00:00"})
        );
    }
}
