//! 邮件侧测试共用的数据构造。

use jiff::Timestamp;

use super::{
    Store, StoreError,
    email::{Email, set_email_body, upsert_emails},
    mailbox::Mailbox,
    query::EmailSummary,
    unified::MailboxRef,
};

/// 测试数据里的时间: 1700000000 秒起第 i 秒。
pub(super) fn at(i: i64) -> Timestamp {
    Timestamp::from_second(1_700_000_000 + i).unwrap()
}

pub(super) fn mail(id: &str, boxes: &[&str], received_at: Timestamp, keywords: &[&str]) -> Email {
    Email {
        id: id.into(),
        received_at,
        mailbox_ids: boxes.iter().map(|b| (*b).to_owned()).collect(),
        keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
        ..Email::default()
    }
}

pub(super) fn refs(list: &[(&str, &str)]) -> Vec<MailboxRef> {
    list.iter()
        .map(|(a, m)| MailboxRef {
            account_id: (*a).to_owned(),
            mailbox_id: (*m).to_owned(),
        })
        .collect()
}

/// (id, 名称, role)
pub(super) fn boxes(list: &[(&str, &str, &str)]) -> Vec<Mailbox> {
    list.iter()
        .map(|(id, name, role)| Mailbox {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
            role: (*role).to_owned(),
            ..Mailbox::default()
        })
        .collect()
}

pub(super) fn ids(list: &[EmailSummary]) -> Vec<String> {
    list.iter().map(|e| e.id.clone()).collect()
}

/// 收件箱里 a..e 五封, c 与 e 置顶; 列表顺序是 c e a b d。
pub(super) fn pinned_batch() -> Vec<Email> {
    ["a", "b", "c", "d", "e"]
        .iter()
        .zip(0..)
        .map(|(id, i)| {
            let pinned: &[&str] = if *id == "c" || *id == "e" {
                &["$pinned"]
            } else {
                &[]
            };
            mail(id, &["inbox"], at(10 - i), pinned)
        })
        .collect()
}

pub(super) fn seed_for_search(s: &Store) {
    let with = |id: &str, subject: &str, preview: &str, i: i64| Email {
        subject: subject.into(),
        preview: preview.into(),
        ..mail(id, &[], at(i), &[])
    };
    let msgs = [
        with("e1", "增值税发票申请", "请开具本月发票", 3),
        with(
            "e2",
            "Quarterly invoice attached",
            "please find the invoice",
            2,
        ),
        with("e3", "服务器告警", "CPU 使用率过高", 1),
    ];
    s.write(|tx| {
        upsert_emails(tx, "c", &msgs)?;
        set_email_body(tx, "c", "e3", "磁盘空间不足, 请尽快清理", "", "{}")
    })
    .unwrap();
}

/// 写 app_settings。
pub(super) fn put_setting(s: &Store, key: &str, value: &str) {
    s.set_string_setting(key, value).unwrap();
}

/// 读 app_settings, 没有这个键时为 `None`。
pub(super) fn get_setting(s: &Store, key: &str) -> Option<String> {
    match s.string_setting(key) {
        Ok(v) => Some(v),
        Err(StoreError::NotFound) => None,
        Err(err) => panic!("read setting {key}: {err}"),
    }
}
