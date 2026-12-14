//! 端到端: 进程内假 JMAP 服务器 + 真实的 App, 只经 `App::call` (界面调用的同一个入口) 走完
//! 登录 → 引导同步 → 读信 → 标已读 → 存草稿 / 发信 → 日程 → 笔记 → 退出。各领域之间的接线
//! (会话连上后笔记挂上远端、正文预取、网盘同步文件、提醒) 都走正式路径, 不挂任何假会话。

use std::time::Duration;

use serde_json::{Value, json};

use super::testing::TestApp;
use crate::jmaptest::{ALL_CAPS, Email, Server};

const USER: &str = "e2e@one.test";
const PASSWORD: &str = "app-pw";

/// 结束时 (含断言失败) 删掉写进测试密钥库的密码。
struct Cleanup(crate::config::Credentials, String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = self.0.delete_password(&self.1, USER);
    }
}

async fn call(t: &TestApp, method: &str, args: Vec<Value>) -> Value {
    match t.app.call(method, args).await {
        Ok(v) => v,
        Err(err) => panic!("{method}: {err}"),
    }
}

async fn eventually(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    for _ in 0..200 {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_in_read_compose_calendar_notes_sign_out() {
    if !crate::keychain::tests::system_keyring_available() {
        return;
    }
    let srv = Server::new().await.unwrap();
    let user = srv.add_user(USER, PASSWORD);
    let acc = srv.add_account("a", USER, ALL_CAPS);
    user.grant(&acc, true);
    acc.set_identities(&[USER]);
    let first = acc.add_email(Email {
        subject: "欢迎".into(),
        from: "news@ext.test".into(),
        ..Email::default()
    });

    let t = TestApp::new();
    let _cleanup = Cleanup(t.app.credentials.clone(), srv.session_url());

    // 登录 (界面传的是服务器地址) 并引导同步。
    call(
        &t,
        "SignInWithPassword",
        vec![srv.url().into(), USER.into(), PASSWORD.into()],
    )
    .await;
    let status = call(&t, "GetSessionStatus", vec![]).await;
    assert_eq!(status["connected"], json!(true), "{status}");
    let accounts = call(&t, "ListAccounts", vec![]).await;
    assert_eq!(accounts[0]["id"], json!("a"), "{accounts}");

    let inbox = {
        let mut id = String::new();
        eventually("mailboxes", async || {
            let boxes = call(&t, "ListMailboxes", vec!["a".into()]).await;
            if let Some(b) = boxes
                .as_array()
                .and_then(|l| l.iter().find(|b| b["role"] == json!("inbox")))
            {
                id = b["id"].as_str().unwrap_or_default().to_owned();
            }
            !id.is_empty()
        })
        .await;
        id
    };
    eventually("bootstrap", async || {
        let list = call(
            &t,
            "ListEmails",
            vec!["a".into(), inbox.clone().into(), 50.into(), 0.into()],
        )
        .await;
        list.as_array().is_some_and(|l| l.len() == 1)
    })
    .await;

    // 读信: 缓存里的元数据, 再取正文。
    let email = call(&t, "GetEmail", vec!["a".into(), first.clone().into()]).await;
    assert_eq!(email["subject"], json!("欢迎"), "{email}");
    let body = call(&t, "FetchBody", vec!["a".into(), first.clone().into()]).await;
    assert_eq!(body["bodyFetched"], json!(true), "{body}");

    // 标已读写到服务器。
    call(
        &t,
        "MarkRead",
        vec!["a".into(), json!([first.clone()]), true.into()],
    )
    .await;
    let info = acc.email_by_id(&first).unwrap();
    assert!(
        info.keywords.iter().any(|k| k == "$seen"),
        "{:?}",
        info.keywords
    );

    // 写信: 存草稿, 再发出。
    let identities = call(&t, "ListIdentities", vec!["a".into()]).await;
    let identity = identities[0]["id"].as_str().unwrap().to_owned();
    let mut req = json!({
        "accountId": "a", "identityId": identity,
        "to": [{"name": "", "email": "friend@two.test"}], "cc": [], "bcc": [],
        "subject": "你好", "textBody": "正文", "htmlBody": "",
        "inReplyTo": "", "references": [], "attachments": [],
        "draftId": "", "draftAccountId": "", "requestReadReceipt": false,
        "sendAt": "", "sendSeparately": false, "sign": false,
    });
    let draft = call(&t, "SaveDraft", vec![req.clone()]).await;
    let draft = draft.as_str().unwrap().to_owned();
    assert!(!draft.is_empty());
    req["draftId"] = json!(draft);
    call(&t, "SendEmail", vec![req]).await;
    assert_eq!(srv.submissions().len(), 1);

    // 日程: 新建、按区间列出。
    let cal = call(
        &t,
        "SaveCalendar",
        vec!["a".into(), "".into(), "日历".into(), "".into()],
    )
    .await;
    let event = call(
        &t,
        "SaveEvent",
        vec![json!({
            "accountId": "a", "calendarId": cal, "title": "周会", "location": "",
            "start": "2031-03-03T10:00:00", "end": "2031-03-03T11:00:00", "timeZone": "Asia/Shanghai",
            "alertMinutes": [], "attendees": null,
        })],
    )
    .await;
    assert!(!event.as_str().unwrap().is_empty());
    let events = call(
        &t,
        "ListEvents",
        vec![
            "2031-03-01T00:00:00+08:00".into(),
            "2031-03-08T00:00:00+08:00".into(),
        ],
    )
    .await;
    assert!(
        events
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["title"] == json!("周会")),
        "{events}"
    );

    // 笔记: 会话连上时笔记库已经挂上了同步器 (接线), 绑定、新建、同步后没有遗留问题。
    let vault = call(&t, "BindNoteVault", vec!["a".into(), "".into()]).await;
    let vault_id = vault["id"].as_str().unwrap().to_owned();
    let note = call(
        &t,
        "CreateNote",
        vec![
            json!({"vaultId": vault_id, "name": "e2e.md", "content": "hello"}),
            false.into(),
        ],
    )
    .await;
    // 刚登录时设置、模板的同步也在写网盘, 笔记的条件写入可能撞上 state 变化而留到下一轮
    // (调度器稍后自己会再试): 一直同步到上传完, 期间不能出现问题。
    let note_id = note["id"].clone();
    eventually("note synced", async || {
        assert_eq!(call(&t, "SyncNotes", vec![]).await, json!(0));
        let stored = call(
            &t,
            "ReadNote",
            vec![vault_id.clone().into(), note_id.clone()],
        )
        .await;
        stored["status"] == json!("synced")
    })
    .await;

    // 退出: 会话停掉, 凭据删掉, 界面回到登录页。
    call(&t, "SignOut", vec![]).await;
    let status = call(&t, "GetSessionStatus", vec![]).await;
    assert_eq!(status["connected"], json!(false), "{status}");
    assert_eq!(
        t.app
            .credentials
            .load_password(&srv.session_url(), USER)
            .unwrap(),
        None
    );
}
