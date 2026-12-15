# ADR-060: Embedded Rust Backend for RTWiki

| Field | Value |
|-------|-------|
| **Status** | **Proposed** (drafted under the owner-authorized Phase 0 on 2026-12-15; implementation does not start until the owner accepts this ADR) |
| **Date** | 2026-12-15 |
| **Deciders** | Project Owner, Lead Developer |
| **Supersedes** | **Only**: [ADR-002](ADR-002-bun-hono-sqlite.md)'s backend/runtime clauses (Bun + Hono + `bun:sqlite` as the server stack) and [ADR-011](ADR-011-tauri-desktop-wrapper.md)'s sidecar/child-process clauses. |
| **Remains unchanged** | [ADR-003](ADR-003-react-blocknote-mantine.md) (React/BlockNote frontend), [ADR-005](ADR-005-portable-data-layout.md) (portable data layout), [ADR-011](ADR-011-tauri-desktop-wrapper.md)'s desktop-wrapper and browser-first-distribution commitments, [ADR-014](ADR-014-blob-stored-image-bytes.md) (SQLite storage), [ADR-018](ADR-018-documented-vs-built.md) (documented vs built), [ADR-046](ADR-046-main-app-csp-removal.md) and [ADR-048](ADR-048-sandbox-own-code-trust-model.md) (CSP/own-code trust), [ADR-054](ADR-054-mantine9-native-theme-ssot.md)/[ADR-056](ADR-056-published-palette-ladder-and-hairline-contract.md) (themes), [ADR-057](ADR-057-external-ai-document-and-diagram-read-surface.md), [ADR-058](ADR-058-sidebar-tree-upgrade.md), [ADR-059](ADR-059-bulk-trash-selected-pages.md). No accepted ADR is edited in place. |

## Context

RTWiki's backend is `src/server` (Bun + Hono + `bun:sqlite`), packaged as a sidecar `RTWikiServer.exe` spawned by the Tauri shell. The owner priority (2026-12-15) is **speed, low RAM, reliability and durability**, not binary size. Removing the sidecar eliminates a second JS runtime and GC heap, its startup delay and the port health-check loop, plus the child-process crash/port-race/orphan class. The frontend (React/BlockNote/Office viewer/PDF.js/diagram workers/oxbox) stays in `src/web`.

The full measured inventory and migration plan are in [PLAN_RUST_BACKEND_MIGRATION.md](../PLAN_RUST_BACKEND_MIGRATION.md): `src/server` 59 files / 17,870 lines, `src/shared` 28 / 4,310, 76 route registrations, 17 migrations, FTS5 unused, WAL + `synchronous=FULL`, `VACUUM INTO` backups. The Tauri crate already links `rusqlite 0.43` (`bundled`).

## Decision

1. **Embed an Axum HTTP server in the Tauri 2 process**, running on Tauri's async runtime. The WebView keeps calling the same `/api/...` REST contract; no IPC rewrite.
2. **Keep SQLite and hand-written SQL through `rusqlite`.** No ORM (Drizzle was never adopted; ADR-018). One dedicated DB worker thread owns the writer connection.
3. **Keep `src/web` unchanged.** All rendering stays in the WebView.
4. **Retain the standalone browser-first distribution** (ADR-011) as a separate target that shares the same Rust backend; the desktop package still contains only the Tauri executable and web assets, never a second server executable.
5. **Bun remains the frontend build/dev/test tool**, not a runtime requirement.
6. **Zero big-bang cutover:** the Bun server stays intact until every parity gate passes (`RTWIKI_TEST_BASE_URL` harness, golden API/OpenAPI captures, cross-version DB/backup tests).
7. **Security posture is a compatibility baseline:** loopback binding, Host allowlist, same-origin guard, body limits, byte-first detection, no global CSP change, no new CORS, permanent delete outside the AI surface.

## Consequences

Easier: one process and one runtime, lower startup and RAM overhead, fewer failure modes, one DB owner. Harder: a large Rust port of a 17.9k-line server, document-extraction parity, OpenAPI/AI manifest parity, and cross-language schema drift (mitigated by golden contract tests). The SQLite file is unchanged, so rollback is always possible while the Bun server remains buildable.

## Revisit Conditions

A parser candidate that cannot meet parity, a security-model change, an authenticated/remote AI surface, or a Tauri/SQLite upgrade that changes these assumptions.
