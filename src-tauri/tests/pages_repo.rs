//! Phase 3 Round A exit-gate tests: page repository + search
//! extraction behaviour mirrored from the Bun suites
//! (`tests/pages.test.ts`, `page-hierarchy.test.ts`, `page-links.test.ts`,
//! `page-write-concurrency.test.ts`, `search-extraction*.test.ts`,
//! `attachment-search.test.ts`). Headless: temp DBs via the shared
//! worker, no GUI, no port 8080.

mod common;

use common::{test_logger, TempDir};
use rusqlite::{params, Connection, OptionalExtension};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use rtwiki_lib::features::pages::models::{
  ChildSnapshot, CreatePageInput, ListPagesOptions, NoteColor, NoteIcon, OperationKind,
  OperationRecord, OperationStatus, Page, PageError, PageType, RecoveryActor,
  RevisionCaptureKind, RevisionSnapshot,
};
use rtwiki_lib::features::pages::repo::{
  self, CreatePageCoreArgs, RestoreLivingPageCoreOptions, RestorePageCoreOptions,
  UpdatePageCoreFields,
};
use rtwiki_lib::features::pages::search::extract_searchable_content;
use std::path::PathBuf;
use std::time::Duration;

/// Serializes tests that run migrations (process-global required set),
/// as in `db_phase2.rs`.
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn pid(n: u32) -> String {
  format!("00000000-0000-4000-8000-{n:012}")
}

fn rich_doc(text: &str) -> String {
  serde_json::json!([{"type":"paragraph","content":[{"type":"text","text":text}]}]).to_string()
}

async fn start_worker(temp: &TempDir) -> DbWorker {
  let db_path: PathBuf = temp.join("data/rtwiki.sqlite");
  let attachments_dir: PathBuf = temp.join("data/attachments");
  std::fs::create_dir_all(&attachments_dir).expect("create attachments dir");
  DbWorker::start(db_path, attachments_dir, test_logger())
    .await
    .expect("worker startup must succeed")
}

async fn shutdown(worker: DbWorker) {
  let result = worker.shutdown(Duration::from_secs(5)).await;
  assert!(result.ok, "clean shutdown: {result:?}");
}

/// Runs a repo core on the worker (test-local mirror of repo's `run`).
async fn submit_page<T, F>(worker: &DbWorker, f: F) -> Result<T, PageError>
where
  F: FnOnce(&mut Connection) -> Result<T, PageError> + Send + 'static,
  T: Send + 'static,
{
  let inner = worker
    .submit(move |conn| Ok::<Result<T, PageError>, CoreError>(f(conn)))
    .await
    .expect("worker submit");
  inner
}

async fn create(
  worker: &DbWorker,
  id: &str,
  title: &str,
  page_type: PageType,
  content: &str,
  search: &str,
  parent: Option<&str>,
  position: i64,
) -> Page {
  repo::create_page(
    worker,
    CreatePageCoreArgs {
      id: id.to_string(),
      title: title.to_string(),
      page_type,
      content: content.to_string(),
      search_content: search.to_string(),
      parent_id: parent.map(str::to_string),
      position,
      icon: None,
      color: None,
      is_template: false,
      is_snippet: false,
    },
  )
  .await
  .expect("create page")
}

async fn search_row(worker: &DbWorker, id: &str) -> Option<(String, String)> {
  let id = id.to_string();
  worker
    .submit(move |conn| {
      Ok(conn
        .query_row(
          "SELECT title, content FROM search_index WHERE page_id = ?1",
          params![id],
          |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional())
    })
    .await
    .expect("search row query")
    .expect("search row query result")
}

async fn exec_sql(worker: &DbWorker, sql: &str) {
  let sql = sql.to_string();
  worker
    .submit(move |conn| {
      conn.execute_batch(&sql)?;
      Ok(())
    })
    .await
    .expect("exec sql");
}

async fn count_sql(worker: &DbWorker, sql: &str) -> i64 {
  let sql = sql.to_string();
  worker
    .submit(move |conn| Ok(conn.query_row(&sql, [], |row| row.get::<_, i64>(0))?))
    .await
    .expect("count query")
}

fn titles(pages: &[Page]) -> Vec<&str> {
  pages.iter().map(|p| p.title.as_str()).collect()
}

// (1) Create/get/list round-trip with exact field fidelity.
#[tokio::test]
async fn create_get_list_round_trip_exact_fields() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let parent = create(&worker, &pid(1), "Parent", PageType::Rich, "", "", None, 0).await;
  let content = serde_json::json!({"version":1,"markdown":"# Hello"}).to_string();
  let page = repo::create_page(
    &worker,
    CreatePageCoreArgs {
      id: pid(2),
      title: "Child Page".to_string(),
      page_type: PageType::Markdown,
      content: content.clone(),
      search_content: "hello search".to_string(),
      parent_id: Some(parent.id.clone()),
      position: 3,
      icon: Some(NoteIcon::Star),
      color: Some(NoteColor::Teal),
      is_template: true,
      is_snippet: true,
    },
  )
  .await
  .expect("create child");

  assert_eq!(page.id, pid(2));
  assert_eq!(page.title, "Child Page");
  assert_eq!(page.content, content);
  assert_eq!(page.page_type, PageType::Markdown);
  assert_eq!(page.parent_id, Some(parent.id.clone()));
  assert_eq!(page.position, 3);
  assert_eq!(page.version, 1);
  assert_eq!(page.structure_version, 0);
  assert_eq!(page.icon, Some(NoteIcon::Star));
  assert_eq!(page.color, Some(NoteColor::Teal));
  assert!(page.is_template && page.is_snippet);
  assert_eq!(page.deleted_at, None);
  assert_eq!(page.created_at.len(), 24, "ISO millis Z: {}", page.created_at);
  assert!(page.created_at.ends_with('Z'));
  assert_eq!(page.created_at, page.updated_at);

  let fetched = repo::get_page(&worker, &pid(2)).await.expect("get").expect("exists");
  assert_eq!(fetched, page);
  assert!(repo::get_page(&worker, &pid(999)).await.expect("get missing").is_none());
  let err = repo::get_page_or_throw(&worker, &pid(999)).await.expect_err("must throw");
  assert_eq!(format!("{err}"), format!("Page not found: {}", pid(999)));

  let list = repo::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
  assert_eq!(list.total, 2);
  assert!(list.pages.iter().any(|p| p.id == pid(2)));

  shutdown(worker).await;
}

