
CREATE TABLE translations (
    account_id TEXT    NOT NULL,
    email_id   TEXT    NOT NULL,
    language   TEXT    NOT NULL,
    content    TEXT    NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, email_id, language)
);
