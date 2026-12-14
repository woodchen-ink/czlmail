//! 读本地缓存的邮件方法 (Go `api.go` / `api_mail*.go` / `api_todo.go` / `api_ai.go` 里只读写缓存库的部分)。
//!
//! 所有读取一律走本地缓存, 不直接打服务器: 界面必须在离线时也能翻邮件, 且列表滚动不该受网络抖动影响。
//! 本地缺页或缺邮件时经会话 (`Session`) 补取, 补取失败只记日志, 照样返回本地已有的。

use std::{sync::Arc, time::Duration};

use serde_json::Value;

use super::{App, Args, LocalMethod, args::reply, eml, unified::page_bounds};
use crate::{
    AppResult,
    store::{EmailDetail, EmailSummary, KIND_JUNK, KIND_TRASH, MailboxRef, StoreError},
};

/// 限制翻页时向服务端补取的等待。超时就先显示本地已有的, 列表不能因为网络慢而卡在加载态。
pub(super) const FILL_PAGE_TIMEOUT: Duration = Duration::from_secs(10);
/// 按 id 补取一封邮件的上限。
const ENSURE_EMAIL_TIMEOUT: Duration = Duration::from_secs(20);
/// 待办里列出的旗标邮件上限。
const TODO_EMAIL_LIMIT: usize = 500;
/// 这几类里的旗标邮件不算待办: 已删除、垃圾邮件里的不必再处理。
const TODO_SKIP_KINDS: [&str; 2] = [KIND_JUNK, KIND_TRASH];

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        // 邮箱平表, 建树交给前端。
        "ListMailboxes" => |a, args| reply(a.store()?.mailboxes(&args.get::<String>(0)?)?),
        "ThreadEmails" => |a, args| {
            reply(thread_emails(
                a,
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
            )?)
        },
        "LatestInThread" => |a, args| {
            reply(latest_in_thread(
                a,
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
            )?)
        },
        "ListLabels" => |a, args| reply(a.store()?.labels(&args.get::<String>(0)?)?),
        "EmailPlacements" => |a, args| {
            let ids: Option<Vec<String>> = args.get(1)?;
            reply(
                a.store()?
                    .email_placements(&args.get::<String>(0)?, &ids.unwrap_or_default())?,
            )
        },
        "ListTodoEmails" => |a, _| reply(list_todo_emails(a)?),
        "GetTranslation" => |a, args| {
            reply(a.store()?.translation(
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
                &args.get::<String>(2)?,
            )?)
        },
        "SaveTranslation" => |a, args| {
            a.store()?.save_translation(
                &args.get::<String>(0)?,
                &args.get::<String>(1)?,
                &args.get::<String>(2)?,
                &args.get::<String>(3)?,
            )?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["ListEmails", "GetEmail", "LocateEmail"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "ListEmails" => list_emails(app, args).await,
        "GetEmail" => get_email(app, args).await,
        "LocateEmail" => locate_email(app, args).await,
        _ => return None,
    })
}

/// 给列表行填上验证码 (Go 的缓存层读出时就按主题与摘要认)。
pub(super) fn with_codes(mut list: Vec<EmailSummary>) -> Vec<EmailSummary> {
    for e in &mut list {
        e.fill_code(&crate::otp::extract);
    }
    list
}

fn with_code(mut d: EmailDetail) -> EmailDetail {
    d.fill_code(&crate::otp::extract);
    d
}

/// 按收件时间倒序分页取邮件; 本地缓存不完整时先让服务端补齐这一页。
async fn list_emails(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let account: String = args.get(0)?;
    let mailbox: String = args.get(1)?;
    let (limit, offset) = page_bounds(args.get(2)?, args.get(3)?);
    app.store()?;
    app.fill_mailbox_page(account.clone(), mailbox.clone(), limit, offset)
        .await;
    let list = app
        .blocking(move |a| {
            Ok(a.store()?
                .emails_by_mailbox(&account, &mailbox, limit, offset)?)
        })
        .await?;
    reply(with_codes(list))
}

