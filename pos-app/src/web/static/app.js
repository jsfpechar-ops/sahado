/* POS cashier UI — GoKasa-style price-first calculator + split-screen checkout.
 * Plain JS, zero frameworks, safe DOM textContent everywhere. */
const state = {
  buttons: [],
  selected: null,      // optional fallback if cashier tapped category before price
  price: "",
  cart: [],            // {position, label, vat_rate, price_czk, barcode?, label_suffix?}
  config: null,
  firstGroup: "",
  group: "",           // goods group shown on the grid; "" = goods without a group
  pendingPay: null,    // {method: "cash"|"card", received: hale}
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

let toastTimer = null;
function toast(msg, isErr) {
  const t = $("toast");
  t.textContent = msg;
  t.className = "toast" + (isErr ? " err" : "");
  clearTimeout(toastTimer); // an older message must not hide this one early
  toastTimer = setTimeout(() => t.classList.add("hidden"), isErr ? 7000 : 4000);
  t.classList.remove("hidden");
}

function updateClock() {
  const el = $("pos-clock");
  if (!el) return;
  const now = new Date();
  el.textContent =
    String(now.getHours()).padStart(2, "0") + ":" + String(now.getMinutes()).padStart(2, "0");
}
updateClock();
setInterval(updateClock, 15000);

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
    toast(r.ok ? "Pokladní zásuvka otevřena" : "Zásuvka se neotevřela. Zkontrolujte kabel, nebo ji otevřete klíčem.", !r.ok);
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  }
}

function renderPrinterToggle() {
  const btn = $("btn-printer-toggle");
  const lbl = $("printer-toggle-lbl");
  if (!btn || !state.config) return;
  const on = state.config.printer_enabled !== false;
  btn.classList.toggle("on", on);
  btn.classList.toggle("off", !on);
  lbl.textContent = on ? "Tisk ZAP" : "Tisk VYP";
  btn.title = on
    ? "Automatický tisk účtenek: ZAPNUTO (kliknutím vypnete)"
    : "Automatický tisk účtenek: VYPNUTO — tisk jen na [F9] (kliknutím zapnete)";
}

async function togglePrinter() {
  if (!state.config) return;
  const next = state.config.printer_enabled === false;
  try {
    const r = await fetch("/api/printer/toggle", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ enabled: next }),
    });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) { toast(d.error || "Přepnutí tisku selhalo", true); return; }
    state.config.printer_enabled = !!d.printer_enabled;
    renderPrinterToggle();
    toast(state.config.printer_enabled ? "Automatický tisk účtenek ZAPNUT" : "Automatický tisk účtenek VYPNUT (tisk jen na F9)");
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  }
}

function showBanner() {
  $("banner").classList.remove("hidden");
  document.body.classList.add("has-banner"); // windows then open below it
}

async function loadConfig() {
  state.config = await (await fetch("/api/config")).json();
  $("shop-name").textContent = state.config.shop.name;
  if (state.config.playground) showBanner();
  if (state.config.settings_lost) {
    $("banner").textContent = "NEPRODÁVEJTE: nastavení pokladny je poškozené. Zavolejte technika.";
    showBanner();
  }
  renderPrinterToggle();
  if (state.config.scanner_mode === "serial") startSerialScannerLoop();
}

function vatAccentClass(rate) {
  if (rate === 0) return "vat-exempt";
  if (rate <= 15) return "vat-reduced";
  return "vat-basic";
}

async function loadButtons() {
  state.buttons = await (await fetch("/api/buttons")).json();
  // Groups the shop has made, goods without one last. No groups = one page.
  const groups = [...new Set(state.buttons.map((b) => b.group))].sort((a, b) => !a - !b);
  const nav = $("groups");
  nav.innerHTML = "";
  for (const g of groups) {
    const tab = document.createElement("button");
    tab.type = "button";
    tab.className = "drawer-icon-btn";
    tab.textContent = g || "Ostatní";
    tab.dataset.group = g;
    tab.onclick = () => showGroup(g);
    nav.appendChild(tab);
  }
  nav.classList.toggle("hidden", groups.length < 2);

  const bcSel = $("bc-button");
  bcSel.innerHTML = "";
  for (const b of state.buttons) {
    const opt = document.createElement("option");
    opt.value = `${b.position}:${b.vat_rate}`;
    opt.textContent = `${b.label} (${b.vat_rate} % DPH)`;
    bcSel.appendChild(opt);
  }
  state.firstGroup = groups[0];
  showFirstGroup();
}

function showGroup(group) {
  state.group = group;
  document.querySelectorAll("#groups button").forEach((t) => t.classList.toggle("on", t.dataset.group === group));
  const grid = $("grid");
  grid.innerHTML = "";
  for (const b of state.buttons.filter((x) => x.group === group)) {
    const btn = document.createElement("button");
    btn.className = "sku-tile " + vatAccentClass(b.vat_rate);
    btn.classList.toggle("selected", !!state.selected && state.selected.position === b.position);
    const badge = document.createElement("span");
    badge.className = "sku-vat";
    badge.textContent = `${b.vat_rate} %`;
    const lbl = document.createElement("span");
    lbl.className = "sku-lbl";
    lbl.textContent = b.label;
    btn.appendChild(badge);
    btn.appendChild(lbl);
    btn.onclick = () => {
      // Scanned goods waiting for a price keep their own name and VAT rate.
      const sel = state.selected;
      selectButton(sel && sel.barcode && sel.position === b.position ? sel : b);
    };
    btn.dataset.pos = b.position;
    grid.appendChild(btn);
  }
}

