//! WP-2-C regression suite: version-safe no-op writes, scoped derived-state
//! repair, metadata vs. no-op semantics, diagram edit parity, max safe version,
//! competing writers, and transactional rollback on unexpected missing rows.

mod common;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use rtwiki_lib::features::import::models::{
  AttachToPage, IngestRejectionReason, PreparedAttachment, PreparedImport,
};
use rtwiki_lib::features::import::pipeline::{commit_prepared_import_core, CommitError};
use rtwiki_lib::features::pages::diagrams::{update_diagram_source, VisualPageDiagramLanguage};
use rtwiki_lib::features::pages::models::{
  ConvertPageInput, CreatePageInput, NoteColor, NoteIcon, PageError, PageType, UpdatePageInput,
  MAX_SAFE_JS_INT,
};
use rtwiki_lib::features::pages::{repo, service};
use rusqlite::{params, OptionalExtension};
use serde_json::json;
use std::time::Duration;

async fn start_worker(temp: &TempDir) -> DbWorker {
  let db_path = temp.join("data/rtwiki.sqlite");
  std::fs::create_dir_all(temp.join("data")).expect("create data dir");
  DbWorker::start(db_path, test_logger())
    .await
    .expect("start worker")
}

async fn total_changes(worker: &DbWorker) -> u64 {
  worker
    .submit(|conn| Ok(conn.total_changes()))
    .await
    .expect("total_changes")
}

async fn count_sql(worker: &DbWorker, sql: &str) -> i64 {
  let sql = sql.to_string();
  worker
    .submit(move |conn| Ok(conn.query_row(&sql, [], |r| r.get::<_, i64>(0))?))
    .await
    .expect("count_sql")
}

async fn search_row(worker: &DbWorker, id: &str) -> Option<(String, String)> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      Ok(
        conn
          .query_row(
            "SELECT title, content FROM search_index WHERE page_id = ?1",
            params![id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
          )
          .optional()?,
      )
    })
    .await
    .expect("search_row")
}

fn rich_doc(text: &str) -> String {
  json!([{"type": "paragraph", "content": [{"type": "text", "text": text, "styles": {}}]}])
    .to_string()
}

fn rich_link_doc(target_id: &str, text: &str) -> String {
  json!([{
    "type": "paragraph",
    "content": [
      {"type": "text", "text": text, "styles": {}},
      {"type": "link", "href": format!("#/page/{target_id}"), "content": [{"type": "text", "text": "ref", "styles": {}}]}
    ]
  }])
  .to_string()
}

fn create_input(title: &str, page_type: PageType, content: &str) -> CreatePageInput {
  CreatePageInput {
    title: title.to_string(),
    page_type,
    content: content.to_string(),
    parent_id: None,
    icon: None,
    color: None,
    template_id: None,
    is_template: None,
    is_snippet: None,
  }
}

