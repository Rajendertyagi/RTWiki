import { Box, Skeleton, Stack } from '@mantine/core'
import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import { parseHtmlContent } from '@rtwiki/shared/schemas/html-content'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { lazy, type ReactNode, Suspense, useEffect, useState } from 'react'
import type { FileNoteStatus } from '../file-note/file-note-workspace.js'
import { HtmlPlaceholder } from '../html/html-placeholder.js'
import { HtmlEditorErrorBoundary } from '../html-editor/html-editor-error-boundary.js'
import type { EditorStatus } from '../html-editor/use-codemirror.js'
import type { AnyRichEditor } from '../rich-editor/schema.js'
import type { DiagramCreateActions } from '../visual-pages/mermaid-workspace.js'
import type { EditorCapabilities } from '../workspace/capabilities.js'
import type { StatusSaveState } from '../workspace/status-bar.js'
import { EditorHeader } from './editor-header.js'
import {
  CodeNoteWorkspace,
  FileNoteWorkspace,
  HtmlEditorWorkspace,
  hasEditor,
  MarkdownPageWorkspace,
  MermaidPageWorkspace,
  RenderNoteWorkspace,
  RichEditorWorkspace
} from './page-type-registry.js'
import classes from './page-workspace.module.css'
import PendingPageTypeWorkspace from './pending-page-type-workspace.js'

// The toolbar is part of the rich-editor feature and is reached through the same
// lazy module as the editor above, so it lands in one chunk rather than pulling
// BlockNote and ProseMirror into the initial bundle. It only ever renders once
// `richEditor` exists, which means that chunk has already resolved by then, so this
// adds no request of its own.
const RichToolbar = lazy(() =>
  import('../rich-editor/rich-editor.js').then((m) => ({ default: m.RichToolbar }))
)

/**
 * The shared toolbar shell, lazily loaded for the same reason `RichToolbar` is.
 *
 * It was imported statically at first and that was a measurable regression: the
 * model names 36 Tabler icons, so a static import pulled the whole icon set plus
 * Mantine's `ActionIcon`, `Tooltip` and `Popover` into the **eager** entry chunk,
 * where the running app's own toolbar has never been. Verified in the built
 * output before the change — `data-toolbar-item` was present in `index-*.js`.
 * After the change the shell and its icons are in a lazy chunk, matching the
 * toolbar that was already there.
 */
const DocumentToolbar = lazy(() =>
  import('../workspace/document-toolbar.js').then((m) => ({ default: m.DocumentToolbar }))
)

// The Diagram page's controls in the same shell, lazy for the same reason: the
// template catalogue and its icons must not land in the eager entry chunk.
const DiagramToolbar = lazy(() =>
  import('../visual-pages/diagram-toolbar.js').then((m) => ({ default: m.DiagramToolbar }))
)

interface PageWorkspaceProps {
  page: Page
  /** Persists editor content and syncs the pages list. */
  onSaveContent?: (id: string, content: string) => Promise<boolean>
  /** Merges a page the server already saved (e.g. a File Note revision) into state. */
  onPageReplaced?: (page: Page) => void
  onBack: () => void
  /**
   * Renames THIS page by id — the same (id, title) contract as the tree, so
   * header and tree renames share one controller path.
   */
  onRenamePage: (id: string, title: string) => Promise<boolean>
  /** Persists this page's icon/colour through the versioned save path. */
  onSaveIdentity: (id: string, icon: NoteIcon | null, color: NoteColor | null) => Promise<boolean>
  onDuplicate: () => void
  onDelete: () => void
  onFlushRef: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSaveStateChange: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  /** Lifts caret/selection + format error to the global status bar. */
  onEditorStatusChange?: (status: EditorStatus) => void
  /** Lifts File Note format/size to the global status-bar badge. */
  onFileNoteStatusChange?: (status: FileNoteStatus | null) => void
  /** Opens a just-created blank File Note straight into Edit mode (Track B). */
  startEditing?: boolean
  /** Called once the start-editing request has taken effect (consumed). */
  onStartEditingHandled?: () => void
  /** All living pages for internal links and Render Note source resolution. */
  linkablePages?: Array<{ id: string; title: string; pageType: PageType; content: string }>
  /** Opens a page through the controller/tab flow. */
  onOpenPageLink?: (pageId: string) => void
  /**
   * Opens a page in Quick Edit instead of the tab flow, for Ctrl/Cmd+click on
   * internal links. Optional: surfaces without a handler fall back to
   * `onOpenPageLink`.
   */
  onQuickEditPage?: (pageId: string) => void
  /** Creates a page through the controller so the tree refreshes (Render Note bridge). */
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
  /** Called after a history restore so the workspace can refresh the page. */
  onHistoryRestored?: () => void
}

