//! 邮件模板。本地存 SQLite, 经个人网盘的同步文件跨设备同步 (见 `template_file`)。

use rusqlite::{Connection, Row, Transaction, params};
use serde::{Deserialize, Deserializer, Serialize};

use super::{Store, StoreError, StoreResult};

/// 一封可复用的邮件草稿。
///
/// `body` 里可以出现 `{{name}}` 形式的占位符, 套用时替换。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Template {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub category: String,
    #[serde(deserialize_with = "null_default")]
    pub subject: String,
    #[serde(deserialize_with = "null_default")]
    pub body: String,
    #[serde(deserialize_with = "null_default")]
    pub is_html: bool,
    #[serde(deserialize_with = "null_default")]
    pub default_to: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub default_cc: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub default_bcc: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub identity_id: String,
    #[serde(deserialize_with = "null_default")]
    pub is_favorite: bool,
    #[serde(deserialize_with = "null_default")]
    pub created_at: i64,
    #[serde(deserialize_with = "null_default")]
    pub updated_at: i64,
    #[serde(skip)]
    pub remote_rev: String,
}

/// JSON 里的 `null` 按零值处理, 与 Go 的 `encoding/json` 相同。
pub(super) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

pub(super) const TEMPLATE_COLUMNS: &str = "id, name, category, subject, body, is_html,
    default_to, default_cc, default_bcc, identity_id,
    is_favorite, created_at, updated_at, remote_rev";

/// 列 0..14 按 [`TEMPLATE_COLUMNS`] 的顺序。收件人列解不开时报 [`StoreError::Decode`]。
pub(super) fn scan_template(row: &Row<'_>) -> rusqlite::Result<Result<Template, StoreError>> {
    let to: String = row.get(6)?;
    let cc: String = row.get(7)?;
    let bcc: String = row.get(8)?;
    let mut t = Template {
        id: row.get(0)?,
        name: row.get(1)?,
        category: row.get(2)?,
        subject: row.get(3)?,
        body: row.get(4)?,
        is_html: row.get::<_, i64>(5)? != 0,
        identity_id: row.get(9)?,
        is_favorite: row.get::<_, i64>(10)? != 0,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        remote_rev: row.get(13)?,
        ..Template::default()
    };
    for (raw, dst) in [
        (to, &mut t.default_to),
        (cc, &mut t.default_cc),
        (bcc, &mut t.default_bcc),
    ] {
        match serde_json::from_str::<Option<Vec<String>>>(&raw) {
            Ok(list) => *dst = list.unwrap_or_default(),
            Err(err) => return Ok(Err(StoreError::Decode(err))),
        }
    }
    Ok(Ok(t))
}

fn query_templates(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> StoreResult<Vec<Template>> {
    let mut stmt = db.prepare(sql).map_err(StoreError::query)?;
    let rows = stmt
        .query_map(args, scan_template)
        .map_err(StoreError::query)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StoreError::query)??);
    }
    Ok(out)
}

