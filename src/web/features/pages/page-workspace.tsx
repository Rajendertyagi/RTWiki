import { Box, Skeleton, Stack } from '@mantine/core'
import type { Page, PageType } from '@rtwiki/shared/contracts/pages'
import { parseHtmlContent } from '@rtwiki/shared/schemas/html-content'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import type { ReactNode } from 'react'
import { lazy, memo, Suspense, useCallback, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import type {
  FileNoteSurfaceSettlement,
  SurfaceSettlementSnapshot
} from '../../services/close-quiesce.js'
import type { PendingFileNotePayload } from '../../services/pages-conflict.js'
import type { FileNoteStatus } from '../file-note/file-note-workspace.js'
import { HtmlPlaceholder } from '../html/html-placeholder.js'
import { HtmlEditorErrorBoundary } from '../html-editor/html-editor-error-boundary.js'
import type { EditorStatus } from '../html-editor/use-codemirror.js'
import type { AnyRichEditor } from '../rich-editor/schema.js'
import type { DiagramCreateActions } from '../visual-pages/mermaid-workspace.js'
import type { EditorCapabilities } from '../workspace/capabilities.js'
import type { StatusSaveState } from '../workspace/status-bar.js'
import { ConflictBar } from './conflict-bar.js'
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
import { type AutosaveConflictHandle, useWorkspaceConflict } from './use-workspace-conflict.js'

const RichToolbar = lazy(() =>
  import('../rich-editor/rich-editor.js').then((m) => ({ default: m.RichToolbar }))
)
const DocumentToolbar = lazy(() =>
  import('../workspace/document-toolbar.js').then((m) => ({ default: m.DocumentToolbar }))
)
const DiagramToolbar = lazy(() =>
  import('../visual-pages/diagram-toolbar.js').then((m) => ({ default: m.DiagramToolbar }))
)

type ReportFileNoteConflict = (
  offeredVersion: number,
  pendingFileNote: PendingFileNotePayload | undefined,
  message: string,
  actionKind?: 'file-note-revision' | 'convert',
  pendingConvertTarget?: string
) => void

interface PageWorkspaceProps {
  page: Page
  editorId?: string
  onSaveContent?: (id: string, content: string, expectedVersion: number) => Promise<Page>
  onPageReplaced?: (page: Page, source?: 'main' | 'quick-edit') => void
  onDuplicateCreated?: (page: Page) => void
  onBack: () => void
  onRenamePage: (id: string, title: string, expectedVersion?: number) => Promise<Page | null>
  onSaveIdentity: (
    id: string,
    icon: NoteIcon | null,
    color: NoteColor | null,
    expectedVersion?: number
  ) => Promise<Page | null>
  onDuplicate: () => void
  onDelete: () => void
  onFlushRef: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSettlementRef?: (fn: (() => SurfaceSettlementSnapshot | null) | null) => void
  onSaveStateChange: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  onEditorStatusChange?: (status: EditorStatus) => void
  onFileNoteStatusChange?: (status: FileNoteStatus | null) => void
  linkablePages?: Array<{ id: string; title: string; pageType: PageType; content: string }>
  onOpenPageLink?: (pageId: string) => void
  onQuickEditPage?: (pageId: string) => void
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
  onHistoryRestored?: () => void
}

const EMPTY_LINKABLE_PAGES: Array<{
  id: string
  title: string
  pageType: PageType
  content: string
}> = []

export const PageWorkspace = memo(function PageWorkspace({
  page,
  editorId = 'main',
  onSaveContent,
  onPageReplaced,
  onDuplicateCreated,
  onBack,
  onRenamePage,
  onSaveIdentity,
  onDuplicate,
  onDelete,
  onFlushRef,
  onSettlementRef,
  onSaveStateChange,
  onEditorStatusChange,
  onFileNoteStatusChange,
  linkablePages = EMPTY_LINKABLE_PAGES,
  onOpenPageLink,
  onQuickEditPage,
  onCreatePage,
  onHistoryRestored
}: PageWorkspaceProps): JSX.Element {
  const [richEditor, setRichEditor] = useState<AnyRichEditor | null>(null)
  const [htmlToolbar, setHtmlToolbar] = useState<ReactNode | null>(null)
  const [fileToolbar, setFileToolbar] = useState<ReactNode | null>(null)
  const [diagramActions, setDiagramActions] = useState<DiagramCreateActions | null>(null)
  const [markdownCapabilities, setMarkdownCapabilities] = useState<EditorCapabilities | null>(null)
  const [codeCapabilities, setCodeCapabilities] = useState<EditorCapabilities | null>(null)
  const [markdownViewSwitch, setMarkdownViewSwitch] = useState<ReactNode | null>(null)
  const [codeViewSwitch, setCodeViewSwitch] = useState<ReactNode | null>(null)
  const [renderToolbarTrailing, setRenderToolbarTrailing] = useState<ReactNode | null>(null)
  const [renderCapabilities, setRenderCapabilities] = useState<EditorCapabilities | null>(null)
  const [diagramFullscreen, setDiagramFullscreen] = useState(false)

  const {
    effectivePage,
    conflict,
    resolving,
    resolveError,
    reloadEpoch,
    registerAutosaveHandle,
    getAutosaveHandle,
    notifyLocalEdit,
    saveContent,
    rename,
    saveIdentity,
    reportFileNoteConflict,
    adoptConfirmedPage,
    handleResolve
  } = useWorkspaceConflict({
    page,
    editorId,
    onSaveContent,
    onRenamePage,
    onSaveIdentity,
    onPageReplaced,
    onDuplicateCreated
  })

  const fileSettlementRef = useRef<(() => FileNoteSurfaceSettlement) | null>(null)
  const handleFileSettlementRef = useCallback((fn: (() => FileNoteSurfaceSettlement) | null) => {
    fileSettlementRef.current = fn
  }, [])
  useEffect(() => {
    if (!onSettlementRef) return
    onSettlementRef(() =>
      effectivePage.pageType === 'file'
        ? (fileSettlementRef.current?.() ?? null)
        : { kind: 'autosave', pageId: effectivePage.id, handle: getAutosaveHandle() }
    )
    return () => onSettlementRef(null)
  }, [onSettlementRef, effectivePage.id, effectivePage.pageType, getAutosaveHandle])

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
                  : page.pageType === 'file'
                    ? 'file-toolbar-row'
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
            // The File Note workspace publishes its ebar slot + Save + •••
            // node here (ADR-052/053). Until it mounts the skeleton holds
            // the fixed row height, so the title and viewer never shift.
            (fileToolbar ?? (
              <div className={classes.toolbarSkeleton} aria-hidden="true">
                <span />
                <span />
                <span />
              </div>
            ))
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
        page={effectivePage}
        onBack={onBack}
        onRename={rename}
        onIdentityChange={saveIdentity}
        onDuplicate={onDuplicate}
        onDelete={onDelete}
        onHistoryRestored={onHistoryRestored}
      />

      {conflict ? (
        <ConflictBar
          record={conflict}
          resolving={resolving}
          error={resolveError}
          onResolve={(choice) => void handleResolve(choice)}
        />
      ) : null}

      <div className={classes.content}>
        {/* Keyed by page + reloadEpoch: only explicit Reload remounts the active editor. */}
        <PageEditors
          key={`${effectivePage.id}:${reloadEpoch}`}
          page={effectivePage}
          readOnly={resolving}
          onAutosaveHandle={registerAutosaveHandle}
          onLocalEdit={notifyLocalEdit}
          onReportFileNoteConflict={reportFileNoteConflict}
          linkablePages={linkablePages}
          onOpenPageLink={onOpenPageLink}
          onQuickEditPage={onQuickEditPage}
          onEditorStatusChange={onEditorStatusChange}
          onFileNoteStatusChange={onFileNoteStatusChange}
          onSaveContent={saveContent}
          onPageReplaced={adoptConfirmedPage}
          onBack={onBack}
          onFlushRef={onFlushRef}
          onFileSettlementRef={handleFileSettlementRef}
          onSaveStateChange={onSaveStateChange}
          onRichEditorReady={setRichEditor}
          onToolbarReady={setHtmlToolbar}
          onFileToolbarReady={setFileToolbar}
          onDiagramCreateActionsReady={setDiagramActions}
          onMarkdownCapabilitiesReady={setMarkdownCapabilities}
          onMarkdownViewSwitchReady={setMarkdownViewSwitch}
          onCodeCapabilitiesReady={setCodeCapabilities}
          onCodeViewSwitchReady={setCodeViewSwitch}
          onRenderToolbarTrailingReady={setRenderToolbarTrailing}
          onRenderCapabilitiesReady={setRenderCapabilities}
          onDiagramFullscreenChange={setDiagramFullscreen}
          onCreatePage={onCreatePage}
        />
      </div>
    </div>
  )
})