const EMPTY_LINKABLE_PAGES: Array<{
  id: string
  title: string
  pageType: PageType
  content: string
}> = []

/**
 * The File Note has no editor and therefore no formatting commands: its page
 * actions (upload, download, open externally, convert) ride in the trailing
 * slot. An empty capability record is the honest answer for that surface —
 * the shared shell still renders the identical bar. (Render Notes publish
 * real source-editor capabilities; they no longer use this.)
 */
const EMPTY_CAPABILITIES: EditorCapabilities = { commands: {}, state: () => ({}) }

export function PageWorkspace({
  page,
  onSaveContent,
  onPageReplaced,
  onBack,
  onRenamePage,
  onSaveIdentity,
  onDuplicate,
  onDelete,
  onFlushRef,
  onSaveStateChange,
  onEditorStatusChange,
  onFileNoteStatusChange,
  startEditing,
  onStartEditingHandled,
  linkablePages = EMPTY_LINKABLE_PAGES,
  onOpenPageLink,
  onQuickEditPage,
  onCreatePage,
  onHistoryRestored
}: PageWorkspaceProps): JSX.Element {
  // Rich pages host the persistent toolbar OUTSIDE the editor component so
  // it sits directly under the tab strip, above the title/actions row. The
  // slot is unconditional with a fixed height: while the editor instance
  // initializes a same-height placeholder holds the space, so the title and
  // document never shift when the real controls arrive. HTML pages expose
  // their toolbar through onToolbarReady into the same row (see below).
  const [richEditor, setRichEditor] = useState<AnyRichEditor | null>(null)
  const [htmlToolbar, setHtmlToolbar] = useState<ReactNode | null>(null)
  // The Diagram page's creation controls. Handed up by the workspace rather than
  // rendered inside it, so the row is the same one the Rich Note and HTML page
  // use and the three toolbars sit at the same height on every page type. Null
  // until the workspace mounts, and null again if it unmounts.
  //
  // Held as an object of actions rather than as bare functions on purpose. A
  // `setState` given a function calls it as an updater with the previous state, so
  // storing a handler directly would invoke it with `null` the moment it arrived —
  // which is a diagram with a null source, a rejected save, and a toolbar that
  // never appears. An object cannot be mistaken for an updater, so both actions
  // travel together in something the setter treats as a plain value.
  const [diagramActions, setDiagramActions] = useState<DiagramCreateActions | null>(null)

  /*
   * The Markdown page's editing capabilities, published by its workspace.
   *
   * Held here, in the component that owns the toolbar row, and handed down the
   * same way `richEditor` and `diagramActions` are — so the row renders whatever
   * the active surface published, with no per-surface branch deciding what the
   * bar contains. Null until the workspace mounts and null again when it
   * unmounts, so switching tabs cannot leave a bar whose commands act on a
   * detached view.
   */
  const [markdownCapabilities, setMarkdownCapabilities] = useState<EditorCapabilities | null>(null)

  /*
   * The Code Note's editing capabilities, published through the same seam and
   * rendered by the same shared toolbar shell as the Markdown page's. A Code
   * Note must not grow a second toolbar system.
   */
  const [codeCapabilities, setCodeCapabilities] = useState<EditorCapabilities | null>(null)

  /*
   * The Markdown page's Edit/Preview switch, published by its workspace.
   *
   * A node rather than capabilities: it is a view control, not a formatting
   * command, so it does not belong in the capability model. It renders in the
   * shared row's `trailing` slot — the same slot the Diagram page's creation
   * controls use, so a surface-owned action always lands in the same place on
   * the bar rather than in a row of its own.
   */
  const [markdownViewSwitch, setMarkdownViewSwitch] = useState<ReactNode | null>(null)
  const [codeViewSwitch, setCodeViewSwitch] = useState<ReactNode | null>(null)

  /*
   * The JSX Note's one toolbar control — "Enable rendering" — published by its
   * workspace into the same shared shell every other page type uses. It is a
   * view/state control, not a formatting command, so it rides in `trailing`.
   */
  const [renderToolbarTrailing, setRenderToolbarTrailing] = useState<ReactNode | null>(null)
  const [renderCapabilities, setRenderCapabilities] = useState<EditorCapabilities | null>(null)

  /*
   * The File Note's actions (upload revision, download, open externally,
   * convert) published into the same shell. It has no formatting commands, but
   * R-A gives every page type the identical bar — the controls vary, the shell
   * does not.
   */
  const [fileToolbarTrailing, setFileToolbarTrailing] = useState<ReactNode | null>(null)

  /*
   * While the Diagram page's full-screen overlay is up it renders the same
   * shell itself. The normal row must stand down so there is exactly one
   * `[role="toolbar"]` in the DOM (R-A).
   */
  const [diagramFullscreen, setDiagramFullscreen] = useState(false)

  // R-A: every page type gets the shell — including File Notes, which used to
  // have no row at all. Kept as a named value so the intent is visible here.
  const hasToolbarRow = true

  return (
    <div className={classes.workspace}>
      {hasToolbarRow && (
        <div
          className={classes.toolbarRow}
          data-testid={
            page.pageType === 'diagram'
              ? 'diagram-toolbar-row'
              : page.pageType === 'markdown'
                ? 'markdown-toolbar-row'
                : page.pageType === 'code'
                  ? 'code-toolbar-row'
                  : 'rich-toolbar-row'
          }
          aria-busy={page.pageType === 'rich' && !richEditor}
        >
          {page.pageType === 'rich' ? (
            richEditor ? (
              <Suspense
                fallback={
                  <div className={classes.toolbarSkeleton} aria-hidden="true">
                    <span />
                  </div>
                }
              >
                <RichToolbar editor={richEditor} linkablePages={linkablePages} />
              </Suspense>
            ) : (
              <div className={classes.toolbarSkeleton} aria-hidden="true">
                <span />
                <span />
                <span />
              </div>
            )
          ) : page.pageType === 'html' ? (
            htmlToolbar
          ) : // Visible by default and never gated on edit mode: choosing a
          // template adds that diagram to the page. "Add diagram" sits beside the
          // chooser rather than in the workspace below, because both are the same
          // kind of action — creating a diagram on this page — and splitting them
          // across two bars meant the one that added a *specific* type was above
          // the page header while the one that added a default was below it.
          //
          // Rendered only once the workspace has handed its actions up, so a click
          // cannot land before there is anything to add to.
          diagramActions && !diagramFullscreen ? (
            // R-A: the creation controls are slotted into the ONE shared shell,
            // not drawn as a second bar above the page header. The template bar
            // keeps its own measured overflow inside the shell's trailing slot.
            // In fullscreen the overlay renders this same component instead.
            <Suspense
              fallback={
                <div className={classes.toolbarSkeleton} aria-hidden="true">
                  <span />
                  <span />
                  <span />
                </div>
              }
            >
              <DiagramToolbar actions={diagramActions} />
            </Suspense>
          ) : page.pageType === 'markdown' ? (
            // Rendered only once the workspace has published its capabilities, so
            // a control cannot appear before there is an editor to act on. The
            // skeleton is the same one the Rich Note uses while BlockNote loads,
            // which keeps the row from changing height as a page type changes.
            markdownCapabilities ? (
              // Suspended because the shell is lazily loaded, and the fallback is
              // the same skeleton the Rich Note uses — so switching to a Markdown
              // page does not change the row's height while the chunk arrives.
              <Suspense
                fallback={
                  <div className={classes.toolbarSkeleton} aria-hidden="true">
                    <span />
                    <span />
                    <span />
                  </div>
                }
              >
                <DocumentToolbar
                  capabilities={markdownCapabilities}
                  trailing={markdownViewSwitch}
                />
              </Suspense>
            ) : (
              <div className={classes.toolbarSkeleton} aria-hidden="true">
                <span />
                <span />
                <span />
              </div>
            )
          ) : page.pageType === 'code' ? (
            // The Code Note publishes the same capability record the Markdown
            // page does, so the shared shell renders its IDE commands here and
            // the surface never draws a second bar.
            codeCapabilities ? (
              <Suspense
                fallback={
                  <div className={classes.toolbarSkeleton} aria-hidden="true">
                    <span />
                    <span />
                    <span />
                  </div>
                }
              >
                <DocumentToolbar capabilities={codeCapabilities} trailing={codeViewSwitch} />
              </Suspense>
            ) : (
              <div className={classes.toolbarSkeleton} aria-hidden="true">
                <span />
                <span />
                <span />
              </div>
            )
          ) : page.pageType === 'render' ? (
            // The JSX Note publishes the unified source-editor capabilities
            // plus its trailing controls into the same shell.
            renderToolbarTrailing && renderCapabilities ? (
              <Suspense
                fallback={
                  <div className={classes.toolbarSkeleton} aria-hidden="true">
                    <span />
                  </div>
                }
              >
                <DocumentToolbar
                  capabilities={renderCapabilities}
                  trailing={renderToolbarTrailing}
                />
              </Suspense>
            ) : (
              <div className={classes.toolbarSkeleton} aria-hidden="true">
                <span />
              </div>
            )
          ) : page.pageType === 'file' ? (
            // The File Note publishes its actions into the same shell. No
            // formatting commands, but the bar is identical to every other page.
            fileToolbarTrailing ? (
              <Suspense
                fallback={
                  <div className={classes.toolbarSkeleton} aria-hidden="true">
                    <span />
                  </div>
                }
              >
                <DocumentToolbar capabilities={EMPTY_CAPABILITIES} trailing={fileToolbarTrailing} />
              </Suspense>
            ) : (
              <div className={classes.toolbarSkeleton} aria-hidden="true">
                <span />
              </div>
            )
          ) : (
            <div className={classes.toolbarSkeleton} aria-hidden="true">
              <span />
              <span />
              <span />
            </div>
          )}
        </div>
      )}

      <EditorHeader
        page={page}
        onBack={onBack}
        onRename={(title) => onRenamePage(page.id, title)}
        onIdentityChange={(icon, color) => onSaveIdentity(page.id, icon, color)}
        onDuplicate={onDuplicate}
        onDelete={onDelete}
        onHistoryRestored={onHistoryRestored}
      />

      <div className={classes.content}>
        {/* Keyed by page: a page switch remounts the editors fresh. */}
        <PageEditors
          key={page.id}
          page={page}
          linkablePages={linkablePages}
          onOpenPageLink={onOpenPageLink}
          onQuickEditPage={onQuickEditPage}
          onEditorStatusChange={onEditorStatusChange}
          onFileNoteStatusChange={onFileNoteStatusChange}
          startEditing={startEditing}
          onStartEditingHandled={onStartEditingHandled}
          onSaveContent={onSaveContent}
          onPageReplaced={onPageReplaced}
          onBack={onBack}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onRichEditorReady={setRichEditor}
          onToolbarReady={setHtmlToolbar}
          onDiagramCreateActionsReady={setDiagramActions}
          onMarkdownCapabilitiesReady={setMarkdownCapabilities}
          onMarkdownViewSwitchReady={setMarkdownViewSwitch}
          onCodeCapabilitiesReady={setCodeCapabilities}
          onCodeViewSwitchReady={setCodeViewSwitch}
          onRenderToolbarTrailingReady={setRenderToolbarTrailing}
          onRenderCapabilitiesReady={setRenderCapabilities}
          onFileToolbarTrailingReady={setFileToolbarTrailing}
          onDiagramFullscreenChange={setDiagramFullscreen}
          onCreatePage={onCreatePage}
        />
      </div>
    </div>
  )
}

