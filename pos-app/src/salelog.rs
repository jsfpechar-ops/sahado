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

const PII_FIELDS: [&str; 3] = ["buyer_name", "buyer_address", "refund_account"];
const PII_PREFIX: &str = "enc:v1:";

fn pii_subkeys(secret: &str) -> Option<([u8; 32], [u8; 32])> {
    use sha2::{Digest, Sha256};
    if secret.trim().is_empty() {
        return None;
    }
    let enc_key: [u8; 32] = Sha256::new()
        .chain_update(b"sahado-pii-enc-v1:")
        .chain_update(secret.as_bytes())
        .finalize()
        .into();
    let mac_key: [u8; 32] = Sha256::new()
        .chain_update(b"sahado-pii-mac-v1:")
        .chain_update(secret.as_bytes())
        .finalize()
        .into();
    Some((enc_key, mac_key))
}

fn sha256_ctr_xor(enc_key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut out = Vec::with_capacity(data.len());
    for (block_idx, chunk) in data.chunks(32).enumerate() {
        let mut h = Sha256::new();
        h.update(enc_key);
        h.update(nonce);
        h.update((block_idx as u32).to_be_bytes());
        let mask = h.finalize();
        for (&b, &m) in chunk.iter().zip(mask.iter()) {
            out.push(b ^ m);
        }
    }
    out
}

fn pii_tag(mac_key: &[u8; 32], nonce: &[u8; 16], ct: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for ((ip, op), &k) in ipad.iter_mut().zip(opad.iter_mut()).zip(mac_key.iter()) {
        *ip ^= k;
        *op ^= k;
    }
    let inner = Sha256::new()
        .chain_update(ipad)
        .chain_update(nonce)
        .chain_update(ct)
        .finalize();
    Sha256::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize()
        .into()
}

fn encrypt_pii_str(keys: &([u8; 32], [u8; 32]), plain: &str) -> Option<String> {
    use base64::Engine as _;
    use rand::RngCore as _;
    if plain.is_empty() || plain.starts_with(PII_PREFIX) {
        return Some(plain.to_string());
    }
    let mut nonce = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let ct = sha256_ctr_xor(&keys.0, &nonce, plain.as_bytes());
    let tag = pii_tag(&keys.1, &nonce, &ct);
    let mut combined = Vec::with_capacity(16 + ct.len() + 32);
    combined.extend_from_slice(&nonce);
    combined.extend_from_slice(&ct);
    combined.extend_from_slice(&tag);
    Some(format!(
        "{PII_PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(combined)
    ))
}

fn decrypt_pii_str(keys: &([u8; 32], [u8; 32]), encoded: &str) -> Option<String> {
    use base64::Engine as _;
    let b64 = encoded.strip_prefix(PII_PREFIX)?;
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    if raw.len() < 16 + 32 {
        return None;
    }
    let mut nonce = [0u8; 16];
    let nonce_slice = raw.get(..16)?;
    let ct = raw.get(16..raw.len().checked_sub(32)?)?;
    let got_tag = raw.get(raw.len().checked_sub(32)?..)?;
    nonce.copy_from_slice(nonce_slice);
    let exp_tag = pii_tag(&keys.1, &nonce, ct);
    let mut diff = 0u8;
    for (a, b) in got_tag.iter().zip(exp_tag.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return None;
    }
    let plain = sha256_ctr_xor(&keys.0, &nonce, ct);
    String::from_utf8(plain).ok()
}

/// P2-21: encrypt buyer PII fields in outgoing cloud sale copies using the device's
/// cloud device key so names, addresses, and refund accounts are not stored plaintext in D1.
pub fn encrypt_pii_in_sale_records(records: &mut [Value], secret: &str) {
    let Some(keys) = pii_subkeys(secret) else { return };
    for rec in records.iter_mut() {
        let sales = if rec.get("record").is_some() {
            rec.get_mut("record").and_then(|r| r.get_mut("sales"))
        } else {
            rec.get_mut("sales")
        }
        .and_then(Value::as_array_mut);
        let Some(sales) = sales else { continue };
        for sale in sales {
            let Some(obj) = sale.as_object_mut() else { continue };
            for field in PII_FIELDS {
                if let Some(s) = obj.get(field).and_then(Value::as_str).map(str::to_string) {
                    if let Some(enc) = encrypt_pii_str(&keys, &s) {
                        obj.insert(field.to_string(), Value::String(enc));
                    }
                }
            }
        }
    }
}

