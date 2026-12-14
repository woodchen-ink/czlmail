//! schema 迁移。SQL 逐字取自 Go 版 (`internal/store/schema.go` 与 `pim_schema.go`),
//! 用 `user_version` 记录已应用的条数。新增迁移只允许加表加列: 装回旧版的用户要能照常打开。

use rusqlite::Connection;

use super::{StoreError, StoreResult};

const MIGRATIONS: [&str; 15] = [
    include_str!("../../migrations/001.sql"),
    include_str!("../../migrations/002.sql"),
    include_str!("../../migrations/003.sql"),
    include_str!("../../migrations/004.sql"),
    include_str!("../../migrations/005.sql"),
    include_str!("../../migrations/006.sql"),
    include_str!("../../migrations/007.sql"),
    include_str!("../../migrations/008.sql"),
    include_str!("../../migrations/009.sql"),
    include_str!("../../migrations/010.sql"),
    include_str!("../../migrations/011.sql"),
    include_str!("../../migrations/012.sql"),
    include_str!("../../migrations/013.sql"),
    include_str!("../../migrations/014.sql"),
    include_str!("../../migrations/015.sql"),
];

pub(super) const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

pub(super) fn run(db: &mut Connection) -> StoreResult<()> {
    let current: i64 = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(StoreError::migrate)?;
    // 库比程序新 (用户装回了旧版本) 时照常打开: 旧程序忽略新列即可正常读写,
    // 拒绝打开会让用户连登录状态都看不到。
    for (index, sql) in MIGRATIONS
        .iter()
        .enumerate()
        .skip(usize::try_from(current).unwrap_or(0))
    {
        // 每条迁移连同版本号的推进在同一个事务里提交, 中断不会留下半截 schema。
        let tx = db.transaction().map_err(StoreError::migrate)?;
        tx.execute_batch(sql).map_err(StoreError::migrate)?;
        tx.pragma_update(None, "user_version", index as i64 + 1)
            .map_err(StoreError::migrate)?;
        tx.commit().map_err(StoreError::migrate)?;
    }
    Ok(())
}