/**
 * Editor surface for the open page, mounted one frame after the workspace
 * appears. Mounting BlockNote in the same commit that closes a dialog (e.g.
 * the create-note modal) starves the modal's exit transition on loaded
 * machines and leaves a pointer-blocking overlay behind; the deferred mount
 * lets the exit finish first.
 */
function PageEditors({
  page,
  readOnly,
  onAutosaveHandle,
  onLocalEdit,
  onReportFileNoteConflict,
  linkablePages,
  onOpenPageLink,
  onQuickEditPage,
  onEditorStatusChange,
  onFileNoteStatusChange,
  onSaveContent,
  onPageReplaced,
  onBack,
  onFlushRef,
  onFileSettlementRef,
  onSaveStateChange,
  onRichEditorReady,
  onToolbarReady,
  onFileToolbarReady,
  onDiagramCreateActionsReady,
  onMarkdownCapabilitiesReady,
  onMarkdownViewSwitchReady,
  onCodeCapabilitiesReady,
  onCodeViewSwitchReady,
  onRenderToolbarTrailingReady,
  onRenderCapabilitiesReady,
  onDiagramFullscreenChange,
  onCreatePage
}: {
  page: Page
  readOnly: boolean
  onAutosaveHandle: (handle: AutosaveConflictHandle | null) => void
  onLocalEdit: () => void
  onReportFileNoteConflict: ReportFileNoteConflict
  linkablePages: Array<{ id: string; title: string; pageType: PageType; content: string }>
  onOpenPageLink?: (pageId: string) => void
  onQuickEditPage?: (pageId: string) => void
  onEditorStatusChange?: (status: EditorStatus) => void
  onFileNoteStatusChange?: (status: FileNoteStatus | null) => void
  onSaveContent?: (id: string, content: string) => Promise<Page | boolean>
  onPageReplaced?: (page: Page) => void
  onBack: () => void
  onFlushRef: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onFileSettlementRef?: (fn: (() => FileNoteSurfaceSettlement) | null) => void
  onSaveStateChange: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  onRichEditorReady: (editor: AnyRichEditor | null) => void
  onToolbarReady?: (node: ReactNode | null) => void
  onFileToolbarReady?: (node: ReactNode | null) => void
  onDiagramCreateActionsReady?: (actions: DiagramCreateActions | null) => void
  onMarkdownCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  onMarkdownViewSwitchReady?: (node: ReactNode | null) => void
  onCodeCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  onCodeViewSwitchReady?: (node: ReactNode | null) => void
  onRenderToolbarTrailingReady?: (node: ReactNode | null) => void
  onRenderCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  onDiagramFullscreenChange?: (fullscreen: boolean) => void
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
          readOnly={readOnly}
          onAutosaveHandle={onAutosaveHandle}
          onLocalEdit={onLocalEdit}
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
          readOnly={readOnly}
          onAutosaveHandle={onAutosaveHandle}
          onLocalEdit={onLocalEdit}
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
          readOnly={readOnly}
          onAutosaveHandle={onAutosaveHandle}
          onLocalEdit={onLocalEdit}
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
          readOnly={readOnly}
          onAutosaveHandle={onAutosaveHandle}
          onLocalEdit={onLocalEdit}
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
          readOnly={readOnly}
          onPageReplaced={onPageReplaced}
          onReportConflict={onReportFileNoteConflict}
          onFlushRef={onFlushRef}
          onSettlementRef={onFileSettlementRef}
          onSaveStateChange={onSaveStateChange}
          onFileNoteStatusChange={onFileNoteStatusChange}
          onToolbarReady={onFileToolbarReady}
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
          readOnly={readOnly}
          onAutosaveHandle={onAutosaveHandle}
          onLocalEdit={onLocalEdit}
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
  if (!hasEditor(page.pageType)) {
    return <PendingPageTypeWorkspace pageType={page.pageType} />
  }
  return (
    <HtmlEditorSurface
      page={page}
      pageTitle={page.title}
      readOnly={readOnly}
      onAutosaveHandle={onAutosaveHandle}
      onLocalEdit={onLocalEdit}
      onEditorStatusChange={onEditorStatusChange}
      onSaveContent={onSaveContent}
      onBack={onBack}
      onFlushRef={onFlushRef}
      onSaveStateChange={onSaveStateChange}
      onToolbarReady={onToolbarReady}
    />
  )
}

function HtmlEditorSurface({
  page,
  pageTitle,
  readOnly,
  onAutosaveHandle,
  onLocalEdit,
  onEditorStatusChange,
  onSaveContent,
  onBack,
  onFlushRef,
  onSaveStateChange,
  onToolbarReady
}: {
  page: Page
  pageTitle: string
  readOnly: boolean
  onAutosaveHandle: (handle: AutosaveConflictHandle | null) => void
  onLocalEdit: () => void
  onEditorStatusChange?: (status: EditorStatus) => void
  onSaveContent?: (id: string, content: string) => Promise<Page | boolean>
  onBack: () => void
  onFlushRef: (fn: (() => Promise<boolean | 'cancelled'>) | null) => void
  onSaveStateChange: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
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
          readOnly={readOnly}
          onAutosaveHandle={onAutosaveHandle}
          onLocalEdit={onLocalEdit}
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
    <Stack gap="sm" p="md" aria-busy="true" aria-label={UI_TEXT.htmlEditorLoadingLabel}>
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
    <Stack gap="sm" p="md" aria-busy="true" aria-label={UI_TEXT.richEditorLoadingLabel}>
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
    <Stack gap="sm" p="md" aria-busy="true" aria-label={UI_TEXT.workspaceLoadingLabel}>
      <Box w="100%" h={22}>
        <Skeleton height={22} radius="sm" />
      </Box>
      <Box w="100%" flex={1}>
        <Skeleton height="100%" radius="sm" />
      </Box>
    </Stack>
  )
}
