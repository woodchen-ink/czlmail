//! Local SearchEmailsScoped contract. Account IDs are already sign-in scoped.
use crate::{scoped_time, summary};
use czlmail_core::{Cache, Error, MessageKey, UnreadFolders, local_id};
use rusqlite::{Connection, OptionalExtension, named_params};
use serde::Deserialize;
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Default, Deserialize, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct SearchScope {
    kind: String,
    view: String,
    account_id: String,
    mailbox_id: String,
    from: String,
    to: String,
    subject: String,
    body: String,
    after: String,
    before: String,
    min_size: i64,
    max_size: i64,
    unread: bool,
    read: bool,
    flagged: bool,
    attachment: bool,
    not_keywords: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Smart {
    name: String,
    scope: String,
    from: String,
    flag: String,
    unread: bool,
    attachment: bool,
    tags: Vec<String>,
    accounts: Vec<String>,
    created: i64,
    position: i64,
}

#[derive(Default)]
struct Plan {
    // None = all folders. An explicit empty set never means the entire account.
    groups: Vec<(String, Option<Vec<String>>)>,
    smart: Smart,
}

fn setting(db: &Connection, key: &str) -> Result<String, Error> {
    Ok(db
        .query_row("SELECT value FROM app_settings WHERE key=?", [key], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or_default())
}

fn all_accounts(db: &Connection) -> Result<Vec<String>, Error> {
    let mut stmt = db.prepare_cached(
        "SELECT id FROM accounts ORDER BY is_personal DESC, is_primary DESC, name",
    )?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn smart_folder(db: &Connection, id: &str) -> Result<Smart, Error> {
    let raw = setting(db, &format!("smartFolder:{id}"))?;
    let mut smart: Smart = serde_json::from_str(&raw).unwrap_or_default();
    if smart.name.trim().is_empty() {
        return Err(Error::UnknownSmartFolder(id.to_owned()));
    }
    smart.from = smart.from.trim().chars().take(128).collect();
    smart.accounts.retain(|key| !key.is_empty());
    for tag in &mut smart.tags {
        *tag = tag.trim().to_lowercase();
    }
    smart.tags.retain(|tag| {
        !tag.is_empty()
            && !tag.starts_with('$')
            && tag
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"()[]{}%*\"\\".contains(&b))
    });
    Ok(smart)
}

// Supply normalized (endpoint, sign-in prefix) in Go's sign-in order.
// Unknown sync keys must never widen a search.
fn selected_accounts(smart: &Smart, sign_ins: &[(&str, &str)]) -> HashSet<String> {
    smart
        .accounts
        .iter()
        .filter_map(|key| {
            let (endpoint, server_id) = key.split_once('#')?;
            if server_id.is_empty() || server_id.starts_with('@') {
                return None;
            }
            let (_, prefix) = sign_ins.iter().find(|(ep, _)| *ep == endpoint)?;
            Some(local_id(prefix, server_id))
        })
        .collect()
}

fn descendants(roots: Vec<String>, boxes: &[czlmail_core::Mailbox]) -> Vec<String> {
    let mut children = HashMap::<&str, Vec<&str>>::new();
    for b in boxes.iter().filter(|b| !b.parent_id.is_empty()) {
        children.entry(&b.parent_id).or_default().push(&b.id);
    }
    let mut pending = VecDeque::from(roots);
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    while let Some(id) = pending.pop_front() {
        if seen.insert(id.clone()) {
            if let Some(ids) = children.get(id.as_str()) {
                pending.extend(ids.iter().map(|child| child.to_string()));
            }
            result.push(id);
        }
    }
    result
}

fn targets(db: &Connection, sc: &SearchScope, sign_ins: &[(&str, &str)]) -> Result<Plan, Error> {
    let (view, only) = sc.view.split_once('@').unwrap_or((&sc.view, ""));
    let folder = matches!(sc.kind.as_str(), "folder" | "subfolders");
    let cache = Cache::new(db)?;
    let mut plan = Plan::default();
    if folder && view.is_empty() && !sc.account_id.is_empty() && !sc.mailbox_id.is_empty() {
        let mut ids = vec![sc.mailbox_id.clone()];
        if sc.kind == "subfolders" {
            ids = descendants(ids, &cache.mailboxes(&sc.account_id)?);
        }
        plan.groups.push((sc.account_id.clone(), Some(ids)));
        return Ok(plan);
    }
    if folder && !view.is_empty() {
        let smart = view.strip_prefix("smart:");
        if let Some(id) = smart {
            plan.smart = smart_folder(db, id)?;
        } else if !matches!(
            view,
            "inbox" | "drafts" | "scheduled" | "sent" | "archive" | "junk" | "trash" | "unread"
        ) {
            return Err(Error::UnknownSearchView(view.to_owned()));
        }
        let excluded: HashSet<String> =
            serde_json::from_str(&setting(db, "unifiedExcludedAccounts")?).unwrap_or_default();
        let unread = UnreadFolders::from_setting(&setting(db, "unreadFolders")?);
        let picked = selected_accounts(&plan.smart, sign_ins);
        plan.smart.unread |= view == "unread";
        for acc in all_accounts(db)? {
            let explicit = !plan.smart.accounts.is_empty();
            if !explicit && excluded.contains(&acc) && smart.is_none() {
                continue;
            }
            let boxes = cache.mailboxes(&acc)?;
            if (!only.is_empty() && only != acc)
                || (explicit && !picked.contains(&acc))
                || (!explicit && excluded.contains(&acc))
            {
                continue;
            }
            let mut ids: Vec<_> = boxes
                .iter()
                .filter(|b| match smart {
                    Some(_) => match plan.smart.scope.as_str() {
                        "inbox" => b.kind == "inbox",
                        "all" => !matches!(b.kind.as_str(), "junk" | "trash"),
                        _ => unread.contains(&acc, b),
                    },
                    None if view == "unread" => unread.contains(&acc, b),
                    None => b.kind == view,
                })
                .map(|b| b.id.clone())
                .collect();
            if !ids.is_empty() {
                if smart.is_none() && sc.kind == "subfolders" {
                    ids = descendants(ids, &boxes);
                }
                plan.groups.push((acc, Some(ids)));
            }
        }
        return Ok(plan);
    }
    let scoped = folder || matches!(sc.kind.as_str(), "account" | "nojunk");
    let account = if view.is_empty() {
        sc.account_id.as_str()
    } else {
        only
    };
    let accounts = if scoped && !account.is_empty() {
        vec![account.to_owned()]
    } else {
        all_accounts(db)?
    };
    for acc in accounts {
        if sc.kind == "nojunk" {
            let boxes = cache.mailboxes(&acc)?;
            let open = if view.is_empty() {
                boxes
                    .iter()
                    .find(|b| b.id == sc.mailbox_id)
                    .map_or("", |b| b.kind.as_str())
            } else {
                view
            };
            let ids: Vec<_> = boxes
                .iter()
                .filter(|b| !matches!(b.kind.as_str(), "junk" | "trash") || b.kind == open)
                .map(|b| b.id.clone())
                .collect();
            if ids.len() != boxes.len() {
                if !ids.is_empty() {
                    plan.groups.push((acc, Some(ids)));
                }
                continue;
            }
        }
        plan.groups.push((acc, None));
    }
    Ok(plan)
}

fn like(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let literal = s
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    Some(format!("%{literal}%"))
}

fn terms(s: &str, body: bool, matchers: &mut Vec<String>) -> Option<String> {
    let term = s.trim();
    if term.chars().take(3).count() < 3 {
        return like(term);
    }
    let prefix = if body { "{preview body_text} : " } else { "" };
    matchers.push(format!("{prefix}\"{}\"", term.replace('"', "\"\"")));
    None
}

#[derive(Default)]
struct Conditions {
    text: Option<String>,
    body: Option<String>,
    fts: Option<String>,
    after: Option<i64>,
    before: Option<i64>,
    without: Option<String>,
}

fn array<T: serde::Serialize>(items: &[T]) -> Result<Option<String>, Error> {
    if items.is_empty() {
        return Ok(None);
    }
    serde_json::to_string(items)
        .map(Some)
        .map_err(|_| Error::Query)
}

impl Conditions {
    fn parse(scope: &SearchScope, query: &str) -> Result<Option<Self>, Error> {
        let mut matchers = vec![];
        let without: Vec<_> = scope
            .not_keywords
            .iter()
            .flatten()
            .map(|kw| kw.trim())
            .filter(|kw| !kw.is_empty())
            .collect();
        let result = Self {
            text: terms(query, false, &mut matchers),
            body: terms(&scope.body, true, &mut matchers),
            fts: (!matchers.is_empty()).then(|| matchers.join(" AND ")),
            after: scoped_time::boundary(&scope.after, false)?,
            before: scoped_time::boundary(&scope.before, true)?,
            without: array(&without)?,
        };
        let any = result.text.is_some()
            || result.body.is_some()
            || result.fts.is_some()
            || result.after.is_some()
            || result.before.is_some()
            || result.without.is_some()
            || !scope.from.trim().is_empty()
            || !scope.to.trim().is_empty()
            || !scope.subject.trim().is_empty()
            || scope.min_size > 0
            || scope.max_size > 0
            || scope.unread
            || scope.read
            || scope.flagged
            || scope.attachment;
        Ok(any.then_some(result))
    }
}

fn account_page(
    db: &Connection,
    account: &str,
    boxes: Option<&[String]>,
    scope: &SearchScope,
    cond: &Conditions,
    smart: &Smart,
    limit: i64,
    stable_window: bool,
) -> Result<Vec<(i64, Value)>, Error> {
    if account.is_empty() || boxes.is_some_and(<[String]>::is_empty) {
        return Ok(vec![]);
    }
    let ids = boxes.map(array).transpose()?.flatten();
    let clause = if cond.fts.is_some() {
        "AND e.rowid IN (SELECT rowid FROM emails_fts WHERE emails_fts MATCH :fts)"
    } else {
        "AND :fts IS NULL"
    };
    let mut sql = include_str!("scoped.sql").replace("/*fts*/", clause);
    if stable_window {
        // This ordering is confined to the new paged saved-folder bridge.
        // A repeated fixed snapshot must choose the same row at a time tie.
        sql = sql.replace("ORDER BY e.received_at DESC", "ORDER BY e.received_at DESC, e.id");
    }
    let mut stmt = db.prepare_cached(&sql)?;
    let mut rows = stmt.query(named_params! {
        ":account": account, ":boxes": ids, ":text": cond.text, ":body": cond.body,
        ":fts": cond.fts, ":sender": like(&scope.from), ":smart_sender": like(&smart.from),
        ":recipient": like(&scope.to), ":subject": like(&scope.subject),
        ":after": cond.after, ":before": cond.before,
        ":min_size": scope.min_size, ":max_size": scope.max_size,
        ":attachment": scope.attachment || smart.attachment, ":read": scope.read,
        ":unread": scope.unread || smart.unread, ":flagged": scope.flagged || smart.flag == "flagged",
        ":completed": smart.flag == "completed", ":tags": array(&smart.tags)?,
        ":without": cond.without, ":lim": limit,
    })?;
    let mut keys = vec![];
    let mut meta = vec![];
    while let Some(row) = rows.next()? {
        keys.push(MessageKey {
            account_id: row.get(0)?,
            id: row.get(1)?,
        });
        let list: Vec<String> =
            serde_json::from_str(&row.get::<_, String>(3)?).map_err(|_| Error::Query)?;
        let epoch = row.get(2)?;
        meta.push((epoch, list, scoped_time::received_at(epoch)?));
    }
    if keys.is_empty() {
        return Ok(vec![]);
    }
    let Value::Array(page) = summary::page(db, &keys)? else {
        return Err(Error::Query);
    };
    if page.len() != meta.len() {
        return Err(Error::Query);
    }
    Ok(page
        .into_iter()
        .zip(meta)
        .map(|(mut item, (epoch, list, date))| {
            if !list.is_empty() {
                item["mailboxIds"] = Value::from(list);
            }
            item["receivedAt"] = Value::from(date);
            (epoch, item)
        })
        .collect())
}

pub fn local(
    db: &Connection,
    scope: &SearchScope,
    query: &str,
    limit: i64,
    sign_ins: &[(&str, &str)],
) -> Result<Value, Error> {
    let Some(cond) = Conditions::parse(scope, query)? else {
        return Ok(Value::Null);
    };
    let limit = if (1..=200).contains(&limit) {
        limit
    } else {
        50
    };
    let plan = targets(db, scope, sign_ins)?;
    read_plan(db, scope, &cond, plan, limit, false)
}

// No account rules, sign-in strings, or raw settings values cross this bridge.
// Go generates 16 lower-case hex digits for its local saved-folder identifiers.
fn saved_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(crate) fn offline_saved_folders(db: &Connection) -> Result<Value, Error> {
    let mut stmt = db.prepare_cached(
        "SELECT substr(key, length(?1)+1), value FROM app_settings
         WHERE substr(key, 1, length(?1))=?1 ORDER BY key LIMIT 513",
    )?;
    let mut rows = stmt.query(["smartFolder:"])?;
    let mut result = vec![];
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        if count > 512 {
            return Err(Error::Query);
        }
        let id: String = row.get(0)?;
        if !saved_id(&id) {
            continue;
        }
        let Ok(item) = serde_json::from_str::<Smart>(&row.get::<_, String>(1)?) else {
            continue;
        };
        let name: String = item.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(64).collect();
        if name.is_empty() {
            continue; // Go tombstone
        }
        let rank = if item.position > 0 { item.position } else { i64::MAX };
        result.push((rank, item.created, id, name));
    }
    result.sort_unstable_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
    Ok(Value::Array(result.into_iter().map(|(_, _, id, name)| serde_json::json!({
        "id": id, "name": name,
    })).collect()))
}

pub(crate) fn offline_saved_messages(
    db: &Connection, id: &str, query: &str, sign_ins: &[(&str, &str)],
) -> Result<Value, Error> {
    if !saved_id(id) {
        return Err(Error::NotFound);
    }
    let scope = SearchScope {
        kind: "folder".to_owned(),
        view: format!("smart:{id}"),
        ..SearchScope::default()
    };
    // Empty query means only the saved filters. Keep the legacy generic search
    // API unchanged (empty search without explicit filters returns no rows).
    let cond = Conditions::parse(&scope, query)?.unwrap_or_default();
    let plan = targets(db, &scope, sign_ins)?;
    read_plan(db, &scope, &cond, plan, 26, false)
}

/// The new fixture's paged result uses only the same closed, read-only DB
/// snapshot and rule. Existing one-shot and generic search contracts stay intact.
pub(crate) fn offline_saved_page(
    db: &Connection,
    id: &str,
    query: &str,
    offset: i64,
    sign_ins: &[(&str, &str)],
) -> Result<Value, Error> {
    const PAGE: i64 = 25;
    const MAX: i64 = 200;
    if !saved_id(id) || !(0..MAX).contains(&offset) || offset % PAGE != 0 {
        return Err(Error::NotFound);
    }
    let scope = SearchScope {
        kind: "folder".to_owned(),
        view: format!("smart:{id}"),
        ..SearchScope::default()
    };
    let cond = Conditions::parse(&scope, query)?.unwrap_or_default();
    let plan = targets(db, &scope, sign_ins)?;
    let end = offset + PAGE;
    let mut rows = match read_plan(db, &scope, &cond, plan, end + 1, true)? {
        Value::Null => vec![],
        Value::Array(rows) => rows,
        _ => return Err(Error::Query),
    };
    let has_extra = rows.len() > end as usize;
    let start = rows.len().min(offset as usize);
    let stop = rows.len().min(end as usize);
    let result = rows.drain(start..stop).collect::<Vec<_>>();
    Ok(serde_json::json!({
        "rows": result,
        "more": has_extra && end < MAX,
        "capped": has_extra && end == MAX,
    }))
}

fn read_plan(
    db: &Connection, scope: &SearchScope, cond: &Conditions, plan: Plan, limit: i64,
    stable_window: bool,
) -> Result<Value, Error> {
    let mut merged = vec![];
    for (account, boxes) in plan.groups {
        // Match Go: target enumeration errors propagate; a broken individual
        // mailbox cannot suppress healthy accounts. Preserve order on ties.
        if let Ok(page) = account_page(
            db,
            &account,
            boxes.as_deref(),
            scope,
            cond,
            &plan.smart,
            limit,
            stable_window,
        ) {
            merged.extend(page);
        }
    }
    if merged.is_empty() {
        return Ok(Value::Null);
    }
    // Local time can repeat or go backwards at DST transitions. Sort by
    // epoch and preserve account enumeration order for equal instants.
    merged.sort_by_key(|(epoch, _)| Reverse(*epoch));
    merged.truncate(limit as usize);
    Ok(Value::Array(
        merged.into_iter().map(|(_, row)| row).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn seeded() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("sample.sql")).unwrap();
        db.execute_batch(
            r#"
            INSERT INTO emails_fts(emails_fts) VALUES('rebuild');
            INSERT INTO app_settings (key,value) VALUES
              ('smartFolder:blue','{"name":"Work","from":"team@","tags":["BLUE"],"scope":"inbox"}'),
              ('smartFolder:picked','{"name":"Personal","accounts":["mail.invalid#c"]}'),
              ('smartFolder:done','{"name":"Done","flag":"completed"}');
            UPDATE mailboxes SET parent_id='in' WHERE account_id='c' AND id='dr';
            UPDATE mailboxes SET parent_id='dr' WHERE account_id='c' AND id='tr';
            UPDATE mailboxes SET parent_id='tr' WHERE account_id='c' AND id='in';
            PRAGMA query_only=1;
        "#,
        )
        .unwrap();
        db
    }

    #[test]
    fn smart_conditions_intersect_and_missing_accounts_never_expand() {
        let db = seeded();
        let search = |view: &str, from: &str, sign_ins: &[(&str, &str)]| {
            let sc = serde_json::from_value(json!({
                "kind":"subfolders","view":view,"from":from
            }))
            .unwrap();
            local(&db, &sc, "样例", 100, sign_ins).unwrap()
        };
        let blue = search("smart:blue", "", &[]);
        assert_eq!(blue[0]["id"], "1");
        assert_eq!(blue.as_array().unwrap().len(), 1);
        assert_eq!(search("smart:blue", "other@", &[]), Value::Null);
        assert_eq!(search("smart:picked", "", &[]), Value::Null);
        let picked = search(
            "smart:picked",
            "",
            &[("mail.invalid", "s2"), ("mail.invalid", "")],
        );
        assert_eq!(picked.as_array().unwrap().len(), 1);
        assert_eq!(picked[0]["accountId"], "s2~c");
        assert_eq!(search("smart:done", "", &[])[0]["accountId"], "s2~c");
        assert_eq!(search("smart:done@c", "", &[]), Value::Null);
    }

    #[test]
    fn descendants_are_transitive_cycle_safe_and_deduplicated() {
        let db = seeded();
        let sc =
            serde_json::from_value(json!({"kind":"subfolders","accountId":"c","mailboxId":"in"}))
                .unwrap();
        let result = local(&db, &sc, "样例", 100, &[]).unwrap();
        let ids: Vec<_> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["4", "3", "1", "2"]);
    }

    #[test]
    fn stable_ties_and_account_failure_isolation() {
        let db = seeded();
        let sc = SearchScope::default();
        db.execute_batch(
            "PRAGMA query_only=0;
            UPDATE emails SET received_at=1700000300 WHERE account_id='s2~c';
            PRAGMA query_only=1;",
        )
        .unwrap();
        let rows = local(&db, &sc, "样例", 100, &[]).unwrap();
        assert_eq!(rows[2]["accountId"], "c");
        assert_eq!(rows[3]["accountId"], "s2~c");
        db.execute_batch(
            "PRAGMA query_only=0;
            UPDATE emails SET from_json='invalid' WHERE account_id='c';
            PRAGMA query_only=1;",
        )
        .unwrap();
        let surviving = local(&db, &sc, "样例", 100, &[]).unwrap();
        assert_eq!(surviving.as_array().unwrap().len(), 1);
        assert_eq!(surviving[0]["accountId"], "s2~c");
    }
}
