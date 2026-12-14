//! 邮件领域访问服务器的公共部分: 拿同步器、直接发 JMAP 请求、按类别找文件夹、桌面宿主。
//!
//! 对应 Go `signins.go` 的 `syncerFor` / `accountRoute.do`、`mailbox_lookup.go` 与 `signedIn`。

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError, RwLock, atomic::Ordering},
    time::Instant,
};

use super::{App, state::ROUTE_WAIT};
use crate::{
    AppError, AppResult,
    jmap::{Request, Response},
    shell::DesktopHost,
    store::Store,
    syncer::Syncer,
};

/// 没有回收站的账号 (某些共享邮箱) 只能直接销毁, 由界面明确告知用户。
pub(super) fn no_trash_mailbox() -> AppError {
    AppError::new(2030, "account has no trash mailbox")
}

/// 邮件领域在进程内的小状态, 各有自己的锁 (不经 App 的状态锁)。
#[derive(Default)]
pub(crate) struct MailState {
    /// 桌面壳提供的宿主能力 (文件对话框、用系统浏览器打开链接), 壳启动后经 [`App::set_desktop_host`] 挂上。
    /// 移动端与测试里没有, 要用的方法报 2993 (对话框打不开)。
    desktop: RwLock<Option<Arc<dyn DesktopHost>>>,
    /// 正在整夹拉取的「账号/文件夹」, 见 `mailbox_admin`。
    pub(super) pulls: Mutex<HashSet<String>>,
    /// 各登录的同邮局目录, 见 `mail_directory`。
    pub(super) directory: Mutex<HashMap<String, super::mail_directory::DirectoryEntry>>,
}

impl App {
    /// 挂上桌面壳的宿主能力。
    pub(crate) fn set_mail_host(&self, host: Arc<dyn DesktopHost>) {
        *self
            .mail
            .desktop
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(host);
    }

