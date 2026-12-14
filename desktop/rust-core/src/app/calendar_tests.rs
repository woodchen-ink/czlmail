//! 日历、待办、通讯录、网盘的写操作端到端 (对应 Go 的 TestIntegrationPIMWrites 与 TestIntegrationContactPatch):
//! 在进程内的假 JMAP 服务器上经 `App::call` 建、改、删, 断言服务器上的原文与返回的 JSON。

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{
    state::{ServerQuery, Session},
    testing::TestApp,
};
use crate::{
    AppResult,
    jmap::Client,
    jmaptest::{ALL_CAPS, Account, BasicAuth, Server},
    syncer::Syncer,
};

/// 只带同步器的会话 (会话任务的真实实现在别处)。
struct SyncerSession(Arc<Syncer>);

#[async_trait]
impl Session for SyncerSession {
    fn stop(&self) {}
    fn syncer(&self) -> Option<Arc<Syncer>> {
        Some(Arc::clone(&self.0))
    }
    async fn fill_mailbox_page(&self, _: &str, _: &str, _: usize, _: usize) -> AppResult<()> {
        Ok(())
    }
    async fn fill_unread_page(&self, _: &str, _: &[String], _: usize, _: usize) -> AppResult<()> {
        Ok(())
    }
    async fn ensure_email(&self, _: &str, _: &str) -> AppResult<bool> {
        Ok(false)
    }
    async fn search_server(
        &self,
        _: &str,
        _: &[ServerQuery],
        _: &[String],
        _: usize,
    ) -> AppResult<Vec<String>> {
        Ok(Vec::new())
    }
}

struct Env {
    t: TestApp,
    server: Server,
    acc: Account,
    syncer: Arc<Syncer>,
}

const USER: &str = "me@example.org";

async fn env() -> Env {
    let server = Server::new().await.unwrap();
    let user = server.add_user(USER, "pw");
    let acc = server.add_account("a", USER, ALL_CAPS);
    user.grant(&acc, true);
    let client = Client::connect(&server.session_url(), Arc::new(BasicAuth::new(USER, "pw")))
        .await
        .unwrap();
    let t = TestApp::new();
    t.set_sign_ins(&server.session_url(), USER, &[]);
    let syncer = Arc::new(Syncer::new(client, t.store()));
    syncer.sync_account("a").await.unwrap();
    t.app
        .attach_session("", Arc::new(SyncerSession(Arc::clone(&syncer))))
        .unwrap();
    Env {
        t,
        server,
        acc,
        syncer,
    }
}

impl Env {
    async fn call(&self, method: &str, args: Vec<Value>) -> Value {
        match self.t.app.call(method, args).await {
            Ok(v) => v,
            Err(err) => panic!("{method}: {err}"),
        }
    }

    fn object(&self, typ: &str, id: &str) -> Value {
        Value::Object(self.acc.object(typ, id).unwrap_or_default())
    }
}

