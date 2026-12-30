//! WP-3E SQLite pragma readback and three-tier `EXPLAIN QUERY PLAN` diagnostics.
//!
//! Exercises actual `rusqlite 0.43.0` (bundled), `DbWorker`, and exact
//! production repository SQL against file-backed WAL databases with locked F3
//! durability pragmas (`page_size = 8192`, `auto_vacuum = INCREMENTAL`,
//! `journal_mode = WAL`, `synchronous = FULL`, `foreign_keys = ON`,
//! `busy_timeout = 5000`) and untouched SQLite defaults (`cache_size = -2000`,
//! `temp_store = 0`, `mmap_size = 0`).
//!
//! Run with:
//! `cargo test --locked --test sqlite_tuning_bench -- --ignored --nocapture`

mod common;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::pages::models::PageType;
use rtwiki_lib::features::pages::preview::extract_page_preview_text;
use rusqlite::{params, Connection, ToSql};
use std::path::Path;
use std::time::{Duration, Instant};
struct TierSpec {
  name: &'static str,
  pages: usize,
  revisions: usize,
  attachments: usize,
  blob_bytes: usize,
}

const TIERS: &[TierSpec] = &[
  TierSpec {
    name: "Small",
    pages: 100,
    revisions: 200,
    attachments: 20,
    blob_bytes: 4 * 1024,
  },
  TierSpec {
    name: "Medium",
    pages: 1_000,
    revisions: 2_000,
    attachments: 100,
    blob_bytes: 4 * 1024,
  },
  TierSpec {
    name: "Large",
    pages: 5_000,
    revisions: 10_000,
    attachments: 300,
    blob_bytes: 4 * 1024,
  },
];
fn read_pragmas_report(conn: &Connection) -> String {
  let version: String = conn
    .query_row("SELECT sqlite_version()", [], |r| r.get(0))
    .unwrap_or_default();
  let page_size: i64 = conn
    .pragma_query_value(None, "page_size", |r| r.get(0))
    .unwrap_or(-1);
  let auto_vacuum: i64 = conn
    .pragma_query_value(None, "auto_vacuum", |r| r.get(0))
    .unwrap_or(-1);
  let journal_mode: String = conn
    .pragma_query_value(None, "journal_mode", |r| r.get(0))
    .unwrap_or_default();
  let synchronous: i64 = conn
    .pragma_query_value(None, "synchronous", |r| r.get(0))
    .unwrap_or(-1);
  let foreign_keys: i64 = conn
    .pragma_query_value(None, "foreign_keys", |r| r.get(0))
    .unwrap_or(-1);
  let busy_timeout: i64 = conn
    .pragma_query_value(None, "busy_timeout", |r| r.get(0))
    .unwrap_or(-1);
  let cache_size: i64 = conn
    .pragma_query_value(None, "cache_size", |r| r.get(0))
    .unwrap_or(-1);
  let temp_store: i64 = conn
    .pragma_query_value(None, "temp_store", |r| r.get(0))
    .unwrap_or(-1);
  let mmap_size: i64 = conn
    .pragma_query_value(None, "mmap_size", |r| r.get(0))
    .unwrap_or(-1);
  assert_eq!(page_size, 8192);
  assert_eq!(auto_vacuum, 2);
  assert!(journal_mode.eq_ignore_ascii_case("wal"));
  assert_eq!(synchronous, 2);
  assert_eq!(foreign_keys, 1);
  assert_eq!(busy_timeout, 5000);
  assert_eq!(cache_size, -2000);
  assert_eq!(temp_store, 0);
  assert_eq!(mmap_size, 0);
  format!(
    "sqlite={version} page_size={page_size} auto_vacuum={auto_vacuum} \
     journal_mode={journal_mode} synchronous={synchronous} foreign_keys={foreign_keys} \
     busy_timeout={busy_timeout} cache_size={cache_size} temp_store={temp_store} \
     mmap_size={mmap_size}"
  )
}

