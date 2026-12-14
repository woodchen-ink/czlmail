//! 写信 (Go `api_mail.go` 的写信部分与 `compose_accounts.go` 的草稿换账号): 发送、存草稿、丢弃草稿、定时发送。
//!
//! 发件身份与签名在 [`super::compose_identities`], 附件搬家在 [`super::compose_transfer`],
//! 附件的上传、预览与落地在 [`super::attachment`] / [`super::attachment_local`],
//! S/MIME 在 [`super::smime_api`], 正文图片缓存在 [`super::image_cache`], 本地路径在 [`super::local_paths`]。
//! 这些领域共用的进程内状态 (宿主、图片缓存、头像服务、证书存储) 都在 [`ComposeState`] 里。

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, PoisonError, RwLock},
};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    App, Args, LocalMethod, args::reply, attachment, attachment_local, compose_identities,
    compose_transfer, image_cache, smime_api,
};
use crate::{
    AppError, AppResult,
    gojson::null_default,
    shell::{DesktopHost, DialogError, FileDialog},
    store::{Address, Store},
    syncer::{Attachment, Draft},
};

/// 分开发送的人数上限: 每封都是一次独立提交, 太多会触发服务器的发信频率限制。
const MAX_SEPARATE_RECIPIENTS: usize = 100;

/// 写信、附件、本地路径共用的进程内状态。
#[derive(Default)]
pub(crate) struct ComposeState {
    /// 桌面壳提供的宿主能力 (文件对话框); 没挂上时对话框按打不开处理。
    desktop: RwLock<Option<Arc<dyn DesktopHost>>>,
    /// 本机目录的根 (附件落地、图片缓存): 测试与移动端换成自己的目录, 为空时按平台规则定位。
    local_base: RwLock<Option<PathBuf>>,
    pub(super) images: OnceLock<image_cache::Images>,
    pub(super) avatars: OnceLock<Option<crate::avatar::Service>>,
    pub(super) certificates: smime_api::Certificates,
    pub(super) files: attachment_local::Files,
}

