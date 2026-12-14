//! 同步器回调 → 界面事件与新邮件通知 (Go `events.go`、`notifications.go`、`api_sync_status.go`、`connect` 里挂的回调)。

use std::sync::{Arc, Weak};

use serde::Serialize;
use serde_json::{Value, json};

use super::App;
use crate::{
    notify::Notification,
    store::{self, Address, Email, KIND_INBOX},
    syncer::{AccountDiff, RoundStatus, SyncEvents, Syncer},
    upstream,
};

/// 某账号的邮件有变动, 负载为本机账号 id。前端据此重新拉取当前列表, 而不是全量刷新界面。
pub(super) const EVENT_MAIL_CHANGED: &str = "mail:changed";
/// 连上后那一轮全账号同步的进度变了, 负载为 [`MailSyncStatus`]。
const EVENT_SYNC_STATUS: &str = "mail:sync-status";
/// 到达新邮件, 负载为摘要列表。
const EVENT_NEW_MAIL: &str = "mail:new";
/// 日历 / 通讯录 / 文件有变动, 负载为 `{accountId, type}`, type 为空表示该账号全部类型都可能变了。
const EVENT_PIM_CHANGED: &str = "pim:changed";
/// 会话里的账号增减或改名, 无负载; 界面据此重读账号列表。
pub(super) const EVENT_ACCOUNTS_CHANGED: &str = "session:accounts-changed";

/// 单次同步弹出的通知条数上限: 首次同步或长时间离线后重连会一次涌入成百上千封,
/// 逐条弹会淹没操作中心, 超出的合并成一条汇总。
const NOTIFY_MAX: usize = 5;

/// 一个会话的同步器回调。只持有 App 的弱引用: 同步器活得比 App 久时 (退出途中) 回调什么都不做。
pub(super) struct SessionEvents {
    app: Weak<App>,
    sign_in: String,
}

impl SessionEvents {
    pub(super) fn new(app: &Arc<App>, sign_in: &str) -> Self {
        Self {
            app: Arc::downgrade(app),
            sign_in: sign_in.to_owned(),
        }
    }

    /// 这个登录当前的同步器 (回调里要合并进度、写账号表)。
    fn syncer(app: &App, sign_in: &str) -> Option<Arc<Syncer>> {
        app.read_state()
            .sign_in(sign_in)
            .and_then(|si| si.session.as_ref())
            .and_then(|s| s.syncer())
    }
}

impl SyncEvents for SessionEvents {
    fn new_mail(&self, account_id: &str, emails: &[Email]) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        // 不止收件箱: 归档、文件夹里的新邮件一样会出现在列表里。
        app.warm_avatars(emails);
        // 判断「是不是自己发的」要取自己的地址 (可能要打网络), 放到后台, 不挡同步。
        let (account_id, emails) = (account_id.to_owned(), emails.to_vec());
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn(async move { app.on_new_mail(&account_id, &emails).await });
            }
            Err(_) => tracing::debug!("new mail outside a runtime, not notified"),
        }
    }

    fn changed(&self, account_id: &str) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        app.emit(EVENT_MAIL_CHANGED, vec![Value::from(account_id)]);
        app.refresh_unread_soon();
        if let Some(hooks) = app.sessions.hooks() {
            hooks.mail_changed(account_id);
        }
    }

    fn pim_changed(&self, account_id: &str, type_name: &str) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        app.emit(
            EVENT_PIM_CHANGED,
            vec![json!({"accountId": account_id, "type": type_name})],
        );
        if let Some(hooks) = app.sessions.hooks() {
            hooks.pim_changed(account_id, type_name);
        }
    }

    fn round(&self, status: &RoundStatus) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        let cur = Self::syncer(&app, &self.sign_in);
        let merged = app.mail_sync_status_with(cur.as_ref(), status);
        app.emit(EVENT_SYNC_STATUS, vec![json!(merged)]);
    }

    fn accounts_changed(&self, _diff: &AccountDiff) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        // 退出登录后迟到的回调不再写库。
        let Some(syncer) = Self::syncer(&app, &self.sign_in).filter(|s| !s.stopped()) else {
            return;
        };
        if let Err(err) = app.persist_accounts(&self.sign_in, &syncer.session()) {
            tracing::error!(error = %err, "persist accounts");
        }
        app.forget_own_addresses();
        app.emit(EVENT_ACCOUNTS_CHANGED, Vec::new());
        app.refresh_unread_soon();
        // 推送订阅按账号列出要推的收件箱, 账号变了要重新对齐。
        if let Some(hooks) = app.sessions.hooks() {
            hooks.accounts_changed(&self.sign_in);
        }
    }
}

/// 界面用来区分「还没同步完」与「真的没有邮件」的状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(super) struct MailSyncStatus {
    #[serde(flatten)]
    round: RoundStatus,
    /// 还没完成首次邮件同步的账号 (本机没有它的邮件 state), 这些账号的列表为空不代表没有邮件。
    /// 网关上游邮箱不可用的账号不算: 它要等上游恢复才会同步, 界面按账号的上游状态显示原因。
    pending: Vec<String>,
}

/// `mail:new` 的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NewMailNotice {
    account_id: String,
    id: String,
    subject: String,
    from: String,
    preview: String,
}

