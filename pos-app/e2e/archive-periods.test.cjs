// The accountant's period menu lists archived months too, and both CSV downloads
// and the resend work for them on a fresh register. The archive is a real SQLite
// file in the yearly archive format, built here from a copy of the live schema.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const zlib = require("node:zlib");
const { DatabaseSync } = require("node:sqlite");
const { startApp, openCashier } = require("./helpers.cjs");

const ARCHIVED = "2022-06";
let app, c, admin;

// One file in a zip with no compression, as the register's own archive reader expects.
function zipStore(name, data) {
  const nameBuf = Buffer.from(name);
  const crc = zlib.crc32(data);
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50, 0);
  local.writeUInt16LE(20, 4);
  local.writeUInt16LE(0x21, 12);
  local.writeUInt32LE(crc, 14);
  local.writeUInt32LE(data.length, 18);
  local.writeUInt32LE(data.length, 22);
  local.writeUInt16LE(nameBuf.length, 26);
  const central = Buffer.alloc(46);
  central.writeUInt32LE(0x02014b50, 0);
  central.writeUInt16LE(20, 4);
  central.writeUInt16LE(20, 6);
  central.writeUInt16LE(0x21, 14);
  central.writeUInt32LE(crc, 16);
  central.writeUInt32LE(data.length, 20);
  central.writeUInt32LE(data.length, 24);
  central.writeUInt16LE(nameBuf.length, 28);
  const body = Buffer.concat([local, nameBuf, data]);
  const directory = Buffer.concat([central, nameBuf]);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(1, 8);
  end.writeUInt16LE(1, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(body.length, 16);
  return Buffer.concat([body, directory, end]);
}

// A 2022 archive next to the live database: one cash sale of 1 210 Kč at 21 %.
function buildArchive(dir) {
  const copy = path.join(dir, "fixture_2022.db");
  const live = new DatabaseSync(path.join(dir, "pos_playground.db"));
  live.exec(`VACUUM INTO '${copy.replace(/'/g, "''")}'`);
  live.close();
  const db = new DatabaseSync(copy);
  db.exec("DELETE FROM eet_outbox; DELETE FROM sale_items; DELETE FROM sales;");
  db.prepare(
    `INSERT INTO sales (id, receipt_no, ts, payment_method, total_hale, zaklad21_hale, dph21_hale, osvobozeno0_hale, kh_section, is_storno)
     VALUES (9001, 9001, '2022-06-15T10:00:00+02:00', 'cash', 121000, 100000, 21000, 0, 'A.5', 0)`,
  ).run();
  db.prepare("INSERT INTO sale_items (sale_id, position, label, vat_rate, line_hale) VALUES (9001, 1, 'Tričko', 21, 121000)").run();
  db.close();
  const archiveDir = path.join(dir, "backups", "archive");
  fs.mkdirSync(archiveDir, { recursive: true });
  fs.writeFileSync(
    path.join(archiveDir, "archive_playground_2022.db.zip"),
    zipStore("pos_2022.db", fs.readFileSync(copy)),
  );
  fs.rmSync(copy);
}

// Parses the accountant's comma CSV (quoted text cells) into objects keyed by column.
function parseCsv(text) {
  const [head, ...rows] = text.replace(/^\uFEFF/, "").trim().split("\r\n");
  const keys = head.split(",");
  return rows.map((r) => {
    const cells = [...r.matchAll(/"((?:[^"]|"")*)"|([^,]+)/g)].map((m) => m[1] ?? m[2]);
    return Object.fromEntries(keys.map((k, i) => [k, cells[i]]));
  });
}

before(async () => {
  app = await startApp();
  buildArchive(app.dir);
  c = await openCashier(app);
  admin = await c.context.newPage();
  await admin.goto(app.url + "/admin");
  await admin.waitForSelector(`#resend-ym option[value="${ARCHIVED}"]`, { state: "attached" });
});
after(async () => { await c?.browser.close(); await app?.stop(); });

async function download(button) {
  await admin.selectOption("#resend-ym", ARCHIVED);
  const [d] = await Promise.all([admin.waitForEvent("download"), admin.click(button)]);
  return fs.readFileSync(await d.path(), "utf8");
}

test("the period menu lists the archived month, labelled, newest first", async () => {
  const { periods } = await app.get("/api/admin/ucetni-periods");
  const yms = periods.map((p) => p.ym);
  assert.deepEqual([...yms].sort().reverse(), yms, "newest first");
  assert.deepEqual(periods.find((p) => p.ym === ARCHIVED), { ym: ARCHIVED, archived: true });
  const option = await admin.textContent(`#resend-ym option[value="${ARCHIVED}"]`);
  assert.match(option, /archiv/);
  assert.equal(await admin.locator("#resend-ym option").count(), periods.length);
});

test("the summary and detail CSVs of an archived month download", async () => {
  const summary = parseCsv(await download("#btn-ucetni"));
  const row = summary.find((r) => r.Datum_vystaveni === "2022-06-15");
  assert.ok(row, "a daily row for the archived sale");
  assert.equal(row.Trzba_celkem_s_DPH, "1210.00");
  assert.equal(row.Zaklad_DPH_21, "1000.00");
  assert.equal(row.DPH_21, "210.00");

  const detail = parseCsv(await download("#btn-ucetni-detail"));
  const receipt = detail.find((r) => r.Cislo_dokladu === "9001");
  assert.ok(receipt, "the archived receipt, listed on its own");
  assert.equal(receipt.Trzba_celkem_s_DPH, "1210.00");
  assert.equal(receipt.Zaklad_DPH_21, "1000.00");
});

test("resend for the archived month builds its package before it fails on the missing address", async () => {
  await admin.selectOption("#resend-ym", ARCHIVED);
  await admin.click("#btn-resend");
  await admin.waitForFunction(() => document.getElementById("resend-result").textContent.length > 0);
  assert.match(await admin.textContent("#resend-result"), /Chybí e-mail účetní|doplňte e-mail pro zkoušku/);
});

