# Phase 3 Before/After Measurement Report (WP-3A..3E)

**Scope:** Phase 3 frontend/runtime optimization and modernization (`WP-3A` -> `WP-3B` -> `WP-3C` -> `WP-3D` -> `WP-3E`) per `docs/RTWiki_Frontend_Rust_Integration_Durability_Plan.md` §3.3.  
**Closeout commit (Phase 3 gate):** `bcfb7eefb3d044278e567ef9a8488b1eeab11a3f` (`bcfb7ee`)  
**Evidence date:** 2026-12-30 (Windows x64)  
**Method:** compiled from recorded WP-3A..3E plan evidence, git history, GitHub Actions run logs/jobs, and light local verification (no heavy tests/builds run locally for this report).

## 1. CI / Release-Gate Evidence (bcfb7ee) — PASS

| Run | Status | Evidence |
|---|---|---|
| Build and Package (`full_verification=true`) | ✅ success (9/9 jobs) | https://github.com/Rajendertyagi/RTWiki/actions/runs/52725943074 |
| Build Windows Desktop App (packaged smoke) | ✅ success (1/1 job) | https://github.com/Rajendertyagi/RTWiki/actions/runs/52725948437 |
| Documentation Quality | ✅ success | https://github.com/Rajendertyagi/RTWiki/actions/runs/52725942269 |

Build and Package jobs (all green): Validate selection; Verify (format, lint, typecheck, test, build); Rust backend tests (cargo check/test --locked); Rust backend tests (release-test profile); Build desktop shell for browser tests (Tauri release); Browser tests Playwright shards 1/4, 2/4, 3/4, 4/4.

Packaged desktop smoke confirmation (`scripts/ci/windows-smoke-desktop.ps1`): job log shows `DESKTOP SMOKE TEST PASSED` and `Write-RamMetrics` output (`METRIC private_working_set_*`) for both cold and warm startup (shell/webview2/combined private working set).

## 2. Zero New Dependencies — PASS

Checked `git diff --name-only a68901c^..bcfb7ee -- package.json bun.lock src-tauri/Cargo.toml src-tauri/Cargo.lock`: **no dependency/manifest/lockfile changes** across the WP-3A..3E range. Each WP gate also recorded zero new dependencies.

## 3. Bundle / Code / Runtime Before & After (recorded WP evidence)

### WP-3A baseline (pre-Phase 3, recorded)

- HTML-referenced JS: 59 files, 2,797,805 B raw / 863,978 B gzip.
- App JS total (non-worker): 279 files, 26,272,119 B raw / 8,673,317 B gzip.
- HTML-referenced CSS: 5 files, 499,614 B raw / 73,832 B gzip.
- Workers/WASM/runtime assets: 208 files, 10,797,635 B raw / 5,167,367 B gzip.
- `oxbox` present in browser chunks (`html-*.js`, `render-note-workspace-*.js`).
- Desktop cold/warm startup (shell Private WS): 9.41 MiB / 9.58 MiB; combined 153.23 MiB / 154.15 MiB (WebView2 included, informational).
- Browser first-tree render median (3 runs): 333.1 ms.

Source: plan §WP-3A baseline.

### WP-3B (lazy loading / Rolldown code splitting / asset lifecycle)

| Metric | Pre-WP-3B | Post-WP-3B | Delta |
|---|---:|---:|---:|
| HTML-referenced JS | 2,797,805 B raw / 863,978 B gzip | 2,051,541 B raw / 646,127 B gzip | -26.7% raw / -25.2% gzip |
| App JS total (non-worker) | 26,272,119 B raw / 8,673,317 B gzip | 24,942,117 B raw / 7,577,637 B gzip | -5.1% raw / -12.6% gzip |
| HTML-referenced CSS | 499,614 B raw / 73,832 B gzip | 347,304 B raw / 56,434 B gzip | -30.5% raw / -23.6% gzip |
| Workers/WASM/runtime assets | 10,797,635 B raw / 5,167,367 B gzip | 10,797,635 B raw / 5,167,366 B gzip | 0 B (intact) |
| `oxbox`/`oxc_transform` in `assets/*` | present | 0 matches | removed from browser chunks |

Source: plan §WP-3B comparable measurements.

### WP-3C (editor performance / official APIs)

