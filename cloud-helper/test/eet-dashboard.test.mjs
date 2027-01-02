// Comprehensive dashboard tests: EET sending/receiving, Prague time, live today & MTD sales,
// hardware/backup-restore/accountant-email overview, filtering, privacy, and XSS escaping.
import test from "node:test";
import assert from "node:assert/strict";
import worker from "../src/index.js";
import { deviceKey, fakeEnv } from "./fake-env.mjs";

const postJson = (env, id, path, body) =>
  worker.fetch(
    new Request(`https://worker.test${path}`, {
      method: "POST",
      headers: {
        "X-Device-Id": id,
        "X-Device-Key": deviceKey(env, id),
        "Content-Type": "application/json",
      },
      body: JSON.stringify(body),
    }),
    env,
    {}
  );

const getDashboard = (env, query = "") =>
  worker.fetch(
    new Request(`https://worker.test/${query}`, {
      headers: { Authorization: "Basic " + btoa("admin:dash-pass") },
    }),
    env,
    {}
  );

function makeSaleCopy({
  receiptNo,
  ts,
  totalHale,
  paymentMethod = "cash",
  isQr = 0,
  dph21Hale = 0,
  dph12Hale = 0,
  isStorno = 0,
  status = "sent",
  pok = "",
  sentAt = "",
  attempts = 1,
  lastError = "",
  buyerName = "",
  itemLabel = "Item",
}) {
  return {
    receipt_no: receiptNo,
    record: {
      sales: [{
        id: receiptNo,
        receipt_no: receiptNo,
        ts,
        payment_method: paymentMethod,
        is_qr: isQr,
        total_hale: totalHale,
        dph21_hale: dph21Hale,
        dph12_hale: dph12Hale,
        is_storno: isStorno,
        pok_code: pok || null,
        buyer_name: buyerName || null,
      }],
      sale_items: [{ id: receiptNo, sale_id: receiptNo, position: 1, label: itemLabel, vat_rate: 21, line_hale: totalHale }],
      eet_outbox: [{
        id: receiptNo,
        sale_id: receiptNo,
        status,
        attempts,
        pok_code: pok || null,
        sent_at: sentAt || null,
        last_error: lastError,
        created_at: ts,
      }],
    },
  };
}

test("dashboard shows EET receiving status, POK confirmation, Prague time, and recent receipts without leaking buyer PII", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const recentSentAt = new Date(Date.now() - 5 * 60_000).toISOString();
  const winterUtc = "2027-01-02T15:13:47.000Z"; // 16:13:47 in Europe/Prague (CET, UTC+1)

  assert.equal((await postJson(env, "shop-01", "/api/health", {
    version: "0.5.6",
    mode: "production",
    health: "ok",
    outbox_pending: 0,
    outbox_retry: 0,
    outbox_waiting_for_cert: 0,
    outbox_failed: 0,
    last_pok: "POK-LIVE-43",
    cert_days_left: 280,
    statuses: [
      { key: "eet_signer", level: "ok", message: "certifikát platí 280 dní", updated_at: recentSentAt },
      { key: "eet_oldest_unconfirmed", level: "ok", message: "všechny účtenky potvrzeny", updated_at: recentSentAt },
    ],
  })).status, 200);

  assert.equal((await postJson(env, "shop-01", "/api/saleslog", {
    mode: "production",
    install: "85b86e93",
    sales: [
      makeSaleCopy({
        receiptNo: 42,
        ts: winterUtc,
        totalHale: 12500,
        paymentMethod: "cash",
        status: "sent",
        pok: "POK-LIVE-42",
        sentAt: recentSentAt,
        attempts: 1,
        buyerName: "enc:v1:never-show-this-buyer",
        itemLabel: "Secret Line Item",
      }),
      makeSaleCopy({
        receiptNo: 43,
        ts: recentSentAt,
        totalHale: -5000,
        paymentMethod: "card",
        isQr: 1,
        isStorno: 1,
        status: "sent",
        pok: "POK-LIVE-43",
        sentAt: recentSentAt,
        attempts: 1,
      }),
    ],
  })).status, 200);

  const resp = await getDashboard(env);
  assert.equal(resp.status, 200);
  const html = await resp.text();

  assert.ok(html.includes("Times are Europe/Prague (CET/CEST)."), "documents Prague local timezone");
  assert.ok(html.includes("2027-01-02 16:13:47"), "converts UTC timestamp to Europe/Prague CET (+01:00)");
  assert.ok(html.includes("EET sending &amp; receiving"), "renders EET summary heading");
  assert.ok(html.includes("Recent EET receipts"), "renders recent EET receipts heading");
  assert.ok(html.includes(">RECEIVING<"), "marks healthy confirmed shop as RECEIVING");
  assert.ok(html.includes("2 in 24h (2/2 recent)"), "shows confirmed receipt counts");
  assert.ok(html.includes("POK-LIVE-42"), "shows receipt POK code");
  assert.ok(html.includes("POK-LIVE-43"), "shows newest POK code");
  assert.ok(html.includes("sent (confirmed)"), "shows confirmed receipt status");
  assert.ok(html.includes("#42"), "shows normal receipt number");
  assert.ok(html.includes("#43 (storno)"), "labels storno receipt");
  assert.ok(html.includes(">QR<"), "labels QR payment method on receipt row");
  assert.ok(html.includes("125 Kč"), "formats positive CZK amount");
  assert.ok(html.includes("-50 Kč"), "formats negative storno CZK amount");
  assert.ok(html.includes("cert 280d left"), "shows certificate runway");
  assert.ok(html.includes("No active alerts — all shops clear"), "shows clear alerts banner when none open");
  assert.ok(!html.includes("never-show-this-buyer"), "never exposes buyer PII on dashboard");
  assert.ok(!html.includes("Secret Line Item"), "never exposes line item labels on dashboard");
});

