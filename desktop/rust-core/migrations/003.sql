
CREATE TABLE trusted_senders (
    account_id TEXT    NOT NULL,
    address    TEXT    NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (account_id, address)
) WITHOUT ROWID;

-- 应用级设置的键值表。设置项少且形态各异, 一项一列会让每加一个开关
-- 都要走一次 schema 迁移。
CREATE TABLE app_settings (
    key        TEXT    PRIMARY KEY,
    value      TEXT    NOT NULL,
    updated_at INTEGER NOT NULL
) WITHOUT ROWID;
