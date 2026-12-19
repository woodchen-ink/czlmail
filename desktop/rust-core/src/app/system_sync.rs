//! 把日历与通讯录单向同步到系统日历 / 系统通讯录 (只有 Android: 那里应用可以登记自己的账号, 数据与用户别的账号分开)。
//!
//! 服务器 → 系统, 只读: 系统应用里看得到、别的应用用得上 (来电显示、日历小组件), 但不能在那边改。
//! 日历与通讯录各一个开关 (本机设置, 默认关), 开哪个才向用户要哪个权限。
//!
//! 做法是整表对账: 内核把应当出现在系统里的全部行交给原生壳 (宿主请求 `syncSystemCalendars` /
//! `syncSystemContacts`, 行的换算见 `system_sync_events` / `system_sync_contacts`), 原生壳按每行的哈希与
//! 系统里已有的比对, 只增删改有变化的。内核不记上一次交了什么, 所以退出登录、移除账号、服务器端删除都不用单独处理。
//! 开关关着时交 `{"enabled":false}`, 原生壳把自己写进去的清掉。
//!
//! 触发: 日历 / 通讯录落库 (`pim_stored`)、登录连上、退出或移除登录、回到前台、开关变化。
//! 几秒内的多次触发合并成一轮, 同一种数据同时只跑一轮。

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    App, Args, LocalMethod,
    args::reply,
    system_sync_contacts::system_contact,
    system_sync_events::{SystemCalendar, system_events},
};
use crate::{AppError, AppResult, store::TRUSTED_SENDERS_BOOK};

/// 合并触发的等待: 首次同步时日历、事件、通讯录、联系人接连落库。
const DEBOUNCE: Duration = Duration::from_secs(2);

/// 内核自己把开关关掉了 (权限被收回), 无负载; 设置页据此重读开关。
const EVENT_SYSTEM_SYNC_CHANGED: &str = "systemsync:changed";

/// 平台不支持 (不是 Android)。
const CODE_UNSUPPORTED: u16 = 2277;

/// 同步到系统的两种数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Calendars,
    Contacts,
}

impl Kind {
    const ALL: [Kind; 2] = [Kind::Calendars, Kind::Contacts];

    /// 界面与原生壳用的名字。
    fn name(self) -> &'static str {
        match self {
            Kind::Calendars => "calendars",
            Kind::Contacts => "contacts",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// 开关在 app_settings 里的键 (本机设置, 不跨设备同步)。
    fn setting(self) -> &'static str {
        match self {
            Kind::Calendars => "systemSyncCalendars",
            Kind::Contacts => "systemSyncContacts",
        }
    }

    fn request(self) -> &'static str {
        match self {
            Kind::Calendars => "syncSystemCalendars",
            Kind::Contacts => "syncSystemContacts",
        }
    }

    /// 原生壳在没有这种数据的系统权限时报的错误码。
    fn denied(self) -> u16 {
        match self {
            Kind::Calendars => 2274,
            Kind::Contacts => 2276,
        }
    }

    /// 落库的 JMAP 数据类型对应哪一种; 无关的类型 (文件等) 为 `None`。
    pub(super) fn of_type(type_name: &str) -> Option<Self> {
        match type_name {
            "Calendar" | "CalendarEvent" => Some(Kind::Calendars),
            "AddressBook" | "ContactCard" => Some(Kind::Contacts),
            _ => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Kind::Calendars => 0,
            Kind::Contacts => 1,
        }
    }
}

/// 同步的调度状态。
#[derive(Default)]
pub(crate) struct SystemSync {
    slots: [Slot; 2],
}

#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
    /// 开关关着, 而且已经让原生壳清过一次: 之后的触发不用再问它, 直到开关变化。
    cleared: AtomicBool,
}

#[derive(Default)]
struct SlotState {
    running: bool,
    /// 跑的途中又有变化, 跑完再来一轮。
    dirty: bool,
}

impl Slot {
    fn state(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `GetSystemSync` / `SetSystemSync` 的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemSyncStatus {
    /// 这个平台能同步到系统 (Android); 为假时界面不显示这两个开关。
    supported: bool,
    calendars: bool,
    contacts: bool,
}

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetSystemSync" => |a, _| reply(a.system_sync_status()?),
        _ => return None,
    })
}

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["SetSystemSync"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SetSystemSync" => set_system_sync(app, args).await,
        _ => return None,
    })
}