function showFirstGroup() {
  showGroup(state.firstGroup);
}

function selectButton(b) {
  // GoKasa price-first flow: type "85" (or "1,5×99") then tap the SKU button
  // -> immediately added to cart with zero extra click.
  if (state.price) {
    addItemForButton(b);
    return;
  }
  state.selected = b;
  const shown = state.buttons.find((x) => x.position === b.position);
  showGroup(shown ? shown.group : state.group);
  syncPriceInput();
}

// A price typed but not given to any goods would silently get lost.
function priceIsWaiting() {
  if (!state.price) return false;
  toast(`Cena ${state.price} Kč ještě nemá zboží. Klikněte na zboží, nebo na C.`, true);
  return true;
}

// Small question with two buttons. Enter never answers it: scanners send Enter.
function ask(text, yes, no, onYes) {
  if (document.activeElement) document.activeElement.blur();
  $("modal-text").textContent = text;
  $("modal-yes").textContent = yes;
  $("modal-no").textContent = no;
  $("modal-yes").onclick = () => { $("modal").classList.add("hidden"); onYes(); };
  $("modal-no").onclick = () => $("modal").classList.add("hidden");
  $("modal").classList.remove("hidden");
}

function cartTotalHale() {
  return state.cart.reduce((s, it) => s + Math.round(parseFloat(it.price_czk.replace(",", ".")) * 100), 0);
}

// Amount the customer really pays: cash is rounded to whole koruna, card is
// exact. Must match cash_rounding_hale() in src/vat.rs.
function payableHale(method) {
  const total = cartTotalHale();
  return method === "cash" ? Math.round(total / 100) * 100 : total;
}

function fmtItemCount(n) {
  if (n === 1) return "1 položka";
  if (n >= 2 && n <= 4) return `${n} položky`;
  return `${n} položek`;
}

function renderCart() {
  const c = $("cart");
  c.innerHTML = "";
  $("btn-park").disabled = !state.cart.length;
  if (!state.cart.length) {
    const empty = document.createElement("div");
    empty.className = "cart-empty";
    empty.textContent = "Napište cenu a klikněte na zboží, nebo zboží pípněte čtečkou";
    c.appendChild(empty);
  } else {
    for (const [i, it] of state.cart.entries()) {
      const row = document.createElement("div");
      row.className = "row";
      const left = document.createElement("div");
      left.className = "row-left";
      const label = document.createElement("span");
      label.className = "row-label";
      label.textContent = it.label;
      const vat = document.createElement("span");
      vat.className = "row-vat";
      vat.textContent = `${it.vat_rate}%`;
      left.appendChild(label);
      left.appendChild(vat);
      row.appendChild(left);

      const right = document.createElement("div");
      right.className = "row-right";
      const price = document.createElement("span");
      price.className = "row-price";
      price.textContent = `${it.price_czk} Kč`;
      const del = document.createElement("button");
      del.className = "row-del";
      del.textContent = "✕";
      del.onclick = () => {
        state.cart.splice(i, 1);
        renderCart();
        updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
      };
      right.appendChild(price);
      right.appendChild(del);
      row.appendChild(right);
      c.appendChild(row);
    }
  }
  c.scrollTop = c.scrollHeight; // the newest item is always in sight
  const total = cartTotalHale();
  const formatted = fmtCzk(total);
  $("display-line2").textContent = formatted;
  $("pay-bar-total").textContent = formatted;
  $("item-count").textContent = fmtItemCount(state.cart.length);
  $("btn-pay").disabled = state.cart.length === 0;
  if (total <= FULL_DOCUMENT_LIMIT_HALE) documentChoice = null;
}

/* --- Buyer details + the "over 10 000 Kč" question --- */
// Over this amount a tax document needs the buyer's name and address.
const FULL_DOCUMENT_LIMIT_HALE = 1000000;
let documentChoice = null; // null = not asked yet | "firm" | "receipt"

const BUYER_FIELDS = { buyer_ico: "buyer-ico", buyer_dic: "buyer-dic", buyer_name: "buyer-name", buyer_address: "buyer-address" };

function getBuyer() {
  const on = $("toggle-b2b").checked;
  const out = {};
  for (const [key, id] of Object.entries(BUYER_FIELDS)) out[key] = (on && $(id).value.trim()) || null;
  return out;
}

function setBuyer(buyer) {
  const any = Object.keys(BUYER_FIELDS).some((k) => buyer && buyer[k]);
  for (const [key, id] of Object.entries(BUYER_FIELDS)) $(id).value = (buyer && buyer[key]) || "";
  showBuyerFields(any);
}

function showBuyerFields(on) {
  $("toggle-b2b").checked = on;
  $("b2b-fields").classList.toggle("hidden", !on);
}

