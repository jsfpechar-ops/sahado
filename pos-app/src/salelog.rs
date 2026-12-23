//! A copy of every sale in the cloud, seconds after it is made.
//!
//! Triggers put a sale into `cloud_queue` when it is saved and again when its
//! tax-office status changes. The queue lives in the register's own database, so
//! without internet it simply waits. A restore takes the last full backup and
//! adds these copies on top.

use crate::cloud::{auth_headers, backup_mode_tag, cloud_enabled, install_id};
use crate::AppState;
use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// Sales per request: the worker writes each one separately and the free
/// Cloudflare plan allows 50 queries per request.
const BATCH: usize = 20;

fn rows(conn: &Connection, sql: &str, id: i64) -> Result<Vec<Value>, String> {
    let err = |e: rusqlite::Error| e.to_string();
    let mut stmt = conn.prepare(sql).map_err(err)?;
    let names: Vec<String> = stmt.column_names().iter().map(|n| n.to_string()).collect();
    let mut out = Vec::new();
    let mut found = stmt.query([id]).map_err(err)?;
    while let Some(row) = found.next().map_err(err)? {
        let mut map = Map::new();
        for (i, name) in names.iter().enumerate() {
            let value = match row.get_ref(i).map_err(err)? {
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(n) => json!(n),
                ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                ValueRef::Null | ValueRef::Blob(_) => Value::Null,
            };
            map.insert(name.clone(), value);
        }
        out.push(Value::Object(map));
    }
    Ok(out)
}

