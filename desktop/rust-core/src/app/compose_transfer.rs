//! 换发件账号时搬附件 (Go `compose_accounts.go` 的 `TransferAttachments` / `transferBlobs`)。
//!
//! 写信时换到别的登录或别的账号的发件身份: 草稿与发送都在目标账号里做, 引用的 blob 必须在那里
//! (blob 只在上传它的账号可用, 不同服务器之间更不通用)。从原账号下载、上传到目标账号, 返回新的引用;
//! 文件名、类型与 cid 不变; 有一个搬不过去就整体报错, 调用方保持原样 (面板退回原来的发件人)。

use std::{collections::HashMap, sync::Arc};

use async_trait::async_trait;
use serde_json::Value;

use super::{
    App, Args, args::reply, attachment::BlobError, attachment::human_size, compose::AttachmentRef,
    eml::is_eml_id,
};
use crate::{AppError, AppResult, syncer::Syncer};

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["TransferAttachments"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "TransferAttachments" => {
            async {
                let (from, to): (String, String) = (args.get(0)?, args.get(1)?);
                let refs: Option<Vec<AttachmentRef>> = args.get(2)?;
                reply(app.transfer_attachments(&from, &to, refs).await?)
            }
            .await
        }
        _ => return None,
    })
}

/// 取 blob 的一方 (App: .eml 的部件从内存取, 其余从服务器下载), 单独抽出来便于测试。
#[async_trait]
trait BlobSource: Send + Sync {
    /// 读整个 blob; `cap` 非零时最多读 `cap + 1` 字节就停 (够判断超限)。
    async fn read(&self, account_id: &str, blob_id: &str, cap: u64) -> Result<Vec<u8>, BlobError>;
}

