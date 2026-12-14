//! 日程与任务提醒的轮询与移动端登记 (Go `reminders.go`、`reminders_schedule.go` 与 `task_reminders.go` 的轮询部分;
//! 任务提醒的纯计算在 `reminders`)。
//!
//! 规则与 Bulwark 一致:
//! - 事件 useDefaultAlerts 为真时用所属日历的默认提醒 (全天与定时事件各一套)
//! - 支持相对开始、相对结束与绝对时间三种触发
//! - 已确认 (acknowledged) 的提醒不再触发
//! - 错过超过 10 分钟的提醒不补发 (睡眠唤醒、应用刚启动时不会一口气弹出一堆旧提醒)
//!
//! 轮询跟随应用运行 (不跟随某个登录的会话): 提醒只读本机缓存, 哪个登录离线都照样按缓存提醒;
//! 只有退出了的登录不提醒。已提醒记录只存内存。
//!
//! 移动端程序会被系统挂起, 另把未来的提醒整表登记成系统的定时通知 ([`ReminderHost`]):
//! 登记时机是会话连上、日历同步落库、保存设置、退出登录、回到前台, 进程活着时每小时再滚动一次窗口;
//! 登记成功后轮询不再弹通知 (否则程序在前台时同一条提醒会弹两次), 登记失败时轮询照常。桌面端常驻托盘, 不登记。
//!
//! 点通知时的 ActionID: 日程 `event:<账号>/<事件 id>` (Go 里点开后发 `calendar:open` 事件, 载荷 `<账号>/<id>`),
//! 任务 `task:<账号>/<id>` (进打开请求队列, 界面切到待办)。这两条路由由处理通知点击的一方 (会话) 实现。

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use jiff::{SignedDuration, Timestamp, ZonedDateTime, tz::TimeZone};

use super::{
    App,
    calendar::{EventOccurrence, expand_events},
    reminders::{
        REMINDER_HORIZON, REMINDER_LOOKAHEAD, SCHEDULED_REMINDER_MAX, ScheduledReminder, go_layout,
        nearest_reminders, reminder_id,
    },
};
use crate::{
    AppResult, accountid,
    notify::{Notification, Notifier},
    pim::{Alert, parse_alerts},
    store::Store,
};

/// 轮询间隔。
const REMINDER_TICK: Duration = Duration::from_secs(30);
/// 早于此的提醒视为过期不补发。
const REMINDER_STALE: SignedDuration = SignedDuration::from_mins(10);
/// 进程活着时重新登记的间隔: 窗口随时间往后挪, 被上限挡在外面的提醒逐步补进来。
const REMINDER_REPLAN_EVERY: Duration = Duration::from_secs(3600);
/// 把一轮同步里接连几次变化合并成一次登记。
const REMINDER_PLAN_DELAY: Duration = Duration::from_secs(2);

/// 弹提醒通知 (Go 的 `a.notifier`)。测试注入假的, 绝不弹真实通知。
pub(crate) trait ReminderNotifier: Send + Sync {
    fn notify(&self, n: Notification);
}

impl ReminderNotifier for Notifier {
    fn notify(&self, n: Notification) {
        // 用户可能在系统设置里关掉了通知, 发不出去不算错误。
        if let Err(err) = Notifier::notify(self, &n) {
            tracing::debug!(%err, "post reminder");
        }
    }
}

/// 移动端把提醒表交给原生壳整表替换 (宿主请求 `scheduleReminders`, Go 的 `reminderHost`)。
#[async_trait]
pub(crate) trait ReminderHost: Send + Sync {
    async fn schedule(&self, list: &[ScheduledReminder]) -> AppResult<()>;
}

/// 运行中的提醒: 轮询任务与登记状态。由启动方持有, 别处要重新登记时调 [`Reminders::plan_soon`]
/// (Go 的 `planRemindersSoon`: 保存设置、换语言、登录增减、信任名单变化之后)。
pub(crate) struct Reminders {
    app: Weak<App>,
    notifier: Arc<dyn ReminderNotifier>,
    host: Option<Arc<dyn ReminderHost>>,
    /// 已提醒的 key → 提醒时刻。
    fired: Mutex<HashMap<String, Timestamp>>,
    plan: Mutex<PlanState>,
    /// 串行化登记: 两次计算交错时, 旧表不能盖掉新表。里面是上一次交出去的表 (JSON)。
    send: tokio::sync::Mutex<String>,
    /// 系统手里的提醒表是最新的, 轮询不必再弹。
    hosted: AtomicBool,
}

