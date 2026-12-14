//! 日程与任务提醒的纯计算部分 (Go `reminders_schedule.go` 与 `task_reminders.go`)。
//!
//! 任务到期提醒: 未完成、有截止时间的任务到点弹通知 (设置 → 通知 →「任务到期提醒」, 默认开)。
//! 任务自带提醒 (alerts, 别的客户端设的) 时按它们算, 相对开始与相对结束都按截止时间算 (任务没有时长, 截止即结束);
//! 没有时在截止时刻提醒, 全天任务在当天 9:00; 重复的任务每次截止各提醒一次。
//!
//! 轮询弹通知、移动端整表登记 (宿主请求 scheduleReminders) 与日程的展开 (`expandEvents`, 日历领域) 还没接;
//! 这里给出它们共用的计算: 任务提醒表、提醒文案、登记用的稳定 id 与条数上限。

use jiff::{SignedDuration, Timestamp, ZonedDateTime, civil, tz::TimeZone};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::App;
use crate::{
    AppResult,
    pim::{Alert, parse_event},
};

/// 一次登记的条数上限。iOS 每个程序最多 64 条待触发的本地通知, 超出的被系统丢弃且不保证丢哪些; 留几条余量。
pub(crate) const SCHEDULED_REMINDER_MAX: usize = 60;
/// 登记的时间范围。用户可能很多天不打开程序, 范围内的提醒照样会响。
pub(crate) const REMINDER_HORIZON: SignedDuration = SignedDuration::from_hours(30 * 24);
/// 覆盖最长的常见提前量 (一周) 再多一天。
pub(crate) const REMINDER_LOOKAHEAD: SignedDuration = SignedDuration::from_hours(8 * 24);
/// 全天任务的提醒时刻 (本机时间)。
const ALL_DAY_TASK_HOUR: i8 = 9;

/// 交给原生壳的一条定时通知。`at` 为触发时刻 (Unix 秒)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScheduledReminder {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) action_id: String,
    pub(crate) at: i64,
}

/// 一条定时通知的稳定 id: 同一条提醒每次登记都是同一个 id。
pub(crate) fn reminder_id(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 按触发时间排序, 只留最近的 `limit` 条。
pub(crate) fn nearest_reminders(
    mut out: Vec<ScheduledReminder>,
    limit: usize,
) -> Vec<ScheduledReminder> {
    out.sort_by(|x, y| x.at.cmp(&y.at).then_with(|| x.id.cmp(&y.id)));
    out.truncate(limit);
    out
}

/// 一条任务提醒。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TaskReminder {
    pub(crate) account_id: String,
    pub(crate) task_id: String,
    pub(crate) title: String,
    pub(crate) due: ZonedDateTime,
    pub(crate) all_day: bool,
    pub(crate) at: ZonedDateTime,
}

impl TaskReminder {
    /// 区分同一任务的多条提醒、重复任务的各次与改过截止时间后的新提醒。
    pub(crate) fn key(&self) -> String {
        format!(
            "task/{}/{}/{}",
            self.account_id,
            self.task_id,
            self.at.timestamp().as_second()
        )
    }
}

/// 一个任务的提醒时刻: 自带提醒按截止时间算, 没有提醒定义时截止当刻 (全天任务当天 9:00, 本机时间)。
/// 有定义但都已确认 (在别的客户端里关掉了) 时不提醒, 不能当成没有提醒而改用默认的。
pub(crate) fn task_fire_times(
    defined: bool,
    alerts: &[Alert],
    due: &ZonedDateTime,
    all_day: bool,
) -> Vec<ZonedDateTime> {
    if !defined {
        if all_day {
            let day = due.date().at(ALL_DAY_TASK_HOUR, 0, 0, 0);
            return day
                .to_zoned_datetime(TimeZone::system())
                .into_iter()
                .collect();
        }
        return vec![due.clone()];
    }
    alerts.iter().map(|al| al.fire_time(due, due)).collect()
}

/// 两个时刻在本机时间里是不是同一天。
fn same_day(a: &ZonedDateTime, b: &ZonedDateTime) -> bool {
    let tz = TimeZone::system();
    a.with_time_zone(tz.clone()).date() == b.with_time_zone(tz).date()
}

