// Chunked restore points: protocol, atomic publish, retries, mode validation, legacy upgrade.
import test from "node:test";
import assert from "node:assert/strict";
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import worker from "../src/index.js";
import { deviceKey, fakeBucket, fakeEnv } from "./fake-env.mjs";

const DEVICE = "shop-01";
const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");
const newUpload = () => randomBytes(12).toString("hex");
const split = (bytes, size) => {
  const parts = [];
  for (let i = 0; i < bytes.length; i += size) parts.push(bytes.subarray(i, i + size));
  return parts;
};
const nameFor = (mode, device = DEVICE, day = "2026-12-22") => `${device}_${mode}_${day}_abc123.zip`;

function setup(extra = {}) {
  const env = fakeEnv({ BACKUPS_SHOP_01: fakeBucket(), BACKUPS_SHOP_02: fakeBucket(), ...extra });
  return { env, bucket: env.BACKUPS_SHOP_01 };
}

const call = (ctx, method, path, body, device = DEVICE) =>
  worker.fetch(
    new Request("https://w.example" + path, {
      method,
      body,
      headers: { "X-Device-Id": device, "X-Device-Key": deviceKey(ctx.env, device) },
    }),
    ctx.env,
    {}
  );

const stagePart = (ctx, { upload, mode, index, bytes, device = DEVICE }) =>
  call(ctx, "POST", `/api/backup/part?upload=${upload}&index=${index}&mode=${mode}&sha256=${sha(bytes)}`, bytes, device);

// Uploads a restore point the way the register does: every part, then the manifest.
async function uploadRestorePoint(ctx, { mode = "production", name = nameFor(mode), data, partSize, upload = newUpload() }) {
  const manifestParts = [];
  for (const [index, bytes] of split(data, partSize).entries()) {
    const r = await stagePart(ctx, { upload, mode, index, bytes });
    assert.equal(r.status, 200, `part ${index} stages`);
    manifestParts.push({ index, size: bytes.byteLength, sha256: sha(bytes) });
  }
  const manifest = {
    format_version: 1, mode, name, total_size: data.byteLength, sha256: sha(data), parts: manifestParts,
  };
  const commit = await call(ctx, "POST", `/api/backup/commit?upload=${upload}&mode=${mode}`, JSON.stringify(manifest));
  return { upload, commit, manifest };
}

const latestBytes = async (ctx, mode = "production") =>
  Buffer.from(await (await call(ctx, "GET", `/api/backup/latest?mode=${mode}`)).arrayBuffer());

test("a chunked restore point downloads byte for byte and lists once", async () => {
  const ctx = setup();
  const data = randomBytes(10_000);
  const { commit } = await uploadRestorePoint(ctx, { data, partSize: 4096 });
  assert.equal(commit.status, 200);
  assert.deepEqual(await latestBytes(ctx), data);

  const manifest = await (await call(ctx, "GET", "/api/backup/manifest?mode=production")).json();
  assert.equal(manifest.format, "chunked");
  assert.equal(manifest.parts.length, 3);
  assert.equal(manifest.total_size, data.byteLength);

  const part = await call(ctx, "GET", `/api/backup/part?upload=${manifest.upload_id}&index=1&mode=production`);
  assert.equal(part.headers.get("X-Part-Sha256"), manifest.parts[1].sha256);

  const list = await (await call(ctx, "GET", "/api/backups?mode=production")).json();
  assert.deepEqual(list.backups.map((b) => [b.name, b.size]), [[nameFor("production"), data.byteLength]]);
});

