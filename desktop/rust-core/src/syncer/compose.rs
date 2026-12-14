//! 写信: 发送、草稿、签名发送、定时发送、发件身份。

use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::actions::first_set_error;
use super::{SyncError, SyncResult, Syncer};
use crate::AppError;
use crate::gojson::null_default;
use crate::jmap::{
    Call, Client, DataType, GetResponse, Identity, ImportResponse, Request, SetResponse, capability,
};
use crate::store::Address;

/// 发送前给整封邮件加签名 (S/MIME): 收到服务器组装好的 RFC 5322 原文, 返回签过名的原文。
pub type Signer = Arc<dyn Fn(&[u8]) -> Result<Vec<u8>, AppError> + Send + Sync>;

/// 一封待发送或待保存的邮件。
#[derive(Clone, Default)]
pub struct Draft {
    pub account_id: String,
    pub identity_id: String,

    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    /// 与 `html_body` 至少要有一个。两者都给时构成 multipart/alternative,
    /// 收件人的客户端自行选择渲染哪个。
    pub text_body: String,
    pub html_body: String,

    /// 用于把回复挂进原线程。缺了它们, 回复在对方客户端里会显示成一封孤立的新邮件。
    pub in_reply_to: String,
    pub references: Vec<String>,

    /// 引用服务器上已存在的 blob。作为附件转发时就是原邮件的 blob, 不需要下载再上传一遍。
    pub attachments: Vec<Attachment>,

    /// 来自所选发件身份, 写进邮件的 From 头。
    /// 服务器不会按提交时的 identityId 补 From, 漏了它对方看到的就是"无发件人"。
    pub from_email: String,
    pub from_name: String,
    /// 请求已读回执 (Disposition-Notification-To)。
    pub request_read_receipt: bool,
    /// 有值时定时发送 (SMTP FUTURERELEASE 的 HOLDFOR), 不能晚于服务器允许的最大延迟。
    pub send_at: Option<Timestamp>,
    /// 被这次发送/保存取代的旧草稿, 成功后删除。
    pub replace_draft_id: String,
    /// 有值时发送前给整封邮件加签名。签不了就不发 —— 绝不在用户要求签名时发出未签名的邮件。
    pub sign: Option<Signer>,
}

/// 对一个已上传 blob 的引用。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    pub blob_id: String,
    pub kind: String,
    pub name: String,
    /// 非空时作为内嵌部件 (正文里 cid: 引用的图片), 回复与转发时保留原邮件的内嵌图片。
    pub cid: String,
}

/// 保存草稿的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedDraft {
    pub id: String,
    /// 与 `Draft::attachments` 一一对应, blob_id 换成新草稿里对应部件的 blob。
    pub attachments: Vec<Attachment>,
}

/// 尚未发出的定时邮件。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledSend {
    pub submission_id: String,
    pub email_id: String,
    /// Go 的零值时间 `0001-01-01T00:00:00Z` 表示没有。
    #[serde(serialize_with = "crate::go_time::serialize")]
    pub send_at: Option<Timestamp>,
}

