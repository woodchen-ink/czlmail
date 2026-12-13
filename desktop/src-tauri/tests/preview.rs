use czlmail_preview::{Preview, Request};
use serde_json::{Value, json};

fn call(preview: &Preview, method: &str, args: Value) -> Value {
    preview
        .dispatch(serde_json::from_value(json!({"method":method,"args":args})).unwrap())
        .unwrap()
}

#[test]
fn only_known_positional_methods() {
    for invalid in [
        json!({"method":"ListMailboxes","args":"c"}),
        json!({"method":"ListEmails","args":["c","in"]}),
        json!({"method":"ListUnified","args":["inbox",200,0],"path":"/untrusted"}),
        json!({"method":"MarkRead","args":["c",["1"],true]}),
        json!({"method":"FetchBody","args":["c","1"]}),
    ] {
        assert!(serde_json::from_value::<Request>(invalid).is_err());
    }
}

#[test]
fn mailbox_shape_and_read_only_roundtrip() {
    let preview = Preview::synthetic().unwrap();
    let boxes = call(&preview, "ListMailboxes", json!(["c"]));
    assert_eq!(boxes[0]["id"], "in");
    assert_eq!(boxes[0]["kind"], "inbox");
    assert_eq!(boxes[1]["kind"], "archive");
    assert_eq!(boxes[0]["myRights"], json!({}));
    assert_eq!(
        call(&preview, "ListMailboxes", json!(["missing"])),
        Value::Null
    );
    assert_eq!(call(&preview, "ListMailboxes", json!(["c"])), boxes);
}

#[test]
fn pinned_order_and_unified_paging() {
    let preview = Preview::synthetic().unwrap();
    let folder = call(&preview, "ListEmails", json!(["c", "in", 50, 0]));
    assert_eq!(folder[0]["id"], "2");
    assert_eq!(folder[0]["isPinned"], true);
    assert_eq!(folder[0]["isUnread"], false);
    assert_eq!(
        call(&preview, "ListEmails", json!(["c", "in", 1, 1]))[0],
        folder[1]
    );
    let all = call(&preview, "ListUnified", json!(["inbox", 50, 0]));
    assert_eq!(all[0], folder[1]);
    assert_eq!(all[1]["accountId"], "s2~c");
    assert_eq!(all[1]["isCompleted"], true);
    assert_eq!(all[2], folder[0]);
    assert_eq!(all[0]["labels"], json!(["blue", "work"]));
    assert_eq!(all[0]["attachmentNames"], json!(["计划.pdf"]));
    assert_eq!(all[0]["signed"], true);
    assert_eq!(all[0]["threadCount"], 2);
    assert_eq!(all[0]["draftCount"], 1);
    assert_eq!(all[1]["threadCount"], 1);
    assert_eq!(all[1]["draftCount"], 0);
    assert_eq!(all[1]["receivedAt"], "2023-11-14T22:16:40Z");
    assert!(all[1].get("attachmentNames").is_none());
    assert!(all[0].get("bodyHtml").is_none());
    assert_eq!(
        call(&preview, "ListUnified", json!(["unread", 0, 0])),
        json!([all[0], all[1]])
    );
    assert_eq!(
        call(&preview, "ListUnified", json!(["unread@s2~c", 0, 0])),
        json!([all[1]])
    );
    assert_eq!(
        call(&preview, "ListUnified", json!(["trash", 50, 0]))[0]["draftCount"],
        2
    );
    assert_eq!(
        call(&preview, "ListEmails", json!(["s2~c", "tr", 50, 0])),
        Value::Null
    );
}

#[test]
fn legacy_summary_columns_for_all_sample_rows() {
    let expected: Vec<Value> = serde_json::from_str(include_str!("legacy.json")).unwrap();
    let preview = Preview::synthetic().unwrap();
    let mut actual = vec![];
    for view in ["inbox", "drafts", "trash"] {
        let rows = call(&preview, "ListUnified", json!([view, 50, 0]));
        actual.extend_from_slice(rows.as_array().unwrap());
    }
    actual.sort_by_key(|row| (row["accountId"].to_string(), row["id"].to_string()));
    assert_eq!(actual, expected);
}

#[test]
fn detail_keeps_message_identity_and_does_not_mark_as_read() {
    let preview = Preview::synthetic().unwrap();
    let before = call(&preview, "ListUnified", json!(["unread", 50, 0]));
    let personal = call(&preview, "GetEmail", json!(["c", "1"]));
    assert_eq!(personal["accountId"], "c");
    assert_eq!(personal["threadCount"], 0);
    assert_eq!(personal["draftCount"], 0);
    assert_eq!(personal["cc"][0]["email"], "cc@example.invalid");
    assert_eq!(personal["attachments"][0]["name"], "计划.pdf");
    assert_eq!(personal["mdnSent"], true);
    assert_eq!(personal["unsubscribe"]["oneClick"], false);
    assert!(personal.get("attachmentNames").is_none());
    let shared = call(&preview, "GetEmail", json!(["s2~c", "1"]));
    assert_eq!(shared["accountId"], "s2~c");
    assert_eq!(shared["attachments"], json!([]));
    assert_eq!(shared["mdnSent"], false);
    assert_eq!(shared["unsubscribe"], Value::Null);
    assert_ne!(shared["bodyText"], personal["bodyText"]);
    assert_eq!(
        before,
        call(&preview, "ListUnified", json!(["unread", 50, 0]))
    );
    assert_eq!(
        preview
            .dispatch(Request::GetEmail("s2~c".into(), "2".into()))
            .unwrap_err()
            .to_string(),
        "1007 record not found"
    );
}

#[test]
fn cached_plain_text_and_not_fetched_are_distinct() {
    let preview = Preview::synthetic().unwrap();
    let old = call(&preview, "GetEmail", json!(["c", "2"]));
    assert_eq!(old["bodyHtml"], "");
    assert_eq!(old["bodyFetched"], true);
    assert!(old["bodyText"].as_str().unwrap().contains('\n'));
    let draft = call(&preview, "GetEmail", json!(["c", "3"]));
    assert_eq!(draft["bodyFetched"], false);
    assert_eq!(draft["bodyText"], "");
}
