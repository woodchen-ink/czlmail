
-- 账号。account_capabilities 决定该账号能同步哪几类数据, 原样存 JSON 数组。
CREATE TABLE accounts (
    id                   TEXT    PRIMARY KEY,
    name                 TEXT    NOT NULL,
    is_personal          INTEGER NOT NULL DEFAULT 0,
    is_read_only         INTEGER NOT NULL DEFAULT 0,
    account_capabilities TEXT    NOT NULL DEFAULT '[]',
    updated_at           INTEGER NOT NULL
);

-- 每 (账号, 数据类型) 一个 state token, 增量同步的锚点。
-- data_type 取 JMAP 的类型名: Mailbox / Email / Thread / Calendar /
-- CalendarEvent / AddressBook / ContactCard / FileNode。
CREATE TABLE sync_state (
    account_id TEXT    NOT NULL,
    data_type  TEXT    NOT NULL,
    state      TEXT    NOT NULL,
    synced_at  INTEGER NOT NULL,
    PRIMARY KEY (account_id, data_type)
) WITHOUT ROWID;

-- 邮箱(文件夹)。role 是 JMAP 的语义角色(inbox/sent/trash/...), 界面上的图标与
-- 排序靠它而不是靠 name, 因为 name 是用户可改的。
CREATE TABLE mailboxes (
    account_id     TEXT    NOT NULL,
    id             TEXT    NOT NULL,
    parent_id      TEXT,
    name           TEXT    NOT NULL,
    role           TEXT,
    sort_order     INTEGER NOT NULL DEFAULT 0,
    total_emails   INTEGER NOT NULL DEFAULT 0,
    unread_emails  INTEGER NOT NULL DEFAULT 0,
    total_threads  INTEGER NOT NULL DEFAULT 0,
    unread_threads INTEGER NOT NULL DEFAULT 0,
    my_rights      TEXT    NOT NULL DEFAULT '{}',
    is_subscribed  INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (account_id, id)
);

CREATE INDEX idx_mailboxes_parent ON mailboxes (account_id, parent_id);
CREATE INDEX idx_mailboxes_role   ON mailboxes (account_id, role);

-- 邮件元数据。正文单独按需拉取: body_fetched_at 为 NULL 表示只有元数据。
-- 列表视图只依赖本表, 不触发正文请求。
CREATE TABLE emails (
    account_id      TEXT    NOT NULL,
    id              TEXT    NOT NULL,
    blob_id         TEXT    NOT NULL DEFAULT '',
    thread_id       TEXT    NOT NULL DEFAULT '',
    subject         TEXT    NOT NULL DEFAULT '',
    from_json       TEXT    NOT NULL DEFAULT '[]',
    to_json         TEXT    NOT NULL DEFAULT '[]',
    cc_json         TEXT    NOT NULL DEFAULT '[]',
    bcc_json        TEXT    NOT NULL DEFAULT '[]',
    reply_to_json   TEXT    NOT NULL DEFAULT '[]',
    sent_at         INTEGER,
    received_at     INTEGER NOT NULL DEFAULT 0,
    size            INTEGER NOT NULL DEFAULT 0,
    preview         TEXT    NOT NULL DEFAULT '',
    has_attachment  INTEGER NOT NULL DEFAULT 0,
    message_id      TEXT    NOT NULL DEFAULT '',
    in_reply_to     TEXT    NOT NULL DEFAULT '',
    body_text       TEXT,
    body_html       TEXT,
    body_structure  TEXT,
    body_fetched_at INTEGER,
    PRIMARY KEY (account_id, id)
);

-- 列表默认按收件时间倒序, 这条索引是邮件列表唯一的排序依据。
CREATE INDEX idx_emails_received ON emails (account_id, received_at DESC);
CREATE INDEX idx_emails_thread   ON emails (account_id, thread_id);

-- 一封邮件可同时属于多个邮箱, JMAP 的 mailboxIds 是集合而非单值。
CREATE TABLE email_mailboxes (
    account_id TEXT NOT NULL,
    email_id   TEXT NOT NULL,
    mailbox_id TEXT NOT NULL,
    PRIMARY KEY (account_id, email_id, mailbox_id)
) WITHOUT ROWID;

-- 按邮箱翻页的覆盖索引, 避免回表。
CREATE INDEX idx_email_mailboxes_box ON email_mailboxes (account_id, mailbox_id, email_id);

-- 关键字既是系统标志($seen/$flagged/$draft/...)也是用户自定义标签, JMAP 不区分两者。
CREATE TABLE email_keywords (
    account_id TEXT NOT NULL,
    email_id   TEXT NOT NULL,
    keyword    TEXT NOT NULL,
    PRIMARY KEY (account_id, email_id, keyword)
) WITHOUT ROWID;

CREATE INDEX idx_email_keywords_kw ON email_keywords (account_id, keyword, email_id);

