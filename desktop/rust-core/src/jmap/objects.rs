//! 结构稳定、字段少的邮件对象 (RFC 8621)。邮件本体 (Email) 属性多且按请求的 properties 变化,
//! 由调用方定义自己需要的结构体, 或直接用 [`serde_json::Value`]。

use serde::{Deserialize, Serialize};

use crate::jmap::serde_util::null_default;

/// 邮箱地址 (RFC 8621 §4.1.2.3)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct EmailAddress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub email: String,
}

/// 邮箱 (文件夹)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mailbox {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub sort_order: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub total_emails: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub unread_emails: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub total_threads: u64,
    #[serde(default, deserialize_with = "null_default")]
    pub unread_threads: u64,
    #[serde(default)]
    pub my_rights: Option<MailboxRights>,
    #[serde(default, deserialize_with = "null_default")]
    pub is_subscribed: bool,
}

/// 当前用户在邮箱上的权限。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxRights {
    #[serde(default, deserialize_with = "null_default")]
    pub may_read_items: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_add_items: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_remove_items: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_set_seen: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_set_keywords: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_create_child: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_rename: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_delete: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub may_submit: bool,
}

/// 会话 (Thread/get 的结果项)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub email_ids: Vec<String>,
}

/// 发件身份。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub email: String,
    #[serde(default, deserialize_with = "null_default")]
    pub reply_to: Vec<EmailAddress>,
    #[serde(default, deserialize_with = "null_default")]
    pub bcc: Vec<EmailAddress>,
    #[serde(default, deserialize_with = "null_default")]
    pub text_signature: String,
    #[serde(default, deserialize_with = "null_default")]
    pub html_signature: String,
    #[serde(default, deserialize_with = "null_default")]
    pub may_delete: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jmap::GetResponse;

    #[test]
    fn test_decode_objects_with_nulls() {
        let r: GetResponse<Mailbox> = serde_json::from_str(
            r#"{"accountId":"a","state":"1","list":[{"id":"m1","name":"Inbox","parentId":null,"role":"inbox",
                "sortOrder":1,"totalEmails":3,"unreadEmails":1,"totalThreads":3,"unreadThreads":1,
                "myRights":{"mayReadItems":true,"mayDelete":false},"isSubscribed":true}],"notFound":null}"#,
        )
        .unwrap();
        let m = &r.list[0];
        assert_eq!(m.role.as_deref(), Some("inbox"));
        assert_eq!(m.parent_id, None);
        assert!(m.my_rights.as_ref().unwrap().may_read_items);

        let i: Identity = serde_json::from_str(
            r#"{"id":"i1","name":"Me","email":"me@example.com","replyTo":null,"bcc":[{"name":null,"email":"b@example.com"}],
                "textSignature":null,"htmlSignature":"<b>x</b>","mayDelete":true}"#,
        )
        .unwrap();
        assert!(i.reply_to.is_empty());
        assert_eq!(i.bcc[0].email, "b@example.com");
        assert_eq!(i.html_signature, "<b>x</b>");
    }
}