test("a failed commit keeps the previous restore point; the retry publishes the new one", async () => {
  const ctx = setup();
  const first = randomBytes(9_000);
  await uploadRestorePoint(ctx, { data: first, partSize: 4096 });
  const firstKeys = [...ctx.bucket.m.keys()];

  const second = randomBytes(7_000);
  const upload = newUpload();
  const halves = split(second, 4096);
  for (const [index, bytes] of halves.entries()) {
    assert.equal((await stagePart(ctx, { upload, mode: "production", index, bytes })).status, 200);
  }
  const manifest = {
    format_version: 1,
    mode: "production",
    name: nameFor("production"),
    total_size: second.byteLength,
    sha256: sha(second),
    parts: halves.map((bytes, index) => ({ index, size: bytes.byteLength, sha256: sha(bytes) })),
  };
  const commitUrl = `/api/backup/commit?upload=${upload}&mode=production`;
  ctx.env.DB.failNextBatch(new Error("power cut before commit"));
  assert.equal((await call(ctx, "POST", commitUrl, JSON.stringify(manifest))).status, 500);

  assert.deepEqual(await latestBytes(ctx), first, "the previous restore point is still served");
  for (const key of firstKeys) assert.ok(ctx.bucket.m.has(key), "its parts are not removed");

  assert.equal((await call(ctx, "POST", commitUrl, JSON.stringify(manifest))).status, 200);
  assert.deepEqual(await latestBytes(ctx), second);
  const leftovers = [...ctx.bucket.m.keys()].filter((k) => k.includes("/chunks/") && !k.includes(upload));
  assert.deepEqual(leftovers, [], "the replaced restore point's parts are removed after the commit");
});

test("retries are idempotent and reuse of an index with other bytes is refused", async () => {
  const ctx = setup();
  const data = randomBytes(5_000);
  const { upload, commit, manifest } = await uploadRestorePoint(ctx, { data, partSize: 4096 });
  assert.equal(commit.status, 200);

  const bytes = data.subarray(0, 4096);
  assert.equal((await stagePart(ctx, { upload, mode: "production", index: 0, bytes })).status, 409,
    "a committed upload takes no more parts");
  const replay = await call(ctx, "POST", `/api/backup/commit?upload=${upload}&mode=production`, JSON.stringify(manifest));
  assert.equal(replay.status, 200);
  assert.equal((await replay.json()).replay, true);

  const other = newUpload();
  assert.equal((await stagePart(ctx, { upload: other, mode: "production", index: 0, bytes })).status, 200);
  assert.equal((await stagePart(ctx, { upload: other, mode: "production", index: 0, bytes })).status, 200, "same bytes again");
  const different = data.subarray(1, 4097);
  assert.equal((await stagePart(ctx, { upload: other, mode: "production", index: 0, bytes: different })).status, 409);
});

test("a part whose bytes do not match the declared sha256 is refused", async () => {
  const ctx = setup();
  const bytes = randomBytes(1_000);
  const wrong = sha(randomBytes(1_000));
  const r = await call(ctx, "POST", `/api/backup/part?upload=${newUpload()}&index=0&mode=production&sha256=${wrong}`, bytes);
  assert.equal(r.status, 400);
  assert.equal(ctx.env.db.prepare("SELECT COUNT(*) AS n FROM backup_parts").get().n, 0);
  assert.equal(ctx.bucket.m.size, 0);
});

test("a commit is refused when the manifest does not match what was staged", async () => {
  const ctx = setup();
  const data = randomBytes(8_000);
  const upload = newUpload();
  const halves = split(data, 4096);
  for (const [index, bytes] of halves.entries()) {
    await stagePart(ctx, { upload, mode: "production", index, bytes });
  }
  const parts = halves.map((bytes, index) => ({ index, size: bytes.byteLength, sha256: sha(bytes) }));
  const manifest = (p, total = data.byteLength) => JSON.stringify({
    format_version: 1, mode: "production", name: nameFor("production"), total_size: total, sha256: sha(data), parts: p,
  });
  const commit = (body) => call(ctx, "POST", `/api/backup/commit?upload=${upload}&mode=production`, body);

  assert.equal((await commit(manifest(parts.slice(0, 1)))).status, 400, "total_size does not match the parts");
  assert.equal((await commit(JSON.stringify({ format_version: 2 }))).status, 400);
  const corrupted = parts.map((p, i) => (i === 1 ? { ...p, sha256: sha(randomBytes(4)) } : p));
  assert.equal((await commit(manifest(corrupted))).status, 409, "a part differs from its stored copy");
  assert.equal((await call(ctx, "GET", "/api/backup/latest?mode=production")).status, 404, "nothing was published");
});

