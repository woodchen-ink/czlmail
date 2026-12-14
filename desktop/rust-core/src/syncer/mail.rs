//! 邮箱树与邮件元数据的同步。

use jiff::Timestamp;

use super::wire::{BodyPart, WireEmail, to_store_addresses};
use super::{BOOTSTRAP_WINDOW, SyncError, SyncResult, Syncer, chunk};
use crate::jmap::{
    Call, ChangesResponse, Comparator, DataType, GetResponse, Mailbox as JmapMailbox, Request,
};
use crate::store::{self, Email, Mailbox};

/// 列表视图所需的全部字段, 刻意不含 bodyValues / textBody / htmlBody: 正文按封按需拉取,
/// 混进同步会让一次增量动辄几十 MB。
pub(super) const EMAIL_META_PROPERTIES: [&str; 19] = [
    "id",
    "blobId",
    "threadId",
    "mailboxIds",
    "keywords",
    "size",
    "receivedAt",
    "sentAt",
    "from",
    "to",
    "cc",
    "bcc",
    "replyTo",
    "subject",
    "preview",
    "hasAttachment",
    "messageId",
    "inReplyTo",
    // bodyStructure 只取每个部件的类型、处置方式与文件名 (EMAIL_BODY_PROPERTIES): 用来认出 S/MIME 签名邮件,
    // 让签名部件 smime.p7s 不算附件, 并在列表里显示附件名。
    "bodyStructure",
];

/// 限定 bodyStructure 里每个部件返回的字段, 让结构树只有几十个字节。
pub(super) const EMAIL_BODY_PROPERTIES: [&str; 3] = ["type", "disposition", "name"];

/// 服务端无法基于给定 state 计算增量时返回的类型。
/// 通常因为该 state 过旧已被服务端回收, 唯一出路是丢弃本地 state 重新引导。
pub(super) const CANNOT_CALCULATE_CHANGES: &str = "cannotCalculateChanges";

/// 列表元数据的 Email/get。
pub(super) fn email_meta_get(account: &str, ids: Vec<String>) -> Call {
    Call::get(DataType::Email, account)
        .ids(ids)
        .properties(EMAIL_META_PROPERTIES)
        .arg("bodyProperties", EMAIL_BODY_PROPERTIES.to_vec())
}

/// 按收件时间倒序。
pub(super) fn newest_first() -> [Comparator; 1] {
    [Comparator::desc("receivedAt")]
}

impl Syncer {
    /// 同步邮箱树。邮箱数量以十计, 不做窗口化, 一律全量取回。
    pub(super) async fn sync_mailboxes(&self, account_id: &str) -> SyncResult<()> {
        let local_state = self
            .local_state(account_id, store::DataType::Mailbox)
            .await?;
        if local_state.is_empty() {
            return self.bootstrap_mailboxes(account_id).await;
        }

        let mut req = Request::new();
        let h = req.invoke(Call::changes(
            DataType::Mailbox,
            &self.server(account_id),
            &local_state,
            None,
        ));
        let resp = match self.call(&req).await {
            Ok(resp) => resp,
            Err(err) if err.method_error_type() == Some(CANNOT_CALCULATE_CHANGES) => {
                tracing::warn!(account = %account_id, "mailbox state expired, re-bootstrapping");
                self.reset_state(account_id, store::DataType::Mailbox)
                    .await?;
                return self.bootstrap_mailboxes(account_id).await;
            }
            Err(err) => return Err(err),
        };
        let changes: ChangesResponse = resp.get(&h).map_err(SyncError::Request)?;

        let touched: Vec<String> = changes
            .created
            .iter()
            .chain(&changes.updated)
            .cloned()
            .collect();
        let boxes = if touched.is_empty() {
            Vec::new()
        } else {
            self.fetch_mailboxes(account_id, &touched).await?
        };

        let account = account_id.to_owned();
        self.write(move |tx| {
            store::upsert_mailboxes(tx, &account, &boxes)?;
            store::delete_mailboxes(tx, &account, &changes.destroyed)?;
            store::set_state(tx, &account, store::DataType::Mailbox, &changes.new_state)
        })
        .await
    }

