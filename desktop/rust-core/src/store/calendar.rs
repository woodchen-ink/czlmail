//! 日历容器与日历事件。事件按服务器原文落库, 其余列只服务于查询。

use rusqlite::{OptionalExtension, Transaction, params, params_from_iter, types::Value};
use serde::Serialize;

use crate::gostrings::to_lower;

use super::{
    Store, StoreError, StoreResult,
    pim_objects::{MyRights, RawObject, decode_rights, encode_rights, raw_objects},
    sql_util::escape_like,
};

/// 日历容器。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Calendar {
    pub account_id: String,
    pub id: String,
    pub name: String,
    pub description: String,
    pub color: String,
    pub sort_order: i64,
    pub is_visible: bool,
    pub is_subscribed: bool,
    pub is_default: bool,
    pub my_rights: MyRights,
    /// 原始 JSON, 供提醒计算, 不给界面。
    #[serde(skip)]
    pub default_alerts_with_time: String,
    #[serde(skip)]
    pub default_alerts_without_time: String,
}

/// 日历事件落库的形态。展示字段从 `raw` 还原, 其余列只服务于查询。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventRow {
    pub id: String,
    pub calendar_ids: Vec<String>,
    pub uid: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub start_at: i64,
    /// `None` 表示无限重复。
    pub end_at: Option<i64>,
    pub all_day: bool,
    pub time_zone: String,
    pub recurring: bool,
    pub status: String,
    pub raw: String,
    pub updated_at: i64,
}

/// 用全量列表替换某账号的日历。日历数量很少, 每次都全量取。
pub fn replace_calendars(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[Calendar],
) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM calendars WHERE account_id = ?",
        params![account_id],
    )
    .map_err(StoreError::query)?;
    let mut stmt = tx
        .prepare(
            "INSERT INTO calendars (account_id, id, name, description, color, sort_order,
                                    is_visible, is_subscribed, is_default, my_rights,
                                    default_alerts_with_time, default_alerts_without_time)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .map_err(StoreError::query)?;
    for c in list {
        stmt.execute(params![
            account_id,
            c.id,
            c.name,
            c.description,
            c.color,
            c.sort_order,
            i64::from(c.is_visible),
            i64::from(c.is_subscribed),
            i64::from(c.is_default),
            encode_rights(&c.my_rights)?,
            c.default_alerts_with_time,
            c.default_alerts_without_time,
        ])
        .map_err(StoreError::query)?;
    }
    Ok(())
}

/// 写入事件。
pub fn upsert_events(
    tx: &Transaction<'_>,
    account_id: &str,
    events: &[EventRow],
) -> StoreResult<()> {
    if events.is_empty() {
        return Ok(());
    }
    let mut stmt = tx
        .prepare(
            "INSERT INTO calendar_events (account_id, id, calendar_ids, uid, title, description, location,
                                          start_at, end_at, is_all_day, time_zone, is_recurring, status,
                                          raw_json, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (account_id, id) DO UPDATE SET
                calendar_ids = excluded.calendar_ids, uid = excluded.uid, title = excluded.title,
                description = excluded.description, location = excluded.location,
                start_at = excluded.start_at, end_at = excluded.end_at, is_all_day = excluded.is_all_day,
                time_zone = excluded.time_zone, is_recurring = excluded.is_recurring, status = excluded.status,
                raw_json = excluded.raw_json, updated_at = excluded.updated_at",
        )
        .map_err(StoreError::query)?;
    for e in events {
        let ids = serde_json::to_string(&e.calendar_ids).map_err(StoreError::Encode)?;
        stmt.execute(params![
            account_id,
            e.id,
            ids,
            e.uid,
            e.title,
            e.description,
            e.location,
            e.start_at,
            e.end_at,
            i64::from(e.all_day),
            e.time_zone,
            i64::from(e.recurring),
            e.status,
            e.raw,
            e.updated_at,
        ])
        .map_err(StoreError::query)?;
    }
    Ok(())
}