// (2) Living-only filtering after soft delete.
#[tokio::test]
async fn living_only_filtering_after_soft_delete() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Alpha", PageType::Rich, &rich_doc("a"), "alphaunique", None, 0).await;
  create(&worker, &pid(2), "Beta", PageType::Rich, &rich_doc("b"), "betaunique", None, 1).await;

  let trashed = repo::soft_delete_page(&worker, &pid(1), "alphaunique", RecoveryActor::LocalClient)
    .await
    .expect("soft delete");
  assert!(trashed);
  // Second delete of an already-trashed page is a no-op false.
  let again = repo::soft_delete_page(&worker, &pid(1), "alphaunique", RecoveryActor::LocalClient)
    .await
    .expect("soft delete again");
  assert!(!again);

  assert!(repo::get_page(&worker, &pid(1)).await.expect("get").is_none());
  let list = repo::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
  assert_eq!(titles(&list.pages), ["Beta"]);
  let found = repo::list_pages(
    &worker,
    &ListPagesOptions { search: Some("alphaunique".to_string()), ..Default::default() },
  )
  .await
  .expect("search");
  assert_eq!(found.total, 0, "trashed page must not be searchable");
  let trash = repo::list_trashed_pages(&worker).await.expect("trashed list");
  assert_eq!(trash.total, 1);
  assert_eq!(trash.pages[0].id, pid(1));
  assert!(trash.pages[0].deleted_at.is_some());

  shutdown(worker).await;
}

// (3) Ordering: updated_at DESC (+rowid tie-break), child position/rowid.
#[tokio::test]
async fn ordering_updated_at_and_child_position() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "P1", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "P2", PageType::Rich, "", "", None, 1).await;
  create(&worker, &pid(3), "P3", PageType::Rich, "", "", None, 2).await;
  exec_sql(&worker, &format!("UPDATE pages SET updated_at = '2026-01-01T00:00:00.000Z' WHERE id = '{}'", pid(1))).await;
  exec_sql(&worker, &format!("UPDATE pages SET updated_at = '2026-01-03T00:00:00.000Z' WHERE id = '{}'", pid(2))).await;
  exec_sql(&worker, &format!("UPDATE pages SET updated_at = '2026-01-02T00:00:00.000Z' WHERE id = '{}'", pid(3))).await;

  let list = repo::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
  assert_eq!(titles(&list.pages), ["P2", "P3", "P1"]);

  // Tie on updated_at: rowid DESC (later-inserted first), as in Bun.
  exec_sql(&worker, &format!("UPDATE pages SET updated_at = '2026-01-02T00:00:00.000Z' WHERE id = '{}'", pid(1))).await;
  let list = repo::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
  let ids: Vec<&str> = list.pages.iter().map(|p| p.id.as_str()).collect();
  let p3_at = ids.iter().position(|i| *i == pid(3)).expect("p3");
  let p1_at = ids.iter().position(|i| *i == pid(1)).expect("p1");
  assert!(p3_at < p1_at, "rowid tie-break: P3 (later rowid) before P1: {ids:?}");

  // Children ordered by position, ties by rowid (insertion order).
  create(&worker, &pid(10), "Parent", PageType::Rich, "", "", None, 9).await;
  create(&worker, &pid(11), "C-pos2", PageType::Rich, "", "", Some(&pid(10)), 2).await;
  create(&worker, &pid(12), "C-pos0", PageType::Rich, "", "", Some(&pid(10)), 0).await;
  create(&worker, &pid(13), "C-pos1", PageType::Rich, "", "", Some(&pid(10)), 1).await;
  create(&worker, &pid(14), "C-tie-a", PageType::Rich, "", "", Some(&pid(10)), 5).await;
  create(&worker, &pid(15), "C-tie-b", PageType::Rich, "", "", Some(&pid(10)), 5).await;
  let children = repo::list_child_refs(&worker, Some(&pid(10))).await.expect("children");
  let child_ids: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(child_ids, [pid(12).as_str(), pid(13).as_str(), pid(11).as_str(), pid(14).as_str(), pid(15).as_str()]);

  shutdown(worker).await;
}

// (4) Version CAS at repo level: success, conflict without partial
// write, no-op update, missing page.
#[tokio::test]
async fn version_cas_succeeds_conflicts_and_noops() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = create(&worker, &pid(1), "CAS", PageType::Rich, &rich_doc("v1"), "v1word", None, 0).await;
  assert_eq!(page.version, 1);

  let updated = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      content: Some(rich_doc("v2")),
      search_content: Some("v2word".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("update")
  .expect("updated");
  assert_eq!(updated.version, 2);
  assert_eq!(updated.content, rich_doc("v2"));

  // Stale writer: rejected whole — no field stored, nothing re-indexed.
  let err = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      title: Some("Stale Title".to_string()),
      content: Some(rich_doc("stale")),
      search_content: Some("staleword".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect_err("stale write must conflict");
  assert!(matches!(err, PageError::VersionConflict { expected: 1, actual: 2 }), "got {err:?}");
  assert!(format!("{err}").contains("expected version 1"), "{err}");
  let after = repo::get_page(&worker, &pid(1)).await.expect("get").expect("exists");
  assert_eq!(after.title, "CAS");
  assert_eq!(after.content, rich_doc("v2"));
  assert_eq!(after.version, 2);
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, "v2word");

  // No-field write is a no-op: same version, no bump.
  let noop = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields { version: 2, ..Default::default() },
  )
  .await
  .expect("noop update")
  .expect("noop returns page");
  assert_eq!(noop.version, 2);

  // Missing page updates to None (Bun updatePageCore contract).
  let missing = repo::update_page(
    &worker,
    &pid(999),
    UpdatePageCoreFields { title: Some("x".to_string()), version: 1, ..Default::default() },
  )
  .await
  .expect("missing update");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (5) structure_version: unchanged on content-only update, +1 exactly
