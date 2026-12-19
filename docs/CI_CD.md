# CI / CD

This document describes the planned GitHub Actions workflow for RTWiki. It specifies what the pipeline does, when it runs, and what gates must pass. No workflow YAML is created in this phase.

## 1. Platform

- **Runner:** `windows-latest` for every product job (build, Rust tests, browser tests, packaging). The documentation verifier runs on `ubuntu-latest`, which is enough because it only reads Markdown. The product is a portable Windows artifact (ADR-005), and the WebView2 desktop shell is Windows-only, so a Linux runner cannot tell us whether a Windows build works.
- **Toolchains:** Bun is installed by each workflow at the pinned version (`1.4.5`); Rust is pinned to `1.100.0` by `rust-toolchain.toml` and installed explicitly in the workflows that compile `src-tauri/`. The user's PC does **not** need Bun, Node.js, Docker, or any compiler installed; the shipped application needs no Node/Bun runtime (the Rust backend is embedded in `RTWiki.exe`). WebView2 ships with Windows 10 1803+.

## 2. Trigger Conditions

| Event | Workflow |
|-------|----------|
| Push to `main` | Full pipeline (format, lint, type-check, test, build, package) |
| Pull request to `main` | Full pipeline (same checks, no packaging) |
| Manual dispatch (workflow_dispatch) | Full pipeline including packaging |
| Release tag (`v*`) | Full pipeline + publish to GitHub Releases |

## 3. Pipeline Stages

### Stage 1: Install

```
- Checkout repository
- Install pinned Bun version (e.g., bun-v1.2.0)
- Restore cached node_modules/bun install (frozen lockfile)
- Verify Bun version matches the pinned value
```

### Stage 2: Formatting Check

```
- Run: bun run format:check
- Fails the pipeline if any file is not formatted according to the project formatter (Prettier or Biome)
```

### Stage 3: Lint

```
- Run: bun run lint
- Fails on any lint error. No warnings are allowed to become accepted.
```

### Stage 4: Type Checking

```
- Run: bun run typecheck
- Uses TypeScript strict mode. No `skipLibCheck` bypass.
```

### Stage 5: Unit Tests

```
- Run: bun run test:unit
- Tests are mandatory for the following areas:
  - Database migrations and persistence
  - Autosave and recovery from interrupted saves
  - Backup creation and restore
  - HTML and Markdown import and sanitization
  - Note-package (`.rtwiki.zip`) import, validation, transactional write, and rollback
  - Custom-content sandbox isolation (no same-origin, no network, no parent DOM)
  - Attachment validation and path safety
  - API validation and error handling
- Coverage is collected and reported.
- A global failure percentage will only be introduced after a meaningful baseline exists.
- High line coverage must not replace behavioural acceptance tests.
```

### Stage 6: Integration Tests

```
- Run: bun run test:integration
- Spins up a temporary SQLite database in memory or a temp file.
- Tests page CRUD, attachment upload, search, and backup round-trip.
- Cleans up the temp database after each test suite.
```

### Stage 7: Frontend Build

```
- Run: bun run build:frontend
- Vite production build. Checks for runtime CDN references (custom check).
- Fails if any imported asset resolves to an external URL.
```

### Stage 8: Backend Build

```
- Run: bun run build:backend
- Compiles TypeScript to JavaScript (or Bun emits directly).
- Fails on any compilation error.
```

### Stage 9: Windows Executable Compilation

```
- Runner: windows-latest
- Run: bun run build:exe
- Produces a self-contained Windows executable (.exe) with the Vite-built frontend assets bundled alongside.
- The executable is a single binary that can run without any installed runtime.
```

### Stage 9b: Desktop Shell Compilation (Tauri)

```
- Runner: windows-latest (requires the Rust toolchain; end users need nothing installed — WebView2 ships with Windows).
- Run: bun run build:desktop (Vite frontend, then the Tauri shell RTWiki.exe with the Rust/Axum backend embedded).
- Rust/Axum embedded in RTWiki.exe is the only backend; the former RTWikiServer.exe sidecar and its Bun/Hono server are retired.
- The TypeScript quality gates above still apply to the web code; Rust compilation failures fail this stage.
- Produces the desktop portable package (RTWiki.exe + web/) alongside the browser-first package. See [ADR-011](adr/ADR-011-tauri-desktop-wrapper.md).
- The desktop smoke test (`scripts/ci/windows-smoke-desktop.ps1`) proves the packaged
  shell starts and serves the app, the close dialog handshake is reliable, single
  instance works, and the token-protected shutdown completes. Rust unit tests
  (`cargo test` from `src-tauri/`) cover the same lifecycle.
```

### Stage 10: Portable Artifact Packaging

```
- Run: bun run package
- Packages the executable and all assets into a versioned .zip artifact.
- Artifact naming convention: RTWiki-{version}-windows-x64.zip
- Version is read from the lockfile or git tag.
```

### Stage 11: Portable Artifact Smoke Test

```
- Extract the .zip artifact to a temporary directory.
- Run the .exe and verify it starts without errors.
- Verify that data/ and logs/ directories are created automatically on first launch.
- Verify the browser opens and the application is reachable.
- Fails the pipeline if the executable does not start or the directories are not created.
```

### Stage 12: Upload Build Artifact

```
- Upload the .zip artifact to GitHub Actions artifacts.
- Artifact is available for 90 days on non-release runs.
```

### Stage 13: GitHub Release (tags only)

```
- Create a GitHub Release with the packaged artifact attached.
- Release notes are generated from the commit messages between tags.
- A checksum file (SHA-256) is also attached for verification.
```

## 4. Quality Gates

The pipeline fails on any of the following conditions:

