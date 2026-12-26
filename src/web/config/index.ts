import {
  DEFAULT_IMPORTED_PAGE_TITLE,
  LOG_FILENAME,
  LOGS_DIR,
  PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES
} from '@rtwiki/shared/constants'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'

/**
 * Shell layout dimensions. Single source of truth so the AppShell navbar
 * width, the rail column and the collapse toggle all agree.
 *
 * Slice 2 extends this with pane geometry: defaults, minimums, maximums and
 * the divider hit-area. Every resizable boundary reads these values — no
 * scattered widths in CSS or TSX. Minimums also derive the temporary
 * narrow-window collapse threshold (no fixed breakpoint).
 */
// Base primitives for derived composite heights.
// The band and the tab row deliberately share one value: they are the same row.
// A taller band leaves the 40px tab row top-aligned in dead space (measured 9px
// at 50px) while the 46x49 caption buttons fill the full band height, so the
// tabs and the window controls stop lining up.
const TAB_STRIP_HEIGHT = 40

/**
 * Height of the Diagram page's per-block action row: the label, the drag grip and the
 * four icon buttons, plus the card's own top and bottom border. 27px of row plus 1px of
 * border on each side, measured in the running application at every viewport tested.
 *
 * It is named here because it is the only reason a Diagram page block cannot be as
 * short as a Rich Note block, and that difference has to exist in exactly one place.
 * Two rules need it: `.blockCard`'s `min-height` in the stylesheet, and
 * `LAYOUT.visualPageBlockMinHeight`, which clamps the drag, the keyboard and the size
 * presets. Both read this one number through `--rtwiki-visual-page-block-min-height`.
 */
const VISUAL_PAGE_BLOCK_CHROME_HEIGHT = 29

/**
 * Page-tree row heights (plan Phase 14): the single source for every tree
 * row measurement. Relaxed is the default density; dense is the compact
 * alternative selected by the `treeDensity` layout preference. The inner
 * height is always the row height minus 2px (the offset Wunderbaum's
 * constructor applies to `--wb-row-inner-height`), and subfile rows step
 * down a further 2px from the inner height (row height minus 4px), so
 * deriving them here keeps the three tokens from drifting apart when a
 * row height changes. Published to stylesheets as `--rtwiki-tree-row-*`
 * by the theme resolver (`theme/css-variables.ts`); the tree host reads
 * the same numbers for Wunderbaum's `rowHeightPx` layout math.
 */
const TREE_ROW_HEIGHT = 32
const TREE_ROW_HEIGHT_DENSE = 26
const TREE_ICON_OUTER_HEIGHT = 22

export const LAYOUT = {
  /** Height of the tab strip row, which is also the desktop chrome band. */
  tabStripHeight: TAB_STRIP_HEIGHT,
  /**
   * Height of the desktop chrome band: a single row holding the tab strip and
   * the window controls. The launcher rail and page tree run the full window
   * height beside it, so the band never sits above them.
   */
  chromeBandHeight: TAB_STRIP_HEIGHT,
  /** Narrow launcher/action rail (outermost full-height column). Ultra-compact 40px. */
  railWidth: 48,
  /** Mobile drawer width (base breakpoint); decoupled from the desktop tree pane. */
  mobileDrawerWidth: 280,
  /** Page-tree pane width when expanded (user default; persisted). */
  treePaneWidth: 336,
  /** Page-tree pane drag/resize bounds. */
  treePaneMinWidth: 220,
  treePaneMaxWidth: 520,
  /** Page-tree row height, relaxed density (plan Phase 14). */
  treeRowHeight: TREE_ROW_HEIGHT,
  /** Page-tree row height, dense density (plan Phase 14). */
  treeRowHeightDense: TREE_ROW_HEIGHT_DENSE,
  /** Row inner height (row height minus 2px), relaxed density. */
  treeRowInnerHeight: TREE_ROW_HEIGHT - 2,
  /** Row inner height (row height minus 2px), dense density. */
  treeRowInnerHeightDense: TREE_ROW_HEIGHT_DENSE - 2,
  /** Virtual subfile row height (row height minus 4px), relaxed density. */
  treeSubfileRowHeight: TREE_ROW_HEIGHT - 4,
  /** Virtual subfile row height (row height minus 4px), dense density. */
  treeSubfileRowHeightDense: TREE_ROW_HEIGHT_DENSE - 4,
  /** Tree icon outer height; the icon glyph size does not change with density. */
  treeIconOuterHeight: TREE_ICON_OUTER_HEIGHT,
  /** Central workspace minimum the narrow-window rule preserves first. */
  workspaceMinWidth: 480,
  /** Settings section-list width; also derives the settings stacking breakpoint. */
  settingsNavWidth: 200,
  /** Rich Note right-sidebar width (user default; persisted). */
  rightSidebarWidth: 260,
  /** Right-sidebar drag/resize bounds. */
  rightSidebarMinWidth: 220,
  rightSidebarMaxWidth: 420,
  /** Pointer hit-area width of pane dividers (visible line is 1px). */
  dividerHitWidth: 6,
  /** Divider keyboard-resize step. */
  dividerStepWidth: 20,
  /** Focus ring geometry shared by shell chrome controls. */
  focusRingWidth: 2,
  focusRingOffset: -2,
  /** Utility rail horizontal padding: (railWidth - iconSize) / 2. */
  railPaddingInline: 7,
  /** Debug-active status dot diameter. */
  statusDotSize: 8,
  /**
   * Shared overlay z-index. Every floating layer (menus, popovers, portals,
   * full-screen workspaces) must sit above the AppShell navbar so a
   * collision-shifted dropdown near the left edge can never paint behind
   * the sidebar. Single source of truth; referenced through the
   * --rtwiki-overlay-z-index CSS variable for stylesheet consumers.
   */
  overlayZIndex: 1000,
  /**
   * Update-available banner. Above ordinary page content but below
   * `overlayZIndex`, so menus, popovers and dialogs still win.
   */
  updateBannerZIndex: 200,
  /**
   * Delete confirmation. It must sit above every surface that can open it,
   * including a fullscreen editor overlay (`overlayZIndex`), because it is a
   * question about what is underneath and must never be intercepted by it.
   * Mantine's own modal default is 200 (same for every modal, so stacking
   * otherwise depends on portal mount order), which is why this is explicit.
   */
  confirmZIndex: 1100,
  /**
   * Quick Edit popup width on desktop (Trilium parity: its popup dialog is
   * capped at 75vw). Mantine's modal `size` accepts any CSS length; below the
   * mobile breakpoint the popup is full-screen instead.
   */
  quickEditWidth: '75vw',
  /** Global application status-bar height (footer). Matches Trilium StatusBar 28px. */
  statusBarHeight: 28,
  /** Tab strip geometry. */
  tabGap: 2,
  tabDragSpacerWidth: 40,
  tabMaxWidth: 220,
  tabMinWidth: 120,
  tabActiveInset: 4,
  tabPadInlineStart: 12,
  tabPadInlineEnd: 4,
  tabSeparatorInset: 8,
  tabCloseSize: 24,
  /** Status bar compact geometry. */
  statusBarPadInline: '0.25em',
  statusBarFontSize: '0.85em',
  statusBarActionsPad: '0.1em',
  statusBarActionsGap: '0.1em',
  statusBarBreadcrumbGap: 2,
  statusBarCrumbPadBlock: 1,
  statusBarCrumbPadInline: 4,
  statusBarActionGap: 3,
  statusBarActionHeight: 22,
  statusBarActionPadInline: '0.4em',
  statusBarActionTextFontSize: '0.95em',
  statusBarBacklinksMinWidth: 240,
  statusBarBacklinksMaxWidth: 360,
  statusBarDropdownHeaderMarginBottom: 4,
  statusBarBacklinkItemPadBlock: 4,
  statusBarBacklinkItemPadInline: 6,
  statusBarInfoMinWidth: 260,
  /**
   * Scrollbar geometry, as the single source for both scrollbar mechanisms.
   *
   * RTWiki has two of them by design, and they read the same numbers so a
   * scrollbar cannot look different depending on which surface it is on:
   *
   * - Mantine `ScrollArea` for containers RTWiki owns. Its `scrollbarSize` prop
   *   sets the overlay's track and thumb together.
   * - Native scrollbars, restyled, for containers a library owns (the
   *   Wunderbaum tree, the BlockNote editor) or that scroll horizontally inside
   *   a text flow. Those are driven by the `--rtwiki-scrollbar-*` custom
   *   properties published from this object in `theme/index.ts`.
   *
   * `size` is the track *and* thumb thickness. The thumb radius is not declared
   * here because it is derived as half of it in the stylesheet, which is what
   * makes the thumb a capsule that cannot drift out of proportion with its track.
   */
  scrollbar: {
    /** Track and thumb thickness (px). */
    size: 6
  },
  /**
   * The tallest a scrolling dropdown may grow before it scrolls instead.
   *
   * A floating list must never run off the bottom of the window. This was a
   * `max-height: 320px` literal repeated in four stylesheets, which needed a
   * fifth copy in `diagram-template-menu.module.css` when that panel was rebuilt
   * — four chances to disagree, and no way for a `ScrollArea` call site to read a
   * value that only existed as CSS. One number, published to both:
   * `--rtwiki-panel-max-height` for stylesheets and `mah` for the components.
   */
  panelMaxHeight: 320,
  /**
   * The widest a wrapping floating panel may grow before it wraps its controls
   * onto another row. The toolbar overflow used to have no bound, so twenty-odd
   * icon buttons painted as one wide strip over the page header and the right
   * sidebar (F13). Published as `--rtwiki-panel-max-width` for stylesheets.
   */
  panelMaxWidth: 360,
  /** Visual-block container size clamps (px). */
  blockMinWidth: 240,
  blockMaxWidth: 1600,
  blockMinHeight: 120,
  blockMaxHeight: 2000,
  /**
   * The shortest a visual block may be, in practice, whatever the user asks for.
   *
   * A block carries its own controls: the eight view buttons in the bottom-right
   * corner and the size presets. Both are anchored inside the block, and the block
   * clips anything that hangs past its edge, so a block shorter than its controls
   * **loses** them. Measured on a note block at the Auto height preset: a 78px box
   * left the 90x90 control pad entirely outside the block and therefore invisible —
   * no pan, no zoom, no full screen, and no way to undo the zoom that had caused it.
   * The same 78px box on the Diagram page left the size-preset row sitting on top of
   * the card's own action bar.
   *
   * The figure covers the control pad only: 3 rows of 26px plus gaps, raised 22px to
   * clear the corner grip. Every size preset is taller than this already (the smallest
   * is 240), so the only case it changes is Auto height on a short diagram — which is
   * precisely the case that was broken.
   *
   * It is the floor for a **Rich Note** block, which is what this number is named for.
   * The Diagram page needs more, because its card puts an action row *above* the
   * canvas inside the same box: see `visualPageBlockMinHeight`. An earlier version of
   * this comment claimed the figure already covered that row. It did not, and the
   * consequence was measured — see `visualPageBlockMinHeight`.
   */
  blockControlsMinHeight: 140,
  /**
   * Chrome the Diagram page's card puts above the controls: its action row and its own
   * top and bottom border.
   */
  visualPageBlockChromeHeight: VISUAL_PAGE_BLOCK_CHROME_HEIGHT,
  /**
   * The shortest a **Diagram page** block may be: its controls floor plus that chrome.
   *
   * `LAYOUT.blockControlsMinHeight` alone was wrong on this surface, and measurably so.
   * `.host`, which carries the control pad, has `min-height: blockControlsMinHeight`,
   * and it is the *second* row of the card's flex column — the first is the action row.
   * A 140px container therefore left the host needing 140px inside a 140 − 27 − 2 = 111px
   * space, so the host overflowed the card and the card's `overflow: hidden` clipped it.
   * Measured at a stored height of 140: the card's bottom edge at y=298, the control
   * pad's bottom at y=304 (6px outside), the pan-down and full-screen buttons partly
   * outside the card, and the stage running to y=326 so 28px of canvas was clipped too.
   * A Rich Note block at the same 140 is fine, because its padding gives the pad room.
   *
   * So the floor is per-surface, from one number each, and the two are published to the
   * stylesheets as `--rtwiki-block-controls-min-height` and
   * `--rtwiki-visual-page-block-min-height`.
   */
  visualPageBlockMinHeight: 140 + VISUAL_PAGE_BLOCK_CHROME_HEIGHT
} as const

