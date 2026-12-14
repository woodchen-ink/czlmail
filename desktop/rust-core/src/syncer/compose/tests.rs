use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::*;
use crate::syncer::testing::{fake_server, session_at, syncer_with_session};

// 发出去的邮件必须带 From 头, 否则收件人看到的是"无发件人"。
#[test]
fn test_build_email_sets_from() {
    let msg = build_email(
        &Draft {
            account_id: "a".into(),
            identity_id: "i".into(),
            from_email: "me@example.com".into(),
            from_name: "Me".into(),
            to: vec![Address {
                email: "you@example.com".into(),
                ..Address::default()
            }],
            subject: "hi".into(),
            text_body: "x".into(),
            ..Draft::default()
        },
        "drafts",
    );
    assert_eq!(
        msg.from,
        vec![OutAddress {
            name: "Me".into(),
            email: "me@example.com".into()
        }]
    );
    let v = serde_json::to_value(&msg).unwrap();
    assert_eq!(v["mailboxIds"], json!({"drafts": true}));
    assert_eq!(v["keywords"], json!({"$draft": true, "$seen": true}));
    assert_eq!(
        v["bodyValues"],
        json!({"text": {"value": "x", "isTruncated": false}})
    );
    assert_eq!(
        v["textBody"],
        json!([{"partId": "text", "type": "text/plain"}])
    );
    assert!(v.get("htmlBody").is_none() && v.get("cc").is_none());
    assert!(v["sentAt"].as_str().unwrap().parse::<Timestamp>().is_ok());
}

// 回复、转发保留原邮件的内嵌图片: 带 CID 的部件以 inline 形式发出, 正文里的 cid: 引用才能显示。
#[test]
fn test_build_email_inline_parts() {
    let msg = build_email(
        &Draft {
            from_email: "me@example.com".into(),
            html_body: r#"<img src="cid:logo@x">"#.into(),
            attachments: vec![
                Attachment {
                    blob_id: "b1".into(),
                    kind: "image/png".into(),
                    name: "logo.png".into(),
                    cid: "logo@x".into(),
                },
                Attachment {
                    blob_id: "b2".into(),
                    kind: "application/pdf".into(),
                    name: "a.pdf".into(),
                    cid: String::new(),
                },
            ],
            ..Draft::default()
        },
        "drafts",
    );
    assert_eq!(msg.attachments.len(), 2);
    assert_eq!(msg.attachments[0].cid, "logo@x");
    assert_eq!(msg.attachments[0].disposition, "inline");
    assert_eq!(msg.attachments[1].disposition, "attachment");
    assert_eq!(msg.attachments[1].cid, "");
}

fn att(blob: &str, kind: &str, name: &str, cid: &str) -> Attachment {
    Attachment {
        blob_id: blob.into(),
        kind: kind.into(),
        name: name.into(),
        cid: cid.into(),
    }
}

#[test]
fn test_rebind_attachments() {
    let sent = vec![
        att("pOLD.2", "application/pdf", "faktura.pdf", ""),
        att("pOLD.3", "application/xml", "faktura.isdoc", ""),
        att("u123", "text/plain", "faktura.isdoc", ""),
        att("pORIG.4", "image/png", "logo.png", "<logo@x>"),
    ];
    // 服务器的顺序: 内嵌部件在前; 新上传的文件服务器认成了别的类型。
    let got = vec![
        att("pNEW.2", "image/png", "logo.png", "logo@x"),
        att("pNEW.3", "application/pdf", "faktura.pdf", ""),
        att("pNEW.4", "application/xml", "faktura.isdoc", ""),
        att("pNEW.5", "application/octet-stream", "faktura.isdoc", ""),
    ];
    let out = rebind_attachments(&sent, &got);
    let want = ["pNEW.3", "pNEW.4", "pNEW.5", "pNEW.2"];
    for (i, a) in out.iter().enumerate() {
        assert_eq!(a.blob_id, want[i], "attachment {i} ({})", sent[i].name);
        assert_eq!(
            (&a.name, &a.kind, &a.cid),
            (&sent[i].name, &sent[i].kind, &sent[i].cid),
            "only the blob may change"
        );
    }
    assert_eq!(sent[0].blob_id, "pOLD.2", "the input must not be modified");
}

