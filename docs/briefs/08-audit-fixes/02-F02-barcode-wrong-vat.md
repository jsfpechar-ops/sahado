# 02 · F02 (P0) — Scanned item without a price is sold with the wrong VAT

## Problem

When a scanned item has no saved price, the cashier types it. At that moment the barcode is thrown away, so the server uses the name and VAT rate of the grid button instead. The screen says 12 %, the receipt and the books say 21 %.

## Result

The barcode stays with the item. As a safety net, the browser also sends the VAT rate it showed, and the server refuses the sale if it differs.

## Before you start

- Brief 01 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/web/mod.rs`
- `pos-app/src/web/static/app.js`

## Step 1 — make the 5 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F02
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F02 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 139 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

```bash
node --check pos-app/src/web/static/app.js
```

Expected: no output.

## Step 3 — try it

Start the app. It runs in test mode without a certificate, so nothing is sent anywhere. Its database, settings and backups are in `target/debug/`:

```bash
cargo run -p pos
```

Open <http://127.0.0.1:8080> in Chrome or Edge.

1. In `/admin` → barcodes, save code `8590000000011`, name `Chleb`, **no price**, and pick the group of a **12 %** button.
2. On the cashier page scan it, type `56`, press Enter, pay in cash.
3. The receipt must show `Chleb` and `B 12%`. It must NOT show `Položka 01` or `21%`.

No scanner? Paste this helper into the browser console (F12), then call `scan("8590000000028")`:

```js
window.scan = async (c) => { for (const k of [...c, "Enter"]) { document.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true })); await new Promise(r => setTimeout(r, 8)); } };
```

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F02: Scanned item without a price is sold with the wrong VAT"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/web/mod.rs`

FIND:

`````text
    barcode: Option<String>,
    /// Optional multiplier note (e.g. "1,5 × 99 Kč") appended to the item label.
    label_suffix: Option<String>,
}

async fn api_sale(State(s): State<Arc<AppState>>, Json(req): Json<SaleRequest>) -> Response {
`````

REPLACE WITH:

`````text
    barcode: Option<String>,
    /// Optional multiplier note (e.g. "1,5 × 99 Kč") appended to the item label.
    label_suffix: Option<String>,
    /// VAT rate the cashier SAW on screen. When sent, it must match the rate the
    /// server is about to book, otherwise the sale is refused.
    vat_rate: Option<i64>,
}

async fn api_sale(State(s): State<Arc<AppState>>, Json(req): Json<SaleRequest>) -> Response {
`````

#### Edit 2 — `pos-app/src/web/mod.rs`

FIND:

`````text
                }
            }
        };
        let suffix = it
            .label_suffix
            .as_deref()
`````

REPLACE WITH:

`````text
                }
            }
        };
        if let Some(shown) = it.vat_rate {
            if shown != vat_rate {
                return (StatusCode::CONFLICT, Json(json!({"error": format!(
                    "Sazba DPH u položky „{label}“ nesouhlasí (obrazovka {shown} %, pokladna {vat_rate} %). Obnovte stránku klávesou F5 a zadejte nákup znovu."
                )}))).into_response();
            }
        }
        let suffix = it
            .label_suffix
            .as_deref()
`````

#### Edit 3 — `pos-app/src/web/static/app.js`

FIND:

`````text
      vat_rate: button.vat_rate,
      price_czk: parsed.price_czk,
      label_suffix: parsed.suffix,
    });
    state.price = "";
    state.selected = null;
`````

REPLACE WITH:

`````text
      vat_rate: button.vat_rate,
      price_czk: parsed.price_czk,
      label_suffix: parsed.suffix,
      barcode: button.barcode || null,
    });
    state.price = "";
    state.selected = null;
`````

#### Edit 4 — `pos-app/src/web/static/app.js`

FIND:

`````text
        const b = state.buttons.find((x) => x.position === it.button_position) || state.buttons[0];
        if (b) {
          const btnEl = document.querySelector(`#grid button[data-pos="${b.position}"]`);
          selectButton({ ...b, label: it.label, vat_rate: it.vat_rate }, btnEl);
        }
        toast(`Naskenováno: ${it.label} — zadejte cenu`);
      }
`````

REPLACE WITH:

`````text
        const b = state.buttons.find((x) => x.position === it.button_position) || state.buttons[0];
        if (b) {
          const btnEl = document.querySelector(`#grid button[data-pos="${b.position}"]`);
          // Keep the barcode: the server takes the label and VAT rate from it.
          selectButton({ ...b, label: it.label, vat_rate: it.vat_rate, barcode: it.code }, btnEl);
        }
        toast(`Naskenováno: ${it.label} — zadejte cenu`);
      }
`````

#### Edit 5 — `pos-app/src/web/static/app.js`

FIND:

`````text
      price_czk: it.price_czk,
      barcode: it.barcode || null,
      label_suffix: it.label_suffix || null,
    })),
    payment_method: p.method,
    buyer_ico,
`````

REPLACE WITH:

`````text
      price_czk: it.price_czk,
      barcode: it.barcode || null,
      label_suffix: it.label_suffix || null,
      vat_rate: it.vat_rate,
    })),
    payment_method: p.method,
    buyer_ico,
`````