/// 读单封邮件。`bodyFetched` 为 false 时正文尚未缓存, 前端应接着调用 FetchBody。
/// 本机没有时向服务器取它的元数据再读一次。
async fn get_email(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let account: String = args.get(0)?;
    let id: String = args.get(1)?;
    get_email_json(app, account, id).await
}

/// `GetEmail`: 本机缓存的一封邮件, 本机没有时先向服务器按 id 取元数据 (AI 取邮件也走这里)。
pub(super) async fn get_email_json(
    app: &Arc<App>,
    account: String,
    id: String,
) -> AppResult<Value> {
    if eml::is_eml_id(&id) {
        return app.eml_detail(&id);
    }
    let read = |account: String, id: String| {
        app.blocking(move |a| Ok(a.store()?.email(&account, &id).map(with_code)))
    };
    match read(account.clone(), id.clone()).await? {
        Err(StoreError::NotFound) if app.ensure_email(&account, &id).await => {
            reply(read(account, id).await??)
        }
        other => reply(other?),
    }
}

/// 某封邮件在哪个文件夹的列表里、排第几。`prefer` 是界面当前打开的文件夹, 邮件在其中时就不切走。
async fn locate_email(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let account: String = args.get(0)?;
    let id: String = args.get(1)?;
    let prefer: String = args.get(2)?;
    let locate = |account: String, id: String, prefer: String| {
        app.blocking(move |a| Ok(a.store()?.locate_email(&account, &id, &prefer)))
    };
    match locate(account.clone(), id.clone(), prefer.clone()).await? {
        Err(StoreError::NotFound) if app.ensure_email(&account, &id).await => {
            reply(locate(account, id, prefer).await??)
        }
        other => reply(other?),
    }
}

impl App {
    /// 本地缓存不完整时, 从服务端补齐这一页。失败只记日志: 离线时照样要能翻已缓存的邮件。
    pub(super) async fn fill_mailbox_page(
        self: &Arc<Self>,
        account_id: String,
        mailbox_id: String,
        limit: usize,
        offset: usize,
    ) {
        let (acc, mailbox) = (account_id.clone(), mailbox_id.clone());
        let partial = self
            .blocking(move |a| Ok(a.store()?.mailbox_coverage(&acc, &mailbox)?))
            .await
            .is_ok_and(|(local, total)| local < total);
        if !partial {
            return;
        }
        let Ok(route) = self.route(&account_id).await else {
            return;
        };
        let fill = route
            .session
            .fill_mailbox_page(&account_id, &mailbox_id, offset, limit);
        match tokio::time::timeout(FILL_PAGE_TIMEOUT, fill).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(account = %account_id, mailbox = %mailbox_id, offset, error = %err, "fill mailbox page");
            }
            Err(_) => {
                tracing::warn!(account = %account_id, mailbox = %mailbox_id, offset, "fill mailbox page timed out")
            }
        }
    }

    /// 本机缓存没有某封邮件时向服务器取它的元数据, 返回取到没有。
    /// 按 id 打开邮件的入口 (通知、czlmail:// 链接、通讯录往来) 都先查本地, 查不到再走这里, 不直接报"找不到"。
    pub(super) async fn ensure_email(&self, account_id: &str, email_id: &str) -> bool {
        let Ok(route) = self.route(account_id).await else {
            return false;
        };
        match tokio::time::timeout(
            ENSURE_EMAIL_TIMEOUT,
            route.session.ensure_email(account_id, email_id),
        )
        .await
        {
            Ok(Ok(found)) => found,
            Ok(Err(err)) => {
                tracing::warn!(account = %account_id, error = %err, "fetch email not in cache");
                false
            }
            Err(_) => false,
        }
    }
}

