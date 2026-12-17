//! Raw settings storage: the DB-worker bridge and the single-key
//! read/upsert primitives every other module builds on.

use super::models::{SettingsError, SettingsResult};
use super::validation::{is_valid_user_port, json_integer};
use crate::core::config::{DEFAULT_PORT, MAX_USER_PORT, MIN_USER_PORT, SETTINGS_KEY_SERVER_PORT};
use crate::core::db::DbWorker;
use crate::core::error::CoreError;
use rusqlite::{params, Connection};
use serde_json::Value;

/// Runs `f` on the DB worker thread, flattening the worker's
/// `CoreError` channel into [`SettingsError::Database`] (the pages
/// slice's `run` shape).
pub(crate) async fn run<T, F>(worker: &DbWorker, f: F) -> SettingsResult<T>
where
  F: FnOnce(&mut Connection) -> SettingsResult<T> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<SettingsResult<T>, CoreError>(f(conn)))
    .await
    .map_err(SettingsError::Database)?;
  inner
}

/// Reads one raw settings value on an open connection; `None` when the
/// key is absent or the query fails (`readRaw`, `settings/index.ts:81-90`
/// — Bun catches and returns null, so a bad row can never throw here).
pub fn read_raw_core(conn: &Connection, key: &str) -> Option<String> {
  let mut stmt = conn
    .prepare_cached("SELECT value FROM settings WHERE key = ?")
    .ok()?;
  let row: std::result::Result<Option<String>, rusqlite::Error> =
    stmt.query_row(params![key], |row| row.get(0));
  match row {
    Ok(value) => value,
    Err(rusqlite::Error::QueryReturnedNoRows) => None,
    Err(err) => {
      // Bun catches every failure and reads the key as unset, so the
      // caller still falls back to its default. The failure is logged
      // (the SQLite error text only, never the stored value) so a disk
      // error is not indistinguishable from an absent key.
      log::warn!("settings read failed; falling back to the default: {err}");
      None
    }
  }
}

/// Parses stored JSON text; `None` on absent/malformed/`null` input
/// (`parseJson`, `settings/index.ts:101-108`). JSON `false`/`0`/`""`
/// remain `Some` values, distinct from "no usable value".
pub fn parse_json(raw: Option<&str>) -> Option<Value> {
  let raw = raw?;
  match serde_json::from_str::<Value>(raw) {
    Ok(Value::Null) => None,
    Ok(value) => Some(value),
    Err(_) => None,
  }
}

/// Writes one value (upsert) on an open connection (`writeRaw`,
/// `settings/index.ts:93-98`). Parameterized; no user content in SQL.
pub fn write_raw_core(conn: &Connection, key: &str, value: &str) -> SettingsResult<()> {
  // Hot statement: every settings write funnels through this upsert, so
  // it is prepared once per connection and reused from the cache.
  let mut stmt = conn.prepare_cached(
    "INSERT INTO settings (key, value) VALUES (?1, ?2) \
     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
  )?;
  stmt.execute(params![key, value])?;
  Ok(())
}

/// Effective listening port on an open connection (`readServerPort`,
/// `settings/index.ts:114-117`): the persisted value when valid,
/// otherwise the compiled default.
pub fn read_server_port_core(conn: &Connection) -> i64 {
  let raw = read_raw_core(conn, SETTINGS_KEY_SERVER_PORT);
  match parse_json(raw.as_deref()) {
    Some(value) if is_valid_user_port(&value) => {
      json_integer(&value).unwrap_or(i64::from(DEFAULT_PORT))
    }
    _ => i64::from(DEFAULT_PORT),
  }
}

/// Persists the listening port on an open connection
/// (`writeServerPort`, `settings/index.ts:120-126`). Throws (here:
/// [`SettingsError::Invalid`]) on invalid values, writing nothing.
pub fn write_server_port_core(conn: &Connection, port: i64) -> SettingsResult<i64> {
  if !(MIN_USER_PORT..=MAX_USER_PORT).contains(&port) {
    return Err(SettingsError::Invalid(format!(
      "Port must be an integer between {MIN_USER_PORT} and {MAX_USER_PORT}"
    )));
  }
  write_raw_core(conn, SETTINGS_KEY_SERVER_PORT, &port.to_string())?;
  Ok(port)
}
