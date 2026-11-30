import { Alert, Stack, Text } from '@mantine/core'
import { RENDER_COMPILE_DEBOUNCE_MS } from '@rtwiki/shared/constants'
import {
  createEmptyRenderContent,
  parseRenderContent,
  type RenderPageContent,
  serializeRenderContent
} from '@rtwiki/shared/schemas/render-content'
import { type ReactNode, useCallback, useEffect, useMemo, useState } from 'react'
import { ActiveContentBadge } from '../../components/active-content-badge.js'
import { UI_TEXT } from '../../config/index.js'
import { updatePage } from '../../services/pages-api.js'
import { CodeEditor } from '../html-editor/code-editor.js'
import { useAutosave } from '../rich-editor/use-autosave.js'
import type { StatusSaveState } from '../workspace/save-state.js'
import { isAutosaveDirty, mapAutosaveStatus } from '../workspace/save-state.js'
import { compileRenderSource } from './compiler.js'
import { RenderFrame } from './render-frame.js'
import type { RenderRequestOp } from './render-messages.js'
import classes from './render-note.module.css'

/**
 * Full-page workspace for the JSX Note (Render Note) type.
 *
 * R-B: the JSX lives directly in this page's `content.source`. There is no
 * companion Code Note, no link/source dropdown, no "Run as" selector and no
 * manual Refresh. One "Enable rendering" toggle is published to the shared
 * toolbar; source edits recompile automatically after a short debounce and the
 * isolated frame updates without any further click. The compiler, sandbox,
 * CSP and versioned bridge are unchanged (ADR-028).
 */

export interface RenderNoteWorkspaceProps {
  pageId: string
  storedContent: string
  pageTitle: string
  onSaveContent?: (id: string, content: string) => Promise<boolean>
  onFlushRef?: (fn: (() => Promise<boolean>) | null) => void
  onSaveStateChange?: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  /** Creates a page through the controller so the tree refreshes (bridge op). */
  onCreatePage?: (title: string) => Promise<{ id: string } | null>
  /** Publishes the one toolbar control to the shared shell (R-A). */
  onToolbarTrailingReady?: (node: ReactNode | null) => void
}

interface InitialContent {
  content: RenderPageContent | null
  raw: string
}