    pub(crate) fn desktop_host(&self) -> Option<Arc<dyn DesktopHost>> {
        self.mail
            .desktop
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 某账号所属会话的同步器 (Go 的 `syncerFor`)。
    pub(super) async fn mail_syncer(&self, account_id: &str) -> AppResult<Arc<Syncer>> {
        self.route(account_id).await?.syncer()
    }

    /// 有没有任何一个登录连着; 会话正在恢复时等它 (最多同 route), Go 的 `signedIn`。
    pub(super) async fn any_signed_in(&self) -> bool {
        let deadline = Instant::now() + ROUTE_WAIT;
        loop {
            let (connected, restoring) = {
                let st = self.read_state();
                st.sign_ins().fold((false, false), |(c, r), si| {
                    (
                        c || si.session.is_some(),
                        r || si.restoring.load(Ordering::Acquire),
                    )
                })
            };
            if connected {
                return true;
            }
            if !restoring || Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
}

/// 按类别找文件夹, 找不到时为空串而非错误 (Go 的 `mailboxByRole`)。
///
/// 用类别 (kind) 而不是名字: 名字是用户可改的, 中文界面下"收件箱"与 Inbox 都指向同一个 role=inbox 的邮箱;
/// 也不只看 role: 没有 role 但名为 "Trash" 的邮箱也应被当作回收站。
pub(super) fn mailbox_of_kind(store: &Store, account_id: &str, kind: &str) -> AppResult<String> {
    Ok(store
        .mailboxes(account_id)?
        .into_iter()
        .find(|b| b.kind == kind)
        .map(|b| b.id)
        .unwrap_or_default())
}

/// 在这个会话上直接发一次请求 (Go 的 `accountRoute.do`): 传输失败报 2133, 方法错误报 2134。
/// 请求里的账号 id 必须是服务器的 (`Syncer::server_id`), 不能是本机账号 id。
pub(super) async fn jmap_do(s: &Syncer, req: &Request) -> AppResult<Response> {
    let resp = s.client().call(req).await.map_err(|err| {
        tracing::warn!(error = %err, "jmap request");
        AppError::new(2133, "jmap request failed")
    })?;
    s.note_session_state(resp.session_state());
    for (name, args, _) in resp.invocations() {
        if name != "error" {
            continue;
        }
        let args: serde_json::Value = serde_json::from_str(args.get()).unwrap_or_default();
        let kind = args
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        tracing::warn!(error = %args, "jmap method failed");
        return Err(AppError::new(2134, format!("method failed: {kind}")));
    }
    Ok(resp)
}

/// 服务端检索的一组条件换成同步器的写法 (Go 的 `syncer.EmailFilter`), 供会话实现 `Session::search_server`
/// 时交给 `Syncer::search_server`。文件夹由调用方另给。
pub(crate) fn server_query_filter(q: &super::state::ServerQuery) -> crate::syncer::EmailFilter {
    crate::syncer::EmailFilter {
        text: q.text.clone(),
        from: q.from.clone(),
        to: q.to.clone(),
        cc: q.cc.clone(),
        subject: q.subject.clone(),
        body: q.body.clone(),
        after: q.after,
        before: q.before,
        unread: q.unread,
        read: q.read,
        flagged: q.flagged,
        has_attachment: q.has_attachment,
        min_size: q.min_size,
        max_size: q.max_size,
        not_keywords: q.not_keywords.clone(),
        not_only_in: q.not_only_in.clone(),
        ..crate::syncer::EmailFilter::default()
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use serde_json::json;

    use crate::{app::mail_testing::MailServer, jmaptest};

    fn subjects(list: &serde_json::Value) -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|e| e["subject"].as_str().unwrap().to_owned())
            .collect()
    }

    /// 在引导窗口之外 (最近 500 封之前) 的旧邮件: 三封在归档里的未读, 后面压着超过窗口的已读邮件。
    async fn old_mail_server() -> MailServer {
        let m = MailServer::start().await;
        let base = Timestamp::now() - SignedDuration::from_hours(48);
        for i in 0..3 {
            m.acc.add_email(jmaptest::Email {
                subject: format!("old unread {i}"),
                mailbox: "archive".into(),
                received_at: Some(base + SignedDuration::from_mins(i)),
                ..Default::default()
            });
        }
        for i in 0..505 {
            m.acc.add_email(jmaptest::Email {
                subject: "read".into(),
                seen: true,
                received_at: Some(base + SignedDuration::from_mins(60 + i)),
                ..Default::default()
            });
        }
        m.acc.add_email(jmaptest::Email {
            subject: "fresh".into(),
            ..Default::default()
        });
        m.sync().await;
        m
    }

    /// Go `TestUnreadFillsBeyondBootstrapWindow`: 「未读」翻页时也从服务端补进旧未读。
    #[tokio::test]
    async fn unread_fills_beyond_bootstrap_window() {
        let m = old_mail_server().await;
        let archive =
            m.t.store()
                .mailbox_coverage("a", "archive")
                .map(|(local, _)| local)
                .unwrap();
        assert_eq!(
            archive, 0,
            "old unread should be outside the bootstrap window"
        );
        let list =
            m.t.app
                .call("ListUnified", vec![json!("unread"), json!(50), json!(0)])
                .await
                .unwrap();
        assert_eq!(
            subjects(&list),
            ["fresh", "old unread 2", "old unread 1", "old unread 0"]
        );
    }

    /// 文件夹翻页: 本地数比服务端少时先让服务端补齐这一页。
    #[tokio::test]
    async fn list_emails_fills_the_page_from_the_server() {
        let m = old_mail_server().await;
        let list =
            m.t.app
                .call(
                    "ListEmails",
                    vec![json!("a"), json!("archive"), json!(2), json!(0)],
                )
                .await
                .unwrap();
        assert_eq!(subjects(&list), ["old unread 2", "old unread 1"]);
    }

    /// 服务端搜索命中而本地没有的邮件补进缓存后合并。
    #[tokio::test]
    async fn scoped_search_on_the_server_finds_old_mail() {
        let m = old_mail_server().await;
        let app = &m.t.app;
        let scope = json!({"kind": "all", "subject": "old unread 1"});
        let local = app
            .call(
                "SearchEmailsScoped",
                vec![scope.clone(), json!(""), json!(10)],
            )
            .await
            .unwrap();
        assert_eq!(local.as_array().map(Vec::len).unwrap_or(0), 0);
        let got = app
            .call(
                "SearchEmailsScopedOnServer",
                vec![scope, json!(""), json!(10)],
            )
            .await
            .unwrap();
        assert_eq!(subjects(&got), ["old unread 1"]);
    }

    #[tokio::test]
    async fn locate_and_get_fetch_missing_mail() {
        let m = MailServer::start().await;
        let id = m.acc.add_email(jmaptest::Email {
            subject: "linked".into(),
            mailbox: "archive".into(),
            ..Default::default()
        });
        m.syncer.sync_mail("a").await.unwrap();
        m.t.store()
            .write(|tx| crate::store::delete_emails(tx, "a", std::slice::from_ref(&id)))
            .unwrap();
        let loc =
            m.t.app
                .call("LocateEmail", vec![json!("a"), json!(id), json!("")])
                .await
                .unwrap();
        assert_eq!(loc["mailboxId"], json!("archive"));
        let d =
            m.t.app
                .call("GetEmail", vec![json!("a"), json!(id)])
                .await
                .unwrap();
        assert_eq!(d["subject"], json!("linked"));
    }
}