// on parent/position change (never +2 for a cross-parent move).
#[tokio::test]
async fn structure_version_only_on_parent_or_position_change() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "P", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "A", PageType::Rich, &rich_doc("a"), "a", Some(&pid(1)), 0).await;
  create(&worker, &pid(3), "B", PageType::Rich, &rich_doc("b"), "b", Some(&pid(1)), 1).await;
  create(&worker, &pid(4), "C", PageType::Rich, &rich_doc("c"), "c", Some(&pid(1)), 2).await;

  // Content-only update: structure_version untouched, version bumps.
  repo::update_page(
    &worker,
    &pid(2),
    UpdatePageCoreFields { content: Some(rich_doc("a2")), search_content: Some("a2".to_string()), version: 1, ..Default::default() },
  )
  .await
  .expect("content update");
  assert_eq!(repo::get_structure_version(&worker, &pid(2)).await.expect("sv"), 0);
  let a = repo::get_page(&worker, &pid(2)).await.expect("get").expect("exists");
  assert_eq!(a.version, 2);
  assert_eq!(a.structure_version, 0);

  // Same-parent reorder A: 0 -> 2. A, B, C each shift once (+1 each);
  // version does NOT bump on a same-parent move (Bun reindex path).
  repo::move_page(&worker, &pid(2), Some(&pid(1)), 2).await.expect("same-parent move");
  for (id, expected_sv) in [(&pid(2), 1), (&pid(3), 1), (&pid(4), 1)] {
    assert_eq!(repo::get_structure_version(&worker, id).await.expect("sv"), expected_sv, "sv for {id}");
  }
  let a = repo::get_page(&worker, &pid(2)).await.expect("get").expect("exists");
  assert_eq!(a.version, 2, "same-parent move must not bump version");
  assert_eq!(a.position, 2);

  // Cross-parent move A -> root: exactly +1 structure_version (2 total,
  // not 3), version +1.
  repo::move_page(&worker, &pid(2), None, 0).await.expect("cross-parent move");
  assert_eq!(repo::get_structure_version(&worker, &pid(2)).await.expect("sv"), 2);
  let a = repo::get_page(&worker, &pid(2)).await.expect("get").expect("exists");
  assert_eq!(a.version, 3);
  assert_eq!(a.parent_id, None);

  shutdown(worker).await;
}

// (6) search_index maintenance: upsert on create/update, delete on
// soft/permanent delete, reindex recreates without touching version.
#[tokio::test]
async fn search_index_sync_upsert_delete_reindex() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = create(&worker, &pid(1), "Indexed", PageType::Rich, &rich_doc("body"), "alpha", None, 0).await;
  assert_eq!(search_row(&worker, &pid(1)).await, Some(("Indexed".to_string(), "alpha".to_string())));

  // Title-only update without search_content: Bun falls back to stored
  // content for the index (legacy rich behaviour).
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields { title: Some("Retitled".to_string()), version: 1, ..Default::default() },
  )
  .await
  .expect("title update");
  let row = search_row(&worker, &pid(1)).await.expect("row");
  assert_eq!(row.0, "Retitled");
  assert_eq!(row.1, page.content, "fallback indexes stored content verbatim");

  // A search-only update changes no page field, so Bun's core returns
  // the stored page without writing (sets-empty early return) and the
  // search row is NOT upserted. Preserved exactly.
  let noop = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields { search_content: Some("beta".to_string()), version: 2, ..Default::default() },
  )
  .await
  .expect("search-only update")
  .expect("returns page");
  assert_eq!(noop.version, 2);
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, page.content);

  // Explicit search_content upserts alongside a real field change.
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      title: Some("Retitled Again".to_string()),
      search_content: Some("beta".to_string()),
      version: 2,
      ..Default::default()
    },
  )
  .await
  .expect("search update");
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, "beta");

  // Reindex recreates a missing row from the page title, version untouched.
  exec_sql(&worker, &format!("DELETE FROM search_index WHERE page_id = '{}'", pid(1))).await;
  assert!(search_row(&worker, &pid(1)).await.is_none());
  let before = repo::get_page(&worker, &pid(1)).await.expect("get").expect("exists");
  repo::reindex_page_search(&worker, &pid(1), "gamma").await.expect("reindex");
  assert_eq!(search_row(&worker, &pid(1)).await, Some(("Retitled Again".to_string(), "gamma".to_string())));
  let after = repo::get_page(&worker, &pid(1)).await.expect("get").expect("exists");
  assert_eq!(after.version, before.version, "reindex must not bump version");

  // Soft delete removes the row; reindexing a trashed page creates none.
  repo::soft_delete_page(&worker, &pid(1), "gamma", RecoveryActor::LocalClient).await.expect("trash");
  assert!(search_row(&worker, &pid(1)).await.is_none());
  repo::reindex_page_search(&worker, &pid(1), "delta").await.expect("reindex trashed");
  assert!(search_row(&worker, &pid(1)).await.is_none());

  // Legacy restore (no revision) recreates the row from stored content.
  let restored = repo::restore_page(
    &worker,
    &pid(1),
    RestorePageCoreOptions {
      revision: None,
      children: None,
      links: None,
      search_content: None,
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.deleted_at, None);
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, restored.content);

  shutdown(worker).await;
}

// (7) LIKE search: title+content, literal %/_/\, ASCII case, limits,
// flag composition. Mirrors Bun pages.test.ts wildcard cases.
#[tokio::test]
async fn like_search_literals_case_limits_and_flags() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "100% done", PageType::Rich, &rich_doc("percent"), "percent", None, 0).await;
  create(&worker, &pid(2), "100X done", PageType::Rich, &rich_doc("other"), "other", None, 1).await;
  create(&worker, &pid(3), "a_b", PageType::Rich, &rich_doc("under"), "under", None, 2).await;
  create(&worker, &pid(4), "axb", PageType::Rich, &rich_doc("other2"), "other2", None, 3).await;
  create(&worker, &pid(5), "Quantum Physics Notes", PageType::Rich, &rich_doc("quarks"), "quarks", None, 4).await;
  create(&worker, &pid(6), "Back\\Slash", PageType::Rich, &rich_doc("bs"), "bs", None, 5).await;

  let search = |term: &str| ListPagesOptions { search: Some(term.to_string()), ..Default::default() };

  let r = repo::list_pages(&worker, &search("100%")).await.expect("search");
  assert_eq!(titles(&r.pages), ["100% done"], "% must match literally");
  let r = repo::list_pages(&worker, &search("a_b")).await.expect("search");
  assert_eq!(titles(&r.pages), ["a_b"], "_ must match literally");
  let r = repo::list_pages(&worker, &search("Back\\Slash")).await.expect("search");
  assert_eq!(titles(&r.pages), ["Back\\Slash"], "backslash must match literally");
  // SQLite LIKE is ASCII case-insensitive (Bun relies on the same default).
  let r = repo::list_pages(&worker, &search("physics")).await.expect("search");
  assert_eq!(titles(&r.pages), ["Quantum Physics Notes"]);
  // Content-only term finds the page.
  let r = repo::list_pages(&worker, &search("quarks")).await.expect("search");
  assert_eq!(titles(&r.pages), ["Quantum Physics Notes"]);

  // Limit/offset with exact total.
  for n in 0..5u32 {
    create(&worker, &pid(20 + n), &format!("Common {n}"), PageType::Rich, "", "commonword", None, 10 + n as i64).await;
  }
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions { search: Some("commonword".to_string()), limit: 2, offset: 0, ..Default::default() },
  )
  .await
  .expect("search page 1");
  assert_eq!(r.pages.len(), 2);
  assert_eq!(r.total, 5);
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions { search: Some("commonword".to_string()), limit: 2, offset: 4, ..Default::default() },
  )
  .await
  .expect("search page 3");
  assert_eq!(r.pages.len(), 1);
  assert_eq!(r.total, 5);

  // Whitespace-only search takes the plain branch (all living pages).
  let r = repo::list_pages(&worker, &search("   ")).await.expect("blank search");
  assert_eq!(r.total, 11);

  // Flag filters compose with search.
  repo::create_page(
    &worker,
    CreatePageCoreArgs {
      id: pid(30),
      title: "Flagged".to_string(),
      page_type: PageType::Rich,
      content: String::new(),
      search_content: "flagword".to_string(),
      parent_id: None,
      position: 99,
      icon: None,
      color: None,
      is_template: true,
      is_snippet: false,
    },
  )
  .await
  .expect("flagged");
  create(&worker, &pid(31), "Plain", PageType::Rich, "", "flagword", None, 100).await;
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions { search: Some("flagword".to_string()), template: true, ..Default::default() },
  )
  .await
  .expect("flag search");
  assert_eq!(titles(&r.pages), ["Flagged"]);

  shutdown(worker).await;
}

