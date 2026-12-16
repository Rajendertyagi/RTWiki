//! SPIKE ONLY — Phase 6 Round A candidate evaluation (plan §6.1/§6.4).
//!
//! Runs each candidate crate over the frozen corpus and compares against
//! the Bun production reference (detect + documentToMarkdown over the same
//! bytes): token-Dice similarity (Phase 1 normalisation), ok/error, image
//! count where the API exposes assets (anydoc), and release timing.
//! Writes no application records; not wired into any production build.
//!
//! Usage: parser-phase6-harness <corpus-dir> <reference.json> [out.json]

use serde::Serialize;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::Instant;

// Phase 1 normalisation, reused verbatim: strip YAML frontmatter + HTML
// tags, lowercase, alphanumeric tokens, multiset Dice in [0, 1].
fn normalise_tokens(text: &str) -> Vec<String> {
    let mut s = text;
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            s = &rest[end + 4..];
        }
    }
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

#[derive(Serialize)]
struct Row {
    fixture: String,
    format: String,
    krate: String,
    ok: bool,
    output_len: usize,
    similarity: Option<f64>,
    elapsed_ms: u128,
    image_count: Option<usize>,
    note: String,
}

struct Outcome {
    text: String,
    images: Option<usize>,
}

fn run_undoc(bytes: &[u8]) -> Result<Outcome, String> {
    let doc = undoc::parse_bytes(bytes).map_err(|e| format!("{e}"))?;
    let text = undoc::render::to_markdown(&doc, &undoc::render::RenderOptions::default())
        .map_err(|e| format!("{e}"))?;
    Ok(Outcome { text, images: None })
}

fn run_office_oxide(bytes: &[u8], ext: &str) -> Result<Outcome, String> {
    let fmt = office_oxide::DocumentFormat::from_extension(ext)
        .ok_or_else(|| format!("unsupported: no DocumentFormat for .{ext}"))?;
    let doc = office_oxide::Document::from_reader(Cursor::new(bytes.to_vec()), fmt)
        .map_err(|e| format!("{e}"))?;
    Ok(Outcome { text: doc.to_markdown(), images: None })
}

fn run_anydoc(bytes: &[u8], ext: &str) -> Result<Outcome, String> {
    let fmt = anydoc::Format::from_extension(ext)
        .ok_or_else(|| format!("unsupported: no anydoc Format for .{ext}"))?;
    let text = anydoc::to_markdown_bytes(bytes, fmt).map_err(|e| format!("{e}"))?;
    let images = anydoc::to_document(bytes, fmt)
        .ok()
        .map(|d| d.assets.iter().filter(|a| a.media_type.starts_with("image/")).count());
    Ok(Outcome { text, images })
}

fn run_pdf_oxide(bytes: &[u8], ext: &str) -> Result<Outcome, String> {
    if ext != "pdf" {
        return Err("unsupported: pdf_oxide is PDF-only".to_string());
    }
    let doc = pdf_oxide::PdfDocument::from_bytes(bytes.to_vec()).map_err(|e| format!("{e}"))?;
    let text = doc.extract_all_text().map_err(|e| format!("{e}"))?;
    Ok(Outcome { text, images: None })
}

fn run_omniparse(bytes: &[u8], mime: &str) -> Result<Outcome, String> {
    let result = omniparse::extract_from_bytes(bytes, Some(mime)).map_err(|e| format!("{e}"))?;
    match result.content {
        omniparse::Content::Text(t) => Ok(Outcome { text: t, images: None }),
        omniparse::Content::Binary(b) => Err(format!("binary content ({} bytes), no text", b.len())),
        omniparse::Content::None => Err("no content extracted".to_string()),
    }
}

