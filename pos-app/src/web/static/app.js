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
  const sign = hale < 0 ? "-" : "";
  const a = Math.abs(hale);
  return sign + Math.floor(a / 100) + "," + String(a % 100).padStart(2, "0");
}

/* --- Sounds: short tones made here, no files. Off/on is remembered. --- */
let soundOn = (() => { try { return localStorage.getItem("pos_sound") !== "off"; } catch (e) { return true; } })();
let audio = null;
const SOUNDS = { // [tone in Hz, start, length in seconds]
  item: [[1200, 0, 0.07]],
  error: [[330, 0, 0.16], [250, 0.18, 0.25]],
  sold: [[880, 0, 0.1], [1320, 0.11, 0.18]],
};

function playSound(name) {
  if (!soundOn) return;
  try { // a PC without speakers must never stop a sale
    audio = audio || new AudioContext();
    if (audio.state === "suspended") audio.resume();
    for (const [hz, start, length] of SOUNDS[name]) {
      const at = audio.currentTime + start;
      const tone = audio.createOscillator();
      const volume = audio.createGain();
      tone.frequency.value = hz;
      volume.gain.setValueAtTime(0.25, at);
      volume.gain.exponentialRampToValueAtTime(0.001, at + length);
      tone.connect(volume).connect(audio.destination);
      tone.start(at);
      tone.stop(at + length);
    }
  } catch (e) {}
}

function renderSoundButton() {
  $("btn-sound").classList.toggle("on", soundOn);
  $("btn-sound").classList.toggle("off", !soundOn);
  $("btn-sound").title = soundOn ? "Zvuk je zapnutý (kliknutím vypnete)" : "Zvuk je vypnutý (kliknutím zapnete)";
}
$("btn-sound").onclick = () => {
  soundOn = !soundOn;
  try { localStorage.setItem("pos_sound", soundOn ? "on" : "off"); } catch (e) {}
  renderSoundButton();
  playSound("item");
};
renderSoundButton();

function isWebFullscreen() {
  return !!(document.fullscreenElement || document.webkitFullscreenElement);
}
function exitWebFullscreen() {
  const fn = document.exitFullscreen || document.webkitExitFullscreen;
  return fn ? Promise.resolve(fn.call(document)).catch(() => {}) : Promise.resolve();
}
function syncFullscreenButton() {
  const btn = $("btn-fullscreen");
  if (!btn) return;
  const active = isWebFullscreen() || matchMedia("(display-mode: fullscreen)").matches;
  btn.classList.toggle("is-fullscreen", active);
}
document.addEventListener("fullscreenchange", syncFullscreenButton);
document.addEventListener("webkitfullscreenchange", syncFullscreenButton);
syncFullscreenButton();

$("btn-fullscreen").onclick = () => {
  if (isWebFullscreen()) {
    exitWebFullscreen();
    return;
  }
  // Opened in browser F11/--start-fullscreen mode: web pages are blocked by
  // Edge/Chrome from exiting browser-level fullscreen (re-run install.ps1 to
  // switch the shortcut to --start-maximized so the button and Esc always work).
  if (matchMedia("(display-mode: fullscreen)").matches) {
    toast("Prohlížeč byl spuštěn přes F11 — ukončete klávesou F11 (nebo aktualizujte zástupce přes install.ps1).");
    return;
  }
  const req = document.documentElement.requestFullscreen || document.documentElement.webkitRequestFullscreen;
  if (req) {
    Promise.resolve(req.call(document.documentElement)).catch(() => toast("Celou obrazovku zapnete klávesou F11.", true));
  }
};

let toastTimer = null;
function toast(msg, isErr) {
  if (isErr) playSound("error");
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
let poleIdleTimer = null;
function sendPoleDisplay(body) {
  if (poleIdleTimer) { clearTimeout(poleIdleTimer); poleIdleTimer = null; }
  fetch("/api/display", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
    body: JSON.stringify(body),
  }).catch(() => {});
}
function updatePoleDisplay(line1, line2) {
  sendPoleDisplay({ line1, line2 });
}
// The server knows the saved idle text; a tab opened before a change must not send its old copy.
function showPoleIdle() {
  sendPoleDisplay({ idle: true });
}
function schedulePoleIdle(delayMs) {
  if (poleIdleTimer) clearTimeout(poleIdleTimer);
  poleIdleTimer = setTimeout(() => {
    poleIdleTimer = null;
    if (!state.cart.length && !state.pendingPay) showPoleIdle();
  }, delayMs);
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
  syncHeaderStack();
}

// Every window opens below the visible warnings (see --banner-stack-h in style.css).
// On short / 150% DPI screens, the critical warnings (test mode or stop-selling, and the print-retry bar)
// stay together; the other notices collapse so the pay bar never clips.
const CRITICAL_BANNER_IDS = ["banner", "print-fail-bar"];
function syncHeaderStack() {
  const stack = $("header-stack");
  const ids = ["banner", "print-fail-bar", "hw-alert", "update-bar", "prod-ready-bar"];
  const els = ids.map((id) => $(id)).filter(Boolean);
  for (const el of els) el.classList.remove("banner-collapsed");
  const active = els.filter((el) => !el.classList.contains("hidden"));
  if (window.innerHeight <= 560 || active.length >= 3) {
    const critical = active.filter((el) => CRITICAL_BANNER_IDS.includes(el.id));
    const keep = critical.length ? critical : active.slice(0, 1);
    for (const el of active) if (!keep.includes(el)) el.classList.add("banner-collapsed");
  }
  document.documentElement.style.setProperty("--banner-stack-h", stack.offsetHeight + "px");
}
new ResizeObserver(syncHeaderStack).observe($("header-stack"));
window.addEventListener("resize", syncHeaderStack);

function isScannerEnabled() {
  return !!state.config && state.config.scanner_mode !== "none";
}

async function loadConfig() {
  state.config = await (await fetch("/api/config")).json();
  $("shop-name").textContent = state.config.shop.name;
  $("shop-name").title = state.config.shop.name; // a long name is cut in the ribbon
  if (state.config.playground) showBanner();
  if (state.config.settings_lost) {
    $("banner").textContent = "NEPRODÁVEJTE: nastavení pokladny je poškozené. Zavolejte technika.";
    showBanner();
  }
  renderPrinterToggle();
  $("pm-qr").classList.toggle("hidden", !state.config.qr_enabled);
  if (state.config.scanner_mode === "serial") startSerialScannerLoop();
  renderCart();
  if (!state.cart.length) showPoleIdle();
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
    tab.onclick = () => openGroup(g);
    nav.appendChild(tab);
  }
  nav.classList.toggle("hidden", groups.length < 2);

  const bcSel = $("bc-button");
  bcSel.innerHTML = "";
  bcSel.appendChild(new Option("Vyberte druh zboží", ""));
  for (const b of state.buttons) {
    const opt = document.createElement("option");
    opt.value = `${b.position}:${b.vat_rate}`;
    opt.textContent = `${b.label} (${b.vat_rate} % DPH)`;
    bcSel.appendChild(opt);
  }
  state.firstGroup = groups[0];
  showFirstGroup();
}

// The same goods again after a change in the settings, without leaving the open group.
async function refreshGoods() {
  const group = state.group;
  try {
    await loadButtons();
    if (state.buttons.some((b) => b.group === group)) showGroup(group);
  } catch (e) {} // the old goods stay
}

// A tap on a group shows its goods from the top. The goods themselves are never animated:
// a fade on the scrolling grid once left them visible but deaf to touch in Chromium.
function openGroup(group) {
  const changed = state.group !== group;
  showGroup(group);
  if (changed) $("grid").scrollTop = 0;
}