// Returns true when payment may continue.
function documentTypeDecided() {
  if (cartTotalHale() <= FULL_DOCUMENT_LIMIT_HALE) return true;
  if ($("toggle-b2b").checked) documentChoice = "firm";
  if (!documentChoice) {
    $("firm-modal").classList.remove("hidden");
    return false;
  }
  if (documentChoice === "firm") {
    const b = getBuyer();
    if (!b.buyer_name || !b.buyer_address) {
      toast("Zadejte IČO a stiskněte „Načíst z ARES“, nebo vyplňte název a sídlo.", true);
      $(b.buyer_ico ? "buyer-name" : "buyer-ico").focus();
      return false;
    }
  }
  return true;
}

$("firm-yes").onclick = () => {
  $("firm-modal").classList.add("hidden");
  documentChoice = "firm";
  showBuyerFields(true);
  $("buyer-ico").focus();
};
$("firm-no").onclick = () => {
  $("firm-modal").classList.add("hidden");
  setBuyer(null);
  documentChoice = "receipt";
  openPayModal("cash");
};

async function loadFromAres() {
  const ico = $("buyer-ico").value.trim();
  if (!ico) { $("buyer-ico").focus(); return; }
  $("btn-ares").disabled = true;
  $("btn-ares").textContent = "Načítám…";
  try {
    const r = await fetch(`/api/ares/${encodeURIComponent(ico)}`);
    const d = await r.json();
    if (!r.ok) { toast(d.error || "ARES teď neodpovídá. Vyplňte údaje ručně.", true); return; }
    const c = d.company;
    setBuyer({ buyer_ico: c.ico, buyer_dic: c.dic, buyer_name: c.name, buyer_address: c.address });
    if (c.ended) toast("POZOR: tato firma podle ARES už zanikla.", true);
    $("buyer-ico").blur();
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  } finally {
    $("btn-ares").disabled = false;
    $("btn-ares").textContent = "Načíst z ARES";
  }
}
$("btn-ares").onclick = () => loadFromAres();
$("buyer-ico").onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); loadFromAres(); } };
// Another IČO means another company: never keep the previous one's details.
$("buyer-ico").oninput = () => { for (const id of ["buyer-name", "buyer-address", "buyer-dic"]) $(id).value = ""; };

$("btn-clear-cart").onclick = () => {
  if (!state.cart.length) return;
  ask(`Smazat celý nákup za ${fmtCzk(cartTotalHale())}?`, "Ano, smazat", "Ne, nechat", emptyCart);
};

function emptyCart() {
  // Do NOT clear the pending checkout here: if the last sale was saved but its
  // answer got lost, the reconnect check still has to find it.
  state.cart = [];
  setBuyer(null);
  renderCart();
  updatePoleDisplay("Celkem", "0,00 Kč");
}

/* --- Orders put aside ("Odložit"): kept in this browser, also after a restart --- */
function loadParked() {
  try {
    const list = JSON.parse(localStorage.getItem("pos_parked") || "[]");
    return Array.isArray(list) ? list.filter((o) => o && Array.isArray(o.cart) && o.cart.length) : [];
  } catch (e) { return []; }
}

function saveParked(list) {
  try { localStorage.setItem("pos_parked", JSON.stringify(list)); } catch (e) { return false; }
  renderParkedButton();
  return true;
}

function renderParkedButton() {
  const n = loadParked().length;
  $("btn-parked").textContent = `Odložené (${n})`;
  $("btn-parked").classList.toggle("hidden", !n);
}

function parkCart() {
  // The key of an unanswered payment travels with the order. If that payment was
  // in fact saved, paying the order again can never save it twice.
  const pending = loadPendingCheckout();
  const own = pending && pending.sig === cartSignature(state.cart, pending) ? pending : null;
  if (!saveParked([...loadParked(), { ts: Date.now(), cart: state.cart, pending: own }])) {
    toast("Nákup se nepodařilo odložit. Dokončete ho teď.", true);
    return false;
  }
  if (own) clearPendingCheckout();
  emptyCart();
  return true;
}

$("btn-park").onclick = () => {
  if (!state.cart.length || saleInFlight || priceIsWaiting()) return;
  if (parkCart()) toast("Nákup je odložený. Najdete ho pod tlačítkem Odložené.");
};

$("btn-parked").onclick = () => {
  if (saleInFlight || priceIsWaiting()) return;
  renderParkedList();
  $("parked-modal").classList.remove("hidden");
};
$("parked-close").onclick = () => $("parked-modal").classList.add("hidden");

