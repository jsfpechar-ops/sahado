// Movement of buttons, shared by all screens (the look is in motion.css).
(function () {
  "use strict";
  // 1. Pressing. ":active" ends with the finger, so a quick tap could pass unseen: the pressed look stays at least HOLD ms.
  const HOLD = 110;
  const PRESSABLE = "button, summary, a[href], input[type=checkbox], input[type=radio], input[type=file]";
  let pressed = null; // { el, t, timer }
  let down = null; // the same press, for a tap on the edge
  function release(after) {
    const p = pressed;
    if (!p) return;
    clearTimeout(p.timer);
    const off = () => { p.el.removeAttribute("data-pressed"); if (pressed === p) pressed = null; };
    if (after > 0) p.timer = setTimeout(off, after); else off();
  }
  addEventListener("pointerdown", (e) => {
    noteVisible();
    release(0);
    down = null;
    const el = e.button === 0 && e.target.closest?.(PRESSABLE);
    if (!el || el.disabled) return;
    // The place of the button at rest: the centre does not move and offsetWidth does not know the scale.
    const r = el.getBoundingClientRect();
    down = { el, x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2, w: (el.offsetWidth || r.width) / 2, h: (el.offsetHeight || r.height) / 2, up: 0 };
    el.setAttribute("data-pressed", "");
    pressed = { el, t: performance.now(), timer: 0 };
  }, true);
  // A pressed button is a little smaller, so a tap on its very edge ends beside it and the browser
  // gives the click to whatever is behind. It belongs to the button that was pressed.
  const inside = (e) => Math.abs(e.clientX - down.x) <= down.w && Math.abs(e.clientY - down.y) <= down.h;
  addEventListener("pointerup", () => { if (down) down.up = performance.now(); }, true);
  addEventListener("click", (e) => {
    if (!down || !e.isTrusted || !e.detail) return; // detail 0: made by the keyboard or by a script
    const d = down, mine = d.up && performance.now() - d.up < 500 && inside(e);
    down = null;
    if (!mine || !d.el.isConnected || d.el.contains(e.target) || d.el.closest(".no-tap")) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    d.el.click();
  }, true);
  addEventListener("pointerup", () => { if (pressed) release(HOLD - (performance.now() - pressed.t)); }, true);
  // The finger started to scroll or left the window: not a press.
  addEventListener("pointercancel", () => { down = null; release(0); }, true);
  addEventListener("blur", () => release(0));

  // 2. The highlight slides from the old choice to the new one. slideChoice(box) is called after the
  // choice has changed; the first call, or a box that has just appeared, only remembers it.
  // It runs in the compositor, so it stays smooth while the page draws the goods.
  const RESPONSE = 0.34, DAMPING = 0.8, LENGTH = 460;
  const W = (2 * Math.PI) / RESPONSE, WD = W * Math.sqrt(1 - DAMPING * DAMPING);
  const boxes = new Map(); // box -> { btn, seen, run }
  const still = matchMedia("(prefers-reduced-motion: reduce)");

  function noteVisible() {
    for (const [box, b] of boxes) {
      if (!box.isConnected) boxes.delete(box);
      else b.seen = box.offsetParent !== null;
    }
  }
  addEventListener("keydown", noteVisible, true);

  // Distance d from the target and its speed after t seconds.
  function spring(d0, v0, t) {
    const a = DAMPING * W, b = (v0 + a * d0) / WD, e = Math.exp(-a * t), c = Math.cos(WD * t), s = Math.sin(WD * t);
    return { d: e * (d0 * c + b * s), v: e * ((b * WD - a * d0) * c - (d0 * WD + a * b) * s) };
  }
  // Place in the box without the pressed-in scale: the centre does not move, the size comes from the style.
  function place(box, btn) {
    const o = box.getBoundingClientRect(), r = btn.getBoundingClientRect(), cs = getComputedStyle(btn);
    const w = parseFloat(cs.width), h = parseFloat(cs.height);
    return {
      x: (r.left + r.right) / 2 - o.left - box.clientLeft + box.scrollLeft - w / 2,
      y: (r.top + r.bottom) / 2 - o.top - box.clientTop + box.scrollTop - h / 2, w, h,
    };
  }
  function stop(box, b) {
    const run = b.run;
    if (!run) return;
    b.run = null;
    clearTimeout(run.timer);
    run.move.cancel();
    run.parts.forEach((p) => p.remove());
    box.querySelectorAll("[data-slide]").forEach((x) => x.removeAttribute("data-slide"));
  }

  // Only decoration: whatever happens here must never stop a sale.
  window.slideChoice = function (box) {
    try { if (box) slide(box); } catch (e) {
      const b = boxes.get(box);
      if (b) b.run = null;
      box.querySelectorAll(".slide-hl, .slide-plate").forEach((p) => p.remove());
      console.warn("slideChoice", e);
    }
  };
  function slide(box) {
    const btn = box.querySelector(":scope > .on, :scope > .selected:not(.slide-hl)");
    let b = boxes.get(box);
    if (!b) boxes.set(box, (b = { btn: null, seen: false, run: null }));
    const old = b.btn;
    if (old === btn) return;
    b.btn = btn;
    const run = b.run;
    const t = run ? (performance.now() - run.t0) / 1000 : 0;
    const usable = btn && old && old.parentNode === box && b.seen && box.offsetParent && old.offsetParent && btn.offsetParent && !still.matches;
    if (!usable) { stop(box, b); return; }

    const to = place(box, btn);
    let from = place(box, old), vx = 0, vy = 0;
    if (run) { // tapped again on the way: go on from where it is, at the speed it has
      const x = spring(run.dx, run.vx, t), y = spring(run.dy, run.vy, t);
      from = { x: run.to.x + x.d, y: run.to.y + y.d, w: run.to.w, h: run.to.h };
      vx = x.v; vy = y.v;
      stop(box, b);
    }
    const dx = from.x - to.x, dy = from.y - to.y;
    const pay = btn.classList.contains("pm-pill"), seg = box.classList.contains("seg");
    const lift = seg ? 8 : 4; // how far the moving highlight stands out on each side, px
    // A row that scrolls would grow a scrollbar: there it neither stands out nor swings past the edge.
    const tight = getComputedStyle(box).overflowX !== "visible";
    const frames = [], glow = [];
    for (let i = 0; i <= 36; i++) {
      const s = (LENGTH / 1000) * (i / 36), end = i === 36;
      const x = spring(dx, vx, s), y = spring(dy, vy, s);
      const up = end || tight ? 0 : Math.sin(Math.PI * Math.min(1, (s / (LENGTH / 1000)) ** 0.7));
      const k = 1 - Math.min(1, s / 0.2);
      const sx = (to.w + (from.w - to.w) * k + 2 * lift * up) / to.w * (end || tight ? 1 : 1 + Math.min(0.12, Math.abs(x.v) / 26000));
      const sy = (to.h + (from.h - to.h) * k + 2 * lift * up) / to.h * (end || tight ? 1 : 1 + Math.min(0.12, Math.abs(y.v) / 26000));
      let px = end ? 0 : x.d, py = end ? 0 : y.d;
      if (tight) { px = dx > 0 ? Math.max(0, px) : Math.min(0, px); py = dy > 0 ? Math.max(0, py) : Math.min(0, py); }
      frames.push({ transform: `translate(${(to.x + px).toFixed(2)}px, ${(to.y + py).toFixed(2)}px) scale(${sx.toFixed(4)}, ${sy.toFixed(4)})` });
      glow.push({ opacity: up.toFixed(3) });
    }
    const hl = document.createElement("span");
    hl.className = pay ? "pm-pill selected slide-hl" : "slide-hl";
    hl.setAttribute("aria-hidden", "true");
    hl.style.width = to.w + "px";
    hl.style.height = to.h + "px";
    const parts = [];
    if (pay) for (const el of [old, btn]) { // the plain button stays under the moving green one
      const p = place(box, el), plate = document.createElement("span");
      plate.className = "pm-pill slide-plate";
      plate.setAttribute("aria-hidden", "true");
      plate.style.cssText = `width:${p.w}px;height:${p.h}px;transform:translate(${p.x}px,${p.y}px)`;
      parts.push(plate);
      el.setAttribute("data-slide", "");
    }
    parts.push(hl);
    box.append(...parts); // at the end, so the order (and colour) of the buttons stays
    const move = hl.animate(frames, { duration: LENGTH, fill: "forwards" });
    hl.animate(glow, { duration: LENGTH, pseudoElement: "::after" });
    b.run = { t0: performance.now(), to, dx, dy, vx, vy, move, parts, timer: 0 };
    const mine = b.run, done = () => { if (b.run === mine) stop(box, b); };
    move.onfinish = done;
    mine.timer = setTimeout(done, LENGTH + 200);
  }
})();
