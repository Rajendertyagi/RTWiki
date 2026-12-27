use super::*;

type MasterRow = (String, String, String, Option<String>);
type SettingRow = (String, String);
type CountMap = BTreeMap<String, i64>;

// (1) Fresh DB: single consolidated baseline migration, required set, tables,
//     settings defaults, PRAGMA readbacks.
#[tokio::test]
async fn fresh_db_applies_baseline_migration_with_exact_defaults_and_pragmas() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  let names = migration_names(&worker).await;
  assert_eq!(names, EXPECTED_MIGRATIONS.to_vec());
  assert_eq!(
    required_migration_names(),
    EXPECTED_MIGRATIONS.to_vec(),
    "required set is derived from the migration calls, in order"
  );

  let tables: Vec<String> = worker
    .submit(|conn| {
      let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') OR type = 'table'",
      )?;
      // sqlite_master rows for tables (virtual FTS5 shadow tables included).
      let mapped = stmt.query_map([], |row| row.get::<_, String>(0))?;
      let mut out = Vec::new();
      for name in mapped {
        out.push(name?);
      }
      Ok(out)
    })
    .await
    .expect("table list query");
  for expected in [
    "pages",
    "search_index",
    "search_index_fts",
    "page_links",
    "schedule_entries",
    "reminders",
    "schedule_presets",
    "attachments",
    "settings",
    "import_sources",
    "page_revisions",
    "operation_log",
    "_migrations",
  ] {
    assert!(
      tables.iter().any(|t| t == expected),
      "table {expected} must exist (have: {tables:?})"
    );
  }

  let settings: Vec<(String, String)> = worker
    .submit(|conn| {
      let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
      let mapped = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
      })?;
      let mut out = Vec::new();
      for row in mapped {
        out.push(row?);
      }
      Ok(out)
    })
    .await
    .expect("settings query");
  let expected_settings: Vec<(String, String)> = vec![
    (
      "backup.slots".to_string(),
      "{\"slots\":{\"daily\":{\"enabled\":true,\"intervalHours\":24,\"lastRunAt\":null},\"weekly\":{\"enabled\":true,\"intervalHours\":168,\"lastRunAt\":null},\"monthly\":{\"enabled\":true,\"intervalHours\":720,\"lastRunAt\":null}}}".to_string(),
    ),
    ("desktop.closeBehavior".to_string(), "\"ask\"".to_string()),
    (
      "desktop.rememberCloseChoice".to_string(),
      "false".to_string(),
    ),
    ("server.port".to_string(), "8080".to_string()),
  ];
  assert_eq!(settings, expected_settings);

  let pragmas = worker
    .submit(|conn| {
      let page_size: i64 = conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
      let auto_vacuum: i64 = conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
      let journal_mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
      let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
      let synchronous: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
      let busy_timeout: i64 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
      Ok((
        page_size,
        auto_vacuum,
        journal_mode,
        foreign_keys,
        synchronous,
        busy_timeout,
      ))
    })
    .await
    .expect("pragma readbacks");
  assert_eq!(pragmas.0, 8192, "page_size");
  assert_eq!(pragmas.1, 2, "auto_vacuum = INCREMENTAL");
  assert_eq!(pragmas.2.to_lowercase(), "wal", "journal_mode");
  assert_eq!(pragmas.3, 1, "foreign_keys ON");
  assert_eq!(pragmas.4, 2, "synchronous = FULL");
  assert_eq!(pragmas.5, 5000, "busy_timeout");

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "clean shutdown checkpoint: {result:?}");
}

