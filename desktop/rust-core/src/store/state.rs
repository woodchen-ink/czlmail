//! 增量同步的 state token。

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};

use super::{Store, StoreError, StoreResult};

/// JMAP 的对象类型名, 同时用作 sync_state 的分区键。
/// 取值必须与服务端 StateChange 推送里的 key 完全一致, 否则增量同步对不上。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataType {
    Mailbox,
    Email,
    Thread,
    Calendar,
    CalendarEvent,
    AddressBook,
    ContactCard,
    FileNode,
}

impl DataType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mailbox => "Mailbox",
            Self::Email => "Email",
            Self::Thread => "Thread",
            Self::Calendar => "Calendar",
            Self::CalendarEvent => "CalendarEvent",
            Self::AddressBook => "AddressBook",
            Self::ContactCard => "ContactCard",
            Self::FileNode => "FileNode",
        }
    }
}

impl Store {
    /// 返回本地已同步到的 state token。首次同步时不存在记录, 返回空串而不是报错 ——
    /// 调用方据此区分"需要全量引导"与"可以走 /changes 增量"。
    pub fn state(&self, account_id: &str, data_type: DataType) -> StoreResult<String> {
        self.read(|db| {
            let state: Option<String> = db
                .query_row(
                    "SELECT state FROM sync_state WHERE account_id = ?1 AND data_type = ?2",
                    params![account_id, data_type.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(state.unwrap_or_default())
        })
    }
}

/// 记录新的 state token。
///
/// 必须与写入数据的操作处于同一事务, 否则一旦在"数据已写、token 未写"之间崩溃,
/// 下次启动会重复拉同一批变更; 反过来在"token 已写、数据未写"之间崩溃则会永久丢失
/// 那批变更, 且无法察觉。故只接受事务, 不提供脱离事务的版本。
pub fn set_state(
    tx: &Transaction<'_>,
    account_id: &str,
    data_type: DataType,
    state: &str,
) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO sync_state (account_id, data_type, state, synced_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, data_type)
         DO UPDATE SET state = excluded.state, synced_at = excluded.synced_at",
        params![
            account_id,
            data_type.as_str(),
            state,
            Timestamp::now().as_second()
        ],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

/// 删除某账号某类型的 state token, 使下次同步退回全量引导。
/// 服务端返回 cannotCalculateChanges 时由同步器调用。
pub fn reset_state(tx: &Transaction<'_>, account_id: &str, data_type: DataType) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM sync_state WHERE account_id = ?1 AND data_type = ?2",
        params![account_id, data_type.as_str()],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DataType, set_state};
    use crate::store::{
        Store, StoreError,
        test_util::{get_setting, put_setting},
        testing,
    };

    /// 迁移必须可重复执行: 第二次打开同一文件不得重跑 DDL。
    #[test]
    fn migrate_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        drop(Store::open(&path).unwrap());
        let s = Store::open(&path).unwrap();
        let version: i64 = s
            .read(|db| {
                db.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(version, crate::store::migrate::SCHEMA_VERSION);
    }

    /// 旧库的全文索引 (只有主题、摘要、正文, 区分变音符号) 打开时换成新的并补齐数据。
    #[test]
    fn old_fts_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let s = Store::open(&path).unwrap();
        s.write(|tx| {
            tx.execute_batch(
                "DROP TABLE emails_fts;
                 CREATE VIRTUAL TABLE emails_fts USING fts5(subject, preview, body_text,
                     content='emails', content_rowid='rowid', tokenize='trigram');",
            )
            .map_err(StoreError::query)
        })
        .unwrap();
        drop(s);
        let s = Store::open(&path).unwrap();
        let sql: String = s
            .read(|db| {
                db.query_row(
                    "SELECT sql FROM sqlite_master WHERE name = 'emails_fts'",
                    [],
                    |r| r.get(0),
                )
                .map_err(StoreError::query)
            })
            .unwrap();
        assert!(sql.contains("remove_diacritics"), "{sql}");
    }

    /// 同步在写连接上开着事务时, 界面的查询走只读连接, 不能排在事务后面。
    #[test]
    fn reads_do_not_wait_for_write_transaction() {
        let (s, _dir) = testing::open();
        put_setting(&s, "k", "before");
        s.write(|tx| {
            tx.execute(
                "UPDATE app_settings SET value = 'during' WHERE key = 'k'",
                [],
            )
            .map_err(StoreError::query)?;
            // 读到的是事务开始前已提交的值。
            assert_eq!(get_setting(&s, "k").as_deref(), Some("before"));
            Ok(())
        })
        .unwrap();
        assert_eq!(get_setting(&s, "k").as_deref(), Some("during"));
    }

    /// 首次同步时不存在 state 记录, 必须返回空串而非报错, 调用方据此决定走全量引导。
    #[test]
    fn state_empty_before_first_sync() {
        let (s, _dir) = testing::open();
        assert_eq!(s.state("c", DataType::Email).unwrap(), "");
        s.write(|tx| set_state(tx, "c", DataType::Email, "s1"))
            .unwrap();
        assert_eq!(s.state("c", DataType::Email).unwrap(), "s1");
    }
}
