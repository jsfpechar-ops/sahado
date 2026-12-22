/* POS cashier UI — plain JS, no frameworks. */
const state = {
  buttons: [],
  selected: null,      // button position awaiting price
  price: "",
  cart: [],            // {position, label, vat_rate, price_czk, barcode?}
  config: null,
  pendingPay: null,
};

const $ = (id) => document.getElementById(id);

function fmtCzk(hale) {
  const sign = hale < 0 ? "-" : "";
  const a = Math.abs(hale);
  return sign + Math.floor(a / 100) + "," + String(a % 100).padStart(2, "0") + " Kč";
}

function fmtPriceInput(hale) {
  const a = Math.abs(hale);
  return Math.floor(a / 100) + "," + String(a % 100).padStart(2, "0");
}

function toast(msg, isErr) {
  const t = $("toast");
  t.textContent = msg;
  t.className = "toast" + (isErr ? " err" : "");
  setTimeout(() => t.classList.add("hidden"), 4000);
  t.classList.remove("hidden");
}

/* Fire-and-forget live update to the customer pole display (never blocks checkout). */
function updatePoleDisplay(line1, line2) {
  fetch("/api/display", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
    body: JSON.stringify({ line1, line2 }),
  }).catch(() => {});
}

async function openCashDrawer() {
  try {
    const r = await fetch("/api/drawer/open", {
      method: "POST",
      headers: { "X-Requested-With": "pos-ui" },
    });
    const d = await r.json().catch(() => ({}));
    toast(r.ok ? "Pokladní zásuvka otevřena" : (d.error || "Otevření zásuvky selhalo"), !r.ok);
  } catch (e) {
    toast("Chyba spojení s pokladnou", true);
  }
}

async function loadConfig() {
  state.config = await (await fetch("/api/config")).json();
  $("shop-name").textContent = state.config.shop.name;
  if (state.config.playground) $("banner").classList.remove("hidden");
  if (state.config.scanner_mode === "serial") startSerialScannerLoop();
}

async function loadButtons() {
  state.buttons = await (await fetch("/api/buttons")).json();
  const grid = $("grid");
  grid.innerHTML = "";
  const bcSel = $("bc-button");
  if (bcSel) bcSel.innerHTML = "";
  for (const b of state.buttons) {
    const btn = document.createElement("button");
    // N-10: build DOM nodes with textContent — never innerHTML with DB labels.
    btn.appendChild(document.createTextNode(b.label));
    const vat = document.createElement("span");
    vat.className = "vat";
    vat.textContent = `${b.vat_rate} %`;
    btn.appendChild(vat);
    btn.onclick = () => selectButton(b, btn);
    btn.dataset.pos = b.position;
    grid.appendChild(btn);

    if (bcSel) {
      const opt = document.createElement("option");
      opt.value = `${b.position}:${b.vat_rate}`;
      opt.textContent = `${b.label} (${b.vat_rate} % DPH)`;
      bcSel.appendChild(opt);
    }
  }
}

function selectButton(b, btn) {
  // GoKasa price-first flow: if the cashier already entered a price (e.g. "85"
  // or "1,5×99") on the calculator, tapping the category button IMMEDIATELY
  // adds the item to the cart with zero extra click.
  if (state.price) {
    addItemForButton(b);
    return;
  }
  // Fallback if tapped before typing a price: highlight button so typing a
  // price + Enter (or tapping the button again) still works seamlessly.
  document.querySelectorAll("#grid button").forEach((x) => x.classList.remove("selected"));
  if (btn) btn.classList.add("selected");
  state.selected = b;
  $("display-line1").textContent = `${b.label} (${b.vat_rate} %) — zadejte částku`;
}

function cartTotalHale() {
  return state.cart.reduce((s, it) => s + Math.round(parseFloat(it.price_czk.replace(",", ".")) * 100), 0);
}

