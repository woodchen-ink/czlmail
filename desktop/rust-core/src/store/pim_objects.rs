//! 日历、通讯录、网盘几张 PIM 表的通用操作: 按 id 删除、整账号清空、判空, 以及读原始 JSON 对象。

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Params, Transaction, params};

use super::{Store, StoreError, StoreResult};

/// PIM 表。删除与清空要拼接表名, 用枚举限定取值, 不接受任意字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PimTable {
    Calendars,
    Events,
    AddressBooks,
    Contacts,
    FileNodes,
}

impl PimTable {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Calendars => "calendars",
            Self::Events => "calendar_events",
            Self::AddressBooks => "address_books",
            Self::Contacts => "contacts",
            Self::FileNodes => "file_nodes",
        }
    }
}

/// 账号下的一条原始 JSON 对象。对象保持服务器原文, 读时再抽字段, 不丢掉不认识的属性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawObject {
    pub account_id: String,
    pub id: String,
    pub raw: String,
}

/// 对象的 `myRights`。`None` 对应 Go 的 nil map: 落库为 `null`, 给界面也是 `null`。
pub type MyRights = Option<BTreeMap<String, bool>>;

pub(super) fn encode_rights(rights: &MyRights) -> StoreResult<String> {
    serde_json::to_string(rights).map_err(StoreError::Encode)
}

/// 读不懂的权限按没有处理, 与 Go 忽略解码错误相同。
pub(super) fn decode_rights(raw: &str) -> MyRights {
    serde_json::from_str(raw).ok().flatten()
}

/// 执行一条选出 `account_id, id, raw_json` 三列的查询。
pub(super) fn raw_objects(
    db: &Connection,
    sql: &str,
    args: impl Params,
) -> StoreResult<Vec<RawObject>> {
    let mut stmt = db.prepare(sql).map_err(StoreError::query)?;
    let rows = stmt
        .query_map(args, |row| {
            Ok(RawObject {
                account_id: row.get(0)?,
                id: row.get(1)?,
                raw: row.get(2)?,
            })
        })
        .map_err(StoreError::query)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::query)
}

/// 按 id 删除某张 PIM 表里的行。
pub fn delete_objects(
    tx: &Transaction<'_>,
    table: PimTable,
    account_id: &str,
    ids: &[String],
) -> StoreResult<()> {
    let sql = format!(
        "DELETE FROM {} WHERE account_id = ? AND id = ?",
        table.as_str()
    );
    let mut stmt = tx.prepare(&sql).map_err(StoreError::query)?;
    for id in ids {
        stmt.execute(params![account_id, id])
            .map_err(StoreError::query)?;
    }
    Ok(())
}

/// 清空某账号在某张 PIM 表里的全部行, 用于重新引导。
pub fn clear_objects(tx: &Transaction<'_>, table: PimTable, account_id: &str) -> StoreResult<()> {
    let sql = format!("DELETE FROM {} WHERE account_id = ?", table.as_str());
    tx.execute(&sql, params![account_id])
        .map_err(StoreError::query)?;
    Ok(())
}

impl Store {
    /// 某账号在某张 PIM 表里是否一行都没有。
    pub fn objects_empty(&self, table: PimTable, account_id: &str) -> StoreResult<bool> {
        let sql = format!(
            "SELECT 1 FROM {} WHERE account_id = ? LIMIT 1",
            table.as_str()
        );
        self.read(|db| {
            let found: Option<i64> = db
                .query_row(&sql, params![account_id], |row| row.get(0))
                .optional()
                .map_err(StoreError::query)?;
            Ok(found.is_none())
        })
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::{PimTable, clear_objects, delete_objects};
    use crate::store::{StoreError, testing};

    #[test]
    fn delete_clear_and_probe() {
        let (store, _dir) = testing::open();
        assert!(store.objects_empty(PimTable::Contacts, "a").unwrap());
        store
            .write(|tx| {
                for id in ["c1", "c2"] {
                    tx.execute(
                        "INSERT INTO contacts (account_id, id) VALUES ('a', ?1)",
                        params![id],
                    )
                    .map_err(StoreError::query)?;
                }
                Ok(())
            })
            .unwrap();
        assert!(!store.objects_empty(PimTable::Contacts, "a").unwrap());
        assert!(store.objects_empty(PimTable::Contacts, "b").unwrap());

        store
            .write(|tx| delete_objects(tx, PimTable::Contacts, "a", &["c1".to_owned()]))
            .unwrap();
        assert!(!store.objects_empty(PimTable::Contacts, "a").unwrap());
        store
            .write(|tx| clear_objects(tx, PimTable::Contacts, "a"))
            .unwrap();
        assert!(store.objects_empty(PimTable::Contacts, "a").unwrap());
    }
}