test("dashboard shows live today sales, month-to-date totals, hardware, backup restore check, and accountant email status", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const nowIso = new Date().toISOString();
  const pragueDate = new Intl.DateTimeFormat("sv-SE", {
    timeZone: "Europe/Prague", year: "numeric", month: "2-digit", day: "2-digit",
  }).format(new Date());
  const monthPrefix = pragueDate.slice(0, 7);
  const dayNum = Number(pragueDate.slice(8, 10));
  const earlierDateInMonth = dayNum > 1 ? `${monthPrefix}-${String(dayNum - 1).padStart(2, "0")}` : null;

  await postJson(env, "shop-01", "/api/health", {
    version: "0.5.6",
    mode: "production",
    health: "ok",
    last_pok: "POK-TODAY-2",
    cert_days_left: 200,
    ram_mb: 8192,
    ram_avail_mb: 4096,
    process_rss_mb: 44,
    uptime_secs: 3600,
    statuses: [
      { key: "hw_printer", level: "ok", message: "tiskárna OK", updated_at: nowIso },
      { key: "hw_drawer", level: "ok", message: "zásuvka OK", updated_at: nowIso },
      { key: "hw_pole", level: "warn", message: "COM4 nepřipojen", updated_at: nowIso },
      { key: "backup_test", level: "ok", message: "záloha jde obnovit (42 účtenek)", updated_at: nowIso },
      { key: "last_mail", level: "ok", message: "odeslán report monthly_2026-12", updated_at: nowIso },
      { key: "mail_queue", level: "ok", message: "všechny účetní reporty odeslány", updated_at: nowIso },
      { key: "clock", level: "warn", message: "čas v počítači je mimo o 6 min", updated_at: nowIso },
    ],
  });

  if (earlierDateInMonth) {
    await postJson(env, "shop-01", "/api/sales/summary", {
      date: earlierDateInMonth,
      mode: "production",
      receipts: 10,
      gross_czk: 2000,
      cash_czk: 1200,
      card_czk: 800,
      storno_czk: 0,
      vat_czk: 347,
    });
  }

  // Two live production sales today + one playground sale today (must not count toward production totals).
  await postJson(env, "shop-01", "/api/saleslog", {
    mode: "production",
    install: "inst01",
    sales: [
      makeSaleCopy({
        receiptNo: 101, ts: nowIso, totalHale: 30000, paymentMethod: "cash",
        dph21Hale: 5200, status: "sent", pok: "POK-TODAY-1", sentAt: nowIso,
      }),
      makeSaleCopy({
        receiptNo: 102, ts: nowIso, totalHale: 20000, paymentMethod: "card", isQr: 1,
        dph12Hale: 2100, status: "sent", pok: "POK-TODAY-2", sentAt: nowIso,
      }),
    ],
  });
  await postJson(env, "shop-01", "/api/saleslog", {
    mode: "playground",
    install: "inst01",
    sales: [
      makeSaleCopy({ receiptNo: 1, ts: nowIso, totalHale: 99900, paymentMethod: "cash", status: "sent", pok: "POK-PLAY" }),
    ],
  });

  env.db.prepare(
    `INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at, mode, format, manifest_json)
     VALUES ('shop-01', 'shop-01_production_2027-01-02_inst01.zip', 26624, 'abc', ?, 'production', 'chunked', ?)`
  ).run(nowIso, JSON.stringify({ install_id: "inst01", last_receipt_no: 102 }));
  env.db.prepare(
    "INSERT INTO mail_quota (device_id, day, sent) VALUES ('shop-01', ?, 2)"
  ).run(pragueDate);

  const html = await (await getDashboard(env)).text();
  assert.ok(html.includes("Shop overview"), "renders top Shop overview table");
  assert.ok(html.includes("500 Kč"), "shows today's live gross total (300 + 200 = 500 Kč) excluding playground");
  assert.ok(!html.includes("1499 Kč"), "excludes playground sales from production today totals");
  assert.ok(html.includes("cash 300 · card 200 (QR 200) Kč"), "shows cash/card/QR split for today");
  assert.ok(html.includes("73 Kč"), "shows today's VAT total (52 + 21 = 73 Kč)");
  if (earlierDateInMonth) {
    assert.ok(html.includes("2500 Kč"), "adds finished days in month + today for month-to-date gross");
  }
  assert.ok(html.includes("display: COM4 nepřipojen"), "surfaces hardware warning in Shop overview");
  assert.ok(html.includes("restore OK"), "surfaces weekly backup restore test result in Shop overview");
  assert.ok(html.includes("26.0 KB"), "formats backup size cleanly");
  assert.ok(html.includes("#102"), "shows last receipt covered by backup manifest");
  assert.ok(html.includes("odeslán report monthly_2026-12"), "surfaces accountant email status in Shop overview");
  assert.ok(html.includes("relay: 2 sent on"), "surfaces cloud mail relay count");
  assert.ok(html.includes("čas v počítači je mimo o 6 min"), "surfaces PC clock drift warning in Shop overview");
});