/// `SetSystemSync(kind, on)`: 开的时候先向用户要系统权限, 没给就报错、开关不动; 关的时候让原生壳清掉写进去的。
async fn set_system_sync(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let name: String = args.get(0)?;
    let on: bool = args.get(1)?;
    let kind = Kind::parse(&name).ok_or_else(|| AppError::bad_arguments("SetSystemSync"))?;
    let Some(native) = app.android_host() else {
        return Err(AppError::new(
            CODE_UNSUPPORTED,
            "system sync is not supported on this platform",
        ));
    };
    if on {
        native
            .request("systemSyncPermission", json!({ "kind": kind.name() }))
            .await?;
    }
    app.blocking(move |a| Ok(a.store()?.set_bool_setting_now(kind.setting(), on)?))
        .await?;
    app.system_sync.slots[kind.index()]
        .cleared
        .store(false, Ordering::Release);
    app.schedule_system_sync(kind, Duration::ZERO);
    let status = app.blocking(|a| a.system_sync_status()).await?;
    reply(status)
}

impl App {
    fn system_sync_status(&self) -> AppResult<SystemSyncStatus> {
        let supported = self.android_host().is_some();
        let store = self.store()?;
        let on = |kind: Kind| -> AppResult<bool> {
            Ok(supported && store.bool_setting(kind.setting(), false)?)
        };
        Ok(SystemSyncStatus {
            supported,
            calendars: on(Kind::Calendars)?,
            contacts: on(Kind::Contacts)?,
        })
    }

    /// 稍后把 `kind` (`None` 为两种都) 与系统对一遍。不是 Android、或开关关着且已经清过时什么也不做。
    pub(crate) fn system_sync_soon(&self, kind: Option<Kind>) {
        for k in Kind::ALL {
            if kind.is_none_or(|want| want == k) {
                self.schedule_system_sync(k, DEBOUNCE);
            }
        }
    }

    fn schedule_system_sync(&self, kind: Kind, delay: Duration) {
        if self.android_host().is_none() {
            return;
        }
        let slot = &self.system_sync.slots[kind.index()];
        if slot.cleared.load(Ordering::Acquire) {
            return;
        }
        let (Ok(rt), Some(app)) = (tokio::runtime::Handle::try_current(), self.arc()) else {
            tracing::debug!(kind = kind.name(), "system sync not scheduled: no runtime");
            return;
        };
        {
            let mut st = slot.state();
            if st.running {
                st.dirty = true;
                return;
            }
            st.running = true;
        }
        rt.spawn(async move {
            let slot = &app.system_sync.slots[kind.index()];
            let mut delay = delay;
            loop {
                tokio::time::sleep(delay).await;
                // 先清标记再读库: 读库之后落库的变化会再置上, 多跑一轮, 不会漏。
                slot.state().dirty = false;
                app.run_system_sync(kind).await;
                let mut st = slot.state();
                if !st.dirty {
                    st.running = false;
                    break;
                }
                delay = DEBOUNCE;
            }
        });
    }

    async fn run_system_sync(self: &Arc<Self>, kind: Kind) {
        let Some(native) = self.android_host() else {
            return;
        };
        let payload = match self.blocking(move |a| a.system_sync_payload(kind)).await {
            Ok(p) => p,
            Err(err) => {
                // 缓存库还没打开等: 之后的触发 (登录连上、落库) 会再来。
                tracing::debug!(kind = kind.name(), %err, "system sync skipped");
                return;
            }
        };
        let enabled = payload.get("enabled") == Some(&Value::Bool(true));
        let slot = &self.system_sync.slots[kind.index()];
        match native.request(kind.request(), payload).await {
            Ok(_) => {
                if !enabled {
                    slot.cleared.store(true, Ordering::Release);
                }
            }
            Err(err) if enabled && err.code == kind.denied() => {
                // 用户在系统设置里收回了权限: 把开关关掉, 设置页如实显示; 想继续用就再开一次 (会重新要权限)。
                tracing::warn!(kind = kind.name(), %err, "system sync permission lost, turning it off");
                let off = self
                    .blocking(move |a| {
                        Ok(a.store()?.set_bool_setting_now(kind.setting(), false)?)
                    })
                    .await;
                if let Err(err) = off {
                    tracing::warn!(%err, "turn system sync off");
                }
                self.emit(EVENT_SYSTEM_SYNC_CHANGED, Vec::new());
            }
            Err(err) => tracing::warn!(kind = kind.name(), %err, "system sync failed"),
        }
    }

