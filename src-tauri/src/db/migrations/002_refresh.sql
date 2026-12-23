-- when the last refresh attempt ran (success or failure). `last_status`
-- holds 'ok' or the user-facing error of that attempt.
ALTER TABLE keys ADD COLUMN last_checked_at TEXT;
