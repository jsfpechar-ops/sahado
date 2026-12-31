//! Yearly archive. The live database keeps this year and the two before it (so
//! returns and 24-month complaints work); every older year moves into its own
//! zipped SQLite file, which is kept for good. Nothing is removed from the live
//! database before the zip has been read back and compared.

use crate::db::{self, DbResult};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Full years kept in the live database besides the current one.
pub const LIVE_YEARS_BACK: i32 = 2;

pub fn zip_bytes(name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(name, zip_options()).map_err(|e| e.to_string())?;
    zip.write_all(data).map_err(|e| e.to_string())?;
    Ok(zip.finish().map_err(|e| e.to_string())?.into_inner())
}

/// The single file inside one of our zips. Reading it also checks its CRC.
pub fn unzip_bytes(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut file = zip.by_index(0).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    file.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn zip_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9))
}

/// Zips the file `src` into `dst`, streaming, so a large database is never held in memory twice.
pub fn zip_file(name: &str, src: &Path, dst: &Path) -> Result<(), String> {
    let mut input = std::io::BufReader::new(std::fs::File::open(src).map_err(|e| e.to_string())?);
    let out = std::io::BufWriter::new(std::fs::File::create(dst).map_err(|e| e.to_string())?);
    let mut zip = zip::ZipWriter::new(out);
    zip.start_file(name, zip_options()).map_err(|e| e.to_string())?;
    std::io::copy(&mut input, &mut zip).map_err(|e| e.to_string())?;
    let mut out = zip.finish().map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    out.get_ref().sync_all().map_err(|e| e.to_string())
}

/// Streams the single file of one of our zips into `dst`. The CRC is checked while reading.
pub fn unzip_file(src: &Path, dst: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(src).map_err(|e| e.to_string())?))
        .map_err(|e| e.to_string())?;
    let mut file = zip.by_index(0).map_err(|e| e.to_string())?;
    let mut out = std::fs::File::create(dst).map_err(|e| e.to_string())?;
    std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
    out.sync_all().map_err(|e| e.to_string())
}

/// Writes the database inside a backup to `dst`. Backups made before zipping were
/// introduced are plain SQLite files and are copied as they are.
pub fn unpack_to_file(src: &Path, dst: &Path) -> Result<(), String> {
    let mut magic = [0u8; 2];
    let is_zip = std::fs::File::open(src)
        .and_then(|mut f| f.read_exact(&mut magic).map(|_| magic == *b"PK"))
        .unwrap_or(false);
    if is_zip {
        unzip_file(src, dst)
    } else {
        std::fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string())
    }
}

/// What must be identical in the archive before anything is deleted.
#[derive(Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub sales: i64,
    pub total_hale: i64,
    pub items: i64,
    pub items_hale: i64,
    pub eet: i64,
    pub first_no: i64,
    pub last_no: i64,
    /// SHA-256 over every persisted accounting and fiscal field of `sales`,
    /// `sale_items`, and `eet_outbox` for the year (in `receipt_no` order).
    pub content_sha256: [u8; 32],
}

const IN_YEAR: &str = "substr(ts,1,10) BETWEEN ?1 || '-01-01' AND ?1 || '-12-31'";

fn hash_i64(h: &mut Sha256, v: i64) {
    h.update(v.to_le_bytes());
}

fn hash_opt_i64(h: &mut Sha256, v: Option<i64>) {
    match v {
        Some(n) => {
            h.update([1u8]);
            h.update(n.to_le_bytes());
        }
        None => h.update([0u8]),
    }
}

fn hash_str(h: &mut Sha256, s: &str) {
    h.update((s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}

fn hash_opt_str(h: &mut Sha256, v: Option<&str>) {
    match v {
        Some(s) => {
            h.update([1u8]);
            hash_str(h, s);
        }
        None => h.update([0u8]),
    }
}

/// Canonical SHA-256 per receipt (`receipt_no -> digest`) covering every persisted
/// accounting and fiscal field in `sales`, `sale_items`, and `eet_outbox` for `year`.
/// `include_storno_of` is `true` for whole-year archive comparisons and `false` when
/// checking surviving live rows after `remove_archived_year` cleared same-year `storno_of`.
fn sale_records_of_year(
    conn: &Connection,
    year: i32,
    include_storno_of: bool,
) -> DbResult<std::collections::BTreeMap<i64, [u8; 32]>> {
    let y = year.to_string();
    let mut hashers: std::collections::BTreeMap<i64, Sha256> = std::collections::BTreeMap::new();

    {
        let mut stmt = conn.prepare(&format!(
            "SELECT receipt_no, ts, payment_method, total_hale, \
                    zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale, \
                    buyer_ico, buyer_dic, is_storno, kh_section, pok_code, storno_of, \
                    checkout_id, buyer_name, buyer_address, storno_reason, cash_given_hale, \
                    is_qr, refund_account, received_hale, vat_basic_rate, vat_reduced_rate, \
                    request_fingerprint, qr_vs, storno_of_archived, seller_json \
             FROM sales WHERE {IN_YEAR} ORDER BY receipt_no ASC, id ASC"
        ))?;
        let mut rows = stmt.query([&y])?;
        while let Some(r) = rows.next()? {
            let receipt_no: i64 = r.get(0)?;
            let mut h = Sha256::new();
            h.update(b"sale:v1\0");
            hash_i64(&mut h, receipt_no);
            hash_str(&mut h, &r.get::<_, String>(1)?);
            hash_str(&mut h, &r.get::<_, String>(2)?);
            hash_i64(&mut h, r.get(3)?);
            hash_i64(&mut h, r.get(4)?);
            hash_i64(&mut h, r.get(5)?);
            hash_i64(&mut h, r.get(6)?);
            hash_i64(&mut h, r.get(7)?);
            hash_i64(&mut h, r.get(8)?);
            hash_opt_str(&mut h, r.get::<_, Option<String>>(9)?.as_deref());
            hash_opt_str(&mut h, r.get::<_, Option<String>>(10)?.as_deref());
            hash_i64(&mut h, r.get(11)?);
            hash_str(&mut h, &r.get::<_, String>(12)?);
            hash_opt_str(&mut h, r.get::<_, Option<String>>(13)?.as_deref());
            if include_storno_of {
                hash_opt_i64(&mut h, r.get(14)?);
            }
            hash_opt_str(&mut h, r.get::<_, Option<String>>(15)?.as_deref());
            hash_opt_str(&mut h, r.get::<_, Option<String>>(16)?.as_deref());
            hash_opt_str(&mut h, r.get::<_, Option<String>>(17)?.as_deref());
            hash_opt_str(&mut h, r.get::<_, Option<String>>(18)?.as_deref());
            hash_opt_i64(&mut h, r.get(19)?);
            hash_i64(&mut h, r.get(20)?);
            hash_opt_str(&mut h, r.get::<_, Option<String>>(21)?.as_deref());
            hash_opt_i64(&mut h, r.get(22)?);
            hash_opt_i64(&mut h, r.get(23)?);
            hash_opt_i64(&mut h, r.get(24)?);
            hash_opt_str(&mut h, r.get::<_, Option<String>>(25)?.as_deref());
            hash_opt_i64(&mut h, r.get(26)?);
            hash_opt_i64(&mut h, r.get(27)?);
            hash_opt_str(&mut h, r.get::<_, Option<String>>(28)?.as_deref());
            h.update(b"items:\0");
            hashers.insert(receipt_no, h);
        }
    }

    {
        let mut stmt = conn.prepare(&format!(
            "SELECT s.receipt_no, i.position, i.label, i.vat_rate, i.qty, i.line_hale, \
                    i.orig_item_id, i.recycling_fee_hale, i.discount_hale, i.discount_label, \
                    i.zaklad_hale, i.dph_hale, i.is_addon \
             FROM sale_items i \
             JOIN sales s ON s.id = i.sale_id \
             WHERE {IN_YEAR} \
             ORDER BY s.receipt_no ASC, i.id ASC",
            IN_YEAR = "substr(s.ts,1,10) BETWEEN ?1 || '-01-01' AND ?1 || '-12-31'"
        ))?;
        let mut rows = stmt.query([&y])?;
        while let Some(r) = rows.next()? {
            let receipt_no: i64 = r.get(0)?;
            if let Some(h) = hashers.get_mut(&receipt_no) {
                h.update(b"item\0");
                hash_i64(h, r.get(1)?);
                hash_str(h, &r.get::<_, String>(2)?);
                hash_i64(h, r.get(3)?);
                hash_i64(h, r.get(4)?);
                hash_i64(h, r.get(5)?);
                hash_opt_i64(h, r.get(6)?);
                hash_i64(h, r.get(7)?);
                hash_i64(h, r.get(8)?);
                hash_str(h, &r.get::<_, String>(9)?);
                hash_opt_i64(h, r.get(10)?);
                hash_opt_i64(h, r.get(11)?);
                hash_i64(h, r.get(12)?);
            }
        }
    }

    for h in hashers.values_mut() {
        h.update(b"eet:\0");
    }

    {
        let mut stmt = conn.prepare(&format!(
            "SELECT s.receipt_no, o.message_uuid, o.status, o.attempts, o.last_error, \
                    o.pok_code, o.sent_at, o.created_at, o.eic, o.evidencni_jednotka, \
                    o.pokladni_zarizeni, o.resolved_at, o.resolution_note \
             FROM eet_outbox o \
             JOIN sales s ON s.id = o.sale_id \
             WHERE {IN_YEAR} \
             ORDER BY s.receipt_no ASC, o.id ASC",
            IN_YEAR = "substr(s.ts,1,10) BETWEEN ?1 || '-01-01' AND ?1 || '-12-31'"
        ))?;
        let mut rows = stmt.query([&y])?;
        while let Some(r) = rows.next()? {
            let receipt_no: i64 = r.get(0)?;
            if let Some(h) = hashers.get_mut(&receipt_no) {
                h.update(b"outbox\0");
                hash_str(h, &r.get::<_, String>(1)?);
                hash_str(h, &r.get::<_, String>(2)?);
                hash_i64(h, r.get(3)?);
                hash_opt_str(h, r.get::<_, Option<String>>(4)?.as_deref());
                hash_opt_str(h, r.get::<_, Option<String>>(5)?.as_deref());
                hash_opt_str(h, r.get::<_, Option<String>>(6)?.as_deref());
                hash_str(h, &r.get::<_, String>(7)?);
                hash_opt_str(h, r.get::<_, Option<String>>(8)?.as_deref());
                hash_opt_str(h, r.get::<_, Option<String>>(9)?.as_deref());
                hash_opt_str(h, r.get::<_, Option<String>>(10)?.as_deref());
                hash_opt_str(h, r.get::<_, Option<String>>(11)?.as_deref());
                hash_opt_str(h, r.get::<_, Option<String>>(12)?.as_deref());
            }
        }
    }

    Ok(hashers
        .into_iter()
        .map(|(no, h)| (no, h.finalize().into()))
        .collect())
}

fn year_content_digest(conn: &Connection, year: i32, include_storno_of: bool) -> DbResult<[u8; 32]> {
    let records = sale_records_of_year(conn, year, include_storno_of)?;
    let mut h = Sha256::new();
    h.update(b"year:v1\0");
    hash_i64(&mut h, year as i64);
    hash_i64(&mut h, records.len() as i64);
    for (no, digest) in records {
        hash_i64(&mut h, no);
        h.update(digest);
    }
    Ok(h.finalize().into())
}

fn fingerprint(conn: &Connection, year: i32) -> DbResult<Fingerprint> {
    let y = year.to_string();
    let ids = format!("SELECT id FROM sales WHERE {IN_YEAR}");
    let two = |sql: String| conn.query_row(&sql, [&y], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)));
    let (sales, total_hale) = two(format!("SELECT COUNT(*), COALESCE(SUM(total_hale),0) FROM sales WHERE {IN_YEAR}"))?;
    let (items, items_hale) = two(format!("SELECT COUNT(*), COALESCE(SUM(line_hale),0) FROM sale_items WHERE sale_id IN ({ids})"))?;
    let (eet, _) = two(format!("SELECT COUNT(*), 0 FROM eet_outbox WHERE sale_id IN ({ids})"))?;
    let (first_no, last_no) = two(format!("SELECT COALESCE(MIN(receipt_no),0), COALESCE(MAX(receipt_no),0) FROM sales WHERE {IN_YEAR}"))?;
    let content_sha256 = year_content_digest(conn, year, true)?;
    Ok(Fingerprint { sales, total_hale, items, items_hale, eet, first_no, last_no, content_sha256 })
}

/// Years old enough to move. Counted from the newest sale as well as from the
/// clock, so a PC with a wrong date cannot archive recent sales. A year with a
/// receipt still waiting for the tax office stays, and so does a year whose storno
/// reverses a receipt of an older year that is still live; cross-year refunds in
/// newer live years have their `storno_of` preserved in `storno_of_archived` when
/// the old year is removed (P1-3).
pub fn years_to_archive(conn: &Connection, this_year: i32) -> DbResult<Vec<i32>> {
    let mut out = Vec::new();
    for year in candidate_years(conn, this_year)? {
        if unconfirmed(conn, year)?.0 == 0 && storno_waits_for(conn, year)?.is_none() {
            out.push(year);
        }
    }
    Ok(out)
}

