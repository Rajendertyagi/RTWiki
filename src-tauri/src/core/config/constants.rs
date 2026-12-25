// ---------------------------------------------------------------------------
// Central constants (single source of truth; values from
// `src/shared/constants/index.ts`)
// ---------------------------------------------------------------------------

pub const APP_NAME: &str = "RTWiki";
pub const APP_VERSION: &str = "0.1.0";
pub const DATABASE_FILENAME: &str = "rtwiki.sqlite";
pub const ATTACHMENTS_DIR: &str = "attachments";
pub const BACKUPS_DIR: &str = "backups";
pub const LOGS_DIR: &str = "logs";
pub const LOG_FILENAME: &str = "rtwiki.log";
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8080;

/// User-configurable ports must stay in the unprivileged range
/// (`MIN_USER_PORT`/`MAX_USER_PORT`, `src/shared/constants/index.ts:13-14`).
/// Port 0 is reserved for test auto-assignment and is never accepted from
/// settings.
pub const MIN_USER_PORT: i64 = 1024;
pub const MAX_USER_PORT: i64 = 65535;

/// Window close behaviours for the desktop shell (`CLOSE_BEHAVIORS`,
/// `src/shared/constants/index.ts:400`), in order.
pub const CLOSE_BEHAVIORS: [&str; 3] = ["ask", "minimize", "quit"];
pub const HEALTH_PATH: &str = "/health";
pub const RENDER_COMPILER_WORKER_PATH: &str = "/render-compiler-worker.js";

/// Ceiling for page create/update JSON bodies (`MAX_PAGE_JSON_BODY_BYTES`,
/// `src/shared/constants/index.ts:20`): 4 MiB.
pub const MAX_PAGE_JSON_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Ceiling for schedule entry/reminder/preset JSON bodies
/// (`MAX_SCHEDULE_JSON_BODY_BYTES`, `src/shared/constants/index.ts:84`):
/// 1 MiB. Also the shared JSON reader's default ceiling
/// (`src/server/utils/read-json.ts:61`).
pub const MAX_SCHEDULE_JSON_BODY_BYTES: usize = 1024 * 1024;

/// Groups that can be exposed through the derived AI tool manifest
/// (`AI_TOOL_GROUPS`, `src/shared/constants/index.ts:426`), in order.
pub const AI_TOOL_GROUPS: [&str; 5] = ["pages", "attachments", "schedule", "settings", "import"];

/// Valid colour-scheme choices (`COLOR_SCHEMES`,
/// `src/shared/constants/index.ts:431`), in order.
pub const COLOR_SCHEMES: [&str; 3] = ["auto", "light", "dark"];

/// Default appearance values (`src/server/settings/index.ts:266-267`).
pub const DEFAULT_THEME_ID: &str = "default";
pub const DEFAULT_COLOR_SCHEME: &str = "auto";

/// Bounded log rotation: current file plus at most this many rotated files
/// (`rtwiki.1.log` .. `rtwiki.3.log`).
pub const LOG_MAX_BYTES: u64 = 1_000_000;
pub const LOG_MAX_ROTATED_FILES: usize = 3;

/// The three fixed backup slots, in seeding order.
pub const BACKUP_SLOTS: [&str; 3] = ["daily", "weekly", "monthly"];

/// `rtwiki-backup-`: each slot file is the period name, not a timestamp
/// (`BACKUP_FILENAME_PREFIX`, `src/shared/constants/index.ts:474`).
pub const BACKUP_FILENAME_PREFIX: &str = "rtwiki-backup-";

/// Suffix on the in-progress backup, moved onto the slot only after
/// `VACUUM INTO` completes (`BACKUP_PARTIAL_SUFFIX`,
/// `src/shared/constants/index.ts:471`).
pub const BACKUP_PARTIAL_SUFFIX: &str = ".partial";

/// Name prefix and extension of the timetable snapshot taken before a
/// destructive preset replace, stored in `data/backups/` beside the slot
/// backups so the existing inspect/restore routes can reach it by filename.
pub const PRE_PRESET_SNAPSHOT_PREFIX: &str = "rtwiki-pre-preset-";
pub const PRE_PRESET_SNAPSHOT_SUFFIX: &str = ".sqlite";