#[test]
fn test_rebind_attachments_keeps_unmatched() {
    let sent = vec![att("a", "", "a.pdf", ""), att("b", "", "b.pdf", "")];
    // 只回来一个改了名的部件: 不知道是哪一个, 两个都保持原样。
    let out = rebind_attachments(&sent, &[att("x", "", "renamed.pdf", "")]);
    assert_eq!(
        (out[0].blob_id.as_str(), out[1].blob_id.as_str()),
        ("a", "b")
    );
    // 个数相同时按顺序配对 (服务器改写了文件名)。
    let out = rebind_attachments(
        &sent,
        &[att("x", "", "=?utf-8?a", ""), att("y", "", "=?utf-8?b", "")],
    );
    assert_eq!(
        (out[0].blob_id.as_str(), out[1].blob_id.as_str()),
        ("x", "y")
    );
    // 改了名、顺序也不同 (类型对不上): 不按顺序硬配, 保持原样。
    let typed = vec![
        att("a", "application/pdf", "a.pdf", ""),
        att("b", "image/png", "b.png", ""),
    ];
    let out = rebind_attachments(
        &typed,
        &[
            att("x", "image/png", "=?utf-8?b", ""),
            att("y", "application/pdf", "=?utf-8?a", ""),
        ],
    );
    assert_eq!(
        (out[0].blob_id.as_str(), out[1].blob_id.as_str()),
        ("a", "b")
    );
}

fn submission_session(base: &str) -> crate::jmap::Session {
    session_at(
        base,
        json!({"acc": {"isPersonal": true, "accountCapabilities": {
            "urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:submission": {}}}}),
    )
}

// 保存续编的草稿: 新草稿建好后读回它的部件, 返回指向新草稿的引用, 再删旧草稿
// (czlmail-gateway 上旧草稿的部件 blob 随它一起消失)。
#[tokio::test]
async fn test_save_draft_returns_new_attachment_blobs() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let record = calls.clone();
    let (base, _) = fake_server(
        move |name, args| {
            let mut out = json!({"accountId": "acc", "newState": "2", "state": "2"});
            let label = match name {
                "Email/set" if args.get("create").is_some() => {
                    out["created"] = json!({"draft": {"id": "NEW", "blobId": "mNEW", "threadId": "T", "size": 10}});
                    "create"
                }
                "Email/set" if args.get("destroy").is_some() => {
                    out["destroyed"] = args["destroy"].clone();
                    "destroy"
                }
                "Email/get" => {
                    out["list"] = json!([{"id": "NEW", "attachments": [
                        {"blobId": "pNEW.2", "type": "application/pdf", "name": "faktura.pdf"},
                        {"blobId": "pNEW.3", "type": "application/xml", "name": "faktura.isdoc"},
                    ]}]);
                    "get"
                }
                other => {
                    out = json!({"accountId": "acc", "state": "1", "list": [], "ids": [], "queryState": "1",
                        "newState": "1", "oldState": "1", "created": [], "updated": [], "destroyed": []});
                    record.lock().unwrap().push(other.to_owned());
                    return (other.to_owned(), out);
                }
            };
            record.lock().unwrap().push(label.to_owned());
            (name.to_owned(), out)
        },
        Router::new(),
    )
    .await;
    let (s, _dir) = syncer_with_session(submission_session(&base), "");
    let d = Draft {
        account_id: "acc".into(),
        identity_id: "id".into(),
        from_email: "a@example.com".into(),
        subject: "x".into(),
        text_body: "ahoj".into(),
        replace_draft_id: "OLD".into(),
        attachments: vec![
            att("pOLD.2", "application/pdf", "faktura.pdf", ""),
            att("pOLD.3", "application/xml", "faktura.isdoc", ""),
        ],
        ..Draft::default()
    };
    // 随后的同步对假服务器可以失败。
    let (saved, _) = s.save_draft(&d, "drafts").await;
    let saved = saved.unwrap();
    assert_eq!(saved.id, "NEW");
    let blobs: Vec<&str> = saved
        .attachments
        .iter()
        .map(|a| a.blob_id.as_str())
        .collect();
    assert_eq!(blobs, ["pNEW.2", "pNEW.3"]);
    let got = calls.lock().unwrap().join(",");
    assert!(
        got.starts_with("create,get,destroy"),
        "calls {got}: the new parts must be read before the old draft is destroyed"
    );
}