function showGroup(group) {
  state.group = group;
  document.querySelectorAll("#groups button").forEach((t) => {
    const on = t.dataset.group === group;
    t.classList.toggle("on", on);
    t.setAttribute("aria-pressed", String(on));
  });
  slideChoice($("groups"));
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
    if (b.image) {
      const img = document.createElement("img");
      img.src = b.image;
      img.alt = "";
      btn.classList.add("has-img");
      btn.appendChild(img);
    }
    btn.appendChild(badge);
    if (b.addon) {
      const ab = document.createElement("span");
      ab.className = "sku-addon";
      ab.textContent = b.addon.included_in_price
        ? `vč. ${fmtShortCzk(b.addon.price_hale)} Kč`
        : `+${fmtShortCzk(b.addon.price_hale)} Kč`;
      ab.title = b.addon.name;
      btn.appendChild(ab);
    }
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

// Same limits as MAX_AMOUNT_HALE (src/vat.rs) and CASH_LIMIT_HALE (src/db.rs).
const MAX_AMOUNT_HALE = 9999999999;
const CASH_LIMIT_HALE = 27000000;

/* Exact haléře from a typed amount ("12", "12,5", "12.50"). Never goes through
 * floats. null when it is not a plain amount without sign with at most 2 decimals. */
function czkToHale(raw) {
  const m = /^(\d+)(?:[.,](\d{1,2}))?$/.exec(String(raw || "").trim());
  if (!m) return null;
  const hale = Number(m[1]) * 100 + Number((m[2] || "").padEnd(2, "0"));
  return Number.isSafeInteger(hale) ? hale : null;
}

function signedCzkToHale(raw) {
  const s = String(raw || "").trim();
  const neg = s.startsWith("-");
  const h = czkToHale(neg ? s.slice(1) : s);
  if (h === null) return null;
  return neg ? -h : h;
}

function cartLineHale(it) {
  return signedCzkToHale(it.price_czk) || 0;
}

function cartNegativeAbsHale(cart = state.cart) {
  return cart.reduce((s, it) => {
    const h = cartLineHale(it);
    return h < 0 ? s + Math.abs(h) : s;
  }, 0);
}

function cartHasNegative(cart = state.cart) {
  return cart.some((it) => cartLineHale(it) < 0);
}

function cartTotalHale() {
  return state.cart.reduce((s, it) => s + cartLineHale(it), 0);
}

// Amount the customer really pays or receives back: cash is rounded half-up away from
// zero to whole koruna, card is exact. Must match cash_rounding_hale() in src/vat.rs.
function payableHale(method) {
  const total = cartTotalHale();
  if (method !== "cash") return total;
  const sign = total < 0 ? -1 : 1;
  return sign * Math.floor((Math.abs(total) + 50) / 100) * 100;
}

function fmtPieceCount(n) {
  if (n === 1) return "1 kus";
  if (n >= 2 && n <= 4) return `${n} kusy`;
  return `${n} kusů`;
}

function cartPieceCount() {
  return state.cart.reduce((sum, it) => sum + (it.is_addon ? 0 : it.qty || 1), 0);
}

// P2-1: persist the unpaid cart across page reload, browser crash, or accidental gear tap.
const DRAFT_CART_KEY = "pos_draft_cart";
let draftRead = false; // the empty cart drawn while the page loads must not erase the saved one
function saveDraftCart() {
  if (!draftRead) return;
  try {
    if (!state.cart.length) {
      localStorage.removeItem(DRAFT_CART_KEY);
      return;
    }
    localStorage.setItem(DRAFT_CART_KEY, JSON.stringify({ cart: state.cart, buyer: getBuyer(), day: new Date().toDateString() }));
  } catch (e) {}
}
function restoreDraftCart() {
  draftRead = true;
  if (state.cart.length) return;
  try {
    const raw = localStorage.getItem(DRAFT_CART_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw);
    // Not from another day, and not when a VAT rate has changed since: the server would refuse it every time.
    const rates = new Set(state.config?.vat_rates || state.buttons.map((b) => b.vat_rate).concat(0));
    const valid = (it) => (it.is_addon ? rates.has(it.vat_rate)
      : it.barcode ? rates.has(it.vat_rate)
      : state.buttons.some((b) => b.position === it.position && b.vat_rate === it.vat_rate));
    if (Array.isArray(parsed?.cart) && parsed.cart.length && parsed.day === new Date().toDateString()) {
      if (!parsed.cart.every(valid)) {
        toast("Nedokončený nákup nejde obnovit. Zadejte ho znovu.", true);
        return;
      }
      state.cart = parsed.cart;
      if (cartPairsOk()) toast("Nedokončený nákup je zpátky.");
      else toast(PAIR_BROKEN_MSG, true);
      if (parsed.buyer) setBuyer(parsed.buyer);
    }
  } catch (e) {}
}

let cartUidSeq = 1;
function nextCartUid() {
  return `ci-${Date.now().toString(36)}-${cartUidSeq++}`;
}
function findLinkedAddonIndex(parent) {
  if (!parent || !parent.uid) return -1;
  return state.cart.findIndex((r) => r.is_addon && r.parent_uid === parent.uid);
}
function linkedAddonRow(parent) {
  const i = findLinkedAddonIndex(parent);
  return i >= 0 ? state.cart[i] : null;
}
function parentRowOf(addon) {
  return state.cart.find((r) => !r.is_addon && r.uid && r.uid === addon.parent_uid) || null;
}
// A linked add-on (deposit, recycling fee) leaves and changes only together with its product row.
function isLinkedAddon(it) {
  return !!(it.is_addon && it.parent_uid && parentRowOf(it));
}
// A product with an add-on and its add-on row go together: one add-on row per product, same quantity.
const PAIR_BROKEN_MSG = "Příplatek nesedí s položkou. Odeberte položku křížkem a přidejte ji znovu.";
function cartPairsOk(cart = state.cart) {
  const products = cart.filter((r) => !r.is_addon && r.uid);
  const addons = cart.filter((r) => r.is_addon);
  if (addons.length !== products.length) return false;
  return products.every((p) => {
    const linked = addons.filter((a) => a.parent_uid === p.uid);
    return linked.length === 1 && (linked[0].qty || 1) === (p.qty || 1);
  });
}
function makeAddonCartItem(addon, qty, parentUid) {
  return {
    position: 0,
    addon_id: addon.id,
    is_addon: true,
    parent_uid: parentUid,
    included_in_price: !!addon.included_in_price,
    label: addon.name,
    vat_rate: addon.vat_rate,
    qty,
    unit_price_hale: addon.price_hale,
    price_czk: fmtPriceInput(addon.price_hale * qty),
    barcode: null,
  };
}

function renderCart() {
  saveDraftCart();
  const c = $("cart");
  c.innerHTML = "";
  if (!state.cart.length) {
    const empty = document.createElement("div");
    empty.className = "cart-empty";
    empty.textContent = isScannerEnabled()
      ? "Napište cenu a klikněte na zboží, nebo zboží pípněte čtečkou"
      : "Napište cenu a klikněte na zboží";
    c.appendChild(empty);
  } else {
    for (const [i, it] of state.cart.entries()) {
      const lineNeg = cartLineHale(it) < 0;
      const row = document.createElement("div");
      row.className = "row" + (it.is_addon ? " is-addon" : "") + (lineNeg ? " is-return" : "");
      const left = document.createElement("div");
      left.className = "row-left";
      const label = document.createElement("span");
      label.className = "row-label";
      label.textContent = it.is_addon ? `+ ${it.label}` : it.label;
      const vat = document.createElement("span");
      vat.className = "row-vat";
      vat.textContent = `${it.vat_rate}%`;
      const scannerOn = isScannerEnabled();
      left.appendChild(label);
      if (it.is_addon) {
        const atag = document.createElement("span");
        atag.className = "row-addon-tag";
        atag.textContent = it.included_in_price ? "v ceně" : "příplatek";
        left.appendChild(atag);
      }
      if (!scannerOn) left.appendChild(vat);
      if (it.discount && it.discount.cartTag) {
        const tag = document.createElement("span");
        tag.className = "row-disc-tag";
        tag.textContent = it.discount.cartTag;
        tag.title = "Sleva na položku";
        tag.onclick = () => openDiscountModal(i);
        left.appendChild(tag);
      }
      row.appendChild(left);

      const right = document.createElement("div");
      right.className = "row-right";
      const rowQty = it.qty || 1;
      if (scannerOn) {
        vat.classList.add("row-vat-col");
        right.appendChild(vat);
        const canEditQty = it.unit_price_hale > 0 && !it.discount && !isLinkedAddon(it);
        const qtyEl = document.createElement(canEditQty ? "button" : "span");
        if (canEditQty) {
          qtyEl.type = "button";
          qtyEl.className = "row-qty-pill";
          qtyEl.setAttribute("aria-label", "Počet kusů");
          qtyEl.title = "Počet kusů";
          qtyEl.onclick = () => openQtyModal(i);
        } else {
          qtyEl.className = "row-qty-static";
        }
        const qNum = document.createElement("span");
        qNum.className = "row-unit-num";
        qNum.textContent = String(rowQty);
        const qUnit = document.createElement("span");
        qUnit.className = "row-unit-pill";
        qUnit.textContent = "ks";
        qtyEl.append(qNum, qUnit);
        right.appendChild(qtyEl);
      }
      const price = document.createElement("span");
      price.className = "row-price" + (it.discount ? " discounted" : scannerOn ? " has-unit-pill" : "");
      if (it.discount && it.orig_price_czk) {
        const orig = document.createElement("span");
        orig.className = "row-price-orig";
        orig.textContent = `${it.orig_price_czk} Kč`;
        const cur = document.createElement("span");
        cur.className = "row-price-new";
        cur.textContent = `${it.price_czk} Kč`;
        price.appendChild(orig);
        price.appendChild(cur);
      } else if (scannerOn) {
        const pNum = document.createElement("span");
        pNum.className = "row-unit-num";
        pNum.textContent = it.price_czk;
        const pUnit = document.createElement("span");
        pUnit.className = "row-unit-pill";
        pUnit.textContent = "Kč";
        price.append(pNum, pUnit);
      } else {
        price.textContent = `${it.price_czk} Kč`;
      }
      if (!it.is_addon && !lineNeg) {
        price.title = "Sleva na položku";
        price.onclick = () => openDiscountModal(i);
      }
      right.appendChild(price);
      if (!it.is_addon && !lineNeg) {
        const disc = document.createElement("button");
        disc.type = "button";
        disc.className = "row-disc" + (it.discount ? " discounted" : "");
        disc.textContent = "%";
        disc.title = "Sleva na položku";
        disc.setAttribute("aria-label", "Sleva na položku");
        disc.onclick = () => openDiscountModal(i);
        right.appendChild(disc);
      } else if (!it.is_addon && lineNeg) {
        const slot = document.createElement("span");
        slot.className = "row-disc-slot";
        slot.setAttribute("aria-hidden", "true");
        right.appendChild(slot);
      }
      const del = document.createElement("button");
      del.type = "button";
      del.className = "row-del";
      del.textContent = "✕";
      del.setAttribute("aria-label", "Odebrat položku");
      del.onclick = () => {
        const [removed] = state.cart.splice(i, 1);
        const removedList = [removed];
        const linkedIdx = findLinkedAddonIndex(removed);
        if (linkedIdx >= 0) {
          const [linked] = state.cart.splice(linkedIdx, 1);
          removedList.push(linked);
        }
        forgetPendingCart();
        showUndo(removedList.length > 1 ? removedList : removed, i);
        renderCart();
        if (state.cart.length) updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
        else showPoleIdle();
      };
      // A linked add-on leaves only with its product row, so it has no delete button of its own.
      if (!isLinkedAddon(it)) right.appendChild(del);
      row.appendChild(right);
      c.appendChild(row);
    }
  }
  c.scrollTop = c.scrollHeight; // the newest item is always in sight
  const total = cartTotalHale();
  const formatted = fmtCzk(total);
  $("display-line2").textContent = formatted;
  $("display-line2").classList.toggle("is-return", total < 0);
  $("pay-bar-total").textContent = formatted;
  $("item-count").textContent = fmtPieceCount(cartPieceCount());
  $("item-count").classList.toggle("hidden", Math.abs(total) >= 1000000); // keep a long total on one line
  $("btn-pay").disabled = state.cart.length === 0;
  if (total <= FULL_DOCUMENT_LIMIT_HALE || cartHasNegative()) setBuyer(null);
}

// One accidental ✕ can be taken back for a few seconds.
let undoLine = null;
let undoTimer = 0;

function showUndo(itemOrItems, index) {
  const items = Array.isArray(itemOrItems) ? itemOrItems : [itemOrItems];
  undoLine = { items, index };
  $("undo-text").textContent = `Smazáno: ${items[0].label}`;
  $("undo-row").classList.remove("hidden");
  clearTimeout(undoTimer);
  undoTimer = setTimeout(dismissUndo, 8000);
}

function dismissUndo() {
  undoLine = null;
  clearTimeout(undoTimer);
  $("undo-row").classList.add("hidden");
}

$("undo-btn").onclick = () => {
  if (!undoLine) return;
  const { items, index } = undoLine;
  dismissUndo();
  state.cart.splice(Math.min(index, state.cart.length), 0, ...items);
  const pending = loadPendingCheckout();
  if (pending && pending.cart === null) savePendingCheckout({ ...pending, cart: state.cart.slice() });
  renderCart();
  updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
};

/* --- Per-item discount modal (damaged goods / ad-hoc price reduction) --- */
let discIndex = -1;
let discMode = "czk";
let discReplaceOnDigit = false;

function fmtShortCzk(hale) {
  const a = Math.abs(hale);
  const whole = Math.floor(a / 100);
  const rem = a % 100;
  return rem === 0 ? String(whole) : `${whole},${String(rem).padStart(2, "0")}`;
}

function computeItemDiscount(origHale, mode, raw) {
  const s = String(raw || "").trim().replace(/\s+/g, "");
  if (!s) return { ok: false, empty: true, msg: "" };
  if (mode === "pct") {
    const p = decimalToScaled(s, 2);
    if (!p.ok || p.value <= 0n || p.value >= 10000n) {
      return { ok: false, msg: "Sleva musí být větší než 0 % a menší než 100 %." };
    }
    const discHale = Number((BigInt(origHale) * p.value + 5000n) / 10000n);
    const newHale = origHale - discHale;
    if (discHale <= 0 || newHale <= 0) {
      return { ok: false, msg: "Sleva musí být menší než cena položky." };
    }
    const pctDisp = s.replace(".", ",");
    return { ok: true, discHale, newHale, label: `${pctDisp} %`, cartTag: `-${pctDisp} %` };
  }
  const discHale = czkToHale(s);
  if (discHale === null || discHale <= 0 || discHale >= origHale) {
    return { ok: false, msg: "Sleva musí být menší než cena položky." };
  }
  const newHale = origHale - discHale;
  return { ok: true, discHale, newHale, label: "", cartTag: `-${fmtShortCzk(discHale)} Kč` };
}

function setDiscountMode(mode) {
  discMode = mode === "pct" ? "pct" : "czk";
  const isPct = discMode === "pct";
  $("disc-mode-pct").classList.toggle("selected", isPct);
  $("disc-mode-pct").setAttribute("aria-pressed", String(isPct));
  $("disc-mode-czk").classList.toggle("selected", !isPct);
  $("disc-mode-czk").setAttribute("aria-pressed", String(!isPct));
  slideChoice(document.querySelector(".disc-mode"));
  updateDiscountPreview();
}

function updateDiscountPreview() {
  const it = state.cart[discIndex];
  const prev = $("disc-preview");
  const apply = $("disc-apply");
  if (!it) { apply.disabled = true; return; }
  const origHale = czkToHale(it.orig_price_czk || it.price_czk) || 0;
  const res = computeItemDiscount(origHale, discMode, $("disc-value").value);
  if (res.ok) {
    prev.className = "disc-preview";
    prev.textContent = `Nová cena: ${fmtCzk(res.newHale)} (-${fmtCzk(res.discHale)})`;
    apply.disabled = false;
  } else {
    prev.className = res.empty ? "disc-preview" : "disc-preview err";
    prev.textContent = res.msg || "";
    apply.disabled = true;
  }
}

function openDiscountModal(index) {
  const it = state.cart[index];
  if (!it || it.is_addon) return;
  discIndex = index;
  discReplaceOnDigit = Boolean(it.discount);
  const origPrice = it.orig_price_czk || it.price_czk;
  const origLabel = it.orig_label ?? it.label;
  $("disc-item").textContent = `${origLabel} — ${origPrice} Kč`;
  $("disc-clear").classList.toggle("hidden", !it.discount);
  $("disc-value").value = it.discount ? it.discount.raw : "";
  setDiscountMode(it.discount ? it.discount.mode : "czk");
  $("discount-modal").classList.remove("hidden");
  $("disc-value").focus();
  $("disc-value").select();
}

function closeDiscountModal() {
  discIndex = -1;
  discReplaceOnDigit = false;
  $("discount-modal").classList.add("hidden");
}

function appendDiscountKey(k) {
  const input = $("disc-value");
  let val = input.value;
  if (k === "back") {
    val = discReplaceOnDigit ? "" : val.slice(0, -1);
    discReplaceOnDigit = false;
  } else if (k === ",") {
    if (discReplaceOnDigit) { val = ""; discReplaceOnDigit = false; }
    if (!val.includes(",") && !val.includes(".")) val += val ? "," : "0,";
  } else {
    if (discReplaceOnDigit) { val = ""; discReplaceOnDigit = false; }
    val += k;
  }
  input.value = val;
  updateDiscountPreview();
}

$("disc-mode-pct").onclick = () => { setDiscountMode("pct"); $("disc-value").focus(); };
$("disc-mode-czk").onclick = () => { setDiscountMode("czk"); $("disc-value").focus(); };
$("disc-value").addEventListener("input", () => { discReplaceOnDigit = false; updateDiscountPreview(); });
$("disc-value").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !$("disc-apply").disabled) {
    e.preventDefault();
    $("disc-apply").click();
  }
});
$("disc-keypad").addEventListener("mousedown", (e) => {
  if (e.target.closest("button[data-dk]")) e.preventDefault();
});
$("disc-keypad").addEventListener("click", (e) => {
  const btn = e.target.closest("button[data-dk]");
  if (!btn) return;
  appendDiscountKey(btn.dataset.dk);
});
$("disc-presets").addEventListener("click", (e) => {
  const btn = e.target.closest(".disc-preset");
  if (!btn) return;
  discReplaceOnDigit = false;
  $("disc-value").value = btn.dataset.pct;
  setDiscountMode("pct");
  $("disc-apply").focus();
});
$("disc-cancel").onclick = closeDiscountModal;
$("disc-clear").onclick = () => {
  const it = state.cart[discIndex];
  if (!it) { closeDiscountModal(); return; }
  if (it.orig_price_czk) it.price_czk = it.orig_price_czk;
  if (it.orig_label !== undefined) it.label = it.orig_label;
  if (it.orig_suffix !== undefined) it.label_suffix = it.orig_suffix;
  delete it.discount;
  forgetPendingCart();
  closeDiscountModal();
  renderCart();
  updatePoleDisplay(it.label, fmtCzk(cartTotalHale()));
  toast("Sleva zrušena");
};
$("disc-apply").onclick = () => {
  const it = state.cart[discIndex];
  if (!it) { closeDiscountModal(); return; }
  if (!it.orig_price_czk) {
    it.orig_price_czk = it.price_czk;
    it.orig_label = it.label;
    it.orig_suffix = it.label_suffix || null;
  }
  const origHale = czkToHale(it.orig_price_czk) || 0;
  const raw = $("disc-value").value.trim();
  const res = computeItemDiscount(origHale, discMode, raw);
  if (!res.ok) return;
  const origLabel = it.orig_label ?? it.label;
  it.price_czk = fmtPriceInput(res.newHale);
  it.label_suffix = it.orig_suffix || null;
  it.label = origLabel;
  it.discount = { mode: discMode, raw, discHale: res.discHale, label: res.label, cartTag: res.cartTag };
  forgetPendingCart();
  closeDiscountModal();
  renderCart();
  updatePoleDisplay(it.label, fmtCzk(cartTotalHale()));
  toast(`Sleva použita: ${fmtCzk(res.newHale)}`);
};

/* --- Quantity popup (#qty-modal) for scanner-enabled rows --- */
let qtyIndex = -1;
let qtyReplaceOnDigit = false;

function openQtyModal(index) {
  if (!isScannerEnabled()) return;
  const it = state.cart[index];
  if (!it || isLinkedAddon(it) || !(it.unit_price_hale > 0) || it.discount) return;
  qtyIndex = index;
  qtyReplaceOnDigit = true;
  $("qty-item").textContent = `${it.label} — ${fmtCzk(it.unit_price_hale)} / ks`;
  $("qty-value").value = String(it.qty || 1);
  updateQtyPreview();
  $("qty-modal").classList.remove("hidden");
  $("qty-value").focus();
  $("qty-value").select();
}

function closeQtyModal() {
  qtyIndex = -1;
  qtyReplaceOnDigit = false;
  $("qty-modal").classList.add("hidden");
}

function parsedModalQty() {
  const raw = String($("qty-value").value || "").trim();
  if (!/^\d+$/.test(raw)) return null;
  const n = parseInt(raw, 10);
  return Number.isSafeInteger(n) ? n : null;
}

function updateQtyPreview() {
  const it = state.cart[qtyIndex];
  const prev = $("qty-preview");
  const apply = $("qty-apply");
  if (!it || !(it.unit_price_hale > 0)) { apply.disabled = true; return; }
  const n = parsedModalQty();
  if (n === null || n > 9999) {
    prev.className = "disc-preview err";
    prev.textContent = "Zadejte 1 až 9999 kusů.";
    apply.disabled = true;
    return;
  }
  if (n === 0) {
    prev.className = "disc-preview";
    prev.textContent = "Položka se odebere";
    apply.disabled = false;
    return;
  }
  const linkedIdx = findLinkedAddonIndex(it);
  const linked = linkedIdx >= 0 ? state.cart[linkedIdx] : null;
  const nextHale = it.unit_price_hale * n;
  const curHale = czkToHale(it.price_czk) ?? 0;
  const linkedNextHale = linked ? linked.unit_price_hale * n : 0;
  const linkedCurHale = linked ? (czkToHale(linked.price_czk) ?? 0) : 0;
  if (cartTotalHale() - curHale - linkedCurHale + nextHale + linkedNextHale > MAX_AMOUNT_HALE) {
    prev.className = "disc-preview err";
    prev.textContent = "Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat.";
    apply.disabled = true;
    return;
  }
  prev.className = "disc-preview";
  prev.textContent = linked
    ? `Celkem: ${fmtCzk(nextHale + linkedNextHale)}`
    : `Celkem: ${fmtCzk(nextHale)}`;
  apply.disabled = false;
}

function stepModalQty(delta) {
  const cur = parsedModalQty() ?? 1;
  const next = Math.max(0, Math.min(9999, cur + delta));
  qtyReplaceOnDigit = false;
  $("qty-value").value = String(next);
  updateQtyPreview();
}

$("qty-minus").onclick = () => { stepModalQty(-1); $("qty-value").focus(); };
$("qty-plus").onclick = () => { stepModalQty(1); $("qty-value").focus(); };
$("qty-value").addEventListener("input", () => { qtyReplaceOnDigit = false; updateQtyPreview(); });
$("qty-value").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !$("qty-apply").disabled) {
    if (isScannerEnabled() && isScanBurst(5)) return;
    e.preventDefault();
    $("qty-apply").click();
  }
});
$("qty-keypad").addEventListener("mousedown", (e) => {
  if (e.target.closest("button[data-qk]")) e.preventDefault();
});
$("qty-keypad").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-qk]");
  if (!b) return;
  const k = b.dataset.qk;
  const input = $("qty-value");
  if (k === "clear") {
    input.value = "";
    qtyReplaceOnDigit = false;
  } else if (k === "back") {
    input.value = qtyReplaceOnDigit ? "" : input.value.slice(0, -1);
    qtyReplaceOnDigit = false;
  } else {
    input.value = qtyReplaceOnDigit ? k : (input.value + k).slice(0, 4);
    qtyReplaceOnDigit = false;
  }
  updateQtyPreview();
  input.focus();
});
$("qty-cancel").onclick = closeQtyModal;
$("qty-apply").onclick = () => {
  const it = state.cart[qtyIndex];
  const n = parsedModalQty();
  if (!it || n === null || n > 9999) return;
  const idx = qtyIndex;
  const curQty = it.qty || 1;
  closeQtyModal();
  if (n === 0) {
    adjustCartItemQty(idx, -curQty);
  } else {
    adjustCartItemQty(idx, n - curQty);
  }
};

/* --- Buyer details + the "over 10 000 Kč" question --- */
// Over this amount a tax document needs the buyer's name and address.
const FULL_DOCUMENT_LIMIT_HALE = 1000000;
let buyerWanted = false; // the customer wants a document for a company

const BUYER_FIELDS = { buyer_ico: "buyer-ico", buyer_dic: "buyer-dic", buyer_name: "buyer-name", buyer_address: "buyer-address" };

function getBuyer() {
  const on = buyerWanted;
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
  buyerWanted = on;
  $("firm-ask").classList.toggle("hidden", on);
  $("b2b-fields").classList.toggle("hidden", !on);
  $("firm-continue").classList.toggle("hidden", !on);
}

// Asked every time, so a wrong answer can always be changed by going back.
function askDocumentType() {
  if (document.activeElement) document.activeElement.blur();
  showBuyerFields(buyerWanted);
  $("firm-modal").classList.remove("hidden");
}

$("firm-yes").onclick = () => {
  showBuyerFields(true);
  $("buyer-ico").focus();
};
$("firm-no").onclick = () => {
  cancelAresLookup();
  setBuyer(null);
  $("firm-modal").classList.add("hidden");
  showPayModal("cash");
};
$("firm-back").onclick = () => {
  cancelAresLookup();
  // From the company form back to the question, from the question back to the goods.
  if (buyerWanted) setBuyer(null);
  else $("firm-modal").classList.add("hidden");
};
$("firm-continue").onclick = () => {
  const b = getBuyer();
  if (!b.buyer_name || !b.buyer_address) {
    toast("Napište IČO a stiskněte „Najít firmu“, nebo vyplňte název a sídlo.", true);
    $(b.buyer_ico ? "buyer-name" : "buyer-ico").focus();
    return;
  }
  $("firm-modal").classList.add("hidden");
  showPayModal("cash");
};