// (7b) End-to-end: extraction feeds the index the LIKE query scans.
#[tokio::test]
async fn search_extraction_end_to_end() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Nested list text is findable; diagram source is not.
  let rich = serde_json::json!([{
    "type":"bulletListItem","props":{},
    "content":[{"type":"text","text":"outer"}],
    "children":[{"type":"bulletListItem","props":{},"content":[{"type":"text","text":"nestedneedle"}],"children":[]}]
  }])
  .to_string();
  let search = extract_searchable_content(&PageType::Rich, &rich);
  create(&worker, &pid(1), "Nested", PageType::Rich, &rich, &search, None, 0).await;
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions { search: Some("nestedneedle".to_string()), ..Default::default() },
  )
  .await
  .expect("search");
  assert_eq!(titles(&r.pages), ["Nested"]);

  let diagram_search = extract_searchable_content(&PageType::Diagram, r#"{"source":"graph TD needle"}"#);
  assert_eq!(diagram_search, "");
  create(&worker, &pid(2), "DiagramPage", PageType::Diagram, r#"{"source":"graph TD needle"}"#, &diagram_search, None, 1).await;
  let r = repo::list_pages(
    &worker,
    &ListPagesOptions { search: Some("needle".to_string()), ..Default::default() },
  )
  .await
  .expect("search");
  assert_eq!(titles(&r.pages), ["Nested"], "diagram source must not be indexed");

  shutdown(worker).await;
}

// (8) Links/backlinks/counts, broken links, duplicate copy rules.
#[tokio::test]
async fn links_backlinks_counts_and_duplicate_rules() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Source", PageType::Rich, &rich_doc("s"), "s", None, 0).await;
  create(&worker, &pid(2), "Target", PageType::Rich, &rich_doc("t"), "t", None, 1).await;
  create(&worker, &pid(3), "Doc", PageType::Markdown, "md", "md", None, 2).await;

  async fn replace_links(worker: &DbWorker, source: String, targets: Vec<String>) {
    submit_page(worker, move |conn| {
      repo::replace_outgoing_links_core(conn, &source, &targets)
    })
    .await
    .expect("replace links");
  }
  replace_links(&worker, pid(1), vec![pid(2)]).await;

  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &pid(1)).await.expect("targets"),
    [pid(2)]
  );
  let backlinks = repo::list_backlinks(&worker, &pid(2)).await.expect("backlinks");
  assert_eq!(backlinks.len(), 1);
  assert_eq!(backlinks[0].id, pid(1));
  assert_eq!(backlinks[0].title, "Source");
  // The JOIN carries each source page's content: the old per-row
  // get_page_core lookup is gone and the value is identical.
  let target = pid(2);
  let joined = submit_page(&worker, move |conn| {
    let rows = repo::list_backlinks_core(conn, &target)?;
    let mut out = Vec::new();
    for (row, content) in rows {
      let stored: String = conn.query_row(
        "SELECT content FROM pages WHERE id = ?1",
        params![&row.id],
        |r| r.get(0),
      )?;
      out.push((row.id, content == stored));
    }
    Ok(out)
  })
  .await
  .expect("joined backlinks");
  assert_eq!(joined.len(), 1);
  assert!(
    joined.iter().all(|(_, same)| *same),
    "JOIN content must equal the stored page content"
  );
  let outgoing = repo::list_outgoing_links(&worker, &pid(1)).await.expect("outgoing");
  assert_eq!(outgoing.len(), 1);
  assert_eq!(outgoing[0].id, pid(2));

  let counts = repo::count_backlinks_by_target(&worker, &[pid(2), pid(999)]).await.expect("counts");
  assert_eq!(counts.get(&pid(2)), Some(&1));
  assert!(!counts.contains_key(&pid(999)), "zero-count targets are absent");

  // Broken link: target need not exist; the living source still lists.
  replace_links(&worker, pid(1), vec![pid(999)]).await;
  let backlinks = repo::list_backlinks(&worker, &pid(999)).await.expect("backlinks");
  assert_eq!(backlinks.len(), 1);
  assert_eq!(backlinks[0].id, pid(1));

  // Duplicate of a rich page copies outgoing links.
  replace_links(&worker, pid(1), vec![pid(2)]).await;
  let copy = repo::duplicate_page(&worker, &pid(1), None).await.expect("duplicate").expect("copy");
  assert_eq!(copy.title, "Source - Copy");
  assert_eq!(
    repo::list_outgoing_link_targets(&worker, &copy.id).await.expect("copy targets"),
    [pid(2)]
  );

  // Duplicate of a non-rich page does NOT copy links (Bun rich-only rule).
  replace_links(&worker, pid(3), vec![pid(2)]).await;
  let doc_copy = repo::duplicate_page(&worker, &pid(3), None).await.expect("duplicate doc").expect("copy");
  assert!(
    repo::list_outgoing_link_targets(&worker, &doc_copy.id).await.expect("targets").is_empty(),
    "non-rich duplicate must not copy links"
  );

  // Soft-deleting the source removes its outgoing rows (backlink gone).
  repo::soft_delete_page(&worker, &pid(1), "s", RecoveryActor::LocalClient).await.expect("trash source");
  let backlinks = repo::list_backlinks(&worker, &pid(2)).await.expect("backlinks");
  assert!(backlinks.iter().all(|b| b.id != pid(1)), "trashed source must not list: {backlinks:?}");

  shutdown(worker).await;
}