fn run_calamine(bytes: &[u8], ext: &str) -> Result<Outcome, String> {
    if !matches!(ext, "xlsx" | "xlsm" | "xls" | "ods") {
        return Err("unsupported: calamine is spreadsheet-only".to_string());
    }
    use calamine::Reader as _;
    let mut wb = calamine::open_workbook_auto_from_rs(Cursor::new(bytes.to_vec()))
        .map_err(|e| format!("{e}"))?;
    let mut out = String::new();
    for name in wb.sheet_names().to_vec() {
        if let Ok(range) = wb.worksheet_range(&name) {
            for row in range.rows() {
                for cell in row {
                    let v = cell.to_string();
                    if !v.is_empty() {
                        out.push_str(&v);
                        out.push(' ');
                    }
                }
            }
        }
    }
    Ok(Outcome { text: out, images: None })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let corpus_dir = PathBuf::from(
        args.get(1).cloned().unwrap_or_else(|| {
            "D:/Temp/RTWiki/src-tauri/tests/fixtures/parser-corpus".to_string()
        }),
    );
    let reference_path = PathBuf::from(args.get(2).cloned().unwrap_or_else(|| {
        "D:/Temp/RTWiki/src-tauri/tests/fixtures/parser-corpus-reference.json".to_string()
    }));
    let out_path = args.get(3).map(PathBuf::from);

    let manifest_raw = std::fs::read_to_string(corpus_dir.join("manifest.json"))
        .expect("read corpus manifest.json");
    let manifest: serde_json::Value = serde_json::from_str(&manifest_raw).expect("manifest parses");
    let files = manifest["files"].as_array().expect("manifest files array").clone();

    let reference_raw = std::fs::read_to_string(&reference_path).expect("read reference");
    let reference: Vec<serde_json::Value> = serde_json::from_str(&reference_raw).expect("reference parses");
    let ref_by_name: HashMap<String, serde_json::Value> = reference
        .iter()
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(|n| (n.to_string(), v.clone())))
        .collect();

    let mut rows: Vec<Row> = Vec::new();
    for file in &files {
        let name = file["name"].as_str().unwrap_or("").to_string();
        let ext = file["ext"].as_str().unwrap_or("").to_string();
        let mime = file["mime"].as_str().unwrap_or("").to_string();
        let bytes = match std::fs::read(corpus_dir.join(&name)) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("SKIP {name}: {e}");
                continue;
            }
        };
        let reference_entry = ref_by_name.get(&name);
        let ref_text: Option<String> = reference_entry
            .and_then(|v| v.get("markdown"))
            .and_then(|m| m.as_str())
            .map(str::to_string);
        let ref_tokens: Vec<String> = ref_text.as_deref().map(normalise_tokens).unwrap_or_default();
        let ref_images: Option<usize> = reference_entry.and_then(|v| v.get("imageCount")).and_then(|n| n.as_u64()).map(|n| n as usize);

        let adapters: Vec<(&str, Box<dyn Fn(&[u8]) -> Result<Outcome, String>>)> = vec![
            ("undoc", Box::new(|b: &[u8]| run_undoc(b))),
            ("office_oxide", Box::new(|b: &[u8]| run_office_oxide(b, &ext))),
            ("anydoc", Box::new(|b: &[u8]| run_anydoc(b, &ext))),
            ("pdf_oxide", Box::new(|b: &[u8]| run_pdf_oxide(b, &ext))),
            ("omniparse", Box::new(|b: &[u8]| run_omniparse(b, &mime))),
            ("calamine", Box::new(|b: &[u8]| run_calamine(b, &ext))),
        ];

        for (krate, run) in adapters {
            let started = Instant::now();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&bytes)));
            let elapsed_ms = started.elapsed().as_millis();
            let (ok, output_len, similarity, image_count, note) = match outcome {
                Ok(Ok(o)) => {
                    let tokens = normalise_tokens(&o.text);
                    let sim = if ref_text.is_some() {
                        Some(dice_similarity(&ref_tokens, &tokens))
                    } else {
                        None
                    };
                    let _ = ref_images;
                    (true, o.text.len(), sim, o.images, String::new())
                }
                Ok(Err(reason)) => (false, 0, None, None, reason),
                Err(_) => (false, 0, None, None, "panic".to_string()),
            };
            rows.push(Row {
                fixture: name.clone(),
                format: ext.clone(),
                krate: krate.to_string(),
                ok,
                output_len,
                similarity,
                elapsed_ms,
                image_count,
                note,
            });
        }
    }

    println!("| fixture | crate | ok | out_len | similarity | ms | images | note |");
    println!("|---|---|---|---|---|---|---|---|");
    for row in &rows {
        let sim = row.similarity.map(|s| format!("{s:.3}")).unwrap_or_else(|| "-".to_string());
        let imgs = row.image_count.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string());
        let note = row.note.replace('|', "/");
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            row.fixture, row.krate, row.ok, row.output_len, sim, row.elapsed_ms, imgs, note
        );
    }

    if let Some(out) = out_path {
        let json = serde_json::to_string_pretty(&rows).expect("rows must serialise");
        std::fs::write(&out, json).unwrap_or_else(|e| panic!("write {}: {e}", out.display()));
        eprintln!("wrote {}", out.display());
    }
}