impl ComposeState {
    pub(super) fn desktop(&self) -> Option<Arc<dyn DesktopHost>> {
        self.desktop
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn local_base(&self) -> Option<PathBuf> {
        self.local_base
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl App {
    /// 挂上桌面壳的宿主能力 (文件对话框等)。壳在创建 App 后调用一次。
    pub fn set_desktop_host(&self, host: Arc<dyn DesktopHost>) {
        // 待统一: 各领域各有一个宿主槽, 接线时并成一个。
        self.set_mail_host(host.clone());
        self.set_session_host(host.clone());
        *self
            .compose
            .desktop
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(host);
    }

    /// 保存对话框; 没有宿主或对话框打不开时报错, 用户取消为 `None`。
    pub(super) async fn save_file_dialog(
        &self,
        dialog: FileDialog,
    ) -> Result<Option<PathBuf>, DialogError> {
        let host = self.compose.desktop().ok_or(DialogError)?;
        host.save_file_dialog(dialog).await
    }

    pub(super) async fn open_file_dialog(
        &self,
        dialog: FileDialog,
    ) -> Result<Option<PathBuf>, DialogError> {
        let host = self.compose.desktop().ok_or(DialogError)?;
        host.open_file_dialog(dialog).await
    }

    pub(super) async fn open_files_dialog(
        &self,
        dialog: FileDialog,
    ) -> Result<Vec<PathBuf>, DialogError> {
        let host = self.compose.desktop().ok_or(DialogError)?;
        host.open_files_dialog(dialog).await
    }

    /// 换掉附件落地与图片缓存所在的根目录 (移动端的缓存目录、测试的临时目录)。
    /// 要在第一次用到图片缓存之前调用。
    pub fn set_local_base(&self, dir: PathBuf) {
        *self
            .compose
            .local_base
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(dir);
    }
}

/// 写信相关领域里只读写本地的方法。
pub(super) fn method(name: &str) -> Option<LocalMethod> {
    image_cache::method(name).or_else(|| smime_api::method(name))
}

/// 写信相关领域里要访问服务器或宿主的方法。
pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    if let Some(r) = dispatch_compose(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = compose_identities::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = compose_transfer::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = attachment::dispatch(app, method, args).await {
        return Some(r);
    }
    if let Some(r) = attachment_local::dispatch(app, method, args).await {
        return Some(r);
    }
    smime_api::dispatch(app, method, args).await
}

/// 本领域 `dispatch` 认得的方法 (测试列覆盖用)。
#[cfg(test)]
pub(super) fn is_async(name: &str) -> bool {
    ASYNC_METHODS.contains(&name)
        || compose_identities::ASYNC_METHODS.contains(&name)
        || compose_transfer::ASYNC_METHODS.contains(&name)
        || attachment::ASYNC_METHODS.contains(&name)
        || attachment_local::ASYNC_METHODS.contains(&name)
        || smime_api::ASYNC_METHODS.contains(&name)
}

#[cfg(test)]
const ASYNC_METHODS: &[&str] = &[
    "SendEmail",
    "SaveDraft",
    "SaveDraftRefs",
    "DiscardDraft",
    "MaxDelayedSend",
    "ListScheduledSends",
    "CancelScheduledSend",
];

async fn dispatch_compose(app: &Arc<App>, method: &str, args: &Args) -> Option<AppResult<Value>> {
    Some(match method {
        "SendEmail" => {
            async {
                app.send_email(args.get(0)?).await?;
                Ok(Value::Null)
            }
            .await
        }
        "SaveDraft" => async { reply(app.save_draft_refs(args.get(0)?).await?.draft_id) }.await,
        "SaveDraftRefs" => async { reply(app.save_draft_refs(args.get(0)?).await?) }.await,
        "DiscardDraft" => {
            async {
                let (account, draft): (String, String) = (args.get(0)?, args.get(1)?);
                app.discard_draft(&account, &draft).await?;
                Ok(Value::Null)
            }
            .await
        }
        "MaxDelayedSend" => {
            async { reply(app.max_delayed_send(&args.get::<String>(0)?).await) }.await
        }
        "ListScheduledSends" => {
            async { reply(app.list_scheduled_sends(&args.get::<String>(0)?).await?) }.await
        }
        "CancelScheduledSend" => {
            async {
                let (account, submission, email): (String, String, String) =
                    (args.get(0)?, args.get(1)?, args.get(2)?);
                app.cancel_scheduled_send(&account, &submission, &email)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        _ => return None,
    })
}

/// 界面提交的一封待发送 (或待保存) 的邮件, 字段同 Go 的 `ComposeRequest`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ComposeRequest {
    #[serde(default, deserialize_with = "null_default")]
    pub(super) account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) identity_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) to: Vec<Address>,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) cc: Vec<Address>,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) bcc: Vec<Address>,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) subject: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) text_body: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) html_body: String,
    /// 原邮件头里的 Message-ID (不是 JMAP id), 回复才挂得进对方的会话。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) in_reply_to: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) references: Vec<String>,
    /// 引用服务器上已有的 blob (转发的附件、内嵌图片)。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) attachments: Vec<AttachmentRef>,
    /// 正在编辑的草稿; 发送或再次保存成功后删除旧版本。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) draft_id: String,
    /// `draft_id` 所在的账号, 空表示与 `account_id` 相同。
    /// 写信时换到别的账号的发件身份后两者不同: 新草稿存进 `account_id`, 成功后再删原账号里的旧草稿。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) draft_account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) request_read_receipt: bool,
    /// RFC 3339 时间时定时发送, 空表示立即发送。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) send_at: String,
    /// 给每个收件人单独发一封, 收件人之间互相看不到。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) send_separately: bool,
    /// 用发件地址配置的证书加 S/MIME 签名; 签不了就不发。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) sign: bool,
}

/// 引用服务器上已存在的 blob, 字段同 Go 的 `AttachmentRef`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AttachmentRef {
    #[serde(default, deserialize_with = "null_default")]
    pub(super) blob_id: String,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub(super) kind: String,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) name: String,
    /// 非空表示正文内嵌图片 (回复、转发时沿用原邮件的内嵌图片), 不带尖括号。
    #[serde(default, deserialize_with = "null_default")]
    pub(super) cid: String,
}

