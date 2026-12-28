-- Upgrade for a D1 database created before chunked backups (format version 1).
-- Reference only: src/schema.js applies this step idempotently, in order, and
-- upgrade-d1.mjs runs it. Do not run this file by hand.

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
