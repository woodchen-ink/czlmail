//! 邮件的写操作 (Go `api_mail.go` / `api_mail_actions.go` 的移动类与关键字操作, `message_tags.go` 的 `SetTaskFlag`,
//! `api_mail_extras.go` 的 `IgnoreReadReceipt`)。
//!
//! 全部转交同步器走服务端 Email/set, 本地不先改: 服务端接受后增量同步把结果带回来, 只有一份真相。
//! 逐条失败 (notUpdated / notDestroyed) 由同步器显式检查后报错; 成功后同步器只同步邮件 (`sync_mail`),
//! 不跑带日历通讯录的全账号同步, 否则每次删除都要多等几个来回。界面是乐观更新, 失败时据报错恢复。

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value;

use super::{
    App, Args,
    args::reply,
    mail_server::{mailbox_of_kind, no_trash_mailbox},
};
use crate::{
    AppError, AppResult,
    store::{EmailPlacement, KIND_ARCHIVE, KIND_INBOX, KIND_JUNK, KIND_TRASH},
};

/// 「已完成」的待办旗标: 没有标准关键字, 与 Outlook 经 IMAP 完成待办的效果一样另打它、去掉 $flagged。
pub(super) const COMPLETED_KEYWORD: &str = "$completed";

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "MarkRead",
    "MarkFlagged",
    "MoveEmails",
    "SetPinned",
    "MarkMailboxRead",
    "EmptyMailbox",
    "TrashEmails",
    "DeleteEmails",
    "ArchiveEmails",
    "MarkJunk",
    "RestoreEmails",
    "SetLabel",
    "SetTaskFlag",
    "IgnoreReadReceipt",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    let done = |r: AppResult<()>| r.map(|()| Value::Null);
    Some(match method {
        "MarkRead" => done(mark_read(app, args).await),
        "MarkFlagged" => done(mark_flagged(app, args).await),
        "MoveEmails" => done(move_emails(app, args).await),
        "SetPinned" => done(set_pinned(app, args).await),
        "MarkMailboxRead" => mark_mailbox_read(app, args).await,
        "EmptyMailbox" => empty_mailbox(app, args).await,
        "TrashEmails" => done(trash_emails(app, args).await),
        "DeleteEmails" => done(delete_emails(app, args).await),
        "ArchiveEmails" => done(archive_emails(app, args).await),
        "MarkJunk" => done(mark_junk(app, args).await),
        "RestoreEmails" => done(restore_emails(app, args).await),
        "SetLabel" => done(set_label(app, args).await),
        "SetTaskFlag" => done(set_task_flag(app, args).await),
        "IgnoreReadReceipt" => done(ignore_read_receipt(app, args).await),
        _ => return None,
    })
}

/// 第 `i` 个参数是邮件 id 列表; 界面传 `null` 时为空 (Go 的 nil 切片)。
pub(super) fn id_list(args: &Args, i: usize) -> AppResult<Vec<String>> {
    Ok(args.get::<Option<Vec<String>>>(i)?.unwrap_or_default())
}

async fn mark_read(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, read): (String, _, bool) = (args.get(0)?, id_list(args, 1)?, args.get(2)?);
    let s = app.mail_syncer(&account).await?;
    Ok(s.mark_read(&account, &ids, read).await?)
}

async fn mark_flagged(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, flagged): (String, _, bool) =
        (args.get(0)?, id_list(args, 1)?, args.get(2)?);
    let s = app.mail_syncer(&account).await?;
    Ok(s.mark_flagged(&account, &ids, flagged).await?)
}

async fn move_emails(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, target): (String, _, String) =
        (args.get(0)?, id_list(args, 1)?, args.get(2)?);
    app.move_to(&account, &ids, &target).await
}

/// 置顶即 $pinned 关键字, 与 Bulwark 共用。
async fn set_pinned(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, pinned): (String, _, bool) = (args.get(0)?, id_list(args, 1)?, args.get(2)?);
    let s = app.mail_syncer(&account).await?;
    Ok(s.set_keyword(&account, &ids, "$pinned", pinned).await?)
}

/// 把整个文件夹标为已读 (含本地未缓存的邮件), 返回处理的封数。
async fn mark_mailbox_read(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, mailbox): (String, String) = (args.get(0)?, args.get(1)?);
    let s = app.mail_syncer(&account).await?;
    reply(s.mark_mailbox_read(&account, &mailbox).await?)
}

/// 彻底删除文件夹里的全部邮件, 不可撤销; 界面负责确认。返回删除的封数。
async fn empty_mailbox(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (account, mailbox): (String, String) = (args.get(0)?, args.get(1)?);
    let s = app.mail_syncer(&account).await?;
    reply(s.empty_mailbox(&account, &mailbox).await?)
}