/// 保存草稿的结果: 新草稿 id 与新草稿里的附件引用 (与请求里的附件一一对应)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedDraft {
    draft_id: String,
    /// 没有附件时为 null (同 Go 的 nil 切片)。
    attachments: Option<Vec<AttachmentRef>>,
}

/// 定时邮件列表的一行。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduledItem {
    submission_id: String,
    email_id: String,
    #[serde(serialize_with = "crate::go_time::serialize")]
    send_at: Option<Timestamp>,
    subject: String,
}

fn to_syncer_attachments(refs: &[AttachmentRef]) -> Vec<Attachment> {
    refs.iter()
        .map(|a| Attachment {
            blob_id: a.blob_id.clone(),
            kind: a.kind.clone(),
            name: a.name.clone(),
            cid: a.cid.clone(),
        })
        .collect()
}

/// 草稿是否在另一个账号里: 这时新账号里不能按 id 替换它 (那个 id 不属于新账号)。
pub(super) fn draft_in_other_account(req: &ComposeRequest) -> bool {
    !req.draft_account_id.is_empty() && req.draft_account_id != req.account_id
}

/// 按文件夹类别找邮箱 id, 找不到时为空 (Go 的 `mailboxByRole`)。
/// 用类别而不是 role: 没有 role 但名为 "Trash" 的邮箱也应被当作回收站。
pub(super) fn mailbox_by_kind(store: &Store, account_id: &str, kind: &str) -> AppResult<String> {
    Ok(store
        .mailboxes(account_id)?
        .into_iter()
        .find(|b| b.kind == kind)
        .map(|b| b.id)
        .unwrap_or_default())
}

impl App {
    /// 草稿箱与已发送 (发送要两个, 存草稿只要前一个)。
    async fn drafts_and_sent(self: &Arc<Self>, account_id: &str) -> AppResult<(String, String)> {
        let account = account_id.to_owned();
        self.blocking(move |a| {
            let store = a.store()?;
            Ok((
                mailbox_by_kind(&store, &account, crate::store::KIND_DRAFTS)?,
                mailbox_by_kind(&store, &account, crate::store::KIND_SENT)?,
            ))
        })
        .await
    }

    /// 把界面的请求变成同步器的草稿; 发件人取自所选身份 (服务器不会按 identityId 补 From 头)。
    async fn draft_from(self: &Arc<Self>, req: &ComposeRequest) -> AppResult<Draft> {
        let mut d = Draft {
            account_id: req.account_id.clone(),
            identity_id: req.identity_id.clone(),
            to: req.to.clone(),
            cc: req.cc.clone(),
            bcc: req.bcc.clone(),
            subject: req.subject.clone(),
            text_body: req.text_body.clone(),
            html_body: req.html_body.clone(),
            in_reply_to: req.in_reply_to.clone(),
            references: req.references.clone(),
            attachments: to_syncer_attachments(&req.attachments),
            request_read_receipt: req.request_read_receipt,
            replace_draft_id: req.draft_id.clone(),
            ..Draft::default()
        };
        if let Ok(ids) = self.list_identities(&req.account_id).await {
            for id in ids.into_iter().filter(|i| i.id == req.identity_id) {
                d.from_email = id.email;
                d.from_name = id.name;
            }
        }
        if !req.send_at.is_empty() {
            d.send_at = Some(
                req.send_at
                    .parse::<Timestamp>()
                    .map_err(|_| AppError::new(2090, "invalid scheduled time"))?,
            );
        }
        Ok(d)
    }

