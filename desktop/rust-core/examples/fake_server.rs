//! 界面冒烟测试用的假 JMAP 服务器 (开发用, 不进正式程序): 启动 `czlmail_core::jmaptest`,
//! 预置两个账号 (个人 + 共享) 的邮件、日历、通讯录、网盘与发件身份, 打印地址与账号密码后常驻。
//!
//! ```text
//! cargo run -p czlmail-core --features test-support --example fake_server
//! ```
//!
//! 第一行输出是 JSON (`{"url":..., "user":..., "password":...}`), 供 `desktop/scripts/ui-smoke` 读取。
//! 数据全是虚构的, 地址一律用保留域名 (example.test / *.invalid), 不会连到外部。

use base64::Engine as _;
use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};

use czlmail_core::jmaptest::{
    ALL_CAPS, Account, CALENDARS, CALENDARS_PARSE, CONTACTS, MAIL, SUBMISSION, Server,
};

const USER: &str = "tester@example.test";
const PASSWORD: &str = "uitest-pass";
const PERSONAL: &str = "a1";
const SHARED: &str = "a2";
/// 第二个用户 (附加登录用), 个人账号 b1。
const USER2: &str = "second@example.test";
const PASSWORD2: &str = "uitest-pass-2";

/// 1x1 的 PNG (内嵌图片、网盘图片)。
const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let server = Server::new().await?;
    let user = server.add_user(USER, PASSWORD);
    let mut caps = ALL_CAPS.to_vec();
    caps.push(CALENDARS_PARSE);
    let personal = server.add_account(PERSONAL, USER, &caps);
    let shared = server.add_account(
        SHARED,
        "shared@example.test",
        &[MAIL, SUBMISSION, CALENDARS, CONTACTS],
    );
    user.grant(&personal, true).grant(&shared, false);

    seed_personal(&server, &personal);
    seed_shared(&shared);

    let user2 = server.add_user(USER2, PASSWORD2);
    let second = server.add_account("b1", USER2, &[MAIL, SUBMISSION]);
    user2.grant(&second, true);
    Mail {
        id: "b-welcome",
        subject: "Welcome to the second login",
        from: ("Admin", "admin@example.test"),
        to: &[USER2],
        text: Some("Mail in the second sign-in."),
        hours_ago: 3,
        ..Mail::default()
    }
    .put(&second);

    println!(
        "{}",
        json!({"url": server.url(), "user": USER, "password": PASSWORD, "user2": USER2, "password2": PASSWORD2})
    );
    eprintln!(
        "fake JMAP server at {} (user {USER} / {PASSWORD})",
        server.url()
    );
    std::future::pending::<()>().await;
    Ok(())
}

fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(PNG_B64)
        .unwrap_or_default()
}

fn ago(hours: i64) -> String {
    let t = Timestamp::now() - hours.hours();
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// 一封邮件的完整 JMAP 对象。
struct Mail<'a> {
    id: &'a str,
    subject: &'a str,
    from: (&'a str, &'a str),
    to: &'a [&'a str],
    mailbox: &'a str,
    hours_ago: i64,
    seen: bool,
    flagged: bool,
    text: Option<&'a str>,
    html: Option<&'a str>,
    /// (blobId, 文件名, 类型, cid)
    attachments: Vec<(&'a str, &'a str, &'a str, Option<&'a str>)>,
    headers: Vec<(&'a str, &'a str)>,
    thread: Option<&'a str>,
    in_reply_to: Option<&'a str>,
}

impl Default for Mail<'_> {
    fn default() -> Self {
        Self {
            id: "",
            subject: "",
            from: ("Alice Example", "alice@example.test"),
            to: &[USER],
            mailbox: "inbox",
            hours_ago: 1,
            seen: false,
            flagged: false,
            text: None,
            html: None,
            attachments: Vec::new(),
            headers: Vec::new(),
            thread: None,
            in_reply_to: None,
        }
    }
}

