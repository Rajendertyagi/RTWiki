//! Stage 2 WP-2-B2 verification suite:
//! - Shared Rust/TypeScript preview parity fixture (`tests/fixtures/page-preview-parity.json`)
//! - Depth-safe JSON parsing and `PREVIEW_MAX_BLOCK_DEPTH = 64` enforcement
//! - Unicode-safe UTF-16 truncation (`truncate_utf16_boundary`)
//! - Historical `001_initial` -> `002_page_preview` upgrade (living + trashed backfill)
//! - Historical `001_initial` backup validation and native restoration
//! - Atomic `002_page_preview` rollback on failure
//! - Transactional `preview_text` maintenance across create, update, convert,
//!   duplicate, soft-delete + trash restore, and living revision undo.

#[path = "common/mod.rs"]
mod common;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::migrations::{
  check_against_reference, check_against_reference_with, run_migrations, run_migrations_up_to,
  run_migrations_with, MigrationDef, MIGRATIONS,
};
use rtwiki_lib::core::db::pragmas::apply_pragmas;
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use rtwiki_lib::features::backup::{
  backup_gate, run_native_restore, validate_backup_file, ValidationOutcome,
};
use rtwiki_lib::features::pages::models::{
  truncate_utf16_boundary, ConvertPageInput, CreatePageInput, PageType, RecoveryActor,
  UpdatePageInput,
};
use rtwiki_lib::features::pages::preview::{
  extract_page_plain_text, extract_page_preview_text, extract_page_preview_text_with_limit,
  PREVIEW_MAX_BLOCK_DEPTH,
};
use rtwiki_lib::features::pages::service::{
  convert_page, create_page, duplicate_page, list_page_revisions, restore_page, soft_delete_page,
  update_page, RestorePageInput,
};
use rusqlite::{params, Connection, OpenFlags};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewParityCase {
  name: String,
  page_type: String,
  content: String,
  max_chars: Option<usize>,
  expected_plain: String,
  expected_preview: String,
}

#[test]
fn rust_preview_extractor_matches_shared_typescript_parity_fixture() {
  let cases: Vec<PreviewParityCase> = serde_json::from_str(include_str!(
    "../../tests/fixtures/page-preview-parity.json"
  ))
  .expect("shared parity fixture parses as JSON");
  assert!(!cases.is_empty());

  for case in &cases {
    let page_type = PageType::parse(&case.page_type).unwrap_or_else(|e| {
      panic!(
        "unknown pageType `{}` in case `{}`: {e}",
        case.page_type, case.name
      )
    });
    let actual_plain = extract_page_plain_text(page_type, &case.content);
    assert_eq!(
      actual_plain, case.expected_plain,
      "plain text mismatch for case `{}`",
      case.name
    );
    let actual_preview = match case.max_chars {
      Some(limit) => extract_page_preview_text_with_limit(page_type, &case.content, limit),
      None => extract_page_preview_text(page_type, &case.content),
    };
    assert_eq!(
      actual_preview, case.expected_preview,
      "preview text mismatch for case `{}`",
      case.name
    );
  }
}

#[test]
fn rich_preview_enforces_depth_cap_without_stack_overflow() {
  // Build a 90-level nested BlockNote tree: depths 0..=64 are included,
  // depths 65..=89 are skipped without overflowing the stack.
  let mut json = String::new();
  for depth in 0..90usize {
    json.push_str(&format!(
      "[{{\"type\":\"paragraph\",\"content\":\"L{depth}\",\"children\":"
    ));
  }
  json.push_str("[]");
  for _ in 0..90 {
    json.push_str("}]");
  }

  let plain = extract_page_plain_text(PageType::Rich, &json);
  assert!(plain.contains("L0"), "root depth included");
  assert!(
    plain.contains(&format!("L{PREVIEW_MAX_BLOCK_DEPTH}")),
    "depth == PREVIEW_MAX_BLOCK_DEPTH included"
  );
  assert!(
    !plain.contains(&format!("L{}", PREVIEW_MAX_BLOCK_DEPTH + 1)),
    "depth > PREVIEW_MAX_BLOCK_DEPTH excluded"
  );
}