let aresCtrl = null;
let aresSeq = 0;

function cancelAresLookup() {
  aresSeq++;
  if (aresCtrl) {
    aresCtrl.abort();
    aresCtrl = null;
  }
  $("btn-ares").disabled = false;
  $("btn-ares").textContent = "Najít firmu";
}

async function loadFromAres() {
  const ico = $("buyer-ico").value.trim();
  if (!ico) { $("buyer-ico").focus(); return; }
  cancelAresLookup();
  const seq = aresSeq;
  $("btn-ares").disabled = true;
  $("btn-ares").textContent = "Hledám…";
  const ctrl = new AbortController();
  aresCtrl = ctrl;
  let timedOut = false;
  const timer = setTimeout(() => { timedOut = true; ctrl.abort(); }, 15000);
  try {
    const r = await fetch(`/api/ares/${encodeURIComponent(ico)}`, { signal: ctrl.signal });
    const d = await r.json();
    if (seq !== aresSeq || $("buyer-ico").value.trim() !== ico) return;
    if (!r.ok) { toast(d.error || "Seznam firem teď neodpovídá. Vyplňte název a sídlo ručně.", true); return; }
    const c = d.company;
    setBuyer({ buyer_ico: c.ico, buyer_dic: c.dic, buyer_name: c.name, buyer_address: c.address });
    if (c.ended) toast("POZOR: tato firma už podle úřadů neexistuje.", true);
    $("buyer-ico").blur();
  } catch (e) {
    if (seq !== aresSeq) return;
    toast(timedOut ? "Seznam firem neodpověděl včas. Vyplňte název a sídlo ručně." : "Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  } finally {
    clearTimeout(timer);
    if (seq === aresSeq) {
      aresCtrl = null;
      $("btn-ares").disabled = false;
      $("btn-ares").textContent = "Najít firmu";
    }
  }
}
$("btn-ares").onclick = () => loadFromAres();
$("buyer-ico").onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); loadFromAres(); } };
// Another IČO means another company: abort any in-flight lookup and clear previous details.
$("buyer-ico").oninput = () => {
  cancelAresLookup();
  for (const id of ["buyer-name", "buyer-address", "buyer-dic"]) $(id).value = "";
};

$("btn-clear-cart").onclick = () => {
  if (!state.cart.length) return;
  ask(`Smazat celý nákup za ${fmtCzk(cartTotalHale())}?`, "Ano, smazat", "Ne, nechat", emptyCart);
};

function emptyCart() {
  // Do NOT clear the pending checkout here: if the last sale was saved but its
  // answer got lost, the reconnect check still has to find it.
  cancelAresLookup();
  checkoutGen++;
  state.cart = [];
  forgetPendingCart();
  dismissUndo();
  setBuyer(null);
  if (state.firstGroup !== undefined) showFirstGroup();
  renderCart();
  showPoleIdle();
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
  $("parked-count").textContent = String(n);
  $("parked-count").classList.toggle("hidden", !n);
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

// One button, as in GoKasa: an open order is put aside, an empty screen shows
// the orders waiting.
$("btn-park").onclick = () => {
  if (saleInFlight || priceIsWaiting()) return;
  if (state.cart.length) {
    if (parkCart()) toast("Nákup je odložený. Zpět ho vrátíte stejným tlačítkem s hodinami.");
    return;
  }
  if (!loadParked().length) { toast("Žádný nákup není odložený."); return; }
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
    const total = order.cart.reduce((s, it) => s + cartLineHale(it), 0);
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
  if (!order || state.cart.length) return;
  dismissUndo();
  saveParked(loadParked().filter((o) => o.ts !== ts));
  if (order.pending) savePendingCheckout(order.pending);
  checkoutGen++;
  state.cart = order.cart;
  renderCart();
  updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
}

/* Parse decimal string into scaled BigInt with at most `maxDecimals` places. */
function decimalToScaled(raw, maxDecimals) {
  const m = /^(\d+)(?:[.,](\d+))?$/.exec(String(raw || "").trim());
  if (!m) return { ok: false, reason: "format" };
  const frac = m[2] || "";
  if (frac.length > maxDecimals) return { ok: false, reason: "decimals" };
  const scale = 10n ** BigInt(maxDecimals);
  const val = BigInt(m[1]) * scale + BigInt(frac.padEnd(maxDecimals, "0"));
  return { ok: true, value: val };
}

/* Parse either a plain amount ("85" / "125,50"), an optional leading minus
 * ("-100" / "-2×50") for a walk-in no-receipt return, or a multiplier expression
 * ("1,5×99" / "0,125×200") for measured items (fabric meters, weight, multi-packs).
 * Returns { ok: true, hale, price_czk, suffix } or { ok: false, error, incomplete? }. */
function parsePriceInput(raw) {
  const s = String(raw || "").trim().replace(/\s+/g, "");
  if (!s) return { ok: false, empty: true, error: null };
  if (s.includes("+")) {
    return { ok: false, error: "U ceny znaménko nepište. Zadejte kladnou částku." };
  }
  const neg = s.startsWith("-");
  const body = neg ? s.slice(1) : s;
  if (!body) {
    return { ok: false, incomplete: true, isReturn: true, error: "Vrácení: napište částku a klikněte na zboží" };
  }
  if (neg && body.includes("-")) {
    return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
  }
  if (!neg && body.includes("-")) {
    if (body.includes("×")) {
      return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
    }
    const parts = body.split("-");
    if (parts.length !== 2 || !parts[0]) {
      return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
    }
    if (!parts[1]) {
      return { ok: false, incomplete: true, error: "Napište slevu v Kč" };
    }
    const origRes = decimalToScaled(parts[0], 2);
    if (!origRes.ok) {
      const msg = origRes.reason === "decimals"
        ? "Cena má nejvýše dvě desetinná místa (haléře)."
        : "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99.";
      return { ok: false, error: msg };
    }
    const discRes = decimalToScaled(parts[1], 2);
    if (!discRes.ok) {
      const msg = discRes.reason === "decimals"
        ? "Cena má nejvýše dvě desetinná místa (haléře)."
        : "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99.";
      return { ok: false, error: msg };
    }
    if (origRes.value <= 0n || discRes.value <= 0n) {
      return { ok: false, error: "Sleva musí být menší než cena položky." };
    }
    if (origRes.value > BigInt(MAX_AMOUNT_HALE)) {
      return { ok: false, error: "Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat." };
    }
    if (discRes.value >= origRes.value) {
      return { ok: false, error: "Sleva musí být menší než cena položky." };
    }
    const origHale = Number(origRes.value);
    const discHale = Number(discRes.value);
    const finalHale = origHale - discHale;
    return {
      ok: true,
      hale: finalHale,
      origHale,
      inlineDiscount: true,
      discount: {
        mode: "czk",
        raw: parts[1].replace(".", ","),
        discHale,
        label: "",
        cartTag: `-${fmtShortCzk(discHale)} Kč`,
      },
      price_czk: fmtPriceInput(finalHale),
      suffix: null,
    };
  }
  const sign = neg ? -1 : 1;
  if (body.includes("×")) {
    const parts = body.split("×");
    if (parts.length !== 2 || !parts[0]) {
      return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
    }
    if (!parts[1]) {
      return { ok: false, incomplete: true, error: "Napište cenu za metr nebo kus" };
    }
    const qtyRes = decimalToScaled(parts[0], 3);
    if (!qtyRes.ok) {
      return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
    }
    const unitRes = decimalToScaled(parts[1], 2);
    if (!unitRes.ok) {
      const msg = unitRes.reason === "decimals"
        ? "Cena má nejvýše dvě desetinná místa (haléře)."
        : "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99.";
      return { ok: false, error: msg };
    }
    if (qtyRes.value <= 0n || unitRes.value <= 0n) {
      return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
    }
    const haleBig = (qtyRes.value * unitRes.value + 500n) / 1000n;
    if (haleBig <= 0n) {
      return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
    }
    if (haleBig > BigInt(MAX_AMOUNT_HALE)) {
      return { ok: false, error: "Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat." };
    }
    const hale = sign * Number(haleBig);
    const qtyDisp = parts[0].replace(".", ",");
    const unitDisp = parts[1].replace(".", ",");
    const wholeQty = qtyRes.value % 1000n === 0n ? Math.min(9999, Number(qtyRes.value / 1000n)) : 1;
    return { ok: true, hale, qty: wholeQty, price_czk: fmtPriceInput(hale), suffix: `${qtyDisp} × ${unitDisp} Kč` };
  }
  const plain = decimalToScaled(body, 2);
  if (!plain.ok) {
    const msg = plain.reason === "decimals"
      ? "Cena má nejvýše dvě desetinná místa (haléře)."
      : "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99.";
    return { ok: false, error: msg };
  }
  if (plain.value <= 0n) {
    return { ok: false, error: "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99." };
  }
  if (plain.value > BigInt(MAX_AMOUNT_HALE)) {
    return { ok: false, error: "Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat." };
  }
  const hale = sign * Number(plain.value);
  return { ok: true, hale, price_czk: fmtPriceInput(hale), suffix: null };
}

function parsePriceExpr(raw) {
  const res = parsePriceInput(raw);
  return res.ok ? res : null;
}

function syncPriceInput() {
  const res = parsePriceInput(state.price);
  const neg = state.price.startsWith("-");
  if (!state.price) {
    $("price-display").textContent = "0,00";
  } else if (res.ok && (res.suffix || res.inlineDiscount)) {
    $("price-display").textContent = `${state.price} = ${fmtPriceInput(res.hale)}`;
  } else {
    $("price-display").textContent = state.price;
  }
  $("price-display").classList.toggle("is-return", neg);
  const minusKey = document.querySelector('.gk-keypad button[data-k="-"]');
  if (minusKey) {
    minusKey.classList.toggle("on", neg);
    minusKey.setAttribute("aria-pressed", String(neg));
  }

  const hint = $("display-line1");
  const what = state.selected ? state.selected.label : "zboží";
  hint.classList.toggle("price-error", Boolean(state.price && !res.ok && !res.incomplete));
  if (res.ok && res.hale < 0) hint.textContent = `Vrácení ${fmtCzk(res.hale)} — klikněte na ${what}`;
  else if (res.ok && res.inlineDiscount) hint.textContent = `Sleva ${fmtCzk(res.discount.discHale)} — klikněte na ${what}`;
  else if (res.ok) hint.textContent = `Teď klikněte na ${what}`;
  else if (state.price && res.error) hint.textContent = res.error;
  else if (state.selected) hint.textContent = `${what}: napište cenu`;
  else hint.textContent = "Napište cenu a klikněte na zboží";
}

function appendKeypadChar(k) {
  if (k === "clear") {
    state.price = "";
    state.selected = null;
    showGroup(state.group);
  } else if (k === "back") {
    state.price = state.price.slice(0, -1);
  } else if (k === "-") {
    if (!state.price) state.price = "-";
    else if (state.price === "-") state.price = "";
    else if (!state.price.startsWith("-") && !state.price.includes("-") && !state.price.includes("×")) state.price += "-";
  } else if (k === ",") {
    const body = state.price.startsWith("-") ? state.price.slice(1) : state.price;
    const curSeg = body.split(/[×-]/).pop() || "";
    if (!curSeg.includes(",")) state.price += curSeg ? "," : "0,";
  } else if (k === "×") {
    const body = state.price.startsWith("-") ? state.price.slice(1) : state.price;
    if (body && !body.includes("×") && !body.includes("-")) state.price += "×";
  } else {
    state.price += k;
  }
  syncPriceInput();
}

document.querySelectorAll(".gk-keypad button").forEach((b) => {
  b.onclick = () => appendKeypadChar(b.dataset.k);
});

const RETURN_LIMIT_MSG = "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky.";
const ZERO_TOTAL_MSG = "Celkem je 0,00 Kč. Výměnu za stejnou cenu zadejte zvlášť, nebo použijte Storno.";

function addItemForButton(button) {
  if (!button || !state.price) return;
  if (saleInFlight) {
    toast("Počkejte, ukládám prodej — položku zadejte znovu.", true);
    return;
  }
  const parsed = parsePriceInput(state.price);
  if (!parsed.ok) {
    toast(parsed.error || "Tahle cena nejde použít. Napište třeba 85, nebo 1,5 × 99.", true);
    playSound("error");
    return;
  }
  const isReturn = parsed.hale < 0;
  if (isReturn) {
    if (cartNegativeAbsHale() + Math.abs(parsed.hale) > FULL_DOCUMENT_LIMIT_HALE) {
      toast(RETURN_LIMIT_MSG, true);
      playSound("error");
      return;
    }
  } else if (cartTotalHale() + parsed.hale > MAX_AMOUNT_HALE) {
    toast("Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat.", true);
    playSound("error");
    return;
  }
  const maxHale = button.typical_max_czk * 100;
  // Scanned goods were waiting for this price, but other goods were tapped: never drop them in silence.
  const waiting = state.selected?.barcode && state.selected.barcode !== button.barcode ? state.selected.label : "";
  const commit = () => {
    const qty = parsed.qty || 1;
    const addon = isReturn ? null : (button.addon || null);
    const addonLineHale = addon ? addon.price_hale * qty : 0;
    let mainHale = parsed.hale;
    let mainOrigHale = parsed.inlineDiscount ? parsed.origHale : parsed.hale;
    if (addon && addon.included_in_price) {
      if (parsed.hale <= addonLineHale) {
        toast(`Cena musí být vyšší než příplatek „${addon.name}“ (${fmtCzk(addonLineHale)}).`, true);
        playSound("error");
        return;
      }
      mainHale = parsed.hale - addonLineHale;
      mainOrigHale = mainOrigHale - addonLineHale;
    } else if (addon) {
      if (cartTotalHale() + parsed.hale + addonLineHale > MAX_AMOUNT_HALE) {
        toast("Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat.", true);
        playSound("error");
        return;
      }
    }
    const displayLabel = parsed.suffix
      ? `${button.label} (${parsed.suffix})`
      : button.label;
    playSound("item");
    const uid = addon ? nextCartUid() : null;
    const rowItem = {
      uid,
      position: button.position,
      label: displayLabel,
      vat_rate: button.vat_rate,
      qty,
      price_czk: fmtPriceInput(mainHale),
      label_suffix: parsed.suffix,
      barcode: button.barcode || null,
    };
    if (parsed.inlineDiscount && parsed.discount) {
      rowItem.orig_price_czk = fmtPriceInput(mainOrigHale);
      rowItem.orig_label = displayLabel;
      rowItem.orig_suffix = parsed.suffix || null;
      rowItem.discount = parsed.discount;
    }
    state.cart.push(rowItem);
    if (addon) {
      state.cart.push(makeAddonCartItem(addon, qty, uid));
    }
    const shownTotalHale = mainHale + addonLineHale;
    state.price = "";
    state.selected = null;
    showGroup(state.group);
    syncPriceInput();
    $("display-line1").textContent = `Přidáno: ${displayLabel} (${fmtCzk(shownTotalHale)})`;
    renderCart();
    updatePoleDisplay(displayLabel, fmtCzk(cartTotalHale()));
    if (waiting) toast(`Pípnuté zboží NEBYLO přidáno: ${waiting}. Pípněte ho znovu.`, true);
  };
  if (Math.abs(parsed.origHale || parsed.hale) > maxHale) {
    ask(`Opravdu zadat částku ${fmtCzk(parsed.hale)}?`, "Ano, zadat", "Ne, opravit", commit);
  } else {
    commit();
  }
}

/* --- Laser barcode scanner handling (USB HID keyboard wedge + optional serial COM) --- */
let pendingUnknownCode = null;
let pendingScanQtyValue = 1;

function consumePendingScanQty() {
  const m = /^(\d{1,4})×$/.exec(String(state.price || "").trim().replace(/\s+/g, ""));
  if (!m) return 1;
  const n = Math.min(9999, Math.max(1, parseInt(m[1], 10) || 1));
  state.price = "";
  syncPriceInput();
  return n;
}

// An unpriced scan has no price yet, so its N× goes back on the keypad for the price typed next.
function restoreScanQty(qty) {
  if (qty <= 1 || state.price.includes("×")) return;
  state.price = `${qty}×${state.price}`;
  syncPriceInput();
}

function adjustCartItemQty(index, delta) {
  if (!isScannerEnabled()) return;
  const it = state.cart[index];
  if (!it || isLinkedAddon(it) || !(it.unit_price_hale > 0) || it.discount) return;
  const curQty = it.qty || 1;
  const nextQty = curQty + delta;
  const linkedIdx = findLinkedAddonIndex(it);
  const linked = linkedIdx >= 0 ? state.cart[linkedIdx] : null;
  if (nextQty <= 0) {
    const [removed] = state.cart.splice(index, 1);
    const removedList = [removed];
    const lIdx = findLinkedAddonIndex(removed);
    if (lIdx >= 0) {
      const [lRemoved] = state.cart.splice(lIdx, 1);
      removedList.push(lRemoved);
    }
    forgetPendingCart();
    showUndo(removedList.length > 1 ? removedList : removed, index);
    renderCart();
    if (state.cart.length) updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
    else showPoleIdle();
    return;
  }
  if (nextQty > 9999) return;
  const nextHale = it.unit_price_hale * nextQty;
  const curHale = czkToHale(it.price_czk) ?? 0;
  const linkedNextHale = linked ? linked.unit_price_hale * nextQty : 0;
  const linkedCurHale = linked ? (czkToHale(linked.price_czk) ?? 0) : 0;
  if (cartTotalHale() - curHale - linkedCurHale + nextHale + linkedNextHale > MAX_AMOUNT_HALE) {
    toast("Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat.", true);
    playSound("error");
    return;
  }
  it.qty = nextQty;
  it.price_czk = fmtPriceInput(nextHale);
  if (linked) {
    linked.qty = nextQty;
    linked.price_czk = fmtPriceInput(linkedNextHale);
  }
  forgetPendingCart();
  renderCart();
  updatePoleDisplay(it.label, fmtCzk(cartTotalHale()));
}

function addScannedItemToCart(position, label, vatRate, unitHale, qty, code, addon = null) {
  const isReturn = unitHale < 0;
  const addQty = Math.min(9999, Math.max(1, qty || 1));
  const effAddon = isReturn ? null : addon;
  let mainUnitHale = unitHale;
  if (effAddon && effAddon.included_in_price) {
    if (unitHale <= effAddon.price_hale) {
      toast(`Cena musí být vyšší než příplatek „${effAddon.name}“ (${fmtCzk(effAddon.price_hale)}).`, true);
      playSound("error");
      return false;
    }
    mainUnitHale = unitHale - effAddon.price_hale;
  }
  const addonUnitHale = effAddon ? effAddon.price_hale : 0;
  const addMainHale = mainUnitHale * addQty;
  const addAddonHale = addonUnitHale * addQty;
  if (isReturn) {
    if (cartNegativeAbsHale() + Math.abs(addMainHale) > FULL_DOCUMENT_LIMIT_HALE) {
      toast(RETURN_LIMIT_MSG, true);
      playSound("error");
      return false;
    }
  } else if (cartTotalHale() + addMainHale + addAddonHale > MAX_AMOUNT_HALE) {
    toast("Tahle částka je nad limit pokladny (99 999 999,99 Kč). Položku nelze přidat.", true);
    playSound("error");
    return false;
  }
  const existing = state.cart.find(
    (row) => !row.is_addon && row.barcode === code && !row.discount && row.unit_price_hale === mainUnitHale
      && (effAddon ? linkedAddonRow(row)?.addon_id === effAddon.id : !linkedAddonRow(row))
  );
  if (existing && (existing.qty || 1) + addQty <= 9999) {
    existing.qty = (existing.qty || 1) + addQty;
    existing.price_czk = fmtPriceInput(mainUnitHale * existing.qty);
    const linked = linkedAddonRow(existing);
    if (linked) {
      linked.qty = existing.qty;
      linked.price_czk = fmtPriceInput(linked.unit_price_hale * linked.qty);
    }
    playSound("item");
    $("display-line1").textContent = `Naskenováno: ${label}`;
    renderCart();
    updatePoleDisplay(label, fmtCzk(cartTotalHale()));
    toast(`Naskenováno: ${label} (${existing.qty} ks — ${fmtPriceInput((mainUnitHale + addonUnitHale) * existing.qty)} Kč)`);
    return true;
  }
  const priceStr = fmtPriceInput(addMainHale);
  const shownPriceStr = fmtPriceInput(addMainHale + addAddonHale);
  playSound("item");
  const uid = effAddon ? nextCartUid() : null;
  state.cart.push({
    uid,
    position,
    label,
    vat_rate: vatRate,
    qty: addQty,
    unit_price_hale: mainUnitHale,
    price_czk: priceStr,
    barcode: code,
  });
  if (effAddon) {
    state.cart.push(makeAddonCartItem(effAddon, addQty, uid));
  }
  $("display-line1").textContent = `Naskenováno: ${label}`;
  renderCart();
  updatePoleDisplay(label, fmtCzk(cartTotalHale()));
  toast(addQty > 1 ? `Naskenováno: ${label} (${addQty} ks — ${shownPriceStr} Kč)` : `Naskenováno: ${label} (${shownPriceStr} Kč)`);
  return true;
}

// Single entry point for EVERY scan (USB keyboard scanner and serial scanner).
// A scan must never confirm a payment and must never disappear silently.
function routeScan(code) {
  if (!isScannerEnabled()) return;
  if (saleInFlight) {
    toast("Počkejte, ukládám prodej — zboží naskenujte znovu.", true);
    return;
  }
  if (paidSale) closePay(); // the previous sale is finished, this is the next customer
  if (!$("pay-modal").classList.contains("hidden")) {
    toast("Zboží NEBYLO přidáno. Zavřete platbu křížkem a naskenujte ho znovu.", true);
    return;
  }
  if (isAnyOverlayOpen()) {
    toast("Zboží NEBYLO přidáno. Nejdřív zavřete otevřené okno.", true);
    return;
  }
  handleBarcodeScan(code);
}

// Counts every opened Pay screen and every emptied or replaced cart. A barcode answer that
// started under an older number was looked up for a cart that is no longer on screen.
let checkoutGen = 0;
function dropLateScan() {
  const paying = !$("pay-modal").classList.contains("hidden") && !paidSale;
  toast(paying
    ? "Platba probíhá — zboží naskenujte znovu po dokončení."
    : "Zboží NEBYLO přidáno. Naskenujte ho znovu.", true);
}

async function handleBarcodeScan(code) {
  const clean = String(code || "").trim();
  if (clean.length < 3) return;
  const gen = checkoutGen;
  // Taken before the lookup starts: a slower answer must not hand this scan's N× to a later scan.
  const qty = consumePendingScanQty();
  try {
    const r = await fetch(`/api/barcode/${encodeURIComponent(clean)}`);
    if (!r.ok) throw new Error(`barcode lookup ${r.status}`);
    const d = await r.json();
    if (gen !== checkoutGen || !$("pay-modal").classList.contains("hidden")) {
      dropLateScan();
      return;
    }
    if (d.found && d.item) {
      const it = d.item;
      if (it.price_hale && it.price_hale > 0) {
        const returnScan = state.price === "-";
        if (returnScan) {
          state.price = "";
          syncPriceInput();
        }
        addScannedItemToCart(
          it.button_position,
          it.label,
          it.vat_rate,
          returnScan ? -it.price_hale : it.price_hale,
          qty,
          it.code,
          returnScan ? null : (it.addon || null)
        );
      } else {
        const b = state.buttons.find((x) => x.position === it.button_position) || [...state.buttons].sort((x, y) => x.position - y.position)[0];
        if (b) {
          // Keep the barcode: the server takes the label and VAT rate from it.
          const scannedBtn = { ...b, label: it.label, vat_rate: it.vat_rate, barcode: it.code, addon: it.addon || b.addon || null };
          restoreScanQty(qty);
          if (state.price && parsePriceInput(state.price).ok) {
            selectButton(scannedBtn);
            return;
          }
          state.selected = scannedBtn;
          const shown = state.buttons.find((x) => x.position === scannedBtn.position);
          showGroup(shown ? shown.group : state.group);
          syncPriceInput();
        }
        toast(`Naskenováno: ${it.label}. Teď napište cenu.`);
      }
      return;
    }
    pendingUnknownCode = clean;
    pendingScanQtyValue = qty;
    $("bc-code").textContent = clean;
    $("bc-label").value = "";
    $("bc-price").value = "";
    $("bc-button").value = "";
    $("barcode-modal").classList.remove("hidden");
    $("bc-label").focus();
  } catch (e) {
    toast("Zboží se nenačetlo. Pípněte ho znovu.", true);
  }
}

$("bc-cancel").onclick = () => {
  $("barcode-modal").classList.add("hidden");
  pendingUnknownCode = null;
  pendingScanQtyValue = 1;
};

let bcSaveInFlight = false;
$("bc-save-add").onclick = async () => {
  if (!pendingUnknownCode || bcSaveInFlight) return;
  const label = $("bc-label").value.trim() || `Kód ${pendingUnknownCode}`;
  const priceRaw = $("bc-price").value.trim();
  const hale = czkToHale(priceRaw);
  if (hale === null || hale <= 0 || hale > MAX_AMOUNT_HALE) {
    toast("Napište cenu v korunách, třeba 35,00.", true);
    $("bc-price").focus();
    return;
  }
  if (!$("bc-button").value) {
    toast("Vyberte druh zboží. Podle něj se počítá DPH.", true);
    $("bc-button").focus();
    return;
  }
  const [posStr, vatStr] = $("bc-button").value.split(":");
  const position = parseInt(posStr, 10) || 1;
  const vat_rate = parseInt(vatStr, 10) || 0;
  const code = pendingUnknownCode;
  const gen = checkoutGen;
  bcSaveInFlight = true;
  const saveBtn = $("bc-save-add");
  const cancelBtn = $("bc-cancel");
  saveBtn.disabled = true;
  cancelBtn.disabled = true;
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 15000);
  try {
    const r = await fetch("/api/admin/barcodes", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({
        code,
        label,
        vat_rate,
        price_czk: priceRaw,
        button_position: position,
      }),
      signal: ctrl.signal,
    });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) {
      toast(d.error || "Zboží se neuložilo. Zkuste to znovu.", true);
      return;
    }
    const addQty = pendingScanQtyValue || 1;
    pendingUnknownCode = null;
    pendingScanQtyValue = 1;
    $("barcode-modal").classList.add("hidden");
    if (gen !== checkoutGen) {
      dropLateScan();
      return;
    }
    const btnForCode = state.buttons.find((x) => x.position === position);
    if (addScannedItemToCart(position, label, vat_rate, hale, addQty, code, btnForCode?.addon || null)) {
      const priceStr = fmtPriceInput(hale * addQty);
      toast(addQty > 1 ? `Uloženo a přidáno: ${label} (${addQty} ks — ${priceStr} Kč)` : `Uloženo a přidáno: ${label} (${priceStr} Kč)`);
    }
  } catch (e) {
    toast("Pokladna neodpovídá. Zboží se neuložilo, zkuste to znovu.", true);
  } finally {
    clearTimeout(timer);
    bcSaveInFlight = false;
    saveBtn.disabled = false;
    cancelBtn.disabled = false;
  }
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

