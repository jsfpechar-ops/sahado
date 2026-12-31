# DESIGN.md — Sahado UI Design Standard

This document defines the visual, layout, and interaction standard for `sahado` (`pos-app/src/web/static/`). It codifies the rules already implemented in `settings.css` (`.sui` for `/admin` and `/setup`) and governs all new or updated POS register components in `style.css`.

## 1. Visual Hierarchy
- **One primary task per view**: Give the primary action (`ZAPLATIT` on the register, `Začít doopravdy prodávat` / `Uložit` in setup/admin) the largest space and strongest contrast.
- **One headline, one primary CTA**: Each screen or floating sheet has one clear headline and one solid primary CTA.
- **Progressive disclosure**: Secondary settings, extra fields, and diagnostic/technician controls live inside collapsible `<details>` disclosures or secondary routes (`/admin#technik`).
- **Keep the counter minimal**: Hide optional/advanced controls (such as barcode `ks` / `Kč` pills and quantity popups) when `scanner_mode = "none"`.

## 2. Icons, Not Emojis
- **No UI emojis**: Never use emojis as UI icons.
- **Single outline icon family**: Use Lucide-style outline SVGs (`pos-app/src/web/static/settings-ui.js` `ICONS` and inline SVGs in `index.html`) on a **24 × 24 px** `viewBox="0 0 24 24"` grid.
- **Stroke & alignment**: `stroke="currentColor"`, `stroke-width="1.5"`, `stroke-linecap="round"`, `stroke-linejoin="round"`, `fill="none"`, optically aligned to the text baseline.
- **Touch targets**: Every interactive button or icon control must be at least **44 × 44 CSS px** (prefer **48 × 48 px** on the 8-point grid).

## 3. Color Usage (Semantic Tokens & 60-30-10)
Use semantic CSS custom properties rather than ad-hoc hex values:

| Token | Role | Value (`.sui` / `:root`) |
|---|---|---|
| `--surface-page` | Page background (60% neutral) | `#eceff3` / `#d5dce6` |
| `--surface` | Elevated cards, inputs, rows (30% neutral) | `#ffffff` |
| `--surface-muted` | Secondary badges & keypad ops | `#e2e8f0` |
| `--text-primary` | Primary labels, prices, headings | `#10161f` / `#0f172a` |
| `--text-secondary` | Captions, hints, inactive tabs | `#46505e` |
| `--border` | Structural 2 px / 1.5 px borders | `#38424f` |
| `--accent` | Primary CTA, active states, key totals (10%) | `#0a56b0` |
| `--accent-tint` | Subtle accent pill fill | `#e7eff9` |
| `--danger` | Destructive actions & validation errors | `#a11220` |

- **No decorative gradients**: Surfaces stay flat or use Liquid Glass on floating layers only.
- **Accessibility**: Maintain **WCAG AA (>= 4.5:1)** contrast on every text/pill/button pair (`pos-app/e2e/ux-readiness.test.cjs`).

## 4. 8-Point Spacing Grid
All margins, gaps, padding, and component dimensions follow the 8-point scale:

- `--s1`: `8px` (tight spacing inside a related group, e.g. label + pill, keypad keys)
- `--s2`: `16px` (standard spacing between elements/cards)
- `--s3`: `24px` (screen margin `--margin`, sheet padding, section spacing)
- `--s4`: `32px` (outer pill/card radii)
- `--s5`: `48px` (touch-target heights, page bottom padding)

Apply the **proximity principle**: tighter spacing (`8px`) inside a group, wider spacing (`16px`–`24px`) between groups.

## 5. Type Scale
- **One typeface**: `"Segoe UI", "Inter", Arial, sans-serif`.
- **Two weights**: `400` (regular) and `600` (semibold); build hierarchy with size and color (`--text-primary` vs. `--text-secondary`) before adding weight.
- **Line height**: `1.2` to `1.5` across all text styles.
- **Four core styles** (defined in `.sui` / `settings.css` and mirrored for register sheets):
  - **Title**: `40px / 48px`, weight `600`
  - **Headline**: `28px / 40px` (`24px / 32px` in compact sheets), weight `600`
  - **Body**: `22px / 32px` (`16px–20px` in dense register rows), weight `400` / `600`
  - **Caption**: `18px / 24px` (`12px–16px` in compact register badges), weight `400`, `--text-secondary`

## 6. Liquid Glass (Floating Layer Only)
- **Where it applies**: Only floating layers — top/bottom navigation bars (`.glass.nav`, `.glass.dock`), segmented controls (`.seg`), search bars (`.search`), and modal sheets (`.sheet`, `.qty-sheet`).
- **Properties**:
  - Light translucent blur (`backdrop-filter: blur(8px) saturate(1.3)` / `url(#refract) blur(5px) saturate(1.3)`).
  - Specular edge highlight via inner inset borders (`inset 0 3px 0 -1px #fff`, etc.) and `2px solid var(--border)`.
  - **No drop shadows** on Liquid Glass layers.
  - **Concentric corner radii**: outer sheet `40px` / `24px` → inner buttons/inputs `16px` (never sharper outer than inner).
  - **Solid primary CTA**: primary CTA buttons inside floating layers remain solid (`background: var(--accent); color: #fff;`) for maximum contrast and clarity.

## 7. Press Feedback & Motion (`motion.css`, `motion.js`)
- **Immediate tactile response**: Every interactive `button`, `summary`, `a[href]`, `checkbox`, `radio`, and `file` input uses `:where(...):where(:active, [data-pressed]):where(:not(:disabled))` with `scale: var(--press)` (`0.95` default, `0.96` on wide keys/modal actions, `0.98` on full-width bars, `0.90` on small icon buttons) and `filter: brightness(0.9)` (`1.35` on dark topbar buttons).
- **Short-tap hold & spring return**: `motion.js` holds `data-pressed` for `110 ms` so quick finger taps always register visibly, prevents edge-tap drops when a button scales slightly smaller under the finger, and springs back via `--back` (`0.42s`) using CSS `scale` (so layout never shifts).
- **Reduced motion**: `@media (prefers-reduced-motion: reduce)` disables `scale` and transitions while preserving shade feedback.

