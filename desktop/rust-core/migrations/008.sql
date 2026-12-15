
ALTER TABLE calendars ADD COLUMN default_alerts_with_time    TEXT NOT NULL DEFAULT '';
ALTER TABLE calendars ADD COLUMN default_alerts_without_time TEXT NOT NULL DEFAULT '';
