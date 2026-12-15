//! 远程内容的信任名单: 本地名单、服务端信任通讯录, 以及 (开关开启时) 通讯录联系人。

use rusqlite::{Transaction, params};

use crate::gostrings::to_lower;

use super::{Store, StoreError, StoreResult};

/// 是否自动信任通讯录中的发件人。
///
/// 默认开启: 在你自己通讯录里的人, 你本来就知道他是谁, 对这些人再屏蔽图片
/// 只会让界面上到处是 "已屏蔽" 的横幅而没有实际收益。陌生发件人仍然一律屏蔽。
pub const SETTING_TRUST_ADDRESS_BOOK: &str = "trustAddressBookSenders";

/// 是否显示发件人头像 (Gravatar 与域名图标)。
///
/// 默认开启, 但提供开关: 头像要把发件地址的哈希与发件域名发给头像服务,
/// 在意这类元数据外泄的用户应当能关掉它, 此时一律显示首字母。
pub const SETTING_SENDER_AVATARS: &str = "senderAvatars";

/// 统一邮件地址的比较形态。
///
/// 只做小写化, 不做本地部分的任何规整 (比如去掉点或加号后缀) ——
/// 那些规则是各家服务商自己的, 对 a.b@example.com 和 ab@example.com
/// 做等价处理会在不支持该规则的服务器上把信任错误地扩散到另一个人身上。
pub fn normalize_address(addr: &str) -> String {
    to_lower(addr.trim())
}

/// 把发件人加入信任名单。
pub fn trust_sender(tx: &Transaction<'_>, account_id: &str, address: &str) -> StoreResult<()> {
    let addr = normalize_address(address);
    if addr.is_empty() {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO trusted_senders (account_id, address, created_at) VALUES (?, ?, ?)
         ON CONFLICT (account_id, address) DO NOTHING",
        params![account_id, addr, jiff::Timestamp::now().as_second()],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

/// 把发件人移出信任名单。
pub fn untrust_sender(tx: &Transaction<'_>, account_id: &str, address: &str) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM trusted_senders WHERE account_id = ? AND address = ?",
        params![account_id, normalize_address(address)],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

impl Store {
    /// 某个发件人的远程内容是否可以放行。
    ///
    /// 两条来源: 显式信任名单, 以及 (开关开启时) 通讯录。两者任一命中即放行。
    pub fn is_sender_trusted(&self, account_id: &str, address: &str) -> StoreResult<bool> {
        let addr = normalize_address(address);
        if addr.is_empty() {
            return Ok(false);
        }
        let listed: i64 = self.read(|db| {
            db.query_row(
                "SELECT COUNT(*) FROM trusted_senders WHERE account_id = ? AND address = ?",
                params![account_id, addr],
                |row| row.get(0),
            )
            .map_err(StoreError::query)
        })?;
        if listed > 0 {
            return Ok(true);
        }
        // 服务端信任通讯录与本地名单同等对待, 不受 "信任通讯录联系人" 开关影响:
        // 它就是信任名单本身, 只是存在服务端。
        if self.in_trusted_book(&addr)? {
            return Ok(true);
        }
        if !self.bool_setting(SETTING_TRUST_ADDRESS_BOOK, true)? {
            return Ok(false);
        }
        self.is_in_address_book(account_id, &addr)
    }

    /// 地址是否出现在已同步的联系人里。
    ///
    /// `emails_json` 是 JSON 数组, 用 `json_each` 展开后比对而不是对整串做 LIKE:
    /// `LIKE '%addr%'` 会让 bob@x.com 命中 rob@x.com 之类的子串。
    fn is_in_address_book(&self, account_id: &str, addr: &str) -> StoreResult<bool> {
        let n: i64 = self.read(|db| {
            db.query_row(
                "SELECT COUNT(*)
                 FROM contacts c, json_each(c.emails_json) e
                 WHERE c.account_id = ?
                   AND LOWER(COALESCE(json_extract(e.value, '$.email'), e.value)) = ?",
                params![account_id, addr],
                |row| row.get(0),
            )
            .map_err(StoreError::query)
        })?;
        Ok(n > 0)
    }

    /// 列出信任名单, 供设置页管理。
    pub fn trusted_senders(&self, account_id: &str) -> StoreResult<Vec<String>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT address FROM trusted_senders WHERE account_id = ? ORDER BY address",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![account_id], |row| row.get(0))
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{SETTING_TRUST_ADDRESS_BOOK, normalize_address, trust_sender, untrust_sender};
    use crate::store::{
        AddressBook, ContactEmailRow, ContactRow, TRUSTED_SENDERS_BOOK, replace_address_books,
        testing, upsert_contacts,
    };

    fn contact(id: &str, email: &str, book: &str) -> ContactRow {
        ContactRow {
            id: id.to_owned(),
            address_book_ids: vec![book.to_owned()],
            emails: vec![ContactEmailRow {
                email: email.to_owned(),
                label: String::new(),
            }],
            raw: "{}".to_owned(),
            ..ContactRow::default()
        }
    }

    #[test]
    fn normalize_only_lowercases() {
        assert_eq!(
            normalize_address("  A.B+x@Example.COM "),
            "a.b+x@example.com"
        );
    }

    #[test]
    fn trust_sources() {
        let (store, _dir) = testing::open();
        assert!(!store.is_sender_trusted("a", "").unwrap());
        assert!(!store.is_sender_trusted("a", "x@example.com").unwrap());

        store
            .write(|tx| trust_sender(tx, "a", " X@Example.com"))
            .unwrap();
        assert!(store.is_sender_trusted("a", "x@example.com").unwrap());
        assert_eq!(store.trusted_senders("a").unwrap(), ["x@example.com"]);
        store
            .write(|tx| untrust_sender(tx, "a", "X@EXAMPLE.COM"))
            .unwrap();
        assert!(!store.is_sender_trusted("a", "x@example.com").unwrap());

        // 通讯录联系人: 受开关控制, 不做子串匹配。
        store
            .write(|tx| {
                upsert_contacts(
                    tx,
                    "a",
                    &[
                        contact("c1", "Bob@Example.com", "book"),
                        contact("c2", "trusted@example.com", "tb"),
                    ],
                )?;
                replace_address_books(
                    tx,
                    "b",
                    &[AddressBook {
                        id: "tb".to_owned(),
                        name: TRUSTED_SENDERS_BOOK.to_owned(),
                        ..AddressBook::default()
                    }],
                )
            })
            .unwrap();
        assert!(store.is_sender_trusted("a", "bob@example.com").unwrap());
        assert!(!store.is_sender_trusted("a", "ob@example.com").unwrap());
        store
            .set_bool_setting_now(SETTING_TRUST_ADDRESS_BOOK, false)
            .unwrap();
        assert!(!store.is_sender_trusted("a", "bob@example.com").unwrap());

        // 信任通讯录要与卡片同账号: tb 属于账号 b, 账号 a 里的 c2 不算。
        assert!(!store.is_sender_trusted("a", "trusted@example.com").unwrap());
        store
            .write(|tx| upsert_contacts(tx, "b", &[contact("c3", "trusted@example.com", "tb")]))
            .unwrap();
        // 任一账号的信任通讯录都算, 不受开关影响。
        assert!(store.is_sender_trusted("a", "Trusted@example.com").unwrap());
    }
}
