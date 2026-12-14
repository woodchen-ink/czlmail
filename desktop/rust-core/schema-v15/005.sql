
CREATE TABLE avatar_cache (
    key          TEXT    PRIMARY KEY,
    content_type TEXT    NOT NULL DEFAULT '',
    data         BLOB,
    missing      INTEGER NOT NULL DEFAULT 0,
    fetched_at   INTEGER NOT NULL
) WITHOUT ROWID;
