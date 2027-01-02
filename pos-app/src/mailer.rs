//! Automated Seznam.cz accountant reports (lettre, implicit TLS on 465).
//! Czech Excel CSV: UTF-8 BOM + ';' delimiter + decimal comma.
//! Catch-up scheduler is resilient to powered-off nights.

use crate::config::{Config, ShopCfg};
use crate::db::{DbError, DbResult};
use crate::vat::fmt_czk_comma;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use time::format_description::well_known::Rfc3339;
use time::{Date, OffsetDateTime};

const BOM: &str = "\u{FEFF}";

/// Format haléře for CSV (decimal comma). Reuses vat formatter.
fn csv_hale(h: i64) -> String {
    fmt_czk_comma(h)
}

/// Layout of the accounting exports.
/// `Current` gives every rate used in the period its own Zaklad/DPH column pair:
/// 21 % and 12 % always, as in every earlier export, and any other rate after
/// them. `Legacy` is the fixed 21 %/12 % layout of earlier versions. It refuses
/// a period that used another rate, so an older import never gets 22 % under a
/// 21 % heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountingFormat {
    Current,
    Legacy,
}

/// Rates that always keep their own column pair, in the order of the legacy layout.
const LEGACY_RATES: [u8; 2] = [21, 12];

/// One receipt of a month with the VAT it carries per rate.
struct MonthDoc {
    sale: crate::db::Sale,
    slots: Vec<crate::db::RateSlot>,
}

/// Every receipt of the month (storno included), oldest first.
fn month_docs(conn: &Connection, year: i32, month: u8) -> DbResult<Vec<MonthDoc>> {
    crate::db::sales_in_month(conn, &format!("{year:04}-{month:02}"))?
        .into_iter()
        .map(|sale| {
            let slots = sale.rate_slots()?;
            Ok(MonthDoc { sale, slots })
        })
        .collect()
}

/// The month's receipts that belong in the VAT exports. A receipt booked by a seller
/// without DIČ is left out, so its amounts never show up as VAT. Receipts without a
/// snapshot (before schema v25) stay in, as in every earlier export.
fn vat_month_docs(conn: &Connection, year: i32, month: u8) -> DbResult<Vec<MonthDoc>> {
    let mut kept = Vec::new();
    for doc in month_docs(conn, year, month)? {
        let vat = crate::db::booked_vat_registered(conn, doc.sale.seller_json.as_deref(), doc.sale.storno_of)?;
        if vat != Some(false) {
            kept.push(doc);
        }
    }
    Ok(kept)
}

/// The rate columns of a period: 21 % and 12 % first, then every other rate used.
fn rate_columns(docs: &[MonthDoc], format: AccountingFormat) -> DbResult<Vec<u8>> {
    let mut others = std::collections::BTreeSet::new();
    for doc in docs {
        for slot in &doc.slots {
            if !LEGACY_RATES.contains(&slot.rate) {
                others.insert(slot.rate);
            }
        }
    }
    if let (AccountingFormat::Legacy, Some(rate)) = (format, others.iter().next()) {
        return Err(DbError::Invalid(format!(
            "období použilo sazbu DPH {rate} %, starý formát ji nezobrazí. Použijte aktuální formát."
        )));
    }
    Ok(LEGACY_RATES.into_iter().chain(others).collect())
}

/// Zaklad and DPH of one document for each rate column (zeros where unused).
fn doc_vat(slots: &[crate::db::RateSlot], columns: &[u8]) -> Vec<(i64, i64)> {
    columns
        .iter()
        .map(|&rate| {
            slots
                .iter()
                .filter(|s| s.rate == rate)
                .fold((0, 0), |(z, d), s| (z + s.zaklad, d + s.dph))
        })
        .collect()
}

/// Sums of one day (or of the whole month) for the daily overview.
struct DayTotals {
    first_no: i64,
    last_no: i64,
    count: i64,
    cash: i64,
    card: i64,
    qr: i64,
    storno: i64,
    total: i64,
    rounding: i64,
    nad: i64,
    exempt: i64,
    vat: Vec<(i64, i64)>,
}

impl DayTotals {
    fn new(rate_columns: usize) -> Self {
        DayTotals {
            first_no: i64::MAX,
            last_no: i64::MIN,
            count: 0,
            cash: 0,
            card: 0,
            qr: 0,
            storno: 0,
            total: 0,
            rounding: 0,
            nad: 0,
            exempt: 0,
            vat: vec![(0, 0); rate_columns],
        }
    }

    fn absorb(&mut self, other: &DayTotals) {
        self.count += other.count;
        self.cash += other.cash;
        self.card += other.card;
        self.qr += other.qr;
        self.storno += other.storno;
        self.total += other.total;
        self.rounding += other.rounding;
        self.nad += other.nad;
        self.exempt += other.exempt;
        for (mine, theirs) in self.vat.iter_mut().zip(&other.vat) {
            mine.0 += theirs.0;
            mine.1 += theirs.1;
        }
    }
}

fn prehled_row(label: &str, range: &str, t: &DayTotals) -> String {
    let mut cells = vec![
        label.to_string(),
        range.to_string(),
        t.count.to_string(),
        csv_hale(t.cash),
        csv_hale(t.card),
    ];
    for (zaklad, dph) in &t.vat {
        cells.push(csv_hale(*zaklad));
        cells.push(csv_hale(*dph));
    }
    cells.extend([
        csv_hale(t.exempt),
        csv_hale(t.storno),
        csv_hale(t.total),
        t.nad.to_string(),
        csv_hale(t.rounding),
        csv_hale(t.total + t.rounding),
        csv_hale(t.qr),
    ]);
    cells.join(";")
}

/// Attachment 1: daily aggregates + totals for one month.
/// Columns: Datum;Doklady_od_do;Pocet_uctenek;Hotovost_celkem;Karta_celkem;
/// Zaklad_21;DPH_21;Zaklad_12;DPH_12 (then one pair per other rate used in the period);
/// Osvobozeno_0;Storna_celkem;Trzba_celkem_s_DPH;Nad_10000_Kc_pocet;
/// Zaokrouhleni_hotovosti;Skutecne_prijato_EET;QR_celkem
/// QR_celkem is the last column of every month, also when it is zero: accounting
/// programs import a fixed number of columns.
/// Check: Trzba_celkem_s_DPH + Zaokrouhleni_hotovosti = Skutecne_prijato_EET (total in DIS+).
pub fn build_prehled_dph_csv(conn: &Connection, year: i32, month: u8) -> DbResult<String> {
    build_prehled_dph_csv_in(conn, year, month, AccountingFormat::Current)
}

/// `build_prehled_dph_csv` in a chosen layout. Stornos are included as negative
/// amounts, so they deduct from cash, card, the VAT of their own rate and the
/// total; a day with only stornos still gets its own row.
pub fn build_prehled_dph_csv_in(conn: &Connection, year: i32, month: u8, format: AccountingFormat) -> DbResult<String> {
    let docs = vat_month_docs(conn, year, month)?;
    let columns = rate_columns(&docs, format)?;
    let mut days: BTreeMap<String, DayTotals> = BTreeMap::new();
    for doc in &docs {
        let s = &doc.sale;
        let day = s.ts.get(..10).unwrap_or(&s.ts).to_string();
        let t = days.entry(day).or_insert_with(|| DayTotals::new(columns.len()));
        t.first_no = t.first_no.min(s.receipt_no);
        t.last_no = t.last_no.max(s.receipt_no);
        t.count += 1;
        match s.payment_method.as_str() {
            "cash" => t.cash += s.total_hale,
            "card" => t.card += s.total_hale,
            "qr" => t.qr += s.total_hale,
            _ => {}
        }
        if s.is_storno {
            t.storno += s.total_hale;
        }
        t.total += s.total_hale;
        if s.kh_section == "A.4" {
            t.nad += 1;
        }
        if s.payment_method == "cash" {
            t.rounding += s.rounding_hale();
        }
        t.exempt += s.vat.osvobozeno;
        for (col, (zaklad, dph)) in t.vat.iter_mut().zip(doc_vat(&doc.slots, &columns)) {
            col.0 += zaklad;
            col.1 += dph;
        }
    }

    let mut header = vec!["Datum", "Doklady_od_do", "Pocet_uctenek", "Hotovost_celkem", "Karta_celkem"]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    for rate in &columns {
        header.push(format!("Zaklad_{rate}"));
        header.push(format!("DPH_{rate}"));
    }
    header.extend(
        [
            "Osvobozeno_0",
            "Storna_celkem",
            "Trzba_celkem_s_DPH",
            "Nad_10000_Kc_pocet",
            "Zaokrouhleni_hotovosti",
            "Skutecne_prijato_EET",
            "QR_celkem",
        ]
        .map(String::from),
    );
    let mut out = String::from(BOM);
    out.push_str(&header.join(";"));
    out.push_str("\r\n");

    let mut month_total = DayTotals::new(columns.len());
    for (day, t) in &days {
        out.push_str(&prehled_row(day, &format!("{}-{}", t.first_no, t.last_no), t));
        out.push_str("\r\n");
        month_total.absorb(t);
    }
    out.push_str(&prehled_row("CELKEM_MESIC", "", &month_total));
    out.push_str("\r\n");
    Ok(out)
}

/// Attachment 2: individual KH section A.4/A.5 documents (>10 000 Kč incl. VAT,
/// B2B with IČO/DIČ) and all storno documents.
/// Columns: Cislo_dokladu;Datum_cas;Odberatel_ICO;Odberatel_DIC;Zpusob_platby;
/// Zaklad_21;DPH_21;Zaklad_12;DPH_12 (then one pair per other rate used in the period);
/// Osvobozeno_0;Celkem_s_DPH;KH_sekce;Typ_dokladu;Puvodni_doklad
pub fn build_doklady_a4_csv(conn: &Connection, year: i32, month: u8) -> DbResult<String> {
    build_doklady_a4_csv_in(conn, year, month, AccountingFormat::Current)
}

pub fn build_doklady_a4_csv_in(conn: &Connection, year: i32, month: u8, format: AccountingFormat) -> DbResult<String> {
    let docs = vat_month_docs(conn, year, month)?;
    let columns = rate_columns(&docs, format)?;
    let mut header = String::from("Cislo_dokladu;Datum_cas;Odberatel_ICO;Odberatel_DIC;Zpusob_platby");
    for rate in &columns {
        header.push_str(&format!(";Zaklad_{rate};DPH_{rate}"));
    }
    header.push_str(";Osvobozeno_0;Celkem_s_DPH;KH_sekce;Typ_dokladu;Puvodni_doklad\r\n");
    let mut out = String::from(BOM);
    out.push_str(&header);
    for doc in &docs {
        let s = &doc.sale;
        let listed = s.total_hale.abs() > 1_000_000
            || !s.buyer_ico.as_deref().unwrap_or("").is_empty()
            || !s.buyer_dic.as_deref().unwrap_or("").is_empty()
            || s.is_storno;
        if !listed {
            continue;
        }
        let pay_cz = match s.payment_method.as_str() { "card" => "karta", "qr" => "QR", _ => "hotovost" };
        let typ = if s.is_storno && s.storno_of.is_none() {
            "VRACENI_BEZ_UCTENKY"
        } else if s.is_storno {
            "STORNO"
        } else {
            "PRODEJ"
        };
        let mut cells = vec![
            s.receipt_no.to_string(),
            s.ts.clone(),
            s.buyer_ico.clone().unwrap_or_default(),
            s.buyer_dic.clone().unwrap_or_default(),
            pay_cz.to_string(),
        ];
        for (zaklad, dph) in doc_vat(&doc.slots, &columns) {
            cells.push(csv_hale(zaklad));
            cells.push(csv_hale(dph));
        }
        cells.extend([
            csv_hale(s.vat.osvobozeno),
            csv_hale(s.total_hale),
            s.kh_section.clone(),
            typ.to_string(),
            s.storno_of.map(|n| n.to_string()).unwrap_or_default(),
        ]);
        out.push_str(&cells.join(";"));
        out.push_str("\r\n");
    }
    Ok(out)
}

/// One quoted text cell: names and addresses from ARES contain commas. Leading
/// formula characters are dropped so a spreadsheet never executes the text.
fn csv_text(s: &str) -> String {
    let s = s.trim().trim_start_matches(['=', '+', '-', '@']);
    format!("\"{}\"", s.replace(['\r', '\n'], " ").replace('"', "\"\""))
}

/// Attachment 3: the month's documents for import into the accounting program.
/// Layout agreed with the accountant (22 Dec 2026): UTF-8 BOM, comma separator,
/// decimal point, text quoted. A.4 documents one by one; A.5 as one row per day
/// and payment method. `detail` lists every document separately instead.
pub fn build_ucetni_doklady_csv(conn: &Connection, year: i32, month: u8, detail: bool) -> DbResult<String> {
    build_ucetni_doklady_csv_in(conn, year, month, detail, AccountingFormat::Current)
}

