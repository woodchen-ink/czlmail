//! Linux test-only process. No filename, environment variable or IPC override.
use super::*;
use rusqlite::OpenFlags;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn file(name: &str) -> Vec<u8> {
    let path = std::env::current_dir().unwrap().join(name);
    let info = path.symlink_metadata().unwrap();
    assert!(info.is_file() && info.nlink() == 1 && info.len() < 4 * 1024 * 1024);
    assert_eq!(path.canonicalize().unwrap(), path);
    fs::read(path).unwrap()
}

#[test]
#[ignore = "Run tests/disk.py; requires a freshly created synthetic Go cache"]
fn restart() {
    let root = std::env::current_dir().unwrap();
    assert_eq!(root.canonicalize().unwrap(), root);
    assert_eq!(root.file_name().unwrap(), "snapshot");
    let parent = root.parent().unwrap();
    assert_eq!(parent.parent(), Some(Path::new("/tmp")));
    assert!(
        parent
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("czlmail-v15-")
    );
    for dir in [parent, root.as_path()] {
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    }
    assert_eq!(fs::read_dir(".").unwrap().count(), 3);
    assert_eq!(file(".synthetic"), b"czlmail-fixture-v15");
    let before = file("synthetic.db");
    let cases: Vec<Value> = serde_json::from_slice(&file("oracle.json")).unwrap();
    assert_eq!(cases.len(), 58);
    // A checkpointed, closed fixture only. Never use immutable for a live WAL.
    let db = Connection::open_with_flags(
        "file:synthetic.db?immutable=1&mode=ro",
        OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    db.pragma_update(None, "query_only", true).unwrap();
    assert!(db.is_readonly(rusqlite::MAIN_DB).unwrap());
    let preview = Preview(db);
    let mut fixture_cases = Vec::new();
    for case in cases {
        if matches!(case["request"]["method"].as_str(),
            Some("ListMailboxes" | "ListEmails" | "GetOfflineEmail" | "ThreadEmails"))
        {
            fixture_cases.push(case.clone());
        }
        let request = serde_json::from_value(case["request"].clone()).unwrap();
        assert_eq!(
            preview.dispatch(request).unwrap(),
            case["expected"],
            "{}",
            case["request"]
        );
    }
    assert!(preview.0.execute("DELETE FROM emails", []).is_err());
    // Two accounts × (1 mailbox + 3 pages + 3 display details + 6 threads).
    assert_eq!(fixture_cases.len(), 26);
    offline_fixture_host::replay_snapshot(preview, &fixture_cases);
    assert_eq!(file("synthetic.db"), before);
    assert_eq!(fs::read_dir(".").unwrap().count(), 3);
}

#[test]
#[ignore = "Run tests/disk-accounts.py; requires closed synthetic Go account caches"]
fn accounts_restart() {
    let root = std::env::current_dir().unwrap();
    assert_eq!(root.canonicalize().unwrap(), root);
    assert_eq!(root.file_name().unwrap(), "snapshot");
    let parent = root.parent().unwrap();
    assert_eq!(parent.parent(), Some(Path::new("/tmp")));
    assert!(
        parent
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("czlmail-accounts-")
    );
    for dir in [parent, root.as_path()] {
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    }
    assert_eq!(file(".synthetic"), b"czlmail-accounts-v15");
    assert_eq!(fs::read_dir(".").unwrap().count(), 9);
    for i in 0..4 {
        let name = format!("account-{i}.db");
        let before = file(&name);
        let expected: Value = serde_json::from_slice(&file(&format!("account-{i}.json"))).unwrap();
        let db = Connection::open_with_flags(
            format!("file:{name}?immutable=1&mode=ro"),
            OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert!(db.is_readonly(rusqlite::MAIN_DB).unwrap());
        db.pragma_update(None, "query_only", true).unwrap();
        let preview = Preview(db);
        assert_eq!(
            preview.dispatch(Request::ListAccounts([])).unwrap(),
            expected,
            "cache {i}"
        );
        assert!(preview.0.execute("DELETE FROM accounts", []).is_err());
        drop(preview);
        assert_eq!(file(&name), before);
    }
    assert_eq!(fs::read_dir(".").unwrap().count(), 9);
}

#[test]
#[ignore = "Run tests/disk-saved-pages.py; requires a closed synthetic Go v15 saved-folder snapshot"]
fn saved_pages_restart() {
    let root = std::env::current_dir().unwrap();
    assert_eq!(root.canonicalize().unwrap(), root);
    assert_eq!(root.file_name().unwrap(), "snapshot");
    let parent = root.parent().unwrap();
    assert_eq!(parent.parent(), Some(Path::new("/tmp")));
    assert!(parent.file_name().unwrap().to_str().unwrap().starts_with("czlmail-saved-v15-"));
    for dir in [parent, root.as_path()] {
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    }
    assert_eq!(fs::read_dir(".").unwrap().count(), 3);
    assert_eq!(file(".synthetic"), b"czlmail-saved-pages-v15");
    let before = file("synthetic.db");
    let cases: Vec<Value> = serde_json::from_slice(&file("oracle.json")).unwrap();
    assert_eq!(cases.len(), 16);
    let db = Connection::open_with_flags(
        "file:synthetic.db?immutable=1&mode=ro",
        OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_READ_ONLY,
    ).unwrap();
    db.pragma_update(None, "query_only", true).unwrap();
    assert!(db.is_readonly(rusqlite::MAIN_DB).unwrap());
    offline_fixture_host::replay_saved_page_snapshot(Preview(db), &cases);
    assert_eq!(file("synthetic.db"), before);
    assert_eq!(fs::read_dir(".").unwrap().count(), 3);
}