// (9) Template/snippet flags + identity round-trip; duplicate drops flags.
#[tokio::test]
async fn template_snippet_flags_and_identity() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let flagged = repo::create_page(
    &worker,
    CreatePageCoreArgs {
      id: pid(1),
      title: "Tpl".to_string(),
      page_type: PageType::Rich,
      content: rich_doc("tpl"),
      search_content: "tpl".to_string(),
      parent_id: None,
      position: 0,
      icon: Some(NoteIcon::Rocket),
      color: Some(NoteColor::Orange),
      is_template: true,
      is_snippet: true,
    },
  )
  .await
  .expect("create flagged");
  assert_eq!(flagged.icon, Some(NoteIcon::Rocket));
  assert_eq!(flagged.color, Some(NoteColor::Orange));
  create(&worker, &pid(2), "Plain", PageType::Rich, "", "", None, 1).await;

  let templates = repo::list_pages(&worker, &ListPagesOptions { template: true, ..Default::default() }).await.expect("templates");
  assert_eq!(titles(&templates.pages), ["Tpl"]);
  let snippets = repo::list_pages(&worker, &ListPagesOptions { snippet: true, ..Default::default() }).await.expect("snippets");
  assert_eq!(titles(&snippets.pages), ["Tpl"]);
  let both = repo::list_pages(
    &worker,
    &ListPagesOptions { template: true, snippet: true, ..Default::default() },
  )
  .await
  .expect("both flags");
  assert_eq!(titles(&both.pages), ["Tpl"], "flags compose with AND");

  // Identity update: clear icon (Some(None)), set colour; version bumps.
  let updated = repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      icon: Some(None),
      color: Some(Some(NoteColor::Cyan)),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("identity update")
  .expect("updated");
  assert_eq!(updated.icon, None);
  assert_eq!(updated.color, Some(NoteColor::Cyan));
  assert_eq!(updated.version, 2);

  // Duplicate: flags NOT copied, icon/colour copied, version copied.
  let copy = repo::duplicate_page(&worker, &pid(1), None).await.expect("duplicate").expect("copy");
  assert!(!copy.is_template && !copy.is_snippet, "flags must not be cloned");
  assert_eq!(copy.icon, None);
  assert_eq!(copy.color, Some(NoteColor::Cyan));
  assert_eq!(copy.version, 2);
  assert_eq!(copy.title, "Tpl - Copy");

  shutdown(worker).await;
}

// (10) Transaction rollback: a failure mid-transaction leaves no
// partial rows (page, search row) behind.
#[tokio::test]
async fn transaction_rollback_leaves_no_partial_rows() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Keeper", PageType::Rich, "", "", None, 0).await;
  let before = count_sql(&worker, "SELECT COUNT(*) FROM pages").await;

  // One submitted unit: create a page, then fail with a self-move.
  // The whole unit must roll back.
  let new_id = pid(2);
  let outcome = submit_page(&worker, move |conn| {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let inner: Result<(), PageError> = (|| {
      repo::create_page_core(
        conn,
        &CreatePageCoreArgs {
          id: new_id.clone(),
          title: "Doomed".to_string(),
          page_type: PageType::Rich,
          content: String::new(),
          search_content: "doomed".to_string(),
          parent_id: None,
          position: 1,
          icon: None,
          color: None,
          is_template: false,
          is_snippet: false,
        },
      )?;
      repo::move_page_core(conn, &new_id, Some(&new_id.clone()), 0)?;
      Ok(())
    })();
    match inner {
      Ok(()) => {
        conn.execute_batch("COMMIT")?;
        Ok(())
      }
      Err(err) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(err)
      }
    }
  })
  .await;
  assert!(
    matches!(outcome, Err(PageError::Hierarchy { status: 400, .. })),
    "self-move must fail the unit: {outcome:?}"
  );
  assert!(repo::get_page(&worker, &pid(2)).await.expect("get").is_none(), "rolled-back page must not exist");
  assert!(search_row(&worker, &pid(2)).await.is_none(), "rolled-back search row must not exist");
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages").await, before);

  shutdown(worker).await;
}

/// (10b) A failed `COMMIT` inside `duplicate_page_core` (here: a deferred
/// foreign key checked at commit time, created by a trigger on the copy's
/// search row) must roll back every write of the unit and leave the
/// worker connection in autocommit, ready for the next job.
#[tokio::test]
async fn duplicate_commit_failure_rolls_back_and_leaves_connection_usable() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Source", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "Sibling", PageType::Rich, "", "", None, 1).await;

  let source_id = pid(1);
  let observed = worker
    .submit(move |conn| {
      conn.execute_batch(
        "CREATE TABLE fk_parent (id TEXT PRIMARY KEY);
         CREATE TABLE fk_child (
           id TEXT PRIMARY KEY,
           parent_id TEXT REFERENCES fk_parent(id) DEFERRABLE INITIALLY DEFERRED
         );
         CREATE TRIGGER duplicate_commit_failure AFTER INSERT ON search_index
         BEGIN INSERT INTO fk_child VALUES ('forced', 'missing'); END;",
      )?;
      let duplicate = repo::duplicate_page_core(conn, &source_id, None);
      let is_autocommit = conn.is_autocommit();
      conn.execute_batch("DROP TRIGGER duplicate_commit_failure;")?;
      Ok((duplicate.is_err(), is_autocommit))
    })
    .await
    .expect("worker submit");
  assert!(observed.0, "the deferred FK must fail the COMMIT");
  assert!(
    observed.1,
    "connection must not be left inside a transaction after a failed COMMIT"
  );

  // No partial rows: no copy, no shifted sibling position, no search row.
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages").await, 2);
  assert_eq!(
    count_sql(&worker, "SELECT COUNT(*) FROM search_index WHERE title LIKE '% - Copy'").await,
    0
  );
  let sibling_position = worker
    .submit(|conn| {
      Ok(conn.query_row(
        "SELECT position FROM pages WHERE id = ?1",
        params![pid(2)],
        |row| row.get::<_, i64>(0),
      )?)
    })
    .await
    .expect("sibling position");
  assert_eq!(sibling_position, 1, "the position shift must be rolled back");

  // The connection is still usable for the next job.
  let fetched_id = pid(1);
  let fetched = submit_page(&worker, move |conn| repo::get_page_core(conn, &fetched_id))
    .await
    .expect("get after rollback");
  assert!(fetched.is_some());

  shutdown(worker).await;
}

