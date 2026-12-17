//! Phase 3 Round B exit-gate tests: page service, batch operations,
//! revisions/operation-log service logic, diagram extraction + targeted
//! edit. Mirrors the Bun suites (`tests/pages.test.ts`,
//! `pages-batch*.test.ts`, `page-conversion.test.ts`,
//! `page-templates.test.ts`, `recovery-page-restore.test.ts`,
//! `diagram-extraction.test.ts`, `attachment-search.test.ts`,
//! `page-backlink-counts.test.ts`). Headless: temp DBs via the shared
//! worker, no GUI, no port 8080.

mod common;

use common::{test_logger, TempDir};
use rusqlite::{params, OptionalExtension};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::pages::diagrams::{
  extract_diagrams, parse_diagram_index, update_diagram_source, VisualPageDiagramLanguage,
};
use rtwiki_lib::features::pages::models::{
  BatchMovePageInput, ConvertPageInput, CreatePageInput, ListPagesOptions, NoteColor, NoteIcon,
  OperationKind, Page, PageError, PageResult, PageType, RecoveryActor, RevisionCaptureKind,
  UpdatePageInput,
};
use rtwiki_lib::features::pages::repo;
use rtwiki_lib::features::pages::service::{
  self, BacklinkEntry, RestorePageInput as ServiceRestorePageInput,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// Serializes tests that run migrations (process-global required set),
/// as in `pages_repo.rs`.
static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn pid(n: u32) -> String {
  format!("00000000-0000-4000-8000-{n:012}")
}

fn rich_doc(text: &str) -> String {
  json!([{"type":"paragraph","content":[{"type":"text","text":text}]}]).to_string()
}

fn rich_link_doc(target_id: &str, before: &str, link_text: &str) -> String {
  json!([{
    "type":"paragraph",
    "content":[
      {"type":"text","text":before},
      {"type":"link","href":format!("#/page/{target_id}"),"content":[{"type":"text","text":link_text}]}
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

fn update_input(content: &str, version: i64) -> UpdatePageInput {
  UpdatePageInput {
    title: None,
    content: Some(content.to_string()),
    version,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  }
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

async fn exec_sql(worker: &DbWorker, sql: String) {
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

async fn seed_attachment(
  worker: &DbWorker,
  id: &str,
  extracted_text: &str,
  original_name: &str,
) {
  let (id, extracted_text, original_name) = (
    id.to_string(),
    extracted_text.to_string(),
    original_name.to_string(),
  );
  worker
    .submit(move |conn| {
      conn.execute(
        "INSERT INTO attachments (id, mime_type, byte_size, kind, extracted_text, original_name, checksum, data, bytes_stored)
         VALUES (?1, 'application/pdf', 6, 'document', ?2, ?3, NULL, x'255044462d31', 6)",
        params![id, extracted_text, original_name],
      )?;
      Ok(())
    })
    .await
    .expect("seed attachment");
}

fn titles(pages: &[Page]) -> Vec<&str> {
  pages.iter().map(|p| p.title.as_str()).collect()
}

// (1) Create -> update: revision + operation_log contents, chain rule,
// actor values, no-op and missing-page behaviour.
#[tokio::test]
async fn create_update_revision_and_operation_chain() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(&worker, &create_input("Doc", PageType::Rich, &rich_doc("v1 words")))
    .await
    .expect("create");
  assert_eq!(page.version, 1);
  assert_eq!(search_row(&worker, &page.id).await.expect("row").1, "v1 words");

  let updated = service::update_page(&worker, &page.id, &update_input(&rich_doc("v2 words"), 1), None)
    .await
    .expect("update 1")
    .expect("updated");
  assert_eq!(updated.version, 2);

  let revisions = service::list_page_revisions(&worker, &page.id, None).await.expect("revisions");
  assert_eq!(revisions.len(), 1);
  let rev1 = &revisions[0];
  assert_eq!(rev1.capture_kind, RevisionCaptureKind::BeforeUpdate);
  assert_eq!(rev1.actor, Some(RecoveryActor::LocalClient));
  assert_eq!(rev1.content, rich_doc("v1 words"));
  assert_eq!(rev1.version, 1);
  assert_eq!(rev1.search_content.as_deref(), Some("v1 words"));

  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert_eq!(ops.len(), 1);
  assert_eq!(ops[0].operation_kind, OperationKind::PageUpdate);
  assert_eq!(ops[0].target_page_id.as_deref(), Some(page.id.as_str()));
  assert_eq!(ops[0].before_revision_id.as_deref(), Some(rev1.id.as_str()));
  assert_eq!(ops[0].after_revision_id, None);
  assert_eq!(ops[0].actor, Some(RecoveryActor::LocalClient));

  // Second update (as the AI actor): the chain rule stamps rev2 as
  // op1's after_revision_id.
  service::update_page(
    &worker,
    &page.id,
    &update_input(&rich_doc("v3 words"), 2),
    Some(RecoveryActor::Ai),
  )
  .await
  .expect("update 2")
  .expect("updated 2");

  let revisions = service::list_page_revisions(&worker, &page.id, None).await.expect("revisions");
  assert_eq!(revisions.len(), 2);
  assert_eq!(revisions[0].content, rich_doc("v2 words"));
  assert_eq!(revisions[0].actor, Some(RecoveryActor::Ai));
  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert_eq!(ops.len(), 2);
  assert_eq!(ops[0].before_revision_id.as_deref(), Some(revisions[0].id.as_str()));
  assert_eq!(ops[1].after_revision_id.as_deref(), Some(revisions[0].id.as_str()));
  assert_eq!(ops[0].actor, Some(RecoveryActor::Ai));

  // No-field write: no revision, no operation, no version bump.
  let noop = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 3,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("noop")
  .expect("noop returns page");
  assert_eq!(noop.version, 3);
  assert_eq!(
    service::list_page_revisions(&worker, &page.id, None).await.expect("revisions").len(),
    2,
    "no-op must not capture a revision"
  );

  // Missing page updates to None.
  let missing = service::update_page(&worker, &pid(999), &update_input(&rich_doc("x"), 1), None)
    .await
    .expect("missing update");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (2) CAS conflict on update and on diagram edit: no partial writes.
#[tokio::test]
async fn cas_conflict_update_and_diagram_edit_leave_no_writes() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let content = json!([
    {"type":"paragraph","content":[{"type":"text","text":"prose token"}]},
    {"type":"diagram","content":"graph TD\n A --> B"}
  ])
  .to_string();
  let page = service::create_page(&worker, &create_input("CAS", PageType::Rich, &content))
    .await
    .expect("create");
  service::update_page(&worker, &page.id, &update_input(&rich_doc("newer"), 1), None)
    .await
    .expect("update")
    .expect("updated");
  // Restore the diagram content at version 3 for the edit checks.
  let page = service::get_page(&worker, &page.id).await.expect("get").expect("exists");
  assert_eq!(page.version, 2);

  let revs_before = service::list_page_revisions(&worker, &page.id, None).await.expect("revs").len();
  let ops_before = service::list_recovery_operations(&worker, 50).await.expect("ops").len();
  let search_before = search_row(&worker, &page.id).await.expect("row");

  // Stale update: VersionConflict with Bun's exact message; nothing stored.
  let err = service::update_page(&worker, &page.id, &update_input(&rich_doc("stale"), 1), None)
    .await
    .expect_err("stale update must conflict");
  assert!(matches!(err, PageError::VersionConflict { expected: 1, actual: 2 }), "got {err:?}");
  assert_eq!(
    format!("{err}"),
    "Page version conflict: write expected version 1, stored version is 2"
  );
  let after = service::get_page(&worker, &page.id).await.expect("get").expect("exists");
  assert_eq!(after.content, rich_doc("newer"));
  assert_eq!(after.version, 2);
  assert_eq!(
    service::list_page_revisions(&worker, &page.id, None).await.expect("revs").len(),
    revs_before,
    "a 409 must leave no revision behind"
  );
  assert_eq!(
    service::list_recovery_operations(&worker, 50).await.expect("ops").len(),
    ops_before,
    "a 409 must leave no operation row behind"
  );
  assert_eq!(search_row(&worker, &page.id).await.expect("row"), search_before);

  // Diagram edit with a stale version: same atomic refusal.
  let diagram_page = service::create_page(&worker, &create_input("Diag", PageType::Rich, &content))
    .await
    .expect("create diagram page");
  service::edit_diagram_source(
    &worker,
    &diagram_page.id,
    0,
    "graph LR\n X --> Y",
    None,
    diagram_page.version,
  )
  .await
  .expect("first edit");
  let snapshot = service::get_page(&worker, &diagram_page.id).await.expect("get").expect("exists");
  let revs = service::list_page_revisions(&worker, &diagram_page.id, None).await.expect("revs").len();
  let search = search_row(&worker, &diagram_page.id).await.expect("row");
  let err = service::edit_diagram_source(
    &worker,
    &diagram_page.id,
    0,
    "graph TD\n stale",
    None,
    diagram_page.version,
  )
  .await
  .expect_err("stale diagram edit must conflict");
  assert!(matches!(err, PageError::VersionConflict { .. }), "got {err:?}");
  let after = service::get_page(&worker, &diagram_page.id).await.expect("get").expect("exists");
  assert_eq!(after.content, snapshot.content);
  assert_eq!(after.version, snapshot.version);
  assert_eq!(
    service::list_page_revisions(&worker, &diagram_page.id, None).await.expect("revs").len(),
    revs
  );
  assert_eq!(search_row(&worker, &diagram_page.id).await.expect("row"), search);

  shutdown(worker).await;
}

// (3) Hierarchy invariants at the service layer.
#[tokio::test]
async fn hierarchy_rejections() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Create under a missing parent: 404 HierarchyError, no page written.
  let mut orphan = create_input("Orphan", PageType::Rich, "");
  orphan.parent_id = Some(pid(999));
  let err = service::create_page(&worker, &orphan).await.expect_err("missing parent");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Parent page not found"),
    "got {err:?}"
  );
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages").await, 0);

  let parent = service::create_page(&worker, &create_input("P", PageType::Rich, "")).await.expect("parent");
  let mut child_input = create_input("C", PageType::Rich, "");
  child_input.parent_id = Some(parent.id.clone());
  let child = service::create_page(&worker, &child_input).await.expect("child");
  let mut grandchild_input = create_input("G", PageType::Rich, "");
  grandchild_input.parent_id = Some(child.id.clone());
  let grandchild = service::create_page(&worker, &grandchild_input).await.expect("grandchild");

  // Move under own descendant: 400.
  let err = service::move_page(&worker, &parent.id, Some(&grandchild.id), 0)
    .await
    .expect_err("descendant move");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself or its descendants"),
    "got {err:?}"
  );
  // Self-move: 400 with the shorter message.
  let err = service::move_page(&worker, &child.id, Some(&child.id), 0)
    .await
    .expect_err("self move");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 400 } if message == "Cannot move a page into itself"),
    "got {err:?}"
  );
  // Missing page / missing parent: 404.
  let err = service::move_page(&worker, &pid(999), None, 0).await.expect_err("missing page");
  assert!(matches!(&err, PageError::Hierarchy { status: 404, .. }), "got {err:?}");
  let err = service::move_page(&worker, &child.id, Some(&pid(999)), 0)
    .await
    .expect_err("missing parent");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Parent page not found"),
    "got {err:?}"
  );

  // Create under a trashed parent: the parent is not living, so 404.
  service::soft_delete_page(&worker, &parent.id, None).await.expect("trash parent");
  let mut under_trashed = create_input("UnderTrashed", PageType::Rich, "");
  under_trashed.parent_id = Some(parent.id.clone());
  let err = service::create_page(&worker, &under_trashed).await.expect_err("trashed parent");
  assert!(matches!(&err, PageError::Hierarchy { status: 404, .. }), "got {err:?}");

  shutdown(worker).await;
}