| Gate | Action on Failure |
|------|------------------|
| Formatting check | Pipeline fails |
| Lint | Pipeline fails |
| Type check | Pipeline fails |
| Unit tests | Pipeline fails |
| Integration tests | Pipeline fails |
| Frontend build | Pipeline fails |
| Backend build | Pipeline fails |
| Windows executable build | Pipeline fails (non-tag PRs only; tag builds continue to package) |
| Portable artifact smoke test | Pipeline fails |
| Bundle size regression > 20% | Warning (does not fail, but alerts the team) |

## 5. Artifacts

| Artifact | Produced By | Naming |
|----------|------------|--------|
| Frontend build | Stage 7 | `dist/` (intermediate) |
| Backend build | Stage 8 | `dist-backend/` (intermediate) |
| Windows executable | Stage 9 | `RTWiki.exe` |
| Desktop shell (embedded backend) | Stage 9b | `RTWiki.exe` (desktop portable package; the `web/` tree is staged beside it) |
| Portable package | Stage 10 | `RTWiki-{version}-windows-x64.zip` |
| Checksum | Stage 10 | `RTWiki-{version}-windows-x64.zip.sha256` |

## 6. Environment Variables

The workflow uses GitHub Actions secrets for any values that must not be hardcoded:

| Secret | Purpose |
|--------|---------|
| (None required for MVP) | No API keys or tokens are needed |

If future phases require signing or publishing credentials, they will be added as GitHub Secrets at that time.

## 7. Cross-References

- [DEVELOPMENT_STANDARDS.md](DEVELOPMENT_STANDARDS.md) — the rules the pipeline enforces
- [ARCHITECTURE.md](ARCHITECTURE.md) — what is built and packaged
- [ROADMAP.md](ROADMAP.md) — future phases that may add pipeline stages
- [ADR-006](adr/ADR-006-rich-content-and-import-contract.md) — rich-content model and import contract
- [ADR-007](adr/ADR-007-sandboxed-custom-content.md) — sandboxed custom content
- [ADR-011](adr/ADR-011-tauri-desktop-wrapper.md) — desktop shell build and packaging

## 8. Implemented Quality Gates

The sections above are the original design; these are the workflows that exist.

| Workflow | Trigger | Gates |
|---|---|---|
| [`build.yml`](../.github/workflows/build.yml) | push to `main`/`develop`/`feature/**`, PR to `main` | **verify** job: app-version check, diagram-runtime drift, format, lint, typecheck, frontend build, `bun test`. **rust-tests** job: `cargo check --locked`, `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked` on the pinned toolchain with `rust-cache`. **rust-release-tests** job: `cargo check --release --locked` and `cargo test --release --locked` (release profile: no `debug_assertions`, no overflow checks). **browser-tests** job: Playwright Chromium against the built application |
| [`windows-desktop.yml`](../.github/workflows/windows-desktop.yml) | push to `main`/`develop`, manual | The one canonical Windows packaging workflow: Rust toolchain + cache, icon validation, `cargo metadata --locked` (lockfile freshness), `build:desktop` (Vite frontend + Tauri shell with the embedded Rust backend), portable staging (`RTWiki.exe` + `web/`), desktop smoke test, compiled-executable gates (`verify-compiled-e2e.ts` against the packaged Rust app), portable ZIP, PDB symbol artifact upload; a failing gate blocks upload |
| [`windows-smoke.yml`](../.github/workflows/windows-smoke.yml) | manual only | Diagnostic portable build + desktop smoke test; deliberately never gates normal builds |
| [`docs-quality.yml`](../.github/workflows/docs-quality.yml) | push to `main`/`develop`/`feature/**` and PRs touching Markdown, `scripts/verify-docs.ts` or the workflow; manual | `bun scripts/verify-docs.ts`: Markdown link integrity, document structure, required-file presence, ADR status and index entries, project-status line, portable-layout rules and requirement-ID integrity |

Required gates never bypass a failure. Artifacts are uploaded only after the gates pass,
with least-privilege `permissions: contents: read` in every workflow.

## 9. Local Development Flow

Rust/Axum embedded in `RTWiki.exe` is the only backend; Bun runs the frontend
toolchain only. There are two flows, and the choice is deliberate.

**UI work with HMR (the durable flow):**

```bash
bun run dev:backend   # terminal 1: the Rust backend on 127.0.0.1:8080, no window
bun run dev:web       # terminal 2: Vite on 127.0.0.1:5173
```

Open `http://127.0.0.1:5173`. Vite serves the React app with hot module
replacement and proxies `/api` to the Rust backend on 8080
(`vite.config.ts`, `server.proxy`). `dev:backend` runs
`cargo run --locked --manifest-path src-tauri/Cargo.toml -- --browser --no-open`,
which starts the HTTP backend and tray without opening a window or a browser.

**Shell/native work:** `bun run dev:desktop` (`tauri dev`). `tauri.conf.json`
declares `devUrl` `http://127.0.0.1:5173` and
`beforeDevCommand` `bun run dev:web`, so the CLI starts Vite, waits for it, then
builds and launches the shell.

**Why not HMR in the Tauri window?** `navigate_and_reveal`
(`src-tauri/src/desktop/backend.rs`) navigates the webview to the backend's own
loopback URL once `/health` answers. The backend serves the built
`<repo>/build/web` in development, so the window necessarily leaves the Vite
origin after startup. The Vite server stays up beside it, and the browser tab
at 5173 is where HMR happens. The window is for native behaviour (tray, close
dialog, geometry, autostart); run `bun run build:web` first if it should show
the current UI.

A `devUrl` pointing at the backend itself (the previous `8080`) deadlocks:
`tauri dev` waits for that URL before launching the app, and the app is what
starts the backend.