function sanitizeCashInput(raw) {
  let s = String(raw ?? "").replace(/\./g, ",").replace(/[^\d,]/g, "");
  const idx = s.indexOf(",");
  if (idx >= 0) {
    const intPart = s.slice(0, idx).slice(0, 8);
    const decPart = s.slice(idx + 1).replace(/,/g, "").slice(0, 2);
    return `${intPart || "0"},${decPart}`;
  }
  return s.replace(/^0+(?=\d)/, "").slice(0, 8);
}

function parseCashInputHale(raw) {
  const s = sanitizeCashInput(raw);
  if (!s) return 0;
  const [intStr, decStr = ""] = s.split(",");
  const whole = parseInt(intStr || "0", 10) || 0;
  const dec = parseInt((decStr + "00").slice(0, 2), 10) || 0;
  return Math.min(MAX_AMOUNT_HALE, whole * 100 + dec);
}

function fmtCashEditable(hale) {
  if (!hale) return "";
  return hale % 100 === 0 ? String(hale / 100) : fmtPriceInput(hale);
}

function formatCashParts(parts) {
  if (!parts || parts.length < 2) return "";
  const counts = new Map();
  for (const v of parts) counts.set(v, (counts.get(v) || 0) + 1);
  return [...counts.entries()]
    .sort((a, b) => b[0] - a[0])
    .map(([v, c]) => (c > 1 ? `${c}×${v}` : String(v)))
    .join(" + ");
}

function addCashDenom(czk) {
  const p = state.pendingPay;
  if (!p || p.method !== "cash" || cartTotalHale() < 0) return;
  if (!p.tapped) {
    p.received = 0;
    p.tapped = true;
    p.parts = [];
  }
  if (p.typed !== null) {
    // Keep breakdown only when starting from 0; a custom typed base + bill must never show a partial sum.
    p.parts = p.received === 0 ? [] : null;
    p.typed = null;
  }
  p.received = Math.min(MAX_AMOUNT_HALE, p.received + czk * 100);
  if (Array.isArray(p.parts)) p.parts.push(czk);
  p.replaceNext = true;
  updatePayModal();
}

function appendCashKey(k) {
  const p = state.pendingPay;
  if (!p || p.method !== "cash" || cartTotalHale() < 0) return;
  let s = p.typed !== null ? p.typed : (p.tapped && p.received > 0 ? fmtCashEditable(p.received) : "");
  if (k === "back") {
    s = p.tapped ? s.slice(0, -1) : "";
    p.replaceNext = false;
  } else if (k === ",") {
    if (!p.tapped || p.replaceNext) {
      s = "0,";
      p.replaceNext = false;
    } else if (!s.includes(",")) {
      s = (s || "0") + ",";
    }
  } else if (k >= "0" && k <= "9") {
    if (!p.tapped || p.replaceNext) {
      s = k;
      p.replaceNext = false;
    } else if (s.includes(",")) {
      const dec = s.split(",")[1];
      if (dec.length >= 2) return;
      s += k;
    } else {
      if (s === "0") s = k;
      else if (s.length < 8) s += k;
      else return;
    }
  }
  p.tapped = true;
  p.parts = [];
  p.typed = s;
  p.received = parseCashInputHale(s);
  updatePayModal();
}

for (const c of COINS) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "czk-coin " + c.cls;
  b.textContent = String(c.v);
  b.title = `+${c.v} Kč`;
  b.onclick = () => addCashDenom(c.v);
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
  b.onclick = () => addCashDenom(n.v);
  $("czk-notes").appendChild(b);
}

let salePreviewCtrl = null;
let salePreviewKey = "";
let salePreviewQuote = null;

// The finished sale stays on the payment screen after its cart has been emptied.
let paidSale = null;

function buildSalePreviewPayload(method, cart) {
  return {
    payment_method: method || "cash",
    items: cart.map((it) => ({
      line_hale: cartLineHale(it),
      vat_rate: it.vat_rate || 0,
    })),
  };
}

function requestSalePreview(key) {
  if (key === salePreviewKey && salePreviewQuote) return;
  salePreviewKey = key;
  salePreviewQuote = null;
  if (salePreviewCtrl) salePreviewCtrl.abort();
  const ctrl = new AbortController();
  salePreviewCtrl = ctrl;
  fetch("/api/sale/preview", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
    body: key,
    signal: ctrl.signal,
  })
    .then((r) => (r.ok ? r.json() : null))
    .then((q) => {
      if (q && key === salePreviewKey) {
        salePreviewQuote = q;
        renderPaperPreview();
      }
    })
    .catch(() => {});
}