#[test]
fn rich_preview_enforces_inline_depth_cap_without_stack_overflow() {
  // Build a single paragraph with 90-level nested inline `content` arrays:
  // inline depths 0..=64 are included, depths 65..=89 are skipped cleanly.
  let mut json = String::from("[{\"type\":\"paragraph\",\"content\":");
  for depth in 0..90usize {
    json.push_str(&format!(
      "[{{\"type\":\"link\",\"text\":\"I{depth}\",\"content\":"
    ));
  }
  json.push_str("[]");
  for _ in 0..90 {
    json.push_str("}]");
  }
  json.push_str("}]");

  let plain = extract_page_plain_text(PageType::Rich, &json);
  assert!(plain.contains("I0"), "root inline depth included");
  assert!(
    plain.contains(&format!("I{PREVIEW_MAX_BLOCK_DEPTH}")),
    "inline depth == PREVIEW_MAX_BLOCK_DEPTH included"
  );
  assert!(
    !plain.contains(&format!("I{}", PREVIEW_MAX_BLOCK_DEPTH + 1)),
    "inline depth > PREVIEW_MAX_BLOCK_DEPTH excluded"
  );
}

#[test]
fn pathological_raw_json_nesting_degrades_gracefully_without_stack_overflow() {
  // 1,000 nested JSON arrays exceed serde_json's recursion limit; iterative
  // depth-safe parsing degrades to "" without overflowing the stack.
  let deep = format!("{}{}", "[".repeat(1000), "]".repeat(1000));
  assert_eq!(extract_page_plain_text(PageType::Rich, &deep), "");
  assert_eq!(extract_page_preview_text(PageType::Rich, &deep), "");

  let logger = test_logger();
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  run_migrations_up_to(&mut conn, MIGRATIONS, 1, logger.as_ref()).expect("001_initial");
  conn
    .execute(
      "INSERT INTO pages (id, title, content, page_type) VALUES ('p-deep', 'Deep', ?1, 'rich')",
      params![deep],
    )
    .expect("seed pathological row");

  let applied = run_migrations(&mut conn, logger.as_ref()).expect("002_page_preview succeeds");
  assert_eq!(applied, vec!["001_initial", "002_page_preview"]);
  assert_eq!(read_preview_text(&conn, "p-deep"), "");
}

#[test]
fn truncate_utf16_boundary_never_splits_surrogate_pairs() {
  assert_eq!(truncate_utf16_boundary("hello", 0), "");
  assert_eq!(truncate_utf16_boundary("hello", 3), "hel");
  assert_eq!(truncate_utf16_boundary("hello", 5), "hello");
  assert_eq!(truncate_utf16_boundary("hello", 99), "hello");

  let astral = "\u{1F600}x";
  assert_eq!(truncate_utf16_boundary(astral, 0), "");
  assert_eq!(truncate_utf16_boundary(astral, 1), "");
  assert_eq!(truncate_utf16_boundary(astral, 2), "\u{1F600}");
  assert_eq!(truncate_utf16_boundary(astral, 3), astral);

  let two = "\u{1F600}\u{1F600}";
  assert_eq!(truncate_utf16_boundary(two, 3), "\u{1F600}");
  assert_eq!(truncate_utf16_boundary(two, 4), two);
}

fn read_preview_text(conn: &Connection, page_id: &str) -> String {
  conn
    .query_row(
      "SELECT preview_text FROM pages WHERE id = ?1",
      params![page_id],
      |r| r.get(0),
    )
    .expect("read preview_text")
}

