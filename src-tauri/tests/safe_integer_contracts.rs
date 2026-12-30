//! Safe-integer boundary & version-increment enforcement tests (`WP-2-A`).
//!
//! Verifies intentional Stage 2 validation hardening across:
//! 1. Incoming wire requests (`2^53 - 1` accepted, `2^53` rejected with `400`).
//! 2. Outgoing stored values (`version` / `position` > `2^53 - 1` refused).
//! 3. Every `version` increment path (update, reparent move, trash restore,
//!    living-page revision restore) refusing to cross `MAX_SAFE_JS_INT`.

#[path = "common/mod.rs"]
mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use rtwiki_lib::core::config::{create_config, CreateConfigOverrides};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::core::error::CoreError;
use rtwiki_lib::core::state::AppState;
use rtwiki_lib::features::pages::models::{
  BatchMovePageInput, ConvertPageInput, ListPagesOptions, PageError, PageMoveInput, PageType,
  RecoveryActor, RevisionCaptureKind, RevisionSnapshot, UpdatePageInput, MAX_SAFE_JS_INT,
};
use rtwiki_lib::features::pages::repo::{
  self, insert_revision_core, list_child_refs_core, move_page_core, restore_living_page_core,
  restore_page_core, update_page_core, RestoreLivingPageCoreOptions, RestorePageCoreOptions,
  UpdatePageCoreFields,
};
use rtwiki_lib::features::pages::service;
use rtwiki_lib::http::build_router;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

const UNSAFE_INT: i64 = MAX_SAFE_JS_INT + 1;

struct TestHarness {
  _temp: common::TempDir,
  state: Arc<AppState>,
  router: axum::Router,
}

impl TestHarness {
  fn new(_label: &str) -> Self {
    let temp = common::TempDir::new();
    let web_dir = temp.join("web");
    std::fs::create_dir_all(&web_dir).expect("web dir");
    std::fs::write(
      web_dir.join("index.html"),
      "<!DOCTYPE html><html><head><title>RTWiki</title></head><body></body></html>",
    )
    .expect("index");
    let db_path = temp.join("data").join("rtwiki.sqlite");
    let worker =
      Arc::new(DbWorker::start_blocking(db_path, common::test_logger()).expect("db worker starts"));
    let config = create_config(
      &temp.join("base"),
      CreateConfigOverrides {
        host: Some("127.0.0.1".to_string()),
        port: Some(8080),
      },
    );
    let state = Arc::new(AppState::new(
      config,
      web_dir,
      worker,
      common::test_logger(),
    ));
    let router = build_router(Arc::clone(&state)).expect("build router");
    Self {
      _temp: temp,
      state,
      router,
    }
  }

  async fn request_json(
    &self,
    method: Method,
    uri: &str,
    body: Option<Value>,
  ) -> (StatusCode, Value) {
    let mut builder = Request::builder()
      .method(method)
      .uri(uri)
      .header("host", "127.0.0.1:8080")
      .header("origin", "http://127.0.0.1:8080");
    let body = if let Some(payload) = body {
      builder = builder.header("content-type", "application/json");
      Body::from(payload.to_string())
    } else {
      Body::empty()
    };
    let response = self
      .router
      .clone()
      .oneshot(builder.body(body).expect("build request"))
      .await
      .expect("oneshot");
    let status = response.status();
    let bytes = response
      .into_body()
      .collect()
      .await
      .expect("collect body")
      .to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).expect("json response");
    (status, parsed)
  }
}

