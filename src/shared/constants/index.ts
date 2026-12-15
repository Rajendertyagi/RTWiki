export const APP_NAME = 'RTWiki' as const
export const APP_VERSION = '0.1.0' as const
export const HEALTH_PATH = '/health' as const
export const DATABASE_FILENAME = 'rtwiki.sqlite' as const
export const ATTACHMENTS_DIR = 'attachments' as const
export const BACKUPS_DIR = 'backups' as const
export const LOGS_DIR = 'logs' as const
export const LOG_FILENAME = 'rtwiki.log' as const
export const DEFAULT_HOST = '127.0.0.1' as const
export const DEFAULT_PORT = 8080 as const
// User-configurable ports must stay in the unprivileged range. Port 0 is
// reserved for test auto-assignment and is never accepted from settings.
export const MIN_USER_PORT = 1024 as const
export const MAX_USER_PORT = 65535 as const
// Ceiling for page create/update JSON bodies: accommodates the worst-case
// JSON encoding overhead of a fully populated canonical HTML-page content
// document (v3: a single `html` field capped at 2 MiB — see
// `MAX_HTML_BYTES` in `shared/schemas/html-content.ts`; there are no
// separate CSS/JS fields in v3) with generous headroom.
export const MAX_PAGE_JSON_BODY_BYTES = 4 * 1024 * 1024

/**
 * Largest page title, in characters. The one number the page schemas and
 * the import-title derivation agree on, so an imported file name can never
 * derive a title the create-page schema would refuse.
 */
export const MAX_PAGE_TITLE_LENGTH = 200 as const

/**
 * The one shared 100,000-character text cap.
 *
 * Several surfaces cap a single text source at the same figure — Markdown
 * page source, extracted document text, search-extraction input and a
 * visual-page block source. Defined once here so the surfaces cannot drift
 * apart by editing one literal; each surface keeps its own named alias
 * (`MAX_MARKDOWN_SOURCE_CHARS`, `DOCUMENT_TEXT_MAX_CHARS`,
 * `SEARCH_EXTRACTION_MAX_CHARS`, `MAX_VISUAL_SOURCE_LENGTH`) pointing at
 * this value.
 */
export const MAX_TEXT_SOURCE_CHARS = 100_000 as const

/**
 * Largest number of pages `POST /api/pages/batch` may create in one transaction.
 *
 * The request body already has a byte ceiling above; this bounds the amount of
 * write and search-index work a single batch can request. Defined once so the
 * schema that refuses an oversized batch and any client that builds one cannot
 * disagree about the number.
 */
export const MAX_BATCH_PAGES = 100

/**
 * Largest number of pages `POST /api/pages/batch-delete` may move to Trash in
 * one transaction. Defined once, beside `MAX_BATCH_PAGES`, so the schema that
 * refuses an oversized batch, any client that chunks a larger selection, and
 * the copy that names the cap cannot disagree about the number.
 */
export const MAX_BATCH_DELETE_PAGES = 500

/**
 * Largest number of pages `POST /api/pages/batch-move` may move in one
 * transaction. Defined once, beside `MAX_BATCH_DELETE_PAGES`, so the schema
 * that refuses an oversized batch and any client that chunks a larger
 * selection cannot disagree about the number.
 */
export const MAX_BATCH_MOVE_PAGES = 500

/**
 * Largest number of pages `POST /api/pages/batch-restore` may restore from
 * Trash in one transaction. Defined once, beside `MAX_BATCH_DELETE_PAGES`, so
 * the schema that refuses an oversized batch and any client that chunks a
 * larger selection cannot disagree about the number.
 */
export const MAX_BATCH_RESTORE_PAGES = 500

// Ceiling for schedule entry, reminder and timetable-preset JSON bodies.
// A timetable is a list of small period/reminder records (titles capped at 200
// characters, times as HH:mm), so this is generous by roughly an order of
// magnitude even for a full-term preset of a few hundred periods — while still
// refusing an unbounded body before it is parsed. Provisional, like its
// neighbours. The former global `MAX_REQUEST_SIZE` (100 MB) was removed rather
// than enforced: no request path read it, and 100 MB is above every ceiling
// actually enforced, so it could not have changed any reachable outcome.
export const MAX_SCHEDULE_JSON_BODY_BYTES = 1024 * 1024