/// 移入回收站。
///
/// 与 DeleteEmails 分开是刻意的: 界面上的"删除"永远走这里, 只有在回收站里再次删除才调用 DeleteEmails。
/// JMAP 的 destroy 不可撤销, 不该藏在一个用户以为可以后悔的按钮后面。
async fn trash_emails(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids): (String, _) = (args.get(0)?, id_list(args, 1)?);
    let trash = app.mailbox_kind(&account, KIND_TRASH).await?;
    if trash.is_empty() {
        return Err(no_trash_mailbox());
    }
    app.move_to(&account, &ids, &trash).await
}

/// 彻底销毁邮件, 不可撤销。
async fn delete_emails(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids): (String, _) = (args.get(0)?, id_list(args, 1)?);
    app.destroy_emails(&account, &ids).await
}

impl App {
    /// 彻底销毁邮件 (Go 的 `DeleteEmails`; 写信也用它删草稿)。
    pub(super) async fn destroy_emails(&self, account_id: &str, ids: &[String]) -> AppResult<()> {
        let s = self.mail_syncer(account_id).await?;
        Ok(s.delete(account_id, ids).await?)
    }
}

/// 移入归档邮箱。
async fn archive_emails(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids): (String, _) = (args.get(0)?, id_list(args, 1)?);
    let target = app.mailbox_kind(&account, KIND_ARCHIVE).await?;
    if target.is_empty() {
        return Err(AppError::new(2031, "account has no archive mailbox"));
    }
    app.move_to(&account, &ids, &target).await
}

/// 标记为垃圾邮件 (移入垃圾箱), 或从垃圾箱里标记为正常 (移回收件箱)。
/// 同时打 $junk / $notjunk 供服务端反垃圾学习, 与移动在同一个补丁里。
async fn mark_junk(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, junk): (String, _, bool) = (args.get(0)?, id_list(args, 1)?, args.get(2)?);
    let s = app.mail_syncer(&account).await?;
    let kind = if junk { KIND_JUNK } else { KIND_INBOX };
    let target = app.mailbox_kind(&account, kind).await?;
    if target.is_empty() {
        return Err(AppError::new(
            2032,
            format!("account has no {kind} mailbox"),
        ));
    }
    Ok(s.mark_junk(&account, &ids, &target, junk).await?)
}

/// 把邮件放回 EmailPlacements 记下的位置, 撤销一次移动类操作。
async fn restore_emails(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let account: String = args.get(0)?;
    let places: Vec<EmailPlacement> = args
        .get::<Option<Vec<EmailPlacement>>>(1)?
        .unwrap_or_default();
    let s = app.mail_syncer(&account).await?;
    Ok(s.restore(&account, &places).await?)
}

/// 给邮件加上或去掉标签。标签即 JMAP 的自定义关键字。
async fn set_label(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, label, set): (String, _, String, bool) =
        (args.get(0)?, id_list(args, 1)?, args.get(2)?, args.get(3)?);
    let s = app.mail_syncer(&account).await?;
    // 关键字不分大小写, Stalwart 等服务器存成小写: 本机也用小写, 免得同步回来前后显示成两个标签。
    let label = label.trim().to_lowercase();
    validate_label(&label)?;
    Ok(s.set_keyword(&account, &ids, &label, set).await?)
}

/// RFC 8621 对关键字的限制: 可见 ASCII, 且不能含 `( ) [ ] { } % * " \`。
/// 中文标签不能直接作为关键字存 —— 服务器会拒绝整个请求。
pub(super) fn validate_label(label: &str) -> AppResult<()> {
    if label.is_empty() {
        return Err(AppError::new(2033, "label is empty"));
    }
    if label.starts_with('$') {
        // $ 开头的是系统关键字 ($seen / $flagged ...), 不允许当作标签随意改动。
        return Err(AppError::new(2034, "labels cannot start with $"));
    }
    let printable = label.bytes().all(|b| (0x21..=0x7e).contains(&b));
    if !printable || label.contains(['(', ')', '[', ']', '{', '}', '%', '*', '"', '\\']) {
        return Err(AppError::new(
            2035,
            "label must be printable ASCII without ( ) { } [ ] % * \" \\",
        ));
    }
    Ok(())
}

/// 设置待办旗标 (同 Outlook 的后续标志, 不带日期): "flagged" 待办、"completed" 已完成、"none" 清除。
///
/// 待办就是 $flagged: 别的客户端 (Outlook、Apple Mail、Thunderbird 与 Gmail 的星标) 都认它。
/// 「已完成」没有标准关键字, 用 $completed, 同时去掉 $flagged; 两者在同一次 Email/set 里改,
/// 分两次请求中途失败会两个都有或都没有。
async fn set_task_flag(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, ids, state): (String, _, String) =
        (args.get(0)?, id_list(args, 1)?, args.get(2)?);
    let (flagged, completed) = match state.as_str() {
        "flagged" => (true, false),
        "completed" => (false, true),
        "none" => (false, false),
        _ => {
            return Err(AppError::new(
                2167,
                format!("unknown task flag state {state:?}"),
            ));
        }
    };
    let keywords = BTreeMap::from([
        ("$flagged".to_owned(), flagged),
        (COMPLETED_KEYWORD.to_owned(), completed),
    ]);
    let s = app.mail_syncer(&account).await?;
    Ok(s.set_keywords(&account, &ids, &keywords).await?)
}

