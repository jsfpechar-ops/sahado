// Dashboard EET visibility: confirms whether receipts are being sent and whether EET is receiving them.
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
        payment_method: "cash",
        total_hale: totalHale,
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

test("dashboard shows EET receiving status, POK confirmation, and recent receipts without leaking buyer PII", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const recentSentAt = new Date(Date.now() - 5 * 60_000).toISOString();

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
        ts: "2027-01-02T15:00:00+01:00",
        totalHale: 12500,
        status: "sent",
        pok: "POK-LIVE-42",
        sentAt: recentSentAt,
        attempts: 1,
        buyerName: "enc:v1:never-show-this-buyer",
        itemLabel: "Secret Line Item",
      }),
      makeSaleCopy({
        receiptNo: 43,
        ts: "2027-01-02T15:05:00+01:00",
        totalHale: -5000,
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

  assert.ok(html.includes("EET sending &amp; receiving"), "renders EET summary heading");
  assert.ok(html.includes("Recent EET receipts"), "renders recent EET receipts heading");
  assert.ok(html.includes(">RECEIVING<"), "marks healthy confirmed shop as RECEIVING");
  assert.ok(html.includes("2 in 24h (2/2 recent)"), "shows confirmed receipt counts");
  assert.ok(html.includes("POK-LIVE-42"), "shows receipt POK code");
  assert.ok(html.includes("POK-LIVE-43"), "shows newest POK code");
  assert.ok(html.includes("sent (confirmed)"), "shows confirmed receipt status");
  assert.ok(html.includes("#42"), "shows normal receipt number");
  assert.ok(html.includes("#43 (storno)"), "labels storno receipt");
  assert.ok(html.includes("125 Kč"), "formats positive CZK amount");
  assert.ok(html.includes("-50 Kč"), "formats negative storno CZK amount");
  assert.ok(html.includes("cert 280d left"), "shows certificate runway");
  assert.ok(!html.includes("never-show-this-buyer"), "never exposes buyer PII on dashboard");
  assert.ok(!html.includes("Secret Line Item"), "never exposes line item labels on dashboard");
});

test("dashboard distinguishes blocked, retrying, waiting-for-cert, and playground EET states and filters unconfirmed receipts", async () => {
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

  await postJson(env, "shop-04", "/api/health", {
    version: "0.5.6", mode: "playground", health: "ok", last_pok: "POK-PLAY-1",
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
  assert.ok(allHtml.includes("RECEIVING (test)"), "clearly marks playground mode as test EET");
  assert.ok(allHtml.includes("BLOCKED (1 waiting for cert)"), "surfaces missing cert block on shop-05");

  const unconfirmedHtml = await (await getDashboard(env, "?eet=unconfirmed")).text();
  const receiptsSection = unconfirmedHtml.slice(unconfirmedHtml.indexOf("Recent EET receipts"));
  assert.ok(receiptsSection.includes("#7"), "unconfirmed filter keeps failed receipt");
  assert.ok(receiptsSection.includes("#9"), "unconfirmed filter keeps retrying receipt");
  assert.ok(!receiptsSection.includes("POK-OK-1"), "unconfirmed filter excludes confirmed receipts");

  const shop2Html = await (await getDashboard(env, "?device=shop-02")).text();
  const shop2Receipts = shop2Html.slice(shop2Html.indexOf("Recent EET receipts"), shop2Html.indexOf("PC &amp; app performance"));
  assert.ok(shop2Receipts.includes("#7"), "device filter keeps shop-02 receipt");
  assert.ok(!shop2Receipts.includes("#9"), "device filter excludes shop-03 receipt");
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