// (1b) Amendment 1 — schema+data snapshot parity vs the Bun golden
// fixture (exit-gate bullet 3: "Schema and stored data snapshots
// match"). The fixture was generated 2026-12-16 by a temp Bun script
// outside the repo (`D:\Coding\OpenCode\user\tmp\opencode\gen-bun-snapshot.ts`,
// run with `bun run` from the repo root): it created a fresh temp DB
// through the production Bun path (`initDatabase` + `runMigrations`
// from `src/server/database/`), then dumped normalized `sqlite_master`
// rows (type, name, tbl_name, sql), all `settings` rows ordered by
// key, and row counts for pages/attachments/settings/_migrations.
// The fixture's `_generated` field records the same. Do not hand-edit
// the fixture to hide a diff: if this test fails on a genuine schema
// difference, fix the Rust port (or report the difference) instead.
#[tokio::test]
async fn fresh_db_matches_bun_golden_snapshot() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  let (master, settings, counts): (Vec<MasterRow>, Vec<SettingRow>, CountMap) = worker
    .submit(|conn| {
      let mut stmt = conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name, tbl_name",
      )?;
      let mapped = stmt.query_map([], |row| {
        Ok((
          row.get::<_, String>(0)?,
          row.get::<_, String>(1)?,
          row.get::<_, String>(2)?,
          row.get::<_, Option<String>>(3)?,
        ))
      })?;
      let mut master = Vec::new();
      for row in mapped {
        master.push(row?);
      }
      let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
      let mapped = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
      })?;
      let mut settings = Vec::new();
      for row in mapped {
        settings.push(row?);
      }
      let mut counts = BTreeMap::new();
      for table in ["pages", "attachments", "settings", "_migrations"] {
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        counts.insert(table.to_string(), n);
      }
      Ok((master, settings, counts))
    })
    .await
    .expect("snapshot dump");

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");

  let fixture: serde_json::Value =
    serde_json::from_str(include_str!("../fixtures/bun_schema_snapshot.json"))
      .expect("golden fixture parses as JSON");

  // Quoted-token-aware DDL spacing normalizer for Bun's `ALTER TABLE`-evolved
  // `sqlite_master.sql` strings (`"( id"`, `" ,"`, `" )"`), without touching
  // any characters inside SQL string or identifier quotes (`A11`).
  let normalize_for_bun_parity = |raw: &str| {
    let base = normalize_sql(raw);
    let base = if let Some(rest) = base.strip_prefix("CREATE TABLE \"attachments\" (") {
      format!("CREATE TABLE attachments ({rest}")
    } else {
      base
    };
    let mut out = String::with_capacity(base.len());
    let chars: Vec<char> = base.chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < chars.len() {
      let ch = chars[i];
      if let Some(q) = quote {
        out.push(ch);
        if ch == q {
          if q != ']' && i + 1 < chars.len() && chars[i + 1] == q {
            out.push(chars[i + 1]);
            i += 1;
          } else {
            quote = None;
          }
        }
        i += 1;
        continue;
      }
      match ch {
        '\'' | '"' | '`' => {
          quote = Some(ch);
          out.push(ch);
        }
        '[' => {
          quote = Some(']');
          out.push(ch);
        }
        ' ' if i + 1 < chars.len() && matches!(chars[i + 1], ')' | ',') => {}
        '(' if i + 1 < chars.len() && chars[i + 1] == ' ' => {
          out.push('(');
          i += 1;
        }
        _ => out.push(ch),
      }
      i += 1;
    }
    out
  };
  let mut fixture_master: Vec<(String, String, String, Option<String>)> = fixture["sqlite_master"]
    .as_array()
    .expect("fixture sqlite_master is an array")
    .iter()
    .map(|row| {
      (
        row["type"].as_str().expect("fixture type").to_string(),
        row["name"].as_str().expect("fixture name").to_string(),
        row["tbl_name"]
          .as_str()
          .expect("fixture tbl_name")
          .to_string(),
        row["sql"].as_str().map(normalize_for_bun_parity),
      )
    })
    .collect();
  let mut rust_master: Vec<(String, String, String, Option<String>)> = master
    .into_iter()
    .map(|(ty, name, tbl_name, sql)| {
      (
        ty,
        name,
        tbl_name,
        sql.as_deref().map(normalize_for_bun_parity),
      )
    })
    .collect();
  fixture_master.sort();
  rust_master.sort();
  let fixture_set: BTreeSet<_> = fixture_master.into_iter().collect();
  let rust_set: BTreeSet<_> = rust_master.into_iter().collect();
  if rust_set != fixture_set {
    let only_rust: Vec<_> = rust_set.difference(&fixture_set).collect();
    let only_fixture: Vec<_> = fixture_set.difference(&rust_set).collect();
    panic!(
      "fresh Rust DB schema differs from the Bun golden snapshot \
       (genuine difference — do not normalize it away)\n\
       only in Rust ({}):\n{only_rust:#?}\n\
       only in Bun fixture ({}):\n{only_fixture:#?}",
      only_rust.len(),
      only_fixture.len()
    );
  }

  let fixture_settings: Vec<(String, String)> = fixture["settings"]
    .as_array()
    .expect("fixture settings is an array")
    .iter()
    .map(|row| {
      (
        row["key"]
          .as_str()
          .expect("fixture settings key")
          .to_string(),
        row["value"]
          .as_str()
          .expect("fixture settings value")
          .to_string(),
      )
    })
    .collect();
  assert_eq!(
    settings, fixture_settings,
    "settings rows match the Bun golden snapshot exactly"
  );

  // Package A consolidated the 17 historical migrations into `001_initial`,
  // so `_migrations` has 1 row while all schema objects, settings, and data
  // tables match the Bun golden snapshot identically.
  assert_eq!(counts.get("_migrations"), Some(&1));
  let mut fixture_counts = BTreeMap::new();
  for (key, value) in fixture["counts"]
    .as_object()
    .expect("fixture counts object")
  {
    if key == "_migrations" {
      continue;
    }
    fixture_counts.insert(
      key.clone(),
      value.as_i64().expect("fixture count is an integer"),
    );
  }
  let mut rust_counts = counts;
  rust_counts.remove("_migrations");
  assert_eq!(
    rust_counts, fixture_counts,
    "non-migration row counts match the Bun golden snapshot"
  );
}