/// Decrypt `enc:v1:...` buyer PII fields in records fetched from the cloud worker.
pub fn decrypt_pii_in_sale_records(records: &mut [Value], secret: &str) {
    let Some(keys) = pii_subkeys(secret) else { return };
    for rec in records.iter_mut() {
        let sales = if rec.get("record").is_some() {
            rec.get_mut("record").and_then(|r| r.get_mut("sales"))
        } else {
            rec.get_mut("sales")
        }
        .and_then(Value::as_array_mut);
        let Some(sales) = sales else { continue };
        for sale in sales {
            let Some(obj) = sale.as_object_mut() else { continue };
            for field in PII_FIELDS {
                if let Some(s) = obj.get(field).and_then(Value::as_str).map(str::to_string) {
                    if let Some(plain) = decrypt_pii_str(&keys, &s) {
                        obj.insert(field.to_string(), Value::String(plain));
                    }
                }
            }
        }
    }
}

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
            "receipt_no": sale.get("receipt_no").cloned().unwrap_or(Value::Null),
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

fn eet_status_rank(status: &str) -> u8 {
    match status {
        "sent" => 5,
        "resolved" => 4,
        "failed" => 3,
        "retry" => 2,
        "pending" => 1,
        "waiting_for_cert" => 0,
        _ => 0,
    }
}

fn validate_sale_row(sale: &Value) -> Result<(i64, i64, Option<String>), String> {
    let obj = sale.as_object().ok_or("damaged sale copy: sale is not an object")?;
    let id = obj
        .get("id")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0)
        .ok_or("damaged sale copy: invalid id")?;
    let no = obj
        .get("receipt_no")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0)
        .ok_or("damaged sale copy: invalid receipt_no")?;
    let _ts = obj
        .get("ts")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("damaged sale copy: missing ts")?;
    let _pm = obj
        .get("payment_method")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "cash" | "card"))
        .ok_or("damaged sale copy: invalid payment_method")?;
    let _total = obj
        .get("total_hale")
        .and_then(Value::as_i64)
        .ok_or("damaged sale copy: missing total_hale")?;
    let checkout_id = obj
        .get("checkout_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Ok((id, no, checkout_id))
}

