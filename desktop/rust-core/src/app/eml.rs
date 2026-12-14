//! 打开 .eml (Go `eml_files.go`): 本机文件 (文件关联、拖进窗口) 与邮件里的 .eml 附件都在本地解析
//! ([`crate::emlfile`]), 不经过邮件服务器。
//!
//! 解析结果登记在内存里, 邮件 id 是 "eml:<原文摘要>", 第 i 个部件的 blob id 是 "eml:<摘要>:<i>", 原文的 blob id 与邮件 id 相同。
//! 阅读栏照常按 账号 + 邮件 id 读邮件、按 blob id 取附件与内嵌图片, 这些路径遇到 eml: 前缀时从这里取。
//! 同一份原文得到同一个 id, 译文缓存可以复用。

use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use serde_json::Value;

use super::{App, LocalMethod, args::reply};
use crate::{
    AppError, AppResult,
    emlfile::{self, HtmlToText, IdPart, Message, Unsubscribe},
};

/// 内存里最多保留这么多封、合计这么多字节 (原文加解码后的部件); 更早打开的被挤掉后,
/// 阅读栏再读会报 2450, 重新打开文件即可。最新打开的那封总是保留。
const EML_KEEP: usize = 16;
const EML_KEEP_BYTES: usize = 256 << 20;

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "OpenEmlFile" => |a, args| open_eml_file(a, &args.get::<String>(0)?),
        _ => return None,
    })
}

pub(crate) fn is_eml_id(id: &str) -> bool {
    id.starts_with(emlfile::ID_PREFIX)
}

struct Entry {
    msg: Arc<Message>,
    /// 打开时所在的账号: 附件里的 .eml 用那封邮件的账号, 本机文件用主登录的个人账号。回复时的发件身份取自它。
    account_id: String,
    /// 打开的先后, 超出上限时挤掉最小的。
    seq: u64,
    size: usize,
}

/// 打开着的 .eml。
#[derive(Default)]
pub(crate) struct Registry {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    items: HashMap<String, Entry>,
    seq: u64,
}

impl Registry {
    fn put(&self, token: String, msg: Message, account_id: String) {
        let mut r = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        r.seq += 1;
        let size = msg.raw.len() + msg.parts.iter().map(|p| p.data.len()).sum::<usize>();
        let seq = r.seq;
        r.items.insert(
            token,
            Entry {
                msg: Arc::new(msg),
                account_id,
                seq,
                size,
            },
        );
        loop {
            let total: usize = r.items.values().map(|e| e.size).sum();
            if r.items.len() <= 1 || (r.items.len() <= EML_KEEP && total <= EML_KEEP_BYTES) {
                break;
            }
            let Some(oldest) = r
                .items
                .iter()
                .min_by_key(|(_, e)| e.seq)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            r.items.remove(&oldest);
        }
    }

    fn get(&self, token: &str) -> Option<(Arc<Message>, String)> {
        let r = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        r.items
            .get(token)
            .map(|e| (Arc::clone(&e.msg), e.account_id.clone()))
    }
}

fn closed() -> AppError {
    AppError::new(2450, "email file is no longer open")
}

fn part_not_found() -> AppError {
    AppError::new(2082, "attachment not found in this email")
}

/// HTML 正文转纯文本 (只有 HTML 正文时填纯文本)。
struct PlainText;

impl HtmlToText for PlainText {
    fn convert(&self, html: &str) -> String {
        crate::htmltext::convert(html)
    }
}

/// 读本机文件, 超过上限报错 (Go 的 `readLimited`)。
fn read_limited(path: &str, limit: usize) -> AppResult<Vec<u8>> {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut raw = Vec::new();
        std::fs::File::open(Path::new(path))?
            .take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
            .read_to_end(&mut raw)?;
        Ok(raw)
    };
    let raw = read().map_err(|err| {
        tracing::warn!(%err, "read email file");
        AppError::new(2452, "read email file")
    })?;
    if raw.len() > limit {
        return Err(AppError::new(
            2452,
            format!("email file larger than {} MB", limit >> 20),
        ));
    }
    Ok(raw)
}

/// 解析本机的 .eml 文件, 返回阅读栏要显示的邮件。
fn open_eml_file(a: &App, path: &str) -> AppResult<Value> {
    let raw = read_limited(path, emlfile::MAX_BYTES)?;
    let account = a
        .store()
        .map(|s| a.personal_account_id(&s))
        .unwrap_or_default();
    a.register_eml(raw, account)
}

impl App {
    /// 解析并登记一封 .eml, 返回它的详情。
    pub(crate) fn register_eml(&self, raw: Vec<u8>, account_id: String) -> AppResult<Value> {
        let msg = emlfile::parse(&raw, &PlainText)?;
        let token = emlfile::token(&raw);
        self.emls.put(token.clone(), msg, account_id);
        self.eml_detail(&emlfile::email_id(&token))
    }

    /// 拆开 "eml:<摘要>[:<部件>]", 部件为 `None` 表示原文。
    fn eml_parts(&self, id: &str) -> AppResult<(Arc<Message>, String, String, Option<usize>)> {
        let (token, part) = emlfile::parse_id(id).ok_or_else(closed)?;
        let (msg, account) = self.emls.get(token).ok_or_else(closed)?;
        let part = match part {
            IdPart::Raw => None,
            IdPart::Part(n) if n < msg.parts.len() => Some(n),
            IdPart::Part(_) | IdPart::Invalid => return Err(part_not_found()),
        };
        Ok((msg, token.to_owned(), account, part))
    }

