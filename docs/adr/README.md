# Architecture Decision Records

Architecture Decision Records (ADRs) capture significant design decisions made during the project, along with the reasoning behind them and the consequences of those decisions. ADRs are living documents — they can be updated as the project evolves, but changing an accepted ADR requires a new ADR that explicitly supersedes it.

## ADR Index

| ID | Title | Status |
|----|-------|--------|
| [ADR-001](ADR-001-browser-first-local-application.md) | Browser-First Local Application | **Accepted** (native-wrapper rejection superseded by ADR-011) |
| [ADR-002](ADR-002-bun-hono-sqlite.md) | Bun, Hono, and SQLite | **Accepted** (Drizzle ORM never adopted — ADR-018; Bun/Hono backend retired — ADR-060 + Phase 0b; SQLite + Bun toolchain retained) |
| [ADR-003](ADR-003-react-blocknote-mantine.md) | React, BlockNote, and Mantine | **Accepted** |
| [ADR-004](ADR-004-canonical-block-json-format.md) | Canonical BlockNote JSON Format | **Accepted** |
| [ADR-005](ADR-005-portable-data-layout.md) | Portable Data Layout Beside the Executable | **Accepted** (attachments storage superseded by ADR-014; attachment serving disposition policy superseded by ADR-015 and ADR-016) |
| [ADR-006](ADR-006-rich-content-and-import-contract.md) | Rich-Content Model and Note-Package Import Contract | **Accepted** |
| [ADR-007](ADR-007-sandboxed-custom-content.md) | Sandboxed Custom HTML/CSS/JS | **Accepted** |
| [ADR-008](ADR-008-page-hierarchy-and-workspace-tree.md) | Page Hierarchy and the Workspace Tree | **Accepted** |
| [ADR-009](ADR-009-study-scheduler-notifications.md) | Study Scheduler Notification Engine and Settings | **Accepted** |
| [ADR-010](ADR-010-chart-block.md) | Rich Note Chart Block (Future Feature) | **Accepted** |
| [ADR-011](ADR-011-tauri-desktop-wrapper.md) | Tauri Desktop Wrapper (Native App with Browser Mode) | **Accepted** |
| [ADR-012](ADR-012-diagram-rendering-and-sanitisation.md) | Diagram Rendering and Sanitisation Contract | **Accepted** |
| [ADR-013](ADR-013-image-attachments.md) | Image Attachments — Content-Based Validation and Id-Addressed Serving | **Accepted** (§4 storage location superseded by ADR-014) |
| [ADR-014](ADR-014-blob-stored-image-bytes.md) | Image Bytes Stored in the Database | **Accepted** |
| [ADR-015](ADR-015-document-attachments.md) | Document Attachments — Forced Download and Extracted Text | **Accepted** (§3 "never served inline" superseded by ADR-016; §7 superseded by ADR-023) |
| [ADR-016](ADR-016-inline-document-viewing.md) | Inline Document Viewing on a Separate Route | **Accepted** (owner-authorised 2026-09-27) |
| [ADR-017](ADR-017-markdown-engine-micromark.md) | Markdown Engine — micromark | **Accepted** (replaces `marked`) |
| [ADR-018](ADR-018-documented-vs-built.md) | Documented vs. Built — the Code Is the Authority | **Accepted** |
| [ADR-019](ADR-019-one-mermaid-page-and-block.md) | One Mermaid Page, One Mermaid Block — the Mind Map page and block are retired | **Accepted** (owner-authorised 2026-09-29) |
| [ADR-020](ADR-020-search-and-conversion-boundary.md) | Search Storage and the Import Conversion Boundary | **Accepted** (supersedes the search and import-adapter findings of ADR-018; ADR-018 itself unchanged) |
| [ADR-021](ADR-021-shiki-and-code-language-registry.md) | One Shiki Engine and One Code-Language Registry for Both Surfaces | **Accepted** |
| [ADR-022](ADR-022-capability-driven-document-toolbar.md) | One Document Toolbar, Driven by Editor Capabilities | **Accepted** |
| [ADR-023](ADR-023-signatureless-bytes-and-forced-download.md) | Signatureless Bytes Are Stored and Served as Forced Downloads | **Accepted** (supersedes ADR-015 §7 only) |
| [ADR-024](ADR-024-one-ingest-pipeline-and-structured-import.md) | One Ingest Pipeline and Structured Import | **Accepted** (foundation only; full ADR-006 pipeline still unbuilt) |
| [ADR-025](ADR-025-openapi-library-selection.md) | OpenAPI Library Selection for the External-AI Capability Surface | **Accepted** (Phase 0 library selection only; does not authorise Phase 2 integration) |
| [ADR-026](ADR-026-import-preview-and-confirm.md) | Import Preview and Confirm | **Accepted** (supersedes ADR-024:200 "No preview step" only; `.rtwiki.zip` still deferred) |
| [ADR-027](ADR-027-file-note-and-document-viewer.md) | File Note and the Document Viewer | **Accepted** (supersedes only the affected embedded-viewer rejection in ADR-016) |
| [ADR-028](ADR-028-render-note-isolated-runtime.md) | Render Note — Isolated Runtime, Compiler and Bridge | **Accepted** (supersedes only the changed Render Note scope of ADR-007) |
| [ADR-029](ADR-029-include-note.md) | Include Note — Read-Only Embedded Preview | **Accepted** (owner-authorised via the Include Note audit-fix task) |
| [ADR-030](ADR-030-note-identity.md) | Per-Page Note Identity (Icons and Colours) | **Accepted** (decisions applied in implementation; formal owner sign-off still pending) |
| [ADR-031](ADR-031-jsx-note-direct-source.md) | JSX Note — Source Stored Directly on the Page | **Accepted** (supersedes only the linked-source workflow of ADR-028) |
| [ADR-032](ADR-032-html-note-single-document.md) | HTML Note — One Complete Document, Editor Beside Its Preview | **Accepted** (supersedes only the authoring surface and script-delivery mechanism of ADR-007) |
| [ADR-033](ADR-033-render-note-language-selection.md) | Render Note Language Selection (JSX / TSX) | **Accepted** (supersedes only the content shape and compiler-language input of ADR-031) |
| [ADR-034](ADR-034-jsx-preview-first-workspace.md) | JSX Note Preview-First Workspace | **Accepted** (supersedes only the workspace surface of ADR-031) |
| [ADR-035](ADR-035-authored-html-bridge.md) | Authored-HTML Bridge | **Accepted** (owner sign-off accepting the exfiltration risk; sandbox unchanged) |
| [ADR-036](ADR-036-markdown-dialect-syntax.md) | Markdown Dialect Syntax | **Accepted** (owner sign-off on this record pending) |
| [ADR-037](ADR-037-user-templates-and-snippets.md) | User Templates and Snippets | **Accepted** (implemented and audited on `feature/templates-snippets`; owner sign-off pending) |
| [ADR-038](ADR-038-office-engine-file-note-viewer.md) | Office Engine as the File Note Viewer | **Accepted** (supersedes only ADR-027's viewer-library choice, its stale `.xls` clause, and narrowly its CSP sentence for `img-src`) |
| [ADR-039](ADR-039-diagram-renderer-languages.md) | PlantUML and Graphviz Diagram Languages | **Accepted** (Rich diagram block only; Diagram page surfaces are Phase E2) |
| [ADR-040](ADR-040-visual-page-diagram-languages.md) | Diagram Languages on Visual Pages | **Accepted** (optional `language` field, no migration; E2 scope only) |
| [ADR-041](ADR-041-sandboxed-diagram-hydration.md) | Sandboxed Diagram Hydration in HTML Previews | **Accepted** (inline-bootstrap delivery; no CSP/sandbox change; E5 scope only) |
| [ADR-042](ADR-042-render-note-diagram-hydration.md) | Render Note Diagram Hydration | **Accepted** (DOM-class contract, static bundling; E6 scope only) |
| [ADR-043](ADR-043-file-note-opendocument-rtf-tsv-preview.md) | File Note Previews for OpenDocument, Rich Text and TSV | **Accepted** (supersedes only ADR-038 decision 4's format scope) |
| [ADR-044](ADR-044-legacy-office-view-only.md) | Legacy Binary Office Stored and Previewed View-Only | **Accepted** (supersedes only ADR-038 decision 4's deferred-legacy clause) |
| [ADR-045](ADR-045-file-note-chrome-ownership.md) | File Note Chrome Ownership — Engine Toolbar + Host Action Strip | **Accepted** (supersedes only ADR-038's placement clauses for File Notes) |
| [ADR-046](ADR-046-main-app-csp-removal.md) | Main-App CSP Removal | **Accepted** (owner decision 2026-12-12; supersedes ADR-038 decision 2's CSP record and ADR-041/042's no-CSP-change clauses for the main app only) |
| [ADR-047](ADR-047-diagram-official-engines.md) | Official Graphviz and PlantUML Engines on Host Surfaces | **Accepted** (owner decisions 2026-12-12; supersedes ADR-039's renderer-choice clauses for host surfaces only; ADR-041/042 frames unchanged) |
| [ADR-048](ADR-048-sandbox-own-code-trust-model.md) | Sandbox — Own-Code Trust Model (Trilium-style) | **Accepted** (owner decision 2026-12-12; supersedes the sandbox/frame clauses of ADR-007, ADR-028, ADR-032, ADR-035 and the delivery clauses of ADR-041/042; inert outside-code path unchanged) |
| [ADR-049](ADR-049-preview-diagram-dispatcher.md) | Official Diagram Dispatcher for Render Note and Authored HTML Preview Hydration | **Accepted** (owner decision 2026-12-12; partially supersedes ADR-047's hybrid preview limitation and ADR-042's hydration delivery; inert File Note preview unchanged) |
| [ADR-050](ADR-050-file-note-three-action-ux.md) | File Note Three-Action UX (New / Add / Import) | **Accepted** (owner decision 2026-12-12; label/UX only, no data-model change; records the Replace-file rename against ADR-038/ADR-044 without editing them) |
| [ADR-051](ADR-051-diagram-dark-adaptation.md) | Diagram Dark-Mode Adaptation (Display-Only SVG Recolour) | **Accepted** (owner decision 2026-12-12; measured-palette remap after sanitize for host PlantUML/Graphviz only; Mermaid and inert frame previews unchanged; language selector edit-only) |
| [ADR-052](ADR-052-file-note-chrome-homogeneity.md) | File Note Chrome Homogeneity — Shared Toolbar Row, Flush Viewer | **Accepted** (owner decision 2026-12-12; supersedes ADR-045 decision 2 and decision 1's shared-row sentence, ebar clauses preserved; `.preview` framing removal is a new decision; demo top bar not adopted). **Surface/border clauses of decisions 2 and 4 superseded by ADR-055** |
| [ADR-053](ADR-053-office-toolbar-row-placement.md) | Office Toolbar Row Placement — Full Ebar in the Shared Toolbar Row | **Accepted** (owner decision 2026-12-13; supersedes ADR-045 decision 1's ebar-placement clause and ADR-052 decisions 1/4; ADR-052 decision 5 stands; 40px restyle leaves ADR-052 decision 2 unchanged). **Decision 3's surface/border sentence superseded by ADR-055** |
| [ADR-054](ADR-054-mantine9-native-theme-ssot.md) | Mantine 9 Native Theme Single Source of Truth | **Accepted** (owner decisions 2026-12-13; accepted at Hard Checkpoint 2026-12-14; partially modifies ADR-003 theme clauses only) |
| [ADR-055](ADR-055-borderless-shell-tonal-separation.md) | Borderless Shell Tonal Separation | **Accepted** (owner decision 2026-12-14; supersedes only the surface/border clauses of ADR-052 decisions 2/4 and ADR-053 decision 3; ADR-052 D5, ADR-053 height/padding and ADR-054 ladder unchanged). **Status-bar/footer clause and decisions 2–4 superseded by ADR-056** |
| [ADR-056](ADR-056-published-palette-ladder-and-hairline-contract.md) | Published Palette Ladder and Hairline Shell Contract | **Accepted** (owner decision 2026-12-14; supersedes ADR-055's status-bar/footer clause and decisions 2–4, and ADR-054 decisions 2 (dark tuple/roster), 7 (light canvas) and 8 (schema fields/catppuccin deletion) precisely; `schemaVersion: 1`, ADR-054 decisions 5–6 unchanged; adds Catppuccin as the 5th theme with `W-015`) |
| [ADR-057](ADR-057-external-ai-document-and-diagram-read-surface.md) | External AI Document and Diagram Read Surface | **Accepted** (owner decisions 2026-12-14; extends the `ai-safe` surface from PLAN_EXTERNAL_AI_INTEGRATION Phases 0–3 with attachment discovery/structured text and diagram source read + targeted edit; legacy Office stays `422`; no server-side diagram rendering). **Attachment discovery, structured text, diagram read and targeted edit implemented** |
| [ADR-058](ADR-058-sidebar-tree-upgrade.md) | Sidebar Tree Upgrade (Multi-select, Bulk Trash, Native Tree Features) | **Accepted** (owner decisions 2026-12-14, implemented 2026-12-15; multi-select, bulk soft-delete and batch move as `ai-safe` page tools; in-place filtering, badges, header utilities, sorting, indent/cut-paste, density, backlink pill and Peek; permanent delete stays single-ID and out of the AI surface). **Decision 2's ancestor-drop/subpage sentences superseded by ADR-059** |
| [ADR-059](ADR-059-bulk-trash-selected-pages.md) | Bulk Trash Trashes Every Selected Page | **Accepted** (owner decision 2026-12-15; supersedes only ADR-058 decision 2's ancestor-drop and subpage sentences; trashes every requested living id deepest-first, unselected children still promote, tabs close only for trashed ids) |
| [ADR-060](ADR-060-rust-backend-embedded-server.md) | Embedded Rust Backend for RTWiki | **Accepted** (owner decision 2026-12-15; supersedes only ADR-002's backend/runtime clauses and ADR-011's sidecar clauses; retains browser mode via `RTWiki.exe --browser`). **Completed & Bun/sidecar retired (Phase 0b)**: Rust/Axum embedded in `RTWiki.exe` is the sole backend; `src/server/` and `RTWikiServer.exe` are deleted and no rollback sidecar remains |
| [ADR-061](ADR-061-sqlite-native-restore-and-control-ledger.md) | SQLite-Native Restore and a Restore Control Ledger | **Accepted** (owner decision 2026-12-22; refines ADR-005's data layout). Backed by two independently audited Windows spikes: restore through the SQLite Online Backup API with generation identity, and one minimal SQLite control ledger at `data/restore-control.sqlite` replacing the two restore JSON files. Refines ADR-005's data layout; does not change ADR-060, ADR-003 or the `VACUUM INTO` backup format. **Package 1 verdict GO WITH CHANGES**: restore on an exclusive maintenance connection after worker close/drain, ledger durability `WAL + synchronous = FULL` applied by every connection, corrupt/missing ledger never resets unresolved history, generation reconciliation required, and the new path is not activated before Package 2 |

## How to Read an ADR

Each ADR follows a consistent template:

- **Status** — Proposed, Accepted, or Deprecated
- **Context** — The problem or situation that led to the decision
- **Decision** — What was decided
- **Alternatives Considered** — Other options that were evaluated
- **Consequences** — What becomes easier or harder because of this decision
- **Risks** — Known downsides and how they will be mitigated
- **Revisit Conditions** — Circumstances that would trigger a re-evaluation of this decision

## Cross-References

- [ARCHITECTURE.md](../ARCHITECTURE.md) — the architecture document that these ADRs inform
- [README.md](../../README.md) — project overview and documentation index
