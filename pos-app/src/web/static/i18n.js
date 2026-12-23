// Vietnamese (default) or Czech. The pages are written in Czech; this swaps the
// text on screen and leaves the code, stored data and printed receipts in Czech.
(() => {
  const read = () => { try { return localStorage.getItem("pos_lang"); } catch (e) { return null; } };
  let lang = read() === "cs" ? "cs" : "vi";

  const norm = (s) => s.replace(/\s+/g, " ").trim();
  const exact = new Map();
  const patterns = [];
  const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  for (const [cs, vi] of Object.entries(window.POS_VI || {})) {
    const key = norm(cs);
    const parts = key.split(/\{[^{}]*\}/);
    if (parts.length === 1) { exact.set(key, vi); continue; }
    // Too little fixed text would match shop names and goods: skip those.
    const fixed = parts.join("").replace(/[^A-Za-zÀ-ž]/g, "").length;
    if (fixed >= 2) patterns.push({ re: new RegExp("^" + parts.map(esc).join("(.*?)") + "$"), vi, fixed });
  }
  patterns.sort((a, b) => b.fixed - a.fixed);

  const MONTHS = ["leden", "únor", "březen", "duben", "květen", "červen", "červenec", "srpen", "září", "říjen", "listopad", "prosinec"];

  function tr(text, depth = 0) {
    const s = norm(text);
    if (!s || depth > 3) return text;
    const hit = exact.get(s);
    if (hit !== undefined) return hit;
    for (const p of patterns) {
      const m = s.match(p.re);
      if (m) return p.vi.replace(/\{(\d+)\}/g, (_, i) => tr(m[Number(i) + 1] || "", depth + 1));
    }
    const month = s.match(/^(\S+) (\d{4})$/);
    if (month && MONTHS.includes(month[1])) return `Tháng ${MONTHS.indexOf(month[1]) + 1}/${month[2]}`;
    // "Label: value" and messages glued together from known pieces.
    const label = s.match(/^([^:]+:) (.+)$/);
    if (label && exact.has(label[1])) return `${exact.get(label[1])} ${tr(label[2], depth + 1)}`;
    if (s.endsWith(".")) {
      const bare = tr(s.slice(0, -1), depth);
      if (bare !== s.slice(0, -1)) return bare + ".";
    }
    for (const sep of ["; ", " · ", ", ", " — "]) {
      if (s.includes(sep)) {
        const done = s.split(sep).map((x) => tr(x, depth + 1));
        if (done.join(sep) !== s) return done.join(sep);
      }
    }
    const sentences = s.split(/(?<=[.!?…]) (?=\S)/);
    if (sentences.length > 1) {
      const done = sentences.map((x) => tr(x, depth + 1));
      if (done.join(" ") !== s) return done.join(" ");
    }
    return text;
  }

  // Goods, shop names and receipts are the shop's own words: never touched.
  const SKIP = "script,style,svg,pre,textarea,[data-noi18n],.sku-lbl,#shop-name,.set-shop";
  const ATTRS = ["title", "placeholder", "aria-label", "alt"];
  const seen = new WeakMap(); // node -> {name: {cs, shown}}

  function swap(node, name, current, write) {
    let slots = seen.get(node);
    if (!slots) seen.set(node, (slots = {}));
    let slot = slots[name];
    // Anything we did not write ourselves is new Czech text from the app.
    if (!slot || current !== slot.shown) slot = slots[name] = { cs: current, shown: current };
    let next = slot.cs;
    if (lang === "vi") {
      const t = tr(slot.cs);
      if (t !== slot.cs) next = slot.cs.match(/^\s*/)[0] + t + slot.cs.match(/\s*$/)[0];
    }
    slot.shown = next;
    if (next !== current) write(next);
  }

  function visit(node) {
    if (node.nodeType === 3) {
      if (node.parentElement && !node.parentElement.closest(SKIP)) swap(node, "text", node.data, (v) => (node.data = v));
      return;
    }
    if (node.nodeType !== 1) return;
    if (!node.closest("[data-noi18n],.sku-lbl")) {
      for (const a of ATTRS) {
        if (node.hasAttribute(a)) swap(node, a, node.getAttribute(a), (v) => node.setAttribute(a, v));
      }
    }
    // An <option> without a value sends its text to the register: pin the Czech.
    if (node.tagName === "OPTION" && !node.hasAttribute("value")) node.setAttribute("value", node.textContent);
    for (const child of node.childNodes) visit(child);
  }

  for (const name of ["confirm", "alert", "prompt"]) {
    const native = window[name].bind(window);
    window[name] = (msg, ...rest) => native(lang === "vi" ? tr(String(msg)) : msg, ...rest);
  }

  // Emoji flags show as two letters on Windows, so they are drawn.
  const FLAGS = {
    vi: '<svg viewBox="0 0 30 20"><rect width="30" height="20" fill="#da251d"/><path fill="#ff0" d="M15 4l1.35 4.15h4.36l-3.53 2.56 1.35 4.15L15 12.3l-3.53 2.56 1.35-4.15-3.53-2.56h4.36z"/></svg>',
    cs: '<svg viewBox="0 0 30 20"><rect width="30" height="10" fill="#fff"/><rect y="10" width="30" height="10" fill="#d7141a"/><path fill="#11457e" d="M0 0l15 10L0 20z"/></svg>',
  };
  const NAMES = { vi: "Tiếng Việt", cs: "Čeština" };

  function setLang(next) {
    lang = next;
    try { localStorage.setItem("pos_lang", next); } catch (e) {}
    document.documentElement.lang = next;
    visit(document.documentElement);
    for (const b of document.querySelectorAll(".lang-switch button")) b.classList.toggle("on", b.dataset.lang === next);
  }

  document.addEventListener("DOMContentLoaded", () => {
    for (const box of document.querySelectorAll(".lang-switch")) {
      box.setAttribute("data-noi18n", "");
      for (const code of ["vi", "cs"]) {
        const b = document.createElement("button");
        b.type = "button";
        b.dataset.lang = code;
        b.title = NAMES[code];
        b.setAttribute("aria-label", NAMES[code]);
        b.innerHTML = FLAGS[code];
        b.onclick = () => setLang(code);
        box.appendChild(b);
      }
    }
    setLang(lang);
    new MutationObserver((changes) => {
      for (const c of changes) {
        if (c.type === "childList") c.addedNodes.forEach(visit);
        else if (c.type === "characterData") visit(c.target);
        else visit(c.target);
      }
    }).observe(document.documentElement, {
      subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ATTRS,
    });
  });

  window.posLang = () => lang;
})();