// (4) Batch create: order/positions preserved; one bad item rolls back all.
#[tokio::test]
async fn batch_create_order_positions_and_rollback() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let parent = service::create_page(&worker, &create_input("Parent", PageType::Rich, "")).await.expect("parent");
  let mut a = create_input("A", PageType::Rich, &rich_doc("a"));
  a.parent_id = Some(parent.id.clone());
  let mut b = create_input("B", PageType::Rich, &rich_doc("b"));
  b.parent_id = Some(parent.id.clone());
  let pages = service::create_pages_batch(&worker, &[a, b]).await.expect("batch");
  assert_eq!(pages.len(), 2);
  assert_eq!(pages[0].title, "A");
  assert_eq!(pages[0].position, 0);
  assert_eq!(pages[1].title, "B");
  assert_eq!(pages[1].position, 1);

  // A failing item (malformed HTML) rolls the whole batch back.
  let before = count_sql(&worker, "SELECT COUNT(*) FROM pages").await;
  let bad = create_input("Bad", PageType::Html, "<div>not json</div>");
  let good = create_input("Good", PageType::Rich, &rich_doc("good"));
  let err = service::create_pages_batch(&worker, &[good, bad]).await.expect_err("batch must fail");
  assert!(matches!(err, PageError::PageValidation(_)), "got {err:?}");
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages").await, before);
  let list = service::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
  assert!(!titles(&list.pages).contains(&"Good"), "rolled-back page must not exist");

  shutdown(worker).await;
}

// (5) Batch move: ancestor wins, cycle rolls back everything, 404s,
// first-wins dedupe.
#[tokio::test]
async fn batch_move_semantics() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let root = service::create_page(&worker, &create_input("Root", PageType::Rich, "")).await.expect("root");
  let dest = service::create_page(&worker, &create_input("Dest", PageType::Rich, "")).await.expect("dest");
  let mut p_in = create_input("P", PageType::Rich, "");
  p_in.parent_id = Some(root.id.clone());
  let p = service::create_page(&worker, &p_in).await.expect("P");
  let mut c_in = create_input("C", PageType::Rich, "");
  c_in.parent_id = Some(p.id.clone());
  let c = service::create_page(&worker, &c_in).await.expect("C");

  // Parent + child in one batch: only the ancestor moves; the child
  // rides along inside the subtree (its own move is dropped).
  let moved = service::move_pages(
    &worker,
    &[
      BatchMovePageInput { id: c.id.clone(), new_parent_id: Some(dest.id.clone()), new_position: 0 },
      BatchMovePageInput { id: p.id.clone(), new_parent_id: Some(dest.id.clone()), new_position: 0 },
    ],
  )
  .await
  .expect("batch move");
  assert_eq!(moved, [p.id.clone()]);
  let c_after = service::get_page(&worker, &c.id).await.expect("get C").expect("exists");
  assert_eq!(c_after.parent_id, Some(p.id.clone()), "descendant rides along with the ancestor");

  // A cycle combination rolls back even the earlier valid move.
  let x = service::create_page(&worker, &create_input("X", PageType::Rich, "")).await.expect("X");
  let y = service::create_page(&worker, &create_input("Y", PageType::Rich, "")).await.expect("Y");
  let err = service::move_pages(
    &worker,
    &[
      BatchMovePageInput { id: x.id.clone(), new_parent_id: Some(y.id.clone()), new_position: 0 },
      BatchMovePageInput { id: y.id.clone(), new_parent_id: Some(x.id.clone()), new_position: 0 },
    ],
  )
  .await
  .expect_err("cycle batch must fail");
  assert!(matches!(err, PageError::Hierarchy { status: 400, .. }), "got {err:?}");
  let x_after = service::get_page(&worker, &x.id).await.expect("get X").expect("exists");
  assert_eq!(x_after.parent_id, None, "earlier valid move must roll back too");

  // Unknown page: 404, nothing committed.
  let err = service::move_pages(
    &worker,
    &[BatchMovePageInput { id: pid(999), new_parent_id: None, new_position: 0 }],
  )
  .await
  .expect_err("unknown page");
  assert!(
    matches!(&err, PageError::Hierarchy { message, status: 404 } if message == "Page not found"),
    "got {err:?}"
  );

  // Duplicate ids keep their first move.
  let moved = service::move_pages(
    &worker,
    &[
      BatchMovePageInput { id: x.id.clone(), new_parent_id: Some(dest.id.clone()), new_position: 5 },
      BatchMovePageInput { id: x.id.clone(), new_parent_id: None, new_position: 0 },
    ],
  )
  .await
  .expect("dedupe move");
  assert_eq!(moved, [x.id.clone()]);
  let x_after = service::get_page(&worker, &x.id).await.expect("get X").expect("exists");
  assert_eq!(x_after.parent_id, Some(dest.id.clone()), "first move wins");

  shutdown(worker).await;
}

// (6) Batch trash: deepest-first, every requested living page trashed
// (ADR-059), unselected children promoted, unknown/trashed skipped.
#[tokio::test]
async fn batch_trash_deepest_first() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mk = |title: &str, parent: Option<String>| {
    let mut input = create_input(title, PageType::Rich, &rich_doc(title));
    input.parent_id = parent;
    input
  };
  let r = service::create_page(&worker, &mk("R", None)).await.expect("R");
  let g = service::create_page(&worker, &mk("G", Some(r.id.clone()))).await.expect("G");
  let p = service::create_page(&worker, &mk("P", Some(g.id.clone()))).await.expect("P");
  let c = service::create_page(&worker, &mk("C", Some(p.id.clone()))).await.expect("C");
  let u = service::create_page(&worker, &mk("U", Some(p.id.clone()))).await.expect("U unselected");

  // Input order is deliberately shallowest-first; the service must
  // trash deepest-first so every named page is trashed.
  let trashed = service::soft_delete_pages(
    &worker,
    &[g.id.clone(), c.id.clone(), p.id.clone(), pid(999)],
    None,
  )
  .await
  .expect("batch trash");
  assert_eq!(trashed, [c.id.clone(), p.id.clone(), g.id.clone()]);
  for page in [&g, &p, &c] {
    assert!(service::get_page(&worker, &page.id).await.expect("get").is_none(), "{} must be trashed", page.title);
    let revs = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
    assert_eq!(revs.len(), 1);
    assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeSoftDelete);
  }
  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert_eq!(ops.iter().filter(|o| o.operation_kind == OperationKind::PageTrash).count(), 3);

  // The unselected child was promoted twice (P -> G -> R) and lives under R.
  let u_after = service::get_page(&worker, &u.id).await.expect("get U").expect("U lives");
  assert_eq!(u_after.parent_id, Some(r.id.clone()));

  // Already-trashed and unknown ids are skipped; all-unknown is empty.
  let again = service::soft_delete_pages(&worker, &[g.id.clone(), pid(998)], None)
    .await
    .expect("re-trash");
  assert!(again.is_empty());

  shutdown(worker).await;
}

// (7) Batch restore: shallowest-first back under each other; skips.
#[tokio::test]
async fn batch_restore_shallowest_first_and_skips() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mk = |title: &str, parent: Option<String>| {
    let mut input = create_input(title, PageType::Rich, &rich_doc(title));
    input.parent_id = parent;
    input
  };
  let g = service::create_page(&worker, &mk("G", None)).await.expect("G");
  let p = service::create_page(&worker, &mk("P", Some(g.id.clone()))).await.expect("P");
  let c = service::create_page(&worker, &mk("C", Some(p.id.clone()))).await.expect("C");
  let living = service::create_page(&worker, &mk("Living", None)).await.expect("Living");

  service::soft_delete_pages(&worker, &[g.id.clone(), p.id.clone(), c.id.clone()], None)
    .await
    .expect("trash all");

  // Shuffled input + an unknown id + a living id: restored
  // shallowest-first, skips dropped.
  let restored = service::restore_pages(
    &worker,
    &[c.id.clone(), pid(999), living.id.clone(), g.id.clone(), p.id.clone()],
    None,
  )
  .await
  .expect("batch restore");
  assert_eq!(restored, [g.id.clone(), p.id.clone(), c.id.clone()]);
  let c_after = service::get_page(&worker, &c.id).await.expect("get C").expect("C restored");
  assert_eq!(c_after.parent_id, Some(p.id.clone()));
  let p_after = service::get_page(&worker, &p.id).await.expect("get P").expect("P restored");
  assert_eq!(p_after.parent_id, Some(g.id.clone()));

  // All-unknown batch: empty list, not an error.
  let none = service::restore_pages(&worker, &[pid(997), pid(996)], None).await.expect("restore none");
  assert!(none.is_empty());

  shutdown(worker).await;
}

// (8) Batch restore 410: a corrupt (non-NULL) pre-delete snapshot
// throws RecoveryDataExpired and rolls the whole batch back. Mirrors
// Bun's exact condition (pages-batch-restore.test.ts:272): aging or
// NULLing would NOT 410 here because findLatestPreDeleteRevision
// excludes those and falls back to legacy.
#[tokio::test]
async fn batch_restore_410_rolls_back() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let valid = service::create_page(&worker, &create_input("Valid", PageType::Rich, &rich_doc("v"))).await.expect("valid");
  let invalid = service::create_page(&worker, &create_input("Invalid", PageType::Rich, &rich_doc("i"))).await.expect("invalid");
  for page in [&valid, &invalid] {
    service::soft_delete_page(&worker, &page.id, None).await.expect("trash");
  }
  // Corrupt ONE pre-delete snapshot's children JSON (non-NULL, so it
  // passes the latest-snapshot filter and reaches strict validation).
  let rev_id = service::latest_pre_delete_revision_id(&worker, &invalid.id)
    .await
    .expect("latest")
    .expect("snapshot exists");
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET children_snapshot = 'not-valid-json' WHERE id = '{rev_id}'"),
  )
  .await;

  let err = service::restore_pages(&worker, &[valid.id.clone(), invalid.id.clone()], None)
    .await
    .expect_err("batch restore must 410");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");
  assert_eq!(format!("{err}"), "This change is too old to undo.");

  // Whole transaction rolled back: both still trashed, no restore ops.
  for page in [&valid, &invalid] {
    assert!(service::get_page(&worker, &page.id).await.expect("get").is_none());
  }
  assert_eq!(
    count_sql(
      &worker,
      &format!(
        "SELECT COUNT(*) FROM operation_log WHERE target_page_id = '{}' AND operation_kind IN ('page.restore', 'page.revision.restore')",
        valid.id
      ),
    )
    .await,
    0
  );

  shutdown(worker).await;
}

// (9) Single restore: expired revision 410 (no mutation), wrong-page
// revision 410, require_trashed refuses a living page, living undo.
#[tokio::test]
async fn single_restore_expired_and_living_undo() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(&worker, &create_input("Doc", PageType::Rich, &rich_doc("orig")))
    .await
    .expect("create");
  service::update_page(&worker, &page.id, &update_input(&rich_doc("newer"), 1), None)
    .await
    .expect("update")
    .expect("updated");

  // Living-page undo to the before_update revision.
  let revs = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
  let undo = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput { revision_id: Some(revs[0].id.clone()), actor: None, require_trashed: false },
  )
  .await
  .expect("undo")
  .expect("undone");
  assert_eq!(undo.content, rich_doc("orig"));
  assert_eq!(undo.version, 3, "undo bumps the version");
  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert_eq!(ops[0].operation_kind, OperationKind::PageRevisionRestore);
  // The undo itself captured a before_restore revision.
  let revs = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeRestore);
  assert_eq!(revs[0].content, rich_doc("newer"));

  // require_trashed on a living page: refused, no mutation.
  let refused = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput { revision_id: None, actor: None, require_trashed: true },
  )
  .await
  .expect("refused restore");
  assert!(refused.is_none());

  // Expired revision: 410 with no mutation (trash first, then age the
  // pre-delete snapshot past the 30-day retention window).
  service::soft_delete_page(&worker, &page.id, None).await.expect("trash");
  let pre_delete = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let ops_before = count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await;
  let revs_before = count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await;
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET captured_at = '2020-01-01T00:00:00.000Z' WHERE id = '{pre_delete}'"),
  )
  .await;
  let err = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput { revision_id: Some(pre_delete.clone()), actor: None, require_trashed: false },
  )
  .await
  .expect_err("expired restore must 410");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");
  assert!(service::get_page(&worker, &page.id).await.expect("get").is_none(), "still trashed");
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM operation_log").await, ops_before);
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM page_revisions").await, revs_before);

  // A revision belonging to a different page is also 410.
  let other = service::create_page(&worker, &create_input("Other", PageType::Rich, &rich_doc("o"))).await.expect("other");
  let err = service::restore_page(
    &worker,
    &other.id,
    &ServiceRestorePageInput { revision_id: Some(pre_delete), actor: None, require_trashed: false },
  )
  .await
  .expect_err("wrong-page revision must 410");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");

  shutdown(worker).await;
}

