# 04 · F10 (P2) — Item removed by the cashier returns by itself

## Problem

After a failed connection the page remembers the cart. Every 10 seconds it checks the sale and, if the cart is empty, puts the remembered items back, even when the cashier removed them on purpose.

## Result

The cart is restored only once, right after the page loads. If the lost sale turns out to be saved while the next customer is being served, the new cart is kept.

## Before you start

- Brief 03 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/web/static/app.js`

## Step 1 — make the 4 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F10
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F10 --apply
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

1. Add one item. In browser DevTools → Network choose **Offline**. Pay → an error message appears.
2. Switch back to **No throttling**, remove the item with ✕, wait 15 seconds → the cart must stay empty.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F10: Item removed by the cashier returns by itself"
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
$("btn-clear-cart").onclick = () => {
  if (!state.cart.length) return;
  state.cart = [];
  clearPendingCheckout();
  renderCart();
  updatePoleDisplay("Celkem", "0,00 Kč");
};
`````

REPLACE WITH:

`````text
$("btn-clear-cart").onclick = () => {
  if (!state.cart.length) return;
  // Do NOT clear the pending checkout here: if the last sale was saved but its
  // answer got lost, the reconnect check still has to find it.
  state.cart = [];
  renderCart();
  updatePoleDisplay("Celkem", "0,00 Kč");
};
`````

#### Edit 2 — `pos-app/src/web/static/app.js`

FIND:

`````text
  $("done-modal").classList.remove("hidden");
}

async function reconcilePendingCheckout() {
  if (saleInFlight || reconcileInFlight) return;
  const pending = loadPendingCheckout();
  if (!pending) return;
`````

REPLACE WITH:

`````text
  $("done-modal").classList.remove("hidden");
}

// restoreCart = true ONLY right after the page loads. The periodic check must
// never put back items the cashier has removed in the meantime.
async function reconcilePendingCheckout(restoreCart = false) {
  if (saleInFlight || reconcileInFlight) return;
  const pending = loadPendingCheckout();
  if (!pending) return;
`````

#### Edit 3 — `pos-app/src/web/static/app.js`

FIND:

`````text
    if (!resp.ok) return;
    const data = await resp.json();
    if (data.found) {
      showCompletedSale(data, true);
      toast(`Prodej nalezen — účtenka č. ${data.receipt_no}`);
    } else if (!state.cart.length && Array.isArray(pending.cart) && pending.cart.length) {
      state.cart = pending.cart;
      if (pending.buyer_ico || pending.buyer_dic) {
        $("toggle-b2b").checked = true;
`````

REPLACE WITH:

`````text
    if (!resp.ok) return;
    const data = await resp.json();
    if (data.found) {
      const currentSig = cartSignature(state.cart, pending.buyer_ico, pending.buyer_dic);
      if (!state.cart.length || currentSig === pending.sig) {
        showCompletedSale(data, true);
      } else {
        // The cashier is already serving the next customer — keep that cart.
        setLastReceiptNo(data.receipt_no);
        clearPendingCheckout();
      }
      toast(`Předchozí prodej byl uložen — účtenka č. ${data.receipt_no}`);
    } else if (restoreCart && !state.cart.length && Array.isArray(pending.cart) && pending.cart.length) {
      state.cart = pending.cart;
      if (pending.buyer_ico || pending.buyer_dic) {
        $("toggle-b2b").checked = true;
`````

#### Edit 4 — `pos-app/src/web/static/app.js`

FIND:

`````text
  renderCart();
  syncPriceInput();
  hydrateLastReceiptNo();
  reconcilePendingCheckout();
});
`````

REPLACE WITH:

`````text
  renderCart();
  syncPriceInput();
  hydrateLastReceiptNo();
  reconcilePendingCheckout(true);
});
`````