#[test]
fn historical_001_initial_upgrade_backfills_living_and_trashed_pages_for_all_types() {
  let temp = TempDir::new();
  let db_path = temp.join("historical.sqlite");
  let logger = test_logger();

  let mut conn = Connection::open(&db_path).expect("open db");
  apply_pragmas(&conn).expect("pragmas");
  let applied =
    run_migrations_up_to(&mut conn, MIGRATIONS, 1, logger.as_ref()).expect("001_initial");
  assert_eq!(applied, vec!["001_initial"]);

  let seed_rows: [(&str, &str, &str, Option<&str>, &str); 9] = [
    (
      "p-rich",
      "rich",
      r#"[{"type":"paragraph","content":[{"type":"text","text":"Rich hello"}]}]"#,
      None,
      "Rich hello",
    ),
    (
      "p-html",
      "html",
      r#"{"version":3,"html":"<style>.a{}</style><p>Html &amp; text</p>","jsEnabled":false}"#,
      None,
      "Html & text",
    ),
    (
      "p-md",
      "markdown",
      r###"{"markdown":"## Heading\n- **Bold** item"}"###,
      None,
      "Heading Bold item",
    ),
    (
      "p-code",
      "code",
      r#"{"language":"ts","source":"const  x = 1;\nconsole.log(x);"}"#,
      None,
      "const x = 1; console.log(x);",
    ),
    (
      "p-file",
      "file",
      r#"{"displayName":"spec.pdf","detectedFormat":"PDF","url":"/api/attachments/1"}"#,
      None,
      "spec.pdf PDF",
    ),
    (
      "p-render",
      "render",
      r#"{"source":"export default () => <span>Card</span>"}"#,
      None,
      "export default () => <span>Card</span>",
    ),
    (
      "p-diagram",
      "diagram",
      r#"{"source":"graph TD\nA-->B"}"#,
      None,
      "",
    ),
    (
      "p-trashed",
      "markdown",
      r##"{"markdown":"# Trashed **Note**"}"##,
      Some("2026-01-01T00:00:00Z"),
      "Trashed Note",
    ),
    ("p-malformed", "html", "{broken", None, ""),
  ];

  for (id, page_type, content, deleted_at, _) in &seed_rows {
    conn
      .execute(
        "INSERT INTO pages (id, title, content, page_type, deleted_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, format!("Title {id}"), content, page_type, deleted_at],
      )
      .expect("seed historical row");
  }

  // Upgrade forward from 001_initial to latest (001_initial + 002_page_preview).
  let upgraded = run_migrations(&mut conn, logger.as_ref()).expect("upgrade to 002_page_preview");
  assert_eq!(upgraded, vec!["001_initial", "002_page_preview"]);
  assert_eq!(
    check_against_reference(&conn).expect("check reference"),
    None
  );

  for (id, _, _, _, expected_preview) in &seed_rows {
    assert_eq!(
      read_preview_text(&conn, id),
      *expected_preview,
      "backfilled preview mismatch for {id}"
    );
  }
}

#[test]
fn historical_001_initial_upgrade_degrades_unknown_page_type_to_empty() {
  let logger = test_logger();
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  run_migrations_up_to(&mut conn, MIGRATIONS, 1, logger.as_ref()).expect("001_initial");

  conn
    .execute(
      "INSERT INTO pages (id, title, content, page_type) VALUES ('p-unknown', 'Future', '{\"raw\":\"data\"}', 'future_unknown')",
      [],
    )
    .expect("seed unknown page_type row");
  conn
    .execute(
      "INSERT INTO pages (id, title, content, page_type) VALUES ('p-ok', 'Valid', '{\"markdown\":\"# Hello **World**\"}', 'markdown')",
      [],
    )
    .expect("seed valid markdown row");

  let upgraded = run_migrations(&mut conn, logger.as_ref()).expect("upgrade succeeds");
  assert_eq!(upgraded, vec!["001_initial", "002_page_preview"]);
  assert_eq!(read_preview_text(&conn, "p-unknown"), "");
  assert_eq!(read_preview_text(&conn, "p-ok"), "Hello World");
}