/// 新建邮件的线路形态, 字段与省略规则同 go-jmap 的 `email.Email` (零值字段不发)。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OutgoingEmail {
    pub mailbox_ids: Map<String, Value>,
    pub keywords: Map<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub in_reply_to: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<OutAddress>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<OutAddress>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<OutAddress>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bcc: Vec<OutAddress>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subject: String,
    pub sent_at: String,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub body_values: Map<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub text_body: Vec<OutPart>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub html_body: Vec<OutPart>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<OutPart>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(super) struct OutAddress {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub email: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OutPart {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub part_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub blob_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(rename = "type", skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub disposition: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cid: String,
}

/// 读回草稿附件用的部件形态。
#[derive(Debug, Default, Deserialize)]
struct PartRef {
    #[serde(rename = "blobId", default, deserialize_with = "null_default")]
    blob_id: String,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    cid: String,
}

#[derive(Debug, Default, Deserialize)]
struct EmailAttachments {
    #[serde(default, deserialize_with = "null_default")]
    attachments: Vec<Option<PartRef>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlobOnly {
    #[serde(default, deserialize_with = "null_default")]
    blob_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Submission {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
    #[serde(default, deserialize_with = "null_default")]
    email_id: String,
    #[serde(default)]
    send_at: Option<Timestamp>,
}

/// 提交的信封与提交成功后邮件要换到的文件夹。
struct Submit<'a> {
    envelope: Option<Map<String, Value>>,
    draft_mailbox_id: &'a str,
    sent_mailbox_id: &'a str,
}

/// 签名发送时已建出、成功前要删掉的临时邮件。发送中途被取消 (future 被丢弃) 时另起任务删掉它们。
struct Leftovers {
    client: Client,
    account: String,
    ids: Vec<String>,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        if self.ids.is_empty() {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (client, account, ids) = (
            self.client.clone(),
            self.account.clone(),
            std::mem::take(&mut self.ids),
        );
        handle.spawn(async move {
            let mut req = Request::new();
            req.invoke(Call::set(DataType::Email, &account).destroy(ids));
            if let Err(err) = tokio::time::timeout(Duration::from_secs(30), client.call(&req)).await
            {
                tracing::warn!(error = %err, "destroy temporary signing copies");
            }
        });
    }
}

impl Syncer {
    /// 列出该账号可用的发件身份。
    /// 服务器没有公布发信能力 (只读代理、归档账号) 时没有发件身份, 不发请求。
    pub async fn identities(&self, account_id: &str) -> SyncResult<Vec<Identity>> {
        if self.lacks(account_id, capability::SUBMISSION) {
            return Ok(Vec::new());
        }
        let mut req = Request::new();
        let h = req.invoke(Call::get(DataType::Identity, &self.server(account_id)));
        let resp = self.call(&req).await?;
        let got: GetResponse<Identity> = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Identity/get"))?;
        Ok(got.list)
    }

    /// 创建邮件并提交发送。
    ///
    /// 全程一个请求完成: Email/set 建草稿, EmailSubmission/set 用结果引用
    /// 引用刚创建的邮件 id 提交, 同一个调用里再把邮件从草稿箱移到已发送。
    /// 拆成多次请求会留下中间态 —— 建好了但没发出去的草稿, 或发出去了却还躺在草稿箱里的邮件。
    pub async fn send(
        &self,
        d: &Draft,
        draft_mailbox_id: &str,
        sent_mailbox_id: &str,
    ) -> SyncResult<()> {
        self.require(&d.account_id, capability::SUBMISSION)?;
        if d.identity_id.is_empty() {
            return Err(SyncError::NoIdentity);
        }
        if d.from_email.is_empty() {
            return Err(SyncError::IdentityNotFound);
        }
        if d.to.is_empty() && d.cc.is_empty() && d.bcc.is_empty() {
            return Err(SyncError::NoRecipients);
        }
        if draft_mailbox_id.is_empty() {
            return Err(SyncError::NoDraftsMailbox);
        }

        let msg = build_email(d, draft_mailbox_id);

        let mut envelope: Option<Map<String, Value>> = None;
        if let Some(send_at) = d.send_at {
            let hold = send_at.as_second() - Timestamp::now().as_second();
            if hold <= 0 {
                return Err(SyncError::ScheduleInPast);
            }
            let max = self.max_delayed_send(&d.account_id);
            if max <= 0 || hold > max {
                return Err(SyncError::ScheduleTooLate);
            }
            if d.from_email.is_empty() {
                return Err(SyncError::ScheduleNoSender);
            }
            envelope = Some(envelope_from(
                &d.from_email,
                Some(json!({"HOLDFOR": hold.to_string()})),
            ));
        }
        if d.sign.is_some() && !d.bcc.is_empty() && envelope.is_none() {
            envelope = Some(envelope_from(&d.from_email, None));
        }
        if let Some(env) = envelope.as_mut() {
            let rcpt: Vec<Value> =
                d.to.iter()
                    .chain(&d.cc)
                    .chain(&d.bcc)
                    .map(|a| json!({"email": a.email}))
                    .collect();
            env.insert("rcptTo".into(), Value::Array(rcpt));
        }

        if let Some(sign) = &d.sign {
            return self
                .send_signed(d, sign, &msg, envelope, draft_mailbox_id, sent_mailbox_id)
                .await;
        }

        let sid = self.server(&d.account_id);
        let mut req = Request::new();
        let created = req.invoke(self.email_create(d, &msg));
        // onSuccessUpdateEmail 让服务端在提交成功后原子地改邮件: 去掉 $draft 标志, 从草稿箱移到已发送。
        let submitted = req.invoke(submission_set(
            &sid,
            &d.identity_id,
            "#draft",
            envelope,
            draft_mailbox_id,
            sent_mailbox_id,
        ));
        let resp = self.call(&req).await?;
        if resp.invocations().count() < 2 {
            return Err(SyncError::Unhandled("incomplete response to send request"));
        }
        if let Ok(set) = resp.get::<SetResponse>(&created) {
            first_set_error(&set.not_created)?;
        }
        if let Ok(sent) = resp.get::<SetResponse>(&submitted) {
            first_set_error(&sent.not_created)?;
        }

        // 旧草稿在发送成功之后再删: 同一个请求里先删, 发送失败时用户唯一的副本也没了。
        self.destroy_replaced(d).await;
        self.sync_mail(&d.account_id).await
    }

    /// 发送签名邮件。签名必须覆盖发出去的每个字节, 所以不能让服务器在提交时再组装:
    ///
    ///  1. Email/set 建一封临时草稿, 让服务器照常组装 MIME (结构与未签名发送完全一致), 取回原文;
    ///  2. 签名函数把原文改成 multipart/signed, 上传后 Email/import 进草稿箱;
    ///  3. 提交导入的那封, 成功后照常移到已发送, 同时删除临时草稿。
    ///
    /// 任何一步失败都清理已建的临时邮件并返回错误; 用户原来的草稿只在成功后删除。
    async fn send_signed(
        &self,
        d: &Draft,
        sign: &Signer,
        msg: &OutgoingEmail,
        envelope: Option<Map<String, Value>>,
        draft_mailbox_id: &str,
        sent_mailbox_id: &str,
    ) -> SyncResult<()> {
        let (tmp_id, blob_id) = self.create_for_signing(d, msg).await?;
        let mut leftovers = Leftovers {
            client: self.client.clone(),
            account: self.server(&d.account_id),
            ids: vec![tmp_id],
        };
        let submit = Submit {
            envelope,
            draft_mailbox_id,
            sent_mailbox_id,
        };
        let result = self
            .sign_and_submit(d, sign, &blob_id, submit, &mut leftovers.ids)
            .await;
        // 正常结束时就地删掉临时邮件 (不等丢弃守卫), 调用方返回时它们已经不在了。
        let ids = std::mem::take(&mut leftovers.ids);
        if !ids.is_empty() {
            let call = Call::set(DataType::Email, &self.server(&d.account_id)).destroy(ids);
            match tokio::time::timeout(Duration::from_secs(30), self.set_emails(call)).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => tracing::warn!(error = %err, "destroy temporary signing copies"),
                Err(_) => tracing::warn!("destroy temporary signing copies: timed out"),
            }
        }
        result?;
        self.destroy_replaced(d).await;
        self.sync_mail(&d.account_id).await
    }

    async fn sign_and_submit(
        &self,
        d: &Draft,
        sign: &Signer,
        blob_id: &str,
        submit: Submit<'_>,
        leftovers: &mut Vec<String>,
    ) -> SyncResult<()> {
        let Submit {
            envelope,
            draft_mailbox_id,
            sent_mailbox_id,
        } = submit;
        let raw = self.raw_message(&d.account_id, blob_id).await?;
        let signed = sign(&raw).map_err(SyncError::Sign)?;
        let up = self
            .upload(
                &d.account_id,
                "message/rfc822",
                signed,
                "upload signed message",
            )
            .await?;

        let sid = self.server(&d.account_id);
        let mut emails = Map::new();
        emails.insert(
            "signed".into(),
            json!({
                "blobId": up.blob_id,
                "mailboxIds": {draft_mailbox_id: true},
                "keywords": {"$draft": true, "$seen": true},
            }),
        );
        let mut imp = Request::new();
        let h = imp.invoke(Call::email_import(&sid, emails));
        let resp = self.call(&imp).await?;
        let res: ImportResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Email/import"))?;
        first_set_error(&res.not_created)?;
        let created = res
            .created_id("signed")
            .filter(|id| !id.is_empty())
            .ok_or(SyncError::Unhandled("signed message not imported"))?
            .to_owned();
        leftovers.push(created.clone());

        let mut req = Request::new();
        let h = req.invoke(submission_set(
            &sid,
            &d.identity_id,
            &created,
            envelope,
            draft_mailbox_id,
            sent_mailbox_id,
        ));
        let resp = self.call(&req).await?;
        let sent: SetResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to EmailSubmission/set"))?;
        first_set_error(&sent.not_created)?;
        // 已提交: 签名的那封留下 (移到已发送), 只删临时草稿。
        leftovers.truncate(1);
        Ok(())
    }

    /// 建临时草稿并返回它的 id 与原文 blob id。
    async fn create_for_signing(
        &self,
        d: &Draft,
        msg: &OutgoingEmail,
    ) -> SyncResult<(String, String)> {
        let mut req = Request::new();
        let h = req.invoke(self.email_create(d, msg));
        let resp = self.call(&req).await?;
        let set: SetResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Email/set"))?;
        first_set_error(&set.not_created)?;
        let created = set
            .created
            .get("draft")
            .ok_or(SyncError::Unhandled("draft not created"))?;
        let id = created
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or(SyncError::Unhandled("draft not created"))?
            .to_owned();
        if let Some(blob) = created
            .get("blobId")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty())
        {
            return Ok((id, blob.to_owned()));
        }
        // RFC 8621 要求 created 里带 blobId; 服务器没给时再查一次。
        let mut get = Request::new();
        let h = get.invoke(
            Call::get(DataType::Email, &self.server(&d.account_id))
                .ids(vec![id.clone()])
                .properties(["blobId"]),
        );
        if let Ok(resp) = self.call(&get).await
            && let Ok(got) = resp.get::<GetResponse<BlobOnly>>(&h)
            && got.list.len() == 1
            && let Some(first) = got.list.first()
            && !first.blob_id.is_empty()
        {
            return Ok((id, first.blob_id.clone()));
        }
        let _ = self.destroy_email(&d.account_id, &id).await;
        Err(SyncError::Unhandled(
            "server did not return the draft's blob id",
        ))
    }

    /// 把邮件存进草稿箱并返回新草稿 id; `replace_draft_id` 指向的旧版本随后删除。
    /// JMAP 的邮件内容不可修改, 更新草稿只能"建新删旧"。
    ///
    /// 附件引用旧草稿的部件时, 旧草稿删掉后这些 blob 在有的服务器上随之失效
    /// (czlmail-gateway 的部件 blob id 由邮件 id 与部件号组成; Stalwart 按内容寻址, 不受影响)。
    /// 所以同时返回新草稿里的附件引用, 之后的保存与发送要用它们, 否则服务器报 blobNotFound。
    /// 草稿存好之后的同步失败时, 结果连同错误一起交回 (草稿已在服务器上)。
    pub async fn save_draft(
        &self,
        d: &Draft,
        draft_mailbox_id: &str,
    ) -> (Option<SavedDraft>, SyncResult<()>) {
        if draft_mailbox_id.is_empty() {
            return (None, Err(SyncError::NoDraftsMailbox));
        }
        let msg = build_email(d, draft_mailbox_id);
        let mut req = Request::new();
        let h = req.invoke(self.email_create(d, &msg));
        let created_id = async {
            let resp = self.call(&req).await?;
            let set: SetResponse = resp
                .get(&h)
                .map_err(|_| SyncError::Unhandled("unexpected response to Email/set"))?;
            first_set_error(&set.not_created)?;
            set.created_id("draft")
                .map(str::to_owned)
                .ok_or(SyncError::Unhandled("draft not created"))
        };
        let id = match created_id.await {
            Ok(id) => id,
            Err(err) => return (None, Err(err)),
        };
        let mut saved = SavedDraft {
            id: id.clone(),
            attachments: d.attachments.clone(),
        };
        if !d.attachments.is_empty() {
            match self.email_attachments(&d.account_id, &id).await {
                Ok(got) => saved.attachments = rebind_attachments(&d.attachments, &got),
                // 草稿已存好, 只是拿不到新引用; 沿用旧引用, 下一次保存再试。
                Err(err) => tracing::warn!(error = %err, "read attachments of saved draft"),
            }
        }
        if !d.replace_draft_id.is_empty()
            && d.replace_draft_id != id
            && let Err(err) = self.destroy_email(&d.account_id, &d.replace_draft_id).await
        {
            tracing::warn!(error = %err, "destroy replaced draft");
        }
        let synced = self.sync_mail(&d.account_id).await;
        (Some(saved), synced)
    }

    /// 读取一封邮件的附件 (含内嵌部件) 引用。
    async fn email_attachments(&self, account_id: &str, id: &str) -> SyncResult<Vec<Attachment>> {
        let mut req = Request::new();
        let h = req.invoke(
            Call::get(DataType::Email, &self.server(account_id))
                .ids(vec![id.to_owned()])
                .properties(["attachments"])
                .arg("bodyProperties", vec!["blobId", "type", "name", "cid"]),
        );
        let resp = self.call(&req).await?;
        let got: GetResponse<EmailAttachments> = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("saved draft not found"))?;
        let [only] = got.list.as_slice() else {
            return Err(SyncError::Unhandled("saved draft not found"));
        };
        Ok(only
            .attachments
            .iter()
            .flatten()
            .map(|p| Attachment {
                blob_id: p.blob_id.clone(),
                kind: p.kind.clone(),
                name: p.name.clone(),
                cid: p.cid.clone(),
            })
            .collect())
    }

    /// 构造 Email/set 的创建调用。按名写入的头 ("header:Xxx:asText", Stalwart 拒绝 headers 数组) 在这里补上。
    fn email_create(&self, d: &Draft, msg: &OutgoingEmail) -> Call {
        let mut obj = match serde_json::to_value(msg) {
            Ok(Value::Object(obj)) => obj,
            _ => Map::new(),
        };
        if d.request_read_receipt && !d.from_email.is_empty() {
            obj.insert(
                "header:Disposition-Notification-To:asText".into(),
                Value::String(d.from_email.clone()),
            );
        }
        Call::set(DataType::Email, &self.server(&d.account_id)).create("draft", Value::Object(obj))
    }

    /// 删除一封邮件; 服务端放进 notDestroyed 的拒绝也作为错误返回。
    async fn destroy_email(&self, account_id: &str, id: &str) -> SyncResult<()> {
        let call = Call::set(DataType::Email, &self.server(account_id)).destroy([id]);
        self.set_emails(call).await.map(|_| ())
    }

    async fn destroy_replaced(&self, d: &Draft) {
        if !d.replace_draft_id.is_empty()
            && let Err(err) = self.destroy_email(&d.account_id, &d.replace_draft_id).await
        {
            tracing::warn!(error = %err, "destroy replaced draft");
        }
    }

    /// 服务器允许的最长定时发送秒数, 不支持时为 0。
    pub fn max_delayed_send(&self, account_id: &str) -> i64 {
        #[derive(Deserialize, Default)]
        #[serde(rename_all = "camelCase")]
        struct Cap {
            #[serde(default, deserialize_with = "null_default")]
            max_delayed_send: i64,
            #[serde(default, deserialize_with = "null_default")]
            submission_extensions: Map<String, Value>,
        }
        let Some(acc) = self.account(account_id) else {
            return 0;
        };
        let Some(Ok(cap)) = acc.capability::<Cap>(capability::SUBMISSION) else {
            return 0;
        };
        if !cap.submission_extensions.contains_key("FUTURERELEASE") {
            return 0;
        }
        cap.max_delayed_send
    }

    /// 修改发件身份的签名。签名存在服务端, 所有客户端共用。
    pub async fn update_signature(
        &self,
        account_id: &str,
        identity_id: &str,
        text: &str,
        html: &str,
    ) -> SyncResult<()> {
        let mut req = Request::new();
        let h = req.invoke(
            Call::set(DataType::Identity, &self.server(account_id)).update(
                identity_id,
                json!({"textSignature": text, "htmlSignature": html}),
            ),
        );
        let resp = match self.call(&req).await {
            Ok(resp) => resp,
            Err(err) if err.method_error_type().is_some_and(identity_read_only) => {
                return Err(SyncError::IdentityReadOnly);
            }
            Err(err) => return Err(err),
        };
        let set: SetResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Identity/set"))?;
        if let Some(e) = set.not_updated.get(identity_id) {
            if identity_read_only(&e.error_type) {
                return Err(SyncError::IdentityReadOnly);
            }
            return Err(SyncError::Rejected {
                what: "identity update".into(),
                error: e.clone(),
            });
        }
        Ok(())
    }

    /// 列出账号里等待发出的定时邮件。
    pub async fn scheduled_sends(&self, account_id: &str) -> SyncResult<Vec<ScheduledSend>> {
        if self.lacks(account_id, capability::SUBMISSION) {
            return Ok(Vec::new());
        }
        let sid = self.server(account_id);
        let mut req = Request::new();
        let q = req.invoke(
            Call::query(DataType::EmailSubmission, &sid).filter(json!({"undoStatus": "pending"})),
        );
        let g = req.invoke(Call::get(DataType::EmailSubmission, &sid).ids_ref(q.ids()));
        let resp = self.call(&req).await?;
        let got: GetResponse<Submission> = resp
            .get(&g)
            .map_err(|_| SyncError::Unhandled("unexpected response to EmailSubmission/get"))?;
        Ok(got
            .list
            .into_iter()
            .map(|sub| ScheduledSend {
                submission_id: sub.id,
                email_id: sub.email_id,
                send_at: sub.send_at,
            })
            .collect())
    }

    /// 取消定时发送, 并把邮件放回草稿箱供继续编辑。
    pub async fn cancel_scheduled_send(
        &self,
        account_id: &str,
        submission_id: &str,
        email_id: &str,
        draft_mailbox_id: &str,
    ) -> SyncResult<()> {
        let sid = self.server(account_id);
        let mut req = Request::new();
        let h = req.invoke(
            Call::set(DataType::EmailSubmission, &sid)
                .update(submission_id, json!({"undoStatus": "canceled"})),
        );
        let resp = self.call(&req).await?;
        if let Ok(set) = resp.get::<SetResponse>(&h)
            && let Some(e) = set.not_updated.get(submission_id)
        {
            return Err(SyncError::Rejected {
                what: "cancel scheduled send".into(),
                error: e.clone(),
            });
        }
        if !email_id.is_empty() && !draft_mailbox_id.is_empty() {
            let mut mv = Request::new();
            mv.invoke(Call::set(DataType::Email, &sid).update(
                email_id,
                json!({"mailboxIds": {draft_mailbox_id: true}, "keywords/$draft": true}),
            ));
            if let Err(err) = self.call(&mv).await {
                tracing::warn!(error = %err, "move canceled email to drafts");
            }
        }
        self.sync_account(account_id).await
    }
}