test("a mode that is missing, unknown or does not match the name is refused", async () => {
  const ctx = setup();
  const data = randomBytes(100);
  assert.equal((await call(ctx, "POST", `/api/backup?name=${nameFor("production")}`, data)).status, 400, "no mode");
  assert.equal((await call(ctx, "POST", `/api/backup?name=${nameFor("production")}&mode=Production`, data)).status, 400);
  assert.equal((await call(ctx, "POST", `/api/backup?name=${nameFor("production")}&mode=playground`, data)).status, 400,
    "name says production, mode says playground");
  assert.equal((await call(ctx, "POST", `/api/backup?name=${nameFor("playground")}&mode=production`, data)).status, 400,
    "a playground name is never filed as production");
  assert.equal((await call(ctx, "GET", "/api/backup/latest")).status, 400, "reads need a mode too");
  assert.equal((await call(ctx, "GET", "/api/backups")).status, 400);

  const { commit } = await uploadRestorePoint(ctx, { mode: "production", name: nameFor("playground"), data, partSize: 64 });
  assert.equal(commit.status, 400, "a manifest name of the other mode is refused");
});

test("a device whose id contains a mode word files only under its explicit mode", async () => {
  const device = "shop-production";
  const env = fakeEnv({ BACKUPS_SHOP_PRODUCTION: fakeBucket() });
  const ctx = { env };
  const asDevice = (method, path, body) => call(ctx, method, path, body, device);
  const data = randomBytes(200);

  assert.equal((await asDevice("POST", `/api/backup?name=${nameFor("playground", device)}&mode=production`, data)).status, 400);
  assert.equal((await asDevice("POST", `/api/backup?name=${nameFor("production", device)}&mode=production`, data)).status, 200);
  assert.equal((await asDevice("GET", "/api/backup/latest?mode=playground")).status, 404);
  assert.equal((await asDevice("GET", "/api/backup/latest?mode=production")).status, 200);
});

test("a single-object upload from an older register restores and is replaced cleanly", async () => {
  const ctx = setup();
  const legacy = randomBytes(3_000);
  const name = nameFor("production");
  assert.equal((await call(ctx, "POST", `/api/backup?name=${name}&mode=production`, legacy)).status, 200);
  assert.deepEqual(await latestBytes(ctx), legacy);
  const before = await (await call(ctx, "GET", "/api/backup/manifest?mode=production")).json();
  assert.equal(before.format, "chunked");
  assert.equal(before.parts.length, 1);

  const data = randomBytes(6_000);
  const { commit } = await uploadRestorePoint(ctx, { name, data, partSize: 4096 });
  assert.equal(commit.status, 200);
  assert.deepEqual(await latestBytes(ctx), data);
  const stale = [...ctx.bucket.m.keys()].filter((k) => k.includes(before.upload_id));
  assert.deepEqual(stale, [], "the replaced upload's parts are removed");
});