// (11) Hierarchy move rules: reorder, descendant rejection, 404s, clamp.
#[tokio::test]
async fn hierarchy_move_rules_and_clamping() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "P", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "A", PageType::Rich, "", "", Some(&pid(1)), 0).await;
  create(&worker, &pid(3), "B", PageType::Rich, "", "", Some(&pid(1)), 1).await;
  create(&worker, &pid(4), "C", PageType::Rich, "", "", Some(&pid(1)), 2).await;

  // Same-parent reorder C to front: contiguous 0..n-1 afterwards.
  let result = repo::move_page(&worker, &pid(4), Some(&pid(1)), 0).await.expect("reorder");
  assert_eq!(result.page.position, 0);
  let children = repo::list_child_refs(&worker, Some(&pid(1))).await.expect("children");
  let order: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(2).as_str(), pid(3).as_str()]);
  let positions: Vec<i64> = children.iter().map(|c| c.position).collect();
  assert_eq!(positions, [0, 1, 2]);

  // Move into own descendant: 400 with Bun's exact message.
  let err = repo::move_page(&worker, &pid(1), Some(&pid(2)), 0).await.expect_err("descendant move");
  assert!(matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself or its descendants"), "got {err:?}");

  // Self-move: 400.
  let err = repo::move_page(&worker, &pid(2), Some(&pid(2)), 0).await.expect_err("self move");
  assert!(matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself"), "got {err:?}");

  // Missing page / missing parent: 404.
  let err = repo::move_page(&worker, &pid(999), None, 0).await.expect_err("missing page");
  assert!(matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Page not found"), "got {err:?}");
  let err = repo::move_page(&worker, &pid(2), Some(&pid(999)), 0).await.expect_err("missing parent");
  assert!(matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Parent page not found"), "got {err:?}");

  // Oversized position clamps to the destination end.
  let result = repo::move_page(&worker, &pid(2), None, 999).await.expect("clamped move");
  let roots = repo::list_child_refs(&worker, None).await.expect("roots");
  assert_eq!(roots.last().expect("last root").id, pid(2));
  assert_eq!(result.page.parent_id, None);

  shutdown(worker).await;
}

// (12) Soft-delete promotion + revision-backed restore (Path A),
// eligibility after an intervening move, and legacy Path B.
#[tokio::test]
async fn soft_delete_promotion_and_revision_restore() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "G", PageType::Rich, "", "", None, 0).await;
  create(&worker, &pid(2), "P", PageType::Rich, &rich_doc("p"), "ptext", Some(&pid(1)), 0).await;
  create(&worker, &pid(3), "S", PageType::Rich, "", "", Some(&pid(1)), 1).await;
  create(&worker, &pid(4), "C1", PageType::Rich, "", "", Some(&pid(2)), 0).await;
  create(&worker, &pid(5), "C2", PageType::Rich, "", "", Some(&pid(2)), 1).await;
  create(&worker, &pid(6), "C3", PageType::Rich, "", "", Some(&pid(2)), 2).await;

  repo::soft_delete_page(&worker, &pid(2), "ptext", RecoveryActor::LocalClient).await.expect("trash P");
  // Children promoted to G at P's former position, order preserved.
  let g_children = repo::list_child_refs(&worker, Some(&pid(1))).await.expect("G children");
  let order: Vec<&str> = g_children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(5).as_str(), pid(6).as_str(), pid(3).as_str()]);

  // Revision captured with children snapshot; latest finder locates it.
  let revision = repo::find_latest_pre_delete_revision(&worker, &pid(2))
    .await
    .expect("find revision")
    .expect("revision exists");
  assert_eq!(revision.capture_kind, RevisionCaptureKind::BeforeSoftDelete);
  let children: Vec<ChildSnapshot> =
    serde_json::from_str(revision.children_snapshot.as_deref().expect("snapshot")).expect("parse children");
  assert_eq!(children.len(), 3);
  assert_eq!(children[0].id, pid(4));

  // Restore Path A: P returns under G at 0, children reclaimed in order.
  let restored = repo::restore_page(
    &worker,
    &pid(2),
    RestorePageCoreOptions {
      revision: Some(revision.clone()),
      children: Some(children.clone()),
      links: Some(vec![]),
      search_content: Some("ptext".to_string()),
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.parent_id, Some(pid(1)));
  assert_eq!(restored.position, 0);
  let p_children = repo::list_child_refs(&worker, Some(&pid(2))).await.expect("P children");
  let order: Vec<&str> = p_children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(5).as_str(), pid(6).as_str()]);
  assert_eq!(search_row(&worker, &pid(2)).await.expect("row").1, "ptext");

  // Trash again, move the LAST promoted child C3 away (ineligible now;
  // moving an earlier sibling would reindex and bump C1/C2's
  // structure_version, making them ineligible too — Bun semantics),
  // restore: C3 stays put, C1/C2 are reclaimed.
  repo::soft_delete_page(&worker, &pid(2), "ptext", RecoveryActor::LocalClient).await.expect("trash P again");
  repo::move_page(&worker, &pid(6), None, 0).await.expect("move C3 to root");
  let revision2 = repo::find_latest_pre_delete_revision(&worker, &pid(2))
    .await
    .expect("find revision 2")
    .expect("revision 2 exists");
  let children2: Vec<ChildSnapshot> =
    serde_json::from_str(revision2.children_snapshot.as_deref().expect("snapshot")).expect("parse children 2");
  repo::restore_page(
    &worker,
    &pid(2),
    RestorePageCoreOptions {
      revision: Some(revision2),
      children: Some(children2),
      links: Some(vec![]),
      search_content: Some("ptext".to_string()),
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("restore 2")
  .expect("restored 2");
  let c3 = repo::get_page(&worker, &pid(6)).await.expect("get C3").expect("C3 exists");
  assert_eq!(c3.parent_id, None, "moved child must not be reclaimed");
  let p_children = repo::list_child_refs(&worker, Some(&pid(2))).await.expect("P children 2");
  let order: Vec<&str> = p_children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [pid(4).as_str(), pid(5).as_str()]);

  // Legacy Path B: pre-015 style trash (no revision, no search row).
  create(&worker, &pid(9), "Legacy", PageType::Rich, &rich_doc("legacy"), "legacytext", None, 50).await;
  exec_sql(&worker, &format!("DELETE FROM search_index WHERE page_id = '{}'", pid(9))).await;
  exec_sql(&worker, &format!("UPDATE pages SET deleted_at = '2026-01-01T00:00:00.000Z' WHERE id = '{}'", pid(9))).await;
  let restored = repo::restore_page(
    &worker,
    &pid(9),
    RestorePageCoreOptions {
      revision: None,
      children: None,
      links: None,
      search_content: None,
      restore_identity: false,
      actor: RecoveryActor::LocalClient,
    },
  )
  .await
  .expect("legacy restore")
  .expect("restored");
  assert_eq!(restored.deleted_at, None);
  assert_eq!(search_row(&worker, &pid(9)).await.expect("row").1, restored.content);
  // Appended at the end of the root siblings.
  let roots = repo::list_child_refs(&worker, None).await.expect("roots");
  assert_eq!(roots.last().expect("last root").id, pid(9));

  shutdown(worker).await;
}

