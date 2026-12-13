use czlmail_core::{Cache, Error};
use rusqlite::Connection;

// All migrations come from the actual Go implementation, including FTS and PIM.
// These are only run against a new, synthetic in-memory db in tests.
fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    let source = [
        include_str!("../../internal/store/schema.go"),
        include_str!("../../internal/store/pim_schema.go"),
    ]
    .join("\n");
    assert!(source.contains("const schemaVersion = 15\n"));
    for number in 1..=15 {
        let marker = format!("const migration{number:03} = {}", char::from(96));
        let sql = source
            .split_once(&marker)
            .unwrap()
            .1
            .split_once(char::from(96))
            .unwrap()
            .0;
        db.execute_batch(sql).unwrap();
        db.pragma_update(None, "user_version", number).unwrap();
    }
    db.execute_batch(
        "INSERT INTO accounts (id,name,updated_at) VALUES ('c','One',0),('f','Two',0),('s2~c','Other',0);
         INSERT INTO mailboxes(account_id,id,name,role,sort_order) VALUES
            ('c','h','Archive',NULL,1),('c','a','Inbox',NULL,0),('c','b','Junk','junk',2),
            ('f','a','收件箱',NULL,0),('s2~c','a','Inbox','inbox',0);
         INSERT INTO emails(account_id,id,received_at) VALUES
            ('c','x',5),('c','y',3),('c','z',9),('f','x',4),('f','w',6),('s2~c','x',5);
         INSERT INTO email_mailboxes VALUES
            ('c','x','a'),('c','y','a'),('c','y','h'),('c','z','b'),('f','x','a'),('f','w','a'),('s2~c','x','a');
         INSERT INTO email_keywords VALUES ('c','x','$seen'),('f','w','$seen'),('c','y','$pinned');
         INSERT INTO app_settings VALUES ('unifiedExcludedAccounts','[\"s2~c\"]',0);"
    ).unwrap();
    db
}

fn keys(cache: &Cache<'_>, view: &str, limit: i64, offset: i64) -> String {
    cache
        .unified_keys(view, limit, offset)
        .unwrap()
        .iter()
        .map(|row| format!("{}/{}", row.account_id, row.id))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn old_cache_read_only_paging_and_account_isolation() {
    let db = fixture();
    db.pragma_update(None, "query_only", true).unwrap();
    let changes = db.total_changes();
    let reader = Cache::new(&db).unwrap();
    // Same x/y/z and x/w ordering as internal/store/unified_test.go.
    assert_eq!(keys(&reader, "inbox", 2, 0), "f/w c/x");
    assert_eq!(keys(&reader, "inbox", 2, 2), "f/x c/y");
    assert_eq!(keys(&reader, "unread", 0, -3), "f/x c/y");
    assert_eq!(keys(&reader, "unread@c", 201, 0), "c/y");
    assert_eq!(keys(&reader, "inbox@s2~c", 50, 0), "");
    assert!(matches!(
        reader.unified_keys("other", 1, 0),
        Err(Error::UnknownView)
    ));
    assert_eq!(db.total_changes(), changes);
}

#[test]
fn overrides_and_identical_server_ids() {
    let db = fixture();
    db.execute_batch(
        "DELETE FROM app_settings;
         INSERT INTO app_settings VALUES ('unreadFolders','{\"include\":[\"c/b\"],\"exclude\":[\"f/a\"]}',0);
         PRAGMA query_only=ON;"
    ).unwrap();
    let reader = Cache::new(&db).unwrap();
    assert_eq!(keys(&reader, "inbox", 50, 0), "f/w c/x s2~c/x f/x c/y");
    assert_eq!(keys(&reader, "unread", 50, 0), "c/z s2~c/x c/y");
    assert_eq!(keys(&reader, "inbox@s2~c", 50, 0), "s2~c/x");
    assert_eq!(keys(&reader, "unread@missing", 50, 0), "");
}

#[test]
fn role_precedence_rights_and_schema_guard() {
    let db = fixture();
    db.execute_batch(
        "INSERT INTO mailboxes(account_id,id,name,role,my_rights,is_subscribed)
                      VALUES ('c','v','Primary','INBOX','{\"mayReadItems\":true}',0);",
    )
    .unwrap();
    let reader = Cache::new(&db).unwrap();
    let boxes = reader.mailboxes("c").unwrap();
    assert_eq!(boxes[0].kind, "");
    assert_eq!(boxes[1].kind, "inbox");
    assert!(boxes[1].my_rights.as_ref().unwrap()["mayReadItems"]);
    assert!(!boxes[1].is_subscribed);
    assert!(reader.mailboxes("not-found").unwrap().is_empty());
    db.execute_batch("UPDATE mailboxes SET my_rights='not json' WHERE id='v'")
        .unwrap();
    assert_eq!(reader.mailboxes("c").unwrap_err(), Error::Decode);
    for version in [0, 14, 16] {
        db.pragma_update(None, "user_version", version).unwrap();
        assert!(matches!(Cache::new(&db), Err(Error::IncompatibleSchema)));
    }
}
