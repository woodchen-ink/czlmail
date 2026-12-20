//! 领域之间的接线: 会话生命周期上要做的事 (Go `connect` / `OnChanged` / `OnPIMChanged` / `signOutOf` 等处
//! 直接调用的笔记、推送、提醒、网盘同步、正文预取), 设置与界面语言变化后的反应, 附加登录同步用的会话能力,
//! 受信发件人写进服务端通讯录, 以及日程提醒循环的启动。
//!
//! 这些调用点在 Go 里散在各处; 这里集中写一遍, 调用方只调一个方法。全部在锁外调用;
//! 要联网的放到后台任务里, 不挡调用方。

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    time::Duration,
};

use async_trait::async_trait;
use serde_json::{Map, json};

use super::{
    App,
    calendar_support::{new_uuid, object},
    reminder_loop::{ReminderNotifier, Reminders},
    session_guard::probe_session,
    signin_connect::LiveSession,
    signin_sync::SignInConnector,
};
use crate::{
    AppResult, accountid, auth,
    config::Config,
    jmap,
    notify::Notification,
    store::{TRUSTED_SENDERS_BOOK, normalize_address},
    syncer::Syncer,
};

/// 后台预取正文: 只取最近两周内、每个账号最新的这么多封。
const PREFETCH_WINDOW: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const PREFETCH_LIMIT: usize = 200;
const PREFETCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// 接线用到的进程内状态。
#[derive(Default)]
pub(crate) struct Wiring {
    /// 日程提醒循环 (启动后不换)。没启动时 (测试) 重新登记什么也不做。
    reminders: OnceLock<Arc<Reminders>>,
    /// 正在后台预取正文的账号: 同一账号同时只跑一个。
    prefetching: Mutex<HashSet<String>>,
}

/// 提醒经 App 的系统通知出口弹出 (点击由 `event:` / `task:` 回到界面)。
struct AppNotifier(Weak<App>);

impl ReminderNotifier for AppNotifier {
    fn notify(&self, n: Notification) {
        if let Some(app) = self.0.upgrade() {
            app.send_notification(&n);
        }
    }
}

/// 附加登录跨设备同步要用的会话能力 (Go 里直接调 `removeSignIn` / `probeSession` / `RetrySignIn` / `restoreWithRetry`)。
struct SessionConnector(Weak<App>);

impl SessionConnector {
    fn app(&self) -> AppResult<Arc<App>> {
        self.0.upgrade().ok_or_else(super::state::not_signed_in)
    }
}

#[async_trait]
impl SignInConnector for SessionConnector {
    async fn remove_sign_in(&self, id: &str) -> AppResult<()> {
        self.app()?.remove_sign_in(id).await
    }

    async fn verify_password(&self, cfg: &Config, password: &str) -> AppResult<bool> {
        let credentials = auth::Credentials::Basic {
            username: cfg.username.clone(),
            password: password.to_owned(),
        };
        match probe_session(cfg, &credentials).await {
            Ok(()) => Ok(true),
            Err(err) if err.is_credential() => Ok(false),
            Err(err) => Err(err.error().clone()),
        }
    }

    async fn retry_sign_in(&self, id: &str) -> AppResult<()> {
        self.app()?.retry_sign_in(id).await
    }

    async fn restore_sign_in(&self, id: &str) {
        let Ok(app) = self.app() else {
            return;
        };
        let cfg = {
            let st = app.read_state();
            match st.sign_in(id) {
                Some(si) if !si.signed_out && si.cfg.configured() => {
                    si.restoring
                        .store(true, std::sync::atomic::Ordering::Release);
                    si.cfg.clone()
                }
                _ => return,
            }
        };
        Arc::clone(&app)
            .restore_with_retry(id.to_owned(), cfg)
            .await;
    }
}

impl App {
    /// 建好 App 后挂上各领域之间的接线 (附加登录同步用的会话能力)。
    pub(super) fn install_wiring(self: &Arc<Self>) {
        self.hooks
            .drive
            .set_connector(Arc::new(SessionConnector(Arc::downgrade(self))));
    }

    /// 启动日程提醒循环, 跟随应用运行 (Go `startup` 里的 `go a.runReminders`)。只启动一次。
    /// 提醒只读本机缓存, 哪个登录离线都照样提醒。要在 tokio 运行时里调用。
    pub fn start_reminder_loop(self: &Arc<Self>) {
        self.start_reminder_loop_with(None);
    }

