//! 让服务器补齐本地缓存缺的邮件: 筛选文件夹 (Go `smart_folders.go` 的 `RefreshSmartFolder`)、
//! 待办里的旗标邮件 (`api_todo.go` 的 `RefreshTodoEmails`)、与联系人的往来邮件
//! (`api_contacts.go` 的 `EmailsWith` / `RecentEmailsWith`)。
//!
//! 本地只缓存最近一批邮件与翻过的页, 很早以前打了旗标、标签或与某人的往来只靠本地列不出来。
//! 各账号并行补查, 某个账号失败只记日志; 界面先显示本地结果, 补完再读一次。

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use serde::Serialize;
use serde_json::Value;
use tokio::task::JoinSet;

use super::{
    App, Args,
    args::reply,
    mail_local::{FILL_PAGE_TIMEOUT, with_codes},
    mailbox_admin::EVENT_MAIL_CHANGED,
    smart_folders::{SmartFolder, smart_folder_query},
    unified::page_bounds,
};
use crate::{
    AppError, AppResult,
    store::{Direction, EmailSummary},
    syncer::EmailFilter,
};

/// 向服务器补查时每个账号、每个关键字最多取的邮件数 (同待办里的旗标邮件上限)。
const SERVER_LIMIT: u64 = 500;
const SERVER_TIMEOUT: Duration = Duration::from_secs(10);
/// 筛选文件夹的范围「只在收件箱」(同 `smart_folders` 的取值)。
const SMART_SCOPE_INBOX: &str = "inbox";

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "RefreshSmartFolder",
    "RefreshTodoEmails",
    "EmailsWith",
    "RecentEmailsWith",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "RefreshSmartFolder" => refresh_smart_folder(app, args).await.map(|()| Value::Null),
        "RefreshTodoEmails" => refresh_todo_emails(app).await.map(|()| Value::Null),
        "EmailsWith" => emails_with(app, args).await,
        "RecentEmailsWith" => recent_emails_with(app, args).await,
        _ => return None,
    })
}

/// 向服务器补查用的关键字: 旗标条件只查旗标 (同时有标签时取到的是超集, 本地再筛), 否则每个标签各查一次。
/// 没有旗标也没有标签时不补查: 别的条件 (未读、发件人) 服务器查出来的范围太大。
fn smart_server_keywords(f: &SmartFolder) -> Vec<String> {
    match f.flag.as_str() {
        "flagged" => vec!["$flagged".to_owned()],
        "completed" => vec![super::mail_actions::COMPLETED_KEYWORD.to_owned()],
        _ => f.tags.clone(),
    }
}