function renderPaperPreview() {
  const { cart, pay: p, buyer } = paidSale || { cart: state.cart, pay: state.pendingPay, buyer: getBuyer() };
  if (!cart.length) return;
  const method = p ? p.method : "cash";
  const key = JSON.stringify(buildSalePreviewPayload(method, cart));
  if (key !== salePreviewKey) requestSalePreview(key);
  const quote = key === salePreviewKey ? salePreviewQuote : null;
  const total = quote ? quote.total_hale : cart.reduce((s, it) => s + cartLineHale(it), 0);
  const itemsBox = $("pay-receipt-items");
  itemsBox.innerHTML = "";
  // Like the printed receipt: a shop without DIČ is not a VAT payer and shows no VAT.
  const vatPayer = !!String(state.config?.shop?.dic ?? "").trim();

  let totalDiscount = 0;
  for (const [idx, it] of cart.entries()) {
    const hale = cartLineHale(it);
    const discHale = it.discount ? (it.discount.discHale || 0) : 0;
    const origHale = hale + discHale;
    totalDiscount += discHale;
    const rate = it.vat_rate || 0;

    const row = document.createElement("div");
    row.className = "pr-item" + (it.is_addon ? " is-addon" : "") + (hale < 0 ? " is-return" : "");
    const top = document.createElement("div");
    top.className = "pr-item-name";
    const baseName = discHale > 0 ? (it.orig_label ?? it.label) : it.label;
    top.textContent = it.is_addon ? `+ ${baseName}` : `${idx + 1}  ${baseName}`;
    const sub = document.createElement("div");
    sub.className = "pr-item-sub";
    const left = document.createElement("span");
    left.textContent = vatPayer ? `${rate} % DPH` : "";
    const right = document.createElement("span");
    right.textContent = `${fmtPriceInput(origHale)} Kč`;
    sub.appendChild(left);
    sub.appendChild(right);
    row.appendChild(top);
    row.appendChild(sub);
    if (discHale > 0) {
      const drow = document.createElement("div");
      drow.className = "pr-item-sub";
      const dl = document.createElement("span");
      dl.textContent = it.discount.label ? `Sleva (${it.discount.label})` : "Sleva";
      const dr = document.createElement("span");
      dr.textContent = `-${fmtPriceInput(discHale)} Kč`;
      drow.appendChild(dl);
      drow.appendChild(dr);
      row.appendChild(drow);
    }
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
  const isPayout = total < 0;
  addLine("Počet položek:", String(cart.length), false);
  if (totalDiscount > 0) addLine("Celkem sleva:", fmtCzk(-totalDiscount), false);
  addLine("Celkem:", fmtCzk(total), true);
  if (p && p.method === "cash") {
    const sign = total < 0 ? -1 : 1;
    const payable = quote ? quote.payable_hale : sign * Math.floor((Math.abs(total) + 50) / 100) * 100;
    if (payable !== total) {
      addLine("Zaokrouhlení:", fmtCzk(payable - total), false);
      addLine(isPayout ? "Vráceno:" : "K úhradě:", fmtCzk(payable), true);
    }
    if (!isPayout) {
      addLine("Přijato:", fmtCzk(p.received), false);
      if (p.received > payable) addLine("Vrátit:", fmtCzk(p.received - payable), false);
    }
  }
  addLine("Platba:", METHOD_NAMES[method], false);
  if (!isPayout && buyer.buyer_name) addLine("Na firmu:", buyer.buyer_name, false);

  if (!vatPayer) return;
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
  for (const row of (quote && quote.vat_rows) || []) {
    const tr = document.createElement("tr");
    for (const v of [
      `${row.rate}%`,
      fmtPriceInput(row.netto_hale),
      fmtPriceInput(row.dph_hale),
      fmtPriceInput(row.gross_hale),
    ]) {
      const td = document.createElement("td");
      td.textContent = v;
      tr.appendChild(td);
    }
    tbl.appendChild(tr);
  }
  foot.appendChild(tbl);
}

const METHOD_NAMES = { cash: "Hotově", card: "Karta", qr: "QR kód" };

function openPayModal(method) {
  if (!state.cart.length || priceIsWaiting()) return;
  if (!cartPairsOk()) { toast(PAIR_BROKEN_MSG, true); return; }
  const total = cartTotalHale();
  if (total === 0) {
    toast(ZERO_TOTAL_MSG, true);
    playSound("error");
    return;
  }
  if (cartNegativeAbsHale() > FULL_DOCUMENT_LIMIT_HALE) {
    toast(RETURN_LIMIT_MSG, true);
    playSound("error");
    return;
  }
  if (total > FULL_DOCUMENT_LIMIT_HALE && !cartHasNegative()) { askDocumentType(); return; }
  showPayModal(method);
}

function showPayModal(method) {
  const isPayout = cartTotalHale() < 0;
  const wanted = method || "cash";
  const chosen = isPayout ? (wanted === "card" ? "card" : "cash") : (wanted === "cash" && cartTotalHale() > CASH_LIMIT_HALE ? "card" : wanted);
  checkoutGen++;
  // Default received = exact total so cashier can tap Confirm immediately for exact cash,
  // tap coins/banknotes to add them together, or type their own amount.
  state.pendingPay = {
    method: chosen,
    received: payableHale(chosen),
    tapped: false,
    parts: [],
    typed: null,
    replaceNext: true,
    keypadOpen: false,
  };
  $("pay-total").classList.toggle("is-return", isPayout);
  $("pay-modal").classList.remove("hidden");
  if (!$("toast").classList.contains("err")) $("toast").classList.add("hidden"); // an old note must not cover the amount
  // On a small screen "Confirm" appears right under "Pay": a double tap must not pay by itself.
  blockTaps($("pay-confirm"), 500);
  updatePayModal();
}

function updatePayModal() {
  const p = state.pendingPay;
  if (!p) return;
  const isPayout = cartTotalHale() < 0;
  const cashBlocked = !isPayout && cartTotalHale() > CASH_LIMIT_HALE;
  if (cashBlocked && p.method === "cash") p.method = "card";
  if (isPayout && p.method === "qr") p.method = "cash";
  $("pm-cash").disabled = cashBlocked;
  $("pm-cash-limit").classList.toggle("hidden", !cashBlocked);
  $("pm-qr").classList.toggle("hidden", isPayout || !state.config?.qr_enabled);
  const total = payableHale(p.method);
  // Until the cashier taps a coin or note, "received" follows the exact amount.
  if (!p.tapped) p.received = total;
  p.shownCartHale = cartTotalHale();
  p.shownTotalHale = total;
  $("pay-title").textContent = isPayout ? "Vrácení peněz" : "Platba";
  $("pay-total").textContent = fmtCzk(total);
  $("pay-total").classList.toggle("is-return", total < 0);
  $("cash-pad").classList.toggle("hidden", isPayout || p.method !== "cash");
  for (const m of ["cash", "card", "qr"]) {
    const pill = $("pm-" + m);
    pill.classList.toggle("selected", p.method === m);
    pill.setAttribute("aria-pressed", String(p.method === m));
  }
  slideChoice(document.querySelector(".checkout-methods"));
  $("qr-pad").classList.toggle("hidden", isPayout || p.method !== "qr");
  if (!isPayout && p.method === "qr" && p.qrAmountHale !== total) reserveQr(p);
  const qrWaiting = !isPayout && p.method === "qr" && !p.qrNo;
  const qrReserveFailed = qrWaiting && p.qrReserveFailed === total;
  const qrReady = syncQrPicture(
    !isPayout && p.method === "qr" && p.qrNo ? `${total}|${p.qrNo}` : "",
    `/api/qr-payment?amount_hale=${total}&vs=${p.qrNo}`,
    qrWaiting && !qrReserveFailed,
    qrReserveFailed
  );
  const payoutAmount = fmtCzk(Math.abs(total));
  $("pay-confirm").textContent = p.method === "qr" ? "PENÍZE PŘIŠLY, POTVRDIT"
    : isPayout ? (p.method === "card" ? `Vrátit ${payoutAmount} na kartu` : `Vrátit ${payoutAmount} v hotovosti`)
    : "POTVRDIT PLATBU";
  const showPad = !!p.keypadOpen;
  $("cash-denominations").classList.toggle("hidden", showPad);
  $("cash-keypad").classList.toggle("hidden", !showPad);
  const modeBtn = $("btn-rcv-keypad");
  const modeKey = String(showPad);
  if (modeBtn.dataset.mode !== modeKey) {
    modeBtn.dataset.mode = modeKey;
    modeBtn.classList.toggle("on", showPad);
    modeBtn.setAttribute("aria-pressed", modeKey);
    const modeLabel = showPad ? "Zpět na bankovky a mince" : "Zadat částku čísly";
    modeBtn.title = modeLabel;
    modeBtn.setAttribute("aria-label", modeLabel);
    modeBtn.querySelector(".rcv-ic-pad").classList.toggle("hidden", showPad);
    modeBtn.querySelector(".rcv-ic-notes").classList.toggle("hidden", !showPad);
  }
  $("received").value = p.typed !== null ? (p.typed || "0,00") : fmtPriceInput(p.received);
  const partsText = formatCashParts(p.parts);
  $("received-parts").textContent = partsText;
  $("received-parts").classList.toggle("hidden", !partsText);
  const ch = p.received - total;
  $("change-lbl").textContent = ch < 0 ? "JEŠTĚ CHYBÍ" : "VRÁTIT";
  $("change").textContent = fmtCzk(Math.abs(ch));
  $("change").className = "change-val" + (ch < 0 ? " err" : "");
  const ok = isPayout ? (p.method === "cash" || p.method === "card") : (p.method === "card" || (p.method === "qr" ? qrReady : p.received >= total));
  $("pay-confirm").disabled = !ok;
  renderPaperPreview();
  if (!isPayout && p.method === "cash" && ch > 0) {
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
// The QR picture belongs to one exact (amount, variable symbol) request. Until the picture of
// that request has loaded the confirm button stays off; a failed picture offers a retry.
// Every new request, and every return to QR, asks the server again under a new address.
let qrPictureSeq = 0;
function syncQrPicture(token, url, reserving, reserveFailed) {
  const img = $("qr-code");
  if (img.dataset.qrToken !== token) {
    img.dataset.qrToken = token;
    img.dataset.qrReady = "";
    img.dataset.qrFailed = "";
    img.dataset.qrSrc = token ? `${url}&n=${++qrPictureSeq}` : "";
    if (token) img.src = img.dataset.qrSrc;
  }
  const ready = !!token && img.dataset.qrReady === img.dataset.qrSrc && img.complete && img.naturalWidth > 0;
  const failed = !!token && img.dataset.qrFailed === img.dataset.qrSrc;
  img.style.visibility = ready ? "visible" : "hidden";
  const status = failed ? "QR kód se nepodařilo načíst"
    : reserveFailed ? "QR kód se nepodařilo vytvořit."
    : (token || reserving) ? "Načítám QR kód…" : "";
  const bad = failed || reserveFailed;
  $("qr-status").textContent = status;
  $("qr-status").classList.toggle("err", bad);
  $("qr-status").classList.toggle("hidden", !status || ready);
  $("qr-retry").classList.toggle("hidden", !bad);
  return ready;
}
// Only the address the picture was asked for under counts: an older request finishing late changes nothing.
$("qr-code").addEventListener("load", () => {
  const img = $("qr-code");
  if (!img.dataset.qrSrc || img.getAttribute("src") !== img.dataset.qrSrc) return;
  img.dataset.qrReady = img.dataset.qrSrc;
  if (state.pendingPay) updatePayModal();
});
$("qr-code").addEventListener("error", () => {
  const img = $("qr-code");
  if (!img.dataset.qrSrc || img.getAttribute("src") !== img.dataset.qrSrc) return;
  img.dataset.qrFailed = img.dataset.qrSrc;
  if (state.pendingPay) updatePayModal();
});
$("qr-retry").onclick = () => {
  const p = state.pendingPay;
  if (p && !p.qrNo) {
    reserveQr(p);
    return;
  }
  $("qr-code").dataset.qrToken = "";
  updatePayModal();
};

// One bank variable symbol per QR amount, asked again whenever the amount on screen changes.
async function reserveQr(p) {
  const amountHale = payableHale("qr");
  if (p.qrAmountHale === amountHale && (p.qrNo || p.qrPending === amountHale)) return;
  p.qrNo = null;
  p.qrAmountHale = amountHale;
  p.qrPending = amountHale;
  p.qrReserveFailed = null;
  const failed = () => {
    if (state.pendingPay !== p || p.qrAmountHale !== amountHale) return;
    p.qrReserveFailed = amountHale;
    updatePayModal();
  };
  updatePayModal();
  try {
    // Atomically reserve a unique bank variable symbol bound to this exact amount.
    const r = await fetch("/api/qr-payment/reserve", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ amount_hale: amountHale }),
    });
    const d = await r.json();
    if (!r.ok) {
      toast(d.error || "Nepodařilo se připravit QR kód.", true);
      failed();
      return;
    }
    if (state.pendingPay === p && p.qrAmountHale === amountHale) {
      p.qrNo = d.vs || d.receipt_no;
      updatePayModal();
    }
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
    failed();
  } finally {
    if (p.qrPending === amountHale) p.qrPending = null;
  }
}
$("pm-qr").onclick = () => {
  const p = state.pendingPay;
  if (!p) return;
  p.method = "qr"; // at once: nothing may be confirmed as cash meanwhile
  reserveQr(p);
  updatePayModal();
};

// What the cashier saw on the Pay screen must be what gets booked: a cart changed behind it blocks the sale.
function paySnapshotMatches(p) {
  const total = payableHale(p.method);
  const img = $("qr-code");
  const qrLoaded = img.dataset.qrToken === `${total}|${p.qrNo}` && !!img.dataset.qrSrc
    && img.dataset.qrReady === img.dataset.qrSrc && img.complete && img.naturalWidth > 0;
  return p.shownCartHale === cartTotalHale() && p.shownTotalHale === total
    && (p.method !== "cash" || p.received >= total)
    && (p.method !== "qr" || (!!p.qrNo && p.qrAmountHale === total && qrLoaded));
}
// A paper code for the customer, so nobody has to turn the screen around.
$("qr-print").onclick = async () => {
  if (!state.pendingPay || !state.pendingPay.qrNo) return;
  try {
    const r = await fetch("/api/qr-payment/print", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ amount_hale: payableHale("qr"), vs: state.pendingPay.qrNo }),
    });
    toast(r.ok ? "QR kód se tiskne. Dejte ho zákazníkovi." : "QR kód se nevytiskl. Ukažte zákazníkovi obrazovku.", !r.ok);
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  }
};
$("btn-exact").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.received = payableHale(state.pendingPay.method);
  state.pendingPay.tapped = false;
  state.pendingPay.parts = [];
  state.pendingPay.typed = null;
  state.pendingPay.replaceNext = true;
  updatePayModal();
};
$("btn-rcv-clear").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.received = 0;
  state.pendingPay.tapped = true;
  state.pendingPay.parts = [];
  state.pendingPay.typed = "";
  state.pendingPay.replaceNext = false;
  updatePayModal();
};
$("btn-rcv-keypad").onclick = () => {
  const p = state.pendingPay;
  if (!p) return;
  p.keypadOpen = !p.keypadOpen;
  if (p.keypadOpen && p.typed === null) p.replaceNext = true;
  updatePayModal();
};
$("cash-keypad").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-ck]");
  if (!b) return;
  appendCashKey(b.dataset.ck);
});
$("received").addEventListener("click", () => {
  const p = state.pendingPay;
  if (!p || p.method !== "cash" || cartTotalHale() < 0) return;
  if (!p.keypadOpen) {
    p.keypadOpen = true;
    if (p.typed === null) p.replaceNext = true;
    updatePayModal();
  }
});
$("received").addEventListener("input", () => {
  const p = state.pendingPay;
  if (!p || p.method !== "cash" || cartTotalHale() < 0) return;
  const clean = sanitizeCashInput($("received").value);
  p.tapped = true;
  p.parts = [];
  p.typed = clean;
  p.replaceNext = false;
  p.received = parseCashInputHale(clean);
  updatePayModal();
});
function closePay() {
  $("pay-modal").classList.add("hidden");
  state.pendingPay = null;
  $("pay-total").classList.remove("is-return");
  $("done-total").classList.remove("is-return");
  if (!paidSale) {
    if (state.cart.length) updatePoleDisplay("Celkem", fmtCzk(cartTotalHale()));
    else showPoleIdle();
    return;
  }
  paidSale = null;
  // The next Enter belongs to the next customer, not to the button used before the payment.
  dialogReturn.delete($("pay-modal"));
  $("sale-done").classList.add("hidden");
  $("done-payout").classList.add("hidden");
  $("pay-form").classList.remove("hidden");
  document.querySelector(".checkout-left").style.visibility = "";
  if (!state.cart.length) showPoleIdle();
  blockTaps(document.querySelector("main"), 500);
}
// A tapped note keeps no focus, so the next Enter or Space confirms instead of adding it again.
$("cash-pad").addEventListener("mousedown", (e) => {
  if (e.target.closest("#received")) return;
  e.preventDefault();
  $("pm-cash").focus();
});
$("pay-cancel").onclick = closePay;
$("done-ok").onclick = closePay;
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

function goodsSignature(cart, buyer) {
  return JSON.stringify({
    items: (cart || []).map((it) => [
      it.position,
      it.price_czk,
      it.qty || 1,
      it.vat_rate,
      it.barcode || "",
      it.label_suffix || "",
      it.discount ? it.discount.discHale : 0,
      it.discount ? it.discount.label : "",
      it.addon_id || 0,
    ]),
    buyer: Object.keys(BUYER_FIELDS).map((k) => (buyer && buyer[k]) || ""),
  });
}

function cartSignature(cart, buyer, paymentMethod, qrVs, cashGivenHale) {
  return JSON.stringify({
    items: (cart || []).map((it) => [
      it.position,
      it.price_czk,
      it.qty || 1,
      it.vat_rate,
      it.barcode || "",
      it.label_suffix || "",
      it.discount ? it.discount.discHale : 0,
      it.discount ? it.discount.label : "",
      it.addon_id || 0,
    ]),
    buyer: Object.keys(BUYER_FIELDS).map((k) => (buyer && buyer[k]) || ""),
    pm: paymentMethod || "",
    qr_vs: qrVs || null,
    cash_given: cashGivenHale || null,
  });
}

let pendingCheckoutsMem = [];
const shownDrawerAlerts = new Set();

function loadPendingCheckouts() {
  try {
    const rawList = localStorage.getItem("pos_pending_checkouts");
    if (rawList) {
      const parsed = JSON.parse(rawList);
      if (Array.isArray(parsed)) {
        pendingCheckoutsMem = parsed.filter((x) => x && x.checkout_id);
        return pendingCheckoutsMem.slice();
      }
    }
    const legacy = localStorage.getItem("pos_pending_checkout");
    if (legacy) {
      const parsed = JSON.parse(legacy);
      if (parsed && parsed.checkout_id) {
        pendingCheckoutsMem = [parsed];
        return pendingCheckoutsMem.slice();
      }
    }
  } catch (e) {}
  return pendingCheckoutsMem.slice();
}