function renderCart() {
  const c = $("cart");
  c.innerHTML = "";
  for (const [i, it] of state.cart.entries()) {
    const row = document.createElement("div");
    row.className = "row";
    const label = document.createElement("span");
    label.textContent = it.label;
    const price = document.createElement("span");
    price.textContent = `${it.price_czk} Kč`;
    row.appendChild(label);
    row.appendChild(price);
    const del = document.createElement("button");
    del.textContent = "✕";
    del.onclick = () => {
      state.cart.splice(i, 1);
      renderCart();
      updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
    };
    row.appendChild(del);
    c.appendChild(row);
  }
  const total = cartTotalHale();
  $("display-line2").textContent = fmtCzk(total);
  const canPay = state.cart.length > 0;
  $("btn-cash").disabled = !canPay;
  $("btn-card").disabled = !canPay;
  // B2B rule: > 10 000 Kč -> suggest IČO/DIČ
  if (total > 1000000 && !$("toggle-b2b").checked) {
    $("toggle-b2b").checked = true;
    $("b2b-fields").classList.remove("hidden");
  }
}

/* Parse either a plain amount ("125,50") or a multiplier expression ("1,5×99")
 * for measured items (fabric meters, weight, multi-packs). */
function parsePriceExpr(raw) {
  const s = String(raw || "").trim().replace(/\s+/g, "");
  if (!s) return null;
  if (s.includes("×")) {
    const parts = s.split("×");
    if (parts.length !== 2 || !parts[0] || !parts[1]) return null;
    const qty = parseFloat(parts[0].replace(",", "."));
    const unit = parseFloat(parts[1].replace(",", "."));
    if (!Number.isFinite(qty) || !Number.isFinite(unit) || qty <= 0 || unit <= 0) return null;
    const hale = Math.round(qty * unit * 100);
    if (!Number.isFinite(hale) || hale <= 0) return null;
    const qtyDisp = parts[0].replace(".", ",");
    const unitDisp = parts[1].replace(".", ",");
    return { hale, price_czk: fmtPriceInput(hale), suffix: `${qtyDisp} × ${unitDisp} Kč` };
  }
  const hale = Math.round(parseFloat(s.replace(",", ".")) * 100);
  if (!Number.isFinite(hale) || hale <= 0) return null;
  return { hale, price_czk: s.replace(".", ","), suffix: null };
}

function syncPriceInput() {
  $("price-input").value = state.price;
  const parsed = parsePriceExpr(state.price);
  const prefix = state.selected ? `${state.selected.label} · ` : "";
  if (parsed && parsed.suffix) {
    $("display-line1").textContent = `${prefix}${parsed.suffix} = ${fmtCzk(parsed.hale)}`;
  } else if (parsed) {
    $("display-line1").textContent = `${prefix}${fmtCzk(parsed.hale)} → vyberte položku`;
  } else if (state.selected) {
    $("display-line1").textContent = `${state.selected.label} (${state.selected.vat_rate} %) — zadejte částku`;
  } else {
    $("display-line1").textContent = "—";
  }
}

function appendKeypadChar(k) {
  if (k === "clear") {
    state.price = "";
    state.selected = null;
    document.querySelectorAll("#grid button").forEach((x) => x.classList.remove("selected"));
  } else if (k === "back") {
    state.price = state.price.slice(0, -1);
  } else if (k === ",") {
    const curSeg = state.price.split("×").pop() || "";
    if (!curSeg.includes(",")) state.price += curSeg ? "," : "0,";
  } else if (k === "×") {
    if (state.price && !state.price.includes("×")) state.price += "×";
  } else {
    state.price += k;
  }
  syncPriceInput();
}

document.querySelectorAll(".keys button").forEach((b) => {
  b.onclick = () => appendKeypadChar(b.dataset.k);
});

function addItemForButton(button) {
  if (!button || !state.price) return;
  // N-10: reject NaN (e.g. just "," or incomplete "1,5×") and non-positive prices.
  const parsed = parsePriceExpr(state.price);
  if (!parsed) {
    toast("Zadejte platnou částku (např. 85 nebo 1,5 × 99)", true);
    return;
  }
  const maxHale = button.typical_max_czk * 100;
  const commit = () => {
    const displayLabel = parsed.suffix
      ? `${button.label} (${parsed.suffix})`
      : button.label;
    state.cart.push({
      position: button.position,
      label: displayLabel,
      vat_rate: button.vat_rate,
      price_czk: parsed.price_czk,
      label_suffix: parsed.suffix,
    });
    state.price = "";
    state.selected = null;
    document.querySelectorAll("#grid button").forEach((x) => x.classList.remove("selected"));
    $("price-input").value = "";
    $("display-line1").textContent = displayLabel;
    renderCart();
    updatePoleDisplay(displayLabel, fmtCzk(cartTotalHale()));
  };
  if (parsed.hale > maxHale) {
    // deterministic fat-finger guardrail
    $("modal-text").textContent = `Opravdu zadat částku ${fmtCzk(parsed.hale)}?`;
    $("modal-yes").onclick = () => { $("modal").classList.add("hidden"); commit(); };
    $("modal-no").onclick = () => $("modal").classList.add("hidden");
    $("modal").classList.remove("hidden");
  } else {
    commit();
  }
}