async fn seed_tier(db_path: &Path, spec: &TierSpec) {
  let worker = DbWorker::start(db_path.to_path_buf(), test_logger())
    .await
    .expect("start seed worker");
  let pages = spec.pages;
  let revisions = spec.revisions;
  let attachments = spec.attachments;
  let blob_bytes = spec.blob_bytes;

  worker
    .submit(move |conn: &mut Connection| {
      let tx = conn.transaction().expect("begin seed tx");
      let now = "2026-01-15T12:00:00.000Z";
      let body = "RTWiki benchmark paragraph with technical architecture notes and searchable terms like durability, checkpoint, and attachment streaming. ".repeat(12);
      {
        let mut ins_page = tx
          .prepare(
            "INSERT INTO pages (id, title, content, preview_text, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version)
             VALUES (?1, ?2, ?3, ?4, 'markdown', ?5, ?6, ?7, ?8, ?9, 1, NULL, NULL, 0, 0, 1)",
          )
          .expect("prep ins_page");
        let mut ins_search = tx
          .prepare("INSERT INTO search_index (page_id, title, content) VALUES (?1, ?2, ?3)")
          .expect("prep ins_search");
        for i in 0..pages {
          let id = format!("page-{i:05}");
          let title = if i % 17 == 0 {
            format!("Architecture Spec {i} needle_token")
          } else {
            format!("Wiki Page {i}")
          };
          let parent: Option<String> = if i < 20 {
            None
          } else {
            Some(format!("page-{:05}", i % 20))
          };
          let deleted: Option<&str> = if i % 50 == 49 { Some(now) } else { None };
          let markdown = if i % 25 == 0 {
            format!("# {title}\n\n{body}\nSpecial marker: needle_token_{i}")
          } else {
            format!("# {title}\n\n{body}")
          };
          let content = serde_json::json!({
            "version": 1,
            "markdown": markdown,
          })
          .to_string();
          let preview_text = extract_page_preview_text(PageType::Markdown, &content);
          ins_page
            .execute(params![
              id,
              title,
              content,
              preview_text,
              parent,
              (i as i64),
              now,
              now,
              deleted
            ])
            .expect("insert page");
          ins_search
            .execute(params![id, title, markdown])
            .expect("insert search");
        }
        // Seed realistic page_links (~2 outgoing links per living page, plus links from trashed pages)
        let mut ins_link = tx
          .prepare("INSERT OR IGNORE INTO page_links (source_id, target_id) VALUES (?1, ?2)")
          .expect("prep ins_link");
        for i in 0..pages {
          if i % 3 == 0 {
            let src = format!("page-{i:05}");
            let t1 = format!("page-{:05}", (i + 7) % pages);
            let t2 = format!("page-{:05}", (i * 13 + 3) % pages);
            if src != t1 {
              ins_link.execute(params![src, t1]).expect("insert link 1");
            }
            if src != t2 {
              ins_link.execute(params![src, t2]).expect("insert link 2");
            }
          }
        }
      }
      {
        let mut ins_rev = tx
          .prepare(
            "INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet)
             VALUES (?1, ?2, ?3, ?4, ?5, 'markdown', NULL, 0, 'before_update', 'local-client', ?6, ?6, NULL, NULL, 0, 0)",
          )
          .expect("prep ins_rev");
        let mut ins_op = tx
          .prepare(
            "INSERT INTO operation_log (id, operation_kind, target_page_id, actor, status, created_at)
             VALUES (?1, 'page.update', ?2, 'local-client', 'committed', ?3)",
          )
          .expect("prep ins_op");
        for r in 0..revisions {
          let rev_id = format!("rev-{r:06}");
          let page_id = format!("page-{:05}", r % pages);
          ins_rev
            .execute(params![rev_id, page_id, (r as i64) + 1, "Snapshot", body, now])
            .expect("insert rev");
          if r < 1000 {
            let op_id = format!("op-{r:06}");
            ins_op
              .execute(params![op_id, page_id, now])
              .expect("insert op");
          }
        }
      }
      {
        let mut ins_att = tx
          .prepare(
            "INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, bytes_stored, data, kind, extracted_text, deleted_at)
             VALUES (?1, 'application/pdf', ?2, ?3, 'deadbeef', ?5, 1, ?4, 'document', '', NULL)",
          )
          .expect("prep ins_att");
        let blob = vec![b'A'; blob_bytes];
        for a in 0..attachments {
          let att_id = format!("att-{a:04}");
          let name = format!("doc-{a:04}.pdf");
          ins_att
            .execute(params![att_id, blob_bytes as i64, name, blob, now])
            .expect("insert att");
        }
      }
      tx.commit().expect("commit seed tx");
      conn
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint");
      Ok(())
    })
    .await
    .expect("seed submit");

  worker.close(Duration::from_secs(10)).await;
}

fn print_eqp(conn: &Connection, label: &str, sql: &str, bound: &[&dyn ToSql]) {
  let mut stmt = conn
    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
    .expect("prepare eqp");
  let rows = stmt
    .query_map(bound, |r| r.get::<_, String>(3))
    .expect("run eqp");
  println!("  [{label}]");
  for detail in rows.flatten() {
    println!("    {detail}");
  }
}