function renderParkedList() {
  const box = $("parked-list");
  box.innerHTML = "";
  for (const order of loadParked()) {
    const at = new Date(order.ts);
    const today = at.toDateString() === new Date().toDateString();
    const time = `${today ? "" : `${at.getDate()}. ${at.getMonth() + 1}. `}${at.getHours()}:${String(at.getMinutes()).padStart(2, "0")}`;
    const total = order.cart.reduce((s, it) => s + Math.round(parseFloat(it.price_czk.replace(",", ".")) * 100), 0);
    const row = document.createElement("div");
    row.className = "parked-row";
    const open = document.createElement("button");
    open.type = "button";
    open.className = "storno-row";
    open.textContent = `${time} · ${fmtCzk(total)} · ${order.cart.map((it) => it.label).join(", ")}`;
    open.onclick = () => openParked(order.ts);
    const del = document.createElement("button");
    del.type = "button";
    del.className = "row-del";
    del.textContent = "✕";
    del.setAttribute("aria-label", `Smazat odložený nákup z ${time}`);
    del.onclick = () => {
      $("parked-modal").classList.add("hidden");
      ask(`Smazat odložený nákup za ${fmtCzk(total)}?`, "Ano, smazat", "Ne, nechat",
        () => saveParked(loadParked().filter((o) => o.ts !== order.ts)));
    };
    row.append(open, del);
    box.appendChild(row);
  }
}

function openParked(ts) {
  const order = loadParked().find((o) => o.ts === ts);
  $("parked-modal").classList.add("hidden");
  if (!order) return;
  // Another customer in progress: put that order aside instead of losing it.
  const swapped = state.cart.length > 0;
  if (swapped && !parkCart()) return;
  saveParked(loadParked().filter((o) => o.ts !== ts));
  if (order.pending) savePendingCheckout(order.pending);
  state.cart = order.cart;
  renderCart();
  updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
  if (swapped) toast("Rozdělaný nákup jsem odložil. Najdete ho pod tlačítkem Odložené.");
}

/* Parse either a plain amount ("85" / "125,50") or a multiplier expression
 * ("1,5×99") for measured items (fabric meters, weight, multi-packs). */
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
  return { hale, price_czk: fmtPriceInput(hale), suffix: null };
}

function syncPriceInput() {
  const parsed = parsePriceExpr(state.price);
  if (!state.price) {
    $("price-display").textContent = "0,00";
  } else if (parsed && parsed.suffix) {
    $("price-display").textContent = `${state.price} = ${fmtPriceInput(parsed.hale)}`;
  } else {
    $("price-display").textContent = state.price;
  }

  const hint = $("display-line1");
  const what = state.selected ? state.selected.label : "zboží";
  if (parsed) hint.textContent = `Teď klikněte na ${what}`;
  else if (state.price.endsWith("×")) hint.textContent = "Napište cenu za metr nebo kus";
  else if (state.selected) hint.textContent = `${what}: napište cenu`;
  else hint.textContent = "Napište cenu a klikněte na zboží";
}

function appendKeypadChar(k) {
  if (k === "clear") {
    state.price = "";
    state.selected = null;
    showFirstGroup();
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

document.querySelectorAll(".gk-keypad button").forEach((b) => {
  b.onclick = () => appendKeypadChar(b.dataset.k);
});

function addItemForButton(button) {
  if (!button || !state.price) return;
  if (saleInFlight) {
    toast("Počkejte, ukládám prodej — položku zadejte znovu.", true);
    return;
  }
  const parsed = parsePriceExpr(state.price);
  if (!parsed) {
    toast("Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99.", true);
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
      barcode: button.barcode || null,
    });
    state.price = "";
    state.selected = null;
    showFirstGroup();
    syncPriceInput();
    $("display-line1").textContent = `Přidáno: ${displayLabel} (${fmtCzk(parsed.hale)})`;
    renderCart();
    updatePoleDisplay(displayLabel, fmtCzk(cartTotalHale()));
  };
  if (parsed.hale > maxHale) {
    ask(`Opravdu zadat částku ${fmtCzk(parsed.hale)}?`, "Ano, zadat", "Ne, opravit", commit);
  } else {
    commit();
  }
}

$("toggle-b2b").onchange = (e) => {
  showBuyerFields(e.target.checked);
  documentChoice = e.target.checked ? "firm" : null;
};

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
        $("display-line1").textContent = `Naskenováno: ${it.label}`;
        renderCart();
        updatePoleDisplay(it.label, fmtCzk(cartTotalHale()));
        toast(`Naskenováno: ${it.label} (${priceStr} Kč)`);
      } else {
        const b = state.buttons.find((x) => x.position === it.button_position) || state.buttons[0];
        if (b) {
          // Keep the barcode: the server takes the label and VAT rate from it.
          selectButton({ ...b, label: it.label, vat_rate: it.vat_rate, barcode: it.code });
        }
        toast(`Naskenováno: ${it.label}. Teď napište cenu.`);
      }
      return;
    }
    pendingUnknownCode = clean;
    $("bc-code").textContent = clean;
    $("bc-label").value = "";
    $("bc-price").value = "";
    $("barcode-modal").classList.remove("hidden");
    $("bc-label").focus();
  } catch (e) {
    toast("Zboží se nenačetlo. Pípněte ho znovu.", true);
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
  $("display-line1").textContent = `Naskenováno: ${label}`;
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
          routeScan(ev.code);
        }
      } else {
        await new Promise((res) => setTimeout(res, 2000));
      }
    } catch (_) {
      await new Promise((res) => setTimeout(res, 2500));
    }
  }
}

