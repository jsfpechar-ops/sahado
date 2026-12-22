# 12 · F12 (P2) — Storno: wrong receipt is easy to cancel, drawer stays closed

## Problem

A tap only fills in a number and the next tap cancels the receipt, without showing what it is. For a cash refund the drawer does not open, and a failed print is not reported.

## Result

Step 1 shows the receipt. Step 2 is a button with the exact amount, for example "Stornovat a vrátit 35,00 Kč v hotovosti". The drawer opens for cash refunds.

## Before you start

- Brief 11 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/web/mod.rs`
- `pos-app/src/web/static/app.js`
- `pos-app/src/web/static/index.html`

## Step 1 — make the 6 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F12
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F12 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 148 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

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

1. Make a cash sale, click Storno → the main button is grey.
2. Tap the receipt → its text appears and the button shows the amount.
3. Confirm → storno is done. In `/admin`, "šuplík otevření" goes up by 1.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F12: Storno: wrong receipt is easy to cancel, drawer stays closed"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/web/mod.rs`

FIND:

`````text
        }
    }
    let receipt = render_receipt(&s.cfg(), &sale);
    // N-6: respect printer_enabled, log failures, update the pole display.
    let mut print_failed = false;
    let mut print_error: Option<String> = None;
`````

REPLACE WITH:

`````text
        }
    }
    let receipt = render_receipt(&s.cfg(), &sale);
    // A cash refund needs the drawer, exactly like a cash sale.
    if sale.payment_method == "cash" {
        if let Err(e) = s.hardware.kick_drawer() {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("pokladní zásuvka storna {}: {e}", sale.receipt_no));
            crate::ops::set_status(&s, "hw_drawer", "warn", Some(crate::ops::Code::HwPrintFail.as_str()), &format!("zásuvka selhala: {e}"));
        }
    }
    // N-6: respect printer_enabled, log failures, update the pole display.
    let mut print_failed = false;
    let mut print_error: Option<String> = None;
`````

#### Edit 2 — `pos-app/src/web/static/app.js`

FIND:

`````text
  }
});

$("btn-storno").onclick = async () => {
  $("storno-input").value = "";
  $("storno-modal").classList.remove("hidden");
  const box = $("storno-recent");
  box.textContent = "načítám poslední účtenky…";
`````

REPLACE WITH:

`````text
  }
});

// Storno is two steps: 1) pick a receipt and SEE it, 2) confirm the exact refund.
let stornoReceiptNo = null;

function resetStornoPreview() {
  stornoReceiptNo = null;
  $("storno-preview").textContent = "";
  $("storno-preview").classList.add("hidden");
  $("storno-confirm").disabled = true;
  $("storno-confirm").textContent = "Nejdřív vyberte účtenku";
}

async function showStornoPreview(no) {
  resetStornoPreview();
  if (!no) return;
  try {
    const r = await fetch(`/api/receipts/${no}`);
    const d = await r.json();
    if (!r.ok) { toast(d.error || "Účtenka nenalezena", true); return; }
    if (d.is_storno) { toast("Tohle už je storno — nelze stornovat znovu.", true); return; }
    const cash = d.payment_method === "cash";
    const back = cash ? Math.round(d.total_hale / 100) * 100 : d.total_hale;
    $("storno-preview").textContent = d.text || "";
    $("storno-preview").classList.remove("hidden");
    $("storno-confirm").textContent = `Stornovat a vrátit ${fmtCzk(back)} ${cash ? "v hotovosti" : "na kartu"}`;
    $("storno-confirm").disabled = false;
    stornoReceiptNo = d.receipt_no;
  } catch (e) {
    toast("Chyba spojení s pokladnou", true);
  }
}
$("storno-input").oninput = () => resetStornoPreview();
$("storno-show").onclick = () => showStornoPreview(parseInt($("storno-input").value, 10));

$("btn-storno").onclick = async () => {
  $("storno-input").value = "";
  resetStornoPreview();
  $("storno-modal").classList.remove("hidden");
  const box = $("storno-recent");
  box.textContent = "načítám poslední účtenky…";
`````

