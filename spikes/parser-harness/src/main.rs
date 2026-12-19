//! SPIKE ONLY — Phase 1 parser comparison harness (plan Phase 1 task 12, §3.3).
//!
//! Disposable read-only harness: runs each candidate crate over the same
//! fixtures the Bun `officeparser` reference was produced from and records,
//! per file/format/crate: ok/error, output length, normalised token-Dice
//! similarity to the Bun reference, elapsed time, and the process Private
//! Working Set delta across the call (process-wide, so a coarse signal only).
//! Writes no application records and is not wired into any production build.
//!
//! Usage: parser-harness-spike <fixtures-dir> <reference.json> [out.json]
//! Fixtures dir holds sample.{docx,xlsx,pptx,pdf,csv,odt,ods,odp,rtf,txt,md,html}
//! (the Bun reference script writes identical bytes there).

use serde::Serialize;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Process memory (Private Working Set / Private Commit) via psapi.
// Same FFI shape as the alloc probe in `src-tauri/tests/alloc_probe.rs`;
// duplicated here because this spike crate must stay independent of the
// production crate.
// ---------------------------------------------------------------------------

#[repr(C)]
struct ProcessMemoryCountersEx2 {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    page_file_usage: usize,
    peak_page_file_usage: usize,
    private_page_count: usize,
    private_working_set_size: usize,
    shared_working_set_size: usize,
}

#[link(name = "psapi")]
extern "system" {
    fn GetProcessMemoryInfo(
        process: *mut c_void,
        counters: *mut ProcessMemoryCountersEx2,
        cb: u32,
    ) -> i32;
}

extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
}

/// (private_working_set_bytes, private_commit_bytes) for this process.
fn process_memory() -> Option<(u64, u64)> {
    let mut counters = ProcessMemoryCountersEx2 {
        cb: std::mem::size_of::<ProcessMemoryCountersEx2>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        page_file_usage: 0,
        peak_page_file_usage: 0,
        private_page_count: 0,
        private_working_set_size: 0,
        shared_working_set_size: 0,
    };
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            counters.cb,
        )
    };
    if ok == 0 {
        return None;
    }
    Some((
        counters.private_working_set_size as u64,
        counters.private_page_count as u64,
    ))
}

// ---------------------------------------------------------------------------
// Normalised similarity: strip YAML frontmatter + HTML tags, lowercase,
// keep alphanumeric tokens, multiset Dice coefficient in [0, 1].
// ---------------------------------------------------------------------------

fn normalise_tokens(text: &str) -> Vec<String> {
    let mut s = text;
    // Strip a leading YAML frontmatter block (officeparser emits metadata
    // there; candidates do not, and it is not document content).
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            s = &rest[end + 4..];
        }
    }
    // Strip HTML tags (the Bun reference for .html is the raw markup).
    let mut no_tags = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => no_tags.push(ch),
            _ => {}
        }
    }
    no_tags
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn dice_similarity(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for t in a {
        *counts.entry(t.as_str()).or_insert(0) += 1;
    }
    let mut common = 0usize;
    for t in b {
        if let Some(n) = counts.get_mut(t.as_str()) {
            if *n > 0 {
                *n -= 1;
                common += 1;
            }
        }
    }
    2.0 * common as f64 / (a.len() + b.len()) as f64
}

// ---------------------------------------------------------------------------
// Fixtures + reference
// ---------------------------------------------------------------------------

struct Fixture {
    name: &'static str,
    ext: &'static str,
    mime: &'static str,
}