/// 上传 blob 的一方 (目标账号的同步器)。
#[async_trait]
trait BlobSink: Send + Sync {
    async fn upload(
        &self,
        account_id: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> AppResult<String>;
}

#[async_trait]
impl BlobSource for Arc<App> {
    async fn read(&self, account_id: &str, blob_id: &str, cap: u64) -> Result<Vec<u8>, BlobError> {
        self.read_blob(account_id, blob_id, (cap > 0).then_some(cap))
            .await
    }
}

#[async_trait]
impl BlobSink for Syncer {
    async fn upload(
        &self,
        account_id: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> AppResult<String> {
        Ok(self
            .upload_blob(account_id, content_type, data)
            .await?
            .blob_id)
    }
}

fn move_failed(name: &str, cause: &AppError) -> AppError {
    tracing::warn!(error = %cause, "move attachment to the other account");
    AppError::new(
        2440,
        format!("attachment {name} could not be moved to the other account"),
    )
}

/// 把一个 blob 从 `from` 搬到 `to`, 返回新 blob id。`limit` 是目标服务器的单次上传上限, 0 表示不限。
async fn transfer_blob(
    src: &dyn BlobSource,
    from: &str,
    dst: &dyn BlobSink,
    to: &str,
    limit: u64,
    r: &AttachmentRef,
) -> AppResult<String> {
    let data = match src.read(from, &r.blob_id, limit).await {
        Ok(data) => data,
        Err(BlobError::Open(err) | BlobError::Read(err)) => return Err(move_failed(&r.name, &err)),
    };
    // 超过上限时不把文件整个传上去再被服务器拒绝。
    if limit > 0 && data.len() as u64 > limit {
        return Err(AppError::new(
            2441,
            format!(
                "attachment {} is larger than the other server accepts ({})",
                r.name,
                human_size(i64::try_from(limit).unwrap_or(i64::MAX))
            ),
        ));
    }
    dst.upload(to, &r.kind, data)
        .await
        .map_err(|err| move_failed(&r.name, &err))
}

/// 逐个把 `refs` 引用的 blob 从 `from` 搬到 `to`。同一个 blob 被引用多次 (同一张图既是附件又是内嵌) 只搬一次。
async fn transfer_blobs(
    src: &dyn BlobSource,
    from: &str,
    dst: &dyn BlobSink,
    to: &str,
    limit: u64,
    refs: &[AttachmentRef],
) -> AppResult<Vec<AttachmentRef>> {
    let mut moved: HashMap<String, String> = HashMap::new();
    let mut out = Vec::with_capacity(refs.len());
    for r in refs {
        let mut next = r.clone();
        if let Some(id) = moved.get(&r.blob_id) {
            next.blob_id = id.clone();
        } else {
            let id = transfer_blob(src, from, dst, to, limit, r).await?;
            moved.insert(r.blob_id.clone(), id.clone());
            next.blob_id = id;
        }
        out.push(next);
    }
    Ok(out)
}

impl App {
    /// 把附件 (含内嵌图片) 从一个账号搬到另一个账号。
    ///
    /// 打开的 .eml 文件里的部件 (blob id 以 eml: 开头) 只在本机内存里, 回复、转发它时也经这里上传, 同一账号也要传;
    /// 同一账号里已在服务器上的 blob 原样保留。
    async fn transfer_attachments(
        self: &Arc<Self>,
        from: &str,
        to: &str,
        refs: Option<Vec<AttachmentRef>>,
    ) -> AppResult<Option<Vec<AttachmentRef>>> {
        let pick = |r: &AttachmentRef| from != to || is_eml_id(&r.blob_id);
        let Some(refs) = refs else {
            return Ok(None);
        };
        let todo: Vec<AttachmentRef> = refs.iter().filter(|r| pick(r)).cloned().collect();
        if todo.is_empty() {
            return Ok(Some(refs));
        }
        let dst = self.route(to).await?.syncer()?;
        let limit = dst.max_upload_bytes();
        let moved = transfer_blobs(self, from, dst.as_ref(), to, limit, &todo).await?;
        let mut moved = moved.into_iter();
        Ok(Some(
            refs.into_iter()
                .map(|r| {
                    if pick(&r) {
                        moved.next().unwrap_or(r)
                    } else {
                        r
                    }
                })
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::super::compose_testing::{Servers, sign_in_both};
    use super::*;
    use crate::app::testing::TestApp;

    #[derive(Default)]
    struct MemBlobs {
        data: Mutex<HashMap<String, Vec<u8>>>,
        uploads: Mutex<Vec<String>>,
        fail: bool,
    }

    impl MemBlobs {
        fn with(items: &[(&str, &[u8])]) -> Self {
            let m = Self::default();
            for (k, v) in items {
                m.data.lock().unwrap().insert((*k).to_owned(), v.to_vec());
            }
            m
        }
    }

    #[async_trait]
    impl BlobSource for MemBlobs {
        async fn read(&self, acc: &str, id: &str, cap: u64) -> Result<Vec<u8>, BlobError> {
            if self.fail {
                return Err(BlobError::Open(AppError::new(1101, "offline")));
            }
            let data = self
                .data
                .lock()
                .unwrap()
                .get(&format!("{acc}/{id}"))
                .cloned()
                .ok_or_else(|| BlobError::Open(AppError::new(1101, "blob not found")))?;
            let keep = if cap > 0 {
                data.len().min(usize::try_from(cap).unwrap() + 1)
            } else {
                data.len()
            };
            Ok(data[..keep].to_vec())
        }
    }

    #[async_trait]
    impl BlobSink for MemBlobs {
        async fn upload(&self, acc: &str, _: &str, data: Vec<u8>) -> AppResult<String> {
            let mut uploads = self.uploads.lock().unwrap();
            uploads.push(acc.to_owned());
            let id = format!("new{}", uploads.len());
            self.data
                .lock()
                .unwrap()
                .insert(format!("{acc}/{id}"), data);
            Ok(id)
        }
    }

    fn att(blob: &str, kind: &str, name: &str, cid: &str) -> AttachmentRef {
        AttachmentRef {
            blob_id: blob.into(),
            kind: kind.into(),
            name: name.into(),
            cid: cid.into(),
        }
    }

    /// 换发件账号时附件 blob 从原账号搬到新账号: 内容、名称、cid 不变, 同一个 blob 只搬一次 (Go 的 TestTransferBlobs)。
    #[tokio::test]
    async fn test_transfer_blobs() {
        let src = MemBlobs::with(&[("c/b1", b"pdf"), ("c/b2", b"png")]);
        let dst = MemBlobs::default();
        let refs = vec![
            att("b1", "application/pdf", "a.pdf", ""),
            att("b2", "image/png", "logo.png", "logo"),
            att("b2", "image/png", "logo.png", ""),
        ];
        let got = transfer_blobs(&src, "c", &dst, "s2~c", 0, &refs)
            .await
            .unwrap();
        assert_eq!(*dst.uploads.lock().unwrap(), vec!["s2~c", "s2~c"]);
        assert!(got[0].blob_id != "b1" && got[1].blob_id == got[2].blob_id);
        assert_eq!(
            (got[1].cid.as_str(), got[0].name.as_str()),
            ("logo", "a.pdf")
        );
        assert_eq!(
            dst.data.lock().unwrap()[&format!("s2~c/{}", got[0].blob_id)],
            b"pdf"
        );
        assert_eq!(refs[0].blob_id, "b1", "input refs must not change");

        // 超过目标服务器的上传上限: 2441, 不把文件整个传上去。
        let big = MemBlobs::with(&[("c/big", &[b'x'; 100])]);
        let sink = MemBlobs::default();
        let err = transfer_blobs(
            &big,
            "c",
            &sink,
            "s2~c",
            10,
            &[att("big", "", "big.bin", "")],
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, 2441);
        assert!(sink.uploads.lock().unwrap().is_empty());
        // 刚好等于上限可以。
        let exact = MemBlobs::with(&[("c/x", &[b'x'; 10])]);
        transfer_blobs(
            &exact,
            "c",
            &MemBlobs::default(),
            "s2~c",
            10,
            &[att("x", "", "", "")],
        )
        .await
        .unwrap();
        // 原账号下载失败: 2440, 整体失败。
        let offline = MemBlobs {
            fail: true,
            ..MemBlobs::default()
        };
        let err = transfer_blobs(&offline, "c", &dst, "s2~c", 0, &refs)
            .await
            .unwrap_err();
        assert_eq!(err.code, 2440);
    }

    /// 写信换到另一台服务器的身份: 附件搬过去, 草稿存进新账号并删掉原账号的旧草稿, 发信只走所选身份的服务器
    /// (Go 的 TestMultiSignInComposeAcrossServers)。
    #[tokio::test]
    async fn compose_across_servers() {
        let s = Servers::one().await;
        let t = TestApp::new();
        sign_in_both(&t, &s).await;
        let local2 = "s2~a";
        let groups = t
            .app
            .call("ListComposeIdentities", vec![json!("a")])
            .await
            .unwrap();
        let alice = groups[0]["identities"][0]["id"].clone();
        let carol = groups[1]["identities"][0]["id"].clone();

        // 先在主登录里写: 附件传到服务器一, 存一份草稿。
        let path = t.dir.path().join("report.txt");
        std::fs::write(&path, "quarterly numbers").unwrap();
        let uploaded = t
            .app
            .call("AttachPaths", vec![json!("a"), json!([path])])
            .await
            .unwrap();
        assert_eq!(uploaded[0]["name"], "report.txt");
        assert_eq!(uploaded[0]["type"], "text/plain");
        assert_eq!(uploaded[0]["size"], 17);
        let refs = json!([{"blobId": uploaded[0]["blobId"], "type": uploaded[0]["type"], "name": "report.txt", "cid": ""}]);
        let mut req = json!({
            "accountId": "a", "identityId": alice, "to": [{"email": "z@ext.test"}],
            "subject": "cross sign-in", "textBody": "see attached", "attachments": refs,
        });
        let draft_one = t.app.call("SaveDraft", vec![req.clone()]).await.unwrap();
        let draft_one = draft_one.as_str().unwrap().to_owned();
        assert!(s.one_a.email_by_id(&draft_one).is_some());

        // 换成 carol 的身份: 附件搬到服务器二, 内容不变。
        let moved = t
            .app
            .call("TransferAttachments", vec![json!("a"), json!(local2), refs])
            .await
            .unwrap();
        assert_eq!(moved[0]["name"], "report.txt");
        let new_blob = moved[0]["blobId"].as_str().unwrap().to_owned();
        let body = t.app.read_blob(local2, &new_blob, None).await.ok().unwrap();
        assert_eq!(body, b"quarterly numbers");

        // 下一次保存: 存进服务器二, 删掉服务器一的旧草稿。
        req["accountId"] = json!(local2);
        req["identityId"] = carol;
        req["attachments"] = moved.clone();
        req["draftId"] = json!(draft_one);
        req["draftAccountId"] = json!("a");
        let draft_two = t.app.call("SaveDraft", vec![req.clone()]).await.unwrap();
        let draft_two = draft_two.as_str().unwrap().to_owned();
        assert!(s.two_a.email_by_id(&draft_two).is_some());
        assert!(
            s.one_a.email_by_id(&draft_one).is_none(),
            "old draft left on server one"
        );
        assert!(
            s.two
                .calls_to("Email/set")
                .iter()
                .any(|c| c.args.to_string().contains(&new_blob)),
            "draft on server two should reference the moved blob"
        );

        // 发出: 只走服务器二, 发件人是 carol。
        req["draftId"] = json!(draft_two);
        req["draftAccountId"] = json!(local2);
        t.app.call("SendEmail", vec![req]).await.unwrap();
        let subs = s.two.submissions();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].user, "carol@two.test");
        assert_eq!(subs[0].account_id, "a");
        assert!(subs[0].from.contains(&"carol@two.test".to_owned()));
        assert!(s.one.submissions().is_empty());
        assert!(s.two_a.email_by_id(&draft_two).is_none());

        // 同一账号、不是 .eml 的部件: 原样返回, 不上传; null 照样是 null。
        let same = json!([{"blobId": "b", "type": "", "name": "x", "cid": ""}]);
        assert_eq!(
            t.app
                .call(
                    "TransferAttachments",
                    vec![json!("a"), json!("a"), same.clone()]
                )
                .await
                .unwrap(),
            same
        );
        assert_eq!(
            t.app
                .call(
                    "TransferAttachments",
                    vec![json!("a"), json!("a"), Value::Null]
                )
                .await
                .unwrap(),
            Value::Null
        );
    }
}
