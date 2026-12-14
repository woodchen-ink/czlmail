//! 对应 Go 版 `server_test.go` 与 `example_test.go`。Go 版的 `TestSyncerAgainstMock` 用真实的同步器跑,
//! 同步器还没移植, 这里用内核的 JMAP 客户端发同步器会发的请求 (引导、增量、写回、发信、推送)。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::jmap::{
    self, ChangesResponse, Client, DataType, EventSourceOptions, GetResponse, JmapError, PushEvent,
    QueryResponse, Request, SetResponse,
};

async fn dial(srv: &Server, user: &str, pass: &str) -> Result<Client, JmapError> {
    Client::connect(&srv.session_url(), Arc::new(BasicAuth::new(user, pass))).await
}

fn error_type(resp: &jmap::Response) -> Option<String> {
    resp.invocations().find_map(|(name, args, _)| {
        let args: Value = serde_json::from_str(args.get()).ok()?;
        crate::upstream::method_error_of(name, &args).map(|e| e.kind)
    })
}

/// 客户端能对着 mock 引导、增量同步、写回, 推送能到。
#[tokio::test]
async fn syncer_against_mock() {
    let srv = Server::new().await.unwrap();
    let u = srv.add_user("alice@one.test", "pw");
    let acc = srv.add_account("a", "alice@one.test", ALL_CAPS);
    let team = srv.add_account("t", "team@one.test", &[]);
    u.grant(&acc, true).grant(&team, false);
    let first = acc.add_email(Email {
        subject: "one".into(),
        from: "x@ext.test".into(),
        attachments: vec!["a.pdf".into()],
        ..Email::default()
    });

    let client = dial(&srv, "alice@one.test", "pw").await.unwrap();
    let session = client.session();
    assert_eq!(
        session.accounts.len(),
        2,
        "accounts = {:?}",
        session.accounts
    );
    assert_eq!(session.primary_account(MAIL), Some("a"));

    // 引导: 收件箱的邮件与附件名。
    let mut req = Request::new();
    let q = req.invoke(
        jmap::Call::query(DataType::Email, "a")
            .filter(json!({"inMailbox": "inbox"}))
            .calculate_total(true),
    );
    let get = req.invoke(jmap::Call::get(DataType::Email, "a").ids_ref(q.ids()));
    let resp = client.call(&req).await.unwrap();
    let query: QueryResponse = resp.get(&q).unwrap();
    assert_eq!(query.total, Some(1));
    let list: GetResponse = resp.get(&get).unwrap();
    let email = list.list.first().unwrap();
    assert_eq!(email["subject"], "one");
    assert_eq!(email["attachments"][0]["name"], "a.pdf");
    let email_state = list.state;

    // 增量: 新邮件与已读变化。
    let second = acc.add_email(Email {
        subject: "two".into(),
        from: "y@ext.test".into(),
        ..Email::default()
    });
    acc.set_keyword(&first, "$seen", true);
    let mut req = Request::new();
    let ch = req.invoke(jmap::Call::changes(
        DataType::Email,
        "a",
        &email_state,
        None,
    ));
    let changes: ChangesResponse = client.call(&req).await.unwrap().get(&ch).unwrap();
    assert_eq!(changes.created, [second.as_str()]);
    assert_eq!(changes.updated, [first.as_str()]);

    // 写回: 标为已读、删除。
    let mut req = Request::new();
    let set = req.invoke(
        jmap::Call::set(DataType::Email, "a").update(&second, json!({"keywords/$seen": true})),
    );
    let res: SetResponse = client.call(&req).await.unwrap().get(&set).unwrap();
    assert!(res.is_complete());
    let info = acc.email_by_id(&second).unwrap();
    assert_eq!(info.keywords, ["$seen"], "server keywords after MarkRead");
    let mut req = Request::new();
    req.invoke(jmap::Call::set(DataType::Email, "a").destroy([first.as_str()]));
    client.call(&req).await.unwrap();
    assert!(
        acc.email_by_id(&first).is_none(),
        "delete did not reach the server"
    );

    // 收件箱计数随邮件变化。
    let mut req = Request::new();
    let mb = req.invoke(jmap::Call::get(DataType::Mailbox, "a").ids(vec!["inbox".into()]));
    let boxes: GetResponse = client.call(&req).await.unwrap().get(&mb).unwrap();
    assert_eq!(boxes.list[0]["totalEmails"], 1);
    assert_eq!(boxes.list[0]["unreadEmails"], 0);

    // 发信: 存草稿、提交, 成功后移进已发送。
    let mut req = Request::new();
    let ids = req.invoke(jmap::Call::get(DataType::Identity, "a"));
    let identities: GetResponse = client.call(&req).await.unwrap().get(&ids).unwrap();
    assert_eq!(
        identities.list.len(),
        1,
        "identities: {:?}",
        identities.list
    );
    let identity_id = identities.list[0]["id"].as_str().unwrap().to_owned();
    let mut req = Request::new();
    req.invoke(jmap::Call::set(DataType::Email, "a").create(
        "draft",
        json!({
            "mailboxIds": {"drafts": true}, "keywords": {"$draft": true, "$seen": true},
            "from": [{"email": "alice@one.test"}], "to": [{"email": "z@ext.test"}], "subject": "sent",
            "bodyValues": {"1": {"value": "hi"}}, "textBody": [{"partId": "1", "type": "text/plain"}],
        }),
    ));
    req.invoke(
        jmap::Call::set(DataType::EmailSubmission, "a")
            .create("sub", json!({"identityId": identity_id, "emailId": "#draft"}))
            .arg(
                "onSuccessUpdateEmail",
                json!({"#sub": {"mailboxIds/drafts": null, "mailboxIds/sent": true, "keywords/$draft": null}}),
            ),
    );
    let resp = client.call(&req).await.unwrap();
    let implicit: Vec<&str> = resp.invocations().map(|(name, _, _)| name).collect();
    assert_eq!(implicit, ["Email/set", "EmailSubmission/set", "Email/set"]);
    let subs = srv.submissions();
    assert_eq!(subs.len(), 1, "submissions = {subs:?}");
    assert_eq!(subs[0].subject, "sent");
    assert_eq!(subs[0].account_id, "a");
    assert_eq!(subs[0].to, ["z@ext.test"]);
    let info = acc.email_by_id(&subs[0].email_id).unwrap();
    assert_eq!(info.mailboxes, ["sent"], "sent email not moved to sent");
    assert_eq!(info.keywords, ["$seen"]);

    // 推送: 连上先收到当前 state, 之后的变化随即推来。
    let mut es = client
        .event_source(&EventSourceOptions::default())
        .await
        .unwrap();
    for _ in 0..100 {
        if srv.stream_count(Some(&u)) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(srv.stream_count(Some(&u)), 1);
    let mut initial = Vec::new();
    for _ in 0..2 {
        match tokio::time::timeout(Duration::from_secs(5), es.next()).await {
            Ok(Ok(Some(PushEvent::State(c)))) => initial.extend(c.changed.into_keys()),
            other => panic!("initial state: {other:?}"),
        }
    }
    initial.sort();
    assert_eq!(initial, ["a", "t"]);
    acc.add_email(Email {
        subject: "pushed".into(),
        ..Email::default()
    });
    match tokio::time::timeout(Duration::from_secs(5), es.next()).await {
        Ok(Ok(Some(PushEvent::State(c)))) => {
            assert!(
                c.changed["a"].contains_key("Email"),
                "state change = {:?}",
                c.changed
            );
        }
        other => panic!("no state change pushed: {other:?}"),
    }

    // 凭据被拒与离线。凭据被拒时推送随之断开。
    u.reject(true);
    assert!(matches!(
        dial(&srv, "alice@one.test", "pw").await,
        Err(JmapError::Http { status: 401, .. })
    ));
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), es.next()).await,
        Ok(Ok(None))
    ));
    assert_eq!(srv.stream_count(Some(&u)), 0);
    u.reject(false);
    srv.set_mode(Mode::Unavailable);
    assert!(matches!(
        dial(&srv, "alice@one.test", "pw").await,
        Err(JmapError::Http { status: 503, .. })
    ));
    srv.set_mode(Mode::Down);
    assert!(matches!(
        dial(&srv, "alice@one.test", "pw").await,
        Err(JmapError::Transport(_))
    ));
    srv.set_mode(Mode::Online);

    // 请求里用了不属于这个用户的账号 id (比如带前缀的本机 id) 时报 accountNotFound。
    let mut req = Request::new();
    req.invoke(jmap::Call::get(DataType::Mailbox, "s2~a"));
    let resp = client.call(&req).await.unwrap();
    assert_eq!(error_type(&resp).as_deref(), Some("accountNotFound"));

    let gets = srv.calls_to("Mailbox/get");
    assert_eq!(gets.last().map(|c| c.account_id.as_str()), Some("s2~a"));
    assert!(gets.iter().all(|c| c.user == "alice@one.test"));
}