// (9b) The trash restore resolves the newest snapshot inside the SAME job
// as the restore. A prune that runs between what used to be two jobs can no
// longer turn a would-be restore into a spurious 410.
#[tokio::test]
async fn latest_snapshot_restore_resolves_and_restores_in_one_job() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(&worker, &create_input("Doc", PageType::Rich, &rich_doc("orig")))
    .await
    .expect("create");
  service::update_page(&worker, &page.id, &update_input(&rich_doc("newer"), 1), None)
    .await
    .expect("update")
    .expect("updated");
  service::soft_delete_page(&worker, &page.id, None).await.expect("trash");

  // The old route resolved the snapshot in one job...
  let stale = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  // ...and a concurrent prune could delete it before the restore job.
  exec_sql(&worker, format!("DELETE FROM page_revisions WHERE id = '{stale}'")).await;
  let err = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput {
      revision_id: Some(stale),
      actor: None,
      require_trashed: true,
    },
  )
  .await
  .expect_err("the two-step path 410s once the snapshot is gone");
  assert!(matches!(err, PageError::RecoveryDataExpired), "got {err:?}");

  // The one-job entry point looks the snapshot up after the prune and
  // restores instead (legacy fallback: no eligible snapshot remains).
  let restored = service::restore_page_from_latest_snapshot(&worker, &page.id, None)
    .await
    .expect("one-job restore")
    .expect("restored");
  assert_eq!(restored.id, page.id);
  assert_eq!(restored.content, rich_doc("newer"));
  assert!(service::get_page(&worker, &page.id).await.expect("get").is_some());

  shutdown(worker).await;
}

// (9c) A title-only update computes the searchable text once: the stored
// search row and the captured before_update revision both carry the full
// extraction of the unchanged content.
#[tokio::test]
async fn title_only_update_reuses_the_search_extraction() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let content = rich_doc("alpha beta");
  let page = service::create_page(&worker, &create_input("Old", PageType::Rich, &content))
    .await
    .expect("create");
  let search_before = search_row(&worker, &page.id).await.expect("search row");

  let updated = service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: Some("New".to_string()),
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
  .expect("update")
  .expect("updated");
  assert_eq!(updated.title, "New");
  assert_eq!(updated.content, content, "content untouched");
  let search_after = search_row(&worker, &page.id).await.expect("search row");
  assert_eq!(search_after.0, "New");
  assert_eq!(search_after.1, search_before.1, "search text unchanged");

  let expected =
    rtwiki_lib::features::pages::search::extract_searchable_content(&PageType::Rich, &content);
  let revs = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeUpdate);
  assert_eq!(revs[0].search_content.as_deref(), Some(expected.as_str()));

  shutdown(worker).await;
}

// (10) Template-based create copies type/content/icon/colour verbatim;
// the template wins over client fields; unavailable templates refuse.
#[tokio::test]
async fn template_create_copies_and_refuses() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(&worker, &create_input("Target", PageType::Rich, &rich_doc("t"))).await.expect("target");
  let mut tpl_in = create_input("Tpl", PageType::Rich, &rich_link_doc(&target.id, "see ", "the target"));
  tpl_in.icon = Some(NoteIcon::Star);
  tpl_in.color = Some(NoteColor::Teal);
  tpl_in.is_template = Some(true);
  let template = service::create_page(&worker, &tpl_in).await.expect("template");

  let mut from_tpl = create_input("FromTpl", PageType::Markdown, "client markdown that must lose");
  from_tpl.template_id = Some(template.id.clone());
  from_tpl.icon = Some(NoteIcon::Rocket);
  let created = service::create_page(&worker, &from_tpl).await.expect("create from template");
  assert_eq!(created.title, "FromTpl", "title always comes from the input");
  assert_eq!(created.page_type, PageType::Rich, "type comes from the template");
  assert_eq!(created.content, template.content, "content copied verbatim");
  assert_eq!(created.icon, Some(NoteIcon::Star), "icon comes from the template");
  assert_eq!(created.color, Some(NoteColor::Teal));
  assert!(!created.is_template, "the copy is not itself a template");
  // Outgoing links are indexed from the copied rich content.
  let targets = repo::list_outgoing_link_targets(&worker, &created.id).await.expect("targets");
  assert_eq!(targets, [target.id.clone()]);

  // Missing / non-template / trashed template ids all refuse with the
  // same message and create nothing.
  for bad_id in [pid(999), target.id.clone()] {
    let mut input = create_input("Nope", PageType::Rich, "");
    input.template_id = Some(bad_id);
    let err = service::create_page(&worker, &input).await.expect_err("bad template");
    assert!(
      matches!(&err, PageError::PageValidation(m) if m == "The selected template is not available."),
      "got {err:?}"
    );
  }
  service::soft_delete_page(&worker, &template.id, None).await.expect("trash template");
  let mut input = create_input("Nope2", PageType::Rich, "");
  input.template_id = Some(template.id.clone());
  let err = service::create_page(&worker, &input).await.expect_err("trashed template");
  assert!(matches!(err, PageError::PageValidation(_)), "got {err:?}");
  assert_eq!(count_sql(&worker, "SELECT COUNT(*) FROM pages WHERE title = 'Nope2'").await, 0);

  shutdown(worker).await;
}

// (11) Conversion pairs and transforms.
#[tokio::test]
async fn conversion_pairs_and_transforms() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // Closed pair list.
  assert!(service::can_convert_page(&PageType::File, &PageType::Html));
  assert!(service::can_convert_page(&PageType::Html, &PageType::Code));
  assert!(service::can_convert_page(&PageType::Code, &PageType::Markdown));
  assert!(service::can_convert_page(&PageType::Code, &PageType::Render));
  assert!(!service::can_convert_page(&PageType::Rich, &PageType::Html));
  assert!(!service::can_convert_page(&PageType::Code, &PageType::Html));
  assert!(!service::can_convert_page(&PageType::Rich, &PageType::Rich));

  // file -> html (lossy, JS never enabled, attachment kept).
  let attachment_id = pid(900);
  seed_attachment(&worker, &attachment_id, "searchable attachment words", "lecture.pdf").await;
  let file_content = json!({
    "version":1,
    "attachmentUrl":format!("/api/attachments/{attachment_id}"),
    "displayName":"lecture.pdf",
    "detectedFormat":"application/pdf"
  })
  .to_string();
  let source = service::create_page(&worker, &create_input("Lecture", PageType::File, &file_content))
    .await
    .expect("file note");
  let result = service::convert_page(
    &worker,
    &source.id,
    &ConvertPageInput { target_type: PageType::Html, expected_version: source.version },
  )
  .await
  .expect("convert")
  .expect("converted");
  assert_eq!(result.page.page_type, PageType::Html);
  assert_eq!(result.page.id, source.id);
  assert!(result.conversion.lossy);
  assert_eq!(result.warning.as_deref(), Some(service::CONVERSION_LOSSY_WARNING));
  let parsed = service::parse_html_content(&result.page.content).expect("html parses");
  assert!(!parsed.js_enabled, "conversions never enable JS");
  assert!(parsed.html.contains(&format!("/api/attachments/{attachment_id}/view")));
  assert!(parsed.html.contains("lecture.pdf"));
  // The original is preserved in a restorable revision.
  let revs = service::list_page_revisions(&worker, &source.id, None).await.expect("revs");
  assert_eq!(revs[0].page_type, PageType::File);
  assert_eq!(revs[0].content, source.content);
  let restored = service::restore_page(
    &worker,
    &source.id,
    &ServiceRestorePageInput { revision_id: Some(revs[0].id.clone()), actor: None, require_trashed: false },
  )
  .await
  .expect("restore revision")
  .expect("restored");
  assert_eq!(restored.page_type, PageType::File);

  // file -> html with the attachment gone: refused, page untouched.
  let orphan_content = json!({
    "version":1,
    "attachmentUrl":format!("/api/attachments/{}", pid(901)),
    "displayName":"gone.pdf",
    "detectedFormat":"application/pdf"
  })
  .to_string();
  let orphan = service::create_page(&worker, &create_input("Orphan", PageType::File, &orphan_content))
    .await
    .expect("orphan file note");
  let err = service::convert_page(
    &worker,
    &orphan.id,
    &ConvertPageInput { target_type: PageType::Html, expected_version: orphan.version },
  )
  .await
  .expect_err("missing attachment must refuse");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "The file for this Document is no longer available."),
    "got {err:?}"
  );
  let after = service::get_page(&worker, &orphan.id).await.expect("get").expect("exists");
  assert_eq!(after.version, orphan.version);
  assert_eq!(service::list_page_revisions(&worker, &orphan.id, None).await.expect("revs").len(), 0);

  // html -> code (lossy): the authored HTML becomes inert source.
  let html_source = service::create_page(
    &worker,
    &create_input(
      "Page",
      PageType::Html,
      &json!({"version":3,"html":"<h1>Hello</h1><style>h1{color:red}</style>","jsEnabled":true}).to_string(),
    ),
  )
  .await
  .expect("html page");
  let result = service::convert_page(
    &worker,
    &html_source.id,
    &ConvertPageInput { target_type: PageType::Code, expected_version: html_source.version },
  )
  .await
  .expect("convert html")
  .expect("converted");
  let code = service::parse_code_content(&result.page.content).expect("code parses");
  assert_eq!(code.language, "html");
  assert_eq!(code.source, "<h1>Hello</h1><style>h1{color:red}</style>");
  assert!(result.conversion.lossy);

  // code -> markdown: lossless only for markdown-language notes.
  let md_code = service::create_page(
    &worker,
    &create_input(
      "Doc",
      PageType::Code,
      &service::serialize_code_content(&service::CodeContent {
        language: "markdown".to_string(),
        source: "# Heading\n\nText".to_string(),
      }),
    ),
  )
  .await
  .expect("code md");
  let result = service::convert_page(
    &worker,
    &md_code.id,
    &ConvertPageInput { target_type: PageType::Markdown, expected_version: md_code.version },
  )
  .await
  .expect("convert md")
  .expect("converted");
  assert!(!result.conversion.lossy);
  assert_eq!(result.warning, None);
  assert_eq!(
    service::parse_markdown_page_content(&result.page.content).expect("md parses"),
    "# Heading\n\nText"
  );

  let py_code = service::create_page(
    &worker,
    &create_input(
      "Script",
      PageType::Code,
      &service::serialize_code_content(&service::CodeContent {
        language: "python".to_string(),
        source: "print(\"hi\")".to_string(),
      }),
    ),
  )
  .await
  .expect("code py");
  let result = service::convert_page(
    &worker,
    &py_code.id,
    &ConvertPageInput { target_type: PageType::Markdown, expected_version: py_code.version },
  )
  .await
  .expect("convert py")
  .expect("converted");
  assert!(result.conversion.lossy);
  assert_eq!(result.warning.as_deref(), Some(service::CONVERSION_LOSSY_WARNING));

  // code -> render: source moves into the Render Note itself.
  let widget = service::create_page(
    &worker,
    &create_input(
      "Widget",
      PageType::Code,
      &service::serialize_code_content(&service::CodeContent {
        language: "jsx".to_string(),
        source: "export default function Widget(){ return <div>Hello</div>; }".to_string(),
      }),
    ),
  )
  .await
  .expect("widget");
  let result = service::convert_page(
    &worker,
    &widget.id,
    &ConvertPageInput { target_type: PageType::Render, expected_version: widget.version },
  )
  .await
  .expect("convert render")
  .expect("converted");
  assert!(!result.conversion.lossy);
  let render = service::parse_render_content(&result.page.content).expect("render parses");
  assert_eq!(render.source, "export default function Widget(){ return <div>Hello</div>; }");
  assert_eq!(render.mode, "component");
  assert!(!render.enabled);
  assert_eq!(render.language, "jsx");

  // Stale version: conflict before any write or revision.
  let err = service::convert_page(
    &worker,
    &widget.id,
    &ConvertPageInput { target_type: PageType::Markdown, expected_version: 99 },
  )
  .await
  .expect_err("stale convert");
  assert!(matches!(err, PageError::VersionConflict { .. }), "got {err:?}");

  // Unavailable pair.
  let rich = service::create_page(&worker, &create_input("Rich", PageType::Rich, &rich_doc("r"))).await.expect("rich");
  let err = service::convert_page(
    &worker,
    &rich.id,
    &ConvertPageInput { target_type: PageType::Html, expected_version: rich.version },
  )
  .await
  .expect_err("unavailable pair");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Conversion from rich to html is not available."),
    "got {err:?}"
  );

  // Missing page: None.
  let missing = service::convert_page(
    &worker,
    &pid(999),
    &ConvertPageInput { target_type: PageType::Html, expected_version: 1 },
  )
  .await
  .expect("missing convert");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (12) List backlink counts + backlink snippets merge.