test("a restore point from before chunking is served after the migration", async () => {
  const ctx = setup();
  const db = ctx.env.DB.db;
  db.exec("DROP TABLE backups; CREATE TABLE backups (id INTEGER PRIMARY KEY AUTOINCREMENT, device_id TEXT NOT NULL, name TEXT NOT NULL, size_bytes INTEGER NOT NULL, sha256 TEXT NOT NULL, uploaded_at TEXT NOT NULL);");
  const prod = randomBytes(2_000);
  const play = randomBytes(1_000);
  const prodName = nameFor("production", DEVICE, "2026-12-01");
  const playName = nameFor("playground", DEVICE, "2026-12-01");
  const oddName = `${DEVICE}_backup_from_v0.zip`;
  db.exec(`INSERT INTO devices VALUES ('${DEVICE}', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')`);
  const insert = db.prepare("INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at) VALUES (?, ?, ?, ?, ?)");
  insert.run(DEVICE, prodName, prod.byteLength, sha(prod), "2026-12-01T10:00:00Z");
  insert.run(DEVICE, playName, play.byteLength, sha(play), "2026-12-01T11:00:00Z");
  insert.run(DEVICE, oddName, 1, sha(Buffer.from("x")), "2026-12-01T12:00:00Z");
  ctx.bucket.m.set(`${DEVICE}/${prodName}`, prod);
  ctx.bucket.m.set(`${DEVICE}/${playName}`, play);

  const migration = readFileSync(new URL("../migrations/0002_chunked_backups.sql", import.meta.url), "utf8");
  db.exec(migration);
  assert.throws(() => db.exec(migration), /duplicate column/, "a second run is refused, which setup.sh tolerates");

  assert.deepEqual(await latestBytes(ctx), prod);
  assert.deepEqual(await latestBytes(ctx, "playground"), play);
  assert.equal((await (await call(ctx, "GET", "/api/backup/manifest?mode=production")).json()).format, "object");
  const listed = await (await call(ctx, "GET", "/api/backups?mode=production")).json();
  assert.deepEqual(listed.backups.map((b) => b.name), [prodName]);
  assert.equal(db.prepare("SELECT mode FROM backups WHERE name = ?").get(oddName).mode, null,
    "a name outside the device prefix stays unassigned and is offered to no mode");

  const data = randomBytes(500);
  assert.equal((await uploadRestorePoint(ctx, { name: prodName, data, partSize: 128 })).commit.status, 200);
  assert.equal(ctx.bucket.m.has(`${DEVICE}/${prodName}`), false, "the replaced legacy object is removed");
  assert.deepEqual(await latestBytes(ctx), data);
});

test("another shop cannot list, read or fetch the parts of this shop's restore point", async () => {
  const ctx = setup();
  const data = randomBytes(5_000);
  const { upload } = await uploadRestorePoint(ctx, { data, partSize: 4096 });
  const other = "shop-02";
  const asOther = (path) => call(ctx, "GET", path, undefined, other);
  assert.equal((await asOther("/api/backup/latest?mode=production")).status, 404);
  assert.equal((await asOther("/api/backup/manifest?mode=production")).status, 404);
  assert.equal((await asOther(`/api/backup/part?upload=${upload}&index=0&mode=production`)).status, 404);
  assert.deepEqual(await (await asOther("/api/backups?mode=production")).json(), { backups: [] });
});

test("an interrupted upload is not a restore point and its parts are swept after a day", async () => {
  const ctx = setup();
  const kept = randomBytes(4_000);
  await uploadRestorePoint(ctx, { data: kept, partSize: 4096 });

  const abandoned = newUpload();
  for (const [index, bytes] of split(randomBytes(12_000), 4096).slice(0, 2).entries()) {
    await stagePart(ctx, { upload: abandoned, mode: "production", index, bytes });
  }
  assert.deepEqual(await latestBytes(ctx), kept);

  ctx.env.db.exec(`UPDATE backup_parts SET uploaded_at = '2020-01-01T00:00:00Z' WHERE upload_id = '${abandoned}'`);
  const jobs = [];
  await worker.scheduled({}, ctx.env, { waitUntil: (p) => jobs.push(p) });
  await Promise.all(jobs);

  assert.equal(ctx.env.db.prepare("SELECT COUNT(*) AS n FROM backup_parts WHERE upload_id = ?").get(abandoned).n, 0);
  assert.equal([...ctx.bucket.m.keys()].some((k) => k.includes(abandoned)), false);
  assert.deepEqual(await latestBytes(ctx), kept, "the committed restore point survives the sweep");
});

test("only the newest 30 restore points of each mode are kept", async () => {
  const ctx = setup();
  for (let day = 1; day <= 31; day++) {
    const name = nameFor("production", DEVICE, `2026-11-${String(day).padStart(2, "0")}`);
    const r = await uploadRestorePoint(ctx, { name, data: randomBytes(300), partSize: 128 });
    assert.equal(r.commit.status, 200);
  }
  await uploadRestorePoint(ctx, { mode: "playground", data: randomBytes(300), partSize: 128 });
  const rows = ctx.env.db.prepare("SELECT mode, COUNT(*) AS n FROM backups GROUP BY mode ORDER BY mode").all();
  assert.deepEqual(rows.map((r) => [r.mode, Number(r.n)]), [["playground", 1], ["production", 30]]);
  const partObjects = [...ctx.bucket.m.keys()].filter((k) => k.includes("/chunks/")).length;
  const partRows = Number(ctx.env.db.prepare("SELECT COUNT(*) AS n FROM backup_parts").get().n);
  assert.equal(partObjects, partRows, "no part object is left without its row");
  assert.equal(partRows, 31 * 3, "each restore point keeps its three parts");
});

