//! WP-3E reproducible Rust-native SQLite tuning & `EXPLAIN QUERY PLAN` benchmark.
//!
//! Exercises actual `rusqlite 0.43.0` (bundled), `DbWorker`, and production
//! repository queries against file-backed WAL databases with locked F3
//! durability pragmas (`page_size = 8192`, `auto_vacuum = INCREMENTAL`,
//! `journal_mode = WAL`, `synchronous = FULL`, `foreign_keys = ON`,
//! `busy_timeout = 5000`).
//!
//! Run in release mode:
//! `cargo test --release --locked --test sqlite_tuning_bench -- --ignored --nocapture`

mod common;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::attachments::models::AttachmentVisibility;
use rtwiki_lib::features::attachments::repo::{
  get_attachment_download_core, read_attachment_chunk_core,
};
use rtwiki_lib::features::pages::models::ListPagesOptions;
use rtwiki_lib::features::pages::repo::{
  get_page_core, get_parent_id_core, list_child_refs_core, list_operations_core, list_pages_core,
  list_revisions_core, list_trashed_pages_core,
};
use rusqlite::{params, Connection};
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
    blob_bytes: 256 * 1024, // ~5 MB
  },
  TierSpec {
    name: "Medium",
    pages: 1_000,
    revisions: 2_000,
    attachments: 100,
    blob_bytes: 512 * 1024, // ~50 MB
  },
  TierSpec {
    name: "Large",
    pages: 5_000,
    revisions: 10_000,
    attachments: 300,
    blob_bytes: 850 * 1024, // ~250 MB
  },
];

#[derive(Clone, Copy)]
enum Variant {
  Baseline,
  Cache16M,
  Cache32M,
  Cache64M,
  TempStoreMemory,
}

impl Variant {
  fn name(self) -> &'static str {
    match self {
      Self::Baseline => "baseline",
      Self::Cache16M => "cache_size=-16384",
      Self::Cache32M => "cache_size=-32768",
      Self::Cache64M => "cache_size=-65536",
      Self::TempStoreMemory => "temp_store=MEMORY",
    }
  }

  fn apply(self, conn: &Connection) {
    match self {
      Self::Baseline => conn
        .pragma_update(None, "cache_size", -2000_i64)
        .expect("set baseline cache_size -2000"),
      Self::Cache16M => conn
        .pragma_update(None, "cache_size", -16384_i64)
        .expect("set cache_size -16384"),
      Self::Cache32M => conn
        .pragma_update(None, "cache_size", -32768_i64)
        .expect("set cache_size -32768"),
      Self::Cache64M => conn
        .pragma_update(None, "cache_size", -65536_i64)
        .expect("set cache_size -65536"),
      Self::TempStoreMemory => {
        conn
          .pragma_update(None, "cache_size", -2000_i64)
          .expect("reset cache_size -2000");
        conn
          .pragma_update(None, "temp_store", "MEMORY")
          .expect("set temp_store MEMORY");
      }
    }
  }
}

