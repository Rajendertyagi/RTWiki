# Acceptance Criteria

This document defines measurable, observable pass/fail criteria for the MVP. Each criterion is written so that a non-technical reviewer can verify it by interaction alone — no code inspection is required. Criteria are grouped by capability.

## 1. Offline Operation

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-001 | The application starts and functions with the network cable disconnected (or Wi-Fi turned off). | All pages load, editing works, search returns results, and no error about missing network is shown. |
| AC-002 | No network request is made to any external domain during normal operation. | A packet capture tool (e.g., Wireshark) shows zero outbound connections while the application is running. |
| AC-003 | All UI assets (JavaScript, CSS, icons, fonts) are bundled locally. | Inspecting the page source in a browser shows no `<link>` or `<script>` tags pointing to `https://` or `http://` external URLs. |

## 2. Page Management

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-004 | A user can create a new page by clicking a "New Page" button and entering a title. | A new page appears in the page list within 2 seconds of clicking Save. |
| AC-005 | A user can rename a page by editing its title. | The new title appears in the sidebar and the page URL (if visible) reflects the change after saving. |
| AC-006 | A user can delete a page. | The page disappears from the main view and appears in a "Recycle Bin" section. The data is not permanently erased. |
| AC-007 | A user can restore a deleted page from the recycle bin. | The page reappears in the main view with all its content intact. |
| AC-008 | A user can permanently delete a page from the recycle bin after explicit confirmation. | A confirmation dialog asks "Are you sure?" and the page is gone afterward. |
| AC-009 | A user can duplicate an existing page. | A copy with a distinct title (original title + "Copy") appears in the list with identical content. |

## 3. Block Editor

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-010 | A user can type text and see it appear as a paragraph block. | Text is visible in the editor immediately as it is typed. |
| AC-011 | A user can change a block to a heading (H1, H2, or H3). | The block text renders larger/bolder and the slash menu or toolbar shows the heading option selected. |
| AC-012 | A user can create a bulleted list, a numbered list, and a checklist. | Each list type renders with the correct marker (bullet, number, checkbox). Checklist items show an interactive checkbox. |
| AC-013 | A user can insert a blockquote. | The block renders with a left border or indentation indicating quote style. |
| AC-014 | A user can insert a table with at least 2 columns and 2 rows. | The table is visible in the editor and editable. |
| AC-015 | A user can insert a code block and see syntax highlighting. | The code block has a distinct background colour and monospace font. |
| AC-016 | A user can drag and drop a block to a new position. | The block moves to the target position on drop and stays there after release. |
| AC-017 | A user can open the slash menu by typing `/`. | A menu appears listing available block types. Selecting one inserts that block type. |
| AC-018 | A user can apply bold and italic formatting to selected text. | The selected text appears bold or italic respectively. |

## 4. Import and Export

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-019 | A user can paste HTML content from a browser or AI response. | The pasted content appears as editable blocks in the editor, not as raw HTML source. |
| AC-020 | A user can paste Markdown text. | The Markdown is converted into formatted blocks (headings become headings, lists become lists, etc.). |
| AC-021 | A user can switch to source input mode and type raw HTML. | The HTML is rendered as formatted content when the user exits source mode. |
| AC-022 | A user can switch to source input mode and type raw Markdown. | The Markdown is rendered as formatted content when the user exits source mode. |
| AC-023 | Pasted HTML containing `<script>` tags does not execute JavaScript. | After pasting, no alert box or side effect occurs. The script tag is stripped from the content. |

## 5. Advanced Blocks

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-024 | A user can insert a Card block and add blocks inside it. | The card renders as a visually grouped container with a border or background. |
| AC-025 | A user can insert a Tabs block with at least two tabs. | Clicking each tab shows the content of the corresponding tab and hides the others. |
| AC-026 | A user can insert an inline mathematical formula. | The formula renders as properly formatted math notation next to surrounding text. |
| AC-027 | A user can insert a block mathematical formula. | The formula renders centered on its own line as properly formatted math notation. |
| AC-028 | A user can insert a Mermaid diagram (including a mind map). | The diagram renders as a visual graphic within the page. |