    /// 发送一封邮件 (Go 的 `SendEmail`)。
    pub(super) async fn send_email(self: &Arc<Self>, req: ComposeRequest) -> AppResult<()> {
        let s = self.route(&req.account_id).await?.syncer()?;
        let (drafts, sent) = self.drafts_and_sent(&req.account_id).await?;
        let mut d = self.draft_from(&req).await?;
        if draft_in_other_account(&req) {
            d.replace_draft_id.clear();
        }
        if req.sign {
            if d.from_email.is_empty() {
                return Err(AppError::new(1126, "sending identity not found"));
            }
            d.sign = Some(self.smime_signer(&d.from_email).await?);
        }
        if !req.send_separately {
            s.send(&d, &drafts, &sent).await?;
            self.replace_draft_elsewhere(&req).await;
            return Ok(());
        }

        // 分开发送: 抄送与密送也各自成为单独一封的收件人, 否则他们仍会看到彼此。
        let recipients: Vec<Address> = req
            .to
            .iter()
            .chain(&req.cc)
            .chain(&req.bcc)
            .cloned()
            .collect();
        if recipients.is_empty() {
            return Err(AppError::new(1121, "no recipients"));
        }
        if recipients.len() > MAX_SEPARATE_RECIPIENTS {
            return Err(AppError::new(
                2091,
                format!("at most {MAX_SEPARATE_RECIPIENTS} recipients can be sent separately"),
            ));
        }
        let total = recipients.len();
        for (i, r) in recipients.into_iter().enumerate() {
            let mut one = d.clone();
            let email = r.email.clone();
            (one.to, one.cc, one.bcc) = (vec![r], Vec::new(), Vec::new());
            // 只有最后一封成功后才删除原草稿, 中途失败时草稿还在。
            if i + 1 < total {
                one.replace_draft_id.clear();
            }
            if let Err(err) = s.send(&one, &drafts, &sent).await {
                let err = AppError::from(err);
                tracing::warn!(error = %err, "send separately");
                return Err(AppError::new(
                    2092,
                    format!("sent {i} of {total}, failed at {email}: {}", err.message),
                ));
            }
        }
        self.replace_draft_elsewhere(&req).await;
        Ok(())
    }

    /// 保存草稿并返回之后保存与发送应当引用的附件 (Go 的 `SaveDraftRefs`)。
    /// 续编的草稿 (例如在手机上写的) 的附件引用旧草稿的部件; 保存后旧草稿被删, 在 czlmail-gateway
    /// 这类按邮件 id 编 blob id 的服务器上那些 blob 跟着消失, 再用它们发送就是 blobNotFound。
    pub(super) async fn save_draft_refs(
        self: &Arc<Self>,
        req: ComposeRequest,
    ) -> AppResult<SavedDraft> {
        let s = self.route(&req.account_id).await?.syncer()?;
        let (drafts, _) = self.drafts_and_sent(&req.account_id).await?;
        let mut d = self.draft_from(&req).await?;
        d.send_at = None;
        let other = draft_in_other_account(&req);
        if other {
            d.replace_draft_id.clear();
        }
        // 草稿没建出来, 或建好后的同步失败: 都报错 (同 Go, 界面下一次保存再试)。
        let (saved, synced) = s.save_draft(&d, &drafts).await;
        synced?;
        let saved = saved.ok_or_else(|| AppError::new(2996, "draft not saved"))?;
        if other {
            self.replace_draft_elsewhere(&req).await;
        }
        let attachments = (!saved.attachments.is_empty()).then(|| {
            saved
                .attachments
                .into_iter()
                .map(|a| AttachmentRef {
                    blob_id: a.blob_id,
                    kind: a.kind,
                    name: a.name,
                    cid: a.cid,
                })
                .collect()
        });
        Ok(SavedDraft {
            draft_id: saved.id,
            attachments,
        })
    }

    /// 彻底删除邮件 (Go 的 `DeleteEmails`, 写信这里只用来删草稿)。
    // 待接: mail_actions.delete_emails —— 那个领域接入后可改为调它。
    async fn destroy_emails(self: &Arc<Self>, account_id: &str, ids: &[String]) -> AppResult<()> {
        let s = self.route(account_id).await?.syncer()?;
        s.delete(account_id, ids).await?;
        Ok(())
    }

    /// 删除草稿 (Go 的 `DiscardDraft`); 没有草稿 id 时什么也不做。
    pub(super) async fn discard_draft(
        self: &Arc<Self>,
        account_id: &str,
        draft_id: &str,
    ) -> AppResult<()> {
        if draft_id.is_empty() {
            return Ok(());
        }
        self.destroy_emails(account_id, &[draft_id.to_owned()])
            .await
    }

