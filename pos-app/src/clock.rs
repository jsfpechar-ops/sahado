//! Keeps the PC clock right without anybody's help.
//!
//! Windows sets the time by itself, but only now and then, and it refuses to fix a
//! clock that is off by more than 15 hours. That is what a flat motherboard battery causes.

use crate::AppState;
use rusqlite::{params, Connection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use time::format_description::well_known::{Rfc2822, Rfc3339};
use time::OffsetDateTime;

const TOLERANCE_SECS: i64 = 60;

/// Plain http on purpose: with a badly wrong clock every https certificate looks invalid.
/// Two unrelated companies have to agree, and both answer 204, which the login or error
/// page of a router does not.
pub const TIME_SOURCES: [&str; 2] = ["http://cp.cloudflare.com/generate_204", "http://www.gstatic.com/generate_204"];

/// The time can't be earlier than this version of the program (2026-12-28).
const EARLIEST_UNIX: i64 = 1_798_416_000;

/// The internet has confirmed or corrected the clock since the program started.
static CONFIRMED: AtomicBool = AtomicBool::new(false);

pub struct Check {
    off_secs: i64,
    fixed: bool,
}

async fn ask(client: &reqwest::Client, url: &str) -> Option<i64> {
    let resp = client.get(url).send().await.ok()?;
    if resp.status() != reqwest::StatusCode::NO_CONTENT {
        return None;
    }
    let date = resp.headers().get(reqwest::header::DATE)?.to_str().ok()?;
    OffsetDateTime::parse(date, &Rfc2822).ok().map(OffsetDateTime::unix_timestamp)
}

async fn ask_both([first, second]: [&str; 2]) -> (Option<i64>, Option<i64>) {
    let Ok(client) = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
    else {
        return (None, None);
    };
    tokio::join!(ask(&client, first), ask(&client, second))
}

/// One answer is enough here: it only tells "no internet" from "the EET server is down".
pub async fn internet_works(sources: [&str; 2]) -> bool {
    let (a, b) = ask_both(sources).await;
    a.or(b).is_some()
}

async fn internet_time(sources: [&str; 2]) -> Option<i64> {
    let (a, b) = ask_both(sources).await;
    let (a, b) = (a?, b?);
    (a.abs_diff(b) <= 5 && a.min(b) >= EARLIEST_UNIX).then_some(a.max(b))
}

/// In the shop the program runs as SYSTEM, which may set the clock. Elsewhere this fails.
#[cfg(windows)]
fn set_pc_clock(unix: i64) -> bool {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn SetSystemTime(time: *const SystemTime) -> i32;
    }
    let Ok(t) = OffsetDateTime::from_unix_timestamp(unix) else { return false };
    let t = SystemTime {
        year: t.year() as u16,
        month: u8::from(t.month()).into(),
        day_of_week: t.weekday().number_days_from_sunday().into(),
        day: t.day().into(),
        hour: t.hour().into(),
        minute: t.minute().into(),
        second: t.second().into(),
        millis: 0,
    };
    unsafe { SetSystemTime(&t) != 0 }
}

#[cfg(not(windows))]
fn set_pc_clock(_unix: i64) -> bool {
    false
}

/// Compares the PC clock with the internet and corrects it. `None` = no answer.
pub async fn check_and_fix() -> Option<Check> {
    let right = internet_time(TIME_SOURCES).await?;
    let off_secs = OffsetDateTime::now_utc().unix_timestamp() - right;
    let fixed = off_secs.abs() > TOLERANCE_SECS && set_pc_clock(right);
    if fixed || off_secs.abs() <= TOLERANCE_SECS {
        CONFIRMED.store(true, Ordering::Relaxed);
    }
    Some(Check { off_secs, fixed })
}

/// Shows the result in `/admin`, and on the status label when the clock is still wrong.
pub fn report(state: &AppState, check: &Check) {
    let minutes = check.off_secs.abs() / 60;
    if check.off_secs.abs() <= TOLERANCE_SECS {
        crate::ops::set_status(state, "clock", "ok", None, "čas v počítači je správně");
    } else if check.fixed {
        let msg = format!("čas v počítači byl mimo o {minutes} min, pokladna ho opravila");
        tracing::warn!("{msg}");
        crate::ops::record(state, "info", "CLOCK_FIXED", "clock", &msg);
        crate::ops::set_status(state, "clock", "ok", None, &msg);
    } else {
        crate::ops::set_status(state, "clock", "warn", None, &format!("čas v počítači je mimo o {minutes} min"));
    }
}