/**
 * The authoritative limit on a Markdown page's **source**, in characters.
 *
 * This is the one number the whole import path agrees on. It was previously implicit
 * in two places that disagreed by an order of magnitude — a 100,000-character ceiling
 * inside the stored-content schema, and a 1,000,000-*byte* ceiling in the sidebar's
 * Markdown picker. A ~150 KB file passed the picker, was posted in full, and was
 * refused by the server with a message that named neither the limit nor the file. The
 * user could start an import the backend was always going to reject.
 *
 * Characters, not bytes, because characters are what the schema validates and what the
 * user sees in an editor. The two are related but not interchangeable: 100,000
 * characters is at most 400 KB of UTF-8 and at least 100 KB of ASCII.
 *
 * Enforced at the schema (`MarkdownPageContentSchema`) and therefore at **every**
 * server write path — create, update and autosave alike. It used to be enforced on
 * create only, so autosave could push a note past the point its own editor could read
 * it back.
 */
export const MAX_MARKDOWN_SOURCE_CHARS = MAX_TEXT_SOURCE_CHARS

/**
 * Title given to an imported page when the source file name yields none.
 *
 * The server cannot import the web UI text dictionary, so the fallback a
 * converted import needs lives here as the single source of truth. The web
 * config's `untitledPage` string points at this same value, so an imported
 * page and a manually created untitled page can never disagree.
 */
export const DEFAULT_IMPORTED_PAGE_TITLE = 'Untitled' as const

/**
 * Import preview store bounds (Phase 3, `POST /api/import/preview`).
 *
 * A preview keeps the prepared bytes in memory until confirm consumes them. It
 * is process-local and non-durable by design: a restart discards every pending
 * preview, and the client must preview again. These two values keep that store
 * bounded so a long-running session cannot grow it without limit. They are
 * provisional centralized defaults, like the neighbouring limits.
 */
export const IMPORT_PREVIEW_TTL_MS = 10 * 60 * 1000
export const IMPORT_PREVIEW_MAX_ENTRIES = 32

/**
 * Total bytes retained across all pending import previews.
 *
 * A preview holds the prepared file bytes in memory until confirm consumes them.
 * Without an aggregate ceiling, 32 entries of near-100 MB files could retain
 * roughly 3.2 GB. On `store()` the oldest entries are evicted until the total
 * fits this budget. A single preview is still admitted even if it alone exceeds
 * the budget: the multipart body limit already bounds one request, and refusing
 * an explicitly requested preview would be worse than a bounded overshoot.
 */
export const IMPORT_PREVIEW_MAX_TOTAL_BYTES = 256 * 1024 * 1024

/**
 * Largest number of files a single import preview may contain.
 *
 * Bounds the conversion work of one preview request and the number of pages a
 * confirm commits in one transaction. Defined once so the store that refuses an
 * oversized batch and any client that builds one cannot disagree.
 */
export const IMPORT_PREVIEW_MAX_FILES_PER_PREVIEW = 50

/**
 * Largest Markdown file the picker will *read into memory*.
 *
 * A transport concern, distinct from `MAX_MARKDOWN_SOURCE_CHARS` above and deliberately
 * larger: 100,000 characters cannot exceed 400 KB of UTF-8, so anything past this is
 * certainly over the content limit, and refusing it before decoding avoids handing a
 * 50 MB file to `FileReader` for a check that was always going to fail.
 */
export const MARKDOWN_IMPORT_MAX_FILE_BYTES = 1024 * 1024

/**
 * Largest number of data rows rendered into a Markdown table when a `.csv` is
 * converted to a native note (Phase 2 import routing). Beyond this the table is
 * bounded and a `csv/truncated` warning is emitted — never a silent truncation.
 * The original bytes are always stored as an attachment, so nothing is lost.
 */
export const CSV_TABLE_MAX_ROWS = 1000
// Live-preview rebuild delay for editable HTML pages: applied after the last
// keystroke so typing never rebuilds the sandboxed document per keystroke.
export const PREVIEW_REBUILD_DEBOUNCE_MS = 800 as const
export const PROVISIONAL_AUTOSAVE_DEBOUNCE_MS = 2000 as const
/**
 * How often an open tab checks whether the served build changed. The check
 * also runs whenever the tab becomes visible, so a user returning to a
 * long-open window is told about a new build promptly.
 */
