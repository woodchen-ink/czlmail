-- Fixed sample only. No schema creation is performed against an existing cache.
-- This is a reduced in-memory mirror of the columns used by the preview queries.
PRAGMA user_version=15;
CREATE TABLE accounts (id TEXT PRIMARY KEY, name TEXT NOT NULL, is_personal INT, is_primary INT, account_capabilities TEXT NOT NULL DEFAULT '[]', updated_at INT NOT NULL);
CREATE TABLE mailboxes (
    account_id TEXT, id TEXT, name TEXT, role TEXT, sort_order INT, parent_id TEXT,
    total_emails INT DEFAULT 0, unread_emails INT DEFAULT 0, total_threads INT DEFAULT 0,
    unread_threads INT DEFAULT 0, my_rights TEXT DEFAULT '{}', is_subscribed INT DEFAULT 1,
    PRIMARY KEY (account_id, id)
);
CREATE TABLE emails (
    account_id TEXT, id TEXT, thread_id TEXT, subject TEXT, preview TEXT,
    received_at INT, size INT DEFAULT 0, from_json TEXT DEFAULT '[]', to_json TEXT DEFAULT '[]',
    has_attachment INT DEFAULT 0, signed INT DEFAULT 0, attachment_names TEXT,
    cc_json TEXT DEFAULT '[]', bcc_json TEXT DEFAULT '[]', reply_to_json TEXT DEFAULT '[]',
    blob_id TEXT DEFAULT '', message_id TEXT DEFAULT '', in_reply_to TEXT DEFAULT '',
    attachments_json TEXT DEFAULT '[]', body_text TEXT, body_html TEXT,
    body_fetched_at INTEGER, list_unsubscribe TEXT,
    PRIMARY KEY (account_id,id)
);
CREATE TABLE email_mailboxes (account_id TEXT, email_id TEXT, mailbox_id TEXT,
    PRIMARY KEY(account_id, email_id, mailbox_id));
CREATE TABLE email_keywords (account_id TEXT, email_id TEXT, keyword TEXT,
    PRIMARY KEY(account_id, email_id, keyword));
CREATE TABLE app_settings (key TEXT PRIMARY KEY,value TEXT, updated_at INTEGER NOT NULL DEFAULT 0);
CREATE VIRTUAL TABLE emails_fts USING fts5(subject,preview,body_text,
    content='emails',content_rowid='rowid',tokenize='trigram');
-- Synthetic rows begin here; tests replay them against the full Go schema.
INSERT INTO accounts (id,name,is_personal,is_primary,updated_at) VALUES ('c','个人',1,1,0),('s2~c','共享',0,0,0);
-- Both offline accounts have mail only; no unimplemented service is advertised.
UPDATE accounts SET account_capabilities='{"urn:ietf:params:jmap:mail":{}}' WHERE id='c';
UPDATE accounts SET account_capabilities='["urn:ietf:params:jmap:mail"]' WHERE id='s2~c';
INSERT INTO mailboxes (account_id,id,name,role,sort_order,total_emails,unread_emails) VALUES
    ('c','in','收件箱','inbox',0,2,1), ('c','a','归档',NULL,1,1,1),
    ('c','dr','草稿','drafts',2,1,1), ('c','tr','回收站','trash',3,1,1),
    ('s2~c','in','Inbox',NULL,0,1,1);
INSERT INTO emails (account_id,id,thread_id,subject,preview,received_at,size,from_json) VALUES
    ('c','1','thread','样例 · 项目计划','周四确认交付清单。',1700000300,7168,'[{"name":"示例团队","email":"team@example.invalid"}]'),
    ('c','2','old','样例 · 置顶参考','仅在单文件夹列表优先排列。',1700000100,300,'[]'),
    ('c','3','thread','样例 · 回复草稿','尚未发送',1700000400,200,'[]'),
    ('c','4','thread','样例 · 已删除的回复','不计入收件箱会话数。',1700000500,120,'[]'),
    ('s2~c','1','thread','样例 · 共享日程','同名账号和邮件 ID 独立。',1700000200,430,'[]');
UPDATE emails SET has_attachment=1, attachment_names='["计划.pdf"]',signed=1 WHERE account_id='c' AND id='1';
INSERT INTO email_mailboxes VALUES ('c','1','in'),('c','1','a'),('c','2','in'),('c','3','dr'),('c','4','tr'),('s2~c','1','in');
INSERT INTO email_keywords VALUES ('c','1','work'),('c','1','blue'),('c','1','Junk'),('c','1','$flagged'),
    ('c','2','$seen'),('c','2','$pinned'),('c','3','$draft'),('c','4','$draft'),('s2~c','1','$completed');
UPDATE emails SET body_text='请确认以下两项：
一、交付清单
二、下周安排', body_fetched_at=1700000420,
    message_id='plan@example.invalid', blob_id='demo-1', list_unsubscribe='',
    attachments_json='[{"blobId":"demo-pdf","partId":"2","name":"计划.pdf","type":"application/pdf","size":128,"cid":"","inline":false}]',
    cc_json='[{"name":"同事","email":"cc@example.invalid"}]' WHERE account_id='c' AND id='1';
UPDATE emails SET body_text='这是旧版纯文本缓存。
这里是第二行。', body_fetched_at=1700000220 WHERE account_id='c' AND id='2';
UPDATE emails SET body_html=body_text WHERE account_id='c' AND id='2';
UPDATE emails SET body_text='周五 09:30 确认团队日程。', body_html='<p>周五 09:30 确认团队日程。</p>',
    body_fetched_at=1700000450 WHERE account_id='s2~c' AND id='1';
INSERT INTO email_keywords VALUES ('c','1','$mdnsent');

-- Synthetic smart definitions keep the Go-stored endpoint#serverID form.
INSERT INTO app_settings (key,value,updated_at) VALUES
  ('smartFolder:shared','{"name":"共享 · 收件箱","scope":"inbox","accounts":["https://shared.example.invalid/jmap#c"]}',0),
  ('smartFolder:personal','{"name":"个人 · 收件箱","scope":"inbox","accounts":["https://primary.example.invalid/jmap#c"]}',0),
  ('smartFolder:elsewhere','{"name":"不在这台设备","scope":"inbox","accounts":["https://elsewhere.example.invalid/jmap#c","https://primary.example.invalid/jmap#@person"]}',0);
