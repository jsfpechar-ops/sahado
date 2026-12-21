# Audit prodejního PC — POS_Audit_TEMP

Vyplňte tento soubor (nebo spusťte `deploy/audit.ps1`, který vyplní část A sám)
a vložte ho do repa jako `POS_Audit_TEMP/audit.md`. Tím se odblokuje **Phase B**:
reálný hardware, skutečné SKU, sazby DPH a layout účtenky.

Bez auditu je aplikace použitelná jen v playground režimu s mock hardwarem
a zástupnými položkami „Položka 01“–„Položka 30“.

## A. Počítač (vyplní audit.ps1)

| Údaj | Hodnota |
|------|---------|
| Windows verze / build | |
| Architektura (x64?) | |
| CPU / RAM | |
| Volné místo na C: | |
| Edge přítomen? (verze) | |
| Chrome přítomen? | |
| Účet s admin právy? | |
| Port 80 obsazen? | |
| Přítomen starý systém (XAMPP/…)? | |

## B. Hardware pokladny

| Zařízení | Model | Připojení (COM/USB/síť) | Poznámka |
|----------|-------|--------------------------|----------|
| Tiskárna účtenek (ESC/POS) | | COM? | šířka papíru 58/80 mm? |
| Šuplík na peníze | | přes tiskárnu? | |
| Zákaznický displej (pole display) | | COM? | protokol? |
| Čtečka čárových kódů | | USB HID? | používá se? |
| Váha | | | používá se? |

## C. Provozovatel a EET

| Údaj | Hodnota |
|------|---------|
| Název firmy | |
| Adresa provozovny | |
| IČO / DIČ | |
| Jméno obsluhy (provozovatel) | |
| Číslo provozovny | |
| EIČ (eic_popl) | |
| Evidenční jednotka (id_jednotky) | |
| Pokladní zařízení (id_pokl) | |
| EET certifikát (.p12) — má ho účetní? | |
| DPH období (měsíční / čtvrtletní) | |

## D. SKU — skutečný sortiment

Vyplňte min. 30 položek (nebo přiložte export z kasy). U každé: název,
prodejní cena včetně DPH, sazba DPH (21 / 12 / 0).

| # | Název | Cena Kč | DPH % |
|---|-------|---------|-------|
| 1 | | | |
| 2 | | | |
| 3 | | | |
| … | | | |

## E. Účtenka a účetní

| Údaj | Hodnota |
|------|---------|
| Vzor staré účtenky (přiložit foto/sken nebo text) | |
| Co musí být na účtence (logo, texty, patička) | |
| E-mail účetní | |
| E-mail odesílatele (Seznam) | |
| Heslo pro aplikace (nevyplňovat do souboru!) | *zadat až v /setup* |

## F. Poznámky

- Co dnes v obchodě funguje a nesmí se rozbít:
- Nejčastější situace u kasy (vrácení, storno, sleva, …):
