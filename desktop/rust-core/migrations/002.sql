
CREATE VIRTUAL TABLE emails_fts USING fts5(
    subject,
    preview,
    body_text,
    content='emails',
    content_rowid='rowid',
    tokenize='trigram'
);

-- external content 表必须靠触发器同步, FTS5 不会自动跟随源表变化。
CREATE TRIGGER emails_fts_insert AFTER INSERT ON emails BEGIN
    INSERT INTO emails_fts(rowid, subject, preview, body_text)
    VALUES (new.rowid, new.subject, new.preview, COALESCE(new.body_text, ''));
END;

CREATE TRIGGER emails_fts_delete AFTER DELETE ON emails BEGIN
    INSERT INTO emails_fts(emails_fts, rowid, subject, preview, body_text)
    VALUES ('delete', old.rowid, old.subject, old.preview, COALESCE(old.body_text, ''));
END;

-- 更新必须先删旧行再插新行: FTS5 的 external content 模式下直接 UPDATE
-- 会让索引与源表失配, 且失配不会报错, 只会让搜索悄悄漏结果。
CREATE TRIGGER emails_fts_update AFTER UPDATE ON emails BEGIN
    INSERT INTO emails_fts(emails_fts, rowid, subject, preview, body_text)
    VALUES ('delete', old.rowid, old.subject, old.preview, COALESCE(old.body_text, ''));
    INSERT INTO emails_fts(rowid, subject, preview, body_text)
    VALUES (new.rowid, new.subject, new.preview, COALESCE(new.body_text, ''));
END;

-- 已有数据补建索引。首次升级时 emails 表里可能已有上万行。
INSERT INTO emails_fts(rowid, subject, preview, body_text)
SELECT rowid, subject, preview, COALESCE(body_text, '') FROM emails;