export default function RenderNoteWorkspace({
  pageId,
  storedContent,
  pageTitle,
  onSaveContent,
  onFlushRef,
  onSaveStateChange,
  onCreatePage,
  onToolbarTrailingReady
}: RenderNoteWorkspaceProps): JSX.Element {
  const initial = useMemo<InitialContent>(() => {
    if (storedContent.trim() === '') {
      return { content: createEmptyRenderContent(), raw: '' }
    }
    const parsed = parseRenderContent(storedContent)
    return parsed.ok ? { content: parsed.content, raw: '' } : { content: null, raw: storedContent }
  }, [storedContent])

  const [content, setContent] = useState<RenderPageContent>(
    initial.content ?? createEmptyRenderContent()
  )
  const [notice, setNotice] = useState<string | null>(null)
  const [compiled, setCompiled] = useState<{ code: string; error: string | null }>({
    code: '',
    error: null
  })

  const handleSave = useCallback(
    async (id: string, serialized: string): Promise<void> => {
      if (onSaveContent) {
        const ok = await onSaveContent(id, serialized)
        if (!ok) throw new Error('Failed to save')
        return
      }
      await updatePage(id, { content: serialized })
    },
    [onSaveContent]
  )

  const { status, error, notifyEdit, flush } = useAutosave({ pageId, onSave: handleSave })

  useEffect(() => {
    const saveState = mapAutosaveStatus(
      status === 'error'
        ? 'error'
        : status === 'saving'
          ? 'saving'
          : isAutosaveDirty(status)
            ? 'dirty'
            : 'saved'
    )
    onSaveStateChange?.({
      isDirty: isAutosaveDirty(status),
      saveState,
      error: status === 'error' ? error : null
    })
  }, [status, error, onSaveStateChange])

  useEffect(() => {
    onFlushRef?.(flush)
    return () => {
      onFlushRef?.(null)
    }
  }, [flush, onFlushRef])

  const commit = useCallback(
    (next: RenderPageContent): void => {
      setContent(next)
      notifyEdit(serializeRenderContent(next))
    },
    [notifyEdit]
  )

  const commitSource = useCallback(
    (source: string): void => {
      commit({ ...content, source })
    },
    [commit, content]
  )

  const toggleEnabled = useCallback((): void => {
    commit({ ...content, enabled: !content.enabled })
  }, [commit, content])

  // Automatic, debounced recompilation. The frame rebuilds from `code`, so no
  // Refresh control is needed: a valid edit reaches the sandbox on its own.
  useEffect(() => {
    if (content.source.trim() === '') {
      setCompiled({ code: '', error: null })
      return
    }
    let cancelled = false
    const timer = setTimeout(() => {
      void compileRenderSource(content.source, content.mode).then((result) => {
        if (cancelled) return
        setCompiled(
          result.ok ? { code: result.code, error: null } : { code: '', error: result.error }
        )
      })
    }, RENDER_COMPILE_DEBOUNCE_MS)
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [content.source, content.mode])

  const handleRequest = useCallback(
    async (
      op: RenderRequestOp,
      payload: Record<string, unknown>
    ): Promise<{ ok: boolean; value?: unknown }> => {
      if (op === 'readNote') {
        return { ok: true, value: { id: pageId, title: pageTitle } }
      }
      if (op === 'showMessage') {
        const message = typeof payload.message === 'string' ? payload.message : ''
        setNotice(message)
        return { ok: true }
      }
      if (op === 'createNote') {
        const title = typeof payload.title === 'string' ? payload.title : ''
        if (title.length === 0 || typeof window.confirm !== 'function') return { ok: false }
        if (!window.confirm(UI_TEXT.renderNoteCreateConfirm)) return { ok: false }
        if (!onCreatePage) return { ok: false }
        try {
          const created = await onCreatePage(title)
          return created ? { ok: true, value: { id: created.id } } : { ok: false }
        } catch {
          return { ok: false }
        }
      }
      return { ok: false }
    },
    [onCreatePage, pageId, pageTitle]
  )

  // The one active-content control lives in the shared toolbar, not the body.
  const toolbarTrailing = useMemo(
    () => (
      <ActiveContentBadge
        entries={[
          {
            id: 'render',
            label: UI_TEXT.renderNoteEnableRendering,
            enabled: content.enabled,
            onToggle: toggleEnabled
          }
        ]}
        summary={content.enabled ? UI_TEXT.renderNoteActiveOn : UI_TEXT.renderNoteActiveOff}
        label={UI_TEXT.activeContentBadgeLabel}
        testId="render-active-content-badge"
      />
    ),
    [content.enabled, toggleEnabled]
  )

  useEffect(() => {
    onToolbarTrailingReady?.(toolbarTrailing)
    return () => onToolbarTrailingReady?.(null)
  }, [toolbarTrailing, onToolbarTrailingReady])

  if (initial.content === null) {
    return (
      <Stack gap="sm" p="md" data-testid="render-note-workspace">
        <Alert color="red" variant="light">
          {UI_TEXT.renderNoteParseError}
        </Alert>
        <Text component="pre" className={classes.raw} data-testid="render-note-preserved-raw">
          {initial.raw}
        </Text>
      </Stack>
    )
  }

  return (
    <Stack gap="xs" p="md" className={classes.root} data-testid="render-note-workspace">
      <div className={classes.editorPane} data-testid="render-note-source-editor">
        <CodeEditor
          value={content.source}
          onChange={commitSource}
          language="javascript"
          label={UI_TEXT.renderNoteSourceLabel}
          placeholder={UI_TEXT.renderNoteSourcePlaceholder}
        />
      </div>

      {compiled.error !== null ? (
        <Alert color="red" variant="light" title={UI_TEXT.renderNoteCompileErrorTitle}>
          <Text component="pre" className={classes.raw} data-testid="render-note-compile-error">
            {compiled.error}
          </Text>
        </Alert>
      ) : null}

      {notice !== null ? (
        <Alert color="blue" variant="light" data-testid="render-note-notice">
          {notice}
        </Alert>
      ) : null}

      <RenderFrame
        code={compiled.code}
        mode={content.mode}
        enabled={content.enabled && compiled.error === null}
        onRequest={handleRequest}
      />
    </Stack>
  )
}
