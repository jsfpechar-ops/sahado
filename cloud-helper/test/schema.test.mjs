// One ordered, idempotent upgrade takes every database to the current schema: fresh, the exact
// f7fd1bd schema of the first chunked-backup release, a partly upgraded one, and a repeat run (R02).
import test from "node:test";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { readColumns, schemaProblems } from "../src/schema.js";
import { upgradeSchema } from "../src/index.js";
import { fakeBucket, fakeEnv } from "./fake-env.mjs";
import { callAs, latestBytes, nameFor, sha, uploadRestorePoint } from "./backup-client.mjs";

const LEGACY = readFileSync(new URL("./fixtures/schema-f7fd1bd.sql", import.meta.url), "utf8");
const MIGRATION_0002 = readFileSync(new URL("../migrations/0002_chunked_backups.sql", import.meta.url), "utf8");
const DEVICE = "shop-01";
const LEGACY_NAME = nameFor("production", DEVICE, "2026-12-01", "pca001");
const LEGACY_BYTES = randomBytes(2_000);

const columnsOf = (env) => readColumns(async (sql) => (await env.DB.prepare(sql).all()).results ?? []);
const schemaOf = async (env) => JSON.stringify([...(await columnsOf(env)).entries()]
  .map(([t, cols]) => [t, [...cols].sort()]).sort());

// A register database as the first chunked release left it, holding one restore point from before chunking.
function legacyEnv(schemaSql = LEGACY) {
  const bucket = fakeBucket();
  const env = fakeEnv({ BACKUPS_SHOP_01: bucket }, schemaSql);
  env.db.prepare(
    "INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at) VALUES (?, ?, ?, ?, ?)"
  ).run(DEVICE, LEGACY_NAME, LEGACY_BYTES.byteLength, sha(LEGACY_BYTES), "2026-12-01T10:00:00Z");
  bucket.m.set(`${DEVICE}/${LEGACY_NAME}`, LEGACY_BYTES);
  return { env, bucket };
}

test("a fresh database gets the complete schema, and the upgrade of it is a no-op", async () => {
  const env = fakeEnv();
  assert.deepEqual(schemaProblems(await columnsOf(env)), []);
  assert.equal((await upgradeSchema(env)).added, 0);
});

test("an empty database is brought to the same schema as schema.sql", async () => {
  const fresh = fakeEnv();
  const empty = fakeEnv({}, "");
  await upgradeSchema(empty);
  assert.equal(await schemaOf(empty), await schemaOf(fresh));
});

test("the f7fd1bd schema upgrades in place: the legacy restore point lists, downloads and is replaced cleanly", async () => {
  const { env, bucket } = legacyEnv();
  const listed = await (await callAs(env, DEVICE, "GET", "/api/backups?mode=production")).json();
  assert.deepEqual(listed.backups.map((b) => [b.name, b.install_id]), [[LEGACY_NAME, "pca001"]]);
  assert.deepEqual(await latestBytes(env), LEGACY_BYTES, "the legacy object downloads cleanly");
  assert.equal(env.db.prepare("SELECT mode, format FROM backups WHERE name = ?").get(LEGACY_NAME).mode, "production",
    "the legacy row's mode comes from its name");

  const newName = nameFor("production", DEVICE, "2026-12-27", "pcb999");
  const data = randomBytes(5_000);
  const { commit } = await uploadRestorePoint(env, { name: newName, data, partSize: 1_024 });
  assert.equal(commit.status, 200, "stage and commit succeed after the upgrade");
  assert.deepEqual(await latestBytes(env), data, "the restore point downloads byte for byte");
  const legacyStill = await callAs(env, DEVICE, "GET", "/api/backup/latest?mode=production&install=pca001");
  assert.deepEqual(Buffer.from(await legacyStill.arrayBuffer()), LEGACY_BYTES, "the other install's legacy copy survives");
  assert.ok(bucket.m.has(`${DEVICE}/${LEGACY_NAME}`));

  const manifest = await (await callAs(env, DEVICE, "GET", "/api/backup/manifest?mode=production")).json();
  assert.equal(manifest.format, "chunked");
  const part = await callAs(env, DEVICE, "GET", `/api/backup/part?upload=${manifest.upload_id}&index=0&mode=production`);
  assert.equal(part.status, 200, "a part of the new restore point downloads");
});

test("a partly upgraded database (only 0002 applied) is completed in order", async () => {
  const { env } = legacyEnv();
  env.db.exec(MIGRATION_0002);
  const listed = await (await callAs(env, DEVICE, "GET", "/api/backups?mode=production")).json();
  assert.deepEqual(listed.backups.map((b) => b.name), [LEGACY_NAME]);
  assert.deepEqual(schemaProblems(await columnsOf(env)), []);
  assert.equal(env.db.prepare("SELECT COUNT(*) AS n FROM backup_parts").get().n, 0);

  const data = randomBytes(3_000);
  assert.equal((await uploadRestorePoint(env, { name: nameFor("production", DEVICE, "2026-12-27", "pcb999"), data, partSize: 1_000 })).commit.status, 200);
  assert.deepEqual(await latestBytes(env), data);
});

test("a second run of the upgrade changes nothing and keeps the legacy rows", async () => {
  const { env } = legacyEnv();
  const first = await upgradeSchema(env);
  assert.equal(first.added > 0, true);
  const before = await schemaOf(env);
  const rows = env.db.prepare("SELECT * FROM backups ORDER BY id").all();

  assert.equal((await upgradeSchema(env)).added, 0);
  assert.equal(await schemaOf(env), before);
  assert.deepEqual(env.db.prepare("SELECT * FROM backups ORDER BY id").all(), rows);
  assert.deepEqual(await latestBytes(env), LEGACY_BYTES);
});

test("a database that cannot reach the required schema answers 503 and says what is missing", async () => {
  const env = fakeEnv({}, "CREATE TABLE health (device_id TEXT PRIMARY KEY, version TEXT);");
  const response = await callAs(env, DEVICE, "GET", "/api/backups?mode=production");
  assert.equal(response.status, 503);
  const body = await response.json();
  assert.match(body.error, /missing column health\.updated_at/);
});