impl Mail<'_> {
    fn put(self, acc: &Account) {
        let mut body_values = serde_json::Map::new();
        let mut text_body = Vec::new();
        let mut html_body = Vec::new();
        let mut parts = Vec::new();
        if let Some(t) = self.text {
            let p =
                json!({"partId": "1", "type": "text/plain", "charset": "utf-8", "size": t.len()});
            body_values.insert(
                "1".into(),
                json!({"value": t, "isEncodingProblem": false, "isTruncated": false}),
            );
            text_body.push(p.clone());
            if self.html.is_none() {
                html_body.push(p.clone());
            }
            parts.push(p);
        }
        if let Some(h) = self.html {
            let p =
                json!({"partId": "2", "type": "text/html", "charset": "utf-8", "size": h.len()});
            body_values.insert(
                "2".into(),
                json!({"value": h, "isEncodingProblem": false, "isTruncated": false}),
            );
            html_body.push(p.clone());
            if self.text.is_none() {
                text_body.push(p.clone());
            }
            parts.push(p);
        }
        let mut attachments = Vec::new();
        for (i, (blob, name, typ, cid)) in self.attachments.iter().enumerate() {
            let disposition = if cid.is_some() {
                "inline"
            } else {
                "attachment"
            };
            let p = json!({
                "partId": (i + 3).to_string(), "blobId": blob, "type": typ, "name": name,
                "disposition": disposition, "cid": cid.map(|c| format!("<{c}>")), "size": 64,
            });
            attachments.push(p.clone());
            parts.push(p);
        }
        let structure = if parts.len() == 1 {
            parts.remove(0)
        } else {
            json!({"type": "multipart/mixed", "subParts": parts})
        };
        // 预览同服务器: 纯文本, HTML 去掉标签与 <head>。
        let preview: String = match (self.text, self.html) {
            (Some(t), _) => t.to_owned(),
            (None, Some(h)) => strip_tags(h.split("</head>").last().unwrap_or(h)),
            (None, None) => String::new(),
        }
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
        let mut keywords = serde_json::Map::new();
        if self.seen {
            keywords.insert("$seen".into(), true.into());
        }
        if self.flagged {
            keywords.insert("$flagged".into(), true.into());
        }
        let mut mailbox_ids = serde_json::Map::new();
        mailbox_ids.insert(self.mailbox.into(), true.into());
        let at = ago(self.hours_ago);
        let headers: Vec<Value> = self
            .headers
            .iter()
            .map(|(n, v)| json!({"name": n, "value": v}))
            .collect();
        let thread = self
            .thread
            .map_or_else(|| format!("t{}", self.id), str::to_owned);
        acc.put_object(
            "Email",
            self.id,
            json!({
                "blobId": format!("{}-raw", self.id), "threadId": thread,
                "mailboxIds": mailbox_ids, "keywords": keywords, "size": 2048,
                "receivedAt": at, "sentAt": at,
                "from": [{"name": self.from.0, "email": self.from.1}],
                "to": self.to.iter().map(|a| json!({"name": null, "email": a})).collect::<Vec<_>>(),
                "cc": [], "bcc": [], "replyTo": [],
                "subject": self.subject, "preview": preview,
                "hasAttachment": self.attachments.iter().any(|a| a.3.is_none()),
                "messageId": [format!("{}@example.test", self.id)],
                "inReplyTo": self.in_reply_to.map(|r| vec![format!("{r}@example.test")]),
                "references": self.in_reply_to.map(|r| vec![format!("{r}@example.test")]),
                "bodyStructure": structure, "textBody": text_body, "htmlBody": html_body,
                "bodyValues": body_values, "attachments": attachments, "headers": headers,
            }),
        );
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn seed_personal(server: &Server, acc: &Account) {
    // 自建文件夹: 项目 / 项目下的子文件夹 / 收据。
    acc.put_object(
        "Mailbox",
        "projects",
        json!({"name": "Projects", "role": null, "parentId": null, "sortOrder": 10, "isSubscribed": true}),
    );
    acc.put_object(
        "Mailbox",
        "alpha",
        json!({"name": "Alpha", "role": null, "parentId": "projects", "sortOrder": 0, "isSubscribed": true}),
    );
    acc.put_object(
        "Mailbox",
        "receipts",
        json!({"name": "Receipts", "role": null, "parentId": null, "sortOrder": 11, "isSubscribed": true}),
    );
    acc.put_object(
        "Identity",
        &format!("{PERSONAL}-identity"),
        json!({
            "name": "Test User", "email": USER, "replyTo": null, "bcc": null,
            "textSignature": "Test User\nExample Org",
            "htmlSignature": "<p><b>Test User</b><br>Example Org</p>", "mayDelete": false,
        }),
    );

    server.put_blob(PERSONAL, "blob-logo", png());
    server.put_blob(
        PERSONAL,
        "blob-notes-txt",
        b"Meeting notes\nline two\n".to_vec(),
    );
    server.put_blob(
        PERSONAL,
        "blob-report-pdf",
        b"%PDF-1.4\n% fake pdf for ui smoke\n".to_vec(),
    );
    let invite = ics_invite();
    server.put_blob(PERSONAL, "blob-invite", invite.into_bytes());

    Mail {
        id: "html1",
        subject: "Weekly newsletter (HTML)",
        from: ("Newsletter", "news@example.test"),
        html: Some(
            "<html><head><style>.hero{color:#1d4ed8;font-size:20px}</style></head><body>\
             <h1 class=\"hero\">Hello from the newsletter</h1><p>This is <b>HTML</b> content with a \
             <a href=\"https://example.test/read\">link</a>.</p><table border=\"1\"><tr><td>A</td><td>B</td></tr></table>\
             </body></html>",
        ),
        headers: vec![
            ("List-Unsubscribe", " <https://unsubscribe.invalid/u/1>, <mailto:unsubscribe@example.test?subject=unsub>"),
            ("List-Unsubscribe-Post", " List-Unsubscribe=One-Click"),
        ],
        hours_ago: 2,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "cid1",
        subject: "Inline image (cid)",
        from: ("Bob Builder", "bob@example.test"),
        html: Some("<p>Logo below:</p><img src=\"cid:logo@example.test\" alt=\"logo\" width=\"32\" height=\"32\"><p>end</p>"),
        attachments: vec![("blob-logo", "logo.png", "image/png", Some("logo@example.test"))],
        hours_ago: 3,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "remote1",
        subject: "Remote image test",
        from: ("Promo", "promo@example.test"),
        html: Some(
            "<p>Banner:</p><img src=\"https://images.invalid/banner.png\" alt=\"banner\" width=\"300\" height=\"80\"><p>after banner</p>",
        ),
        hours_ago: 4,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "att1",
        subject: "Report with attachments",
        from: ("Carol Writer", "carol@example.test"),
        text: Some("Please find the report and notes attached.\n\nCarol"),
        attachments: vec![
            ("blob-report-pdf", "report.pdf", "application/pdf", None),
            ("blob-notes-txt", "notes.txt", "text/plain", None),
        ],
        hours_ago: 5,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "otp1",
        subject: "Your verification code",
        from: ("Account Security", "security@example.test"),
        text: Some("Your verification code is 482913. It expires in 10 minutes."),
        hours_ago: 6,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "invite1",
        subject: "Invitation: Design review",
        from: ("Dave Planner", "dave@example.test"),
        text: Some("You are invited to the design review."),
        attachments: vec![("blob-invite", "invite.ics", "text/calendar", None)],
        hours_ago: 7,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "plain1",
        subject: "Plain text with line breaks",
        from: ("GitHub", "notifications@example.test"),
        text: Some("Line one\nLine two\n\n  indented line three\n-- \nfooter"),
        hours_ago: 8,
        seen: true,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "zh1",
        subject: "中文邮件 会议纪要",
        from: ("王小明", "wang@example.test"),
        text: Some("大家好，\n附上本周的会议纪要，请查收。\n谢谢"),
        hours_ago: 9,
        ..Mail::default()
    }
    .put(acc);

    // 会话: 三封, 中间一封是自己发出的。
    Mail {
        id: "conv1",
        subject: "Project kickoff",
        from: ("Erin Lead", "erin@example.test"),
        text: Some("Let's kick off the project next week."),
        thread: Some("thread-kickoff"),
        hours_ago: 30,
        seen: true,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "conv2",
        subject: "Re: Project kickoff",
        from: ("Test User", USER),
        to: &["erin@example.test"],
        mailbox: "sent",
        text: Some("Sounds good, Tuesday works."),
        thread: Some("thread-kickoff"),
        in_reply_to: Some("conv1"),
        hours_ago: 28,
        seen: true,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "conv3",
        subject: "Re: Project kickoff",
        from: ("Erin Lead", "erin@example.test"),
        text: Some("Great, see you Tuesday."),
        thread: Some("thread-kickoff"),
        in_reply_to: Some("conv2"),
        hours_ago: 26,
        ..Mail::default()
    }
    .put(acc);

    Mail {
        id: "draft1",
        subject: "Unfinished draft",
        from: ("Test User", USER),
        to: &["frank@example.test"],
        mailbox: "drafts",
        text: Some("Draft body"),
        hours_ago: 40,
        seen: true,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "alpha1",
        subject: "Alpha status",
        mailbox: "alpha",
        text: Some("Alpha is on track."),
        hours_ago: 50,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "receipt1",
        subject: "Receipt #1001",
        from: ("Shop", "shop@example.test"),
        mailbox: "receipts",
        text: Some("Thanks for your order 1001."),
        hours_ago: 60,
        seen: true,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "junk1",
        subject: "You won a prize",
        from: ("Spam", "spam@example.test"),
        mailbox: "junk",
        text: Some("Click here"),
        hours_ago: 70,
        ..Mail::default()
    }
    .put(acc);
    Mail {
        id: "trash1",
        subject: "Old deleted mail",
        mailbox: "trash",
        text: Some("deleted"),
        hours_ago: 80,
        seen: true,
        ..Mail::default()
    }
    .put(acc);

    // 填充: 30 封, 一部分已读、星标, 时间往前排。
    let names = ["Grace", "Heidi", "Ivan", "Judy", "Mallory", "Niaj"];
    for i in 0..30_i64 {
        let id = format!("fill{i}");
        let subject = format!("Filler message {i}");
        let name = names
            .get(usize::try_from(i).unwrap_or(0) % names.len())
            .copied()
            .unwrap_or("X");
        let addr = format!("{}@example.test", name.to_lowercase());
        let body = format!("This is filler message number {i} for scrolling and search.");
        Mail {
            id: &id,
            subject: &subject,
            from: (name, &addr),
            text: Some(&body),
            hours_ago: 100 + i * 5,
            seen: i % 3 != 0,
            flagged: i % 7 == 0,
            ..Mail::default()
        }
        .put(acc);
    }

    seed_calendar(acc, "cal1", "Personal", "#3b82f6");
    seed_contacts(acc, "ab1");
    seed_files(server, acc);
}

fn seed_shared(acc: &Account) {
    for i in 0..5_i64 {
        let id = format!("s{i}");
        let subject = format!("Shared mailbox message {i}");
        let body = format!("Message {i} in the shared mailbox.");
        Mail {
            id: &id,
            subject: &subject,
            from: ("Support Bot", "bot@example.test"),
            to: &["shared@example.test"],
            text: Some(&body),
            hours_ago: 10 + i * 12,
            seen: i > 2,
            ..Mail::default()
        }
        .put(acc);
    }
    acc.put_object(
        "Calendar",
        "scal",
        json!({"name": "Team", "color": "#10b981", "isVisible": true, "isSubscribed": true, "sortOrder": 0}),
    );
    acc.put_object(
        "AddressBook",
        "sab",
        json!({"name": "Team contacts", "sortOrder": 0}),
    );
}

fn local(day_offset: i64, hour: i8) -> String {
    let now = jiff::ZonedDateTime::now();
    let d = now.date() + day_offset.days();
    format!("{d}T{hour:02}:00:00")
}

fn seed_calendar(acc: &Account, id: &str, name: &str, color: &str) {
    acc.put_object(
        "Calendar",
        id,
        json!({"name": name, "color": color, "isVisible": true, "isSubscribed": true, "isDefault": true, "sortOrder": 0}),
    );
    let tz = "Asia/Shanghai";
    let cal = json!({id: true});
    acc.put_object(
        "CalendarEvent",
        "ev1",
        json!({"@type": "Event", "uid": "ev1@example.test", "calendarIds": cal, "title": "Team sync",
               "start": local(0, 10), "timeZone": tz, "duration": "PT1H", "location": "Room 1"}),
    );
    acc.put_object(
        "CalendarEvent",
        "ev2",
        json!({"@type": "Event", "uid": "ev2@example.test", "calendarIds": cal, "title": "Offsite day",
               "start": local(1, 0), "showWithoutTime": true, "duration": "P1D"}),
    );
    acc.put_object(
        "CalendarEvent",
        "ev3",
        json!({"@type": "Event", "uid": "ev3@example.test", "calendarIds": cal, "title": "Weekly 1:1",
               "start": local(-14, 15), "timeZone": tz, "duration": "PT30M",
               "recurrenceRule": {"@type": "RecurrenceRule", "frequency": "weekly"}}),
    );
    acc.put_object(
        "CalendarEvent",
        "task1",
        json!({"@type": "Task", "uid": "task1@example.test", "calendarIds": cal, "title": "Submit expense report",
               "due": local(2, 17), "timeZone": tz, "progress": "needs-action"}),
    );
    acc.put_object(
        "CalendarEvent",
        "task2",
        json!({"@type": "Task", "uid": "task2@example.test", "calendarIds": cal, "title": "Book flights",
               "progress": "in-process"}),
    );
}

fn seed_contacts(acc: &Account, ab: &str) {
    acc.put_object(
        "AddressBook",
        ab,
        json!({"name": "Personal", "isDefault": true, "sortOrder": 0}),
    );
    let people = [
        ("c1", "Alice", "Example", "alice@example.test"),
        ("c2", "Bob", "Builder", "bob@example.test"),
        ("c3", "Carol", "Writer", "carol@example.test"),
    ];
    for (id, given, surname, email) in people {
        acc.put_object(
            "ContactCard",
            id,
            json!({
                "@type": "Card", "version": "1.0", "uid": format!("{id}@example.test"),
                "addressBookIds": {ab: true}, "kind": "individual",
                "name": {"@type": "Name", "components": [
                    {"@type": "NameComponent", "kind": "given", "value": given},
                    {"@type": "NameComponent", "kind": "surname", "value": surname}
                ], "full": format!("{given} {surname}")},
                "emails": {"e1": {"@type": "EmailAddress", "address": email}},
                "phones": {"p1": {"@type": "Phone", "number": "+1 555 0100"}},
            }),
        );
    }
}

fn seed_files(server: &Server, acc: &Account) {
    server.put_blob(PERSONAL, "blob-readme", b"Hello from the drive.\n".to_vec());
    server.put_blob(PERSONAL, "blob-pic", png());
    acc.put_object(
        "FileNode",
        "fdocs",
        json!({"name": "Documents", "parentId": null, "blobId": null, "size": 0}),
    );
    acc.put_object(
        "FileNode",
        "freadme",
        json!({"name": "readme.txt", "parentId": "fdocs", "blobId": "blob-readme", "size": 22, "type": "text/plain"}),
    );
    acc.put_object(
        "FileNode",
        "fpic",
        json!({"name": "pixel.png", "parentId": null, "blobId": "blob-pic", "size": 68, "type": "image/png"}),
    );
}

fn ics_invite() -> String {
    let start = (jiff::ZonedDateTime::now().date() + 3.days())
        .strftime("%Y%m%d")
        .to_string();
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//example//ui smoke//EN\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n\
         UID:invite-design-review@example.test\r\nDTSTAMP:{start}T000000Z\r\nDTSTART:{start}T060000Z\r\n\
         DTEND:{start}T070000Z\r\nSUMMARY:Design review\r\nORGANIZER:mailto:dave@example.test\r\n\
         ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:{USER}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}
