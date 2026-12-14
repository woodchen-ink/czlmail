
ALTER TABLE contacts ADD COLUMN keywords_json TEXT    NOT NULL DEFAULT '[]';
ALTER TABLE contacts ADD COLUMN has_photo     INTEGER NOT NULL DEFAULT 0;
DELETE FROM sync_state WHERE data_type = 'ContactCard';
