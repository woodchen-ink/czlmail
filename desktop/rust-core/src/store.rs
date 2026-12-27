//! 本地缓存层: 邮件、日历、通讯录、文件的元数据全部落 SQLite, 由同步器按 JMAP 的
//! state token 增量维护。库文件与 Go 版共用同一份 (`cache.db`, schema 15), 升级后直接沿用。
//!
//! 两组连接。SQLite 的写入是全库串行的, 写与事务走唯一的写连接排队, 不让并发写撞上
//! `SQLITE_BUSY`。事务外的查询走只读连接: WAL 下读不等写, 同步落一大批邮件时列表、
//! 正文照样立刻查得到。新写的查询照此区分: 事务外用 [`Store::read`], 其余用 [`Store::write`]。
//!
//! 接口是同步的 (rusqlite)。异步代码里调用要放进 `tokio::task::spawn_blocking`。

mod error;
mod migrate;

// 日历、通讯录、网盘、设置、模板、译文、信任名单、头像缓存。
mod avatar_cache;
mod calendar;
mod contact;
mod filenode;
mod pim_objects;
mod settings;
mod template;
mod template_file;
mod template_sync;
mod translation;
mod trust;
mod trust_book;
// 邮件相关 (Go internal/store 的邮件部分)
mod account;
mod backfill;
mod correspondence;
mod coverage;
mod email;
mod identity;
mod locate;
mod mailbox;
mod mailbox_kind;
mod placeholder;
mod placement;
mod query;
mod search;
mod sql_util;
mod state;
#[cfg(test)]
mod test_util;
mod unified;

use std::{
    path::Path,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

pub use error::{StoreError, StoreResult};

pub use account::{AccountRow, CachedAccount, Capabilities, upsert_accounts};
pub use avatar_cache::CachedAvatar;
pub use backfill::{HtmlToText, SETTING_BODY_TEXT_BACKFILLED};
pub use calendar::{Calendar, EventRow, replace_calendars, upsert_events};
pub use contact::{
    AddressBook, ContactEmailRow, ContactRow, ContactSummary, Recipient, replace_address_books,
    upsert_contacts,
};
pub use correspondence::Direction;
pub use email::{
    Address, Attachment, Email, delete_emails, set_email_body, set_email_content,
    set_email_unsubscribe, upsert_emails,
};
pub use filenode::{FileNode, upsert_file_nodes};
pub use identity::SETTING_CACHE_OWNER;
pub use locate::EmailLocation;
pub use mailbox::{Mailbox, delete_mailboxes, upsert_mailboxes};
pub use mailbox_kind::{
    KIND_ARCHIVE, KIND_CUSTOM, KIND_DRAFTS, KIND_INBOX, KIND_JUNK, KIND_SCHEDULED, KIND_SENT,
    KIND_TRASH, infer_mailbox_kind,
};
pub use pim_objects::{MyRights, PimTable, RawObject, clear_objects, delete_objects};
pub use placeholder::{
    BUILTIN_PLACEHOLDERS, PLACEHOLDER_DATE, PLACEHOLDER_DAY_OF_WEEK, PLACEHOLDER_RECIPIENT,
    PLACEHOLDER_SENDER_NAME, PlaceholderContext, apply_placeholders, extract_placeholders,
};
pub use placement::EmailPlacement;
pub use query::{CodeExtractor, EmailDetail, EmailSummary, Unsubscribe};
pub use search::SearchText;
pub use settings::{
    SETTING_FILE_FAVORITES, SETTING_HIDDEN_RECIPIENTS, SETTING_MCP_ALLOW_LOCAL_FILES,
    SETTING_MCP_ALLOW_MODIFY, SETTING_MCP_ALLOW_SEND, SETTING_MCP_ENABLED, SETTING_MCP_TOKEN,
    SETTING_UPDATE_CHECKED_AT, TimedSetting, put_timed_setting, set_bool_setting,
};
pub use state::{DataType, reset_state, set_state};
pub use template::{Template, delete_template, purge_deleted_templates, save_template};
pub use template_file::{
    TEMPLATE_FILE_NAME, TEMPLATE_FILE_TYPE, TOMBSTONE_TTL, TemplateEntry, TemplateFile,
    TemplateMerge, Translations, UNTITLED_TEMPLATE, encode_template_file, merge_templates,
    parse_template_file,
};
pub use template_sync::{SyncedTemplate, put_synced_template};
pub use trust::{
    SETTING_SENDER_AVATARS, SETTING_TRUST_ADDRESS_BOOK, normalize_address, trust_sender,
    untrust_sender,
};
pub use trust_book::{TRUSTED_SENDERS_BOOK, TrustedBookEntry};
pub use unified::{EmailFilter, FilteredCount, MailboxRef};

/// 只读连接数。界面一次并发的查询不多 (列表、正文、一屏头像), 每条连接各占一份页缓存。
const READ_CONNECTIONS: usize = 4;
const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

pub struct Store {
    writer: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    next_reader: AtomicUsize,
}

impl Store {
    /// 打开或创建数据库并把 schema 升到当前版本。
    pub fn open(path: &Path) -> StoreResult<Self> {
        let mut writer = Connection::open(path).map_err(StoreError::open)?;
        // - WAL: 读写不互相阻塞
        // - synchronous=NORMAL: WAL 下的推荐档位, 崩溃最多丢最后一个事务, 缓存可从服务端重新拉取
        // - foreign_keys: SQLite 默认关闭外键约束
        writer
            .busy_timeout(BUSY_TIMEOUT)
            .map_err(StoreError::open)?;
        writer
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(StoreError::open)?;
        writer
            .pragma_update(None, "synchronous", "NORMAL")
            .map_err(StoreError::open)?;
        writer
            .pragma_update(None, "foreign_keys", true)
            .map_err(StoreError::open)?;
        set_mmap(&writer)?;
        migrate::run(&mut writer)?;

        // 迁移完成后再开读连接, 读连接上看到的总是最新 schema。
        let mut readers = Vec::with_capacity(READ_CONNECTIONS);
        for _ in 0..READ_CONNECTIONS {
            let reader = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(StoreError::open)?;
            reader
                .busy_timeout(BUSY_TIMEOUT)
                .map_err(StoreError::open)?;
            reader
                .pragma_update(None, "query_only", true)
                .map_err(StoreError::open)?;
            set_mmap(&reader)?;
            readers.push(Mutex::new(reader));
        }
        Ok(Self {
            writer: Mutex::new(writer),
            readers,
            next_reader: AtomicUsize::new(0),
        })
    }

    /// 事务外的查询, 走只读连接, 不等正在进行的写事务。
    pub fn read<T>(&self, query: impl FnOnce(&Connection) -> StoreResult<T>) -> StoreResult<T> {
        query(&self.reader())
    }

    /// 在一个写事务里执行, `work` 返回错误时回滚。state token 与数据必须在同一次调用里提交。
    pub fn write<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let mut writer = lock(&self.writer);
        let tx = writer
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(StoreError::transaction)?;
        let value = work(&tx)?;
        tx.commit().map_err(StoreError::transaction)?;
        Ok(value)
    }

    /// 先找一条空闲的只读连接, 都在忙时轮流排队。
    fn reader(&self) -> MutexGuard<'_, Connection> {
        let start = self.next_reader.fetch_add(1, Ordering::Relaxed);
        let count = self.readers.len();
        for offset in 0..count {
            if let Ok(guard) = self.readers[(start + offset) % count].try_lock() {
                return guard;
            }
        }
        lock(&self.readers[start % count])
    }
}

