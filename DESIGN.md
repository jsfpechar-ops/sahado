# DESIGN.md: the design contract

Binding for every change a person can see. Read all of it before you touch `pos-app/src/web/static/`.

**The app is finished and its look is approved.** Your job is to make a change look as if it had always been there. Match first, improve only when asked.

**When rules collide:** the owner's request, then section 1, then the rest of this file, then your own taste. If a request breaks section 1, say so and ask before you build it.

**Who uses it:** the owner's parents and their staff, in two shops. Older, not technical, they read Vietnamese and work on a touchscreen with a customer waiting. If they have to think, the design is wrong.

Look at the approved screens before you start. They show what words cannot:

| Screen | Picture |
|---|---|
| Sales | `docs/design/sales.png`, small screen `docs/design/sales-800.png` |
| Payment | `docs/design/payment.png` |
| Settings start page | `docs/design/settings.png` |
| Settings form | `docs/design/settings-form.png` |
| Window | `docs/design/window.png` |

---

## 1. Decided by the owner. Never change these unasked

Each was discussed, and most were tried the other way and rejected.

1. **The sales screen keeps its many colours.** They tell things apart at a glance. Do not calm it down, unify it or restyle it like the settings. A redesign was offered and refused.
2. **The VAT rate stays where it is.** In the order without a scanner it sits right behind the product name. Do not line it up in a column of its own: that was tried and called ugly. (With a scanner on, the order has number columns. That is also approved.)
3. **Colours carry meaning.** The stripe under a product is its VAT rate. The colour of a group button belongs to that group.
4. **Products stand 16 px apart**, 12 px at the least on a narrow screen. It is a touchscreen and fingers are wide.
5. **Vietnamese first.** New installs start in Vietnamese and Czech is one tap away. Receipts are always Czech.
6. **Nothing that is not needed.** Barcode controls are hidden while no scanner is set up. Technical things live under "Pro technika" or in a closed fold.
7. **The settings start page has exactly six pills:** Firma a EET, Zboží, Zařízení, QR platba, E-mail účetní, Zálohy. New settings go inside one of them.
8. **Every button answers the finger at once** and springs back. The highlight slides from the old choice to the new one.
9. **Icons, never emojis.**

---

## 2. First decide where you are

There are two looks. Mixing them is the most common mistake.

| | **Sales** | **Settings and setup** |
|---|---|---|
| Pages | `/` | `/admin#…`, `/setup` |
| Files | `index.html`, `app.js`, `style.css` | `admin.html`, `setup.html`, `hw-wizard.js`, `settings-ui.js`, `settings.css` |
| Scope | `.pos-body` | `.sui` |
| Feel | dense, colourful, fast | calm, white, one thing at a time |
| Main action | green: `#15803d` | blue: `--accent` |
| Weights | 600 to 800 | 400 and 600 only |
| Text | 16 to 20 px, totals larger | 22 px |

The daily report (`/admin#dnes`) is an older third look (`.admin` in `style.css`). Keep it as it is.

Movement (`motion.css`, `motion.js`) and language (`i18n.js`, `i18n-vi.js`) are shared by all pages.

---

## 3. Exact values

### Tokens
Always use the variable, never the number. A test compares this table with the CSS.

| Token | Sales | Settings | For |
|---|---|---|---|
| `--surface-page` | `#d5dce6` | `#eceff3` | page background |
| `--surface` | `#ffffff` | `#fff` | cards, fields, rows |
| `--text-primary` | `#0f172a` | `#10161f` | names, prices, headings |
| `--text-secondary` | `#46505e` | `#46505e` | hints, captions |
| `--border` | `#38424f` | `#38424f` | borders, always 2 px |
| `--accent` | `#0a56b0` | `#0a56b0` | chosen, main action in settings |
| `--danger` | `#a11220` | `#a11220` | deleting, mistakes |

Only in Sales: `--surface-muted` `#e2e8f0`, `--accent-tint` `#e7eff9`.

### Colours with a meaning (Sales)
| What | Colour |
|---|---|
| VAT 21 % stripe | `#1d4ed8` |
| VAT 12 % stripe | `#15803d` |
| VAT 0 % stripe | `#b45309` |
| Group buttons 1 to 8 | `#166534` `#9f1239` `#1e40af` `#92400e` `#581c87` `#115e59` `#475569` `#a21caf` |
| Chosen group | white 3 px frame, `#0f172a` 4 px ring outside it |
| Chosen payment | `#166534`, white text and a ✓ |
| Pay, confirm | `#15803d` |
| Empty the order | `#b91c1c` |