#[tokio::test]
async fn list_backlink_counts_and_snippets() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let b = service::create_page(&worker, &create_input("B", PageType::Rich, &rich_doc("b"))).await.expect("B");
  let a = service::create_page(&worker, &create_input("A", PageType::Rich, &rich_link_doc(&b.id, "Before ", "the link"))).await.expect("A");
  let c = service::create_page(&worker, &create_input("C", PageType::Rich, &rich_link_doc(&b.id, "See ", "B page"))).await.expect("C");
  // B links back to A.
  service::update_page(&worker, &b.id, &update_input(&rich_link_doc(&a.id, "Back to ", "A"), 1), None)
    .await
    .expect("update B")
    .expect("updated");

  let list = service::list_pages(&worker, &ListPagesOptions::default()).await.expect("list");
  let count_of = |id: &str| {
    list
      .pages
      .iter()
      .find(|p| p.id == id)
      .and_then(|p| p.backlink_count)
      .expect("count merged")
  };
  assert_eq!(count_of(&b.id), 2, "A and C link to B");
  assert_eq!(count_of(&a.id), 1, "B links to A");
  assert_eq!(count_of(&c.id), 0);

  // Single-page reads do not carry the merged count (Bun parity).
  let single = service::get_page(&worker, &b.id).await.expect("get").expect("exists");
  assert_eq!(single.backlink_count, None);

  let backlinks = service::list_backlinks(&worker, &b.id).await.expect("backlinks");
  assert_eq!(backlinks.len(), 2);
  let a_entry = backlinks.iter().find(|e: &&BacklinkEntry| e.id == a.id).expect("A entry");
  assert_eq!(a_entry.title, "A");
  assert_eq!(a_entry.snippet.as_deref(), Some("Before  the link"));

  let outgoing = service::list_outgoing_links(&worker, &a.id).await.expect("outgoing");
  assert_eq!(outgoing.len(), 1);
  assert_eq!(outgoing[0].id, b.id);
  assert_eq!(outgoing[0].snippet, None);

  shutdown(worker).await;
}

// (13) Search composition incl. attachment text; reindex on removal.
#[tokio::test]
async fn search_composition_with_attachment_text() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let attachment_id = pid(910);
  seed_attachment(&worker, &attachment_id, "zebra attachment words", "doc.pdf").await;
  let content = json!([
    {"type":"paragraph","content":[{"type":"text","text":"plain prose"}]},
    {"type":"image","props":{"url":format!("/api/attachments/{attachment_id}")},"children":[]}
  ])
  .to_string();
  let page = service::create_page(&worker, &create_input("WithDoc", PageType::Rich, &content))
    .await
    .expect("create");
  let row = search_row(&worker, &page.id).await.expect("row");
  assert_eq!(row.1, "plain prose\n\nzebra attachment words");

  // The attachment's words find the page through the LIKE index.
  let found = service::list_pages(
    &worker,
    &ListPagesOptions { search: Some("zebra".to_string()), ..Default::default() },
  )
  .await
  .expect("search");
  assert_eq!(titles(&found.pages), ["WithDoc"]);

  // Deleting the attachment row + reindex removes its words.
  exec_sql(&worker, format!("DELETE FROM attachments WHERE id = '{attachment_id}'")).await;
  let reindexed = service::reindex_pages_referencing_attachment(&worker, &attachment_id)
    .await
    .expect("reindex");
  assert_eq!(reindexed, 1);
  let row = search_row(&worker, &page.id).await.expect("row");
  assert_eq!(row.1, "plain prose");

  shutdown(worker).await;
}

// (14) Prune retention through the service: expired ops deleted,
// newest revision kept, shared revision survives.
#[tokio::test]
async fn prune_retention_service_pass() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(&worker, &create_input("Pruned", PageType::Rich, &rich_doc("one")))
    .await
    .expect("create");
  service::update_page(&worker, &page.id, &update_input(&rich_doc("two"), 1), None)
    .await
    .expect("update 1")
    .expect("updated");
  service::update_page(&worker, &page.id, &update_input(&rich_doc("three"), 2), None)
    .await
    .expect("update 2")
    .expect("updated");

  // Age the FIRST revision + its operation beyond the retention window.
  let revs = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
  assert_eq!(revs.len(), 2);
  let oldest_rev = revs[1].id.clone();
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET captured_at = '2020-01-01T00:00:00.000Z' WHERE id = '{oldest_rev}'"),
  )
  .await;
  exec_sql(
    &worker,
    "UPDATE operation_log SET created_at = '2020-01-01T00:00:00.000Z' WHERE before_revision_id = '".to_string()
      + &oldest_rev
      + "'",
  )
  .await;

  let result = service::prune_recovery_data(&worker).await.expect("prune");
  assert_eq!(result.operations_deleted, 1);
  // The aged revision is rn=2 (not newest) and past the cutoff, and its
  // only referencing operation expired first: it is deleted. The
  // newest revision always survives.
  assert_eq!(result.revisions_deleted, 1);
  let remaining = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
  assert_eq!(remaining.len(), 1);
  assert_eq!(remaining[0].id, revs[0].id);

  shutdown(worker).await;
}

// (15) Diagram extraction (pure): mirrors Bun's unit cases.
#[test]
fn diagram_extraction_pure_cases() {
  // Top-level bare-string block with id + language.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([
      {"type":"paragraph","content":[{"type":"text","text":"intro","styles":{}}]},
      {"type":"diagram","id":"d1","props":{"language":"plantuml"},"content":"@startuml\nA --> B\n@enduml"}
    ])
    .to_string(),
  )
  .expect("extract");
  assert_eq!(result.len(), 1);
  assert_eq!(result[0].index, 0);
  assert_eq!(result[0].block_id.as_deref(), Some("d1"));
  assert_eq!(result[0].language, VisualPageDiagramLanguage::Plantuml);
  assert_eq!(result[0].source, "@startuml\nA --> B\n@enduml");
  assert!(!result[0].truncated);

  // PlainContent[] joins with no separator, link nodes included.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([{
      "type":"diagram",
      "content":[
        {"type":"text","text":"graph TD\n  A","styles":{}},
        {"type":"text","text":" --> B","styles":{}},
        {"type":"link","href":"https://example.invalid","content":[{"type":"text","text":"!"}]}
      ]
    }])
    .to_string(),
  )
  .expect("extract join");
  assert_eq!(result[0].source, "graph TD\n  A --> B!");

  // Nested children + mindMap alias, addressed by index.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([{
      "type":"bulletListItem","content":[],
      "children":[
        {"type":"diagram","content":"first"},
        {"type":"mindMap","id":"m1","content":"second"}
      ]
    }])
    .to_string(),
  )
  .expect("extract nested");
  assert_eq!(result.len(), 2);
  assert_eq!(result[0].source, "first");
  assert_eq!(result[0].block_id, None);
  assert_eq!(result[1].index, 1);
  assert_eq!(result[1].block_id.as_deref(), Some("m1"));
  assert_eq!(result[1].source, "second");

  // Duplicate and missing ids are addressed by index only.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([
      {"type":"diagram","id":"dup","content":"one"},
      {"type":"diagram","id":"dup","content":"two"},
      {"type":"diagram","content":"three"}
    ])
    .to_string(),
  )
  .expect("extract dup ids");
  let addressed: Vec<(usize, Option<&str>, &str)> = result
    .iter()
    .map(|d| (d.index, d.block_id.as_deref(), d.source.as_str()))
    .collect();
  assert_eq!(addressed, [(0, Some("dup"), "one"), (1, Some("dup"), "two"), (2, None, "three")]);

  // Language normalization: bogus and non-string default to mermaid.
  let result = extract_diagrams(
    &PageType::Rich,
    &json!([
      {"type":"diagram","content":"a"},
      {"type":"diagram","props":{"language":"graphviz"},"content":"b"},
      {"type":"diagram","props":{"language":"bogus"},"content":"c"},
      {"type":"diagram","props":{"language":42},"content":"d"}
    ])
    .to_string(),
  )
  .expect("extract languages");
  let languages: Vec<VisualPageDiagramLanguage> = result.iter().map(|d| d.language).collect();
  assert_eq!(
    languages,
    [
      VisualPageDiagramLanguage::Mermaid,
      VisualPageDiagramLanguage::Graphviz,
      VisualPageDiagramLanguage::Mermaid,
      VisualPageDiagramLanguage::Mermaid
    ]
  );

  // Depth cap 64: at-cap found, beyond-cap omitted.
  fn nested_diagram(depth: usize, source: &str) -> Value {
    let mut block = json!({"type":"diagram","content":source});
    for _ in 1..depth {
      block = json!({"type":"paragraph","content":[],"children":[block]});
    }
    block
  }
  let at_cap = extract_diagrams(&PageType::Rich, &json!([nested_diagram(64, "deep")]).to_string())
    .expect("at cap");
  assert_eq!(at_cap.len(), 1);
  let beyond = extract_diagrams(&PageType::Rich, &json!([nested_diagram(65, "deep")]).to_string())
    .expect("beyond cap");
  assert!(beyond.is_empty());

  // 50-entry cap.
  let blocks: Vec<Value> = (0..55)
    .map(|i| json!({"type":"diagram","content":format!("source {i}")}))
    .collect();
  let result = extract_diagrams(&PageType::Rich, &json!(blocks).to_string()).expect("cap 50");
  assert_eq!(result.len(), 50);
  assert_eq!(result[49].source, "source 49");

  // Truncation at 100,000 UTF-16 units, flagged.
  let over = extract_diagrams(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"x".repeat(100_001)}]).to_string(),
  )
  .expect("truncated");
  assert!(over[0].truncated);
  assert_eq!(over[0].source.chars().count(), 100_000);
  let exact = extract_diagrams(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"x".repeat(100_000)}]).to_string(),
  )
  .expect("exact");
  assert!(!exact[0].truncated);

  // Empty rich content reads as no diagrams; malformed refuses.
  assert!(extract_diagrams(&PageType::Rich, "").expect("empty").is_empty());
  assert!(extract_diagrams(&PageType::Rich, "[]").expect("empty array").is_empty());
  assert!(matches!(
    extract_diagrams(&PageType::Rich, "not json"),
    Err(PageError::DiagramMalformed(_))
  ));
  assert!(matches!(
    extract_diagrams(&PageType::Rich, "{\"blocks\":[]}"),
    Err(PageError::DiagramMalformed(_))
  ));

  // A diagram-typed inline inside a table cell is NOT walked (cells
  // hold inline content, not blocks) — Bun parity.
  let table_doc = json!([{
    "type":"table",
    "content":{"type":"tableContent","rows":[{"cells":[{"type":"tableCell","props":{},"content":[{"type":"diagram","content":"cell source"}]}]}]},
    "children":[]
  }])
  .to_string();
  assert!(
    extract_diagrams(&PageType::Rich, &table_doc).expect("table").is_empty(),
    "table-cell diagrams must not be extracted"
  );

  // Diagram pages: v1 reads as one synthetic main entry; v2 per block.
  let v1 = extract_diagrams(
    &PageType::Diagram,
    &json!({"version":1,"type":"diagram","source":"graph TD\n A --> B"}).to_string(),
  )
  .expect("v1");
  assert_eq!(v1.len(), 1);
  assert_eq!(v1[0].block_id.as_deref(), Some("main"));
  assert_eq!(v1[0].source, "graph TD\n A --> B");
  let v2 = extract_diagrams(
    &PageType::Diagram,
    &json!({"version":2,"type":"diagram","blocks":[{"id":"a","source":"first"},{"id":"b","source":"second","language":"plantuml"}]})
      .to_string(),
  )
  .expect("v2");
  assert_eq!(v2.len(), 2);
  assert_eq!(v2[1].language, VisualPageDiagramLanguage::Plantuml);
  assert!(matches!(
    extract_diagrams(&PageType::Diagram, "garbage"),
    Err(PageError::DiagramMalformed(_))
  ));
  assert!(matches!(
    extract_diagrams(&PageType::Diagram, ""),
    Err(PageError::DiagramMalformed(_))
  ));

  // Other page types carry no diagrams.
  for ty in [PageType::Markdown, PageType::Html, PageType::Code, PageType::File, PageType::Render] {
    assert!(extract_diagrams(&ty, "anything").expect("other types").is_empty());
  }
}

