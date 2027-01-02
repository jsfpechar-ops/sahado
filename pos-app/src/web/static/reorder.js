// Arranging boxes by hand, as icons on an iPad: hold one, it lifts, the others make room.
// A short tap still does what it did before, and a finger that moves at once still scrolls the page.
(function () {
  "use strict";
  const HOLD = 300;  // ms a finger rests before the box lifts
  const SLIP = 10;   // px a resting finger may tremble
  const EDGE = 90;   // px at the top and bottom of the screen: held there, the page rolls on
  const SETTLE = { duration: 260, easing: "cubic-bezier(.2, .9, .3, 1.15)" };
  const still = matchMedia("(prefers-reduced-motion: reduce)");

  // box holds the lists; item and list are selectors inside it.
  // refused(item, list) -> true when the item may not go there. dropped(item, undo) is called after
  // an item has landed somewhere new. The next box can be picked up at once.
  window.arrangeByHand = function (box, { item, list, refused, dropped }) {
    let d = null;        // the finger that holds, or is about to hold, a box
    let quietUntil = 0;  // the click that ends a drag must not open anything

    const dragging = () => !!d && d.lifted;

    function forget() {
      if (!d) return;
      clearTimeout(d.timer);
      d = null;
    }

    // Whatever `change` does to the page, the other boxes glide from where they were to where they are.
    function glide(change) {
      const others = [...box.querySelectorAll(item)].filter((el) => el !== d?.item);
      const centre = (el) => { const r = el.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; };
      const before = others.map(centre);
      change();
      others.forEach((el) => el._glide?.cancel());
      if (still.matches) return;
      others.forEach((el, i) => {
        const now = centre(el), dx = before[i][0] - now[0], dy = before[i][1] - now[1];
        if (Math.abs(dx) > 0.5 || Math.abs(dy) > 0.5) el._glide = el.animate([{ translate: `${dx}px ${dy}px` }, { translate: "0px 0px" }], SETTLE);
      });
    }

    function lift() {
      const el = d.item;
      clearTimeout(d.timer);
      if (!el.isConnected) return forget();
      const r = el.getBoundingClientRect(), w = el.offsetWidth, h = el.offsetHeight;
      const ghost = el.cloneNode(true);
      ghost.removeAttribute("data-pos");
      ghost.removeAttribute("data-pressed");
      ghost.setAttribute("aria-hidden", "true");
      ghost.tabIndex = -1;
      ghost.classList.add("ghost");
      const left = r.left + (r.width - w) / 2, top = r.top + (r.height - h) / 2;
      Object.assign(ghost.style, { width: w + "px", height: h + "px", left: left + "px", top: top + "px" });
      box.parentElement.append(ghost);
      Object.assign(d, { lifted: true, ghost, w, h, gx: d.x0 - left, gy: d.y0 - top,
        moved: Math.hypot(d.x - d.x0, d.y - d.y0) > SLIP, home: el.parentElement, next: el.nextElementSibling });
      try { el.setPointerCapture?.(d.id); } catch {}
      el.classList.add("lifted");
      box.classList.add("arranging");
      ghost.getBoundingClientRect(); // the ghost is drawn flat first, so the lift is seen
      ghost.classList.add("up");
      d.raf = requestAnimationFrame(roll);
    }

    // The place under the held box makes way for it.
    function place() {
      const cx = d.x - d.gx + d.w / 2, cy = d.y - d.gy + d.h / 2;
      for (const target of box.querySelectorAll(list)) {
        const r = target.getBoundingClientRect();
        if (cx < r.left - 8 || cx > r.right + 8 || cy < r.top - 8 || cy > r.bottom + 8) continue;
        // offsetLeft/Top: where the boxes belong, not where they are on their way there.
        const x = cx - r.left, y = cy - r.top;
        const el = d.item;
        if (el.parentElement === target && x >= el.offsetLeft && x <= el.offsetLeft + el.offsetWidth &&
          y >= el.offsetTop && y <= el.offsetTop + el.offsetHeight) return;
        const boxes = [...target.querySelectorAll(item)];
        const hit = boxes.find((b) => x >= b.offsetLeft && x <= b.offsetLeft + b.offsetWidth &&
          y >= b.offsetTop && y <= b.offsetTop + b.offsetHeight);
        let ref = null;
        if (hit) {
          const later = target === el.parentElement && el.compareDocumentPosition(hit) & Node.DOCUMENT_POSITION_FOLLOWING;
          ref = later ? hit.nextElementSibling : hit;
        } else {
          const last = boxes[boxes.length - 1];
          const past = !last || y > last.offsetTop + last.offsetHeight || (y >= last.offsetTop && x > last.offsetLeft + last.offsetWidth);
          if (!past || last === el) return;
        }
        if (target !== el.parentElement && refused(el, target)) return;
        glide(() => target.insertBefore(el, ref));
        return;
      }
    }

    function follow() {
      d.ghost.style.left = d.x - d.gx + "px";
      d.ghost.style.top = d.y - d.gy + "px";
      place();
    }

    function roll() {
      if (!dragging()) return;
      const low = d.y - (innerHeight - EDGE), high = EDGE - d.y;
      const speed = !d.moved ? 0 : low > 0 ? Math.min(14, low / 5) : high > 0 ? -Math.min(14, high / 5) : 0;
      const from = scrollY;
      if (speed) scrollBy({ top: speed, behavior: "instant" });
      if (scrollY !== from) place();
      d.raf = requestAnimationFrame(roll);
    }

    function drop(cancelled, atOnce) {
      if (!d) return;
      if (d.land) return d.land();
      if (!d.lifted) return forget();
      const held = d;
      d = { settling: true };
      cancelAnimationFrame(held.raf);
      const el = held.item;
      try { el.releasePointerCapture?.(held.id); } catch {}
      if (cancelled) glide(() => held.home.insertBefore(el, held.next));
      quietUntil = performance.now() + 400;
      const changed = !cancelled && (el.parentElement !== held.home || el.nextElementSibling !== held.next);
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        held.ghost.remove();
        el.classList.remove("lifted");
        box.classList.remove("arranging");
        d = null;
        if (changed) dropped(el, () => glide(() => held.home.insertBefore(el, held.next)));
      };
      d.land = finish;
      el._glide?.cancel();
      if (atOnce || still.matches || !el.isConnected) return finish();
      box.classList.remove("arranging");
      const r = el.getBoundingClientRect(), g = held.ghost;
      const left = r.left + (r.width - held.w) / 2, top = r.top + (r.height - held.h) / 2;
      g.style.transition = "none";
      g.classList.remove("up");
      g.animate([
        { left: g.style.left, top: g.style.top, scale: 1.08 },
        { left: left + "px", top: top + "px", scale: 1 },
      ], { ...SETTLE, fill: "forwards" }).onfinish = finish;
      setTimeout(finish, SETTLE.duration + 200);
    }

    box.addEventListener("pointerdown", (e) => {
      d?.land?.(); // a box still on its way down lands now, so the next one can be picked up
      if (d || !e.isPrimary || e.button !== 0) return;
      const el = e.target.closest(item);
      if (!el) return;
      d = { item: el, id: e.pointerId, mouse: e.pointerType === "mouse", x: e.clientX, y: e.clientY, x0: e.clientX, y0: e.clientY };
      d.timer = setTimeout(lift, HOLD);
    });
    addEventListener("pointermove", (e) => {
      if (!d || e.pointerId !== d.id) return;
      if (d.mouse && !e.buttons) return drop(false); // the button was let go outside the window
      d.x = e.clientX;
      d.y = e.clientY;
      const far = Math.hypot(d.x - d.x0, d.y - d.y0) > SLIP;
      if (d.lifted) { d.moved = d.moved || far; return follow(); }
      if (!far) return;
      if (!d.mouse) return forget(); // a finger that moves at once is scrolling
      lift();
      if (dragging()) follow();
    });
    addEventListener("pointerup", (e) => { if (d && e.pointerId === d.id) drop(false); });
    addEventListener("pointercancel", (e) => { if (d && e.pointerId === d.id) drop(true); });
    addEventListener("blur", () => drop(true));
    addEventListener("keydown", (e) => {
      if (e.key !== "Escape" || !dragging()) return;
      e.preventDefault();
      drop(true);
    }, true);
    // Once a box is held, the finger moves the box and not the page.
    document.addEventListener("touchmove", (e) => { if (dragging()) e.preventDefault(); }, { passive: false });
    box.addEventListener("click", (e) => {
      if (!d?.lifted && !d?.settling && performance.now() >= quietUntil) return;
      e.preventDefault();
      e.stopImmediatePropagation();
    }, true);
    // Holding must not open the Windows menu or drag a picture away.
    box.addEventListener("contextmenu", (e) => e.preventDefault());
    box.addEventListener("dragstart", (e) => e.preventDefault());

    // busy(): a finger is on a box, so the boxes must not be drawn anew.
    return { cancel: () => drop(true, true), busy: () => !!d };
  };
})();