/// Identity/set 的错误类型是不是没有权限。
fn identity_read_only(kind: &str) -> bool {
    kind == "forbidden" || kind == "accountReadOnly"
}

fn envelope_from(email: &str, parameters: Option<Value>) -> Map<String, Value> {
    let mut mail_from = Map::new();
    mail_from.insert("email".into(), Value::String(email.to_owned()));
    if let Some(p) = parameters {
        mail_from.insert("parameters".into(), p);
    }
    let mut env = Map::new();
    env.insert("mailFrom".into(), Value::Object(mail_from));
    env
}

/// EmailSubmission/set: 提交 `email_id` (可以是 `#创建 id`), 成功后按 [`on_send_patch`] 改邮件。
fn submission_set(
    account: &str,
    identity_id: &str,
    email_id: &str,
    envelope: Option<Map<String, Value>>,
    draft_mailbox_id: &str,
    sent_mailbox_id: &str,
) -> Call {
    let mut sub = Map::new();
    sub.insert("identityId".into(), Value::String(identity_id.to_owned()));
    sub.insert("emailId".into(), Value::String(email_id.to_owned()));
    if let Some(env) = envelope {
        sub.insert("envelope".into(), Value::Object(env));
    }
    let mut on_success = Map::new();
    on_success.insert(
        "#sub".into(),
        on_send_patch(draft_mailbox_id, sent_mailbox_id),
    );
    Call::set(DataType::EmailSubmission, account)
        .create("sub", Value::Object(sub))
        .arg("onSuccessUpdateEmail", Value::Object(on_success))
}