/// A year that is old enough but cannot move yet: receipts the tax office has not
/// confirmed, or a storno still reversing a receipt of the older live year
/// `waits_for_year`. `oldest_created_at` is the oldest of the unconfirmed receipts.
#[derive(Debug, PartialEq, Eq)]
pub struct ArchiveBlocker {
    pub year: i32,
    pub unconfirmed: i64,
    pub oldest_created_at: Option<String>,
    pub waits_for_year: Option<i32>,
}

pub fn archive_blockers(conn: &Connection, this_year: i32) -> DbResult<Vec<ArchiveBlocker>> {
    let mut out = Vec::new();
    for year in candidate_years(conn, this_year)? {
        let (unconfirmed, oldest_created_at) = unconfirmed(conn, year)?;
        let waits_for_year = storno_waits_for(conn, year)?;
        if unconfirmed > 0 || waits_for_year.is_some() {
            out.push(ArchiveBlocker { year, unconfirmed, oldest_created_at, waits_for_year });
        }
    }
    Ok(out)
}

/// The oldest live year that a storno of `year` reverses a receipt of. The archive copy
/// of `year` would hold that storno without its receipt and fail the foreign-key check.
fn storno_waits_for(conn: &Connection, year: i32) -> DbResult<Option<i32>> {
    let older: Option<String> = conn.query_row(
        &format!(
            "SELECT MIN(substr(ts,1,4)) FROM sales \
             WHERE receipt_no IN (SELECT storno_of FROM sales WHERE storno_of IS NOT NULL AND {IN_YEAR}) \
             AND substr(ts,1,4) < ?1"
        ),
        [year.to_string()],
        |r| r.get(0),
    )?;
    Ok(older.and_then(|y| y.parse().ok()))
}

/// Old enough by the clock and by the newest sale, before the EET check. Both ends
/// and each step use the `idx_sales_day` index on the calendar date: one lookup per
/// year that has sales, never a scan of the whole table.
fn candidate_years(conn: &Connection, this_year: i32) -> DbResult<Vec<i32>> {
    let year_of = |day: &str| day.get(..4).and_then(|y| y.parse::<i32>().ok());
    let newest: Option<String> = conn
        .query_row(
            "SELECT substr(ts,1,10) FROM sales ORDER BY substr(ts,1,10) DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(newest) = newest.as_deref().and_then(year_of) else { return Ok(Vec::new()) };
    let cutoff = this_year.min(newest) - LIVE_YEARS_BACK;
    let mut years = Vec::new();
    let mut lower = String::from("0000-01-01");
    loop {
        let next: Option<String> = conn
            .query_row(
                "SELECT substr(ts,1,10) FROM sales WHERE substr(ts,1,10) >= ?1 ORDER BY substr(ts,1,10) ASC LIMIT 1",
                [&lower],
                |r| r.get(0),
            )
            .optional()?;
        let Some(year) = next.as_deref().and_then(year_of) else { break };
        if year >= cutoff {
            break;
        }
        years.push(year);
        lower = format!("{:04}-01-01", year + 1);
    }
    Ok(years)
}

/// Receipts of `year` that are not yet confirmed. Only `sent` (accepted) and
/// `resolved` (support closed a permanent rejection, kept with its note) count as
/// settled; `pending`, `retry`, `waiting_for_cert` and `failed` block the archive.
/// The open states are listed rather than written as `NOT IN`, so the status index
/// can be used; the CHECK constraint limits `status` to these six values.
fn unconfirmed(conn: &Connection, year: i32) -> DbResult<(i64, Option<String>)> {
    Ok(conn.query_row(
        &format!(
            "SELECT COUNT(*), MIN(created_at) FROM eet_outbox \
             WHERE status IN ('pending','retry','waiting_for_cert','failed') AND sale_id IN (SELECT id FROM sales WHERE {IN_YEAR})"
        ),
        [year.to_string()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// Archive file names of one mode, oldest first: by year, then by version number.
/// Versions are compared as numbers, so `_10` comes after `_9`.
pub fn archive_files(dir: &Path, mode: &str) -> Vec<String> {
    let mut versions: Vec<(i32, u32, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let (year, version) = parse_archive_name(&name, mode)?;
            Some((year, version, name))
        })
        .collect();
    versions.sort();
    versions.into_iter().map(|(_, _, name)| name).collect()
}

/// `archive_{mode}_{year}.db.zip` is version 1; `archive_{mode}_{year}_{n}.db.zip`
/// is version n (n >= 2). Anything else is not an archive of this mode.
pub fn parse_archive_name(name: &str, mode: &str) -> Option<(i32, u32)> {
    let rest = name.strip_prefix(&format!("archive_{mode}_"))?.strip_suffix(".db.zip")?;
    let (year, version) = match rest.split_once('_') {
        Some((year, n)) => {
            let version = n
                .bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| n.parse::<u32>().ok())
                .flatten()
                .filter(|v| *v >= 2)?;
            (year, version)
        }
        None => (rest, 1),
    };
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((year.parse().ok()?, version))
}

/// The archive file holding `year` for this mode: its newest version.
pub fn newest_archive_for_year(dir: &Path, mode: &str, year: i32) -> Option<String> {
    archive_files(dir, mode)
        .into_iter()
        .rfind(|n| parse_archive_name(n, mode).is_some_and(|(y, _)| y == year))
}

/// Months ("YYYY-MM") in the same verified archives used by exports.
pub fn archived_months(live: &Connection, dir: &Path, mode: &str) -> Vec<String> {
    let mut years: Vec<i32> = archive_files(dir, mode)
        .iter()
        .filter_map(|n| parse_archive_name(n, mode).map(|(y, _)| y))
        .collect();
    years.sort_unstable();
    years.dedup();
    let mut months = Vec::new();
    for year in years {
        let found = match db::get_meta(live, &deleting_meta_key(year)).map_err(|e| e.to_string()) {
            Ok(Some(in_progress)) => {
                with_deleting_archive(live, dir, year, mode, &in_progress, months_with_sales)
                    .map(|(m, _)| Some(m))
            }
            Ok(None) => with_completed_archive(live, dir, mode, year, months_with_sales),
            Err(e) => Err(e),
        };
        match found {
            Ok(Some(found)) => months.extend(found),
            Ok(None) => {}
            Err(e) => tracing::warn!("archiv roku {year} nelze přečíst: {e}"),
        }
    }
    months
}

/// Months ("YYYY-MM") with sales in this database.
pub fn months_with_sales(conn: &Connection) -> DbResult<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT substr(ts,1,7) FROM sales ORDER BY 1")?;
    let months = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(months
        .into_iter()
        .filter(|m| {
            m.len() == 7
                && m.as_bytes().get(4) == Some(&b'-')
                && m.get(..4).is_some_and(|y| y.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect())
}

/// Unpack an archive into a temporary database, run `f` on it, clean up. The
/// copy is brought up to the current schema first, because an archive keeps
/// the columns of the version that wrote it.
fn with_archive<T>(path: &Path, f: impl FnOnce(&Connection) -> DbResult<T>) -> Result<T, String> {
    with_checked_archive(path, None, f)
}

fn with_checked_archive<T>(
    path: &Path,
    expected_sha: Option<&str>,
    f: impl FnOnce(&Connection) -> DbResult<T>,
) -> Result<T, String> {
    let zip = std::fs::read(path).map_err(|e| e.to_string())?;
    if expected_sha.is_some_and(|expected| hex::encode(Sha256::digest(&zip)) != expected) {
        return Err("kontrolní součet archivu nesouhlasí".into());
    }
    let data = unzip_bytes(&zip)?;
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("archive");
    let tmp = path.with_file_name(format!("{stem}.{}.reading", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    let result = Connection::open(&tmp)
        .map_err(|e| e.to_string())
        .and_then(|c| {
            db::migrate(&c).map_err(|e| e.to_string())?;
            f(&c).map_err(|e| e.to_string())
        });
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(format!("{}-wal", tmp.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp.display()));
    result
}

fn deleting_meta_key(year: i32) -> String {
    format!("archive_deleting_year_{year}")
}

/// SHA-256 of the zip named by `deleting_meta_key`. Markers written before it existed have none.
fn deleting_sha_key(year: i32) -> String {
    format!("archive_deleting_sha256_{year}")
}

fn completed_meta_key(year: i32) -> String {
    format!("archive_completed_year_{year}")
}

fn completed_sha_key(year: i32) -> String {
    format!("archive_completed_sha256_{year}")
}

/// A later live receipt must be reconciled before replacing an already completed year.
pub(crate) fn require_unarchived_year(live: &Connection, year: i32) -> Result<(), String> {
    if db::get_meta(live, &completed_meta_key(year)).map_err(|e| e.to_string())?.is_some() {
        return Err(format!("rok {year} už má ověřený archiv a obsahuje živé účtenky — kontaktujte technika"));
    }
    Ok(())
}

/// Archives completed before their name was recorded keep their previous selection rule.
fn with_completed_archive<T>(
    live: &Connection,
    dir: &Path,
    mode: &str,
    year: i32,
    f: impl FnOnce(&Connection) -> DbResult<T>,
) -> Result<Option<T>, String> {
    let Some(name) = db::get_meta(live, &completed_meta_key(year)).map_err(|e| e.to_string())? else {
        return newest_archive_for_year(dir, mode, year)
            .map(|name| with_archive(&dir.join(name), f))
            .transpose();
    };
    if parse_archive_name(&name, mode).map(|(y, _)| y) != Some(year) {
        return Err(format!("ověřený archiv roku {year} nepatří k tomuto roku a režimu"));
    }
    let expected = db::get_meta(live, &completed_sha_key(year))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("ověřený archiv roku {year} nemá uložený kontrolní součet"))?;
    with_checked_archive(&dir.join(name), Some(&expected), f)
        .map(Some)
        .map_err(|e| format!("ověřený archiv roku {year} nelze přečíst: {e}"))
}

/// Run an accountant export for a month, from the archive when the month has
/// already left the live database OR while a verified batched delete of that
/// year is in progress / was interrupted (so exports never omit already-deleted
/// rows and never serve an unverified or tampered archive).
pub fn with_month<T>(
    live: &Connection,
    dir: &Path,
    mode: &str,
    year: i32,
    month: u8,
    f: impl Fn(&Connection) -> DbResult<T>,
) -> Result<T, String> {
    if !live.is_autocommit() {
        return with_month_snapshot(live, dir, mode, year, month, f);
    }
    // Keep the marker, sales, line items and EET rows in one view while the
    // archive worker commits deletes in separate transactions.
    let snapshot = live.unchecked_transaction().map_err(|e| e.to_string())?;
    with_month_snapshot(&snapshot, dir, mode, year, month, f)
}

fn with_month_snapshot<T>(
    live: &Connection,
    dir: &Path,
    mode: &str,
    year: i32,
    month: u8,
    f: impl Fn(&Connection) -> DbResult<T>,
) -> Result<T, String> {
    if let Some(in_progress) = db::get_meta(live, &deleting_meta_key(year)).map_err(|e| e.to_string())? {
        return with_deleting_archive(live, dir, year, mode, &in_progress, f).map(|(value, _)| value);
    }
    let month_string = format!("{year:04}-{month:02}");
    let has_sales = |conn: &Connection| -> DbResult<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sales WHERE substr(ts,1,10) BETWEEN ?1 || '-01' AND ?1 || '-31')",
            [&month_string],
            |r| r.get(0),
        )?)
    };
    if has_sales(live).map_err(|e| e.to_string())? {
        if db::get_meta(live, &completed_meta_key(year)).map_err(|e| e.to_string())?.is_some()
            && with_completed_archive(live, dir, mode, year, has_sales)? == Some(true)
        {
            return Err(format!("měsíc {month_string} obsahuje živé i archivované účtenky — kontaktujte technika"));
        }
    } else if let Some(value) = with_completed_archive(live, dir, mode, year, &f)? {
        return Ok(value);
    }
    f(live).map_err(|e| e.to_string())
}

/// A verified yearly archive file, waiting for `remove_archived_year`. `expected` is
/// what the year held when the copy was taken.
pub struct BuiltArchive {
    pub path: PathBuf,
    expected: Fingerprint,
    sha256: String,
}

/// First half of moving a year out. Copies `source` and keeps only `year` in the
/// copy, then writes the zip and reads it back. `source` is only read, so this can
/// run on a read-only connection while checkout keeps writing to the live database.
pub fn build_archive(source: &Connection, dir: &Path, mode: &str, year: i32) -> Result<BuiltArchive, String> {
    let err = |e: rusqlite::Error| e.to_string();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;

    // The copy is a consistent snapshot, so its fingerprint is what the live year held.
    let tmp = dir.join(format!("archive_building_{year}_{}.db", uuid::Uuid::new_v4().simple()));
    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(format!("{}-wal", self.0.display()));
            let _ = std::fs::remove_file(format!("{}-shm", self.0.display()));
        }
    }
    let _tmp_guard = RemoveOnDrop(tmp.clone());
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    source.execute_batch(&format!("VACUUM INTO '{escaped}'")).map_err(err)?;
    let (expected, plain) = {
        let copy = Connection::open(&tmp).map_err(err)?;
        let expected = fingerprint(&copy, year).map_err(|e| e.to_string())?;
        let others = format!("SELECT id FROM sales WHERE NOT (substr(ts,1,10) BETWEEN '{year}-01-01' AND '{year}-12-31')");
        copy.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF; PRAGMA journal_mode = DELETE;
             BEGIN;
             DELETE FROM eet_outbox WHERE sale_id IN ({others});
             DELETE FROM print_jobs WHERE sale_id IN ({others});
             DELETE FROM sale_items WHERE sale_id IN ({others});
             DELETE FROM sales WHERE id IN ({others});
             DELETE FROM eet_config; DELETE FROM ops_events;
             DELETE FROM app_meta WHERE key LIKE 'button_image_%';
             COMMIT;
             VACUUM;"
        ))
        .map_err(err)?;
        if copy.prepare("PRAGMA foreign_key_check").map_err(err)?.exists([]).map_err(err)? {
            return Err(format!("archiv roku {year} porušuje cizí klíče — nic se nesmazalo"));
        }
        let check: String = copy.query_row("PRAGMA quick_check", [], |r| r.get(0)).map_err(err)?;
        if check != "ok" || fingerprint(&copy, year).map_err(|e| e.to_string())? != expected {
            return Err(format!("archiv roku {year} nesouhlasí s databází — nic se nesmazalo"));
        }
        drop(copy);
        let plain = std::fs::read(&tmp).map_err(|e| e.to_string())?;
        (expected, plain)
    };
    drop(_tmp_guard);

    // An existing archive is never overwritten.
    let mut target = dir.join(format!("archive_{mode}_{year}.db.zip"));
    let mut n = 1;
    let existing_sha = loop {
        if !target.exists() {
            break None;
        }
        // Hashed before the check: a file that changes afterwards no longer matches.
        let sha = crate::cloud::sha256_file(&target)?;
        if with_checked_archive(&target, Some(&sha), |c| fingerprint(c, year)).is_ok_and(|f| f == expected) {
            break Some(sha);
        }
        n += 1;
        target = dir.join(format!("archive_{mode}_{year}_{n}.db.zip"));
    };
    let sha256 = if let Some(sha) = existing_sha {
        sha
    } else {
        let part = target.with_extension("part");
        let zipped = zip_bytes(&format!("pos_{year}.db"), &plain)?;
        let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        file.write_all(&zipped).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
        drop(file);
        let written = std::fs::read(&part).map_err(|e| e.to_string())?;
        if unzip_bytes(&written)? != plain {
            return Err(format!("zip roku {year} se nepodařilo ověřit — nic se nesmazalo"));
        }
        std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
        hex::encode(Sha256::digest(&written))
    };
    Ok(BuiltArchive { path: target, expected, sha256 })
}