test("dashboard distinguishes blocked, retrying, and waiting-for-cert EET states and filters unconfirmed receipts", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const now = new Date().toISOString();

  await postJson(env, "shop-01", "/api/health", {
    version: "0.5.6", mode: "production", health: "ok", last_pok: "POK-OK-1",
  });
  await postJson(env, "shop-01", "/api/saleslog", {
    mode: "production", install: "inst01",
    sales: [makeSaleCopy({ receiptNo: 1, ts: now, totalHale: 10000, status: "sent", pok: "POK-OK-1", sentAt: now })],
  });

  await postJson(env, "shop-02", "/api/health", {
    version: "0.5.6", mode: "production", health: "error", outbox_failed: 2,
  });
  await postJson(env, "shop-02", "/api/saleslog", {
    mode: "production", install: "inst02",
    sales: [makeSaleCopy({
      receiptNo: 7, ts: now, totalHale: 25000, status: "failed", attempts: 1,
      lastError: "EET chyba 4: Neplatny podpis SOAP zpravy",
    })],
  });

  await postJson(env, "shop-03", "/api/health", {
    version: "0.5.6", mode: "production", health: "warn", outbox_retry: 1,
  });
  await postJson(env, "shop-03", "/api/saleslog", {
    mode: "production", install: "inst03",
    sales: [makeSaleCopy({
      receiptNo: 9, ts: now, totalHale: 15050, status: "retry", attempts: 3,
      lastError: "connection timed out",
    })],
  });

  await postJson(env, "shop-05", "/api/health", {
    version: "0.5.6", mode: "production", health: "error", outbox_waiting_for_cert: 1,
  });

  const allHtml = await (await getDashboard(env)).text();
  assert.ok(allHtml.includes("BLOCKED (2 rejected)"), "surfaces rejected receipts on shop-02");
  assert.ok(allHtml.includes("failed (rejected)"), "shows failed status on receipt row");
  assert.ok(allHtml.includes("EET chyba 4: Neplatny podpis SOAP zpravy"), "shows EET rejection detail");
  assert.ok(allHtml.includes("RETRYING (1 retrying)"), "surfaces retrying queue on shop-03");
  assert.ok(allHtml.includes("connection timed out"), "shows retry error detail");
  assert.ok(allHtml.includes("150.50 Kč"), "formats fractional CZK amounts");
  assert.ok(allHtml.includes("BLOCKED (1 waiting for cert)"), "surfaces missing cert block on shop-05");

  const unconfirmedHtml = await (await getDashboard(env, "?eet=unconfirmed")).text();
  const receiptsSection = unconfirmedHtml.slice(
    unconfirmedHtml.indexOf('id="receipts"'),
    unconfirmedHtml.indexOf('id="sales"')
  );
  assert.ok(receiptsSection.includes("#7"), "unconfirmed filter keeps failed receipt");
  assert.ok(receiptsSection.includes("#9"), "unconfirmed filter keeps retrying receipt");
  assert.ok(!receiptsSection.includes("POK-OK-1"), "unconfirmed filter excludes confirmed receipts");

  const shop2Html = await (await getDashboard(env, "?device=shop-02")).text();
  const shop2Receipts = shop2Html.slice(
    shop2Html.indexOf('id="receipts"'),
    shop2Html.indexOf('id="sales"')
  );
  assert.ok(shop2Receipts.includes("#7"), "device filter keeps shop-02 receipt");
  assert.ok(!shop2Receipts.includes("#9"), "device filter excludes shop-03 receipt");
});

