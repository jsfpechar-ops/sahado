//! Yearly archive. The live database keeps this year and the two before it (so
//! returns and 24-month complaints work); every older year moves into its own
//! zipped SQLite file, which is kept for good. Nothing is removed from the live
//! database before the zip has been read back and compared.

use crate::db::{self, DbResult};
use rusqlite::Connection;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Full years kept in the live database besides the current one.
pub const LIVE_YEARS_BACK: i32 = 2;

pub fn zip_bytes(name: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9));
    zip.start_file(name, opts).map_err(|e| e.to_string())?;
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
}

const IN_YEAR: &str = "substr(ts,1,10) BETWEEN ?1 || '-01-01' AND ?1 || '-12-31'";

fn fingerprint(conn: &Connection, year: i32) -> DbResult<Fingerprint> {
    let y = year.to_string();
    let ids = format!("SELECT id FROM sales WHERE {IN_YEAR}");
    let two = |sql: String| conn.query_row(&sql, [&y], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)));
    let (sales, total_hale) = two(format!("SELECT COUNT(*), COALESCE(SUM(total_hale),0) FROM sales WHERE {IN_YEAR}"))?;
    let (items, items_hale) = two(format!("SELECT COUNT(*), COALESCE(SUM(line_hale),0) FROM sale_items WHERE sale_id IN ({ids})"))?;
    let (eet, _) = two(format!("SELECT COUNT(*), 0 FROM eet_outbox WHERE sale_id IN ({ids})"))?;
    let (first_no, last_no) = two(format!("SELECT COALESCE(MIN(receipt_no),0), COALESCE(MAX(receipt_no),0) FROM sales WHERE {IN_YEAR}"))?;
    Ok(Fingerprint { sales, total_hale, items, items_hale, eet, first_no, last_no })
}

/// Years old enough to move. Counted from the newest sale as well as from the
/// clock, so a PC with a wrong date cannot archive recent sales. A year with a
/// receipt still waiting for the tax office stays.
pub fn years_to_archive(conn: &Connection, this_year: i32) -> DbResult<Vec<i32>> {
    let newest: Option<String> = conn.query_row("SELECT MAX(substr(ts,1,4)) FROM sales", [], |r| r.get(0))?;
    let Some(newest) = newest.and_then(|y| y.parse::<i32>().ok()) else { return Ok(Vec::new()) };
    let cutoff = this_year.min(newest) - LIVE_YEARS_BACK;
    let mut stmt = conn.prepare(
        "SELECT DISTINCT substr(ts,1,4) FROM sales WHERE substr(ts,1,10) < ?1 || '-01-01' ORDER BY 1",
    )?;
    let years = stmt
        .query_map([cutoff.to_string()], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for year in years.iter().filter_map(|y| y.parse::<i32>().ok()) {
        let unsent: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM eet_outbox WHERE status != 'sent' AND sale_id IN (SELECT id FROM sales WHERE {IN_YEAR})"),
            [year.to_string()],
            |r| r.get(0),
        )?;
        if unsent == 0 {
            out.push(year);
        }
    }
    Ok(out)
}

/// Archive files of one mode, e.g. `archive_production_2027.db.zip`.
pub fn archive_files(dir: &Path, mode: &str) -> Vec<String> {
    let prefix = format!("archive_{mode}_");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(&prefix) && n.ends_with(".db.zip"))
        .collect();
    names.sort();
    names
}