/* --- Full-screen GoKasa Checkout / Payment View (live paper receipt + CZK coins/banknotes) --- */
const COINS = [
  { v: 1, cls: "coin-steel" },
  { v: 2, cls: "coin-steel" },
  { v: 5, cls: "coin-steel" },
  { v: 10, cls: "coin-copper" },
  { v: 20, cls: "coin-brass" },
  { v: 50, cls: "coin-bi" },
];
const NOTES = [
  { v: 100, cls: "note-100" },
  { v: 200, cls: "note-200" },
  { v: 500, cls: "note-500" },
  { v: 1000, cls: "note-1000" },
  { v: 2000, cls: "note-2000" },
  { v: 5000, cls: "note-5000" },
];

for (const c of COINS) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "czk-coin " + c.cls;
  b.textContent = String(c.v);
  b.title = `+${c.v} Kč`;
  b.onclick = () => {
    if (!state.pendingPay) return;
    if (!state.pendingPay.tapped) {
      state.pendingPay.received = 0;
      state.pendingPay.tapped = true;
    }
    state.pendingPay.received += c.v * 100;
    updatePayModal();
  };
  $("czk-coins").appendChild(b);
}
for (const n of NOTES) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "czk-note " + n.cls;
  const val = document.createElement("span");
  val.className = "note-val";
  val.textContent = String(n.v);
  const cur = document.createElement("span");
  cur.className = "note-cur";
  cur.textContent = "Kč";
  b.appendChild(val);
  b.appendChild(cur);
  b.title = `+${n.v} Kč`;
  b.onclick = () => {
    if (!state.pendingPay) return;
    if (!state.pendingPay.tapped) {
      state.pendingPay.received = 0;
      state.pendingPay.tapped = true;
    }
    state.pendingPay.received += n.v * 100;
    updatePayModal();
  };
  $("czk-notes").appendChild(b);
}

function renderPaperPreview() {
  const total = cartTotalHale();
  const p = state.pendingPay;
  const itemsBox = $("pay-receipt-items");
  itemsBox.innerHTML = "";
  const vatBuckets = {};

  for (const [idx, it] of state.cart.entries()) {
    const hale = Math.round(parseFloat(it.price_czk.replace(",", ".")) * 100);
    const rate = it.vat_rate || 0;
    vatBuckets[rate] = (vatBuckets[rate] || 0) + hale;

    const row = document.createElement("div");
    row.className = "pr-item";
    const top = document.createElement("div");
    top.className = "pr-item-name";
    top.textContent = `${idx + 1}  ${it.label}`;
    const sub = document.createElement("div");
    sub.className = "pr-item-sub";
    const left = document.createElement("span");
    left.textContent = `${rate} % DPH`;
    const right = document.createElement("span");
    right.textContent = `${fmtPriceInput(hale)} Kč`;
    sub.appendChild(left);
    sub.appendChild(right);
    row.appendChild(top);
    row.appendChild(sub);
    itemsBox.appendChild(row);
  }

  const foot = $("pay-receipt-footer");
  foot.innerHTML = "";
  const addLine = (l, r, bold) => {
    const d = document.createElement("div");
    d.className = "pr-line" + (bold ? " bold" : "");
    const sl = document.createElement("span");
    sl.textContent = l;
    const sr = document.createElement("span");
    sr.textContent = r;
    d.appendChild(sl);
    d.appendChild(sr);
    foot.appendChild(d);
  };
  addLine("Počet položek:", String(state.cart.length), false);
  addLine("Celkem:", fmtCzk(total), true);
  if (p && p.method === "cash") {
    const payable = payableHale("cash");
    if (payable !== total) {
      addLine("Zaokrouhlení:", fmtCzk(payable - total), false);
      addLine("K úhradě:", fmtCzk(payable), true);
    }
    addLine("Přijato:", fmtCzk(p.received), false);
    if (p.received > payable) addLine("Vrátit:", fmtCzk(p.received - payable), false);
  }
  addLine("Platba:", p && p.method === "card" ? "Karta" : "Hotově", false);

  const hdr = document.createElement("div");
  hdr.className = "pr-vat-title";
  hdr.textContent = "Přehled DPH";
  foot.appendChild(hdr);
  const tbl = document.createElement("table");
  tbl.className = "pr-vat-tbl";
  const th = document.createElement("tr");
  for (const h of ["Sazba", "Netto", "DPH", "Celkem"]) {
    const el = document.createElement("th");
    el.textContent = h;
    th.appendChild(el);
  }
  tbl.appendChild(th);
  for (const rate of Object.keys(vatBuckets).map(Number).sort((a, b) => a - b)) {
    const gross = vatBuckets[rate];
    const dph = rate > 0 ? Math.round((gross * rate) / (100 + rate)) : 0;
    const netto = gross - dph;
    const tr = document.createElement("tr");
    for (const v of [`${rate}%`, fmtPriceInput(netto), fmtPriceInput(dph), fmtPriceInput(gross)]) {
      const td = document.createElement("td");
      td.textContent = v;
      tr.appendChild(td);
    }
    tbl.appendChild(tr);
  }
  foot.appendChild(tbl);
}

