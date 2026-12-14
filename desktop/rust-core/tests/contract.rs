use czlmail_core::{
    Mailbox, UnreadFolders, assign_kinds, infer_kind, local_id, mail_action_target,
    notification_body, split_id,
};
use serde_json::{Value, json};

#[test]
fn go_mailbox_and_unread_oracle() {
    let expected: Value = serde_json::from_str(include_str!("oracle.json")).unwrap();
    let account = local_id("s2", "c");
    let mut boxes: Vec<Mailbox> = expected["mailboxes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| Mailbox {
            id: row["id"].as_str().unwrap().to_owned(),
            name: row["name"].as_str().unwrap().to_owned(),
            role: row["role"].as_str().unwrap().to_owned(),
            ..Mailbox::default()
        })
        .collect();
    assign_kinds(&mut boxes);
    let saved = UnreadFolders::from_setting(
        r#"{"include":[" s2~c/c ", "s2~c/c", "s2~c/a","invalid","/only","c/"],"exclude":["s2~c/a","s2~c/d"," s2~c/d "]}"#,
    );
    let selected: Vec<_> = boxes
        .iter()
        .filter(|b| saved.contains(&account, b))
        .map(|b| &b.id)
        .collect();
    assert_eq!(
        json!({
            "account":account, "mailboxes":boxes, "settings":saved, "selected":selected,
            "body":notification_body(" ", "  第一行  ", "(无主题)")
        }),
        expected
    );
}

#[test]
fn account_boundaries_and_notifications() {
    for (prefix, server, local) in [
        ("", "c", "c"),
        ("", "", ""),
        ("s2", "c", "s2~c"),
        ("s10", "a1-b_2", "s10~a1-b_2"),
    ] {
        assert_eq!(local_id(prefix, server), local);
        assert_eq!(split_id(local), (prefix, server));
    }
    assert_eq!(mail_action_target("s2~c/id"), Some(("s2~c", "id")));
    for bad in ["", "/x", "x/", "x"] {
        assert_eq!(mail_action_target(bad), None);
    }
    assert_eq!(
        notification_body(" Re: 订单 ", " 明细 ", "-"),
        "Re: 订单\n明细"
    );
    assert_eq!(notification_body("", "", "Untitled"), "Untitled");
}

#[test]
fn whole_names_not_substrings() {
    for (name, kind) in [
        ("Inbox.", ""),
        ("v1.0 release", ""),
        ("Entwürfe", "drafts"),
        ("Junk E-Mail", "junk"),
        ("Junk Email", "junk"),
        ("收件匣", "inbox"),
        ("İNBOX", "inbox"),
        (" INBOX.Sent Items ", "sent"),
        ("Trash archive", ""),
        ("All Mail", "archive"),
    ] {
        assert_eq!(infer_kind("", name), kind);
    }
    assert_eq!(infer_kind("Custom-ROLE", "Inbox"), "custom-role");
}