/// Backup schedule cadence: a periodic check plus a kickoff shortly after
/// startup (`BACKUP_CHECK_INTERVAL_MS` / `BACKUP_STARTUP_KICKOFF_MS`,
/// `src/shared/constants/index.ts:487-488`).
pub const BACKUP_CHECK_INTERVAL_MS: u64 = 4 * 60 * 60 * 1000;
pub const BACKUP_STARTUP_KICKOFF_MS: u64 = 5 * 60 * 1000;

/// Ceiling and floor on a configured backup interval, in hours
/// (`MIN_BACKUP_INTERVAL_HOURS`/`MAX_BACKUP_INTERVAL_HOURS`,
/// `src/shared/constants/index.ts:462-463`).
pub const MIN_BACKUP_INTERVAL_HOURS: i64 = 1;
pub const MAX_BACKUP_INTERVAL_HOURS: i64 = 24 * 365;

/// Default interval (hours) at which each backup slot becomes due.
pub fn backup_default_interval_hours(slot: &str) -> u64 {
  match slot {
    "daily" => 24,
    "weekly" => 24 * 7,
    "monthly" => 24 * 30,
    _ => 24,
  }
}

// Settings keys in the SQLite `settings` table
// (`src/shared/constants/index.ts:410-416`).
pub const SETTINGS_KEY_SERVER_PORT: &str = "server.port";
pub const SETTINGS_KEY_CLOSE_BEHAVIOR: &str = "desktop.closeBehavior";
pub const SETTINGS_KEY_REMEMBER_CLOSE_CHOICE: &str = "desktop.rememberCloseChoice";
pub const SETTINGS_KEY_BACKUP_SLOTS: &str = "backup.slots";
pub const SETTINGS_KEY_THEME_ID: &str = "appearance.themeId";
pub const SETTINGS_KEY_COLOR_SCHEME: &str = "appearance.colorScheme";
pub const SETTINGS_KEY_AI_TOOLS: &str = "ai.tools";
/// Saved window geometry. Shell-only: read and written through the DB worker
/// by the desktop shell (`geom.rs`), never through the settings API.
pub const SETTINGS_KEY_WINDOW_GEOMETRY: &str = "window.geometry";

/// Bounded time allowed for the full save at shutdown, in milliseconds
/// (`SHUTDOWN_FULL_SAVE_TIMEOUT_MS`).
pub const SHUTDOWN_FULL_SAVE_TIMEOUT_MS: u64 = 3_000;

/// Bounded time allowed to drain in-flight work at shutdown, in
/// milliseconds (`SHUTDOWN_DRAIN_TIMEOUT_MS`).
pub const SHUTDOWN_DRAIN_TIMEOUT_MS: u64 = 2_000;

/// Marker written into `data/` once a startup has passed every check, and
/// removed on a clean exit (`CLEAN_EXIT_MARKER_FILENAME`,
/// `src/shared/constants/index.ts:388`). Its presence at the next start
/// means the previous run did not close cleanly.
pub const CLEAN_EXIT_MARKER_FILENAME: &str = "clean-exit";

/// Prefix of the database copy a restore moves aside before replacing it
/// (`PRE_RESTORE_FILENAME_PREFIX`, `src/shared/constants/index.ts:481`).
/// The `-wal`/`-shm` sidecars are moved under the same base name.
pub const PRE_RESTORE_FILENAME_PREFIX: &str = "rtwiki.pre-restore-";

/// The restore control ledger in `data/` ([ADR-061](../../../../docs/adr/ADR-061-sqlite-native-restore-and-control-ledger.md)):
/// one minimal SQLite database holding restore operation state and history.
/// It stores operational metadata only and is excluded from backups (a backup
/// is a `VACUUM INTO` copy of the main database, so it never contains it).
pub const RESTORE_CONTROL_FILENAME: &str = "restore-control.sqlite";

