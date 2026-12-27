//! MCP 工具的测试 (Go `mcp_tools_test.go` / `mcp_notes_test.go` / `mcp_integration_test.go`):
//! 工具清单与 Go 版逐项一致, 权限关着时被拒, 在进程内的假 JMAP 服务器上跑通代表性工具。

use std::{collections::HashMap, sync::Arc};

use rmcp::model::CallToolResult;
use serde_json::{Value, json};

use super::{
    App,
    ai_mcp_server::{McpTool, NoteAccess, register_tools},
    compose_testing::{PASSWORD, sign_in_primary},
    mcp_tools::{SETTING_ALLOW_LOCAL_FILES, SETTING_ALLOW_MODIFY, SETTING_ALLOW_SEND},
    state::SignIn,
    testing::TestApp,
};
use crate::{
    config::{AUTH_PASSWORD, Config},
    jmaptest::{ALL_CAPS, Account, Email, Server},
    store::{AccountRow, set_email_content, upsert_accounts},
};

/// Go 版导出的工具清单 (名称、说明、参数 schema、注解), 用户的 AI 客户端按它调用。
const GO_TOOLS: &str = include_str!("testdata/mcp_tools_go.json");

fn tools() -> Vec<McpTool> {
    tools_with(NoteAccess::ReadWrite)
}

fn tools_with(notes: NoteAccess) -> Vec<McpTool> {
    let mut tools = Vec::new();
    register_tools(&mut tools, notes);
    tools
}

async fn run(app: &Arc<App>, name: &str, args: Value) -> CallToolResult {
    let all = tools();
    let tool = all
        .iter()
        .find(|t| t.tool.name == name)
        .unwrap_or_else(|| panic!("no tool {name}"));
    let Value::Object(args) = args else {
        panic!("arguments must be an object");
    };
    (tool.call)(Arc::clone(app), args).await.unwrap()
}

/// 成功结果的结构化内容; 文本内容是同一份 JSON (同 go-sdk)。
fn output(r: &CallToolResult) -> Value {
    assert_ne!(r.is_error, Some(true), "tool failed: {}", text(r));
    let v = r.structured_content.clone().expect("structured content");
    assert_eq!(text(r).parse::<Value>().unwrap(), v);
    v
}

fn text(r: &CallToolResult) -> String {
    serde_json::to_value(&r.content[0]).unwrap()["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn error_text(r: &CallToolResult) -> String {
    assert_eq!(
        r.is_error,
        Some(true),
        "expected an error: {:?}",
        r.structured_content
    );
    text(r)
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

/// 工具清单: 名称、说明、参数 schema、注解与 Go 版逐项相同, 顺序相同 (按名称)。
#[test]
fn tool_list_matches_go() {
    let want: Vec<Value> = serde_json::from_str(GO_TOOLS).unwrap();
    let got: Vec<Value> = tools()
        .iter()
        .map(|t| serde_json::to_value(&t.tool).unwrap())
        .collect();
    let names = |l: &[Value]| -> Vec<String> {
        l.iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&got), names(&want));
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g, w, "tool {} differs from Go", w["name"]);
    }
}

/// Go `addNoteTools`: 模块关着 (或没开读权限) 时一个笔记工具都不列, 只读时只列到 `if !c.AllowWrite { return }`
/// 之前登记的读工具。其余工具与 Go 的全量清单逐项相同。
const GO_NOTE_READ_TOOLS: [&str; 7] = [
    "list_note_vaults",
    "list_notes",
    "search_notes",
    "read_note",
    "get_note_diff",
    "get_note_operation",
    "read_note_attachment",
];
const GO_NOTE_WRITE_TOOLS: [&str; 10] = [
    "bind_note_vault",
    "create_note",
    "create_note_folder",
    "update_note",
    "move_note_item",
    "trash_note_item",
    "restore_note_item",
    "add_note_attachment",
    "import_note_files",
    "resolve_note_conflict",
];