function savePendingCheckouts(list) {
  pendingCheckoutsMem = (list || []).filter((x) => x && x.checkout_id).slice(-8);
  try {
    if (pendingCheckoutsMem.length) {
      localStorage.setItem("pos_pending_checkouts", JSON.stringify(pendingCheckoutsMem));
      localStorage.setItem("pos_pending_checkout", JSON.stringify(pendingCheckoutsMem[pendingCheckoutsMem.length - 1]));
    } else {
      localStorage.removeItem("pos_pending_checkouts");
      localStorage.removeItem("pos_pending_checkout");
    }
  } catch (e) {}
}

function loadPendingCheckout() {
  const list = loadPendingCheckouts();
  return list.length ? list[list.length - 1] : null;
}

function upsertPendingCheckout(obj) {
  const list = loadPendingCheckouts().filter((x) => x.checkout_id !== obj.checkout_id);
  list.push(obj);
  savePendingCheckouts(list);
}

function clearPendingCheckoutById(checkoutId) {
  if (!checkoutId) {
    savePendingCheckouts([]);
    return;
  }
  const list = loadPendingCheckouts().filter((x) => x.checkout_id !== checkoutId);
  savePendingCheckouts(list);
}

// The cashier removed goods after a failed sale: a reload must not bring them
// back. The key stays, so a sale that was saved after all is still found.
function forgetPendingCart() {
  restoreWanted = false;
  const list = loadPendingCheckouts();
  if (!list.length) return;
  let changed = false;
  for (const item of list) {
    if (item.cart) {
      item.cart = null;
      changed = true;
    }
  }
  if (changed) savePendingCheckouts(list);
}

function setFailedPrintBanner(receiptNo, unknownOutcome = false) {
  failedPrintReceiptNo = receiptNo || null;
  const bar = $("print-fail-bar");
  const txt = $("print-fail-text");
  if (!bar) return;
  if (failedPrintReceiptNo) {
    txt.textContent = unknownOutcome
      ? `Prodej uložen (účtenka č. ${failedPrintReceiptNo}), stav tisku není jistý. Vytisknout kopii`
      : `Prodej uložen (účtenka č. ${failedPrintReceiptNo}). Vytisknout účtenku`;
    bar.classList.remove("hidden");
  } else {
    bar.classList.add("hidden");
  }
}

async function checkAttentionPrintJobs() {
  try {
    const r = await fetch("/api/print-jobs/attention");
    if (!r.ok) return;
    const d = await r.json();
    const jobs = Array.isArray(d.jobs) ? d.jobs : [];
    const printIssue = jobs.find((j) => j.status === "failed" || j.status === "unknown");
    if (printIssue) {
      setFailedPrintBanner(printIssue.receipt_no, printIssue.status === "unknown");
    }
    for (const j of jobs) {
      if ((j.drawer_status === "failed" || j.drawer_status === "unknown") && !shownDrawerAlerts.has(j.receipt_no)) {
        shownDrawerAlerts.add(j.receipt_no);
        toast(`Účtenka č. ${j.receipt_no} je uložená, ale zásuvka se nemusela otevřít. Otevřete ji ručně.`, true);
      }
    }
  } catch (e) {}
}

function watchCheckoutStatus(checkoutId, receiptNo) {
  if (!checkoutId) return;
  const delays = [200, 600, 1500, 3000];
  let idx = 0;
  const tick = async () => {
    try {
      const r = await fetch(`/api/sale/by-checkout/${encodeURIComponent(checkoutId)}`);
      if (!r.ok) return;
      const d = await r.json();
      if (!d.found) return;
      if (paidSale && $("done-print").dataset.receiptNo === String(receiptNo)) {
        if (d.pok) {
          $("pay-title").textContent = `Účtenka č. ${d.receipt_no} — hotovo`;
        }
      }
      if (d.print_failed || d.print_status === "failed" || d.print_status === "unknown") {
        setFailedPrintBanner(d.receipt_no, d.print_status === "unknown");
      }
      if ((d.drawer_status === "failed" || d.drawer_status === "unknown") && !shownDrawerAlerts.has(d.receipt_no)) {
        shownDrawerAlerts.add(d.receipt_no);
        toast(`Účtenka č. ${d.receipt_no} je uložená, ale zásuvka se neotevřela. Otevřete ji ručně.`, true);
      }
      const printDone = d.print_status !== "pending" && d.print_status !== "submitted";
      const drawerDone = d.drawer_status !== "pending";
      if (printDone && drawerDone && d.pok) return;
    } catch (e) {}
    if (idx < delays.length) {
      const wait = delays[idx++];
      setTimeout(tick, wait);
    }
  };
  setTimeout(tick, delays[idx++]);
}

// The payment screen stays open and shows what to give back, like GoKasa.
function showPaidScreen(data, pending) {
  state.pendingPay = null;
  const isPayout = data.received_hale < 0 || Boolean(data.is_storno && !data.storno_of);
  paidSale = {
    cart: pending?.cart || [],
    pay: { method: data.payment_method, received: pending?.cash_given_hale || data.received_hale },
    buyer: pending || {},
  };
  document.querySelector(".checkout-left").style.visibility = paidSale.cart.length ? "" : "hidden";
  renderPaperPreview();
  $("done-total").textContent = fmtCzk(data.received_hale);
  $("done-total").classList.toggle("is-return", isPayout);
  $("done-change-val").textContent = fmtCzk(pending?.change_hale || 0);
  $("done-change").classList.toggle("hidden", isPayout || data.payment_method !== "cash");
  $("done-payout").textContent = isPayout ? formatPayoutSentence(data) : "";
  $("done-payout").classList.toggle("hidden", !isPayout);
  $("done-print").dataset.receiptNo = String(data.receipt_no);
  $("pay-form").classList.add("hidden");
  $("sale-done").classList.remove("hidden");
  $("pay-modal").classList.remove("hidden");
  $("done-ok").focus();
  // The second tap of a double tap must not close the change before anyone has read it.
  blockTaps($("pay-modal"), 500);
}

function showCompletedSale(data, recovered, checkoutId, pendingEntry) {
  setLastReceiptNo(data.receipt_no);
  const pending = pendingEntry || loadPendingCheckouts().find((x) => x.checkout_id === checkoutId) || loadPendingCheckout();
  const qrVs = data.qr_vs || (pending && pending.qr_no);
  if (qrVs && qrVs !== data.receipt_no) {
    toast(`V bance bude variabilní symbol ${qrVs}, účtenka má číslo ${data.receipt_no}. Poznamenejte si to.`, true);
  }
  clearPendingCheckoutById(checkoutId || (pending && pending.checkout_id));
  checkoutGen++;
  state.cart = [];
  setBuyer(null);
  renderCart();
  syncPriceInput();

  const suffix = data.pok ? "hotovo" : "hotovo, na úřad se odešle později";
  const prefix = recovered ? "Prodej již byl uložen — " : "";
  $("pay-title").textContent = `${prefix}Účtenka č. ${data.receipt_no} — ${suffix}`;
  if (data.print_failed || data.print_status === "failed" || data.print_status === "unknown") {
    setFailedPrintBanner(data.receipt_no, data.print_status === "unknown");
  } else {
    // Do NOT clear an unrelated earlier failed-print banner just because this sale succeeded.
    if (failedPrintReceiptNo === data.receipt_no) {
      setFailedPrintBanner(null);
    }
  }
  playSound("sold");
  showPaidScreen(data, pending);
  schedulePoleIdle(20000);
  if (checkoutId && (data.print_status === "pending" || data.print_status === "submitted" || data.drawer_status === "pending" || !data.pok)) {
    watchCheckoutStatus(checkoutId, data.receipt_no);
  }
}

// restoreCart = true ONLY right after the page loads. The periodic check must
// never put back items the cashier has removed in the meantime.
// Another check may already be running at that moment, so the wish is remembered
// until one check gets an answer.
let restoreWanted = false;
async function reconcilePendingCheckout(restoreCart = false) {
  if (restoreCart) restoreWanted = true;
  if (saleInFlight || reconcileInFlight) return;
  reconcileInFlight = true;
  try {
    await reconcilePendingStorno();
    const pendingList = loadPendingCheckouts();
    if (!pendingList.length) {
      restoreWanted = false;
      return;
    }
    let anyRestored = false;
    for (const pending of pendingList) {
      const resp = await fetch(`/api/sale/by-checkout/${encodeURIComponent(pending.checkout_id)}`);
      if (!resp.ok) continue;
      const data = await resp.json();
      if (data.found) {
        const currentSig = cartSignature(state.cart, pending, pending.payment_method, pending.qr_no, pending.cash_given_hale);
        const currentGoodsSig = goodsSignature(state.cart, getBuyer());
        const pendingGoodsSig = pending.goods_sig || goodsSignature(pending.cart, pending);
        // The change of a sale finished just now must stay on screen.
        if (!paidSale && (!state.cart.length || currentSig === pending.sig || currentGoodsSig === pendingGoodsSig)) {
          showCompletedSale(data, true, pending.checkout_id, pending);
        } else {
          // The cashier is already serving the next customer — keep that cart and clear only this settled ID.
          setLastReceiptNo(data.receipt_no);
          clearPendingCheckoutById(pending.checkout_id);
          if (data.print_failed || data.print_status === "failed" || data.print_status === "unknown") {
            setFailedPrintBanner(data.receipt_no, data.print_status === "unknown");
          }
        }
        toast(`Předchozí prodej byl uložen — účtenka č. ${data.receipt_no}`);
      } else if (!anyRestored && restoreWanted && !state.cart.length) {
        const fresh = loadPendingCheckouts().find((x) => x.checkout_id === pending.checkout_id);
        if (Array.isArray(fresh?.cart) && fresh.cart.length) {
          state.cart = fresh.cart;
          setBuyer(fresh);
          renderCart();
          anyRestored = true;
        }
      }
    }
    restoreWanted = false;
  } catch (e) {
    // Still offline — will retry on next health check.
  } finally {
    reconcileInFlight = false;
  }
}
window.reconcilePendingCheckout = reconcilePendingCheckout;

// No taps on `el` for a while (0 = until called again), so that a double tap does
// not press whatever appears under the finger.
const tapTimers = new Map();
function blockTaps(el, ms) {
  el.classList.add("no-tap");
  clearTimeout(tapTimers.get(el));
  if (ms) tapTimers.set(el, setTimeout(() => el.classList.remove("no-tap"), ms));
}

function endSaleAttempt() {
  saleInFlight = false;
  $("pay-confirm").disabled = false;
  if (!paidSale) {
    closePay();
    $("pay-modal").classList.remove("no-tap");
  }
  renderCart();
}

async function commitSale() {
  const p = state.pendingPay;
  if (!p || !state.cart.length) return;
  if (saleInFlight) return;
  if (!cartPairsOk()) { toast(PAIR_BROKEN_MSG, true); return; }
  if (!paySnapshotMatches(p)) {
    updatePayModal();
    toast("Částka se změnila, platba NEBYLA uložena. Zkontrolujte částku a potvrďte znovu.", true);
    return;
  }
  saleInFlight = true;
  dismissUndo();
  $("pay-confirm").disabled = true;
  $("btn-pay").disabled = true;
  blockTaps($("pay-modal"), 0); // nothing about the payment may change while it is being saved

  const isPayout = cartTotalHale() < 0;
  const buyer = (isPayout || cartHasNegative()) ? {} : getBuyer();
  const qrVs = !isPayout && p.method === "qr" ? p.qrNo : null;
  const cashGivenHale = !isPayout && p.method === "cash" && p.tapped ? p.received : null;
  const goods_sig = goodsSignature(state.cart, buyer);
  const sig = cartSignature(state.cart, buyer, p.method, qrVs, cashGivenHale);
  const pendingList = loadPendingCheckouts();
  const sameGoodsOther = pendingList.filter(
    (x) => x.sig !== sig && (x.goods_sig || goodsSignature(x.cart, x)) === goods_sig
  );
  // P1-1: If an unanswered checkout exists for the same goods (e.g. cashier switched
  // payment method or cash given after a lost response), verify it with the server
  // first and block creating a new checkout_id until the server answers.
  for (const prev of sameGoodsOther) {
    const checkCtrl = new AbortController();
    const checkTimer = setTimeout(() => checkCtrl.abort(), 8000);
    try {
      const checkResp = await fetch(`/api/sale/by-checkout/${encodeURIComponent(prev.checkout_id)}`, {
        signal: checkCtrl.signal,
      });
      if (!checkResp.ok) {
        toast("Předchozí platba za stejný košík zatím nemá odpověď. Počkejte na ověření.", true);
        setTimeout(() => reconcilePendingCheckout(), 2000);
        endSaleAttempt();
        return;
      }
      const checkData = await checkResp.json();
      if (checkData.found) {
        showCompletedSale(checkData, true, prev.checkout_id, prev);
        toast(`Předchozí prodej byl uložen — účtenka č. ${checkData.receipt_no}`);
        endSaleAttempt();
        return;
      }
      // Confirmed not saved on server — safe to drop the stale unanswered attempt.
      clearPendingCheckoutById(prev.checkout_id);
    } catch (e) {
      toast("Pokladna neodpovídá. Počkejte na ověření předchozí platby, aby se prodej neuložil dvakrát.", true);
      setTimeout(() => reconcilePendingCheckout(), 2000);
      endSaleAttempt();
      return;
    } finally {
      clearTimeout(checkTimer);
    }
  }
  const existing = loadPendingCheckouts().find((x) => x.sig === sig);
  const checkout_id = existing ? existing.checkout_id : makeCheckoutId();
  const pendingRecord = {
    checkout_id,
    sig,
    goods_sig,
    cart: state.cart.slice(),
    payment_method: p.method,
    qr_no: qrVs,
    cash_given_hale: cashGivenHale,
    change_hale: !isPayout && p.method === "cash" && p.tapped ? p.received - payableHale("cash") : 0,
    ...buyer,
    ts: Date.now(),
  };
  upsertPendingCheckout(pendingRecord);

  const body = {
    checkout_id,
    items: state.cart.map((it) => ({
      position: it.position,
      price_czk: it.price_czk,
      barcode: it.barcode || null,
      qty: it.qty || 1,
      label_suffix: it.label_suffix || null,
      discount_hale: it.discount ? it.discount.discHale : 0,
      discount_label: it.discount ? it.discount.label : "",
      vat_rate: it.vat_rate,
      addon_id: it.addon_id || null,
    })),
    payment_method: p.method,
    qr_vs: qrVs,
    cash_given_hale: cashGivenHale,
    ...buyer,
  };
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 15000);
  try {
    const resp = await fetch("/api/sale", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify(body),
      signal: ctrl.signal,
    });
    const data = await resp.json();
    if (!resp.ok) {
      if (resp.status !== 409) clearPendingCheckoutById(checkout_id);
      toast(data.error || "Chyba prodeje", true);
      // Goods or add-ons may have changed in the settings: take the new ones, so adding the goods again works.
      if (resp.status === 400) await refreshGoods();
      return;
    }
    showCompletedSale(data, !!data.duplicate, checkout_id, pendingRecord);
  } catch (e) {
    toast("Pokladna neodpovídá. Počkejte, zjišťuji, jestli se prodej uložil…", true);
    setTimeout(() => reconcilePendingCheckout(), 2000);
  } finally {
    clearTimeout(timer);
    endSaleAttempt();
  }
}

let printInFlight = false;

async function printReceipt(receiptNo) {
  const target = receiptNo || lastReceiptNo;
  if (!target || printInFlight) return false;
  printInFlight = true;
  const buttons = [$("print-fail-retry"), $("done-print"), $("refund-print")];
  for (const b of buttons) b.disabled = true;
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 20000);
  try {
    const r = await fetch(`/api/print/${target}`, {
      method: "POST",
      headers: { "X-Requested-With": "pos-ui" },
      signal: ctrl.signal,
    });
    const d = await r.json().catch(() => ({}));
    if (r.ok) {
      toast(`Účtenka ${target} odeslána na tiskárnu`);
      if (failedPrintReceiptNo === target) {
        setFailedPrintBanner(null);
        checkAttentionPrintJobs();
      }
      return true;
    }
    setFailedPrintBanner(target);
    toast(d.error || "Účtenku se nepodařilo vytisknout. Zkontrolujte tiskárnu a zkuste to znovu.", true);
    return false;
  } catch (e) {
    setFailedPrintBanner(target);
    const msg = e.name === "AbortError"
      ? "Tiskárna neodpověděla. Zkontrolujte, že je zapnutá, a zkuste to znovu."
      : "Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.";
    toast(msg, true);
    return false;
  } finally {
    clearTimeout(timer);
    printInFlight = false;
    for (const b of buttons) b.disabled = false;
  }
}

