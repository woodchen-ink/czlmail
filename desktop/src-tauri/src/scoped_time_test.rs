//! Differential fixture runner. Its only input is synthetic JSON on stdin.
use super::*;
use rusqlite::params;
use serde_json::json;

#[test]
#[ignore = "Run tests/scoped-time.mjs to provide the original Go timezone oracle"]
fn compare_scoped_timezone() {
    let cases: Vec<Value> = serde_json::from_reader(std::io::stdin().lock()).unwrap();
    assert_eq!(cases.len(), 10);
    for case in cases {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("sample.sql")).unwrap();
        for row in case["rows"].as_array().unwrap() {
            db.execute(
                "INSERT INTO emails (account_id,id,thread_id,subject,preview,received_at) \
                 VALUES (?1,?2,'','TZ-contract-example','',?3)",
                params![
                    row["accountId"].as_str().unwrap(),
                    row["id"].as_str().unwrap(),
                    row["epoch"].as_i64().unwrap()
                ],
            )
            .unwrap();
        }
        db.pragma_update(None, "query_only", true).unwrap();
        let request = serde_json::from_value(json!({
            "method":"SearchEmailsScoped",
            "args":[{"kind":"all","subject":"TZ-contract-example",
                     "after":case["after"],"before":case["before"]},"",100]
        }))
        .unwrap();
        let result = Preview(db).dispatch(request).unwrap();
        let actual: Vec<_> = result
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                json!({
                    "accountId":r["accountId"],
                    "id":r["id"],
                    "receivedAt":r["receivedAt"]
                })
            })
            .collect();
        assert_eq!(json!(actual), case["expected"], "{case}");
    }
}
