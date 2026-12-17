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
    accent_insensitive_fts(db)
}

/// 地址列 (JSON `[{name,email}]`) 里的姓名与地址, 作为纯文本进索引。
/// 不索引 JSON 本身: 键名会让「mail」「name」命中每一封邮件。
fn address_text(col: &str) -> String {
    format!(
        "CASE WHEN json_valid({col}) THEN CASE WHEN json_type({col}) = 'array' THEN
            (SELECT COALESCE(group_concat(COALESCE(json_extract(value, '$.name'), '') || ' ' ||
                    COALESCE(json_extract(value, '$.email'), ''), ' '), '')
             FROM json_each({col}) WHERE type = 'object')
         ELSE {col} END ELSE COALESCE({col}, '') END"
    )
}

/// 全文索引不分变音符号, 并带上收发件人: 搜「novak」要找到「Nováková」。
///
/// 不占迁移编号, 每次打开时按表与触发器的定义判断; 旧版程序照常使用这张表:
/// 触发器与列名都在库里, `{preview body_text}` 之类的列过滤不变。
///
/// 地址三列进索引的是 [`address_text`] 的结果, 与 `emails` 里的原值不同, 所以
/// `INSERT INTO emails_fts(emails_fts) VALUES('rebuild')` 只能在 `emails` 为空时用
/// (它按原值重建); 更新只在被索引的列变了时重写, 改旗标不动索引。
fn accent_fts_sql() -> String {
    let values = |row: &str| {
        format!(
            "{row}.subject, {row}.preview, COALESCE({row}.body_text, ''), {}, {}, {}",
            address_text(&format!("{row}.from_json")),
            address_text(&format!("{row}.to_json")),
            address_text(&format!("{row}.cc_json")),
        )
    };
    let (new, old) = (values("new"), values("old"));
    format!(
        "
DROP TRIGGER IF EXISTS emails_fts_insert;
DROP TRIGGER IF EXISTS emails_fts_delete;
DROP TRIGGER IF EXISTS emails_fts_update;
DROP TABLE IF EXISTS emails_fts;
CREATE VIRTUAL TABLE emails_fts USING fts5(
    subject,
    preview,
    body_text,
    from_json,
    to_json,
    cc_json,
    content='emails',
    content_rowid='rowid',
    tokenize='trigram remove_diacritics 1'
);
CREATE TRIGGER emails_fts_insert AFTER INSERT ON emails BEGIN
    INSERT INTO emails_fts(rowid, subject, preview, body_text, from_json, to_json, cc_json)
    VALUES (new.rowid, {new});
END;
CREATE TRIGGER emails_fts_delete AFTER DELETE ON emails BEGIN
    INSERT INTO emails_fts(emails_fts, rowid, subject, preview, body_text, from_json, to_json, cc_json)
    VALUES ('delete', old.rowid, {old});
END;
CREATE TRIGGER emails_fts_update AFTER UPDATE ON emails
WHEN old.subject IS NOT new.subject OR old.preview IS NOT new.preview
  OR old.body_text IS NOT new.body_text OR old.from_json IS NOT new.from_json
  OR old.to_json IS NOT new.to_json OR old.cc_json IS NOT new.cc_json
  OR old.rowid IS NOT new.rowid
BEGIN
    INSERT INTO emails_fts(emails_fts, rowid, subject, preview, body_text, from_json, to_json, cc_json)
    VALUES ('delete', old.rowid, {old});
    INSERT INTO emails_fts(rowid, subject, preview, body_text, from_json, to_json, cc_json)
    VALUES (new.rowid, {new});
END;
INSERT INTO emails_fts(rowid, subject, preview, body_text, from_json, to_json, cc_json)
SELECT emails.rowid, {} FROM emails;
",
        values("emails")
    )
}

fn accent_insensitive_fts(db: &mut Connection) -> StoreResult<()> {
    let definition = |name: &str| -> StoreResult<String> {
        db.query_row(
            "SELECT COALESCE((SELECT sql FROM sqlite_master WHERE name = ?1), '')",
            [name],
            |row| row.get(0),
        )
        .map_err(StoreError::migrate)
    };
    if definition("emails_fts")?.contains("remove_diacritics")
        && definition("emails_fts_update")?.contains("json_each")
    {
        return Ok(());
    }
    let tx = db.transaction().map_err(StoreError::migrate)?;
    tx.execute_batch(&accent_fts_sql())
        .map_err(StoreError::migrate)?;
    tx.commit().map_err(StoreError::migrate)
}
