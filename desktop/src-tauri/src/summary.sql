-- Same-account, same-thread counts. A discarded anchor can see discarded siblings;
-- a surviving anchor ignores them. Use declared roles, not inferred folder kinds.
WITH selected AS (
    SELECT j.key AS seq, e.* FROM json_each(?1) j JOIN emails e
      ON e.account_id=json_extract(j.value,'$.accountId') AND e.id=json_extract(j.value,'$.id')
), visible AS (
    SELECT s.seq, t.account_id, t.id
      FROM selected s JOIN emails t ON t.account_id=s.account_id AND t.thread_id=s.thread_id
     WHERE ?2 AND s.thread_id!='' AND (
         NOT EXISTS (SELECT 1 FROM email_mailboxes m
                     LEFT JOIN mailboxes b ON (b.account_id,b.id)=(m.account_id,m.mailbox_id)
                     WHERE (m.account_id,m.email_id)=(s.account_id,s.id)
                       AND COALESCE(lower(b.role),'') NOT IN ('trash','junk'))
         OR EXISTS (SELECT 1 FROM email_mailboxes m
                    LEFT JOIN mailboxes b ON (b.account_id,b.id)=(m.account_id,m.mailbox_id)
                    WHERE (m.account_id,m.email_id)=(t.account_id,t.id)
                      AND COALESCE(lower(b.role),'') NOT IN ('trash','junk'))
     )
), counts AS (
    SELECT v.seq, count(*) AS total, count(k.email_id) AS drafts
      FROM visible v LEFT JOIN email_keywords k
        ON (k.account_id,k.email_id)=(v.account_id,v.id) AND k.keyword='$draft'
     GROUP BY v.seq
)
SELECT json_object(
       'accountId',s.account_id,'id',s.id,'threadId',s.thread_id,'subject',s.subject,
       'from',json(s.from_json),'to',json(s.to_json),'receivedAt',strftime('%Y-%m-%dT%H:%M:%SZ',s.received_at,'unixepoch'),
       'preview',s.preview,'size',s.size,'threadCount',coalesce(c.total,0),'draftCount',coalesce(c.drafts,0)),
       (SELECT json_group_array(k.keyword) FROM email_keywords k
         WHERE (k.account_id,k.email_id)=(s.account_id,s.id)),
       s.has_attachment, s.signed, s.attachment_names, s.received_at
  FROM selected s LEFT JOIN counts c ON c.seq=s.seq ORDER BY s.seq
