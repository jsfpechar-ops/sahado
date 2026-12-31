// Shared parts of the settings pages and /setup: icons, messages, confirmation window.
(function () {
  "use strict";
  // Lucide icons (ISC licence, https://lucide.dev): 24 px grid, 1.5 px stroke.
  var ICONS = {
    "store": "<path d=\"M15 21v-5a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v5\" /><path d=\"M17.774 10.31a1.12 1.12 0 0 0-1.549 0 2.5 2.5 0 0 1-3.451 0 1.12 1.12 0 0 0-1.548 0 2.5 2.5 0 0 1-3.452 0 1.12 1.12 0 0 0-1.549 0 2.5 2.5 0 0 1-3.77-3.248l2.889-4.184A2 2 0 0 1 7 2h10a2 2 0 0 1 1.653.873l2.895 4.192a2.5 2.5 0 0 1-3.774 3.244\" /><path d=\"M4 10.95V19a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8.05\" />",
    "shopping-bag": "<path d=\"M16 10a4 4 0 0 1-8 0\" /><path d=\"M3.103 6.034h17.794\" /><path d=\"M3.4 5.467a2 2 0 0 0-.4 1.2V20a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V6.667a2 2 0 0 0-.4-1.2l-2-2.667A2 2 0 0 0 17 2H7a2 2 0 0 0-1.6.8z\" />",
    "printer": "<path d=\"M6 18H4a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-2\" /><path d=\"M6 9V3a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v6\" /><rect x=\"6\" y=\"14\" width=\"12\" height=\"8\" rx=\"1\" />",
    "qr-code": "<rect width=\"5\" height=\"5\" x=\"3\" y=\"3\" rx=\"1\" /><rect width=\"5\" height=\"5\" x=\"16\" y=\"3\" rx=\"1\" /><rect width=\"5\" height=\"5\" x=\"3\" y=\"16\" rx=\"1\" /><path d=\"M21 16h-3a2 2 0 0 0-2 2v3\" /><path d=\"M21 21v.01\" /><path d=\"M12 7v3a2 2 0 0 1-2 2H7\" /><path d=\"M3 12h.01\" /><path d=\"M12 3h.01\" /><path d=\"M12 16v.01\" /><path d=\"M16 12h1\" /><path d=\"M21 12v.01\" /><path d=\"M12 21v-1\" />",
    "mail": "<path d=\"m22 7-8.991 5.727a2 2 0 0 1-2.009 0L2 7\" /><rect x=\"2\" y=\"4\" width=\"20\" height=\"16\" rx=\"2\" />",
    "database-backup": "<ellipse cx=\"12\" cy=\"5\" rx=\"9\" ry=\"3\" /><path d=\"M3 12a9 3 0 0 0 5 2.69\" /><path d=\"M21 9.3V5\" /><path d=\"M3 5v14a9 3 0 0 0 6.47 2.88\" /><path d=\"M12 12v4h4\" /><path d=\"M13 20a5 5 0 0 0 9-3 4.5 4.5 0 0 0-4.5-4.5c-1.33 0-2.54.54-3.41 1.41L12 16\" />",
    "circle-alert": "<circle cx=\"12\" cy=\"12\" r=\"10\" /><line x1=\"12\" x2=\"12\" y1=\"8\" y2=\"12\" /><line x1=\"12\" x2=\"12.01\" y1=\"16\" y2=\"16\" />",
    "circle-check": "<circle cx=\"12\" cy=\"12\" r=\"10\" /><path d=\"m16 9-5.5 5.5L8 12\" />",
    "search": "<path d=\"m21 21-4.34-4.34\" /><circle cx=\"11\" cy=\"11\" r=\"8\" />",
    "plus": "<path d=\"M5 12h14\" /><path d=\"M12 5v14\" />",
    "wrench": "<path d=\"M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z\" />",
    "file-up": "<path d=\"M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z\" /><path d=\"M14 2v5a1 1 0 0 0 1 1h5\" /><path d=\"M12 12v6\" /><path d=\"m15 15-3-3-3 3\" />",
    "monitor": "<rect width=\"20\" height=\"14\" x=\"2\" y=\"3\" rx=\"2\" /><line x1=\"8\" x2=\"16\" y1=\"21\" y2=\"21\" /><line x1=\"12\" x2=\"12\" y1=\"17\" y2=\"21\" />",
    "scan-barcode": "<path d=\"M3 7V5a2 2 0 0 1 2-2h2\" /><path d=\"M17 3h2a2 2 0 0 1 2 2v2\" /><path d=\"M21 17v2a2 2 0 0 1-2 2h-2\" /><path d=\"M7 21H5a2 2 0 0 1-2-2v-2\" /><path d=\"M8 7v10\" /><path d=\"M12 7v10\" /><path d=\"M17 7v10\" />",
    "banknote": "<rect width=\"20\" height=\"12\" x=\"2\" y=\"6\" rx=\"2\" /><circle cx=\"12\" cy=\"12\" r=\"2\" /><path d=\"M6 12h.01M18 12h.01\" />",
    "pencil": "<path d=\"M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z\" /><path d=\"m15 5 4 4\" />",
    "chevron-left": "<path d=\"m15 18-6-6 6-6\" />",
    "chevron-right": "<path d=\"m9 18 6-6-6-6\" />",
    "chevron-down": "<path d=\"m6 9 6 6 6-6\" />",
  };
  var REFRACT = "<filter id=\"refract\" x=\"0%\" y=\"0%\" width=\"100%\" height=\"100%\" color-interpolation-filters=\"sRGB\"><feImage x=\"0\" y=\"0\" width=\"100%\" height=\"100%\" preserveAspectRatio=\"none\" result=\"m\" href=\"data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100' preserveAspectRatio='none'><defs><linearGradient id='a'><stop offset='0' stop-color='%23f00'/><stop offset='.03' stop-color='%23800000'/><stop offset='.97' stop-color='%23800000'/><stop offset='1' stop-color='%23000'/></linearGradient><linearGradient id='b' x2='0' y2='1'><stop offset='0' stop-color='%230f0'/><stop offset='.25' stop-color='%23008000'/><stop offset='.75' stop-color='%23008000'/><stop offset='1' stop-color='%23000'/></linearGradient></defs><rect width='100' height='100' fill='url(%23a)'/><rect width='100' height='100' fill='url(%23b)' style='mix-blend-mode:screen'/></svg>\"/><feDisplacementMap in=\"SourceGraphic\" in2=\"m\" scale=\"32\" xChannelSelector=\"R\" yChannelSelector=\"G\"/></filter>";

  function icon(name) {
    var t = document.createElement("template");
    t.innerHTML = '<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' + (ICONS[name] || "") + "</svg>";
    return t.content.firstChild;
  }
  // <i data-ic="store"></i> in the markup becomes the drawn icon.
  function drawIcons(root) {
    (root || document).querySelectorAll("i[data-ic]").forEach(function (i) { i.replaceWith(icon(i.dataset.ic)); });
  }

  // The line in the bottom bar (class "say cap sb", role="status"). ok: true, false, or null for a neutral note.
  function setSay(id, ok, text) {
    var el = document.getElementById(id);
    if (!el) return;
    var msg = String(text == null ? "" : text).replace(/^\u2713\s*/, "");
    el.style.color = ok === false ? "var(--danger)" : "var(--text-primary)";
    if (!msg) { el.replaceChildren(); return; }
    var span = document.createElement("span");
    span.textContent = msg;
    if (ok === null) el.replaceChildren(span);
    else el.replaceChildren(icon(ok ? "circle-check" : "circle-alert"), span);
  }

  // A mistake shown right under its field; it goes away once the person types again.
  function setFieldError(inputId, text) {
    var input = document.getElementById(inputId);
    if (!input) return;
    var id = inputId + "-err";
    var old = document.getElementById(id);
    if (old) old.remove();
    if (!text) {
      input.removeAttribute("aria-invalid");
      input.removeAttribute("aria-describedby");
      return;
    }
    var line = document.createElement("div");
    line.id = id;
    line.className = "say2 warn";
    line.setAttribute("role", "alert");
    var span = document.createElement("span");
    span.textContent = text;
    line.append(icon("circle-alert"), span);
    (input.closest(".row") || input).after(line);
    input.setAttribute("aria-invalid", "true");
    input.setAttribute("aria-describedby", id);
    input.addEventListener("input", function () { setFieldError(inputId, ""); }, { once: true });
    input.focus();
  }

  var FOCUSABLE = 'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary';
  // Keeps Tab inside an open window. Esc calls onEsc. Returns a function that ends it and puts focus back.
  // Windows can open over windows: only the top one listens.
  var open = [];
  function holdFocus(sheet, onEsc) {
    var opener = document.activeElement;
    open.push(sheet);
    function onKey(e) {
      if (open[open.length - 1] !== sheet) return;
      if (e.key === "Escape") { e.preventDefault(); e.stopImmediatePropagation(); onEsc(); return; }
      if (e.key !== "Tab") return;
      var items = Array.from(sheet.querySelectorAll(FOCUSABLE)).filter(function (x) { return x.offsetParent !== null; });
      if (!items.length) return;
      var first = items[0], last = items[items.length - 1];
      if (!sheet.contains(document.activeElement)) { e.preventDefault(); first.focus(); }
      else if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    }
    document.addEventListener("keydown", onKey, true);
    return function () {
      document.removeEventListener("keydown", onKey, true);
      open.splice(open.indexOf(sheet), 1);
      if (opener && opener.isConnected && opener.focus) opener.focus();
    };
  }

  // rows: [[label, value, warn?]], check: text that must be ticked before OK works.
  // option: {id, text, checked} is a free choice; input: label of a short note that must be filled in.
  // Resolves false for Esc and cancel, otherwise {option, input}.
  var seq = 0;
  function posConfirm(o) {
    return new Promise(function (resolve) {
      var layer = document.createElement("div");
      layer.className = "sui layer";
      layer.innerHTML = '<div class="dim"><div class="sheet glass" role="dialog" aria-modal="true"><h2 class="head"></h2></div></div>';
      var sheet = layer.querySelector(".sheet"), h = layer.querySelector("h2");
      h.id = "pos-confirm-" + (++seq);
      h.textContent = o.title;
      sheet.setAttribute("aria-labelledby", h.id);
      if (o.body) {
        var p = document.createElement("p");
        p.className = "body";
        p.style.margin = "8px 0 24px";
        p.textContent = o.body;
        sheet.append(p);
      }
      (o.rows || []).forEach(function (r) {
        var row = document.createElement("div");
        row.className = "kv" + (r[2] ? " warn" : "");
        [r[0], r[1]].forEach(function (x) { var s = document.createElement("span"); s.textContent = x; row.append(s); });
        sheet.append(row);
      });
      function box(text, id, checked) {
        var lab = document.createElement("label"), c = document.createElement("input"), t = document.createElement("span");
        lab.className = "chk";
        c.type = "checkbox";
        c.checked = !!checked;
        if (id) c.id = id;
        t.textContent = text;
        lab.append(c, t);
        sheet.append(lab);
        return c;
      }
      var choice = o.option ? box(o.option.text, o.option.id, o.option.checked) : null;
      var tick = o.check ? box(o.check, o.checkId) : null;
      var note = null;
      if (o.input) {
        var f = document.createElement("div"), l = document.createElement("label");
        f.className = "f";
        note = document.createElement("input");
        note.className = "in";
        note.id = h.id + "-note";
        note.maxLength = 200;
        l.htmlFor = note.id;
        l.textContent = o.input;
        f.append(l, note);
        sheet.append(f);
      }
      var two = document.createElement("div");
      two.className = "two";
      var no = document.createElement("button"), yes = document.createElement("button");
      no.type = yes.type = "button";
      no.className = "btn";
      no.dataset.act = "cancel";
      no.textContent = o.cancel || "Ne, nic neměnit";
      yes.dataset.act = "ok";
      yes.textContent = o.ok;
      function paint() {
        yes.disabled = (!!tick && !tick.checked) || (!!note && !note.value.trim());
        yes.className = "btn " + (yes.disabled ? "off" : o.danger ? "del" : "cta");
      }
      paint();
      if (tick) tick.onchange = paint;
      if (note) note.oninput = paint;
      two.append(no, yes);
      sheet.append(two);
      function done(v) { release(); layer.remove(); resolve(v); }
      var release = holdFocus(sheet, function () { done(false); });
      no.onclick = function () { done(false); };
      yes.onclick = function () { done({ option: !!choice && choice.checked, input: note ? note.value.trim() : "" }); };
      document.body.append(layer);
      (note || no).focus();
    });
  }

  document.addEventListener("DOMContentLoaded", function () {
    var holder = document.createElement("div");
    holder.innerHTML = '<svg width="0" height="0" style="position:absolute" aria-hidden="true">' + REFRACT + "</svg>";
    document.body.append(holder.firstChild);
    drawIcons();
  });

  Object.assign(window, { icon: icon, drawIcons: drawIcons, setSay: setSay, setFieldError: setFieldError, holdFocus: holdFocus, posConfirm: posConfirm });
})();
