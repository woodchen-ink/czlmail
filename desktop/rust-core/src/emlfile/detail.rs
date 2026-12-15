//! 转成阅读栏用的邮件详情。
//!
//! 字段与 JSON 写法照 Go 的 `store.EmailDetail` (内嵌 `EmailSummary`)。本模块的 [`Detail`] 与缓存层的
//! [`store::EmailDetail`] 同形, 经 `From` 转过去后与服务器上的邮件走同一套界面接口 (Go 版直接产出 `store.EmailDetail`)。

use jiff::Timestamp;
use serde::Serialize;

use super::{Address, Message, is_signature_part};
use crate::store;

/// 阅读视图的邮件, JSON 与 Go 的 `store.EmailDetail` 逐字段相同。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    pub account_id: String,
    pub id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    #[serde(serialize_with = "crate::go_time::serialize")]
    pub received_at: Option<Timestamp>,
    pub preview: String,
    pub has_attachment: bool,
    pub signed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachment_names: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    pub size: i64,
    pub is_unread: bool,
    pub is_flagged: bool,
    pub is_draft: bool,
    pub is_pinned: bool,
    pub is_completed: bool,
    /// Go 里是 nil 切片, JSON 为 null。
    pub labels: Option<Vec<String>>,
    pub thread_count: i64,
    pub draft_count: i64,
    #[serde(rename = "mailboxIds", skip_serializing_if = "Vec::is_empty")]
    pub mailbox_ids: Vec<String>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub blob_id: String,
    pub message_id: String,
    pub in_reply_to: String,
    pub attachments: Vec<Attachment>,
    pub body_text: String,
    pub body_html: String,
    pub body_fetched: bool,
    /// List-Unsubscribe 解析结果; `None` (JSON null) 表示还没检查过。
    pub unsubscribe: Option<Unsubscribe>,
    pub mdn_sent: bool,
}

/// 附件清单的一项, JSON 与 Go 的 `store.Attachment` 相同。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub blob_id: String,
    pub part_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub size: i64,
    /// 非空的是内嵌在 HTML 正文里的图片 (cid: 引用), 界面上不单独列出。
    pub cid: String,
    pub inline: bool,
}

/// 退订方式 (RFC 2369 / RFC 8058), JSON 与 Go 的 `store.Unsubscribe` 相同。三项都为空表示没有退订头。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unsubscribe {
    pub http: String,
    pub mailto: String,
    pub one_click: bool,
    pub receipt_to: String,
}

impl Message {
    /// 转成阅读栏用的邮件详情。`id` 是邮件的本地标识, `blob_id(i)` 给出第 i 个部件的标识, `raw` 是原文的标识。
    pub fn detail(
        &self,
        account_id: &str,
        id: &str,
        raw: &str,
        blob_id: impl Fn(usize) -> String,
    ) -> Detail {
        let mut d = Detail {
            account_id: account_id.to_owned(),
            id: id.to_owned(),
            subject: self.subject.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            received_at: self.date,
            preview: preview(&self.text),
            signed: self.signed,
            size: i64::try_from(self.raw.len()).unwrap_or(i64::MAX),
            cc: self.cc.clone(),
            bcc: self.bcc.clone(),
            reply_to: self.reply_to.clone(),
            blob_id: raw.to_owned(),
            message_id: self.message_id.clone(),
            in_reply_to: self.in_reply_to.clone(),
            body_text: self.text.clone(),
            body_html: self.html.clone(),
            body_fetched: true,
            attachments: Vec::with_capacity(self.parts.len()),
            // 文件里的邮件没有地方记 $mdnsent, 也不该替它发已读回执。
            mdn_sent: true,
            ..Detail::default()
        };
        for (i, p) in self.parts.iter().enumerate() {
            d.attachments.push(Attachment {
                blob_id: blob_id(i),
                part_id: String::new(),
                name: p.name.clone(),
                content_type: p.content_type.clone(),
                size: i64::try_from(p.data.len()).unwrap_or(i64::MAX),
                cid: p.cid.clone(),
                inline: p.inline,
            });
            if !p.inline && !is_signature_part(&p.content_type) {
                d.has_attachment = true;
                if !p.name.is_empty() {
                    d.attachment_names.push(p.name.clone());
                }
            }
        }
        d
    }
}

impl From<Address> for store::Address {
    fn from(a: Address) -> Self {
        Self {
            name: a.name,
            email: a.email,
        }
    }
}

impl From<Attachment> for store::Attachment {
    fn from(a: Attachment) -> Self {
        Self {
            blob_id: a.blob_id,
            part_id: a.part_id,
            name: a.name,
            kind: a.content_type,
            size: a.size,
            cid: a.cid,
            inline: a.inline,
        }
    }
}

impl From<Unsubscribe> for store::Unsubscribe {
    fn from(u: Unsubscribe) -> Self {
        Self {
            http: u.http,
            mailto: u.mailto,
            one_click: u.one_click,
            receipt_to: u.receipt_to,
        }
    }
}