impl App {
    /// 这些账号里触发时刻落在 [from, to] 的任务提醒, 按时间排序。
    pub(crate) fn task_due_reminders(
        &self,
        accounts: &[String],
        from: Timestamp,
        to: Timestamp,
    ) -> AppResult<Vec<TaskReminder>> {
        let raws = self.store()?.due_objects()?;
        let mut out = Vec::new();
        for r in raws.iter().filter(|r| accounts.contains(&r.account_id)) {
            let Ok(e) = parse_event(&r.raw) else {
                continue;
            };
            if !e.is_task() || e.done() {
                continue;
            }
            // 重复的任务每次截止各提醒一次; 提醒可能比截止早 (提前一周) 或晚, 截止时间的范围两头放宽。
            let window = (
                from.checked_sub(REMINDER_LOOKAHEAD).unwrap_or(from),
                to.checked_add(REMINDER_LOOKAHEAD).unwrap_or(to),
            );
            let Ok(dues) = e.due_times(window.0, window.1) else {
                continue;
            };
            let alerts = e.alert_list();
            for due in dues {
                for at in task_fire_times(e.has_alerts(), &alerts, &due, e.show_without_time) {
                    if at.timestamp() < from || at.timestamp() > to {
                        continue;
                    }
                    out.push(TaskReminder {
                        account_id: r.account_id.clone(),
                        task_id: e.id.clone(),
                        title: e.title.clone(),
                        due: due.clone(),
                        all_day: e.show_without_time,
                        at,
                    });
                }
            }
        }
        out.sort_by(|x, y| {
            x.at.timestamp()
                .cmp(&y.at.timestamp())
                .then_with(|| x.key().cmp(&y.key()))
        });
        Ok(out)
    }

    /// 任务提醒的标题与正文。`shown` 为通知弹出的时刻: 截止在那一天时写「今天」。
    /// 日期版式也走词典: 原文「1月2日」本身就是 Go 的时间版式, 各语言的译文同样写成 Go 版式。
    pub(crate) fn task_reminder_text(
        &self,
        r: &TaskReminder,
        shown: &ZonedDateTime,
    ) -> (String, String) {
        let title = if r.title.is_empty() {
            self.t("(无标题任务)", &[])
        } else {
            r.title.clone()
        };
        let local = r.due.with_time_zone(TimeZone::system());
        let body = match (r.all_day, same_day(&r.due, shown)) {
            (true, true) => self.t("今天到期", &[]),
            (true, false) => {
                let date = go_layout(&r.due.datetime(), &self.t("1月2日", &[]));
                self.t("{0} 到期", &[&date])
            }
            (false, true) => self.t("今天 {0} 到期", &[&go_layout(&local.datetime(), "15:04")]),
            (false, false) => {
                let layout = format!("{} 15:04", self.t("1月2日", &[]));
                self.t("{0} 到期", &[&go_layout(&local.datetime(), &layout)])
            }
        };
        (title, body)
    }

    /// 把任务提醒换成交给原生壳的定时通知。
    pub(crate) fn scheduled_task_reminders(&self, list: &[TaskReminder]) -> Vec<ScheduledReminder> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::with_capacity(list.len());
        for r in list {
            // 同一任务的两条提醒落在同一时刻只登记一条: 系统按 id 只留一条, 白占一个名额。
            if !seen.insert(r.key()) {
                continue;
            }
            let (title, body) = self.task_reminder_text(r, &r.at);
            out.push(ScheduledReminder {
                id: reminder_id(&r.key()),
                title,
                body,
                action_id: format!("task:{}/{}", r.account_id, r.task_id),
                at: r.at.timestamp().as_second(),
            });
        }
        out
    }
}

