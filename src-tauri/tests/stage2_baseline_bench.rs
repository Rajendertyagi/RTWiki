//! WP-2-B0 Stage 2 performance baseline benchmarks (1k and 5k seeded corpora).
//!
//! Benchmarks the pre-WP-2-B backend paths on deterministic file-backed WAL
//! databases with production pragmas:
//! - Existing backlink-count query (`count_backlinks_by_target_core`) + `EXPLAIN QUERY PLAN`
//! - Existing paginated `list_pages` loop (`limit=200`) wall time, request count, and exact JSON wire bytes
//! - Single-page document read (`get_page_core` + JSON serialization) across 20 distinct living pages
//!
//! Also provides `seed_stage2_baseline_corpora` to emit identical `1k.sqlite`
//! and `5k.sqlite` databases for `scripts/measure-stage2-baseline.ts`.
//!
//! Run with:
//! `cargo test --release --locked --manifest-path src-tauri/Cargo.toml --test stage2_baseline_bench stage2_baseline_benchmarks -- --ignored --exact --nocapture`

mod common;

use common::{test_logger, TempDir};
use rtwiki_lib::core::db::DbWorker;
use rtwiki_lib::features::pages::models::{
  CreatePageInput, ListPagesOptions, NoteIcon, PageType, UpdatePageInput,
};
use rtwiki_lib::features::pages::preview::extract_page_preview_text;
use rtwiki_lib::features::pages::{repo, service};
use rusqlite::{params, Connection, ToSql};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct CorpusSpec {
  name: &'static str,
  pages: usize,
}

const CORPORA: &[CorpusSpec] = &[
  CorpusSpec {
    name: "1k",
    pages: 1_000,
  },
  CorpusSpec {
    name: "5k",
    pages: 5_000,
  },
];

fn is_trashed(i: usize) -> bool {
  // Keep roots (0..20) and level-1 parents (20..200) living so no living page
  // has a trashed parent. Trashes 20 pages on 1k (980 living) and 120 on 5k
  // (4,880 living).
  i >= 200 && (i - 200) % 40 == 39
}

fn page_id(i: usize) -> String {
  format!("page-{i:05}")
}

fn page_title(i: usize) -> String {
  if i.is_multiple_of(17) {
    format!("Architecture Spec {i:05}")
  } else {
    format!("Wiki Page {i:05}")
  }
}

async fn seed_corpus(db_path: &Path, pages: usize) -> (usize, usize, usize) {
  let worker = DbWorker::start(db_path.to_path_buf(), test_logger())
    .await
    .expect("start seed worker");

  let (living_count, trashed_count, link_count) = worker
    .submit(move |conn: &mut Connection| {
      let tx = conn.transaction().expect("begin seed tx");
      let body = "RTWiki Stage 2 baseline paragraph with architecture notes, durability guarantees, checkpoint behavior, and link resolution context. ".repeat(15);
      let mut living = 0usize;
      let mut trashed = 0usize;
      let mut links = 0usize;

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
          let id = page_id(i);
          let title = page_title(i);
          let parent: Option<String> = if i < 20 {
            None
          } else if i < 200 {
            Some(page_id(i % 20))
          } else {
            Some(page_id(20 + (i % 180)))
          };
          // Deterministic distinct timestamps so ordering is stable across runs.
          let secs = i % 60;
          let mins = (i / 60) % 60;
          let hours = (i / 3600) % 24;
          let ts = format!("2026-01-15T{hours:02}:{mins:02}:{secs:02}.000Z");
          let deleted: Option<&str> = if is_trashed(i) {
            trashed += 1;
            Some(&ts)
          } else {
            living += 1;
            None
          };
          let markdown = format!("# {title}\n\nMarker: stage2-doc-{i:05}\n\n{body}");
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
              i as i64,
              ts,
              ts,
              deleted
            ])
            .expect("insert page");
          ins_search
            .execute(params![id, title, markdown])
            .expect("insert search");
        }
      }

      {
        let mut ins_link = tx
          .prepare("INSERT INTO page_links (source_id, target_id) VALUES (?1, ?2)")
          .expect("prep ins_link");
        let mut seen = HashSet::with_capacity(4);
        for i in 0..pages {
          seen.clear();
          let src = page_id(i);
          let targets = [(i + 1) % 200, (i + 7) % pages, (i + 31) % pages];
          for t in targets {
            if t != i && seen.insert(t) {
              ins_link
                .execute(params![src, page_id(t)])
                .expect("insert page_link");
              links += 1;
            }
          }
        }
      }

      tx.commit().expect("commit seed tx");
      conn
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint");
      Ok((living, trashed, links))
    })
    .await
    .expect("seed submit");

  worker.close(Duration::from_secs(10)).await;
  (living_count, trashed_count, link_count)
}