    /// 同上; `host` 非空时 (移动端) 另把未来的提醒整表交给原生壳登记成系统定时通知。
    pub(super) fn start_reminder_loop_with(
        self: &Arc<Self>,
        host: Option<Arc<dyn super::reminder_loop::ReminderHost>>,
    ) {
        if self.wiring.reminders.get().is_some() {
            return;
        }
        let notifier = Arc::new(AppNotifier(Arc::downgrade(self)));
        let r = self.start_reminders(notifier, host);
        if self.wiring.reminders.set(r).is_err() {
            tracing::debug!("reminder loop already running");
        }
    }

    /// 稍后重新登记提醒 (Go 的 `planRemindersSoon`): 只有交给原生壳登记的平台才真的做事。
    pub(crate) fn plan_reminders_soon(&self, force: bool) {
        if let Some(r) = self.wiring.reminders.get() {
            r.plan_soon(force);
        }
    }

    /// 一个登录连上了、同步循环即将开始 (Go `connect` 里同步循环之前的那几步)。
    /// 跟着会话的任务登记在 `live` 上, 会话停掉时一并中止。
    pub(super) fn session_connected(
        self: &Arc<Self>,
        sign_in: &str,
        syncer: &Arc<Syncer>,
        live: &LiveSession,
    ) {
        // 笔记只跟主登录走: 笔记在主登录的个人网盘里。
        if sign_in == accountid::PRIMARY
            && let Some(handle) = self.start_notes(Arc::clone(syncer))
        {
            live.track(handle);
        }
        // 先恢复「推送已生效」的标记, 第一轮同步据此不重复弹推送已经通知过的新信。
        self.prime_push(sign_in);
        if self.push_enabled() {
            let s: Arc<dyn super::push_relay::PushSession> = Arc::clone(syncer) as _;
            live.spawn(Arc::clone(self).push_loop(sign_in.to_owned(), s));
        }
        // 这个登录的日历现在能提醒了 (重新登录、新加的登录)。
        self.plan_reminders_soon(false);
        self.system_sync_soon(None);
    }