function openPayModal(method) {
  if (!state.cart.length || priceIsWaiting()) return;
  if (!documentTypeDecided()) return;
  const total = payableHale(method || "cash");
  // Default received = exact total so cashier can tap Confirm immediately for exact cash,
  // or tap any coin/banknote (first tap starts counting from 0).
  state.pendingPay = { method: method || "cash", received: total, tapped: false };
  $("pay-modal").classList.remove("hidden");
  updatePayModal();
}

function updatePayModal() {
  const p = state.pendingPay;
  if (!p) return;
  const total = payableHale(p.method);
  // Until the cashier taps a coin or note, "received" follows the exact amount.
  if (!p.tapped) p.received = total;
  $("pay-total").textContent = fmtCzk(total);
  $("cash-pad").classList.toggle("hidden", p.method !== "cash");
  $("pm-cash").classList.toggle("selected", p.method === "cash");
  $("pm-card").classList.toggle("selected", p.method === "card");
  $("received").textContent = fmtPriceInput(p.received);
  const ch = p.received - total;
  $("change").textContent = fmtCzk(Math.max(ch, 0));
  $("change").className = "change-val" + (ch < 0 ? " err" : "");
  const ok = p.method === "card" || p.received >= total;
  $("pay-confirm").disabled = !ok;
  renderPaperPreview();
  if (p.method === "cash" && ch > 0) {
    updatePoleDisplay(`Celkem: ${fmtCzk(total)}`, `Vrátit: ${fmtCzk(ch)}`);
  } else {
    updatePoleDisplay("Celkem:", fmtCzk(total));
  }
}

$("btn-pay").onclick = () => openPayModal("cash");
$("pm-cash").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.method = "cash";
  updatePayModal();
};
$("pm-card").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.method = "card";
  updatePayModal();
};
$("btn-exact").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.received = payableHale(state.pendingPay.method);
  state.pendingPay.tapped = false;
  updatePayModal();
};
$("btn-rcv-clear").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.received = 0;
  state.pendingPay.tapped = true;
  updatePayModal();
};
$("pay-cancel").onclick = () => {
  $("pay-modal").classList.add("hidden");
  state.pendingPay = null;
};
$("pay-confirm").onclick = () => commitSale();

let saleInFlight = false;
let reconcileInFlight = false;
let lastReceiptNo = (() => {
  try {
    const v = parseInt(localStorage.getItem("pos_last_receipt_no") || "", 10);
    return Number.isFinite(v) && v > 0 ? v : null;
  } catch (e) { return null; }
})();
let failedPrintReceiptNo = null;

function setLastReceiptNo(no) {
  if (!no) return;
  lastReceiptNo = no;
  try { localStorage.setItem("pos_last_receipt_no", String(no)); } catch (e) {}
}

async function hydrateLastReceiptNo() {
  if (lastReceiptNo) return;
  try {
    const r = await fetch("/api/receipts?limit=1");
    if (!r.ok) return;
    const d = await r.json();
    const first = (d.receipts || [])[0];
    if (first && first.receipt_no) setLastReceiptNo(first.receipt_no);
  } catch (e) {}
}

function makeCheckoutId() {
  if (window.crypto && typeof window.crypto.randomUUID === "function") {
    return window.crypto.randomUUID();
  }
  return "chk-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 12);
}

function cartSignature(cart, buyer) {
  return JSON.stringify({
    items: (cart || []).map((it) => [it.position, it.price_czk, it.barcode || "", it.label_suffix || ""]),
    buyer: Object.keys(BUYER_FIELDS).map((k) => (buyer && buyer[k]) || ""),
  });
}

function loadPendingCheckout() {
  try {
    const raw = localStorage.getItem("pos_pending_checkout");
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    return parsed && parsed.checkout_id ? parsed : null;
  } catch (e) { return null; }
}

function savePendingCheckout(obj) {
  try { localStorage.setItem("pos_pending_checkout", JSON.stringify(obj)); } catch (e) {}
}

function clearPendingCheckout() {
  try { localStorage.removeItem("pos_pending_checkout"); } catch (e) {}
}

function setFailedPrintBanner(receiptNo) {
  failedPrintReceiptNo = receiptNo || null;
  const bar = $("print-fail-bar");
  const txt = $("print-fail-text");
  if (!bar) return;
  if (failedPrintReceiptNo) {
    txt.textContent = `Prodej uložen (účtenka č. ${failedPrintReceiptNo}). Vytisknout účtenku`;
    bar.classList.remove("hidden");
  } else {
    bar.classList.add("hidden");
  }
}

function showCompletedSale(data, recovered) {
  setLastReceiptNo(data.receipt_no);
  clearPendingCheckout();
  state.cart = [];
  setBuyer(null);
  documentChoice = null;
  renderCart();

  const suffix = data.pok ? "POK OK" : "EET ve frontě";
  const prefix = recovered ? "Prodej již byl uložen — " : "";
  $("done-title").textContent = `${prefix}Účtenka č. ${data.receipt_no} — ${suffix}`;
  $("done-receipt").textContent = data.receipt || "";
  const warn = $("done-print-warn");
  if (data.print_failed) {
    warn.textContent = "Prodej uložen. Vytisknout účtenku";
    warn.classList.remove("hidden");
    setFailedPrintBanner(data.receipt_no);
  } else {
    warn.classList.add("hidden");
    setFailedPrintBanner(null);
  }
  $("done-print").dataset.receiptNo = String(data.receipt_no);
  $("done-modal").classList.remove("hidden");
}