pub fn build_ucetni_doklady_csv_in(
    conn: &Connection,
    year: i32,
    month: u8,
    detail: bool,
    format: AccountingFormat,
) -> DbResult<String> {
    use crate::receipt::{doc_kind, DocKind};
    let docs = month_docs(conn, year, month)?;
    let columns = rate_columns(&docs, format)?;
    let num = |h: i64| fmt_czk_comma(h).replace(',', ".");
    // Per document: Zaklad and DPH per rate column, exempt, total, rounding, received.
    let amounts = |doc: &MonthDoc| -> Vec<i64> {
        let s = &doc.sale;
        let received = s.received_hale();
        let mut out = Vec::new();
        for (zaklad, dph) in doc_vat(&doc.slots, &columns) {
            out.push(zaklad);
            out.push(dph);
        }
        out.extend([s.vat.osvobozeno, s.total_hale, received - s.total_hale, received]);
        out
    };
    let money_len = columns.len() * 2 + 4;
    let row = |text: [&str; 11], money: &[i64], eet: [&str; 2]| -> String {
        text.iter()
            .map(|t| csv_text(t))
            .chain(money.iter().map(|h| num(*h)))
            .chain(eet.iter().map(|t| csv_text(t)))
            .collect::<Vec<_>>()
            .join(",")
    };

    // Sorted by day; within a day the A.5 totals come before single documents.
    let mut rows: BTreeMap<(String, u8, i64), String> = BTreeMap::new();
    let mut daily: BTreeMap<(String, &str), (i64, Vec<i64>)> = BTreeMap::new();
    for doc in &docs {
        let s = &doc.sale;
        let day = s.ts.get(..10).unwrap_or(&s.ts).to_string();
        let pay = match s.payment_method.as_str() { "card" => "KARTA", "qr" => "QR", _ => "HOTOVOST" };
        if !detail && s.kh_section != "A.4" {
            let sum = daily.entry((day, pay)).or_insert_with(|| (0, vec![0; money_len]));
            sum.0 += 1;
            for (total, one) in sum.1.iter_mut().zip(amounts(doc)) {
                *total += one;
            }
            continue;
        }
        let kind = if s.is_storno && s.storno_of.is_none() {
            "Potvrzeni o vraceni zbozi"
        } else {
            match (s.is_storno, doc_kind(s)) {
                (false, DocKind::Simplified) => "Zjednoduseny danovy doklad",
                (false, DocKind::SaleReceipt) => "Doklad o prodeji",
                (false, DocKind::Full) => "Danovy doklad",
                (true, DocKind::Simplified) => "STORNO - Opravny danovy doklad",
                (true, DocKind::SaleReceipt) => "STORNO dokladu o prodeji",
                (true, DocKind::Full) => "Opravny danovy doklad",
            }
        };
        let number = s.receipt_no.to_string();
        let text = |v: &Option<String>| v.clone().unwrap_or_default();
        let line = row(
            [
                &number,
                &s.storno_of.map(|n| n.to_string()).unwrap_or_default(),
                kind,
                &s.kh_section.replace('.', ""),
                &s.ts.get(..19).unwrap_or(&s.ts).replace('T', " "),
                &day,
                pay,
                &text(&s.buyer_ico),
                &text(&s.buyer_dic),
                &text(&s.buyer_name),
                &text(&s.buyer_address),
            ],
            &amounts(doc)[..],
            [&number, &text(&s.pok_code)],
        );
        rows.insert((day, 1, s.receipt_no), line);
    }
    for (i, ((day, pay), (count, money))) in daily.into_iter().enumerate() {
        let line = row(
            [
                &format!("A5-{day}-{pay}"),
                "",
                &format!("Denni souhrn A5 (pocet dokladu: {count})"),
                "A5",
                &day,
                &day,
                pay,
                "",
                "",
                "",
                "",
            ],
            &money[..],
            ["", ""],
        );
        rows.insert((day, 0, i as i64), line);
    }

    let mut header = String::from(
        "Cislo_dokladu,Puvodni_doklad,Typ_dokladu,Oddil_KH,Datum_vystaveni,DUZP,Zpusob_platby,ICO_odberatele,DIC_odberatele,Nazev_odberatele,Sidlo_odberatele",
    );
    for rate in &columns {
        header.push_str(&format!(",Zaklad_DPH_{rate},DPH_{rate}"));
    }
    header.push_str(",Zaklad_0_osvob,Trzba_celkem_s_DPH,Zaokrouhleni_hotovosti,Skutecne_prijato_EET,EET_poradove_cislo,EET_kod_POK\r\n");
    let mut out = String::from(BOM);
    out.push_str(&header);
    for line in rows.into_values() {
        out.push_str(&line);
        out.push_str("\r\n");
    }
    Ok(out)
}

/// Build the lettre transport for smtp.seznam.cz:465 (implicit TLS).
fn build_transport(
    cfg: &Config,
) -> Result<lettre::AsyncSmtpTransport<lettre::Tokio1Executor>, String> {
    use lettre::transport::smtp::authentication::Credentials;
    let creds = Credentials::new(cfg.mail.smtp_user.clone(), cfg.mail.smtp_password.clone());
    let t = lettre::AsyncSmtpTransport::<lettre::Tokio1Executor>::relay(&cfg.mail.smtp_host)
        .map_err(|e| e.to_string())?
        .port(cfg.mail.smtp_port)
        .credentials(creds)
        .timeout(Some(Duration::from_secs(20)))
        .build();
    Ok(t)
}

async fn send_email_via_cloud_worker(
    cfg: &Config,
    recipient: &str,
    subject: &str,
    body_text: &str,
    attachments: Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    use base64::Engine as _;
    let base = cfg.cloud.worker_url.trim().trim_end_matches('/');
    let url = format!("{base}/api/mail/send");
    let att_json: Vec<serde_json::Value> = attachments
        .into_iter()
        .map(|(filename, bytes)| {
            serde_json::json!({
                "filename": filename,
                "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            })
        })
        .collect();
    let payload = serde_json::json!({
        "to": recipient.trim(),
        "subject": subject,
        "text": body_text,
        "attachments": att_json,
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| plain_mail_failure(None, &format!("http client: {e}")))?;
    let resp = client
        .post(&url)
        .header("X-Device-Id", cfg.cloud.device_id.trim())
        .header("X-Device-Key", cfg.cloud.device_key.trim())
        .json(&payload)
        .send()
        .await
        .map_err(|e| {
            let raw = e.to_string();
            tracing::warn!("cloud mail relay unreachable: {raw}");
            plain_mail_failure(None, &raw)
        })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let detail = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(serde_json::Value::as_str).map(str::to_string))
            .unwrap_or(text);
        tracing::warn!("cloud mail relay rejected the e-mail (HTTP {status}): {detail}");
        return Err(plain_mail_failure(Some(status.as_u16()), &detail));
    }
    Ok(())
}

/// Plain Czech for a failed e-mail send, shown on the shopkeeper's screen. `status` is
/// the HTTP status of the answer, when there was one, and `detail` the raw provider or
/// transport text. The raw text belongs in the log, never on the screen.
fn plain_mail_failure(status: Option<u16>, detail: &str) -> String {
    let provider = status_after(detail, "rejected email (").or(status);
    let text = detail.to_lowercase();
    let msg = match provider {
        Some(401 | 403) => "E-mailová služba odmítla přihlášení. Požádejte technika, ať zkontroluje klíč e-mailové služby.",
        Some(422) => "E-mailová služba odmítla adresu odesílatele nebo příjemce. Zkontrolujte e-mail účetní v Nastavení.",
        Some(429) => "E-mailová služba má dočasně limit na počet zpráv. Zkuste to za chvíli znovu.",
        Some(500..=599) => "E-mailová služba má dočasné potíže. Zkuste to později.",
        Some(_) => "E-mailová služba zprávu odmítla. Zkuste to znovu, a když to nepůjde, zavolejte technika.",
        None if text.contains("535") || text.contains("authentication") || text.contains("credentials") || text.contains("password") => {
            "Přihlášení k e-mailu selhalo. Zkontrolujte e-mail a heslo pro aplikace v Nastavení."
        }
        None if text.contains("timed out") || text.contains("timeout") => {
            "E-mailový server neodpověděl včas. Zkontrolujte internet a zkuste to znovu."
        }
        None if text.contains("dns") || text.contains("lookup") || text.contains("connect") || text.contains("unreachable") => {
            "Nepodařilo se spojit s e-mailovým serverem. Zkontrolujte internet."
        }
        None => "E-mail se neodeslal. Zkuste to znovu, a když to nepůjde, zavolejte technika.",
    };
    msg.to_string()
}

fn lettre_build_failure(e: impl std::fmt::Display) -> String {
    let raw = e.to_string();
    tracing::warn!("smtp message could not be built: {raw}");
    plain_mail_failure(None, &raw)
}

/// The three digits right after the first `marker` in `text`, read as an HTTP status.
fn status_after(text: &str, marker: &str) -> Option<u16> {
    let rest = text.split(marker).nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).take(3).collect();
    digits.parse().ok()
}

fn subject_with_firm(shop_name: &str, subject: &str) -> String {
    let name = shop_name.trim();
    if name.is_empty() || subject.contains(name) {
        subject.to_string()
    } else {
        format!("{name} — {subject}")
    }
}

async fn send_email_to(
    cfg: &Config,
    shop: &ShopCfg,
    recipient: &str,
    subject: &str,
    body_text: &str,
    attachments: Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    // Subjekt blok: identita provozovny v těle mailu + jako subjekt.txt příloha
    // (CSV zůstává strojově čisté pro účetní software).
    let s = shop;
    let full_subject = subject_with_firm(&s.name, subject);
    let subjekt = format!(
        "Subjekt:\n  Název: {name}\n  Adresa: {address}\n  IČO: {ico}\n  DIČ: {dic}\n  Provozovatel: {pr}\n  Provozovna č.: {pc}\n\n{body}",
        name = s.name, address = s.address, ico = s.ico, dic = s.dic,
        pr = if s.provozovatel.is_empty() { "-" } else { &s.provozovatel },
        pc = if s.provozovna_cislo.is_empty() { "-" } else { &s.provozovna_cislo },
        body = body_text,
    );
    let subjekt_txt = format!(
        "nazev={}\nadresa={}\nico={}\ndic={}\nprovozovatel={}\nprovozovna_cislo={}\n",
        s.name, s.address, s.ico, s.dic, s.provozovatel, s.provozovna_cislo
    );

    // Prefer explicit per-shop Seznam SMTP when configured; otherwise relay via
    // the shop's authenticated Cloudflare Worker so no SMTP password lives on shop PCs.
    if !cfg.has_smtp_credentials() {
        if cfg.has_cloud_credentials() {
            let mut all_atts = Vec::with_capacity(attachments.len() + 1);
            all_atts.push(("subjekt.txt".to_string(), subjekt_txt.into_bytes()));
            all_atts.extend(attachments);
            return send_email_via_cloud_worker(cfg, recipient, &full_subject, &subjekt, all_atts).await;
        }
        return Err(
            "Chybí nastavení odesílání e-mailů. Zapněte cloud (Zálohy) nebo zadejte e-mail na Seznamu a heslo pro aplikace."
                .into(),
        );
    }

    use lettre::message::{Attachment, MultiPart, SinglePart};
    use lettre::{AsyncTransport, Message};
    let from = cfg.mail.smtp_user.clone();
    let mut multi = MultiPart::mixed().singlepart(SinglePart::plain(subjekt));
    {
        let ct = lettre::message::header::ContentType::parse("text/plain; charset=utf-8")
            .map_err(lettre_build_failure)?;
        multi = multi.singlepart(Attachment::new("subjekt.txt".to_string()).body(subjekt_txt.into_bytes(), ct));
    }
    for (name, bytes) in attachments {
        let ct = lettre::message::header::ContentType::parse("text/csv; charset=utf-8")
            .map_err(lettre_build_failure)?;
        multi = multi.singlepart(Attachment::new(name).body(bytes, ct));
    }
    let msg = Message::builder()
        .from(from.parse().map_err(|_| "Váš e-mail není napsaný správně. Opravte ho v Nastavení, E-mail účetní.")?)
        .to(recipient.parse().map_err(|_| "E-mail příjemce není napsaný správně. Opravte ho v Nastavení, E-mail účetní.")?)
        .subject(&full_subject)
        .multipart(multi)
        .map_err(lettre_build_failure)?;
    let transport = build_transport(cfg).map_err(|e| {
        tracing::error!("smtp transport could not be built: {e}");
        plain_mail_failure(None, &e)
    })?;
    transport.send(msg).await.map_err(|e| {
        let raw = e.to_string();
        tracing::warn!("smtp send failed: {raw}");
        plain_mail_failure(None, &raw)
    })?;
    Ok(())
}

/// The shop a report is sent under: the snapshot its period was booked with, else `current`.
pub fn seller_or(seller_json: Option<&str>, current: &ShopCfg) -> ShopCfg {
    seller_json
        .and_then(|j| serde_json::from_str::<ShopCfg>(j).ok())
        .unwrap_or_else(|| current.clone())
}

