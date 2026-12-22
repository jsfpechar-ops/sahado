# 15 · F15 (P2) — Sale over 10 000 Kč without a buyer is titled "Daňový doklad"

> **ACCOUNTANT**
>
> **Do not start before the accountant answers.** An existing test says the current title was chosen on purpose. Send this question:
>
> > Prodej nad 10 000 Kč bez údajů odběratele teď tiskneme s názvem „Daňový doklad“. Chceme ho změnit na „Doklad o prodeji“. Souhlasíte? A stačí na daňovém dokladu pro firmu jen IČO/DIČ, nebo musíme tisknout i název a adresu odběratele? (Pokladna je zatím neumí zadat.)
>
> If the answer is "no", skip this brief. Later briefs do not depend on it.

## Problem

Over 10 000 Kč a simplified tax document is not allowed. Without a buyer the paper is not a full tax document either, but the register calls it one.

## Result

Without buyer data the title is "Doklad o prodeji". With IČO or DIČ it stays "Daňový doklad".

## Before you start

- Brief 14 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/receipt.rs`

## Step 1 — make the 2 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F15
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F15 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 149 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F15: Sale over 10 000 Kč without a buyer is titled Daňový doklad"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/receipt.rs`

FIND:

`````text
    let doc_title = if sale.is_storno {
        format!("Opravný daňový doklad (STORNO) #{}", sale.receipt_no)
    } else if sale.total_hale.abs() > 1_000_000
        || sale.buyer_ico.is_some()
        || sale.buyer_dic.is_some()
    {
        format!("Daňový doklad #{}", sale.receipt_no)
    } else {
        format!("Zjednodušený daňový doklad #{}", sale.receipt_no)
    };
`````

REPLACE WITH:

`````text
    let doc_title = if sale.is_storno {
        format!("Opravný daňový doklad (STORNO) #{}", sale.receipt_no)
    } else if sale.buyer_ico.is_some() || sale.buyer_dic.is_some() {
        format!("Daňový doklad #{}", sale.receipt_no)
    } else if sale.total_hale.abs() > 1_000_000 {
        // Over 10 000 Kč a simplified tax document is not allowed, and without a
        // buyer it cannot be a full one either: print a plain sales receipt.
        format!("Doklad o prodeji #{}", sale.receipt_no)
    } else {
        format!("Zjednodušený daňový doklad #{}", sale.receipt_no)
    };
`````

#### Edit 2 — `pos-app/src/receipt.rs`

FIND:

`````text
    }

    #[test]
    fn title_over_10000_kc_is_full_tax_document() {
        let cfg = test_cfg();
        let receipt = render_receipt(&cfg, &test_sale(1_500_000));
        assert!(receipt.contains("Daňový doklad #1"), "receipt: {receipt}");
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
    }

    #[test]
`````

REPLACE WITH:

`````text
    }

    #[test]
    fn title_over_10000_kc_needs_a_buyer_to_be_a_tax_document() {
        let cfg = test_cfg();
        let mut sale = test_sale(1_500_000);
        let receipt = render_receipt(&cfg, &sale);
        assert!(receipt.contains("Doklad o prodeji #1"), "receipt: {receipt}");
        assert!(!receipt.to_lowercase().contains("daňový doklad"), "receipt: {receipt}");
        sale.buyer_ico = Some("12345678".into());
        let receipt = render_receipt(&cfg, &sale);
        assert!(receipt.contains("Daňový doklad #1"), "receipt: {receipt}");
    }

    #[test]
`````