// restoreCart = true ONLY right after the page loads. The periodic check must
// never put back items the cashier has removed in the meantime.
async function reconcilePendingCheckout(restoreCart = false) {
  if (saleInFlight || reconcileInFlight) return;
  const pending = loadPendingCheckout();
  if (!pending) return;
  reconcileInFlight = true;
  try {
    const resp = await fetch(`/api/sale/by-checkout/${encodeURIComponent(pending.checkout_id)}`);
    if (!resp.ok) return;
    const data = await resp.json();
    if (data.found) {
      const currentSig = cartSignature(state.cart, pending);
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
      setBuyer(pending);
      renderCart();
    }
  } catch (e) {
    // Still offline — will retry on next health check.
  } finally {
    reconcileInFlight = false;
  }
}
window.reconcilePendingCheckout = reconcilePendingCheckout;

async function commitSale() {
  const p = state.pendingPay;
  if (!p || !state.cart.length) return;
  if (saleInFlight) return;
  saleInFlight = true;
  $("pay-confirm").disabled = true;
  $("btn-pay").disabled = true;
  $("btn-park").disabled = true;
  $("pay-modal").classList.add("hidden");

  const buyer = getBuyer();
  const sig = cartSignature(state.cart, buyer);
  const existing = loadPendingCheckout();
  const checkout_id = existing && existing.sig === sig ? existing.checkout_id : makeCheckoutId();
  savePendingCheckout({
    checkout_id,
    sig,
    cart: state.cart.slice(),
    payment_method: p.method,
    ...buyer,
    ts: Date.now(),
  });

  const body = {
    checkout_id,
    items: state.cart.map((it) => ({
      position: it.position,
      price_czk: it.price_czk,
      barcode: it.barcode || null,
      label_suffix: it.label_suffix || null,
      vat_rate: it.vat_rate,
    })),
    payment_method: p.method,
    cash_given_hale: p.method === "cash" && p.tapped ? p.received : null,
    ...buyer,
  };
  try {
    const resp = await fetch("/api/sale", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify(body),
    });
    const data = await resp.json();
    if (!resp.ok) {
      clearPendingCheckout();
      toast(data.error || "Chyba prodeje", true);
      return;
    }
    showCompletedSale(data, !!data.duplicate);
  } catch (e) {
    toast("Chyba spojení s pokladnou — ověřuji uložení prodeje…", true);
    setTimeout(() => reconcilePendingCheckout(), 2000);
  } finally {
    saleInFlight = false;
    state.pendingPay = null;
    $("pay-confirm").disabled = false;
    renderCart();
  }
}

async function printReceipt(receiptNo) {
  const target = receiptNo || lastReceiptNo;
  if (!target) return false;
  try {
    const r = await fetch(`/api/print/${target}`, {
      method: "POST",
      headers: { "X-Requested-With": "pos-ui" },
    });
    const d = await r.json().catch(() => ({}));
    toast(r.ok ? `Účtenka ${target} odeslána na tiskárnu` : (d.error || "Tisk selhal"), !r.ok);
    if (r.ok && failedPrintReceiptNo === target) {
      setFailedPrintBanner(null);
      $("done-print-warn").classList.add("hidden");
    }
    return r.ok;
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
    return false;
  }
}

async function printLast() {
  return printReceipt(lastReceiptNo);
}
$("done-ok").onclick = () => $("done-modal").classList.add("hidden");
$("done-print").onclick = () => {
  const n = parseInt($("done-print").dataset.receiptNo || "", 10);
  printReceipt(Number.isFinite(n) ? n : lastReceiptNo);
};
$("pos-signal").onclick = () => toast($("pos-signal").dataset.detail || "Pokladna funguje.", $("pos-signal").classList.contains("err"));
$("print-fail-retry").onclick = () => printReceipt(failedPrintReceiptNo);
$("btn-drawer").onclick = () => openCashDrawer();
$("btn-printer-toggle").onclick = () => togglePrinter();

function isAnyOverlayOpen() {
  return [...document.querySelectorAll(".modal, .checkout-overlay")].some(
    (m) => !m.classList.contains("hidden")
  );
}

// Rapid-burst HID barcode scanner detector + desktop numpad & checkout shortcuts.
let scanBuf = "";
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
    // Esc = the safe answer of the open window (back, change nothing).
    if (e.key === "Escape") {
      const back = [...document.querySelectorAll("[data-back]")].find((b) => b.offsetParent);
      if (back) { back.click(); e.preventDefault(); }
    }
    scanBuf = "";
    return;
  }

  // Scanner detection runs FIRST, also while the payment / done windows are open.
  const now = performance.now();
  const scannerEnabled = !state.config || state.config.scanner_mode !== "none";

  if (scannerEnabled && (e.key === "Enter" || e.key === "Tab")) {
    const duration = now - scanFirstTs;
    const avgGap = scanBuf.length > 1 ? duration / (scanBuf.length - 1) : 999;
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
  } else if (scannerEnabled && e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
    if (now - scanLastTs > 85) {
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
    } else if (state.cart.length > 0) {
      openPayModal("cash");
      e.preventDefault();
    }
  }
});