-- 线程。email_ids 保留服务端给出的顺序, 故存 JSON 数组而非另开关联表。
CREATE TABLE threads (
    account_id TEXT NOT NULL,
    id         TEXT NOT NULL,
    email_ids  TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (account_id, id)
);

-- 日历容器。
CREATE TABLE calendars (
    account_id    TEXT    NOT NULL,
    id            TEXT    NOT NULL,
    name          TEXT    NOT NULL DEFAULT '',
    description   TEXT    NOT NULL DEFAULT '',
    color         TEXT    NOT NULL DEFAULT '',
    sort_order    INTEGER NOT NULL DEFAULT 0,
    is_visible    INTEGER NOT NULL DEFAULT 1,
    is_subscribed INTEGER NOT NULL DEFAULT 1,
    my_rights     TEXT    NOT NULL DEFAULT '{}',
    PRIMARY KEY (account_id, id)
);

-- 日历事件。start_at / end_at 存 UTC 秒, 仅供范围查询;
-- 展示用的本地时间与重复规则一律从 raw_json 还原, 不依赖这两列。
-- 重复事件在此存主体一行, 展开成具体occurrence由上层按视图区间计算, 不落库。
CREATE TABLE calendar_events (
    account_id   TEXT    NOT NULL,
    id           TEXT    NOT NULL,
    calendar_ids TEXT    NOT NULL DEFAULT '[]',
    uid          TEXT    NOT NULL DEFAULT '',
    title        TEXT    NOT NULL DEFAULT '',
    description  TEXT    NOT NULL DEFAULT '',
    location     TEXT    NOT NULL DEFAULT '',
    start_at     INTEGER,
    end_at       INTEGER,
    is_all_day   INTEGER NOT NULL DEFAULT 0,
    time_zone    TEXT    NOT NULL DEFAULT '',
    is_recurring INTEGER NOT NULL DEFAULT 0,
    status       TEXT    NOT NULL DEFAULT '',
    raw_json     TEXT    NOT NULL DEFAULT '{}',
    updated_at   INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, id)
);

-- 月/周/日视图都是按时间区间取事件, 这条索引服务全部三种视图。
CREATE INDEX idx_calendar_events_range ON calendar_events (account_id, start_at, end_at);
CREATE INDEX idx_calendar_events_uid   ON calendar_events (account_id, uid);

-- 通讯录容器。
CREATE TABLE address_books (
    account_id    TEXT    NOT NULL,
    id            TEXT    NOT NULL,
    name          TEXT    NOT NULL DEFAULT '',
    description   TEXT    NOT NULL DEFAULT '',
    sort_order    INTEGER NOT NULL DEFAULT 0,
    is_subscribed INTEGER NOT NULL DEFAULT 1,
    my_rights     TEXT    NOT NULL DEFAULT '{}',
    PRIMARY KEY (account_id, id)
);

-- 联系人。emails_json 供收件人自动补全检索, 其余结构化字段从 raw_json 还原。
CREATE TABLE contacts (
    account_id       TEXT    NOT NULL,
    id               TEXT    NOT NULL,
    address_book_ids TEXT    NOT NULL DEFAULT '[]',
    uid              TEXT    NOT NULL DEFAULT '',
    kind             TEXT    NOT NULL DEFAULT '',
    display_name     TEXT    NOT NULL DEFAULT '',
    sort_name        TEXT    NOT NULL DEFAULT '',
    emails_json      TEXT    NOT NULL DEFAULT '[]',
    phones_json      TEXT    NOT NULL DEFAULT '[]',
    organization     TEXT    NOT NULL DEFAULT '',
    photo_blob_id    TEXT    NOT NULL DEFAULT '',
    raw_json         TEXT    NOT NULL DEFAULT '{}',
    updated_at       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (account_id, id)
);

CREATE INDEX idx_contacts_sort ON contacts (account_id, sort_name);

-- 文件节点。Stalwart 的能力名是 urn:ietf:params:jmap:filenode, 不是标准的 files。
-- type 区分目录与文件, 目录没有 blob_id。
CREATE TABLE file_nodes (
    account_id  TEXT    NOT NULL,
    id          TEXT    NOT NULL,
    parent_id   TEXT,
    name        TEXT    NOT NULL DEFAULT '',
    type        TEXT    NOT NULL DEFAULT '',
    blob_id     TEXT    NOT NULL DEFAULT '',
    size        INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL DEFAULT 0,
    modified_at INTEGER NOT NULL DEFAULT 0,
    my_rights   TEXT    NOT NULL DEFAULT '{}',
    raw_json    TEXT    NOT NULL DEFAULT '{}',
    PRIMARY KEY (account_id, id)
);

CREATE INDEX idx_file_nodes_parent ON file_nodes (account_id, parent_id, name);