/// Receipts and e-mails that failed while the clock ran ahead would wait for that false
/// time. No real wait is longer than a day (receipts: an hour).
pub fn release_far_waits(db: &Connection, now: OffsetDateTime) -> rusqlite::Result<usize> {
    let iso = crate::db::format_utc_iso;
    let now_iso = iso(now);
    let receipts = db.execute(
        "UPDATE eet_outbox SET next_retry_at = ?1, claim_token = NULL, claim_expires_at = NULL
         WHERE status IN ('pending','retry','waiting_for_cert') AND next_retry_at > ?2",
        params![now_iso, iso(now + time::Duration::hours(2))],
    )?;
    let reports = db.execute(
        "UPDATE pending_reports SET next_retry_at = ?1 WHERE next_retry_at > ?2",
        params![now_iso, iso(now + time::Duration::hours(25))],
    )?;
    Ok(receipts + reports)
}

/// Works without internet: the PC claims it is earlier than the last receipt.
/// Once the internet has confirmed the clock, that receipt is what is wrong.
pub fn looks_behind(last_sale_ts: Option<&str>, now_unix: i64) -> bool {
    !CONFIRMED.load(Ordering::Relaxed) && is_before(last_sale_ts, now_unix)
}

fn is_before(last_sale_ts: Option<&str>, now_unix: i64) -> bool {
    last_sale_ts
        .and_then(|ts| OffsetDateTime::parse(ts, &Rfc3339).ok())
        .is_some_and(|last| now_unix < last.unix_timestamp() - TOLERANCE_SECS)
}

#[cfg(test)]
impl Check {
    pub fn new(off_secs: i64, fixed: bool) -> Self {
        Self { off_secs, fixed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn source(status: &'static str, date: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let _ = s.read(&mut [0u8; 1024]).await;
                let answer = format!("HTTP/1.1 {status}\r\nDate: {date}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        format!("http://{addr}/")
    }

    #[tokio::test]
    async fn the_time_is_taken_only_when_two_real_answers_agree() {
        let good = source("204 No Content", "Mon, 28 Dec 2026 17:00:00 GMT").await;
        let close = source("204 No Content", "Mon, 28 Dec 2026 17:00:02 GMT").await;
        let other = source("204 No Content", "Mon, 28 Dec 2026 18:00:00 GMT").await;
        let router = source("200 OK", "Mon, 28 Dec 2026 17:00:00 GMT").await;
        let ancient = source("204 No Content", "Thu, 01 Jan 2015 00:00:00 GMT").await;
        assert_eq!(internet_time([&good, &close]).await, Some(1_798_477_202));
        assert_eq!(internet_time([&good, &other]).await, None, "they disagree");
        assert_eq!(internet_time([&good, &router]).await, None, "a router page is not an answer");
        assert_eq!(internet_time([&ancient, &ancient]).await, None, "earlier than this program");
        assert_eq!(internet_time([&good, "http://127.0.0.1:1/"]).await, None, "one answer is not enough");
        assert!(internet_works([&good, "http://127.0.0.1:1/"]).await);
        assert!(!internet_works([&router, "http://127.0.0.1:1/"]).await);
    }

    #[test]
    fn receipts_and_mails_do_not_wait_for_a_time_that_never_was() {
        let db = Connection::open_in_memory().unwrap();
        crate::db::migrate(&db).unwrap();
        db.execute_batch(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES
               (1,1,'2026-12-28T10:00:00+01:00','cash',1000),(2,2,'2026-12-28T10:00:00+01:00','cash',1000),(3,3,'2026-12-28T10:00:00+01:00','cash',1000);
             INSERT INTO eet_outbox(id,message_uuid,sale_id,status,next_retry_at,created_at) VALUES
               (1,'a',1,'retry','2028-01-01T00:00:00Z','2026-12-28T09:00:00Z'),
               (2,'b',2,'retry','2026-12-28T17:30:00Z','2026-12-28T09:00:00Z'),
               (3,'c',3,'sent','2028-01-01T00:00:00Z','2026-12-28T09:00:00Z');
             INSERT INTO pending_reports(report_key,subject,body,attachments_json,created_at,next_retry_at) VALUES
               ('m','s','b','[]','2026-12-28T09:00:00Z','2028-01-01T00:00:00Z');",
        )
        .unwrap();
        let now = OffsetDateTime::from_unix_timestamp(1_798_477_200).unwrap();
        assert_eq!(release_far_waits(&db, now).unwrap(), 2);
        assert_eq!(crate::eet::worker::due_outbox_ids_in(&db, "2026-12-28T17:00:00Z", 10).unwrap(), vec![1]);
        assert_eq!(release_far_waits(&db, now).unwrap(), 0);
    }

    #[test]
    fn without_internet_the_last_receipt_gives_a_slow_clock_away() {
        let last = Some("2026-12-28T18:00:00+01:00");
        assert!(is_before(last, 1_798_477_200 - 61));
        assert!(!is_before(last, 1_798_477_200 - 59));
        assert!(!is_before(None, 0));
    }
}