/// 发送成功后对邮件的修改。
fn on_send_patch(draft_mailbox_id: &str, sent_mailbox_id: &str) -> Value {
    let mut patch = Map::new();
    patch.insert("keywords/$draft".into(), Value::Null);
    patch.insert(format!("mailboxIds/{draft_mailbox_id}"), Value::Null);
    // 服务器没有已发送邮箱时只去掉草稿归属, 不硬造一个。
    if !sent_mailbox_id.is_empty() {
        patch.insert(format!("mailboxIds/{sent_mailbox_id}"), Value::Bool(true));
    }
    Value::Object(patch)
}

/// 当前时间, 写法同 Go 的 `time.Now()` 序列化 (RFC 3339, 本地时区, 小数秒去掉末尾的 0)。
fn now_rfc3339() -> String {
    crate::pim::datetime::go_rfc3339(&Timestamp::now().to_zoned_datetime(TimeZone::system()))
}

pub(super) fn build_email(d: &Draft, draft_mailbox_id: &str) -> OutgoingEmail {
    let mut msg = OutgoingEmail {
        subject: d.subject.clone(),
        from: out_addresses(&from_address(d)),
        to: out_addresses(&d.to),
        cc: out_addresses(&d.cc),
        bcc: out_addresses(&d.bcc),
        sent_at: now_rfc3339(),
        references: d.references.clone(),
        ..OutgoingEmail::default()
    };
    msg.mailbox_ids
        .insert(draft_mailbox_id.to_owned(), Value::Bool(true));
    msg.keywords.insert("$draft".into(), Value::Bool(true));
    msg.keywords.insert("$seen".into(), Value::Bool(true));
    if !d.in_reply_to.is_empty() {
        msg.in_reply_to = vec![d.in_reply_to.clone()];
    }

    // partId 是本次请求内的自定义标识, 把 bodyValues 与 textBody/htmlBody 关联起来。
    if !d.text_body.is_empty() {
        msg.body_values.insert(
            "text".into(),
            json!({"value": d.text_body, "isTruncated": false}),
        );
        msg.text_body = vec![OutPart {
            part_id: "text".into(),
            kind: "text/plain".into(),
            ..OutPart::default()
        }];
    }
    if !d.html_body.is_empty() {
        msg.body_values.insert(
            "html".into(),
            json!({"value": d.html_body, "isTruncated": false}),
        );
        msg.html_body = vec![OutPart {
            part_id: "html".into(),
            kind: "text/html".into(),
            ..OutPart::default()
        }];
    }

    for a in d.attachments.iter().filter(|a| !a.blob_id.is_empty()) {
        let cid = a.cid.trim_matches(|c| c == '<' || c == '>').to_owned(); // JMAP 的 cid 不带尖括号
        msg.attachments.push(OutPart {
            blob_id: a.blob_id.clone(),
            kind: a.kind.clone(),
            name: a.name.clone(),
            disposition: if a.cid.is_empty() {
                "attachment"
            } else {
                "inline"
            }
            .into(),
            cid: if a.cid.is_empty() { String::new() } else { cid },
            ..OutPart::default()
        });
    }
    msg
}