## 6. Attachments

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-029 | A user can upload an image file (PNG, JPG, GIF). | The image appears in the page and can be viewed by clicking it. |
| AC-029a | A user can upload a WebP, AVIF or BMP image. | The image appears in the page and is served at the type its bytes actually are. |
| AC-029b | An uploaded image is identified from its own structure, not from the request's declared type or its name. | A file that merely begins with a valid image signature is rejected; a real image sent under a false name and a false `Content-Type` is stored and served at its true type. |
| AC-029c | An image declaring more than 50 megapixels in its header is rejected. | The application shows a message naming the pixel limit and the file is not stored. |
| AC-029d | A rejected SVG upload is reported as an SVG. | The message names SVG as the reason, so the user is not told only that "something" is unsupported. |
| AC-030 | A user can upload a PDF file. | The PDF is stored, its text is searchable, and it downloads rather than opening in the app. |
| AC-030a | A user can upload a document file (DOCX, XLSX, PPTX, ODT, ODS, ODP, RTF, EPUB). | The document is stored and its text is searchable. Legacy DOC/XLS/PPT are the exception: stored and previewed view-only in a File Note, with no extracted text and therefore not searchable (ADR-044). |
| AC-030b | A user can upload a plain text, Markdown or HTML file. | The text is extracted, stored, and searchable, and the file is not offered for download, because its type can never be established from its bytes. The text becomes part of the *attached document's* searchable text and is reachable through "View text"; it is **not** merged into the note's own rich content, which is a different feature (Markdown page import). |
| AC-030c | A document is never rendered in the application's origin **without an explicit click**. | `GET /api/attachments/:id` sets `Content-Disposition: attachment`, a `default-src 'none'; sandbox` content security policy, and `X-Content-Type-Options: nosniff`. Inline serving exists only on the separate `/view` route, reached by choosing View, and the editor card embeds nothing — no `iframe`, `embed` or `object`. |
| AC-030d | A document's identity comes from its bytes, not from its name or declared type. | A PDF renamed `.txt` is stored and served as a PDF, and its contents are not read as note text. |
| AC-030e | A download filename cannot alter the response headers. | A filename containing CR, LF, a quote or a path separator produces a well-formed header with none of those characters able to terminate it. |
| AC-031 | A user can upload a document file (DOCX, ODT, TXT, MD) **from the Rich Note toolbar**. | The Document control opens a file picker; the chosen file appears in the note as a card carrying its own name, and is still there after a reload. Reachable by control, not by position on the bar. |
| AC-031a | A document is refused with a message that names a document. | An oversized or unsupported document is reported in document words. It is never described as an image, and never answered with an image-only reason such as a pixel count. |
| AC-031b | A dropped or pasted document is explained on the document path, not the image path. | Dropping a PDF attaches it; dropping a PNG still attaches an image. Neither is reported as the other. |
| AC-031c | An attached document offers three ways to open it, each a real keyboard-reachable control with a visible name. | **View text**, **View** and **Download** are all present, focusable, and labelled with those words rather than an icon alone. View and Download point at genuinely different routes. View opens in a new tab with `rel="noopener noreferrer"`. |
| AC-031d | View text renders the text RTWiki already extracted, and says so when there is none. | The extracted text appears in the app. A document with no readable text — a scanned PDF — states that, and points at View or Download, rather than showing an empty box. |
| AC-031e | View opens the document in a new tab and the browser draws it. | A real browser loads the view route, attaches its PDF viewer, and shows the document at `127.0.0.1`. A download produces no page; the response carries `inline` and the recorded byte-detected type. |
| AC-031f | The view route does not weaken the download route or the application policy. | The download route still sends `attachment` with `sandbox`. The view route's policy is per-response and never inherits the application-wide `script-src 'self'`. |
| AC-032 | An upload of a file with a disallowed extension is rejected. | The application shows an error message and the file is not stored. |
| AC-033 | An upload of a file exceeding the size limit is rejected. | The application shows an error message and the file is not stored. |

## 7. Page Organization

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-034 | A user can add one or more tags to a page. | The tags appear on the page and in the tag list. |
| AC-035 | A user can filter pages by tag. | Only pages with the selected tag are shown in the filtered view. |
| AC-036 | A user can insert a link to another page. | The linked page name appears as a clickable link. Clicking it navigates to that page. |
| AC-037 | Backlinks are visible on a page. | When Page A links to Page B, Page B shows a "Backlinks" section listing Page A. |