export const BUILD_UPDATE_CHECK_INTERVAL_MS = 5 * 60 * 1000
export const PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES = 100 * 1024 * 1024

/**
 * Render Note main-app mount contract (ADR-048). These are defined once here
 * so the compiler, the host mount and the tests cannot drift apart. None of
 * them is a new global request ceiling — they bound only Render Note code
 * and its direct `api` calls.
 */
/** Per-instance channel: 16 cryptographically random bytes, hex-encoded. */
export const RENDER_CHANNEL_BYTES = 16 as const
/** Largest compiled script executed by the main-app mount. */
export const RENDER_MAX_CODE_BYTES = 1024 * 1024

/** Debounce between a JSX edit and its automatic recompile (R-B). */
export const RENDER_COMPILE_DEBOUNCE_MS = 250 as const
/** Largest single `api` payload (requests and responses). */
export const RENDER_MAX_PAYLOAD_BYTES = 8 * 1024
/** Local, same-origin path of the dedicated Render Note compiler worker. */
export const RENDER_COMPILER_WORKER_PATH = '/render-compiler-worker.js' as const

/**
 * Inert-preview bootstrap timeout (ADR-048: the authored-HTML bridge itself
 * is retired; the inert bootstrap template still carries the substituted
 * value for its dormant bridge installer).
 */
/** Deadline for a bridge request to receive its response. */
export const HTML_BRIDGE_REQUEST_TIMEOUT_MS = 10_000 as const

/**
 * How long a File Note save may take to report completion before the flush
 * path treats it as failed. Bounds the save-completion race in
 * `file-note-workspace.tsx` so a wedged engine save cannot hang a flush.
 */
export const FILE_NOTE_SAVE_TIMEOUT_MS = 20_000 as const

/**
 * Size above which an accepted document is flagged with a warning.
 *
 * This is advisory, not a limit: a document over it is still stored and indexed.
 * It is one number so the threshold cannot drift between the server that decides
 * to warn and the client that shows the message. The hard upload ceiling
 * (`PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES`) is 100 MB, so this 50 MB warning is
 * observable for documents between 50 MB and 100 MB: they pass the body limit and
 * are stored, but still carry the advisory warning.
 */
export const DOCUMENT_SIZE_WARNING_BYTES = 50 * 1024 * 1024

/**
 * Ceiling on the **uncompressed** size of a document's ZIP container.
 *
 * `PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES` above bounds what *arrives*, which is the wrong
 * bound for a ZIP-backed format: a DOCX, XLSX, PPTX, ODT, ODS, ODP or EPUB is a compressed
 * archive, so a file comfortably inside the upload limit can ask the parser to materialise
 * far more than it. The classic case is a run of identical bytes — a repeated string, or an
 * empty entry a million rows tall — which costs almost nothing to store and everything to
 * expand.
 *
 * RTWiki previously took whatever `officeparser`'s own default happened to be, which is a
 * library's internal default rather than a decision recorded anywhere in this project. It is
 * now stated here, so a change to it is a deliberate act with a diff and a review, and so
 * the SECURITY.md claim about limits applying *before* parsing is backed by a number.
 *
 * The value matches the library default, deliberately: it is set explicitly rather than
 * inherited so RTWiki's ceiling does not move silently when the dependency's does. 512 MB of
 * uncompressed content is far above any real note, and the ceiling is reached by the same
 * ratio no legitimate document approaches.
 */
export const DOCUMENT_MAX_UNCOMPRESSED_BYTES = 512 * 1024 * 1024

/**
 * Ceiling on the number of entries in a document's ZIP container.
 *
 * The second half of the same guard, and the one that catches an archive built from many
 * small files rather than one large one — a shape the byte ceiling above never sees, because
 * thousands of empty or tiny entries compress to almost nothing.
 *
 * Also stated rather than inherited; the library default is the same figure.
 */
export const DOCUMENT_MAX_ZIP_ENTRIES = 10_000

/**
 * Ceiling on table cells materialised from a single document.
 *
 * Distinct from the ZIP limits above, and they cannot catch it: ODF encodes runs of identical
 * cells as `table:number-columns-repeated` rather than repeating the markup, so a few hundred
 * bytes of XML can request an arbitrary number of nodes — and because rows and columns
 * multiply, a row repeat times a column repeat compounds it. The archive is tiny *before*
 * decompression, so this expansion happens while the AST is built, long after the byte and
 * entry ceilings have both been satisfied.
 *
 * On reaching it the parser warns and returns what it has rather than refusing the document,
 * so a genuinely enormous sheet still yields usable output.
 */