// (2) Reopen: migrations recognised already-applied, data survives.
#[tokio::test]
async fn reopen_recognises_migrations_and_preserves_rows() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);

  let worker = start_worker(&db_path, &attachments_dir).await;
  insert_page(&worker, "page-1", "Survivor").await;
  let before = migration_names(&worker).await;
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "first shutdown: {result:?}");

  let worker = start_worker(&db_path, &attachments_dir).await;
  let after = migration_names(&worker).await;
  assert_eq!(after, before, "_migrations unchanged on reopen");
  assert_eq!(after, EXPECTED_MIGRATIONS.to_vec());
  let title: String = worker
    .submit(|conn| {
      Ok(
        conn.query_row("SELECT title FROM pages WHERE id = 'page-1'", [], |r| {
          r.get::<_, String>(0)
        })?,
      )
    })
    .await
    .expect("read surviving page");
  assert_eq!(title, "Survivor");
  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "second shutdown: {result:?}");
}

// (3) Final schema shape for attachments and pages.
#[tokio::test]
async fn final_schema_shape_matches_bun_end_state() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  let attachment_cols = table_columns(&worker, "attachments").await;
  assert!(
    !attachment_cols.iter().any(|c| c == "stored_name"),
    "stored_name dropped by 008: {attachment_cols:?}"
  );
  for expected in [
    "data",
    "kind",
    "extracted_text",
    "bytes_stored",
    "deleted_at",
  ] {
    assert!(
      attachment_cols.iter().any(|c| c == expected),
      "attachments.{expected} present: {attachment_cols:?}"
    );
  }

  let page_cols = table_columns(&worker, "pages").await;
  for expected in [
    "structure_version",
    "icon",
    "color",
    "is_template",
    "is_snippet",
  ] {
    assert!(
      page_cols.iter().any(|c| c == expected),
      "pages.{expected} present: {page_cols:?}"
    );
  }

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");
}

// (4) BLOB round-trip + signature-less NULL-data row.
#[tokio::test]
async fn blob_round_trip_and_signatureless_null_row() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);
  let worker = start_worker(&db_path, &attachments_dir).await;

  worker
    .submit(|conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, data, kind, bytes_stored) \
         VALUES ('att-blob', 'image/png', 4, X'DEADBEEF', 'image', 1)",
        [],
      )?;
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, data, kind, bytes_stored, extracted_text) \
         VALUES ('att-text', 'text/plain', 5, NULL, 'document', 0, 'hello')",
        [],
      )?;
      Ok(())
    })
    .await
    .expect("insert attachments");

  let (blob, text_data, text_bytes_stored): (Vec<u8>, Option<Vec<u8>>, i64) = worker
    .submit(|conn| {
      let blob: Vec<u8> = conn.query_row(
        "SELECT data FROM attachments WHERE id = 'att-blob'",
        [],
        |r| r.get(0),
      )?;
      let text_data: Option<Vec<u8>> = conn.query_row(
        "SELECT data FROM attachments WHERE id = 'att-text'",
        [],
        |r| r.get(0),
      )?;
      let text_bytes_stored: i64 = conn.query_row(
        "SELECT bytes_stored FROM attachments WHERE id = 'att-text'",
        [],
        |r| r.get(0),
      )?;
      Ok((blob, text_data, text_bytes_stored))
    })
    .await
    .expect("read attachments back");
  assert_eq!(blob, vec![0xDE, 0xAD, 0xBE, 0xEF]);
  assert_eq!(text_data, None, "signature-less row keeps NULL data");
  assert_eq!(text_bytes_stored, 0);

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");
}
