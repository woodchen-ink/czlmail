//! 按登录身份 / 账号整块清除缓存。

use rusqlite::{Transaction, params};

use super::{Store, StoreError, StoreResult, sql_util::count};

/// 记录缓存属于哪个登录身份 (会话地址 + 用户名) 的设置键。
/// 退出登录时缓存保留 (重新登录不必重新引导), 换成别人登录时据此清空, 否则上一个人的邮件会混进新账号的界面,
/// 模板、AI 设置还会经同步写进新账号的网盘。
pub const SETTING_CACHE_OWNER: &str = "cacheOwner";

/// 随登录身份走的数据。头像缓存与界面偏好 (已读方式、提醒开关等) 不在其中。
const IDENTITY_TABLES: [&str; 15] = [
    "email_keywords",
    "email_mailboxes",
    "threads",
    "translations",
    "emails",
    "mailboxes",
    "calendar_events",
    "calendars",
    "contacts",
    "address_books",
    "file_nodes",
    "email_templates",
    "trusted_senders",
    "sync_state",
    "accounts",
];

/// 按 account_id 存的数据, 失去某个账号的访问权时整账号删除。
/// 与 IDENTITY_TABLES 的差别: 模板不分账号, accounts 本身按 id 删。
const ACCOUNT_TABLES: [&str; 13] = [
    "email_keywords",
    "email_mailboxes",
    "threads",
    "translations",
    "emails",
    "mailboxes",
    "calendar_events",
    "calendars",
    "contacts",
    "address_books",
    "file_nodes",
    "trusted_senders",
    "sync_state",
];

fn delete_settings(tx: &Transaction<'_>, keys: &[String]) -> StoreResult<()> {
    for k in keys {
        tx.execute("DELETE FROM app_settings WHERE key = ?1", [k])
            .map_err(StoreError::query)?;
    }
    Ok(())
}

impl Store {
    /// 清空上一个登录身份的缓存与随身份同步的设置 (setting_keys 以及 reconciledAt:* 等按账号记的键)。
    pub fn reset_identity_data(&self, setting_keys: &[String]) -> StoreResult<()> {
        self.write(|tx| {
            // 表名来自本模块的常量, 不是外部输入。
            for t in IDENTITY_TABLES {
                tx.execute(&format!("DELETE FROM {t}"), [])
                    .map_err(StoreError::query)?;
            }
            // 删 emails 时触发器已逐行清索引; 重建一次保证外部内容表与源表一致。
            tx.execute("INSERT INTO emails_fts(emails_fts) VALUES('rebuild')", [])
                .map_err(StoreError::query)?;
            tx.execute(
                "DELETE FROM app_settings WHERE key LIKE 'reconciledAt:%'",
                [],
            )
            .map_err(StoreError::query)?;
            delete_settings(tx, setting_keys)
        })
    }

    /// 删除一个账号的全部缓存 (会话里已没有它, 如共享被撤销)。
    /// emails 的删除触发器会逐行清掉全文索引。
    pub fn remove_account(&self, account_id: &str) -> StoreResult<()> {
        self.write(|tx| {
            for t in ACCOUNT_TABLES {
                tx.execute(
                    &format!("DELETE FROM {t} WHERE account_id = ?1"),
                    [account_id],
                )
                .map_err(StoreError::query)?;
            }
            tx.execute("DELETE FROM accounts WHERE id = ?1", [account_id])
                .map_err(StoreError::query)?;
            tx.execute(
                "DELETE FROM app_settings WHERE key = ?1",
                [format!("reconciledAt:{account_id}")],
            )
            .map_err(StoreError::query)?;
            Ok(())
        })
    }

    /// reset_identity_data 在还有别的登录 (#15) 时的版本: 只清主登录的账号
    /// (没有登录前缀的账号 id) 与不分账号的模板, 以及 setting_keys; 其余登录的缓存与设置不动。
    /// 按账号记的列表类设置 (静音、统一视图排除、默认身份) 由上层只去掉主登录的条目, 不在这里整个删。
    pub fn reset_primary_identity_data(&self, setting_keys: &[String]) -> StoreResult<()> {
        self.write(|tx| {
            for t in ACCOUNT_TABLES {
                tx.execute(
                    &format!("DELETE FROM {t} WHERE instr(account_id, '~') = 0"),
                    [],
                )
                .map_err(StoreError::query)?;
            }
            tx.execute("DELETE FROM accounts WHERE instr(id, '~') = 0", [])
                .map_err(StoreError::query)?;
            tx.execute("DELETE FROM email_templates", [])
                .map_err(StoreError::query)?;
            tx.execute(
                "DELETE FROM app_settings WHERE key LIKE 'reconciledAt:%' AND instr(key, '~') = 0",
                [],
            )
            .map_err(StoreError::query)?;
            delete_settings(tx, setting_keys)
        })
    }