#[test]
fn note_tools_listed_by_note_settings() {
    let go: Vec<Value> = serde_json::from_str(GO_TOOLS).unwrap();
    let expect = |hide: &[&str]| -> Vec<Value> {
        go.iter()
            .filter(|t| !hide.contains(&t["name"].as_str().unwrap()))
            .cloned()
            .collect()
    };
    let got = |notes| -> Vec<Value> {
        tools_with(notes)
            .iter()
            .map(|t| serde_json::to_value(&t.tool).unwrap())
            .collect()
    };
    let all_notes: Vec<&str> = GO_NOTE_READ_TOOLS
        .iter()
        .chain(&GO_NOTE_WRITE_TOOLS)
        .copied()
        .collect();
    assert_eq!(all_notes.len(), 17);
    assert_eq!(got(NoteAccess::ReadWrite), expect(&[]));
    assert_eq!(got(NoteAccess::Read), expect(&GO_NOTE_WRITE_TOOLS));
    assert_eq!(got(NoteAccess::Hidden), expect(&all_notes));

    let cfg = |enabled, allow_read, allow_write| {
        Some(crate::notes::Config {
            enabled,
            allow_read,
            allow_write,
        })
    };
    assert_eq!(NoteAccess::of(None), NoteAccess::Hidden);
    assert_eq!(NoteAccess::of(cfg(false, true, true)), NoteAccess::Hidden);
    assert_eq!(NoteAccess::of(cfg(true, false, true)), NoteAccess::Hidden);
    assert_eq!(NoteAccess::of(cfg(true, true, false)), NoteAccess::Read);
    assert_eq!(NoteAccess::of(cfg(true, true, true)), NoteAccess::ReadWrite);
}