#[test]
fn migration_002_page_preview_is_idempotent_on_repeat_runs() {
  let logger = test_logger();
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  run_migrations_up_to(&mut conn, MIGRATIONS, 1, logger.as_ref()).expect("001_initial");

  conn
    .execute(
      "INSERT INTO pages (id, title, content, page_type) VALUES ('p-md', 'Note', '{\"markdown\":\"# First\"}', 'markdown')",
      [],
    )
    .expect("seed page");

  let first = run_migrations(&mut conn, logger.as_ref()).expect("first upgrade");
  assert_eq!(first, vec!["001_initial", "002_page_preview"]);
  assert_eq!(read_preview_text(&conn, "p-md"), "First");

  let second = run_migrations(&mut conn, logger.as_ref()).expect("repeat run");
  assert_eq!(second, vec!["001_initial", "002_page_preview"]);
  assert_eq!(read_preview_text(&conn, "p-md"), "First");
}

#[test]
fn failed_002_page_preview_migration_rolls_back_atomically() {
  fn failing_002_page_preview(db: &mut Connection) -> rtwiki_lib::core::error::Result<()> {
    db.execute_batch("ALTER TABLE pages ADD COLUMN preview_text TEXT NOT NULL DEFAULT '';")?;
    db.execute("UPDATE pages SET preview_text = 'partial'", [])?;
    Err(CoreError::Migration(
      "simulated failure during 002_page_preview backfill".to_string(),
    ))
  }

  let registry: &[MigrationDef] = &[
    MIGRATIONS[0],
    MigrationDef {
      name: "002_page_preview",
      up: failing_002_page_preview,
    },
  ];

  let logger = test_logger();
  let mut conn = Connection::open_in_memory().expect("in-memory db");
  run_migrations_up_to(&mut conn, registry, 1, logger.as_ref()).expect("seed 001_initial");
  conn
    .execute(
      "INSERT INTO pages (id, title, content, page_type) VALUES ('p1', 'Keep', '{\"markdown\":\"# Hi\"}', 'markdown')",
      [],
    )
    .expect("seed page");

  let err = run_migrations_with(&mut conn, registry, logger.as_ref())
    .expect_err("simulated 002 failure must error");
  assert!(err
    .to_string()
    .contains("simulated failure during 002_page_preview"));

  // History stays at 001_initial and schema matches historical prefix 1.
  let history: Vec<String> = {
    let mut stmt = conn
      .prepare("SELECT name FROM _migrations ORDER BY id")
      .expect("prepare");
    stmt
      .query_map([], |r| r.get(0))
      .expect("query")
      .collect::<rusqlite::Result<_>>()
      .expect("collect")
  };
  assert_eq!(history, vec!["001_initial"]);
  assert_eq!(
    check_against_reference_with(&conn, registry, 1).expect("check prefix 1"),
    None
  );

  // `preview_text` column was rolled back cleanly.
  let has_preview_col: bool = {
    let mut stmt = conn
      .prepare("PRAGMA table_info(pages)")
      .expect("table_info");
    let cols: Vec<String> = stmt
      .query_map([], |r| r.get(1))
      .expect("query")
      .collect::<rusqlite::Result<_>>()
      .expect("collect");
    cols.iter().any(|c| c == "preview_text")
  };
  assert!(!has_preview_col, "rolled-back column must not exist");
}