#[test]
fn dto_validate_enforces_safe_js_integer_bounds() {
  assert!(UpdatePageInput {
    title: Some("ok".to_string()),
    content: None,
    version: MAX_SAFE_JS_INT,
    icon: None,
    color: None,
    is_template: None,
    is_snippet: None,
  }
  .validate()
  .is_ok());
  assert!(matches!(
    UpdatePageInput {
      title: Some("too big".to_string()),
      content: None,
      version: UNSAFE_INT,
      icon: None,
      color: None,
      is_template: None,
      is_snippet: None,
    }
    .validate(),
    Err(PageError::Validation(_))
  ));

  assert!(ConvertPageInput {
    target_type: rtwiki_lib::features::pages::models::PageType::Markdown,
    expected_version: MAX_SAFE_JS_INT,
  }
  .validate()
  .is_ok());
  assert!(matches!(
    ConvertPageInput {
      target_type: rtwiki_lib::features::pages::models::PageType::Markdown,
      expected_version: UNSAFE_INT,
    }
    .validate(),
    Err(PageError::Validation(_))
  ));

  assert!(PageMoveInput {
    new_parent_id: None,
    new_position: MAX_SAFE_JS_INT,
  }
  .validate()
  .is_ok());
  assert!(matches!(
    PageMoveInput {
      new_parent_id: None,
      new_position: UNSAFE_INT,
    }
    .validate(),
    Err(PageError::Validation(_))
  ));
}