## 8. Search

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-038 | A user can type a search query and see matching pages. | Results appear within 1 second for a workspace of up to 500 pages. |
| AC-039 | Search results include a content snippet showing the matched text. | The snippet highlights the search term and is taken from the page content. |
| AC-040 | Search is case-insensitive. | Searching for "hello" finds pages containing "Hello" or "HELLO". |
| AC-041 | Searching for a term that does not exist shows an empty results state. | A clear message such as "No pages found" is displayed. |

## 9. Autosave, Undo, and Redo

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-042 | Changes are autosaved after a short delay following the last keystroke. | A "Saving…" indicator appears during write, then changes to "Saved" within 3 seconds. |
| AC-043 | A user can undo the last action with Ctrl+Z. | The last change is reversed visually in the editor. |
| AC-044 | A user can redo a previously undone action with Ctrl+Y. | The undone change is restored visually in the editor. |
| AC-045 | If the application crashes, the most recent autosaved content is recoverable on restart. | On restart, the page shows the content that was saved before the crash, not an empty page. |

## 10. Backup and Restore

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-046 | A user can create a backup archive. | A `.zip` file is produced and saved to a user-selected location. |
| AC-047 | The backup archive contains the database, attachments, and metadata. | Extracting the archive shows the expected files. |
| AC-048 | A user can restore from a valid backup archive. | After restore, all pages, tags, attachments, and search index are present and correct. |
| AC-049 | A restore from a corrupted or invalid archive is rejected. | The application shows a clear error message and makes no changes to the live data. |
| AC-050 | Backup metadata (timestamp, size, version) is displayed to the user. | The backup screen shows when the backup was created, its file size, and the RTWiki version. |

## 11. Themes

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-051 | A user can switch between light and dark themes. | The UI colours change immediately after toggling the theme switch. |
| AC-052 | The chosen theme persists across application restarts. | After restarting, the same theme is active without requiring a manual switch. |

## 12. User Interface

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-053 | The layout is responsive and usable on a window resized to tablet width (768 px). | All navigation elements remain accessible and content is readable without horizontal scrolling. |
| AC-054 | All primary workflows are operable using only the keyboard. | A user can create, edit, save, search, and navigate pages using Tab, Enter, Escape, and arrow keys. |
| AC-055 | Error messages are understandable by a non-technical user. | Error messages use plain language (e.g., "Could not save the page. Please try again.") instead of technical codes. |

## 13. Windows Portable Artifact

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-056 | The downloadable artifact is a `.zip` file containing an `.exe` and all runtime assets. | Extracting the zip shows a single executable. The `data/` and `logs/` directories are absent from the fresh ZIP; they are created automatically on first launch. |
| AC-057 | Running the `.exe` starts the application without requiring any installed runtime. | The application launches and opens in the default browser. No error about missing Bun, Node, or .NET is shown. |
| AC-058 | The application stores all mutable data beside the executable. | After first run, a `data/` directory and a `logs/` directory exist beside the `.exe`, containing `rtwiki.sqlite`, `backups/`, and `rtwiki.log` respectively. Image bytes live inside the database ([ADR-014](adr/ADR-014-blob-stored-image-bytes.md)); an `attachments/` directory may exist on a workspace created before that change and is not written to. No data is written to `%LOCALAPPDATA%` or any other system directory. |

## 14. Non-Functional Targets

| ID | Criterion | Target |
|----|----------|--------|
| AC-059 | Time to first paint after launching the executable | ≤ 3 seconds on a typical home PC (4 cores, 8 GB RAM) |
| AC-060 | Time to save a page after the last keystroke (debounce) | ≤ 2 seconds |
| AC-061 | Time to perform a search across 500 pages | ≤ 1 second |
| AC-062 | Size of the portable Windows artifact | ≤ 150 MB |

## 15. Rich-Content Import, Packages, and Sandboxed Custom Content