#[test]
fn diagram_index_parsing() {
  assert_eq!(parse_diagram_index("0"), Some(0));
  assert_eq!(parse_diagram_index("1"), Some(1));
  assert_eq!(parse_diagram_index("49"), Some(49));
  for raw in ["0x10", "1e1", "  ", "-1", "1.5", "abc", "", " 1", "1 ", "+1"] {
    assert_eq!(parse_diagram_index(raw), None, "must refuse {raw:?}");
  }
  assert_eq!(
    parse_diagram_index("99999999999999999999"),
    Some(rtwiki_lib::features::pages::diagrams::MAX_SAFE_INTEGER)
  );
}

// (16) Targeted diagram edit (pure surgery + service composition).
#[test]
fn diagram_update_pure_cases() {
  // Bare-string content stays a string.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"old source"}]).to_string(),
    0,
    "new source",
    None,
  )
  .expect("update");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["content"], json!("new source"));

  // PlainContent[] becomes a single text node.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","content":[{"type":"text","text":"graph TD\n  A","styles":{}},{"type":"text","text":" --> B","styles":{}}]}])
      .to_string(),
    0,
    "graph LR\n  X --> Y",
    None,
  )
  .expect("update array");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(
    blocks[0]["content"],
    json!([{"type":"text","text":"graph LR\n  X --> Y","styles":{}}])
  );

  // Traversal index across nested diagrams; the rest is intact.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([
      {"type":"diagram","content":"first"},
      {"type":"bulletListItem","content":[],"children":[{"type":"diagram","content":"second"},{"type":"mindMap","content":"third"}]}
    ])
    .to_string(),
    2,
    "third updated",
    None,
  )
  .expect("update nested");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["content"], json!("first"));
  assert_eq!(blocks[1]["children"][0]["content"], json!("second"));
  assert_eq!(blocks[1]["children"][1]["content"], json!("third updated"));

  // Language set only when provided; other props preserved.
  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","props":{"language":"mermaid","backgroundColor":"red"},"content":"a"}]).to_string(),
    0,
    "b",
    Some(VisualPageDiagramLanguage::Plantuml),
  )
  .expect("update language");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["props"], json!({"language":"plantuml","backgroundColor":"red"}));

  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","props":{"language":"graphviz"},"content":"a"}]).to_string(),
    0,
    "b",
    None,
  )
  .expect("update keep language");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["props"], json!({"language":"graphviz"}));

  let updated = update_diagram_source(
    &PageType::Rich,
    &json!([{"type":"diagram","content":"a"}]).to_string(),
    0,
    "b",
    Some(VisualPageDiagramLanguage::Graphviz),
  )
  .expect("update create props");
  let blocks: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(blocks[0]["props"], json!({"language":"graphviz"}));

  // Not-found vs malformed are distinct.
  let stored = json!([{"type":"diagram","content":"a"}]).to_string();
  assert!(matches!(
    update_diagram_source(&PageType::Rich, &stored, 1, "b", None),
    Err(PageError::DiagramNotFound)
  ));
  assert!(matches!(
    update_diagram_source(&PageType::Rich, "", 0, "b", None),
    Err(PageError::DiagramNotFound)
  ));
  assert!(matches!(
    update_diagram_source(&PageType::Markdown, "anything", 0, "b", None),
    Err(PageError::DiagramNotFound)
  ));
  assert!(matches!(
    update_diagram_source(&PageType::Rich, "not json", 0, "b", None),
    Err(PageError::DiagramMalformed(_))
  ));

  // Diagram pages: v2 entry update + v1 rewritten as v2.
  let updated = update_diagram_source(
    &PageType::Diagram,
    &json!({"version":2,"type":"diagram","blocks":[{"id":"a","source":"first"},{"id":"b","source":"second","language":"graphviz"}]})
      .to_string(),
    1,
    "second updated",
    Some(VisualPageDiagramLanguage::Plantuml),
  )
  .expect("update v2");
  let parsed: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(parsed["version"], json!(2));
  assert_eq!(parsed["blocks"][0]["source"], json!("first"));
  assert_eq!(parsed["blocks"][1]["source"], json!("second updated"));
  assert_eq!(parsed["blocks"][1]["language"], json!("plantuml"));

  let updated = update_diagram_source(
    &PageType::Diagram,
    &json!({"version":1,"type":"diagram","source":"graph TD\n A --> B"}).to_string(),
    0,
    "graph LR\n X --> Y",
    None,
  )
  .expect("update v1");
  let parsed: Value = serde_json::from_str(&updated).expect("parse");
  assert_eq!(
    parsed,
    json!({"version":2,"type":"diagram","blocks":[{"id":"main","source":"graph LR\n X --> Y"}]})
  );
  assert!(matches!(
    update_diagram_source(&PageType::Diagram, "garbage", 0, "b", None),
    Err(PageError::DiagramMalformed(_))
  ));
  assert!(matches!(
    update_diagram_source(
      &PageType::Diagram,
      &json!({"version":1,"type":"diagram","source":"a"}).to_string(),
      1,
      "b",
      None
    ),
    Err(PageError::DiagramNotFound)
  ));
}

#[tokio::test]
async fn diagram_edit_service_composition() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let content = json!([
    {"type":"diagram","id":"d1","props":{"language":"plantuml","backgroundColor":"red"},"content":"@startuml\nA --> B"},
    {"type":"bulletListItem","content":[],"children":[{"type":"diagram","content":[{"type":"text","text":"graph TD\n  X","styles":{}},{"type":"text","text":" --> Y","styles":{}}]}]}
  ])
  .to_string();
  let page = service::create_page(&worker, &create_input("DiagSvc", PageType::Rich, &content))
    .await
    .expect("create");

  let updated = service::edit_diagram_source(
    &worker,
    &page.id,
    1,
    "graph LR\n  P --> Q",
    Some(VisualPageDiagramLanguage::Graphviz),
    page.version,
  )
  .await
  .expect("edit");
  assert_eq!(updated.version, page.version + 1);
  let blocks: Value = serde_json::from_str(&updated.content).expect("parse");
  // Untouched block keeps its form and props exactly.
  assert_eq!(blocks[0]["content"], json!("@startuml\nA --> B"));
  assert_eq!(blocks[0]["props"], json!({"language":"plantuml","backgroundColor":"red"}));
  // Edited block: single text node + new language.
  assert_eq!(
    blocks[1]["children"][0]["content"],
    json!([{"type":"text","text":"graph LR\n  P --> Q","styles":{}}])
  );
  assert_eq!(blocks[1]["children"][0]["props"], json!({"language":"graphviz"}));

  // The pre-edit snapshot is the newest revision.
  let revs = service::list_page_revisions(&worker, &page.id, None).await.expect("revs");
  assert_eq!(revs[0].content, content);

  // Unknown page: not-found before the index is examined.
  let err = service::edit_diagram_source(&worker, &pid(999), 0, "x", None, 1)
    .await
    .expect_err("missing page");
  assert!(matches!(err, PageError::NotFound(_)), "got {err:?}");

  // Out-of-range index on a real page: DiagramNotFound.
  let err = service::edit_diagram_source(&worker, &page.id, 99, "x", None, updated.version)
    .await
    .expect_err("out of range");
  assert!(matches!(err, PageError::DiagramNotFound), "got {err:?}");

  // The 50-entry cap binds the edit path too: index 49 editable, 50 not.
  let many: Vec<Value> = (0..51)
    .map(|i| json!({"type":"diagram","content":format!("source {i}")}))
    .collect();
  let many_page = service::create_page(
    &worker,
    &create_input("Many", PageType::Rich, &json!(many).to_string()),
  )
  .await
  .expect("create many");
  let edited = service::edit_diagram_source(&worker, &many_page.id, 49, "source 49 updated", None, many_page.version)
    .await
    .expect("edit 49");
  let blocks: Value = serde_json::from_str(&edited.content).expect("parse");
  assert_eq!(blocks[49]["content"], json!("source 49 updated"));
  assert_eq!(blocks[50]["content"], json!("source 50"), "the 51st block is untouched");
  let err = service::edit_diagram_source(&worker, &many_page.id, 50, "nope", None, edited.version)
    .await
    .expect_err("index 50 must not resolve");
  assert!(matches!(err, PageError::DiagramNotFound), "got {err:?}");

  // Source cap counts code points, matching the route/Zod cap:
  // 100000 astral characters (200000 UTF-16 units) pass, 100001 refuse.
  let astral_at_cap = "\u{1F600}".repeat(100_000);
  let edited = service::edit_diagram_source(&worker, &page.id, 0, &astral_at_cap, None, updated.version)
    .await
    .expect("100000 astral code points must pass the service cap");
  let astral_over_cap = "\u{1F600}".repeat(100_001);
  let err = service::edit_diagram_source(&worker, &page.id, 0, &astral_over_cap, None, edited.version)
    .await
    .expect_err("100001 code points must refuse");
  assert!(matches!(err, PageError::Validation(_)), "got {err:?}");

  shutdown(worker).await;
}

