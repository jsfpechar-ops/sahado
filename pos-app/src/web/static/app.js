/* POS cashier UI — plain JS, no frameworks. */
const state = {
  buttons: [],
  selected: null,      // button position awaiting price
  price: "",
  cart: [],            // {position, label, vat_rate, price_czk}
  config: null,
  pendingPay: null,
};

const $ = (id) => document.getElementById(id);

function fmtCzk(hale) {
  const sign = hale < 0 ? "-" : "";
  const a = Math.abs(hale);
  return sign + Math.floor(a / 100) + "," + String(a % 100).padStart(2, "0") + " Kč";
}

function toast(msg, isErr) {
  const t = $("toast");
  t.textContent = msg;
  t.className = "toast" + (isErr ? " err" : "");
  setTimeout(() => t.classList.add("hidden"), 4000);
  t.classList.remove("hidden");
}

async function loadConfig() {
  state.config = await (await fetch("/api/config")).json();
  $("shop-name").textContent = state.config.shop.name;
  if (state.config.playground) $("banner").classList.remove("hidden");
}

async function loadButtons() {
  state.buttons = await (await fetch("/api/buttons")).json();
  const grid = $("grid");
  grid.innerHTML = "";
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
  }
}

function selectButton(b, btn) {
  document.querySelectorAll("#grid button").forEach((x) => x.classList.remove("selected"));
  btn.classList.add("selected");
  state.selected = b;
  state.price = "";
  $("price-input").value = "";
  $("display-line1").textContent = b.label + ` (${b.vat_rate} %)`;
  $("btn-add").disabled = false;
  // Deliberately NO focus on the readonly #price-input: keeping focus on the
  // grid <button> lets the desktop numpad keydown handler (N-10) keep working.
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
    del.onclick = () => { state.cart.splice(i, 1); renderCart(); };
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

document.querySelectorAll(".keys button").forEach((b) => {
  b.onclick = () => {
    const k = b.dataset.k;
    if (k === "back") state.price = state.price.slice(0, -1);
    else if (k === ",") { if (!state.price.includes(",")) state.price += ","; }
    else state.price += k;
    $("price-input").value = state.price;
  };
});

$("btn-add").onclick = () => {
  if (!state.selected || !state.price) return;
  // N-10: reject NaN (e.g. just ",") and non-positive prices before anything else.
  const hale = Math.round(parseFloat(state.price.replace(",", ".")) * 100);
  if (!Number.isFinite(hale) || hale <= 0) {
    toast("Zadejte platnou částku", true);
    return;
  }
  const maxHale = state.selected.typical_max_czk * 100;
  const add = () => {
    state.cart.push({
      position: state.selected.position,
      label: state.selected.label,
      vat_rate: state.selected.vat_rate,
      price_czk: state.price.replace(".", ","),
    });
    state.price = "";
    $("price-input").value = "";
    $("display-line1").textContent = "—";
    $("btn-add").disabled = true;
    renderCart();
  };
  if (hale > maxHale) {
    // deterministic fat-finger guardrail
    $("modal-text").textContent = `Opravdu zadat částku ${fmtCzk(hale)}?`;
    $("modal-yes").onclick = () => { $("modal").classList.add("hidden"); add(); };
    $("modal-no").onclick = () => $("modal").classList.add("hidden");
    $("modal").classList.remove("hidden");
  } else {
    add();
  }
};

$("toggle-b2b").onchange = (e) => {
  $("b2b-fields").classList.toggle("hidden", !e.target.checked);
};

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
    items: state.cart.map((it) => ({ position: it.position, price_czk: it.price_czk })),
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
document.addEventListener("keydown", (e) => {
  if (e.key === "F9") { e.preventDefault(); printLast(); return; }
  // N-10: desktop numpad support — only when no modal is open and focus is
  // not inside a text field (so typing IČO/DIČ or a storno number is safe).
  const modalOpen = [...document.querySelectorAll(".modal")].some((m) => !m.classList.contains("hidden"));
  const ae = document.activeElement;
  const inField = ae && (ae.tagName === "INPUT" || ae.tagName === "TEXTAREA" || ae.tagName === "SELECT");
  if (modalOpen || inField) return;
  if (e.key >= "0" && e.key <= "9") {
    state.price += e.key;
    $("price-input").value = state.price;
    e.preventDefault();
  } else if (e.key === "," || e.key === ".") {
    if (!state.price.includes(",")) state.price += ",";
    $("price-input").value = state.price;
    e.preventDefault();
  } else if (e.key === "Backspace") {
    state.price = state.price.slice(0, -1);
    $("price-input").value = state.price;
    e.preventDefault();
  } else if (e.key === "Enter") {
    if (state.selected && state.price) {
      $("btn-add").click();
      e.preventDefault();
    }
  }
});

$("btn-cash").onclick = () => openPayModal("cash");
$("btn-card").onclick = () => openPayModal("card");

$("btn-storno").onclick = () => $("storno-modal").classList.remove("hidden");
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
