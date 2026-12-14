-- Account and mailbox must be checked together: different sign-ins reuse IDs.
SELECT e.account_id, e.id, e.received_at,
       (SELECT json_group_array(m.mailbox_id) FROM email_mailboxes m
        WHERE (m.account_id,m.email_id)=(e.account_id,e.id))
FROM emails e
WHERE e.account_id=:account
  AND (:boxes IS NULL OR EXISTS (
       SELECT 1 FROM email_mailboxes m
       WHERE (m.account_id,m.email_id)=(e.account_id,e.id)
         AND m.mailbox_id IN (SELECT value FROM json_each(:boxes))))
  AND (:text IS NULL OR e.subject LIKE :text ESCAPE '\' OR e.from_json LIKE :text ESCAPE '\')
  AND (:body IS NULL OR e.preview LIKE :body ESCAPE '\' OR e.body_text LIKE :body ESCAPE '\')
  AND (:sender IS NULL OR e.from_json LIKE :sender ESCAPE '\')
  AND (:smart_sender IS NULL OR e.from_json LIKE :smart_sender ESCAPE '\')
  AND (:recipient IS NULL OR e.to_json LIKE :recipient ESCAPE '\' OR e.cc_json LIKE :recipient ESCAPE '\')
  AND (:subject IS NULL OR e.subject LIKE :subject ESCAPE '\')
  AND (:after IS NULL OR e.received_at >= :after)
  AND (:before IS NULL OR e.received_at < :before)
  AND (:min_size <= 0 OR e.size >= :min_size)
  AND (:max_size <= 0 OR e.size < :max_size)
  AND (NOT :attachment OR e.has_attachment=1)
  AND (NOT :unread OR NOT EXISTS (
       SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id) AND k.keyword='$seen'))
  AND (NOT :read OR EXISTS (
       SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id) AND k.keyword='$seen'))
  AND (NOT :flagged OR EXISTS (
       SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id) AND k.keyword='$flagged'))
  AND (NOT :completed OR (
       EXISTS (SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id) AND k.keyword='$completed')
       AND NOT EXISTS (SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id) AND k.keyword='$flagged')))
  AND (:tags IS NULL OR EXISTS (
       SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id)
       AND k.keyword IN (SELECT value FROM json_each(:tags))))
  AND (:without IS NULL OR NOT EXISTS (
       SELECT 1 FROM email_keywords k WHERE (k.account_id,k.email_id)=(e.account_id,e.id)
       AND k.keyword IN (SELECT value FROM json_each(:without))))
  /*fts*/
ORDER BY e.received_at DESC
LIMIT :lim