impl Store {
    /// 列出全部账号的日历, 个人账号在前。
    pub fn calendars(&self) -> StoreResult<Vec<Calendar>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT c.account_id, c.id, c.name, c.description, c.color, c.sort_order,
                            c.is_visible, c.is_subscribed, c.is_default, c.my_rights,
                            c.default_alerts_with_time, c.default_alerts_without_time
                     FROM calendars c
                     LEFT JOIN accounts a ON a.id = c.account_id
                     ORDER BY COALESCE(a.is_personal, 0) DESC, c.account_id, c.is_default DESC, c.sort_order, c.name",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(Calendar {
                        account_id: row.get(0)?,
                        id: row.get(1)?,
                        name: row.get(2)?,
                        description: row.get(3)?,
                        color: row.get(4)?,
                        sort_order: row.get(5)?,
                        is_visible: row.get::<_, i64>(6)? != 0,
                        is_subscribed: row.get::<_, i64>(7)? != 0,
                        is_default: row.get::<_, i64>(8)? != 0,
                        my_rights: decode_rights(&row.get::<_, String>(9)?),
                        default_alerts_with_time: row.get(10)?,
                        default_alerts_without_time: row.get(11)?,
                    })
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }

    /// 取可能与 `[from, to)` 有交集的事件原文, 由调用方展开重复并精确过滤。
    /// `account_ids` 为空时取全部账号。
    pub fn events_in_range(
        &self,
        account_ids: &[String],
        from: i64,
        to: i64,
    ) -> StoreResult<Vec<RawObject>> {
        let mut sql = String::from(
            "SELECT account_id, id, raw_json FROM calendar_events
             WHERE start_at < ? AND (end_at IS NULL OR end_at >= ? OR is_recurring = 1)",
        );
        let mut args = vec![Value::Integer(to), Value::Integer(from)];
        if !account_ids.is_empty() {
            sql.push_str(" AND account_id IN (?");
            sql.push_str(&",?".repeat(account_ids.len() - 1));
            sql.push(')');
            args.extend(account_ids.iter().map(|id| Value::Text(id.clone())));
        }
        self.read(|db| raw_objects(db, &sql, params_from_iter(args)))
    }

    /// 全部事件与任务的原文。
    pub fn all_event_objects(&self) -> StoreResult<Vec<RawObject>> {
        self.read(|db| {
            raw_objects(
                db,
                "SELECT account_id, id, raw_json FROM calendar_events",
                [],
            )
        })
    }

    /// 读带截止时间的日历对象原文 (任务到期提醒用)。按原文粗筛, 调用方仍要解析后判断是不是任务:
    /// 每 30 秒一次的提醒检查不能把全部日程都解析一遍。
    pub fn due_objects(&self) -> StoreResult<Vec<RawObject>> {
        self.read(|db| {
            raw_objects(
                db,
                r#"SELECT account_id, id, raw_json FROM calendar_events WHERE raw_json LIKE '%"due"%'"#,
                [],
            )
        })
    }

    /// 按标题、地点、描述检索事件原文。
    pub fn search_events(&self, query: &str, limit: i64) -> StoreResult<Vec<RawObject>> {
        let like = format!("%{}%", escape_like(&to_lower(query)));
        self.read(|db| {
            raw_objects(
                db,
                r"SELECT account_id, id, raw_json FROM calendar_events
                  WHERE LOWER(title) LIKE ?1 ESCAPE '\' OR LOWER(location) LIKE ?1 ESCAPE '\' OR LOWER(description) LIKE ?1 ESCAPE '\'
                  ORDER BY start_at DESC LIMIT ?2",
                params![like, limit],
            )
        })
    }

    /// 读单个事件原文, 没有时返回 [`StoreError::NotFound`]。
    pub fn event(&self, account_id: &str, id: &str) -> StoreResult<String> {
        self.read(|db| {
            db.query_row(
                "SELECT raw_json FROM calendar_events WHERE account_id = ? AND id = ?",
                params![account_id, id],
                |row| row.get(0),
            )
            .map_err(StoreError::query)
        })
    }

    /// 按 iCalendar UID 找本地事件, 找不到返回空串。
    pub fn event_id_by_uid(&self, account_id: &str, uid: &str) -> StoreResult<String> {
        self.read(|db| {
            let id: Option<String> = db
                .query_row(
                    "SELECT id FROM calendar_events WHERE account_id = ? AND uid = ? LIMIT 1",
                    params![account_id, uid],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(id.unwrap_or_default())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rusqlite::params;

    use super::{Calendar, EventRow, replace_calendars, upsert_events};
    use crate::store::{StoreError, testing};

    fn event(id: &str, start: i64, end: Option<i64>, recurring: bool) -> EventRow {
        EventRow {
            id: id.to_owned(),
            calendar_ids: vec!["cal".to_owned()],
            uid: format!("uid-{id}"),
            title: format!("Title {id}"),
            start_at: start,
            end_at: end,
            recurring,
            raw: format!(r#"{{"id":"{id}"}}"#),
            ..EventRow::default()
        }
    }

    #[test]
    fn events_in_range_keeps_recurring_and_open_ended() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                upsert_events(
                    tx,
                    "a",
                    &[
                        event("past", 0, Some(10), false),
                        event("inside", 100, Some(200), false),
                        event("forever", 0, None, true),
                        event("weekly", 0, Some(10), true),
                        event("future", 1000, Some(1100), false),
                    ],
                )?;
                upsert_events(tx, "b", &[event("other", 100, Some(200), false)])
            })
            .unwrap();

        let mut ids: Vec<String> = store
            .events_in_range(&["a".to_owned()], 50, 500)
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect();
        ids.sort();
        assert_eq!(ids, ["forever", "inside", "weekly"]);
        assert_eq!(store.events_in_range(&[], 50, 500).unwrap().len(), 4);

        assert_eq!(store.event("a", "inside").unwrap(), r#"{"id":"inside"}"#);
        assert!(matches!(
            store.event("a", "missing"),
            Err(StoreError::NotFound)
        ));
        assert_eq!(store.event_id_by_uid("a", "uid-inside").unwrap(), "inside");
        assert_eq!(store.event_id_by_uid("a", "uid-none").unwrap(), "");
        assert_eq!(store.search_events("TITLE IN", 10).unwrap().len(), 1);
        assert_eq!(store.search_events("_", 10).unwrap().len(), 0);
    }

    #[test]
    fn calendars_round_trip_with_rights() {
        let (store, _dir) = testing::open();
        let mut rights = BTreeMap::new();
        rights.insert("mayWriteAll".to_owned(), true);
        store
            .write(|tx| {
                tx.execute(
                    "INSERT INTO accounts (id, name, is_personal, updated_at) VALUES ('p', 'Me', 1, 0)",
                    params![],
                )
                .map_err(StoreError::query)?;
                replace_calendars(
                    tx,
                    "s",
                    &[Calendar {
                        id: "c2".to_owned(),
                        name: "Shared".to_owned(),
                        ..Calendar::default()
                    }],
                )?;
                replace_calendars(
                    tx,
                    "p",
                    &[Calendar {
                        id: "c1".to_owned(),
                        name: "Mine".to_owned(),
                        is_visible: true,
                        my_rights: Some(rights.clone()),
                        default_alerts_with_time: "{}".to_owned(),
                        ..Calendar::default()
                    }],
                )
            })
            .unwrap();
        let list = store.calendars().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "c1");
        assert_eq!(list[0].my_rights, Some(rights));
        assert_eq!(list[0].default_alerts_with_time, "{}");
        assert_eq!(list[1].my_rights, None);

        let json = serde_json::to_value(&list[1]).unwrap();
        assert_eq!(json["myRights"], serde_json::Value::Null);
        assert!(json.get("defaultAlertsWithTime").is_none());
        assert_eq!(json["sortOrder"], 0);
    }
}