#### Edit 3 — `pos-app/src/web/static/app.js`

FIND:

`````text
      btn.textContent = `č. ${r.receipt_no} · ${time} · ${fmtCzk(r.total_hale)} · ${pay}` + (items ? ` (${items})` : "");
      btn.onclick = () => {
        $("storno-input").value = String(r.receipt_no);
      };
      box.appendChild(btn);
    }
`````

REPLACE WITH:

`````text
      btn.textContent = `č. ${r.receipt_no} · ${time} · ${fmtCzk(r.total_hale)} · ${pay}` + (items ? ` (${items})` : "");
      btn.onclick = () => {
        $("storno-input").value = String(r.receipt_no);
        showStornoPreview(r.receipt_no);
      };
      box.appendChild(btn);
    }
`````

#### Edit 4 — `pos-app/src/web/static/app.js`

FIND:

`````text
$("storno-cancel").onclick = () => $("storno-modal").classList.add("hidden");
let stornoInFlight = false;
$("storno-confirm").onclick = async () => {
  const no = parseInt($("storno-input").value, 10);
  if (!no) return;
  if (stornoInFlight) return;
  stornoInFlight = true;
`````

REPLACE WITH:

`````text
$("storno-cancel").onclick = () => $("storno-modal").classList.add("hidden");
let stornoInFlight = false;
$("storno-confirm").onclick = async () => {
  const no = stornoReceiptNo;
  if (!no) return;
  if (stornoInFlight) return;
  stornoInFlight = true;
`````

#### Edit 5 — `pos-app/src/web/static/app.js`

FIND:

`````text
    const data = await resp.json();
    $("storno-modal").classList.add("hidden");
    if (!resp.ok) { toast(data.error || "Storno selhalo", true); return; }
    toast(`Storno účtenky ${data.storno_of} → nová č. ${data.receipt_no}`);
  } catch (e) {
    toast("Chyba spojení s pokladnou", true);
  } finally {
    stornoInFlight = false;
    $("storno-confirm").disabled = false;
  }
};
`````

REPLACE WITH:

`````text
    const data = await resp.json();
    $("storno-modal").classList.add("hidden");
    if (!resp.ok) { toast(data.error || "Storno selhalo", true); return; }
    toast(`Storno účtenky ${data.storno_of} hotovo — doklad č. ${data.receipt_no}`);
    setLastReceiptNo(data.receipt_no);
    if (data.print_failed) setFailedPrintBanner(data.receipt_no);
  } catch (e) {
    toast("Chyba spojení s pokladnou", true);
  } finally {
    stornoInFlight = false;
    resetStornoPreview();
  }
};
`````

#### Edit 6 — `pos-app/src/web/static/index.html`

FIND:

`````text
    <p class="muted">Vyberte z posledních účtenek nebo zadejte číslo ručně:</p>
    <div id="storno-recent" class="storno-recent muted">načítám…</div>
    <input id="storno-input" inputmode="numeric" placeholder="č. účtenky">
    <div class="modal-actions">
      <button id="storno-confirm" class="primary">Stornovat</button>
      <button id="storno-cancel" class="ghost">Zrušit</button>
    </div>
  </div>
`````

REPLACE WITH:

`````text
    <p class="muted">Vyberte z posledních účtenek nebo zadejte číslo ručně:</p>
    <div id="storno-recent" class="storno-recent muted">načítám…</div>
    <input id="storno-input" inputmode="numeric" placeholder="č. účtenky">
    <button id="storno-show" type="button" class="ghost">Zobrazit účtenku</button>
    <pre id="storno-preview" class="receipt-preview hidden"></pre>
    <div class="modal-actions">
      <button id="storno-confirm" class="primary" disabled>Nejdřív vyberte účtenku</button>
      <button id="storno-cancel" class="ghost">Zrušit</button>
    </div>
  </div>
`````