fn from_address(d: &Draft) -> Vec<Address> {
    if d.from_email.is_empty() {
        return Vec::new();
    }
    vec![Address {
        name: d.from_name.clone(),
        email: d.from_email.clone(),
    }]
}

fn out_addresses(list: &[Address]) -> Vec<OutAddress> {
    list.iter()
        .map(|a| OutAddress {
            name: a.name.clone(),
            email: a.email.clone(),
        })
        .collect()
}

/// 把发出去的附件引用对应到新草稿里的部件, 返回换了 blob_id 的副本 (顺序与 sent 一致)。
/// 先按 cid + 文件名 + 类型配对, 再按 cid + 文件名; 仍剩下的只在两边个数相同时按顺序配对
/// 且每一对类型相同 (服务器改写了文件名时), 否则保持原引用 —— 宁可留着旧 blob, 也不把附件张冠李戴。
pub(super) fn rebind_attachments(sent: &[Attachment], got: &[Attachment]) -> Vec<Attachment> {
    let mut out = sent.to_vec();
    let mut used = vec![false; got.len()];
    let mut done = vec![false; sent.len()];
    let cid = |a: &Attachment| a.cid.trim_matches(|c| c == '<' || c == '>').to_owned();

    let mut pass = |same: &dyn Fn(&Attachment, &Attachment) -> bool| {
        for (i, a) in sent.iter().enumerate() {
            if done[i] || a.blob_id.is_empty() {
                continue;
            }
            for (j, b) in got.iter().enumerate() {
                if !used[j] && !b.blob_id.is_empty() && cid(a) == cid(b) && same(a, b) {
                    b.blob_id.clone_into(&mut out[i].blob_id);
                    used[j] = true;
                    done[i] = true;
                    break;
                }
            }
        }
    };
    pass(&|a, b| a.name == b.name && a.kind.eq_ignore_ascii_case(&b.kind));
    pass(&|a, b| a.name == b.name);

    // 按顺序配对: 内嵌部件与普通附件分开, 各自剩下的个数相同才做。
    for inline in [false, true] {
        let rest: Vec<usize> = sent
            .iter()
            .enumerate()
            .filter(|(i, a)| !done[*i] && !a.blob_id.is_empty() && !cid(a).is_empty() == inline)
            .map(|(i, _)| i)
            .collect();
        let free: Vec<usize> = got
            .iter()
            .enumerate()
            .filter(|(j, b)| !used[*j] && !b.blob_id.is_empty() && !cid(b).is_empty() == inline)
            .map(|(j, _)| j)
            .collect();
        if rest.is_empty() || rest.len() != free.len() {
            continue;
        }
        // 按顺序对上的每一对类型也要相同: 服务器既改了文件名又调换了顺序时宁可不配, 不把附件张冠李戴。
        let same_types = rest
            .iter()
            .zip(&free)
            .all(|(i, j)| sent[*i].kind.eq_ignore_ascii_case(&got[*j].kind));
        if !same_types {
            continue;
        }
        for (i, j) in rest.iter().zip(&free) {
            got[*j].blob_id.clone_into(&mut out[*i].blob_id);
            used[*j] = true;
        }
    }
    out
}

#[cfg(test)]
mod tests;