    /// 删除某个附加登录 (#15) 的全部账号缓存: 账号 id 以 "<前缀>~" 开头的行。
    /// 按前缀而不是按 accounts 表逐个删: 账号行可能已先被清掉 (撤销共享), 它的邮件、译文、受信名单却还留着。
    /// 其余登录 (含主登录, 账号 id 没有前缀) 的数据不动。空前缀会命中主登录, 拒绝执行。
    pub fn remove_sign_in_data(&self, prefix: &str) -> StoreResult<()> {
        if prefix.is_empty() {
            return Err(StoreError::EmptySignInPrefix);
        }
        let p = format!("{prefix}~");
        // substr 按字符计长度, 与 Go 传字节数在 ASCII 前缀上一致; 前缀与 '~' 都是 ASCII。
        let len = p.chars().count();
        self.write(|tx| {
            for t in ACCOUNT_TABLES {
                tx.execute(
                    &format!("DELETE FROM {t} WHERE substr(account_id, 1, ?1) = ?2"),
                    params![count(len), p],
                )
                .map_err(StoreError::query)?;
            }
            tx.execute(
                "DELETE FROM accounts WHERE substr(id, 1, ?1) = ?2",
                params![count(len), p],
            )
            .map_err(StoreError::query)?;
            let k = format!("reconciledAt:{p}");
            tx.execute(
                "DELETE FROM app_settings WHERE substr(key, 1, ?1) = ?2",
                params![count(k.chars().count()), k],
            )
            .map_err(StoreError::query)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use jiff::Timestamp;

    use crate::store::{
        StoreError,
        account::{AccountRow, upsert_accounts},
        email::{Email, upsert_emails},
        test_util::{get_setting, mail, put_setting, seed_for_search},
        testing,
    };

    fn row(id: &str, name: &str, personal: bool) -> AccountRow {
        AccountRow {
            id: id.into(),
            name: name.into(),
            is_personal: personal,
            primary: false,
        }
    }

    /// 换人登录时清空上一个人的缓存: 邮件与搜索索引都要清干净, 设备偏好保留。
    #[test]
    fn reset_identity_data() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        put_setting(&s, "mutedMailAccounts", r#"["c"]"#);
        put_setting(&s, "reconciledAt:c", "1");
        put_setting(&s, "markRead", "never");

        s.reset_identity_data(&["mutedMailAccounts".to_owned()])
            .unwrap();

        assert!(s.search_emails("c", "发票申请", 20).unwrap().is_empty());
        for k in ["mutedMailAccounts", "reconciledAt:c"] {
            assert_eq!(get_setting(&s, k), None, "{k} should be cleared");
        }
        assert_eq!(get_setting(&s, "markRead").as_deref(), Some("never"));
        // 清空后照常写入与搜索 (FTS 外部内容表没有失配)。
        seed_for_search(&s);
        assert_eq!(s.search_emails("c", "发票申请", 20).unwrap().len(), 1);
    }

    /// 共享被撤销时只删那一个账号: 它的邮件与索引清干净, 其它账号不受影响。
    #[test]
    fn remove_account() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        let shared = [Email {
            subject: "增值税发票申请归档".into(),
            received_at: Timestamp::from_second(1_700_000_005).unwrap(),
            ..mail("e1", &[], Timestamp::UNIX_EPOCH, &[])
        }];
        s.write(|tx| {
            upsert_accounts(
                tx,
                &[row("c", "me", true), row("s", "archive", false)],
                &HashMap::new(),
            )?;
            upsert_emails(tx, "s", &shared)
        })
        .unwrap();
        put_setting(&s, "reconciledAt:s", "1");

        s.remove_account("s").unwrap();

        assert!(s.search_emails("s", "发票申请", 20).unwrap().is_empty());
        assert_eq!(s.search_emails("c", "发票申请", 20).unwrap().len(), 1);
        let accs = s.accounts().unwrap();
        assert_eq!(accs.len(), 1);
        assert_eq!(accs[0].account.id, "c");
        assert_eq!(get_setting(&s, "reconciledAt:s"), None);
    }

    /// 移除附加登录按前缀删: 账号行已不在的孤儿数据一起删; 主登录与前缀相近的别的登录 (s22) 不动。
    #[test]
    fn remove_sign_in_data() {
        let (s, _dir) = testing::open();
        let msg = [Email {
            subject: "hello".into(),
            ..mail(
                "m1",
                &[],
                Timestamp::from_second(1_700_000_005).unwrap(),
                &[],
            )
        }];
        s.write(|tx| {
            upsert_accounts(
                tx,
                &[
                    row("c", "", true),
                    row("s2~c", "", true),
                    row("s22~c", "", true),
                ],
                &HashMap::new(),
            )?;
            for acc in ["c", "s2~c", "s2~gone", "s22~c"] {
                upsert_emails(tx, acc, &msg)?;
            }
            Ok(())
        })
        .unwrap();
        for k in ["reconciledAt:s2~c", "reconciledAt:s22~c", "reconciledAt:c"] {
            put_setting(&s, k, "1");
        }

        s.remove_sign_in_data("s2").unwrap();
        for (acc, want) in [
            ("c", true),
            ("s2~c", false),
            ("s2~gone", false),
            ("s22~c", true),
        ] {
            assert_eq!(s.email(acc, "m1").is_ok(), want, "mail of {acc}");
        }
        assert_eq!(s.accounts().unwrap().len(), 2, "accounts: want c and s22~c");
        for (k, want) in [
            ("reconciledAt:s2~c", false),
            ("reconciledAt:s22~c", true),
            ("reconciledAt:c", true),
        ] {
            assert_eq!(get_setting(&s, k).is_some(), want, "{k}");
        }
        // 空前缀必须拒绝: 它会命中主登录。
        assert!(matches!(
            s.remove_sign_in_data(""),
            Err(StoreError::EmptySignInPrefix)
        ));
    }
}