// (13) Permanent delete purges history, logs one event, removes rows.
#[tokio::test]
async fn permanent_delete_purges_and_logs() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Doomed", PageType::Rich, &rich_doc("d"), "dtext", None, 0).await;
  // Fabricate history referencing the page.
  submit_page(&worker, |conn| {
    repo::insert_revision_core(
      conn,
      &RevisionSnapshot {
        id: pid(50),
        page_id: pid(1),
        version: 1,
        title: "Doomed".to_string(),
        content: rich_doc("d"),
        page_type: PageType::Rich,
        parent_id: None,
        position: 0,
        search_content: Some("dtext".to_string()),
        children_snapshot: Some("[]".to_string()),
        links_snapshot: Some("[]".to_string()),
        capture_kind: RevisionCaptureKind::BeforeUpdate,
        actor: Some(RecoveryActor::LocalClient),
        captured_at: "2026-01-01T00:00:00.000Z".to_string(),
        created_at: "2026-01-01T00:00:00.000Z".to_string(),
        icon: None,
        color: None,
        is_template: false,
        is_snippet: false,
      },
    )?;
    repo::insert_operation_core(
      conn,
      &OperationRecord {
        id: pid(51),
        operation_kind: OperationKind::PageUpdate,
        target_page_id: Some(pid(1)),
        target_attachment_id: None,
        before_revision_id: Some(pid(50)),
        after_revision_id: None,
        actor: Some(RecoveryActor::LocalClient),
        status: OperationStatus::Committed,
        created_at: "2026-01-01T00:00:00.000Z".to_string(),
      },
    )
  })
  .await
  .expect("fabricate history");

  // Living pages cannot be permanently deleted.
  let refused = repo::permanently_delete_page(&worker, &pid(1), RecoveryActor::LocalClient)
    .await
    .expect("permanent delete living");
  assert!(!refused);

  repo::soft_delete_page(&worker, &pid(1), "dtext", RecoveryActor::LocalClient).await.expect("trash");
  let deleted = repo::permanently_delete_page(&worker, &pid(1), RecoveryActor::LocalClient)
    .await
    .expect("permanent delete");
  assert!(deleted);
  assert_eq!(count_sql(&worker, &format!("SELECT COUNT(*) FROM pages WHERE id = '{}'", pid(1))).await, 0);
  assert_eq!(count_sql(&worker, &format!("SELECT COUNT(*) FROM page_revisions WHERE page_id = '{}'", pid(1))).await, 0);
  assert_eq!(count_sql(&worker, &format!("SELECT COUNT(*) FROM operation_log WHERE target_page_id = '{}'", pid(1))).await, 1);
  assert_eq!(
    count_sql(&worker, &format!("SELECT COUNT(*) FROM operation_log WHERE target_page_id = '{}' AND operation_kind = 'page.permanent_delete'", pid(1))).await,
    1
  );
  assert!(search_row(&worker, &pid(1)).await.is_none());

  shutdown(worker).await;
}

// (14) Retention prune: expired ops deleted, newest revision kept,
// referenced revisions survive.
#[tokio::test]
async fn prune_retention_pass() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "Pruned", PageType::Rich, "", "", None, 0).await;
  let revision = |id: String, captured: &str| RevisionSnapshot {
    id,
    page_id: pid(1),
    version: 1,
    title: "Pruned".to_string(),
    content: String::new(),
    page_type: PageType::Rich,
    parent_id: None,
    position: 0,
    search_content: Some(String::new()),
    children_snapshot: None,
    links_snapshot: None,
    capture_kind: RevisionCaptureKind::BeforeUpdate,
    actor: Some(RecoveryActor::System),
    captured_at: captured.to_string(),
    created_at: "2026-01-01T00:00:00.000Z".to_string(),
    icon: None,
    color: None,
    is_template: false,
    is_snippet: false,
  };
  submit_page(&worker, move |conn| {
    for (n, captured) in [(60u32, "2020-01-01T00:00:00.000Z"), (61, "2020-06-01T00:00:00.000Z"), (62, "2026-01-01T00:00:00.000Z")] {
      repo::insert_revision_core(conn, &revision(pid(n), captured))?;
    }
    repo::insert_operation_core(
      conn,
      &OperationRecord {
        id: pid(70),
        operation_kind: OperationKind::PageUpdate,
        target_page_id: Some(pid(1)),
        target_attachment_id: None,
        before_revision_id: Some(pid(60)),
        after_revision_id: None,
        actor: Some(RecoveryActor::System),
        status: OperationStatus::Committed,
        created_at: "2020-01-01T00:00:00.000Z".to_string(),
      },
    )?;
    repo::insert_operation_core(
      conn,
      &OperationRecord {
        id: pid(71),
        operation_kind: OperationKind::PageUpdate,
        target_page_id: Some(pid(1)),
        target_attachment_id: None,
        before_revision_id: Some(pid(62)),
        after_revision_id: None,
        actor: Some(RecoveryActor::System),
        status: OperationStatus::Committed,
        created_at: "2026-01-01T00:00:00.000Z".to_string(),
      },
    )
  })
  .await
  .expect("fabricate prune fixtures");

  // Cutoff after the old operation; cap 1 per page. The old operation
  // (referencing rev 60) expires first, freeing rev 60; rev 61 is past
  // the cap and unreferenced; rev 62 is newest AND referenced by the
  // surviving operation. Expect: 1 operation, 2 revisions deleted.
  let result = repo::prune_recovery_data(&worker, "2021-01-01T00:00:00.000Z", 1)
    .await
    .expect("prune");
  assert_eq!(result.operations_deleted, 1);
  assert_eq!(result.revisions_deleted, 2);
  let remaining = repo::list_revisions(&worker, &pid(1), 10).await.expect("revisions");
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].id, pid(62));
  let ops = repo::list_operations(&worker, 10).await.expect("operations");
  assert_eq!(ops.len(), 1);
  assert_eq!(ops[0].id, pid(71));

  shutdown(worker).await;
}