/// Mirrors `pages/repo/search.rs:escape_like_term`: escapes `\`, `%`, and `_`
/// for `LIKE ? ESCAPE '\'`.
fn escape_like_term(term: &str) -> String {
  let mut out = String::with_capacity(term.len());
  for ch in term.chars() {
    if matches!(ch, '\\' | '%' | '_') {
      out.push('\\');
    }
    out.push(ch);
  }
  out
}

/// Runs `EXPLAIN QUERY PLAN` against the exact production SQL statements
/// (with bound `?` parameters, including `LIKE` escaping and count queries)
/// from `pages/repo/{search,hierarchy,revisions,trash}.rs` and `attachments/repo.rs`.
fn explain_hot_queries(conn: &Connection, tier_name: &str) {
  let limit_5000 = 5_000_i64;
  let limit_50 = 50_i64;
  let offset_0 = 0_i64;
  let page_id = "page-00001";
  let like_term = format!("%{}%", escape_like_term("needle_token"));

  println!("\n=== EXPLAIN QUERY PLAN ({tier_name} DB) ===");
  // pages/repo/search.rs:76 (`list_pages_core`, no search/flag filter)
  print_eqp(
    conn,
    "tree_list",
    "SELECT id, title, preview_text, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version FROM pages WHERE deleted_at IS NULL ORDER BY updated_at DESC, rowid DESC LIMIT ? OFFSET ?",
    &[&limit_5000, &offset_0],
  );
  // pages/repo/search.rs:87 (`list_pages_core`, count query, no search/flag filter)
  print_eqp(
    conn,
    "tree_list_count",
    "SELECT COUNT(*) as count FROM pages WHERE deleted_at IS NULL",
    &[],
  );
  // pages/repo/hierarchy.rs:55 (`list_child_refs_core`, Some(parent))
  print_eqp(
    conn,
    "list_child_refs_child",
    "SELECT id, position FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position, rowid",
    &[&page_id],
  );
  // pages/repo/hierarchy.rs:41 (`list_child_refs_core`, None)
  print_eqp(
    conn,
    "list_child_refs_root",
    "SELECT id, position FROM pages WHERE parent_id IS NULL AND deleted_at IS NULL ORDER BY position, rowid",
    &[],
  );
  // pages/repo/search.rs:49-52 (`list_pages_core`, search term, no flag filter)
  print_eqp(
    conn,
    "content_search_like",
    "SELECT p.id, p.title, p.preview_text, p.page_type, p.parent_id, p.position, p.created_at, p.updated_at, p.deleted_at, p.version, p.icon, p.color, p.is_template, p.is_snippet, p.structure_version\n       FROM pages p INNER JOIN search_index si ON si.page_id = p.id\n       WHERE p.deleted_at IS NULL AND (si.title LIKE ? ESCAPE '\\' OR si.content LIKE ? ESCAPE '\\')\n       ORDER BY p.updated_at DESC, p.rowid DESC LIMIT ? OFFSET ?",
    &[&like_term, &like_term, &limit_50, &offset_0],
  );
  // pages/repo/search.rs:63-64 (`list_pages_core`, search count query, no flag filter)
  print_eqp(
    conn,
    "content_search_like_count",
    "SELECT COUNT(*) as count FROM pages p INNER JOIN search_index si ON si.page_id = p.id\n       WHERE p.deleted_at IS NULL AND (si.title LIKE ? ESCAPE '\\' OR si.content LIKE ? ESCAPE '\\')",
    &[&like_term, &like_term],
  );
  // pages/repo/revisions.rs:9-13 (`LIST_REVISIONS_SQL`)
  print_eqp(
    conn,
    "list_revisions",
    "SELECT id, page_id, version, title, content, page_type, parent_id, position, search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet FROM page_revisions WHERE page_id = ? ORDER BY captured_at DESC, rowid DESC LIMIT ?",
    &[&page_id, &limit_50],
  );
  // pages/repo/revisions.rs:29-33 (`LIST_OPERATIONS_SQL`)
  print_eqp(
    conn,
    "list_operations",
    "SELECT id, operation_kind, target_page_id, target_attachment_id, before_revision_id, after_revision_id, actor, status, created_at FROM operation_log ORDER BY created_at DESC, rowid DESC LIMIT ?",
    &[&limit_50],
  );
  // pages/repo/trash.rs:3-7 (`LIST_TRASHED_PAGES_SQL`)
  print_eqp(
    conn,
    "list_trashed_pages",
    "SELECT id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version FROM pages WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC",
    &[],
  );
  // attachments/repo.rs:130-135 (`LIST_ATTACHMENTS_PAGE_SQL.living`)
  print_eqp(
    conn,
    "list_attachments_page",
    "SELECT id, mime_type, byte_size, kind, (extracted_text IS NOT NULL AND extracted_text <> '') AS has_extracted_text, original_name FROM attachments WHERE deleted_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT ? OFFSET ?",
    &[&limit_50, &offset_0],
  );
  // attachments/repo.rs:157-158 (`COUNT_ATTACHMENTS_SQL.living`)
  print_eqp(
    conn,
    "list_attachments_count",
    "SELECT COUNT(*) FROM attachments WHERE deleted_at IS NULL",
    &[],
  );
  // attachments/repo.rs:112-117 (`LIST_ATTACHMENTS_SQL.living`)
  print_eqp(
    conn,
    "list_attachments",
    "SELECT id, mime_type, byte_size, kind, NULL AS extracted_text, original_name, checksum, created_at, deleted_at FROM attachments WHERE deleted_at IS NULL ORDER BY created_at DESC",
    &[],
  );
}