/**
 * Motion durations (ms). Authoritative home for shared application motion.
 * Published as `--rtwiki-motion-*` by the theme resolver.
 *
 * Each entry is a distinct interaction decision with its own easing and feel.
 * Values are deliberately kept separate even where durations coincide: do not
 * collapse two entries just because their numbers match (tab uses `ease`,
 * tree hover uses `ease-out`, card hover uses `ease`).
 */
export const MOTION = {
  /** Fast feedback: hover, focus, small state changes. */
  fast: 120,
  /** Tab state transitions (`ease`). */
  tab: 150,
  /** Tree row hover feedback (`ease-out`) — a different surface and feel from tabs. */
  treeHover: 150,
  /** Dashboard page-card hover feedback (`ease`) — its own surface, not the tab token. */
  cardHover: 150
} as const

/**
 * Local z-index scale for the tab strip and the sidebar selection bar.
 * Published as `--rtwiki-z-tab-*` and `--rtwiki-z-selection-bar`.
 * Values preserve the existing stacking order exactly.
 */
export const Z_INDEX = {
  tabHandle: 1,
  tabClose: 2,
  tabActive: 3,
  tabDrag: 100,
  selectionBar: 2
} as const

/** Visual-block container size presets (width px, height px; 0 = auto). */
export const BLOCK_SIZE_PRESETS = {
  small: { label: 'Small', width: 360, height: 240 },
  medium: { label: 'Medium', width: 640, height: 400 },
  large: { label: 'Large', width: 960, height: 560 },
  full: { label: 'Full width', width: 0, height: 400 },
  fit: { label: 'Auto height', width: 0, height: 0 }
} as const

export type BlockSizePresetKey = keyof typeof BLOCK_SIZE_PRESETS

