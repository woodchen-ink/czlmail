//! 文件夹类别: 服务器给了 role 就用 role, 否则按整名识别常见命名。

use crate::gostrings::to_lower;

// 邮箱类别。与 JMAP 的 role 取值一致, 多出的 KIND_CUSTOM 表示用户自建文件夹。
pub const KIND_INBOX: &str = "inbox";
pub const KIND_DRAFTS: &str = "drafts";
pub const KIND_SCHEDULED: &str = "scheduled";
pub const KIND_SENT: &str = "sent";
pub const KIND_ARCHIVE: &str = "archive";
pub const KIND_JUNK: &str = "junk";
pub const KIND_TRASH: &str = "trash";
pub const KIND_CUSTOM: &str = "";

/// 按文件夹名识别类别, 仅在服务器没有给出 role 时使用。
///
/// 需要这层兜底: role 是 JMAP 的可选属性, 从 IMAP 迁移过来或由其它客户端创建的
/// 文件夹经常没有 role。名称写法五花八门(Outlook 的 "Deleted Items"、Gmail 的
/// "[Gmail]/Spam"、中文客户端的"已删除"), 用整名匹配而不是包含匹配 ——
/// 用户自建的 "Sent to accountant" 不该被当成已发送。
///
/// 未命中任何名称时落到 KIND_CUSTOM, 不做猜测。
/// (Go 版用正则整名匹配, 这里展开成同样的名称表。)
const KIND_NAMES: [(&str, &[&str]); 7] = [
    (KIND_INBOX, &["inbox", "收件箱", "收件匣", "posteingang"]),
    (
        KIND_DRAFTS,
        &["draft", "drafts", "草稿", "草稿箱", "entwürfe"],
    ),
    (KIND_SCHEDULED, &["scheduled", "已计划", "定时发送"]),
    (
        KIND_SENT,
        &[
            "sent",
            "sent items",
            "sent mail",
            "sent messages",
            "已发送",
            "已发送邮件",
            "发件箱",
            "gesendet",
        ],
    ),
    (
        KIND_ARCHIVE,
        &["archive", "archives", "all mail", "归档", "存档", "archiv"],
    ),
    (
        KIND_JUNK,
        &[
            "junk",
            "junk mail",
            "junk email",
            "junk e-mail",
            "spam",
            "bulk mail",
            "垃圾邮件",
            "垃圾箱",
            "spam-ordner",
        ],
    ),
    (
        KIND_TRASH,
        &[
            "trash",
            "deleted",
            "deleted items",
            "deleted messages",
            "bin",
            "已删除",
            "已删除邮件",
            "回收站",
            "papierkorb",
        ],
    ),
];

/// 决定邮箱在界面上按哪一类处理。服务器给的 role 优先。
pub fn infer_mailbox_kind(role: &str, name: &str) -> String {
    if !role.is_empty() {
        return to_lower(role);
    }

    let lowered = to_lower(name.trim());
    let mut n = lowered.as_str();
    // 形如 "[Gmail]/Spam" 或 "INBOX.Trash" 的层级名只看最后一段。
    if let Some(i) = n.rfind(['/', '.'])
        && i < n.len() - 1
    {
        n = &n[i + 1..];
    }

    KIND_NAMES
        .iter()
        .find(|(_, names)| names.contains(&n))
        .map_or_else(|| KIND_CUSTOM.to_owned(), |(kind, _)| (*kind).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_mailbox_kind_cases() {
        let cases = [
            ("inbox", "随便什么名字", KIND_INBOX), // role 优先于名称
            ("", "Deleted Items", KIND_TRASH),
            ("", "Junk Mail", KIND_JUNK),
            ("", "Sent Items", KIND_SENT),
            ("", "已发送", KIND_SENT),
            ("", "[Gmail]/Spam", KIND_JUNK), // 层级名只看最后一段
            ("", "INBOX.Trash", KIND_TRASH),
            ("", "Sent to accountant", KIND_CUSTOM), // 整名匹配, 不误伤自建文件夹
            ("", "Notes", KIND_CUSTOM),
            ("", "v1.0 release", KIND_CUSTOM),
        ];
        for (role, name, want) in cases {
            assert_eq!(infer_mailbox_kind(role, name), want, "{role:?} {name:?}");
        }
    }
}
