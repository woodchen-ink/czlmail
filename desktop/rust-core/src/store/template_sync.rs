//! 参与跨设备同步的模板 (含墓碑) 的读写。

use rusqlite::{Transaction, params};

use super::{
    Store, StoreError, StoreResult,
    template::{TEMPLATE_COLUMNS, Template, encode_recipients, scan_template},
};

/// 参与跨设备同步的模板, 含墓碑。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncedTemplate {
    pub template: Template,
    /// 非零表示已删除 (Unix 秒)。
    pub deleted_at: i64,
}

impl Store {
    /// 全部模板, 包括墓碑。
    pub fn templates_for_sync(&self) -> StoreResult<Vec<SyncedTemplate>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(&format!(
                    "SELECT {TEMPLATE_COLUMNS}, COALESCE(deleted_at, 0) FROM email_templates"
                ))
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map([], |row| {
                    let deleted_at: i64 = row.get(14)?;
                    Ok(scan_template(row)?.map(|template| SyncedTemplate {
                        template,
                        deleted_at,
                    }))
                })
                .map_err(StoreError::query)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(StoreError::query)??);
            }
            Ok(out)
        })
    }
}

/// 写入从远端合并来的模板, 保留其原有的时间戳与删除状态。
/// 与 `save_template` 不同: 后者代表本地编辑, 会把 `updated_at` 改成当前时间。
pub fn put_synced_template(tx: &Transaction<'_>, st: &SyncedTemplate) -> StoreResult<()> {
    let t = &st.template;
    let (to, cc, bcc) = encode_recipients(t)?;
    let deleted = (st.deleted_at > 0).then_some(st.deleted_at);
    tx.execute(
        "INSERT INTO email_templates (
            id, name, category, subject, body, is_html,
            default_to, default_cc, default_bcc, identity_id,
            is_favorite, created_at, updated_at, deleted_at, remote_rev
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        ON CONFLICT (id) DO UPDATE SET
            name = excluded.name, category = excluded.category, subject = excluded.subject,
            body = excluded.body, is_html = excluded.is_html, default_to = excluded.default_to,
            default_cc = excluded.default_cc, default_bcc = excluded.default_bcc,
            identity_id = excluded.identity_id, is_favorite = excluded.is_favorite,
            created_at = excluded.created_at, updated_at = excluded.updated_at,
            deleted_at = excluded.deleted_at, remote_rev = excluded.remote_rev",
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
            t.created_at,
            t.updated_at,
            deleted,
            t.remote_rev,
        ],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{SyncedTemplate, put_synced_template};
    use crate::store::{Template, testing};

    #[test]
    fn synced_templates_round_trip_with_tombstones() {
        let (store, _dir) = testing::open();
        let live = SyncedTemplate {
            template: Template {
                id: "a".to_owned(),
                name: "A".to_owned(),
                updated_at: 100,
                created_at: 50,
                remote_rev: "rev".to_owned(),
                ..Template::default()
            },
            deleted_at: 0,
        };
        let gone = SyncedTemplate {
            template: Template {
                id: "b".to_owned(),
                name: "B".to_owned(),
                updated_at: 200,
                ..Template::default()
            },
            deleted_at: 200,
        };
        store
            .write(|tx| {
                put_synced_template(tx, &live)?;
                put_synced_template(tx, &gone)
            })
            .unwrap();

        let mut all = store.templates_for_sync().unwrap();
        all.sort_by(|x, y| x.template.id.cmp(&y.template.id));
        assert_eq!(all, [live, gone]);
        assert_eq!(store.templates().unwrap().len(), 1);
    }
}