/// Unpack an archive into a temporary database, run `f` on it, clean up.
fn with_archive<T>(path: &Path, f: impl FnOnce(&Connection) -> DbResult<T>) -> Result<T, String> {
    let data = unzip_bytes(&std::fs::read(path).map_err(|e| e.to_string())?)?;
    let tmp = path.with_extension("reading");
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    let result = Connection::open(&tmp)
        .map_err(|e| e.to_string())
        .and_then(|c| f(&c).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Run an accountant export for a month, from the archive when the month has
/// already left the live database.
pub fn with_month<T>(
    live: &Connection,
    dir: &Path,
    mode: &str,
    year: i32,
    month: u8,
    f: impl Fn(&Connection) -> DbResult<T>,
) -> Result<T, String> {
    let in_live: i64 = live
        .query_row(
            "SELECT COUNT(*) FROM sales WHERE substr(ts,1,10) BETWEEN ?1 || '-01' AND ?1 || '-31'",
            [format!("{year:04}-{month:02}")],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let stem = format!("archive_{mode}_{year}");
    match archive_files(dir, mode).into_iter().filter(|n| n.starts_with(&stem)).next_back() {
        Some(name) if in_live == 0 => with_archive(&dir.join(name), f),
        _ => f(live).map_err(|e| e.to_string()),
    }
}

/// Move one year out of the live database. Returns the archive's path.
pub fn archive_year(live: &mut Connection, dir: &Path, mode: &str, year: i32) -> Result<PathBuf, String> {
    let err = |e: rusqlite::Error| e.to_string();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let expected = fingerprint(live, year).map_err(|e| e.to_string())?;

    // A copy of everything, then cut down to the one year.
    let tmp = dir.join("archive_building.db");
    let _ = std::fs::remove_file(&tmp);
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    live.execute_batch(&format!("VACUUM INTO '{escaped}'")).map_err(err)?;
    {
        let copy = Connection::open(&tmp).map_err(err)?;
        let others = format!("SELECT id FROM sales WHERE NOT (substr(ts,1,10) BETWEEN '{year}-01-01' AND '{year}-12-31')");
        copy.execute_batch(&format!(
            "PRAGMA foreign_keys = OFF; PRAGMA journal_mode = DELETE;
             BEGIN;
             DELETE FROM eet_outbox WHERE sale_id IN ({others});
             DELETE FROM sale_items WHERE sale_id IN ({others});
             DELETE FROM sales WHERE id IN ({others});
             DELETE FROM eet_config; DELETE FROM ops_events;
             DELETE FROM app_meta WHERE key LIKE 'button_image_%';
             COMMIT;
             VACUUM;"
        ))
        .map_err(err)?;
        let check: String = copy.query_row("PRAGMA quick_check", [], |r| r.get(0)).map_err(err)?;
        if check != "ok" || fingerprint(&copy, year).map_err(|e| e.to_string())? != expected {
            return Err(format!("archiv roku {year} nesouhlasí s databází — nic se nesmazalo"));
        }
    }
    let plain = std::fs::read(&tmp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);

    // An existing archive is never overwritten.
    let mut target = dir.join(format!("archive_{mode}_{year}.db.zip"));
    let mut n = 1;
    let already_there = loop {
        if !target.exists() {
            break false;
        }
        if with_archive(&target, |c| fingerprint(c, year)).is_ok_and(|f| f == expected) {
            break true;
        }
        n += 1;
        target = dir.join(format!("archive_{mode}_{year}_{n}.db.zip"));
    };
    if !already_there {
        let part = target.with_extension("part");
        let zipped = zip_bytes(&format!("pos_{year}.db"), &plain)?;
        let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        file.write_all(&zipped).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
        drop(file);
        if unzip_bytes(&std::fs::read(&part).map_err(|e| e.to_string())?)? != plain {
            return Err(format!("zip roku {year} se nepodařilo ověřit — nic se nesmazalo"));
        }
        std::fs::rename(&part, &target).map_err(|e| e.to_string())?;
    }

    // Only now remove the year from the live database.
    let floor = db::get_meta(live, "receipt_no_floor")
        .map_err(|e| e.to_string())?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(expected.last_no);
    let tx = live.transaction().map_err(err)?;
    if fingerprint(&tx, year).map_err(|e| e.to_string())? != expected {
        return Err(format!("rok {year} se během archivace změnil — nic se nesmazalo"));
    }
    let ids = format!("SELECT id FROM sales WHERE {IN_YEAR}");
    let y = year.to_string();
    for sql in [
        format!("DELETE FROM eet_outbox WHERE sale_id IN ({ids})"),
        format!("DELETE FROM sale_items WHERE sale_id IN ({ids})"),
        format!("DELETE FROM sales WHERE {IN_YEAR}"),
    ] {
        tx.execute(&sql, [&y]).map_err(err)?;
    }
    // Numbering must never start again, even if the live database gets empty.
    db::set_meta(&tx, "receipt_no_floor", &floor.to_string()).map_err(|e| e.to_string())?;
    tx.commit().map_err(err)?;
    let _ = live.execute_batch("VACUUM");
    Ok(target)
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
}
