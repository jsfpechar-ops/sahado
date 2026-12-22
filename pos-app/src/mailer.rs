//! Automated Seznam.cz accountant reports (lettre, implicit TLS on 465).
//! Czech Excel CSV: UTF-8 BOM + ';' delimiter + decimal comma.
//! Catch-up scheduler is resilient to powered-off nights.

use crate::config::Config;
use crate::db::DbResult;
use crate::vat::fmt_czk_comma;
use rusqlite::{params, Connection};
use std::sync::Arc;
use std::time::Duration;
use time::{Date, OffsetDateTime};

const BOM: &str = "\u{FEFF}";

/// Format haléře for CSV (decimal comma). Reuses vat formatter.
fn csv_hale(h: i64) -> String {
    fmt_czk_comma(h)
}

/// Attachment 1: daily aggregates + totals for one month.
/// Columns per spec: Datum;Doklady_od_do;Pocet_uctenek;Hotovost_celkem;Karta_celkem;
/// Zaklad_21;DPH_21;Zaklad_12;DPH_12;Osvobozeno_0;Storna_celkem;Trzba_celkem_s_DPH;Nad_10000_Kc_pocet
pub fn build_prehled_dph_csv(conn: &Connection, year: i32, month: u8) -> DbResult<String> {
    let month_prefix = format!("{year:04}-{month:02}");
    // One query over ALL sales (stornos included as negative amounts), so
    // stornos deduct from cash/card/VAT bases/VAT/total and storno-only days
    // still appear as their own row.
    let mut stmt = conn.prepare(
        r#"SELECT substr(ts,1,10) AS den,
                  MIN(receipt_no), MAX(receipt_no), COUNT(*),
                  COALESCE(SUM(CASE WHEN payment_method='cash' THEN total_hale ELSE 0 END), 0),
                  COALESCE(SUM(CASE WHEN payment_method='card' THEN total_hale ELSE 0 END), 0),
                  COALESCE(SUM(zaklad21_hale), 0), COALESCE(SUM(dph21_hale), 0),
                  COALESCE(SUM(zaklad12_hale), 0), COALESCE(SUM(dph12_hale), 0),
                  COALESCE(SUM(osvobozeno0_hale), 0),
                  COALESCE(SUM(CASE WHEN is_storno=1 THEN total_hale ELSE 0 END), 0),
                  COALESCE(SUM(total_hale), 0),
                  COALESCE(SUM(CASE WHEN kh_section='A.4' THEN 1 ELSE 0 END), 0)
           FROM sales
           WHERE substr(ts,1,7) = ?1
           GROUP BY den ORDER BY den"#,
    )?;
    let mut out = String::from(BOM);
    out.push_str("Datum;Doklady_od_do;Pocet_uctenek;Hotovost_celkem;Karta_celkem;Zaklad_21;DPH_21;Zaklad_12;DPH_12;Osvobozeno_0;Storna_celkem;Trzba_celkem_s_DPH;Nad_10000_Kc_pocet\r\n");
    let rows = stmt.query_map(params![month_prefix], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, i64>(11)?,
            r.get::<_, i64>(12)?,
            r.get::<_, i64>(13)?,
        ))
    })?;

    let mut tot = (0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
    for row in rows {
        let (den, od, do_, pocet, hot, kar, z21, d21, z12, d12, o0, storno, celk, nad) =
            row?;
        // Exactly 13 columns (12 semicolons) — no trailing semicolon.
        out.push_str(&format!(
            "{den};{od}-{do_};{pocet};{};{};{};{};{};{};{};{};{};{}\r\n",
            csv_hale(hot), csv_hale(kar), csv_hale(z21), csv_hale(d21), csv_hale(z12),
            csv_hale(d12), csv_hale(o0), csv_hale(storno), csv_hale(celk), nad,
        ));
        tot.0 += pocet; tot.1 += hot; tot.2 += kar; tot.3 += z21; tot.4 += d21;
        tot.5 += z12; tot.6 += d12; tot.7 += o0; tot.8 += storno; tot.9 += celk; tot.10 += nad;
    }
    out.push_str(&format!(
        "CELKEM_MESIC;;{};{};{};{};{};{};{};{};{};{};{}\r\n",
        tot.0, csv_hale(tot.1), csv_hale(tot.2), csv_hale(tot.3), csv_hale(tot.4),
        csv_hale(tot.5), csv_hale(tot.6), csv_hale(tot.7), csv_hale(tot.8), csv_hale(tot.9), tot.10,
    ));
    Ok(out)
}