/// 会话里的邮件; 展开区里的邮件可能不在当前列表的文件夹 (如已发送的回复),
/// 右键「移动到」按它真正所在的文件夹排除, 所以带上所在文件夹。
fn thread_emails(
    a: &App,
    account_id: &str,
    email_id: &str,
) -> AppResult<Option<Vec<EmailSummary>>> {
    let store = a.store()?;
    if email_id.is_empty() {
        return Ok(None);
    }
    let mut list = with_codes(store.thread_emails(account_id, email_id, 200)?);
    store.fill_mailbox_ids(account_id, &mut list)?;
    Ok(Some(list))
}

/// 会话里最新一封邮件的 id, 供 czlmail://thread 链接打开; 本地没有时为空。
fn latest_in_thread(a: &App, account_id: &str, thread_id: &str) -> AppResult<String> {
    let store = a.store()?;
    if thread_id.is_empty() {
        return Ok(String::new());
    }
    Ok(store.latest_in_thread(account_id, thread_id)?)
}

/// 全部账号里打了旗标的邮件 (本机缓存, 已删除与垃圾邮件除外), 按收件时间倒序。
/// 移出统一视图的账号 (出站归档这类) 也算: 旗标是用户自己打的。
fn list_todo_emails(a: &App) -> AppResult<Vec<EmailSummary>> {
    let store = a.store()?;
    let mut boxes = Vec::new();
    for acc in store.accounts()? {
        let acc = acc.account.id;
        for b in store.mailboxes(&acc)? {
            if !TODO_SKIP_KINDS.contains(&b.kind.as_str()) {
                boxes.push(MailboxRef {
                    account_id: acc.clone(),
                    mailbox_id: b.id,
                });
            }
        }
    }
    Ok(with_codes(
        store.flagged_in_mailboxes(&boxes, TODO_EMAIL_LIMIT)?,
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::app::{smart_folders::tests::smart_folder_test_app, testing::TestApp};

    #[tokio::test]
    async fn local_mail_reads() {
        let t = smart_folder_test_app();
        let list = t
            .app
            .call(
                "ListEmails",
                vec![json!("c"), json!("in"), json!(500), json!(-3)],
            )
            .await
            .unwrap();
        let ids: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["1", "5"]);

        let d = t
            .app
            .call("GetEmail", vec![json!("c"), json!("1")])
            .await
            .unwrap();
        assert_eq!(d["id"], json!("1"));
        // 本机没有、也没有会话可以补取: 找不到。
        let err = t
            .app
            .call("GetEmail", vec![json!("c"), json!("nope")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 1007);
        let loc = t
            .app
            .call("LocateEmail", vec![json!("c"), json!("5"), json!("")])
            .await
            .unwrap();
        assert_eq!(loc["mailboxId"], json!("in"));

        let todo = t.app.call("ListTodoEmails", vec![]).await.unwrap();
        let keys: Vec<String> = todo
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{}/{}",
                    e["accountId"].as_str().unwrap(),
                    e["id"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(keys, ["c/1", "c/2", "c/3", "s2~g/1"]);

        assert_eq!(
            t.app
                .call("ThreadEmails", vec![json!("c"), json!("")])
                .await
                .unwrap(),
            json!(null)
        );
        assert_eq!(
            t.app
                .call("LatestInThread", vec![json!("c"), json!("")])
                .await
                .unwrap(),
            json!("")
        );
        assert_eq!(
            t.app.call("ListLabels", vec![json!("s2~g")]).await.unwrap(),
            json!(["projekt"])
        );

        t.app
            .call(
                "SaveTranslation",
                vec![json!("c"), json!("1"), json!("en"), json!("[\"hi\"]")],
            )
            .await
            .unwrap();
        assert_eq!(
            t.app
                .call("GetTranslation", vec![json!("c"), json!("1"), json!("en")])
                .await
                .unwrap(),
            json!("[\"hi\"]")
        );
        let boxes = t.app.call("ListMailboxes", vec![json!("c")]).await.unwrap();
        assert_eq!(boxes.as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn reads_before_the_store_opens_report_2001() {
        let t = TestApp::new();
        t.app.write_state().store = None;
        let err = t
            .app
            .call("ListMailboxes", vec![json!("c")])
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "2001 store not ready");
    }
}