    /// 某账号的邮件落库了: 后台预取最近邮件的正文 (Go `OnChanged` 里的 `prefetchRecent`)。
    pub(super) fn mail_stored(self: &Arc<Self>, account_id: &str) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        {
            let mut running = self
                .wiring
                .prefetching
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !running.insert(account_id.to_owned()) {
                return;
            }
        }
        let (app, account) = (Arc::clone(self), account_id.to_owned());
        rt.spawn(async move {
            app.prefetch_recent(&account).await;
            app.wiring
                .prefetching
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&account);
        });
    }

    /// 把某账号最近两周内、最新 200 封还没有正文的邮件拉下来, 让大多数邮件点开即显示。
    async fn prefetch_recent(self: &Arc<Self>, account: &str) {
        let since = jiff::Timestamp::now().as_second()
            - i64::try_from(PREFETCH_WINDOW.as_secs()).unwrap_or(i64::MAX);
        let acc = account.to_owned();
        let ids = match self
            .blocking(move |a| {
                Ok(a.store()?
                    .emails_without_body(&acc, since, PREFETCH_LIMIT)?)
            })
            .await
        {
            Ok(ids) if !ids.is_empty() => ids,
            _ => return,
        };
        let Ok(s) = self.mail_syncer(account).await else {
            return;
        };
        match tokio::time::timeout(PREFETCH_TIMEOUT, s.fetch_bodies(account, &ids)).await {
            Ok(Err(err)) => tracing::warn!(account, %err, "prefetch bodies"),
            Err(_) => tracing::warn!(account, "prefetch bodies timed out"),
            Ok(Ok(_)) => {}
        }
    }

    /// 某账号的日历 / 通讯录 / 文件落库了, `type_name` 为空表示全部类型 (Go 的 `OnPIMChanged`)。
    pub(super) fn pim_stored(&self, account_id: &str, type_name: &str) {
        let drive = type_name.is_empty() || type_name == "FileNode";
        if drive {
            self.wake_notes(true);
        }
        if type_name.is_empty() || type_name == "Calendar" || type_name == "CalendarEvent" {
            self.plan_reminders_soon(false);
        }
        // 开了同步到系统日历 / 通讯录时 (Android) 跟着更新。
        if let Some(kind) = super::system_sync::Kind::of_type(type_name) {
            self.system_sync_soon(Some(kind));
        } else if type_name.is_empty() {
            self.system_sync_soon(None);
        }
        // 模板与 AI/MCP 设置存在个人网盘里; 网盘有变化 (含首次同步) 时合并一次。
        if drive {
            self.on_drive_changed(account_id);
        }
    }

    /// 应用设置保存了 (Go `SaveSettings` 末尾): 推送订阅重新对齐、提醒重新登记。未读角标由调用方重算。
    pub(super) fn settings_saved(&self) {
        self.push_settings_changed();
        self.plan_reminders_soon(false);
        if let Some(host) = self.hooks.host() {
            host.settings_saved();
        }
    }

    /// 界面告知了语言 (Go `SetUILocale` 的后半)。`changed` 为真时语言变了: 改托盘文字并按新语言重画角标、
    /// 按新文案重新登记提醒、重新登记系统里的处理程序名称。原生壳每次都要知道 (刚装好时还没存过)。
    pub(super) fn ui_locale_told(&self, locale: &str, changed: bool) {
        if changed {
            self.set_tray_menu_text();
            // 还没统计过就不画: 首次统计会用新语言画。
            if let Some(n) = self.unread.counted() {
                self.draw_tray_unread(n);
            }
            self.plan_reminders_soon(false);
            if let Some(app) = self.arc() {
                app.refresh_handlers();
            }
        }
        // iOS 的通知扩展要用界面语言的推送文案 (Go `reportUILocale`)。
        self.report_ui_locale(locale);
        if let Some(host) = self.hooks.host() {
            host.ui_locale(locale, changed);
        }
    }

    /// 信任或撤销了一个发件人: 在后台写进主登录个人账号的「Trusted Senders」通讯录 (Go 的 `go syncTrustToServer`)。
    /// 本机名单已经生效; 这里失败只记日志。
    pub(super) fn sync_trust_soon(&self, address: &str, trusted: bool) {
        let (Ok(rt), Some(app)) = (tokio::runtime::Handle::try_current(), self.arc()) else {
            tracing::debug!("trusted senders book not updated: no runtime");
            return;
        };
        let address = address.to_owned();
        rt.spawn(async move { app.sync_trust_to_server(&address, trusted).await });
    }

    async fn sync_trust_to_server(self: &Arc<Self>, address: &str, trusted: bool) {
        let addr = normalize_address(address);
        let lookup = addr.clone();
        let Ok((entries, personal)) = self
            .blocking(move |a| {
                let store = a.store()?;
                Ok((
                    store.trusted_book_entries(&lookup)?,
                    a.personal_account_id(&store),
                ))
            })
            .await
        else {
            return;
        };
        if !trusted {
            let mut by_account: Vec<(String, Vec<String>)> = Vec::new();
            for e in entries {
                match by_account.iter_mut().find(|(acc, _)| *acc == e.account_id) {
                    Some((_, ids)) => ids.push(e.card_id),
                    None => by_account.push((e.account_id, vec![e.card_id])),
                }
            }
            for (acc, ids) in by_account {
                let Ok(s) = self.mail_syncer(&acc).await else {
                    continue;
                };
                if let Err(err) = s
                    .set_pim(
                        &acc,
                        "ContactCard",
                        &Map::new(),
                        &Default::default(),
                        &ids,
                        &Map::new(),
                    )
                    .await
                {
                    tracing::warn!(%err, "untrust on server");
                }
            }
            return;
        }
        if !entries.is_empty() || personal.is_empty() {
            return;
        }
        let Ok(s) = self.mail_syncer(&personal).await else {
            return;
        };
        // 主登录的服务器没有通讯录时信任名单只留在本机 (设置页有说明), 不当错误记日志。
        if s.lacks(&personal, jmap::capability::CONTACTS) {
            return;
        }
        let acc = personal.clone();
        let existing = self
            .blocking(move |a| Ok(a.store()?.address_book_by_name(&acc, TRUSTED_SENDERS_BOOK)))
            .await;
        let book_id = match existing {
            Ok(Ok(book)) => book.id,
            _ => {
                let create =
                    object(json!({"book": {"name": TRUSTED_SENDERS_BOOK, "isSubscribed": false}}));
                match s
                    .set_pim(
                        &personal,
                        "AddressBook",
                        &create,
                        &Default::default(),
                        &[],
                        &Map::new(),
                    )
                    .await
                {
                    Ok(created) => created.get("book").cloned().unwrap_or_default(),
                    Err(err) => {
                        tracing::warn!(%err, "create trusted senders book");
                        return;
                    }
                }
            }
        };
        let card = json!({
            "@type": "Card", "version": "1.0", "uid": format!("urn:uuid:{}", new_uuid()),
            "addressBookIds": {book_id: true},
            "emails": {"email": {"@type": "EmailAddress", "address": addr}},
        });
        if let Err(err) = s
            .set_pim(
                &personal,
                "ContactCard",
                &object(json!({ "card": card })),
                &Default::default(),
                &[],
                &Map::new(),
            )
            .await
        {
            tracing::warn!(%err, "trust on server");
        }
    }
}
