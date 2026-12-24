-- Upgrade for a D1 database created before chunked backups (format version 1).
-- Run ONCE per database; setup.sh runs it and ignores "duplicate column" on re-runs:
--   wrangler d1 execute pos-helper-db --remote --file=migrations/0002_chunked_backups.sql
-- A fresh database gets these columns from schema.sql and does not need this file.

ALTER TABLE backups ADD COLUMN mode TEXT;
ALTER TABLE backups ADD COLUMN format TEXT NOT NULL DEFAULT 'object';
ALTER TABLE backups ADD COLUMN upload_id TEXT;
ALTER TABLE backups ADD COLUMN manifest_json TEXT;

-- Old rows were named "<device>_<mode>_<day>_<install>.zip" by the register. Only the
-- exact device prefix is read here; a name that does not match keeps mode NULL and is
-- not offered to any mode. Nothing else is inferred.
UPDATE backups
   SET mode = CASE
         WHEN substr(name, length(device_id) + 2, 11) = 'production_' THEN 'production'
         WHEN substr(name, length(device_id) + 2, 11) = 'playground_' THEN 'playground'
       END
 WHERE mode IS NULL
   AND substr(name, 1, length(device_id) + 1) = device_id || '_';