/// The oldest waiting sales: the queue numbers to clear once they arrive, and
/// the records themselves.
pub fn waiting(conn: &Connection) -> Result<(Vec<i64>, Vec<Value>), String> {
    let err = |e: rusqlite::Error| e.to_string();
    let queued: Vec<(i64, i64)> = conn
        .prepare("SELECT seq, sale_id FROM cloud_queue ORDER BY seq LIMIT ?1")
        .and_then(|mut s| {
            s.query_map([BATCH as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
        })
        .map_err(err)?;
    let (mut seqs, mut records) = (Vec::new(), Vec::new());
    for (seq, sale_id) in queued {
        seqs.push(seq);
        // A sale that has moved to a yearly archive is no longer here.
        let Some(sale) = rows(conn, "SELECT * FROM sales WHERE id = ?1", sale_id)?.pop() else {
            continue;
        };
        records.push(json!({
            "receipt_no": sale["receipt_no"],
            "record": {
                "sales": [sale],
                "sale_items": rows(conn, "SELECT * FROM sale_items WHERE sale_id = ?1 ORDER BY id", sale_id)?,
                "eet_outbox": rows(conn, "SELECT * FROM eet_outbox WHERE sale_id = ?1 ORDER BY id", sale_id)?,
            }
        }));
    }
    Ok((seqs, records))
}

pub fn clear(conn: &Connection, seqs: &[i64]) -> Result<(), String> {
    for seq in seqs {
        // A sale changed meanwhile has a new number and stays queued.
        conn.execute("DELETE FROM cloud_queue WHERE seq = ?1", [seq]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn insert(conn: &Connection, table: &str, row: &Value) -> Result<(), String> {
    let err = |e: rusqlite::Error| e.to_string();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info(?1)")
        .and_then(|mut s| s.query_map([table], |r| r.get(0))?.collect())
        .map_err(err)?;
    // Only columns this database has: the names go into the statement.
    let fields: Vec<(&String, &Value)> = row
        .as_object()
        .ok_or("damaged sale copy")?
        .iter()
        .filter(|(name, _)| columns.contains(name))
        .collect();
    let names: Vec<&str> = fields.iter().map(|(n, _)| n.as_str()).collect();
    let marks = vec!["?"; fields.len()].join(",");
    let values = fields.iter().map(|(_, v)| match v {
        Value::Number(n) => n.as_i64().map(Sql::Integer).unwrap_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => Sql::Text(s.clone()),
        _ => Sql::Null,
    });
    conn.execute(
        &format!("INSERT OR REPLACE INTO {table} ({}) VALUES ({marks})", names.join(",")),
        params_from_iter(values),
    )
    .map_err(err)?;
    Ok(())
}

/// Write the copies over a database restored from a full backup.
pub fn apply(conn: &Connection, records: &[Value]) -> Result<(), String> {
    let err = |e: rusqlite::Error| e.to_string();
    conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN;").map_err(err)?;
    let result = (|| {
        for record in records {
            let sale = &record["sales"][0];
            let (Some(id), Some(no)) = (sale["id"].as_i64(), sale["receipt_no"].as_i64()) else {
                return Err("damaged sale copy".to_string());
            };
            for table in ["sale_items", "eet_outbox"] {
                conn.execute(
                    &format!("DELETE FROM {table} WHERE sale_id IN (SELECT id FROM sales WHERE id = ?1 OR receipt_no = ?2)"),
                    [id, no],
                )
                .map_err(err)?;
            }
            conn.execute("DELETE FROM sales WHERE id = ?1 OR receipt_no = ?2", [id, no]).map_err(err)?;
            for table in ["sales", "sale_items", "eet_outbox"] {
                for row in record[table].as_array().into_iter().flatten() {
                    insert(conn, table, row)?;
                }
            }
        }
        // These came from the cloud; no need to send them back.
        conn.execute("DELETE FROM cloud_queue", []).map_err(err)?;
        Ok(())
    })();
    let end = if result.is_ok() { "COMMIT;" } else { "ROLLBACK;" };
    conn.execute_batch(end).map_err(err)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;").map_err(err)?;
    result
}

async fn send(state: &AppState) -> Result<usize, String> {
    let (install, seqs, records) = {
        let db = state.db.lock().unwrap();
        let (seqs, records) = waiting(&db)?;
        if seqs.is_empty() {
            return Ok(0);
        }
        (install_id(&db)?, seqs, records)
    };
    if !records.is_empty() {
        let (url, mode) = {
            let cfg = state.cfg();
            (cfg.cloud.worker_url.trim_end_matches('/').to_string(), backup_mode_tag(&cfg))
        };
        let mut req = state
            .http_client()
            .post(format!("{url}/api/saleslog"))
            .timeout(Duration::from_secs(20))
            .json(&json!({"mode": mode, "install": install, "sales": records}));
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("worker {}", resp.status()));
        }
    }
    let db = state.db.lock().unwrap();
    clear(&db, &seqs)?;
    Ok(seqs.len())
}

/// Every copy of one register made since `since` (an ISO time).
pub async fn fetch(state: &AppState, install: &str, since: &str) -> Result<Vec<Value>, String> {
    let (url, mode) = {
        let cfg = state.cfg();
        (cfg.cloud.worker_url.trim_end_matches('/').to_string(), backup_mode_tag(&cfg))
    };
    let (mut after, mut records) = (0_i64, Vec::new());
    loop {
        let mut req = state
            .http_client()
            .get(format!("{url}/api/saleslog"))
            .query(&[("mode", mode), ("install", install), ("since", since), ("after", &after.to_string())])
            .timeout(crate::BIG_TRANSFER_TIMEOUT);
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        // A cloud helper from before the sale copies has nothing to add.
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(records);
        }
        if !resp.status().is_success() {
            return Err(format!("worker {}", resp.status()));
        }
        let page: Value = resp.json().await.map_err(|e| e.to_string())?;
        let found = page["sales"].as_array().cloned().unwrap_or_default();
        records.extend(found);
        match page["next"].as_i64() {
            Some(next) if next > after => after = next,
            _ => return Ok(records),
        }
    }
}

pub async fn run_sale_copy_loop(state: Arc<AppState>) {
    let mut pause = 5;
    loop {
        tokio::time::sleep(Duration::from_secs(pause)).await;
        if !cloud_enabled(&state) {
            continue;
        }
        pause = match send(&state).await {
            Ok(n) if n == BATCH => 1,
            Ok(n) => {
                if n > 0 {
                    crate::ops::set_status(&state, "sale_copy", "ok", None, "prodeje jsou zkopírované na internet");
                }
                5
            }
            Err(e) => {
                // Usually no internet: the queue waits.
                tracing::debug!("sale copy failed: {e}");
                crate::ops::set_status(&state, "sale_copy", "warn", None, &format!("kopie prodejů čeká na internet: {e}"));
                60
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn fresh() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        db::migrate(&c).unwrap();
        c
    }

    fn sell(c: &Connection, id: i64) {
        c.execute_batch(&format!(
            "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES ({id},{id},'2026-12-23T10:00:00+01:00','cash',1000);
             INSERT INTO sale_items(id,sale_id,position,label,vat_rate,line_hale) VALUES ({id},{id},1,'Tričko',21,1000);
             INSERT INTO eet_outbox(message_uuid,sale_id,status,next_retry_at,created_at) VALUES ('u{id}',{id},'pending','x','x');"
        ))
        .unwrap();
    }

    #[test]
    fn a_sale_is_queued_requeued_on_status_change_and_rebuilt_elsewhere() {
        let old = fresh();
        sell(&old, 1);
        let (seqs, _) = waiting(&old).unwrap();
        assert_eq!(seqs.len(), 1);

        // Confirmed by the tax office while the copy was on its way.
        old.execute("UPDATE eet_outbox SET status='sent' WHERE sale_id=1", []).unwrap();
        clear(&old, &seqs).unwrap();
        sell(&old, 2);
        let (seqs, records) = waiting(&old).unwrap();
        assert_eq!(seqs.len(), 2);

        // The new PC has the backup with sale 1 still unconfirmed.
        let new = fresh();
        sell(&new, 1);
        let copies: Vec<Value> = records.iter().map(|r| r["record"].clone()).collect();
        apply(&new, &copies).unwrap();
        apply(&new, &copies).unwrap();
        let count = |sql: &str| new.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM sales"), 2);
        assert_eq!(count("SELECT COUNT(*) FROM sale_items"), 2);
        assert_eq!(count("SELECT COUNT(*) FROM eet_outbox WHERE status='sent'"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM cloud_queue"), 0);
        clear(&old, &seqs).unwrap();
        assert_eq!(waiting(&old).unwrap().0.len(), 0);
    }
}