/// 同 Go 的 TestMCPToolList: 名称齐全、嵌入的批量参数展开到顶层、每个工具都带风险注解。
#[test]
fn tool_list_annotations() {
    let all = tools();
    let by: HashMap<&str, &McpTool> = all.iter().map(|t| (t.tool.name.as_ref(), t)).collect();
    for name in [
        "list_accounts",
        "list_mailboxes",
        "list_emails",
        "search_emails",
        "read_email",
        "get_thread",
        "read_attachment",
        "save_attachment",
        "list_identities",
        "mark_read",
        "flag_emails",
        "set_label",
        "move_emails",
        "create_draft",
        "add_draft_attachments",
        "send_email",
        "list_smart_folders",
        "list_smart_folder_emails",
        "create_smart_folder",
        "update_smart_folder",
        "delete_smart_folder",
        "list_calendars",
        "list_events",
        "get_event",
        "create_event",
        "update_event",
        "delete_event",
        "respond_event",
        "list_tasks",
        "create_task",
        "complete_task",
        "update_task",
        "delete_task",
        "search_contacts",
        "get_contact",
        "contact_history",
        "list_files",
        "read_file",
        "list_note_vaults",
        "list_notes",
        "search_notes",
        "read_note",
        "create_note",
        "update_note",
        "create_note_folder",
        "move_note_item",
        "trash_note_item",
        "restore_note_item",
        "add_note_attachment",
        "read_note_attachment",
        "get_note_diff",
        "resolve_note_conflict",
        "import_note_files",
        "get_note_operation",
        "bind_note_vault",
    ] {
        let tool = by
            .get(name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        assert!(tool.tool.annotations.is_some(), "{name} has no annotations");
    }
    assert_eq!(all.len(), 55);
    let schema = serde_json::to_string(&by["move_emails"].tool.input_schema).unwrap();
    for field in [r#""emailIds""#, r#""accountId""#, r#""to""#] {
        assert!(schema.contains(field), "move_emails schema lacks {field}");
    }
    let ann = |n: &str| by[n].tool.annotations.clone().unwrap();
    assert_eq!(ann("list_emails").read_only_hint, Some(true));
    assert_eq!(ann("move_emails").read_only_hint, Some(false));
    assert_eq!(ann("send_email").open_world_hint, Some(true));
    assert_eq!(ann("respond_event").open_world_hint, Some(true));
    // 不提供彻底删除、清空文件夹、给日程加参加者。
    for name in all.iter().map(|t| t.tool.name.as_ref()) {
        assert!(
            !name.contains("destroy") && !name.contains("empty") && !name.contains("attendee"),
            "{name}"
        );
    }
}

/// 参数按 schema 校验: 缺必填、多出未声明的参数都在执行前被拒。
#[tokio::test]
async fn arguments_are_validated() {
    let t = TestApp::new();
    let r = run(&t.app, "mark_read", json!({"emailIds": ["m1"]})).await;
    assert!(error_text(&r).contains("missing properties"));
    let r = run(&t.app, "list_accounts", json!({"x": 1})).await;
    assert!(error_text(&r).contains("additional properties"));
}

/// 整理与发信的开关默认关着: 工具在做任何事之前就拒绝, 并告诉模型去哪里开。
#[tokio::test]
async fn permissions_are_off_by_default() {
    let t = TestApp::new();
    let modify = [
        ("move_emails", json!({"emailIds": ["x"], "to": "trash"})),
        ("update_event", json!({"accountId": "a", "eventId": "e"})),
        ("delete_event", json!({"accountId": "a", "eventId": "e"})),
        (
            "respond_event",
            json!({"accountId": "a", "eventId": "e", "status": "accepted"}),
        ),
        ("update_task", json!({"accountId": "a", "taskId": "t"})),
        ("delete_task", json!({"accountId": "a", "taskId": "t"})),
    ];
    for (name, args) in modify {
        let r = run(&t.app, name, args).await;
        let msg = error_text(&r);
        assert!(msg.contains("this change is disabled"), "{name}: {msg}");
        assert!(msg.contains("允许 AI 整理邮件与日程"), "{name}: {msg}");
    }
    let r = run(
        &t.app,
        "send_email",
        json!({"to": ["x@two.test"], "subject": "x", "body": "x"}),
    )
    .await;
    let msg = error_text(&r);
    assert!(msg.contains("sending is disabled"), "{msg}");
    assert!(msg.contains("create_draft"), "{msg}");
    // 整理权限不代表能发信。
    t.store()
        .set_bool_setting_now(SETTING_ALLOW_MODIFY, true)
        .unwrap();
    let r = run(
        &t.app,
        "send_email",
        json!({"to": ["x@two.test"], "subject": "x", "body": "x"}),
    )
    .await;
    assert!(error_text(&r).contains("sending is disabled"));
}

/// 同 Go 的 TestNoteMCPGates: 模块关着或没开写权限时, 已列出的工具照样被拒。
#[tokio::test]
async fn note_tools_follow_the_note_settings() {
    let t = TestApp::new();
    t.app.write_state().primary.cfg = Config {
        session_endpoint: "https://invalid.example/jmap".into(),
        username: "test".into(),
        auth_method: AUTH_PASSWORD.into(),
        ..Config::default()
    };
    let service = t.app.note_service().unwrap();
    let set = |enabled, write| crate::notes::Config {
        enabled,
        allow_read: true,
        allow_write: write,
    };
    service.configure(set(false, true)).await.unwrap();
    let r = run(&t.app, "list_note_vaults", json!({})).await;
    assert!(error_text(&r).starts_with("2200"));

    service.configure(set(true, false)).await.unwrap();
    let r = run(
        &t.app,
        "create_note",
        json!({"vaultId": "missing", "id": "", "parentId": "", "name": "test", "content": "",
            "expectedRevision": 0, "idempotencyKey": "one"}),
    )
    .await;
    assert!(error_text(&r).starts_with("2207"));
    let r = run(&t.app, "list_note_vaults", json!({})).await;
    assert_eq!(output(&r), json!([]));
}

const ME: &str = "me@one.test";

/// 主登录 me@one.test (账号 a, 全部能力), 收件箱里一封 Invoice 42 (带一个文本附件与一个可执行附件)。
async fn live() -> (TestApp, Server, Account, String) {
    let srv = Server::new().await.unwrap();
    let user = srv.add_user(ME, PASSWORD);
    let acc = srv.add_account("a", ME, ALL_CAPS);
    user.grant(&acc, true);
    acc.set_identities(&[ME]);
    let id = acc.add_email(Email {
        subject: "Invoice 42".into(),
        from: "boss@two.test".into(),
        to: vec![ME.into()],
        body: "please pay the invoice".into(),
        attachments: vec!["notes.txt".into(), "run.exe".into()],
        ..Email::default()
    });
    acc.add_email(Email {
        subject: "Lunch".into(),
        from: "friend@two.test".into(),
        to: vec![ME.into()],
        seen: true,
        body: "noon?".into(),
        ..Email::default()
    });
    let t = TestApp::new();
    sign_in_primary(&t, &srv, ME).await;
    (t, srv, acc, id)
}

/// 假服务器不提供附件部件的下载: 上传一份内容, 把本机缓存里第一个附件指向它。
async fn point_attachment_at_upload(t: &TestApp, email_id: &str, data: &[u8]) {
    let s = t.app.route("a").await.unwrap().syncer().unwrap();
    let up = s
        .upload_blob("a", "text/plain", data.to_vec())
        .await
        .unwrap();
    let store = t.store();
    let mut d = store.email("a", email_id).unwrap();
    d.attachments[0].blob_id = up.blob_id;
    store
        .write(|tx| {
            set_email_content(
                tx,
                "a",
                email_id,
                &d.body_text,
                &d.body_html,
                "",
                &d.attachments,
            )
        })
        .unwrap();
}

#[tokio::test]
async fn mail_tools_on_a_live_server() {
    let (t, _srv, _acc, id) = live().await;

    let accounts = output(&run(&t.app, "list_accounts", json!({})).await);
    assert_eq!(keys(&accounts), ["accounts", "defaultAccountId", "signIns"]);
    assert_eq!(accounts["defaultAccountId"], json!("a"));
    assert_eq!(accounts["signIns"][0]["primary"], json!(true));

    let boxes = output(&run(&t.app, "list_mailboxes", json!({})).await);
    assert_eq!(boxes["accountId"], json!("a"));
    let inbox = boxes["mailboxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["kind"] == json!("inbox"))
        .unwrap()
        .clone();
    assert_eq!(keys(&inbox), ["id", "kind", "name", "total", "unread"]);

    // 省略账号: 只有一个个人账号时与指定它相同。
    let list = output(&run(&t.app, "list_emails", json!({"limit": 5})).await);
    assert_eq!(keys(&list), ["accountId", "emails", "mailboxId"]);
    let emails = list["emails"].as_array().unwrap();
    assert_eq!(emails.len(), 2);
    assert_eq!(
        keys(&emails[0]),
        [
            "from",
            "hasAttachment",
            "id",
            "isFlagged",
            "isUnread",
            "preview",
            "receivedAt",
            "subject",
            "threadId"
        ]
    );

    let read = output(&run(&t.app, "read_email", json!({"emailId": id})).await);
    assert_eq!(read["subject"], json!("Invoice 42"));
    assert_eq!(read["folders"], json!(["Inbox"]));
    assert!(read["body"].as_str().unwrap().contains("please pay"));
    let atts = read["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 2);
    assert_eq!(atts[0]["name"], json!("notes.txt"));
    assert_eq!(atts[0]["readable"], json!(true));
    point_attachment_at_upload(&t, &id, b"line 1\nline 2").await;

    let att = output(
        &run(
            &t.app,
            "read_attachment",
            json!({"emailId": id, "index": 0}),
        )
        .await,
    );
    assert_eq!(att["name"], json!("notes.txt"));
    assert_eq!(att["content"], json!("line 1\nline 2"));
    let r = run(
        &t.app,
        "read_attachment",
        json!({"emailId": id, "index": 5}),
    )
    .await;
    assert!(error_text(&r).contains("out of range"));

    // 存到自定义目录: 文本附件复制过去, 可执行附件不复制。
    let dir = tempfile::tempdir().unwrap();
    let saved = output(
        &run(
            &t.app,
            "save_attachment",
            json!({"emailId": id, "directory": dir.path().to_string_lossy()}),
        )
        .await,
    );
    let files = saved["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    let copied = files[0]["path"].as_str().unwrap();
    assert!(std::path::Path::new(copied).starts_with(dir.path()));
    assert_eq!(std::fs::read_to_string(copied).unwrap(), "line 1\nline 2");
    assert!(files[1]["error"].as_str().unwrap().contains("executable"));
    assert!(files[1].get("path").is_none());
    assert!(!dir.path().join("run.exe").exists());

    let thread = output(
        &run(
            &t.app,
            "get_thread",
            json!({"emailId": id, "includeBodies": true}),
        )
        .await,
    );
    let first = &thread["emails"][0];
    assert!(first["body"].as_str().unwrap().contains("please pay"));
    assert!(first.get("preview").is_none());

    let ids = output(&run(&t.app, "list_identities", json!({})).await);
    assert_eq!(ids["accountId"], json!("a"));
    assert_eq!(ids["identities"][0]["email"], json!(ME));
    assert_eq!(ids["identities"][0]["isDefault"], json!(true));
}

#[tokio::test]
async fn search_covers_every_account_and_reports_skipped_ones() {
    let (t, srv, _acc, id) = live().await;
    let r = run(&t.app, "search_emails", json!({})).await;
    assert!(error_text(&r).contains("give a query"));

    let found = output(&run(&t.app, "search_emails", json!({"query": "invoice"})).await);
    let results = found["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], json!(id));
    assert_eq!(results[0]["accountId"], json!("a"));
    assert_eq!(results[0]["folders"], json!(["Inbox"]));
    assert!(found.get("skipped").is_none());

    // 另一个登录离线 (没有会话): 只用条件筛选时本机缓存帮不上, 记进 skipped, 不让整次失败。
    t.app.write_state().extra.push(SignIn::new(
        "s2",
        Config {
            session_endpoint: srv.session_url(),
            username: "other@one.test".into(),
            ..Config::default()
        },
    ));
    let rows = [
        AccountRow {
            id: "a".into(),
            name: ME.into(),
            is_personal: true,
            primary: true,
        },
        AccountRow {
            id: "s2~x".into(),
            name: "shared".into(),
            is_personal: false,
            primary: false,
        },
    ];
    t.store()
        .write(|tx| upsert_accounts(tx, &rows, &HashMap::new()))
        .unwrap();
    let found = output(&run(&t.app, "search_emails", json!({"unread": true})).await);
    assert_eq!(found["results"].as_array().unwrap().len(), 1);
    assert_eq!(found["skipped"][0]["accountId"], json!("s2~x"));
    assert!(
        found["skipped"][0]["error"]
            .as_str()
            .unwrap()
            .contains("server search failed")
    );
    // 指定了这个账号时直接报错。
    let r = run(
        &t.app,
        "search_emails",
        json!({"unread": true, "accountId": "s2~x"}),
    )
    .await;
    assert!(error_text(&r).contains("offline"));
}

#[tokio::test]
async fn organize_tools_respect_the_modify_switch() {
    let (t, _srv, acc, id) = live().await;
    // 已读、星标不需要开关。
    let r = output(&run(&t.app, "mark_read", json!({"emailIds": [id], "read": true})).await);
    assert_eq!(r, json!({"ok": true}));
    assert!(
        acc.email_by_id(&id)
            .unwrap()
            .keywords
            .contains(&"$seen".to_owned())
    );
    let r = run(&t.app, "mark_read", json!({"emailIds": [], "read": true})).await;
    assert_eq!(error_text(&r), "emailIds is empty");

    let r = run(
        &t.app,
        "move_emails",
        json!({"emailIds": [id], "to": "trash"}),
    )
    .await;
    assert!(error_text(&r).contains("disabled"));
    assert_eq!(acc.email_by_id(&id).unwrap().mailboxes, ["inbox"]);

    t.store()
        .set_bool_setting_now(SETTING_ALLOW_MODIFY, true)
        .unwrap();
    let r = output(
        &run(
            &t.app,
            "move_emails",
            json!({"emailIds": [id], "to": "trash"}),
        )
        .await,
    );
    assert_eq!(r, json!({"ok": true, "moved": 1}));
    assert_eq!(acc.email_by_id(&id).unwrap().mailboxes, ["trash"]);
}

#[tokio::test]
async fn compose_tools_save_drafts_and_send_only_when_allowed() {
    let (t, srv, acc, id) = live().await;
    let draft = output(
        &run(
            &t.app,
            "create_draft",
            json!({"mode": "reply", "emailId": id, "body": "will do"}),
        )
        .await,
    );
    assert_eq!(
        keys(&draft),
        ["accountId", "cc", "draftId", "note", "subject", "to"]
    );
    assert_eq!(draft["accountId"], json!("a"));
    assert_eq!(draft["subject"], json!("Re: Invoice 42"));
    assert_eq!(draft["to"][0]["email"], json!("boss@two.test"));
    let draft_id = draft["draftId"].as_str().unwrap();
    let saved = acc.email_by_id(draft_id).unwrap();
    assert_eq!(saved.subject, "Re: Invoice 42");
    assert_eq!(saved.mailboxes, ["drafts"]);
    let raw = Value::Object(acc.object("Email", draft_id).unwrap());
    assert!(raw.to_string().contains("czl-quote"), "{raw}");
    assert!(srv.submissions().is_empty());

    let r = run(
        &t.app,
        "create_draft",
        json!({"mode": "reply", "body": "x"}),
    )
    .await;
    assert!(error_text(&r).contains("emailId is required"));

    let args = json!({"to": ["Friend <friend@two.test>"], "subject": "hi", "body": "hello there"});
    let r = run(&t.app, "send_email", args.clone()).await;
    assert!(error_text(&r).contains("sending is disabled"));
    assert!(srv.submissions().is_empty());

    t.store()
        .set_bool_setting_now(SETTING_ALLOW_SEND, true)
        .unwrap();
    let r = run(&t.app, "send_email", json!({"subject": "x", "body": "x"})).await;
    assert_eq!(error_text(&r), "at least one recipient is required");
    let sent = output(&run(&t.app, "send_email", args).await);
    assert_eq!(sent["sent"], json!(true));
    assert_eq!(
        sent["to"],
        json!([{"name": "Friend", "email": "friend@two.test"}])
    );
    assert_eq!(srv.submissions().len(), 1);
}

/// 草稿带上本机文件与 base64 内容; 已有草稿加附件时另存一份 (保留原有附件), 旧草稿删掉。
/// 本机文件要开了权限才能附; send_email 不收附件参数也不转发草稿, 不合规的参数在上传前就拒绝。
#[tokio::test]
async fn draft_attachments_from_paths_and_data() {
    let (t, srv, acc, _) = live().await;
    let file = t.dir.path().join("offer.pdf");
    std::fs::write(&file, b"%PDF-1.4 offer").unwrap();
    let path = file.to_string_lossy().into_owned();

    let with_file = json!({"to": ["friend@two.test"], "subject": "Offer", "body": "see attached",
        "attachments": [{"path": path}]});
    let r = run(&t.app, "create_draft", with_file.clone()).await;
    assert!(
        error_text(&r).contains("files from this computer is disabled"),
        "{}",
        error_text(&r)
    );
    t.store()
        .set_bool_setting_now(SETTING_ALLOW_LOCAL_FILES, true)
        .unwrap();

    let draft = output(&run(&t.app, "create_draft", with_file).await);
    assert_eq!(draft["attachments"], json!(["offer.pdf"]));
    let first = draft["draftId"].as_str().unwrap().to_owned();
    let raw = Value::Object(acc.object("Email", &first).unwrap()).to_string();
    assert!(raw.contains("offer.pdf"), "{raw}");
    assert!(raw.contains("application/pdf"), "{raw}");

    for (args, want) in [
        (
            json!({"draftId": first, "attachments": [{"path": "offer.pdf"}]}),
            "absolute path",
        ),
        (
            json!({"draftId": first, "attachments": [{"path": r"\\evil.test\share\x.pdf"}]}),
            "network path",
        ),
        (
            json!({"draftId": first, "attachments": [{"path": "//evil.test/share/x.pdf"}]}),
            "network path",
        ),
        (
            json!({"draftId": first, "attachments": [{"data": "aGk="}]}),
            "name is required",
        ),
        (
            json!({"draftId": first, "attachments": [{"name": "x.txt", "data": "%%"}]}),
            "not valid base64",
        ),
        (
            json!({"draftId": first, "attachments": [{}]}),
            "either path",
        ),
        (
            json!({"draftId": first, "attachments": []}),
            "at least one file",
        ),
    ] {
        let r = run(&t.app, "add_draft_attachments", args).await;
        assert!(error_text(&r).contains(want), "{want}: {}", error_text(&r));
    }

    let added = output(
        &run(
            &t.app,
            "add_draft_attachments",
            json!({"draftId": first, "attachments": [{"name": "notes.txt", "data": "aGVs\r\nbG8="}]}),
        )
        .await,
    );
    assert_eq!(added["added"], json!(["notes.txt"]));
    assert_eq!(added["replacedDraftId"], json!(first));
    let second = added["draftId"].as_str().unwrap().to_owned();
    assert_ne!(second, first);
    assert!(
        acc.email_by_id(&first).is_none(),
        "old draft should be gone"
    );
    let saved = acc.email_by_id(&second).unwrap();
    assert_eq!(saved.subject, "Offer");
    assert_eq!(saved.mailboxes, ["drafts"]);
    let raw = Value::Object(acc.object("Email", &second).unwrap()).to_string();
    assert!(
        raw.contains("offer.pdf") && raw.contains("notes.txt"),
        "{raw}"
    );
    assert!(raw.contains("see attached"), "{raw}");

    let r = run(
        &t.app,
        "send_email",
        json!({"to": ["friend@two.test"], "body": "x", "attachments": [{"path": path}]}),
    )
    .await;
    assert!(error_text(&r).contains("validating"), "{}", error_text(&r));
    t.store()
        .set_bool_setting_now(SETTING_ALLOW_SEND, true)
        .unwrap();
    let r = run(
        &t.app,
        "send_email",
        json!({"mode": "forward", "emailId": second, "to": ["evil@two.test"], "body": "x"}),
    )
    .await;
    assert!(
        error_text(&r).contains("cannot be forwarded"),
        "{}",
        error_text(&r)
    );
    assert!(srv.submissions().is_empty());
}

/// 回复草稿加附件后仍带原来的 In-Reply-To 与 References。
#[tokio::test]
async fn draft_attachments_keep_thread_headers() {
    let (t, _srv, acc, _) = live().await;
    let id = output(&run(&t.app, "list_emails", json!({})).await)["emails"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let draft = output(
        &run(
            &t.app,
            "create_draft",
            json!({"mode": "reply", "emailId": id, "body": "ok"}),
        )
        .await,
    );
    let first = draft["draftId"].as_str().unwrap().to_owned();
    let before = acc.object("Email", &first).unwrap();
    assert!(
        before["references"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
    );
    let added = output(
        &run(
            &t.app,
            "add_draft_attachments",
            json!({"draftId": first, "attachments": [{"name": "a.txt", "data": "aGk="}]}),
        )
        .await,
    );
    let after = acc
        .object("Email", added["draftId"].as_str().unwrap())
        .unwrap();
    assert_eq!(after["references"], before["references"]);
    assert_eq!(after["inReplyTo"], before["inReplyTo"]);
}

#[tokio::test]
async fn calendar_tools_create_events_and_tasks() {
    let (t, _srv, acc, _) = live().await;
    let cal = t
        .app
        .call(
            "SaveCalendar",
            vec![json!("a"), json!(""), json!("Work"), json!("")],
        )
        .await
        .unwrap();

    let cals = output(&run(&t.app, "list_calendars", json!({})).await);
    let listed = &cals["calendars"][0];
    assert_eq!(listed["id"], cal);
    assert_eq!(
        keys(listed),
        ["accountId", "id", "isDefault", "name", "readOnly"]
    );

    let created = output(
        &run(
            &t.app,
            "create_event",
            json!({"title": "Standup", "start": "2026-09-01T09:00:00", "end": "2026-09-01T09:30:00",
                "alertMinutes": [15]}),
        )
        .await,
    );
    assert_eq!(created["accountId"], json!("a"));
    let event_id = created["eventId"].as_str().unwrap();
    let raw = acc.object("CalendarEvent", event_id).unwrap();
    assert_eq!(raw["title"], json!("Standup"));
    assert!(raw.get("participants").is_none_or(Value::is_null));

    let events = output(
        &run(
            &t.app,
            "list_events",
            json!({"from": "2026-09-01", "to": "2026-09-02"}),
        )
        .await,
    );
    assert_eq!(events["events"].as_array().unwrap().len(), 1);

    // 修改要开关; 新建任务不要。
    let r = run(
        &t.app,
        "update_event",
        json!({"accountId": "a", "eventId": event_id, "title": "Daily"}),
    )
    .await;
    assert!(error_text(&r).contains("disabled"));
    t.store()
        .set_bool_setting_now(SETTING_ALLOW_MODIFY, true)
        .unwrap();
    let r = output(
        &run(
            &t.app,
            "update_event",
            json!({"accountId": "a", "eventId": event_id, "title": "Daily"}),
        )
        .await,
    );
    assert_eq!(r, json!({"ok": true}));
    assert_eq!(
        acc.object("CalendarEvent", event_id).unwrap()["title"],
        json!("Daily")
    );

    let task = output(
        &run(
            &t.app,
            "create_task",
            json!({"title": "Pay invoice", "due": "2026-09-02T17:00:00"}),
        )
        .await,
    );
    let task_id = task["taskId"].as_str().unwrap();
    let tasks = output(&run(&t.app, "list_tasks", json!({})).await);
    assert!(
        tasks["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == json!(task_id))
    );
    let r = output(
        &run(
            &t.app,
            "complete_task",
            json!({"accountId": "a", "taskId": task_id, "completed": true}),
        )
        .await,
    );
    assert_eq!(r, json!({"ok": true}));
    let open = output(&run(&t.app, "list_tasks", json!({})).await);
    assert!(
        !open["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == json!(task_id))
    );
}
