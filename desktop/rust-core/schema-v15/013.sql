
ALTER TABLE emails ADD COLUMN signed INTEGER NOT NULL DEFAULT 0;
UPDATE emails SET signed = 1
 WHERE body_structure IS NOT NULL AND body_structure != ''
   AND json_valid(body_structure)
   AND lower(json_extract(body_structure, '$.type')) = 'multipart/signed';
DELETE FROM sync_state WHERE data_type = 'Email';