// (15) nextChildPosition over the living set only.
#[tokio::test]
async fn next_child_position_living_only() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  assert_eq!(repo::next_child_position(&worker, None).await.expect("next"), 0);
  create(&worker, &pid(1), "R1", PageType::Rich, "", "", None, 0).await;
  assert_eq!(repo::next_child_position(&worker, None).await.expect("next"), 1);
  create(&worker, &pid(2), "R2", PageType::Rich, "", "", None, 1).await;
  assert_eq!(repo::next_child_position(&worker, None).await.expect("next"), 2);

  // Trashing the last root compacts siblings; next reuses the freed tail.
  repo::soft_delete_page(&worker, &pid(2), "", RecoveryActor::LocalClient).await.expect("trash R2");
  assert_eq!(repo::next_child_position(&worker, None).await.expect("next"), 1);

  // Child level is independent.
  assert_eq!(repo::next_child_position(&worker, Some(&pid(1))).await.expect("next child"), 0);
  create(&worker, &pid(3), "Kid", PageType::Rich, "", "", Some(&pid(1)), 0).await;
  assert_eq!(repo::next_child_position(&worker, Some(&pid(1))).await.expect("next child"), 1);

  shutdown(worker).await;
}

// (16) restoreLivingPageCore: living-page undo from a revision.
#[tokio::test]
async fn restore_living_page_core_undo() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = create(&worker, &pid(1), "UndoMe", PageType::Rich, &rich_doc("orig"), "origword", None, 0).await;
  let original_created = page.created_at.clone();
  repo::update_page(
    &worker,
    &pid(1),
    UpdatePageCoreFields {
      content: Some(rich_doc("newer")),
      search_content: Some("newword".to_string()),
      version: 1,
      ..Default::default()
    },
  )
  .await
  .expect("update");

  let revision = RevisionSnapshot {
    id: pid(50),
    page_id: pid(1),
    version: 1,
    title: "UndoMe".to_string(),
    content: rich_doc("orig"),
    page_type: PageType::Rich,
    parent_id: None,
    position: 0,
    search_content: Some("origword".to_string()),
    children_snapshot: None,
    links_snapshot: None,
    capture_kind: RevisionCaptureKind::BeforeUpdate,
    actor: Some(RecoveryActor::LocalClient),
    captured_at: "2026-01-01T00:00:00.000Z".to_string(),
    created_at: original_created.clone(),
    icon: None,
    color: None,
    is_template: false,
    is_snippet: false,
  };
  let restored = submit_page(&worker, move |conn| {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let inner = repo::restore_living_page_core(
      conn,
      &pid(1),
      &RestoreLivingPageCoreOptions {
        revision,
        links: vec![],
        search_content: "origword".to_string(),
      },
    );
    match inner {
      Ok(v) => {
        conn.execute_batch("COMMIT")?;
        Ok(v)
      }
      Err(e) => {
        let _ = conn.execute_batch("ROLLBACK");
        Err(e)
      }
    }
  })
  .await
  .expect("restore living")
  .expect("restored page");
  assert_eq!(restored.content, rich_doc("orig"));
  assert_eq!(restored.version, 3, "undo bumps version so stale writers conflict");
  assert_eq!(restored.created_at, original_created);
  assert_eq!(search_row(&worker, &pid(1)).await.expect("row").1, "origword");

  // A trashed page is not a living-restore target.
  repo::soft_delete_page(&worker, &pid(1), "origword", RecoveryActor::LocalClient).await.expect("trash");
  let revision2 = RevisionSnapshot {
    id: pid(51),
    page_id: pid(1),
    version: 3,
    title: "UndoMe".to_string(),
    content: rich_doc("orig"),
    page_type: PageType::Rich,
    parent_id: None,
    position: 0,
    search_content: Some("origword".to_string()),
    children_snapshot: None,
    links_snapshot: None,
    capture_kind: RevisionCaptureKind::BeforeUpdate,
    actor: Some(RecoveryActor::LocalClient),
    captured_at: "2026-01-01T00:00:00.000Z".to_string(),
    created_at: original_created,
    icon: None,
    color: None,
    is_template: false,
    is_snippet: false,
  };
  let none = submit_page(&worker, move |conn| {
    repo::restore_living_page_core(
      conn,
      &pid(1),
      &RestoreLivingPageCoreOptions {
        revision: revision2,
        links: vec![],
        search_content: "origword".to_string(),
      },
    )
  })
  .await
  .expect("restore living trashed");
  assert!(none.is_none());

  shutdown(worker).await;
}

// DTO validation spot-checks at the integration level (full matrix in
// models unit tests): CreatePageInput rules gate service entry points.
#[test]
fn dto_validation_gates() {
  let mut input = CreatePageInput {
    title: "Ok".to_string(),
    page_type: PageType::Rich,
    content: String::new(),
    parent_id: None,
    icon: None,
    color: None,
    template_id: None,
    is_template: None,
    is_snippet: None,
  };
  assert!(input.validate().is_ok());
  input.title = "x".repeat(201);
  assert!(matches!(input.validate(), Err(PageError::Validation(_))));
  input.title = "Ok".to_string();
  input.template_id = Some("not-a-uuid".to_string());
  assert!(matches!(input.validate(), Err(PageError::Validation(_))));
}

// (14b) The prepared-statement cache keeps results correct under churn:
// more repeated statements than the default capacity, then the hot
// readers still answer exactly.
#[tokio::test]
async fn prepared_statement_cache_keeps_reads_correct_under_churn() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  create(&worker, &pid(1), "One", PageType::Rich, &rich_doc("one"), "one", None, 0).await;
  create(&worker, &pid(2), "Two", PageType::Rich, &rich_doc("two"), "two", None, 1).await;

  for _ in 0..20 {
    assert!(repo::get_page(&worker, &pid(1)).await.expect("get").is_some());
    let listed = repo::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
    assert_eq!(listed.pages.len(), 2);
    assert!(repo::list_backlinks(&worker, &pid(1)).await.expect("backlinks").is_empty());
  }
  let page = repo::get_page(&worker, &pid(2)).await.expect("get").expect("page");
  assert_eq!(page.title, "Two");

  shutdown(worker).await;
}
