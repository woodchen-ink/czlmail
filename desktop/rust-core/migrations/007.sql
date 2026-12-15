
ALTER TABLE calendars     ADD COLUMN is_default   INTEGER NOT NULL DEFAULT 0;
ALTER TABLE address_books ADD COLUMN is_default   INTEGER NOT NULL DEFAULT 0;
ALTER TABLE file_nodes    ADD COLUMN content_type TEXT    NOT NULL DEFAULT '';
ALTER TABLE file_nodes    ADD COLUMN role         TEXT    NOT NULL DEFAULT '';

-- 联系人检索(收件人补全、按姓名搜索)用的小写拼接文本。
ALTER TABLE contacts ADD COLUMN search_text TEXT NOT NULL DEFAULT '';