/// 两台服务器的账号 id 撞车, 同一台服务器上两个用户共享一个账号 (Go `ExampleNew`)。
#[tokio::test]
async fn example_new() {
    let one = Server::new().await.unwrap();
    let alice = one.add_user("alice@one.test", "pw-alice");
    let bob = one.add_user("bob@one.test", "pw-bob");
    let a = one.add_account("a", "alice@one.test", ALL_CAPS);
    let b = one.add_account("b", "bob@one.test", &[]);
    let team = one.add_account("t", "team@one.test", &[]);
    alice.grant(&a, true).grant(&team, false);
    bob.grant(&b, true).grant(&team, false);

    let two = Server::new().await.unwrap();
    let carol = two.add_user("carol@two.test", "pw-carol");
    carol.grant(&two.add_account("a", "carol@two.test", &[]), true); // 与 one 上的 "a" 撞车

    a.add_email(Email {
        subject: "hello".into(),
        from: "x@ext.test".into(),
        ..Email::default()
    });
    team.add_email(Email {
        subject: "for the team".into(),
        from: "y@ext.test".into(),
        seen: true,
        ..Email::default()
    });

    let on_one = dial(&one, "alice@one.test", "pw-alice").await.unwrap();
    let on_two = dial(&two, "carol@two.test", "pw-carol").await.unwrap();
    assert_eq!(on_one.session().accounts["a"].name, "alice@one.test");
    assert_eq!(on_two.session().accounts["a"].name, "carol@two.test");

    // 写操作发到了哪台服务器、用的是哪个服务器账号 id。
    let mut req = Request::new();
    req.invoke(
        jmap::Call::set(DataType::Email, "t")
            .update(&team.emails()[0].id, json!({"keywords/$flagged": true})),
    );
    on_one.call(&req).await.unwrap();
    assert_eq!(one.calls_to("Email/set").len(), 1);
    assert_eq!(one.calls_to("Email/set")[0].account_id, "t");
    assert!(two.calls_to("Email/set").is_empty());
    // 共享账号的变化 bob 也能看到。
    let bob_client = dial(&one, "bob@one.test", "pw-bob").await.unwrap();
    assert_eq!(bob_client.session().accounts.len(), 2);
    assert!(one.submissions().is_empty());

    // 撤销共享, 下一次读会话时账号消失。
    bob.revoke(&team);
    assert_eq!(bob_client.fetch_session().await.unwrap().accounts.len(), 1);

    // 钩子在方法执行前卡住它。
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let rx = Arc::new(tokio::sync::Mutex::new(Some(rx)));
    one.on_method(move |c| {
        let rx = Arc::clone(&rx);
        async move {
            if c.method == "Mailbox/get"
                && let Some(rx) = rx.lock().await.take()
            {
                let _ = rx.await;
            }
        }
    });
    let mut req = Request::new();
    let mb = req.invoke(jmap::Call::get(DataType::Mailbox, "a"));
    let pending = tokio::spawn(async move { on_one.call(&req).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!pending.is_finished(), "hook did not hold the call");
    a.rename("renamed");
    tx.send(()).unwrap();
    let resp = pending.await.unwrap().unwrap();
    let boxes: GetResponse = resp.get(&mb).unwrap();
    assert_eq!(boxes.list.len(), 6);
    one.clear_on_method();

    one.set_mode(Mode::Unavailable); // 503; Mode::Down 直接断连接; Mode::Online 恢复
    alice.reject(true); // 401: 应用专用密码被撤销
    one.set_mode(Mode::Online);
    assert!(matches!(
        dial(&one, "alice@one.test", "pw-alice").await,
        Err(JmapError::Http { status: 401, .. })
    ));
}

/// 结果引用 (`#ids` 取前一个调用的 `/list/*/threadId`)、changes 的 state 校验、查询排序与分页。
#[tokio::test]
async fn back_references_and_query_paging() {
    let srv = Server::new().await.unwrap();
    let u = srv.add_user("u@x.test", "pw");
    let acc = srv.add_account("a", "u@x.test", &[]);
    u.grant(&acc, true);
    for (i, subject) in ["old", "mid", "new"].iter().enumerate() {
        acc.add_email(Email {
            id: format!("e{i}"),
            subject: (*subject).into(),
            received_at: Some(jiff::Timestamp::from_second(1_700_000_000 + i as i64 * 60).unwrap()),
            thread_id: "shared".into(),
            ..Email::default()
        });
    }
    let client = dial(&srv, "u@x.test", "pw").await.unwrap();

    let mut req = Request::new();
    let q = req.invoke(
        jmap::Call::query(DataType::Email, "a")
            .position(1)
            .limit(1)
            .calculate_total(true),
    );
    let get = req.invoke(
        jmap::Call::get(DataType::Email, "a")
            .ids_ref(q.ids())
            .properties(["threadId"]),
    );
    let threads = req
        .invoke(jmap::Call::get(DataType::Thread, "a").ids_ref(get.result_ref("/list/*/threadId")));
    let resp = client.call(&req).await.unwrap();
    let query: QueryResponse = resp.get(&q).unwrap();
    assert_eq!(query.ids, ["e1"], "newest first, page 2");
    assert_eq!(query.total, Some(3));
    let got: GetResponse = resp.get(&threads).unwrap();
    assert_eq!(
        got.not_found,
        ["shared"],
        "reference resolved to the thread id"
    );

    let mut req = Request::new();
    let ch = req.invoke(jmap::Call::changes(DataType::Email, "a", "999", None));
    let resp = client.call(&req).await.unwrap();
    assert_eq!(error_type(&resp).as_deref(), Some("cannotCalculateChanges"));

    let mut req = Request::new();
    req.invoke(jmap::Call::set(DataType::Email, "a").if_in_state("nope"));
    let resp = client.call(&req).await.unwrap();
    assert_eq!(error_type(&resp).as_deref(), Some("stateMismatch"));
    let _ = ch;

    let mut req = Request::new();
    let q = req.invoke(jmap::Call::query(DataType::Email, "a").filter(
        json!({"operator": "OR", "conditions": [{"subject": "OLD"}, {"text": "body of new"}]}),
    ));
    let query: QueryResponse = client.call(&req).await.unwrap().get(&q).unwrap();
    assert_eq!(query.ids, ["e2", "e0"]);
}

/// 上传下载、网关的上游不可用与未添加邮箱。
#[tokio::test]
async fn blobs_and_gateway_states() {
    let srv = Server::new().await.unwrap();
    let u = srv.add_user("u@x.test", "pw");
    let acc = srv.add_account("a", "u@x.test", &[]);
    u.grant(&acc, true);
    let id = acc.add_email(Email {
        subject: "raw".into(),
        body: "hello".into(),
        ..Email::default()
    });
    let client = dial(&srv, "u@x.test", "pw").await.unwrap();

    let up = client
        .upload("a", "text/plain", b"blob data".to_vec(), None)
        .await
        .unwrap();
    assert_eq!(
        client
            .download_bytes("a", &up.blob_id, 1 << 20)
            .await
            .unwrap(),
        b"blob data"
    );
    let raw = client
        .download_bytes("a", &format!("{id}-raw"), 1 << 20)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(raw).unwrap(),
        format!("Subject: raw\r\nMessage-ID: <{id}>\r\n\r\nhello\r\n")
    );

    acc.set_unavailable("authRequired", 50321);
    let mut req = Request::new();
    req.invoke(jmap::Call::get(DataType::Mailbox, "a"));
    let resp = client.call(&req).await.unwrap();
    let (name, args, _) = resp.invocations().next().unwrap();
    let args: Value = serde_json::from_str(args.get()).unwrap();
    let err = crate::upstream::method_error_of(name, &args).unwrap();
    assert_eq!(err.kind, "serverUnavailable");
    assert!(err.upstream().is_some());
    assert!(matches!(
        client.download_bytes("a", &up.blob_id, 1 << 20).await,
        Err(JmapError::Http { status: 503, .. })
    ));
    acc.set_unavailable("", 0);

    acc.set_capability(UPSTREAM, Some(json!({"status": "ok"})));
    let session = client.fetch_session().await.unwrap();
    assert!(
        session.accounts["a"]
            .account_capabilities
            .contains_key(UPSTREAM)
    );

    u.set_no_upstream(true);
    match dial(&srv, "u@x.test", "pw").await {
        Err(JmapError::Http {
            status: 403,
            problem: Some(p),
        }) => assert_eq!(
            p.problem_type(),
            Some("https://czl.net/jmap/gateway/no-upstream")
        ),
        other => panic!("no-upstream: {other:?}"),
    }
}