export const UI_TEXT = {
  appName: 'RTWiki',
  description: 'A personal knowledge workspace for your family. Offline, private, and portable.',
  ready: 'RTWiki is ready',
  readyHint: 'The application is connected to the backend. Content editing will be available soon.',
  connectionFailed: 'The backend server is not responding. Make sure the application is running.',
  retry: 'Retry',
  dashboardTitle: 'Pages',
  rootEntryLabel: 'Root',
  emptyTitle: 'No pages yet',
  emptyDescription: 'Create your first page to get started.',
  createRichNote: 'Create Rich Note',
  createHtmlPage: 'Create HTML Page',
  richNote: 'Rich Note',
  markdownNote: 'Markdown Note',
  markdownPage: 'Markdown Page',
  htmlPage: 'HTML Page',
  codeNote: 'Code Note',
  // Code Note editor. All user-facing strings live here, never in the feature.
  codeEditorLabel: 'Code source',
  codeLanguageLabel: 'Language',
  codePlainTextOption: 'Plain text',
  codeGrammarFallbackHint:
    'No editing grammar for this language — editing as plain text. The preview may still highlight it.',
  codeEditLabel: 'Edit',
  codePreviewLabel: 'Preview',
  codeIndentLabel: 'Indent',
  codeIndentTwoSpaces: '2 spaces',
  codeIndentFourSpaces: '4 spaces',
  codeIndentTab: 'Tab',
  codePreviewReadOnly: 'Read-only highlighted preview',
  codePreviewPlainHint: 'No highlighting is available for this language.',
  codeParseError:
    'This Code Note could not be read. The original text is shown below and has not been changed.',
  fileNote: 'Document',
  // File Note workspace. All user-facing strings live here, never in the feature.
  fileNoteNoAttachment: 'This Document has no file yet. Upload one to preview it here.',
  fileNoteUpload: 'Upload file',
  // Track F rename: an attached File Note's ••• action replaces its file; only
  // an empty File Note offers "Upload file".
  fileNoteReplace: 'Replace file',
  fileNoteDownload: 'Download',
  fileNoteOpenExternally: 'Open externally',
  fileNoteUnsupported:
    'This file type cannot be previewed here. Download it to open it in another application.',
  fileNoteNoSearchableText:
    'This old-format file is shown read-only. Its text could not be extracted, so it is not searchable — download it to read it in another application.',
  fileNoteParseError:
    'This Document could not be read. The original content is shown below and has not been changed.',
  fileNoteLoading: 'Loading preview…',
  fileNotePreviewError: 'The preview could not be displayed. You can still download the file.',
  fileNoteMediaUnsupported:
    'This browser cannot play this media. Download it or open it externally.',
  fileNoteRevisionFailed:
    'The new file was stored, but the note could not be updated. Reload and try again.',
  fileNoteRevisionConflict:
    'This Document changed elsewhere, so the new file was not saved. Reload and try again.',
  fileNoteUploadFailed: 'The file could not be uploaded.',
  fileNoteReadOnly: 'Read-only file preview',
  fileNoteSaveChanges: 'Save changes',
  fileNoteDiscardChanges: 'Discard changes',
  fileNoteConvertAfterSave: 'Changes saved. Click "Convert to HTML page" again to convert.',
  fileNoteUnsavedTitle: 'Unsaved changes',
  fileNoteUnsavedPrompt: 'You have unsaved edits in this file. Save them before leaving?',
  fileNoteEditing: 'Editing file',
  fileNoteMoreActions: 'More actions',
  fileNoteNewDocument: 'New Document',
  fileNoteNewSpreadsheet: 'New Spreadsheet',
  fileNoteNewPresentation: 'New Presentation',
  fileNoteUploadFile: 'Upload file…',
  // Curated one-line hint for the New Page dialog upload picker (Track F). The
  // format registry (AcceptedDocumentFormat) carries only mime/ext — no family
  // label — so this is hand-written to name the families
  // FILE_NOTE_UPLOAD_ACCEPT_ATTRIBUTE offers. Update it when that union changes;
  // it is not generated and must not be described as drift-proof.
  fileNoteUploadHint: 'Documents, images, audio and video — stored as-is in a new Document.',
  renderNote: 'Render Note',
  // JSX Note (Render Note) workspace. All user-facing strings live here, never in the feature.
  renderNoteSourceLabel: 'JSX source',
  // Ghost hint in the empty editor (F17). It is a CodeMirror placeholder, not
  // seeded source: nothing is stored and nothing runs until rendering is enabled.
  renderNoteSourcePlaceholder: 'Write JSX here, e.g. export default () => <h1>Hello</h1>',
  renderNoteEnableRendering: 'Enable rendering',
  renderNoteEmptyPreview: 'Nothing to render yet. Click Edit to write some JSX.',
  renderNoteCompileErrorTitle: 'The JSX/TSX could not be compiled',
  renderNoteLanguageLabel: 'Render language',
  renderNoteParseError:
    'This Render Note could not be read. The original content is shown below and has not been changed.',
  renderNoteActiveOn: 'Rendering on',
  renderNoteActiveOff: 'Rendering off',
  renderNoteCreateConfirm:
    'A Render Note has asked to create a new page. Allow this? The new page will be created in your notebook.',
  renderFrameDisabled: 'Rendering is off. Turn on “Enable rendering” to run this JSX in RTWiki.',
  renderFrameErrorTitle: 'The Render Note reported a problem',
  renderFrameRuntimeError: 'Code in this Render Note stopped unexpectedly.',
  pageTypeEditorPending:
    'This page type is not editable yet. Its editor will be available in a future update.',
  searchPlaceholder: 'Search pages...',
  searchLabel: 'Search pages',
  newPageTitle: 'New page',
  titleLabel: 'Title',
  titlePlaceholder: 'Enter page title',
  titleRequired: 'Title is required',
  richTemplateLabel: 'Template',
  markAsTemplate: 'Mark as template',
  markAsSnippet: 'Mark as snippet',
  yourTemplates: 'Your templates',
  templateBadge: 'Template',
  snippetBadge: 'Snippet',
  templateBlank: 'Blank Note',
  templateSubject: 'Subject',
  templateChapter: 'Chapter / Topic',
  templateRevision: 'Revision Sheet',
  linkedPageLabel: 'Linked Page',
  linkedPagePickLabel: 'Choose a page to link',
  linkedPageMissingLabel: 'Linked page not found',
  linkedPageRemoveLabel: 'Remove card',
  linkedPageChangeLabel: 'Change linked page',
  includeNoteLabel: 'Include Note',
  includePickLabel: 'Choose a page to include',
  includeReadOnlyBadge: 'Read-only',
  includeMissingLabel: 'Included page not found',
  includeCycleLabel: 'Circular include — not shown',
  includeTooDeepLabel: 'Include nesting is too deep — not shown',
  includeExcludedLabel: 'Render Notes cannot be included',
  // Markdown `:::include` placeholders (M7b). Distinct keys from the Rich
  // Include labels above because these render inside Markdown preview HTML,
  // where the placeholder also carries the target id or title as text.
  includeMissing: 'Included page not found',
  includeCycle: 'Circular include — not shown',
  includeTooDeep: 'Include nesting is too deep — not shown',
  includeUnsupported: 'Included page is not a Markdown page',
  includeSectionMissing: 'Included section not found',
  convertToHtmlLabel: 'Convert to HTML page',
  convertFailedLabel: 'The page could not be converted.',
  openLabel: 'Open',
  titleTooLong: 'Title must be 200 characters or fewer',
  typeLabel: 'Page type',
  createButton: 'Create',
  cancelButton: 'Cancel',
  closeLabel: 'Close',
  errorTitle: 'Error',
  capabilityNothingToOutdent: 'nothing to outdent here',
  capabilityNothingToIndent: 'nothing to indent here',
  capabilityNoOtherPageToLink: 'no other page to link to',
  saveStatusSaving: 'Saving...',
  saveStatusPending: 'Unsaved changes',
  saveStatusSaved: 'Saved',
  saveStatusError: 'Save failed',
  saveStatusRetry: 'Retry',
  pageLocationLabel: 'Page location',
  untitledPage: DEFAULT_IMPORTED_PAGE_TITLE,
  renameAction: 'Rename',
  duplicateAction: 'Duplicate',
  deleteAction: 'Delete',
  /** Counted context-menu Delete label for a multi-selection (`{count}` replaced at the call site). */
  deleteActionMany: 'Delete {count} pages',
  deleteTitle: 'Delete page',
  deleteConfirmation:
    'Are you sure you want to delete this page? It will be moved to Trash where you can restore it later.',
  deleteButton: 'Delete',
  // Bulk Trash (sidebar multi-select). `{count}` templates, replaced at the
  // call site: UI_TEXT values stay plain strings (house rule, asserted by
  // tests/rich-editor-reset-confirmation.test.ts). The confirmation states
  // the real server behaviour: selected subpages are trashed too
  // (deepest-first); unselected subpages are reparented to the trashed
  // page's parent by softDeletePage.
  bulkDeleteTitle: 'Move {count} pages to Trash?',
  bulkDeleteConfirmation:
    'Are you sure you want to move {count} pages to Trash? You can restore them later. Selected subpages are moved to Trash too; unselected subpages move up to the parent level.',
  bulkDeleteButton: 'Move {count} to Trash',
  selectionCount: '{count} selected',
  selectionTrashAction: 'Trash',
  selectionClearAction: 'Clear',
  // Collapsed-parent tree badges (plan Phase 6): `{count}` templates for the
  // pill tooltip and the row aria-label. Selection wins over filter matches
  // when both apply to the same collapsed parent.
  selectionBadgeLabel: '{count} selected inside',
  filterMatchBadgeLabel: '{count} matching descendants',
  // Tree header utility controls (plan Phase 10): locate/follow/collapse-all
  // toolbar buttons, the settings popover trigger, and the context-menu
  // subtree expand/collapse actions.
  treeLocateActive: 'Locate active page',
  treeFollowActive: 'Follow active page',
  treeCollapseAll: 'Collapse all',
  treeSettings: 'Tree settings',
  treeExpandSubtree: 'Expand subtree',
  treeCollapseSubtree: 'Collapse subtree',
  // Tree display sorting (plan Phase 12): the global switcher in the header
  // settings popover plus the per-branch "Sort children by" context submenu.
  // Display-only — the server `position` order is never rewritten, and
  // positional reorder (drag, Move up/down) is disabled while a branch is
  // sorted by anything other than Manual.
  treeSortLabel: 'Sort tree by',
  treeSortManual: 'Manual order',
  treeSortTitleAsc: 'Title (A to Z)',
  treeSortTitleDesc: 'Title (Z to A)',
  treeSortUpdated: 'Recently updated',
  treeSortCreated: 'Recently created',
  treeSortChildrenBy: 'Sort children by',
  treeSortManualHint: 'Switch to Manual order to reorder pages',
  // Tree display density (plan Phase 14): the Relaxed/Dense switcher in the
  // header settings popover. Relaxed rows are LAYOUT.treeRowHeight tall,
  // Dense rows are LAYOUT.treeRowHeightDense tall.
  treeDensityLabel: 'Tree density',
  treeDensityRelaxed: 'Relaxed',
  treeDensityDense: 'Dense',
  // Backlink / reference counts (plan Phase 15): the settings-popover switch
  // and the `{count}` template for the row pill's aria-label. Off by default
  // (Q16); counts come from the page list's `backlinkCount` field.
  treeShowBacklinkCounts: 'Show reference counts',
  backlinkCountLabel: '{count} references',
  // Internal tree clipboard (plan Phase 13): Cut marks rows dimmed and
  // Paste moves them through the existing move API. Never the OS
  // clipboard, so note titles never leave the app.
  cutAction: 'Cut',
  pasteAction: 'Paste',
  // Row hover quick-create `+` (plan Phase 11): `{title}` template replaced
  // at the call site with the parent page's title.
  createChildAction: 'Create child under {title}',
  errorLoadingPages: 'Failed to load pages.',
  errorCreatingPage: 'Failed to create page.',
  errorDeletingPage: 'Failed to delete page.',
  errorDuplicatingPage: 'Failed to duplicate page.',
  errorRenamingPage: 'Failed to rename page.',
  errorMovingPage: 'Failed to move page',
  errorMovingPages: 'Failed to move pages',
  themeToggleLabel: 'Toggle color scheme',
  sidebarNewPage: 'New page',
  noResults: 'No pages match your search.',
  loadingPages: 'Loading pages...',
  editorPlaceholderTitle: 'Page title',
  // Shown only when a page has no extractable content. It is a neutral empty
  // state, never a stand-in for the real preview (F5).
  emptyPagePreview: 'No content yet',
  renameHint: 'Double-click to rename',
  // Per-page identity picker (icon + colour) in the editor header. The picker
  // is controlled by the server page, so these are the only strings it owns.
  pageIdentityPickerLabel: 'Change page icon and colour',
  pageIdentityIconSection: 'Icon',
  pageIdentityColorSection: 'Colour',
  pageIdentityClear: 'Clear icon and colour',
  backToDashboard: 'Back to pages',
  stopRtwiki: 'Stop RTWiki',
  stopConfirmTitle: 'Stop RTWiki',
  stopConfirmMessage: 'This will shut down the RTWiki server. Any unsaved changes may be lost.',
  stopButton: 'Stop',
  stopSuccessMessage: 'RTWiki has stopped. You may close this browser tab.',
  stopError: 'Failed to stop RTWiki.',
  stoppingTitle: 'Stopping',
  utilityRailHome: 'Home',
  utilityRailSearch: 'Search',
  utilityRailNewPage: 'New page',
  utilityRailTrash: 'Trash',
  utilityRailShortcuts: 'Keyboard shortcuts',
  utilityRailTheme: 'Theme',
  utilityRailStop: 'Stop RTWiki',
  trashTitle: 'Trash',
  trashEmpty: 'Trash is empty',
  trashEmptySubtitle:
    'Soft-deleted pages will appear here. You can restore or permanently delete them.',
  restoreAction: 'Restore',
  permanentDeleteAction: 'Delete permanently',
  permanentDeleteConfirmation:
    'Are you sure you want to permanently delete this page? This action cannot be undone.',
  shortcutsTitle: 'Keyboard Shortcuts',
  // Page-tree shortcut rows (shortcut-help.tsx, Page Tree section). Each
  // description names the selection-or-active-page target the tree keyboard
  // handlers act on.
  shortcutTreeIndent: 'Indent the selection or active page',
  shortcutTreeOutdent: 'Outdent the selection or active page',
  shortcutTreeCut: 'Cut the selection or active page',
  shortcutTreePaste: 'Paste cut pages',
  shortcutTreeSelectAllVisible: 'Select all visible pages',
  shortcutTreeToggleSelection: 'Toggle selection of the focused page',
  shortcutTreeClearSelectionOrCancelCut: 'Clear the selection or cancel a cut',
  shortcutTreeDelete: 'Move the selection, or the active page if nothing is selected, to Trash',
  activePageTabLabel: 'Active page',
  closeTabLabel: 'Close and return to dashboard',
  htmlPlaceholderTitle: 'HTML / CSS / JavaScript editor',
  htmlPlaceholderMessage:
    'The HTML/CSS/JS editor is coming in the next phase. Your HTML pages are safely stored and will be editable soon.',
  htmlPlaceholderHint: 'HTML pages remain viewable as stored content.',
  htmlPreviewIframeTitle: 'HTML page preview',
  htmlPreviewErrorTitle: 'Preview unavailable',
  htmlPreviewNonceMissing:
    'The preview could not start because this document was served without a security nonce. Reload the application and try again.',
  htmlPreviewBuildFailed: 'The preview could not be built from the stored content.',
  htmlPreviewPreservedNotice:
    'Your stored page content is untouched. Nothing was modified or deleted.',
  htmlPreviewRuntimeTitle: 'The preview reported a problem',
  htmlPreviewRuntimeMessage:
    'Code inside the sandboxed preview stopped unexpectedly. The rest of RTWiki is unaffected.',
  editorPaneLabelHtml: 'HTML source editor',
  editLabel: 'Edit',
  previewLabel: 'Preview',
  /**
   * Why an editor control is greyed on the rendered preview.
   *
   * One sentence, used by all sixteen of them, because they are all unavailable
   * for the same single reason: there is no code editor open on this view. It
   * names the way out rather than only reporting the fact.
   */
  jsEnabledToggleLabel: 'Enable JavaScript in preview',
  htmlEditorLoadError:
    'This HTML page could not be loaded. The stored content appears to be corrupted.',
  htmlEditorCrashMessage: 'The HTML editor stopped unexpectedly.',
  htmlEditorLoadingLabel: 'Loading the HTML editor…',
  richEditorLoadingLabel: 'Loading the editor…',
  workspaceLoadingLabel: 'Loading the workspace…',
  richEditorLoadError:
    'This Rich Note could not be loaded. The stored content appears to be corrupted.',
  richEditorCrashTitle: 'The editor encountered a problem',
  richEditorCrashMessage: 'The rich text editor stopped unexpectedly.',
  /*
   * Both Rich Note recovery screens sit directly above a control that replaces
   * the page's stored content with an empty document, and RTWiki keeps no backup
   * copy of page content (ADR-018), so a reset is unrecoverable. These two
   * notices therefore state what has actually happened and what the control will
   * do. They must never claim the content is "safe" or "preserved": a crash
   * screen saying that, directly above the control that deletes it, is a false
   * assurance. Distinct plain strings rather than one templated string, because
   * the two screens offer different alternatives.
   */
  richEditorParseRecoveryNotice:
    'Nothing has been changed or deleted. "Reset document" replaces the stored content of this page with an empty document, and RTWiki keeps no backup copy, so the original content cannot be recovered.',
  richEditorCrashRecoveryNotice:
    'Nothing has been changed or deleted. "Reset document" replaces the stored content of this page with an empty document, and RTWiki keeps no backup copy, so the original content cannot be recovered. Use Retry first if you only want to try opening the page again.',
  richEditorResetButton: 'Reset document',
  /** Spoken by the confirmation that guards the reset on both recovery screens. */
  richEditorResetConfirmWarning:
    'This replaces the stored content of this page with an empty document. The original content cannot be recovered: RTWiki keeps no backup copy of it.',
  richEditorResetConfirmButton: 'Confirm reset',
  richEditorLogLocation: `Technical details are written to ${LOGS_DIR}\\${LOG_FILENAME}`,
  richEditorReferenceLabel: 'Diagnostic reference',
  appCrashTitle: 'Something went wrong',
  appCrashMessage: 'The application hit an unexpected problem. Reload to continue.',
  appCrashReload: 'Reload RTWiki',
  newChildRichPage: 'New child Rich Note',
  newChildHtmlPage: 'New child HTML Page',
  newChildMarkdownPage: 'New child Markdown Page',
  newChildCodePage: 'New child Code Note',
  newChildFilePage: 'New child Document',
  newChildRenderPage: 'New child Render Note',
  newAfterRichPage: 'New Rich Note after',
  newAfterHtmlPage: 'New HTML Page after',
  newAfterMarkdownPage: 'New Markdown Page after',
  newAfterDiagramPage: 'New Diagram Page after',
  newAfterCodePage: 'New Code Note after',
  newAfterFilePage: 'New Document after',
  newAfterRenderPage: 'New Render Note after',
  newAfterMindMapPage: 'New Mind Map Page after',
  newRichPage: 'New Rich Note',
  newMarkdownPage: 'New Markdown Page',
  newHtmlRootPage: 'New HTML Page',
  newPageSubmenu: 'New page',
  newChildSubmenu: 'Insert child note',
  newAfterSubmenu: 'Insert note after',
  exportSubmenu: 'Export',
  importSubmenu: 'Import',
  importFileLabel: 'File…',
  importErrorTitle: 'Import failed',
  // Derived from the same constant the server's bodyLimit uses, so the number
  // shown to the user can never drift from the limit actually enforced.
  importErrorTooLarge: `That file is too large. The limit is ${PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES / (1024 * 1024)} MB.`,
  importErrorCreateFailed:
    'That file could not be imported. Nothing was created — try again, or import it as a file attachment instead.',
  // Phase 3 preview-before-confirm workflow. Every user-facing string lives in
  // this one dictionary (DEVELOPMENT_STANDARDS §5.2), never in the component.
  importPreviewTitle: 'Review import',
  importPreviewDescription:
    'Review the pages that will be created. Nothing is saved until you confirm.',
  importPreviewProposedLabel: 'Proposed pages',
  importPreviewConfirm: 'Confirm import',
  importPreviewConfirming: 'Importing…',
  importPreviewConfirmFailed: 'The import could not be completed. Nothing was created.',
  importPreviewErrorRecovery: 'You can fix the selection and try again, or cancel the import.',
  // Phase 2 import: per-item rename, routing decision and warning labels.
  importPreviewRenameLabel: 'Page title',
  importPreviewRenamePlaceholder: 'Keep the file name',
  importPreviewRenameInvalid: 'A page title must be between 1 and 200 characters.',
  importPreviewIntentConvert: 'Convert to note',
  importPreviewIntentAttach: 'Attachment only',
  importPreviewIntentFileNote: 'Document',
  importPreviewIntentLabel: 'Import as',
  importPreviewTargetLabel: 'Target type',
  importPreviewRepreviewing: 'Updating preview…',
  importPreviewAttachHint: 'Stored as an attachment. No page is created.',
  importPreviewFileNoteHint: 'A page that links to the stored original file.',
  exportUnavailable: 'No export available for this page type.',
  backLabel: '‹ Back',
  buildUpdateMessage: 'RTWiki was updated in the background.',
  buildUpdateReload: 'Reload',
  openAction: 'Open',
  quickEditLabel: 'Quick edit',
  quickEditOpenInTabLabel: 'Open in tab',
  quickEditAlreadyOpenMessage: 'This page is already open in the main tab.',
  moveToLabel: 'Move',
  moveUpLabel: 'Move up',
  moveDownLabel: 'Move down',
  moveToPickerLabel: 'Move to…',
  removeBlockLabel: 'Delete block',
  moveToParentLabel: 'Move to parent page',
  hierarchyFutureNote: 'Hierarchical page organization is planned for a future release.',
  saveFailedRetryHint: 'Save failed. You can retry or keep editing.',
  unsavedChangesWarning:
    'You have unsaved changes that failed to save. Please retry before leaving or your recent edits may be lost.',
  abruptExitNotice:
    'If the browser or app is closed abruptly, only the current unsaved debounce window may be lost.',
  // Workspace tabs
  tabStripLabel: 'Open pages',
  tabCloseLabel: 'Close tab',
  toolbarMoreLabel: 'More formatting options',
  tabsScrollBackLabel: 'Scroll tabs left',
  tabsScrollForwardLabel: 'Scroll tabs right',
  // Shell navigation
  toggleNavigation: 'Toggle navigation',
  collapseTreeLabel: 'Collapse page tree',
  expandTreeLabel: 'Expand page tree',
  // Sidebar peek strip (plan Phase 16): the thin left-edge affordance shown
  // while the tree is collapsed; activating it overlays the tree temporarily.
  peekTreeLabel: 'Peek page tree',
  // Resizable shell panes (Slice 2)
  resizeTreePaneLabel: 'Resize page tree pane',
  resizeSidebarLabel: 'Resize sidebar',
  restoreSidebarLabel: 'Restore sidebar',
  /**
   * A Markdown page's `:::columns` divider. The single-boundary case only: a row
   * of three or more panes names each boundary in its own generated label, since
   * "resize columns" alone does not say which boundary a screen reader is on.
   */
  columnsResizeLabel: 'Resize columns',
  // Rich Document toolbar
  richToolbarLabel: 'Formatting',
  undoLabel: 'Undo',
  redoLabel: 'Redo',
  paragraphLabel: 'Paragraph',
  headingLabel: 'Heading',
  boldLabel: 'Bold',
  italicLabel: 'Italic',
  underlineLabel: 'Underline',
  strikeLabel: 'Strikethrough',
  textColorLabel: 'Text colour',
  highlightLabel: 'Highlight',
  checklistLabel: 'Checklist',
  alignLeft: 'Align left',
  alignCenter: 'Align centre',
  alignRight: 'Align right',
  indentLabel: 'Indent',
  outdentLabel: 'Outdent',
  quoteLabel: 'Quote block',
  codeBlockLabel: 'Code block',
  tableLabel: 'Insert table',
  clearFormattingLabel: 'Clear formatting',
  bulletListLabel: 'Bulleted list',
  numberedListLabel: 'Numbered list',
  linkLabel: 'Link',
  linkApply: 'Apply link',
  richPlaceholder: 'Type here…',
  // Images
  imageLabel: 'Image',
  imageUploading: 'Uploading…',
  imageUploadFailedTitle: 'Image not added',
  imageUploadFailed: 'That image could not be added. Try a PNG, JPEG, GIF, WebP, AVIF or BMP file.',
  imageTooLarge: 'That image is larger than the 100 MB limit.',
  // Multi-block diagram pages
  diagramAddBlockLabel: 'Add diagram',
  diagramEditBlockLabel: 'Edit this diagram',
  diagramRemoveBlockLabel: 'Remove this diagram',
  diagramMoveBlockUpLabel: 'Move this diagram up',
  diagramMoveBlockDownLabel: 'Move this diagram down',
  /** Position of a diagram on its page, e.g. "Diagram 2 of 3". */
  diagramBlockLabel: 'Diagram {position} of {total}',
  /** The grip that reorders blocks on a Diagram page. */
  diagramDragBlockLabel: 'Drag to reorder',
  imageSvgNotSupported:
    'SVG images are not supported, because an SVG can carry scripts. Try a PNG, JPEG, GIF, WebP, AVIF or BMP file.',
  imageTooManyPixels:
    'That image has more pixels than the 50 megapixel limit. Try a smaller image.',
  attachmentUnsupportedType:
    'That file type is not supported. Try an image, a PDF, or a Word, PowerPoint, Excel, OpenDocument or RTF file.',
  // Documents
  documentLabel: 'Document',
  documentUploadFailedTitle: 'Document not added',
  documentUploadFailed: 'That document could not be added.',
  /** Old .doc/.xls/.ppt files: the user can fix this by saving in a modern format. */
  legacyOfficeFormat: 'Save as .docx, .xlsx or .pptx and try again.',
  /** Encrypted modern Office files: the user can fix this by removing the password. */
  passwordProtectedFormat: 'This file is password-protected. Remove the password and try again.',
  /** Title of the non-blocking notice for a large-but-accepted document. */
  documentSizeWarningTitle: 'Large document',
  documentTooLarge: 'That document is larger than the 100 MB limit.',
  /** The three ways to open an attached document. Visible text, not icon-only. */
  documentViewTextLabel: 'View text',
  documentViewLabel: 'View',
  documentDownloadLabel: 'Download',
  documentTextLoading: 'Reading the text…',
  /**
   * Said when a document yielded no text. A scanned PDF is the common case, and an
   * empty box would read as a defect rather than as an answer.
   */
  documentNoText:
    'No text could be read from this document. A scanned PDF has no text to read — use View or Download to see it.',
  documentTextUnavailable: 'The text of this document could not be read right now.',
  documentTextPanelLabel: 'Extracted document text',
  documentUnnamedLabel: 'Attached document',
  documentMissingLabel: 'This document attachment is no longer available.',
  // Right sidebar
  rightSidebarLabel: 'Page details',
  collapseSidebarLabel: 'Collapse sidebar',
  /** Brings a collapsed right sidebar back. */
  expandSidebarLabel: 'Expand sidebar',
  outlineTitle: 'Outline',
  outlineEmpty: 'No headings yet. Add a heading to build the outline.',
  pageInfoTitle: 'Page info',
  pageInfoType: 'Type',
  pageInfoCreated: 'Created',
  pageInfoUpdated: 'Modified',
  // Status bar (Trilium-like metadata row)
  statusWordChars: '{words} words · {chars} chars',
  statusWordsLabel: 'Words',
  statusCharsLabel: 'Characters',
  statusModifiedLabel: 'Modified',
  statusBacklinksLabel: 'Backlinks',
  statusLinksLabel: 'Links',
  statusNoteInfoLabel: 'Page info',
  statusPathLabel: 'Path',
  // Visual knowledge blocks
  insertMenuLabel: 'Insert',
  formulaLabel: 'Formula',
  diagramLabel: 'Diagram',
  diagramLanguageLabel: 'Diagram language',
  diagramLanguageMermaid: 'Mermaid',
  diagramLanguagePlantuml: 'PlantUML',
  diagramLanguageGraphviz: 'Graphviz',
  diagramInsertPlantuml: 'PlantUML diagram',
  diagramInsertGraphviz: 'Graphviz diagram',
  mindMapLabel: 'Mind map',
  calloutLabel: 'Callout',
  calloutInfoLabel: 'Info callout',
  calloutNoteLabel: 'Note callout',
  calloutTipLabel: 'Tip callout',
  calloutWarningLabel: 'Warning callout',
  calloutDangerLabel: 'Danger callout',
  diagramEditLabel: 'Edit source',
  diagramApplyLabel: 'Apply',
  diagramErrorTitle: 'Diagram error',
  diagramRetryLabel: 'Retry render',
  diagramRenderingLabel: 'Rendering diagram…',
  diagramFitLabel: 'Fit width',
  diagramActualSizeLabel: 'Actual size',
  /**
   * The diagram's own view controls. Distinct from the *block's* size controls,
   * which are the corner handle and the size presets: these move and scale the
   * picture, those change the box around it, and neither affects the other.
   */
  diagramPanUpLabel: 'Pan up',
  diagramPanDownLabel: 'Pan down',
  diagramPanLeftLabel: 'Pan left',
  diagramPanRightLabel: 'Pan right',
  diagramZoomInLabel: 'Zoom in',
  diagramZoomOutLabel: 'Zoom out',
  diagramResetViewLabel: 'Reset view',
  diagramFullScreenLabel: 'Full screen',
  diagramCloseFullScreenLabel: 'Close full screen',
  diagramCopySvgLabel: 'Copy SVG',
  diagramDownloadPngLabel: 'Download PNG',
  diagramCopySvgSuccess: 'SVG copied to clipboard',
  diagramCopySvgFailed: 'Could not copy SVG',
  diagramDownloadPngSuccess: 'PNG downloaded',
  diagramDownloadPngFailed: 'Could not download PNG',
  diagramTemplateLabel: 'Starter template',
  mindMapFitLabel: 'Fit width',
  mindMapActualSizeLabel: 'Actual size',
  calloutChangeTypeLabel: 'Change callout type',
  resizeHandleLabel: 'Resize block',
  sizePresetLabel: 'Size',
  diagramPage: 'Diagram',
  mindMapPage: 'Mind map',
  newDiagramPage: 'Diagram page',
  newMindMapPage: 'Mind map page',
  createDiagramPage: 'Create Diagram Page',
  createMarkdownPage: 'Create Markdown Page',
  createMindMapPage: 'Create Mind Map Page',
  diagramWorkspaceEditLabel: 'Edit diagram',
  mindMapWorkspaceEditLabel: 'Edit mind map',
  markdownWorkspaceEditLabel: 'Edit source',
  markdownWorkspacePreviewLabel: 'Preview',
  markdownEditorLabel: 'Markdown source editor',
  /** Heading of the read-only frontmatter properties panel (M7c1). */
  markdownPropertiesLabel: 'Properties',
  diagramWorkspacePreviewLabel: 'Diagram preview',
  mindMapWorkspacePreviewLabel: 'Mind map preview',
  workspaceFullscreenLabel: 'Full screen',
  workspaceExitFullscreenLabel: 'Exit full screen',
  workspaceSourceLabel: 'Source',
  workspaceRefreshLabel: 'Refresh',
  ideToolbarLabel: 'Source editor tools',
  ideFindLabel: 'Find',
  ideReplaceLabel: 'Replace',
  ideFormatLabel: 'Format document',
  ideWordWrapLabel: 'Word wrap',
  ideFoldAllLabel: 'Fold all',
  ideUnfoldAllLabel: 'Unfold all',
  ideFontSmallerLabel: 'Decrease font size',
  ideFontResetLabel: 'Reset font size',
  ideFontLargerLabel: 'Increase font size',
  ideSaveNowLabel: 'Save now',
  ideCommentLabel: 'Comment or uncomment lines',
  ideIndentLabel: 'Indent selection',
  ideOutdentLabel: 'Outdent selection',
  ideSelectAllLabel: 'Select all',
  ideFormatErrorLabel: 'Cannot format: the source has a syntax error.',
  /** Accessible name for the source editor's parent-chain breadcrumb. */
  ideBreadcrumbLabel: 'Page location',
  // Find / replace floating dialog
  findDialogFindTitle: 'Find',
  findDialogReplaceTitle: 'Find and replace',
  findDialogSearchPlaceholder: 'Find…',
  findDialogReplacePlaceholder: 'Replace with…',
  findDialogNextLabel: 'Next match',
  findDialogPreviousLabel: 'Previous match',
  findDialogReplaceLabel: 'Replace',
  findDialogReplaceAllLabel: 'Replace all',
  findDialogMatchCaseLabel: 'Match case',
  findDialogRegexLabel: 'Regex',
  findDialogWholeWordLabel: 'Whole word',
  findDialogNoMatchLabel: 'No matches',
  findDialogMatchesLabel: 'Matches found',
  wikiLinkLabel: 'Link to page',
  wikiLinkSearchPlaceholder: 'Find a page…',
  wikiLinkEmptyLabel: 'No pages match',
  brokenLinkNotice: 'The linked page was deleted.',
  backlinksHeading: 'Backlinks',
  backlinksEmptyLabel: 'No pages link here',
  quickFinderTitle: 'Find pages',
  quickFinderSearchPlaceholder: 'Search pages…',
  quickFinderRecentGroup: 'Recent',
  quickFinderTitleGroup: 'Title matches',
  quickFinderContentGroup: 'Content matches',
  quickFinderEmptyLabel: 'No pages found',
  // Settings / diagnostics
  settingsLabel: 'Settings',
  settingsSearchPlaceholder: 'Filter settings',
  settingsNoMatches: 'No matching settings',
  // A failed settings read used to be swallowed, so the panel rendered its
  // fallback values with nothing on screen and an empty port field read as a
  // real setting. Each read reports separately, because the two are independent
  // endpoints: one failing must not blank the other.
  settingsLoadFailedTitle: 'Some settings could not be loaded',
  settingsLoadFailedServer:
    'Server port settings could not be loaded. The port field is empty and does not show the real port — do not change it until this succeeds.',
  settingsLoadFailedDesktop:
    'Desktop settings could not be loaded. The window close options below are showing a default, not your saved choice.',
  markdownImportLabel: 'Import Markdown',
  markdownImportErrorType: 'Please choose a .md or .markdown file.',
  /**
   * Kept, and used, for a file too big to read into memory. Distinct from the
   * character limit below: one is a transport ceiling, one is a content policy, and
   * conflating them is what produced an import that always failed.
   */
  markdownImportErrorTooLarge: 'That file is too large to read. Try a smaller one.',
  /** Names the real limit, so a user who is over it can act on it. */
  markdownImportErrorTooLong:
    'That note is longer than the 100,000 character limit. Split it into smaller notes, or import it as a file attachment instead.',
  markdownImportErrorRead: 'Could not read that file.',
  /**
   * The server refused the create. Distinct from the above because nothing was wrong
   * with the file: the request was made and declined, and saying nothing made the
   * import look like it had worked.
   */
  /**
   * The tree context menu's per-page ".md" export. The Markdown workspace's
   * own Export button was removed as a duplicate of `App.tsx`'s global export, but
   * this label still has a reader, so it stays.
   */
  markdownExportLabel: 'Export .md',
  markdownImportErrorCreateFailed:
    'That file could not be imported. Nothing was created — try again, or import it as a file attachment instead.',
  /** Title for advisory warnings returned by a successful import (e.g. skipped images). */
  importWarningTitle: 'Import note',

  /*
   * Markdown toolbar. Grouped here with the Markdown strings rather than near the
   * Rich toolbar's, because they are this feature's and `UI_TEXT` is one flat
   * dictionary (DEVELOPMENT_STANDARDS §5.2) — the grouping is documentary.
   *
   * Every string is user-facing and therefore belongs in this dictionary rather than
   * written into the component. They are `aria-label`s first: the bar is 17
   * icon-only controls, so a label is the only thing telling a screen reader — or a
   * tooltip — what a button does.
   *
   * Text colour and highlight are deliberately absent: they have no Markdown-native
   * form, so the buttons were omitted rather than made to insert raw HTML that
   * `markdown-render.ts` escapes by design.
   */
  markdownToolbarLabel: 'Markdown formatting',
  markdownHeading1Label: 'Heading 1',
  markdownHeading2Label: 'Heading 2',
  markdownHeading3Label: 'Heading 3',
  markdownBoldLabel: 'Bold',
  markdownItalicLabel: 'Italic',
  markdownStrikethroughLabel: 'Strikethrough',
  markdownInlineCodeLabel: 'Inline code',
  markdownLinkUrlLabel: 'Link address',
  markdownBulletListLabel: 'Bullet list',
  markdownNumberedListLabel: 'Numbered list',
  markdownQuoteLabel: 'Quote',
  markdownCodeBlockLabel: 'Code block',
  markdownTableLabel: 'Table',
  markdownCalloutLabel: 'Callout',
  markdownMathLabel: 'Maths',
  markdownInsertLabel: 'Insert callout',
  settingsCloseLabel: 'Close settings',
  settingsAppearance: 'Appearance',
  settingsLayout: 'Layout',
  settingsEditor: 'Editor',
  settingsDebugLogs: 'Debug Logs',
  settingsAiTools: 'External AI',
  appearanceThemeLabel: 'Color scheme',
  appearanceThemeNameLabel: 'Theme',
  appearanceThemeGroupLabel: 'Appearance theme',
  appearanceSaveError: 'Could not save the appearance setting',
  appearanceThemeAuto: 'System',
  appearanceThemeLight: 'Light',
  appearanceThemeDark: 'Dark',
  appearanceThemeHint: 'Choose how RTWiki looks on this device.',
  layoutResetLabel: 'Reset layout',
  layoutResetHint: 'Restore default pane sizes and collapsed panels.',
  layoutResetDoneLabel: 'Layout preferences reset',
  layoutCurrentLabel: 'Current layout',
  layoutTreeWidthLabel: 'Page tree width',
  layoutTreeCollapsedLabel: 'Page tree collapsed',
  layoutInspectorWidthLabel: 'Inspector width',
  editorWordWrapHint: 'Wrap long lines in code editors.',
  debugToggleLabel: 'Debug logging',
  debugToggleDescription:
    'Writes technical diagnostics to logs\\rtwiki-debug.jsonl. Never records note content.',
  debugActiveLabel: 'Debug logging is active',
  debugLogsLiveLabel: 'Live logs',
  debugLogsPausedLabel: 'Paused',
  debugLogsResumeLabel: 'Resume',
  debugLogsPauseLabel: 'Pause',
  debugLogsClearLabel: 'Clear view',
  debugLogsLevelLabel: 'Level',
  debugLogsCategoryLabel: 'Category',
  debugLogsAllLabel: 'All',
  debugLogsEmptyLabel: 'No log entries yet.',
  debugLogsDisabledLabel: 'Debug logging is off. Enable it above to see live logs.',
  debugLogsLevelDebug: 'Debug',
  debugLogsLevelInfo: 'Info',
  debugLogsLevelWarn: 'Warn',
  debugLogsLevelError: 'Error',
  yesLabel: 'Yes',
  noLabel: 'No',
  // HTML preview actions
  refreshPreviewLabel: 'Refresh preview',
  previewRefreshingLabel: 'Refreshing preview…',
  jsSandboxHint:
    'Your own code runs in RTWiki itself, like any other part of the app. Turn it off here to preview without executing it.',
  // Active-content badge: a status/control surface shared by HTML pages and
  // Render Notes. It reports and toggles the SAME state the owning editor
  // already holds; under ADR-048 that flag is the per-note disable switch for
  // own-code execution in the main app.
  activeContentBadgeLabel: 'Active content',
  activeContentJsItem: 'JavaScript',
  activeContentJsOn: 'JavaScript on',
  activeContentJsOff: 'JavaScript off',
  activeContentOn: 'On',
  activeContentOff: 'Off',
  // Study timetable / calendar
  scheduleOpen: 'Calendar',
  scheduleClose: 'Close calendar',
  scheduleTitle: 'Study timetable',
  scheduleToday: 'Today',
  schedulePrevWeek: 'Previous week',
  scheduleNextWeek: 'Next week',
  scheduleNewPeriod: 'New period',
  scheduleNewReminder: 'New reminder',
  schedulePresets: 'Presets',
  scheduleAgenda: 'Today',
  scheduleDragHint: 'Drag onto the calendar',
  schedulePeriod: 'Study period',
  scheduleReminder: 'Reminder',
  scheduleWeekly: 'Weekly',
  scheduleOneOff: 'One-off',
  scheduleDate: 'Date',
  scheduleDue: 'Due date & time',
  scheduleStartTime: 'Start time',
  scheduleEndTime: 'End time',
  scheduleCategory: 'Category',
  scheduleColor: 'Color',
  scheduleColorAuto: 'Auto',
  scheduleNotes: 'Notes',
  scheduleMessage: 'Message',
  scheduleNotifications: 'Notifications',
  scheduleNotifyEnabled: 'Enable notifications',
  scheduleNotifyStart: 'At start',
  scheduleNotifyFiveMin: '5 minutes before',
  scheduleNotifyOffsets: 'Custom offsets (minutes)',
  scheduleNotifyOffsetsHint:
    'Comma-separated minutes from the start (e.g. -10, 15). Negative = before.',
  scheduleNoLink: 'No linked page',
  scheduleTitleRequired: 'Title is required',
  scheduleWeekdaysRequired: 'Choose at least one weekday',
  scheduleDateRequired: 'Choose a date',
  scheduleEndAfterStart: 'End time must be after start time',
  scheduleDueRequired: 'Choose a due date and time',
  scheduleNoItemsToday: 'No items scheduled for today.',
  scheduleSaveAsPreset: 'Save current as preset',
  schedulePresetName: 'Preset name',
  scheduleBuiltIn: 'Built-in',
  scheduleCustom: 'Custom',
  scheduleApplyReplace: 'Replace',
  scheduleApplyAdd: 'Add',
  scheduleNoPresets: 'No custom presets yet. Save the current timetable as a preset to reuse it.',
  scheduleDeletePreset: 'Delete preset',
  // Scheduler settings (Slice 2)
  settingsScheduler: 'Scheduler',
  schedulerInApp: 'In-app notifications',
  schedulerInAppHint: 'Show toasts inside RTWiki when a study period or reminder is due.',
  schedulerBrowser: 'Browser notifications',
  schedulerBrowserHint: 'Also notify through the operating system when permitted.',
  schedulerQuietHours: 'Quiet hours',
  schedulerQuietStart: 'Quiet from',
  schedulerQuietEnd: 'Quiet to',
  schedulerTest: 'Send test notification',
  schedulerBrowserAllowed: 'Browser notifications allowed.',
  schedulerBrowserBlocked: 'Browser notifications blocked — enable them in your browser settings.',
  schedulerBrowserDefault: 'Browser notifications not yet allowed.',
  schedulerBrowserUnsupported: 'Browser notifications are not supported here.',
  // Desktop app section (Tauri shell, ADR-011). Shown on all hosts; the
  // autostart control reports unavailability outside the desktop app.
  settingsDesktop: 'Desktop app',
  desktopModeLabel: 'Running inside the RTWiki desktop app.',
  desktopBrowserModeLabel: 'Running in a browser. Desktop-only options are unavailable.',
  desktopAutostart: 'Start with Windows',
  desktopAutostartHint: 'Launch RTWiki automatically when you sign in.',
  desktopAutostartUnavailable: 'Available only in the desktop app.',
  // Desktop server-port management. The port persists in data/server.json and
  // takes effect after restart (desktop shell respawns; browser relaunches).
  desktopPort: 'Server port',
  desktopPortHint: 'Loopback port for the local server (1024–65535).',
  desktopPortSave: 'Save port',
  desktopPortInvalid: 'Enter a port between 1024 and 65535.',
  desktopPortSaved: 'Port saved.',
  desktopPortRestartNeeded: 'Restart RTWiki to use the new port.',
  desktopRestartNow: 'Restart now',
  desktopRestarting: 'Restarting… waiting for the server on port {port}.',
  desktopRestartFailed: 'Restart timed out. Quit and relaunch RTWiki manually.',
  desktopRestartBrowserHint: 'Close and reopen RTWiki for the new port to apply.',
  // Desktop window close behavior (data/desktop.json; read by the shell).
  desktopCloseBehavior: 'When closing the window',
  desktopCloseAsk: 'Ask every time',
  desktopCloseMinimize: 'Minimize to tray',
  desktopCloseQuit: 'Quit the app',
  desktopCloseHint: 'Quit is always available from the tray icon.',
  desktopCloseUnavailable: 'Window close options apply to the desktop app only.',
  desktopCloseSaveFailed:
    'Could not save the window close option. Your previous choice is still in effect.',
  desktopRememberCloseChoice: 'Remember my choice',
  desktopRememberCloseChoiceHint:
    'Pre-select "Remember my choice" in the close dialog. Picking an option then saves it as the default.',
  desktopRememberCloseSaveFailed:
    'Could not save the close-dialog preference. Your previous choice is still in effect.',
  // In-app close confirmation dialog (desktop shell only).
  closeDialogTitle: 'Close RTWiki?',
  closeDialogMessage:
    'RTWiki can keep running in the tray so your pages stay open, or exit completely.',
  closeDialogRemember: 'Remember my choice',
  closeDialogMinimize: 'Minimize to tray',
  closeDialogExit: 'Exit RTWiki',
  closeDialogCancel: 'Cancel',
  closeDialogFailed: 'Could not complete that action. Please try again.',
  // Window-control button labels (desktop shell chrome only).
  minimizeWindow: 'Minimize window',
  maximizeWindow: 'Maximize window',
  restoreWindow: 'Restore window',
  closeWindow: 'Close window',
  saveButton: 'Save',
  // Backup and restore section (docs/BACKUP_PLAN.md §9). Every user-facing
  // string for the feature lives here; the panel and the confirm modal hold no
  // literals of their own.
  settingsBackup: 'Backup',
  aiToolsHint:
    'Control which RTWiki tools are advertised to external AI clients through the local AI tool manifest.',
  aiToolsEnabledLabel: 'Enable external AI tools',
  aiToolsEnabledHint:
    'Off by default. Turn this on only when you want local AI tools to discover RTWiki capabilities.',
  aiToolsGroupsLabel: 'Allowed tool groups',
  aiToolsDisclosure:
    'This controls the advertised tool surface only. It is not full isolation, not authentication, and not a network security boundary. External AI access remains localhost-only and out of scope for auth in this phase.',
  aiToolsSaveError: 'Could not save AI tool settings',
  backupIntro:
    'RTWiki keeps up to three backups in its data folder, one for each period. Each is replaced when the next one is taken.',
  backupPeriodDaily: 'Daily',
  backupPeriodWeekly: 'Weekly',
  backupPeriodMonthly: 'Monthly',
  backupEveryHours: 'Every {hours} hours',
  backupRunNow: 'Back up now',
  backupRunning: 'Backing up…',
  backupTaken: 'Backup saved ({size}).',
  backupRestore: 'Restore',
  backupNeverTaken: 'No backup yet',
  backupLastTaken: 'Last taken {when}',
  backupScheduledOff: 'Off',
  backupUnreadable: 'This backup could not be read.',
  backupRestoredReopen: 'Restored. Close and reopen RTWiki.',
  // Failure reasons. The server returns a code from BACKUP_VALIDATION_REASONS or
  // a BackupFailure; the panel maps it to one of these, so a refusal always
  // names which check failed rather than saying "something went wrong".
  backupFailedNotAFile: 'That file no longer exists.',
  backupFailedNotADatabase: 'That file is not an RTWiki backup.',
  backupFailedCorrupt: 'That backup is damaged and cannot be restored.',
  backupFailedForeignKey: 'That backup is inconsistent and cannot be restored.',
  backupFailedSchemaTooNew: 'That backup is from a newer version of RTWiki.',
  backupFailedSchemaMissing: 'That backup is from an older version of RTWiki.',
  backupFailedMidMigration:
    'RTWiki is still moving attachments into its database, so a backup taken now would be incomplete. Restart RTWiki and try again.',
  backupFailedDiskSpace: 'There is not enough free space to write this backup.',
  backupFailedWrite: 'The backup could not be written.',
  backupFailedUnavailable: 'Backups are unavailable in this session.',
  // Restore confirmation. Separate from the delete dialog because restore
  // replaces the live database, which is more destructive than deleting a page.
  backupRestoreTitle: 'Restore from backup',
  backupRestoreIntro: 'Restore RTWiki from {file}?',
  backupRestoreWhen: 'Taken {when} · {size}',
  backupRestoreReplaces: 'Your current notes will be replaced by the contents of this backup.',
  backupRestoreMoveAside:
    'Your current notes are not deleted. They are moved to {path} first, so you can recover them yourself if this goes wrong.',
  backupRestoreShutsDown: 'RTWiki will close when the restore finishes. Open it again to carry on.',
  backupRestoreConfirm: 'Restore and close RTWiki',
  backupRestoreCancel: 'Cancel',
  backupRestoreRefused: 'This backup cannot be restored, so nothing has been changed.',
  backupRestoreRunning:
    'A restore is running ({stage}). Wait for it to finish before starting another one.',
  backupRestoreOutcomeUnknown:
    'A database restore has an unknown outcome. Restart RTWiki so it can recover its data.',
  backupRestoreAlreadyRunning:
    'A restore is already running or was already started. Check its status before trying again.',
  backupRestoreFailed:
    'The restore failed. RTWiki kept or reopened your database; if your notes look wrong, close RTWiki and recover a preserved copy from its data folder.',
  backupRestoreNeedsRecovery:
    'Restore needs recovery. RTWiki cannot use the database until it is recovered. Do not start another restore.',
  restoreChecking: 'Checking restore status…',
  restoreBlocked: 'Restore status is unavailable. RTWiki must not start a restore until status is known.',
  restoreRecoveryRequired: 'Restore recovery required',
  restoreStatusUnavailable: 'Restore status is unavailable. The last confirmed operation is still shown; restore stays disabled.',
  restoreRelaunchGuidance: 'Relaunch RTWiki or retry a read-only status check.',
  quitRtwiki: 'Quit RTWiki',
  restoreRetry: 'Retry',

  // Trash — Attachments tab (Phase 1 recovery). Every user-facing string for
  // the soft-deleted attachment list and its purge confirmation lives here.
  trashTabPages: 'Pages',
  trashTabAttachments: 'Attachments',
  // Header badge nouns, keyed by the active tab (F16). Kept here so the count
  // label cannot drift into a second hard-coded copy in the trash view.
  trashCountPage: 'page',
  trashCountPages: 'pages',
  trashCountAttachment: 'attachment',
  trashCountAttachments: 'attachments',
  trashColumnTitle: 'Title',
  trashColumnName: 'Name',
  trashColumnType: 'Type',
  trashColumnDeletedAt: 'Deleted At',
  trashColumnActions: 'Actions',
  // Bulk restore (pages tab): per-row and select-all checkbox labels, the
  // counted action and its confirmation. `{count}`/`{title}` templates are
  // replaced at the call site, like the bulk-delete copy above.
  trashSelectPage: 'Select {title}',
  trashSelectAllPages: 'Select all pages',
  trashRestoreSelected: 'Restore {count} selected',
  trashRestoreConfirmTitle: 'Restore {count} pages?',
  trashRestoreConfirmMessage:
    'Restore {count} pages from Trash? They will return to their place in the page tree.',
  trashRestoreConfirmButton: 'Restore {count}',
  trashRestoreFailed: 'Failed to restore pages.',
  loadingAttachments: 'Loading attachments...',
  trashAttachmentsEmpty: 'No deleted attachments',
  trashAttachmentsEmptySubtitle:
    'Soft-deleted attachments will appear here. You can restore or permanently delete them.',
  attachmentRestoreLabel: 'Restore attachment',
  attachmentPurgeLabel: 'Delete attachment permanently',
  attachmentPurgeTitle: 'Delete attachment permanently',
  attachmentPurgeConfirmation:
    'Are you sure you want to permanently delete this attachment? This action cannot be undone.',
  attachmentLoadFailed: 'Failed to load deleted attachments.',
  attachmentRestoreFailed: 'Failed to restore attachment.',
  attachmentPurgeFailed: 'Failed to permanently delete attachment.',

  // Page history panel (Phase 1 recovery). The capture-kind and actor labels
  // are keyed by the shared tuples in `@rtwiki/shared/schemas/recovery`, so a
  // new value cannot be added on the server and silently render as raw text.
  historyOpenLabel: 'Page history',
  historyTitle: 'Page history',
  historyEmpty: 'No revisions yet',
  historyEmptySubtitle: 'Revisions appear here after this page is changed.',
  historyLoadFailed: 'Failed to load page history.',
  historyColumnCapturedAt: 'Captured',
  historyColumnKind: 'Capture',
  historyColumnActor: 'Actor',
  historyColumnVersion: 'Version',
  historyColumnActions: 'Actions',
  historyPreviewAction: 'Preview revision',
  historyRestoreAction: 'Restore this revision',
  historyPreviewTitle: 'Revision preview',
  historyPreviewContentLabel: 'Content',
  historyPreviewNoContent: 'This revision has no content.',
  historyRestoreConfirmTitle: 'Restore revision',
  historyRestoreConfirmMessage:
    'Replace this page with the selected revision? Your current content is saved as a new revision first.',
  historyRestoreConfirmButton: 'Restore',
  historyRestoreSuccess: 'Revision restored. Reload the page to see the restored content.',
  historyReloadButton: 'Reload page',
  historyRestoreRefreshed: 'The page content has been refreshed.',
  historyRecoveryExpired: 'This change is too old to undo.',
  historyRestoreUnavailable: 'This revision can only be restored while the page is in Trash.',
  historyRestoreFailed: 'This revision could not be restored.',
  historyCaptureKindBeforeUpdate: 'Before edit',
  historyCaptureKindBeforeSoftDelete: 'Before deletion',
  historyCaptureKindBeforeRestore: 'Before restore',
  historyActorLocalClient: 'This device',
  historyActorSystem: 'System',
  historyActorAi: 'AI'
} as const