test("playground health pings, metrics, alerts, receipts, and backups are completely excluded from production monitoring", async (t) => {
  const grafanaCalls = [];
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    grafanaCalls.push({ url: String(url), body: init.body });
    return new Response(null, { status: 204 });
  };
  t.after(() => { globalThis.fetch = originalFetch; });

  const env = fakeEnv({
    DASHBOARD_KEY: "dash-pass",
    GRAFANA_API_KEY: "glc_test",
    GRAFANA_LOKI_URL: "https://logs.grafana.net",
    GRAFANA_OTLP_URL: "https://otlp.grafana.net/otlp",
  });
  const now = new Date().toISOString();

  // Production shop-01 reports healthy state.
  await postJson(env, "shop-01", "/api/health", {
    version: "0.5.6", mode: "production", health: "ok", last_pok: "POK-PROD-1",
    cpu_pct: 12, ram_mb: 8192, ram_avail_mb: 4000, process_rss_mb: 40, sales_today: 5,
  });
  grafanaCalls.length = 0;

  // Playground ping on shop-01 must NOT overwrite production health/metrics/alerts or forward to Grafana.
  const r1 = await postJson(env, "shop-01", "/api/health", {
    version: "0.5.6", mode: "playground", health: "error",
    outbox_failed: 9, last_pok: "POK-PLAY-OVERWRITE", sales_today: 99,
    statuses: [{ key: "last_mail", level: "ok", message: "odeslán report monthly_2026-12" }],
    recent_events: [{ ts: now, level: "error", code: "PLAY_ERR", subsystem: "eet", message: "playground boom" }],
  });
  assert.equal(r1.status, 200);
  assert.deepEqual(await r1.json(), { ok: true, skipped: "non-production" });

  // Playground-only shop-04 must NOT create any device/health/metrics/events/alerts rows.
  const r2 = await postJson(env, "shop-04", "/api/health", {
    version: "0.5.6", mode: "playground", health: "error", outbox_failed: 3, last_pok: "POK-PLAY-4",
  });
  assert.equal(r2.status, 200);
  assert.deepEqual(await r2.json(), { ok: true, skipped: "non-production" });

  assert.equal(grafanaCalls.length, 0, "playground heartbeats are never forwarded to Grafana");
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM devices WHERE device_id = 'shop-04'").get().n), 0);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_metrics").get().n), 1, "only the production metric row exists");
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_events").get().n), 0, "playground events are not recorded");
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM alerts").get().n), 0, "playground alerts are not raised");
  assert.equal(env.db.prepare("SELECT last_pok, outbox_failed FROM health WHERE device_id = 'shop-01'").get().last_pok, "POK-PROD-1");

  // Playground sales_log and playground backups stay isolated for restore, but never appear on the dashboard.
  await postJson(env, "shop-01", "/api/saleslog", {
    mode: "playground", install: "inst01",
    sales: [makeSaleCopy({ receiptNo: 777, ts: now, totalHale: 88800, status: "sent", pok: "POK-PLAY-RECEIPT", sentAt: now })],
  });
  env.db.prepare(
    `INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at, mode, format)
     VALUES ('shop-01', 'shop-01_playground_2027-01-02_inst01.zip', 12345, 'abc', ?, 'playground', 'object')`
  ).run(now);

  const html = await (await getDashboard(env)).text();
  assert.ok(html.includes("POK-PROD-1"), "keeps production POK on dashboard");
  assert.ok(!html.includes("POK-PLAY-OVERWRITE"), "playground POK never appears");
  assert.ok(!html.includes("POK-PLAY-RECEIPT"), "playground receipts never appear in Recent EET receipts");
  assert.ok(!html.includes("shop-01_playground_2027-01-02"), "playground backups never appear on dashboard");
  assert.ok(!html.includes("monthly_2026-12"), "playground mail status never overwrites production diagnostics");
  assert.ok(!html.includes("playground boom"), "playground events never appear");
});