/// Settings key holding the restore generation identity of the main database
/// (`restore.generation`). The row is the generation the database contents were
/// last committed as; an absent row is the baseline (no restore has run).
pub const SETTINGS_KEY_RESTORE_GENERATION: &str = "restore.generation";

/// Previous control-ledger schema version supported for transactional upgrade
/// into [`RESTORE_CONTROL_SCHEMA_VERSION`].
pub const RESTORE_CONTROL_SCHEMA_VERSION_V2: i64 = 2;

/// Control-ledger schema version, stored in the ledger's `PRAGMA user_version`.
/// An unknown version is refused, never guessed at. Version 2 added the durable
/// execution `phase` (never overwritten by a terminal write) and the
/// exceptional-recovery manifest. Version 3 added `planned_preserved_filename`,
/// persisted during restore acceptance before HTTP 202 and distinct from the
/// verified preservation artifact identity.
pub const RESTORE_CONTROL_SCHEMA_VERSION: i64 = 3;

/// How many terminal restore operations the control ledger retains. Only
/// terminal rows are pruned: an unresolved operation is never forgotten.
/// Duplicate-operation rejection follows this bound: an operation ID is
/// refused while its record exists, so a pruned ID can be accepted again and
/// raising this single constant widens the window.
pub const RESTORE_CONTROL_RETAINED_OPERATIONS: usize = 64;

/// Pages copied per `Backup::step()` call. One step holds the destination
/// write lock only for its own pages, so the copy stays interruptible and the
/// bounded BUSY/LOCKED retry can observe progress.
pub const RESTORE_BACKUP_PAGES_PER_STEP: std::ffi::c_int = 512;

/// Total time one Backup copy may spend retrying BUSY/LOCKED before it is
/// reported as a typed busy outcome. The destination rolls back on abandon.
pub const RESTORE_BACKUP_RETRY_BUDGET_MS: u64 = 5_000;

/// Delay between BUSY/LOCKED retries of one Backup step.
pub const RESTORE_BACKUP_RETRY_DELAY_MS: u64 = 50;

/// Header carrying the per-process shutdown token
/// (`SHUTDOWN_TOKEN_HEADER`, `src/shared/constants/index.ts:291`).
pub const SHUTDOWN_TOKEN_HEADER: &str = "x-rtwiki-shutdown-token";

/// Sanitized frontend-error reporting endpoint limits
/// (`MAX_CLIENT_ERROR_BODY_BYTES` / `CLIENT_ERROR_RATE_LIMIT_*`,
/// `src/shared/constants/index.ts:300-302`): 8 KiB body, 20 reports/minute.
pub const MAX_CLIENT_ERROR_BODY_BYTES: usize = 8 * 1024;
pub const CLIENT_ERROR_RATE_LIMIT_MAX: usize = 20;
pub const CLIENT_ERROR_RATE_LIMIT_WINDOW_MS: u64 = 60_000;

/// Largest accepted attachment upload, in bytes
/// (`PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES`, `src/shared/constants/index.ts:177`):
/// 100 MiB. Bounds what arrives; the parser boundary re-checks it before any
/// parse (Phase 6 `ParseLimits::max_input_bytes`).
pub const PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES: u64 = 100 * 1024 * 1024;

/// Advisory document-size warning threshold, in bytes
/// (`DOCUMENT_SIZE_WARNING_BYTES`, `src/shared/constants/index.ts:222`): 50 MiB.
/// Advisory only — a document over it is still stored and indexed, with a
/// `document_size_warning` ingest warning.
pub const DOCUMENT_SIZE_WARNING_BYTES: u64 = 50 * 1024 * 1024;

/// The one `document_size_warning` message and threshold check, shared by
/// the parser boundary (`ExtractionWarning`) and the import pipeline
/// (`IngestWarning`) so the two copies cannot drift apart.
pub const DOCUMENT_SIZE_WARNING_MESSAGE: &str =
  "This document is large. It was added, but it may be slow to open and search.";