// (17) Per-type create/update validation (starter documents, strict
// update, exact Bun messages for the probed cases).
#[tokio::test]
async fn per_type_validation_and_starters() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // HTML: empty create becomes the canonical empty document.
  let html = service::create_page(&worker, &create_input("H", PageType::Html, "")).await.expect("html starter");
  let parsed = service::parse_html_content(&html.content).expect("starter parses");
  assert!(parsed.js_enabled);
  assert!(parsed.html.contains("<!DOCTYPE html>"));

  // HTML: wrong version and unknown keys carry Zod's exact messages.
  let err = service::create_page(
    &worker,
    &create_input("H2", PageType::Html, "{\"version\":2,\"html\":\"\",\"jsEnabled\":false}"),
  )
  .await
  .expect_err("wrong version");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Invalid input: expected 3"),
    "got {err:?}"
  );
  let err = service::create_page(
    &worker,
    &create_input("H3", PageType::Html, "{\"version\":3,\"html\":\"\",\"jsEnabled\":false,\"schemaVersion\":1}"),
  )
  .await
  .expect_err("unknown key");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Unrecognized key: \"schemaVersion\""),
    "got {err:?}"
  );
  let err = service::create_page(&worker, &create_input("H4", PageType::Html, "<div>not json</div>"))
    .await
    .expect_err("malformed html");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "HTML page content must be canonical JSON."),
    "got {err:?}"
  );

  // Rich: empty stored verbatim on create; invalid refused; empty
  // update refused with Bun's exact message.
  let rich = service::create_page(&worker, &create_input("R", PageType::Rich, "")).await.expect("rich empty");
  assert_eq!(rich.content, "");
  let err = service::create_page(&worker, &create_input("R2", PageType::Rich, "<raw>"))
    .await
    .expect_err("invalid rich");
  assert!(matches!(err, PageError::PageValidation(_)), "got {err:?}");
  let rich2 = service::create_page(&worker, &create_input("R3", PageType::Rich, &rich_doc("ok"))).await.expect("rich ok");
  let err = service::update_page(&worker, &rich2.id, &update_input("", rich2.version), None)
    .await
    .expect_err("empty rich update");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Rich Note content cannot be empty."),
    "got {err:?}"
  );

  // Markdown: starter on empty create; over-length update names the limit.
  let md = service::create_page(&worker, &create_input("M", PageType::Markdown, "")).await.expect("md starter");
  assert!(service::parse_markdown_page_content(&md.content).expect("md parses").starts_with("# Topic Title"));
  let too_long = service::serialize_markdown_content(&"x".repeat(100_001));
  let err = service::update_page(&worker, &md.id, &update_input(&too_long, md.version), None)
    .await
    .expect_err("over-length markdown");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m.contains("100,000 character limit")),
    "got {err:?}"
  );

  // Code / Render starters.
  let code = service::create_page(&worker, &create_input("C", PageType::Code, "")).await.expect("code starter");
  let parsed_code = service::parse_code_content(&code.content).expect("code parses");
  assert_eq!(parsed_code.language, "plaintext");
  let render = service::create_page(&worker, &create_input("Rn", PageType::Render, "")).await.expect("render starter");
  let parsed_render = service::parse_render_content(&render.content).expect("render parses");
  assert_eq!(parsed_render.language, "jsx");
  assert!(parsed_render.enabled);
  assert_eq!(parsed_render.mode, "component");

  // Diagram starter: v2 with the synthetic main block.
  let diagram = service::create_page(&worker, &create_input("D", PageType::Diagram, "")).await.expect("diagram starter");
  let entries = extract_diagrams(&PageType::Diagram, &diagram.content).expect("extract starter");
  assert_eq!(entries.len(), 1);
  assert_eq!(entries[0].block_id.as_deref(), Some("main"));
  assert_eq!(entries[0].source, "graph TD\n    A[Start] --> B[End]");

  // File: empty means "not uploaded yet"; malformed refused.
  let file = service::create_page(&worker, &create_input("F", PageType::File, "")).await.expect("file empty");
  assert_eq!(file.content, "");
  let err = service::create_page(&worker, &create_input("F2", PageType::File, "not json"))
    .await
    .expect_err("malformed file");
  assert!(
    matches!(&err, PageError::PageValidation(m) if m == "Document content must be canonical JSON."),
    "got {err:?}"
  );

  shutdown(worker).await;
}

// (18) Soft-delete promotion + restore through the service, incl.
// link index removal and recovery.
#[tokio::test]
async fn soft_delete_promotion_and_restore_service() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(&worker, &create_input("Target", PageType::Rich, &rich_doc("t"))).await.expect("target");
  let mk = |title: &str, parent: Option<String>, content: String| {
    let mut input = create_input(title, PageType::Rich, &content);
    input.parent_id = parent;
    input
  };
  let g = service::create_page(&worker, &mk("G", None, rich_doc("g"))).await.expect("G");
  let p = service::create_page(&worker, &mk("P", Some(g.id.clone()), rich_link_doc(&target.id, "see ", "target"))).await.expect("P");
  let s = service::create_page(&worker, &mk("S", Some(g.id.clone()), rich_doc("s"))).await.expect("S");
  let c1 = service::create_page(&worker, &mk("C1", Some(p.id.clone()), rich_doc("c1"))).await.expect("C1");
  let c2 = service::create_page(&worker, &mk("C2", Some(p.id.clone()), rich_doc("c2"))).await.expect("C2");

  assert_eq!(service::list_backlinks(&worker, &target.id).await.expect("backlinks").len(), 1);

  assert!(service::soft_delete_page(&worker, &p.id, None).await.expect("trash P"));
  // Children promoted to G at P's former position, order preserved.
  let children = repo::list_child_refs(&worker, Some(&g.id)).await.expect("G children");
  let order: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [c1.id.as_str(), c2.id.as_str(), s.id.as_str()]);
  // Outgoing links die with the source; search row removed.
  assert!(service::list_backlinks(&worker, &target.id).await.expect("backlinks").is_empty());
  assert!(search_row(&worker, &p.id).await.is_none());

  // Normal trash restore resolves the newest pre-delete snapshot.
  let revision_id = service::latest_pre_delete_revision_id(&worker, &p.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let restored = service::restore_page(
    &worker,
    &p.id,
    &ServiceRestorePageInput { revision_id: Some(revision_id), actor: None, require_trashed: true },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.parent_id, Some(g.id.clone()));
  assert_eq!(restored.position, 0);
  let children = repo::list_child_refs(&worker, Some(&p.id)).await.expect("P children");
  let order: Vec<&str> = children.iter().map(|c| c.id.as_str()).collect();
  assert_eq!(order, [c1.id.as_str(), c2.id.as_str()]);
  assert_eq!(service::list_backlinks(&worker, &target.id).await.expect("backlinks").len(), 1);
  assert!(search_row(&worker, &p.id).await.is_some());

  // The restore logged page.revision.restore with a before_restore capture.
  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert_eq!(ops[0].operation_kind, OperationKind::PageRevisionRestore);
  let revs = service::list_page_revisions(&worker, &p.id, None).await.expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeRestore);

  shutdown(worker).await;
}

// (19) Legacy (pre-015) trash restore through the service fallback.
#[tokio::test]
async fn legacy_trash_restore_service() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let id = pid(950);
  let content = rich_doc("LEGACY_TRASH_NEEDLE");
  exec_sql(
    &worker,
    format!(
      "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version)
       VALUES ('{id}', 'Legacy page', '{}', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 1)",
      content.replace('\'', "''")
    ),
  )
  .await;

  let restored = service::restore_page(
    &worker,
    &id,
    &ServiceRestorePageInput { revision_id: None, actor: None, require_trashed: true },
  )
  .await
  .expect("legacy restore")
  .expect("restored");
  assert_eq!(restored.deleted_at, None);
  assert_eq!(restored.created_at, "2026-01-01T00:00:00.000Z");
  assert_eq!(restored.content, content);
  // Search row recreated from the stored content.
  let found = service::list_pages(
    &worker,
    &ListPagesOptions { search: Some("LEGACY_TRASH_NEEDLE".to_string()), ..Default::default() },
  )
  .await
  .expect("search");
  assert_eq!(found.pages.len(), 1);
  // Legacy restore logs page.restore (no revision).
  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert_eq!(ops[0].operation_kind, OperationKind::PageRestore);
  // The undo capture reuses the same extraction as the restore itself.
  let revs = service::list_page_revisions(&worker, &id, None).await.expect("revs");
  assert_eq!(revs[0].capture_kind, RevisionCaptureKind::BeforeRestore);
  assert_eq!(
    revs[0].search_content.as_deref(),
    Some(
      rtwiki_lib::features::pages::search::extract_searchable_content(&PageType::Rich, &content)
        .as_str()
    )
  );

  shutdown(worker).await;
}

// (20) Duplicate through the service: search recomputed, links copied
// for rich pages, flags cleared (repo rules exercised end-to-end).
#[tokio::test]
async fn duplicate_service_end_to_end() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let target = service::create_page(&worker, &create_input("Target", PageType::Rich, &rich_doc("t"))).await.expect("target");
  let mut input = create_input("Source", PageType::Rich, &rich_link_doc(&target.id, "see ", "target"));
  input.is_template = Some(true);
  input.icon = Some(NoteIcon::Rocket);
  let source = service::create_page(&worker, &input).await.expect("source");

  let copy = service::duplicate_page(&worker, &source.id).await.expect("duplicate").expect("copy");
  assert_eq!(copy.title, "Source - Copy");
  assert!(!copy.is_template, "flags are not cloned");
  assert_eq!(copy.icon, Some(NoteIcon::Rocket));
  let targets = repo::list_outgoing_link_targets(&worker, &copy.id).await.expect("targets");
  assert_eq!(targets, [target.id.clone()]);
  assert!(search_row(&worker, &copy.id).await.is_some());

  let missing = service::duplicate_page(&worker, &pid(999)).await.expect("duplicate missing");
  assert!(missing.is_none());

  shutdown(worker).await;
}

// (21) Identity overwrite rule: a normal trash restore keeps the
// row's current identity; an explicit revision restore overwrites it
// with the snapshot's values.
#[tokio::test]
async fn restore_identity_overwrite_rule() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mut input = create_input("Ident", PageType::Rich, &rich_doc("x"));
  input.icon = Some(NoteIcon::Star);
  let page = service::create_page(&worker, &input).await.expect("create");
  // Change icon to rocket (revision captures star), then trash
  // (pre-delete snapshot captures rocket).
  service::update_page(
    &worker,
    &page.id,
    &UpdatePageInput {
      title: None,
      content: None,
      version: 1,
      icon: Some(Some(NoteIcon::Rocket)),
      color: None,
      is_template: None,
      is_snippet: None,
    },
    None,
  )
  .await
  .expect("icon update")
  .expect("updated");
  service::soft_delete_page(&worker, &page.id, None).await.expect("trash");

  // Simulate the row's identity diverging while trashed.
  exec_sql(&worker, format!("UPDATE pages SET icon = 'note' WHERE id = '{}'", page.id)).await;

  // Normal trash restore (require_trashed): identity NOT overwritten.
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let restored = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput { revision_id: Some(revision_id), actor: None, require_trashed: true },
  )
  .await
  .expect("normal restore")
  .expect("restored");
  assert_eq!(restored.icon, Some(NoteIcon::Note), "normal restore keeps the row identity");

  // Trash again (snapshot captures 'note'), diverge the row to star,
  // then an explicit revision restore overwrites back to 'note'.
  service::soft_delete_page(&worker, &page.id, None).await.expect("trash again");
  exec_sql(&worker, format!("UPDATE pages SET icon = 'star' WHERE id = '{}'", page.id)).await;
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let restored = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput { revision_id: Some(revision_id), actor: None, require_trashed: false },
  )
  .await
  .expect("explicit restore")
  .expect("restored");
  assert_eq!(restored.icon, Some(NoteIcon::Note), "explicit restore overwrites identity from the snapshot");

  shutdown(worker).await;
}

// (22) Audit FIX 1 at the service layer: JSON null clears identity,
// omitted leaves it untouched, a value sets it — for icon and colour
// independently. Inputs are deserialized from JSON so the double-option
// deserializer is exercised end to end.
#[tokio::test]
async fn update_icon_color_null_clears_omitted_leaves_value_sets() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mut input = create_input("Ident", PageType::Rich, &rich_doc("x"));
  input.icon = Some(NoteIcon::Star);
  input.color = Some(NoteColor::Teal);
  let page = service::create_page(&worker, &input).await.expect("create");

  // Omitted identity + a title change: identity untouched.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":1,"title":"Renamed"}"#).expect("omitted parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("omitted update")
    .expect("updated");
  assert_eq!(after.title, "Renamed");
  assert_eq!(after.icon, Some(NoteIcon::Star), "omitted icon leaves it untouched");
  assert_eq!(after.color, Some(NoteColor::Teal), "omitted colour leaves it untouched");
  assert_eq!(after.version, 2);

  // JSON null clears the icon only.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":2,"icon":null}"#).expect("null icon parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("null update")
    .expect("updated");
  assert_eq!(after.icon, None, "JSON null clears the icon");
  assert_eq!(after.color, Some(NoteColor::Teal), "colour untouched");
  assert_eq!(after.version, 3);

  // A value sets the icon; JSON null clears the colour.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":3,"icon":"rocket","color":null}"#)
      .expect("set/clear parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("set/clear update")
    .expect("updated");
  assert_eq!(after.icon, Some(NoteIcon::Rocket));
  assert_eq!(after.color, None, "JSON null clears the colour");
  assert_eq!(after.version, 4);

  // A colour value sets it; the icon stays as set.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":4,"color":"red"}"#).expect("colour value parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("colour update")
    .expect("updated");
  assert_eq!(after.icon, Some(NoteIcon::Rocket));
  assert_eq!(after.color, Some(NoteColor::Red));
  assert_eq!(after.version, 5);

  shutdown(worker).await;
}