#[derive(Default)]
struct PlanState {
    pending: bool,
    force: bool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    /// 启动时开始提醒轮询, 跟随应用运行。`host` 为 None 时 (桌面端) 不登记系统定时通知。
    pub(crate) fn start_reminders(
        self: &Arc<Self>,
        notifier: Arc<dyn ReminderNotifier>,
        host: Option<Arc<dyn ReminderHost>>,
    ) -> Arc<Reminders> {
        let r = Arc::new(Reminders {
            app: Arc::downgrade(self),
            notifier,
            host,
            fired: Mutex::new(HashMap::new()),
            plan: Mutex::new(PlanState::default()),
            send: tokio::sync::Mutex::new(String::new()),
            hosted: AtomicBool::new(false),
        });
        let looping = Arc::clone(&r);
        tokio::spawn(async move { looping.run().await });
        r
    }

    /// 要提醒的账号: 所属登录已配置、没退出、没被移除的账号, 含离线的登录 (按缓存提醒)。
    fn reminder_accounts(&self, store: &Store) -> Vec<String> {
        let Ok(accounts) = store.accounts() else {
            return Vec::new();
        };
        let st = self.read_state();
        accounts
            .into_iter()
            .map(|a| a.account.id)
            .filter(|id| {
                st.sign_in(accountid::split(id).0)
                    .is_some_and(|si| !si.signed_out && si.cfg.configured())
            })
            .collect()
    }

    /// 此刻应当登记的提醒表 (日程与任务)。未登录或两种提醒都关掉时为空表 (清掉已登记的)。
    pub(crate) fn reminder_plan(&self, now: Timestamp) -> AppResult<Vec<ScheduledReminder>> {
        let store = self.store()?;
        let accounts = self.reminder_accounts(&store);
        let (events, tasks) = (
            self.setting_on("notifyEvents", true),
            self.setting_on("notifyTasks", true),
        );
        let mut out = Vec::new();
        if accounts.is_empty() {
            return Ok(out);
        }
        if events {
            // 提醒可能比事件早很多 (提前一周), 也可能在事件开始之后 (相对结束、绝对时间): 两头各放宽。
            let from = now.checked_sub(REMINDER_LOOKAHEAD).unwrap_or(now);
            let to = now
                .checked_add(REMINDER_HORIZON)
                .and_then(|t| t.checked_add(REMINDER_LOOKAHEAD))
                .unwrap_or(now);
            let occs = expand_events(&store, &accounts, from, to)?;
            out = self.upcoming_reminders(
                &occs,
                &calendar_default_alerts(&store),
                now,
                REMINDER_HORIZON,
                SCHEDULED_REMINDER_MAX,
            );
        }
        if tasks {
            let from = now.checked_add(SignedDuration::from_secs(1)).unwrap_or(now);
            let to = now.checked_add(REMINDER_HORIZON).unwrap_or(now);
            let list = self.task_due_reminders(&accounts, from, to)?;
            out.extend(self.scheduled_task_reminders(&list));
        }
        Ok(nearest_reminders(out, SCHEDULED_REMINDER_MAX))
    }

    /// (now, now+horizon] 内的日程提醒, 按触发时间取最近的 `limit` 条。
    /// 同一次发生在同一时刻的多条提醒 (事件同属两个日历、默认提醒相同) 只留一条。
    fn upcoming_reminders(
        &self,
        occs: &[EventOccurrence],
        defaults: &DefaultAlerts,
        now: Timestamp,
        horizon: SignedDuration,
        limit: usize,
    ) -> Vec<ScheduledReminder> {
        let until = now.checked_add(horizon).unwrap_or(now);
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for o in occs {
            for al in alerts_for(o, defaults) {
                let at = fire_time(&al, o);
                let ts = at.timestamp();
                if ts <= now || ts > until {
                    continue;
                }
                let key = format!(
                    "{}/{}/{}/{}",
                    o.account_id,
                    o.occurrence.event_id,
                    o.occurrence.recurrence_id,
                    ts.as_second()
                );
                if !seen.insert(key.clone()) {
                    continue;
                }
                let (title, body) = self.reminder_text(o, &at);
                out.push(ScheduledReminder {
                    id: reminder_id(&key),
                    title,
                    body,
                    action_id: event_action(o),
                    at: ts.as_second(),
                });
            }
        }
        nearest_reminders(out, limit)
    }