/// 转成缓存层的阅读视图。两处写法差别 (都是缓存层类型本身的约定):
/// - 没有日期时是 Go 的零值时间, JSON 照样是 `0001-01-01T00:00:00Z`; 有日期时按本机时区输出,
///   Go 版保留 Date 头里的偏移 (同一时刻, 写法不同)。
/// - `labels` 为空时 JSON 是 `[]` (Go 版文件里的邮件是 `null`)。
impl From<Detail> for store::EmailDetail {
    fn from(d: Detail) -> Self {
        let addrs = |list: Vec<Address>| list.into_iter().map(store::Address::from).collect();
        Self {
            summary: store::EmailSummary {
                account_id: d.account_id,
                id: d.id,
                thread_id: d.thread_id,
                subject: d.subject,
                from: addrs(d.from),
                to: addrs(d.to),
                received_at: d.received_at.unwrap_or_else(crate::go_time::zero),
                preview: d.preview,
                has_attachment: d.has_attachment,
                signed: d.signed,
                attachment_names: d.attachment_names,
                code: d.code,
                size: d.size,
                is_unread: d.is_unread,
                is_flagged: d.is_flagged,
                is_draft: d.is_draft,
                is_pinned: d.is_pinned,
                is_completed: d.is_completed,
                labels: d.labels.unwrap_or_default(),
                thread_count: d.thread_count,
                draft_count: d.draft_count,
                mailbox_ids: d.mailbox_ids,
            },
            cc: addrs(d.cc),
            bcc: addrs(d.bcc),
            reply_to: addrs(d.reply_to),
            blob_id: d.blob_id,
            message_id: d.message_id,
            in_reply_to: d.in_reply_to,
            attachments: d
                .attachments
                .into_iter()
                .map(store::Attachment::from)
                .collect(),
            body_text: d.body_text,
            body_html: d.body_html,
            body_fetched: d.body_fetched,
            unsubscribe: d.unsubscribe.map(store::Unsubscribe::from),
            mdn_sent: d.mdn_sent,
        }
    }
}

/// 摘要: 空白合并成一个空格, 最多 200 个字符。
fn preview(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_json_matches_go_field_names() {
        let d = Detail::default();
        let v = serde_json::to_value(&d).expect("json");
        assert_eq!(v["receivedAt"], crate::go_time::ZERO);
        assert!(v["labels"].is_null());
        assert!(v["unsubscribe"].is_null());
        assert!(v.get("attachmentNames").is_none());
        assert!(v.get("code").is_none());
        assert!(v.get("mailboxIds").is_none());
        for key in [
            "accountId",
            "threadId",
            "hasAttachment",
            "isUnread",
            "threadCount",
            "draftCount",
            "replyTo",
            "blobId",
            "messageId",
            "inReplyTo",
            "bodyText",
            "bodyHtml",
            "bodyFetched",
            "mdnSent",
        ] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        let a = serde_json::to_value(Attachment::default()).expect("json");
        assert!(a.get("type").is_some() && a.get("partId").is_some());
        let addr = serde_json::to_value(Address::default()).expect("json");
        assert_eq!(addr, serde_json::json!({}));
    }

    /// 转成缓存层类型后字段一一对上, JSON 与直接序列化 [`Detail`] 只差时间写法与空标签。
    #[test]
    fn converts_to_store_detail() {
        let d = Detail {
            account_id: "acc".into(),
            id: "eml:x".into(),
            subject: "主题".into(),
            from: vec![Address {
                name: "张三".into(),
                email: "zhang@example.com".into(),
            }],
            received_at: Some("2026-11-27T02:00:00Z".parse().unwrap()),
            has_attachment: true,
            attachment_names: vec!["a.pdf".into()],
            attachments: vec![Attachment {
                blob_id: "eml:x:0".into(),
                name: "a.pdf".into(),
                content_type: "application/pdf".into(),
                size: 5,
                ..Attachment::default()
            }],
            unsubscribe: Some(Unsubscribe {
                http: "https://example.com/u".into(),
                one_click: true,
                ..Unsubscribe::default()
            }),
            body_fetched: true,
            mdn_sent: true,
            ..Detail::default()
        };
        let mut want = serde_json::to_value(&d).unwrap();
        let got = serde_json::to_value(store::EmailDetail::from(d)).unwrap();
        assert_eq!(
            got["receivedAt"]
                .as_str()
                .unwrap()
                .parse::<Timestamp>()
                .unwrap(),
            "2026-11-27T02:00:00Z".parse::<Timestamp>().unwrap()
        );
        want["receivedAt"] = got["receivedAt"].clone();
        want["labels"] = serde_json::json!([]);
        assert_eq!(got, want);

        let none = store::EmailDetail::from(Detail::default());
        let v = serde_json::to_value(&none).unwrap();
        assert_eq!(v["receivedAt"], crate::go_time::ZERO);
        assert!(v["unsubscribe"].is_null());
    }

    #[test]
    fn preview_limits_to_200_chars() {
        let long = "字 ".repeat(300);
        let p = preview(&long);
        assert_eq!(p.chars().count(), 200);
        assert_eq!(preview(" a \n\t b "), "a b");
    }
}
