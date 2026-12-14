//! Local store.SearchEmails compatibility; not the server or smart-folder facade.
use czlmail_core::{Error, MessageKey};
use rusqlite::{Connection, params};

pub fn keys(
    db: &Connection,
    account: &str,
    text: &str,
    limit: i64,
) -> Result<Vec<MessageKey>, Error> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let limit = if (1..=200).contains(&limit) {
        limit
    } else {
        50
    };
    // Trigrams cannot match one- or two-character queries. Legacy fallback
    // checks only sender JSON and subject, escaping literal LIKE metacharacters.
    let (sql, pattern) = if text.chars().take(3).count() < 3 {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        (
            r"SELECT e.account_id,e.id FROM emails e WHERE e.account_id=?1
             AND (e.subject LIKE ?2 ESCAPE '\' OR e.from_json LIKE ?2 ESCAPE '\')
             ORDER BY e.received_at DESC LIMIT ?3",
            format!("%{escaped}%"),
        )
    } else {
        // Treat operators, quotes, '-' and '*' as text, not FTS expressions.
        (
            "SELECT e.account_id,e.id FROM emails_fts f JOIN emails e ON e.rowid=f.rowid
             WHERE emails_fts MATCH ?2 AND e.account_id=?1
             ORDER BY e.received_at DESC LIMIT ?3",
            format!("\"{}\"", text.replace('"', "\"\"")),
        )
    };
    let mut statement = db.prepare_cached(sql)?;
    let rows = statement.query_map(params![account, pattern, limit], |row| {
        Ok(MessageKey {
            account_id: row.get(0)?,
            id: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