    /// 日程提醒的标题与正文。`shown` 为通知弹出的时刻: 事件就在那一天时写「今天」。
    /// 日期版式也走词典: 原文「1月2日」本身就是 Go 的时间版式, 各语言的译文同样写成 Go 版式。
    fn reminder_text(&self, o: &EventOccurrence, shown: &ZonedDateTime) -> (String, String) {
        let occ = &o.occurrence;
        let layout = self.t("1月2日", &[]);
        let local = occ.start.with_time_zone(TimeZone::system());
        let mut body = if occ.all_day {
            self.t("{0} 全天", &[&go_layout(&occ.start.datetime(), &layout)])
        } else if same_local_day(&occ.start, shown) {
            self.t("今天 {0}", &[&go_layout(&local.datetime(), "15:04")])
        } else {
            go_layout(&local.datetime(), &format!("{layout} 15:04"))
        };
        let place = occ.location.trim();
        if !place.is_empty() {
            body.push_str(" · ");
            body.push_str(place);
        }
        let title = if occ.title.is_empty() {
            self.t("(无标题日程)", &[])
        } else {
            occ.title.clone()
        };
        (title, body)
    }

    /// 触发时刻落在 (now-10 分钟, now] 且尚未提醒过的全部提醒, 返回要弹的通知 (调用方在锁外发)。
    fn due_notifications(
        &self,
        fired: &mut HashMap<String, Timestamp>,
        now: Timestamp,
    ) -> Vec<Notification> {
        let mut out = Vec::new();
        let (events, tasks) = (
            self.setting_on("notifyEvents", true),
            self.setting_on("notifyTasks", true),
        );
        if !events && !tasks {
            return out;
        }
        let Ok(store) = self.store() else {
            return out;
        };
        let accounts = self.reminder_accounts(&store);
        if accounts.is_empty() {
            return out;
        }
        let keep = SignedDuration::from_hours(2 * 8 * 24);
        fired.retain(|_, at| now.duration_since(*at) <= keep);
        let shown = now.to_zoned_datetime(TimeZone::system());

        if tasks {
            let from = now.checked_sub(REMINDER_STALE).unwrap_or(now);
            if let Ok(list) = self.task_due_reminders(&accounts, from, now) {
                for r in list {
                    let key = r.key();
                    if fired.contains_key(&key) {
                        continue;
                    }
                    fired.insert(key, now);
                    let (title, body) = self.task_reminder_text(&r, &shown);
                    out.push(Notification {
                        title,
                        body,
                        action_id: format!("task:{}/{}", r.account_id, r.task_id),
                    });
                }
            }
        }
        if !events {
            return out;
        }
        let from = now.checked_sub(REMINDER_LOOKAHEAD).unwrap_or(now);
        let to = now.checked_add(REMINDER_LOOKAHEAD).unwrap_or(now);
        let Ok(occs) = expand_events(&store, &accounts, from, to) else {
            return out;
        };
        let defaults = calendar_default_alerts(&store);
        for o in &occs {
            for (i, al) in alerts_for(o, &defaults).iter().enumerate() {
                let at = fire_time(al, o).timestamp();
                if at > now || now.duration_since(at) > REMINDER_STALE {
                    continue;
                }
                let key = format!(
                    "{}/{}/{}/{i}/{}",
                    o.account_id,
                    o.occurrence.event_id,
                    o.occurrence.recurrence_id,
                    at.as_second()
                );
                if fired.contains_key(&key) {
                    continue;
                }
                fired.insert(key, now);
                let (title, body) = self.reminder_text(o, &shown);
                out.push(Notification {
                    title,
                    body,
                    action_id: event_action(o),
                });
            }
        }
        out
    }
}