test("a commit that lands clears the backup-stale alert", async () => {
  const ctx = setup();
  await call(ctx, "GET", "/api/backups?mode=production");
  const jobs = [];
  await worker.scheduled({}, ctx.env, { waitUntil: (p) => jobs.push(p) });
  await Promise.all(jobs);
  assert.ok(ctx.env.db.prepare("SELECT 1 FROM alerts WHERE kind = 'backup_stale' AND acknowledged = 0").get());

  await uploadRestorePoint(ctx, { data: randomBytes(500), partSize: 256 });
  assert.equal(ctx.env.db.prepare("SELECT COUNT(*) AS n FROM alerts WHERE kind = 'backup_stale' AND acknowledged = 0").get().n, 0);
});

test("replacement PC uploads never prune an older installation's backups (P1-10)", async () => {
  const ctx = setup();
  const oldBytes = randomBytes(400);
  const oldName = `${DEVICE}_production_2026-10-01_oldpc01.zip`;
  const rOld = await uploadRestorePoint(ctx, { name: oldName, data: oldBytes, partSize: 200 });
  assert.equal(rOld.commit.status, 200);

  // New replacement PC uploads 32 backups of its own.
  for (let day = 1; day <= 32; day++) {
    const m = day <= 30 ? "11" : "12";
    const d = day <= 30 ? day : day - 30;
    const name = `${DEVICE}_production_2026-${m}-${String(d).padStart(2, "0")}_newpc02.zip`;
    const r = await uploadRestorePoint(ctx, { name, data: randomBytes(300), partSize: 150 });
    assert.equal(r.commit.status, 200);
  }

  // Old PC's backup must still exist and be downloadable by install filter.
  const oldRow = ctx.env.db.prepare("SELECT name FROM backups WHERE name = ?").get(oldName);
  assert.ok(oldRow, "old installation backup must survive replacement PC pruning");
  const oldLatest = await call(ctx, "GET", "/api/backup/latest?mode=production&install=oldpc01");
  assert.equal(oldLatest.status, 200);
  assert.deepEqual(Buffer.from(await oldLatest.arrayBuffer()), oldBytes);

  // New PC is still pruned to 30.
  const total = Number(ctx.env.db.prepare("SELECT COUNT(*) AS n FROM backups WHERE mode = 'production'").get().n);
  assert.equal(total, 31, "30 for newpc02 + 1 kept for oldpc01");
});