    async fn bootstrap_mailboxes(&self, account_id: &str) -> SyncResult<()> {
        let mut req = Request::new();
        let h = req.invoke(Call::get(DataType::Mailbox, &self.server(account_id)));
        let resp = self.call(&req).await?;
        let got: GetResponse<JmapMailbox> = resp.get(&h).map_err(SyncError::Request)?;
        let boxes: Vec<Mailbox> = got.list.iter().map(to_store_mailbox).collect();

        let account = account_id.to_owned();
        self.write(move |tx| {
            store::upsert_mailboxes(tx, &account, &boxes)?;
            store::set_state(tx, &account, store::DataType::Mailbox, &got.state)
        })
        .await
    }

    async fn fetch_mailboxes(&self, account_id: &str, ids: &[String]) -> SyncResult<Vec<Mailbox>> {
        let mut out = Vec::new();
        for batch in chunk(ids, self.max_objects_in_get) {
            let mut req = Request::new();
            let h = req.invoke(Call::get(DataType::Mailbox, &self.server(account_id)).ids(batch));
            let resp = self.call(&req).await?;
            let got: GetResponse<JmapMailbox> = resp.get(&h).map_err(SyncError::Request)?;
            out.extend(got.list.iter().map(to_store_mailbox));
        }
        Ok(out)
    }

    /// 同步邮件元数据。
    pub(super) async fn sync_emails(&self, account_id: &str) -> SyncResult<()> {
        let mut local_state = self.local_state(account_id, store::DataType::Email).await?;
        if local_state.is_empty() {
            return self.bootstrap_emails(account_id).await;
        }

        // hasMoreChanges 为真时服务端只给了一部分变更, 必须带着新 state 继续要,
        // 直到取空为止 —— 否则剩下的变更要等下一次推送才会被发现。
        loop {
            let mut req = Request::new();
            let h = req.invoke(Call::changes(
                DataType::Email,
                &self.server(account_id),
                &local_state,
                Some(self.max_objects_in_get as u64),
            ));
            let resp = match self.call(&req).await {
                Ok(resp) => resp,
                Err(err) if err.method_error_type() == Some(CANNOT_CALCULATE_CHANGES) => {
                    tracing::warn!(account = %account_id, "email state expired, re-bootstrapping");
                    self.reset_state(account_id, store::DataType::Email).await?;
                    self.bootstrap_emails(account_id).await?;
                    // 离线期间在别处删除的邮件不会出现在任何增量里, 对账清掉。
                    if let Err(err) = self.reconcile_emails(account_id).await {
                        tracing::warn!(account = %account_id, error = %err, "reconcile emails");
                    }
                    return Ok(());
                }
                Err(err) => return Err(err),
            };
            let changes: ChangesResponse = resp.get(&h).map_err(SyncError::Request)?;

            let created = self.fetch_emails(account_id, &changes.created).await?;
            let updated = self.fetch_emails(account_id, &changes.updated).await?;

            let account = account_id.to_owned();
            let destroyed = changes.destroyed.clone();
            let new_state = changes.new_state.clone();
            let created = self
                .write(move |tx| {
                    store::upsert_emails(tx, &account, &created)?;
                    store::upsert_emails(tx, &account, &updated)?;
                    store::delete_emails(tx, &account, &destroyed)?;
                    store::set_state(tx, &account, store::DataType::Email, &new_state)?;
                    Ok(created)
                })
                .await?;

            // 通知只针对新建的邮件, 且必须在数据落库之后 —— 用户点开通知时
            // 那封邮件必须已经能从本地读出来。
            if !created.is_empty() {
                self.events.new_mail(account_id, &created);
            }

            local_state = changes.new_state;
            if !changes.has_more_changes {
                return Ok(());
            }
        }
    }

