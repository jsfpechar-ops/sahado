-- Track webhook delivery so a failed webhook is retried instead of lost (P1-11b),
-- and enforce a per-device daily mail relay quota (P1-11c).
-- Reference only: src/schema.js applies these columns and tables idempotently, and
-- upgrade-d1.mjs runs them. Do not run this file by hand.
ALTER TABLE alerts ADD COLUMN notified INTEGER NOT NULL DEFAULT 0;

CREATE TABLE IF NOT EXISTS mail_quota (
  device_id TEXT NOT NULL,
  day       TEXT NOT NULL,
  sent      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (device_id, day)
);