/// 收件人列存 JSON 数组, 空列表写 `[]` 不写 `null`。
pub(super) fn encode_recipients(t: &Template) -> StoreResult<(String, String, String)> {
    let enc = |list: &Vec<String>| serde_json::to_string(list).map_err(StoreError::Encode);
    Ok((
        enc(&t.default_to)?,
        enc(&t.default_cc)?,
        enc(&t.default_bcc)?,
    ))
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// 新建或更新模板。
pub fn save_template(tx: &Transaction<'_>, t: &Template) -> StoreResult<()> {
    let now = now();
    let created_at = if t.created_at == 0 { now } else { t.created_at };
    let (to, cc, bcc) = encode_recipients(t)?;
    tx.execute(
        "INSERT INTO email_templates (
            id, name, category, subject, body, is_html,
            default_to, default_cc, default_bcc, identity_id,
            is_favorite, created_at, updated_at, deleted_at, remote_rev
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)
        ON CONFLICT (id) DO UPDATE SET
            name        = excluded.name,
            category    = excluded.category,
            subject     = excluded.subject,
            body        = excluded.body,
            is_html     = excluded.is_html,
            default_to  = excluded.default_to,
            default_cc  = excluded.default_cc,
            default_bcc = excluded.default_bcc,
            identity_id = excluded.identity_id,
            is_favorite = excluded.is_favorite,
            updated_at  = excluded.updated_at,
            -- 重新保存一个已删除的模板等于恢复它。
            deleted_at  = NULL",
        params![
            t.id,
            t.name,
            t.category,
            t.subject,
            t.body,
            i64::from(t.is_html),
            to,
            cc,
            bcc,
            t.identity_id,
            i64::from(t.is_favorite),
            created_at,
            now,
            t.remote_rev,
        ],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

/// 软删除模板, 留下墓碑供同步传播。
///
/// 不做物理删除: 同步时若只是让行消失, 另一台设备会把它当成 "本地缺失"
/// 而重新推回来, 用户会看到删掉的模板自己长回来。
pub fn delete_template(tx: &Transaction<'_>, id: &str) -> StoreResult<()> {
    let now = now();
    tx.execute(
        "UPDATE email_templates
         SET deleted_at = ?, updated_at = ?, body = '', subject = ''
         WHERE id = ?",
        params![now, now, id],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

/// 清掉早于 `before` 的墓碑。同步周期内的墓碑必须保留, 过了足够长时间再清理。
pub fn purge_deleted_templates(tx: &Transaction<'_>, before: jiff::Timestamp) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM email_templates WHERE deleted_at IS NOT NULL AND deleted_at < ?",
        params![before.as_second()],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

impl Store {
    /// 列出全部未删除的模板。
    pub fn templates(&self) -> StoreResult<Vec<Template>> {
        self.read(|db| {
            query_templates(
                db,
                &format!(
                    "SELECT {TEMPLATE_COLUMNS} FROM email_templates
                     WHERE deleted_at IS NULL
                     ORDER BY is_favorite DESC, category, name"
                ),
                [],
            )
        })
    }

    /// 读单个模板, 不存在或已删除时返回 [`StoreError::NotFound`]。
    pub fn template(&self, id: &str) -> StoreResult<Template> {
        let list = self.read(|db| {
            query_templates(
                db,
                &format!(
                    "SELECT {TEMPLATE_COLUMNS} FROM email_templates WHERE id = ? AND deleted_at IS NULL"
                ),
                params![id],
            )
        })?;
        list.into_iter().next().ok_or(StoreError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::{Template, delete_template, purge_deleted_templates, save_template};
    use crate::store::{Store, StoreError, StoreResult, testing};

    fn query_row<T: rusqlite::types::FromSql>(store: &Store, sql: &str) -> T {
        store
            .read(|db: &Connection| -> StoreResult<T> {
                db.query_row(sql, [], |r| r.get(0))
                    .map_err(StoreError::query)
            })
            .unwrap()
    }

    #[test]
    fn template_crud() {
        let (store, _dir) = testing::open();
        let tpl = Template {
            id: "t1".to_owned(),
            name: "报价回复".to_owned(),
            category: "销售".to_owned(),
            subject: "关于 {{company}} 的报价".to_owned(),
            body: "{{recipient_name}}你好".to_owned(),
            default_to: vec!["sales@example.net".to_owned()],
            is_favorite: true,
            ..Template::default()
        };
        store.write(|tx| save_template(tx, &tpl)).unwrap();

        let got = store.template("t1").unwrap();
        assert!(
            got.name == "报价回复" && got.default_to.len() == 1 && got.is_favorite,
            "回读不一致: {got:?}"
        );
        assert!(got.created_at != 0 && got.updated_at != 0, "时间戳未填充");
    }

    // 删除必须留墓碑: 物理删除会让模板在下次同步时从别的设备原样长回来。
    #[test]
    fn delete_template_leaves_tombstone() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                save_template(
                    tx,
                    &Template {
                        id: "t1".to_owned(),
                        name: "x".to_owned(),
                        body: "hello".to_owned(),
                        ..Template::default()
                    },
                )
            })
            .unwrap();
        store.write(|tx| delete_template(tx, "t1")).unwrap();

        let list = store.templates().unwrap();
        assert!(list.is_empty(), "已删除模板不该出现在列表里: {list:?}");
        assert!(matches!(store.template("t1"), Err(StoreError::NotFound)));

        let rows: i64 = query_row(&store, "SELECT COUNT(*) FROM email_templates WHERE id='t1'");
        let deleted: i64 = query_row(
            &store,
            "SELECT COUNT(deleted_at) FROM email_templates WHERE id='t1'",
        );
        assert!(
            rows == 1 && deleted == 1,
            "墓碑缺失: rows={rows} deleted={deleted}"
        );

        // 墓碑不该留着正文 —— 它可能含有敏感内容, 且同步时白白占带宽。
        let body: String = query_row(&store, "SELECT body FROM email_templates WHERE id='t1'");
        assert_eq!(body, "", "墓碑仍保留正文");
    }

    // 重新保存一个已删除的 id 等于恢复它。
    #[test]
    fn save_template_revives_tombstone() {
        let (store, _dir) = testing::open();
        let save = |name: &str| {
            store
                .write(|tx| {
                    save_template(
                        tx,
                        &Template {
                            id: "t1".to_owned(),
                            name: name.to_owned(),
                            ..Template::default()
                        },
                    )
                })
                .unwrap();
        };
        save("原始");
        store.write(|tx| delete_template(tx, "t1")).unwrap();
        save("恢复");

        let list = store.templates().unwrap();
        assert!(
            list.len() == 1 && list[0].name == "恢复",
            "恢复失败: {list:?}"
        );
    }

    #[test]
    fn purge_deleted_templates_removes_old_tombstones() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                save_template(
                    tx,
                    &Template {
                        id: "t1".to_owned(),
                        name: "x".to_owned(),
                        ..Template::default()
                    },
                )?;
                delete_template(tx, "t1")
            })
            .unwrap();
        let later = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
        store
            .write(|tx| purge_deleted_templates(tx, later))
            .unwrap();
        let n: i64 = query_row(&store, "SELECT COUNT(*) FROM email_templates");
        assert_eq!(n, 0, "墓碑未被清理, 剩余 {n}");
    }

    #[test]
    fn template_json_matches_go_tags() {
        let json = serde_json::to_value(Template {
            id: "t".to_owned(),
            remote_rev: "r".to_owned(),
            ..Template::default()
        })
        .unwrap();
        for key in [
            "isHtml",
            "defaultTo",
            "defaultCc",
            "defaultBcc",
            "identityId",
            "isFavorite",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
        assert!(json.get("remoteRev").is_none());

        let parsed: Template =
            serde_json::from_str(r#"{"id":"x","defaultTo":null,"name":null}"#).unwrap();
        assert!(parsed.default_to.is_empty() && parsed.name.is_empty());
    }
}
