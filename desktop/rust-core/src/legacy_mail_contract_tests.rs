// Source-authored fixtures for independent offline validation, not a run log.
use crate::{legacy_config::ConfigFile, session_lifecycle::{
    ProbeClass, ProbeEvidence, RestoreOutcome, RoutePlan, SessionSet, Transition, classify_probe,
}, mail_store::{CommitPage, DataKind, EmailMetadata, SessionWriteGate, StoreError, UpdatedRows, commit_page}};
use rusqlite::Connection;

#[test]
fn legacy_configuration_and_restore_keep_same_server_ids_separate() {
    let json = br#"{
      "serverHost":"primary.invalid","authMethod":"password","sessionEndpoint":"https://primary.invalid/jmap","username":"detached",
      "signIns":[{"id":"s2","serverHost":"other.invalid","authMethod":"password","sessionEndpoint":"https://other.invalid/jmap","username":"detached"}]
    }"#;
    let file = ConfigFile::from_legacy_json(Some(json)).unwrap();
    assert!(file.primary.configured());
    let encoded = file.legacy_json().unwrap();
    assert!(ConfigFile::from_legacy_json(Some(&encoded)).unwrap() == file);
    let mut set = SessionSet::from_config(file).unwrap();
    assert_eq!(set.initial_restore_ids(),["","s2"]);
    let first = set.begin_restore("").unwrap();
    let extra = set.begin_restore("s2").unwrap();
    assert!(matches!(set.route("s2~local",50),RoutePlan::AwaitRestore {..}));
    assert_eq!(set.complete_restore(extra.ticket,RestoreOutcome::Established {
        server_username:"other".to_owned(),sync_ready:true,
    }),Transition::Connected);
    assert!(matches!(set.route("s2~local",0),RoutePlan::Ready {server_account:"local",..}));
    let out = set.plan_sign_out("").unwrap();
    assert!(!out.clear_primary);
    assert_eq!(set.complete_restore(first.ticket,RestoreOutcome::Retryable),Transition::Stale);
    assert!(matches!(set.route("local",0),RoutePlan::NotSignedIn));
    assert!(matches!(set.route("s2~local",0),RoutePlan::Ready {..}));
    assert!(matches!(classify_probe("oauth",ProbeEvidence::SessionStatus(403)),ProbeClass::Retryable));
    assert!(matches!(classify_probe("oauth",ProbeEvidence::SessionStatus(401)),ProbeClass::Reauthentication(_)));
}

#[test]
fn detached_v15_sync_commit_preserves_body_and_refuses_stale_scope() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../../src-tauri/src/sample.sql")).unwrap();
    let writer = SessionWriteGate::new(String::new(),1);
    let before: String = db.query_row(
        "SELECT coalesce(body_text,'') FROM emails WHERE account_id='c' AND id='1'",[],|r| r.get(0),
    ).unwrap();
    let page = || CommitPage {
        before:String::new(),after:"synthetic-sync-token".to_owned(),
        rows:UpdatedRows::Emails(vec![EmailMetadata {
            id:"1".to_owned(),subject:"Detached metadata only".to_owned(),
            mailbox_ids:vec!["in".to_owned()],..EmailMetadata::default()
        }]),
        destroyed:vec![],observed_at:123,
    };
    assert_eq!(commit_page(&mut db,&writer,"s2~c",page()),Err(StoreError::Scope));
    commit_page(&mut db,&writer,"c",page()).unwrap();
    assert_eq!(crate::mail_store::read_state(&db,"c",DataKind::Email).unwrap(),"synthetic-sync-token");
    let actual: String = db.query_row(
        "SELECT coalesce(body_text,'') FROM emails WHERE account_id='c' AND id='1'",[],|r| r.get(0),
    ).unwrap();
    assert_eq!(before,actual);
    assert_eq!(commit_page(&mut db,&writer,"c",page()),Err(StoreError::Stale));
    writer.close_and_wait().unwrap();
    assert_eq!(commit_page(&mut db,&writer,"c",page()),Err(StoreError::Stopped));
}