    /// 打开着的 .eml 的阅读栏详情。
    pub(crate) fn eml_detail(&self, email_id: &str) -> AppResult<Value> {
        let (msg, token, account, part) = self.eml_parts(email_id)?;
        if part.is_some() {
            return Err(closed());
        }
        let id = emlfile::email_id(&token);
        let mut d = msg.detail(&account, &id, &id, |i| emlfile::part_id(&id, i));
        // 不给退订: 文件里的邮件多半不是寄给自己的 (转来的、别人存下的), 退订会替原收件人退订。
        // 非空的零值让界面不再去补查退订头。
        d.unsubscribe = Some(Unsubscribe::default());
        reply(d)
    }

    /// .eml 的原文 (部件为空) 或某个部件的内容, 给附件预览、另存与查看原文用。
    pub(crate) fn eml_blob(&self, blob_id: &str) -> AppResult<Vec<u8>> {
        let (msg, _, _, part) = self.eml_parts(blob_id)?;
        Ok(match part {
            None => msg.raw.clone(),
            Some(i) => msg
                .parts
                .get(i)
                .map(|p| p.data.clone())
                .ok_or_else(part_not_found)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    const EML_SAMPLE: &[u8] = b"From: Bob <bob@example.com>\r\n\
        To: you@example.com\r\n\
        Subject: hello\r\n\
        Content-Type: multipart/related; boundary=r\r\n\
        \r\n\
        --r\r\n\
        Content-Type: text/html\r\n\
        \r\n\
        <img src=\"cid:img@x\">\r\n\
        --r\r\n\
        Content-Type: image/png\r\n\
        Content-ID: <img@x>\r\n\
        \r\n\
        \x89PNG\r\n\x1a\ndata\r\n\
        --r\r\n\
        Content-Type: text/html; name=page.html\r\n\
        Content-Disposition: attachment; filename=page.html\r\n\
        \r\n\
        <script>alert(1)</script>\r\n\
        --r--\r\n";

    fn sample() -> Vec<u8> {
        EML_SAMPLE.to_vec()
    }

    /// 对应 Go 的 TestEmlRegistryServesPartsWithPreviewRules 里不经 /czl-blob 的部分。
    #[tokio::test]
    async fn eml_registry_serves_parts() {
        let t = TestApp::new();
        let d = t.app.register_eml(sample(), "acc".into()).unwrap();
        let id = d["id"].as_str().unwrap().to_owned();
        assert!(is_eml_id(&id) && d["blobId"] == d["id"] && d["accountId"] == "acc");
        assert_eq!(d["attachments"].as_array().unwrap().len(), 2);
        assert_eq!(
            d["unsubscribe"],
            serde_json::json!({"http": "", "mailto": "", "oneClick": false, "receiptTo": ""})
        );
        // 同一份原文得到同一个 id (译文缓存靠它复用)。
        let again = t.app.register_eml(sample(), "acc".into()).unwrap();
        assert_eq!(again["id"], d["id"]);
        // 阅读栏读邮件、取正文都走内存。
        let got = t
            .app
            .call("GetEmail", vec!["acc".into(), id.clone().into()])
            .await
            .unwrap();
        assert_eq!(
            (got["subject"].as_str(), got["bodyFetched"].as_bool()),
            (Some("hello"), Some(true))
        );

        let img = t
            .app
            .eml_blob(d["attachments"][0]["blobId"].as_str().unwrap())
            .unwrap();
        assert!(img.starts_with(b"\x89PNG"));
        assert_eq!(t.app.eml_blob(&format!("{id}:9")).unwrap_err().code, 2082);
        assert_eq!(t.app.eml_blob(&id).unwrap(), sample());
        assert_eq!(t.app.eml_detail("eml:unknown").unwrap_err().code, 2450);
    }

    #[test]
    fn eml_registry_keeps_recent() {
        let t = TestApp::new();
        let mut first = String::new();
        for i in 0..=EML_KEEP {
            let raw = String::from_utf8_lossy(&sample())
                .replace("hello", &format!("hello {}", "x".repeat(i)));
            let d = t.app.register_eml(raw.into_bytes(), "acc".into()).unwrap();
            if i == 0 {
                first = d["id"].as_str().unwrap().to_owned();
            }
        }
        assert!(
            t.app.eml_detail(&first).is_err(),
            "oldest file still open after exceeding the limit"
        );
    }

    #[test]
    fn register_eml_rejects_non_email() {
        let t = TestApp::new();
        assert_eq!(
            t.app
                .register_eml(Vec::new(), "acc".into())
                .unwrap_err()
                .code,
            2451
        );
    }

    #[test]
    fn open_eml_file_reads_from_disk() {
        let t = TestApp::with_sign_ins(&[]);
        t.accounts(&[("c", true, true)]);
        let path = t.dir.path().join("a.eml");
        std::fs::write(&path, sample()).unwrap();
        let d = open_eml_file(&t.app, path.to_str().unwrap()).unwrap();
        assert_eq!(d["accountId"], "c");
        let missing = t.dir.path().join("missing.eml");
        assert_eq!(
            open_eml_file(&t.app, missing.to_str().unwrap())
                .unwrap_err()
                .code,
            2452
        );
    }
}