/// Write cloud sale copies over a database restored from a full backup.
/// Preserves confirmed fiscal acknowledgements (`sent` / `pok_code` / higher-ranked
/// outbox state) so an overlapping older cloud copy can never regress a snapshot,
/// and clears only the replayed sales' `cloud_queue` entries (never wiping unacknowledged
/// queue entries during a local restore with empty `records`).
pub fn apply(conn: &Connection, records: &[Value]) -> Result<(), String> {
    if records.is_empty() {
        return Ok(());
    }
    let err = |e: rusqlite::Error| e.to_string();
    conn.execute_batch("PRAGMA foreign_keys = OFF; BEGIN;").map_err(err)?;
    let result = (|| {
        let mut replayed_sale_ids: Vec<i64> = Vec::with_capacity(records.len());
        for record in records {
            let rec_obj = record.as_object().ok_or("damaged sale copy: not an object")?;
            let sales_arr = rec_obj
                .get("sales")
                .and_then(Value::as_array)
                .ok_or("damaged sale copy: missing sales array")?;
            let sale = sales_arr
                .first()
                .ok_or("damaged sale copy: empty sales array")?;
            let (id, no, checkout_id) = validate_sale_row(sale)?;

            // Match existing sale by durable identity: checkout_id first, then receipt_no / id.
            let existing_ids: Vec<i64> = {
                let mut stmt = conn
                    .prepare(
                        "SELECT id FROM sales WHERE id = ?1 OR receipt_no = ?2 OR (?3 IS NOT NULL AND checkout_id = ?3)",
                    )
                    .map_err(err)?;
                let ids = stmt
                    .query_map(rusqlite::params![id, no, checkout_id], |r| r.get::<_, i64>(0))
                    .map_err(err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err)?;
                ids
            };

            // Snapshot any existing fiscal state before replacing rows so we never regress it.
            let mut preserved_pok: Option<String> = None;
            let mut preserved_outbox: Vec<Value> = Vec::new();
            for &ex_id in &existing_ids {
                if preserved_pok.is_none() {
                    if let Ok(Some(pok)) = conn.query_row(
                        "SELECT pok_code FROM sales WHERE id = ?1",
                        [ex_id],
                        |r| r.get::<_, Option<String>>(0),
                    ) {
                        if !pok.trim().is_empty() {
                            preserved_pok = Some(pok);
                        }
                    }
                }
                preserved_outbox.extend(rows(conn, "SELECT * FROM eet_outbox WHERE sale_id = ?1 ORDER BY id", ex_id)?);
            }

            for &ex_id in &existing_ids {
                for table in ["sale_items", "eet_outbox", "print_jobs"] {
                    let _ = conn.execute(&format!("DELETE FROM {table} WHERE sale_id = ?1"), [ex_id]);
                }
                conn.execute("DELETE FROM sales WHERE id = ?1", [ex_id]).map_err(err)?;
            }

            // Merge sale row, preserving confirmed POK if the cloud copy lacks it.
            let mut sale_to_insert = sale.clone();
            if let Some(ref pok) = preserved_pok {
                if let Some(map) = sale_to_insert.as_object_mut() {
                    let incoming_has_pok = map
                        .get("pok_code")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                    if !incoming_has_pok {
                        map.insert("pok_code".to_string(), Value::String(pok.clone()));
                    }
                }
            }
            insert(conn, "sales", &sale_to_insert)?;
            replayed_sale_ids.push(id);

            if let Some(items_arr) = rec_obj.get("sale_items").and_then(Value::as_array) {
                for row in items_arr {
                    insert(conn, "sale_items", row)?;
                }
            }

            // Merge eet_outbox rows monotonically by fiscal status rank.
            let incoming_outbox: Vec<Value> = rec_obj
                .get("eet_outbox")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let best_existing_rank = preserved_outbox
                .iter()
                .filter_map(|r| r.get("status").and_then(Value::as_str))
                .map(eet_status_rank)
                .max();
            let best_incoming_rank = incoming_outbox
                .iter()
                .filter_map(|r| r.get("status").and_then(Value::as_str))
                .map(eet_status_rank)
                .max();
            let keep_existing_outbox = match (best_existing_rank, best_incoming_rank) {
                (Some(ex), Some(inc)) if ex > inc => true,
                (Some(ex), None) => {
                    let _ = ex;
                    true
                }
                (Some(ex), Some(inc)) if ex == inc => {
                    let ex_has_pok = preserved_outbox.iter().any(|r| {
                        r.get("pok_code")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                    });
                    let inc_has_pok = incoming_outbox.iter().any(|r| {
                        r.get("pok_code")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.trim().is_empty())
                    });
                    ex_has_pok && !inc_has_pok
                }
                _ => false,
            };

            let outbox_to_insert = if keep_existing_outbox {
                &preserved_outbox
            } else {
                &incoming_outbox
            };
            for row in outbox_to_insert {
                let mut r = row.clone();
                if let Some(map) = r.as_object_mut() {
                    map.insert("sale_id".to_string(), json!(id));
                }
                insert(conn, "eet_outbox", &r)?;
            }
        }
        // Only clear cloud_queue for sales that were just replayed from the cloud
        // (triggered by INSERT on sales above); preserve any other unacknowledged queue rows.
        for sale_id in replayed_sale_ids {
            conn.execute("DELETE FROM cloud_queue WHERE sale_id = ?1", [sale_id])
                .map_err(err)?;
        }
        Ok(())
    })();
    let end = if result.is_ok() { "COMMIT;" } else { "ROLLBACK;" };
    conn.execute_batch(end).map_err(err)?;
    conn.execute_batch("PRAGMA foreign_keys = ON;").map_err(err)?;
    result
}