/// 桌面上读库走内存映射 (只读映射, 写入仍走普通文件写, 持久性不变)。
///
/// 邮件表的行里带着正文, 整表扫描 (统一视图排序、按时间找置顶) 要过上万个页; 默认 2MB 的页缓存装不下,
/// 每次都从系统文件缓存逐页拷贝。映射后直接读系统缓存里的页, 实测整表按时间排序从约 48ms 降到约 4ms。
/// 映射的页属于系统文件缓存, 不算进程私有内存。移动端没有实测过, 保持默认。
const MMAP_SIZE: i64 = 256 * 1024 * 1024;

fn set_mmap(db: &Connection) -> StoreResult<()> {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        return Ok(());
    }
    // PRAGMA mmap_size 会返回一行生效值, pragma_update 不收结果行。
    db.query_row(&format!("PRAGMA mmap_size = {MMAP_SIZE}"), [], |_| Ok(()))
        .map_err(StoreError::open)
}

/// 持锁线程 panic 后连接本身仍然可用 (未提交的事务已随 `Transaction` 析构回滚),
/// 所以中毒的锁照常取用, 不让一次 panic 把整个缓存层变成不可用。
fn lock(connection: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    connection
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::Store;

    /// 临时目录里的空库; 目录随返回值一起删除。
    pub(crate) fn open() -> (Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("cache.db")).unwrap();
        (store, dir)
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::{StoreError, testing};

    #[test]
    fn migrates_to_the_current_schema() {
        let (store, _dir) = testing::open();
        let version: i64 = store
            .read(|db| {
                db.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(version, super::migrate::SCHEMA_VERSION);
    }

    /// 桌面上读写连接都开了内存映射 (只是读的方式, 不影响 WAL 与 synchronous)。
    #[test]
    fn connections_use_mmap_on_desktop() {
        let (store, _dir) = testing::open();
        let expected = if cfg!(any(target_os = "ios", target_os = "android")) {
            0
        } else {
            super::MMAP_SIZE
        };
        for _ in 0..super::READ_CONNECTIONS {
            let size: i64 = store
                .read(|db| {
                    db.query_row("PRAGMA mmap_size", [], |r| r.get(0))
                        .map_err(StoreError::query)
                })
                .unwrap();
            assert_eq!(size, expected);
        }
        let (size, sync): (i64, i64) = store
            .write(|tx| {
                let size = tx
                    .query_row("PRAGMA mmap_size", [], |r| r.get(0))
                    .map_err(StoreError::query)?;
                let sync = tx
                    .query_row("PRAGMA synchronous", [], |r| r.get(0))
                    .map_err(StoreError::query)?;
                Ok((size, sync))
            })
            .unwrap();
        assert_eq!(size, expected);
        assert_eq!(sync, 1, "synchronous stays NORMAL");
    }

    #[test]
    fn readers_see_committed_writes_and_refuse_to_write() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                tx.execute(
                    "INSERT INTO accounts (id, name, updated_at) VALUES (?1, ?2, 0)",
                    params!["a", "One"],
                )
                .map_err(StoreError::query)
            })
            .unwrap();
        let name: String = store
            .read(|db| {
                db.query_row("SELECT name FROM accounts WHERE id='a'", [], |r| r.get(0))
                    .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(name, "One");
        let refused = store.read(|db| {
            db.execute("DELETE FROM accounts", [])
                .map_err(StoreError::query)
        });
        assert_eq!(refused.unwrap_err().code(), 1003);
    }

    #[test]
    fn failed_write_rolls_back() {
        let (store, _dir) = testing::open();
        let outcome: Result<(), _> = store.write(|tx| {
            tx.execute(
                "INSERT INTO accounts (id, name, updated_at) VALUES ('a', 'One', 0)",
                [],
            )
            .map_err(StoreError::query)?;
            Err(StoreError::NotFound)
        });
        assert!(outcome.is_err());
        let count: i64 = store
            .read(|db| {
                db.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))
                    .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
}