impl Reminders {
    async fn run(self: Arc<Self>) {
        self.plan_soon(true);
        let mut planned = tokio::time::Instant::now();
        loop {
            if !self.hosted.load(Ordering::Acquire) {
                self.check(Timestamp::now()).await;
            }
            tokio::time::sleep(REMINDER_TICK).await;
            if self.app.strong_count() == 0 {
                return;
            }
            if planned.elapsed() >= REMINDER_REPLAN_EVERY {
                planned = tokio::time::Instant::now();
                self.plan_soon(true);
            }
        }
    }

    /// 弹出到点的提醒。读库放在阻塞线程上, 通知在锁外发。
    async fn check(self: &Arc<Self>, now: Timestamp) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let me = Arc::clone(self);
        let due = app
            .blocking(move |a| Ok(a.due_notifications(&mut lock(&me.fired), now)))
            .await
            .unwrap_or_default();
        for n in due {
            self.notifier.notify(n);
        }
    }

    /// 稍后登记一次; 等待期间的多次调用合并。桌面端 (没有宿主) 什么也不做。
    pub(crate) fn plan_soon(self: &Arc<Self>, force: bool) {
        if self.host.is_none() {
            return;
        }
        {
            let mut p = lock(&self.plan);
            p.force |= force;
            if p.pending {
                return;
            }
            p.pending = true;
        }
        let me = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(REMINDER_PLAN_DELAY).await;
            let force = {
                let mut p = lock(&me.plan);
                p.pending = false;
                std::mem::take(&mut p.force)
            };
            me.sync(force).await;
        });
    }

    /// 重新计算并登记。force 为假时内容没变就不打扰原生壳;
    /// 回到前台与定时滚动用 force: 系统那边的登记可能已经丢了 (被清理、重装)。
    pub(crate) async fn sync(&self, force: bool) {
        let (Some(host), Some(app)) = (self.host.as_ref(), self.app.upgrade()) else {
            return;
        };
        let mut sent = self.send.lock().await;
        let now = Timestamp::now();
        let list = match app.blocking(move |a| a.reminder_plan(now)).await {
            Ok(list) => list,
            Err(err) => {
                tracing::debug!(%err, "plan reminders");
                return;
            }
        };
        let Ok(enc) = serde_json::to_string(&list) else {
            return;
        };
        if !force && self.hosted.load(Ordering::Acquire) && *sent == enc {
            return;
        }
        if let Err(err) = host.schedule(&list).await {
            // 交不出去就退回轮询, 程序开着时至少还能提醒。
            self.hosted.store(false, Ordering::Release);
            sent.clear();
            tracing::warn!(%err, "schedule reminders");
            return;
        }
        *sent = enc;
        self.hosted.store(true, Ordering::Release);
    }
}

/// 日历的默认提醒: "账号/日历" → (定时事件, 全天事件)。
type DefaultAlerts = HashMap<String, (Vec<Alert>, Vec<Alert>)>;

fn calendar_default_alerts(store: &Store) -> DefaultAlerts {
    store
        .calendars()
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            (
                format!("{}/{}", c.account_id, c.id),
                (
                    parse_alerts(&c.default_alerts_with_time),
                    parse_alerts(&c.default_alerts_without_time),
                ),
            )
        })
        .collect()
}

/// 这一次发生的提醒: 开了默认提醒时用所属各日历的默认提醒, 否则用自带的。
fn alerts_for(o: &EventOccurrence, defaults: &DefaultAlerts) -> Vec<Alert> {
    let occ = &o.occurrence;
    if !occ.use_default_alerts {
        return occ.alerts.clone();
    }
    let mut out = Vec::new();
    for id in &occ.calendar_ids {
        if let Some((with_time, without_time)) = defaults.get(&format!("{}/{id}", o.account_id)) {
            out.extend(if occ.all_day {
                without_time.iter().cloned()
            } else {
                with_time.iter().cloned()
            });
        }
    }
    out
}

fn fire_time(al: &Alert, o: &EventOccurrence) -> ZonedDateTime {
    al.fire_time(&o.occurrence.start, &o.occurrence.end)
}

fn event_action(o: &EventOccurrence) -> String {
    format!("event:{}/{}", o.account_id, o.occurrence.event_id)
}