async fn send(state: &AppState) -> Result<usize, String> {
    let (install, seqs, mut records) = {
        let db = state.lock_db()?;
        let (seqs, records) = waiting(&db)?;
        if seqs.is_empty() {
            return Ok(0);
        }
        (install_id(&db)?, seqs, records)
    };
    if !records.is_empty() {
        let (url, mode, api_key) = {
            let cfg = state.read_cfg()?;
            (
                cfg.cloud.worker_url.trim_end_matches('/').to_string(),
                backup_mode_tag(&cfg),
                cfg.cloud.device_key.clone(),
            )
        };
        encrypt_pii_in_sale_records(&mut records, &api_key);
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
    let db = state.lock_db()?;
    clear(&db, &seqs)?;
    Ok(seqs.len())
}

/// Every copy of one register made since `since` (an ISO time).
pub async fn fetch(state: &AppState, install: &str, since: &str) -> Result<Vec<Value>, String> {
    let (url, mode, api_key) = {
        let cfg = state.read_cfg()?;
        (
            cfg.cloud.worker_url.trim_end_matches('/').to_string(),
            backup_mode_tag(&cfg),
            cfg.cloud.device_key.clone(),
        )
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
        let mut found = page
            .get("sales")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        decrypt_pii_in_sale_records(&mut found, &api_key);
        records.extend(found);
        match page.get("next").and_then(Value::as_i64) {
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

    #[test]
    fn replay_preserves_confirmed_fiscal_ack_and_empty_replay_keeps_cloud_queue() {
        // Snapshot already has sale 1 confirmed by the tax office with a POK.
        let restored = fresh();
        sell(&restored, 1);
        restored
            .execute(
                "UPDATE sales SET pok_code = 'POK-CONFIRMED-1' WHERE id = 1",
                [],
            )
            .unwrap();
        restored
            .execute(
                "UPDATE eet_outbox SET status = 'sent', pok_code = 'POK-CONFIRMED-1' WHERE sale_id = 1",
                [],
            )
            .unwrap();

        // Empty replay (local restore) must NOT wipe unacknowledged cloud_queue entries.
        apply(&restored, &[]).unwrap();
        let queued_before: i64 = restored
            .query_row("SELECT COUNT(*) FROM cloud_queue", [], |r| r.get(0))
            .unwrap();
        assert!(queued_before > 0, "local restore with no cloud copies must not wipe cloud_queue");

        // Older cloud sidecar copy still has sale 1 as pending with NULL pok_code.
        let stale_source = fresh();
        sell(&stale_source, 1);
        let (_, records) = waiting(&stale_source).unwrap();
        let copies: Vec<Value> = records.iter().map(|r| r["record"].clone()).collect();
        apply(&restored, &copies).unwrap();

        let (sale_pok, outbox_status, outbox_pok): (Option<String>, String, Option<String>) = restored
            .query_row(
                "SELECT s.pok_code, o.status, o.pok_code FROM sales s JOIN eet_outbox o ON o.sale_id = s.id WHERE s.id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(sale_pok.as_deref(), Some("POK-CONFIRMED-1"));
        assert_eq!(outbox_status, "sent");
        assert_eq!(outbox_pok.as_deref(), Some("POK-CONFIRMED-1"));
    }

    #[test]
    fn buyer_pii_is_encrypted_in_transit_and_decrypted_on_fetch_p2_21() {
        let mut records = vec![json!({
            "receipt_no": 1,
            "record": {
                "sales": [{
                    "id": 1,
                    "buyer_name": "Jan Novák",
                    "buyer_address": "Dlouhá 1, Praha",
                    "refund_account": "123456789/0800",
                    "total_hale": 10000
                }]
            }
        })];
        encrypt_pii_in_sale_records(&mut records, "secret-device-key-123");
        let s = &records[0]["record"]["sales"][0];
        for f in ["buyer_name", "buyer_address", "refund_account"] {
            let v = s[f].as_str().unwrap();
            assert!(v.starts_with("enc:v1:"), "{f} must be encrypted: {v}");
            assert!(!v.contains("Jan") && !v.contains("Dlouh") && !v.contains("0800"));
        }
        // Wrong key leaves ciphertext undecrypted; right key restores plaintext.
        let mut wrong = records.clone();
        decrypt_pii_in_sale_records(&mut wrong, "wrong-key");
        assert!(wrong[0]["record"]["sales"][0]["buyer_name"].as_str().unwrap().starts_with("enc:v1:"));

        decrypt_pii_in_sale_records(&mut records, "secret-device-key-123");
        assert_eq!(records[0]["record"]["sales"][0]["buyer_name"], "Jan Novák");
        assert_eq!(records[0]["record"]["sales"][0]["buyer_address"], "Dlouhá 1, Praha");
        assert_eq!(records[0]["record"]["sales"][0]["refund_account"], "123456789/0800");
    }
}