fn rich_attachment_doc(attachment_id: &str, text: &str) -> String {
  // Bun's `richAttachment` fixture shape verbatim (recovery-fixtures.ts).
  json!([{
    "type": "paragraph",
    "content": [
      {"type": "text", "text": text, "styles": {}},
      {"type": "text", "text": format!("/api/attachments/{attachment_id}"), "styles": {}}
    ]
  }])
  .to_string()
}

async fn trash_attachment(worker: &DbWorker, attachment_id: &str) {
  // Bun's `DELETE /api/attachments/:id` soft-deletes the row.
  exec_sql(
    worker,
    format!(
      "UPDATE attachments SET deleted_at = '2026-01-01T00:00:00.000Z' WHERE id = '{attachment_id}'"
    ),
  )
  .await;
}

async fn search_total(worker: &DbWorker, needle: &str) -> i64 {
  service::list_pages(
    worker,
    &ListPagesOptions { search: Some(needle.to_string()), ..Default::default() },
  )
  .await
  .expect("search")
  .total
}

// (23) Audit (a): a trashed attachment's text must not be resurrected by
// restoring a trashed page or by undoing a living page to a revision
// that still references it. Mirrors Bun's
// recovery-page-restore.test.ts "does not resurrect a trashed
// attachment's text ..." cases (both), including the immutable-snapshot
// assertions.
#[tokio::test]
async fn trashed_attachment_text_not_resurrected_on_restore_or_undo() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  // --- Restoring a trashed page ---
  let needle = "TRASHED_DOC_RESTORE_5B2A";
  let attachment_id = pid(920);
  seed_attachment(&worker, &attachment_id, needle, "doc.txt").await;
  let page = service::create_page(
    &worker,
    &create_input("With trashed doc", PageType::Rich, &rich_attachment_doc(&attachment_id, "document follows")),
  )
  .await
  .expect("create");
  assert_eq!(search_total(&worker, needle).await, 1);

  // Trash the page: its pre-delete revision still holds the attachment text.
  service::soft_delete_page(&worker, &page.id, None).await.expect("trash page");
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  let snapshot_search = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.id == revision_id)
    .and_then(|r| r.search_content)
    .expect("snapshot search content");
  assert!(snapshot_search.contains(needle), "snapshot holds the text: {snapshot_search}");

  // Trash the attachment: its text stops being findable everywhere.
  trash_attachment(&worker, &attachment_id).await;
  assert_eq!(search_total(&worker, needle).await, 0);

  // Restoring recomputes search text under CURRENT attachment visibility.
  let restored = service::restore_page(
    &worker,
    &page.id,
    &ServiceRestorePageInput { revision_id: Some(revision_id.clone()), actor: None, require_trashed: true },
  )
  .await
  .expect("restore")
  .expect("restored");
  assert_eq!(restored.id, page.id);
  let row = search_row(&worker, &page.id).await.expect("search row after restore");
  assert!(!row.1.contains(needle), "restored search must not resurrect trashed text: {}", row.1);
  assert_eq!(search_total(&worker, needle).await, 0);

  // The immutable snapshot is untouched.
  let after_search = service::list_page_revisions(&worker, &page.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.id == revision_id)
    .and_then(|r| r.search_content)
    .expect("snapshot search content after");
  assert_eq!(after_search, snapshot_search);

  // --- Undoing a living page ---
  let needle2 = "LIVING_UNDO_TRASHED_DOC_7E4C";
  let attachment2_id = pid(921);
  seed_attachment(&worker, &attachment2_id, needle2, "doc2.txt").await;
  let with_doc = rich_attachment_doc(&attachment2_id, "document follows");
  let living = service::create_page(
    &worker,
    &create_input("Living", PageType::Rich, &with_doc),
  )
  .await
  .expect("create living");
  assert_eq!(search_total(&worker, needle2).await, 1);

  // Move the living page off the attachment; the before-update revision
  // keeps the old content and its extracted text.
  service::update_page(
    &worker,
    &living.id,
    &update_input(&rich_doc("document removed"), living.version),
    None,
  )
  .await
  .expect("move off attachment")
  .expect("updated");
  let before_update = service::list_page_revisions(&worker, &living.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.capture_kind == RevisionCaptureKind::BeforeUpdate)
    .expect("before-update revision");
  assert!(before_update.content.contains(&format!("/api/attachments/{attachment2_id}")));
  let snapshot2_search = before_update.search_content.clone().expect("snapshot search");
  assert!(snapshot2_search.contains(needle2));

  // Trash the attachment while the page is living and no longer references it.
  trash_attachment(&worker, &attachment2_id).await;

  // Undo to the revision that still references the now-trashed attachment.
  let undone = service::restore_page(
    &worker,
    &living.id,
    &ServiceRestorePageInput {
      revision_id: Some(before_update.id.clone()),
      actor: None,
      require_trashed: false,
    },
  )
  .await
  .expect("undo")
  .expect("undone");
  assert_eq!(undone.content, with_doc);
  let row = search_row(&worker, &living.id).await.expect("search row after undo");
  assert!(!row.1.contains(needle2), "undo must not resurrect trashed text: {}", row.1);
  assert_eq!(search_total(&worker, needle2).await, 0);

  // The immutable snapshot is untouched.
  let after2_search = service::list_page_revisions(&worker, &living.id, None)
    .await
    .expect("revisions")
    .into_iter()
    .find(|r| r.id == before_update.id)
    .and_then(|r| r.search_content)
    .expect("snapshot search after undo");
  assert_eq!(after2_search, snapshot2_search);

  shutdown(worker).await;
}

// (24) Audit (b): batch restore of a child whose parent stays trashed
// restores the child to the root, exactly like the single restore
// (Bun pages-batch-restore.test.ts "restores a child whose parent stays
// trashed to the root").
#[tokio::test]
async fn batch_restore_child_whose_parent_stays_trashed_restores_to_root() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let parent = service::create_page(&worker, &create_input("BR Orphan Parent", PageType::Rich, "[]"))
    .await
    .expect("parent");
  let mut child_in = create_input("BR Orphan Child", PageType::Rich, "[]");
  child_in.parent_id = Some(parent.id.clone());
  let child = service::create_page(&worker, &child_in).await.expect("child");

  let trashed = service::soft_delete_pages(&worker, &[parent.id.clone(), child.id.clone()], None)
    .await
    .expect("batch trash");
  assert_eq!(trashed.len(), 2);

  // Only the child is requested: its recorded parent is still trashed,
  // so the root fallback applies.
  let restored = service::restore_pages(&worker, &[child.id.clone()], None)
    .await
    .expect("batch restore child only");
  assert_eq!(restored, [child.id.clone()]);
  let child_after = service::get_page(&worker, &child.id).await.expect("get child").expect("child living");
  assert_eq!(child_after.parent_id, None, "child restores to the root");
  assert!(service::get_page(&worker, &parent.id).await.expect("get parent").is_none(), "parent stays trashed");

  shutdown(worker).await;
}

// (25) Audit (c): moving a page to its current position is a valid
// idempotent operation (Bun page-hierarchy.test.ts). Bun asserts the
// destination sibling order; the Rust port additionally asserts the
// version/structure_version are unchanged, which is Bun's behaviour
// (same-parent reindex writes only rows whose position changes, and
// the version bump is parent-change-only).
#[tokio::test]
async fn move_to_current_position_is_idempotent() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let a = service::create_page(&worker, &create_input("A", PageType::Rich, "")).await.expect("A");
  let b = service::create_page(&worker, &create_input("B", PageType::Rich, "")).await.expect("B");
  let before = service::get_page(&worker, &b.id).await.expect("get B").expect("B exists");
  assert_eq!(before.position, 1);

  let result = service::move_page(&worker, &b.id, None, 1).await.expect("move to current position");
  let order: Vec<&str> = result.destination_siblings.iter().map(|s| s.id.as_str()).collect();
  assert_eq!(order, [a.id.as_str(), b.id.as_str()]);
  assert_eq!(result.page.version, before.version, "no version change for a no-op move");
  assert_eq!(
    result.page.structure_version, before.structure_version,
    "no structure_version change for a no-op move"
  );

  let after = service::get_page(&worker, &b.id).await.expect("get B after").expect("B exists");
  assert_eq!(after.version, before.version);
  assert_eq!(after.structure_version, before.structure_version);
  assert_eq!(after.position, 1);

  shutdown(worker).await;
}

// (26) Audit (d): a depth-65 diagram is omitted on read but the edit
// path answers malformed (422-class) and leaves the stored content
// unchanged (Bun diagram-extraction.test.ts depth-cap case). Depth 64
// stays reachable and editable.
#[tokio::test]
async fn depth65_diagram_read_omits_edit_is_malformed() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  fn nested_diagram(depth: usize, source: &str) -> Value {
    let mut block = json!({"type":"diagram","content":source});
    for _ in 1..depth {
      block = json!({"type":"paragraph","content":[],"children":[block]});
    }
    block
  }

  // Depth 64: read finds it, edit succeeds.
  let at_cap_content = json!([nested_diagram(64, "at-cap source")]).to_string();
  let at_cap = service::create_page(&worker, &create_input("AtCap", PageType::Rich, &at_cap_content))
    .await
    .expect("create depth-64 page");
  let listed = extract_diagrams(&PageType::Rich, &at_cap.content).expect("extract depth-64");
  assert_eq!(listed.len(), 1);
  assert_eq!(listed[0].source, "at-cap source");
  let edited = service::edit_diagram_source(&worker, &at_cap.id, 0, "at-cap updated", None, at_cap.version)
    .await
    .expect("edit depth-64");
  assert_eq!(edited.version, at_cap.version + 1);

  // Depth 65: stored directly (creation validation rejects it, as in Bun).
  let beyond = service::create_page(&worker, &create_input("Beyond", PageType::Rich, "[]"))
    .await
    .expect("create shell page");
  let beyond_content = json!([nested_diagram(65, "beyond-cap source")]).to_string();
  exec_sql(
    &worker,
    format!(
      "UPDATE pages SET content = '{}' WHERE id = '{}'",
      beyond_content.replace('\'', "''"),
      beyond.id
    ),
  )
  .await;
  let stored = service::get_page(&worker, &beyond.id).await.expect("get").expect("exists");
  assert_eq!(stored.content, beyond_content);

  // Read omits it.
  let listed = extract_diagrams(&PageType::Rich, &stored.content).expect("extract depth-65");
  assert!(listed.is_empty(), "depth-65 diagram must be omitted on read");

  // Edit is malformed (422-class), pure and service paths alike, and
  // the stored content/version are unchanged.
  assert!(matches!(
    update_diagram_source(&PageType::Rich, &beyond_content, 0, "edited", None),
    Err(PageError::DiagramMalformed(_))
  ));
  let err = service::edit_diagram_source(&worker, &beyond.id, 0, "edited", None, stored.version)
    .await
    .expect_err("depth-65 edit must be malformed");
  assert!(matches!(err, PageError::DiagramMalformed(_)), "got {err:?}");
  let after = service::get_page(&worker, &beyond.id).await.expect("get after").expect("exists");
  assert_eq!(after.content, beyond_content, "failed edit leaves stored content unchanged");
  assert_eq!(after.version, stored.version);

  shutdown(worker).await;
}