pub async fn send_report(
    cfg: &Config,
    shop: &ShopCfg,
    subject: &str,
    body_text: &str,
    attachments: Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    let recipient = cfg.mail_recipient().ok_or_else(|| {
        if cfg.is_playground() {
            "Ve zkušebním režimu doplňte e-mail pro zkoušku (Nastavení → E-mail účetní → Další, nemusí být)."
        } else {
            "Chybí e-mail účetní. Doplňte ho v Nastavení, E-mail účetní."
        }
    })?;
    send_email_to(cfg, shop, recipient, subject, body_text, attachments).await
}

/// Send an operational alert to the shop owner / support contact independently
/// of `accountant_email`.
pub async fn send_owner_alert(
    cfg: &Config,
    subject: &str,
    body_text: &str,
) -> Result<String, String> {
    let recipient = cfg
        .owner_alert_recipient()
        .ok_or("no owner_email or smtp_user configured for operational alerts")?;
    send_email_to(cfg, &cfg.shop, recipient, subject, body_text, vec![]).await?;
    Ok(recipient.to_string())
}

/// Send an operational owner alert at most once per `dedup_key` (persisted in
/// `sent_reports`). Safe no-op when SMTP credentials or recipient are missing.
pub async fn send_owner_alert_once(
    state: &crate::AppState,
    dedup_key: &str,
    subject: &str,
    body_text: &str,
) {
    let Ok(cfg) = state.read_cfg().map(|c| c.clone()) else {
        return;
    };
    if !cfg.can_send_mail() {
        return;
    }
    let already = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        db.query_row(
            "SELECT COUNT(*) FROM sent_reports WHERE report_key=?1",
            params![dedup_key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0) > 0
    };
    if already {
        return;
    }
    match send_owner_alert(&cfg, subject, body_text).await {
        Ok(recip) => {
            if let Ok(db) = state.lock_db() {
                let nows = OffsetDateTime::now_utc().format(&Rfc3339).unwrap_or_default();
                let _ = db.execute(
                    "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,?3)",
                    params![dedup_key, nows, recip],
                );
            }
        }
        Err(e) => {
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::MailSendFail.as_str(),
                "mail",
                &format!("owner alert ({dedup_key}) failed: {e}"),
            );
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAttachment {
    name: String,
    content_utf8: String,
}

#[derive(Debug, Clone)]
struct PendingReportRow {
    report_key: String,
    subject: String,
    body: String,
    attachments_json: String,
    seller_json: Option<String>,
}

fn utc_iso_now() -> String {
    crate::db::format_utc_iso(OffsetDateTime::now_utc())
}

/// Capped exponential retry backoff for failed accountant report deliveries:
/// 5 min -> 15 min -> 1 h -> 3 h -> 6 h (cap).
pub fn retry_backoff_secs(attempts: i64) -> i64 {
    match attempts {
        0 | 1 => 5 * 60,
        2 => 15 * 60,
        3 => 60 * 60,
        4 => 3 * 3600,
        _ => 6 * 3600,
    }
}

/// Previous completed periods up to `count` periods back, ordered oldest-first.
fn completed_periods_back(today: Date, quarterly: bool, count: usize) -> Vec<(String, Vec<(i32, u8)>, String)> {
    let mut out = Vec::new();
    let mut cursor = today;
    for _ in 0..count {
        let (key, months, label) = last_completed_period(cursor, quarterly);
        let Some(&first_m) = months.first() else {
            break;
        };
        out.push((key, months, label));
        // Step cursor to the 1st of the first month of this completed period so
        // the next iteration yields the period immediately preceding it.
        match Date::from_calendar_date(
            first_m.0,
            time::Month::try_from(first_m.1).unwrap_or(time::Month::January),
            1,
        ) {
            Ok(d) => cursor = d,
            Err(_) => break,
        }
    }
    out.reverse();
    out
}

fn report_key_exists(conn: &Connection, key: &str) -> DbResult<bool> {
    let count: i64 = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM sent_reports WHERE report_key=?1) + (SELECT COUNT(*) FROM pending_reports WHERE report_key=?1)",
        params![key],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

/// Closed reporting periods (up to 12 months / 4 quarters back) that have sales
/// and are neither in `sent_reports` nor in `pending_reports` (including under
/// the other cadence after a monthly <-> quarterly switch).
pub fn missing_closed_periods(
    conn: &Connection,
    today: Date,
    quarterly: bool,
) -> DbResult<Vec<(String, Vec<(i32, u8)>, String)>> {
    let count = if quarterly { 4 } else { 12 };
    let candidates = completed_periods_back(today, quarterly, count);
    let mut missing = Vec::new();
    for (key, months, label) in candidates {
        if report_key_exists(conn, &key)? {
            continue;
        }
        let uncovered_months: Vec<(i32, u8)> = if quarterly {
            // Skip any month already sent/queued under the monthly cadence.
            let mut rest = Vec::new();
            for &(y, m) in &months {
                if !report_key_exists(conn, &format!("monthly_{y:04}-{m:02}"))? {
                    rest.push((y, m));
                }
            }
            rest
        } else {
            // Skip a month if its containing quarter was already sent/queued.
            let mut rest = Vec::new();
            for &(y, m) in &months {
                let q = (m.saturating_sub(1)) / 3 + 1;
                if !report_key_exists(conn, &format!("quarterly_{y:04}-Q{q}"))? {
                    rest.push((y, m));
                }
            }
            rest
        };
        if !uncovered_months.is_empty() && period_has_sales(conn, &uncovered_months)? {
            missing.push((key, uncovered_months, label));
        }
    }
    Ok(missing)
}

/// A report found missing by `plan_missing_reports`: its CSVs are built, not yet stored.
pub struct PlannedReport {
    report_key: String,
    subject: String,
    body: String,
    attachments_json: String,
    seller_json: Option<String>,
}

/// Builds the CSV packages of every missing closed reporting period (monthly or
/// quarterly). Read-only, so it can run on a snapshot while checkout keeps selling.
pub fn plan_missing_reports(conn: &Connection, today: Date, quarterly: bool) -> DbResult<Vec<PlannedReport>> {
    plan_missing_reports_for(conn, today, quarterly, true)
}

/// The accountant's CSV files of a reporting period, as `(file name, content)`, and
/// whether the period counts as VAT-registered. The VAT files follow how the period's
/// receipts were booked; `fallback_vat_payer` (the current DIČ setting) decides only
/// when the period has no seller snapshot to read. Manual resends and the automatic
/// planner both build their files here, so they cannot disagree.
pub fn period_csv_files(
    conn: &Connection,
    months: &[(i32, u8)],
    fallback_vat_payer: bool,
) -> DbResult<(bool, Vec<(String, String)>)> {
    let vat = crate::db::period_vat_registered(conn, months)?.unwrap_or(fallback_vat_payer);
    let mut files = Vec::new();
    for &(year, month) in months {
        let ym = format!("{year:04}-{month:02}");
        files.push((format!("ucetni_doklady_{ym}.csv"), build_ucetni_doklady_csv(conn, year, month, false)?));
        if vat {
            files.push((format!("prehled_DPH_{ym}.csv"), build_prehled_dph_csv(conn, year, month)?));
            files.push((format!("doklady_A4_nad_10000_{ym}.csv"), build_doklady_a4_csv(conn, year, month)?));
        }
    }
    Ok((vat, files))
}

pub fn plan_missing_reports_for(
    conn: &Connection,
    today: Date,
    quarterly: bool,
    fallback_vat_payer: bool,
) -> DbResult<Vec<PlannedReport>> {
    let mut planned = Vec::new();
    // P2-12: if accountant mail was turned on at a known date, skip periods
    // strictly before activation so enabling mail after months of sales does not
    // flood the accountant with historical e-mails.
    let activated_date: Option<String> = crate::db::get_meta(conn, "mailer_activated_date")
        .ok()
        .flatten()
        .filter(|s| s.len() >= 10);

    // Missing closed periodic packages (monthly or quarterly).
    let cadence = if quarterly { "čtvrtletní" } else { "měsíční" };
    for (period_key, months, period_label) in missing_closed_periods(conn, today, quarterly)? {
        if let Some(act_ym) = activated_date.as_deref().and_then(|s| s.get(..7)) {
            let last_ym = months
                .last()
                .map(|(y, m)| format!("{y:04}-{m:02}"))
                .unwrap_or_default();
            if last_ym.as_str() < act_ym {
                continue;
            }
        }
        let (vat, files) = period_csv_files(conn, &months, fallback_vat_payer)?;
        let seller_json = crate::db::period_seller_json(conn, &months)?;
        let attachments: Vec<StoredAttachment> = files
            .into_iter()
            .map(|(name, content_utf8)| StoredAttachment { name, content_utf8 })
            .collect();
        let body = if vat {
            format!(
                "V příloze {cadence} DPH přehled a doklady A.4 nad 10 000 Kč za období {period_label}.\n\n\
                 Sloupec Zaokrouhleni_hotovosti obsahuje haléřové vyrovnání hotovostních plateb. \
                 Kontrola: Trzba_celkem_s_DPH + Zaokrouhleni_hotovosti = Skutecne_prijato_EET (součet v DIS+)."
            )
        } else {
            format!("V příloze {cadence} přehled dokladů za období {period_label}.")
        };
        planned.push(PlannedReport {
            report_key: period_key,
            subject: format!("POS {cadence} balíček {period_label}"),
            body,
            attachments_json: serde_json::to_string(&attachments).unwrap_or_else(|_| "[]".into()),
            seller_json,
        });
    }
    Ok(planned)
}

/// Stores planned reports in `pending_reports`. A key that is already queued or sent
/// is left alone. Only the inserts need the write lock, so this is the short step.
pub fn store_pending_reports(conn: &Connection, planned: &[PlannedReport]) -> DbResult<usize> {
    let now_s = utc_iso_now();
    let mut enqueued = 0usize;
    for p in planned {
        enqueued += conn.execute(
            r#"INSERT OR IGNORE INTO pending_reports
               (report_key, subject, body, attachments_json, seller_json, created_at, attempts, last_error, next_retry_at)
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, ?6)"#,
            params![p.report_key, p.subject, p.body, p.attachments_json, p.seller_json, now_s],
        )?;
    }
    Ok(enqueued)
}

/// Discover all missing past sales days and closed reporting periods and
/// persist their CSV packages into `pending_reports` so powered-off nights or
/// multi-day SMTP outages never drop accountant reports.
#[cfg(test)]
pub fn enqueue_missing_reports(conn: &Connection, today: Date, quarterly: bool) -> DbResult<usize> {
    let planned = plan_missing_reports(conn, today, quarterly)?;
    store_pending_reports(conn, &planned)
}

/// Atomically mark a queued report as sent: record in `sent_reports` and
/// delete from `pending_reports` in a single SQLite transaction.
pub fn mark_pending_report_sent(
    conn: &mut Connection,
    report_key: &str,
    recipient: &str,
    sent_at: &str,
) -> DbResult<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,?3)",
        params![report_key, sent_at, recipient],
    )?;
    tx.execute(
        "DELETE FROM pending_reports WHERE report_key = ?1",
        params![report_key],
    )?;
    tx.commit()?;
    Ok(())
}

/// Record a failed SMTP delivery attempt with exponential retry backoff.
pub fn record_pending_report_failure(
    conn: &Connection,
    report_key: &str,
    error: &str,
    now_utc: OffsetDateTime,
) -> DbResult<()> {
    let attempts: i64 = conn
        .query_row(
            "SELECT attempts FROM pending_reports WHERE report_key = ?1",
            params![report_key],
            |r| r.get(0),
        )
        .unwrap_or(0)
        + 1;
    let backoff = retry_backoff_secs(attempts);
    let next_retry = crate::db::format_utc_iso(now_utc + time::Duration::seconds(backoff));
    conn.execute(
        "UPDATE pending_reports SET attempts = ?2, last_error = ?3, next_retry_at = ?4 WHERE report_key = ?1",
        params![report_key, attempts, error, next_retry],
    )?;
    Ok(())
}

/// Refresh `ops_status("mail_queue", ...)` from the persisted `pending_reports` table.
pub fn refresh_mail_queue_ops_status(state: &Arc<crate::AppState>) {
    let (count, oldest_created, last_err): (i64, Option<String>, Option<String>) = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        let count = db
            .query_row("SELECT COUNT(*) FROM pending_reports", [], |r| r.get(0))
            .unwrap_or(0);
        let oldest = db
            .query_row("SELECT MIN(created_at) FROM pending_reports", [], |r| r.get(0))
            .ok()
            .flatten();
        let err = db
            .query_row(
                "SELECT last_error FROM pending_reports WHERE last_error IS NOT NULL ORDER BY attempts DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        (count, oldest, err)
    };
    if count == 0 {
        crate::ops::set_status(
            state,
            "mail_queue",
            "ok",
            None,
            "všechny účetní reporty odeslány",
        );
        return;
    }
    let age_hours = oldest_created
        .as_deref()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .map(|dt| (OffsetDateTime::now_utc() - dt).whole_hours().max(0))
        .unwrap_or(0);
    let level = if age_hours >= 24 { "error" } else { "warn" };
    let err_suffix = last_err
        .as_deref()
        .map(|e| format!(" — poslední chyba: {e}"))
        .unwrap_or_default();
    crate::ops::set_status(
        state,
        "mail_queue",
        level,
        Some(crate::ops::Code::MailSendFail.as_str()),
        &format!("čeká {count} neodeslaných reportů (nejstarší {age_hours} h){err_suffix}"),
    );
}

