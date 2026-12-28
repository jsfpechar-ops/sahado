// Drives the Worker the way the register does, for the tests that need whole restore points.
import { createHash, randomBytes } from "node:crypto";
import assert from "node:assert/strict";
import worker from "../src/index.js";
import { deviceKey } from "./fake-env.mjs";

export const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");
export const newUpload = () => randomBytes(12).toString("hex");
export const nameFor = (mode, device = "shop-01", day = "2026-12-22", install = "abc123") =>
  `${device}_${mode}_${day}_${install}.zip`;

export function split(bytes, size) {
  const parts = [];
  for (let i = 0; i < bytes.length; i += size) parts.push(bytes.subarray(i, i + size));
  return parts;
}

export const callAs = (env, device, method, path, body) =>
  worker.fetch(
    new Request("https://w.example" + path, {
      method,
      body,
      headers: { "X-Device-Id": device, "X-Device-Key": deviceKey(env, device) },
    }),
    env,
    {}
  );

// Stages every part, then commits the manifest, as the register does. `extra` is merged into
// the manifest (for example the snapshot coverage fields).
export async function uploadRestorePoint(env, { device = "shop-01", mode = "production", name, data, partSize, upload = newUpload(), extra = {} }) {
  const parts = [];
  for (const [index, bytes] of split(data, partSize).entries()) {
    const r = await callAs(env, device, "POST", `/api/backup/part?upload=${upload}&index=${index}&mode=${mode}&sha256=${sha(bytes)}`, bytes);
    assert.equal(r.status, 200, `part ${index} stages`);
    parts.push({ index, size: bytes.byteLength, sha256: sha(bytes) });
  }
  const manifest = {
    format_version: 1, mode, name: name ?? nameFor(mode, device), total_size: data.byteLength, sha256: sha(data), parts, ...extra,
  };
  const commit = await callAs(env, device, "POST", `/api/backup/commit?upload=${upload}&mode=${mode}`, JSON.stringify(manifest));
  return { upload, commit, manifest };
}

export async function latestBytes(env, device = "shop-01", mode = "production") {
  const r = await callAs(env, device, "GET", `/api/backup/latest?mode=${mode}`);
  assert.equal(r.status, 200, "latest restore point downloads");
  return Buffer.from(await r.arrayBuffer());
}
