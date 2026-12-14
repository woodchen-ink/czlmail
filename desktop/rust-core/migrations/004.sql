
CREATE TABLE email_templates (
    id            TEXT    PRIMARY KEY,
    name          TEXT    NOT NULL,
    category      TEXT    NOT NULL DEFAULT '',
    subject       TEXT    NOT NULL DEFAULT '',
    body          TEXT    NOT NULL DEFAULT '',
    is_html       INTEGER NOT NULL DEFAULT 0,
    default_to    TEXT    NOT NULL DEFAULT '[]',
    default_cc    TEXT    NOT NULL DEFAULT '[]',
    default_bcc   TEXT    NOT NULL DEFAULT '[]',
    identity_id   TEXT    NOT NULL DEFAULT '',
    is_favorite   INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    deleted_at    INTEGER,
    remote_rev    TEXT    NOT NULL DEFAULT ''
);

-- 收藏的排前面, 其次按分类与名称。墓碑不参与列表, 故带上过滤条件。
CREATE INDEX idx_templates_order
    ON email_templates (is_favorite DESC, category, name)
    WHERE deleted_at IS NULL;