export const DOCUMENT_MAX_TABLE_CELLS = 1_000_000

/**
 * Wall-clock ceiling, in milliseconds, for a single document parse.
 *
 * The decompression ceilings above bound what a container may *expand* into, but a
 * PDF read by pdf.js in the host process (`pdfParserConfig.separateProcess: false`)
 * has no CPU-time limit of its own. This is a backstop: an `AbortController` timer ends
 * a parse that runs past it when the work yields to the event loop. It is deliberately
 * generous — far above any real note — and overridable in tests through
 * `DocumentResourceLimits.parseTimeoutMs`. It is not a hard execution-time limit: a
 * CPU-bound synchronous parse cannot be interrupted by a timer (see document-detect.test.ts).
 */
export const DOCUMENT_PARSE_TIMEOUT_MS = 30_000
// Ceiling on total pixels (width x height) of an uploaded image, enforced at
// ingest from the file's own header. This bounds what the browser must decode
// when the note is opened: 50 MP is about 8000x6000, which comfortably admits a
// modern phone photo while refusing the deliberately-constructed images that
// exist to exhaust a decoder. It is a limit on rendering cost, not on bytes -
// the byte ceiling above is that. Provisional, like the limits around it.
export const PROVISIONAL_MAX_IMAGE_PIXELS = 50_000_000
export const SHUTDOWN_TOKEN_HEADER = 'x-rtwiki-shutdown-token' as const

// Bounded log rotation: current file plus at most LOG_MAX_ROTATED_FILES rotated
// files (rtwiki.1.log .. rtwiki.3.log). Provisional centralized defaults.
export const LOG_MAX_BYTES = 1_000_000 as const
export const LOG_MAX_ROTATED_FILES = 3 as const

// Sanitized frontend-error reporting endpoint and its provisional limits.
export const CLIENT_ERRORS_PATH = '/api/client-errors' as const
export const MAX_CLIENT_ERROR_BODY_BYTES = 8 * 1024
export const CLIENT_ERROR_RATE_LIMIT_MAX = 20 as const
export const CLIENT_ERROR_RATE_LIMIT_WINDOW_MS = 60_000 as const

// Opt-in structured client debug logging (Debug Mode). Events are batched by
// the client and appended as JSONL to logs/rtwiki-debug.jsonl. All values are
// provisional centralized defaults and are defined exactly once here.
export const DEBUG_LOG_FILENAME = 'rtwiki-debug.jsonl' as const
export const DEBUG_LOG_MAX_BYTES = 1_000_000 as const
export const DEBUG_LOG_MAX_ROTATED_FILES = 3 as const
export const CLIENT_DEBUG_EVENTS_PATH = '/api/client-debug-events' as const
export const MAX_CLIENT_DEBUG_BODY_BYTES = 32 * 1024
export const CLIENT_DEBUG_RATE_LIMIT_MAX = 120 as const
export const CLIENT_DEBUG_RATE_LIMIT_WINDOW_MS = 60_000 as const
export const CLIENT_DEBUG_MAX_EVENTS_PER_BATCH = 100 as const
// Client-side batching: flush cadence and queue bound (oldest events dropped).
export const DEBUG_LOG_FLUSH_INTERVAL_MS = 2_000 as const
export const DEBUG_LOG_MAX_QUEUE = 500 as const
// After this many consecutive failed ingests the session stops sending until
// it is re-enabled, so a broken endpoint can never degrade editing.
export const DEBUG_LOG_MAX_CONSECUTIVE_FAILURES = 5 as const

// Marker stored as the plain-text content of a `codeBlock` when an unknown
// rich block is preserved during import/normalization. Single source of truth
// shared by the web document layer and the server search extractor so the
// preservation payload is never indexed or surfaced as readable text.
export const UNSUPPORTED_BLOCK_MARKER = '[unsupported block preserved below]' as const

// Starter Mermaid source shared by the rich-editor insertion entries and the
// dedicated Diagram page starter. Defined exactly once.
//
// A mind map needs no starter of its own: Mermaid's `mindmap` is one of the
// templates in the shared template list, so it is inserted by choosing it rather
// than by a second hard-coded string.
export const DIAGRAM_STARTER_SOURCE = 'graph TD\n    A[Start] --> B[End]' as const

