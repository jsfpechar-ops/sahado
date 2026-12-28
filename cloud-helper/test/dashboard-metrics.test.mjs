// The / dashboard shows each register's own newest sample, even with 10 registers reporting every
// 5 minutes (2,880 rows in 24 h), and keeps every 24 h chart series bounded (R06).
import test from "node:test";
import assert from "node:assert/strict";
import worker from "../src/index.js";
import { fakeEnv } from "./fake-env.mjs";

const REGISTERS = 10;
const SAMPLES = 288; // 24 h at one sample every 5 minutes
const STEP_MS = 5 * 60 * 1000;

test("with 10 registers at 5-minute cadence each register shows its actual newest sample", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const now = Date.now();
  const insertMetric = env.db.prepare(
    `INSERT INTO device_metrics (device_id, ts, cpu_pct, ram_total_mb, ram_avail_mb, process_rss_mb, sales_today, health_level)
     VALUES (?, ?, ?, 8192, 4096, 40, 3, 'ok')`
  );
  for (let r = 0; r < REGISTERS; r++) {
    const id = `shop-${String(r + 1).padStart(2, "0")}`;
    const seen = new Date(now).toISOString();
    env.db.prepare("INSERT INTO devices (device_id, created_at, last_seen) VALUES (?, ?, ?)").run(id, seen, seen);
    for (let s = 0; s < SAMPLES; s++) {
      const ts = new Date(now - 60_000 - (SAMPLES - 1 - s) * STEP_MS).toISOString();
      const newest = s === SAMPLES - 1;
      insertMetric.run(id, ts, newest ? 60 + r : 5);
    }
  }
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_metrics").get().n), REGISTERS * SAMPLES);

  const response = await worker.fetch(new Request("https://worker.test/", {
    headers: { Authorization: "Basic " + btoa("admin:dash-pass") },
  }), env);
  assert.equal(response.status, 200);
  const html = await response.text();

  for (let r = 0; r < REGISTERS; r++) {
    const cpu = 60 + r;
    assert.ok(html.includes(`${cpu}% (max ${cpu}%)`), `register ${r + 1} shows its newest CPU sample ${cpu}%`);
  }

  const series = [...html.matchAll(/points="([^"]*)"/g)].map((m) => m[1].trim().split(/\s+/).length);
  assert.ok(series.length > 0, "the charts are rendered");
  assert.ok(Math.max(...series) <= SAMPLES, "no chart has more than 288 points");
  assert.ok(series.includes(SAMPLES), "a full 24 h chart keeps one point per 5 minutes");
});