These criteria validate the rich-content model (native blocks, `rt-*` HTML, and sandboxed custom HTML/CSS/JS), the note-package import contract, and the localhost import API. They correspond to requirements R-040–R-063. See [AI Content Import](AI_CONTENT_IMPORT.md), [ADR-006](adr/ADR-006-rich-content-and-import-contract.md), and [ADR-007](adr/ADR-007-sandboxed-custom-content.md).

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-063 | All four content entry paths (paste, file drop, file import, localhost API) share one import pipeline. | Importing the same source through any of the four paths produces the same canonical result. |
| AC-064 | A Card block (L1) is a first-class nested container. | The card renders as a grouped container with a border or background and can hold other blocks. |
| AC-065 | A Tabs block (L1) is a first-class container with switchable panels. | Clicking a tab shows that tab's content and hides the others. |
| AC-066 | A Callout block (L1) is a first-class block with a type/severity. | The callout renders with a distinct style (colour/icon) indicating its type. |
| AC-067 | A Grid block (L1) is a first-class multi-column responsive layout. | The grid renders two or more columns that reflow on narrow widths. |
| AC-068 | Mathematical formulas render inline and as block. | Both inline and block formulas render as properly formatted math notation. |
| AC-069 | Mermaid diagrams, including mind maps, render. | The diagram renders as a visual graphic within the page. |
| AC-070 | Imported images are localized to application storage. | Images referenced by imported content are stored locally and their references are rewritten; they display offline. |
| AC-071 | A note-package with an invalid or missing manifest is rejected. | The application shows a clear error and writes no partial data. |
| AC-072 | A failed import rolls back completely. | After a failed import, all previously existing pages remain unchanged and intact. |
| AC-073 | Unknown block types are preserved, not deleted. | An unrecognized block is stored, rendered with a safe fallback, and flagged for review. |
| AC-074 | Non-lossless conversions store the original rich HTML as a `richHtml` block inside `pages.content`. | The original HTML is stored as a `richHtml` block inside `pages.content` and is available for review; no content is silently dropped. |
| AC-075 | Per-page custom CSS is isolated. | Custom CSS on one page does not change the appearance of the rest of the application. |
| AC-076 | Per-page custom JavaScript runs only in a sandbox. | Custom JS executes only inside an iframe and cannot reach the parent application's same-origin context, database, or filesystem. |
| AC-077 | The sandbox makes no network connections. | A packet capture shows zero outbound connections from sandboxed custom content. |
| AC-078 | The sandbox cannot access the parent DOM. | Custom JS cannot read or modify application DOM outside its own sandbox. |
| AC-079 | Active content is off by default and toggleable. | Scripts do not run unless the user enables them in settings; an indicator shows when active content is present. |
| AC-080 | The import API validates request schema. | A malformed request returns a 4xx error and writes no data. |
| AC-081 | The import API is idempotent. | Repeating the same import request (same client id) does not create duplicate pages. |
| AC-082 | Imported content shows a preview with warnings. | Before saving, the user sees a sanitized preview and any warnings (unknown blocks, stripped scripts). |
| AC-083 | All imported content renders fully offline. | With the network disabled, native blocks, `rt-*` HTML, and sandboxed content all render correctly. |
| AC-084 | Blocks are added via registry, not a central switch. | A new block type can be added by registering a module without editing a central switch statement. |
| AC-085 | Schema migrations run on startup without data loss. | Pages authored under an older `content_schema_version` migrate automatically and render correctly. |
| AC-086 | The RTWiki core app has no AI or network dependency at runtime. | All core features work with no external AI service or network; AI-generated content arrives only via local files or the localhost API. A future optional AI chat may add a provider adapter (local model or explicitly-selected cloud provider, opt-in); the core app still works without it. |

## 16. Desktop Shell (Tauri)

These criteria validate the desktop distribution: a Tauri shell hosting the web
UI in WebView2 with the Bun server as a sidecar, while browser mode remains
available. See [ADR-011](adr/ADR-011-tauri-desktop-wrapper.md).

| ID | Criterion | Pass Condition |
|----|----------|---------------|
| AC-087 | The desktop app opens a native window showing the workspace. | Launching `RTWiki.exe` opens a native window that loads the loopback server and displays the Home state; no browser is required. |
| AC-088 | The tray icon hosts Open, Open in Browser, Start with Windows, and Quit. | Right-clicking the tray icon shows all four actions; Open focuses the window and Quit terminates both shell and server. |
| AC-089 | Closing the window minimizes to the tray instead of quitting. | Clicking the window close button hides the window; the tray icon remains and the server keeps running. |
| AC-090 | A second launch focuses the existing window. | Starting `RTWiki.exe` while an instance runs brings the existing window forward; no second server starts. |
| AC-091 | Autostart is opt-in and effective after login. | Enabling Start with Windows (Settings or tray) registers launch-at-login; after reboot and login the app is running without manual start. |
| AC-092 | Window geometry persists across restarts in the portable folder. | Resizing/moving the window, quitting, and relaunching restores the geometry from the `window.geometry` row in the SQLite `settings` table; no state is written outside the application folder. |
| AC-093 | Scheduler notifications surface as OS toasts from the desktop app. | A due study reminder shows a native OS notification while the window is minimized to the tray. |
| AC-094 | Browser mode still works from the desktop package. | Tray "Open in Browser" and `RTWiki.exe --browser` open the default browser at the running server with full functionality. |
| AC-095 | A saved port applies after relaunch. | Saving a valid port persists the `server.port` row in the SQLite `settings` table; after relaunch the server listens on the new port. Invalid ports are rejected with a clear error. |
| AC-096 | The desktop Restart button respawns the server on the new port. | After saving a port, Restart now shuts the server down, the shell respawns the sidecar, and the window reloads on the new URL. |
| AC-097 | Window close follows the configured behavior. | `ask` shows a dialog, `minimize` hides to the tray, `quit` exits; a Settings change applies to the next close without restart. |