    /// 应当出现在系统里的全部行。开关关着时是 `{"enabled":false}`。
    /// 只算所属登录还在的账号 (与日程提醒同一个口径): 退出登录后缓存还在, 但不该留在系统里。
    fn system_sync_payload(&self, kind: Kind) -> AppResult<Value> {
        let store = self.store()?;
        if !store.bool_setting(kind.setting(), false)? {
            return Ok(json!({ "enabled": false }));
        }
        let accounts: HashSet<String> = self.reminder_accounts(&store).into_iter().collect();
        match kind {
            Kind::Calendars => {
                let names: HashMap<String, String> = store
                    .accounts()?
                    .into_iter()
                    .map(|a| (a.account.id, a.account.name))
                    .collect();
                let list: Vec<_> = store
                    .calendars()?
                    .into_iter()
                    .filter(|c| accounts.contains(&c.account_id))
                    .collect();
                // 多个账号都有日历时名字后面带上账号, 否则系统日历里分不清是谁的「日历」。
                let several = list
                    .iter()
                    .map(|c| c.account_id.as_str())
                    .collect::<HashSet<_>>()
                    .len()
                    > 1;
                let calendars: Vec<SystemCalendar> = list
                    .into_iter()
                    .map(|c| {
                        let name = match names
                            .get(&c.account_id)
                            .filter(|n| several && !n.is_empty())
                        {
                            Some(account) => format!("{} · {account}", c.name),
                            None => c.name,
                        };
                        SystemCalendar {
                            key: format!("{}/{}", c.account_id, c.id),
                            name,
                            color: c.color,
                        }
                    })
                    .collect();
                let known: HashSet<String> = calendars.iter().map(|c| c.key.clone()).collect();
                let events: Vec<_> = store
                    .all_event_objects()?
                    .iter()
                    .filter(|o| accounts.contains(&o.account_id))
                    .flat_map(|o| system_events(&o.account_id, &o.raw, &known))
                    .collect();
                Ok(json!({ "enabled": true, "calendars": calendars, "events": events }))
            }
            Kind::Contacts => {
                let mut trusted: HashMap<String, HashSet<String>> = HashMap::new();
                for b in store.address_books()? {
                    if b.name == TRUSTED_SENDERS_BOOK {
                        trusted.entry(b.account_id).or_default().insert(b.id);
                    }
                }
                let none = HashSet::new();
                let contacts: Vec<_> = store
                    .all_contact_objects()?
                    .iter()
                    .filter(|o| accounts.contains(&o.account_id))
                    .filter_map(|o| {
                        system_contact(
                            &o.account_id,
                            &o.raw,
                            trusted.get(&o.account_id).unwrap_or(&none),
                        )
                    })
                    .collect();
                Ok(json!({ "enabled": true, "contacts": contacts }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::{
        app::{
            mobile::{MobileOs, NativeHost},
            testing::TestApp,
        },
        config::{AUTH_PASSWORD, Config},
        store::{
            AddressBook, Calendar, ContactRow, EventRow, replace_address_books, replace_calendars,
            upsert_contacts, upsert_events,
        },
    };

    /// 记下收到的请求; `deny` 里的请求类型答复给定的错误。
    #[derive(Default)]
    struct FakeNative {
        requests: Mutex<Vec<(String, Value)>>,
        deny: Mutex<Vec<(String, AppError)>>,
    }

    impl FakeNative {
        fn deny(&self, kind: &str, err: AppError) {
            self.deny.lock().unwrap().push((kind.to_owned(), err));
        }

        fn allow(&self) {
            self.deny.lock().unwrap().clear();
        }

        fn requests(&self, kind: &str) -> Vec<Value> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(k, _)| k == kind)
                .map(|(_, v)| v.clone())
                .collect()
        }
    }

    #[async_trait]
    impl NativeHost for FakeNative {
        async fn request(&self, kind: &str, payload: Value) -> AppResult<Value> {
            self.requests
                .lock()
                .unwrap()
                .push((kind.to_owned(), payload));
            match self.deny.lock().unwrap().iter().find(|(k, _)| k == kind) {
                Some((_, err)) => Err(err.clone()),
                None => Ok(Value::Null),
            }
        }
    }

    /// 主登录下一个个人账号 `acc` 与一个共享账号 `shared`, 各有日历、事件、通讯录与联系人。
    fn seeded() -> TestApp {
        let t = TestApp::new();
        t.accounts(&[("acc", true, true), ("shared", false, false)]);
        t.app.write_state().primary.cfg = Config {
            session_endpoint: "https://mail.example/jmap/session".into(),
            username: "me@example".into(),
            auth_method: AUTH_PASSWORD.into(),
            ..Config::default()
        };
        let event = |id: &str, cal: &str| EventRow {
            id: id.into(),
            calendar_ids: vec![cal.into()],
            raw: format!(
                r#"{{"@type":"Event","id":"{id}","title":"{id}","start":"2026-03-02T09:00:00","timeZone":"UTC","duration":"PT1H","calendarIds":{{"{cal}":true}}}}"#
            ),
            ..EventRow::default()
        };
        let task = EventRow {
            id: "todo".into(),
            raw: r#"{"@type":"Task","id":"todo","title":"todo","calendarIds":{"c1":true}}"#.into(),
            ..EventRow::default()
        };
        let card = |id: &str, book: &str| ContactRow {
            id: id.into(),
            address_book_ids: vec![book.into()],
            raw: format!(
                r#"{{"id":"{id}","name":{{"full":"{id}"}},"addressBookIds":{{"{book}":true}},"emails":{{"e":{{"address":"{id}@example.com"}}}}}}"#
            ),
            ..ContactRow::default()
        };
        let cal = |id: &str, name: &str| Calendar {
            id: id.into(),
            name: name.into(),
            color: "#5B7FA6".into(),
            ..Calendar::default()
        };
        let book = |id: &str, name: &str| AddressBook {
            id: id.into(),
            name: name.into(),
            ..AddressBook::default()
        };
        t.store()
            .write(|tx| {
                replace_calendars(tx, "acc", &[cal("c1", "Personal")])?;
                replace_calendars(tx, "shared", &[cal("c9", "Team")])?;
                upsert_events(tx, "acc", &[event("e1", "c1"), task])?;
                upsert_events(tx, "shared", &[event("e9", "c9")])?;
                replace_address_books(
                    tx,
                    "acc",
                    &[book("b1", "Contacts"), book("bt", TRUSTED_SENDERS_BOOK)],
                )?;
                upsert_contacts(tx, "acc", &[card("k1", "b1"), card("t1", "bt")])?;
                upsert_contacts(tx, "shared", &[card("k9", "b9")])
            })
            .unwrap();
        t
    }

    fn attach(t: &TestApp) -> Arc<FakeNative> {
        let native = Arc::new(FakeNative::default());
        t.app.attach_native(native.clone(), MobileOs::Android);
        native
    }

    async fn wait_for(native: &FakeNative, kind: &str, count: usize) -> Vec<Value> {
        crate::wait::until(&format!("{count} {kind} request(s)"), || {
            native.requests(kind).len() >= count
        })
        .await;
        native.requests(kind)
    }

    fn keys(list: &Value) -> Vec<String> {
        let mut out: Vec<String> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["key"].as_str().unwrap().to_owned())
            .collect();
        out.sort();
        out
    }

    async fn status(t: &TestApp) -> Value {
        t.app.call("GetSystemSync", vec![]).await.unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unsupported_off_android() {
        let t = seeded();
        assert_eq!(
            status(&t).await,
            json!({"supported": false, "calendars": false, "contacts": false})
        );
        let err = t
            .app
            .call("SetSystemSync", vec![json!("calendars"), json!(true)])
            .await
            .unwrap_err();
        assert_eq!(err.code, CODE_UNSUPPORTED);

        // iOS 的原生壳也不支持。
        let native = Arc::new(FakeNative::default());
        t.app.attach_native(native.clone(), MobileOs::Ios);
        assert_eq!(status(&t).await["supported"], false);
        t.app.system_sync_soon(None);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(native.requests("syncSystemCalendars").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn turning_calendars_on_asks_permission_then_sends_rows() {
        let t = seeded();
        let native = attach(&t);
        let got = t
            .app
            .call("SetSystemSync", vec![json!("calendars"), json!(true)])
            .await
            .unwrap();
        assert_eq!(
            got,
            json!({"supported": true, "calendars": true, "contacts": false})
        );
        assert_eq!(
            native.requests("systemSyncPermission"),
            vec![json!({"kind": "calendars"})]
        );
        let sent = wait_for(&native, "syncSystemCalendars", 1).await;
        let p = sent.last().unwrap();
        assert_eq!(p["enabled"], true);
        assert_eq!(keys(&p["calendars"]), ["acc/c1", "shared/c9"]);
        // 两个账号都有日历: 名字带上账号。
        let names: Vec<&str> = p["calendars"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Personal · acc", "Team · shared"]);
        // 任务不进系统日历。
        assert_eq!(keys(&p["events"]), ["acc/c1/e1", "shared/c9/e9"]);
        // 没开通讯录: 不要它的权限; 通讯录那一路只让原生壳清一次, 之后不再打扰它。
        assert!(
            !native
                .requests("systemSyncPermission")
                .contains(&json!({"kind": "contacts"}))
        );
        assert!(
            native
                .requests("syncSystemContacts")
                .iter()
                .all(|p| p == &json!({"enabled": false}))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn contacts_skip_trusted_senders_and_follow_changes() {
        let t = seeded();
        let native = attach(&t);
        t.app
            .call("SetSystemSync", vec![json!("contacts"), json!(true)])
            .await
            .unwrap();
        let sent = wait_for(&native, "syncSystemContacts", 1).await;
        let p = sent
            .iter()
            .rev()
            .find(|p| p["enabled"] == true)
            .expect("an enabled payload");
        assert_eq!(keys(&p["contacts"]), ["acc/k1", "shared/k9"]);

        // 通讯录落库后再对一遍; 日历的落库不触发通讯录。
        let before = native.requests("syncSystemContacts").len();
        t.app.pim_stored("acc", "CalendarEvent");
        t.app.pim_stored("acc", "ContactCard");
        wait_for(&native, "syncSystemContacts", before + 1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(native.requests("syncSystemContacts").len(), before + 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refused_permission_leaves_the_switch_off() {
        let t = seeded();
        let native = attach(&t);
        native.deny(
            "systemSyncPermission",
            AppError::new(2274, "calendar permission denied"),
        );
        let err = t
            .app
            .call("SetSystemSync", vec![json!("calendars"), json!(true)])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2274);
        assert_eq!(status(&t).await["calendars"], false);
        assert!(
            native
                .requests("syncSystemCalendars")
                .iter()
                .all(|p| p["enabled"] == false)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn revoked_permission_turns_the_switch_off() {
        let t = seeded();
        let native = attach(&t);
        t.app
            .call("SetSystemSync", vec![json!("calendars"), json!(true)])
            .await
            .unwrap();
        crate::wait::until("first enabled sync", || {
            native
                .requests("syncSystemCalendars")
                .iter()
                .any(|p| p["enabled"] == true)
        })
        .await;
        native.deny(
            "syncSystemCalendars",
            AppError::new(2274, "calendar permission denied"),
        );
        t.app.pim_stored("acc", "CalendarEvent");
        crate::wait::until("switch turned off", || {
            t.store()
                .bool_setting("systemSyncCalendars", false)
                .is_ok_and(|on| !on)
        })
        .await;
        crate::wait::until("settings page told", || {
            t.events
                .names()
                .iter()
                .any(|n| n == EVENT_SYSTEM_SYNC_CHANGED)
        })
        .await;
        // 别的失败 (写系统日历出错) 不动开关。
        native.allow();
        t.app
            .call("SetSystemSync", vec![json!("calendars"), json!(true)])
            .await
            .unwrap();
        native.deny(
            "syncSystemCalendars",
            AppError::new(2278, "system calendar write failed"),
        );
        let before = native.requests("syncSystemCalendars").len();
        t.app.pim_stored("acc", "Calendar");
        wait_for(&native, "syncSystemCalendars", before + 1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(status(&t).await["calendars"], true);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn turning_off_clears_once_and_signed_out_accounts_leave() {
        let t = seeded();
        let native = attach(&t);
        t.app
            .call("SetSystemSync", vec![json!("calendars"), json!(true)])
            .await
            .unwrap();
        crate::wait::until("enabled sync", || {
            native
                .requests("syncSystemCalendars")
                .iter()
                .any(|p| p["enabled"] == true)
        })
        .await;

        // 退出登录: 缓存还在, 系统里不该留。
        t.app.write_state().primary.signed_out = true;
        t.app.system_sync_soon(None);
        crate::wait::until("rows withdrawn", || {
            native
                .requests("syncSystemCalendars")
                .last()
                .is_some_and(|p| {
                    p["enabled"] == true
                        && p["calendars"].as_array().is_some_and(Vec::is_empty)
                        && p["events"].as_array().is_some_and(Vec::is_empty)
                })
        })
        .await;

        t.app
            .call("SetSystemSync", vec![json!("calendars"), json!(false)])
            .await
            .unwrap();
        crate::wait::until("cleared", || {
            native.requests("syncSystemCalendars").last() == Some(&json!({"enabled": false}))
        })
        .await;
        // 关掉并清过之后, 落库不再打扰原生壳。
        tokio::time::sleep(Duration::from_millis(50)).await;
        let n = native.requests("syncSystemCalendars").len();
        t.app.pim_stored("acc", "CalendarEvent");
        tokio::time::sleep(DEBOUNCE + Duration::from_millis(300)).await;
        assert_eq!(native.requests("syncSystemCalendars").len(), n);
    }
}
