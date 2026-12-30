export const LOGS_DIR = 'logs' as const
export const LOG_FILENAME = 'rtwiki.log' as const

// User-configurable ports must stay in the unprivileged range. Port 0 is
// reserved for test auto-assignment and is never accepted from settings.
export const MIN_USER_PORT = 1024 as const
export const MAX_USER_PORT = 65535 as const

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

export const SHUTDOWN_TOKEN_HEADER = 'x-rtwiki-shutdown-token' as const

// Sanitized frontend-error reporting endpoint and its provisional limits.
export const CLIENT_ERRORS_PATH = '/api/client-errors' as const

// Opt-in structured client debug logging (Debug Mode). Events are batched by
// the client and appended as JSONL to logs/rtwiki-debug.jsonl. All values are
// provisional centralized defaults and are defined exactly once here.

export const CLIENT_DEBUG_EVENTS_PATH = '/api/client-debug-events' as const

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

// Window close behaviors for the desktop shell (ADR-011). Single source of
// truth shared by the server validator, the Settings UI, and documentation.
export const CLOSE_BEHAVIORS = ['ask', 'minimize', 'quit'] as const

export type CloseBehavior = (typeof CLOSE_BEHAVIORS)[number]

/// Event emitted by the desktop shell when a window close needs confirmation.
/// The in-app close dialog listens for it; mirrored in src-tauri/src/main.rs.
export const CLOSE_REQUEST_EVENT = 'rtwiki:close-request' as const

/**
 * The one theme-id pattern (ADR-054). Single definition shared by the server
 * settings/bootstrap/migrate paths and the web theme schema — no verbatim
 * duplicates. No length cap.
 */
export const THEME_ID_PATTERN = /^[a-z0-9][a-z0-9-]*$/

/** Groups that can be exposed through the derived AI tool manifest. */
export const AI_TOOL_GROUPS = ['pages', 'attachments', 'schedule', 'settings', 'import'] as const

export type AiToolGroup = (typeof AI_TOOL_GROUPS)[number]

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
 * Classified reasons a backup file is refused.
 *
 * Codes, not prose: the server returns one of these and the UI resolves it
 * through `UI_TEXT`, so a rejected restore always says which of the seven
 * validation steps failed rather than "invalid file".
 */
const BACKUP_VALIDATION_REASONS = [
  'not-a-file',
  'not-a-database',
  'corrupt',
  'foreign-key-violation',
  'schema-too-new',
  'schema-missing-migration',
  'mid-migration-attachments'
] as const

export type BackupValidationReason = (typeof BACKUP_VALIDATION_REASONS)[number]