#[tokio::test]
#[ignore = "WP-3E pragma readback and 3-tier EXPLAIN QUERY PLAN diagnostics; run with -- --ignored --nocapture"]
async fn wp3e_sqlite_verification() {
  let dir = TempDir::new();

  // 1. Effective baseline pragma readbacks on a fresh DbWorker file-backed WAL DB.
  let probe_path = dir.join("probe.sqlite");
  let probe_worker = DbWorker::start(probe_path, test_logger())
    .await
    .expect("probe worker");
  let pragma_line = probe_worker
    .submit(|conn| Ok(read_pragmas_report(conn)))
    .await
    .expect("read pragmas");
  probe_worker.close(Duration::from_secs(5)).await;
  println!("\n=== EFFECTIVE BASELINE PRAGMAS (DbWorker) ===\n  {pragma_line}");

  // 2. Three-tier exact-production-SQL EXPLAIN QUERY PLAN diagnostics.
  for spec in TIERS {
    let db_path = dir.join(format!("verify-{}.sqlite", spec.name.to_lowercase()));
    let seed_t0 = Instant::now();
    seed_tier(&db_path, spec).await;
    let file_mb = std::fs::metadata(&db_path)
      .map(|m| m.len() as f64 / (1024.0 * 1024.0))
      .unwrap_or(0.0);
    println!(
      "\n=== TIER: {} ({} pages, {} rev, {} att, {:.1} MiB on disk, seeded in {:.2}s) ===",
      spec.name,
      spec.pages,
      spec.revisions,
      spec.attachments,
      file_mb,
      seed_t0.elapsed().as_secs_f64()
    );

    let tier_name = spec.name;
    let worker = DbWorker::start(db_path, test_logger())
      .await
      .expect("verify worker");
    worker
      .submit(move |conn| {
        explain_hot_queries(conn, tier_name);
        Ok(())
      })
      .await
      .expect("verify submit");
    worker.close(Duration::from_secs(5)).await;
  }
}