// Storno is two steps: 1) pick a receipt and SEE it, 2) confirm the exact refund.
let stornoReceiptNo = null;
let stornoReceipt = null;
let stornoCheckoutId = null;

// Amounts to return per line, in haléře; null when something typed is invalid.
function stornoParts() {
  const parts = [];
  for (const inp of document.querySelectorAll("#storno-items input")) {
    const raw = inp.value.trim().replace(/\s/g, "").replace(",", ".");
    const hale = raw === "" ? 0 : Math.round(Number(raw) * 100);
    if (!Number.isFinite(hale) || hale < 0 || hale > Number(inp.dataset.max)) return null;
    if (hale > 0) parts.push({ item_id: Number(inp.dataset.id), amount_hale: hale });
  }
  return parts;
}

function updateStornoButton() {
  const btn = $("storno-confirm");
  const parts = stornoParts();
  const total = (parts || []).reduce((s, p) => s + p.amount_hale, 0);
  if (!stornoReceipt || !total) {
    btn.disabled = true;
    btn.textContent = parts ? "Zadejte, kolik se vrací" : "Zkontrolujte částky";
    return;
  }
  const cash = stornoReceipt.payment_method === "cash";
  const back = cash ? Math.round(total / 100) * 100 : total;
  btn.textContent = `Stornovat a vrátit ${fmtCzk(back)} ${cash ? "v hotovosti" : "na kartu"}`;
  btn.disabled = false;
}

function renderStornoItems(items) {
  const box = $("storno-items");
  box.innerHTML = "";
  for (const it of items.filter((i) => i.remaining_hale > 0)) {
    const row = document.createElement("div");
    row.className = "refund-row";
    const name = document.createElement("span");
    name.textContent = it.label;
    const inp = document.createElement("input");
    inp.inputMode = "decimal";
    inp.value = fmtPriceInput(it.remaining_hale);
    inp.dataset.id = it.item_id;
    inp.dataset.max = it.remaining_hale;
    inp.setAttribute("aria-label", `Vrátit za ${it.label} v Kč`);
    inp.oninput = updateStornoButton;
    row.append(name, inp, "Kč");
    box.appendChild(row);
  }
  $("storno-part").classList.remove("hidden");
  $("storno-part").open = false;
}

function resetStornoPreview() {
  stornoReceiptNo = null;
  stornoReceipt = null;
  $("storno-items").innerHTML = "";
  $("storno-part").classList.add("hidden");
  $("storno-recent").classList.remove("hidden");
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
    if (!(d.items || []).some((i) => i.remaining_hale > 0)) { toast("Tato účtenka už je celá vrácená.", true); return; }
    $("storno-preview").textContent = d.text || "";
    $("storno-preview").classList.remove("hidden");
    $("storno-recent").classList.add("hidden");
    stornoReceipt = d;
    stornoReceiptNo = d.receipt_no;
    stornoCheckoutId = makeCheckoutId();
    renderStornoItems(d.items);
    updateStornoButton();
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  }
}
$("storno-input").oninput = () => resetStornoPreview();
$("storno-show").onclick = () => showStornoPreview(parseInt($("storno-input").value, 10));

$("btn-storno").onclick = async () => {
  $("storno-input").value = "";
  $("storno-reason").selectedIndex = 0;
  resetStornoPreview();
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
        showStornoPreview(r.receipt_no);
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
  const no = stornoReceiptNo;
  const parts = stornoParts();
  if (!no || !parts || !parts.length) return;
  if (stornoInFlight) return;
  stornoInFlight = true;
  $("storno-confirm").disabled = true;
  try {
    const resp = await fetch("/api/storno", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ receipt_no: no, reason: $("storno-reason").value, items: parts, checkout_id: stornoCheckoutId }),
    });
    const data = await resp.json();
    $("storno-modal").classList.add("hidden");
    if (!resp.ok) { resetStornoPreview(); toast(data.error || "Storno selhalo", true); return; }
    toast(`Storno účtenky ${data.storno_of} hotovo — doklad č. ${data.receipt_no}`);
    setLastReceiptNo(data.receipt_no);
    if (data.print_failed) setFailedPrintBanner(data.receipt_no);
    resetStornoPreview();
  } catch (e) {
    // Keep the window and the same key: pressing again can never refund twice.
    toast("Chyba spojení s pokladnou. Stiskněte tlačítko znovu, peníze se nevrátí dvakrát.", true);
  } finally {
    stornoInFlight = false;
    if (stornoReceipt) updateStornoButton(); else resetStornoPreview();
  }
};

loadConfig().then(loadButtons).then(() => {
  renderCart();
  syncPriceInput();
  renderParkedButton();
  hydrateLastReceiptNo();
  reconcilePendingCheckout(true);
});