async function printLast() {
  return printReceipt(lastReceiptNo);
}
$("done-print").onclick = () => {
  const n = parseInt($("done-print").dataset.receiptNo || "", 10);
  $("done-ok").focus(); // so that the next Enter finishes instead of printing again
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
window.posHasActiveSale = () =>
  state.cart.length > 0 ||
  !$("pay-modal").classList.contains("hidden") ||
  !$("storno-modal").classList.contains("hidden");
window.posIsBusyForAutoUpdate = () =>
  window.posHasActiveSale() ||
  state.price !== "" ||
  openDialogs().some((d) => d.id !== "auto-update-modal");
window.posBlockTaps = blockTaps;
window.posToast = toast;

// Dialogs: focus moves in on open, Tab stays inside, the page behind is inert,
// and focus returns to the control that opened the dialog.
const DIALOG_SEL = '[role="dialog"]';
const FOCUSABLE_SEL = "button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex='-1'])";
let lastPageFocus = null;
let lastPrintableTs = 0;
let shownDialogs = [];
const dialogReturn = new Map();

function openDialogs() {
  return [...document.querySelectorAll(DIALOG_SEL)].filter((d) => !d.classList.contains("hidden"));
}

function focusablesIn(dialog) {
  return [...dialog.querySelectorAll(FOCUSABLE_SEL)].filter((el) => el.getClientRects().length > 0);
}

function focusDialog(dialog) {
  if (dialog.contains(document.activeElement)) return;
  const preferred = dialog.dataset.initial && document.getElementById(dialog.dataset.initial);
  const usable = preferred && !preferred.disabled && preferred.getClientRects().length > 0 ? preferred : null;
  const target = usable || focusablesIn(dialog)[0];
  if (target) target.focus();
}

function syncDialogs() {
  const open = openDialogs();
  const top = open.at(-1) || null;
  // The warning stack stays live so a printer or test-mode warning can still be acted on.
  for (const el of document.body.children) {
    if (el.tagName === "SCRIPT" || el.id === "header-stack") continue;
    if (el.matches(DIALOG_SEL)) el.inert = Boolean(top) && el !== top;
    else el.inert = Boolean(top);
  }

  const closed = shownDialogs.filter((d) => !open.includes(d));
  const opened = open.filter((d) => !shownDialogs.includes(d));
  shownDialogs = open;

  for (const d of closed) {
    const back = dialogReturn.get(d);
    dialogReturn.delete(d);
    if (top) focusDialog(top);
    else if (back && back.isConnected && !back.disabled && back.getClientRects().length > 0) back.focus();
  }
  for (const d of opened) {
    dialogReturn.set(d, lastPageFocus);
    focusDialog(d);
  }
}

document.addEventListener("focusin", (e) => {
  if (e.target instanceof Element && !e.target.closest(DIALOG_SEL)) lastPageFocus = e.target;
}, true);

document.addEventListener("keydown", (e) => {
  if (e.key !== "Tab") return;
  const dialog = openDialogs().at(-1);
  if (!dialog) return;
  const items = focusablesIn(dialog);
  if (!items.length) { e.preventDefault(); return; }
  const first = items[0];
  const last = items[items.length - 1];
  const inside = dialog.contains(document.activeElement);
  if (e.shiftKey && (!inside || document.activeElement === first)) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && (!inside || document.activeElement === last)) {
    e.preventDefault();
    first.focus();
  }
}, true);

new MutationObserver(syncDialogs).observe(document.body, {
  subtree: true,
  attributes: true,
  attributeFilter: ["class"],
});

// Rapid-burst HID barcode scanner detector + desktop numpad & checkout shortcuts.
let scanBuf = "";
let scanFirstTs = 0;
let scanLastTs = 0;
let priceBeforeScan = "";
let payMethodBeforeScan = null;
let payReceivedBeforeScan = null;
let qtyValueBeforeScan = "";
let qtyReplaceBeforeScan = false;

function isScanBurst(minLen) {
  if (scanBuf.length < minLen) return false;
  const duration = performance.now() - scanFirstTs;
  const avgGap = scanBuf.length > 1 ? duration / (scanBuf.length - 1) : 999;
  return duration < 1000 && avgGap < 70;
}

// Goods and keypad keys are the price-entry context: Enter and Space there still mean Pay.
function isFocusedControl(el) {
  return !!el && (el.tagName === "BUTTON" || el.tagName === "A") && !el.closest(".gk-keypad, #grid");
}

document.addEventListener("keydown", (e) => {
  const ae = document.activeElement;
  const inField = ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.tagName === "SELECT");
  const isContinue = (e.key === "Enter" || e.key === " ") && !e.ctrlKey && !e.altKey && !e.metaKey;
  // A held-down Enter/Space must never walk through cart -> payment -> confirmed sale.
  if (isContinue && !inField && e.repeat) { e.preventDefault(); return; }

  const printable = e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey;
  const msSincePrintable = performance.now() - lastPrintableTs;
  if (printable) lastPrintableTs = performance.now();

  const topDialog = openDialogs().at(-1) || null;
  if (e.key === "F8") {
    e.preventDefault();
    if (!topDialog) openCashDrawer();
    return;
  }
  if (e.key === "F9") {
    e.preventDefault();
    if (!topDialog) printLast();
    else if (paidSale) $("done-print").click();
    return;
  }

  const payOpen = !$("pay-modal").classList.contains("hidden");
  if (!payOpen && (isAnyOverlayOpen() || inField)) {
    // Esc = the safe answer of the open window (back, change nothing).
    if (e.key === "Escape") {
      const back = [...document.querySelectorAll("[data-back]")].find((b) => b.offsetParent);
      if (back) { back.click(); e.preventDefault(); }
    }
    const now = performance.now();
    if (isScannerEnabled() && topDialog?.id === "qty-modal") {
      if ((e.key === "Enter" || e.key === "Tab") && isScanBurst(inField ? 5 : 3)) {
        const code = scanBuf;
        scanBuf = "";
        scanLastTs = 0;
        e.preventDefault();
        if (inField) {
          $("qty-value").value = qtyValueBeforeScan;
          qtyReplaceOnDigit = qtyReplaceBeforeScan;
          updateQtyPreview();
        }
        routeScan(code);
        return;
      }
      if (e.key.length === 1 && e.key !== " " && !e.ctrlKey && !e.altKey && !e.metaKey) {
        if (now - scanLastTs > 85) {
          scanBuf = e.key;
          scanFirstTs = now;
          qtyValueBeforeScan = $("qty-value").value;
          qtyReplaceBeforeScan = qtyReplaceOnDigit;
        } else {
          scanBuf += e.key;
        }
        scanLastTs = now;
        return;
      }
    }
    // A scanner's Enter, or Enter on the question/update window, must not press a focused button.
    if (e.key === "Enter" && (topDialog?.id === "modal" || topDialog?.id === "auto-update-modal" || (isScannerEnabled() && !inField && msSincePrintable < 150))) {
      e.preventDefault();
    }
    scanBuf = "";
    scanLastTs = 0;
    return;
  }

  // Scanner detection runs FIRST, also while the payment is open.
  const now = performance.now();
  const scannerEnabled = isScannerEnabled();

  if (scannerEnabled && (e.key === "Enter" || e.key === "Tab")) {
    const duration = now - scanFirstTs;
    const avgGap = scanBuf.length > 1 ? duration / (scanBuf.length - 1) : 999;
    // P2-16: match catalogue minimum barcode length (3 chars) on fast scanner bursts.
    if (scanBuf.length >= 3 && duration < 1000 && avgGap < 70) {
      const code = scanBuf;
      scanBuf = "";
      // A key right after this Enter starts a new scan and must take its own keypad snapshot.
      scanLastTs = 0;
      e.preventDefault();
      state.price = priceBeforeScan;
      syncPriceInput();
      // Letters or digits inside a barcode (C / K / 0-9) may have changed the payment state.
      if (payOpen && state.pendingPay) {
        if (payMethodBeforeScan) state.pendingPay.method = payMethodBeforeScan;
        if (payReceivedBeforeScan) Object.assign(state.pendingPay, payReceivedBeforeScan);
        updatePayModal();
      }
      routeScan(code);
      return;
    }
    scanBuf = "";
    scanLastTs = 0;
  } else if (scannerEnabled && e.key.length === 1 && e.key !== " " && !e.ctrlKey && !e.altKey && !e.metaKey) {
    if (now - scanLastTs > 85) {
      scanBuf = e.key;
      scanFirstTs = now;
      priceBeforeScan = state.price;
      payMethodBeforeScan = state.pendingPay ? state.pendingPay.method : null;
      payReceivedBeforeScan = state.pendingPay
        ? {
            received: state.pendingPay.received,
            tapped: state.pendingPay.tapped,
            parts: Array.isArray(state.pendingPay.parts) ? [...state.pendingPay.parts] : null,
            typed: state.pendingPay.typed,
            replaceNext: state.pendingPay.replaceNext,
          }
        : null;
    } else {
      scanBuf += e.key;
    }
    scanLastTs = now;
  }

  // Shortcuts inside the full-screen Payment overlay (C=Cash, K=Card, 0-9/Backspace=cash amount, Enter/Space=Confirm, Esc=Back)
  if (payOpen && (paidSale || saleInFlight)) {
    if (isContinue && ae?.id === "done-print") return;
    if (isContinue || e.key === "Escape") {
      e.preventDefault();
      if (!$("pay-modal").classList.contains("no-tap")) closePay();
    }
    return;
  }
  if (payOpen) {
    const isUnselectedPayMethod = ae && ae.classList.contains("pm-pill") && !ae.classList.contains("selected");
    const isOwnActionBtn = ae && (
      ae.id === "pay-cancel" ||
      ae.id === "qr-print" ||
      ae.id === "qr-retry" ||
      ae.id === "btn-rcv-clear" ||
      ae.id === "btn-rcv-keypad" ||
      ae.id === "btn-exact" ||
      ae.classList.contains("czk-coin") ||
      ae.classList.contains("czk-note") ||
      !!ae.closest("#cash-keypad") ||
      isUnselectedPayMethod
    );
    const cashTyping = state.pendingPay && state.pendingPay.method === "cash" && cartTotalHale() >= 0;
    if (e.key === "Escape") { $("pay-cancel").click(); e.preventDefault(); }
    else if (e.key === "c" || e.key === "C") { $("pm-cash").click(); $("pm-cash").focus(); e.preventDefault(); }
    else if (e.key === "k" || e.key === "K") { $("pm-card").click(); $("pm-card").focus(); e.preventDefault(); }
    else if (cashTyping && !e.ctrlKey && !e.altKey && !e.metaKey && e.key >= "0" && e.key <= "9") {
      appendCashKey(e.key);
      e.preventDefault();
    } else if (cashTyping && !e.ctrlKey && !e.altKey && !e.metaKey && (e.key === "," || e.key === ".")) {
      appendCashKey(",");
      e.preventDefault();
    } else if (cashTyping && !e.ctrlKey && !e.altKey && !e.metaKey && e.key === "Backspace") {
      scanBuf = "";
      appendCashKey("back");
      e.preventDefault();
    } else if (isContinue && isOwnActionBtn) {
      // Enter/Space on Zavřít, QR print, cash tender keys, or an unselected payment tab keeps its own button action.
    } else if (isContinue) {
      if (!$("pay-confirm").disabled) $("pay-confirm").click();
      e.preventDefault();
    } else if (ae && ae.id === "received" && e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
      e.preventDefault();
    }
    return;
  }

  if (e.key >= "0" && e.key <= "9") {
    appendKeypadChar(e.key);
    e.preventDefault();
  } else if (e.key === "-" || e.key === "+") {
    appendKeypadChar(e.key);
    e.preventDefault();
  } else if (e.key === "," || e.key === ".") {
    appendKeypadChar(",");
    e.preventDefault();
  } else if (e.key === "*" || e.key === "×" || e.key === "x" || e.key === "X") {
    appendKeypadChar("×");
    e.preventDefault();
  } else if (e.key === "Backspace") {
    scanBuf = "";
    appendKeypadChar("back");
    e.preventDefault();
  } else if (e.key === "Escape") {
    scanBuf = "";
    appendKeypadChar("clear");
    if (isWebFullscreen()) {
      exitWebFullscreen();
    }
    e.preventDefault();
  } else if (isContinue) {
    if (state.selected && state.price) {
      addItemForButton(state.selected);
      e.preventDefault();
    } else if (isFocusedControl(ae)) {
      // The focused button keeps its own Enter and Space (discount %, Storno, ...).
    } else if (state.cart.length > 0) {
      openPayModal("cash");
      e.preventDefault();
    } else if (priceIsWaiting()) {
      e.preventDefault(); // a keypad key just tapped must not type its digit again
    } else if (e.key === " " && ae && ae.tagName === "BUTTON") {
      e.preventDefault();
    }
  }
});

// Storno is two steps: 1) pick a receipt and SEE it, 2) confirm the exact refund.
let stornoReceiptNo = null;
let stornoReceipt = null;
let stornoCheckoutId = null;

// The on-screen keypad of the storno window writes into the field that was tapped.
// On a wide screen it is always there, beside the receipt; on a narrow one it opens under the field.
const stornoWide = window.matchMedia("(min-width: 720px)");
let stornoPadInput = null;
let stornoPadReplace = false; // the first key after a tap replaces what was there
let stornoPadLocked = false;

// Which field the keys go to; with none they are greyed out.
function targetStornoKeypad(input) {
  stornoPadInput?.classList.remove("pad-target");
  stornoPadInput = input;
  stornoPadReplace = !!input && input.value !== "";
  input?.classList.add("pad-target");
  $("storno-keypad").classList.toggle("whole", input === $("storno-input"));
  syncStornoKeypad();
}

function syncStornoKeypad() {
  for (const b of document.querySelectorAll("#storno-keypad button")) b.disabled = stornoPadLocked || !stornoPadInput;
}

function showStornoKeypad(input) {
  const pad = $("storno-keypad");
  const number = input.id === "storno-input";
  const appears = !stornoWide.matches
    && (pad.classList.contains("hidden") || (stornoPadInput === $("storno-input")) !== number);
  targetStornoKeypad(input);
  if (stornoPadReplace) input.select(); // shows that the next key replaces it
  if (stornoWide.matches) return;
  (number ? input : $("storno-items")).after(pad);
  pad.classList.remove("hidden");
  if (appears) {
    blockTaps(pad, 300); // a double tap on the field must not type
    // For a number, the button that shows the receipt must come into view too.
    (number ? $("storno-show") : pad).scrollIntoView({ block: "nearest" });
  }
}

function hideStornoKeypad() {
  targetStornoKeypad(null);
  if (!stornoWide.matches) $("storno-keypad").classList.add("hidden");
}

// Puts the keypad where this screen size wants it, ready for the receipt number.
function placeStornoKeypad() {
  const pad = $("storno-keypad");
  if (stornoWide.matches) {
    document.querySelector(".storno-side").append(pad);
    pad.classList.remove("hidden");
    targetStornoKeypad(stornoReceipt ? null : $("storno-input"));
  } else {
    hideStornoKeypad();
  }
}
stornoWide.addEventListener("change", placeStornoKeypad);

function pressStornoKey(k) {
  const input = stornoPadInput;
  if (!input || input.disabled) return;
  let val = stornoPadReplace ? "" : input.value;
  if (k === "back") val = val.slice(0, -1);
  else if (k === ",") val = /[.,]/.test(val) ? val : (val || "0") + ",";
  else if (!/[.,]\d\d$/.test(val)) val = (val + k).slice(0, 10);
  stornoPadReplace = false;
  input.value = val;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

$("storno-keypad").addEventListener("mousedown", (e) => e.preventDefault()); // the field keeps the cursor
$("storno-keypad").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-sk]");
  if (b) pressStornoKey(b.dataset.sk);
});
$("storno-modal").addEventListener("click", (e) => {
  const input = e.target.closest("#storno-input, #storno-items input");
  if (input && !input.disabled) showStornoKeypad(input);
});
// Moving between fields with the Tab key takes the keypad along.
$("storno-modal").addEventListener("focusin", (e) => {
  const input = e.target.closest("#storno-input, #storno-items input");
  if (input && (stornoWide.matches || (stornoPadInput && stornoPadInput !== $("storno-input") && input.id !== "storno-input"))) {
    showStornoKeypad(input);
  }
});
$("storno-modal").addEventListener("keydown", () => { stornoPadReplace = false; });

// Closing the "part" section must not turn a typed partial refund into a full one.
function hasPartialStornoInput() {
  return [...document.querySelectorAll("#storno-items input")].some((inp) => inp.value.trim() !== "");
}

// Amounts to return per line, in haléře; null when something typed is invalid.
function stornoParts() {
  // Closed "part" section = everything that is still left on the receipt.
  if (stornoReceipt && !$("storno-part").open && !hasPartialStornoInput()) {
    return stornoReceipt.items.filter((i) => i.remaining_hale !== 0)
      .map((i) => ({ item_id: i.item_id, amount_hale: i.remaining_hale }));
  }
  const parts = [];
  for (const inp of document.querySelectorAll("#storno-items input")) {
    const raw = inp.value.trim().replace(/\s/g, "").replace(/[.,]$/, ""); // "45," is still being typed
    const hale = raw === "" ? 0 : czkToHale(raw);
    if (hale === null || hale > Number(inp.dataset.max)) return null;
    if (hale > 0) parts.push({ item_id: Number(inp.dataset.id), amount_hale: hale });
  }
  return parts;
}

// The amount the register will hand back, as the server calculates it. Confirm
// sends this same amount back, so a changed receipt is refused instead of paid out.
let stornoPreviewSeq = 0;
let stornoPreview = null; // {received_hale} for the lines shown on the button