/// Maximum sales deleted per short SQLite `IMMEDIATE` transaction so archiving
/// an old year never holds the shared SQLite write lock long enough to stall
/// Core's checkout.
const ARCHIVE_DELETE_BATCH: i64 = 200;

fn delete_year_in_batches(
    live: &mut Connection,
    year: i32,
    archive_name: &str,
    sha256: &str,
    last_receipt_no: i64,
) -> Result<(), String> {
    let err = |e: rusqlite::Error| e.to_string();
    let y = year.to_string();
    // Delete newest IDs first so any same-year storno is removed before the
    // receipt it references; Step 2 also clears same-year `storno_of` before
    // batch deletion starts so out-of-order replays never hit FK errors either.
    let batch_ids_sql = format!("SELECT id FROM sales WHERE {IN_YEAR} AND receipt_no <= ?2 ORDER BY id DESC LIMIT ?3");
    loop {
        let tx = live
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let name_key = deleting_meta_key(year);
        let sha_key = deleting_sha_key(year);
        let name = db::get_meta(&tx, &name_key).map_err(|e| e.to_string())?;
        let sha = db::get_meta(&tx, &sha_key).map_err(|e| e.to_string())?;
        if name.as_deref() != Some(archive_name) || sha.as_deref() != Some(sha256) {
            let completed_name = db::get_meta(&tx, &completed_meta_key(year)).map_err(|e| e.to_string())?;
            let completed_sha = db::get_meta(&tx, &completed_sha_key(year)).map_err(|e| e.to_string())?;
            if name.is_none() && sha.is_none() && completed_name.as_deref() == Some(archive_name)
                && completed_sha.as_deref() == Some(sha256)
            {
                return Ok(());
            }
            return Err(format!("rozpracovaný archiv roku {year} se mezitím změnil — další účtenky se nesmazaly"));
        }
        let ids: Vec<i64> = {
            let mut stmt = tx.prepare(&batch_ids_sql).map_err(err)?;
            let mapped = stmt
                .query_map(rusqlite::params![&y, last_receipt_no, ARCHIVE_DELETE_BATCH], |r| r.get(0))
                .map_err(err)?;
            mapped.collect::<Result<Vec<_>, _>>().map_err(err)?
        };
        if ids.is_empty() {
            // A new receipt can be issued by Core between the worker's batches.
            let remaining: bool = tx.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM sales WHERE {IN_YEAR})"),
                [&y], |r| r.get(0),
            ).map_err(err)?;
            if remaining {
                return Err(format!("v roce {year} přibyly účtenky po ověření archivu — zůstaly v pokladně"));
            }
            // Commit the source used by exports in the same transaction that removes the marker.
            db::set_meta(&tx, &completed_meta_key(year), archive_name).map_err(|e| e.to_string())?;
            db::set_meta(&tx, &completed_sha_key(year), sha256).map_err(|e| e.to_string())?;
            tx.execute(
                "DELETE FROM app_meta WHERE key IN (?1, ?2)",
                rusqlite::params![name_key, sha_key],
            )
            .map_err(err)?;
            tx.commit().map_err(err)?;
            break;
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let params: Vec<&dyn rusqlite::ToSql> =
            ids.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        for table_col in [
            ("print_jobs", "sale_id"),
            ("eet_outbox", "sale_id"),
            ("sale_items", "sale_id"),
            ("sales", "id"),
        ] {
            let sql = format!(
                "DELETE FROM {} WHERE {} IN ({placeholders})",
                table_col.0, table_col.1
            );
            tx.execute(&sql, params.as_slice()).map_err(err)?;
        }
        tx.commit().map_err(err)?;
    }
    Ok(())
}

/// Checks whether every surviving live receipt of `year` exists in `candidate`
/// with identical persisted accounting and fiscal fields (all `sales`, `sale_items`,
/// and `eet_outbox` columns; `sales.storno_of` is excluded because `remove_archived_year`
/// intentionally clears same-year `storno_of` on live rows before batch deletion).
fn remaining_live_matches_source(
    remaining: &std::collections::BTreeMap<i64, [u8; 32]>,
    source: &std::collections::BTreeMap<i64, [u8; 32]>,
) -> bool {
    remaining
        .iter()
        .all(|(receipt_no, digest)| source.get(receipt_no) == Some(digest))
}

/// Checks the zip named in the marker of `year` before anything is deleted or
/// exported. Every failure is an error, because a zip that is missing, tampered,
/// or lacks a recorded SHA-256 (legacy marker) cannot establish completeness
/// across already-deleted batches and must never delete live rows or serve
/// unverified exports.
fn with_deleting_archive<T>(
    live: &Connection,
    archive_dir: &Path,
    year: i32,
    mode: &str,
    name: &str,
    f: impl FnOnce(&Connection) -> DbResult<T>,
) -> Result<(T, VerifiedDeletion), String> {
    let refuse = |why: String| format!("archiv roku {year} ({name}) {why} — nic se nesmazalo");
    if parse_archive_name(name, mode).map(|(y, _)| y) != Some(year) {
        return Err(refuse("nepatří k tomuto roku a režimu".into()));
    }
    let path = archive_dir.join(name);
    if !path.is_file() {
        return Err(refuse("chybí".into()));
    }
    let Some(recorded) = db::get_meta(live, &deleting_sha_key(year)).map_err(|e| e.to_string())? else {
        return Err(refuse(format!(
            "nemá uložený kontrolní součet SHA-256 ze starší verze a nelze ověřit úplnost již smazaných dávek \
             (obnovte archiv v Nastavení -> Pro technika z ověřené zálohy pos_pre_archive_{mode}_{year}.db.zip)"
        )));
    };
    if recorded.trim().is_empty() {
        return Err(refuse("má prázdný kontrolní součet SHA-256".into()));
    }
    let remaining = sale_records_of_year(live, year, false).map_err(|e| e.to_string())?;
    let (value, last_receipt_no) = with_checked_archive(&path, Some(&recorded), |c| {
        let check: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if check != "ok" {
            return Err(db::DbError::Invalid("archiv je poškozený".into()));
        }
        let archived = sale_records_of_year(c, year, false)?;
        if !remaining_live_matches_source(&remaining, &archived) {
            return Err(db::DbError::Invalid("archiv neobsahuje shodné všechny zbylé účtenky roku".into()));
        }
        let last_receipt_no = archived.last_key_value().map_or(0, |(&no, _)| no);
        Ok((f(c)?, last_receipt_no))
    })
    .map_err(|e| refuse(format!("nejde ověřit nebo přečíst: {e}")))?;
    Ok((value, VerifiedDeletion { sha256: recorded, last_receipt_no }))
}

struct VerifiedDeletion {
    sha256: String,
    last_receipt_no: i64,
}

/// If a previous batched delete of `year` was interrupted mid-way, finish deleting the
/// remaining live rows. The marked zip is verified first (including its recorded
/// SHA-256 and full accounting/fiscal row parity); a failed check returns an error
/// with no row deleted, preserving live rows and recovery metadata.
pub fn resume_interrupted_delete(
    live: &mut Connection,
    archive_dir: &Path,
    year: i32,
    mode: &str,
) -> Result<bool, String> {
    let Some(name) = db::get_meta(live, &deleting_meta_key(year)).map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    let (_, verified) = with_deleting_archive(live, archive_dir, year, mode, &name, |_| Ok(()))?;
    delete_year_in_batches(live, year, &name, &verified.sha256, verified.last_receipt_no)?;
    Ok(true)
}