/// 两个时刻在本机时间里是不是同一天。
fn same_local_day(a: &ZonedDateTime, b: &ZonedDateTime) -> bool {
    let tz = TimeZone::system();
    a.with_time_zone(tz.clone()).date() == b.with_time_zone(tz).date()
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use serde_json::json;

    use super::*;
    use crate::{
        app::testing::TestApp,
        config::{AUTH_PASSWORD, Config},
        pim::{Occurrence, format_local},
        store::{Calendar, EventRow, replace_calendars, set_bool_setting, upsert_events},
    };

    fn local(y: i16, m: i8, d: i8, h: i8, min: i8) -> ZonedDateTime {
        date(y, m, d)
            .at(h, min, 0, 0)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
    }

    fn plus(t: &ZonedDateTime, mins: i64) -> ZonedDateTime {
        t.checked_add(SignedDuration::from_mins(mins)).unwrap()
    }

    fn alert(mins: i64) -> Alert {
        Alert {
            offset: SignedDuration::from_mins(mins),
            relative_to_end: false,
            at: None,
        }
    }

    fn occurrence(id: &str, start: ZonedDateTime, alerts: Vec<Alert>) -> EventOccurrence {
        EventOccurrence {
            account_id: "acc".into(),
            occurrence: Occurrence {
                event_id: id.into(),
                recurrence_id: String::new(),
                title: id.into(),
                location: String::new(),
                end: plus(&start, 60),
                start,
                all_day: false,
                calendar_ids: vec!["cal".into()],
                recurring: false,
                status: String::new(),
                alerts,
                use_default_alerts: false,
            },
        }
    }

    /// 对应 Go TestUpcomingReminders: 三种触发、日历默认提醒、过期与超出范围的剔除、同刻合并、按时间排序。
    #[test]
    fn test_upcoming_reminders() {
        let t = TestApp::new();
        let now = local(2026, 11, 16, 9, 0);
        let horizon = SignedDuration::from_hours(30 * 24);
        let start = plus(&now, 120);

        let mut by_default = occurrence("default", plus(&now, 300), vec![alert(-240)]);
        by_default.occurrence.use_default_alerts = true;
        let mut all_day = occurrence("allday", plus(&now, 24 * 60), Vec::new());
        all_day.occurrence.use_default_alerts = true;
        all_day.occurrence.all_day = true;
        let mut recurring = occurrence("weekly", plus(&now, 48 * 60), vec![alert(-60)]);
        recurring.occurrence.recurrence_id = "2026-11-18T09:00:00".into();

        let occs = vec![
            occurrence("start", start.clone(), vec![alert(-15)]),
            occurrence(
                "end",
                start.clone(),
                vec![Alert {
                    relative_to_end: true,
                    ..alert(-10)
                }],
            ),
            occurrence(
                "absolute",
                start.clone(),
                vec![Alert {
                    at: Some(plus(&now, 180)),
                    ..alert(0)
                }],
            ),
            by_default,
            all_day,
            recurring,
            // 同一时刻的两条只留一条。
            occurrence("twice", start.clone(), vec![alert(-30), alert(-30)]),
            // 已过点 (含正好此刻) 与超出范围的不登记。
            occurrence("past", plus(&now, 10), vec![alert(-15)]),
            occurrence("now", plus(&now, 15), vec![alert(-15)]),
            occurrence("far", plus(&now, 30 * 24 * 60 + 120), vec![alert(-60)]),
        ];
        let defaults: DefaultAlerts =
            HashMap::from([("acc/cal".to_owned(), (vec![alert(-60)], vec![alert(-360)]))]);

        let got = t
            .app
            .upcoming_reminders(&occs, &defaults, now.timestamp(), horizon, 100);
        let want = [
            ("twice", plus(&start, -30)),
            ("start", plus(&start, -15)),
            ("end", plus(&start, 50)),
            ("absolute", plus(&now, 180)),
            ("default", plus(&now, 240)),
            ("allday", plus(&now, 18 * 60)),
            ("weekly", plus(&now, 47 * 60)),
        ];
        assert_eq!(got.len(), want.len(), "{got:?}");
        let mut ids = HashSet::new();
        for (g, (event, at)) in got.iter().zip(want) {
            assert_eq!(g.action_id, format!("event:acc/{event}"));
            assert_eq!(g.at, at.timestamp().as_second(), "{event}");
            assert!(!g.id.is_empty() && ids.insert(g.id.clone()));
            assert_eq!(g.title, event);
            assert!(!g.body.is_empty());
        }

        // 标识只取决于事件、发生次与触发时刻: 重算后不变, 原生壳才能认出是同一条。
        let again =
            t.app
                .upcoming_reminders(&occs, &defaults, plus(&now, 1).timestamp(), horizon, 100);
        assert_eq!(again[0].id, got[0].id);
    }

    /// 对应 Go TestUpcomingRemindersLimit: 超过上限时按触发时间留最近的一批。
    #[test]
    fn test_upcoming_reminders_limit() {
        let t = TestApp::new();
        let now = local(2026, 11, 16, 9, 0);
        // 倒着放: 结果不能依赖输入顺序。
        let occs: Vec<EventOccurrence> = (1..=100)
            .rev()
            .map(|i| occurrence(&format!("e{i:03}"), plus(&now, i * 60), vec![alert(0)]))
            .collect();
        let got = t.app.upcoming_reminders(
            &occs,
            &DefaultAlerts::new(),
            now.timestamp(),
            SignedDuration::from_hours(30 * 24),
            SCHEDULED_REMINDER_MAX,
        );
        assert_eq!(got.len(), SCHEDULED_REMINDER_MAX);
        for (i, g) in got.iter().enumerate() {
            assert_eq!(g.action_id, format!("event:acc/e{:03}", i + 1));
        }
    }

    /// 对应 Go TestReminderText: 提醒弹出当天的事件写「今天」, 提前几天的写日期。
    #[test]
    fn test_reminder_text() {
        let t = TestApp::new();
        let start = local(2026, 11, 20, 14, 30);
        let mut o = occurrence("", start.clone(), Vec::new());
        o.occurrence.location = " 3 号会议室 ".into();
        assert_eq!(
            t.app.reminder_text(&o, &plus(&start, -15)),
            (
                "(无标题日程)".to_owned(),
                "今天 14:30 · 3 号会议室".to_owned()
            )
        );
        assert_eq!(
            t.app.reminder_text(&o, &plus(&start, -48 * 60)).1,
            "11月20日 14:30 · 3 号会议室"
        );
        o.occurrence.all_day = true;
        o.occurrence.location.clear();
        assert_eq!(t.app.reminder_text(&o, &start).1, "11月20日 全天");
    }

    /// 事件所在的账号属于主登录: 只有已登录的登录下的账号才提醒。
    fn reminder_test_app() -> TestApp {
        let t = TestApp::new();
        t.accounts(&[("acc", true, true)]);
        t.app.write_state().primary.cfg = Config {
            session_endpoint: "https://mail.example/jmap/session".into(),
            username: "wood@example".into(),
            auth_method: AUTH_PASSWORD.into(),
            ..Config::default()
        };
        t
    }

    fn put_event(t: &TestApp, id: &str, start: &ZonedDateTime, rest: &str) {
        let tz = start.time_zone().iana_name().unwrap_or("UTC").to_owned();
        let raw = format!(
            r#"{{"@type":"Event","id":"{id}","title":"{id}","start":"{}","timeZone":"{tz}","duration":"PT1H","calendarIds":{{"cal":true}}{rest}}}"#,
            format_local(start)
        );
        let row = EventRow {
            id: id.into(),
            calendar_ids: vec!["cal".into()],
            title: id.into(),
            start_at: start.timestamp().as_second(),
            end_at: Some(start.timestamp().as_second() + 3600),
            raw,
            ..EventRow::default()
        };
        t.store()
            .write(|tx| upsert_events(tx, "acc", &[row]))
            .unwrap();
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

    fn set_flag(t: &TestApp, key: &str, on: bool) {
        t.store().write(|tx| set_bool_setting(tx, key, on)).unwrap();
    }

    /// 对应 Go TestReminderPlan: 日历默认提醒生效, 已确认的提醒不登记; 关掉开关或退出登录后是空表。
    #[test]
    fn test_reminder_plan() {
        let t = reminder_test_app();
        let now = "2026-11-16T09:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .to_zoned_datetime(TimeZone::UTC);
        t.store()
            .write(|tx| {
                replace_calendars(
                    tx,
                    "acc",
                    &[Calendar {
                        id: "cal".into(),
                        name: "日历".into(),
                        default_alerts_with_time:
                            r#"{"d":{"trigger":{"@type":"OffsetTrigger","offset":"-PT30M"}}}"#
                                .into(),
                        ..Calendar::default()
                    }],
                )
            })
            .unwrap();
        put_event(
            &t,
            "own",
            &plus(&now, 180),
            r#","alerts":{"a":{"trigger":{"@type":"OffsetTrigger","offset":"-PT15M"}}}"#,
        );
        put_event(
            &t,
            "default",
            &plus(&now, 300),
            r#","useDefaultAlerts":true"#,
        );
        put_event(
            &t,
            "acked",
            &plus(&now, 360),
            r#","alerts":{"a":{"trigger":{"offset":"-PT15M"},"acknowledged":"2026-11-16T08:00:00Z"}}"#,
        );
        put_event(&t, "silent", &plus(&now, 420), "");

        let list = t.app.reminder_plan(now.timestamp()).unwrap();
        let got: Vec<(&str, i64)> = list.iter().map(|r| (r.action_id.as_str(), r.at)).collect();
        assert_eq!(
            got,
            [
                ("event:acc/own", plus(&now, 165).timestamp().as_second()),
                ("event:acc/default", plus(&now, 270).timestamp().as_second()),
            ]
        );

        set_flag(&t, "notifyEvents", false);
        assert!(t.app.reminder_plan(now.timestamp()).unwrap().is_empty());
        set_flag(&t, "notifyEvents", true);
        t.app.write_state().primary.cfg = Config::default();
        assert!(t.app.reminder_plan(now.timestamp()).unwrap().is_empty());
    }

    /// 对应 Go TestTaskReminderPlan: 任务与日程一起登记, 关掉任务提醒只去掉任务的。
    #[test]
    fn test_task_reminder_plan() {
        let t = reminder_test_app();
        let now = local(2026, 11, 16, 8, 0);
        let tz = TimeZone::system().iana_name().unwrap_or("UTC").to_owned();
        let zone = format!(r#","timeZone":"{tz}""#);
        put_task(&t, "timed", &format_local(&plus(&now, 120)), &zone);
        put_task(
            &t,
            "allday",
            "2026-11-17T00:00:00",
            r#","showWithoutTime":true"#,
        );
        put_task(
            &t,
            "early",
            &format_local(&plus(&now, 300)),
            &format!(
                r#"{zone},"alerts":{{"a":{{"trigger":{{"@type":"OffsetTrigger","offset":"-PT1H","relativeTo":"end"}}}}}}"#
            ),
        );
        put_task(
            &t,
            "done",
            &format_local(&plus(&now, 180)),
            r#","progress":"completed""#,
        );
        put_event(
            &t,
            "meeting",
            &plus(&now, 240),
            r#","alerts":{"a":{"trigger":{"@type":"OffsetTrigger","offset":"-PT15M"}}}"#,
        );

        let list = t.app.reminder_plan(now.timestamp()).unwrap();
        let got: Vec<(&str, i64)> = list.iter().map(|r| (r.action_id.as_str(), r.at)).collect();
        assert_eq!(
            got,
            [
                ("task:acc/timed", plus(&now, 120).timestamp().as_second()),
                ("event:acc/meeting", plus(&now, 225).timestamp().as_second()),
                ("task:acc/early", plus(&now, 240).timestamp().as_second()),
                (
                    "task:acc/allday",
                    local(2026, 11, 17, 9, 0).timestamp().as_second()
                ),
            ]
        );

        set_flag(&t, "notifyTasks", false);
        let list = t.app.reminder_plan(now.timestamp()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].action_id, "event:acc/meeting");
    }

    #[derive(Default)]
    struct FakeNotifier(Mutex<Vec<Notification>>);

    impl ReminderNotifier for FakeNotifier {
        fn notify(&self, n: Notification) {
            lock(&self.0).push(n);
        }
    }

    #[derive(Default)]
    struct FakeHost {
        sent: Mutex<Vec<Vec<ScheduledReminder>>>,
        fail: AtomicBool,
    }

    #[async_trait]
    impl ReminderHost for FakeHost {
        async fn schedule(&self, list: &[ScheduledReminder]) -> AppResult<()> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(crate::AppError::new(
                    2266,
                    "unsupported host request: scheduleReminders",
                ));
            }
            lock(&self.sent).push(list.to_vec());
            Ok(())
        }
    }

    /// 轮询: 到点的日程与任务各弹一次, 同一条不重复弹; 过期超过 10 分钟的不补。
    #[tokio::test]
    async fn polling_fires_each_reminder_once() {
        let t = reminder_test_app();
        let notifier = Arc::new(FakeNotifier::default());
        let now = Timestamp::now().to_zoned_datetime(TimeZone::system());
        put_event(
            &t,
            "soon",
            &plus(&now, 10),
            r#","alerts":{"a":{"trigger":{"offset":"-PT12M"}}}"#,
        );
        put_event(
            &t,
            "stale",
            &plus(&now, 10),
            r#","alerts":{"a":{"trigger":{"offset":"-PT30M"}}}"#,
        );
        let tz = TimeZone::system().iana_name().unwrap_or("UTC").to_owned();
        put_task(
            &t,
            "due",
            &format_local(&plus(&now, -1)),
            &format!(r#","timeZone":"{tz}""#),
        );
        let r = t.app.start_reminders(notifier.clone(), None);
        // 启动时立即查一次。
        for _ in 0..50 {
            if lock(&notifier.0).len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        r.check(now.timestamp()).await;
        let got = lock(&notifier.0).clone();
        let actions: Vec<&str> = got.iter().map(|n| n.action_id.as_str()).collect();
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert!(actions.contains(&"event:acc/soon"));
        assert!(actions.contains(&"task:acc/due"));
        let ev = got
            .iter()
            .find(|n| n.action_id == "event:acc/soon")
            .unwrap();
        assert_eq!(ev.title, "soon");
        assert!(ev.body.starts_with("今天"), "{}", ev.body);
    }

    /// 对应 Go TestSyncReminders: 登记成功后轮询让位; 内容没变不重发 (强制时重发);
    /// 关掉开关发空表清掉; 原生壳拒绝时退回轮询。
    #[tokio::test]
    async fn test_sync_reminders() {
        let t = reminder_test_app();
        let now = Timestamp::now().to_zoned_datetime(TimeZone::system());
        put_event(
            &t,
            "soon",
            &plus(&now, 180),
            r#","alerts":{"a":{"trigger":{"offset":"-PT15M"}}}"#,
        );
        let host = Arc::new(FakeHost::default());
        let r = Arc::new(Reminders {
            app: Arc::downgrade(&t.app),
            notifier: Arc::new(FakeNotifier::default()),
            host: Some(host.clone()),
            fired: Mutex::new(HashMap::new()),
            plan: Mutex::new(PlanState::default()),
            send: tokio::sync::Mutex::new(String::new()),
            hosted: AtomicBool::new(false),
        });

        r.sync(false).await;
        {
            let sent = lock(&host.sent);
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].len(), 1);
            assert_eq!(sent[0][0].action_id, "event:acc/soon");
        }
        assert!(
            r.hosted.load(Ordering::SeqCst),
            "polling must stand down once the system holds the reminders"
        );

        r.sync(false).await;
        assert_eq!(lock(&host.sent).len(), 1, "unchanged plan was sent again");
        r.sync(true).await;
        assert_eq!(lock(&host.sent).len(), 2, "forced registration was skipped");

        set_flag(&t, "notifyEvents", false);
        r.sync(false).await;
        {
            let sent = lock(&host.sent);
            assert_eq!(sent.len(), 3);
            assert!(
                sent[2].is_empty(),
                "turning reminders off must clear the registered ones"
            );
        }

        host.fail.store(true, Ordering::SeqCst);
        r.sync(true).await;
        assert!(
            !r.hosted.load(Ordering::SeqCst),
            "polling must take over when the native shell refuses"
        );
        let _ = json!(null);
    }
}