export const AI_TOOLS_GROUP_LABELS = {
  pages: 'Pages',
  attachments: 'Attachments',
  schedule: 'Schedule',
  settings: 'Settings',
  import: 'Import'
} as const

/**
 * Friendly labels for the per-page identity allowlists. Keyed by the shared
 * {@link NoteIcon}/{@link NoteColor} unions so a new allowlist value cannot be
 * added without a label, and consumed by the picker for accessible names instead
 * of the raw storage keys.
 */
export const NOTE_ICON_LABELS: Record<NoteIcon, string> = {
  note: 'Note',
  book: 'Book',
  star: 'Star',
  heart: 'Heart',
  idea: 'Idea',
  question: 'Question',
  warning: 'Warning',
  check: 'Check',
  code: 'Code',
  file: 'File',
  folder: 'Folder',
  calendar: 'Calendar',
  link: 'Link',
  photo: 'Photo',
  music: 'Music',
  rocket: 'Rocket'
}

export const NOTE_COLOR_LABELS: Record<NoteColor, string> = {
  gray: 'Gray',
  red: 'Red',
  pink: 'Pink',
  grape: 'Grape',
  violet: 'Violet',
  blue: 'Blue',
  cyan: 'Cyan',
  teal: 'Teal',
  green: 'Green',
  lime: 'Lime',
  yellow: 'Yellow',
  orange: 'Orange'
}