    /// 首次同步: 取最近的一个窗口, 并记录服务端给出的完整 state。
    ///
    /// 记录的 state 覆盖整个账号而不只是这个窗口, 这是有意的 —— 后续增量能覆盖全部邮件,
    /// 窗口之外的历史邮件由界面滚动时按需分页补齐, 不影响增量的正确性。
    async fn bootstrap_emails(&self, account_id: &str) -> SyncResult<()> {
        let sid = self.server(account_id);
        let mut req = Request::new();
        let q = req.invoke(
            Call::query(DataType::Email, &sid)
                .sort(newest_first())
                .limit(BOOTSTRAP_WINDOW),
        );
        // 用结果引用把 query 的结果直接喂给 get, 省掉一轮往返。
        let g = req.invoke(
            Call::get(DataType::Email, &sid)
                .ids_ref(q.ids())
                .properties(EMAIL_META_PROPERTIES)
                .arg("bodyProperties", EMAIL_BODY_PROPERTIES.to_vec()),
        );
        let resp = self.call(&req).await?;
        if resp.invocations().count() < 2 {
            return Err(SyncError::Unhandled(
                "incomplete response to bootstrap request",
            ));
        }
        let got: GetResponse<WireEmail> = resp.get(&g).map_err(SyncError::Request)?;
        let emails: Vec<Email> = got.list.iter().map(to_store_email).collect();
        tracing::info!(account = %account_id, count = emails.len(), "bootstrapped emails");

        let account = account_id.to_owned();
        self.write(move |tx| {
            store::upsert_emails(tx, &account, &emails)?;
            store::set_state(tx, &account, store::DataType::Email, &got.state)
        })
        .await
    }

    pub(super) async fn fetch_emails(
        &self,
        account_id: &str,
        ids: &[String],
    ) -> SyncResult<Vec<Email>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(ids.len());
        for batch in chunk(ids, self.max_objects_in_get) {
            let mut req = Request::new();
            let h = req.invoke(email_meta_get(&self.server(account_id), batch));
            let resp = self.call(&req).await?;
            let got: GetResponse<WireEmail> = resp.get(&h).map_err(SyncError::Request)?;
            out.extend(got.list.iter().map(to_store_email));
        }
        Ok(out)
    }

    /// 丢弃失效的 state, 使下一次同步退回全量引导。清 state 与重新引导分两个事务:
    /// 引导内部会自行开启事务写入新的 state。
    pub(super) async fn reset_state(
        &self,
        account_id: &str,
        dt: store::DataType,
    ) -> SyncResult<()> {
        let account = account_id.to_owned();
        self.write(move |tx| store::reset_state(tx, &account, dt))
            .await
    }
}

pub(super) fn to_store_mailbox(m: &JmapMailbox) -> Mailbox {
    Mailbox {
        id: m.id.clone(),
        parent_id: m.parent_id.clone().unwrap_or_default(),
        name: m.name.clone(),
        role: m.role.clone().unwrap_or_default(),
        kind: String::new(),
        sort_order: i64::try_from(m.sort_order).unwrap_or(i64::MAX),
        total_emails: i64::try_from(m.total_emails).unwrap_or(i64::MAX),
        unread_emails: i64::try_from(m.unread_emails).unwrap_or(i64::MAX),
        total_threads: i64::try_from(m.total_threads).unwrap_or(i64::MAX),
        unread_threads: i64::try_from(m.unread_threads).unwrap_or(i64::MAX),
        my_rights: Some(mailbox_rights(m)),
        is_subscribed: m.is_subscribed,
    }
}