#[tokio::test]
async fn stale_empty_and_identical_updates_conflict_while_current_noops_write_zero_rows() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Doc", PageType::Rich, &rich_doc("hello")),
  )
  .await
  .expect("create");
  let v2 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("Doc v2".to_string()),
      content: None,
      version: 1,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("bump")
  .expect("exists");
  assert_eq!(v2.version, 2);

  let c0 = total_changes(&worker).await;

  // Stale empty `{ version: 1 }` -> VersionConflict (service & repo).
  let err_empty = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 1,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect_err("stale empty must conflict");
  assert!(matches!(
    err_empty,
    PageError::VersionConflict {
      expected: 1,
      actual: 2
    }
  ));

  let err_repo_empty = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect_err("stale repo empty must conflict");
  assert!(matches!(
    err_repo_empty,
    PageError::VersionConflict {
      expected: 1,
      actual: 2
    }
  ));

  // Stale identical payload -> VersionConflict.
  let err_ident = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some(v2.title.clone()),
      content: Some(v2.content.clone()),
      version: 1,
      icon: Some(None),
      color: Some(None),
      is_template: Some(false),
      is_snippet: Some(false),
    },
    None,
  )
  .await
  .expect_err("stale identical must conflict");
  assert!(matches!(
    err_ident,
    PageError::VersionConflict {
      expected: 1,
      actual: 2
    }
  ));

  // Current empty, identical, and no-op explicit null clears -> zero DB writes.
  let noop_empty = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 2,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("empty noop")
  .expect("exists");
  assert_eq!(noop_empty.version, 2);
  assert_eq!(noop_empty.updated_at, v2.updated_at);

  let noop_identical = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some(v2.title.clone()),
      content: Some(v2.content.clone()),
      version: 2,
      icon: Some(None),
      color: Some(None),
      is_template: Some(false),
      is_snippet: Some(false),
    },
    None,
  )
  .await
  .expect("identical noop")
  .expect("exists");
  assert_eq!(noop_identical.version, 2);
  assert_eq!(noop_identical.updated_at, v2.updated_at);

  assert_eq!(
    total_changes(&worker).await - c0,
    0,
    "stale conflicts and current no-ops must execute zero DB writes"
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    1
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await,
    1
  );

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn metadata_changes_explicit_null_clears_mixed_fields_and_invalid_content_order() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Meta", PageType::Rich, &rich_doc("body text")),
  )
  .await
  .expect("create");

  // 1. Actual metadata change (set icon + color) -> Mutate with revision + op_log,
  //    skipping search_index write because title/content did not change.
  let c0 = total_changes(&worker).await;
  let v2 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 1,
      icon: Some(Some(NoteIcon::Book)),
      color: Some(Some(NoteColor::Blue)),
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("set metadata")
  .expect("exists");
  assert_eq!(v2.version, 2);
  assert_eq!(v2.icon, Some(NoteIcon::Book));
  assert_eq!(v2.color, Some(NoteColor::Blue));
  // Expected writes: 1 revision insert + 1 pages update + 1 operation_log insert = 3 (no search_index write!).
  assert_eq!(total_changes(&worker).await - c0, 3);
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    1
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await,
    1
  );

  // 2. Unchanged metadata -> 0 writes.
  let c1 = total_changes(&worker).await;
  let still_v2 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 2,
      icon: Some(Some(NoteIcon::Book)),
      color: Some(Some(NoteColor::Blue)),
      is_template: Some(false),
      is_snippet: Some(false),
    },
    None,
  )
  .await
  .expect("unchanged metadata")
  .expect("exists");
  assert_eq!(still_v2.version, 2);
  assert_eq!(total_changes(&worker).await - c1, 0);

  // 3. Explicit null clears icon & color -> Mutate.
  let v3 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 2,
      icon: Some(None),
      color: Some(None),
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("clear metadata")
  .expect("exists");
  assert_eq!(v3.version, 3);
  assert_eq!(v3.icon, None);
  assert_eq!(v3.color, None);

  // 4. Mixed real title + identical content -> bumps once, updates search_index title.
  let v4 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("Meta Renamed".to_string()),
      content: Some(v3.content.clone()),
      version: 3,
      icon: Some(None),
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("mixed update")
  .expect("exists");
  assert_eq!(v4.version, 4);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Meta Renamed".to_string(), "body text".to_string()))
  );

  // 5. Invalid replacement content rejected BEFORE no-op even when identical to malformed stored content.
  let bad_content = "not-valid-rich-json";
  let pid = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET content = ?1 WHERE id = ?2",
        params![bad_content, pid],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt content");
  let err_invalid = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: Some(bad_content.to_string()),
      version: 4,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect_err("invalid content must fail before noop");
  assert!(matches!(err_invalid, PageError::PageValidation(_)));

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn derived_state_repair_and_repo_direct_search_preservation_and_max_safe_version() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(&worker, &create_input("Target", PageType::Markdown, ""))
    .await
    .expect("target");
  let page = service::create_page(
    &worker,
    &create_input(
      "Origin",
      PageType::Rich,
      &rich_link_doc(&target.id, "hello link"),
    ),
  )
  .await
  .expect("origin");

  // 1. Corrupt all three derived stores: preview_text, search_index, page_links.
  let pid = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET preview_text = 'STALE' WHERE id = ?1",
        params![pid],
      )?;
      conn.execute("DELETE FROM search_index WHERE page_id = ?1", params![pid])?;
      conn.execute("DELETE FROM page_links WHERE source_id = ?1", params![pid])?;
      Ok(())
    })
    .await
    .expect("corrupt derived");

  let repaired = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some(page.title.clone()),
      content: Some(page.content.clone()),
      version: 1,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("repair derived")
  .expect("exists");
  assert_eq!(repaired.version, 1, "derived repair must not bump version");
  assert_eq!(repaired.updated_at, page.updated_at);
  assert_eq!(repaired.preview, page.preview);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Origin".to_string(), "hello link ref".to_string()))
  );
  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &page.id)
      .await
      .expect("links"),
    vec![target.id.clone()]
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    0
  );
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await,
    0
  );

  // 2. Unchanged repository-direct save with search_content: None preserves valid
  //    service-extracted search_index.content (zero writes when clean, title-only repair if drifted).
  let c0 = total_changes(&worker).await;
  let repo_noop = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      content: Some(page.content.clone()),
      search_content: None,
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("repo noop")
  .expect("exists");
  assert_eq!(repo_noop.version, 1);
  assert_eq!(total_changes(&worker).await - c0, 0);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Origin".to_string(), "hello link ref".to_string()))
  );

  // Drift search_index.title only; unchanged repo-direct save fixes title while preserving extracted content.
  let pid2 = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE search_index SET title = 'WRONG' WHERE page_id = ?1",
        params![pid2],
      )?;
      Ok(())
    })
    .await
    .expect("drift search title");
  let _ = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      content: Some(page.content.clone()),
      search_content: None,
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("repo title repair")
  .expect("exists");
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Origin".to_string(), "hello link ref".to_string()))
  );

  // 2b. Search-only repo update contract: changes no page field, so returns existing
  //     page with zero DB writes and does NOT overwrite search_index.
  let c_search_noop = total_changes(&worker).await;
  let search_only = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      search_content: Some("custom search index text".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("search-only repo update")
  .expect("exists");
  assert_eq!(search_only.version, 1);
  assert_eq!(search_only.updated_at, page.updated_at);
  assert_eq!(total_changes(&worker).await - c_search_noop, 0);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Origin".to_string(), "hello link ref".to_string()))
  );

  // 3. MAX_SAFE_JS_INT: no-op and derived-only preview_text repair succeed; real write overflows.
  let pid3 = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET version = ?1, preview_text = 'STALE_MAX' WHERE id = ?2",
        params![MAX_SAFE_JS_INT, pid3],
      )?;
      Ok(())
    })
    .await
    .expect("set max version");

  let repaired_max = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: Some(page.content.clone()),
      version: MAX_SAFE_JS_INT,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("derived repair at MAX_SAFE_JS_INT must succeed")
  .expect("exists");
  assert_eq!(repaired_max.version, MAX_SAFE_JS_INT);
  assert_eq!(repaired_max.preview, page.preview);

  let c_max = total_changes(&worker).await;
  let noop_max = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some(page.title.clone()),
      content: None,
      version: MAX_SAFE_JS_INT,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("noop at MAX_SAFE_JS_INT must succeed")
  .expect("exists");
  assert_eq!(noop_max.version, MAX_SAFE_JS_INT);
  assert_eq!(total_changes(&worker).await - c_max, 0);

  let err_overflow = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("Overflow".to_string()),
      content: None,
      version: MAX_SAFE_JS_INT,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect_err("real mutation at MAX_SAFE_JS_INT must overflow");
  assert!(matches!(
    err_overflow,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    0
  );

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn competing_writers_and_post_capture_missing_row_rollback() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(&worker, &create_input("Race", PageType::Markdown, ""))
    .await
    .expect("create");

  // 1. Competing writers on version 1: exactly one succeeds, one gets VersionConflict.
  let input_a = UpdatePageInput {
    title: Some("Writer A".to_string()),
    content: None,
    version: 1,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  };
  let input_b = UpdatePageInput {
    title: Some("Writer B".to_string()),
    content: None,
    version: 1,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  };
  let (r1, r2) = tokio::join!(
    service::update_page(&worker, &page.id, &input_a, None),
    service::update_page(&worker, &page.id, &input_b, None),
  );
  let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
  let conflict_count = usize::from(matches!(r1, Err(PageError::VersionConflict { .. })))
    + usize::from(matches!(r2, Err(PageError::VersionConflict { .. })));
  assert_eq!(ok_count, 1);
  assert_eq!(conflict_count, 1);
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    1
  );

  // 2. Unexpected missing row AFTER capture_revision_core must roll back transaction
  //    (no orphaned page_revisions row) for both update_page and convert_page.
  let code_page = service::create_page(&worker, &create_input("Code", PageType::Code, ""))
    .await
    .expect("create code");

  worker
    .submit(|conn| {
      conn.execute_batch(
        "CREATE TRIGGER vanish_page_after_rev AFTER INSERT ON page_revisions
         BEGIN DELETE FROM pages WHERE id = NEW.page_id; END;",
      )?;
      Ok(())
    })
    .await
    .expect("create trigger");

  let revs_before = count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await;
  let err_upd = service::update_page(
    &worker,
    &code_page.id,
    &UpdatePageInput {
      title: Some("Vanish".to_string()),
      content: None,
      version: 1,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect_err("disappeared row must fail and roll back");
  assert!(matches!(
    err_upd,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    revs_before,
    "captured before_update revision must roll back on update_page"
  );

  let err_conv = service::convert_page(
    &worker,
    &code_page.id,
    &ConvertPageInput {
      target_type: PageType::Markdown,
      expected_version: 1,
    },
  )
  .await
  .expect_err("disappeared row must fail and roll back on convert_page");
  assert!(matches!(
    err_conv,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    revs_before,
    "captured before_update revision must roll back on convert_page"
  );

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn diagram_edit_identical_complete_source_and_rich_array_and_stale_conflict() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Long diagram source exceeding preview truncation, stored as multi-node PlainContent[]
  // with extra formatting styles and omitted props.language (defaults to mermaid).
  let long_tail = " --> NodeX".repeat(60);
  let full_source = format!("graph TD\n  A{long_tail}");
  let rich_array_content = json!([{
    "type": "diagram",
    "content": [
      {"type": "text", "text": "graph TD\n  A", "styles": {"bold": true}},
      {"type": "text", "text": long_tail, "styles": {}}
    ]
  }])
  .to_string();

  // Pure function preserves verbatim stored JSON (including multi-node PlainContent[]) when unchanged.
  let verbatim = update_diagram_source(&PageType::Rich, &rich_array_content, 0, &full_source, None)
    .expect("unchanged rich array");
  assert_eq!(verbatim, rich_array_content);

  let verbatim_explicit_lang = update_diagram_source(
    &PageType::Rich,
    &rich_array_content,
    0,
    &full_source,
    Some(VisualPageDiagramLanguage::Mermaid),
  )
  .expect("unchanged rich array explicit default lang");
  assert_eq!(verbatim_explicit_lang, rich_array_content);

  // End-to-end service edit on identical source -> 0 DB writes, same version, no revision.
  let page = service::create_page(
    &worker,
    &create_input("Rich Diagram", PageType::Rich, &rich_array_content),
  )
  .await
  .expect("create");
  let c0 = total_changes(&worker).await;
  let same = service::edit_diagram_source(&worker, &page.id, 0, &full_source, None, 1)
    .await
    .expect("identical diagram edit");
  assert_eq!(same.version, 1);
  assert_eq!(same.content, rich_array_content);
  assert_eq!(total_changes(&worker).await - c0, 0);
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await,
    0
  );

  // Real edit bumps version to 2, then stale identical edit at version 1 must 409.
  let v2 = service::edit_diagram_source(&worker, &page.id, 0, "graph LR\n  X --> Y", None, 1)
    .await
    .expect("real diagram edit");
  assert_eq!(v2.version, 2);

  let err_stale =
    service::edit_diagram_source(&worker, &page.id, 0, "graph LR\n  X --> Y", None, 1)
      .await
      .expect_err("stale identical diagram edit must conflict");
  assert!(matches!(
    err_stale,
    PageError::VersionConflict {
      expected: 1,
      actual: 2
    }
  ));

  // Standalone Diagram page identical edit (different key order in raw JSON) -> 0 DB writes.
  let raw_diagram = r#"{"blocks":[{"source":"graph TD\n  A --> B","id":"b1","language":"mermaid"}],"type":"diagram","version":2}"#;
  let dpage = service::create_page(
    &worker,
    &create_input("Visual Diagram", PageType::Diagram, raw_diagram),
  )
  .await
  .expect("create diagram");
  let c1 = total_changes(&worker).await;
  let dsame = service::edit_diagram_source(
    &worker,
    &dpage.id,
    0,
    "graph TD\n  A --> B",
    Some(VisualPageDiagramLanguage::Mermaid),
    1,
  )
  .await
  .expect("identical visual diagram edit");
  assert_eq!(dsame.version, 1);
  assert_eq!(dsame.content, raw_diagram);
  assert_eq!(total_changes(&worker).await - c1, 0);

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn title_and_metadata_mutations_preserve_extracted_search_and_repair_missing_row() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Alpha", PageType::Rich, &rich_doc("searchable plain text")),
  )
  .await
  .expect("create");
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Alpha".to_string(), "searchable plain text".to_string()))
  );

  // Service metadata-only mutation: pages + page_revisions + operation_log = 3 writes (0 search_index writes).
  let c0 = total_changes(&worker).await;
  let v2 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      icon: Some(Some(NoteIcon::Book)),
      color: None,
      is_template: None,
      is_snippet: None,
      version: 1,
    },
    None,
  )
  .await
  .expect("service metadata update")
  .expect("page");
  assert_eq!(v2.version, 2);
  assert_eq!(v2.icon, Some(NoteIcon::Book));
  assert_eq!(total_changes(&worker).await - c0, 3);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Alpha".to_string(), "searchable plain text".to_string()))
  );

  // Repo-direct metadata-only mutation: 1 write (pages only, 0 search_index writes) and preserves extracted search text.
  let c1 = total_changes(&worker).await;
  let v3 = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      color: Some(Some(NoteColor::Blue)),
      version: 2,
      ..Default::default()
    },
  )
  .await
  .expect("repo metadata update")
  .expect("page");
  assert_eq!(v3.version, 3);
  assert_eq!(v3.color, Some(NoteColor::Blue));
  assert_eq!(total_changes(&worker).await - c1, 1);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Alpha".to_string(), "searchable plain text".to_string()))
  );

  // Repo-direct title-only mutation: updates search_index.title while preserving extracted search_index.content.
  let c2 = total_changes(&worker).await;
  let v4 = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      title: Some("Beta".to_string()),
      version: 3,
      ..Default::default()
    },
  )
  .await
  .expect("repo title update")
  .expect("page");
  assert_eq!(v4.version, 4);
  assert_eq!(total_changes(&worker).await - c2, 2);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Beta".to_string(), "searchable plain text".to_string()))
  );

  // Missing search_index row is repaired on service title-only mutation.
  let del_id = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "DELETE FROM search_index WHERE page_id = ?1",
        params![del_id],
      )?;
      Ok(())
    })
    .await
    .expect("delete search row");
  assert!(search_row(&worker, &page.id).await.is_none());
  let v5 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("Gamma".to_string()),
      content: None,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
      version: 4,
    },
    None,
  )
  .await
  .expect("service title update repairing search row")
  .expect("page");
  assert_eq!(v5.version, 5);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Gamma".to_string(), "searchable plain text".to_string()))
  );

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn mixed_save_with_supplied_unchanged_content_repairs_stale_search_and_preserves_repo_direct()
{
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input("Alpha", PageType::Rich, &rich_doc("searchable plain text")),
  )
  .await
  .expect("create");
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Alpha".to_string(), "searchable plain text".to_string()))
  );

  // Corrupt search_index.content, then perform a mixed service save that mutates metadata
  // while supplying the unchanged content: search_index must be repaired in the same tx.
  let corrupt_id = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE search_index SET content = 'corrupted stale text' WHERE page_id = ?1",
        params![corrupt_id],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt search row");
  let v2 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: Some(page.content.clone()),
      icon: Some(Some(NoteIcon::Book)),
      color: None,
      is_template: None,
      is_snippet: None,
      version: 1,
    },
    None,
  )
  .await
  .expect("mixed metadata + unchanged content")
  .expect("page");
  assert_eq!(v2.version, 2);
  assert_eq!(v2.icon, Some(NoteIcon::Book));
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Alpha".to_string(), "searchable plain text".to_string()))
  );

  // Corrupt search_index.content again, then change title while supplying unchanged content:
  // search_index must be repaired (both title and content).
  let corrupt_id2 = page.id.clone();
  worker
    .submit(move |conn| {
      conn.execute(
        "UPDATE search_index SET content = 'corrupted again' WHERE page_id = ?1",
        params![corrupt_id2],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt search row 2");
  let v3 = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("Beta".to_string()),
      content: Some(page.content.clone()),
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
      version: 2,
    },
    None,
  )
  .await
  .expect("mixed title + unchanged content")
  .expect("page");
  assert_eq!(v3.version, 3);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Beta".to_string(), "searchable plain text".to_string()))
  );

  // Repo-direct mixed save with metadata change + supplied unchanged content (no search_content)
  // must preserve extracted search_index.content and perform only 1 write (pages row).
  let c0 = total_changes(&worker).await;
  let v4 = repo::update_page(
    &worker,
    &page.id,
    repo::UpdatePageCoreFields {
      content: Some(page.content.clone()),
      color: Some(Some(NoteColor::Blue)),
      version: 3,
      ..Default::default()
    },
  )
  .await
  .expect("repo mixed metadata + unchanged content")
  .expect("page");
  assert_eq!(v4.version, 4);
  assert_eq!(total_changes(&worker).await - c0, 1);
  assert_eq!(
    search_row(&worker, &page.id).await,
    Some(("Beta".to_string(), "searchable plain text".to_string()))
  );

  worker.close(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn commit_prepared_import_core_validates_target_and_version_before_inserting_attachment() {
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(
    &worker,
    &create_input(
      "Target",
      PageType::Markdown,
      r##"{"version":1,"markdown":"# Hello\n"}"##,
    ),
  )
  .await
  .expect("create target page");

  let make_prepared = |att_id: &str, target_id: &str, expected_version: i64| PreparedImport {
    attachment: PreparedAttachment {
      id: att_id.to_string(),
      mime_type: "text/plain".to_string(),
      byte_size: 5,
      kind: "document".to_string(),
      extracted_text: Some("hello".to_string()),
      original_name: "note.txt".to_string(),
      checksum: "deadbeef".to_string(),
      data: bytes::Bytes::from_static(b"hello"),
    },
    page: None,
    attach_to_page: Some(AttachToPage {
      page_id: target_id.to_string(),
      expected_version,
    }),
    detected_format: Some("txt".to_string()),
    intent: None,
    markdown: None,
    images: Vec::new(),
    provenance: None,
    warnings: Vec::new(),
    mime_type: "text/plain".to_string(),
    byte_size: 5,
  };

  // Call commit_prepared_import_core directly (no rollback wrapper) so any premature
  // insert_attachment_core write would remain visible in `attachments` and `total_changes()`.
  let page_id = page.id.clone();
  worker
    .submit(move |conn| {
      let before_stale = conn.total_changes();
      let stale = make_prepared("att-stale", &page_id, 99);
      match commit_prepared_import_core(conn, &stale) {
        Err(CommitError::Refused(failure)) => {
          assert_eq!(failure.status, 409);
          assert_eq!(failure.reason, IngestRejectionReason::VersionConflict);
        }
        other => panic!("expected 409 VersionConflict, got {other:?}"),
      }
      assert_eq!(conn.total_changes(), before_stale);
      let att_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM attachments WHERE id = 'att-stale'",
        [],
        |r| r.get(0),
      )?;
      assert_eq!(att_count, 0);

      let before_missing = conn.total_changes();
      let missing = make_prepared("att-missing", "non-existent-page-id", 1);
      match commit_prepared_import_core(conn, &missing) {
        Err(CommitError::Refused(failure)) => {
          assert_eq!(failure.status, 404);
          assert_eq!(failure.reason, IngestRejectionReason::ParentNotFound);
        }
        other => panic!("expected 404 ParentNotFound, got {other:?}"),
      }
      assert_eq!(conn.total_changes(), before_missing);
      let missing_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM attachments WHERE id = 'att-missing'",
        [],
        |r| r.get(0),
      )?;
      assert_eq!(missing_count, 0);
      Ok(())
    })
    .await
    .expect("commit validation checks");

  worker.close(Duration::from_secs(5)).await;
}
