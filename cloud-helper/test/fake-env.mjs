// In-memory stand-ins for D1 and R2, shared by the Worker tests and the loopback server.
import { createHmac } from "node:crypto";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";

// D1 in memory. batch() is all-or-nothing, as D1's is.
export function fakeD1(schemaSql = readFileSync(new URL("../schema.sql", import.meta.url), "utf8")) {
  const db = new DatabaseSync(":memory:");
  db.exec(schemaSql);
  let failNextBatch = null;
  const statement = (sql, args = []) => ({
    sql,
    args,
    bind: (...a) => statement(sql, a),
    run: async () => ({ meta: { changes: Number(db.prepare(sql).run(...args).changes) } }),
    all: async () => ({ results: db.prepare(sql).all(...args) }),
    first: async () => db.prepare(sql).get(...args) ?? null,
  });
  return {
    db,
    prepare: (sql) => statement(sql),
    failNextBatch(error) {
      failNextBatch = error;
    },
    batch: async (statements) => {
      if (failNextBatch) {
        const error = failNextBatch;
        failNextBatch = null;
        throw error;
      }
      db.exec("BEGIN");
      try {
        const results = [];
        for (const s of statements) results.push(await s.run());
        db.exec("COMMIT");
        return results;
      } catch (error) {
        db.exec("ROLLBACK");
        throw error;
      }
    },
  };
}

// R2 in memory. failPut(key) -> true makes that write fail, to simulate a dropped upload.
// customMetadata is kept per key and returned by head/get, and by list when asked for, as R2 does.
export function fakeBucket({ failPut = () => false } = {}) {
  const m = new Map();
  const meta = new Map();
  const object = (key) => ({ body: m.get(key), arrayBuffer: async () => m.get(key), customMetadata: meta.get(key) });
  return {
    m,
    meta,
    put: async (key, value, options = {}) => {
      if (failPut(key)) throw new Error(`injected put failure for ${key}`);
      m.set(key, value);
      if (options.customMetadata) meta.set(key, options.customMetadata);
      else meta.delete(key);
    },
    delete: async (key) => {
      m.delete(key);
      meta.delete(key);
    },
    get: async (key) => (m.has(key) ? object(key) : null),
    head: async (key) => (m.has(key) ? object(key) : null),
    list: async ({ prefix, include = [] }) => ({
      objects: [...m.keys()]
        .filter((k) => k.startsWith(prefix))
        .map((key) => (include.includes("customMetadata") && meta.has(key)
          ? { key, customMetadata: meta.get(key) }
          : { key })),
    }),
  };
}

export function fakeEnv(extra = {}, schemaSql = undefined) {
  const DB = fakeD1(schemaSql);
  return { DB, db: DB.db, DEVICE_KEY: "master-secret", ...extra };
}

// The key a shop sends in X-Device-Key, derived as device-key.mjs does.
export const deviceKey = (env, deviceId) => createHmac("sha256", env.DEVICE_KEY).update(deviceId).digest("hex");