fn percentile_ms(samples: &[f64], pct: f64) -> f64 {
  let mut sorted = samples.to_vec();
  sorted.sort_by(|a, b| a.total_cmp(b));
  let idx = ((sorted.len() as f64 - 1.0) * pct).round() as usize;
  sorted[idx.min(sorted.len() - 1)]
}

fn stats_line(label: &str, samples: &[f64]) -> String {
  let mut sorted = samples.to_vec();
  sorted.sort_by(|a, b| a.total_cmp(b));
  let min = sorted[0];
  let p50 = percentile_ms(&sorted, 0.50);
  let p95 = percentile_ms(&sorted, 0.95);
  let max = sorted[sorted.len() - 1];
  format!(
    "{label}: n={} min={min:.3}ms p50={p50:.3}ms p95={p95:.3}ms max={max:.3}ms",
    sorted.len()
  )
}

fn print_eqp(conn: &Connection, label: &str, sql: &str, bound: &[&dyn ToSql]) {
  let mut stmt = conn
    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
    .expect("prepare eqp");
  let rows = stmt
    .query_map(bound, |r| r.get::<_, String>(3))
    .expect("run eqp");
  println!("  [EQP {label}]");
  for detail in rows.flatten() {
    println!("    {detail}");
  }
}

#[tokio::test]
#[ignore = "WP-2-B0 baseline benchmark; run explicitly in release mode"]
async fn stage2_baseline_benchmarks() {
  let temp = TempDir::new();
  println!("=== WP-2-B0 Stage 2 Backend Baseline Benchmarks ===");

  for spec in CORPORA {
    let db_path = temp.join(format!("{}.sqlite", spec.name));
    let (living, trashed, links) = seed_corpus(&db_path, spec.pages).await;
    let db_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    println!(
      "\n--- Tier {} (pages={}, living={}, trashed={}, links={}, db_bytes={}) ---",
      spec.name, spec.pages, living, trashed, links, db_bytes
    );

    let worker = DbWorker::start(db_path.clone(), test_logger())
      .await
      .expect("open bench worker");

    let living_ids: Vec<String> = (0..spec.pages)
      .filter(|&i| !is_trashed(i))
      .map(page_id)
      .collect();
    let window_200_ids: Vec<String> = living_ids.iter().take(200).cloned().collect();

    // 1. EXPLAIN QUERY PLAN for count_backlinks_by_target_core (representative 3-id IN list)
    worker
      .submit(|conn: &mut Connection| {
        let eqp_sql = "SELECT pl.target_id AS target_id, COUNT(*) AS c \
                       FROM page_links pl \
                       INNER JOIN pages p ON p.id = pl.source_id \
                       WHERE pl.target_id IN (?, ?, ?) AND p.deleted_at IS NULL \
                       GROUP BY pl.target_id";
        let p0 = "page-00000";
        let p1 = "page-00001";
        let p2 = "page-00002";
        print_eqp(
          conn,
          "count_backlinks_by_target_core",
          eqp_sql,
          &[&p0, &p1, &p2],
        );
        Ok(())
      })
      .await
      .expect("eqp submit");

    // 2. Benchmark count_backlinks_by_target_core (200-ID page window & full living set)
    let w_ids = window_200_ids.clone();
    let all_ids = living_ids.clone();
    let (win_samples, all_samples, total_backlinks_sum) = worker
      .submit(move |conn: &mut Connection| {
        for _ in 0..3 {
          let _ = repo::count_backlinks_by_target_core(conn, &w_ids).expect("warmup win");
          let _ = repo::count_backlinks_by_target_core(conn, &all_ids).expect("warmup all");
        }
        let mut win_ms = Vec::with_capacity(20);
        for _ in 0..20 {
          let t0 = Instant::now();
          let map = repo::count_backlinks_by_target_core(conn, &w_ids).expect("bench win");
          assert!(!map.is_empty());
          win_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let mut all_ms = Vec::with_capacity(20);
        let mut last_sum = 0i64;
        for _ in 0..20 {
          let t0 = Instant::now();
          let map = repo::count_backlinks_by_target_core(conn, &all_ids).expect("bench all");
          last_sum = map.values().sum();
          all_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        Ok((win_ms, all_ms, last_sum))
      })
      .await
      .expect("backlink bench");

    println!(
      "  {}",
      stats_line("count_backlinks_by_target_core (200 IDs)", &win_samples)
    );
    println!(
      "  {} (living_backlinks_sum={total_backlinks_sum})",
      stats_line(
        &format!("count_backlinks_by_target_core (all {} living IDs)", living),
        &all_samples
      )
    );

    // 3. Benchmark existing paginated service::list_pages loop (limit=50, matching live listAllPages)
    let mut list_loop_ms = Vec::with_capacity(10);
    let mut req_count = 0usize;
    let mut total_wire_bytes = 0usize;
    let mut total_pages_seen = 0usize;

    for run in 0..12 {
      let t0 = Instant::now();
      let mut offset = 0i64;
      let mut run_reqs = 0usize;
      let mut run_bytes = 0usize;
      let mut run_pages = 0usize;
      loop {
        let res = service::list_pages(
          &worker,
          &ListPagesOptions {
            search: None,
            limit: 50,
            offset,
            template: false,
            snippet: false,
          },
        )
        .await
        .expect("list_pages");
        let bytes = serde_json::to_vec(&res)
          .expect("serialize PageListResult")
          .len();
        run_reqs += 1;
        run_bytes += bytes;
        run_pages += res.pages.len();
        offset += res.pages.len() as i64;
        if offset >= res.total || res.pages.is_empty() {
          break;
        }
      }
      let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
      if run >= 2 {
        list_loop_ms.push(elapsed);
        req_count = run_reqs;
        total_wire_bytes = run_bytes;
        total_pages_seen = run_pages;
      }
    }
    assert_eq!(total_pages_seen, living);
    println!(
      "  {} | requests={req_count} wire_bytes={total_wire_bytes} ({:.2} MiB)",
      stats_line("paginated list_pages(limit=50) full load", &list_loop_ms),
      total_wire_bytes as f64 / (1024.0 * 1024.0)
    );

    // 4. Benchmark single get_page_core + JSON serialization across 20 distinct living pages
    let sample_ids: Vec<String> = (0..20).map(page_id).collect();
    let (get_samples, avg_doc_bytes) = worker
      .submit(move |conn: &mut Connection| {
        for id in &sample_ids {
          let _ = repo::get_page_core(conn, id).expect("warmup get_page");
        }
        let mut times = Vec::with_capacity(sample_ids.len());
        let mut byte_sum = 0usize;
        for id in &sample_ids {
          let t0 = Instant::now();
          let page = repo::get_page_core(conn, id)
            .expect("get_page")
            .expect("page exists");
          let bytes = serde_json::to_vec(&page).expect("serialize page").len();
          byte_sum += bytes;
          times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        Ok((times, byte_sum / sample_ids.len()))
      })
      .await
      .expect("get_page bench");

    println!(
      "  {} | avg_doc_json_bytes={avg_doc_bytes}",
      stats_line("get_page_core + JSON serialize (20 pages)", &get_samples)
    );

    worker.close(Duration::from_secs(10)).await;
  }
}

#[tokio::test]
#[ignore = "Helper used by scripts/measure-stage2-baseline.ts to emit reproducible 1k/5k SQLite corpora"]
async fn seed_stage2_baseline_corpora() {
  let out_dir = PathBuf::from(
    std::env::var("STAGE2_SEED_OUT_DIR")
      .expect("STAGE2_SEED_OUT_DIR must be set to an output directory"),
  );
  std::fs::create_dir_all(&out_dir).expect("create seed out dir");
  for spec in CORPORA {
    let db_path = out_dir.join(format!("{}.sqlite", spec.name));
    if db_path.exists() {
      let _ = std::fs::remove_file(&db_path);
    }
    let _ = std::fs::remove_file(out_dir.join(format!("{}.sqlite-wal", spec.name)));
    let _ = std::fs::remove_file(out_dir.join(format!("{}.sqlite-shm", spec.name)));
    let (living, trashed, links) = seed_corpus(&db_path, spec.pages).await;
    println!(
      "SEEDED {} -> {} (living={}, trashed={}, links={})",
      spec.name,
      db_path.display(),
      living,
      trashed,
      links
    );
  }
}

#[tokio::test]
#[ignore = "WP-2-C write-reduction benchmark; run explicitly in release mode"]
async fn wp2c_write_reduction_benchmarks() {
  let temp = TempDir::new();
  let db_path = temp.join("wp2c_bench.sqlite");
  let worker = DbWorker::start(db_path, test_logger())
    .await
    .expect("start wp2c bench worker");

  let target = service::create_page(
    &worker,
    &CreatePageInput {
      title: "Link Target".to_string(),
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
  .expect("create target");

  // ~100 KB Rich document with internal links so JSON parsing, search extraction,
  // preview extraction, and link extraction are realistically exercised.
  let para_text = "RTWiki WP-2-C write-reduction benchmark paragraph with searchable prose and architecture context. ".repeat(10);
  let mut blocks = Vec::with_capacity(110);
  for i in 0..110 {
    if i % 25 == 0 {
      blocks.push(serde_json::json!({
        "type": "paragraph",
        "content": [
          { "type": "text", "text": format!("Section {i}: {para_text}"), "styles": {} },
          {
            "type": "link",
            "href": format!("#/page/{}", target.id),
            "content": [{ "type": "text", "text": "Link Target", "styles": {} }]
          }
        ]
      }));
    } else {
      blocks.push(serde_json::json!({
        "type": "paragraph",
        "content": [{ "type": "text", "text": format!("Block {i}: {para_text}"), "styles": {} }]
      }));
    }
  }
  let large_content = serde_json::to_string(&blocks).expect("serialize large rich doc");
  let mut page = service::create_page(
    &worker,
    &CreatePageInput {
      title: "Large Bench Page".to_string(),
      page_type: PageType::Rich,
      content: large_content.clone(),
      parent_id: None,
      icon: None,
      color: None,
      template_id: None,
      is_template: None,
      is_snippet: None,
    },
  )
  .await
  .expect("create large page");

  async fn total_changes(worker: &DbWorker) -> u64 {
    worker
      .submit(|conn: &mut Connection| Ok(conn.total_changes()))
      .await
      .expect("total_changes")
  }

  println!(
    "=== WP-2-C Write-Reduction Benchmarks (rich doc_bytes={}) ===",
    large_content.len()
  );

  // 1. Unchanged save (identical title + identical large content)
  let mut unchanged_ms = Vec::with_capacity(20);
  let c0 = total_changes(&worker).await;
  for _ in 0..20 {
    let t0 = Instant::now();
    page = service::update_page(
      &worker,
      &page.id,
      &UpdatePageInput {
        title: Some(page.title.clone()),
        content: Some(large_content.clone()),
        version: page.version,
        icon: None,
        color: None,
        is_template: None,
        is_snippet: None,
      },
      None,
    )
    .await
    .expect("unchanged update")
    .expect("page exists");
    unchanged_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
  }
  let unchanged_writes = total_changes(&worker).await - c0;
  println!(
    "  {} | total_changes={} ({:.1}/save) version_after={}",
    stats_line("unchanged save (title+large content)", &unchanged_ms),
    unchanged_writes,
    unchanged_writes as f64 / 20.0,
    page.version
  );

  // 2. Metadata-only save on large page (alternating icon)
  let mut meta_ms = Vec::with_capacity(20);
  let c1 = total_changes(&worker).await;
  for i in 0..20 {
    let icon = if i % 2 == 0 {
      Some(Some(NoteIcon::Book))
    } else {
      Some(Some(NoteIcon::Code))
    };
    let t0 = Instant::now();
    page = service::update_page(
      &worker,
      &page.id,
      &UpdatePageInput {
        title: None,
        content: None,
        version: page.version,
        icon,
        color: None,
        is_template: None,
        is_snippet: None,
      },
      None,
    )
    .await
    .expect("metadata update")
    .expect("page exists");
    meta_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
  }
  let meta_writes = total_changes(&worker).await - c1;
  println!(
    "  {} | total_changes={} ({:.1}/save) version_after={}",
    stats_line("metadata-only save (large page)", &meta_ms),
    meta_writes,
    meta_writes as f64 / 20.0,
    page.version
  );

  // 3. Mixed title + unchanged large-content save
  let mut mixed_ms = Vec::with_capacity(20);
  let c2 = total_changes(&worker).await;
  for i in 0..20 {
    let t0 = Instant::now();
    page = service::update_page(
      &worker,
      &page.id,
      &UpdatePageInput {
        title: Some(format!("Large Bench Page v{i}")),
        content: Some(large_content.clone()),
        version: page.version,
        icon: None,
        color: None,
        is_template: None,
        is_snippet: None,
      },
      None,
    )
    .await
    .expect("mixed update")
    .expect("page exists");
    mixed_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
  }
  let mixed_writes = total_changes(&worker).await - c2;
  println!(
    "  {} | total_changes={} ({:.1}/save) version_after={}",
    stats_line("mixed title + unchanged large content", &mixed_ms),
    mixed_writes,
    mixed_writes as f64 / 20.0,
    page.version
  );

  worker.close(Duration::from_secs(10)).await;
}