/// 把上游的定长权限结构摊平成 map。
///
/// 存成 map 而非固定列, 是因为共享邮箱的权限集合会随服务端演进增删
/// (Stalwart 的共享能力仍在扩展), 固定列意味着每加一项权限都要走一次 schema 迁移。
/// 权限只用于界面禁用操作, 不参与查询, 不需要列级索引。
fn mailbox_rights(m: &JmapMailbox) -> std::collections::BTreeMap<String, bool> {
    let Some(r) = &m.my_rights else {
        return std::collections::BTreeMap::new();
    };
    [
        ("mayReadItems", r.may_read_items),
        ("mayAddItems", r.may_add_items),
        ("mayRemoveItems", r.may_remove_items),
        ("maySetSeen", r.may_set_seen),
        ("maySetKeywords", r.may_set_keywords),
        ("mayCreateChild", r.may_create_child),
        ("mayRename", r.may_rename),
        ("mayDelete", r.may_delete),
        ("maySubmit", r.may_submit),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}

pub(super) fn to_store_email(e: &WireEmail) -> Email {
    let mut out = Email {
        id: e.id.clone(),
        blob_id: e.blob_id.clone(),
        thread_id: e.thread_id.clone(),
        subject: e.subject.clone(),
        from: to_store_addresses(&e.from),
        to: to_store_addresses(&e.to),
        cc: to_store_addresses(&e.cc),
        bcc: to_store_addresses(&e.bcc),
        reply_to: to_store_addresses(&e.reply_to),
        sent_at: e
            .sent_at
            .as_deref()
            .and_then(|s| s.parse::<Timestamp>().ok()),
        received_at: e.received_at.unwrap_or(Timestamp::UNIX_EPOCH),
        size: i64::try_from(e.size).unwrap_or(i64::MAX),
        preview: e.preview.clone(),
        has_attachment: e.has_attachment,
        signed: false,
        attachment_names: None,
        message_id: e.message_id.first().cloned().unwrap_or_default(),
        in_reply_to: e.in_reply_to.first().cloned().unwrap_or_default(),
        mailbox_ids: e
            .mailbox_ids
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| id.clone())
            .collect(),
        keywords: e
            .keywords
            .iter()
            .filter(|(_, on)| **on)
            .map(|(k, _)| k.clone())
            .collect(),
    };
    if let Some(bs) = &e.body_structure {
        out.attachment_names = Some(attachment_names(Some(bs)));
        if is_signed(bs) {
            out.signed = true;
            // 服务器把 smime.p7s 算作附件; 只有签名之外还有真正的附件时才显示回形针。
            out.has_attachment = e.has_attachment && has_real_attachment(bs);
        }
    }
    out
}

fn is_signature_part(t: &str) -> bool {
    let t = t.to_lowercase();
    t == "application/pkcs7-signature" || t == "application/x-pkcs7-signature"
}

/// 邮件是否带 S/MIME 签名: 顶层是 multipart/signed, 或不透明签名 (application/pkcs7-mime)。
fn is_signed(p: &BodyPart) -> bool {
    let t = p.kind.to_lowercase();
    t == "multipart/signed" || t == "application/pkcs7-mime" || t == "application/x-pkcs7-mime"
}

/// 收集结构树里附件的文件名, 判断标准同 [`has_real_attachment`]; 没有文件名的附件不列出。
/// 没有附件时是空列表, 落库时与"还没取过结构"的 NULL 区分开。
pub(super) fn attachment_names(p: Option<&BodyPart>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p) = p {
        collect_names(p, &mut out);
    }
    out
}

fn collect_names(p: &BodyPart, out: &mut Vec<String>) {
    if !p.sub_parts.is_empty() {
        for sp in &p.sub_parts {
            collect_names(sp, out);
        }
        return;
    }
    let name = p.name.trim();
    if has_real_attachment(p) && !name.is_empty() {
        out.push(name.to_owned());
    }
}