#[tokio::test]
async fn historical_001_initial_backup_restores_and_backfills_living_and_trashed_previews() {
  let temp = TempDir::new();
  let data_dir = temp.join("data");
  let backups_dir = data_dir.join("backups");
  std::fs::create_dir_all(&backups_dir).expect("create dirs");
  let live_db_path = data_dir.join("rtwiki.sqlite");
  let backup_filename = "rtwiki-backup-daily.sqlite";
  let backup_path = backups_dir.join(backup_filename);
  let logger = test_logger();

  // Start a current live DB (at 002_page_preview).
  let worker = Arc::new(
    DbWorker::start(live_db_path.clone(), test_logger())
      .await
      .expect("start live worker"),
  );

  // Create a historical 001_initial backup with living + trashed pages.
  {
    let mut bconn = Connection::open(&backup_path).expect("create historical backup");
    apply_pragmas(&bconn).expect("backup pragmas");
    run_migrations_up_to(&mut bconn, MIGRATIONS, 1, logger.as_ref()).expect("001_initial backup");
    bconn
      .execute(
        "INSERT INTO pages (id, title, content, page_type, deleted_at)
         VALUES ('b-live', 'Live Backup', '{\"markdown\":\"# Restored **Live**\"}', 'markdown', NULL)",
        [],
      )
      .expect("insert live backup row");
    bconn
      .execute(
        "INSERT INTO pages (id, title, content, page_type, deleted_at)
         VALUES ('b-trash', 'Trashed Backup', '{\"version\":3,\"html\":\"<p>Restored <em>Trash</em></p>\"}', 'html', '2026-01-02T00:00:00Z')",
        [],
      )
      .expect("insert trashed backup row");
    bconn
      .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
      .expect("checkpoint backup");
  }

  // Validation accepts the verified historical backup.
  let validation = validate_backup_file(&backup_path, logger.as_ref());
  assert!(
    matches!(validation, ValidationOutcome::Ok(_)),
    "historical 001_initial backup must validate: {validation:?}"
  );

  // Native restore stages, migrates to 002_page_preview, validates latest schema, and activates.
  backup_gate().reset_for_tests();
  rtwiki_lib::features::backup::restore_service::ControlLedger::init_new(&data_dir)
    .expect("control ledger");
  let settlement = run_native_restore(
    worker,
    data_dir.clone(),
    backup_filename.to_string(),
    logger.clone(),
    chrono::Utc::now(),
  )
  .await;
  assert!(
    settlement.is_ok(),
    "historical backup restore must succeed: {settlement:?}"
  );

  // Verify the activated live DB has 002_page_preview and backfilled previews for both rows.
  let restored = Connection::open_with_flags(&live_db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
    .expect("open restored db");
  let migrations: Vec<String> = {
    let mut stmt = restored
      .prepare("SELECT name FROM _migrations ORDER BY id")
      .expect("prepare");
    stmt
      .query_map([], |r| r.get(0))
      .expect("query")
      .collect::<rusqlite::Result<_>>()
      .expect("collect")
  };
  assert_eq!(migrations, vec!["001_initial", "002_page_preview"]);
  assert_eq!(
    check_against_reference(&restored).expect("check restored schema"),
    None
  );
  assert_eq!(read_preview_text(&restored, "b-live"), "Restored Live");
  assert_eq!(read_preview_text(&restored, "b-trash"), "Restored Trash");
}

#[tokio::test]
async fn preview_text_stays_consistent_across_all_write_and_recovery_paths() {
  let temp = TempDir::new();
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(db_path.parent().expect("parent")).expect("create data dir");
  let worker = DbWorker::start(db_path, test_logger())
    .await
    .expect("start worker");

  async fn fetch_preview(w: &DbWorker, id: &str) -> String {
    let id = id.to_string();
    w.submit(move |conn| {
      let preview: String = conn.query_row(
        "SELECT preview_text FROM pages WHERE id = ?1",
        params![id],
        |r| r.get(0),
      )?;
      Ok(preview)
    })
    .await
    .expect("query preview_text")
  }

  // 1. Create HTML page -> preview_text strips markup.
  let created = create_page(
    &worker,
    &CreatePageInput {
      title: "Draft".to_string(),
      page_type: PageType::Html,
      content: r#"{"version":3,"html":"<p>Initial <b>HTML</b> body</p>","jsEnabled":false}"#
        .to_string(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: Some(false),
      is_snippet: Some(false),
    },
  )
  .await
  .expect("create html page");
  assert_eq!(
    fetch_preview(&worker, &created.id).await,
    "Initial HTML body"
  );

  // 2. Title-only update preserves preview_text.
  let renamed = update_page(
    &worker,
    &created.id,
    &UpdatePageInput {
      title: Some("Renamed".to_string()),
      content: None,
      version: created.version,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    Some(RecoveryActor::LocalClient),
  )
  .await
  .expect("rename page")
  .expect("page exists");
  assert_eq!(
    fetch_preview(&worker, &created.id).await,
    "Initial HTML body"
  );

  // 3. Content update recomputes preview_text.
  let edited = update_page(
    &worker,
    &created.id,
    &UpdatePageInput {
      title: None,
      content: Some(
        r#"{"version":3,"html":"<p>Updated snippet text</p>","jsEnabled":false}"#.to_string(),
      ),
      version: renamed.version,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    Some(RecoveryActor::LocalClient),
  )
  .await
  .expect("edit content")
  .expect("page exists");
  assert_eq!(
    fetch_preview(&worker, &created.id).await,
    "Updated snippet text"
  );

  // 4. Duplicate page computes preview_text transactionally.
  let dup = duplicate_page(&worker, &created.id)
    .await
    .expect("duplicate")
    .expect("copy exists");
  assert_eq!(
    fetch_preview(&worker, &dup.id).await,
    "Updated snippet text"
  );

  // 5. Convert page (html -> code) recomputes preview_text under new page_type.
  let converted = convert_page(
    &worker,
    &created.id,
    &ConvertPageInput {
      target_type: PageType::Code,
      expected_version: edited.version,
    },
  )
  .await
  .expect("convert html -> code")
  .expect("converted page exists");
  assert_eq!(converted.page.page_type, PageType::Code);
  let converted_preview = fetch_preview(&worker, &created.id).await;
  assert_eq!(
    converted_preview,
    extract_page_preview_text(PageType::Code, &converted.page.content)
  );
  assert_eq!(converted_preview, "<p>Updated snippet text</p>");

  // 6. Revision undo on a living page restores the earlier revision's preview_text.
  let revisions = list_page_revisions(&worker, &created.id, Some(10))
    .await
    .expect("list revisions");
  assert!(
    !revisions.is_empty(),
    "conversion captured pre-convert revision"
  );
  let pre_convert_rev = &revisions[0];
  let undone = restore_page(
    &worker,
    &created.id,
    &RestorePageInput {
      revision_id: Some(pre_convert_rev.id.clone()),
      require_trashed: false,
      actor: Some(RecoveryActor::LocalClient),
    },
  )
  .await
  .expect("restore living revision")
  .expect("restored page");
  assert_eq!(undone.page_type, PageType::Html);
  assert_eq!(
    fetch_preview(&worker, &created.id).await,
    "Updated snippet text"
  );

  // 7. Soft-delete + trash restore preserves preview_text.
  let trashed = soft_delete_page(&worker, &created.id, Some(RecoveryActor::LocalClient))
    .await
    .expect("soft delete");
  assert!(trashed);
  assert_eq!(
    fetch_preview(&worker, &created.id).await,
    "Updated snippet text"
  );

  let restored = restore_page(
    &worker,
    &created.id,
    &RestorePageInput {
      revision_id: None,
      require_trashed: true,
      actor: Some(RecoveryActor::LocalClient),
    },
  )
  .await
  .expect("restore from trash")
  .expect("restored living page");
  assert_eq!(restored.id, created.id);
  assert_eq!(
    fetch_preview(&worker, &created.id).await,
    "Updated snippet text"
  );

  let shutdown = worker.close(Duration::from_secs(5)).await.full_save;
  assert!(shutdown.ok);
}
