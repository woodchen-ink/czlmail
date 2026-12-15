
ALTER TABLE emails ADD COLUMN attachments_json TEXT NOT NULL DEFAULT '[]';

-- 升级前已缓存正文的带附件邮件, 清单是空的且不会再触发拉取。
-- 让它们的正文缓存失效, 下次打开时连同附件清单一起重拉。
UPDATE emails SET body_fetched_at = NULL WHERE has_attachment = 1;