/// 结构树里除签名部件外还有没有附件: 标为 attachment 的部件,
/// 或没有标 inline 的非文本叶子 (内嵌图片标 inline, 不算)。
fn has_real_attachment(p: &BodyPart) -> bool {
    if !p.sub_parts.is_empty() {
        return p.sub_parts.iter().any(has_real_attachment);
    }
    let t = p.kind.to_lowercase();
    if is_signature_part(&t) || t.starts_with("multipart/") {
        return false;
    }
    match p.disposition.to_lowercase().as_str() {
        "attachment" => return true,
        "inline" => return false,
        _ => {}
    }
    !t.starts_with("text/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(kind: &str, disposition: &str, name: &str) -> BodyPart {
        BodyPart {
            kind: kind.into(),
            disposition: disposition.into(),
            name: name.into(),
            ..BodyPart::default()
        }
    }

    fn multi(kind: &str, sub_parts: Vec<BodyPart>) -> BodyPart {
        BodyPart {
            kind: kind.into(),
            sub_parts,
            ..BodyPart::default()
        }
    }

    // 附件名跳过正文、内嵌图片与 S/MIME 签名部件; 没有附件时是空列表而不是 None。
    #[test]
    fn test_attachment_names_from_structure() {
        let tree = multi(
            "multipart/signed",
            vec![
                multi(
                    "multipart/mixed",
                    vec![
                        multi(
                            "multipart/related",
                            vec![
                                part("text/html", "", ""),
                                part("image/png", "inline", "logo.png"),
                            ],
                        ),
                        part("application/pdf", "attachment", " 2611200000509.pdf "),
                        part("application/zip", "", "codes.zip"),
                    ],
                ),
                part("application/pkcs7-signature", "attachment", "smime.p7s"),
            ],
        );
        assert_eq!(
            attachment_names(Some(&tree)).join(","),
            "2611200000509.pdf,codes.zip"
        );
        assert!(attachment_names(Some(&BodyPart::typed("text/plain"))).is_empty());
    }

    // 签名邮件: 打上签名标记, smime.p7s 不算附件; 签名之外的真附件仍显示回形针。
    #[test]
    fn test_to_store_email_signed() {
        let sig = part("application/pkcs7-signature", "attachment", "");
        let html = multi(
            "multipart/related",
            vec![part("text/html", "", ""), part("image/png", "inline", "")],
        );
        let body = multi(
            "multipart/alternative",
            vec![BodyPart::typed("text/plain"), html],
        );
        let email = |bs: BodyPart| WireEmail {
            has_attachment: true,
            body_structure: Some(bs),
            ..WireEmail::default()
        };

        let got = to_store_email(&email(multi(
            "multipart/signed",
            vec![body.clone(), sig.clone()],
        )));
        assert!(got.signed && !got.has_attachment, "{got:?}");

        let mixed = multi(
            "multipart/mixed",
            vec![body, part("application/pdf", "attachment", "")],
        );
        let got = to_store_email(&email(multi("Multipart/Signed", vec![mixed.clone(), sig])));
        assert!(got.signed && got.has_attachment, "{got:?}");

        let got = to_store_email(&email(mixed));
        assert!(!got.signed && got.has_attachment, "{got:?}");
    }

    #[test]
    fn test_to_store_email_fields() {
        let e: WireEmail = serde_json::from_str(
            r#"{"id":"m1","threadId":"t","mailboxIds":{"in":true,"x":false},"keywords":{"$seen":true},
                "from":[{"name":null,"email":"a@example.com"},null],"messageId":["<x@y>"],
                "receivedAt":"2026-01-02T03:04:05Z","sentAt":"2026-01-02T11:04:05+08:00","subject":null}"#,
        )
        .unwrap();
        let got = to_store_email(&e);
        assert_eq!(got.mailbox_ids, vec!["in"]);
        assert_eq!(got.keywords, vec!["$seen"]);
        assert_eq!(got.from.len(), 1);
        assert_eq!(got.message_id, "<x@y>");
        assert_eq!(got.sent_at, Some(got.received_at));
        // 没取结构树时不写附件名。
        assert_eq!(got.attachment_names, None);
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};

    use super::super::testing::{client_with, fake_server, open_store, session_at};
    use super::super::{SyncEvents, Syncer};

    #[derive(Default)]
    struct Recorder {
        new_mail: Mutex<Vec<String>>,
        changed: AtomicUsize,
    }

    impl SyncEvents for Recorder {
        fn new_mail(&self, _account_id: &str, emails: &[Email]) {
            self.new_mail
                .lock()
                .unwrap()
                .extend(emails.iter().map(|e| e.id.clone()));
        }

        fn changed(&self, _account_id: &str) {
            self.changed.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn email(id: &str) -> Value {
        json!({"id": id, "threadId": id, "mailboxIds": {"inbox": true}, "subject": id,
               "receivedAt": "2026-01-01T00:00:00Z"})
    }

    // 引导 → 增量 (新邮件回调在落库之后) → state 过期时重新引导并对账删掉别处删除的邮件。
    #[tokio::test]
    async fn test_sync_mail_bootstrap_changes_and_rebootstrap() {
        let phase = Arc::new(AtomicUsize::new(0));
        let p = phase.clone();
        let (base, fake) = fake_server(
            move |name, args| {
                let phase = p.load(Ordering::SeqCst);
                let out = match (name, phase) {
                    ("Mailbox/get", _) => json!({"accountId": "a", "state": "mb1",
                        "list": [{"id": "inbox", "name": "Inbox", "role": "inbox", "totalEmails": 2}]}),
                    ("Mailbox/changes", _) => json!({"accountId": "a", "oldState": "mb1", "newState": "mb1",
                        "created": [], "updated": [], "destroyed": []}),
                    ("Email/query", 0) => json!({"ids": ["e1", "e2"]}),
                    ("Email/get", 0) => json!({"state": "em1", "list": [email("e1"), email("e2")]}),
                    ("Email/changes", 1) => {
                        assert_eq!(args["sinceState"], "em1");
                        json!({"oldState": "em1", "newState": "em2", "hasMoreChanges": false,
                               "created": ["e3"], "updated": [], "destroyed": ["e2"]})
                    }
                    ("Email/get", 1) => json!({"state": "em2", "list": [email("e3")]}),
                    ("Email/changes", 2) => {
                        return ("error".into(), json!({"type": "cannotCalculateChanges"}));
                    }
                    // 重新引导只拉最新一批; 对账的整账号 id 里没有 e1。
                    ("Email/query", 2) if args.get("calculateTotal").is_some() => {
                        json!({"ids": ["e3"], "total": 1})
                    }
                    ("Email/query", 2) => json!({"ids": ["e3"]}),
                    ("Email/get", 2) => json!({"state": "em9", "list": [email("e3")]}),
                    other => panic!("unexpected call {other:?}"),
                };
                (name.to_owned(), out)
            },
            axum::Router::new(),
        )
        .await;
        let (st, _dir) = open_store();
        let rec = Arc::new(Recorder::default());
        let session = session_at(
            &base,
            json!({"a": {"isPersonal": true, "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}}),
        );
        let s = Syncer::new(client_with(session), st.clone()).with_events(rec.clone());

        let ids = |st: &crate::store::Store| {
            let mut ids = st.local_email_ids("a").unwrap();
            ids.sort();
            ids
        };

        s.sync_mail("a").await.unwrap();
        assert_eq!(ids(&st), ["e1", "e2"]);
        assert_eq!(st.state("a", store::DataType::Email).unwrap(), "em1");
        assert_eq!(st.state("a", store::DataType::Mailbox).unwrap(), "mb1");
        assert!(
            rec.new_mail.lock().unwrap().is_empty(),
            "bootstrap is not new mail"
        );
        assert_eq!(rec.changed.load(Ordering::SeqCst), 1);
        // 引导的 query 与 get 在一个请求里, get 用结果引用。
        let calls = fake.calls.lock().unwrap().clone();
        let get = calls.iter().find(|(n, _)| n == "Email/get").unwrap();
        assert_eq!(get.1["#ids"]["name"], "Email/query");
        assert_eq!(
            get.1["bodyProperties"],
            json!(["type", "disposition", "name"])
        );

        phase.store(1, Ordering::SeqCst);
        s.sync_mail("a").await.unwrap();
        assert_eq!(ids(&st), ["e1", "e3"]);
        assert_eq!(*rec.new_mail.lock().unwrap(), ["e3"]);

        phase.store(2, Ordering::SeqCst);
        s.sync_mail("a").await.unwrap();
        assert_eq!(ids(&st), ["e3"]);
        assert_eq!(st.state("a", store::DataType::Email).unwrap(), "em9");
    }
}