/// 模拟签名发送用到的几个方法, 记下调用顺序、删掉的邮件、上传的原文与提交参数。
#[derive(Default)]
struct SignLog {
    calls: Vec<String>,
    destroyed: Vec<String>,
    uploaded: String,
    submission: Value,
}

async fn sign_server() -> (String, Arc<Mutex<SignLog>>) {
    let log = Arc::new(Mutex::new(SignLog::default()));
    let (l1, l2, l3) = (log.clone(), log.clone(), log.clone());
    let routes = Router::new()
        .route(
            "/download/{a}/{b}/{name}",
            get(move || {
                let log = l1.clone();
                async move {
                    log.lock().unwrap().calls.push("download".into());
                    "From: a@example.com\r\nTo: b@example.com\r\nBcc: Hidden\r\n <blind@example.test>\r\nSubject: x\r\nContent-Type: text/plain\r\n\r\nahoj\r\n"
                }
            }),
        )
        .route(
            "/upload/{a}/",
            post(move |body: axum::body::Bytes| {
                let log = l2.clone();
                async move {
                    let mut l = log.lock().unwrap();
                    l.uploaded = String::from_utf8_lossy(&body).into_owned();
                    l.calls.push("upload".into());
                    axum::Json(json!({"accountId": "acc", "blobId": "SIGNED", "type": "message/rfc822", "size": body.len()}))
                }
            }),
        );
    let (base, _) = fake_server(
        move |name, args| {
            let mut l = l3.lock().unwrap();
            l.calls.push(name.to_owned());
            let out = match name {
                "Email/set" => {
                    let mut out = json!({"accountId": "acc", "newState": "2"});
                    if args.get("create").is_some() {
                        out["created"] = json!({"draft": {"id": "TMP", "blobId": "RAW", "threadId": "T", "size": 10}});
                    }
                    if let Some(d) = args.get("destroy").and_then(Value::as_array) {
                        for id in d {
                            l.destroyed.push(id.as_str().unwrap().to_owned());
                        }
                        out["destroyed"] = Value::Array(d.clone());
                    }
                    out
                }
                "Email/import" => {
                    json!({"accountId": "acc", "newState": "3", "created": {"signed": {"id": "SIG", "blobId": "SIGNED", "threadId": "T", "size": 10}}})
                }
                "EmailSubmission/set" => {
                    l.submission = args.clone();
                    json!({"accountId": "acc", "newState": "1", "notCreated": {"sub": {"type": "forbiddenFrom"}}})
                }
                other => panic!("unexpected method {other}"),
            };
            (name.to_owned(), out)
        },
        routes,
    )
    .await;
    (base, log)
}

fn sign_draft(sign: Signer) -> Draft {
    Draft {
        account_id: "acc".into(),
        identity_id: "id".into(),
        from_email: "a@example.com".into(),
        to: vec![Address {
            email: "b@example.com".into(),
            ..Address::default()
        }],
        subject: "x".into(),
        text_body: "ahoj".into(),
        replace_draft_id: "OLD".into(),
        sign: Some(sign),
        ..Draft::default()
    }
}