fn ymd(d: Date) -> String {
    d.format(&time::macros::format_description!("[year]-[month]-[day]"))
        .unwrap_or_else(|_| format!("{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day()))
}

/// The most recently COMPLETED reporting period as of `today`, per the
/// configured cadence. Returns (sent_reports key, months in period, label).
///   monthly   -> previous calendar month,          key monthly_YYYY-MM
///   quarterly -> previous calendar quarter (Q1..Q4), key quarterly_YYYY-Qn
pub fn last_completed_period(today: Date, quarterly: bool) -> (String, Vec<(i32, u8)>, String) {
    let (y, m) = (today.year(), today.month() as u8);
    if !quarterly {
        let (py, pm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
        return (
            format!("monthly_{py:04}-{pm:02}"),
            vec![(py, pm)],
            format!("{py:04}-{pm:02}"),
        );
    }
    // Last completed quarter: current quarter is (m-1)/3 + 1; the one before it.
    let (qy, q) = match m {
        1..=3 => (y - 1, 4),
        4..=6 => (y, 1),
        7..=9 => (y, 2),
        _ => (y, 3),
    };
    let months = match q {
        1 => vec![(qy, 1), (qy, 2), (qy, 3)],
        2 => vec![(qy, 4), (qy, 5), (qy, 6)],
        3 => vec![(qy, 7), (qy, 8), (qy, 9)],
        _ => vec![(qy, 10), (qy, 11), (qy, 12)],
    };
    (
        format!("quarterly_{qy:04}-Q{q}"),
        months,
        format!("{qy:04}-Q{q}"),
    )
}

/// True if the period contains at least one sale (storno included — a storno
/// is still accounting-relevant activity).
pub fn period_has_sales(conn: &Connection, months: &[(i32, u8)]) -> DbResult<bool> {
    for &(y, m) in months {
        let prefix = format!("{y:04}-{m:02}");
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sales WHERE substr(ts,1,10) BETWEEN ?1 || '-01' AND ?1 || '-31'",
            params![prefix],
            |r| r.get(0),
        )?;
        if n > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_stored_attachments(json: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let stored: Vec<StoredAttachment> = serde_json::from_str(json)
        .map_err(|e| format!("poškozená data příloh ve frontě e-mailů: {e}"))?;
    Ok(stored
        .into_iter()
        .map(|a| (a.name, a.content_utf8.into_bytes()))
        .collect())
}

/// Catch-up: discover all unsent past sales days and closed periods, persist
/// them in `pending_reports`, and drain due deliveries with exponential backoff.
pub async fn catch_up(state: &Arc<crate::AppState>) {
    let Ok(cfg) = state.read_cfg().map(|c| c.clone()) else {
        return;
    };
    if !cfg.mail.enabled || cfg.is_playground() {
        return;
    }
    let today = crate::db::prague_now().date();
    let quarterly = cfg.mail.is_quarterly();
    let is_vat_payer = !cfg.shop.dic.trim().is_empty();

    // 1. Scan past sales days + closed periods and persist any missing reports
    //    so powered-off days or multi-day SMTP outages never drop reports.
    // The CSVs are built on a snapshot in a blocking task; the lock is taken to store them.
    let planned = {
        let st = state.clone();
        tokio::task::spawn_blocking(move || {
            crate::ops::with_live_snapshot(&st, |c| {
                plan_missing_reports_for(c, today, quarterly, is_vat_payer).map_err(|e| e.to_string())
            })
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    };
    let enqueue_res = planned.and_then(|planned| {
        let db = state.lock_db()?;
        store_pending_reports(&db, &planned).map_err(|e| e.to_string())
    });
    if let Err(e) = enqueue_res {
        tracing::error!("enqueue_missing_reports failed: {e}");
        crate::ops::record(
            state,
            "error",
            crate::ops::Code::MailSendFail.as_str(),
            "mail",
            &format!("sestavení fronty účetních reportů selhalo: {e}"),
        );
    }

    // 2. Drain due pending_reports rows (up to 10 per tick).
    let now_s = utc_iso_now();
    let due_rows: Vec<PendingReportRow> = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        db.prepare(
            r#"SELECT report_key, subject, body, attachments_json, seller_json
               FROM pending_reports
               WHERE next_retry_at <= ?1
               ORDER BY created_at ASC
               LIMIT 10"#,
        )
        .and_then(|mut s| {
            let rows = s.query_map(params![now_s], |r| {
                Ok(PendingReportRow {
                    report_key: r.get(0)?,
                    subject: r.get(1)?,
                    body: r.get(2)?,
                    attachments_json: r.get(3)?,
                    seller_json: r.get(4)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()
        })
        .unwrap_or_default()
    };

    for row in due_rows {
        let attachments = match parse_stored_attachments(&row.attachments_json) {
            Ok(a) => a,
            Err(e) => {
                tracing::error!("accountant report {} has corrupt attachments: {e}", row.report_key);
                if let Ok(db) = state.lock_db() {
                    let _ = record_pending_report_failure(
                        &db,
                        &row.report_key,
                        &e,
                        OffsetDateTime::now_utc(),
                    );
                }
                crate::ops::record(
                    state,
                    "error",
                    crate::ops::Code::MailSendFail.as_str(),
                    "mail",
                    &format!("odeslání reportu {} zablokováno ({e})", row.report_key),
                );
                continue;
            }
        };
        let shop = seller_or(row.seller_json.as_deref(), &cfg.shop);
        match send_report(&cfg, &shop, &row.subject, &row.body, attachments).await {
            Ok(()) => {
                let sent_at = OffsetDateTime::now_utc()
                    .format(&Rfc3339)
                    .unwrap_or_default();
                let recip = cfg.mail_recipient().unwrap_or("").to_string();
                if let Ok(mut db) = state.lock_db() {
                    if let Err(e) = mark_pending_report_sent(&mut db, &row.report_key, &recip, &sent_at) {
                        tracing::error!("mark_pending_report_sent({}) failed: {e}", row.report_key);
                    } else {
                        drop(db);
                        tracing::info!("accountant report {} sent", row.report_key);
                        crate::ops::set_status(
                            state,
                            "last_mail",
                            "ok",
                            None,
                            &format!("odeslán report {}", row.report_key),
                        );
                    }
                }
            }
            Err(e) => {
                tracing::warn!("accountant report {} failed: {e}", row.report_key);
                if let Ok(db) = state.lock_db() {
                    let _ = record_pending_report_failure(
                        &db,
                        &row.report_key,
                        &e,
                        OffsetDateTime::now_utc(),
                    );
                }
                crate::ops::record(
                    state,
                    "error",
                    crate::ops::Code::MailSendFail.as_str(),
                    "mail",
                    &format!("odeslání reportu {} selhalo (zůstává ve frontě): {e}", row.report_key),
                );
                crate::ops::set_status(
                    state,
                    "last_mail",
                    "warn",
                    Some(crate::ops::Code::MailSendFail.as_str()),
                    &format!("report {} selhal (opakuji): {e}", row.report_key),
                );
            }
        }
    }

    refresh_mail_queue_ops_status(state);
}

/// Cert expiry alarm: always updates ops_status (independent of accountant mail),
/// and e-mails the shop owner (`owner_alert_recipient`) at 14 / 3 days before notAfter,
/// which only happens when the automatic renewal has not succeeded.
pub async fn cert_expiry_check(state: &Arc<crate::AppState>) {
    let Ok(cfg) = state.read_cfg().map(|c| c.clone()) else {
        return;
    };
    let (not_after, eic) = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        let r = db.query_row(
            "SELECT cert_not_after, eic FROM eet_config WHERE id=1",
            [],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?)),
        );
        match r {
            Ok((Some(na), eic)) => (na, eic),
            _ => return,
        }
    };
    use time::format_description::well_known::Rfc3339;
    let Ok(na) = OffsetDateTime::parse(&not_after, &Rfc3339) else {
        return;
    };
    let now = OffsetDateTime::now_utc();
    let days_left = (na - now).whole_days();
    if days_left > crate::eet::renewal::WARN_DAYS {
        crate::ops::set_status(
            state,
            "eet_cert_expiry",
            "ok",
            None,
            &format!("certifikát {eic} platný ještě {days_left} dní"),
        );
        return;
    }
    // Threshold buckets (not exact-day matching): the alert fires on the first
    // check at/inside each bucket, so a powered-off PC never skips a warning.
    let bucket = if days_left <= 3 {
        3
    } else {
        14
    };
    let level = if days_left <= 3 { "error" } else { "warn" };
    crate::ops::set_status(
        state,
        "eet_cert_expiry",
        level,
        Some(crate::ops::Code::EetCertExpiry.as_str()),
        &format!("certifikát {eic} expiruje za {days_left} dní"),
    );

    let alert_key = format!("cert_alert_{eic}_{not_after}_{bucket}d");
    let already = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        db.query_row(
            "SELECT COUNT(*) FROM sent_reports WHERE report_key=?1",
            params![alert_key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0) > 0
    };
    if already {
        return;
    }
    let subject = format!("POZOR: EET certifikát {eic} expiruje za {days_left} dní");
    let body = format!(
        "EET certifikát pro EIČ {eic} vyprší dne {not_after} (zbývá {days_left} dní) a pokladna ho zatím nedokázala sama obnovit.\n\nNahrajte nový .p12 certifikát v administraci pokladny (/admin) ještě před vypršením platnosti."
    );
    crate::ops::record(
        state,
        level,
        crate::ops::Code::EetCertExpiry.as_str(),
        "eet",
        &format!("EET certifikát {eic} expiruje za {days_left} dní"),
    );

    // Alert owner independently of accountant_email (uses SMTP or cloud relay).
    if !cfg.can_send_mail() {
        return;
    }
    match send_owner_alert(&cfg, &subject, &body).await {
        Ok(recip) => {
            if let Ok(db) = state.lock_db() {
                let nows = now.format(&Rfc3339).unwrap_or_default();
                let _ = db.execute(
                    "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,?3)",
                    params![alert_key, nows, recip],
                );
            }
        }
        Err(e) => {
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::MailSendFail.as_str(),
                "mail",
                &format!("cert expiry owner alert ({days_left} dní) failed: {e}"),
            );
        }
    }
}

/// Scheduler: first catch-up 60 s after startup, then every 10 min (30 min on
/// lowspec) so failed deliveries retry promptly after SMTP recovery; cert check daily.
pub async fn run_mail_scheduler(state: Arc<crate::AppState>) {
    tokio::time::sleep(Duration::from_secs(60)).await;
    let tick_secs = if crate::ops::lowspec() { 1800 } else { 600 };
    let mut last_cert_check = String::new();
    loop {
        catch_up(&state).await;
        let today = crate::db::prague_now().date();
        let t = ymd(today);
        if last_cert_check != t {
            last_cert_check = t.clone();
            cert_expiry_check(&state).await;
        }
        tokio::time::sleep(Duration::from_secs(tick_secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VatRates;
    use crate::db::{commit_sale, migrate, period_vat_registered, seed_buttons, SaleInput, SaleItemInput};
    use time::macros::date;

    #[test]
    fn monthly_period_is_previous_month() {
        let (key, months, label) = last_completed_period(date!(2026 - 8 - 15), false);
        assert_eq!(key, "monthly_2026-07");
        assert_eq!(months, vec![(2026, 7)]);
        assert_eq!(label, "2026-07");
        // January -> December of previous year
        let (key, months, _) = last_completed_period(date!(2026 - 1 - 1), false);
        assert_eq!(key, "monthly_2025-12");
        assert_eq!(months, vec![(2025, 12)]);
    }

    #[test]
    fn quarterly_period_is_previous_quarter() {
        let cases = [
            (date!(2026 - 1 - 10), "quarterly_2025-Q4", vec![(2025, 10), (2025, 11), (2025, 12)]),
            (date!(2026 - 4 - 1), "quarterly_2026-Q1", vec![(2026, 1), (2026, 2), (2026, 3)]),
            (date!(2026 - 8 - 15), "quarterly_2026-Q2", vec![(2026, 4), (2026, 5), (2026, 6)]),
            (date!(2026 - 12 - 31), "quarterly_2026-Q3", vec![(2026, 7), (2026, 8), (2026, 9)]),
        ];
        for (today, want_key, want_months) in cases {
            let (key, months, _) = last_completed_period(today, true);
            assert_eq!(key, want_key, "today={today}");
            assert_eq!(months, want_months, "today={today}");
        }
    }

    #[test]
    fn period_has_sales_detects_empty_and_nonempty() {
        let mut conn = test_db();
        assert!(!period_has_sales(&conn, &[(2026, 7)]).unwrap());
        add_sale(&mut conn, 125_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+00:00' WHERE receipt_no=1", []).unwrap();
        assert!(period_has_sales(&conn, &[(2026, 7)]).unwrap());
        // different month still empty
        assert!(!period_has_sales(&conn, &[(2026, 8)]).unwrap());
        // quarter spanning the sale month counts
        assert!(period_has_sales(&conn, &[(2026, 4), (2026, 5), (2026, 6), (2026, 7)]).unwrap());
    }


    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        migrate(&conn).unwrap();
        let rates = VatRates::default();
        seed_buttons(&conn, &rates, "Položka", 5000).unwrap();
        conn
    }

    fn add_sale(
        conn: &mut Connection,
        price_hale: i64,
        pay: &str,
        storno: bool,
        buyer_dic: Option<&str>,
        storno_of: Option<i64>,
    ) {
        let rates = VatRates::default();
        commit_sale(
            conn,
            &SaleInput {
                items: vec![SaleItemInput {
                    position: 1,
                    label: "Položka 01".into(),
                    vat_rate: rates.basic,
                    qty: 1,
                    line_hale: if storno { -price_hale } else { price_hale },
                    recycling_fee_hale: 0,
                    orig_item_id: storno_of.and_then(|no| {
                        crate::db::refundable_items(conn, no)
                            .ok()
                            .and_then(|v| v.first().map(|i| i.item_id))
                    }),
                    ..Default::default()
                }],
                payment_method: pay.into(),
                buyer_ico: None,
                buyer_dic: buyer_dic.map(|d| d.to_string()),
                is_storno: storno,
                storno_of,
                buyer_name: buyer_dic.map(|_| "Firma".to_string()),
                buyer_address: buyer_dic.map(|_| "Praha".to_string()),
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                checkout_id: None,
                ..Default::default()
            },
            &rates,
        )
        .unwrap();
    }

    #[test]
    fn daily_csv_has_bom_semicolons_and_decimal_comma() {
        let mut conn = test_db();
        add_sale(&mut conn, 125_000, "cash", false, None, None);
        add_sale(&mut conn, 50_000, "card", false, None, None);
        conn.execute(
            "UPDATE sales SET ts='2026-07-15T10:00:00+00:00' WHERE receipt_no IN (1,2)",
            [],
        )
        .unwrap();
        let csv = build_prehled_dph_csv(&conn, 2026, 7).unwrap();
        assert!(csv.starts_with(BOM));
        assert!(csv.contains("Datum;Doklady_od_do;Pocet_uctenek"));
        assert!(csv.contains("1250,00")); // decimal comma
        assert!(csv.contains("500,00"));
        assert!(csv.contains("CELKEM_MESIC"));
        assert!(!csv.contains("1250.00"));
    }

    #[test]
    fn a4_csv_lists_only_b2b_and_storno() {
        let mut conn = test_db();
        // (a) small consumer sale — excluded from the A.4/A.5 document list.
        add_sale(&mut conn, 125_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+00:00' WHERE receipt_no=1", []).unwrap();
        // (b) >10 000 Kč WITH buyer DIČ — included, KH_sekce = A.4.
        add_sale(&mut conn, 1_500_000, "card", false, Some("CZ12345678"), None);
        conn.execute("UPDATE sales SET ts='2026-07-15T11:00:00+00:00' WHERE receipt_no=2", []).unwrap();
        // (c) >10 000 Kč WITHOUT buyer DIČ — included, KH_sekce = A.5.
        add_sale(&mut conn, 1_500_000, "card", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-15T11:30:00+00:00' WHERE receipt_no=3", []).unwrap();
        // (d) storno of #1 — included with Typ_dokladu = STORNO, Puvodni_doklad = 1.
        add_sale(&mut conn, 125_000, "cash", true, None, Some(1));
        conn.execute("UPDATE sales SET ts='2026-07-15T12:00:00+00:00' WHERE receipt_no=4", []).unwrap();

        let csv = build_doklady_a4_csv(&conn, 2026, 7).unwrap();
        assert!(csv.starts_with(BOM));
        assert!(csv.contains("Typ_dokladu"));
        assert!(csv.contains("Puvodni_doklad"));
        assert!(csv.contains("Osvobozeno_0"));
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines.len(), 4, "header + 3 rows (b, c, d); csv: {csv}");
        // every row has exactly 14 columns (13 semicolons)
        for line in &lines {
            assert_eq!(line.split(';').count(), 14, "line: {line}");
        }
        // (b) A.4 row with DIČ
        let row_b = lines.iter().find(|l| l.starts_with("2;")).expect("row for receipt 2");
        assert!(row_b.contains("CZ12345678"), "row_b: {row_b}");
        assert!(row_b.contains(";A.4;PRODEJ;"), "row_b: {row_b}");
        // (c) A.5 row without DIČ
        let row_c = lines.iter().find(|l| l.starts_with("3;")).expect("row for receipt 3");
        assert!(row_c.contains(";A.5;PRODEJ;"), "row_c: {row_c}");
        // (d) storno row links the original document
        let row_d = lines.iter().find(|l| l.starts_with("4;")).expect("row for receipt 4");
        assert!(row_d.contains(";STORNO;1"), "row_d: {row_d}");
        assert!(row_d.contains("-1250,00"), "row_d: {row_d}");
        // (a) consumer sale #1 is NOT listed
        assert!(!lines.iter().any(|l| l.starts_with("1;")), "csv: {csv}");
    }

    #[test]
    fn prehled_dph_csv_storno_deducts_and_rows_have_16_columns() {
        let mut conn = test_db();
        // Sale 1210,00 Kč (21 % VAT) and its full storno on the same day.
        add_sale(&mut conn, 121_000, "cash", false, None, None);
        add_sale(&mut conn, 121_000, "cash", true, None, Some(1));
        conn.execute(
            "UPDATE sales SET ts='2026-07-15T10:00:00+02:00' WHERE receipt_no IN (1,2)",
            [],
        )
        .unwrap();

        let csv = build_prehled_dph_csv(&conn, 2026, 7).unwrap();
        // Every non-empty line has exactly 16 columns (15 semicolons).
        for line in csv.lines().filter(|l| !l.is_empty()) {
            assert_eq!(line.split(';').count(), 16, "line: {line}");
        }
        let total_line = csv
            .lines()
            .find(|l| l.starts_with("CELKEM_MESIC"))
            .expect("CELKEM_MESIC row present");
        let cols: Vec<&str> = total_line.split(';').collect();
        assert_eq!(cols.len(), 16, "CELKEM_MESIC: {total_line}");
        assert_eq!(cols[2], "2", "two documents in the month");
        assert_eq!(cols[5], "0,00", "Zaklad_21 cancels out: {total_line}");
        assert_eq!(cols[6], "0,00", "DPH_21 cancels out: {total_line}");
        assert_eq!(cols[10], "-1210,00", "Storna_celkem: {total_line}");
        assert_eq!(cols[11], "0,00", "Trzba_celkem_s_DPH cancels out: {total_line}");
    }

    /// Acceptance scenario T1-T8 from the accountant (22 Dec 2026, corrected A.4 rule): exact figures
    /// that must come out of the receipts, the export and the daily report.
    #[test]
    fn accountants_acceptance_scenario_t1_to_t8() {
        use crate::db::{self, SaleInput, SaleItemInput};
        let mut conn = test_db();
        let rates = VatRates::default();
        let mut sell = |items: &[(i64, u8)], pay: &str, firm: bool, storno_of: Option<i64>| {
            let input = SaleInput {
                items: items
                    .iter()
                    .map(|&(line_hale, vat_rate)| SaleItemInput {
                        position: 1,
                        label: "Zboží".into(),
                        vat_rate,
                        qty: 1,
                        line_hale,
                        recycling_fee_hale: 0,
                        orig_item_id: storno_of.map(|no| db::refundable_items(&conn, no).unwrap()[0].item_id),
                        ..Default::default()
                    })
                    .collect(),
                payment_method: pay.into(),
                buyer_ico: firm.then(|| "87654321".into()),
                buyer_dic: firm.then(|| "CZ87654321".into()),
                buyer_name: firm.then(|| "ALFA STAVBY s.r.o.".into()),
                buyer_address: firm.then(|| "Dlouhá 730/35, 110 00 Praha 1".into()),
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                is_storno: storno_of.is_some(),
                storno_of,
                checkout_id: None,
                ..Default::default()
            };
            db::commit_sale(&mut conn, &input, &rates).unwrap()
        };
        sell(&[(1_540, 12), (2_000, 21)], "cash", false, None); // T1
        sell(&[(8_960, 21)], "cash", false, None); // T2
        sell(&[(14_930, 21)], "card", false, None); // T3
        sell(&[(1_249_040, 21)], "cash", false, None); // T4
        sell(&[(1_512_500, 21)], "card", true, None); // T5
        sell(&[(-1_249_040, 21)], "cash", false, Some(4)); // T6: full storno of T4
        sell(&[(-121_000, 21)], "card", true, Some(5)); // T7: partial refund of T5
        sell(&[(-1_210_000, 21)], "card", true, Some(5)); // T8: large refund of T5
        conn.execute("UPDATE sales SET ts='2026-12-22T10:05:12+01:00'", []).unwrap();
        // T8 goes to the next month, so the T1-T7 control totals stay untouched.
        conn.execute("UPDATE sales SET ts='2027-01-04T09:00:00+01:00' WHERE receipt_no = 8", []).unwrap();

        // Columns Typ_dokladu, Oddil_KH ... exactly as in the accountant's sample file.
        let expected = [
            ("", "Zjednoduseny danovy doklad", "A5", "16.53,3.47,13.75,1.65,0.00,35.40,-0.40,35.00"),
            ("", "Zjednoduseny danovy doklad", "A5", "74.05,15.55,0.00,0.00,0.00,89.60,0.40,90.00"),
            ("", "Zjednoduseny danovy doklad", "A5", "123.39,25.91,0.00,0.00,0.00,149.30,0.00,149.30"),
            ("", "Doklad o prodeji", "A5", "10322.64,2167.76,0.00,0.00,0.00,12490.40,-0.40,12490.00"),
            ("", "Danovy doklad", "A4", "12500.00,2625.00,0.00,0.00,0.00,15125.00,0.00,15125.00"),
            ("4", "STORNO dokladu o prodeji", "A5", "-10322.64,-2167.76,0.00,0.00,0.00,-12490.40,0.40,-12490.00"),
            ("5", "Opravny danovy doklad", "A5", "-1000.00,-210.00,0.00,0.00,0.00,-1210.00,0.00,-1210.00"),
        ];
        let csv = build_ucetni_doklady_csv(&conn, 2026, 12, true).unwrap();
        assert!(csv.starts_with(BOM));
        let lines: Vec<&str> = csv.trim_end().split("\r\n").collect();
        assert_eq!(lines.len(), 8);
        for (i, (orig, kind, kh, amounts)) in expected.iter().enumerate() {
            let line = lines[i + 1];
            let start = format!("\"{}\",\"{orig}\",\"{kind}\",\"{kh}\",\"2026-12-22 10:05:12\",\"2026-12-22\",", i + 1);
            assert!(line.starts_with(&start), "T{}: {line}", i + 1);
            assert!(line.contains(&format!(",{amounts},\"{}\",", i + 1)), "T{}: {line}", i + 1);
        }
        assert!(lines[5].contains("\"87654321\",\"CZ87654321\",\"ALFA STAVBY s.r.o.\",\"Dlouhá 730/35, 110 00 Praha 1\","), "{}", lines[5]);

        // The file for the accountant: A.5 per day and payment method, A.4 singly.
        let csv = build_ucetni_doklady_csv(&conn, 2026, 12, false).unwrap();
        let lines: Vec<&str> = csv.trim_end().split("\r\n").skip(1).collect();
        let cells = "\"2026-12-22\",\"2026-12-22\"";
        assert_eq!(lines.len(), 3, "{csv}");
        assert_eq!(lines[0], format!("\"A5-2026-12-22-HOTOVOST\",\"\",\"Denni souhrn A5 (pocet dokladu: 4)\",\"A5\",{cells},\"HOTOVOST\",\"\",\"\",\"\",\"\",90.58,19.02,13.75,1.65,0.00,125.00,0.00,125.00,\"\",\"\""));
        assert_eq!(lines[1], format!("\"A5-2026-12-22-KARTA\",\"\",\"Denni souhrn A5 (pocet dokladu: 2)\",\"A5\",{cells},\"KARTA\",\"\",\"\",\"\",\"\",-876.61,-184.09,0.00,0.00,0.00,-1060.70,0.00,-1060.70,\"\",\"\""));
        assert!(lines[2].starts_with("\"5\",\"\",\"Danovy doklad\",\"A4\",") && lines[2].contains(",12500.00,2625.00,"), "{}", lines[2]);
        // T8: |-12 100| is over the limit, so this correction is listed in A.4.
        let january = build_ucetni_doklady_csv(&conn, 2027, 1, false).unwrap();
        let t8 = january.trim_end().split("\r\n").nth(1).unwrap();
        assert!(t8.starts_with("\"8\",\"5\",\"Opravny danovy doklad\",\"A4\","), "{t8}");
        assert!(t8.contains(",-10000.00,-2100.00,0.00,0.00,0.00,-12100.00,0.00,-12100.00,"), "{t8}");

        // Control totals: VAT, rounding, EET, cash drawer, cards.
        let month = build_prehled_dph_csv(&conn, 2026, 12).unwrap();
        let total = month.lines().find(|l| l.starts_with("CELKEM_MESIC")).unwrap();
        assert_eq!(total, "CELKEM_MESIC;;7;125,00;14064,30;11713,97;2459,93;13,75;1,65;0,00;-13700,40;14189,30;1;0,00;14189,30;0,00");
        let day = db::daily_report(&conn, "2026-12-22").unwrap();
        assert_eq!(day.cash_net_hale + day.cash_rounding_hale, 12_500);
        assert_eq!(day.card_net_hale, 1_406_430);
        // Corrected A.4 / A.5 control totals (base 21, VAT 21, base 12, VAT 12, total).
        let section = |kh: &str| -> [i64; 5] {
            conn.query_row(
                "SELECT SUM(zaklad21_hale), SUM(dph21_hale), SUM(zaklad12_hale), SUM(dph12_hale), SUM(total_hale) \
                 FROM sales WHERE kh_section=?1 AND receipt_no <= 7",
                [kh],
                |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?]),
            )
            .unwrap()
        };
        assert_eq!(section("A.4"), [1_250_000, 262_500, 0, 0, 1_512_500]);
        assert_eq!(section("A.5"), [-78_603, -16_507, 1_375, 165, -93_570]);
    }

    #[test]
    fn qr_payments_are_separate_and_the_columns_never_change() {
        let mut conn = test_db();
        add_sale(&mut conn, 10_050, "card", false, None, None);
        let ym = crate::db::prague_today_ymd();
        let (y, m) = (ym[..4].parse().unwrap(), ym[5..7].parse().unwrap());
        let without_qr = build_prehled_dph_csv(&conn, y, m).unwrap();
        assert!(without_qr.lines().next().unwrap().ends_with(";QR_celkem"));
        assert!(without_qr.trim().lines().skip(1).all(|l| l.ends_with(";0,00") && l.split(';').count() == 16), "{without_qr}");

        add_sale(&mut conn, 3_540, "qr", false, None, None); // exact, not rounded
        let csv = build_prehled_dph_csv(&conn, y, m).unwrap();
        let rows: Vec<Vec<&str>> = csv.trim().lines().map(|l| l.split(';').collect()).collect();
        assert_eq!(rows[0][15], "QR_celkem");
        assert!(rows.iter().all(|r| r.len() == 16));
        let sum = rows.last().unwrap();
        assert_eq!((sum[4], sum[11], sum[14], sum[15]), ("100,50", "135,90", "135,90", "35,40"));
        let report = crate::db::daily_report(&conn, &ym).unwrap();
        assert_eq!((report.cash_net_hale, report.card_net_hale, report.qr_net_hale), (0, 10_050, 3_540));
        assert!(build_ucetni_doklady_csv(&conn, y, m, false).unwrap().contains("-QR\""));
        assert!(build_ucetni_doklady_csv(&conn, y, m, true).unwrap().contains("\"QR\""));
        assert_eq!(crate::db::get_sale(&conn, 2).unwrap().unwrap().payment_method, "qr");
    }

    fn month_total_cols(conn: &Connection) -> Vec<String> {
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+02:00'", []).unwrap();
        let csv = build_prehled_dph_csv(conn, 2026, 7).unwrap();
        let total = csv.lines().find(|l| l.starts_with("CELKEM_MESIC")).unwrap();
        total.split(';').map(str::to_string).collect()
    }

    #[test]
    fn monthly_csv_of_a_split_refund_nets_to_zero_cash_and_rounding() {
        let mut conn = test_db();
        add_sale(&mut conn, 10_049, "cash", false, None, None);
        add_sale(&mut conn, 5_050, "cash", true, None, Some(1));
        add_sale(&mut conn, 4_999, "cash", true, None, Some(1));
        let cols = month_total_cols(&conn);
        assert_eq!(cols[3], "0,00", "Hotovost_celkem: {cols:?}");
        assert_eq!(cols[11], "0,00", "Trzba_celkem_s_DPH: {cols:?}");
        assert_eq!(cols[13], "0,00", "Zaokrouhleni_hotovosti: {cols:?}");
        assert_eq!(cols[14], "0,00", "Skutecne_prijato_EET: {cols:?}");
    }

    #[test]
    fn monthly_csv_of_a_partly_refunded_cash_sale_shows_the_real_cash() {
        let mut conn = test_db();
        add_sale(&mut conn, 10_049, "cash", false, None, None);
        add_sale(&mut conn, 5_050, "cash", true, None, Some(1));
        let cols = month_total_cols(&conn);
        assert_eq!(cols[13], "-0,99", "Zaokrouhleni_hotovosti: {cols:?}");
        assert_eq!(cols[14], "49,00", "Skutecne_prijato_EET: {cols:?}");
    }

    #[test]
    fn monthly_overview_reconciles_vat_total_rounding_and_eet_total() {
        let mut conn = test_db();
        add_sale(&mut conn, 3_540, "cash", false, None, None); // 35,40 -> 35
        add_sale(&mut conn, 8_160, "cash", false, None, None); // 81,60 -> 82
        add_sale(&mut conn, 3_540, "card", false, None, None); // exact
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+02:00'", []).unwrap();
        let csv = build_prehled_dph_csv(&conn, 2026, 7).unwrap();
        let header: Vec<&str> = csv.lines().next().unwrap().split(';').collect();
        assert_eq!(&header[13..], ["Zaokrouhleni_hotovosti", "Skutecne_prijato_EET", "QR_celkem"]);
        for start in ["2026-07-15;", "CELKEM_MESIC"] {
            let line = csv.lines().find(|l| l.starts_with(start)).unwrap();
            let cols: Vec<&str> = line.split(';').collect();
            assert_eq!((cols[11], cols[13], cols[14]), ("152,40", "0,00", "152,40"), "{line}");
        }
        add_sale(&mut conn, 3_540, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+02:00'", []).unwrap();
        let csv = build_prehled_dph_csv(&conn, 2026, 7).unwrap();
        let total = csv.lines().find(|l| l.starts_with("CELKEM_MESIC")).unwrap();
        assert!(total.ends_with(";-0,40;187,40;0,00"), "{total}");
    }

    #[test]
    fn prehled_dph_csv_storno_only_day_gets_own_row() {
        let mut conn = test_db();
        // Sale on 2026-07-15, storno of that sale on 2026-07-16.
        add_sale(&mut conn, 121_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+02:00' WHERE receipt_no=1", []).unwrap();
        add_sale(&mut conn, 121_000, "cash", true, None, Some(1));
        conn.execute("UPDATE sales SET ts='2026-07-16T09:00:00+02:00' WHERE receipt_no=2", []).unwrap();

        let csv = build_prehled_dph_csv(&conn, 2026, 7).unwrap();
        // The storno-only day appears as its own row.
        let storno_day = csv
            .lines()
            .find(|l| l.starts_with("2026-07-16;"))
            .expect("storno-only day row present");
        let cols: Vec<&str> = storno_day.split(';').collect();
        assert_eq!(cols.len(), 16, "storno day row: {storno_day}");
        assert_eq!(cols[10], "-1210,00", "Storna_celkem on 2026-07-16: {storno_day}");
        assert_eq!(cols[11], "-1210,00", "Trzba_celkem_s_DPH on 2026-07-16: {storno_day}");
        // ... and deducts from the month total (1210,00 - 1210,00 = 0,00).
        let total_line = csv
            .lines()
            .find(|l| l.starts_with("CELKEM_MESIC"))
            .expect("CELKEM_MESIC row present");
        let tcols: Vec<&str> = total_line.split(';').collect();
        assert_eq!(tcols[10], "-1210,00", "month Storna_celkem: {total_line}");
        assert_eq!(tcols[11], "0,00", "month Trzba_celkem_s_DPH: {total_line}");
    }

    #[test]
    fn pending_reports_enqueues_multi_day_outage_retries_with_backoff_and_completes_atomically() {
        let mut conn = test_db();
        // Sales across 3 older days spanning two months (e.g. PC was powered off / SMTP down).
        add_sale(&mut conn, 121_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-06-29T10:00:00+02:00' WHERE receipt_no=1", []).unwrap();
        add_sale(&mut conn, 242_000, "card", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-06-30T11:00:00+02:00' WHERE receipt_no=2", []).unwrap();
        add_sale(&mut conn, 50_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-02T14:00:00+02:00' WHERE receipt_no=3", []).unwrap();
        // Today's sale (2026-07-05) must NOT be enqueued yet.
        add_sale(&mut conn, 10_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-05T09:00:00+02:00' WHERE receipt_no=4", []).unwrap();

        let today = date!(2026 - 7 - 5);
        let enqueued = enqueue_missing_reports(&conn, today, false).unwrap();
        // Accountant mail is periodic-only: expect only the 1 closed monthly report (2026-06), no daily emails.
        assert_eq!(enqueued, 1);
        // Re-running enqueue is idempotent (already queued -> 0 new rows).
        assert_eq!(enqueue_missing_reports(&conn, today, false).unwrap(), 0);

        // Simulate an SMTP failure on monthly_2026-06 -> attempts=1, next_retry_at pushed +5 min.
        let t0 = OffsetDateTime::parse("2026-07-05T08:00:00Z", &Rfc3339).unwrap();
        record_pending_report_failure(&conn, "monthly_2026-06", "SMTP timeout", t0).unwrap();
        let (attempts, err, next_retry): (i64, String, String) = conn
            .query_row(
                "SELECT attempts, last_error, next_retry_at FROM pending_reports WHERE report_key='monthly_2026-06'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(attempts, 1);
        assert_eq!(err, "SMTP timeout");
        assert_eq!(next_retry, "2026-07-05T08:05:00Z");

        // Second failure pushes backoff to +15 min.
        record_pending_report_failure(&conn, "monthly_2026-06", "SMTP timeout 2", t0).unwrap();
        let next_retry2: String = conn
            .query_row(
                "SELECT next_retry_at FROM pending_reports WHERE report_key='monthly_2026-06'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(next_retry2, "2026-07-05T08:15:00Z");

        // Successful send atomically moves row from pending_reports -> sent_reports.
        mark_pending_report_sent(
            &mut conn,
            "monthly_2026-06",
            "ucetni@example.cz",
            "2026-07-05T08:20:00Z",
        )
        .unwrap();
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM pending_reports", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
        let sent: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sent_reports WHERE report_key='monthly_2026-06'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sent, 1);
        // Re-running enqueue does not resurrect the sent report.
        assert_eq!(enqueue_missing_reports(&conn, today, false).unwrap(), 0);
    }

    /// Commits one receipt at `vat_rate` under `rates` and sets its day. A storno
    /// names the receipt it reverses and carries the same amount, negative.
    fn sell_at(
        conn: &mut Connection,
        rates: &VatRates,
        vat_rate: u8,
        hale: i64,
        pay: &str,
        storno_of: Option<i64>,
        ts: &str,
    ) {
        let storno = storno_of.is_some();
        commit_sale(
            conn,
            &SaleInput {
                items: vec![SaleItemInput {
                    position: 1,
                    label: "Položka".into(),
                    vat_rate,
                    qty: 1,
                    line_hale: if storno { -hale } else { hale },
                    recycling_fee_hale: 0,
                    orig_item_id: None,
                    ..Default::default()
                }],
                payment_method: pay.into(),
                buyer_ico: None,
                buyer_dic: None,
                is_storno: storno,
                storno_of,
                buyer_name: None,
                buyer_address: None,
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                checkout_id: None,
                ..Default::default()
            },
            rates,
        )
        .unwrap();
        conn.execute("UPDATE sales SET ts=?1 WHERE receipt_no=(SELECT MAX(receipt_no) FROM sales)", [ts]).unwrap();
    }

    /// July 2026 with the basic rate raised from 21 % to 22 % between the second
    /// and third receipt. The storno reverses a 21 % receipt and is written after
    /// the change. Receipts: 1 cash 12100 at 21 %, 2 card 6050 at 21 %, 3 cash
    /// 12200 at 22 %, 4 storno of 1.
    fn july_across_22_percent(conn: &mut Connection) {
        let old = VatRates { basic: 21, reduced: 12, exempt: 0 };
        let new = VatRates { basic: 22, reduced: 12, exempt: 0 };
        sell_at(conn, &old, 21, 1_210_000, "cash", None, "2026-07-10T10:00:00+02:00");
        sell_at(conn, &old, 21, 605_000, "card", None, "2026-07-12T10:00:00+02:00");
        sell_at(conn, &new, 22, 1_220_000, "cash", None, "2026-07-20T10:00:00+02:00");
        sell_at(conn, &new, 21, 1_210_000, "cash", Some(1), "2026-07-25T10:00:00+02:00");
    }

    /// The cell in column `col` of the row whose first cell is `key`.
    fn cell_of(csv: &str, sep: char, key: &str, col: &str) -> String {
        let mut lines = csv.trim_start_matches(BOM).lines();
        let head: Vec<&str> = lines.next().unwrap().split(sep).collect();
        let at = head.iter().position(|h| *h == col).unwrap_or_else(|| panic!("no column {col} in {head:?}"));
        lines
            .map(|l| l.split(sep).map(|c| c.trim_matches('"')).collect::<Vec<_>>())
            .find(|cells| cells[0] == key)
            .unwrap_or_else(|| panic!("no row {key} in:\n{csv}"))[at]
            .to_string()
    }

    /// "12100,00" or "12100.00" to haléře.
    fn hale_of(text: &str) -> i64 {
        text.replace([',', '.'], "").parse().unwrap()
    }

    #[test]
    fn prehled_across_a_rate_change_gives_each_rate_its_own_pair_and_reconciles() {
        let mut conn = test_db();
        july_across_22_percent(&mut conn);
        let csv = build_prehled_dph_csv(&conn, 2026, 7).unwrap();
        assert_eq!(
            csv.trim_start_matches(BOM).lines().next().unwrap(),
            "Datum;Doklady_od_do;Pocet_uctenek;Hotovost_celkem;Karta_celkem;Zaklad_21;DPH_21;Zaklad_12;DPH_12;Zaklad_22;DPH_22;Osvobozeno_0;Storna_celkem;Trzba_celkem_s_DPH;Nad_10000_Kc_pocet;Zaokrouhleni_hotovosti;Skutecne_prijato_EET;QR_celkem"
        );
        assert_eq!(cell_of(&csv, ';', "2026-07-10", "Zaklad_21"), "10000,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-10", "DPH_21"), "2100,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-12", "Zaklad_21"), "5000,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-12", "DPH_21"), "1050,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-20", "Zaklad_22"), "10000,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-20", "DPH_22"), "2200,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-20", "Zaklad_21"), "0,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-25", "Zaklad_21"), "-10000,00");
        assert_eq!(cell_of(&csv, ';', "2026-07-25", "Storna_celkem"), "-12100,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "Pocet_uctenek"), "4");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "Hotovost_celkem"), "12200,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "Karta_celkem"), "6050,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "Zaklad_21"), "5000,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "DPH_21"), "1050,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "Zaklad_22"), "10000,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "DPH_22"), "2200,00");
        assert_eq!(cell_of(&csv, ';', "CELKEM_MESIC", "Trzba_celkem_s_DPH"), "18250,00");
        let parts: i64 = ["Zaklad_21", "DPH_21", "Zaklad_12", "DPH_12", "Zaklad_22", "DPH_22", "Osvobozeno_0"]
            .iter()
            .map(|c| hale_of(&cell_of(&csv, ';', "CELKEM_MESIC", c)))
            .sum();
        assert_eq!(parts, hale_of(&cell_of(&csv, ';', "CELKEM_MESIC", "Trzba_celkem_s_DPH")));
    }

    #[test]
    fn a4_across_a_rate_change_keeps_the_storno_on_its_original_rate() {
        let mut conn = test_db();
        july_across_22_percent(&mut conn);
        let csv = build_doklady_a4_csv(&conn, 2026, 7).unwrap();
        assert_eq!(
            csv.trim_start_matches(BOM).lines().next().unwrap(),
            "Cislo_dokladu;Datum_cas;Odberatel_ICO;Odberatel_DIC;Zpusob_platby;Zaklad_21;DPH_21;Zaklad_12;DPH_12;Zaklad_22;DPH_22;Osvobozeno_0;Celkem_s_DPH;KH_sekce;Typ_dokladu;Puvodni_doklad"
        );
        assert_eq!(cell_of(&csv, ';', "1", "Zaklad_21"), "10000,00");
        assert_eq!(cell_of(&csv, ';', "1", "DPH_21"), "2100,00");
        assert_eq!(cell_of(&csv, ';', "3", "Zaklad_22"), "10000,00");
        assert_eq!(cell_of(&csv, ';', "3", "DPH_22"), "2200,00");
        assert_eq!(cell_of(&csv, ';', "4", "Typ_dokladu"), "STORNO");
        assert_eq!(cell_of(&csv, ';', "4", "Puvodni_doklad"), "1");
        assert_eq!(cell_of(&csv, ';', "4", "Zaklad_21"), "-10000,00");
        assert_eq!(cell_of(&csv, ';', "4", "DPH_21"), "-2100,00");
        assert_eq!(cell_of(&csv, ';', "4", "Zaklad_22"), "0,00");
        assert_eq!(cell_of(&csv, ';', "4", "Celkem_s_DPH"), "-12100,00");
        assert!(!csv.contains("\n2;"), "receipt 2 is below the listing limit");
    }

    #[test]
    fn ucetni_summary_across_a_rate_change_puts_each_rate_in_its_own_columns() {
        let mut conn = test_db();
        july_across_22_percent(&mut conn);
        let csv = build_ucetni_doklady_csv(&conn, 2026, 7, false).unwrap();
        assert_eq!(
            csv.trim_start_matches(BOM).lines().next().unwrap(),
            "Cislo_dokladu,Puvodni_doklad,Typ_dokladu,Oddil_KH,Datum_vystaveni,DUZP,Zpusob_platby,ICO_odberatele,DIC_odberatele,Nazev_odberatele,Sidlo_odberatele,Zaklad_DPH_21,DPH_21,Zaklad_DPH_12,DPH_12,Zaklad_DPH_22,DPH_22,Zaklad_0_osvob,Trzba_celkem_s_DPH,Zaokrouhleni_hotovosti,Skutecne_prijato_EET,EET_poradove_cislo,EET_kod_POK"
        );
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-10-HOTOVOST", "Zaklad_DPH_21"), "10000.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-10-HOTOVOST", "DPH_21"), "2100.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-12-KARTA", "DPH_21"), "1050.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-20-HOTOVOST", "Zaklad_DPH_21"), "0.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-20-HOTOVOST", "Zaklad_DPH_22"), "10000.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-20-HOTOVOST", "DPH_22"), "2200.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-25-HOTOVOST", "Zaklad_DPH_21"), "-10000.00");
        assert_eq!(cell_of(&csv, ',', "A5-2026-07-25-HOTOVOST", "Trzba_celkem_s_DPH"), "-12100.00");
        assert_eq!(csv.lines().count(), 5, "header + 4 daily rows:\n{csv}");
    }

    #[test]
    fn ucetni_detail_across_a_rate_change_lists_each_receipt_on_its_own_rate() {
        let mut conn = test_db();
        july_across_22_percent(&mut conn);
        let csv = build_ucetni_doklady_csv(&conn, 2026, 7, true).unwrap();
        assert_eq!(cell_of(&csv, ',', "1", "Zaklad_DPH_21"), "10000.00");
        assert_eq!(cell_of(&csv, ',', "2", "Zaklad_DPH_21"), "5000.00");
        assert_eq!(cell_of(&csv, ',', "3", "Zaklad_DPH_22"), "10000.00");
        assert_eq!(cell_of(&csv, ',', "3", "Zaklad_DPH_21"), "0.00");
        assert_eq!(cell_of(&csv, ',', "4", "Zaklad_DPH_21"), "-10000.00");
        assert_eq!(cell_of(&csv, ',', "4", "Puvodni_doklad"), "1");
        assert!(cell_of(&csv, ',', "4", "Typ_dokladu").starts_with("STORNO"));
        assert_eq!(cell_of(&csv, ',', "4", "Trzba_celkem_s_DPH"), "-12100.00");
        assert_eq!(csv.lines().count(), 5, "header + 4 receipts:\n{csv}");
    }

    #[test]
    fn the_v1_layout_refuses_a_month_with_another_rate_instead_of_mislabelling_it() {
        let mut conn = test_db();
        july_across_22_percent(&mut conn);
        assert!(build_prehled_dph_csv_in(&conn, 2026, 7, AccountingFormat::Legacy).is_err());
        assert!(build_doklady_a4_csv_in(&conn, 2026, 7, AccountingFormat::Legacy).is_err());
        assert!(build_ucetni_doklady_csv_in(&conn, 2026, 7, false, AccountingFormat::Legacy).is_err());
        assert!(build_ucetni_doklady_csv_in(&conn, 2026, 7, true, AccountingFormat::Legacy).is_err());
        assert!(build_prehled_dph_csv(&conn, 2026, 7).is_ok());
    }

    #[test]
    fn a_month_at_21_and_12_is_identical_in_the_v1_and_current_layouts() {
        let mut conn = test_db();
        let rates = VatRates { basic: 21, reduced: 12, exempt: 0 };
        sell_at(&mut conn, &rates, 21, 1_210_000, "cash", None, "2026-07-10T10:00:00+02:00");
        sell_at(&mut conn, &rates, 12, 605_000, "card", None, "2026-07-12T10:00:00+02:00");
        sell_at(&mut conn, &rates, 21, 1_210_000, "cash", Some(1), "2026-07-25T10:00:00+02:00");
        let export = |conn: &Connection, format: AccountingFormat| {
            (
                build_prehled_dph_csv_in(conn, 2026, 7, format).unwrap(),
                build_doklady_a4_csv_in(conn, 2026, 7, format).unwrap(),
                build_ucetni_doklady_csv_in(conn, 2026, 7, false, format).unwrap(),
                build_ucetni_doklady_csv_in(conn, 2026, 7, true, format).unwrap(),
            )
        };
        let current = export(&conn, AccountingFormat::Current);
        assert_eq!(current, export(&conn, AccountingFormat::Legacy));
        assert_eq!(
            current.0.trim_start_matches(BOM).lines().next().unwrap(),
            "Datum;Doklady_od_do;Pocet_uctenek;Hotovost_celkem;Karta_celkem;Zaklad_21;DPH_21;Zaklad_12;DPH_12;Osvobozeno_0;Storna_celkem;Trzba_celkem_s_DPH;Nad_10000_Kc_pocet;Zaokrouhleni_hotovosti;Skutecne_prijato_EET;QR_celkem"
        );
        // Sales written before the rate pairs were stored are read the same way.
        conn.execute("UPDATE sales SET vat_basic_rate = NULL, vat_reduced_rate = NULL", []).unwrap();
        assert_eq!(export(&conn, AccountingFormat::Current), current);
    }

    #[tokio::test]
    async fn send_report_relays_via_cloud_worker_when_smtp_is_empty() {
        use axum::{extract::State, http::HeaderMap, routing::post, Json, Router};
        use base64::Engine as _;
        use std::sync::Mutex;

        let captured: Arc<Mutex<Option<(String, String, serde_json::Value)>>> =
            Arc::new(Mutex::new(None));
        let cap_srv = captured.clone();
        let app = Router::new()
            .route(
                "/api/mail/send",
                post(
                    |State(slot): State<Arc<Mutex<Option<(String, String, serde_json::Value)>>>>,
                     headers: HeaderMap,
                     Json(body): Json<serde_json::Value>| async move {
                        let id = headers
                            .get("X-Device-Id")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let key = headers
                            .get("X-Device-Key")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        *slot.lock().unwrap() = Some((id, key, body));
                        Json(serde_json::json!({"ok": true, "provider": "brevo"}))
                    },
                ),
            )
            .with_state(cap_srv);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut cfg = Config::load().unwrap();
        cfg.shop.name = "Večerka U Mostu".into();
        cfg.server.mode = "production".into();
        cfg.mail.smtp_user.clear();
        cfg.mail.smtp_password.clear();
        cfg.mail.accountant_email = "ucetni@example.cz".into();
        cfg.cloud.enabled = true;
        cfg.cloud.worker_url = format!("http://{addr}");
        cfg.cloud.device_id = "shop-01".into();
        cfg.cloud.device_key = "dev-secret-key".into();

        send_report(
            &cfg,
            &cfg.shop,
            "Podklady 2026-11",
            "Telo zpravy",
            vec![("prehled.csv".into(), b"a;b\n1;2\n".to_vec())],
        )
        .await
        .expect("cloud relay send_report");

        let (id, key, body) = captured.lock().unwrap().take().expect("received request");
        assert_eq!(id, "shop-01");
        assert_eq!(key, "dev-secret-key");
        assert_eq!(body["to"], "ucetni@example.cz");
        assert_eq!(body["subject"], "Večerka U Mostu — Podklady 2026-11");
        assert!(body["text"].as_str().unwrap().contains("Subjekt:"));
        assert!(body["text"].as_str().unwrap().contains("Telo zpravy"));
        let atts = body["attachments"].as_array().unwrap();
        assert_eq!(atts.len(), 2);
        assert_eq!(atts[0]["filename"], "subjekt.txt");
        assert_eq!(atts[1]["filename"], "prehled.csv");
        let csv_bytes = base64::engine::general_purpose::STANDARD
            .decode(atts[1]["content_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(csv_bytes, b"a;b\n1;2\n");

        let mut booked = cfg.shop.clone();
        booked.name = "Zapsaný obchod".into();
        booked.dic = "CZ12345678".into();
        send_report(&cfg, &booked, "Podklady 2026-10", "Telo zpravy", vec![])
            .await
            .expect("cloud relay send_report with a booked seller");
        let (_, _, second) = captured.lock().unwrap().take().expect("received request");
        assert_eq!(second["subject"], "Zapsaný obchod — Podklady 2026-10");
        let subjekt = base64::engine::general_purpose::STANDARD
            .decode(second["attachments"][0]["content_base64"].as_str().unwrap())
            .unwrap();
        assert!(String::from_utf8(subjekt).unwrap().contains("dic=CZ12345678"));

        srv.abort();
    }

    #[test]
    fn corrupt_attachments_json_is_rejected_instead_of_sending_empty_mail() {
        let err = parse_stored_attachments("{not-valid-json").unwrap_err();
        assert!(err.contains("poškozená data příloh"), "{err}");

        let ok = parse_stored_attachments(r#"[{"name":"a.csv","content_utf8":"x;y\n"}]"#).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].0, "a.csv");
        assert_eq!(ok[0].1, b"x;y\n");
    }

    #[test]
    fn cadence_switch_does_not_duplicate_already_sent_months_or_quarters() {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        // Insert sales in April and May 2026 (Q2).
        for (no, ts) in [(1, "2026-04-15T10:00:00+02:00"), (2, "2026-05-10T10:00:00+02:00")] {
            conn.execute(
                "INSERT INTO sales (receipt_no, ts, payment_method, total_hale) VALUES (?1, ?2, 'cash', 10000)",
                params![no, ts],
            )
            .unwrap();
        }
        // April was already sent under monthly cadence.
        conn.execute(
            "INSERT INTO sent_reports (report_key, sent_at, recipient) VALUES ('monthly_2026-04', '2026-05-01T00:00:00Z', 'a@b.cz')",
            [],
        )
        .unwrap();

        let today = Date::from_calendar_date(2026, time::Month::July, 5).unwrap();
        let q_missing = missing_closed_periods(&conn, today, true).unwrap();
        assert_eq!(q_missing.len(), 1);
        assert_eq!(q_missing[0].0, "quarterly_2026-Q2");
        assert_eq!(q_missing[0].1, vec![(2026, 5), (2026, 6)], "April already sent monthly must not be re-included");

        // Now mark Q2 sent and switch back to monthly: neither April nor May should re-queue.
        conn.execute(
            "INSERT INTO sent_reports (report_key, sent_at, recipient) VALUES ('quarterly_2026-Q2', '2026-07-05T00:00:00Z', 'a@b.cz')",
            [],
        )
        .unwrap();
        let m_missing = missing_closed_periods(&conn, today, false).unwrap();
        assert!(m_missing.is_empty(), "months covered by quarterly_2026-Q2 must not re-queue: {m_missing:?}");
    }

    /// Books one cash receipt dated `ts` whose seller snapshot carries `dic`, as the till
    /// wrote it while that DIČ was set. An empty `dic` is a non-payer.
    fn book_as_seller(conn: &mut Connection, ts: &str, hale: i64, dic: &str, storno_of: Option<i64>) {
        let rates = VatRates::default();
        let mut shop = Config::load().unwrap().shop;
        shop.dic = dic.into();
        let storno = storno_of.is_some();
        commit_sale(
            conn,
            &SaleInput {
                items: vec![SaleItemInput {
                    position: 1,
                    label: "Položka".into(),
                    vat_rate: rates.basic,
                    qty: 1,
                    line_hale: if storno { -hale } else { hale },
                    recycling_fee_hale: 0,
                    orig_item_id: None,
                    ..Default::default()
                }],
                payment_method: "cash".into(),
                is_storno: storno,
                storno_of,
                seller_json: Some(serde_json::to_string(&shop).unwrap()),
                ..Default::default()
            },
            &rates,
        )
        .unwrap();
        conn.execute("UPDATE sales SET ts=?1 WHERE receipt_no=(SELECT MAX(receipt_no) FROM sales)", [ts])
            .unwrap();
    }

    fn file_named<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
        files
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, c)| c.as_str())
            .unwrap_or_else(|| panic!("no file {name} in {files:?}"))
    }

    fn planned_names(json: &str) -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|a| a.get("name").and_then(|n| n.as_str()).unwrap().to_string())
            .collect()
    }

    #[test]
    fn period_booked_as_registered_keeps_vat_files_after_dic_is_cleared() {
        let mut conn = test_db();
        book_as_seller(&mut conn, "2026-07-10T10:00:00+02:00", 125_000, "CZ12345678", None);
        assert_eq!(period_vat_registered(&conn, &[(2026, 7)]).unwrap(), Some(true));

        // The DIČ was cleared afterwards, so the current setting says non-payer.
        let (vat, files) = period_csv_files(&conn, &[(2026, 7)], false).unwrap();
        assert!(vat);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["ucetni_doklady_2026-07.csv", "prehled_DPH_2026-07.csv", "doklady_A4_nad_10000_2026-07.csv"]
        );

        // The automatic planner packages exactly the files the manual resend builds.
        let today = date!(2026 - 8 - 5);
        let planned = plan_missing_reports_for(&conn, today, false, false).unwrap();
        assert_eq!(planned.len(), 1);
        assert_eq!(planned_names(&planned[0].attachments_json), names);
        assert!(planned[0].body.contains("DPH přehled"), "{}", planned[0].body);
    }

    #[test]
    fn period_booked_as_non_payer_gets_no_vat_files_after_dic_is_added() {
        let mut conn = test_db();
        book_as_seller(&mut conn, "2026-07-10T10:00:00+02:00", 125_000, "", None);
        assert_eq!(period_vat_registered(&conn, &[(2026, 7)]).unwrap(), Some(false));

        let (vat, files) = period_csv_files(&conn, &[(2026, 7)], true).unwrap();
        assert!(!vat);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "ucetni_doklady_2026-07.csv");

        let today = date!(2026 - 8 - 5);
        let planned = plan_missing_reports_for(&conn, today, false, true).unwrap();
        assert_eq!(planned.len(), 1);
        assert_eq!(planned_names(&planned[0].attachments_json), ["ucetni_doklady_2026-07.csv"]);
    }

    #[test]
    fn queued_period_report_keeps_the_seller_it_was_booked_with() {
        let mut conn = test_db();
        book_as_seller(&mut conn, "2026-07-10T10:00:00+02:00", 125_000, "CZ12345678", None);
        let planned = plan_missing_reports_for(&conn, date!(2026 - 8 - 5), false, true).unwrap();
        assert_eq!(planned.len(), 1);

        let mut current = Config::load().unwrap().shop;
        current.dic.clear();
        let seller = seller_or(planned[0].seller_json.as_deref(), &current);
        assert_eq!(seller.dic, "CZ12345678");
        assert_eq!(seller_or(None, &current).dic, "");
    }

    #[test]
    fn period_with_no_receipts_follows_the_current_setting() {
        let conn = test_db();
        assert_eq!(period_vat_registered(&conn, &[(2026, 7)]).unwrap(), None);
        assert!(period_csv_files(&conn, &[(2026, 7)], true).unwrap().0);
        assert!(!period_csv_files(&conn, &[(2026, 7)], false).unwrap().0);
    }

    #[test]
    fn period_with_only_pre_snapshot_receipts_follows_the_current_setting() {
        let mut conn = test_db();
        add_sale(&mut conn, 125_000, "cash", false, None, None);
        conn.execute("UPDATE sales SET ts='2026-07-15T10:00:00+02:00', seller_json=NULL", []).unwrap();
        assert_eq!(period_vat_registered(&conn, &[(2026, 7)]).unwrap(), None);
        assert!(period_csv_files(&conn, &[(2026, 7)], true).unwrap().0);
        assert!(!period_csv_files(&conn, &[(2026, 7)], false).unwrap().0);
    }

    #[test]
    fn mixed_period_counts_only_the_vat_booked_receipts_in_the_vat_files() {
        let mut conn = test_db();
        book_as_seller(&mut conn, "2026-07-10T10:00:00+02:00", 125_000, "CZ12345678", None);
        book_as_seller(&mut conn, "2026-07-11T10:00:00+02:00", 50_000, "", None);
        assert_eq!(period_vat_registered(&conn, &[(2026, 7)]).unwrap(), Some(true));

        let (vat, files) = period_csv_files(&conn, &[(2026, 7)], false).unwrap();
        assert!(vat);
        let prehled = file_named(&files, "prehled_DPH_2026-07.csv");
        assert_eq!(cell_of(prehled, ';', "CELKEM_MESIC", "Pocet_uctenek"), "1");
        assert_eq!(hale_of(&cell_of(prehled, ';', "CELKEM_MESIC", "Trzba_celkem_s_DPH")), 125_000);
        let accounting = file_named(&files, "ucetni_doklady_2026-07.csv");
        assert!(accounting.contains("500.00"), "non-payer receipt stays in the accounting list: {accounting}");
    }

    #[test]
    fn storno_follows_the_vat_status_of_the_receipt_it_reverses() {
        let mut conn = test_db();
        book_as_seller(&mut conn, "2026-07-10T10:00:00+02:00", 121_000, "CZ12345678", None);
        // The storno is written after the DIČ was cleared.
        book_as_seller(&mut conn, "2026-07-12T10:00:00+02:00", 121_000, "", Some(1));

        let (vat, files) = period_csv_files(&conn, &[(2026, 7)], false).unwrap();
        assert!(vat);
        let prehled = file_named(&files, "prehled_DPH_2026-07.csv");
        assert_eq!(cell_of(prehled, ';', "CELKEM_MESIC", "Pocet_uctenek"), "2");
        assert_eq!(hale_of(&cell_of(prehled, ';', "CELKEM_MESIC", "Storna_celkem")), -121_000);
        assert_eq!(hale_of(&cell_of(prehled, ';', "CELKEM_MESIC", "Trzba_celkem_s_DPH")), 0);
    }

    #[test]
    fn mail_failures_read_as_plain_czech_without_provider_details() {
        let cases = [
            (Some(502), r#"brevo rejected email (401): {"code":"unauthorized","message":"Key not found"}"#, "odmítla přihlášení"),
            (Some(502), r#"resend rejected email (403): {"name":"forbidden"}"#, "odmítla přihlášení"),
            (Some(502), r#"brevo rejected email (422): {"message":"sender not verified"}"#, "adresu odesílatele"),
            (Some(502), r#"brevo rejected email (429): {"message":"Too many requests"}"#, "limit na počet zpráv"),
            (Some(502), "resend rejected email (500): internal error", "dočasné potíže"),
            (None, "permanent error (535): 5.7.8 Authentication credentials invalid", "Přihlášení k e-mailu selhalo"),
            (None, "Connection timed out after 30 seconds", "neodpověděl včas"),
        ];
        for (status, raw, expected) in cases {
            let msg = plain_mail_failure(status, raw);
            assert!(msg.contains(expected), "{raw} -> {msg}");
            for leak in ["401", "403", "422", "429", "500", "502", "535", "HTTP", "brevo", "resend", "Key not found", "Too many", "sender not verified", "5.7.8", "timed out after"] {
                assert!(!msg.contains(leak), "{raw} leaked {leak} into {msg}");
            }
        }
    }

    #[tokio::test]
    async fn relay_rejection_reaches_the_shopkeeper_without_provider_details() {
        use axum::{http::StatusCode, routing::post, Json, Router};
        let app = Router::new().route(
            "/api/mail/send",
            post(|| async {
                (
                    StatusCode::BAD_GATEWAY,
                    Json(serde_json::json!({
                        "error": "brevo rejected email (401): {\"message\":\"Key not found\"}"
                    })),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut cfg = Config::load().unwrap();
        cfg.server.mode = "production".into();
        cfg.mail.smtp_user.clear();
        cfg.mail.smtp_password.clear();
        cfg.mail.accountant_email = "ucetni@example.cz".into();
        cfg.cloud.enabled = true;
        cfg.cloud.worker_url = format!("http://{addr}");
        cfg.cloud.device_id = "shop-01".into();
        cfg.cloud.device_key = "dev-secret-key".into();

        let err = send_report(&cfg, &cfg.shop, "Test", "Telo", vec![]).await.unwrap_err();
        srv.abort();
        assert!(err.contains("odmítla přihlášení"), "{err}");
        assert!(!err.contains("401") && !err.contains("brevo") && !err.contains("Key not found"), "{err}");
    }

    #[test]
    fn unlinked_return_tagged_in_csv_exports_without_opravny_danovy_doklad() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        let rates = crate::config::VatRates::default();
        let ret = crate::db::SaleInput {
            items: vec![crate::db::SaleItemInput {
                position: 1,
                label: "Textil".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: -10_000,
                ..Default::default()
            }],
            payment_method: "cash".into(),
            storno_reason: Some("Vrácení zboží".into()),
            is_storno: true,
            storno_of: None,
            unlinked_return: true,
            checkout_id: Some("mail-unlinked-1".into()),
            ..Default::default()
        };
        let (sale, _, _) = crate::db::commit_sale_with_print_job(
            &mut conn,
            &ret,
            &rates,
            None,
            crate::db::PrintJobSpec::default(),
        )
        .unwrap();
        let year: i32 = sale.ts[0..4].parse().unwrap();
        let month: u8 = sale.ts[5..7].parse().unwrap();
        let prehled = build_prehled_dph_csv_in(&conn, year, month, AccountingFormat::Current).unwrap();
        assert!(prehled.contains("-100,00"), "{prehled}");
        let detail = build_ucetni_doklady_csv_in(&conn, year, month, true, AccountingFormat::Current).unwrap();
        assert!(detail.contains("Potvrzeni o vraceni zbozi"), "{detail}");
        assert!(!detail.contains("Opravny danovy doklad"), "{detail}");
    }
}