/**
 * Editor surface for the open page, mounted one frame after the workspace
 * appears. Mounting BlockNote in the same commit that closes a dialog (e.g.
 * the create-note modal) starves the modal's exit transition on loaded
 * machines and leaves a pointer-blocking overlay behind; the deferred mount
 * lets the exit finish first.
 */
function PageEditors({
  page,
  linkablePages,
  onOpenPageLink,
  onQuickEditPage,
  onEditorStatusChange,
  onFileNoteStatusChange,
  startEditing,
  onStartEditingHandled,
  onSaveContent,
  onPageReplaced,
  onBack,
  onFlushRef,
  onSaveStateChange,
  onRichEditorReady,
  onToolbarReady,
  onDiagramCreateActionsReady,
  onMarkdownCapabilitiesReady,
  onMarkdownViewSwitchReady,
  onCodeCapabilitiesReady,
  onCodeViewSwitchReady,
  onRenderToolbarTrailingReady,
  onRenderCapabilitiesReady,
  onFileToolbarTrailingReady,
  onDiagramFullscreenChange,
  onCreatePage
}: {
  page: Page
  linkablePages: Array<{ id: string; title: string; pageType: PageType; content: string }>
  onOpenPageLink?: (pageId: string) => void
  onQuickEditPage?: (pageId: string) => void
  onEditorStatusChange?: (status: EditorStatus) => void
  onFileNoteStatusChange?: (status: FileNoteStatus | null) => void
  startEditing?: boolean
  onStartEditingHandled?: () => void
  onSaveContent?: (id: string, content: string) => Promise<boolean>
  onPageReplaced?: (page: Page) => void
  onBack: () => void
  onFlushRef: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSaveStateChange: (state: { isDirty: boolean; saveState: StatusSaveState }) => void
  onRichEditorReady: (editor: AnyRichEditor | null) => void
  onToolbarReady?: (node: ReactNode | null) => void
  onDiagramCreateActionsReady?: (actions: DiagramCreateActions | null) => void
  /**
   * Receives the Markdown page's editing capabilities.
   *
   * Capabilities rather than a rendered toolbar, and this is the one seam that
   * differs from `onToolbarReady` above. That one is a `ReactNode` because the
   * HTML toolbar is popover-heavy and predates the capability model. A Markdown
   * page instead publishes what CodeMirror can do, and the row renders it
   * through the shared `DocumentToolbar` — so the shell, the roving focus, the
   * overflow and the disabled treatment are owned in exactly one place, and a
   * Markdown Note cannot grow a second bar that behaves differently from a Rich
   * Note's.
   */
  onMarkdownCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  /** Receives the Markdown page's Edit/Preview switch, for the row's trailing slot. */
  onMarkdownViewSwitchReady?: (node: ReactNode | null) => void
  /** Receives the Code Note's editing capabilities for the shared toolbar row. */
  onCodeCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  /** Receives the Code Note's Edit/Preview/Language/Indent controls for the trailing slot. */
  onCodeViewSwitchReady?: (node: ReactNode | null) => void
  /** Receives the JSX Note's Enable-rendering control for the trailing slot. */
  onRenderToolbarTrailingReady?: (node: ReactNode | null) => void
  /** Receives the JSX Note's source-editor capabilities for the shared row. */
  onRenderCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  /** Receives the File Note's actions for the trailing slot. */
  onFileToolbarTrailingReady?: (node: ReactNode | null) => void
  /** Reports the Diagram page's fullscreen overlay so the host hides its row. */
  onDiagramFullscreenChange?: (fullscreen: boolean) => void
  /** Creates a page through the controller so the tree refreshes (Render Note bridge). */
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
}): JSX.Element | null {
  const [mounted, setMounted] = useState(false)
  useEffect(() => {
    const frame = requestAnimationFrame(() => setMounted(true))
    return () => cancelAnimationFrame(frame)
  }, [])

  if (!mounted) return null
  if (page.pageType === 'rich') {
    return (
      <Suspense fallback={<RichEditorSkeleton />}>
        <RichEditorWorkspace
          pageId={page.id}
          storedContent={page.content}
          pageTitle={page.title}
          createdDate={page.createdAt}
          updatedDate={page.updatedAt}
          icon={page.icon}
          color={page.color}
          onSaveContent={onSaveContent}
          onBack={onBack}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onEditorReady={onRichEditorReady}
          toolbarExternal
          linkablePages={linkablePages}
          onOpenPage={onOpenPageLink}
          onQuickEditPage={onQuickEditPage}
        />
      </Suspense>
    )
  }
  if (page.pageType === 'diagram') {
    return (
      <Suspense fallback={<VisualWorkspaceSkeleton />}>
        <MermaidPageWorkspace
          key={page.id}
          pageId={page.id}
          storedContent={page.content}
          pageType={page.pageType}
          createdDate={page.createdAt}
          updatedDate={page.updatedAt}
          icon={page.icon}
          color={page.color}
          onSaveContent={onSaveContent}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onOpenPage={onOpenPageLink}
          onCreateActionsReady={onDiagramCreateActionsReady}
          pageTitle={page.title}
          onFullscreenChange={onDiagramFullscreenChange}
        />
      </Suspense>
    )
  }
  if (page.pageType === 'markdown') {
    return (
      <Suspense fallback={<VisualWorkspaceSkeleton />}>
        <MarkdownPageWorkspace
          key={page.id}
          pageId={page.id}
          pageTitle={page.title}
          storedContent={page.content}
          createdDate={page.createdAt}
          updatedDate={page.updatedAt}
          icon={page.icon}
          color={page.color}
          onSaveContent={onSaveContent}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onEditorStatusChange={onEditorStatusChange}
          onCapabilitiesReady={onMarkdownCapabilitiesReady}
          onViewSwitchReady={onMarkdownViewSwitchReady}
          onOpenPage={onOpenPageLink}
          linkablePages={linkablePages}
        />
      </Suspense>
    )
  }
  if (page.pageType === 'code') {
    return (
      <Suspense fallback={<VisualWorkspaceSkeleton />}>
        <CodeNoteWorkspace
          key={page.id}
          pageId={page.id}
          storedContent={page.content}
          createdDate={page.createdAt}
          updatedDate={page.updatedAt}
          onSaveContent={onSaveContent}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onEditorStatusChange={onEditorStatusChange}
          onCapabilitiesReady={onCodeCapabilitiesReady}
          onViewSwitchReady={onCodeViewSwitchReady}
          linkablePages={linkablePages}
        />
      </Suspense>
    )
  }
  if (page.pageType === 'file') {
    return (
      <Suspense fallback={<VisualWorkspaceSkeleton />}>
        <FileNoteWorkspace
          key={page.id}
          pageId={page.id}
          version={page.version}
          storedContent={page.content}
          createdDate={page.createdAt}
          updatedDate={page.updatedAt}
          onPageReplaced={onPageReplaced}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onToolbarTrailingReady={onFileToolbarTrailingReady}
          onFileNoteStatusChange={onFileNoteStatusChange}
          startEditing={startEditing}
          onStartEditingHandled={onStartEditingHandled}
        />
      </Suspense>
    )
  }
  if (page.pageType === 'render') {
    return (
      <Suspense fallback={<VisualWorkspaceSkeleton />}>
        <RenderNoteWorkspace
          key={page.id}
          pageId={page.id}
          storedContent={page.content}
          pageTitle={page.title}
          onSaveContent={onSaveContent}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onEditorStatusChange={onEditorStatusChange}
          onCreatePage={onCreatePage}
          onToolbarTrailingReady={onRenderToolbarTrailingReady}
          onCapabilitiesReady={onRenderCapabilitiesReady}
        />
      </Suspense>
    )
  }
  // New page types are in the shared union and registry before their editors
  // exist. Render a safe read-only surface rather than falling through to the
  // HTML editor, which would silently show the wrong document.
  if (!hasEditor(page.pageType)) {
    return <PendingPageTypeWorkspace pageType={page.pageType} />
  }
  return (
    <HtmlEditorSurface
      page={page}
      pageTitle={page.title}
      onEditorStatusChange={onEditorStatusChange}
      onSaveContent={onSaveContent}
      onBack={onBack}
      onFlushRef={onFlushRef}
      onSaveStateChange={onSaveStateChange}
      onToolbarReady={onToolbarReady}
    />
  )
}