const FIXTURES: &[Fixture] = &[
    Fixture { name: "sample.docx", ext: "docx", mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document" },
    Fixture { name: "sample.xlsx", ext: "xlsx", mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" },
    Fixture { name: "sample.pptx", ext: "pptx", mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation" },
    Fixture { name: "sample.pdf", ext: "pdf", mime: "application/pdf" },
    Fixture { name: "sample.csv", ext: "csv", mime: "text/csv" },
    Fixture { name: "sample.odt", ext: "odt", mime: "application/vnd.oasis.opendocument.text" },
    Fixture { name: "sample.ods", ext: "ods", mime: "application/vnd.oasis.opendocument.spreadsheet" },
    Fixture { name: "sample.odp", ext: "odp", mime: "application/vnd.oasis.opendocument.presentation" },
    Fixture { name: "sample.rtf", ext: "rtf", mime: "application/rtf" },
    Fixture { name: "sample.txt", ext: "txt", mime: "text/plain" },
    Fixture { name: "sample.md", ext: "md", mime: "text/markdown" },
    Fixture { name: "sample.html", ext: "html", mime: "text/html" },
];

#[derive(Serialize)]
struct Row {
    fixture: String,
    format: String,
    krate: String,
    ok: bool,
    output_len: usize,
    similarity: Option<f64>,
    elapsed_ms: u128,
    ref_elapsed_ms: Option<u64>,
    private_ws_delta_bytes: Option<i64>,
    note: String,
}

// ---------------------------------------------------------------------------
// Candidate adapters. Each returns Ok(markdown_or_text) or Err(reason).
// "unsupported" is an honest Err, recorded as such — never a silent pass.
// ---------------------------------------------------------------------------

fn run_undoc(bytes: &[u8]) -> Result<String, String> {
    let doc = undoc::parse_bytes(bytes).map_err(|e| format!("{e}"))?;
    undoc::render::to_markdown(&doc, &undoc::render::RenderOptions::default())
        .map_err(|e| format!("{e}"))
}

fn run_office_oxide(bytes: &[u8], ext: &str) -> Result<String, String> {
    let fmt = office_oxide::DocumentFormat::from_extension(ext)
        .ok_or_else(|| format!("unsupported: no DocumentFormat for .{ext}"))?;
    let doc = office_oxide::Document::from_reader(Cursor::new(bytes.to_vec()), fmt)
        .map_err(|e| format!("{e}"))?;
    Ok(doc.to_markdown())
}

fn run_anydoc(bytes: &[u8], ext: &str) -> Result<String, String> {
    let fmt = anydoc::Format::from_extension(ext)
        .ok_or_else(|| format!("unsupported: no anydoc Format for .{ext}"))?;
    anydoc::to_markdown_bytes(bytes, fmt).map_err(|e| format!("{e}"))
}

fn run_pdf_oxide(bytes: &[u8], ext: &str) -> Result<String, String> {
    if ext != "pdf" {
        return Err("unsupported: pdf_oxide is PDF-only".to_string());
    }
    let doc = pdf_oxide::PdfDocument::from_bytes(bytes.to_vec()).map_err(|e| format!("{e}"))?;
    doc.extract_all_text().map_err(|e| format!("{e}"))
}

fn run_omniparse(bytes: &[u8], mime: &str) -> Result<String, String> {
    let result = omniparse::extract_from_bytes(bytes, Some(mime)).map_err(|e| format!("{e}"))?;
    match result.content {
        omniparse::Content::Text(t) => Ok(t),
        omniparse::Content::Binary(b) => {
            Err(format!("binary content ({} bytes), no text", b.len()))
        }
        omniparse::Content::None => Err("no content extracted".to_string()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let fixtures_dir = PathBuf::from(
        args.get(1)
            .cloned()
            .unwrap_or_else(|| "D:/Coding/OpenCode/user/tmp/opencode/parser-spike".to_string()),
    );
    let reference_path = PathBuf::from(
        args.get(2)
            .cloned()
            .unwrap_or_else(|| fixtures_dir.join("reference.json").to_string_lossy().into_owned()),
    );
    let out_path = args.get(3).map(PathBuf::from);

    let reference_raw = std::fs::read_to_string(&reference_path)
        .unwrap_or_else(|e| panic!("read reference {}: {e}", reference_path.display()));
    let reference: Vec<serde_json::Value> =
        serde_json::from_str(&reference_raw).expect("reference.json must parse");
    let ref_by_name: HashMap<String, serde_json::Value> = reference
        .iter()
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(|n| (n.to_string(), v.clone())))
        .collect();

    let mut rows: Vec<Row> = Vec::new();
    for fixture in FIXTURES {
        let path: PathBuf = fixtures_dir.join(fixture.name);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("SKIP {}: cannot read {}: {e}", fixture.name, path.display());
                continue;
            }
        };
        let reference_entry = ref_by_name.get(fixture.name);
        let ref_text: Option<String> = reference_entry
            .and_then(|v| v.get("markdown"))
            .and_then(|m| m.as_str())
            .map(str::to_string);
        let ref_tokens: Vec<String> = ref_text.as_deref().map(normalise_tokens).unwrap_or_default();
        let ref_elapsed_ms: Option<u64> = reference_entry
            .and_then(|v| v.get("elapsedMs"))
            .and_then(|m| m.as_u64());

        let adapters: Vec<(&str, Box<dyn Fn(&[u8]) -> Result<String, String>>)> = vec![
            ("undoc", Box::new(|b: &[u8]| run_undoc(b))),
            ("office_oxide", Box::new(|b: &[u8]| run_office_oxide(b, fixture.ext))),
            ("anydoc", Box::new(|b: &[u8]| run_anydoc(b, fixture.ext))),
            ("pdf_oxide", Box::new(|b: &[u8]| run_pdf_oxide(b, fixture.ext))),
            ("omniparse", Box::new(|b: &[u8]| run_omniparse(b, fixture.mime))),
        ];

        for (krate, run) in adapters {
            let before = process_memory().map(|(ws, _)| ws as i64);
            let started = Instant::now();
            // A candidate panic must not kill the whole comparison.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&bytes)));
            let elapsed_ms = started.elapsed().as_millis();
            let after = process_memory().map(|(ws, _)| ws as i64);
            let delta = match (before, after) {
                (Some(b), Some(a)) => Some(a - b),
                _ => None,
            };
            let (ok, output_len, similarity, note) = match outcome {
                Ok(Ok(text)) => {
                    let tokens = normalise_tokens(&text);
                    let sim = if ref_text.is_some() {
                        Some(dice_similarity(&ref_tokens, &tokens))
                    } else {
                        None
                    };
                    (true, text.len(), sim, String::new())
                }
                Ok(Err(reason)) => (false, 0, None, reason),
                Err(_) => (false, 0, None, "panic".to_string()),
            };
            rows.push(Row {
                fixture: fixture.name.to_string(),
                format: fixture.ext.to_string(),
                krate: krate.to_string(),
                ok,
                output_len,
                similarity,
                elapsed_ms,
                ref_elapsed_ms,
                private_ws_delta_bytes: delta,
                note,
            });
        }
    }

    // Markdown table (format x crate).
    println!("| fixture | crate | ok | out_len | similarity | ms | ref_ms | note |");
    println!("|---|---|---|---|---|---|---|---|");
    for row in &rows {
        let sim = row
            .similarity
            .map(|s| format!("{s:.3}"))
            .unwrap_or_else(|| "-".to_string());
        let ref_ms = row
            .ref_elapsed_ms
            .map(|m| m.to_string())
            .unwrap_or_else(|| "-".to_string());
        let note = row.note.replace('|', "/");
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            row.fixture, row.krate, row.ok, row.output_len, sim, row.elapsed_ms, ref_ms, note
        );
    }

    if let Some(out) = out_path {
        let json = serde_json::to_string_pretty(&rows).expect("rows must serialise");
        std::fs::write(&out, json).unwrap_or_else(|e| panic!("write {}: {e}", out.display()));
        eprintln!("wrote {}", out.display());
    }
}