#[tokio::test]
#[ignore = "WP-2-B3 backlink SQL benchmark for GET /api/pages/tree; run with -- --ignored --nocapture"]
async fn wp2b3_tree_backlink_benchmark() {
  use rtwiki_lib::features::pages::repo::count_backlinks_by_target_core;
  use std::collections::HashMap;

  const TREE_SUMMARY_SQL: &str =
    "SELECT id, title, preview_text, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version
     FROM pages
     WHERE deleted_at IS NULL
     ORDER BY parent_id, position, id";

  const STATIC_BACKLINKS_SQL: &str = "SELECT pl.target_id, COUNT(*) AS c
     FROM page_links pl
     INNER JOIN pages src ON src.id = pl.source_id
     WHERE src.deleted_at IS NULL
     GROUP BY pl.target_id";

  const SINGLE_LEFT_JOIN_SQL: &str =
    "WITH bl AS (
       SELECT pl.target_id, COUNT(*) AS c
       FROM page_links pl
       INNER JOIN pages src ON src.id = pl.source_id
       WHERE src.deleted_at IS NULL
       GROUP BY pl.target_id
     )
     SELECT p.id, p.title, p.preview_text, p.page_type, p.parent_id, p.position, p.created_at, p.updated_at, p.deleted_at, p.version, p.icon, p.color, p.is_template, p.is_snippet, p.structure_version, COALESCE(bl.c, 0) AS backlink_count
     FROM pages p
     LEFT JOIN bl ON bl.target_id = p.id
     WHERE p.deleted_at IS NULL
     ORDER BY p.parent_id, p.position, p.id";

  fn run_strategy_a(conn: &mut Connection) -> (usize, i64) {
    let mut ids = Vec::new();
    {
      let mut stmt = conn.prepare_cached(TREE_SUMMARY_SQL).unwrap();
      let mut rows = stmt.query([]).unwrap();
      while let Some(row) = rows.next().unwrap() {
        ids.push(row.get::<_, String>(0).unwrap());
      }
    }
    let counts = count_backlinks_by_target_core(conn, &ids).unwrap();
    let sum: i64 = ids
      .iter()
      .map(|id| counts.get(id).copied().unwrap_or(0))
      .sum();
    (ids.len(), sum)
  }

  fn run_strategy_b(conn: &mut Connection) -> (usize, i64) {
    let mut ids = Vec::new();
    {
      let mut stmt = conn.prepare_cached(TREE_SUMMARY_SQL).unwrap();
      let mut rows = stmt.query([]).unwrap();
      while let Some(row) = rows.next().unwrap() {
        ids.push(row.get::<_, String>(0).unwrap());
      }
    }
    let mut counts: HashMap<String, i64> = HashMap::new();
    {
      let mut stmt = conn.prepare_cached(STATIC_BACKLINKS_SQL).unwrap();
      let mut rows = stmt.query([]).unwrap();
      while let Some(row) = rows.next().unwrap() {
        counts.insert(
          row.get::<_, String>(0).unwrap(),
          row.get::<_, i64>(1).unwrap(),
        );
      }
    }
    let sum: i64 = ids
      .iter()
      .map(|id| counts.get(id).copied().unwrap_or(0))
      .sum();
    (ids.len(), sum)
  }

  fn run_strategy_c(conn: &mut Connection) -> (usize, i64) {
    let mut stmt = conn.prepare_cached(SINGLE_LEFT_JOIN_SQL).unwrap();
    let mut rows = stmt.query([]).unwrap();
    let mut count = 0usize;
    let mut sum = 0i64;
    while let Some(row) = rows.next().unwrap() {
      let _id: String = row.get(0).unwrap();
      let bl: i64 = row.get(15).unwrap();
      count += 1;
      sum += bl;
    }
    (count, sum)
  }

  let dir = TempDir::new();
  for spec in TIERS {
    let db_path = dir.join(format!("tree-bench-{}.sqlite", spec.name.to_lowercase()));
    seed_tier(&db_path, spec).await;
    let worker = DbWorker::start(db_path, test_logger())
      .await
      .expect("bench worker");
    let tier_name = spec.name;
    worker
      .submit(move |conn| {
        println!("\n=== WP-2-B3 TREE BACKLINK BENCH ({tier_name}) ===");
        print_eqp(conn, "tree_summary", TREE_SUMMARY_SQL, &[]);
        print_eqp(conn, "static_backlinks", STATIC_BACKLINKS_SQL, &[]);
        print_eqp(conn, "single_left_join", SINGLE_LEFT_JOIN_SQL, &[]);

        // Warmup & parity check
        let a0 = run_strategy_a(conn);
        let b0 = run_strategy_b(conn);
        let c0 = run_strategy_c(conn);
        assert_eq!(a0, b0, "Strategy A vs B parity mismatch");
        assert_eq!(a0, c0, "Strategy A vs C parity mismatch");

        let iters = 25;
        let bench = |name: &str, f: fn(&mut Connection) -> (usize, i64), conn: &mut Connection| {
          let mut times = Vec::with_capacity(iters);
          for _ in 0..iters {
            let t0 = Instant::now();
            let _ = f(conn);
            times.push(t0.elapsed().as_micros());
          }
          times.sort_unstable();
          let med = times[iters / 2];
          let p95 = times[(iters * 95) / 100];
          println!(
            "  {name:24} median={med:>7}us  p95={p95:>7}us  rows={} links_sum={}",
            a0.0, a0.1
          );
        };

        bench("A: chunked IN (500)", run_strategy_a, conn);
        bench("B: static GROUP BY", run_strategy_b, conn);
        bench("C: single LEFT JOIN CTE", run_strategy_c, conn);
        Ok(())
      })
      .await
      .expect("bench submit");
    worker.close(Duration::from_secs(5)).await;
  }
}
