//! 文件夹管理与整夹拉取 (Go `api_mailboxes.go` 与 `api_pull.go`)。

use std::sync::{Arc, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};

use super::{App, Args, mail_server::jmap_do};
use crate::{
    AppError, AppResult,
    jmap::{Call, DataType, Request, SetResponse},
    syncer::{PullProgress, Syncer},
};

/// 整夹拉取的进度事件, 载荷为 [`PullStatus`]。
pub(super) const EVENT_PULL_PROGRESS: &str = "mail:pull-progress";
/// 邮件变了, 载荷是本机账号 id; 界面据此重载列表。
pub(super) const EVENT_MAIL_CHANGED: &str = "mail:changed";
/// 拉取期间每取回这么多封才通知一次列表刷新: 每批都通知会让界面在几十秒里反复重载同一页。
const PULL_REFRESH_EVERY: u64 = 2000;

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "CreateMailbox",
    "RenameMailbox",
    "MoveMailbox",
    "DeleteMailbox",
    "PullMailbox",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    let r = match method {
        "CreateMailbox" => create_mailbox(app, args).await,
        "RenameMailbox" => rename_mailbox(app, args).await,
        "MoveMailbox" => move_mailbox(app, args).await,
        "DeleteMailbox" => delete_mailbox(app, args).await,
        "PullMailbox" => pull_mailbox(app, args).await,
        _ => return None,
    };
    Some(r.map(|()| Value::Null))
}

fn folder_name(name: &str) -> AppResult<String> {
    let name = name.trim();
    if name.is_empty() || name.contains('/') {
        return Err(AppError::new(2193, "invalid folder name"));
    }
    Ok(name.to_owned())
}

/// 新建文件夹, parentId 为空表示顶层。
async fn create_mailbox(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, parent, name): (String, String, String) =
        (args.get(0)?, args.get(1)?, args.get(2)?);
    let name = folder_name(&name)?;
    let mut mb = json!({"name": name, "isSubscribed": true});
    if !parent.is_empty() {
        mb["parentId"] = Value::String(parent);
    }
    app.set_mailbox(&account, |call| call.create("new", mb))
        .await
}

async fn rename_mailbox(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, id, name): (String, String, String) = (args.get(0)?, args.get(1)?, args.get(2)?);
    let name = folder_name(&name)?;
    app.set_mailbox(&account, |call| call.update(&id, json!({"name": name})))
        .await
}

/// 把文件夹移到另一个父文件夹下, parentId 为空表示移到顶层。
async fn move_mailbox(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, id, parent): (String, String, String) =
        (args.get(0)?, args.get(1)?, args.get(2)?);
    if id == parent {
        return Err(AppError::new(2194, "cannot move a folder into itself"));
    }
    let parent = if parent.is_empty() {
        Value::Null
    } else {
        Value::String(parent)
    };
    app.set_mailbox(&account, |call| {
        call.update(&id, json!({"parentId": parent}))
    })
    .await
}

/// 删除文件夹。deleteEmails 为假且文件夹不空时报 2191, 由界面询问后再带真值重试。
/// 只在其它文件夹里也有的邮件不会被删除。
async fn delete_mailbox(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, id, delete_emails): (String, String, bool) =
        (args.get(0)?, args.get(1)?, args.get(2)?);
    let (acc, target) = (account.clone(), id.clone());
    let system = app
        .blocking(move |a| {
            Ok(a.store()?
                .mailboxes(&acc)?
                .iter()
                .any(|b| b.id == target && !b.role.is_empty()))
        })
        .await?;
    if system {
        return Err(AppError::new(2195, "system folders cannot be deleted"));
    }
    app.set_mailbox(&account, |call| {
        call.destroy([id.as_str()])
            .arg("onDestroyRemoveEmails", delete_emails)
    })
    .await
}

impl App {
    /// 发一个 Mailbox/set, 显式检查逐项失败; 成功后同步这个账号, 新文件夹立刻出现在侧栏。
    async fn set_mailbox(
        &self,
        account_id: &str,
        build: impl FnOnce(Call) -> Call,
    ) -> AppResult<()> {
        let s = self.mail_syncer(account_id).await?;
        let mut req = Request::new();
        let h = req.invoke(build(Call::set(
            DataType::Mailbox,
            &s.server_id(account_id),
        )));
        let resp = jmap_do(&s, &req).await?;
        let set: SetResponse = resp.get(&h).map_err(|err| {
            tracing::warn!(error = %err, "Mailbox/set response");
            AppError::new(2190, "unexpected response to Mailbox/set")
        })?;
        if let Some((id, e)) = set.first_error() {
            tracing::warn!(id, error = %e, "Mailbox/set rejected");
            return Err(match e.error_type.as_str() {
                "mailboxHasEmail" => AppError::new(2191, "folder is not empty"),
                "mailboxHasChild" => AppError::new(2192, "folder has subfolders"),
                kind => AppError::new(2190, kind.to_owned()),
            });
        }
        Ok(s.sync_account(account_id).await?)
    }
}

/// 推给界面的拉取状态。`done` 为真时 `error` 为空表示成功。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PullStatus {
    account_id: String,
    mailbox_id: String,
    #[serde(flatten)]
    progress: PullProgress,
    done: bool,
    error: String,
}