    /// 草稿换到别的账号后删掉原账号里的旧草稿。新账号里的草稿已经存好或信已发出,
    /// 删不掉只记日志: 旧草稿留在原账号的草稿箱里, 用户能看到也能自己删。
    async fn replace_draft_elsewhere(self: &Arc<Self>, req: &ComposeRequest) {
        if req.draft_id.is_empty() || !draft_in_other_account(req) {
            return;
        }
        if let Err(err) = self
            .destroy_emails(&req.draft_account_id, std::slice::from_ref(&req.draft_id))
            .await
        {
            tracing::warn!(error = %err, "delete draft left in previous account");
        }
    }

    /// 账号允许的最长定时发送秒数, 0 表示不支持定时发送 (含没有会话)。
    async fn max_delayed_send(self: &Arc<Self>, account_id: &str) -> i64 {
        match self.route(account_id).await.and_then(|r| r.syncer()) {
            Ok(s) => s.max_delayed_send(account_id),
            Err(_) => 0,
        }
    }

    /// 列出等待发出的定时邮件, 主题取自缓存。
    async fn list_scheduled_sends(
        self: &Arc<Self>,
        account_id: &str,
    ) -> AppResult<Vec<ScheduledItem>> {
        let s = self.route(account_id).await?.syncer()?;
        let list = s.scheduled_sends(account_id).await?;
        let account = account_id.to_owned();
        self.blocking(move |a| {
            let store = a.store().ok();
            Ok(list
                .into_iter()
                .map(|it| ScheduledItem {
                    subject: store
                        .as_ref()
                        .and_then(|st| st.email(&account, &it.email_id).ok())
                        .map(|e| e.summary.subject)
                        .unwrap_or_default(),
                    submission_id: it.submission_id,
                    email_id: it.email_id,
                    send_at: it.send_at,
                })
                .collect())
        })
        .await
    }

    /// 取消定时发送, 邮件回到草稿箱。
    async fn cancel_scheduled_send(
        self: &Arc<Self>,
        account_id: &str,
        submission_id: &str,
        email_id: &str,
    ) -> AppResult<()> {
        let s = self.route(account_id).await?.syncer()?;
        let account = account_id.to_owned();
        let drafts = self
            .blocking(move |a| mailbox_by_kind(&*a.store()?, &account, crate::store::KIND_DRAFTS))
            .await
            .unwrap_or_default();
        s.cancel_scheduled_send(account_id, submission_id, email_id, &drafts)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::compose_testing::{Servers, sign_in_primary};
    use super::*;
    use crate::app::testing::TestApp;

    #[test]
    fn test_draft_in_other_account() {
        for (account, draft, draft_account, want) in [
            ("c", "m1", "", false),
            ("c", "m1", "c", false),
            ("s2~c", "m1", "c", true),
        ] {
            let req = ComposeRequest {
                account_id: account.into(),
                draft_id: draft.into(),
                draft_account_id: draft_account.into(),
                ..ComposeRequest::default()
            };
            assert_eq!(draft_in_other_account(&req), want, "{req:?}");
        }
    }

    #[test]
    fn compose_request_accepts_go_json() {
        let req: ComposeRequest = serde_json::from_value(json!({
            "accountId": "a", "identityId": "i", "to": [{"name": "Z", "email": "z@ext.test"}],
            "cc": null, "bcc": null, "subject": "s", "textBody": "t", "htmlBody": "",
            "inReplyTo": "<m@x>", "references": null,
            "attachments": [{"blobId": "b", "type": "image/png", "name": "i.png", "cid": "c1"}],
            "draftId": "", "draftAccountId": "", "requestReadReceipt": false, "sendAt": "",
            "sendSeparately": false, "sign": false
        }))
        .unwrap();
        assert_eq!(req.to.len(), 1);
        assert!(req.cc.is_empty() && req.references.is_empty());
        assert_eq!(req.attachments[0].kind, "image/png");
        assert_eq!(req.attachments[0].cid, "c1");
    }

    #[tokio::test]
    async fn calls_without_a_session_report_not_signed_in() {
        let t = TestApp::new();
        let err = t
            .app
            .call("SendEmail", vec![json!({"accountId": "a"})])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2002);
        // 定时发送上限没有会话时是 0, 不报错。
        assert_eq!(
            t.app
                .call("MaxDelayedSend", vec![json!("a")])
                .await
                .unwrap(),
            json!(0)
        );
        // 没有草稿 id 时什么也不做。
        assert_eq!(
            t.app
                .call("DiscardDraft", vec![json!("a"), json!("")])
                .await
                .unwrap(),
            Value::Null
        );
    }