const VARIANTS: &[Variant] = &[
  Variant::Baseline,
  Variant::Cache16M,
  Variant::Cache32M,
  Variant::Cache64M,
  Variant::TempStoreMemory,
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
            "INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version)
             VALUES (?1, ?2, ?3, 'markdown', ?4, ?5, ?6, ?7, ?8, 1, NULL, NULL, 0, 0, 1)",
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
          let content = if i % 25 == 0 {
            format!("# {title}\n\n{body}\nSpecial marker: needle_token_{i}")
          } else {
            format!("# {title}\n\n{body}")
          };
          ins_page
            .execute(params![id, title, content, parent, (i as i64), now, now, deleted])
            .expect("insert page");
          ins_search
            .execute(params![id, title, content])
            .expect("insert search");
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

fn explain_hot_queries(conn: &Connection, tier_name: &str) {
  // Exact production SQL statements from pages/repo/{search,hierarchy,revisions,trash}.rs
  // and attachments/repo.rs (with representative bound literals for EXPLAIN QUERY PLAN).
  let queries: &[(&str, &str)] = &[
    (
      "tree_list",
      "SELECT id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version FROM pages WHERE deleted_at IS NULL ORDER BY updated_at DESC, rowid DESC LIMIT 5000 OFFSET 0",
    ),
    (
      "list_child_refs_child",
      "SELECT id, position FROM pages WHERE parent_id = 'page-00001' AND deleted_at IS NULL ORDER BY position, rowid",
    ),
    (
      "list_child_refs_root",
      "SELECT id, position FROM pages WHERE parent_id IS NULL AND deleted_at IS NULL ORDER BY position, rowid",
    ),
    (
      "content_search_like",
      "SELECT p.id, p.title, p.content, p.page_type, p.parent_id, p.position, p.created_at, p.updated_at, p.deleted_at, p.version, p.icon, p.color, p.is_template, p.is_snippet, p.structure_version FROM pages p INNER JOIN search_index si ON si.page_id = p.id WHERE p.deleted_at IS NULL AND (si.title LIKE '%needle_token%' ESCAPE '\\' OR si.content LIKE '%needle_token%' ESCAPE '\\') ORDER BY p.updated_at DESC, p.rowid DESC LIMIT 50 OFFSET 0",
    ),
    (
      "list_revisions",
      "SELECT id, page_id, version, title, content, page_type, parent_id, position, search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet FROM page_revisions WHERE page_id = 'page-00001' ORDER BY captured_at DESC, rowid DESC LIMIT 50",
    ),
    (
      "list_operations",
      "SELECT id, operation_kind, target_page_id, target_attachment_id, before_revision_id, after_revision_id, actor, status, created_at FROM operation_log ORDER BY created_at DESC, rowid DESC LIMIT 50",
    ),
    (
      "list_trashed_pages",
      "SELECT id, title, content, page_type, parent_id, position, created_at, updated_at, deleted_at, version, icon, color, is_template, is_snippet, structure_version FROM pages WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC",
    ),
    (
      "list_attachments_page",
      "SELECT id, mime_type, byte_size, kind, (extracted_text IS NOT NULL AND extracted_text <> '') AS has_extracted_text, original_name FROM attachments WHERE deleted_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT 50 OFFSET 0",
    ),
    (
      "list_attachments",
      "SELECT id, mime_type, byte_size, kind, NULL AS extracted_text, original_name, checksum, created_at, deleted_at FROM attachments WHERE deleted_at IS NULL ORDER BY created_at DESC",
    ),
  ];

  println!("\n=== EXPLAIN QUERY PLAN ({tier_name} DB) ===");
  for (label, sql) in queries {
    let mut stmt = conn
      .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
      .expect("prepare eqp");
    let rows = stmt
      .query_map([], |r| r.get::<_, String>(3))
      .expect("run eqp");
    println!("  [{label}]");
    for detail in rows.flatten() {
      println!("    {detail}");
    }
  }
}

#[derive(Default, Clone)]
struct RunMetrics {
  cold_open_tree_ms: f64,
  page_read_ms: f64,
  hierarchy_walk_ms: f64,
  content_search_ms: f64,
  revisions_ops_ms: f64,
  trash_list_ms: f64,
  page_write_ms: f64,
  att_200_stream_ms: f64,
  att_304_meta_ms: f64,
}

async fn run_one(db_path: &Path, spec: &TierSpec, variant: Variant) -> RunMetrics {
  let t0 = Instant::now();
  let worker = DbWorker::start(db_path.to_path_buf(), test_logger())
    .await
    .expect("start worker");
  let pages = spec.pages;
  let attachments = spec.attachments;

  let metrics = worker
    .submit(move |conn: &mut Connection| {
      variant.apply(conn);

      let opts = ListPagesOptions {
        limit: 5_000,
        offset: 0,
        search: None,
        template: false,
        snippet: false,
      };
      let list = list_pages_core(conn, &opts).expect("tree list");
      assert!(!list.pages.is_empty());
      let cold_open_tree_ms = t0.elapsed().as_secs_f64() * 1000.0;

      // Single-page reads (50 reads)
      let t = Instant::now();
      for i in 0..50 {
        let id = format!("page-{:05}", (i * 19) % pages);
        let _ = get_page_core(conn, &id).expect("get_page");
      }
      let page_read_ms = t.elapsed().as_secs_f64() * 1000.0;

      // Hierarchy walks (20 parents + root + parent lookups)
      let t = Instant::now();
      let _ = list_child_refs_core(conn, None).expect("root children");
      for p in 0..20 {
        let pid = format!("page-{p:05}");
        let _ = list_child_refs_core(conn, Some(&pid)).expect("children");
        let _ = get_parent_id_core(conn, &pid).expect("parent");
      }
      let hierarchy_walk_ms = t.elapsed().as_secs_f64() * 1000.0;

      // Content search (5 queries)
      let t = Instant::now();
      let search_opts = ListPagesOptions {
        limit: 50,
        offset: 0,
        search: Some("needle_token".to_string()),
        template: false,
        snippet: false,
      };
      for _ in 0..5 {
        let res = list_pages_core(conn, &search_opts).expect("search");
        assert!(!res.pages.is_empty());
      }
      let content_search_ms = t.elapsed().as_secs_f64() * 1000.0;

      // Revisions + operations (20 calls)
      let t = Instant::now();
      for i in 0..20 {
        let pid = format!("page-{:05}", i % pages);
        let _ = list_revisions_core(conn, &pid, 50).expect("revisions");
      }
      let _ = list_operations_core(conn, 50).expect("operations");
      let revisions_ops_ms = t.elapsed().as_secs_f64() * 1000.0;

      // Trash listing (10 calls)
      let t = Instant::now();
      for _ in 0..10 {
        let _ = list_trashed_pages_core(conn).expect("trash");
      }
      let trash_list_ms = t.elapsed().as_secs_f64() * 1000.0;

      // Page + search_index update (5 synchronous=FULL commits; excludes revision/op-log inserts)
      let t = Instant::now();
      for w in 0..5 {
        conn
          .execute_batch("BEGIN IMMEDIATE")
          .expect("begin immediate");
        let title = format!("Updated Bench Title {w}");
        conn
          .execute(
            "UPDATE pages SET title = ?1, updated_at = '2026-01-15T12:05:00.000Z', version = version + 1 WHERE id = 'page-00000'",
            params![title],
          )
          .expect("update page");
        conn
          .execute(
            "UPDATE search_index SET title = ?1 WHERE page_id = 'page-00000'",
            params![title],
          )
          .expect("update search");
        conn.execute_batch("COMMIT").expect("commit");
      }
      let page_write_ms = t.elapsed().as_secs_f64() * 1000.0;

      // Attachment 200 chunked BLOB streaming vs 304 metadata-only (5 attachments)
      let att_count = attachments.min(5);
      let t = Instant::now();
      for a in 0..att_count {
        let aid = format!("att-{a:04}");
        let dl = get_attachment_download_core(conn, &aid, AttachmentVisibility::Living)
          .expect("dl")
          .expect("exists");
        let total = dl.blob_len.unwrap_or(0);
        let mut offset = 1_i64;
        while offset <= total {
          let chunk = read_attachment_chunk_core(conn, &aid, offset, AttachmentVisibility::Living)
            .expect("chunk")
            .unwrap_or_default();
          if chunk.is_empty() {
            break;
          }
          offset += chunk.len() as i64;
        }
      }
      let att_200_stream_ms = t.elapsed().as_secs_f64() * 1000.0;

      let t = Instant::now();
      for a in 0..att_count {
        let aid = format!("att-{a:04}");
        let _ = get_attachment_download_core(conn, &aid, AttachmentVisibility::Living)
          .expect("dl 304")
          .expect("exists");
      }
      let att_304_meta_ms = t.elapsed().as_secs_f64() * 1000.0;

      Ok(RunMetrics {
        cold_open_tree_ms,
        page_read_ms,
        hierarchy_walk_ms,
        content_search_ms,
        revisions_ops_ms,
        trash_list_ms,
        page_write_ms,
        att_200_stream_ms,
        att_304_meta_ms,
      })
    })
    .await
    .expect("run submit");

  worker.close(Duration::from_secs(10)).await;
  metrics
}

fn median(mut vals: Vec<f64>) -> f64 {
  vals.sort_by(|a, b| a.total_cmp(b));
  vals[vals.len() / 2]
}

#[tokio::test]
#[ignore = "WP-3E reproducible SQLite tuning benchmark; run with --release -- --ignored --nocapture"]
async fn wp3e_sqlite_tuning_benchmark() {
  let dir = TempDir::new();

  // 1. Effective baseline pragma readbacks on a fresh DbWorker file-backed WAL DB.
  let probe_path = dir.join("probe.sqlite");
  let probe_worker = DbWorker::start(probe_path.clone(), test_logger())
    .await
    .expect("probe worker");
  let pragma_line = probe_worker
    .submit(|conn| Ok(read_pragmas_report(conn)))
    .await
    .expect("read pragmas");
  probe_worker.close(Duration::from_secs(5)).await;
  println!("\n=== EFFECTIVE BASELINE PRAGMAS (DbWorker) ===\n  {pragma_line}");

  // 2. Seed and benchmark each tier across 3 runs per variant.
  for spec in TIERS {
    let db_path = dir.join(format!("bench-{}.sqlite", spec.name.to_lowercase()));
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

    {
      let tier_name = spec.name;
      let worker = DbWorker::start(db_path.clone(), test_logger())
        .await
        .expect("eqp worker");
      worker
        .submit(move |conn| {
          explain_hot_queries(conn, tier_name);
          Ok(())
        })
        .await
        .expect("eqp");
      worker.close(Duration::from_secs(5)).await;
    }

    let mut baseline_med: Option<RunMetrics> = None;

    for &variant in VARIANTS {
      let mut runs = Vec::with_capacity(3);
      for _ in 0..3 {
        runs.push(run_one(&db_path, spec, variant).await);
      }
      let med = RunMetrics {
        cold_open_tree_ms: median(runs.iter().map(|r| r.cold_open_tree_ms).collect()),
        page_read_ms: median(runs.iter().map(|r| r.page_read_ms).collect()),
        hierarchy_walk_ms: median(runs.iter().map(|r| r.hierarchy_walk_ms).collect()),
        content_search_ms: median(runs.iter().map(|r| r.content_search_ms).collect()),
        revisions_ops_ms: median(runs.iter().map(|r| r.revisions_ops_ms).collect()),
        trash_list_ms: median(runs.iter().map(|r| r.trash_list_ms).collect()),
        page_write_ms: median(runs.iter().map(|r| r.page_write_ms).collect()),
        att_200_stream_ms: median(runs.iter().map(|r| r.att_200_stream_ms).collect()),
        att_304_meta_ms: median(runs.iter().map(|r| r.att_304_meta_ms).collect()),
      };

      let delta = |cur: f64, base: f64| -> f64 {
        if base > 0.0 {
          ((cur - base) / base) * 100.0
        } else {
          0.0
        }
      };

      if let Some(ref b) = baseline_med {
        println!(
          "  {:18} | tree={:6.2}ms ({:+5.1}%) read={:5.2}ms ({:+5.1}%) hier={:5.2}ms ({:+5.1}%) search={:6.2}ms ({:+5.1}%) rev={:5.2}ms ({:+5.1}%) trash={:5.2}ms ({:+5.1}%) write={:5.2}ms ({:+5.1}%) att200={:6.2}ms att304={:5.2}ms",
          variant.name(),
          med.cold_open_tree_ms, delta(med.cold_open_tree_ms, b.cold_open_tree_ms),
          med.page_read_ms, delta(med.page_read_ms, b.page_read_ms),
          med.hierarchy_walk_ms, delta(med.hierarchy_walk_ms, b.hierarchy_walk_ms),
          med.content_search_ms, delta(med.content_search_ms, b.content_search_ms),
          med.revisions_ops_ms, delta(med.revisions_ops_ms, b.revisions_ops_ms),
          med.trash_list_ms, delta(med.trash_list_ms, b.trash_list_ms),
          med.page_write_ms, delta(med.page_write_ms, b.page_write_ms),
          med.att_200_stream_ms,
          med.att_304_meta_ms,
        );
      } else {
        println!(
          "  {:18} | tree={:6.2}ms          read={:5.2}ms          hier={:5.2}ms          search={:6.2}ms          rev={:5.2}ms          trash={:5.2}ms          write={:5.2}ms          att200={:6.2}ms att304={:5.2}ms",
          variant.name(),
          med.cold_open_tree_ms,
          med.page_read_ms,
          med.hierarchy_walk_ms,
          med.content_search_ms,
          med.revisions_ops_ms,
          med.trash_list_ms,
          med.page_write_ms,
          med.att_200_stream_ms,
          med.att_304_meta_ms,
        );
        baseline_med = Some(med);
      }
    }
  }
}

#[tokio::test]
#[ignore = "WP-3E EXPLAIN QUERY PLAN verification across Small/Medium/Large tiers; run with -- --ignored --nocapture"]
async fn wp3e_explain_query_plans_all_tiers() {
  let dir = TempDir::new();
  for spec in TIERS {
    let db_path = dir.join(format!("eqp-{}.sqlite", spec.name.to_lowercase()));
    seed_tier(&db_path, spec).await;
    let tier_name = spec.name;
    let worker = DbWorker::start(db_path, test_logger())
      .await
      .expect("eqp worker");
    worker
      .submit(move |conn| {
        explain_hot_queries(conn, tier_name);
        Ok(())
      })
      .await
      .expect("eqp");
    worker.close(Duration::from_secs(5)).await;
  }
}
