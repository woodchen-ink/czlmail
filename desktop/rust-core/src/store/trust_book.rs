//! 服务端的信任通讯录 ("Trusted Senders")。
//!
//! 信任名单存进服务端通讯录而不只是本地库, 换设备、换客户端 (包括 Bulwark 网页端) 都能共用。
//! 名称沿用 Bulwark 的约定, 两边互通。

use rusqlite::{params_from_iter, types::Value};

use super::{AddressBook, Store, StoreError, StoreResult, normalize_address};

/// Bulwark 存放信任发件人的通讯录名。
pub const TRUSTED_SENDERS_BOOK: &str = "Trusted Senders";

/// 信任通讯录里的一张卡片。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedBookEntry {
    pub account_id: String,
    pub card_id: String,
    pub address: String,
}

const TRUSTED_BOOK_JOIN: &str = "FROM contacts c
    JOIN address_books b ON b.account_id = c.account_id AND b.name = ?
       AND EXISTS (SELECT 1 FROM json_each(c.address_book_ids) WHERE value = b.id),
         json_each(c.emails_json) e";

impl Store {
    /// 地址是否在任一账号的信任通讯录里。
    pub(super) fn in_trusted_book(&self, addr: &str) -> StoreResult<bool> {
        let n: i64 = self.read(|db| {
            db.query_row(
                &format!(
                    "SELECT COUNT(*) {TRUSTED_BOOK_JOIN}
                     WHERE LOWER(json_extract(e.value, '$.email')) = ?"
                ),
                rusqlite::params![TRUSTED_SENDERS_BOOK, addr],
                |row| row.get(0),
            )
            .map_err(StoreError::query)
        })?;
        Ok(n > 0)
    }

    /// 列出信任通讯录里的全部地址。`address` 非空时只取该地址。
    pub fn trusted_book_entries(&self, address: &str) -> StoreResult<Vec<TrustedBookEntry>> {
        let mut sql = format!(
            "SELECT c.account_id, c.id, LOWER(json_extract(e.value, '$.email')) {TRUSTED_BOOK_JOIN}
             WHERE json_extract(e.value, '$.email') IS NOT NULL"
        );
        let mut args = vec![Value::Text(TRUSTED_SENDERS_BOOK.to_owned())];
        if !address.is_empty() {
            sql.push_str(" AND LOWER(json_extract(e.value, '$.email')) = ?");
            args.push(Value::Text(normalize_address(address)));
        }
        sql.push_str(" ORDER BY 3");
        self.read(|db| {
            let mut stmt = db.prepare(&sql).map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params_from_iter(args), |row| {
                    Ok(TrustedBookEntry {
                        account_id: row.get(0)?,
                        card_id: row.get(1)?,
                        address: row.get(2)?,
                    })
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }

    /// 按名称 (不分大小写) 找通讯录, 没有时返回 [`StoreError::NotFound`]。
    pub fn address_book_by_name(&self, account_id: &str, name: &str) -> StoreResult<AddressBook> {
        self.address_books()?
            .into_iter()
            .find(|b| b.account_id == account_id && equal_fold(&b.name, name))
            .ok_or(StoreError::NotFound)
    }
}

/// 不分大小写比较 (对应 Go 的 `strings.EqualFold`)。
fn equal_fold(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

#[cfg(test)]
mod tests {
    use super::{TRUSTED_SENDERS_BOOK, equal_fold};
    use crate::store::{
        AddressBook, ContactEmailRow, ContactRow, StoreError, replace_address_books, testing,
        upsert_contacts,
    };

    #[test]
    fn trusted_book_entries_and_lookup() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                replace_address_books(
                    tx,
                    "a",
                    &[
                        AddressBook {
                            id: "tb".to_owned(),
                            name: TRUSTED_SENDERS_BOOK.to_owned(),
                            ..AddressBook::default()
                        },
                        AddressBook {
                            id: "main".to_owned(),
                            name: "Main".to_owned(),
                            ..AddressBook::default()
                        },
                    ],
                )?;
                upsert_contacts(
                    tx,
                    "a",
                    &[
                        ContactRow {
                            id: "c1".to_owned(),
                            address_book_ids: vec!["tb".to_owned()],
                            emails: vec![ContactEmailRow {
                                email: "Z@example.com".to_owned(),
                                label: String::new(),
                            }],
                            ..ContactRow::default()
                        },
                        ContactRow {
                            id: "c2".to_owned(),
                            address_book_ids: vec!["main".to_owned()],
                            emails: vec![ContactEmailRow {
                                email: "m@example.com".to_owned(),
                                label: String::new(),
                            }],
                            ..ContactRow::default()
                        },
                    ],
                )
            })
            .unwrap();

        let all = store.trusted_book_entries("").unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].card_id, "c1");
        assert_eq!(all[0].address, "z@example.com");
        assert_eq!(
            store.trusted_book_entries(" z@EXAMPLE.com").unwrap().len(),
            1
        );
        assert!(
            store
                .trusted_book_entries("m@example.com")
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            store
                .address_book_by_name("a", "trusted senders")
                .unwrap()
                .id,
            "tb"
        );
        assert!(matches!(
            store.address_book_by_name("b", TRUSTED_SENDERS_BOOK),
            Err(StoreError::NotFound)
        ));
        assert!(equal_fold("Ünïcode Book", "üNÏCODE book"));
        assert!(!equal_fold("Main", "Mains"));
    }
}