impl App {
    /// 合并各登录的同步进度。`cur` 非空时它的进度取 `round` (回调里刚发生的那一轮), 其余取各自的当前值。
    pub(super) fn mail_sync_status_with(
        &self,
        cur: Option<&Arc<Syncer>>,
        round: &RoundStatus,
    ) -> MailSyncStatus {
        let mut out = MailSyncStatus::default();
        let syncers: Vec<Arc<Syncer>> = self
            .read_state()
            .sign_ins()
            .filter_map(|si| si.session.as_ref().and_then(|s| s.syncer()))
            .collect();
        let Ok(store) = self.store() else {
            return out;
        };
        for s in syncers {
            let r = match cur {
                Some(c) if Arc::ptr_eq(c, &s) => round.clone(),
                _ => s.round(),
            };
            out.round.running |= r.running;
            out.round.done += r.done;
            out.round.total += r.total;
            if out.round.error.is_empty() {
                out.round.error = r.error;
            }
            for id in s.accounts() {
                if !upstream::is_ok(s.upstream(&id).as_ref()) {
                    continue;
                }
                // 读不出来时不算进去: 宁可显示空列表, 也不把界面卡在「正在同步」上。
                if store
                    .state(&id, store::DataType::Email)
                    .is_ok_and(|st| st.is_empty())
                {
                    out.pending.push(id);
                }
            }
        }
        out
    }

    /// `GetMailSyncStatus`: 全部登录当前的同步进度, 未登录时为空状态。
    pub(super) fn mail_sync_status(&self) -> MailSyncStatus {
        self.mail_sync_status_with(None, &RoundStatus::default())
    }

    fn warm_avatars(&self, emails: &[Email]) {
        let Some(avatars) = self.sessions.avatars() else {
            return;
        };
        let addrs: Vec<String> = emails
            .iter()
            .flat_map(|e| e.from.iter().map(|f| f.email.clone()))
            .collect();
        avatars.warm(&addrs);
    }

    /// 新邮件落库后: 只处理收件箱里真正新增、不是自己发的邮件, 发 `mail:new` 并按设置弹系统通知。
    async fn on_new_mail(self: &Arc<Self>, account_id: &str, emails: &[Email]) {
        // 只通知收件箱: 已发送、草稿、被过滤规则移走的邮件都不是"来信"。
        let inbox = self
            .store()
            .ok()
            .and_then(|s| s.mailboxes(account_id).ok())
            .and_then(|boxes| boxes.into_iter().find(|b| b.kind == KIND_INBOX))
            .map(|b| b.id);
        let Some(inbox) = inbox else {
            return;
        };
        let own = self.own_addresses().await;
        let notices: Vec<NewMailNotice> = emails
            .iter()
            .filter(|e| {
                // 自己发出去的信 (任一发件身份, 含别名) 不通知, 包括发给自己的。
                e.mailbox_ids.contains(&inbox)
                    && !e.keywords.iter().any(|k| k == "$draft")
                    && !e.from.iter().any(|a| own.contains(&a.email.to_lowercase()))
            })
            .map(|e| NewMailNotice {
                account_id: account_id.to_owned(),
                id: e.id.clone(),
                subject: e.subject.clone(),
                from: format_sender(&e.from),
                preview: e.preview.clone(),
            })
            .collect();
        if notices.is_empty() {
            return;
        }
        self.emit(EVENT_NEW_MAIL, vec![json!(notices)]);
        // 推送生效后由推送通知 (程序在后台时同步根本不跑), 这里再弹会在前台重复一条。
        let covered = self
            .sessions
            .hooks()
            .is_some_and(|h| h.push_covers(account_id));
        if self.setting_on("notifyMail", true) && !self.mail_muted(account_id) && !covered {
            self.notify_new_mail(&notices);
        }
    }

    fn notify_new_mail(&self, notices: &[NewMailNotice]) {
        if notices.len() > NOTIFY_MAX {
            self.send_notification(&Notification {
                title: self.t("新邮件", &[]),
                body: self.t("收到 {0} 封新邮件", &[&notices.len().to_string()]),
                action_id: String::new(),
            });
            return;
        }
        let no_subject = self.t("(无主题)", &[]);
        for n in notices {
            self.send_notification(&Notification {
                title: n.from.clone(),
                body: notification_body(n, &no_subject),
                action_id: format!("{}/{}", n.account_id, n.id),
            });
        }
    }

    /// `SyncNow`: 立即同步一个账号, 供界面上的手动刷新使用。
    pub(super) async fn sync_now(&self, account_id: &str) -> crate::AppResult<()> {
        let syncer = self.route(account_id).await?.syncer()?;
        // 手动同步时顺带重读会话: 刚被共享的邮箱不必等推送或定时检查。
        syncer.request_session_refresh();
        syncer.sync_account(account_id).await?;
        Ok(())
    }
}

/// 优先显示姓名, 没有姓名时退回地址。
fn format_sender(addrs: &[Address]) -> String {
    match addrs.first() {
        Some(a) if !a.name.is_empty() => a.name.clone(),
        Some(a) => a.email.clone(),
        None => String::new(),
    }
}

/// 主题加摘要, 主题为空时用按界面语言写好的「(无主题)」。
fn notification_body(n: &NewMailNotice, no_subject: &str) -> String {
    let subject = match n.subject.trim() {
        "" => no_subject,
        s => s,
    };
    match n.preview.trim() {
        "" => subject.to_owned(),
        p => format!("{subject}\n{p}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_body_and_sender() {
        let n = NewMailNotice {
            account_id: "c".into(),
            id: "m".into(),
            subject: "  ".into(),
            from: String::new(),
            preview: " hi ".into(),
        };
        assert_eq!(notification_body(&n, "(no subject)"), "(no subject)\nhi");
        let n = NewMailNotice {
            subject: "Hello".into(),
            preview: String::new(),
            ..n
        };
        assert_eq!(notification_body(&n, "x"), "Hello");
        assert_eq!(
            format_sender(&[Address {
                name: String::new(),
                email: "a@example.com".into()
            }]),
            "a@example.com"
        );
        assert_eq!(format_sender(&[]), "");
    }
}