/**
 * HTML-page surface. Malformed stored content keeps the placeholder — it is
 * never overwritten and never silently "fixed". Valid v3 content opens the
 * lazily loaded editable workspace with its live preview.
 */
function HtmlEditorSurface({
  page,
  pageTitle,
  onEditorStatusChange,
  onSaveContent,
  onBack,
  onFlushRef,
  onSaveStateChange,
  onToolbarReady
}: {
  page: Page
  pageTitle: string
  onEditorStatusChange?: (status: EditorStatus) => void
  onSaveContent?: (id: string, content: string) => Promise<boolean>
  onBack: () => void
  onFlushRef: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSaveStateChange: (state: { isDirty: boolean; saveState: StatusSaveState }) => void
  onToolbarReady?: (node: ReactNode | null) => void
}): JSX.Element {
  const parsed = parseHtmlContent(page.content)
  if (!parsed.ok) {
    return <HtmlPlaceholder />
  }
  return (
    <HtmlEditorErrorBoundary onBack={onBack}>
      <Suspense fallback={<HtmlEditorSkeleton />}>
        <HtmlEditorWorkspace
          key={page.id}
          pageId={page.id}
          pageTitle={pageTitle}
          storedContent={page.content}
          onEditorStatusChange={onEditorStatusChange}
          onSaveContent={onSaveContent}
          onBack={onBack}
          onFlushRef={onFlushRef}
          onSaveStateChange={onSaveStateChange}
          onToolbarReady={onToolbarReady}
        />
      </Suspense>
    </HtmlEditorErrorBoundary>
  )
}

function HtmlEditorSkeleton(): JSX.Element {
  return (
    <Stack gap="sm" p="md" aria-busy="true" aria-label="Loading the HTML editor…">
      <Box w="100%" h={22}>
        <Skeleton height={22} radius="sm" />
      </Box>
      <Box w="100%" flex={1}>
        <Skeleton height="100%" radius="sm" />
      </Box>
    </Stack>
  )
}

function RichEditorSkeleton(): JSX.Element {
  return (
    <Stack gap="sm" p="md" aria-busy="true" aria-label="Loading the editor…">
      <Box w="100%" h={22}>
        <Skeleton height={22} radius="sm" />
      </Box>
      <Box w="100%" flex={1}>
        <Skeleton height="100%" radius="sm" />
      </Box>
    </Stack>
  )
}

function VisualWorkspaceSkeleton(): JSX.Element {
  return (
    <Stack gap="sm" p="md" aria-busy="true" aria-label="Loading the workspace…">
      <Box w="100%" h={22}>
        <Skeleton height={22} radius="sm" />
      </Box>
      <Box w="100%" flex={1}>
        <Skeleton height="100%" radius="sm" />
      </Box>
    </Stack>
  )
}
