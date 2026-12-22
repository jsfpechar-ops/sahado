# 03 · F03 + F04 (P1) — Scanning during payment confirms the sale; scanning after a sale loses the item

## Problem

A scanner types the code and then presses Enter. On the payment screen that Enter confirmed the sale without the new item (F03). On the "done" screen it only closed the window, so the first item of the next customer disappeared (F04). Holding Enter could also run through the whole payment.

## Result

One function, `routeScan()`, receives every scan. During payment it refuses the scan with a clear message. After a finished sale it closes the window and adds the item. A held-down Enter is ignored.

## Before you start

- Brief 02 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/web/static/app.js`

## Step 1 — make the 6 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F03
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F03 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 139 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

```bash
node --check pos-app/src/web/static/app.js
```

Expected: no output.

## Step 3 — try it

Start the app. It runs in test mode without a certificate, so nothing is sent anywhere. Its database, settings and backups are in `target/debug/`:

```bash
cargo run -p pos
```

Open <http://127.0.0.1:8080> in Chrome or Edge.

Save barcode `8590000000028`, name `Kava`, price `35` in `/admin` first.

1. Scan it, click ZAPLATIT, scan it again → payment stays open, red message, **no** sale is saved.
2. Finish the sale, and while the "Účtenka č. …" window is open scan again → window closes, `Kava` is in the new cart.
3. With an item in the cart hold Enter for 2 seconds → only the payment screen opens.

No scanner? Paste this helper into the browser console (F12), then call `scan("8590000000028")`:

```js
window.scan = async (c) => { for (const k of [...c, "Enter"]) { document.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true })); await new Promise(r => setTimeout(r, 8)); } };
```

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F03 + F04: Scanning during payment confirms the sale; scanning after a sale loses the item"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/web/static/app.js`

FIND:

`````text
function addItemForButton(button) {
  if (!button || !state.price) return;
  const parsed = parsePriceExpr(state.price);
  if (!parsed) {
    toast("Zadejte platnou částku (např. 85 nebo 1,5 × 99)", true);
`````

REPLACE WITH:

`````text
function addItemForButton(button) {
  if (!button || !state.price) return;
  if (saleInFlight) {
    toast("Počkejte, ukládám prodej — položku zadejte znovu.", true);
    return;
  }
  const parsed = parsePriceExpr(state.price);
  if (!parsed) {
    toast("Zadejte platnou částku (např. 85 nebo 1,5 × 99)", true);
`````

#### Edit 2 — `pos-app/src/web/static/app.js`

FIND:

`````text
/* --- Laser barcode scanner handling (USB HID keyboard wedge + optional serial COM) --- */
let pendingUnknownCode = null;

async function handleBarcodeScan(code) {
  const clean = String(code || "").trim();
  if (clean.length < 3) return;
`````

REPLACE WITH:

`````text
/* --- Laser barcode scanner handling (USB HID keyboard wedge + optional serial COM) --- */
let pendingUnknownCode = null;

// Single entry point for EVERY scan (USB keyboard scanner and serial scanner).
// A scan must never confirm a payment and must never disappear silently.
function routeScan(code) {
  if (saleInFlight) {
    toast("Počkejte, ukládám prodej — zboží naskenujte znovu.", true);
    return;
  }
  if (!$("pay-modal").classList.contains("hidden")) {
    toast("Zboží NEBYLO přidáno. Zavřete platbu (Esc) a naskenujte ho znovu.", true);
    return;
  }
  // The previous sale is finished: close its window and start the next customer.
  if (!$("done-modal").classList.contains("hidden")) $("done-ok").click();
  if (isAnyOverlayOpen()) {
    toast("Zboží NEBYLO přidáno. Nejdřív zavřete otevřené okno.", true);
    return;
  }
  handleBarcodeScan(code);
}

async function handleBarcodeScan(code) {
  const clean = String(code || "").trim();
  if (clean.length < 3) return;
`````

#### Edit 3 — `pos-app/src/web/static/app.js`

FIND:

`````text
        const d = await r.json();
        if (typeof d.last_seq === "number") serialScanSeq = d.last_seq;
        for (const ev of d.events || []) {
          if (!isAnyOverlayOpen()) handleBarcodeScan(ev.code);
        }
      } else {
        await new Promise((res) => setTimeout(res, 2000));
`````

REPLACE WITH:

`````text
        const d = await r.json();
        if (typeof d.last_seq === "number") serialScanSeq = d.last_seq;
        for (const ev of d.events || []) {
          routeScan(ev.code);
        }
      } else {
        await new Promise((res) => setTimeout(res, 2000));
`````

#### Edit 4 — `pos-app/src/web/static/app.js`

FIND:

`````text
let scanFirstTs = 0;
let scanLastTs = 0;
let priceBeforeScan = "";

document.addEventListener("keydown", (e) => {
  if (e.key === "F8") { e.preventDefault(); openCashDrawer(); return; }
  if (e.key === "F9") { e.preventDefault(); printLast(); return; }

  // Shortcuts inside the full-screen Payment overlay (C=Cash, K=Card, Enter=Confirm, Esc=Back)
  if (!$("pay-modal").classList.contains("hidden")) {
    if (e.key === "Escape") { $("pay-cancel").click(); e.preventDefault(); }
    else if (e.key === "c" || e.key === "C") { $("pm-cash").click(); e.preventDefault(); }
    else if (e.key === "k" || e.key === "K") { $("pm-card").click(); e.preventDefault(); }
    else if (e.key === "Enter" && !$("pay-confirm").disabled) { $("pay-confirm").click(); e.preventDefault(); }
    return;
  }
  if (!$("done-modal").classList.contains("hidden")) {
    if (e.key === "Enter" || e.key === "Escape") { $("done-ok").click(); e.preventDefault(); }
    return;
  }

  const ae = document.activeElement;
  const inField = ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.tagName === "SELECT");
  if (isAnyOverlayOpen() || inField) {
    scanBuf = "";
    return;
  }

  const now = performance.now();
  const scannerEnabled = !state.config || state.config.scanner_mode !== "none";
`````

REPLACE WITH:

`````text
let scanFirstTs = 0;
let scanLastTs = 0;
let priceBeforeScan = "";
let payMethodBeforeScan = null;

document.addEventListener("keydown", (e) => {
  // A held-down Enter must never walk through cart -> payment -> confirmed sale.
  if (e.key === "Enter" && e.repeat) { e.preventDefault(); return; }
  if (e.key === "F8") { e.preventDefault(); openCashDrawer(); return; }
  if (e.key === "F9") { e.preventDefault(); printLast(); return; }

  const payOpen = !$("pay-modal").classList.contains("hidden");
  const doneOpen = !$("done-modal").classList.contains("hidden");
  const ae = document.activeElement;
  const inField = ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.tagName === "SELECT");
  if (!payOpen && !doneOpen && (isAnyOverlayOpen() || inField)) {
    scanBuf = "";
    return;
  }

  // Scanner detection runs FIRST, also while the payment / done windows are open.
  const now = performance.now();
  const scannerEnabled = !state.config || state.config.scanner_mode !== "none";
`````

#### Edit 5 — `pos-app/src/web/static/app.js`

FIND:

`````text
    if (scanBuf.length >= 6 && duration < 1000 && avgGap < 70) {
      const code = scanBuf;
      scanBuf = "";
      state.price = priceBeforeScan;
      syncPriceInput();
      e.preventDefault();
      handleBarcodeScan(code);
      return;
    }
    scanBuf = "";
`````

REPLACE WITH:

`````text
    if (scanBuf.length >= 6 && duration < 1000 && avgGap < 70) {
      const code = scanBuf;
      scanBuf = "";
      e.preventDefault();
      state.price = priceBeforeScan;
      syncPriceInput();
      // Letters inside a barcode (C / K) may have switched the payment method.
      if (payOpen && state.pendingPay && payMethodBeforeScan) {
        state.pendingPay.method = payMethodBeforeScan;
        updatePayModal();
      }
      routeScan(code);
      return;
    }
    scanBuf = "";
`````

#### Edit 6 — `pos-app/src/web/static/app.js`

FIND:

`````text
      scanBuf = e.key;
      scanFirstTs = now;
      priceBeforeScan = state.price;
    } else {
      scanBuf += e.key;
    }
    scanLastTs = now;
  }

  if (e.key >= "0" && e.key <= "9") {
    appendKeypadChar(e.key);
    e.preventDefault();
`````

REPLACE WITH:

`````text
      scanBuf = e.key;
      scanFirstTs = now;
      priceBeforeScan = state.price;
      payMethodBeforeScan = state.pendingPay ? state.pendingPay.method : null;
    } else {
      scanBuf += e.key;
    }
    scanLastTs = now;
  }

  // Shortcuts inside the full-screen Payment overlay (C=Cash, K=Card, Enter=Confirm, Esc=Back)
  if (payOpen) {
    if (e.key === "Escape") { $("pay-cancel").click(); e.preventDefault(); }
    else if (e.key === "c" || e.key === "C") { $("pm-cash").click(); e.preventDefault(); }
    else if (e.key === "k" || e.key === "K") { $("pm-card").click(); e.preventDefault(); }
    else if (e.key === "Enter" && !$("pay-confirm").disabled) { $("pay-confirm").click(); e.preventDefault(); }
    return;
  }
  if (doneOpen) {
    if (e.key === "Enter" || e.key === "Escape") { $("done-ok").click(); e.preventDefault(); }
    return;
  }

  if (e.key >= "0" && e.key <= "9") {
    appendKeypadChar(e.key);
    e.preventDefault();
`````