test("an older backup finishing last cannot replace a newer backup of the same name", async () => {
  const ctx = setup();
  const name = `${DEVICE}_production_2026-12-29_pc01.zip`;
  const olderBytes = Buffer.from("older-snapshot-bytes-10:00");
  const newerBytes = Buffer.from("newer-snapshot-bytes-10:05");

  // Stage older upload first (simulating slow upload started at 10:00).
  const oldUpload = "up_older_1000";
  const putOld = await stagePart(ctx, { upload: oldUpload, mode: "production", index: 0, bytes: olderBytes });
  assert.equal(putOld.status, 200);

  // Newer upload starts at 10:05 and commits first.
  const newUpload = "up_newer_1005";
  const putNew = await stagePart(ctx, { upload: newUpload, mode: "production", index: 0, bytes: newerBytes });
  assert.equal(putNew.status, 200);
  const newManifest = {
    format_version: 1,
    mode: "production",
    name,
    total_size: newerBytes.byteLength,
    sha256: sha(newerBytes),
    install_id: "pc01",
    captured_at: "2026-12-29T10:05:00Z",
    last_receipt_no: 42,
    parts: [{ index: 0, size: newerBytes.byteLength, sha256: sha(newerBytes) }],
  };
  const commitNew = await call(ctx, "POST", `/api/backup/commit?upload=${newUpload}&mode=production`, JSON.stringify(newManifest));
  assert.equal(commitNew.status, 200);

  // Older upload now finishes and tries to commit -> MUST be refused with 409.
  const oldManifest = {
    format_version: 1,
    mode: "production",
    name,
    total_size: olderBytes.byteLength,
    sha256: sha(olderBytes),
    install_id: "pc01",
    captured_at: "2026-12-29T10:00:00Z",
    last_receipt_no: 39,
    parts: [{ index: 0, size: olderBytes.byteLength, sha256: sha(olderBytes) }],
  };
  const commitOld = await call(ctx, "POST", `/api/backup/commit?upload=${oldUpload}&mode=production`, JSON.stringify(oldManifest));
  assert.equal(commitOld.status, 409, "older backup must not overwrite newer backup");

  // Newer backup remains intact and older upload's staged parts were cleaned up.
  const latest = await (await call(ctx, "GET", "/api/backup/manifest?mode=production")).json();
  assert.equal(latest.upload_id, newUpload);
  assert.equal(latest.last_receipt_no, 42);
  const staleParts = Number(
    ctx.env.db.prepare("SELECT COUNT(*) AS n FROM backup_parts WHERE upload_id = ?").get(oldUpload).n
  );
  assert.equal(staleParts, 0, "rejected older upload parts must be cleaned up");
});

test("overlapping concurrent commits cannot regress the latest restore point (no TOCTOU)", async () => {
  const ctx = setup();
  const name = `${DEVICE}_production_2026-12-29_pc01.zip`;
  const olderBytes = Buffer.from("older-overlap-39");
  const newerBytes = Buffer.from("newer-overlap-42");

  const oldUpload = "up_overlap_39";
  const newUpload = "up_overlap_42";
  assert.equal((await stagePart(ctx, { upload: oldUpload, mode: "production", index: 0, bytes: olderBytes })).status, 200);
  assert.equal((await stagePart(ctx, { upload: newUpload, mode: "production", index: 0, bytes: newerBytes })).status, 200);

  const oldManifest = {
    format_version: 1, mode: "production", name,
    total_size: olderBytes.byteLength, sha256: sha(olderBytes),
    install_id: "pc01", captured_at: "2026-12-29T10:00:00Z", last_receipt_no: 39,
    parts: [{ index: 0, size: olderBytes.byteLength, sha256: sha(olderBytes) }],
  };
  const newManifest = {
    format_version: 1, mode: "production", name,
    total_size: newerBytes.byteLength, sha256: sha(newerBytes),
    install_id: "pc01", captured_at: "2026-12-29T10:05:00Z", last_receipt_no: 42,
    parts: [{ index: 0, size: newerBytes.byteLength, sha256: sha(newerBytes) }],
  };

  // Pause the first batch() call (oldUpload) right after its pre-check SELECT,
  // let newUpload commit first, then resume oldUpload's batch().
  const origBatch = ctx.env.DB.batch.bind(ctx.env.DB);
  let releaseOld;
  let paused = false;
  ctx.env.DB.batch = async (stmts) => {
    if (!paused) {
      paused = true;
      await new Promise((r) => { releaseOld = r; });
    }
    return origBatch(stmts);
  };

  const oldPromise = call(ctx, "POST", `/api/backup/commit?upload=${oldUpload}&mode=production`, JSON.stringify(oldManifest));
  // Let oldPromise reach the paused batch() after completing its SELECT pre-check.
  while (!releaseOld) await new Promise((r) => setTimeout(r, 1));

  const newRes = await call(ctx, "POST", `/api/backup/commit?upload=${newUpload}&mode=production`, JSON.stringify(newManifest));
  assert.equal(newRes.status, 200, "newer commit must succeed");

  releaseOld();
  const oldRes = await oldPromise;
  assert.equal(oldRes.status, 409, "overlapping older commit must be rejected with 409, not overwrite 42 with 39");

  const latest = await (await call(ctx, "GET", "/api/backup/manifest?mode=production")).json();
  assert.equal(latest.upload_id, newUpload);
  assert.equal(latest.last_receipt_no, 42);
});