/// 界面冒烟测试用到的补充: 直接放对象与 blob、FileNode 的大小按 blob 算、CalendarEvent/parse。
#[tokio::test]
async fn put_object_blob_and_calendar_parse() {
    let srv = Server::new().await.unwrap();
    let u = srv.add_user("u@x.test", "pw");
    let mut caps = ALL_CAPS.to_vec();
    caps.push(CALENDARS_PARSE);
    let acc = srv.add_account("a", "u@x.test", &caps);
    u.grant(&acc, true);
    srv.put_blob("a", "b-ics", b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x@test\r\nSUMMARY:Review\r\n DD\r\nDTSTART:20261218T060000Z\r\nDTEND:20261218T073000Z\r\nORGANIZER:mailto:boss@x.test\r\nATTENDEE;PARTSTAT=TENTATIVE:mailto:u@x.test\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".to_vec());
    srv.put_blob("a", "b-file", b"12345".to_vec());
    acc.put_object(
        "Email",
        "m1",
        json!({"subject": "put", "mailboxIds": {"inbox": true}, "keywords": {}}),
    );
    let client = dial(&srv, "u@x.test", "pw").await.unwrap();

    let mut req = Request::new();
    let mb = req.invoke(jmap::Call::get(DataType::Mailbox, "a").ids(vec!["inbox".into()]));
    let parse = req.invoke(jmap::Call::parse(
        DataType::CalendarEvent,
        "a",
        vec!["b-ics".into(), "b-file".into(), "nope".into()],
    ));
    let set = req.invoke(jmap::Call::set(DataType::FileNode, "a").arg(
        "create",
        json!({"f": {"name": "x.bin", "parentId": null, "blobId": "b-file"}}),
    ));
    let resp = client.call(&req).await.unwrap();
    let boxes: GetResponse<Value> = resp.get(&mb).unwrap();
    assert_eq!(boxes.list[0]["totalEmails"], json!(1));

    let parsed: Value = resp.get(&parse).unwrap();
    let ev = &parsed["parsed"]["b-ics"][0];
    assert_eq!(ev["uid"], json!("x@test"));
    assert_eq!(ev["title"], json!("ReviewDD"), "folded line joined");
    assert_eq!(ev["start"], json!("2026-12-18T06:00:00"));
    assert_eq!(ev["duration"], json!("PT5400S"));
    let people: Vec<&Value> = ev["participants"].as_object().unwrap().values().collect();
    assert!(
        people
            .iter()
            .any(|p| p["email"] == json!("boss@x.test") && p["roles"]["owner"] == json!(true))
    );
    assert!(
        people
            .iter()
            .any(|p| p["participationStatus"] == json!("tentative"))
    );
    assert_eq!(parsed["notParsable"], json!(["b-file"]));
    assert_eq!(parsed["notFound"], json!(["nope"]));

    let created: SetResponse = resp.get(&set).unwrap();
    let id = created.created["f"]["id"].as_str().unwrap().to_owned();
    assert_eq!(acc.object("FileNode", &id).unwrap()["size"], json!(5));

    // 没有声明 calendars:parse 的账号不认这个方法。
    acc.set_caps(ALL_CAPS);
    let mut req = Request::new();
    req.invoke(jmap::Call::parse(
        DataType::CalendarEvent,
        "a",
        vec!["b-ics".into()],
    ));
    let resp = client.call(&req).await.unwrap();
    assert_eq!(error_type(&resp).as_deref(), Some("unknownMethod"));
}