// Study timetable / calendar (Slice 1). Single source of truth for the allowed
// event colors and default notification preferences. Colors are Mantine theme
// color keys so they map directly onto `ScheduleEventData.color`.
export const SCHEDULE_COLORS = [
  'blue',
  'grape',
  'violet',
  'indigo',
  'cyan',
  'teal',
  'green',
  'lime',
  'yellow',
  'orange',
  'red',
  'pink'
] as const

export const DEFAULT_PERIOD_NOTIFICATIONS = {
  enabled: true,
  start: true,
  fiveMinBefore: true,
  customOffsets: [] as number[]
} as const

export const DEFAULT_REMINDER_NOTIFICATIONS = {
  enabled: true,
  customOffsets: [] as number[]
} as const

// Default visible time range for the week/day study views (HH:mm:ss).
export const SCHEDULE_DAY_START = '06:00:00' as const
export const SCHEDULE_DAY_END = '22:00:00' as const
// 1 = Monday, matching the school-week default.
export const SCHEDULE_FIRST_DAY_OF_WEEK = 1 as const
// Color used for one-off reminders in the calendar grid (distinct from periods).
export const SCHEDULE_REMINDER_COLOR = 'orange' as const

// Basenames that identify a compiled portable executable (browser-first
// artifact and desktop sidecar). Single source of truth for compiled-mode
// detection in server config (ADR-005, ADR-011); never repeat these literals.
export const COMPILED_EXE_BASENAMES = [
  'RTWiki.exe',
  'RTWiki',
  'RTWikiServer.exe',
  'RTWikiServer'
] as const

// Marker file created once bootstrap (startup sequence) checks pass and removed
// on a clean exit. Its presence on the next start means the previous run did not
// close cleanly. Checked only AFTER the running-copy check, so a second copy
// never mistakes the first copy's marker for a crash.
export const CLEAN_EXIT_MARKER_FILENAME = 'clean-exit' as const

// Bounded time, in milliseconds, the graceful shutdown waits for in-flight work
// after it stops accepting new work. Never hangs forever.
export const SHUTDOWN_DRAIN_TIMEOUT_MS = 2_000 as const
// Bounded time, in milliseconds, allowed for the full save of pending database
// changes into the main file at shutdown. On failure the error is logged and the
// database is still closed: the folder is normally safe to copy after a clean close.
export const SHUTDOWN_FULL_SAVE_TIMEOUT_MS = 3_000 as const

// Window close behaviors for the desktop shell (ADR-011). Single source of
// truth shared by the server validator, the Settings UI, and documentation.
export const CLOSE_BEHAVIORS = ['ask', 'minimize', 'quit'] as const

export type CloseBehavior = (typeof CLOSE_BEHAVIORS)[number]

/// Event emitted by the desktop shell when a window close needs confirmation.
/// The in-app close dialog listens for it; mirrored in src-tauri/src/main.rs.
export const CLOSE_REQUEST_EVENT = 'rtwiki:close-request' as const

// Settings keys in the SQLite `settings` table (single source of truth).
// Shared by the server settings service and the desktop shell (mirrored in Rust).
export const SETTINGS_KEY_SERVER_PORT = 'server.port' as const
export const SETTINGS_KEY_CLOSE_BEHAVIOR = 'desktop.closeBehavior' as const
export const SETTINGS_KEY_REMEMBER_CLOSE_CHOICE = 'desktop.rememberCloseChoice' as const
export const SETTINGS_KEY_BACKUP_SLOTS = 'backup.slots' as const
export const SETTINGS_KEY_THEME_ID = 'appearance.themeId' as const
export const SETTINGS_KEY_COLOR_SCHEME = 'appearance.colorScheme' as const
export const SETTINGS_KEY_AI_TOOLS = 'ai.tools' as const

/**
 * The one theme-id pattern (ADR-054). Single definition shared by the server
 * settings/bootstrap/migrate paths and the web theme schema — no verbatim
 * duplicates. No length cap.
 */
export const THEME_ID_PATTERN = /^[a-z0-9][a-z0-9-]*$/