/// 让各账号的服务器补齐筛选文件夹里本地缓存缺的邮件; 补进了邮件的账号发 mail:changed。
async fn refresh_smart_folder(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let id: String = args.get(0)?;
    let (f, accounts) = app
        .blocking(move |a| {
            a.store()?;
            let f = a.smart_folder_by_id(&id)?;
            let snap = a.load_smart_mailboxes()?;
            let (boxes, _) = smart_folder_query(&snap, &f, "");
            // 账号 → 只在收件箱里找时的收件箱 (其它范围不限文件夹, 本地再按范围筛)。
            let mut accounts = BTreeMap::new();
            for b in boxes {
                accounts.entry(b.account_id).or_insert_with(|| {
                    if f.scope == SMART_SCOPE_INBOX {
                        b.mailbox_id
                    } else {
                        String::new()
                    }
                });
            }
            Ok((f, accounts))
        })
        .await?;
    let keywords = smart_server_keywords(&f);
    if keywords.is_empty() {
        return Ok(());
    }
    let mut tasks = JoinSet::new();
    for (acc, inbox) in accounts {
        let Ok(s) = app.mail_syncer(&acc).await else {
            continue;
        };
        let (app, keywords, f) = (Arc::clone(app), keywords.clone(), f.clone());
        tasks.spawn(async move {
            let fill = async {
                let mut added = 0;
                for kw in keywords {
                    let filter = EmailFilter {
                        keyword: kw,
                        unread: f.unread,
                        has_attachment: f.attachment,
                        from: f.from.clone(),
                        mailbox_id: inbox.clone(),
                        ..EmailFilter::default()
                    };
                    match s.fill_from_server(&acc, &filter, SERVER_LIMIT).await {
                        Ok(n) => added += n,
                        Err(err) => {
                            tracing::debug!(account = %acc, error = %err, "refresh smart folder");
                            break;
                        }
                    }
                }
                added
            };
            let added = tokio::time::timeout(SERVER_TIMEOUT, fill)
                .await
                .unwrap_or(0);
            if added > 0 {
                app.emit(EVENT_MAIL_CHANGED, vec![Value::String(acc)]);
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    Ok(())
}

/// 让各账号服务端按 $flagged 查一遍, 本机缓存里没有的旗标邮件补进缓存 (只补元数据)。
async fn refresh_todo_emails(app: &Arc<App>) -> AppResult<()> {
    let accounts = app.account_ids().await?;
    let mut tasks = JoinSet::new();
    for acc in accounts {
        let Ok(s) = app.mail_syncer(&acc).await else {
            continue;
        };
        tasks.spawn(async move {
            let filter = EmailFilter {
                flagged: true,
                ..EmailFilter::default()
            };
            match tokio::time::timeout(SERVER_TIMEOUT, s.query_server(&acc, &filter, SERVER_LIMIT))
                .await
            {
                Ok(Err(err)) => {
                    tracing::debug!(account = %acc, error = %err, "query flagged emails")
                }
                Err(_) => tracing::debug!(account = %acc, "query flagged emails timed out"),
                Ok(Ok(_)) => {}
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    Ok(())
}

/// 与某人往来邮件的一页。`total` 是全部账号合计的封数:
/// 各账号服务端都答复时取服务端总数, 否则 (离线、超时) 取本地缓存里的。
#[derive(Debug, Clone, Serialize)]
struct CorrespondencePage {
    emails: Vec<EmailSummary>,
    total: i64,
}

/// 分页列出与这些地址 (联系人的全部邮箱) 往来的邮件, 跨全部账号按收件时间倒序。
/// direction: "" 全部 / "from" 对方发来的 / "to" 发给对方的。
async fn emails_with(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let addresses: Vec<String> = args.get::<Option<Vec<String>>>(0)?.unwrap_or_default();
    let direction: String = args.get(1)?;
    let (limit, offset) = page_bounds(args.get(2)?, args.get(3)?);
    reply(
        app.emails_with(addresses, &direction, limit, offset)
            .await?,
    )
}

/// 与联系人最近的往来邮件 (MCP 用)。
async fn recent_emails_with(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let address: String = args.get(0)?;
    reply(app.emails_with(vec![address], "", 10, 0).await?.emails)
}

impl App {
    /// 缓存里的全部本机账号 id。
    async fn account_ids(self: &Arc<Self>) -> AppResult<Vec<String>> {
        self.blocking(|a| {
            Ok(a.store()?
                .accounts()?
                .into_iter()
                .map(|c| c.account.id)
                .collect())
        })
        .await
    }

    /// 本地只缓存了最近一批邮件, 与 ListUnified 一样先让每个账号的服务端补齐自己的 [offset, offset+limit):
    /// 界面从第一页依次翻下来时, 各账号的前 offset+limit 封都已在本地, 合并出的这一页不会漏掉中间的邮件。
    async fn emails_with(
        self: &Arc<Self>,
        addresses: Vec<String>,
        direction: &str,
        limit: usize,
        offset: usize,
    ) -> AppResult<CorrespondencePage> {
        self.store()?;
        if !matches!(direction, "" | "from" | "to") {
            return Err(AppError::new(
                2251,
                format!("unknown direction {direction:?}"),
            ));
        }
        let dir = Direction::parse(direction);
        let mut server_total = None;
        if self.any_signed_in().await {
            let addresses = Arc::new(addresses.clone());
            let mut tasks = JoinSet::new();
            for acc in self.account_ids().await? {
                let Ok(s) = self.mail_syncer(&acc).await else {
                    tasks.spawn(async { None });
                    continue;
                };
                let addresses = Arc::clone(&addresses);
                tasks.spawn(async move {
                    let fill = s.fill_correspondence_page(
                        &acc,
                        &addresses,
                        dir,
                        offset as u64,
                        limit as u64,
                    );
                    match tokio::time::timeout(FILL_PAGE_TIMEOUT, fill).await {
                        Ok(Ok(n)) => Some(n),
                        Ok(Err(err)) => {
                            tracing::warn!(account = %acc, error = %err, "fill correspondence page");
                            None
                        }
                        Err(_) => {
                            tracing::warn!(account = %acc, "fill correspondence page timed out");
                            None
                        }
                    }
                });
            }
            let mut total = Some(0u64);
            while let Some(r) = tasks.join_next().await {
                total = match (total, r.ok().flatten()) {
                    (Some(t), Some(n)) => Some(t + n),
                    _ => None,
                };
            }
            server_total = total;
        }
        let (list, local_total) = self
            .blocking(move |a| Ok(a.store()?.emails_with(&addresses, dir, limit, offset)?))
            .await?;
        Ok(CorrespondencePage {
            emails: with_codes(list),
            total: server_total
                .map(|n| i64::try_from(n).unwrap_or(i64::MAX))
                .unwrap_or(local_total),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{app::mail_testing::MailServer, jmaptest};

    #[test]
    fn smart_server_keywords_cases() {
        let f = |flag: &str, tags: &[&str]| SmartFolder {
            flag: flag.into(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            ..SmartFolder::default()
        };
        assert_eq!(smart_server_keywords(&f("flagged", &["a"])), ["$flagged"]);
        assert_eq!(smart_server_keywords(&f("completed", &[])), ["$completed"]);
        assert_eq!(smart_server_keywords(&f("", &["a", "b"])), ["a", "b"]);
        assert!(smart_server_keywords(&f("", &[])).is_empty());
    }

    /// 旧的旗标邮件不在引导窗口里, 待办与筛选文件夹向服务器补查后进缓存。
    #[tokio::test]
    async fn refresh_flagged_beyond_the_cache() {
        let m = MailServer::start().await;
        let old = m.acc.add_email(jmaptest::Email {
            subject: "old flagged".into(),
            mailbox: "archive".into(),
            flagged: true,
            ..Default::default()
        });
        let tagged = m.acc.add_email(jmaptest::Email {
            subject: "tagged".into(),
            mailbox: "archive".into(),
            ..Default::default()
        });
        m.acc.set_keyword(&tagged, "projekt", true);
        m.syncer.sync_mail("a").await.unwrap();
        // 模拟它们落在引导窗口之外: 从缓存里删掉。
        m.t.store()
            .write(|tx| crate::store::delete_emails(tx, "a", &[old.clone(), tagged.clone()]))
            .unwrap();
        let app = &m.t.app;
        assert_eq!(app.call("ListTodoEmails", vec![]).await.unwrap(), json!([]));
        assert_eq!(app.call("RefreshTodoEmails", vec![]).await, Ok(json!(null)));
        let todo = app.call("ListTodoEmails", vec![]).await.unwrap();
        assert_eq!(todo[0]["id"], json!(old));

        let saved = app
            .call(
                "SaveSmartFolder",
                vec![json!({"name": "Projekt", "tags": ["projekt"], "scope": "all"})],
            )
            .await
            .unwrap();
        m.t.events.clear();
        app.call("RefreshSmartFolder", vec![saved["id"].clone()])
            .await
            .unwrap();
        assert!(m.t.store().email("a", &tagged).is_ok());
        assert_eq!(m.t.events.names(), ["mail:changed"]);
        let err = app
            .call("RefreshSmartFolder", vec![json!("nope")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2253);
    }

    #[tokio::test]
    async fn emails_with_fills_from_every_account() {
        let m = MailServer::start().await;
        for i in 0..3 {
            m.acc.add_email(jmaptest::Email {
                subject: format!("from bob {i}"),
                from: "bob@example.test".into(),
                mailbox: "archive".into(),
                ..Default::default()
            });
        }
        let app = &m.t.app;
        let page = app
            .call(
                "EmailsWith",
                vec![
                    json!(["Bob@example.test"]),
                    json!("from"),
                    json!(2),
                    json!(0),
                ],
            )
            .await
            .unwrap();
        assert_eq!(page["total"], json!(3));
        assert_eq!(page["emails"].as_array().unwrap().len(), 2);
        let recent = app
            .call("RecentEmailsWith", vec![json!("bob@example.test")])
            .await
            .unwrap();
        assert_eq!(recent.as_array().unwrap().len(), 3, "{recent}");
        let err = app
            .call(
                "EmailsWith",
                vec![json!([]), json!("cc"), json!(10), json!(0)],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2251);

        // 离线时总数取本地 (前面补进来的三封)。
        m.t.app.detach_session("");
        let page = app
            .call(
                "EmailsWith",
                vec![json!(["bob@example.test"]), json!(""), json!(10), json!(0)],
            )
            .await
            .unwrap();
        assert_eq!(page["total"], json!(3));
    }
}