/// Bun's check is a strict `>` against the threshold.
pub fn exceeds_document_size_warning(byte_len: u64, threshold: u64) -> bool {
  byte_len > threshold
}

/// Ceiling on the uncompressed size of a document's ZIP container, in bytes
/// (`DOCUMENT_MAX_UNCOMPRESSED_BYTES`, `src/shared/constants/index.ts:244`):
/// 512 MiB. Enforced pre-parse from the ZIP central directory (Phase 6).
pub const DOCUMENT_MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

/// Ceiling on the number of entries in a document's ZIP container
/// (`DOCUMENT_MAX_ZIP_ENTRIES`, `src/shared/constants/index.ts:255`): 10,000.
pub const DOCUMENT_MAX_ZIP_ENTRIES: usize = 10_000;

/// Wall-clock ceiling for one document parse, in milliseconds
/// (`DOCUMENT_PARSE_TIMEOUT_MS`, `src/shared/constants/index.ts:283`): 30 s.
/// In Rust this is a hard worker-process deadline (Phase 6 §6.3), not a
/// cooperative timer.
pub const DOCUMENT_PARSE_TIMEOUT_MS: u64 = 30_000;

/// The one shared 100,000-character text cap
/// (`MAX_TEXT_SOURCE_CHARS`, `src/shared/constants/index.ts:40`), counted in
/// UTF-16 code units to match JavaScript `.length` semantics (Phase 6
/// search-text truncation and the signature-less `truncated` flag).
pub const MAX_TEXT_SOURCE_CHARS: usize = 100_000;

/// Ceiling on total pixels (width × height) of an uploaded image
/// (`PROVISIONAL_MAX_IMAGE_PIXELS`, `src/shared/constants/index.ts:290`):
/// 50 MP. Read from the file's own header at ingest, never after a decode.
pub const PROVISIONAL_MAX_IMAGE_PIXELS: u64 = 50_000_000;

/// Import preview store bounds (`IMPORT_PREVIEW_*`,
/// `src/shared/constants/index.ts:126-148`). A preview holds prepared bytes
/// in memory until confirm consumes them: entries expire after the TTL,
/// at most this many entries are retained, the aggregate byte budget evicts
/// the oldest first, and one preview may hold at most this many files.
pub const IMPORT_PREVIEW_TTL_MS: u64 = 10 * 60 * 1000;
pub const IMPORT_PREVIEW_MAX_ENTRIES: usize = 32;
pub const IMPORT_PREVIEW_MAX_TOTAL_BYTES: usize = 256 * 1024 * 1024;
pub const IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW: usize = 50;

/// Largest number of data rows rendered into a Markdown table for a `.csv`
/// (`CSV_TABLE_MAX_ROWS`, `src/shared/constants/index.ts:166`): 1,000. Beyond
/// this the table is bounded with a `csv/truncated` warning, never silently.
pub const CSV_TABLE_MAX_ROWS: usize = 1_000;

/// Opt-in structured client debug logging (Debug Mode) limits and file
/// (`DEBUG_LOG_FILENAME` / `DEBUG_LOG_MAX_*` / `MAX_CLIENT_DEBUG_BODY_BYTES`
/// / `CLIENT_DEBUG_RATE_LIMIT_*` / `CLIENT_DEBUG_MAX_EVENTS_PER_BATCH`,
/// `src/shared/constants/index.ts:307-314`): events append as JSONL to
/// `logs/rtwiki-debug.jsonl` with the same bounded rotation as the main log.
pub const DEBUG_LOG_FILENAME: &str = "rtwiki-debug.jsonl";
pub const DEBUG_LOG_MAX_BYTES: u64 = 1_000_000;
pub const DEBUG_LOG_MAX_ROTATED_FILES: usize = 3;
pub const MAX_CLIENT_DEBUG_BODY_BYTES: usize = 32 * 1024;
pub const CLIENT_DEBUG_RATE_LIMIT_MAX: usize = 120;
pub const CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS: u64 = 60_000;
pub const CLIENT_DEBUG_MAX_EVENTS_PER_BATCH: usize = 100;