/** Groups that can be exposed through the derived AI tool manifest. */
export const AI_TOOL_GROUPS = ['pages', 'attachments', 'schedule', 'settings', 'import'] as const

export type AiToolGroup = (typeof AI_TOOL_GROUPS)[number]

/** Valid color-scheme choices. `auto` follows the operating system. */
export const COLOR_SCHEMES = ['auto', 'light', 'dark'] as const
export type ColorScheme = (typeof COLOR_SCHEMES)[number]

// ---------------------------------------------------------------------------
// Backup and restore (docs/BACKUP_PLAN.md)
// ---------------------------------------------------------------------------

/**
 * The three fixed backup slots. Each owns exactly one file and overwrites only
 * itself, so storage is bounded at three files with no retention setting to get
 * wrong. The period name is the filename, not a timestamp, which is what makes
 * the bound hold.
 */
export const BACKUP_SLOTS = ['daily', 'weekly', 'monthly'] as const

export type BackupSlot = (typeof BACKUP_SLOTS)[number]

/**
 * Default age at which each slot becomes due, in hours.
 *
 * These are defaults, not policy: the intervals are user-configurable and stored
 * per slot. They exist so a fresh install has a sane schedule before anyone
 * opens Settings.
 */
export const BACKUP_DEFAULT_INTERVAL_HOURS: Readonly<Record<BackupSlot, number>> = {
  daily: 24,
  weekly: 24 * 7,
  monthly: 24 * 30
}

/** Ceiling and floor on a configured interval, in hours. */
export const MIN_BACKUP_INTERVAL_HOURS = 1
export const MAX_BACKUP_INTERVAL_HOURS = 24 * 365

/**
 * Suffix on an in-progress backup. `VACUUM INTO` requires the target not to
 * exist, so a backup is always written under this name and moved onto the slot
 * only once it has completed. Swept at startup, because "delete on failure"
 * does not run when the process is killed.
 */
export const BACKUP_PARTIAL_SUFFIX = '.partial' as const

/** `rtwiki-backup-daily` — the period name, per BACKUP_SLOTS. */
export const BACKUP_FILENAME_PREFIX = 'rtwiki-backup-' as const

/**
 * The live database, moved aside before a restore so a bad restore is
 * recoverable by hand. Lives in `data/`, not in the backup directory, so it is
 * never itself a backup candidate.
 */
export const PRE_RESTORE_FILENAME_PREFIX = 'rtwiki.pre-restore-' as const

// Schedule cadence. A short periodic check plus a kickoff shortly after
// startup: a fixed slot means catching up overwrites rather than accumulates,
// so a long startup delay costs nothing and a missed run is picked up by the
// first check after it.
export const BACKUP_CHECK_INTERVAL_MS = 4 * 60 * 60 * 1000
export const BACKUP_STARTUP_KICKOFF_MS = 5 * 60 * 1000

/**
 * Classified reasons a backup file is refused.
 *
 * Codes, not prose: the server returns one of these and the UI resolves it
 * through `UI_TEXT`, so a rejected restore always says which of the seven
 * validation steps failed rather than "invalid file".
 */
export const BACKUP_VALIDATION_REASONS = [
  'not-a-file',
  'not-a-database',
  'corrupt',
  'foreign-key-violation',
  'schema-too-new',
  'schema-missing-migration',
  'mid-migration-attachments'
] as const

export type BackupValidationReason = (typeof BACKUP_VALIDATION_REASONS)[number]

// ---------------------------------------------------------------------------
// Recovery (docs/PLAN_EXTERNAL_AI_INTEGRATION.md §6)
// ---------------------------------------------------------------------------

/**
 * How long a soft-deleted attachment is kept before the startup purge may
 * reclaim it, in days. The purge also requires that no living or trashed page
 * and no retained revision snapshot still references the attachment's URL.
 * Distinct from the living-orphan sweep's `DEFAULT_UNREFERENCED_MIN_AGE_MS`,
 * which governs a different set of rows.
 */
export const TRASHED_ATTACHMENT_RETENTION_DAYS = 30 as const

/**
 * Upper bound on retained revisions per page. The newest revision is never
 * pruned, so "undo last change" always has a target.
 */
export const MAX_PAGE_REVISIONS_PER_PAGE = 10 as const

/** Age in days past which operation-log rows and eligible revisions are pruned. */
export const RECOVERY_RETENTION_DAYS = 30 as const