- HTML-referenced JS: 2,051,900 B raw / 646,646 B gzip (+359 B / +519 B vs WP-3B, small; dom-completion-data split to lazy chunk).
- HTML-referenced CSS / Workers-WASM unchanged.
- CodeMirror initial post-mount compartment dispatches: 5 -> 0.
- Broken-link decoration: ProseMirror `DecorationSet` plugin (no MutationObserver/DOM hack); 0.043 ms avg (500 paras/250 links), 0.105 ms avg / 0.260 ms p95 (1000 paras/500 links).
- Shiki: shared singleton adapter; 76.04 ms cold init+TS load, 3.74 ms steady-state warm highlight.
- React render isolation: 0 shell/sidebar/tab-strip rerenders across 20 rapid status updates and 0 on duplicate updates.

Source: plan §WP-3C.

### WP-3D (Mantine/Zod/Web Platform consolidation)

- Net existing production-file change: 240 insertions / 244 deletions (-4 lines across 19 modified files) plus +61 lines shared `window-wake.ts` and +501 lines WP-3D tests.
- Notable reductions: swatch-panel -27, codemirror-capabilities -27, use-backend-lifecycle -15, document-toolbar -11, page-history-api -11, schedule-notifications -6.
- Bundle (post-WP-3D): HTML-referenced JS 2,052,861 B raw / 647,084 B gzip; non-entry JS 22,896,818 B raw / 6,934,193 B gzip; HTML-referenced CSS 347,304 B raw / 56,434 B gzip (unchanged); workers/WASM 10,797,635 B raw / 5,167,366 B gzip (unchanged).

Source: plan §WP-3D.

### WP-3E (SQLite/Rust attachment ETag & pragmas)

- No web bundle change intended (Rust/backend scope). CI full verification remained green.
- Functional/perf evidence: RFC 9110 ETag/If-None-Match/HEAD/304 correctness (including wildcard and malformed multi-header regression coverage); native rusqlite pragma APIs with WAL durability readback; compile-time static SQL constants for `prepare_cached` single-page reads; SQLite defaults preserved (the earlier 32 MiB `cache_size` override and unreliable tuning loop were reverted in `8d93989`/`bcfb7ee`), backed by effective pragma verification, 3-tier `EXPLAIN QUERY PLAN`, and attachment metadata/BLOB verification (`src-tauri/tests/sqlite_tuning_bench.rs`).

Source: plan §WP-3E.

## 4. Confirmed Deleted / Replaced Custom Code (sampled verification) — PASS

Confirmed absent in working tree:

- `src/web/features/notes/use-page-draft-store.ts` (deleted in WP-3D; replaced by shared lifecycle)
- `scripts/build-mantine-layers.ts` (deleted in WP-3B)
- `src/web/features/notes/use-unsaved-draft-guard.ts` (deleted earlier; absent)

Also confirmed by WP records: oxbox removed from browser chunks (0 matches in built assets per WP-3B gate), MutationObserver broken-link hack replaced by ProseMirror DecorationSet plugin, static dom-completion-data import replaced by lazy import, manual hotkeys/listener/state patterns replaced by Mantine/Zod/Web Platform APIs as recorded in WP-3D.

## 5. Gates / Verification Summary

| Gate | Result |
|---|---|
| WP-3A baseline/gates | PASS (recorded) |
| WP-3B gate | PASS (recorded) |
| WP-3C gate | PASS (recorded) |
| WP-3D gate | PASS (recorded) |
| WP-3E local targeted gates + CI dispatch | PASS (recorded; CI now green on bcfb7ee) |
| Phase 3 close CI (bcfb7ee) | PASS (Docs + Build and Package full verification + Windows Desktop smoke all green) |
| New dependencies | NONE |
| Wunderbaum modifications | NONE (Wunderbaum replacement deferred to post-migration phase) |

## 6. Residual / Non-blocking Notes

- `windows-smoke-desktop.ps1` WebView2 Private Working Set is a point-in-time sampled estimate (per plan limitation), not a peak measurement.
- `scripts/measure-baseline-sqlite.ts` is a `bun:sqlite` comparative microbenchmark, not the Rust/rusqlite runtime path (per plan limitation).
- Post-Phase-3 test flake follow-up: `tests/browser/tree-sorting.pwspec.ts` "per-branch override wins over the global sort" marked `test.fixme` for Mantine Menu.Sub full-shard flake; coverage gap recorded in plan §19 and to be restored with React Arborist/Wunderbaum replacement. (Not a WP-3A..3E feature regression; density scroll product fix landed separately.)
- `docs/TEST_SPEED_BASELINE_AND_PLAN.md` remains untracked (user-owned, not part of Phase 3 closeout).

## 7. Closeout Decision

Phase 3 (`WP-3A`..`WP-3E`, §3.3) closeout criteria are satisfied by recorded evidence and green `bcfb7ee` CI/release gates. Remaining process step: independent audit sign-off on Phase 3 before starting Phase `3P-1`.