    /// 存草稿「建新删旧」、From 头取自身份、发送与定时发送 (对应 Go 的 TestIntegrationDraftAndScheduled,
    /// 这里对着内存 JMAP 服务器跑)。
    #[tokio::test]
    async fn draft_send_and_scheduled_against_mock() {
        let srv = Servers::one().await;
        let t = TestApp::new();
        sign_in_primary(&t, &srv.one, "alice@one.test").await;
        let ids = t
            .app
            .call("ListIdentities", vec![json!("a")])
            .await
            .unwrap();
        let identity = ids[0]["id"].as_str().unwrap().to_owned();
        assert_eq!(ids[0]["email"], "alice@one.test");
        for key in ["id", "name", "email", "textSignature", "htmlSignature"] {
            assert!(ids[0].get(key).is_some(), "identity lacks {key}: {ids}");
        }

        let mut req = json!({
            "accountId": "a", "identityId": identity, "to": [{"email": "z@ext.test"}],
            "subject": "draft v1", "htmlBody": "<p><b>草稿</b></p>", "textBody": "草稿",
            "requestReadReceipt": true,
        });
        let d1 = t.app.call("SaveDraft", vec![req.clone()]).await.unwrap();
        let d1 = d1.as_str().unwrap().to_owned();
        assert!(srv.one_a.email_by_id(&d1).is_some());
        req["draftId"] = json!(d1);
        req["subject"] = json!("draft v2");
        let saved = t
            .app
            .call("SaveDraftRefs", vec![req.clone()])
            .await
            .unwrap();
        let d2 = saved["draftId"].as_str().unwrap().to_owned();
        assert_ne!(d1, d2);
        assert_eq!(saved["attachments"], Value::Null);
        assert!(
            srv.one_a.email_by_id(&d1).is_none(),
            "old draft should be gone"
        );
        let created = srv.one.calls_to("Email/set");
        assert!(
            created
                .iter()
                .any(|c| c.args.to_string().contains("alice@one.test")),
            "draft From header missing"
        );
        t.app
            .call("DiscardDraft", vec![json!("a"), json!(d2)])
            .await
            .unwrap();
        assert!(srv.one_a.email_by_id(&d2).is_none());

        // 发出: 提交只有一次, 发件人是所选身份。
        req["draftId"] = json!("");
        req["subject"] = json!("sent now");
        t.app.call("SendEmail", vec![req.clone()]).await.unwrap();
        let subs = srv.one.submissions();
        assert_eq!(subs.len(), 1);
        assert!(subs[0].from.contains(&"alice@one.test".to_owned()));

        // 分开发送: 每个收件人一封。
        req["to"] = json!([{"email": "x@ext.test"}, {"email": "y@ext.test"}]);
        req["cc"] = json!([{"email": "w@ext.test"}]);
        req["sendSeparately"] = json!(true);
        t.app.call("SendEmail", vec![req.clone()]).await.unwrap();
        assert_eq!(srv.one.submissions().len(), 4);
        req["to"] = json!([]);
        req["cc"] = json!([]);
        let err = t
            .app
            .call("SendEmail", vec![req.clone()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 1121);

        // 时间写错: 2090, 不发请求。
        req["sendSeparately"] = json!(false);
        req["to"] = json!([{"email": "z@ext.test"}]);
        req["sendAt"] = json!("tomorrow");
        let err = t
            .app
            .call("SendEmail", vec![req.clone()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2090);

        // 签名但没配证书: 2400, 不在服务器上建任何邮件。
        req["sendAt"] = json!("");
        req["sign"] = json!(true);
        srv.one.reset_calls();
        let err = t
            .app
            .call("SendEmail", vec![req.clone()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2400);
        assert!(srv.one.calls_to("Email/set").is_empty());

        // 定时邮件列表: 没有等待中的提交时是空数组。
        let list = t
            .app
            .call("ListScheduledSends", vec![json!("a")])
            .await
            .unwrap();
        assert_eq!(list, json!([]));
    }
}
