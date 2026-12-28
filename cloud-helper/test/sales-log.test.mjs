// Sale copies (sales_log) are kept until the same installation's restore point verifiably holds them.
import test from "node:test";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { fakeBucket, fakeEnv } from "./fake-env.mjs";
import { callAs, nameFor, uploadRestorePoint } from "./backup-client.mjs";

const DEVICE = "shop-01";
const OLD = "2020-01-01T00:00:00Z";
const setup = () => fakeEnv({ BACKUPS_SHOP_01: fakeBucket(), BACKUPS_SHOP_02: fakeBucket() });

function seed(env, install, receipts, uploadedAt = OLD) {
  const insert = env.db.prepare(
    "INSERT INTO sales_log (device_id, mode, install_id, receipt_no, record, uploaded_at) VALUES (?, 'production', ?, ?, ?, ?)"
  );
  for (const r of receipts) insert.run(DEVICE, install, r, JSON.stringify({ receipt_no: r }), uploadedAt);
}

const copies = (env, install) =>
  env.db.prepare("SELECT receipt_no FROM sales_log WHERE install_id = ? ORDER BY receipt_no").all(install)
    .map((r) => Number(r.receipt_no));

const postSales = (env, install, receipts) => callAs(env, DEVICE, "POST", "/api/saleslog", JSON.stringify({
  mode: "production",
  install,
  sales: receipts.map((r) => ({ receipt_no: r, record: { receipt_no: r } })),
}));

// What pos-app sends in the manifest: the installation, its newest receipt and when the copy was taken.
const snapshot = (install, lastReceiptNo) => ({
  install_id: install,
  captured_at: "2026-12-27T10:00:00+01:00",
  last_receipt_no: lastReceiptNo,
});

const backupOf = (env, install, lastReceiptNo, day = "2026-12-27") => uploadRestorePoint(env, {
  name: nameFor("production", DEVICE, day, install),
  data: randomBytes(300),
  partSize: 150,
  extra: snapshot(install, lastReceiptNo),
});

test("another register's backup under the same shop never prunes this register's old sale copies", async () => {
  const env = setup();
  seed(env, "pca001", [1, 2, 3]);
  assert.equal((await backupOf(env, "pcb999", 500)).commit.status, 200);

  assert.equal((await postSales(env, "pca001", [4])).status, 200);
  assert.deepEqual(copies(env, "pca001"), [1, 2, 3, 4], "no copy of the first register is pruned");
});

test("a same-register snapshot captured before a sale does not prune that sale, even if uploaded later", async () => {
  const env = setup();
  seed(env, "pca001", [1, 2, 3, 4, 5, 6]);
  // Receipt 6 was made after the snapshot (which holds receipts up to 5) and its copy is old enough
  // to be pruned by age. Only the coverage of the snapshot decides, not the upload time of either row.
  assert.equal((await backupOf(env, "pca001", 5)).commit.status, 200);

  assert.equal((await postSales(env, "pca001", [7])).status, 200);
  assert.ok(copies(env, "pca001").includes(6), "the sale made after the snapshot keeps its copy");
});

test("a same-register committed snapshot that covers old sales prunes only those covered copies", async () => {
  const env = setup();
  seed(env, "pca001", [1, 6]);
  seed(env, "pca001", [4], new Date().toISOString());
  assert.equal((await backupOf(env, "pca001", 5)).commit.status, 200);

  assert.equal((await postSales(env, "pca001", [8])).status, 200);
  assert.deepEqual(copies(env, "pca001"), [4, 6, 8],
    "receipt 1 is covered and old: pruned; 6 is not covered: kept; 4 is covered but recent: kept");
});

test("without verifiable coverage every copy is kept: no backup, a legacy object, or a manifest without coverage", async () => {
  const env = setup();
  seed(env, "pca001", [1, 2]);
  assert.equal((await postSales(env, "pca001", [3])).status, 200);
  assert.deepEqual(copies(env, "pca001"), [1, 2, 3], "no restore point yet");

  const plain = await uploadRestorePoint(env, {
    name: nameFor("production", DEVICE, "2026-12-27", "pca001"), data: randomBytes(300), partSize: 150,
    extra: { install_id: "pca001" },
  });
  assert.equal(plain.commit.status, 200);
  assert.equal((await postSales(env, "pca001", [4])).status, 200);
  assert.deepEqual(copies(env, "pca001"), [1, 2, 3, 4], "a manifest without last_receipt_no proves nothing");

  const legacyEnv = setup();
  seed(legacyEnv, "pca001", [1]);
  legacyEnv.db.prepare(
    "INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at, mode, format) VALUES (?, ?, 1, 'x', ?, 'production', 'object')"
  ).run(DEVICE, nameFor("production", DEVICE, "2026-12-01", "pca001"), "2026-12-01T10:00:00Z");
  assert.equal((await postSales(legacyEnv, "pca001", [2])).status, 200);
  assert.deepEqual(copies(legacyEnv, "pca001"), [1, 2], "a single-object restore point proves nothing");
});