async function updateStornoButton() {
  const btn = $("storno-confirm");
  if (!stornoReceipt) return;
  const seq = ++stornoPreviewSeq;
  stornoPreview = null;
  const parts = stornoParts();
  const total = (parts || []).reduce((s, p) => s + p.amount_hale, 0);
  if (!total) {
    btn.disabled = true;
    btn.textContent = parts ? "Vyberte, co se vrací" : "Tolik vrátit nejde";
    return;
  }
  btn.disabled = true;
  btn.textContent = "Počítám částku…";
  let d;
  try {
    const r = await fetch("/api/storno/preview", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ receipt_no: stornoReceiptNo, items: parts }),
    });
    d = await r.json();
    if (seq !== stornoPreviewSeq) return;
    if (!r.ok) {
      btn.textContent = "Tolik vrátit nejde";
      toast(d.error || "Tolik vrátit nejde.", true);
      return;
    }
  } catch (e) {
    if (seq !== stornoPreviewSeq) return;
    btn.textContent = "Tolik vrátit nejde";
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
    return;
  }
  stornoPreview = { received_hale: d.received_hale };
  const how = { cash: "v hotovosti", card: "na kartu", qr: "převodem z banky" }[stornoReceipt.payment_method];
  btn.textContent = `Stornovat a vrátit ${fmtCzk(Math.abs(d.received_hale))} ${how}`;
  btn.disabled = false;
}

function renderStornoItems(items) {
  const box = $("storno-items");
  box.innerHTML = "";
  for (const it of items.filter((i) => i.remaining_hale > 0)) {
    const row = document.createElement("div");
    row.className = "refund-row";
    const name = document.createElement("span");
    name.dataset.noi18n = "";
    name.textContent = it.label;
    const inp = document.createElement("input");
    inp.inputMode = "none"; // our keypad, not the one of Windows on top of it
    inp.placeholder = "0,00"; // starts empty: only what is picked goes back
    inp.dataset.id = it.item_id;
    inp.dataset.max = it.remaining_hale;
    inp.setAttribute("aria-label", `Vrátit za ${it.label} v Kč`);
    inp.oninput = updateStornoButton;
    const all = document.createElement("button");
    all.type = "button";
    all.className = "ghost";
    all.textContent = `Celé ${fmtCzk(it.remaining_hale)}`;
    all.onclick = () => { inp.value = fmtPriceInput(it.remaining_hale); stornoPadReplace = true; updateStornoButton(); };
    row.append(name, all, inp, "Kč");
    box.appendChild(row);
  }
  $("storno-bank").classList.toggle("hidden", stornoReceipt.payment_method !== "qr");
  $("storno-account").value = "";
  $("storno-part").classList.remove("hidden");
  $("storno-part").open = false;
}

let stornoSubmittedPayload = null;
let pendingStornoMem = null;
let stornoLoadSeq = 0;

function loadPendingStorno() {
  try {
    const raw = localStorage.getItem("pos_pending_storno");
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && parsed.checkout_id) {
        pendingStornoMem = parsed;
        return parsed;
      }
    }
  } catch (e) {}
  return pendingStornoMem;
}

function savePendingStorno(obj) {
  pendingStornoMem = obj || null;
  try {
    if (pendingStornoMem) {
      localStorage.setItem("pos_pending_storno", JSON.stringify(pendingStornoMem));
    } else {
      localStorage.removeItem("pos_pending_storno");
    }
  } catch (e) {}
}

function setStornoInputsLocked(locked) {
  for (const el of document.querySelectorAll("#storno-items input, #storno-items button")) {
    el.disabled = !!locked;
  }
  stornoPadLocked = !!locked;
  syncStornoKeypad();
  $("storno-reason").disabled = !!locked;
  $("storno-account").disabled = !!locked;
  $("storno-input").disabled = !!locked;
  $("storno-show").disabled = !!locked;
}

function formatPayoutSentence(data) {
  const amt = fmtCzk(Math.abs(data.received_hale));
  const how = { cash: "v hotovosti", card: "na kartu", qr: "převodem z banky" }[data.payment_method] || "";
  return `Vraťte zákazníkovi ${amt}${how ? " " + how : ""}.`;
}

function applyCompletedStorno(data, fallbackAccount, checkoutId) {
  savePendingStorno(null);
  stornoSubmittedPayload = null;
  setStornoInputsLocked(false);
  $("storno-modal").classList.add("hidden");
  // Keep refund payout amount visible in a confirmation modal until cashier taps Rozumím (Sec 3.4).
  const isQr = data.payment_method === "qr";
  const isCash = data.payment_method === "cash";
  $("refund-title").textContent = isQr
    ? "Teď pošlete peníze z banky"
    : isCash
      ? `Storno účtenky č. ${data.storno_of} — vraťte hotovost`
      : `Storno účtenky č. ${data.storno_of} — vrácení na kartu`;
  $("refund-amount").textContent = fmtCzk(Math.abs(data.received_hale));
  $("refund-to-row").classList.toggle("hidden", !isQr);
  $("refund-vs-row").classList.toggle("hidden", !isQr);
  if (isQr) {
    $("refund-to").textContent = fallbackAccount || "zjistěte v bance u platby zákazníka";
    $("refund-vs").textContent = String(data.receipt_no);
    $("refund-note").textContent = "Pokladna peníze sama neposílá." + (state.config?.printer_enabled === false ? "" : " Údaje jsou i na vytištěném dokladu.");
  } else {
    $("refund-note").textContent = formatPayoutSentence(data);
    toast(`Hotovo, účtenka č. ${data.storno_of} je stornovaná. ${formatPayoutSentence(data)}`);
  }
  $("refund-print").dataset.receiptNo = String(data.receipt_no);
  $("refund-modal").classList.remove("hidden");
  blockTaps($("refund-modal"), 500); // a double tap must not close or print it unread
  playSound("sold");
  schedulePoleIdle(20000);
  setLastReceiptNo(data.receipt_no);
  if (data.print_failed || data.print_status === "failed" || data.print_status === "unknown") {
    setFailedPrintBanner(data.receipt_no, data.print_status === "unknown");
  }
  if (checkoutId && (data.print_status === "pending" || data.print_status === "submitted" || data.drawer_status === "pending")) {
    watchCheckoutStatus(checkoutId, data.receipt_no);
  }
  resetStornoPreview();
}

async function reconcilePendingStorno() {
  if (stornoInFlight) return;
  const pending = loadPendingStorno();
  if (!pending) return;
  try {
    const resp = await fetch(`/api/sale/by-checkout/${encodeURIComponent(pending.checkout_id)}`);
    if (!resp.ok) return;
    const data = await resp.json();
    if (data.found) {
      applyCompletedStorno(data, pending.refund_account || "", pending.checkout_id);
    }
  } catch (e) {}
}

function resetStornoPreview() {
  stornoReceiptNo = null;
  stornoReceipt = null;
  stornoSubmittedPayload = null;
  stornoPreviewSeq++;
  stornoPreview = null;
  setStornoInputsLocked(false);
  // The amount fields go away; on a wide screen the keypad goes back to the receipt number.
  if (stornoPadInput !== $("storno-input")) {
    if (stornoWide.matches) targetStornoKeypad($("storno-input"));
    else hideStornoKeypad();
  }
  $("storno-items").innerHTML = "";
  $("storno-part").classList.add("hidden");
  $("storno-bank").classList.add("hidden");
  $("storno-pick").classList.remove("hidden");
  $("storno-why").classList.add("hidden");
  $("storno-preview").textContent = "";
  $("storno-preview").classList.add("hidden");
  $("storno-confirm").disabled = true;
  $("storno-confirm").textContent = "Nejdřív vyberte účtenku";
}

async function showStornoPreview(no) {
  resetStornoPreview();
  if (!no) return;
  const loadSeq = ++stornoLoadSeq;
  try {
    const r = await fetch(`/api/receipts/${no}`);
    const d = await r.json();
    if (loadSeq !== stornoLoadSeq) return;
    if (!r.ok) { toast(d.error || "Účtenka s tímto číslem není.", true); return; }
    if (d.is_storno) { toast("Tohle už je storno. Vyberte původní účtenku.", true); return; }
    if (!(d.items || []).some((i) => i.remaining_hale > 0)) { toast("Tato účtenka už je celá vrácená.", true); return; }
    $("storno-preview").textContent = d.text || "";
    $("storno-preview").classList.remove("hidden");
    $("storno-pick").classList.add("hidden");
    $("storno-why").classList.remove("hidden");
    stornoReceipt = d;
    stornoReceiptNo = d.receipt_no;
    stornoCheckoutId = makeCheckoutId();
    renderStornoItems(d.items);
    hideStornoKeypad(); // nothing to type until only a part is returned
    updateStornoButton();
  } catch (e) {
    if (loadSeq !== stornoLoadSeq) return;
    toast("Pokladna neodpovídá. Počkejte chvilku a zkuste to znovu.", true);
  }
}
$("storno-part").ontoggle = () => {
  const partialTyped = hasPartialStornoInput();
  if (!$("storno-part").open) {
    if (stornoPadInput !== $("storno-input")) hideStornoKeypad();
  } else if (stornoWide.matches && !stornoSubmittedPayload) {
    $("storno-items").querySelector("input")?.focus(); // the keypad is beside it, ready
  }
  // The button already shows the typed partial amount (every key updates it): no recount.
  if (!stornoSubmittedPayload && (!partialTyped || $("storno-part").open)) updateStornoButton();
};
$("storno-input").oninput = () => { if (!stornoSubmittedPayload) resetStornoPreview(); };
$("storno-show").onclick = () => { if (!stornoSubmittedPayload) showStornoPreview(parseInt($("storno-input").value, 10)); };

$("btn-storno").onclick = async () => {
  $("storno-input").value = "";
  $("storno-reason").selectedIndex = 0;
  resetStornoPreview();
  placeStornoKeypad();
  blockTaps($("storno-keypad"), 500); // a double tap on "Storno" must not type
  $("storno-modal").classList.remove("hidden");
  loadStornoDays();
};

// The day pull-down and the receipts of the chosen day.
const WEEKDAYS = ["neděle", "pondělí", "úterý", "středa", "čtvrtek", "pátek", "sobota"];
let stornoListSeq = 0;

function stornoDayName(day) {
  const today = new Intl.DateTimeFormat("en-CA", { timeZone: "Europe/Prague" }).format(new Date());
  const back = (Date.parse(today) - Date.parse(day)) / 86400000;
  const name = back === 0 ? "Dnes" : back === 1 ? "Včera" : WEEKDAYS[new Date(day).getUTCDay()];
  return `${name} · ${day.split("-").reverse().join(".")}`;
}

async function loadStornoDays() {
  const seq = ++stornoListSeq;
  const box = $("storno-recent");
  $("storno-day-row").classList.add("hidden");
  box.textContent = "načítám účtenky…";
  try {
    const r = await fetch("/api/receipts/days");
    if (!r.ok) throw new Error();
    const days = (await r.json()).days;
    if (seq !== stornoListSeq) return;
    if (!days.length) {
      box.textContent = "Žádné účtenky ke stornu.";
      return;
    }
    $("storno-day").replaceChildren(...days.map((day) => new Option(stornoDayName(day), day)));
    $("storno-day-row").classList.remove("hidden");
    loadStornoDay(days[0]);
  } catch (e) {
    if (seq === stornoListSeq) box.textContent = "Seznam se nenačetl. Napište číslo účtenky.";
  }
}

async function loadStornoDay(day) {
  const seq = ++stornoListSeq;
  const box = $("storno-recent");
  box.textContent = "načítám účtenky…";
  try {
    const r = await fetch(`/api/receipts?date=${day}&limit=10000`);
    if (!r.ok) throw new Error();
    const d = await r.json();
    if (seq !== stornoListSeq) return;
    const eligible = (d.receipts || []).filter((x) => !x.is_storno && !x.already_stornoed);
    if (!eligible.length) {
      box.textContent = "Na tento den není žádná účtenka ke stornu.";
      return;
    }
    box.replaceChildren(...eligible.map(stornoRow));
    box.scrollTop = 0;
  } catch (e) {
    if (seq === stornoListSeq) box.textContent = "Seznam se nenačetl. Napište číslo účtenky.";
  }
}
$("storno-day").onchange = () => loadStornoDay($("storno-day").value);

function stornoRow(r) {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "storno-row";
  const time = (r.ts || "").slice(11, 16);
  const pay = METHOD_NAMES[r.payment_method];
  const items = (r.item_summary || "").slice(0, 32);
  btn.textContent = `č. ${r.receipt_no} · ${time} · ${fmtCzk(r.total_hale)} · ${pay}`;
  if (items) { // goods names are the shop's own words; apart, the words before them can be translated
    const goods = document.createElement("span");
    goods.dataset.noi18n = "";
    goods.className = "storno-goods";
    goods.textContent = items;
    btn.append(goods);
  }
  btn.onclick = () => {
    $("storno-input").value = String(r.receipt_no);
    showStornoPreview(r.receipt_no);
  };
  return btn;
}
$("refund-ok").onclick = () => $("refund-modal").classList.add("hidden");
$("refund-print").onclick = () => {
  $("refund-ok").focus(); // so that the next Enter finishes instead of printing again
  printReceipt(Number($("refund-print").dataset.receiptNo));
};
$("storno-cancel").onclick = () => {
  setStornoInputsLocked(false);
  $("storno-modal").classList.add("hidden");
};
let stornoInFlight = false;
$("storno-confirm").onclick = async () => {
  if (stornoInFlight) return;
  let payload = stornoSubmittedPayload;
  if (!payload) {
    const no = stornoReceiptNo;
    const parts = stornoParts();
    if (!no || !parts || !parts.length || !stornoPreview) return;
    payload = {
      receipt_no: no,
      reason: $("storno-reason").value,
      items: parts,
      checkout_id: stornoCheckoutId || makeCheckoutId(),
      refund_account: $("storno-account").value.trim() || null,
      expected_received_hale: stornoPreview.received_hale,
    };
    stornoSubmittedPayload = payload;
    savePendingStorno(payload);
  }
  stornoInFlight = true;
  setStornoInputsLocked(true);
  $("storno-confirm").disabled = true;
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), 15000);
  try {
    const resp = await fetch("/api/storno", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify(payload),
      signal: ctrl.signal,
    });
    const data = await resp.json();
    if (resp.status === 400) {
      // Validation error before commit (e.g. typo in bank account): unlock and let cashier fix it with a fresh key.
      savePendingStorno(null);
      stornoSubmittedPayload = null;
      stornoCheckoutId = makeCheckoutId();
      setStornoInputsLocked(false);
      toast(data.error, true);
      return;
    }
    if (resp.status === 409) {
      savePendingStorno(null);
      stornoSubmittedPayload = null;
      setStornoInputsLocked(false);
      await showStornoPreview(payload.receipt_no);
      toast(data.error, true);
      return;
    }
    if (!resp.ok) {
      savePendingStorno(null);
      stornoSubmittedPayload = null;
      setStornoInputsLocked(false);
      $("storno-modal").classList.add("hidden");
      resetStornoPreview();
      toast(data.error || "Storno se nepovedlo. Zkuste to znovu.", true);
      return;
    }
    applyCompletedStorno(data, payload.refund_account || "", payload.checkout_id);
  } catch (e) {
    // Keep the window, the locked immutable payload, and the same key so retrying cannot mutate or duplicate.
    toast("Chyba spojení s pokladnou. Stiskněte tlačítko znovu pro ověření, peníze se nevrátí dvakrát.", true);
    setTimeout(() => reconcilePendingStorno(), 2000);
  } finally {
    clearTimeout(timer);
    stornoInFlight = false;
    if (stornoSubmittedPayload) {
      $("storno-confirm").disabled = false;
      $("storno-confirm").textContent = "Ověřit / dokončit vrácení";
    } else if (stornoReceipt) {
      updateStornoButton();
    } else {
      resetStornoPreview();
    }
  }
};

// Loading screen: what Havel is up to. It goes away after the last line, once the
// register has loaded. A click or a key skips the rest.
function runSplash() {
  const splash = $("splash");
  if (!splash) return () => {};
  $("splash-text").textContent = window.posLang() === "vi" ? "Đang mở máy tính tiền…" : "Načítám pokladnu…";
  $("splash-skip").textContent = "";
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    sessionStorage.setItem("splashSeen", "1");
    splash.remove();
  };
  splash.addEventListener("click", close);
  return close;
}
const splashLoaded = runSplash();

Promise.all([loadConfig(), loadButtons()]).finally(splashLoaded).then(() => {
  restoreDraftCart();
  renderCart();
  syncPriceInput();
  renderParkedButton();
  hydrateLastReceiptNo();
  reconcilePendingCheckout(true);
  checkAttentionPrintJobs();
  // "Storno" in the receipts list opens the same safe window as here.
  const wanted = parseInt(new URLSearchParams(location.search).get("storno"), 10);
  if (wanted) {
    history.replaceState(null, "", "/");
    $("btn-storno").click();
    $("storno-input").value = String(wanted);
    showStornoPreview(wanted);
  }
});
