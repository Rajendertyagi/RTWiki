use super::*;
use rtwiki_lib::core::db::migrations::{check_against_reference, run_migrations_up_to, MIGRATIONS};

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

// (1b) Independent schema invariants & `001_initial` -> `002_page_preview`
// historical upgrade check (replaces the retired Bun golden snapshot fixture
// once WP-2-B2 intentionally diverges from the Bun-era schema by adding
// `pages.preview_text`).
#[tokio::test]
async fn fresh_and_upgraded_db_satisfy_reference_schema_and_backfill_previews() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let (db_path, attachments_dir) = db_and_attachments(&temp);

  // Seed a historical `001_initial` database with both living and trashed rows.
  {
    let mut conn = Connection::open(&db_path).expect("open historical db");
    let report = apply_pragmas(&conn).expect("apply pragmas");
    assert!(report.storage_stale.is_empty());
    let applied =
      run_migrations_up_to(&mut conn, MIGRATIONS, 1, test_logger().as_ref()).expect("001_initial");
    assert_eq!(applied, vec!["001_initial"]);
    conn
      .execute(
        "INSERT INTO pages (id, title, content, page_type, deleted_at)
         VALUES ('living-md', 'Living MD', '{\"markdown\":\"# Hello **World**\"}', 'markdown', NULL)",
        [],
      )
      .expect("insert living page");
    conn
      .execute(
        "INSERT INTO pages (id, title, content, page_type, deleted_at)
         VALUES ('trashed-html', 'Trashed HTML', '{\"version\":3,\"html\":\"<p>Trashed <b>copy</b></p>\"}', 'html', '2026-01-01T00:00:00Z')",
        [],
      )
      .expect("insert trashed page");
  }

  // Starting the worker upgrades `001_initial` -> `002_page_preview`.
  let worker = start_worker(&db_path, &attachments_dir).await;
  assert_eq!(migration_names(&worker).await, EXPECTED_MIGRATIONS.to_vec());

  let (living_preview, trashed_preview, mismatch) = worker
    .submit(|conn| {
      let living: String = conn.query_row(
        "SELECT preview_text FROM pages WHERE id = 'living-md'",
        [],
        |r| r.get(0),
      )?;
      let trashed: String = conn.query_row(
        "SELECT preview_text FROM pages WHERE id = 'trashed-html'",
        [],
        |r| r.get(0),
      )?;
      let mismatch = check_against_reference(conn).map_err(CoreError::Migration)?;
      Ok((living, trashed, mismatch))
    })
    .await
    .expect("verify upgraded previews and reference schema");

  assert_eq!(living_preview, "Hello World");
  assert_eq!(trashed_preview, "Trashed copy");
  assert_eq!(
    mismatch, None,
    "upgraded schema must match authoritative latest reference schema"
  );

  let result = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(result.ok, "shutdown: {result:?}");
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
    "preview_text",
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