$("toggle-b2b").onchange = (e) => {
  $("b2b-fields").classList.toggle("hidden", !e.target.checked);
};

/* --- Laser barcode scanner handling (USB HID keyboard wedge + optional serial COM) --- */
let pendingUnknownCode = null;

async function handleBarcodeScan(code) {
  const clean = String(code || "").trim();
  if (clean.length < 3) return;
  try {
    const r = await fetch(`/api/barcode/${encodeURIComponent(clean)}`);
    const d = await r.json();
    if (d.found && d.item) {
      const it = d.item;
      if (it.price_hale && it.price_hale > 0) {
        const priceStr = fmtPriceInput(it.price_hale);
        state.cart.push({
          position: it.button_position,
          label: it.label,
          vat_rate: it.vat_rate,
          price_czk: priceStr,
          barcode: it.code,
        });
        $("display-line1").textContent = it.label;
        renderCart();
        updatePoleDisplay(it.label, fmtCzk(cartTotalHale()));
        toast(`Naskenováno: ${it.label} (${priceStr} Kč)`);
      } else {
        const b = state.buttons.find((x) => x.position === it.button_position) || state.buttons[0];
        if (b) {
          const btnEl = document.querySelector(`#grid button[data-pos="${b.position}"]`);
          selectButton({ ...b, label: it.label, vat_rate: it.vat_rate }, btnEl);
        }
        toast(`Naskenováno: ${it.label} — zadejte cenu`);
      }
      return;
    }
    // Unknown barcode: open quick-assign modal so the cashier can register & add in one step.
    pendingUnknownCode = clean;
    $("bc-code").textContent = clean;
    $("bc-label").value = "";
    $("bc-price").value = "";
    $("barcode-modal").classList.remove("hidden");
    $("bc-label").focus();
  } catch (e) {
    toast("Chyba načtení čárového kódu", true);
  }
}

$("bc-cancel").onclick = () => {
  $("barcode-modal").classList.add("hidden");
  pendingUnknownCode = null;
};

$("bc-save-add").onclick = async () => {
  if (!pendingUnknownCode) return;
  const label = $("bc-label").value.trim() || `Kód ${pendingUnknownCode}`;
  const priceRaw = $("bc-price").value.trim();
  const hale = Math.round(parseFloat(priceRaw.replace(",", ".")) * 100);
  if (!Number.isFinite(hale) || hale <= 0) {
    toast("Zadejte platnou cenu v Kč", true);
    $("bc-price").focus();
    return;
  }
  const [posStr, vatStr] = ($("bc-button").value || "1:21").split(":");
  const position = parseInt(posStr, 10) || 1;
  const vat_rate = parseInt(vatStr, 10) || 0;
  const r = await fetch("/api/admin/barcodes", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
    body: JSON.stringify({
      code: pendingUnknownCode,
      label,
      vat_rate,
      price_czk: priceRaw,
      button_position: position,
    }),
  });
  const d = await r.json().catch(() => ({}));
  if (!r.ok) {
    toast(d.error || "Uložení kódu selhalo", true);
    return;
  }
  const code = pendingUnknownCode;
  pendingUnknownCode = null;
  $("barcode-modal").classList.add("hidden");
  const priceStr = fmtPriceInput(hale);
  state.cart.push({ position, label, vat_rate, price_czk: priceStr, barcode: code });
  $("display-line1").textContent = label;
  renderCart();
  updatePoleDisplay(label, fmtCzk(cartTotalHale()));
  toast(`Uloženo a přidáno: ${label} (${priceStr} Kč)`);
};