## Cross-References

- [MVP_SCOPE.md](MVP_SCOPE.md) — what features these criteria cover
- [PRODUCT_REQUIREMENTS.md](PRODUCT_REQUIREMENTS.md) — the requirements each criterion validates
- [ROADMAP.md](ROADMAP.md) — features beyond the MVP that will have their own criteria later
- [AI_CONTENT_IMPORT.md](AI_CONTENT_IMPORT.md) — note-package contract and import pipeline
- [ADR-006](adr/ADR-006-rich-content-and-import-contract.md) — rich-content model and import contract
- [ADR-007](adr/ADR-007-sandboxed-custom-content.md) — sandboxed custom content

## Working Prototype acceptance criteria (interim, owner-manual)

The following manual checklist gates the Working Prototype on the Windows
artifact. It supplements, and does not replace, the MVP criteria above.

1. Launch with empty `data/` shows a self-explanatory Home state.
2. "New page" creates a Rich Note; it appears in tree and tab immediately.
3. The editor opens with the caret in the first line and a visible prompt.
4. Typing works without clicking; Enter reliably starts a new paragraph.
5. A formatting toolbar is persistently visible and applies bold/headings.
6. Autosave reaches Saved; content survives process restart.
7. Dashboard cards and sidebar rows both open pages into tabs.
8. Cards show readable previews; raw serialized JSON is never displayed.
9. Search filters pages by title.
10. No obsolete placeholder copy remains in the UI.

## Bootstrap (startup sequence) and graceful shutdown acceptance criteria

- AC-BOOT-1: A second copy is detected before any data folder or database is
  created; the only earlier access is a read-only port probe.
- AC-BOOT-2: An unwritable data folder produces a friendly, actionable message
  and no database is created.
- AC-BOOT-3: A damaged database stops startup with a message pointing at
  `data/backups/`.
- AC-BOOT-4: Each invalid setting resets only itself, in memory.
- AC-BOOT-5: A busy port produces a clear message naming the port and the
  `--port` override; no different port is auto-picked.
- AC-BOOT-6: The server reports healthy before the window opens, and every step
  emits a named log event so a failed start shows where it stopped.
- AC-SHUT-1: Graceful shutdown runs on window close, quit menu, restart and
  system shutdown, and is idempotent.
- AC-SHUT-2: Window position is saved best effort; stopping work is bounded and
  never hangs.
- AC-SHUT-3: Pending database changes are fully saved into the main file with a
  short limit; a failure is logged and the database still closes. The folder is
  **normally safe to copy after a clean close** (asserted by a test).
- AC-SHUT-4: The clean-exit marker is removed on a clean exit and its absence on
  the next start reports an unclean previous run. No restart/shutdown flag files
  exist.
- AC-SHUT-5: The server is stopped only when this shell owns it (it spawned it).
  Ownership is a Windows Job Object with `KILL_ON_JOB_CLOSE`: killing the shell
  kills the server, so no orphan remains. A borrowed server is never stopped.
- AC-CRASH-1: After a crash the next start recovers with no data loss and the
  first log line says the previous run did not close cleanly; a second copy does
  not mistake the first copy's marker for a crash.
- AC-A1: The compiled server is PE subsystem 2 (GUI) and opens no console window.
- AC-A2: Clicking X with `closeBehavior = "ask"` shows the close dialog.
- AC-A3: No `RTWikiServer.exe` remains after quitting by any route.