// (27) Audit (e): batch restore of an aged (expired) snapshot does NOT
// answer 410 — `findLatestPreDeleteRevision` excludes expired
// snapshots, so the batch falls back to the legacy restore. Contrast
// the single explicit-revision restore, which 410s (test (9) above).
#[tokio::test]
async fn batch_restore_aged_snapshot_falls_back_to_legacy_not_410() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let page = service::create_page(&worker, &create_input("Aged", PageType::Rich, &rich_doc("aged body")))
    .await
    .expect("create");
  service::soft_delete_page(&worker, &page.id, None).await.expect("trash");
  let revision_id = service::latest_pre_delete_revision_id(&worker, &page.id)
    .await
    .expect("latest")
    .expect("snapshot");
  exec_sql(
    &worker,
    format!("UPDATE page_revisions SET captured_at = '2020-01-01T00:00:00.000Z' WHERE id = '{revision_id}'"),
  )
  .await;
  // The aged snapshot is no longer eligible as a pre-delete snapshot.
  assert!(
    service::latest_pre_delete_revision_id(&worker, &page.id).await.expect("latest after aging").is_none(),
    "aged snapshot must be excluded by the latest-snapshot filter"
  );

  let restored = service::restore_pages(&worker, &[page.id.clone()], None)
    .await
    .expect("batch restore of an aged snapshot must not 410");
  assert_eq!(restored, [page.id.clone()]);
  let after = service::get_page(&worker, &page.id).await.expect("get").expect("restored living");
  assert_eq!(after.content, rich_doc("aged body"), "legacy restore keeps the stored row content");
  assert_eq!(after.deleted_at, None);

  // Legacy fallback logs page.restore, not page.revision.restore.
  let ops = service::list_recovery_operations(&worker, 10).await.expect("ops");
  assert!(
    ops.iter().any(|o| o.target_page_id.as_deref() == Some(page.id.as_str())
      && o.operation_kind == OperationKind::PageRestore),
    "legacy batch restore must log page.restore: {ops:?}"
  );
  assert!(
    !ops.iter().any(|o| o.target_page_id.as_deref() == Some(page.id.as_str())
      && o.operation_kind == OperationKind::PageRevisionRestore),
    "aged batch restore must not log a revision restore"
  );

  shutdown(worker).await;
}

// (28) Audit (f): backlink counting chunks at 500 bound variables —
// 501 target ids must all be counted, including the one past the
// chunk boundary. Seeded by direct SQL for speed.
#[tokio::test]
async fn count_backlinks_by_target_over_500_ids_chunks_correctly() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let ids: Vec<String> = (0..501).map(|i| pid(1000 + i)).collect();
  let source_id = pid(2000);
  let source2_id = pid(2001);
  let trashed_source_id = pid(2002);

  let mut sql = String::new();
  for (id, deleted) in [
    (&source_id, "NULL"),
    (&source2_id, "NULL"),
    (&trashed_source_id, "'2026-01-01T00:00:00.000Z'"),
  ] {
    sql.push_str(&format!(
      "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version) \
       VALUES ('{id}', 'Src', '[]', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', {deleted}, 1);"
    ));
  }
  for target in &ids {
    sql.push_str(&format!("INSERT INTO page_links (source_id, target_id) VALUES ('{source_id}', '{target}');"));
  }
  // Second living source links the first and the 501st target (the
  // latter sits alone in the second 500-id chunk).
  sql.push_str(&format!("INSERT INTO page_links (source_id, target_id) VALUES ('{source2_id}', '{}');", ids[0]));
  sql.push_str(&format!("INSERT INTO page_links (source_id, target_id) VALUES ('{source2_id}', '{}');", ids[500]));
  // A trashed source linking the first target must not count.
  sql.push_str(&format!("INSERT INTO page_links (source_id, target_id) VALUES ('{trashed_source_id}', '{}');", ids[0]));
  exec_sql(&worker, sql).await;

  let counts = repo::count_backlinks_by_target(&worker, &ids).await.expect("counts");
  assert_eq!(counts.len(), 501, "every target has at least one living backlink");
  assert_eq!(counts.get(&ids[0]), Some(&2), "first target: two living sources, trashed source excluded");
  assert_eq!(counts.get(&ids[500]), Some(&2), "501st target (second chunk): two living sources");
  assert_eq!(counts.get(&ids[250]), Some(&1));
  assert_eq!(counts.get(&ids[499]), Some(&1), "last target of the first chunk");
  let total: i64 = counts.values().sum();
  assert_eq!(total, 503, "501 + 2 extra living links");

  shutdown(worker).await;
}

// (29) Golden fixture (audit amendment): the Rust service must produce
// the same getPage / listPages / listRevisions / listRecoveryOperations
// responses as the production Bun service for the same deterministic
// set. The fixture (`fixtures/bun_page_responses.json`) was generated
// 2026-12-16 by a temp Bun script outside the repo
// (`D:\Coding\OpenCode\user\tmp\opencode\gen-bun-page-responses.ts`,
// run with `bun run` from the repo root): fresh temp DB, fixed-UUID
// creates through Bun's `createPageCore` in one transaction, one
// `updatePage`, then the four dumps. Normalization is identical on
// both sides: createdAt/updatedAt/capturedAt -> "<timestamp>",
// revision id -> "<revision-id>", operation id -> "<operation-id>"
// (and its before/after revision ids -> "<revision-id>" when
// non-null), listPages pages sorted by id (list order is
// updated_at DESC, which timestamp normalization makes volatile).
// Do not hand-edit the fixture to hide a diff: a failure here is a
// genuine Bun-vs-Rust response difference to report/fix.
#[tokio::test]
async fn golden_bun_page_responses_match() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  const TARGET: &str = "11111111-1111-4111-8111-111111111111";
  const LINKER: &str = "22222222-2222-4222-8222-222222222222";
  const TEMPLATE: &str = "33333333-3333-4333-8333-333333333333";
  const IDENTITY: &str = "44444444-4444-4444-8444-444444444444";

  let target_content = json!([{"type":"paragraph","content":[{"type":"text","text":"target body","styles":{}}]}]).to_string();
  let linker_v1 = json!([{"type":"paragraph","content":[{"type":"text","text":"see ","styles":{}},{"type":"link","href":format!("#/page/{TARGET}"),"content":[{"type":"text","text":"the target","styles":{}}]}]}]).to_string();
  let linker_v2 = json!([{"type":"paragraph","content":[{"type":"text","text":"see updated ","styles":{}},{"type":"link","href":format!("#/page/{TARGET}"),"content":[{"type":"text","text":"the target again","styles":{}}]}]}]).to_string();
  let template_content = json!([{"type":"paragraph","content":[{"type":"text","text":"template body","styles":{}}]}]).to_string();
  let identity_content = json!([{"type":"paragraph","content":[{"type":"text","text":"identity body","styles":{}}]}]).to_string();

  let mut template_in = create_input("Golden Template", PageType::Rich, &template_content);
  template_in.is_template = Some(true);
  let mut identity_in = create_input("Golden Identity", PageType::Rich, &identity_content);
  identity_in.icon = Some(NoteIcon::Star);
  identity_in.color = Some(NoteColor::Teal);
  let inputs: Vec<(String, CreatePageInput)> = vec![
    (TARGET.to_string(), create_input("Golden Target", PageType::Rich, &target_content)),
    (LINKER.to_string(), create_input("Golden Linker", PageType::Rich, &linker_v1)),
    (TEMPLATE.to_string(), template_in),
    (IDENTITY.to_string(), identity_in),
  ];

  // Fixed-id creates through the service core in one transaction,
  // mirroring the generator's createPageCore use.
  let created: PageResult<()> = worker
    .submit(move |conn| {
      conn.execute_batch("BEGIN IMMEDIATE")?;
      let mut result: PageResult<()> = Ok(());
      for (id, input) in &inputs {
        if let Err(err) = service::create_page_core(conn, id, input) {
          result = Err(err);
          break;
        }
      }
      match result {
        Ok(()) => {
          conn.execute_batch("COMMIT")?;
          Ok(Ok(()))
        }
        Err(err) => {
          let _ = conn.execute_batch("ROLLBACK");
          Ok(Err(err))
        }
      }
    })
    .await
    .expect("golden creates on worker");
  created.expect("golden creates");

  // One update: before_update revision + page.update operation.
  service::update_page(&worker, LINKER, &update_input(&linker_v2, 1), None)
    .await
    .expect("golden update")
    .expect("golden updated");

  let target_page = service::get_page(&worker, TARGET).await.expect("get target").expect("target exists");
  let linker_page = service::get_page(&worker, LINKER).await.expect("get linker").expect("linker exists");
  let template_page = service::get_page(&worker, TEMPLATE).await.expect("get template").expect("template exists");
  let identity_page = service::get_page(&worker, IDENTITY).await.expect("get identity").expect("identity exists");
  let list = service::list_pages(&worker, &ListPagesOptions::default()).await.expect("list pages");
  let revisions = service::list_page_revisions(&worker, LINKER, None).await.expect("list revisions");
  let operations = service::list_recovery_operations(&worker, 10).await.expect("list operations");

  fn normalize_page(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
      for key in ["createdAt", "updatedAt"] {
        if obj.contains_key(key) {
          obj.insert(key.to_string(), json!("<timestamp>"));
        }
      }
    }
  }
  fn normalize_revision(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
      obj.insert("id".to_string(), json!("<revision-id>"));
      for key in ["capturedAt", "createdAt"] {
        if obj.contains_key(key) {
          obj.insert(key.to_string(), json!("<timestamp>"));
        }
      }
    }
  }
  fn normalize_operation(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
      obj.insert("id".to_string(), json!("<operation-id>"));
      if obj.contains_key("createdAt") {
        obj.insert("createdAt".to_string(), json!("<timestamp>"));
      }
      for key in ["beforeRevisionId", "afterRevisionId"] {
        if obj.get(key).is_some_and(|v| !v.is_null()) {
          obj.insert(key.to_string(), json!("<revision-id>"));
        }
      }
    }
  }

  let mut rust_value = json!({
    "getPage": {
      "target": serde_json::to_value(&target_page).expect("target serializes"),
      "linker": serde_json::to_value(&linker_page).expect("linker serializes"),
      "template": serde_json::to_value(&template_page).expect("template serializes"),
      "identity": serde_json::to_value(&identity_page).expect("identity serializes"),
    },
    "listPages": json!({
      "pages": serde_json::to_value(&list.pages).expect("pages serialize"),
      "total": list.total,
    }),
    "listRevisions": {
      "linker": serde_json::to_value(&revisions).expect("revisions serialize"),
    },
    "listRecoveryOperations": serde_json::to_value(&operations).expect("operations serialize"),
  });
  for page in rust_value["getPage"].as_object_mut().expect("getPage object").values_mut() {
    normalize_page(page);
  }
  if let Some(pages) = rust_value["listPages"]["pages"].as_array_mut() {
    for page in pages.iter_mut() {
      normalize_page(page);
    }
    pages.sort_by(|a, b| {
      a["id"].as_str().unwrap_or_default().cmp(b["id"].as_str().unwrap_or_default())
    });
  }
  for revision in rust_value["listRevisions"]["linker"].as_array_mut().expect("revisions array") {
    normalize_revision(revision);
  }
  for operation in rust_value["listRecoveryOperations"].as_array_mut().expect("operations array") {
    normalize_operation(operation);
  }

  let mut fixture: Value =
    serde_json::from_str(include_str!("fixtures/bun_page_responses.json"))
      .expect("golden fixture parses as JSON");
  fixture.as_object_mut().expect("fixture object").remove("_generated");

  if rust_value != fixture {
    panic!(
      "Rust page responses differ from the Bun golden fixture \
       (genuine difference — do not normalize it away)\n\
       --- Rust ---\n{}\n--- Bun fixture ---\n{}",
      serde_json::to_string_pretty(&rust_value).expect("rust pretty"),
      serde_json::to_string_pretty(&fixture).expect("fixture pretty")
    );
  }

  shutdown(worker).await;
}
