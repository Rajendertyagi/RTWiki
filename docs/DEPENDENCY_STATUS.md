# Dependency Status

This document tracks the ongoing effort to replace floating major-version
dependency declarations with exact pins. It is updated as each package is
stabilized; packages not listed here have not yet been addressed.

**Effort status:** in progress.

## Rust crates (`src-tauri/Cargo.toml`)

| Package | Pinned Version | Status | Last Verified |
| --- | --- | --- | --- |
| `serde_json` | `=1.0.154` | Pinned (was floating `1`, locked `1.0.151`) | 2026-11-21 |
| `log` | `=0.4.35` | Pinned (was floating `0.4`, locked `0.4.34`) | 2026-11-21 |
| `opener` | `=0.9.0` | Pinned (was `0.8`, locked `0.8.5`; 0.x minor bump, API verified) | 2026-11-21 |
| `rusqlite` | `=0.43.0` | Pinned (was `0.32`, locked `0.32.1`; high-risk 11-version 0.x jump, API verified; bundled SQLite 3.54.1 via libsqlite3-sys 0.40.0) | 2026-11-21 |

The backend stack added by the Rust migration is version-pinned in
`src-tauri/Cargo.toml` and resolved in the committed `src-tauri/Cargo.lock`:
`tauri` 2.12.7, `axum` 0.8.9, `tokio` 1.x, `tower-http` 0.7.1, `utoipa` 6.0.0,
`utoipa-axum` 0.3.0, `serde_json` `=1.0.154`, `rusqlite` `=0.43.0`,
`anydoc` `=0.2.5`, `pdf_oxide` `=0.3.78`, `flate2` `=1.1.10`,
`encoding_rs` `=0.8.44`, `base64` `=0.22.1` and `opener` `=0.9.0`.
`mimalloc` was **removed** after failing the Phase 1 benchmark gate (no
measured win: ~877 MiB retained vs ~4.2 MiB for the default Windows heap), so
the default Windows heap ships and no `mimalloc-alloc` feature exists.
The Bun/Hono backend and `RTWikiServer.exe` sidecar remain in the tree as the
rollback path (owner decision 2026-12-16); Bun is still the toolchain for the
frontend build and the test suite.

## npm packages (`package.json`)

| Package | Pinned Version | Status | Last Verified |
| --- | --- | --- | --- |
| `@mantine/core` | `9.8.2` | Pinned (lockstep patch bump 9.8.1→9.8.2) | 2026-11-21 |
| `@mantine/dates` | `9.8.2` | Pinned (lockstep patch bump 9.8.1→9.8.2) | 2026-11-21 |
| `@mantine/hooks` | `9.8.2` | Pinned (lockstep patch bump 9.8.1→9.8.2) | 2026-11-21 |
| `@mantine/notifications` | `9.8.2` | Pinned (lockstep patch bump 9.8.1→9.8.2) | 2026-11-21 |
| `@mantine/schedule` | `9.8.2` | Pinned (lockstep patch bump 9.8.1→9.8.2) | 2026-11-21 |
| `@types/bun` | `1.4.5` | Pinned (patch bump 1.4.4→1.4.5) | 2026-11-21 |
| `@codemirror/lang-markdown` | `6.5.2` | Pinned (removed caret range; version unchanged) | 2026-11-21 |
| `dayjs` | `1.11.23` | Pinned (removed caret range; version unchanged) | 2026-11-21 |
| `dompurify` | `3.4.18` | Pinned (removed caret range; version unchanged) | 2026-11-21 |
| `latest` | `0.2.0` | Pinned (removed caret range; version unchanged) | 2026-11-21 |
| `officeparser` | `8.9.0` | Pinned (bumped 8.5.0 → 8.9.0, the latest release). PDF parsing is pinned to in-process mode (`pdfParserConfig: { separateProcess: false }`) because the default child-process handshake never completes under Bun; the 30 s `DOCUMENT_PARSE_TIMEOUT_MS` abort guard is a backstop for cooperative work, **not** a hard CPU-time limit. See [ADR-015](adr/ADR-015-document-attachments.md) §§4, 10 | 2026-11-21 |

## Runtime (CI workflows)

| Package | Pinned Version | Status | Last Verified |
| --- | --- | --- | --- |
| Bun runtime | `1.4.5` | Pinned across all workflows (was 1.4.0/1.4.4) | 2026-11-21 |
| Rust toolchain | `1.100.0` | Pinned via `rust-toolchain.toml` (source of truth; was floating `stable`, local was 1.99.1) | 2026-11-21 |
