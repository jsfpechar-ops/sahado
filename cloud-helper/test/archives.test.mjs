// Yearly archives are identified by name AND content: the same bytes are a harmless retry, other
// bytes under the same name are refused with 409, and nothing is ever silently dropped (R03).
import test from "node:test";
import assert from "node:assert/strict";
import { fakeBucket, fakeEnv } from "./fake-env.mjs";
import { callAs, sha } from "./backup-client.mjs";

const NAME = "archive_production_2026.db.zip";
const setup = () => {
  const bucket = fakeBucket();
  return { env: fakeEnv({ BACKUPS_SHOP_01: bucket }), bucket };
};
const post = (env, body, name = NAME) => callAs(env, "shop-01", "POST", `/api/archive?name=${name}&mode=production`, body);
const list = async (env) => (await callAs(env, "shop-01", "GET", "/api/archives")).json();
const download = async (env, name = NAME) =>
  Buffer.from(await (await callAs(env, "shop-01", "GET", `/api/archive?name=${name}`)).arrayBuffer());

test("the same archive uploaded again is an idempotent 200 and is stored once", async () => {
  const { env, bucket } = setup();
  const first = await post(env, "2026 books");
  assert.equal(first.status, 200);
  assert.deepEqual(await first.json(), { ok: true, name: NAME, sha256: sha("2026 books") });

  const again = await post(env, "2026 books");
  assert.equal(again.status, 200);
  assert.equal((await again.json()).replay, true);
  assert.equal(bucket.m.size, 1, "no second copy");
  assert.deepEqual(await list(env), { archives: [NAME], digests: { [NAME]: sha("2026 books") } });
});

test("different content under the same name is refused with 409 and the first copy stays intact", async () => {
  const { env } = setup();
  assert.equal((await post(env, "register A books")).status, 200);

  const conflict = await post(env, "register B books");
  assert.equal(conflict.status, 409);
  assert.equal((await conflict.json()).error, "archive name already stored with different content");
  assert.equal((await post(env, "register B books")).status, 409, "a retry is refused the same way");
  assert.deepEqual(await download(env), Buffer.from("register A books"), "the stored archive is the first one, unchanged");
  assert.deepEqual(await list(env), { archives: [NAME], digests: { [NAME]: sha("register A books") } });
});

test("a 409 tells the register which digest the cloud holds, so it can show the recovery warning", async () => {
  const { env } = setup();
  await post(env, "first");
  const r = await post(env, "second");
  const body = await r.json();
  assert.equal(r.status, 409);
  assert.equal(body.sha256, sha("first"), "the stored digest is the one to compare against");
});

test("an archive stored before digests were recorded is compared by its bytes", async () => {
  const { env, bucket } = setup();
  bucket.m.set(`shop-01/archive/${NAME}`, Buffer.from("old copy"));

  assert.deepEqual(await list(env), { archives: [NAME], digests: {} }, "no digest recorded for the old archive");

  assert.equal((await post(env, "old copy")).status, 200, "identical bytes are recognised as the same archive");
  assert.equal((await post(env, "new copy")).status, 409, "different bytes are refused");
  assert.deepEqual(await download(env), Buffer.from("old copy"), "the old archive is untouched");
});