/// 整夹拉取: 把服务端这个文件夹的全部邮件元数据拉进本地, 之后离线翻阅与本地搜索都能覆盖到历史邮件。
/// 在后台开始, 立即返回; 同一文件夹正在拉取时报 2080, 避免连点两次跑出两条互相重复下载的任务。
async fn pull_mailbox(app: &Arc<App>, args: &Args) -> AppResult<()> {
    let (account, mailbox): (String, String) = (args.get(0)?, args.get(1)?);
    let s = app.mail_syncer(&account).await?;
    let key = format!("{account}/{mailbox}");
    if !app
        .mail
        .pulls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone())
    {
        return Err(AppError::new(2080, "this folder is already being pulled"));
    }
    let app = Arc::clone(app);
    tokio::spawn(async move {
        run_pull(&app, &s, account, mailbox).await;
        app.mail
            .pulls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
    });
    Ok(())
}

async fn run_pull(app: &App, s: &Syncer, account: String, mailbox: String) {
    let mut status = PullStatus {
        account_id: account.clone(),
        mailbox_id: mailbox.clone(),
        ..PullStatus::default()
    };
    let mut since_refresh = 0;
    let emit = |status: &PullStatus| {
        if let Ok(v) = serde_json::to_value(status) {
            app.emit(EVENT_PULL_PROGRESS, vec![v]);
        }
    };
    let result = s
        .pull_mailbox(&account, &mailbox, |p| {
            since_refresh += p.fetched.saturating_sub(status.progress.fetched);
            status.progress = p;
            emit(&status);
            if since_refresh >= PULL_REFRESH_EVERY {
                since_refresh = 0;
                app.emit(EVENT_MAIL_CHANGED, vec![Value::String(account.clone())]);
            }
        })
        .await;
    status.done = true;
    if let Err(err) = result {
        tracing::error!(account, mailbox, error = %err, "pull mailbox");
        status.error = AppError::from(err).to_string();
    }
    emit(&status);
    app.emit(EVENT_MAIL_CHANGED, vec![Value::String(account)]);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use crate::{app::mail_testing::MailServer, jmaptest};

    #[tokio::test]
    async fn mailbox_admin_uses_the_server_id() {
        let m = MailServer::start().await;
        m.sync().await;
        let app = &m.t.app;
        app.call(
            "CreateMailbox",
            vec![json!("a"), json!(""), json!(" Projects ")],
        )
        .await
        .unwrap();
        assert!(m.acc.mailbox_names().contains(&"Projects".to_owned()));
        let find = |name: &str| {
            m.t.store()
                .mailboxes("a")
                .unwrap()
                .into_iter()
                .find(|b| b.name == name)
                .map(|b| (b.id, b.parent_id))
        };
        let (parent, _) = find("Projects").expect("new folder synced");
        app.call(
            "CreateMailbox",
            vec![json!("a"), json!(parent), json!("child")],
        )
        .await
        .unwrap();
        let (child, child_parent) = find("child").unwrap();
        assert_eq!(child_parent, parent);
        app.call(
            "RenameMailbox",
            vec![json!("a"), json!(child), json!("renamed")],
        )
        .await
        .unwrap();
        app.call("MoveMailbox", vec![json!("a"), json!(child), json!("")])
            .await
            .unwrap();
        assert_eq!(find("renamed").unwrap().1, "");
        app.call(
            "DeleteMailbox",
            vec![json!("a"), json!(child), json!(false)],
        )
        .await
        .unwrap();
        assert!(find("renamed").is_none());

        let err = app
            .call("CreateMailbox", vec![json!("a"), json!(""), json!("a/b")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2193);
        let err = app
            .call("MoveMailbox", vec![json!("a"), json!("x"), json!("x")])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2194);
        let err = app
            .call(
                "DeleteMailbox",
                vec![json!("a"), json!("inbox"), json!(true)],
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, 2195);
        // 服务器拒绝的逐项失败。
        let err = app
            .call("RenameMailbox", vec![json!("a"), json!("nope"), json!("x")])
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "2190 notFound");
        for c in m.srv.calls_to("Mailbox/set") {
            assert_eq!(c.account_id, "a");
        }
    }

    #[tokio::test]
    async fn pull_mailbox_reports_progress() {
        let m = MailServer::start().await;
        for i in 0..3 {
            m.acc.add_email(jmaptest::Email {
                subject: format!("old {i}"),
                mailbox: "archive".into(),
                ..Default::default()
            });
        }
        let app = &m.t.app;
        assert_eq!(
            app.call("PullMailbox", vec![json!("a"), json!("archive")])
                .await,
            Ok(json!(null))
        );
        for _ in 0..100 {
            let idle = m.t.app.mail.pulls.lock().unwrap().is_empty();
            if idle && m.t.events.names().iter().any(|n| n == "mail:changed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let names = m.t.events.names();
        assert!(
            names.contains(&"mail:pull-progress".to_owned()),
            "{names:?}"
        );
        let n = m.t.store().mailbox_coverage("a", "archive").map(|(l, _)| l);
        assert_eq!(n.unwrap(), 3);
        // 拉完后可以再拉。
        assert!(m.t.app.mail.pulls.lock().unwrap().is_empty());
    }
}