#[tokio::test]
async fn calendar_writes() {
    let e = env().await;
    let cal = e
        .call(
            "SaveCalendar",
            vec![
                json!("a"),
                json!(""),
                json!("czlmail-test 日历"),
                json!("#5E7E80"),
            ],
        )
        .await;
    let cal = cal.as_str().unwrap().to_owned();
    assert!(!cal.is_empty());
    assert_eq!(e.object("Calendar", &cal)["color"], json!("#5E7E80"));
    // 保存后同步器已增量同步, 本机能列出。
    let cals = e.call("ListCalendars", vec![]).await;
    assert!(
        cals.as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == json!(cal))
    );

    let id = e
        .call(
            "SaveEvent",
            vec![json!({
                "accountId": "a", "calendarId": cal, "title": "czlmail-test 周会", "location": "会议室",
                "start": "2031-03-03T10:00:00", "end": "2031-03-03T11:00:00", "timeZone": "Asia/Shanghai",
                "recurrence": {"frequency": "weekly", "byDay": ["mo"], "count": 4},
                "alertMinutes": [15], "attendees": null,
            })],
        )
        .await;
    let id = id.as_str().unwrap().to_owned();
    let raw = e.object("CalendarEvent", &id);
    assert_eq!(raw["@type"], json!("Event"));
    assert_eq!(raw["recurrenceRule"]["count"], json!(4));
    assert!(
        raw.get("recurrenceRules").is_none(),
        "plural rule must not be written"
    );
    assert!(raw.get("participants").is_none());
    assert_eq!(raw["alerts"]["a1"]["trigger"]["offset"], json!("-PT15M"));

    let range = || {
        vec![
            json!("2031-03-01T00:00:00+08:00"),
            json!("2031-04-01T00:00:00+08:00"),
        ]
    };
    let count = |v: &Value| {
        v.as_array()
            .unwrap()
            .iter()
            .filter(|o| o["eventId"] == json!(id))
            .count()
    };
    assert_eq!(count(&e.call("ListEvents", range()).await), 4);

    // 删掉其中一次: 事件还没有 recurrenceOverrides 时整体写入。
    e.t.app
        .call(
            "DeleteEvent",
            vec![
                json!("a"),
                json!(id),
                json!("2031-03-10T10:00:00"),
                json!("this"),
            ],
        )
        .await
        .unwrap();
    let patch = e
        .server
        .calls_to("CalendarEvent/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert!(
        patch["update"][&id].get("recurrenceOverrides").is_some(),
        "{patch}"
    );
    // 再改一次: 已有时按路径补丁。
    e.t.app
        .call(
            "SaveEvent",
            vec![json!({
                "accountId": "a", "id": id, "title": "czlmail-test 改期", "start": "2031-03-18T15:00:00",
                "end": "2031-03-18T16:00:00", "timeZone": "Asia/Shanghai", "scope": "this",
                "recurrenceId": "2031-03-17T10:00:00",
            })],
        )
        .await
        .unwrap();
    let patch = e
        .server
        .calls_to("CalendarEvent/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert!(
        patch["update"][&id]
            .get("recurrenceOverrides/2031-03-17T10:00:00")
            .is_some(),
        "{patch}"
    );
    assert_eq!(count(&e.call("ListEvents", range()).await), 3);

    let d = e.call("GetEvent", vec![json!("a"), json!(id)]).await;
    assert_eq!(d["location"], json!("会议室"));
    assert_eq!(d["alertMinutes"], json!([15]));
    assert_eq!(d["recurrence"]["frequency"], json!("weekly"));
    assert_eq!(d["isOrganizer"], json!(true));

    // 拖动改期: 按事件自己的时区写回。
    e.t.app
        .call(
            "MoveEvent",
            vec![
                json!("a"),
                json!(id),
                json!(""),
                json!(super::calendar_support::local_text(
                    &crate::pim::parse_local_in(
                        "2031-03-03T12:00:00",
                        &jiff::tz::TimeZone::get("Asia/Shanghai").unwrap()
                    )
                    .unwrap()
                )),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        e.object("CalendarEvent", &id)["start"],
        json!("2031-03-03T12:00:00")
    );

    // 参加者: 组织者只标 owner, 受邀者 needs-action; 服务器发邀请。
    let ev = e
        .call(
            "SaveEvent",
            vec![json!({
                "accountId": "a", "calendarId": cal, "title": "czlmail-test 线上会",
                "start": "2031-04-02T10:00:00", "end": "2031-04-02T11:00:00",
                "virtualLocation": "https://meet.example.com/abc", "alertMinutes": [10, 60],
                "attendees": [{"name": "测试", "email": "guest@example.com"}, {"email": "GUEST@example.com"}],
            })],
        )
        .await;
    let ev = ev.as_str().unwrap().to_owned();
    let set = e
        .server
        .calls_to("CalendarEvent/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert_eq!(set["sendSchedulingMessages"], json!(true));
    let raw = e.object("CalendarEvent", &ev);
    let parts = raw["participants"].as_object().unwrap();
    assert_eq!(parts.len(), 2);
    assert!(parts.values().any(|p| p["roles"] == json!({"owner": true})));
    assert_eq!(
        raw["organizerCalendarAddress"],
        json!(format!("mailto:{USER}"))
    );
    let d = e.call("GetEvent", vec![json!("a"), json!(ev)]).await;
    assert_eq!(d["virtualLocation"], json!("https://meet.example.com/abc"));
    assert_eq!(d["alertMinutes"], json!([10, 60]));
    assert_eq!(d["isOrganizer"], json!(true));
    assert_eq!(d["participants"].as_array().unwrap().len(), 2);
    // 只改提醒 (参加者 null) 不碰参加者。
    e.call(
        "SaveEvent",
        vec![
            json!({"accountId": "a", "id": ev, "title": "x", "start": "2031-04-02T10:00:00",
            "end": "2031-04-02T11:00:00", "alertMinutes": [5]}),
        ],
    )
    .await;
    let set = e
        .server
        .calls_to("CalendarEvent/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert!(set["update"][&ev].get("participants").is_none());
    assert!(set.get("sendSchedulingMessages").is_none());
    // 自己是组织者, 回复邀请报 2108。
    let err =
        e.t.app
            .call(
                "RespondEvent",
                vec![json!("a"), json!(ev), json!("accepted")],
            )
            .await
            .unwrap_err();
    assert_eq!(err.code, 2108);
    let err =
        e.t.app
            .call("RespondEvent", vec![json!("a"), json!(ev), json!("maybe")])
            .await
            .unwrap_err();
    assert_eq!(err.code, 2107);
    // 有参加者的事件删除时让服务器发取消通知。
    e.call(
        "DeleteEvent",
        vec![json!("a"), json!(ev), json!(""), json!("all")],
    )
    .await;
    let set = e
        .server
        .calls_to("CalendarEvent/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert_eq!(set["sendSchedulingMessages"], json!(true));
    assert!(e.acc.object("CalendarEvent", &ev).is_none());

    // 校验。
    for (input, code) in [
        (json!({"accountId": "a", "title": " "}), 2101),
        (
            json!({"accountId": "a", "title": "x", "start": "x", "end": "y"}),
            2102,
        ),
        (
            json!({"accountId": "a", "title": "x", "start": "2031-01-02T00:00:00", "end": "2031-01-01T00:00:00"}),
            2103,
        ),
        (
            json!({"accountId": "a", "title": "x", "start": "2031-01-01T00:00:00", "end": "2031-01-01T01:00:00"}),
            2104,
        ),
    ] {
        let err = e.t.app.call("SaveEvent", vec![input]).await.unwrap_err();
        assert_eq!(err.code, code);
    }

    e.call(
        "SetCalendarVisible",
        vec![json!("a"), json!(cal), json!(false)],
    )
    .await;
    assert_eq!(e.object("Calendar", &cal)["isVisible"], json!(false));
    e.call("DeleteCalendar", vec![json!("a"), json!(cal)]).await;
    assert!(e.acc.object("Calendar", &cal).is_none());
}

#[tokio::test]
async fn task_writes() {
    let e = env().await;
    let cal = e
        .call(
            "SaveCalendar",
            vec![json!("a"), json!(""), json!("清单"), json!("")],
        )
        .await;
    let cal = cal.as_str().unwrap().to_owned();
    assert!(e.object("Calendar", &cal).get("color").is_none());
    let task = e
        .call(
            "SaveTask",
            vec![
                json!({"accountId": "a", "calendarId": cal, "title": "czlmail-test 任务",
                "due": "2031-04-01T18:00:00", "priority": 1}),
            ],
        )
        .await;
    let task = task.as_str().unwrap().to_owned();
    let raw = e.object("CalendarEvent", &task);
    assert_eq!(raw["@type"], json!("Task"));
    assert_eq!(raw["progress"], json!("needs-action"));
    assert_eq!(raw["percentComplete"], json!(0));
    let set = e
        .server
        .calls_to("CalendarEvent/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert_eq!(set["sendSchedulingMessages"], json!(false));

    e.call(
        "SetTaskCompleted",
        vec![json!("a"), json!(task), json!(true)],
    )
    .await;
    let tasks = e.call("ListTasks", vec![]).await;
    let t = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == json!(task))
        .unwrap()
        .clone();
    assert_eq!(t["completed"], json!(true));
    assert_eq!(t["due"], json!("2031-04-01T18:00:00"));
    // 任务不出现在日程里。
    let occ = e
        .call(
            "ListEvents",
            vec![
                json!("2031-03-25T00:00:00+08:00"),
                json!("2031-04-05T00:00:00+08:00"),
            ],
        )
        .await;
    assert!(
        occ.as_array()
            .is_none_or(|l| l.iter().all(|o| o["eventId"] != json!(task)))
    );

    e.call(
        "SetTaskProgress",
        vec![json!("a"), json!(task), json!("in-process")],
    )
    .await;
    assert_eq!(
        e.object("CalendarEvent", &task)["progress"],
        json!("in-process")
    );
    let err =
        e.t.app
            .call(
                "SetTaskProgress",
                vec![json!("a"), json!(task), json!("done")],
            )
            .await
            .unwrap_err();
    assert_eq!(err.code, 2115);
    e.call("DeleteTask", vec![json!("a"), json!(task)]).await;
    assert!(e.acc.object("CalendarEvent", &task).is_none());
}

#[tokio::test]
async fn contact_writes() {
    let e = env().await;
    let book = e
        .call(
            "SaveAddressBook",
            vec![json!("a"), json!(""), json!("通讯录")],
        )
        .await;
    let book = book.as_str().unwrap().to_owned();
    let id = e
        .call(
            "SaveContact",
            vec![json!({
                "accountId": "a", "addressBookId": book, "surname": "czlmail-test 张", "given": "三",
                "organization": "测试公司", "department": "研发部",
                "emails": [{"value": "czlmail-test@example.com", "context": "work"}],
                "phones": [{"value": "+86 138 0000 0000", "feature": "mobile"}],
                "addresses": [{"street": "人民路 1 号", "locality": "上海", "country": "中国", "context": "work"}],
                "anniversaries": [{"kind": "birth", "date": "--05-20"}],
                "keywords": ["客户"],
                "photo": "data:image/png;base64,iVBORw0KGgo=",
            })],
        )
        .await;
    let id = id.as_str().unwrap().to_owned();
    let raw = e.object("ContactCard", &id);
    assert!(raw["uid"].as_str().unwrap().starts_with("urn:uuid:"));
    assert_eq!(raw["version"], json!("1.0"));

    let d = e.call("GetContact", vec![json!("a"), json!(id)]).await;
    assert_eq!(d["displayName"], json!("czlmail-test 张三"));
    assert_eq!(d["department"], json!("研发部"));
    assert_eq!(d["addresses"][0]["locality"], json!("上海"));
    assert_eq!(d["anniversaries"][0]["date"], json!("--05-20"));
    assert_eq!(d["phones"][0]["feature"], json!("mobile"));
    assert_eq!(d["keywords"], json!(["客户"]));
    assert_eq!(
        d["photoUrl"],
        json!(format!("/czl-contact-photo?account=a&id={id}"))
    );

    // 改: 加一个邮箱、去掉组织、改职务、删照片。
    let mut form = d.clone();
    form["emails"]
        .as_array_mut()
        .unwrap()
        .push(json!({"value": "second@example.com"}));
    form["organization"] = json!("");
    form["jobTitle"] = json!("工程师");
    form["photoChanged"] = json!(true);
    form["photo"] = json!("");
    e.call("SaveContact", vec![form]).await;
    let set = e
        .server
        .calls_to("ContactCard/set")
        .last()
        .unwrap()
        .args
        .clone();
    let patch = set["update"][&id].as_object().unwrap().clone();
    // 没改的属性不发。
    for k in ["phones", "addresses", "anniversaries", "keywords", "name"] {
        assert!(!patch.contains_key(k), "untouched {k} sent: {patch:?}");
    }
    let d = e.call("GetContact", vec![json!("a"), json!(id)]).await;
    assert_eq!(d["emails"].as_array().unwrap().len(), 2);
    assert_eq!(d["organization"], json!(""));
    assert_eq!(d["jobTitle"], json!("工程师"));
    assert_eq!(d["photoUrl"], json!(""));

    // 群组: 成员按 uid 存。
    let gid = e
        .call(
            "SaveContact",
            vec![
                json!({"accountId": "a", "addressBookId": book, "kind": "group",
                "given": "czlmail-test 群组", "memberIds": [id]}),
            ],
        )
        .await;
    let gid = gid.as_str().unwrap().to_owned();
    let g = e.call("GetContact", vec![json!("a"), json!(gid)]).await;
    assert_eq!(g["kind"], json!("group"));
    assert_eq!(g["memberIds"], json!([id]));
    let r = e
        .call("SearchRecipients", vec![json!("czlmail-test")])
        .await;
    assert!(!r.as_array().unwrap().is_empty());

    let book2 = e
        .call(
            "SaveAddressBook",
            vec![json!("a"), json!(""), json!("另一个")],
        )
        .await;
    e.call("MoveContacts", vec![json!("a"), json!([id]), book2.clone()])
        .await;
    assert_eq!(
        e.object("ContactCard", &id)["addressBookIds"],
        json!({ book2.as_str().unwrap(): true })
    );
    let err =
        e.t.app
            .call("SaveAddressBook", vec![json!("a"), json!(book), json!(" ")])
            .await
            .unwrap_err();
    assert_eq!(err.code, 2114);
    e.call("DeleteContacts", vec![json!("a"), json!([id, gid])])
        .await;
    assert!(e.acc.object("ContactCard", &id).is_none());
    e.call("DeleteAddressBook", vec![json!("a"), json!(book)])
        .await;
    let set = e
        .server
        .calls_to("AddressBook/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert_eq!(set["onDestroyRemoveContents"], json!(true));
}

/// 对应 Go TestIntegrationContactPatch: 别的客户端建的卡片 (带编辑器不管的属性), 经 GetContact → SaveContact
/// 保存两次, 服务器上的原文里这些属性与条目 key 不丢。
#[tokio::test]
async fn contact_patch_keeps_foreign_properties() {
    let e = env().await;
    let book = e
        .call(
            "SaveAddressBook",
            vec![json!("a"), json!(""), json!("通讯录")],
        )
        .await;
    let card = json!({
        "@type": "Card", "version": "1.0", "uid": "urn:uuid:test-1", "kind": "individual",
        "addressBookIds": {book.as_str().unwrap(): true},
        "name": {"components": [{"kind": "given", "value": "Jana"}, {"kind": "surname", "value": "Nováková"}], "isOrdered": true},
        "emails": {"e0": {"address": "jana@example.cz", "contexts": {"work": true}, "pref": 1}},
        "phones": {"p9": {"number": "+420 1", "features": {"mobile": true, "text": true}}},
        "links": {"w1": {"uri": "https://example.cz", "kind": "contact"}}
    });
    let created = e
        .syncer
        .set_pim(
            "a",
            "ContactCard",
            &serde_json::Map::from_iter([("c".to_owned(), card)]),
            &Default::default(),
            &[],
            &serde_json::Map::new(),
        )
        .await
        .unwrap();
    let id = created["c"].clone();
    for label in ["first", "second"] {
        let mut form = e.call("GetContact", vec![json!("a"), json!(id)]).await;
        form["emails"][0]["label"] = json!(label);
        e.call("SaveContact", vec![form]).await;
    }
    let raw = e.object("ContactCard", &id);
    assert_eq!(raw["emails"]["e0"]["pref"], json!(1));
    assert_eq!(raw["emails"]["e0"]["label"], json!("second"));
    assert_eq!(
        raw["phones"]["p9"]["features"],
        json!({"mobile": true, "text": true})
    );
    assert_eq!(raw["links"]["w1"]["kind"], json!("contact"));
}

#[tokio::test]
async fn file_writes() {
    let e = env().await;
    let name = "czlmail-test-folder";
    e.call("CreateFolder", vec![json!("a"), json!(""), json!(name)])
        .await;
    let n = e.t.store().file_node_by_name("a", "", name).unwrap();
    assert!(n.is_directory);
    e.call(
        "CreateFolder",
        vec![json!("a"), json!(n.id), json!("child")],
    )
    .await;
    e.call(
        "RenameFile",
        vec![json!("a"), json!(n.id), json!(format!("{name}-renamed"))],
    )
    .await;
    let kids = e.call("ListFiles", vec![json!("a"), json!(n.id)]).await;
    let child = kids[0]["id"].as_str().unwrap().to_owned();
    let path = e.call("FilePath", vec![json!("a"), json!(child)]).await;
    assert_eq!(kids.as_array().unwrap().len(), 1);
    assert_eq!(path[0]["name"], json!(format!("{name}-renamed")));

    // 复制、副本、新建文本文件、上传本地目录。
    e.call(
        "CreateTextFile",
        vec![json!("a"), json!(n.id), json!("note")],
    )
    .await;
    e.call("DuplicateFile", vec![json!("a"), json!(child)])
        .await;
    let local = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(local.path().join("sub")).unwrap();
    std::fs::write(local.path().join("sub").join("a.txt"), b"hello").unwrap();
    let count = e
        .call(
            "UploadPaths",
            vec![
                json!("a"),
                json!(n.id),
                json!([local.path().join("sub").to_string_lossy()]),
            ],
        )
        .await;
    assert_eq!(count, json!(1));
    let err =
        e.t.app
            .call("CopyFiles", vec![json!("a"), json!([n.id]), json!(n.id)])
            .await
            .unwrap_err();
    assert_eq!(err.code, 2120, "copying a folder into itself must fail");
    let kids = e.call("ListFiles", vec![json!("a"), json!(n.id)]).await;
    let mut names: Vec<String> = kids
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["child", "child (2)", "note.txt", "sub"]);
    let sub = kids
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == json!("sub"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let inner = e.call("ListFiles", vec![json!("a"), json!(sub)]).await;
    assert_eq!(inner[0]["name"], json!("a.txt"));
    assert_eq!(inner[0]["contentType"], json!("text/plain"));

    // 打开前下载到本地目录 (直接调落地, 不真的拉起系统程序)。
    let file = inner[0]["id"].as_str().unwrap().to_owned();
    let root = tempfile::tempdir().unwrap();
    let local_path = e.t.app.local_file(root.path(), "a", &file).await.unwrap();
    assert_eq!(std::fs::read(&local_path).unwrap(), b"hello");
    assert!(local_path.ends_with("a.txt"));
    let err =
        e.t.app
            .call("SaveFileAs", vec![json!("a"), json!(n.id)])
            .await
            .unwrap_err();
    assert_eq!(err.code, 2121);

    e.call("MoveFiles", vec![json!("a"), json!([sub]), json!("")])
        .await;
    assert_eq!(e.object("FileNode", &sub)["parentId"], json!(null));
    let err =
        e.t.app
            .call("RenameFile", vec![json!("a"), json!(sub), json!("a/b")])
            .await
            .unwrap_err();
    assert_eq!(err.code, 2122);
    e.call(
        "SetFileFavorite",
        vec![json!("a"), json!(n.id), json!(true)],
    )
    .await;
    assert_eq!(
        e.call("FileFavorites", vec![])
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    e.call("DeleteFiles", vec![json!("a"), json!([n.id])]).await;
    let set = e
        .server
        .calls_to("FileNode/set")
        .last()
        .unwrap()
        .args
        .clone();
    assert_eq!(set["onDestroyRemoveChildren"], json!(true));
}