/// Attachment 2: individual KH section A.4/A.5 documents (>10 000 Kč incl. VAT,
/// B2B with IČO/DIČ) and all storno documents.
/// Columns: Cislo_dokladu;Datum_cas;Odberatel_ICO;Odberatel_DIC;Zpusob_platby;
/// Zaklad_21;DPH_21;Zaklad_12;DPH_12;Osvobozeno_0;Celkem_s_DPH;KH_sekce;Typ_dokladu;Puvodni_doklad
pub fn build_doklady_a4_csv(conn: &Connection, year: i32, month: u8) -> DbResult<String> {
    let month_prefix = format!("{year:04}-{month:02}");
    let mut stmt = conn.prepare(
        r#"SELECT receipt_no, ts, COALESCE(buyer_ico,''), COALESCE(buyer_dic,''),
                  payment_method, zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale,
                  osvobozeno0_hale, total_hale, kh_section,
                  CASE WHEN is_storno=1 THEN 'STORNO' ELSE 'PRODEJ' END,
                  COALESCE(CAST(storno_of AS TEXT), '')
           FROM sales
           WHERE substr(ts,1,7)=?1
             AND (ABS(total_hale) > 1000000 OR COALESCE(buyer_ico,'') != '' OR COALESCE(buyer_dic,'') != '' OR is_storno = 1)
           ORDER BY receipt_no"#,
    )?;
    let mut out = String::from(BOM);
    out.push_str("Cislo_dokladu;Datum_cas;Odberatel_ICO;Odberatel_DIC;Zpusob_platby;Zaklad_21;DPH_21;Zaklad_12;DPH_12;Osvobozeno_0;Celkem_s_DPH;KH_sekce;Typ_dokladu;Puvodni_doklad\r\n");
    let rows = stmt.query_map(params![month_prefix], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
            r.get::<_, i64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
            r.get::<_, i64>(10)?,
            r.get::<_, String>(11)?,
            r.get::<_, String>(12)?,
            r.get::<_, String>(13)?,
        ))
    })?;
    for row in rows {
        let (cislo, ts, ico, dic, pay, z21, d21, z12, d12, o0, celk, kh, typ, puvodni) = row?;
        let pay_cz = if pay == "card" { "karta" } else { "hotovost" };
        out.push_str(&format!(
            "{cislo};{ts};{ico};{dic};{pay_cz};{};{};{};{};{};{};{kh};{typ};{puvodni}\r\n",
            csv_hale(z21), csv_hale(d21), csv_hale(z12), csv_hale(d12), csv_hale(o0), csv_hale(celk)
        ));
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

async fn send_email_to(
    cfg: &Config,
    recipient: &str,
    subject: &str,
    body_text: &str,
    attachments: Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    use lettre::message::{Attachment, MultiPart, SinglePart};
    use lettre::{AsyncTransport, Message};
    let from = cfg.mail.smtp_user.clone();
    if from.is_empty() {
        return Err("smtp_user (From:) is empty".into());
    }
    if cfg.mail.smtp_password.is_empty() {
        return Err("smtp_password is empty".into());
    }
    // Subjekt blok: identita provozovny v těle mailu + jako subjekt.txt příloha
    // (CSV zůstává strojově čisté pro účetní software).
    let s = &cfg.shop;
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
    let mut multi = MultiPart::mixed().singlepart(SinglePart::plain(subjekt));
    {
        let ct = lettre::message::header::ContentType::parse("text/plain; charset=utf-8").unwrap();
        multi = multi.singlepart(Attachment::new("subjekt.txt".to_string()).body(subjekt_txt.into_bytes(), ct));
    }
    for (name, bytes) in attachments {
        let ct = lettre::message::header::ContentType::parse("text/csv; charset=utf-8").unwrap();
        multi = multi.singlepart(Attachment::new(name).body(bytes, ct));
    }
    let msg = Message::builder()
        .from(from.parse().map_err(|_| "bad From address")?)
        .to(recipient.parse().map_err(|_| "bad To address")?)
        .subject(subject)
        .multipart(multi)
        .map_err(|e| e.to_string())?;
    let transport = build_transport(cfg)?;
    transport.send(msg).await.map_err(|e| e.to_string())?;
    Ok(())
}

pub async fn send_report(
    cfg: &Config,
    subject: &str,
    body_text: &str,
    attachments: Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    let recipient = cfg.mail_recipient().ok_or("no recipient configured")?;
    send_email_to(cfg, recipient, subject, body_text, attachments).await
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
    send_email_to(cfg, recipient, subject, body_text, vec![]).await?;
    Ok(recipient.to_string())
}

fn ymd(d: Date) -> String {
    d.format(&time::macros::format_description!("[year]-[month]-[day]"))
        .unwrap()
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
            "SELECT COUNT(*) FROM sales WHERE substr(ts,1,7)=?1",
            params![prefix],
            |r| r.get(0),
        )?;
        if n > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Record a report key as handled WITHOUT sending — used when the period had
/// no sales, so an empty report is never mailed but the key is not retried.
fn mark_skipped(state: &Arc<crate::AppState>, key: &str) {
    let db = state.db.lock().unwrap();
    let now = OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let _ = db.execute(
        "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,'')",
        params![key, now],
    );
}

/// Catch-up: send yesterday's daily report and (on/after the 1st) last month's package.
pub async fn catch_up(state: &Arc<crate::AppState>) {
    let cfg = state.cfg().clone();
    if !cfg.mail.enabled {
        return;
    }
    let today = crate::db::prague_now().date();
    let yesterday = today - time::Duration::days(1);
    let daily_key = format!("daily_{}", ymd(yesterday));

    let missing_daily = {
        let db = state.db.lock().unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM sent_reports WHERE report_key=?1",
            params![daily_key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(1) == 0
    };
    if missing_daily {
        // No sales yesterday -> never mail an empty report; just mark handled.
        let had_sales = {
            let db = state.db.lock().unwrap();
            db.query_row(
                "SELECT COUNT(*) FROM sales WHERE substr(ts,1,10)=?1",
                params![ymd(yesterday)],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) > 0
        };
        if !had_sales {
            tracing::info!("daily report {daily_key}: no sales, skipping (not sent)");
            mark_skipped(&state, &daily_key);
        } else {
        let (y, m) = (yesterday.year(), yesterday.month() as u8);
        let csv = {
            let db = state.db.lock().unwrap();
            match build_prehled_dph_csv(&db, y, m) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("daily csv failed: {e}");
                    crate::ops::record(state, "error", crate::ops::Code::MailSendFail.as_str(), "mail", &format!("daily report {daily_key} selhal při sestavení CSV: {e}"));
                    return;
                }
            }
        };
        let fname = format!("prehled_DPH_{y:04}-{m:02}.csv");
        match send_report(
            &cfg,
            &format!("POS denní přehled DPH {y:04}-{m:02} ({})", ymd(yesterday)),
            "V příloze denní přehled DPH.",
            vec![(fname, csv.into_bytes())],
        )
        .await
        {
            Ok(()) => {
                let db = state.db.lock().unwrap();
                let now = OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap();
                let recip = cfg.mail_recipient().unwrap_or("").to_string();
                let _ = db.execute(
                    "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,?3)",
                    params![daily_key, now, recip],
                );
                tracing::info!("daily report {daily_key} sent");
            }
            Err(e) => {
                tracing::warn!("daily report {daily_key} failed: {e}");
                crate::ops::record(state, "error", crate::ops::Code::MailSendFail.as_str(), "mail", &format!("daily report {daily_key} failed: {e}"));
            }
        }
        }
    }

    // Periodic accountant package (monthly or quarterly per config) for the
    // most recently completed period.
    let (period_key, months, period_label) = last_completed_period(today, cfg.mail.is_quarterly());
    let missing_period = {
        let db = state.db.lock().unwrap();
        db.query_row(
            "SELECT COUNT(*) FROM sent_reports WHERE report_key=?1",
            params![period_key],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(1) == 0
    };
    if missing_period {
        // No sales in the whole period -> never mail an empty package.
        let has_sales = {
            let db = state.db.lock().unwrap();
            period_has_sales(&db, &months).unwrap_or(true) // on DB error, send anyway
        };
        if !has_sales {
            tracing::info!("report {period_key}: no sales in {period_label}, skipping (not sent)");
            mark_skipped(&state, &period_key);
            return;
        }
        let attachments = {
            let db = state.db.lock().unwrap();
            let mut v = Vec::new();
            for &(py, pm) in &months {
                match (build_prehled_dph_csv(&db, py, pm), build_doklady_a4_csv(&db, py, pm)) {
                    (Ok(a), Ok(b)) => {
                        v.push((format!("prehled_DPH_{py:04}-{pm:02}.csv"), a.into_bytes()));
                        v.push((format!("doklady_A4_nad_10000_{py:04}-{pm:02}.csv"), b.into_bytes()));
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        tracing::error!("period csv failed: {e}");
                        crate::ops::record(state, "error", crate::ops::Code::MailSendFail.as_str(), "mail", &format!("report {period_key} selhal při sestavení CSV: {e}"));
                        return;
                    }
                }
            }
            v
        };
        let cadence = if cfg.mail.is_quarterly() { "čtvrtletní" } else { "měsíční" };
        match send_report(
            &cfg,
            &format!("POS {cadence} balíček {period_label}"),
            &format!("V příloze {cadence} DPH přehled a doklady A.4 nad 10 000 Kč za období {period_label}."),
            attachments,
        )
        .await
        {
            Ok(()) => {
                let db = state.db.lock().unwrap();
                let now = OffsetDateTime::now_utc()
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap();
                let recip = cfg.mail_recipient().unwrap_or("").to_string();
                let _ = db.execute(
                    "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,?3)",
                    params![period_key, now, recip],
                );
                tracing::info!("periodic report {period_key} sent ({period_label})");
            }
            Err(e) => {
                tracing::warn!("periodic report {period_key} failed: {e}");
                crate::ops::record(state, "error", crate::ops::Code::MailSendFail.as_str(), "mail", &format!("periodic report {period_key} failed: {e}"));
            }
        }
    }
}

/// Cert expiry alarm: always updates ops_status (independent of accountant mail),
/// and e-mails the shop owner (`owner_alert_recipient`) at 30 / 14 / 3 days before notAfter.
pub async fn cert_expiry_check(state: &Arc<crate::AppState>) {
    let cfg = state.cfg().clone();
    let (not_after, eic) = {
        let db = state.db.lock().unwrap();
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
    if days_left > 30 {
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
    } else if days_left <= 14 {
        14
    } else {
        30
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
        let db = state.db.lock().unwrap();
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
        "EET certifikát pro EIČ {eic} vyprší dne {not_after} (zbývá {days_left} dní).\n\nNahrajte nový .p12 certifikát v administraci pokladny (/admin) ještě před vypršením platnosti."
    );
    crate::ops::record(
        state,
        level,
        crate::ops::Code::EetCertExpiry.as_str(),
        "eet",
        &format!("EET certifikát {eic} expiruje za {days_left} dní"),
    );

    // Alert owner independently of accountant_email (only needs SMTP credentials
    // + owner_email / smtp_user).
    if cfg.mail.smtp_user.is_empty() || cfg.mail.smtp_password.is_empty() {
        return;
    }
    match send_owner_alert(&cfg, &subject, &body).await {
        Ok(recip) => {
            let db = state.db.lock().unwrap();
            let nows = now.format(&Rfc3339).unwrap();
            let _ = db.execute(
                "INSERT OR IGNORE INTO sent_reports (report_key, sent_at, recipient) VALUES (?1,?2,?3)",
                params![alert_key, nows, recip],
            );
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

/// Scheduler: first catch-up 60 s after startup, then every hour; cert check daily.
pub async fn run_mail_scheduler(state: Arc<crate::AppState>) {
    tokio::time::sleep(Duration::from_secs(60)).await;
    let mut last_cert_check = String::new();
    loop {
        catch_up(&state).await;
        let today = crate::db::prague_now().date();
        let t = ymd(today);
        if last_cert_check != t {
            last_cert_check = t.clone();
            cert_expiry_check(&state).await;
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VatRates;
    use crate::db::{commit_sale, migrate, seed_buttons, SaleInput, SaleItemInput};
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
                }],
                payment_method: pay.into(),
                buyer_ico: None,
                buyer_dic: buyer_dic.map(|d| d.to_string()),
                is_storno: storno,
                storno_of,
                checkout_id: None,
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
    fn prehled_dph_csv_storno_deducts_and_rows_have_13_columns() {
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
        // Every non-empty line has exactly 13 columns (12 semicolons).
        for line in csv.lines().filter(|l| !l.is_empty()) {
            assert_eq!(line.split(';').count(), 13, "line: {line}");
        }
        let total_line = csv
            .lines()
            .find(|l| l.starts_with("CELKEM_MESIC"))
            .expect("CELKEM_MESIC row present");
        let cols: Vec<&str> = total_line.split(';').collect();
        assert_eq!(cols.len(), 13, "CELKEM_MESIC: {total_line}");
        assert_eq!(cols[2], "2", "two documents in the month");
        assert_eq!(cols[5], "0,00", "Zaklad_21 cancels out: {total_line}");
        assert_eq!(cols[6], "0,00", "DPH_21 cancels out: {total_line}");
        assert_eq!(cols[10], "-1210,00", "Storna_celkem: {total_line}");
        assert_eq!(cols[11], "0,00", "Trzba_celkem_s_DPH cancels out: {total_line}");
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
        assert_eq!(cols.len(), 13, "storno day row: {storno_day}");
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
}