Do not use these colours for anything else. Colour never stands alone: add a word, an icon or a ✓.

### Spacing
`8 · 16 · 24 · 32 · 48` (`--s1` to `--s5`). 8 inside a group, 16 between things, 24 between sections.

### Text (Settings)
| Class | Size / line | Weight |
|---|---|---|
| `.title` | 40 / 48, one per page | 600 |
| `.head` | 28 / 40 | 600 |
| `.body` (default) | 22 / 32 | 400 |
| `.cap` | 18 / 24, secondary colour | 400 |

Add `.sb` for 600. Font: `"Segoe UI", "Inter", Arial, sans-serif`. Nothing smaller than 18 px in the settings.

### Size and shape
| | Settings | Sales |
|---|---|---|
| Button height | 64 (`.btn`), 56 small (`.btn.sm`) | 48, never under 44 |
| Field height | 64 | 44 or more |
| Round corners | bars, cards, pills 32; buttons 24; fields 16; window 40 with 16 inside | products 14; groups 12; ribbon 10 |

An inner corner is never rounder than the one around it.

### Glass
Only on parts that float above the page: top bar, bottom bar, tabs, search, windows. Add the class `glass`. Cards and the sales screen stay solid, the main button stays solid, and glass has no drop shadow at rest.

---

## 4. Copy these, do not invent

### A settings page
```html
<section data-page="name" hidden>
  <main class="page form bar">
    <h1 class="title">Nadpis</h1>
    <section class="card">
      <div class="f"><label for="x-name">Název</label><input id="x-name" class="in" placeholder="např. …"></div>
      <label class="switch"><span class="sb">Co se zapne</span><span class="sp"></span>
        <input type="checkbox" class="sw" id="x-on" role="switch"></label>
    </section>
    <details>
      <summary class="more">Málokdy potřebné<i data-ic="chevron-down"></i></summary>
      <div class="card">…</div>
    </details>
  </main>
  <nav class="nav glass narrow"><a class="nbtn" href="#nastaveni"><i data-ic="chevron-left"></i>Nastavení</a></nav>
  <div class="dock glass solo">
    <div class="say cap sb" id="x-result" role="status"></div>
    <button class="btn cta" id="btn-x-save" type="button">Uložit</button>
  </div>
</section>
```
A new page also needs its name in `VIEWS` and `PAGE_OF` in `admin.html`.

One `.btn.cta` per page or window. Deleting is `.btn.del`. Everything else is `.btn`.

### Saving
```js
const out = await posAction($("btn-x-save"), { busy: "Ukládám…", fallback: "Pokladna neodpovídá." }, async (signal) => {
  const { ok, data } = await posJson("/api/admin/x", {
    method: "POST", headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
    body: JSON.stringify({ … }) }, signal);
  return { ok, message: ok ? "Uloženo." : (data.error || "Neuloženo. Zkuste to znovu.") };
});
if (out) setSay("x-result", out.ok, out.message);
```
`posAction` blocks double taps, stops waiting after 20 s and always gives the button back. Never call `fetch` from a save button without it.

### The rest
| Need | Use | Not |
|---|---|---|
| Ask before something serious | `await posConfirm({ title, body, ok, cancel, danger })` | `confirm()`, `alert()` |
| A mistake in a field | `setFieldError(id, text)`: under the field, text kept, field in view | a toast, clearing the field |
| A result | `setSay(id, ok, text)` in the bottom bar | a pop-up |
| Putting things in order | `arrangeByHand(box, …)` in `reorder.js`: tap edits, hold moves, the order is saved on the drop | arrow buttons, number fields |
| Choosing which day a list shows (sales) | `.storno-day`: a filled `--accent` bar with a calendar icon on top of a `--surface-muted` panel that holds the rows | a field that looks like one more row |
| A short note while selling | `toast(text, isError)` | a window |
| A window in the settings | `.sui.layer > .dim > .sheet.glass` and `holdFocus(sheet, close)` | your own overlay |
| A window on the sales screen | copy `#discount-modal`: `.modal > .modal-box` with `data-initial` and `data-back` | your own overlay |
| Typing numbers beside long content (storno) | `.storno-box`: from 720 px two columns, content scrolls on the left, keypad stays on the right; greyed when there is nothing to type | a keypad that comes and goes and moves the window |
| One of a few choices | `.seg.glass` with buttons, `.on` and `aria-pressed`, then `slideChoice(box)` | a select with 2 or 3 options |
| An icon in the settings | `<i data-ic="name"></i>`, new ones from Lucide into `ICONS` in `settings-ui.js` | emojis, pictures, other icon sets |
| An icon on the sales screen | inline SVG, 24 grid, `currentColor`, no fill, round ends | the same |
| Text that is the shop's own (names, goods) | `data-noi18n` | letting it be translated |