/// 不发回执, 只打 $mdnsent, 以后不再提示。
async fn ignore_read_receipt(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, id): (String, String) = (args.get(0)?, args.get(1)?);
    app.ignore_read_receipt(&account, &id).await
}

impl App {
    pub(super) async fn move_to(
        &self,
        account: &str,
        ids: &[String],
        target: &str,
    ) -> AppResult<()> {
        let s = self.mail_syncer(account).await?;
        Ok(s.move_emails(account, ids, target).await?)
    }

    /// 账号里某一类的文件夹 (本地缓存), 没有时为空串。
    pub(super) async fn mailbox_kind(
        self: &Arc<Self>,
        account: &str,
        kind: &'static str,
    ) -> AppResult<String> {
        let account = account.to_owned();
        self.blocking(move |a| mailbox_of_kind(&*a.store()?, &account, kind))
            .await
    }

    pub(super) async fn ignore_read_receipt(&self, account: &str, id: &str) -> AppResult<()> {
        let s = self.mail_syncer(account).await?;
        Ok(s.set_keyword(account, &[id.to_owned()], "$mdnsent", true)
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::mail_testing::MailServer;

    #[test]
    fn validate_label_cases() {
        assert!(validate_label("prace").is_ok());
        assert_eq!(validate_label("").unwrap_err().code, 2033);
        assert_eq!(validate_label("$seen").unwrap_err().code, 2034);
        assert_eq!(validate_label("工作").unwrap_err().code, 2035);
        assert_eq!(validate_label("a b").unwrap_err().code, 2035);
        assert_eq!(validate_label("a(b").unwrap_err().code, 2035);
        assert_eq!(validate_label("a\\b").unwrap_err().code, 2035);
    }

    /// Go `TestTaskFlagAndLabelsOnServer`: 标签转小写写进关键字, 待办旗标完成时去 $flagged 加 $completed。
    #[tokio::test]
    async fn task_flag_and_labels_on_server() {
        let m = MailServer::start().await;
        let id = m.acc.add_email(crate::jmaptest::Email {
            subject: "task".into(),
            from: "boss@example.test".into(),
            ..Default::default()
        });
        m.acc.set_keyword(&id, "nonjunk", true);
        m.acc.set_keyword(&id, "$label1", true);
        m.sync().await;
        let app = &m.t.app;
        let keywords = || {
            let mut k = m.acc.email_by_id(&id).unwrap().keywords;
            k.retain(|k| k != "nonjunk" && k != "$label1");
            k
        };
        let summary = || async {
            let list = app
                .call(
                    "ListEmails",
                    vec![json!("a"), json!("inbox"), json!(10), json!(0)],
                )
                .await
                .unwrap();
            list[0].clone()
        };
        let s = summary().await;
        assert_eq!(s["labels"], json!([]));
        assert_eq!(
            (s["isFlagged"].clone(), s["isCompleted"].clone()),
            (json!(false), json!(false))
        );

        let call = |method: &'static str, rest: Vec<Value>| {
            let mut args = vec![json!("a"), json!([id.clone()])];
            args.extend(rest);
            app.call(method, args)
        };
        assert_eq!(
            call("SetLabel", vec![json!("Prace"), json!(true)]).await,
            Ok(Value::Null)
        );
        call("SetLabel", vec![json!("urgent"), json!(true)])
            .await
            .unwrap();
        call("SetTaskFlag", vec![json!("flagged")]).await.unwrap();
        assert_eq!(keywords(), ["$flagged", "prace", "urgent"]);
        let s = summary().await;
        assert_eq!(s["labels"], json!(["prace", "urgent"]));
        assert_eq!(
            (s["isFlagged"].clone(), s["isCompleted"].clone()),
            (json!(true), json!(false))
        );
        let d = app
            .call("GetEmail", vec![json!("a"), json!(id)])
            .await
            .unwrap();
        assert_eq!(d["labels"], json!(["prace", "urgent"]));

        call("SetTaskFlag", vec![json!("completed")]).await.unwrap();
        assert_eq!(keywords(), ["$completed", "prace", "urgent"]);
        let s = summary().await;
        assert_eq!(
            (s["isFlagged"].clone(), s["isCompleted"].clone()),
            (json!(false), json!(true))
        );

        call("SetTaskFlag", vec![json!("none")]).await.unwrap();
        call("SetLabel", vec![json!("urgent"), json!(false)])
            .await
            .unwrap();
        assert_eq!(keywords(), ["prace"]);
        assert_eq!(
            call("SetTaskFlag", vec![json!("done")])
                .await
                .unwrap_err()
                .code,
            2167
        );
        assert_eq!(
            app.call("ListLabels", vec![json!("a")]).await.unwrap(),
            json!(["prace"])
        );
    }

    #[tokio::test]
    async fn moves_junk_trash_restore_and_delete() {
        let m = MailServer::start().await;
        let one = m.acc.add_email(crate::jmaptest::Email {
            subject: "one".into(),
            ..Default::default()
        });
        let two = m.acc.add_email(crate::jmaptest::Email {
            subject: "two".into(),
            ..Default::default()
        });
        m.sync().await;
        let app = &m.t.app;
        let boxes = |id: &str| m.acc.email_by_id(id).unwrap().mailboxes;

        app.call("MarkRead", vec![json!("a"), json!([one]), json!(true)])
            .await
            .unwrap();
        assert!(
            m.acc
                .email_by_id(&one)
                .unwrap()
                .keywords
                .contains(&"$seen".to_owned())
        );
        app.call("MarkFlagged", vec![json!("a"), json!([one]), json!(true)])
            .await
            .unwrap();
        app.call("SetPinned", vec![json!("a"), json!([one]), json!(true)])
            .await
            .unwrap();
        let kw = m.acc.email_by_id(&one).unwrap().keywords;
        assert!(kw.contains(&"$flagged".to_owned()) && kw.contains(&"$pinned".to_owned()));

        let places = app
            .call("EmailPlacements", vec![json!("a"), json!([one])])
            .await
            .unwrap();
        app.call("ArchiveEmails", vec![json!("a"), json!([one])])
            .await
            .unwrap();
        assert_eq!(boxes(&one), ["archive"]);
        app.call("MarkJunk", vec![json!("a"), json!([one]), json!(true)])
            .await
            .unwrap();
        assert_eq!(boxes(&one), ["junk"]);
        assert!(
            m.acc
                .email_by_id(&one)
                .unwrap()
                .keywords
                .contains(&"$junk".to_owned())
        );
        app.call("RestoreEmails", vec![json!("a"), places])
            .await
            .unwrap();
        assert_eq!(boxes(&one), ["inbox"]);
        assert!(
            !m.acc
                .email_by_id(&one)
                .unwrap()
                .keywords
                .contains(&"$junk".to_owned())
        );

        app.call("TrashEmails", vec![json!("a"), json!([two])])
            .await
            .unwrap();
        assert_eq!(boxes(&two), ["trash"]);
        // 本地缓存已经跟着同步。
        let trash = app
            .call(
                "ListEmails",
                vec![json!("a"), json!("trash"), json!(10), json!(0)],
            )
            .await
            .unwrap();
        assert_eq!(trash[0]["id"], json!(two));
        app.call("DeleteEmails", vec![json!("a"), json!([two])])
            .await
            .unwrap();
        assert!(m.acc.email_by_id(&two).is_none());

        app.call("IgnoreReadReceipt", vec![json!("a"), json!(one)])
            .await
            .unwrap();
        assert!(
            m.acc
                .email_by_id(&one)
                .unwrap()
                .keywords
                .contains(&"$mdnsent".to_owned())
        );

        app.call("MarkRead", vec![json!("a"), json!([one]), json!(false)])
            .await
            .unwrap();
        assert_eq!(
            app.call("MarkMailboxRead", vec![json!("a"), json!("inbox")])
                .await
                .unwrap(),
            json!(1)
        );
        assert_eq!(
            app.call("EmptyMailbox", vec![json!("a"), json!("inbox")])
                .await
                .unwrap(),
            json!(1)
        );
        assert!(m.acc.email_by_id(&one).is_none());
    }

    #[tokio::test]
    async fn actions_without_a_session_or_folder() {
        let m = MailServer::start().await;
        // 没有回收站与归档的账号。
        m.t.mailboxes("c", &[("in", "Inbox", "inbox")]);
        m.t.accounts(&[("a", true, true), ("c", true, false)]);
        let app = &m.t.app;
        // 账号 c 不在服务器会话里, 但同属主登录: 先查本地文件夹。
        let err = app
            .call("TrashEmails", vec![json!("c"), json!(["x"])])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2030);
        let err = app
            .call("ArchiveEmails", vec![json!("c"), json!(["x"])])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2031);
        let err = app
            .call("MarkJunk", vec![json!("c"), json!(["x"]), json!(true)])
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "2032 account has no junk mailbox");
        // 不属于任何登录。
        let err = app
            .call("MarkRead", vec![json!("s9~a"), json!(["x"]), json!(true)])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2002);
    }
}