let serialScanSeq = 0;
async function startSerialScannerLoop() {
  try {
    const init = await (await fetch("/api/scanner/poll?wait_ms=0")).json();
    if (typeof init.last_seq === "number") serialScanSeq = init.last_seq;
  } catch (_) {}
  while (true) {
    try {
      const r = await fetch(`/api/scanner/poll?after=${serialScanSeq}&wait_ms=15000`);
      if (r.ok) {
        const d = await r.json();
        if (typeof d.last_seq === "number") serialScanSeq = d.last_seq;
        for (const ev of d.events || []) {
          const modalOpen = [...document.querySelectorAll(".modal")].some((m) => !m.classList.contains("hidden"));
          if (!modalOpen) handleBarcodeScan(ev.code);
        }
      } else {
        await new Promise((res) => setTimeout(res, 2000));
      }
    } catch (_) {
      await new Promise((res) => setTimeout(res, 2500));
    }
  }
}

/* --- gokasa-style payment modal: keypad total -> method -> cash denominations --- */
const DENOMS = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000]; // Kč

function openPayModal(method) {
  if (!state.cart.length) return;
  state.pendingPay = { method, received: 0 };
  $("pay-total").textContent = fmtCzk(cartTotalHale());
  $("cash-pad").classList.toggle("hidden", method !== "cash");
  $("pm-cash").classList.toggle("selected", method === "cash");
  $("pm-card").classList.toggle("selected", method === "card");
  updatePayModal();
  $("pay-modal").classList.remove("hidden");
}

function updatePayModal() {
  const total = cartTotalHale();
  const p = state.pendingPay;
  if (!p) return;
  $("received").textContent = fmtCzk(p.received);
  const ch = p.received - total;
  $("change").textContent = fmtCzk(Math.max(ch, 0));
  $("change").style.color = ch >= 0 ? "inherit" : "red";
  const ok = p.method && (p.method === "card" || p.received >= total);
  $("pay-confirm").disabled = !ok;
}

// denomination buttons
for (const d of DENOMS) {
  const b = document.createElement("button");
  b.textContent = d + " Kč";
  b.onclick = () => {
    if (!state.pendingPay) return;
    state.pendingPay.received += d * 100;
    updatePayModal();
  };
  $("denoms").appendChild(b);
}
$("pm-cash").onclick = () => { state.pendingPay.method = "cash"; $("cash-pad").classList.remove("hidden"); updatePayModal(); };
$("pm-card").onclick = () => { state.pendingPay.method = "card"; $("cash-pad").classList.add("hidden"); updatePayModal(); };
$("pay-cancel").onclick = () => { $("pay-modal").classList.add("hidden"); state.pendingPay = null; };
$("pay-confirm").onclick = () => commitSale();

let saleInFlight = false;
async function commitSale() {
  const p = state.pendingPay;
  if (!p || !state.cart.length) return;
  // N-10: double-click / double-tap must never charge twice.
  if (saleInFlight) return;
  saleInFlight = true;
  $("pay-confirm").disabled = true;
  $("btn-cash").disabled = true;
  $("btn-card").disabled = true;
  $("pay-modal").classList.add("hidden");
  const body = {
    items: state.cart.map((it) => ({
      position: it.position,
      price_czk: it.price_czk,
      barcode: it.barcode || null,
      label_suffix: it.label_suffix || null,
    })),
    payment_method: p.method,
    buyer_ico: $("toggle-b2b").checked ? $("buyer-ico").value.trim() || null : null,
    buyer_dic: $("toggle-b2b").checked ? $("buyer-dic").value.trim() || null : null,
  };
  try {
    const resp = await fetch("/api/sale", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify(body),
    });
    const data = await resp.json();
    if (!resp.ok) { toast(data.error || "Chyba prodeje", true); return; }
    // done screen with receipt preview (gokasa-style)
    lastReceiptNo = data.receipt_no;
    $("done-title").textContent = `Účtenka č. ${data.receipt_no} — ${data.pok ? "POK OK" : "EET ve frontě"}`;
    $("done-receipt").textContent = data.receipt || "";
    $("done-modal").classList.remove("hidden");
    state.cart = [];
    $("buyer-ico").value = ""; $("buyer-dic").value = "";
  } catch (e) {
    toast("Chyba spojení s pokladnou", true);
  } finally {
    saleInFlight = false;
    state.pendingPay = null;
    $("pay-confirm").disabled = false;
    renderCart();
  }
}
let lastReceiptNo = null;
async function printLast() {
  if (!lastReceiptNo) return;
  const r = await fetch(`/api/print/${lastReceiptNo}`, {
    method: "POST",
    headers: { "X-Requested-With": "pos-ui" },
  });
  const d = await r.json();
  toast(r.ok ? `Účtenka ${lastReceiptNo} odeslána na tiskárnu` : (d.error || "Tisk selhal"), !r.ok);
}
$("done-ok").onclick = () => $("done-modal").classList.add("hidden");
$("done-print").onclick = () => printLast();
$("btn-drawer").onclick = () => openCashDrawer();