---

## 5. Words

- Write the Czech text in the code and add the Vietnamese to `i18n-vi.js` **in the same change**. Changing parts are `{0}`, `{1}`: `"Smazat příplatek {0}?": "Xóa phụ phí {0}?"`. Messages from the server need it too.
- If one Czech word needs another Vietnamese one in this place, put `data-vi="…"` on the element.
- Short and plain. Say what to do, not what failed inside: "Zkontrolujte papír a zkuste to znovu."
- **The advice has to work.** If a message says "reload", reloading must fix it. Try it.
- Never show English, codes or technical text. Those go to the log.
- Say "Uloženo." only after the server has confirmed it. Never let anyone believe something was saved, sold or backed up when it was not.

---

## 6. Movement

It is done for you: every `button`, link, fold and checkbox gets it from `motion.css`.

- The shade changes in the first picture, the button shrinks within 60 ms and springs back in 420 ms.
- For another depth set only `--press` (`.95` normal, `.96` wide, `.98` full width, `.9` small). **Do not write your own `:active` scale or a `transition` on buttons:** it switches the shared one off.
- Use `scale`, not `transform`, for pressing.
- **Never animate or fade the product grid.** It once stayed visible but stopped taking taps.
- Movement is decoration. If it fails, the sale goes on. With animations off in Windows only the shade changes.

---

## 7. Safe to tap

- A shop without DIČ is not a VAT payer: no VAT on its receipt, and none in the preview before paying.
- A double tap never pays, saves or deletes twice. What appears under the finger after a tap ignores taps for half a second: `blockTaps(el, 500)`.
- Deleting from the order offers "Undo". Serious things ask first, and the safe answer has the focus.
- An open order survives a reload, a crash and a trip to the settings.
- A scanner types very fast and ends with Enter. It must never press a button or confirm a payment.
- Saving one thing never loses another unsaved change without a word.
- What the payment screen shows, what the receipt says and what is stored are the same amount.

---

## 8. Every screen size

It must work at **1280×800, 1024×768 and 800×600**, and stay usable at 390 wide, in both languages.

- No sideways scrolling, nothing covered, nothing under the bottom bar.
- **A product name is always readable.** No label lies over it, and it is not squeezed to a few letters. Try a 40-letter name.
- Vietnamese is often longer than Czech. Check both.
- If space runs out, first hide labels beside icons, then let the row wrap. Never go under 44 px for a target.
- Text has a contrast of at least 4.5 : 1.

---

## 9. Done means

Look at your own work. Tests do not see ugliness: covered product names passed every test until someone looked. `sweep.test.cjs` opens every page and window with long names. **Add your new page or window to it and to `shots.cjs`.**

```bash
cargo build -p pos
```
```bash
cd pos-app/e2e && npm install && node shots.cjs
```
```bash
cd pos-app/e2e && npm test
```

The pages are built into the program, so nothing changes until you build. `shots.cjs` photographs the main screens at all sizes in both languages into `pos-app/e2e/shots/`; give it a folder to save elsewhere. Open the pictures and compare them with `docs/design/`.

- [ ] It looks as if it had always been there, and nothing else moved.
- [ ] Section 1 is untouched.
- [ ] Right look for the page (section 2), only tokens and parts from sections 3 and 4.
- [ ] One main button, and the next step is obvious without reading twice.
- [ ] Checked at 1280, 1024 and 800, in Vietnamese and Czech, with long names.
- [ ] Empty, wrong, slow and failed states each say what to do.
- [ ] Double tap, Esc, reload in the middle and a scan in the middle do no harm.
- [ ] Vietnamese added. No emoji, no English.
- [ ] A test for the new behaviour. All tests pass, and none was loosened to get there.
- [ ] If the approved look changed on the owner's request, this file and `docs/design/` changed with it.

See also `docs/COMMON_MISTAKES.md` for money, deposits, upgrades and releases, and `docs/UX_REQUIREMENTS.md` for what users may be asked to do.