/// 本机那天的零点。
pub(crate) fn start_of_local_day(t: Timestamp) -> Option<ZonedDateTime> {
    t.to_zoned_datetime(TimeZone::system()).start_of_day().ok()
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// 按 Go 的时间版式写出墙上时间 (只认词典里用到的记号: 年 2006、月 1 / 01 / Jan / January、
/// 日 2 / 02、星期 Mon / Monday、时 15、分 04、秒 05), 其余原样输出。
pub(crate) fn go_layout(t: &civil::DateTime, layout: &str) -> String {
    let month = usize::try_from(t.month() - 1).unwrap_or(0);
    let weekday = usize::try_from(t.weekday().to_monday_zero_offset()).unwrap_or(0);
    let tokens: [(&str, String); 13] = [
        ("January", MONTHS[month % 12].to_owned()),
        ("Jan", MONTHS[month % 12][..3].to_owned()),
        ("Monday", WEEKDAYS[weekday % 7].to_owned()),
        ("Mon", WEEKDAYS[weekday % 7][..3].to_owned()),
        ("2006", format!("{:04}", t.year())),
        ("01", format!("{:02}", t.month())),
        ("02", format!("{:02}", t.day())),
        ("04", format!("{:02}", t.minute())),
        ("05", format!("{:02}", t.second())),
        ("15", format!("{:02}", t.hour())),
        ("1", t.month().to_string()),
        ("2", t.day().to_string()),
        ("", String::new()),
    ];
    let mut out = String::new();
    let mut rest = layout;
    'outer: while !rest.is_empty() {
        for (token, value) in tokens.iter().filter(|(t, _)| !t.is_empty()) {
            if let Some(after) = rest.strip_prefix(token) {
                out.push_str(value);
                rest = after;
                continue 'outer;
            }
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

/// 测试与调用方按小时偏移构造时刻。
#[cfg(test)]
fn plus_hours(t: &ZonedDateTime, h: i64) -> ZonedDateTime {
    t.checked_add(jiff::ToSpan::hours(h)).unwrap()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use jiff::civil::date;

    use super::*;
    use crate::{
        app::testing::TestApp,
        pim::datetime::format_local,
        store::{EventRow, upsert_events},
    };

    fn local(y: i16, m: i8, d: i8, h: i8) -> ZonedDateTime {
        date(y, m, d)
            .at(h, 0, 0, 0)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
    }

    fn reminder(title: &str, due: ZonedDateTime, all_day: bool) -> TaskReminder {
        TaskReminder {
            account_id: "acc".into(),
            task_id: "t".into(),
            title: title.into(),
            at: due.clone(),
            due,
            all_day,
        }
    }

    #[test]
    fn task_reminder_text() {
        let t = TestApp::new();
        let shown = local(2026, 11, 16, 9);
        let cases = [
            (
                reminder("a", plus_hours(&shown, 6), false),
                "今天 15:00 到期",
            ),
            (reminder("a", local(2026, 11, 16, 0), true), "今天到期"),
            (reminder("a", local(2026, 11, 18, 0), true), "11月18日 到期"),
            (
                reminder("a", local(2026, 11, 18, 14), false),
                "11月18日 14:00 到期",
            ),
        ];
        for (r, want) in cases {
            assert_eq!(t.app.task_reminder_text(&r, &shown).1, want);
        }
        assert_eq!(
            t.app
                .task_reminder_text(&reminder("", shown.clone(), false), &shown)
                .0,
            "(无标题任务)"
        );
    }

    #[test]
    fn go_layouts_from_the_locale_files() {
        let t = date(2026, 3, 7).at(14, 5, 9, 0);
        assert_eq!(go_layout(&t, "1月2日"), "3月7日");
        assert_eq!(go_layout(&t, "Jan 2"), "Mar 7");
        assert_eq!(go_layout(&t, "2. 1."), "7. 3.");
        assert_eq!(go_layout(&t, "02.01 15:04"), "07.03 14:05");
        assert_eq!(
            go_layout(&t, "Monday, January 2, 2006 05"),
            "Saturday, March 7, 2026 09"
        );
    }

    fn put_task(t: &TestApp, id: &str, due: &str, rest: &str) {
        let raw = format!(
            r#"{{"@type":"Task","id":"{id}","title":"{id}","due":"{due}","calendarIds":{{"cal":true}}{rest}}}"#
        );
        let row = EventRow {
            id: id.into(),
            calendar_ids: vec!["cal".into()],
            title: id.into(),
            raw,
            ..EventRow::default()
        };
        t.store()
            .write(|tx| upsert_events(tx, "acc", &[row]))
            .unwrap();
    }

    /// 对应 Go 的 TestTaskReminderPlan 里任务的部分: 定时任务在截止时刻、全天任务当天 9 点、
    /// 自带提醒按截止时间算; 已完成的与没有截止时间的不提醒。
    #[test]
    fn task_reminder_plan() {
        let t = TestApp::new();
        let now = local(2026, 11, 16, 8);
        let tz = TimeZone::system();
        let tz_name = tz.iana_name().unwrap_or("UTC").to_owned();
        let at = |h: i64| format_local(&plus_hours(&now, h));
        let zone = format!(r#","timeZone":"{tz_name}""#);
        put_task(&t, "timed", &at(2), &zone);
        put_task(
            &t,
            "allday",
            "2026-11-17T00:00:00",
            r#","showWithoutTime":true"#,
        );
        put_task(
            &t,
            "early",
            &at(5),
            &format!(
                r#"{zone},"alerts":{{"a":{{"trigger":{{"@type":"OffsetTrigger","offset":"-PT1H","relativeTo":"end"}}}}}}"#
            ),
        );
        put_task(&t, "done", &at(3), r#","progress":"completed""#);

        let from = now
            .timestamp()
            .checked_add(SignedDuration::from_secs(1))
            .unwrap();
        let to = now.timestamp().checked_add(REMINDER_HORIZON).unwrap();
        let list = t
            .app
            .task_due_reminders(&["acc".to_owned()], from, to)
            .unwrap();
        let got: Vec<(String, i64)> = list
            .iter()
            .map(|r| (r.task_id.clone(), r.at.timestamp().as_second()))
            .collect();
        let want = vec![
            (
                "timed".to_owned(),
                plus_hours(&now, 2).timestamp().as_second(),
            ),
            (
                "early".to_owned(),
                plus_hours(&now, 4).timestamp().as_second(),
            ),
            (
                "allday".to_owned(),
                local(2026, 11, 17, 9).timestamp().as_second(),
            ),
        ];
        assert_eq!(got, want);

        let scheduled = t.app.scheduled_task_reminders(&list);
        assert_eq!(scheduled[0].action_id, "task:acc/timed");
        assert_eq!(scheduled[0].id, reminder_id(&list[0].key()));
        assert_eq!(
            scheduled[2].body, "今天到期",
            "shown at 9:00 on the due day"
        );
        // 别的账号的任务不算。
        assert!(
            t.app
                .task_due_reminders(&["other".to_owned()], from, to)
                .unwrap()
                .is_empty()
        );
    }

    /// 对应 Go 的 TestTaskReminderRecurringAndAcknowledged 里提醒的部分。
    #[test]
    fn task_reminder_recurring_and_acknowledged() {
        let t = TestApp::new();
        let now = local(2026, 11, 16, 8);
        let first = plus_hours(&now, -7 * 24 + 2); // 上周一 10:00, 已过
        let tz_name = TimeZone::system().iana_name().unwrap_or("UTC").to_owned();
        let zone = format!(r#","timeZone":"{tz_name}""#);
        put_task(
            &t,
            "weekly",
            &format_local(&first),
            &format!(
                r#"{zone},"recurrenceRule":{{"@type":"RecurrenceRule","frequency":"weekly"}}"#
            ),
        );
        put_task(
            &t,
            "dismissed",
            &format_local(&plus_hours(&now, 3)),
            &format!(
                r#"{zone},"alerts":{{"a":{{"trigger":{{"@type":"OffsetTrigger","offset":"-PT1H"}},"acknowledged":"2026-11-16T07:00:00Z"}}}}"#
            ),
        );
        let from = now
            .timestamp()
            .checked_add(SignedDuration::from_secs(1))
            .unwrap();
        let to = now.timestamp().checked_add(REMINDER_HORIZON).unwrap();
        let list = t
            .app
            .task_due_reminders(&["acc".to_owned()], from, to)
            .unwrap();
        assert!(
            list.iter().all(|r| r.task_id != "dismissed"),
            "acknowledged alert fell back to the default"
        );
        let weekly: Vec<i64> = list
            .iter()
            .filter(|r| r.task_id == "weekly")
            .map(|r| r.at.timestamp().as_second())
            .collect();
        // 30 天的登记范围里有 5 次 (本周一起, 每周一 10:00)。
        assert!(weekly.len() >= 4, "{weekly:?}");
        assert_eq!(weekly[0], plus_hours(&now, 2).timestamp().as_second());
        assert_eq!(
            weekly[1],
            plus_hours(&now, 7 * 24 + 2).timestamp().as_second()
        );
    }

    #[test]
    fn nearest_reminders_keeps_the_earliest() {
        let r = |id: &str, at: i64| ScheduledReminder {
            id: id.into(),
            at,
            ..ScheduledReminder::default()
        };
        let got = nearest_reminders(vec![r("b", 5), r("a", 5), r("c", 1), r("d", 9)], 3);
        let ids: Vec<&str> = got.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["c", "a", "b"]);
        assert_eq!(reminder_id("x").len(), 16);
        let _ = HashMap::<(), ()>::new();
        assert!(start_of_local_day(Timestamp::from_second(1_700_000_000).unwrap()).is_some());
    }
}