test("dashboard escapes HTML in EET fields and tolerates malformed sales_log rows", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const now = new Date().toISOString();

  await postJson(env, "shop-01", "/api/health", {
    version: "0.5.6", mode: "production", health: "ok", last_pok: "<script>alert(1)</script>",
  });
  env.db.prepare(
    "INSERT INTO sales_log (device_id, mode, install_id, receipt_no, record, uploaded_at) VALUES (?, 'production', 'i1', 1, ?, ?)"
  ).run("shop-01", "{not-json", now);
  await postJson(env, "shop-01", "/api/saleslog", {
    mode: "production", install: "i1",
    sales: [makeSaleCopy({
      receiptNo: 2, ts: now, totalHale: 5000, status: "failed", lastError: '<img src=x onerror="x">',
    })],
  });

  const resp = await getDashboard(env);
  assert.equal(resp.status, 200);
  const html = await resp.text();
  assert.ok(!html.includes("<script>alert(1)</script>"), "escapes script tags in POK");
  assert.ok(html.includes("&lt;script&gt;alert(1)&lt;/script&gt;"), "renders escaped POK");
  assert.ok(!html.includes('<img src=x onerror="x">'), "escapes HTML in EET errors");
});

test("dashboard stays within Cloudflare D1 free-tier 50-query limit even with 10 shops", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const now = new Date().toISOString();
  for (let i = 1; i <= 10; i++) {
    const id = `shop-${String(i).padStart(2, "0")}`;
    await postJson(env, id, "/api/health", { version: "0.5.6", mode: "production", health: "ok", last_pok: `POK-${i}` });
  }
  let queries = 0;
  const origPrepare = env.DB.prepare.bind(env.DB);
  env.DB.prepare = (sql) => {
    queries++;
    return origPrepare(sql);
  };
  const resp = await getDashboard(env);
  assert.equal(resp.status, 200);
  assert.ok(queries <= 45, `expected <= 45 D1 queries for 10 shops, got ${queries}`);
});

test("cloud mail relay records recipient, subject, and time on the dashboard and preserves older quota rows", async (t) => {
  const originalFetch = globalThis.fetch;
  let nextStatus = 201;
  globalThis.fetch = async () => new Response(JSON.stringify({ id: "ok" }), { status: nextStatus });
  t.after(() => { globalThis.fetch = originalFetch; });

  const env = fakeEnv({
    DASHBOARD_KEY: "dash-pass",
    MAIL_FROM: "SAHADO POS <pokladna@seznam.cz>",
    BREVO_API_KEY: "xkeysib-test",
  });

  await postJson(env, "shop-01", "/api/health", { version: "0.5.6", mode: "production", health: "ok" });
  // Historical quota row from an earlier day before mail_log existed.
  env.db.prepare("INSERT INTO mail_quota (device_id, day, sent) VALUES ('shop-01', '2026-12-01', 1)").run();

  // Failed relay must not be logged as sent.
  nextStatus = 500;
  assert.equal((await postJson(env, "shop-01", "/api/mail/send", {
    to: "ucetni@example.cz",
    subject: "Failed <report>",
    text: "body",
  })).status, 502);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM mail_log").get().n), 0);

  // Successful relay records recipient, subject, provider, and timestamp.
  nextStatus = 201;
  assert.equal((await postJson(env, "shop-01", "/api/mail/send", {
    to: "ucetni@example.cz",
    subject: "POS měsíční balíček <2026-12>",
    text: "body",
  })).status, 200);

  const html = await (await getDashboard(env)).text();
  assert.ok(html.includes("to ucetni@example.cz"), "shows latest recipient in Shop overview");
  assert.ok(html.includes("ucetni@example.cz"), "shows recipient in Recent accountant emails");
  assert.ok(html.includes("POS měsíční balíček &lt;2026-12&gt;"), "shows escaped subject in Recent accountant emails");
  assert.ok(html.includes(">brevo<"), "shows email provider");
  assert.ok(html.includes("2026-12-01") && html.includes("before recipient logging"), "keeps earlier quota-only days");

  // Cron prunes mail_log entries older than 400 days while keeping recent entries.
  env.db.prepare(
    "INSERT INTO mail_log (device_id, recipient, subject, provider, sent_at) VALUES ('shop-01', 'old@example.cz', 'Old', 'brevo', '2020-01-01T00:00:00Z')"
  ).run();
  const jobs = [];
  await worker.scheduled({}, env, { waitUntil: (p) => jobs.push(p) });
  await Promise.all(jobs);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM mail_log WHERE recipient = 'old@example.cz'").get().n), 0);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM mail_log WHERE recipient = 'ucetni@example.cz'").get().n), 1);
});