/// Locate a pre-archive backup created before yearly archival of `year` (`pos_pre_archive_{mode}_{year}.db.zip`
/// or the legacy uncompressed `.db` format).
pub fn find_pre_archive_backup(backup_dir: &Path, mode: &str, year: i32) -> Option<PathBuf> {
    for ext in ["db.zip", "db"] {
        let p = backup_dir.join(format!("pos_pre_archive_{mode}_{year}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Unpack a local backup (`.db.zip` or plain `.db`) to a temp file, verify
/// `PRAGMA quick_check == "ok"`, migrate to the current schema, run `f`, and clean up.
fn with_backup<T>(path: &Path, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("backup");
    let tmp = path.with_file_name(format!("{stem}.{}.recovering", uuid::Uuid::new_v4().simple()));
    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(format!("{}-wal", self.0.display()));
            let _ = std::fs::remove_file(format!("{}-shm", self.0.display()));
        }
    }
    let _guard = RemoveOnDrop(tmp.clone());
    unpack_to_file(path, &tmp)?;
    let conn = Connection::open(&tmp).map_err(|e| e.to_string())?;
    let qc: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if qc != "ok" {
        return Err(format!("záloha je poškozená (quick_check={qc})"));
    }
    db::migrate(&conn).map_err(|e| e.to_string())?;
    f(&conn)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct InterruptedArchive {
    pub year: i32,
    pub archive_name: String,
    pub has_sha256: bool,
    pub live_sales_remaining: i64,
    pub error: Option<String>,
    pub pre_archive_backup: Option<String>,
    pub pre_archive_verified: bool,
    pub pre_archive_sales: Option<i64>,
    pub can_recover_from_pre_archive: bool,
    pub instruction: String,
}

fn interrupted_years(live: &Connection) -> DbResult<Vec<(i32, String)>> {
    let mut stmt = live.prepare(
        "SELECT key, value FROM app_meta WHERE key LIKE 'archive_deleting_year_%' ORDER BY key ASC",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for (key, value) in rows {
        if let Some(year) = key
            .strip_prefix("archive_deleting_year_")
            .and_then(|y| (y.len() == 4 && y.bytes().all(|b| b.is_ascii_digit())).then(|| y.parse::<i32>().ok()).flatten())
        {
            out.push((year, value));
        }
    }
    out.sort_by_key(|(y, _)| *y);
    Ok(out)
}

/// Years that still carry an `archive_deleting_year_<year>` marker, even if the
/// last non-empty delete batch already emptied `sales` for that year.
pub fn interrupted_archive_years(live: &Connection) -> DbResult<Vec<i32>> {
    Ok(interrupted_years(live)?.into_iter().map(|(y, _)| y).collect())
}

/// Inspect any interrupted yearly archive markers in `live`, including legacy
/// markers without a recorded SHA-256, and check whether a verified pre-archive
/// backup is available for explicit recovery.
pub fn inspect_interrupted_archives(
    live: &Connection,
    backup_dir: &Path,
    mode: &str,
) -> Result<Vec<InterruptedArchive>, String> {
    let archive_dir = backup_dir.join("archive");
    let marked = interrupted_years(live).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (year, archive_name) in marked {
        let has_sha256 = db::get_meta(live, &deleting_sha_key(year))
            .map_err(|e| e.to_string())?
            .is_some_and(|s| !s.trim().is_empty());
        let remaining = sale_records_of_year(live, year, false).map_err(|e| e.to_string())?;
        let live_sales_remaining = remaining.len() as i64;
        let error = with_deleting_archive(live, &archive_dir, year, mode, &archive_name, |_| Ok(())).err();

        let pre_path = find_pre_archive_backup(backup_dir, mode, year);
        let pre_archive_backup = pre_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string());
        let mut pre_archive_verified = false;
        let mut pre_archive_sales = None;
        let mut pre_err: Option<String> = None;

        if let Some(ref p) = pre_path {
            match with_backup(p, |c| {
                let recs = sale_records_of_year(c, year, false).map_err(|e| e.to_string())?;
                if recs.is_empty() {
                    return Err(format!("záloha neobsahuje žádné účtenky roku {year}"));
                }
                if unconfirmed(c, year).map_err(|e| e.to_string())?.0 > 0 {
                    return Err(format!("záloha má nepotvrzené EET účtenky roku {year}"));
                }
                if !remaining_live_matches_source(&remaining, &recs) {
                    return Err(format!(
                        "záloha neodpovídá zbývajícím živým účtenkám roku {year}"
                    ));
                }
                Ok(recs.len() as i64)
            }) {
                Ok(count) => {
                    pre_archive_verified = true;
                    pre_archive_sales = Some(count);
                }
                Err(e) => {
                    pre_err = Some(e);
                }
            }
        }

        let can_recover_from_pre_archive = pre_archive_verified;
        let instruction = if let Some(ref backup_name) = pre_archive_backup {
            if pre_archive_verified {
                format!(
                    "K dispozici je ověřená předarchivační záloha {backup_name} ({} účtenek). \
                     Obnovení vytvoří nebo ověří kompletní archiv roku {year} a bezpečně dokončí přerušenou archivaci.",
                    pre_archive_sales.unwrap_or(0)
                )
            } else {
                format!(
                    "Předarchivační zálohu {backup_name} nelze použít ({}). \
                     Živé účtenky a značky zůstaly zachovány. Nahrajte ověřenou zálohu z doby před archivací roku {year} nebo obnovte zálohu v části Zálohy.",
                    pre_err.as_deref().unwrap_or("neplatná záloha")
                )
            }
        } else {
            format!(
                "Chybí ověřená předarchivační záloha pos_pre_archive_{mode}_{year}.db.zip. \
                 Živé účtenky a značky zůstaly zachovány, aby se nic neztratilo. \
                 Zkopírujte zálohu z doby před archivací do složky backups/ nebo obnovte databázi v části Zálohy."
            )
        };

        out.push(InterruptedArchive {
            year,
            archive_name,
            has_sha256,
            live_sales_remaining,
            error,
            pre_archive_backup,
            pre_archive_verified,
            pre_archive_sales,
            can_recover_from_pre_archive,
            instruction,
        });
    }
    Ok(out)
}

/// Stage 1 of explicit recovery (read-only on `live`, safe to run on a snapshot
/// without holding `state.db` across disk I/O): verifies `pos_pre_archive_{mode}_{year}`
/// against every surviving live row across all persisted accounting and fiscal
/// fields and builds or re-verifies a complete archive zip (never overwriting
/// an existing file).
pub fn stage_interrupted_archive_recovery(
    live: &Connection,
    backup_dir: &Path,
    mode: &str,
    year: i32,
) -> Result<BuiltArchive, String> {
    let Some(_marker) = db::get_meta(live, &deleting_meta_key(year)).map_err(|e| e.to_string())? else {
        return Err(format!("rok {year} nemá rozpracovanou archivaci k obnovení"));
    };
    let Some(pre_path) = find_pre_archive_backup(backup_dir, mode, year) else {
        return Err(format!(
            "chybí ověřená předarchivační záloha pos_pre_archive_{mode}_{year}.db.zip — nic se nesmazalo"
        ));
    };
    let remaining = sale_records_of_year(live, year, false).map_err(|e| e.to_string())?;
    let archive_dir = backup_dir.join("archive");

    with_backup(&pre_path, |backup_conn| {
        let recs = sale_records_of_year(backup_conn, year, false).map_err(|e| e.to_string())?;
        if recs.is_empty() {
            return Err(format!(
                "předarchivační záloha neobsahuje žádné účtenky roku {year} — nic se nesmazalo"
            ));
        }
        if unconfirmed(backup_conn, year).map_err(|e| e.to_string())?.0 > 0 {
            return Err(format!(
                "předarchivační záloha obsahuje nepotvrzené EET účtenky roku {year} — nic se nesmazalo"
            ));
        }
        if !remaining_live_matches_source(&remaining, &recs) {
            return Err(format!(
                "předarchivační záloha neodpovídá zbývajícím živým účtenkám roku {year} — nic se nesmazalo"
            ));
        }
        build_archive(backup_conn, &archive_dir, mode, year)
    })
}

/// Stage 2 of explicit recovery: re-verifies the staged archive zip and every
/// surviving live row under the write connection, atomically pins the verified
/// archive name and SHA-256, and finishes the bounded batched delete.
pub fn commit_interrupted_archive_recovery(
    live: &mut Connection,
    archive_dir: &Path,
    mode: &str,
    year: i32,
    built: &BuiltArchive,
) -> Result<String, String> {
    let err = |e: rusqlite::Error| e.to_string();
    let Some(marker) = db::get_meta(live, &deleting_meta_key(year)).map_err(|e| e.to_string())? else {
        return Err(format!("rok {year} nemá rozpracovanou archivaci k obnovení"));
    };
    let marker_sha = db::get_meta(live, &deleting_sha_key(year)).map_err(|e| e.to_string())?;
    let remaining = sale_records_of_year(live, year, false).map_err(|e| e.to_string())?;
    let archived = with_checked_archive(&built.path, Some(&built.sha256), |c| sale_records_of_year(c, year, false))
        .map_err(|e| format!("obnovený archiv roku {year} nejde ověřit ({e}) — nic se nesmazalo"))?;
    if !remaining_live_matches_source(&remaining, &archived) {
        return Err(format!(
            "živé účtenky roku {year} se během obnovy změnily — nic se nesmazalo"
        ));
    }
    let archive_name = built
        .path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let floor = db::get_meta(live, "receipt_no_floor")
        .map_err(|e| e.to_string())?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(built.expected.last_no);
    let y = year.to_string();

    {
        let tx = live
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        if db::get_meta(&tx, &deleting_meta_key(year)).map_err(|e| e.to_string())?.as_deref() != Some(&marker)
            || db::get_meta(&tx, &deleting_sha_key(year)).map_err(|e| e.to_string())? != marker_sha
        {
            return Err(format!("rozpracovaný archiv roku {year} se během obnovy změnil — nic se nesmazalo"));
        }
        db::set_meta(&tx, "receipt_no_floor", &floor.to_string()).map_err(|e| e.to_string())?;
        db::set_meta(&tx, &deleting_meta_key(year), &archive_name).map_err(|e| e.to_string())?;
        db::set_meta(&tx, &deleting_sha_key(year), &built.sha256).map_err(|e| e.to_string())?;
        tx.execute(
            &format!(
                "UPDATE sales \
                    SET storno_of_archived = storno_of, \
                        storno_of = NULL \
                  WHERE storno_of IN (SELECT receipt_no FROM sales WHERE {IN_YEAR} AND receipt_no <= ?2) \
                    AND NOT ({IN_YEAR})"
            ),
            rusqlite::params![&y, built.expected.last_no],
        )
        .map_err(err)?;
        tx.execute(
            &format!("UPDATE sales SET storno_of = NULL WHERE ({IN_YEAR}) AND receipt_no <= ?2 AND storno_of IS NOT NULL"),
            rusqlite::params![&y, built.expected.last_no],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
    }

    let (_, verified) = with_deleting_archive(live, archive_dir, year, mode, &archive_name, |_| Ok(()))?;
    delete_year_in_batches(live, year, &archive_name, &verified.sha256, verified.last_receipt_no)?;
    Ok(archive_name)
}

/// Explicit recovery for an interrupted yearly archive (both stages on one connection).
#[cfg(test)]
pub fn recover_interrupted_archive(
    live: &mut Connection,
    backup_dir: &Path,
    mode: &str,
    year: i32,
) -> Result<String, String> {
    let built = stage_interrupted_archive_recovery(live, backup_dir, mode, year)?;
    commit_interrupted_archive_recovery(live, &backup_dir.join("archive"), mode, year, &built)
}

/// Second half. Removes `year` from `live`, but only while it still holds exactly
/// what `built` was taken from. Uses bounded short write transactions so a large
/// archived year never holds SQLite's shared write lock long enough to block
/// concurrent POS checkouts.
pub fn remove_archived_year(live: &mut Connection, year: i32, built: &BuiltArchive) -> Result<(), String> {
    let err = |e: rusqlite::Error| e.to_string();
    if !built.path.is_file() {
        return Err(format!("archiv roku {year} chybí — nic se nesmazalo"));
    }
    if crate::cloud::sha256_file(&built.path)? != built.sha256 {
        return Err(format!("archiv roku {year} se od ověření změnil — nic se nesmazalo"));
    }
    let archive_name = built
        .path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let expected = &built.expected;
    // 1. Read-only verification before taking any write lock.
    if fingerprint(live, year).map_err(|e| e.to_string())? != *expected {
        return Err(format!("rok {year} se během archivace změnil — nic se nesmazalo"));
    }
    let floor = db::get_meta(live, "receipt_no_floor")
        .map_err(|e| e.to_string())?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(expected.last_no);
    let y = year.to_string();

    // 2. Persist receipt_no_floor, mark the verified archive as authoritative
    //    for exports during deletion, and detach cross-year storno pointers in
    //    one short write transaction BEFORE deleting any rows.
    {
        let tx = live
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        require_unarchived_year(&tx, year)?;
        if db::get_meta(&tx, &deleting_meta_key(year)).map_err(|e| e.to_string())?.is_some() {
            return Err(format!("archivace roku {year} už probíhá — nic se nesmazalo"));
        }
        db::set_meta(&tx, "receipt_no_floor", &floor.to_string())
            .map_err(|e| e.to_string())?;
        db::set_meta(&tx, &deleting_meta_key(year), &archive_name)
            .map_err(|e| e.to_string())?;
        db::set_meta(&tx, &deleting_sha_key(year), &built.sha256).map_err(|e| e.to_string())?;
        tx.execute(
            &format!(
                "UPDATE sales \
                    SET storno_of_archived = storno_of, \
                        storno_of = NULL \
                  WHERE storno_of IN (SELECT receipt_no FROM sales WHERE {IN_YEAR} AND receipt_no <= ?2) \
                    AND NOT ({IN_YEAR})"
            ),
            rusqlite::params![&y, expected.last_no],
        )
        .map_err(err)?;
        // Also detach same-year storno_of pointers (the verified archive zip
        // already holds the full unmodified year) so deleting across batches
        // can never trip FOREIGN KEY (storno_of) REFERENCES sales(receipt_no).
        tx.execute(
            &format!("UPDATE sales SET storno_of = NULL WHERE ({IN_YEAR}) AND receipt_no <= ?2 AND storno_of IS NOT NULL"),
            rusqlite::params![&y, expected.last_no],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
    }

    // 3. Delete archived rows in bounded batches (<= ARCHIVE_DELETE_BATCH sales
    //    per IMMEDIATE transaction) and clear the in-progress marker when done.
    delete_year_in_batches(live, year, &archive_name, &built.sha256, expected.last_no)
}

/// Both halves on one connection, for tests and for callers that already hold the lock.
/// Freed pages are reused by later sales, so no VACUUM is run on the live database.
#[cfg(test)]
pub fn archive_year(live: &mut Connection, dir: &Path, mode: &str, year: i32) -> Result<PathBuf, String> {
    let built = build_archive(live, dir, mode, year)?;
    remove_archived_year(live, year, &built)?;
    Ok(built.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop(years: &[i32]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        for (i, year) in years.iter().enumerate() {
            let no = i as i64 + 1;
            conn.execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (?1,?1,?2,'cash',1000)",
                rusqlite::params![no, format!("{year}-06-15T12:00:00+02:00")],
            )
            .unwrap();
            conn.execute("INSERT INTO sale_items(sale_id,position,label,vat_rate,line_hale) VALUES (?1,1,'Tričko',21,1000)", [no]).unwrap();
            conn.execute("INSERT INTO eet_outbox(message_uuid,sale_id,status,next_retry_at,created_at) VALUES (?1,?2,'sent','x','x')",
                rusqlite::params![format!("u{no}"), no]).unwrap();
        }
        conn
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pos_archive_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn keeps_three_years_and_ignores_a_clock_that_runs_ahead() {
        let conn = shop(&[2027, 2028, 2029, 2030]);
        assert_eq!(years_to_archive(&conn, 2030).unwrap(), vec![2027]);
        assert_eq!(years_to_archive(&conn, 2090).unwrap(), vec![2027]);
        conn.execute("UPDATE eet_outbox SET status='retry' WHERE sale_id=1", []).unwrap();
        assert!(years_to_archive(&conn, 2030).unwrap().is_empty(), "unsent receipts stay");
    }

    #[test]
    fn a_year_moves_into_a_zip_and_can_still_be_read() {
        let mut conn = shop(&[2027, 2027, 2030]);
        let d = dir("move");
        let path = archive_year(&mut conn, &d, "production", 2027).unwrap();
        assert_eq!(fingerprint(&conn, 2027).unwrap().sales, 0);
        assert_eq!(fingerprint(&conn, 2030).unwrap().sales, 1);
        assert_eq!(with_archive(&path, |c| fingerprint(c, 2027)).unwrap().total_hale, 2000);
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        assert_eq!(with_month(&conn, &d, "production", 2027, 6, count).unwrap(), 2);
        assert_eq!(db::next_receipt_no(&conn).unwrap(), 4);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_existing_archive_is_never_overwritten() {
        let d = dir("keep");
        let first = archive_year(&mut shop(&[2027, 2030]), &d, "production", 2027).unwrap();
        let before = std::fs::read(&first).unwrap();
        let second = archive_year(&mut shop(&[2027, 2027, 2030]), &d, "production", 2027).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_resolved_receipt_moves_with_its_disposition() {
        let mut conn = shop(&[2027, 2030]);
        conn.execute("UPDATE eet_outbox SET status='failed' WHERE sale_id=1", []).unwrap();
        assert!(years_to_archive(&conn, 2030).unwrap().is_empty(), "a permanent rejection blocks until resolved");
        conn.execute(
            "UPDATE eet_outbox SET status='resolved', resolved_at='2028-01-02T00:00:00Z', resolution_note='podpora uzavřela' WHERE sale_id=1",
            [],
        )
        .unwrap();
        assert_eq!(years_to_archive(&conn, 2030).unwrap(), vec![2027]);

        let d = dir("resolved");
        let path = archive_year(&mut conn, &d, "production", 2027).unwrap();
        let row = with_archive(&path, |c| {
            Ok(c.query_row("SELECT status, resolution_note FROM eet_outbox", [], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?)
        })
        .unwrap();
        assert_eq!(row, ("resolved".to_string(), "podpora uzavřela".to_string()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unconfirmed_receipts_of_any_open_state_block_and_are_reported() {
        for status in ["pending", "retry", "waiting_for_cert", "failed"] {
            let conn = shop(&[2027, 2030]);
            conn.execute("UPDATE eet_outbox SET status=?1 WHERE sale_id=1", [status]).unwrap();
            assert!(years_to_archive(&conn, 2030).unwrap().is_empty(), "{status} must block");
            assert_eq!(
                archive_blockers(&conn, 2030).unwrap(),
                vec![ArchiveBlocker { year: 2027, unconfirmed: 1, oldest_created_at: Some("x".into()), waits_for_year: None }],
                "{status} is reported with its year, count and age"
            );
        }
        let conn = shop(&[2027, 2030]);
        assert!(archive_blockers(&conn, 2030).unwrap().is_empty());
    }

    #[test]
    fn fingerprint_detects_an_add_on_flag_change() {
        let conn = shop(&[2027, 2030]);
        let before = fingerprint(&conn, 2027).unwrap();
        conn.execute("UPDATE sale_items SET is_addon = 1 WHERE sale_id = 1", []).unwrap();
        assert_ne!(fingerprint(&conn, 2027).unwrap(), before);
    }

    #[test]
    fn a_year_with_add_on_lines_archives_and_matches() {
        let mut conn = shop(&[2027, 2030]);
        conn.execute("UPDATE sale_items SET is_addon = 1 WHERE sale_id = 1", []).unwrap();
        let d = dir("addon_lines");
        let path = archive_year(&mut conn, &d, "production", 2027).unwrap();
        assert_eq!(with_archive(&path, |c| fingerprint(c, 2027)).unwrap().sales, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn archive_copy_drops_out_of_year_print_jobs_and_has_no_dangling_keys() {
        let mut conn = shop(&[2027, 2030]);
        conn.execute(
            "INSERT INTO print_jobs (sale_id, receipt_no, kind, status, created_at, updated_at) \
             VALUES (2, 2, 'receipt', 'printed', 'x', 'x')",
            [],
        )
        .unwrap();
        let d = dir("print_jobs");
        let path = archive_year(&mut conn, &d, "production", 2027).unwrap();
        let (jobs, violations) = with_archive(&path, |c| {
            let jobs: i64 = c.query_row("SELECT COUNT(*) FROM print_jobs", [], |r| r.get(0))?;
            let mut stmt = c.prepare("PRAGMA foreign_key_check")?;
            let violations = stmt.query_map([], |_| Ok(()))?.count();
            Ok((jobs, violations))
        })
        .unwrap();
        assert_eq!(jobs, 0, "the 2030 print job belongs to another year's copy");
        assert_eq!(violations, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn archive_refuses_a_copy_with_foreign_key_violations_before_deleting() {
        let mut conn = shop(&[2027, 2030]);
        conn.execute("UPDATE sales SET storno_of = 2 WHERE id = 1", []).unwrap();
        let d = dir("fk_violation");
        let before = fingerprint(&conn, 2027).unwrap();
        assert!(archive_year(&mut conn, &d, "production", 2027).is_err());
        assert_eq!(fingerprint(&conn, 2027).unwrap(), before, "nothing was deleted");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_zipped_file_unpacks_to_the_same_bytes_and_plain_databases_pass_through() {
        let d = dir("zipfile");
        std::fs::create_dir_all(&d).unwrap();
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(d.join("in.db"), &data).unwrap();
        zip_file("pos.db", &d.join("in.db"), &d.join("out.zip")).unwrap();
        unpack_to_file(&d.join("out.zip"), &d.join("back.db")).unwrap();
        assert_eq!(std::fs::read(d.join("back.db")).unwrap(), data);

        std::fs::write(d.join("plain.db"), b"SQLite format 3\0 raw").unwrap();
        unpack_to_file(&d.join("plain.db"), &d.join("plain_copy.db")).unwrap();
        assert_eq!(std::fs::read(d.join("plain_copy.db")).unwrap(), b"SQLite format 3\0 raw");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn june_2027(n: u32) -> Vec<String> {
        (1..=n).map(|d| format!("2027-06-{d:02}T10:00:00+02:00")).collect()
    }

    fn write_archive(dir: &Path, name: &str, sale_ts: &[String], before_v18: bool) {
        std::fs::create_dir_all(dir).unwrap();
        let tmp = dir.join(format!("{name}.plain"));
        let _ = std::fs::remove_file(&tmp);
        {
            let conn = Connection::open(&tmp).unwrap();
            db::migrate(&conn).unwrap();
            for (i, ts) in sale_ts.iter().enumerate() {
                let no = i as i64 + 1;
                conn.execute(
                    "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (?1,?1,?2,'cash',1000)",
                    rusqlite::params![no, ts],
                )
                .unwrap();
            }
            if before_v18 {
                conn.execute_batch(
                    "ALTER TABLE sales DROP COLUMN vat_basic_rate;
                     ALTER TABLE sales DROP COLUMN vat_reduced_rate;
                     PRAGMA user_version = 17;",
                )
                .unwrap();
            }
            conn.pragma_update(None, "journal_mode", "DELETE").unwrap();
        }
        let plain = std::fs::read(&tmp).unwrap();
        std::fs::remove_file(&tmp).unwrap();
        std::fs::write(dir.join(name), zip_bytes("pos.db", &plain).unwrap()).unwrap();
    }

    #[test]
    fn archive_names_parse_and_sort_by_version_number() {
        assert_eq!(parse_archive_name("archive_production_2027.db.zip", "production"), Some((2027, 1)));
        assert_eq!(parse_archive_name("archive_production_2027_10.db.zip", "production"), Some((2027, 10)));
        assert_eq!(parse_archive_name("archive_production_2027_1.db.zip", "production"), None);
        assert_eq!(parse_archive_name("archive_production_2027_x.db.zip", "production"), None);
        assert_eq!(parse_archive_name("archive_production_20271.db.zip", "production"), None);
        assert_eq!(parse_archive_name("archive_playground_2027.db.zip", "production"), None);
        assert_eq!(parse_archive_name("archive_production_2027.db.zip.part", "production"), None);

        let d = dir("names");
        std::fs::create_dir_all(&d).unwrap();
        for name in [
            "archive_production_2027_10.db.zip",
            "archive_production_2027_9.db.zip",
            "archive_production_2027.db.zip",
            "archive_production_2027_2.db.zip",
            "archive_production_2026.db.zip",
            "archive_playground_2027_20.db.zip",
            "archive_building.db",
        ] {
            std::fs::write(d.join(name), b"").unwrap();
        }
        assert_eq!(
            archive_files(&d, "production"),
            vec![
                "archive_production_2026.db.zip",
                "archive_production_2027.db.zip",
                "archive_production_2027_2.db.zip",
                "archive_production_2027_9.db.zip",
                "archive_production_2027_10.db.zip",
            ]
        );
        assert_eq!(
            newest_archive_for_year(&d, "production", 2027).as_deref(),
            Some("archive_production_2027_10.db.zip")
        );
        assert_eq!(newest_archive_for_year(&d, "production", 2028), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn with_month_reads_the_newest_numbered_version_of_a_year() {
        let d = dir("newest");
        write_archive(&d, "archive_production_2027.db.zip", &june_2027(1), false);
        write_archive(&d, "archive_production_2027_2.db.zip", &june_2027(2), false);
        write_archive(&d, "archive_production_2027_9.db.zip", &june_2027(9), false);
        write_archive(&d, "archive_production_2027_10.db.zip", &june_2027(10), false);
        let live = shop(&[2030]);
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        assert_eq!(with_month(&live, &d, "production", 2027, 6, count).unwrap(), 10);
        assert_eq!(archived_months(&live, &d, "production"), vec!["2027-06".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_archive_from_before_v18_is_read_with_the_current_columns() {
        let d = dir("old");
        write_archive(&d, "archive_production_2022.db.zip", &["2022-06-15T10:00:00+02:00".to_string()], true);
        let live = shop(&[2030]);
        let rates = |c: &Connection| {
            Ok(c.query_row("SELECT COUNT(*), COUNT(vat_basic_rate) FROM sales", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?)
        };
        assert_eq!(with_month(&live, &d, "production", 2022, 6, rates).unwrap(), (1, 0));
        assert_eq!(archived_months(&live, &d, "production"), vec!["2022-06".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_month_still_in_the_live_database_is_not_read_from_the_archive() {
        let d = dir("live_first");
        write_archive(&d, "archive_production_2027.db.zip", &june_2027(3), false);
        let live = shop(&[2027]);
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        assert_eq!(with_month(&live, &d, "production", 2027, 6, count).unwrap(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn candidate_years_match_a_plain_scan_for_gappy_history() {
        let conn = shop(&[2019, 2024, 2025, 2027, 2027, 2030]);
        let plain = |this_year: i32| -> Vec<i32> {
            let cutoff = this_year.min(2030) - LIVE_YEARS_BACK;
            [2019, 2024, 2025, 2027, 2030].into_iter().filter(|y| *y < cutoff).collect()
        };
        for this_year in [2024, 2026, 2030, 2090] {
            assert_eq!(candidate_years(&conn, this_year).unwrap(), plain(this_year), "clock {this_year}");
        }
        assert!(candidate_years(&shop(&[]), 2030).unwrap().is_empty());
    }

    #[test]
    fn a_year_that_changes_after_its_copy_is_not_removed() {
        let mut live = shop(&[2027, 2030]);
        let d = dir("late_change");
        let built = build_archive(&live, &d, "production", 2027).unwrap();
        live.execute(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (9,9,'2027-07-01T10:00:00+02:00','cash',500)",
            [],
        )
        .unwrap();
        let err = remove_archived_year(&mut live, 2027, &built).unwrap_err();
        assert!(err.contains("nic se nesmazalo"), "{err}");
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 2, "nothing was deleted");
        assert!(built.path.is_file());

        let built = build_archive(&live, &d, "production", 2027).unwrap();
        remove_archived_year(&mut live, 2027, &built).unwrap();
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_failed_copy_leaves_the_live_database_as_it_was() {
        let live = shop(&[2027, 2030]);
        let blocker = std::env::temp_dir().join(format!("pos_archive_blocker_{}", std::process::id()));
        std::fs::write(&blocker, b"a file, not a folder").unwrap();
        assert!(build_archive(&live, &blocker.join("archive"), "production", 2027).is_err());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 1);
        let _ = std::fs::remove_file(&blocker);
    }

    #[test]
    fn an_archive_built_from_a_snapshot_matches_the_live_year() {
        let d = dir("snapshot_file");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("pos.db");
        let mut live = db::open(&path).unwrap();
        db::migrate(&live).unwrap();
        for (i, year) in [2027, 2027, 2030].into_iter().enumerate() {
            let no = i as i64 + 1;
            live.execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (?1,?1,?2,'cash',1000)",
                rusqlite::params![no, format!("{year}-06-15T12:00:00+02:00")],
            )
            .unwrap();
        }
        let snapshot = db::open_read_only(&path).unwrap();
        let built = build_archive(&snapshot, &d.join("archive"), "production", 2027).unwrap();
        drop(snapshot);
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 2, "the copy does not touch the live file");
        remove_archived_year(&mut live, 2027, &built).unwrap();
        assert_eq!(with_archive(&built.path, |c| fingerprint(c, 2027)).unwrap().sales, 2);
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `days` calendar days from `start` with `per_day` receipts each, half cash and a
    /// third card, all confirmed. Returns the number of receipts.
    fn seed_days(conn: &Connection, start: &str, first_id: i64, days: i64, per_day: i64) -> i64 {
        let last_id = first_id + days * per_day - 1;
        conn.execute_batch("BEGIN").unwrap();
        conn.execute(
            "WITH RECURSIVE k(i) AS (SELECT ?2 UNION ALL SELECT i + 1 FROM k WHERE i < ?3)
             INSERT INTO sales (id, receipt_no, ts, payment_method, total_hale)
             SELECT i, i,
                    strftime('%Y-%m-%d', ?1, '+' || ((i - ?2) / ?4) || ' days') || printf('T%02d:%02d:00+01:00', 8 + i % 10, i % 60),
                    CASE WHEN i % 3 = 0 THEN 'card' ELSE 'cash' END,
                    10000 + (i % 7) * 1000
             FROM k",
            rusqlite::params![start, first_id, last_id, per_day],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sale_items (sale_id, position, label, vat_rate, qty, line_hale)
             SELECT id, 1, 'Zboží', 21, 1, total_hale FROM sales WHERE id BETWEEN ?1 AND ?2",
            rusqlite::params![first_id, last_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, created_at)
             SELECT 'u' || id, id, 'sent', 1, ts, ts FROM sales WHERE id BETWEEN ?1 AND ?2",
            rusqlite::params![first_id, last_id],
        )
        .unwrap();
        conn.execute_batch("COMMIT").unwrap();
        days * per_day
    }

    fn checkout_input(n: i64) -> crate::db::SaleInput {
        crate::db::SaleInput {
            items: vec![crate::db::SaleItemInput {
                position: 1,
                label: "Test".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: 12_000,
                recycling_fee_hale: 0,
                orig_item_id: None,
                ..Default::default()
            }],
            payment_method: (if n % 3 == 0 { "card" } else { "cash" }).into(),
            buyer_ico: None,
            buyer_dic: None,
            buyer_name: None,
            buyer_address: None,
            storno_reason: None,
            refund_account: None,
            cash_given_hale: None,
            is_storno: false,
            storno_of: None,
            checkout_id: None,
            ..Default::default()
        }
    }

    fn percentile(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() {
            return 0.0;
        }
        sorted[((sorted.len() - 1) as f64 * p).round() as usize]
    }

    /// Runs the register's checkout in a loop while the yearly archive and a monthly
    /// export run in parallel, with the same locking as the app: one mutex around the
    /// live connection, and exports on their own read-only connection. The last year
    /// gets a late sale between its copy and its removal, which must make the removal
    /// refuse and leave the year in the live database.
    fn checkout_during_maintenance(history_days: i64, recent_days: i64, per_day: i64) {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        let today = crate::db::prague_now();
        let this_year = today.year();
        let recent_end = today.date() - time::Duration::days(1);
        let recent_export_year = recent_end.year();
        let recent_export_month = recent_end.month() as u8;
        let recent_start = (today.date() - time::Duration::days(recent_days))
            .format(&time::macros::format_description!("[year]-[month]-[day]"))
            .unwrap();
        let d = dir("checkout_maintenance");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("pos.db");
        let conn = db::open(&path).unwrap();
        db::migrate(&conn).unwrap();
        let history = seed_days(&conn, "2021-01-01", 1, history_days, per_day);
        let recent = seed_days(&conn, &recent_start, history + 1, recent_days, per_day);
        let live = Mutex::new(conn);
        let holds: Mutex<Vec<(&'static str, f64, f64)>> = Mutex::new(Vec::new());
        let checkouts: Mutex<(Vec<f64>, Vec<f64>)> = Mutex::new((Vec::new(), Vec::new()));
        let exports: Mutex<Vec<f64>> = Mutex::new(Vec::new());
        let builds: Mutex<Vec<f64>> = Mutex::new(Vec::new());
        let removed: Mutex<Vec<(i32, i64)>> = Mutex::new(Vec::new());
        let refused: Mutex<Option<(i32, i64, String)>> = Mutex::new(None);
        let rates = crate::config::VatRates { basic: 21, reduced: 12, exempt: 0 };
        let (started, maintenance_on, done, stop) = (AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false));
        let checkout_count = std::sync::atomic::AtomicI64::new(0);

        // A panicking thread sets both flags so its siblings stop instead of waiting on it.
        struct HaltOnPanic<'a>(&'a AtomicBool, &'a AtomicBool);
        impl Drop for HaltOnPanic<'_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.store(true, SeqCst);
                    self.1.store(true, SeqCst);
                }
            }
        }

        // Waits for the lock like a checkout does, and records how long it waited and held it.
        fn locked<R>(
            live: &Mutex<Connection>,
            holds: &Mutex<Vec<(&'static str, f64, f64)>>,
            label: &'static str,
            f: impl FnOnce(&mut Connection) -> R,
        ) -> R {
            let asked = Instant::now();
            let mut guard = live.lock().unwrap();
            let waited = asked.elapsed().as_secs_f64() * 1000.0;
            let got = Instant::now();
            let out = f(&mut guard);
            let held = got.elapsed().as_secs_f64() * 1000.0;
            drop(guard);
            holds.lock().unwrap().push((label, waited, held));
            out
        }

        std::thread::scope(|s| {
            s.spawn(|| {
                let _halt = HaltOnPanic(&stop, &done);
                let mut n = 0i64;
                while !stop.load(SeqCst) {
                    let during = maintenance_on.load(SeqCst);
                    let asked = Instant::now();
                    {
                        let mut guard = live.lock().unwrap();
                        let sale = crate::db::commit_sale(&mut guard, &checkout_input(n), &rates);
                        assert!(sale.is_ok(), "checkout failed: {:?}", sale.err());
                    }
                    let ms = asked.elapsed().as_secs_f64() * 1000.0;
                    let mut buckets = checkouts.lock().unwrap();
                    if during { buckets.1.push(ms) } else { buckets.0.push(ms) }
                    drop(buckets);
                    n += 1;
                    checkout_count.store(n, SeqCst);
                    std::thread::sleep(Duration::from_millis(3));
                }
            });

            s.spawn(|| {
                let _halt = HaltOnPanic(&stop, &done);
                std::thread::sleep(Duration::from_millis(1500));
                started.store(true, SeqCst);
                maintenance_on.store(true, SeqCst);
                let years = locked(&live, &holds, "pick years", |c| years_to_archive(c, this_year)).unwrap();
                for (i, &year) in years.iter().enumerate() {
                    let t = Instant::now();
                    let snapshot = db::open_read_only(&path).unwrap();
                    db::verified_backup_to(&snapshot, &d.join("backups"), &format!("pre_archive_production_{year}")).unwrap();
                    let built = build_archive(&snapshot, &d.join("archive"), "production", year).unwrap();
                    drop(snapshot);
                    builds.lock().unwrap().push(t.elapsed().as_secs_f64() * 1000.0);
                    let copied = built.expected.sales;
                    if i + 1 == years.len() {
                        locked(&live, &holds, "late sale", |c| {
                            c.execute(
                                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) \
                                 VALUES ((SELECT MAX(id)+1 FROM sales),(SELECT MAX(receipt_no)+1 FROM sales),?1,'cash',500)",
                                [format!("{year}-02-15T10:00:00+01:00")],
                            )
                            .unwrap();
                        });
                        let outcome = locked(&live, &holds, "remove (refused)", |c| remove_archived_year(c, year, &built));
                        *refused.lock().unwrap() = Some((year, copied, outcome.err().unwrap_or_default()));
                    } else {
                        locked(&live, &holds, "remove", |c| remove_archived_year(c, year, &built)).unwrap();
                        removed.lock().unwrap().push((year, copied));
                    }
                }
                maintenance_on.store(false, SeqCst);
                done.store(true, SeqCst);
                std::thread::sleep(Duration::from_millis(800));
                stop.store(true, SeqCst);
            });

            s.spawn(|| {
                let _halt = HaltOnPanic(&stop, &done);
                while !started.load(SeqCst) {
                    if stop.load(SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                loop {
                    let t = Instant::now();
                    let snapshot = db::open_read_only(&path).unwrap();
                    with_month(&snapshot, &d.join("archive"), "production", 2021, 1, |c| crate::mailer::build_prehled_dph_csv(c, 2021, 1)).unwrap();
                    with_month(&snapshot, &d.join("archive"), "production", recent_export_year, recent_export_month, |c| {
                        crate::mailer::build_ucetni_doklady_csv(c, recent_export_year, recent_export_month, false)
                    })
                    .unwrap();
                    drop(snapshot);
                    exports.lock().unwrap().push(t.elapsed().as_secs_f64() * 1000.0);
                    if done.load(SeqCst) {
                        break;
                    }
                }
            });
        });

        let (mut idle, mut busy) = checkouts.into_inner().unwrap();
        idle.sort_by(|a, b| a.partial_cmp(b).unwrap());
        busy.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "checkout latency, idle: n={} p50 {:.2} ms p95 {:.2} ms p99 {:.2} ms",
            idle.len(), percentile(&idle, 0.50), percentile(&idle, 0.95), percentile(&idle, 0.99)
        );
        println!(
            "checkout latency, during archive+export: n={} p50 {:.2} ms p95 {:.2} ms p99 {:.2} ms max {:.2} ms",
            busy.len(), percentile(&busy, 0.50), percentile(&busy, 0.95), percentile(&busy, 0.99), percentile(&busy, 1.0)
        );
        let mut hold_summary: std::collections::BTreeMap<&str, Vec<f64>> = Default::default();
        for (label, _, held) in holds.into_inner().unwrap() {
            hold_summary.entry(label).or_default().push(held);
        }
        for (label, mut held) in hold_summary {
            held.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("state.db held by \"{label}\": n={} max {:.2} ms", held.len(), percentile(&held, 1.0));
        }
        let mut exports = exports.into_inner().unwrap();
        exports.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("monthly export on a snapshot: n={} max {:.1} ms (no lock)", exports.len(), percentile(&exports, 1.0));
        let builds = builds.into_inner().unwrap();
        println!("copy + zip + read-back, outside the lock: {:.0} ms total", builds.iter().sum::<f64>());
        let (late_year, copied, refusal) = refused.into_inner().unwrap().expect("the last year was reached");
        println!("refused removal of {late_year}: {refusal}");
        assert!(refusal.contains("nic se nesmazalo"), "the late sale must refuse the removal: {refusal}");
        let removed = removed.into_inner().unwrap();
        let live = live.into_inner().unwrap();

        for &(year, sales) in &removed {
            assert_eq!(fingerprint(&live, year).unwrap().sales, 0, "{year} left the live file");
            let name = newest_archive_for_year(&d.join("archive"), "production", year).expect("archive exists");
            let archived = with_archive(&d.join("archive").join(name), |c| fingerprint(c, year)).unwrap();
            assert_eq!(archived.sales, sales);
        }
        assert_eq!(
            fingerprint(&live, late_year).unwrap().sales,
            copied + 1,
            "the refused year keeps its receipts and the late sale"
        );

        let checkouts_done = checkout_count.load(SeqCst);
        let live_total: i64 = live.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get(0)).unwrap();
        let archived_total: i64 = removed.iter().map(|&(_, sales)| sales).sum();
        assert_eq!(
            live_total + archived_total,
            history + recent + checkouts_done + 1,
            "no receipt was lost or duplicated"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn checkout_keeps_running_while_the_archive_and_an_export_run() {
        checkout_during_maintenance(60, 30, 300);
    }

    #[test]
    #[ignore = "three years at 300 receipts/day; run with --release --ignored --nocapture"]
    fn checkout_keeps_running_at_three_years_of_history() {
        checkout_during_maintenance(1095, 60, 300);
    }

    #[test]
    fn year_referenced_by_newer_year_storno_archives_cleanly_and_preserves_reference() {
        let mut conn = shop(&[2027, 2028, 2029, 2030]);
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        // Add a 2028 storno pointing to 2027 receipt #1 via storno_of.
        conn.execute(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale,is_storno,storno_of) VALUES (10,10,'2028-02-01T12:00:00+01:00','cash',-1000,1,1)",
            [],
        )
        .unwrap();
        assert_eq!(years_to_archive(&conn, 2030).unwrap(), vec![2027]);
        let d = dir("cross_year_storno");
        let path = archive_year(&mut conn, &d, "production", 2027).unwrap();
        assert_eq!(fingerprint(&conn, 2027).unwrap().sales, 0);
        assert_eq!(with_archive(&path, |c| fingerprint(c, 2027)).unwrap().sales, 1);
        let storno = db::get_sale(&conn, 10).unwrap().expect("2028 storno stays live");
        assert_eq!(storno.storno_of, Some(1), "original receipt_no preserved via storno_of_archived");
        let fk_errors: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk_errors, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn storno_of_a_still_live_older_year_waits_for_that_year_to_archive_first() {
        let mut conn = shop(&[2026, 2027, 2030]);
        conn.execute("UPDATE eet_outbox SET status='retry' WHERE sale_id=1", []).unwrap();
        conn.execute(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale,is_storno,storno_of) VALUES (10,10,'2027-02-01T12:00:00+01:00','cash',-1000,1,1)",
            [],
        )
        .unwrap();
        assert!(years_to_archive(&conn, 2030).unwrap().is_empty());
        assert_eq!(
            archive_blockers(&conn, 2030).unwrap(),
            vec![
                ArchiveBlocker { year: 2026, unconfirmed: 1, oldest_created_at: Some("x".into()), waits_for_year: None },
                ArchiveBlocker { year: 2027, unconfirmed: 0, oldest_created_at: None, waits_for_year: Some(2026) },
            ]
        );

        conn.execute("UPDATE eet_outbox SET status='sent' WHERE sale_id=1", []).unwrap();
        assert_eq!(years_to_archive(&conn, 2030).unwrap(), vec![2026]);
        let d = dir("storno_waits");
        archive_year(&mut conn, &d, "production", 2026).unwrap();
        assert_eq!(years_to_archive(&conn, 2030).unwrap(), vec![2027]);
        assert!(archive_blockers(&conn, 2030).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn batched_archive_delete_spans_multiple_batches_and_allows_interleaved_writes() {
        let d = dir("batched_archive");
        let db_path = d.join("pos.db");
        let mut live = db::open(&db_path).unwrap();
        db::migrate(&live).unwrap();
        // Insert 260 sales in 2027 (> ARCHIVE_DELETE_BATCH = 200) and 1 in 2030.
        for i in 1..=260_i64 {
            live.execute(
                "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (?1,'2027-06-01T10:00:00+02:00','cash',1000)",
                [i],
            )
            .unwrap();
        }
        live.execute(
            "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (300,'2030-01-15T10:00:00+01:00','cash',2000)",
            [],
        )
        .unwrap();

        let built = build_archive(&live, &d, "production", 2027).unwrap();

        // Simulate a brief write-lock stall from a second connection (Ops),
        // then verify a concurrent writer (Core checkout) succeeds once released
        // and batched remove_archived_year completes cleanly.
        let mut staller = db::open(&db_path).unwrap();
        let stalled_tx = staller.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let db_path_writer = db_path.clone();
        let writer = std::thread::spawn(move || {
            let mut c = db::open(&db_path_writer).unwrap();
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            tx.execute(
                "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (301,'2030-01-16T10:00:00+01:00','cash',3000)",
                [],
            )
            .unwrap();
            tx.commit().unwrap();
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        stalled_tx.commit().unwrap();
        writer.join().unwrap();

        remove_archived_year(&mut live, 2027, &built).unwrap();
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        assert_eq!(fingerprint(&live, 2030).unwrap().sales, 2);
        assert_eq!(
            db::get_meta(&live, "receipt_no_floor").unwrap().as_deref(),
            Some("260")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn interrupted_batched_archive_keeps_exports_complete_and_resumes_cleanly() {
        let d = dir("interrupted_archive_export");
        let db_path = d.join("pos.db");
        let mut live = db::open(&db_path).unwrap();
        db::migrate(&live).unwrap();
        for i in 1..=5_i64 {
            live.execute(
                "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (?1,'2027-06-10T10:00:00+02:00','cash',1000)",
                [i],
            )
            .unwrap();
        }
        let built = build_archive(&live, &d, "production", 2027).unwrap();
        let archive_name = built.path.file_name().unwrap().to_string_lossy().to_string();

        // Simulate Ops being killed mid-batch: marker + SHA-256 are set and 2 of 5 rows are deleted.
        db::set_meta(&live, &deleting_meta_key(2027), &archive_name).unwrap();
        db::set_meta(&live, &deleting_sha_key(2027), &built.sha256).unwrap();
        live.execute("DELETE FROM sales WHERE receipt_no IN (1, 2)", []).unwrap();

        // Accountant export for 2027-06 MUST read from the verified complete archive zip (5 rows, not 3!).
        let count = with_month(&live, &d, "production", 2027, 6, |c| {
            Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?)
        })
        .unwrap();
        assert_eq!(count, 5, "export during interrupted batched archive must not omit receipts");

        // Resuming finishes removing the remaining 3 rows and clears both markers.
        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").unwrap());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap(), None);
        assert_eq!(db::get_meta(&live, &deleting_sha_key(2027)).unwrap(), None);
        let count_after = with_month(&live, &d, "production", 2027, 6, |c| {
            Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?)
        })
        .unwrap();
        assert_eq!(count_after, 5);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A 2027 year of three receipts, archived, with the marker set and receipt 1 already
    /// deleted: the state an interrupted batched delete leaves behind.
    fn interrupted_2027(d: &Path, with_sha: bool) -> (Connection, String) {
        let live = shop(&[2027, 2027, 2027, 2030]);
        let built = build_archive(&live, d, "production", 2027).unwrap();
        let name = built.path.file_name().unwrap().to_string_lossy().to_string();
        db::set_meta(&live, &deleting_meta_key(2027), &name).unwrap();
        if with_sha {
            db::set_meta(&live, &deleting_sha_key(2027), &built.sha256).unwrap();
        }
        live.execute_batch(
            "DELETE FROM eet_outbox WHERE sale_id = 1; DELETE FROM sale_items WHERE sale_id = 1; DELETE FROM sales WHERE receipt_no = 1;",
        )
        .unwrap();
        (live, name)
    }

    fn assert_resume_refused(live: &mut Connection, d: &Path, mode: &str, name: &str, with_sha: bool) {
        let err = resume_interrupted_delete(live, d, 2027, mode).unwrap_err();
        assert!(err.contains("nic se nesmazalo"), "{err}");
        assert_eq!(fingerprint(live, 2027).unwrap().sales, 2, "no row was deleted");
        assert_eq!(db::get_meta(live, &deleting_meta_key(2027)).unwrap().as_deref(), Some(name));
        assert_eq!(db::get_meta(live, &deleting_sha_key(2027)).unwrap().is_some(), with_sha);
    }

    #[test]
    fn resume_refuses_a_truncated_zip_and_keeps_every_row() {
        for with_sha in [true, false] {
            let d = dir(&format!("resume_truncated_{with_sha}"));
            let (mut live, name) = interrupted_2027(&d, with_sha);
            let path = d.join(&name);
            let bytes = std::fs::read(&path).unwrap();
            std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
            assert_resume_refused(&mut live, &d, "production", &name, with_sha);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn resume_refuses_a_different_zip_under_the_same_name() {
        for with_sha in [true, false] {
            let d = dir(&format!("resume_replaced_{with_sha}"));
            let (mut live, name) = interrupted_2027(&d, with_sha);
            write_archive(&d, &name, &june_2027(1), false);
            assert_resume_refused(&mut live, &d, "production", &name, with_sha);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn resume_refuses_a_missing_zip_or_an_empty_marker() {
        for with_sha in [true, false] {
            let d = dir(&format!("resume_missing_{with_sha}"));
            let (mut live, name) = interrupted_2027(&d, with_sha);
            std::fs::remove_file(d.join(&name)).unwrap();
            assert_resume_refused(&mut live, &d, "production", &name, with_sha);
            let _ = std::fs::remove_dir_all(&d);
        }
        let d = dir("resume_empty_marker");
        let (mut live, _) = interrupted_2027(&d, false);
        db::set_meta(&live, &deleting_meta_key(2027), "").unwrap();
        assert_resume_refused(&mut live, &d, "production", "", false);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn resume_refuses_a_marker_naming_another_year_or_mode() {
        let d = dir("resume_other_name");
        let (mut live, name) = interrupted_2027(&d, true);
        let other_year = "archive_production_2028.db.zip";
        std::fs::copy(d.join(&name), d.join(other_year)).unwrap();
        db::set_meta(&live, &deleting_meta_key(2027), other_year).unwrap();
        assert_resume_refused(&mut live, &d, "production", other_year, true);
        db::set_meta(&live, &deleting_meta_key(2027), &name).unwrap();
        assert_resume_refused(&mut live, &d, "playground", &name, true);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_valid_verified_archive_finishes_the_delete_and_legacy_marker_without_sha_is_refused() {
        let d = dir("resume_valid_verified");
        let (mut live, _) = interrupted_2027(&d, true);
        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").unwrap());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap(), None);
        assert_eq!(db::get_meta(&live, &deleting_sha_key(2027)).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);

        // Even when surviving rows match the zip bit-for-bit, a legacy marker without
        // SHA-256 cannot establish completeness across already-deleted batches and
        // must refuse both deletion and export, preserving rows and metadata.
        let d = dir("resume_legacy_no_sha");
        let (mut live, name) = interrupted_2027(&d, false);
        assert_resume_refused(&mut live, &d, "production", &name, false);
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        let export_err = with_month(&live, &d, "production", 2027, 6, count).unwrap_err();
        assert!(export_err.contains("SHA-256"), "{export_err}");
        let _ = std::fs::remove_dir_all(&d);

        let d = dir("resume_no_marker");
        let mut live = shop(&[2027, 2030]);
        assert!(!resume_interrupted_delete(&mut live, &d, 2027, "production").unwrap());
    }

    /// Build a modified archive zip from `live`, applying `mutate_archive` to the
    /// copy before zipping, and return its SHA-256.
    fn write_mutated_archive(
        live: &Connection,
        archive_dir: &Path,
        name: &str,
        mutate_archive: impl FnOnce(&Connection),
    ) -> String {
        std::fs::create_dir_all(archive_dir).unwrap();
        let tmp = archive_dir.join(format!("{name}.mut.db"));
        let _ = std::fs::remove_file(&tmp);
        let escaped = tmp.to_string_lossy().replace('\'', "''");
        live.execute_batch(&format!("VACUUM INTO '{escaped}'")).unwrap();
        {
            let copy = Connection::open(&tmp).unwrap();
            copy.execute_batch("PRAGMA journal_mode = DELETE;").unwrap();
            mutate_archive(&copy);
            assert_eq!(
                copy.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)).unwrap(),
                "ok"
            );
        }
        let plain = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        let zipped = zip_bytes("pos.db", &plain).unwrap();
        let sha = hex::encode(Sha256::digest(&zipped));
        std::fs::write(archive_dir.join(name), &zipped).unwrap();
        sha
    }

    #[test]
    fn mutated_vat_items_identifiers_or_eet_are_rejected_even_when_totals_and_sha_match() {
        let cases: Vec<(&str, Box<dyn Fn(&Connection)>)> = vec![
            (
                "vat_rate_changed",
                Box::new(|c| {
                    c.execute(
                        "UPDATE sales SET zaklad21_hale=0, dph21_hale=0, zaklad12_hale=10804, dph12_hale=1296 WHERE receipt_no=1",
                        [],
                    )
                    .unwrap();
                }),
            ),
            (
                "item_details_changed",
                Box::new(|c| {
                    c.execute(
                        "UPDATE sale_items SET label='Jiné zboží', vat_rate=12 WHERE sale_id=1",
                        [],
                    )
                    .unwrap();
                }),
            ),
            (
                "receipt_identifier_changed",
                Box::new(|c| {
                    c.execute(
                        "UPDATE sales SET checkout_id='other-checkout', buyer_ico='99999999' WHERE receipt_no=1",
                        [],
                    )
                    .unwrap();
                }),
            ),
            (
                "eet_record_changed",
                Box::new(|c| {
                    c.execute(
                        "UPDATE sales SET pok_code='POK-OTHER' WHERE receipt_no=1",
                        [],
                    )
                    .unwrap();
                    c.execute(
                        "UPDATE eet_outbox SET message_uuid='u-other', pok_code='POK-OTHER' WHERE sale_id=1",
                        [],
                    )
                    .unwrap();
                }),
            ),
        ];

        for (label, mutate) in cases {
            let d = dir(&format!("mutated_{label}"));
            let mut live = Connection::open_in_memory().unwrap();
            db::migrate(&live).unwrap();
            live.execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale,zaklad21_hale,dph21_hale,pok_code,checkout_id,buyer_ico) \
                 VALUES (1,1,'2021-06-15T10:00:00+02:00','cash',12100,10000,2100,'POK-ORIG','chk-1','12345678')",
                [],
            )
            .unwrap();
            live.execute(
                "INSERT INTO sale_items(sale_id,position,label,vat_rate,qty,line_hale) VALUES (1,1,'Původní zboží',21,1,12100)",
                [],
            )
            .unwrap();
            live.execute(
                "INSERT INTO eet_outbox(message_uuid,sale_id,status,next_retry_at,created_at,pok_code) \
                 VALUES ('u-orig',1,'sent','x','x','POK-ORIG')",
                [],
            )
            .unwrap();

            let name = "archive_production_2021.db.zip";
            let sha = write_mutated_archive(&live, &d, name, |c| mutate(c));

            // 1. Legacy marker (no SHA-256) refuses both resume and export.
            db::set_meta(&live, &deleting_meta_key(2021), name).unwrap();
            let err = resume_interrupted_delete(&mut live, &d, 2021, "production").unwrap_err();
            assert!(err.contains("nic se nesmazalo"), "{label} legacy: {err}");
            assert_eq!(fingerprint(&live, 2021).unwrap().sales, 1, "{label}: live row preserved");
            assert!(with_month(&live, &d, "production", 2021, 6, |c| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?)).is_err());

            // 2. Even if a SHA-256 matching the mutated zip were somehow recorded,
            //    full-field live comparison still rejects the mismatch!
            db::set_meta(&live, &deleting_sha_key(2021), &sha).unwrap();
            let err2 = resume_interrupted_delete(&mut live, &d, 2021, "production").unwrap_err();
            assert!(err2.contains("nic se nesmazalo"), "{label} with sha: {err2}");
            assert_eq!(fingerprint(&live, 2021).unwrap().sales, 1, "{label}: live row preserved with sha");
            assert!(with_month(&live, &d, "production", 2021, 6, |c| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?)).is_err());

            // 3. build_archive must NOT reuse a same-total zip whose VAT/items/IDs/EET differ.
            live.execute("DELETE FROM app_meta WHERE key IN (?1,?2)", rusqlite::params![deleting_meta_key(2021), deleting_sha_key(2021)]).unwrap();
            let built = build_archive(&live, &d, "production", 2021).unwrap();
            assert_ne!(
                built.path.file_name().unwrap().to_string_lossy(),
                name,
                "{label}: build_archive must write a new version instead of reusing mutated zip"
            );

            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn explicit_recovery_recovers_legacy_tampered_and_partial_archives_from_pre_archive_backup() {
        // Case A: Legacy marker + tampered archive (12% VAT instead of 21%) + verified pre-archive backup.
        let d = dir("explicit_recovery_tampered");
        let backup_dir = d.join("backups");
        let archive_dir = backup_dir.join("archive");
        std::fs::create_dir_all(&archive_dir).unwrap();
        let mut live = Connection::open_in_memory().unwrap();
        db::migrate(&live).unwrap();
        live.execute(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale,zaklad21_hale,dph21_hale,pok_code) \
             VALUES (1,1,'2021-06-15T10:00:00+02:00','cash',12100,10000,2100,'POK-1')",
            [],
        )
        .unwrap();
        live.execute(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale,zaklad21_hale,dph21_hale,pok_code) \
             VALUES (2,2,'2021-06-16T10:00:00+02:00','cash',24200,20000,4200,'POK-2')",
            [],
        )
        .unwrap();
        live.execute(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) \
             VALUES (3,3,'2026-06-15T10:00:00+02:00','card',2500)",
            [],
        )
        .unwrap();
        live.execute("INSERT INTO sale_items(sale_id,position,label,vat_rate,qty,line_hale) VALUES (1,1,'Tričko',21,1,12100)", []).unwrap();
        live.execute("INSERT INTO sale_items(sale_id,position,label,vat_rate,qty,line_hale) VALUES (2,1,'Kalhoty',21,1,24200)", []).unwrap();
        live.execute("INSERT INTO eet_outbox(message_uuid,sale_id,status,next_retry_at,created_at,pok_code) VALUES ('u1',1,'sent','x','x','POK-1')", []).unwrap();
        live.execute("INSERT INTO eet_outbox(message_uuid,sale_id,status,next_retry_at,created_at,pok_code) VALUES ('u2',2,'sent','x','x','POK-2')", []).unwrap();

        // Pre-archive backup was captured before batch deletion started.
        db::verified_backup_to(&live, &backup_dir, "pre_archive_production_2021").unwrap();

        // Simulate legacy interrupted deletion: receipt #1 already deleted, receipt #2 still live,
        // marker set WITHOUT SHA-256, and archive_production_2021.db.zip tampered to 12% VAT.
        let bad_name = "archive_production_2021.db.zip";
        write_mutated_archive(&live, &archive_dir, bad_name, |c| {
            c.execute("DELETE FROM sales WHERE receipt_no = 3", []).unwrap();
            c.execute("UPDATE sales SET zaklad21_hale=0,dph21_hale=0,zaklad12_hale=10804,dph12_hale=1296 WHERE receipt_no=1", []).unwrap();
            c.execute("UPDATE sales SET zaklad21_hale=0,dph21_hale=0,zaklad12_hale=21607,dph12_hale=2593 WHERE receipt_no=2", []).unwrap();
        });
        let bad_bytes = std::fs::read(archive_dir.join(bad_name)).unwrap();
        db::set_meta(&live, &deleting_meta_key(2021), bad_name).unwrap();
        live.execute_batch("DELETE FROM eet_outbox WHERE sale_id=1; DELETE FROM sale_items WHERE sale_id=1; DELETE FROM sales WHERE receipt_no=1;").unwrap();

        // Automatic resume refuses and preserves receipt #2 and marker.
        assert!(resume_interrupted_delete(&mut live, &archive_dir, 2021, "production").is_err());
        assert_eq!(fingerprint(&live, 2021).unwrap().sales, 1);

        // Inspection surfaces the verified pre-archive backup.
        let items = inspect_interrupted_archives(&live, &backup_dir, "production").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].year, 2021);
        assert!(!items[0].has_sha256);
        assert!(items[0].can_recover_from_pre_archive);
        assert_eq!(items[0].pre_archive_sales, Some(2));

        // Explicit recovery builds a new verified _2 archive without overwriting bad_name,
        // removes surviving receipt #2, clears markers, and restores exact 21% VAT export for BOTH receipts.
        let recovered = recover_interrupted_archive(&mut live, &backup_dir, "production", 2021).unwrap();
        assert_eq!(recovered, "archive_production_2021_2.db.zip");
        assert_eq!(std::fs::read(archive_dir.join(bad_name)).unwrap(), bad_bytes, "original zip never overwritten");
        assert_eq!(fingerprint(&live, 2021).unwrap().sales, 0);
        assert_eq!(fingerprint(&live, 2026).unwrap().sales, 1);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2021)).unwrap(), None);
        assert_eq!(db::get_meta(&live, &deleting_sha_key(2021)).unwrap(), None);
        let (cnt, dph21): (i64, i64) = with_month(&live, &archive_dir, "production", 2021, 6, |c| {
            Ok(c.query_row("SELECT COUNT(*), SUM(dph21_hale) FROM sales", [], |r| Ok((r.get(0)?, r.get(1)?)))?)
        })
        .unwrap();
        assert_eq!((cnt, dph21), (2, 6300));
        let _ = std::fs::remove_dir_all(&d);

        // Case B: Legacy marker with NO pre-archive backup -> inspection says cannot recover,
        // explicit recovery refuses and preserves every live row and marker.
        let d2 = dir("explicit_recovery_missing_backup");
        let backup_dir2 = d2.join("backups");
        let archive_dir2 = backup_dir2.join("archive");
        let (mut live2, name2) = interrupted_2027(&archive_dir2, false);
        let items2 = inspect_interrupted_archives(&live2, &backup_dir2, "production").unwrap();
        assert_eq!(items2.len(), 1);
        assert!(!items2[0].can_recover_from_pre_archive);
        assert!(items2[0].pre_archive_backup.is_none());
        let err = recover_interrupted_archive(&mut live2, &backup_dir2, "production", 2027).unwrap_err();
        assert!(err.contains("nic se nesmazalo"), "{err}");
        assert_eq!(fingerprint(&live2, 2027).unwrap().sales, 2);
        assert_eq!(db::get_meta(&live2, &deleting_meta_key(2027)).unwrap().as_deref(), Some(name2.as_str()));
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn a_refused_resume_succeeds_once_the_right_zip_is_back() {
        let d = dir("resume_restored");
        let (mut live, name) = interrupted_2027(&d, true);
        let path = d.join(&name);
        let good = std::fs::read(&path).unwrap();
        std::fs::write(&path, &good[..good.len() / 2]).unwrap();
        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").is_err());
        std::fs::write(&path, &good).unwrap();
        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").unwrap());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn completed_year_reads_the_verified_archive_even_when_a_newer_zip_exists() {
        let d = dir("completed_verified_archive");
        let (mut live, name) = interrupted_2027(&d, true);
        let verified = d.join(name);
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        let expected = with_archive(&verified, count).unwrap();
        let newer = "archive_production_2027_2.db.zip";
        write_archive(&d, newer, &["2027-07-14T10:00:00+02:00".to_string()], false);

        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").unwrap());
        assert_eq!(with_month(&live, &d, "production", 2027, 6, count).unwrap(), expected);
        assert_eq!(archived_months(&live, &d, "production"), vec!["2027-06".to_string()]);

        std::fs::copy(d.join(newer), verified).unwrap();
        assert!(with_month(&live, &d, "production", 2027, 6, count).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn archived_months_during_interrupted_delete_uses_marked_verified_archive() {
        let d = dir("archived_months_interrupted");
        let (live, _name) = interrupted_2027(&d, true);
        let newer = "archive_production_2027_2.db.zip";
        write_archive(&d, newer, &["2027-07-14T10:00:00+02:00".to_string()], false);

        assert_eq!(archived_months(&live, &d, "production"), vec!["2027-06".to_string()]);

        live.execute("DELETE FROM app_meta WHERE key = ?1", [deleting_sha_key(2027)]).unwrap();
        assert!(archived_months(&live, &d, "production").is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_receipt_booked_after_archive_verification_survives_the_delete() {
        let d = dir("receipt_after_verification");
        let (mut live, name) = interrupted_2027(&d, true);
        let (_, verified) = with_deleting_archive(&live, &d, 2027, "production", &name, |_| Ok(())).unwrap();
        live.execute(
            "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (10,'2027-06-15T10:00:00+02:00','cash',1000)",
            [],
        ).unwrap();
        assert!(delete_year_in_batches(&mut live, 2027, &name, &verified.sha256, verified.last_receipt_no).is_err());
        assert!(db::get_sale(&live, 10).unwrap().is_some());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 1);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap().as_deref(), Some(name.as_str()));
        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn completed_archive_cannot_be_replaced_by_a_late_partial_year() {
        let d = dir("late_receipt_after_archive");
        let mut live = shop(&[2027, 2030]);
        let path = archive_year(&mut live, &d, "production", 2027).unwrap();
        live.execute(
            "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (10,'2027-06-15T10:00:00+02:00','cash',1000)",
            [],
        ).unwrap();
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        assert!(with_month(&live, &d, "production", 2027, 6, count).is_err());
        let replacement = build_archive(&live, &d, "production", 2027).unwrap();
        assert!(remove_archived_year(&mut live, 2027, &replacement).is_err());
        assert_eq!(with_archive(&path, count).unwrap(), 1);
        assert!(db::get_sale(&live, 10).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn with_month_refuses_a_marked_year_whose_zip_is_missing() {
        let d = dir("with_month_missing");
        let (live, name) = interrupted_2027(&d, false);
        std::fs::remove_file(d.join(&name)).unwrap();
        let count = |c: &Connection| Ok(c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0))?);
        let err = with_month(&live, &d, "production", 2027, 6, count).unwrap_err();
        assert!(err.contains(&name), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_zip_damaged_after_its_check_removes_nothing() {
        let d = dir("damaged_before_removal");
        let mut live = shop(&[2027, 2030]);
        let built = build_archive(&live, &d, "production", 2027).unwrap();
        let bytes = std::fs::read(&built.path).unwrap();
        std::fs::write(&built.path, &bytes[..bytes.len() / 2]).unwrap();
        let err = remove_archived_year(&mut live, 2027, &built).unwrap_err();
        assert!(err.contains("nic se nesmazalo"), "{err}");
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 1);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_interrupted_removal_leaves_keys_that_a_resume_finishes() {
        let d = dir("interrupted_removal_keys");
        let db_path = d.join("pos.db");
        let mut live = db::open(&db_path).unwrap();
        db::migrate(&live).unwrap();
        for i in 1..=260_i64 {
            live.execute(
                "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (?1,'2027-06-01T10:00:00+02:00','cash',1000)",
                [i],
            )
            .unwrap();
        }
        let built = build_archive(&live, &d, "production", 2027).unwrap();
        let name = built.path.file_name().unwrap().to_string_lossy().to_string();
        // The second batch (receipts 60..1) fails on receipt 1, after the first batch is committed.
        live.execute_batch(
            "CREATE TRIGGER stop_delete BEFORE DELETE ON sales WHEN old.receipt_no = 1 \
             BEGIN SELECT RAISE(ABORT, 'simulated crash'); END;",
        )
        .unwrap();
        assert!(remove_archived_year(&mut live, 2027, &built).is_err());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 60);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap(), Some(name.clone()));
        assert_eq!(db::get_meta(&live, &deleting_sha_key(2027)).unwrap(), Some(built.sha256.clone()));

        live.execute_batch("DROP TRIGGER stop_delete").unwrap();
        assert!(resume_interrupted_delete(&mut live, &d, 2027, "production").unwrap());
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        assert_eq!(db::get_meta(&live, &deleting_meta_key(2027)).unwrap(), None);
        assert_eq!(db::get_meta(&live, &deleting_sha_key(2027)).unwrap(), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn batched_archive_delete_handles_same_year_storno_spanning_batches() {
        let d = dir("same_year_storno_batches");
        let db_path = d.join("pos.db");
        let mut live = db::open(&db_path).unwrap();
        db::migrate(&live).unwrap();
        live.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        // Insert 260 sales in 2027 (> ARCHIVE_DELETE_BATCH = 200), then a
        // same-year storno #261 refunding receipt #1 (different batches!).
        for i in 1..=260_i64 {
            live.execute(
                "INSERT INTO sales(receipt_no,ts,payment_method,total_hale) VALUES (?1,'2027-06-01T10:00:00+02:00','cash',1000)",
                [i],
            )
            .unwrap();
        }
        live.execute(
            "INSERT INTO sales(receipt_no,ts,payment_method,total_hale,is_storno,storno_of) VALUES (261,'2027-06-02T10:00:00+02:00','cash',-1000,1,1)",
            [],
        )
        .unwrap();

        let built = build_archive(&live, &d, "production", 2027).unwrap();
        remove_archived_year(&mut live, 2027, &built).unwrap();
        assert_eq!(fingerprint(&live, 2027).unwrap().sales, 0);
        // Archive zip must still hold the unmodified storno_of=1 reference.
        let archived_storno_of: Option<i64> = with_archive(&built.path, |c| {
            Ok(c.query_row("SELECT storno_of FROM sales WHERE receipt_no = 261", [], |r| r.get(0))?)
        })
        .unwrap();
        assert_eq!(archived_storno_of, Some(1));
        let _ = std::fs::remove_dir_all(&d);
    }
}