#[tokio::test]
async fn incoming_http_routes_accept_max_safe_int_and_reject_above() {
  let harness = TestHarness::new("incoming-http");

  let (status, created) = harness
    .request_json(
      Method::POST,
      "/api/pages",
      Some(json!({ "title": "Root", "pageType": "markdown" })),
    )
    .await;
  assert_eq!(status, StatusCode::CREATED);
  let id = created["page"]["id"].as_str().expect("id").to_string();

  // PATCH /api/pages/{id}: MAX_SAFE_JS_INT passes validation (hits 409 CAS);
  // MAX_SAFE_JS_INT + 1 fails validation with 400 before DB mutation.
  let (st_ok_bound, _) = harness
    .request_json(
      Method::PATCH,
      &format!("/api/pages/{id}"),
      Some(json!({ "title": "Updated", "version": MAX_SAFE_JS_INT })),
    )
    .await;
  assert_eq!(st_ok_bound, StatusCode::CONFLICT);

  let (st_unsafe, _) = harness
    .request_json(
      Method::PATCH,
      &format!("/api/pages/{id}"),
      Some(json!({ "title": "Updated", "version": UNSAFE_INT })),
    )
    .await;
  assert_eq!(st_unsafe, StatusCode::BAD_REQUEST);

  // POST /api/pages/{id}/convert: MAX_SAFE_JS_INT + 1 rejected with 400.
  let (st_conv_unsafe, _) = harness
    .request_json(
      Method::POST,
      &format!("/api/pages/{id}/convert"),
      Some(json!({ "targetType": "rich", "expectedVersion": UNSAFE_INT })),
    )
    .await;
  assert_eq!(st_conv_unsafe, StatusCode::BAD_REQUEST);

  // POST /api/pages/{id}/move: MAX_SAFE_JS_INT (production append sentinel) accepted;
  // MAX_SAFE_JS_INT + 1 rejected with 400.
  let (st_move_ok, _) = harness
    .request_json(
      Method::POST,
      &format!("/api/pages/{id}/move"),
      Some(json!({ "newParentId": null, "newPosition": MAX_SAFE_JS_INT })),
    )
    .await;
  assert_eq!(st_move_ok, StatusCode::OK);

  let (st_move_unsafe, _) = harness
    .request_json(
      Method::POST,
      &format!("/api/pages/{id}/move"),
      Some(json!({ "newParentId": null, "newPosition": UNSAFE_INT })),
    )
    .await;
  assert_eq!(st_move_unsafe, StatusCode::BAD_REQUEST);

  // POST /api/pages/batch-move: MAX_SAFE_JS_INT + 1 rejected with 400.
  let (st_batch_unsafe, _) = harness
    .request_json(
      Method::POST,
      "/api/pages/batch-move",
      Some(json!({ "moves": [{ "id": id, "newParentId": null, "newPosition": UNSAFE_INT }] })),
    )
    .await;
  assert_eq!(st_batch_unsafe, StatusCode::BAD_REQUEST);

  // PATCH /api/pages/{id}/diagrams/0: MAX_SAFE_JS_INT + 1 rejected with 400.
  let (st_diag_unsafe, _) = harness
    .request_json(
      Method::PATCH,
      &format!("/api/pages/{id}/diagrams/0"),
      Some(json!({ "version": UNSAFE_INT, "source": "graph TD; A-->B" })),
    )
    .await;
  assert_eq!(st_diag_unsafe, StatusCode::BAD_REQUEST);

  // GET /api/pages?offset=...: MAX_SAFE_JS_INT accepted, UNSAFE_INT rejected.
  let (st_off_ok, _) = harness
    .request_json(
      Method::GET,
      &format!("/api/pages?limit=10&offset={MAX_SAFE_JS_INT}"),
      None,
    )
    .await;
  assert_eq!(st_off_ok, StatusCode::OK);

  let (st_off_unsafe, _) = harness
    .request_json(
      Method::GET,
      &format!("/api/pages?limit=10&offset={UNSAFE_INT}"),
      None,
    )
    .await;
  assert_eq!(st_off_unsafe, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn outgoing_reads_and_version_increments_enforce_safe_integer_ceiling() {
  let harness = TestHarness::new("outgoing-and-increments");
  let (status, created) = harness
    .request_json(
      Method::POST,
      "/api/pages",
      Some(json!({ "title": "At Ceiling", "pageType": "markdown" })),
    )
    .await;
  assert_eq!(status, StatusCode::CREATED);
  let id = created["page"]["id"].as_str().expect("id").to_string();

  // Place the stored page at version = MAX_SAFE_JS_INT.
  let id_for_db = id.clone();
  harness
    .state
    .db
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET version = ? WHERE id = ?",
        rusqlite::params![MAX_SAFE_JS_INT, id_for_db],
      )?;
      Ok(())
    })
    .await
    .expect("set ceiling version");

  // Outgoing read at MAX_SAFE_JS_INT succeeds and returns the exact integer.
  let (st_get, body_get) = harness
    .request_json(Method::GET, &format!("/api/pages/{id}"), None)
    .await;
  assert_eq!(st_get, StatusCode::OK);
  assert_eq!(body_get["page"]["version"].as_i64(), Some(MAX_SAFE_JS_INT));

  // PATCH with matching version = MAX_SAFE_JS_INT must refuse incrementing past
  // MAX_SAFE_JS_INT (returns 500 internal error and leaves version unchanged).
  let (st_patch, _) = harness
    .request_json(
      Method::PATCH,
      &format!("/api/pages/{id}"),
      Some(json!({ "title": "Should Fail", "version": MAX_SAFE_JS_INT })),
    )
    .await;
  assert_eq!(st_patch, StatusCode::INTERNAL_SERVER_ERROR);

  let unchanged = service::get_page(&harness.state.db, &id)
    .await
    .expect("get page")
    .expect("exists");
  assert_eq!(unchanged.version, MAX_SAFE_JS_INT);
  assert_eq!(unchanged.title, "At Ceiling");

  // Corrupt stored row to version = MAX_SAFE_JS_INT + 1: outgoing read must fail.
  let id_corrupt = id.clone();
  harness
    .state
    .db
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET version = ? WHERE id = ?",
        rusqlite::params![UNSAFE_INT, id_corrupt],
      )?;
      Ok(())
    })
    .await
    .expect("corrupt version");

  let (st_corrupt, _) = harness
    .request_json(Method::GET, &format!("/api/pages/{id}"), None)
    .await;
  assert_eq!(st_corrupt, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn repo_cores_refuse_version_overflow_and_unsafe_stored_positions() {
  let harness = TestHarness::new("repo-cores");
  harness
    .state
    .db
    .submit(move |conn| {
      let parent = repo::create_page_core(
        conn,
        &repo::CreatePageCoreArgs {
          id: "11111111-1111-4111-8111-111111111111".to_string(),
          title: "Parent".to_string(),
          page_type: rtwiki_lib::features::pages::models::PageType::Markdown,
          content: String::new(),
          search_content: String::new(),
          parent_id: None,
          position: 0,
          icon: None,
          color: None,
          is_template: false,
          is_snippet: false,
        },
      )
      .expect("create parent");

      let page = repo::create_page_core(
        conn,
        &repo::CreatePageCoreArgs {
          id: "22222222-2222-4222-8222-222222222222".to_string(),
          title: "Target".to_string(),
          page_type: rtwiki_lib::features::pages::models::PageType::Markdown,
          content: "body".to_string(),
          search_content: "body".to_string(),
          parent_id: None,
          position: 1,
          icon: None,
          color: None,
          is_template: false,
          is_snippet: false,
        },
      )
      .expect("create target");

      conn
        .execute(
          "UPDATE pages SET version = ? WHERE id = ?",
          rusqlite::params![MAX_SAFE_JS_INT, page.id],
        )
        .expect("set version ceiling");

      // 1. update_page_core refuses version + 1 overflow.
      let err_update = update_page_core(
        conn,
        &page.id,
        &UpdatePageCoreFields {
          title: Some("New".to_string()),
          version: MAX_SAFE_JS_INT,
          ..Default::default()
        },
      )
      .expect_err("update must reject version overflow");
      assert!(matches!(
        err_update,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));

      // 2. move_page_core (reparent) refuses version + 1 overflow.
      let err_move = move_page_core(conn, &page.id, Some(&parent.id), 0)
        .expect_err("reparent move must reject version overflow");
      assert!(matches!(
        err_move,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));

      // 3. restore_living_page_core refuses version + 1 overflow.
      let rev = rtwiki_lib::features::pages::models::RevisionSnapshot {
        id: "33333333-3333-4333-8333-333333333333".to_string(),
        page_id: page.id.clone(),
        version: 1,
        title: "Old".to_string(),
        content: "old".to_string(),
        page_type: rtwiki_lib::features::pages::models::PageType::Markdown,
        parent_id: None,
        position: 1,
        search_content: Some("old".to_string()),
        children_snapshot: None,
        links_snapshot: None,
        capture_kind: rtwiki_lib::features::pages::models::RevisionCaptureKind::BeforeUpdate,
        actor: None,
        captured_at: "2026-12-30T10:00:00.000Z".to_string(),
        created_at: page.created_at.clone(),
        icon: None,
        color: None,
        is_template: false,
        is_snippet: false,
      };
      let err_living_restore = restore_living_page_core(
        conn,
        &page.id,
        &RestoreLivingPageCoreOptions {
          revision: rev,
          links: vec![],
          search_content: "old".to_string(),
        },
      )
      .expect_err("living restore must reject version overflow");
      assert!(matches!(
        err_living_restore,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));

      // 3b. restore_living_page_core refuses corrupted stored version 0.
      // (pages.version is NOT NULL in SQLite; restore_living_page_core also uses
      // .unwrap_or(0) for defense-in-depth instead of defaulting missing versions to 1.)
      conn
        .execute(
          "UPDATE pages SET version = 0 WHERE id = ?",
          rusqlite::params![page.id],
        )
        .expect("set version 0");
      let rev_zero = rtwiki_lib::features::pages::models::RevisionSnapshot {
        id: "33333333-3333-4333-8333-333333333334".to_string(),
        page_id: page.id.clone(),
        version: 1,
        title: "Old".to_string(),
        content: "old".to_string(),
        page_type: rtwiki_lib::features::pages::models::PageType::Markdown,
        parent_id: None,
        position: 1,
        search_content: Some("old".to_string()),
        children_snapshot: None,
        links_snapshot: None,
        capture_kind: rtwiki_lib::features::pages::models::RevisionCaptureKind::BeforeUpdate,
        actor: None,
        captured_at: "2026-12-30T10:00:00.000Z".to_string(),
        created_at: page.created_at.clone(),
        icon: None,
        color: None,
        is_template: false,
        is_snippet: false,
      };
      let err_zero_restore = restore_living_page_core(
        conn,
        &page.id,
        &RestoreLivingPageCoreOptions {
          revision: rev_zero,
          links: vec![],
          search_content: "old".to_string(),
        },
      )
      .expect_err("living restore must reject stored version 0");
      assert!(matches!(
        err_zero_restore,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));
      conn
        .execute(
          "UPDATE pages SET version = ? WHERE id = ?",
          rusqlite::params![MAX_SAFE_JS_INT, page.id],
        )
        .expect("restore ceiling version");

      // 4. restore_page_core (from trash) refuses version + 1 overflow.
      repo::soft_delete_page_core(conn, &page.id, "body", RecoveryActor::LocalClient)
        .expect("soft delete");
      let err_trash_restore = restore_page_core(
        conn,
        &page.id,
        &RestorePageCoreOptions {
          revision: None,
          children: None,
          links: None,
          search_content: None,
          restore_identity: false,
          actor: RecoveryActor::LocalClient,
        },
      )
      .expect_err("trash restore must reject version overflow");
      assert!(matches!(
        err_trash_restore,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));

      // 5. duplicate_page_core refuses shifting a later sibling past MAX_SAFE_JS_INT.
      let sibling = repo::create_page_core(
        conn,
        &repo::CreatePageCoreArgs {
          id: "44444444-4444-4444-8444-444444444444".to_string(),
          title: "Later Sibling".to_string(),
          page_type: rtwiki_lib::features::pages::models::PageType::Markdown,
          content: String::new(),
          search_content: String::new(),
          parent_id: None,
          position: MAX_SAFE_JS_INT,
          icon: None,
          color: None,
          is_template: false,
          is_snippet: false,
        },
      )
      .expect("create ceiling sibling");
      let err_dup = repo::duplicate_page_core(conn, &parent.id, None)
        .expect_err("duplicate_page_core must reject later-sibling position overflow");
      assert!(matches!(
        err_dup,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));
      let sibling_after = repo::get_page_or_throw_core(conn, &sibling.id).expect("sibling intact");
      assert_eq!(sibling_after.position, MAX_SAFE_JS_INT);

      // 6. list_child_refs_core refuses unsafe stored position.
      conn
        .execute(
          "UPDATE pages SET position = ? WHERE id = ?",
          rusqlite::params![UNSAFE_INT, parent.id],
        )
        .expect("corrupt position");
      let err_pos = list_child_refs_core(conn, None)
        .expect_err("list_child_refs_core must reject unsafe stored position");
      assert!(matches!(
        err_pos,
        PageError::Database(CoreError::IntegrityFailed(_))
      ));

      Ok(())
    })
    .await
    .expect("repo core assertions");
}

#[tokio::test]
async fn stored_zero_or_negative_integers_are_rejected_matching_zod() {
  let harness = TestHarness::new("stored-zero-negative");
  let (status, created) = harness
    .request_json(
      Method::POST,
      "/api/pages",
      Some(json!({ "title": "Stored Bounds", "pageType": "markdown" })),
    )
    .await;
  assert_eq!(status, StatusCode::CREATED);
  let id = created["page"]["id"].as_str().expect("id").to_string();

  for bad_version in [0_i64, -1, UNSAFE_INT, i64::MAX] {
    let id_clone = id.clone();
    harness
      .state
      .db
      .submit(move |conn| {
        conn.execute(
          "UPDATE pages SET version = ? WHERE id = ?",
          rusqlite::params![bad_version, id_clone],
        )?;
        Ok(())
      })
      .await
      .expect("set bad version");

    let (st, _) = harness
      .request_json(Method::GET, &format!("/api/pages/{id}"), None)
      .await;
    assert_eq!(
      st,
      StatusCode::INTERNAL_SERVER_ERROR,
      "stored version={bad_version} must be rejected"
    );
  }

  // Restore valid version, then verify negative position is rejected on read.
  let id_clone = id.clone();
  harness
    .state
    .db
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET version = 1, position = -1 WHERE id = ?",
        rusqlite::params![id_clone],
      )?;
      Ok(())
    })
    .await
    .expect("set negative position");

  let (st_neg_pos, _) = harness
    .request_json(Method::GET, &format!("/api/pages/{id}"), None)
    .await;
  assert_eq!(st_neg_pos, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn direct_service_and_pre_write_repo_calls_enforce_safe_integer_bounds() {
  let harness = TestHarness::new("direct-service-pre-write");
  let page = service::create_page(
    &harness.state.db,
    &rtwiki_lib::features::pages::models::CreatePageInput {
      title: "Direct".to_string(),
      page_type: PageType::Markdown,
      content: String::new(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: None,
      is_snippet: None,
    },
  )
  .await
  .expect("create page");

  // Direct service::move_page rejects negative and > MAX_SAFE_JS_INT positions.
  for bad_pos in [-1_i64, UNSAFE_INT, i64::MAX] {
    let err = service::move_page(&harness.state.db, &page.id, None, bad_pos)
      .await
      .expect_err("move_page must reject unsafe position");
    assert!(matches!(err, PageError::Validation(_)), "got {err:?}");
  }

  // Direct service::edit_diagram_source rejects 0, -1, and > MAX_SAFE_JS_INT versions.
  for bad_ver in [0_i64, -1, UNSAFE_INT, i64::MAX] {
    let err = service::edit_diagram_source(
      &harness.state.db,
      &page.id,
      0,
      "graph TD; A-->B",
      None,
      bad_ver,
    )
    .await
    .expect_err("edit_diagram_source must reject unsafe version");
    assert!(matches!(err, PageError::Validation(_)), "got {err:?}");
  }

  // Direct service::list_pages rejects out-of-range limit/offset.
  for bad_opts in [
    ListPagesOptions {
      limit: 0,
      ..Default::default()
    },
    ListPagesOptions {
      limit: UNSAFE_INT,
      ..Default::default()
    },
    ListPagesOptions {
      offset: -1,
      ..Default::default()
    },
    ListPagesOptions {
      offset: UNSAFE_INT,
      ..Default::default()
    },
  ] {
    let err = service::list_pages(&harness.state.db, &bad_opts)
      .await
      .expect_err("list_pages must reject unsafe pagination");
    assert!(matches!(err, PageError::Validation(_)), "got {err:?}");
  }

  // Direct service::list_page_revisions & list_recovery_operations reject unsafe limits.
  for bad_limit in [0_i64, -1, UNSAFE_INT] {
    let err_rev = service::list_page_revisions(&harness.state.db, &page.id, Some(bad_limit))
      .await
      .expect_err("list_page_revisions must reject unsafe limit");
    assert!(matches!(err_rev, PageError::Validation(_)));

    let err_ops = service::list_recovery_operations(&harness.state.db, bad_limit)
      .await
      .expect_err("list_recovery_operations must reject unsafe limit");
    assert!(matches!(err_ops, PageError::Validation(_)));
  }

  // Pre-write repo guards: create_page_core, update_page_core, insert_revision_core, move_page_core.
  let existing_id = page.id.clone();
  harness
    .state
    .db
    .submit(move |conn| {
      for bad_pos in [-1_i64, UNSAFE_INT] {
        let bad_id = format!("bad-create-{bad_pos}");
        let err = repo::create_page_core(
          conn,
          &repo::CreatePageCoreArgs {
            id: bad_id.clone(),
            title: "Bad".to_string(),
            page_type: PageType::Markdown,
            content: String::new(),
            search_content: String::new(),
            parent_id: None,
            position: bad_pos,
            icon: None,
            color: None,
            is_template: false,
            is_snippet: false,
          },
        )
        .expect_err("create_page_core must reject unsafe position before INSERT");
        assert!(matches!(
          err,
          PageError::Database(CoreError::IntegrityFailed(_))
        ));
        let count: i64 = conn
          .query_row(
            "SELECT COUNT(*) FROM pages WHERE id = ?",
            rusqlite::params![bad_id],
            |r| r.get(0),
          )
          .expect("count");
        assert_eq!(
          count, 0,
          "no row may be written on rejected create_page_core"
        );
      }

      for bad_ver in [0_i64, -1, UNSAFE_INT] {
        let err = update_page_core(
          conn,
          &existing_id,
          &UpdatePageCoreFields {
            title: Some("Nope".to_string()),
            version: bad_ver,
            ..Default::default()
          },
        )
        .expect_err("update_page_core must reject unsafe version");
        assert!(matches!(err, PageError::Validation(_)));
      }

      for bad_pos in [-1_i64, UNSAFE_INT] {
        let err = move_page_core(conn, &existing_id, None, bad_pos)
          .expect_err("move_page_core must reject unsafe position");
        assert!(matches!(err, PageError::Validation(_)));
      }

      for (bad_ver, bad_pos) in [(0_i64, 0_i64), (UNSAFE_INT, 0), (1, -1), (1, UNSAFE_INT)] {
        let rev_id = format!("bad-rev-{bad_ver}-{bad_pos}");
        let rev = RevisionSnapshot {
          id: rev_id.clone(),
          page_id: existing_id.clone(),
          version: bad_ver,
          title: "Rev".to_string(),
          content: String::new(),
          page_type: PageType::Markdown,
          parent_id: None,
          position: bad_pos,
          search_content: None,
          children_snapshot: None,
          links_snapshot: None,
          capture_kind: RevisionCaptureKind::BeforeUpdate,
          actor: None,
          captured_at: "2026-12-30T10:00:00.000Z".to_string(),
          created_at: "2026-12-30T10:00:00.000Z".to_string(),
          icon: None,
          color: None,
          is_template: false,
          is_snippet: false,
        };
        let err = insert_revision_core(conn, &rev)
          .expect_err("insert_revision_core must reject unsafe version/position before INSERT");
        assert!(matches!(
          err,
          PageError::Database(CoreError::IntegrityFailed(_))
        ));
        let count: i64 = conn
          .query_row(
            "SELECT COUNT(*) FROM page_revisions WHERE id = ?",
            rusqlite::params![rev_id],
            |r| r.get(0),
          )
          .expect("rev count");
        assert_eq!(
          count, 0,
          "no revision row may be written on rejected insert"
        );
      }

      Ok(())
    })
    .await
    .expect("pre-write assertions");
}

#[tokio::test]
async fn safe_integer_overflow_rolls_back_transactions_with_zero_partial_writes() {
  let harness = TestHarness::new("tx-rollback");

  let parent = service::create_page(
    &harness.state.db,
    &rtwiki_lib::features::pages::models::CreatePageInput {
      title: "Parent".to_string(),
      page_type: PageType::Markdown,
      content: String::new(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: None,
      is_snippet: None,
    },
  )
  .await
  .expect("parent");

  let normal = service::create_page(
    &harness.state.db,
    &rtwiki_lib::features::pages::models::CreatePageInput {
      title: "Normal".to_string(),
      page_type: PageType::Markdown,
      content: String::new(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: None,
      is_snippet: None,
    },
  )
  .await
  .expect("normal");

  let ceiling = service::create_page(
    &harness.state.db,
    &rtwiki_lib::features::pages::models::CreatePageInput {
      title: "Ceiling Code".to_string(),
      page_type: PageType::Code,
      content: json!({ "version": 1, "language": "markdown", "source": "# body" }).to_string(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: None,
      is_snippet: None,
    },
  )
  .await
  .expect("ceiling");

  let ceiling_id = ceiling.id.clone();
  harness
    .state
    .db
    .submit(move |conn| {
      conn.execute(
        "UPDATE pages SET version = ? WHERE id = ?",
        rusqlite::params![MAX_SAFE_JS_INT, ceiling_id],
      )?;
      Ok(())
    })
    .await
    .expect("set ceiling version");

  // 1. service::update_page captures a before_update revision before update_page_core;
  //    when version + 1 overflows, the entire transaction must roll back (0 revisions, 0 ops).
  let err_upd = service::update_page(
    &harness.state.db,
    &ceiling.id,
    &UpdatePageInput {
      title: Some("Should Roll Back".to_string()),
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
  .expect_err("update_page must fail on version overflow");
  assert!(matches!(
    err_upd,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  assert_eq!(
    service::list_page_revisions(&harness.state.db, &ceiling.id, None)
      .await
      .expect("revs")
      .len(),
    0,
    "before_update revision must be rolled back"
  );
  assert_eq!(
    service::list_recovery_operations(&harness.state.db, 10)
      .await
      .expect("ops")
      .len(),
    0
  );

  // 2. service::convert_page captures a before_update revision before update_page_core;
  //    when version + 1 overflows, page_type, revisions, and operation_log remain untouched.
  let err_conv = service::convert_page(
    &harness.state.db,
    &ceiling.id,
    &ConvertPageInput {
      target_type: PageType::Markdown,
      expected_version: MAX_SAFE_JS_INT,
    },
  )
  .await
  .expect_err("convert_page must fail on version overflow");
  assert!(matches!(
    err_conv,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  let ceiling_after_conv = service::get_page_or_throw(&harness.state.db, &ceiling.id)
    .await
    .expect("still exists");
  assert_eq!(ceiling_after_conv.page_type, PageType::Code);
  assert_eq!(ceiling_after_conv.version, MAX_SAFE_JS_INT);
  assert_eq!(
    service::list_page_revisions(&harness.state.db, &ceiling.id, None)
      .await
      .expect("revs")
      .len(),
    0
  );

  // 3. service::move_pages (batch): 1st move succeeds, 2nd reparent overflows version ->
  //    the 1st page's move MUST be completely rolled back.
  let err_batch_move = service::move_pages(
    &harness.state.db,
    &[
      BatchMovePageInput {
        id: normal.id.clone(),
        new_parent_id: Some(parent.id.clone()),
        new_position: 0,
      },
      BatchMovePageInput {
        id: ceiling.id.clone(),
        new_parent_id: Some(parent.id.clone()),
        new_position: 1,
      },
    ],
  )
  .await
  .expect_err("batch move must fail when second item overflows version");
  assert!(matches!(
    err_batch_move,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  let normal_after = service::get_page_or_throw(&harness.state.db, &normal.id)
    .await
    .expect("normal");
  assert_eq!(
    normal_after.parent_id, None,
    "first page reparent must be rolled back"
  );
  assert_eq!(normal_after.version, 1, "first page version must not bump");

  // 4. service::restore_page from trash at version = MAX_SAFE_JS_INT must roll back:
  //    page remains trashed and no page.restore operation row persists.
  assert!(
    service::soft_delete_page(&harness.state.db, &ceiling.id, None)
      .await
      .expect("soft delete")
  );
  let ops_before_restore = service::list_recovery_operations(&harness.state.db, 10)
    .await
    .expect("ops")
    .len();
  let err_restore = service::restore_page(
    &harness.state.db,
    &ceiling.id,
    &service::RestorePageInput::default(),
  )
  .await
  .expect_err("restore_page must fail on version overflow");
  assert!(matches!(
    err_restore,
    PageError::Database(CoreError::IntegrityFailed(_))
  ));
  assert!(
    service::get_page(&harness.state.db, &ceiling.id)
      .await
      .expect("get living")
      .is_none(),
    "page must remain trashed after rollback"
  );
  assert_eq!(
    service::list_recovery_operations(&harness.state.db, 10)
      .await
      .expect("ops")
      .len(),
    ops_before_restore
  );
}