// 签不了名时邮件不发出, 临时草稿被删, 用户原来的草稿留着。
#[tokio::test]
async fn test_send_signed_fails_closed() {
    let (base, log) = sign_server().await;
    let (s, _dir) = syncer_with_session(submission_session(&base), "");
    let d = sign_draft(Arc::new(|_| Err(AppError::new(2402, "expired"))));
    let err = s.send(&d, "drafts", "sent").await.unwrap_err();
    assert_eq!(err.code(), 2402);
    let l = log.lock().unwrap();
    assert!(
        !l.calls
            .iter()
            .any(|c| c == "EmailSubmission/set" || c == "upload"),
        "nothing may be submitted when signing fails: {:?}",
        l.calls
    );
    assert_eq!(
        l.destroyed,
        ["TMP"],
        "only the temporary draft is destroyed"
    );
}

// 服务器拒绝提交时: 签过名的那封和临时草稿都删掉, 原草稿不动; 上传的是签名函数的输出。
#[tokio::test]
async fn test_send_signed_submission_rejected() {
    let (base, log) = sign_server().await;
    let (s, _dir) = syncer_with_session(submission_session(&base), "");
    let seen = Arc::new(Mutex::new(String::new()));
    let record = seen.clone();
    let d = sign_draft(Arc::new(move |raw: &[u8]| {
        let raw = String::from_utf8_lossy(raw).into_owned();
        *record.lock().unwrap() = raw.clone();
        Ok(format!("SIGNED {raw}").into_bytes())
    }));
    let err = s.send(&d, "drafts", "sent").await.unwrap_err();
    assert!(err.to_string().contains("forbiddenFrom"), "{err}");
    let got = seen.lock().unwrap().clone();
    let l = log.lock().unwrap();
    assert!(got.contains("Subject: x"));
    assert_eq!(l.uploaded, format!("SIGNED {got}"));
    assert_eq!(
        l.calls,
        [
            "Email/set",
            "download",
            "upload",
            "Email/import",
            "EmailSubmission/set",
            "Email/set"
        ]
    );
    assert_eq!(l.destroyed, ["TMP", "SIG"]);
}

#[tokio::test]
async fn test_signed_blind_recipient_only_in_envelope() {
    let (base, log) = sign_server().await;
    let (s, _dir) = syncer_with_session(submission_session(&base), "");
    let mut d = sign_draft(Arc::new(|raw: &[u8]| {
        crate::smime::sign_message(raw, |_| Ok(b"unit signature".to_vec())).map_err(AppError::from)
    }));
    d.to.clear();
    d.bcc = vec![Address {
        email: "blind@example.test".into(),
        ..Address::default()
    }];
    let err = s.send(&d, "drafts", "sent").await.unwrap_err();
    assert!(
        err.to_string().contains("forbiddenFrom"),
        "mock submission: {err}"
    );
    let l = log.lock().unwrap();
    assert!(!l.uploaded.is_empty());
    assert!(!l.uploaded.contains("blind@example.test"));
    assert!(
        !l.uploaded.to_lowercase().contains("bcc:"),
        "unexpected message headers"
    );
    assert_eq!(
        l.submission["create"]["sub"]["envelope"]["rcptTo"],
        json!([{"email": "blind@example.test"}])
    );
}

// 服务器没有公布发信能力时, 发送以 2280 拒绝, 身份与定时邮件不发请求。
#[tokio::test]
async fn test_unsupported_submission() {
    let (s, _dir) = syncer_with_session(
        session_at(
            "http://127.0.0.1:1",
            json!({"g": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}}),
        ),
        "",
    );
    let d = Draft {
        account_id: "g".into(),
        ..Draft::default()
    };
    assert_eq!(s.send(&d, "", "").await.unwrap_err().code(), 2280);
    assert!(s.identities("g").await.unwrap().is_empty());
    assert!(s.scheduled_sends("g").await.unwrap().is_empty());
}

#[test]
fn test_on_send_patch() {
    assert_eq!(
        on_send_patch("d", "s"),
        json!({"keywords/$draft": null, "mailboxIds/d": null, "mailboxIds/s": true})
    );
    assert_eq!(
        on_send_patch("d", ""),
        json!({"keywords/$draft": null, "mailboxIds/d": null})
    );
}