// Rapid-burst HID barcode scanner detector (keeps desktop numpad typing working
// while preventing USB laser scanner digits from polluting state.price).
let scanBuf = "";
let scanFirstTs = 0;
let scanLastTs = 0;
let priceBeforeScan = "";

document.addEventListener("keydown", (e) => {
  if (e.key === "F8") { e.preventDefault(); openCashDrawer(); return; }
  if (e.key === "F9") { e.preventDefault(); printLast(); return; }
  // N-10: desktop numpad + USB barcode scanner support — only when no modal is
  // open and focus is not inside a text field (so typing IČO/DIČ or storno is safe).
  const modalOpen = [...document.querySelectorAll(".modal")].some((m) => !m.classList.contains("hidden"));
  const ae = document.activeElement;
  const inField = ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.tagName === "SELECT");
  if (modalOpen || inField) {
    scanBuf = "";
    return;
  }

  const now = performance.now();
  const scannerEnabled = !state.config || state.config.scanner_mode !== "none";

  if (scannerEnabled && (e.key === "Enter" || e.key === "Tab")) {
    const duration = now - scanFirstTs;
    const avgGap = scanBuf.length > 1 ? duration / (scanBuf.length - 1) : 999;
    if (scanBuf.length >= 6 && duration < 1000 && avgGap < 70) {
      const code = scanBuf;
      scanBuf = "";
      // Revert any digits from the scan burst that provisionally hit state.price.
      state.price = priceBeforeScan;
      $("price-input").value = state.price;
      e.preventDefault();
      handleBarcodeScan(code);
      return;
    }
    scanBuf = "";
  } else if (scannerEnabled && e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
    if (now - scanLastTs > 85) {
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
  } else if (e.key === "," || e.key === ".") {
    appendKeypadChar(",");
    e.preventDefault();
  } else if (e.key === "*" || e.key === "x" || e.key === "X") {
    appendKeypadChar("×");
    e.preventDefault();
  } else if (e.key === "Backspace") {
    scanBuf = "";
    appendKeypadChar("back");
    e.preventDefault();
  } else if (e.key === "Escape") {
    scanBuf = "";
    appendKeypadChar("clear");
    e.preventDefault();
  } else if (e.key === "Enter") {
    if (state.selected && state.price) {
      addItemForButton(state.selected);
      e.preventDefault();
    }
  }
});

$("btn-cash").onclick = () => openPayModal("cash");
$("btn-card").onclick = () => openPayModal("card");

$("btn-storno").onclick = async () => {
  $("storno-input").value = "";
  $("storno-modal").classList.remove("hidden");
  const box = $("storno-recent");
  box.textContent = "načítám poslední účtenky…";
  try {
    const d = await (await fetch("/api/receipts?limit=12")).json();
    const eligible = (d.receipts || []).filter((r) => !r.is_storno && !r.already_stornoed);
    if (!eligible.length) {
      box.textContent = "Žádné nedávné účtenky ke stornu.";
      return;
    }
    box.innerHTML = "";
    for (const r of eligible) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "storno-row";
      const time = (r.ts || "").slice(11, 16);
      const pay = r.payment_method === "card" ? "Karta" : "Hotovost";
      const items = (r.item_summary || "").slice(0, 32);
      btn.textContent = `č. ${r.receipt_no} · ${time} · ${fmtCzk(r.total_hale)} · ${pay}` + (items ? ` (${items})` : "");
      btn.onclick = () => {
        $("storno-input").value = String(r.receipt_no);
      };
      box.appendChild(btn);
    }
  } catch (e) {
    box.textContent = "Nepodařilo se načíst seznam — zadejte číslo účtenky ručně.";
  }
};
$("storno-cancel").onclick = () => $("storno-modal").classList.add("hidden");
let stornoInFlight = false;
$("storno-confirm").onclick = async () => {
  const no = parseInt($("storno-input").value, 10);
  if (!no) return;
  if (stornoInFlight) return;
  stornoInFlight = true;
  $("storno-confirm").disabled = true;
  try {
    const resp = await fetch("/api/storno", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ receipt_no: no }),
    });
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

loadConfig().then(loadButtons).then(renderCart);
