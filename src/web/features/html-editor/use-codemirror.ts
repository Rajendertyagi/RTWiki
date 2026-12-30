import {
  autocompletion,
  type CompletionSource,
  closeBrackets,
  closeBracketsKeymap
} from '@codemirror/autocomplete'
import { defaultKeymap, history, historyKeymap } from '@codemirror/commands'
import { css } from '@codemirror/lang-css'
import { html } from '@codemirror/lang-html'
import {
  javascript,
  javascriptLanguage,
  jsxLanguage,
  tsxLanguage,
  typescriptLanguage
} from '@codemirror/lang-javascript'
import { markdown } from '@codemirror/lang-markdown'
import {
  bracketMatching,
  foldGutter,
  foldKeymap,
  indentOnInput,
  indentUnit
} from '@codemirror/language'
import { highlightSelectionMatches, search, searchKeymap } from '@codemirror/search'
import { Compartment, EditorState, type Extension, type StateEffect } from '@codemirror/state'
import {
  type Command,
  drawSelection,
  dropCursor,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
  placeholder
} from '@codemirror/view'
import { useCallback, useEffect, useRef } from 'react'
import { registerCompositionProbe } from '../../services/close-quiesce.js'
import { EDITOR_LANGUAGES, loadEditorLanguage } from '../code/editor-language-loader.js'
import { htmlEditorHighlighting, htmlEditorTheme } from './editor-theme.js'

/**
 * The grammar selector for a CodeMirror pane.
 *
 * A plain `string`, because the authoritative language list is `CODE_LANGUAGES`
 * (`src/web/features/code/code-registry.ts`) and the lazy grammar catalogue is
 * `editor-language-loader.ts`. Native grammars are handled synchronously;
 * every other registry id is loaded on demand.
 */
export type CodeEditorLanguage = string

export interface EditorStats {
  line: number
  column: number
  selectedChars: number
}

/** Editor status surfaced to the global application status bar. */
export interface EditorStatus extends EditorStats {
  formatError: string | null
}

/**
 * Formats a caret position for display, e.g. `Ln 12, Col 4`.
 *
 * Shared deliberately. The same numbers are shown twice: in the application
 * status bar at the bottom of the window, and in the source editor's own status
 * row. Two independent format strings would eventually disagree, and the
 * discrepancy would look like a bug in one of them rather than duplicated code.
 */
export function caretPositionLabel(stats: Pick<EditorStats, 'line' | 'column'>): string {
  return `Ln ${stats.line}, Col ${stats.column}`
}

/** Formats a selection size for display, e.g. `42 selected`. */
export function selectionCountLabel(count: number): string {
  return `${count} selected`
}

/**
 * DOM-name completion for the JavaScript-family grammars, registered through
 * language data (the same mechanism the lang-* packages use for their own
 * sources), so it activates only where those languages are active.
 */
let domCompletionModulePromise: Promise<typeof import('../code/dom-completion.js')> | null = null

const lazyDomCompletionSource: CompletionSource = async (context) => {
  if (context.aborted) return null
  domCompletionModulePromise ??= import('../code/dom-completion.js').catch((cause: unknown) => {
    // Clear rejected promise so a transient failure does not disable completion for the session.
    domCompletionModulePromise = null
    throw cause
  })
  const { domCompletionSource } = await domCompletionModulePromise
  if (context.aborted) return null
  return domCompletionSource(context)
}

const domCompletion = [
  javascriptLanguage.data.of({ autocomplete: lazyDomCompletionSource }),
  jsxLanguage.data.of({ autocomplete: lazyDomCompletionSource }),
  typescriptLanguage.data.of({ autocomplete: lazyDomCompletionSource }),
  tsxLanguage.data.of({ autocomplete: lazyDomCompletionSource })
]

function nativeLanguageExtension(language: CodeEditorLanguage): Extension | null {
  switch (language) {
    case 'html':
      // Native tag matching/closing for HTML sources.
      return html({ autoCloseTags: true })
    case 'css':
      return css()
    case 'javascript':
      return [javascript(), domCompletion]
    case 'typescript':
      return [javascript({ typescript: true }), domCompletion]
    case 'jsx':
      return [javascript({ jsx: true }), domCompletion]
    case 'tsx':
      return [javascript({ typescript: true, jsx: true }), domCompletion]
    case 'markdown':
      // Fenced blocks use the same lazy catalogue as Code Notes.
      return markdown({ codeLanguages: EDITOR_LANGUAGES })
    case 'plaintext':
      // No grammar: the document is still fully editable (line numbers,
      // history, search, folding and indentation all remain), it simply has no
      // syntax highlighting.
      return []
    default:
      return null
  }
}

/** Native grammar when there is one, otherwise the lazily loaded grammar. */
async function resolveLanguageExtension(language: CodeEditorLanguage): Promise<Extension> {
  const native = nativeLanguageExtension(language)
  if (native !== null) return native
  return (await loadEditorLanguage(language)) ?? []
}

const BASE_FONT_SIZE = 14

/** Default indent unit, kept here so the editor and its callers share one value. */
export const DEFAULT_INDENT_UNIT = '  '

export interface UseCodeMirrorOptions {
  /** Controlled document value. */
  value: string
  onChange: (value: string) => void
  language: CodeEditorLanguage
  /** Accessible name announced for the editable region. */
  ariaLabel: string
  /** Word-wrap toggle; reconfigured without remounting. */
  wordWrap: boolean
  /** Font size in px (toolbar-controlled). */
  fontSize: number
  /** Indent unit inserted by indentation commands. Defaults to two spaces. */
  indentUnit?: string
  /** Selection/caret statistics for the status row. */
  onStatsChange?: (stats: EditorStats) => void
  /**
   * Extra key bindings; return true to mark a keystroke handled. `run` is a
   * CodeMirror `Command`, so it receives the `EditorView`; existing no-arg
   * callbacks remain assignable.
   */
  extraKeys?: Array<{ key: string; run: Command }>
  /**
   * Extra extensions, delivered through a compartment because the view is
   * built once per pane lifetime. Callers must memoize the array: identity,
   * not contents, triggers reconfiguration, so a fresh array each render
   * reconfigures each render. An extension that needs changing state must
   * read it from a ref, not from a closure captured at construction.
   */
  extraExtensions?: Extension[]
  /**
   * Ghost text shown only while the document is empty. It is a CodeMirror
   * decoration, never part of the document, so it cannot be saved or executed.
   */
  placeholder?: string
  /** Locks the editor read-only in place via a CodeMirror compartment without remounting. */
  readOnly?: boolean
}

export interface UseCodeMirrorResult {
  /** Ref callback attaching the editor to a host element. */
  attach: (element: HTMLDivElement | null) => void
  /** Imperative view access for toolbar commands (undo/find/format...). */
  getView: () => EditorView | null
}

/**
 * Thin lifecycle wrapper around CodeMirror 6 -- deliberately no third-party
 * React binding.
 *
 * The view is created ONCE per pane lifetime and survives source-field
 * switches: the document, language and history are swapped through
 * compartments instead of remounting. Remounting per field was the defect-1
 * amplifier -- a fresh view seeded mid-flush could resurrect stale text and
 * destroyed typing continuity. History is reset together with the language
 * so an undo after a switch can never drag a previous field's document into
 * the current one.
 *
 * Controlled-value updates are dispatched only when they actually differ
 * from the document, which prevents cursor jumps while typing. Formatting,
 * undo/redo and search all dispatch through this same view, so they can
 * never reset or bypass the draft contract.
 */
let nextCodeMirrorProbeId = 1

export function useCodeMirror(options: UseCodeMirrorOptions): UseCodeMirrorResult {
  const hostRef = useRef<HTMLDivElement | null>(null)
  const viewRef = useRef<EditorView | null>(null)
  // Last document string this hook emitted or received -- the loop guard.
  const lastValueRef = useRef(options.value)
  // Last language configured into the view -- drives compartment swaps. A
  // non-native grammar starts as null so the mount effect loads it.
  const lastLanguageRef = useRef<string | null>(
    nativeLanguageExtension(options.language) !== null ? options.language : null
  )
  const onChangeRef = useRef(options.onChange)
  onChangeRef.current = options.onChange
  const statsRef = useRef(options.onStatsChange)
  statsRef.current = options.onStatsChange

  // Compartments are created once and live for the view's lifetime.
  const languageCompartmentRef = useRef(new Compartment())
  const historyCompartmentRef = useRef(new Compartment())
  const wrapCompartmentRef = useRef(new Compartment())
  const fontCompartmentRef = useRef(new Compartment())
  const indentCompartmentRef = useRef(new Compartment())
  const extraExtensionsCompartmentRef = useRef(new Compartment())
  const readOnlyCompartmentRef = useRef(new Compartment())
  const appliedCompartmentsRef = useRef<{
    wordWrap: boolean
    fontSize: number
    indentUnit: string | undefined
    extraExtensions: Extension[] | undefined
    readOnly: boolean | undefined
  } | null>(null)
  const statsRafRef = useRef<number | null>(null)
  const emitStats = useCallback((view: EditorView): void => {
    const head = view.state.selection.main.head
    const line = view.state.doc.lineAt(head)
    statsRef.current?.({
      line: line.number,
      column: head - line.from + 1,
      selectedChars: view.state.selection.main.to - view.state.selection.main.from
    })
  }, [])
  const scheduleEmitStats = useCallback(
    (view: EditorView): void => {
      if (typeof requestAnimationFrame !== 'function') {
        emitStats(view)
        return
      }
      if (statsRafRef.current !== null) return
      statsRafRef.current = requestAnimationFrame(() => {
        statsRafRef.current = null
        if (viewRef.current === view) emitStats(view)
      })
    },
    [emitStats]
  )
  // The editor is constructed exactly once per pane mount; value/onChange/
  // language flow through refs plus the sync effects below.
  // biome-ignore lint/correctness/useExhaustiveDependencies: one-time view construction; options flow via refs and the sync effects
  useEffect(() => {
    const host = hostRef.current
    if (!host) {
      return
    }
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: options.value,
        extensions: [
          lineNumbers(),
          // Ghost hint for an empty document (F17). Static for the view's
          // lifetime; an empty string is a no-op for every other editor.
          placeholder(options.placeholder ?? ''),
          highlightActiveLineGutter(),
          historyCompartmentRef.current.of(history()),
          languageCompartmentRef.current.of(nativeLanguageExtension(options.language) ?? []),
          foldGutter(),
          drawSelection(),
          dropCursor(),
          indentOnInput(),
          bracketMatching(),
          closeBrackets(),
          autocompletion(),
          highlightActiveLine(),
          highlightSelectionMatches(),
          // Provides the search state/panel required by searchKeymap and the
          // toolbar's Find/Replace commands.
          search(),
          wrapCompartmentRef.current.of(options.wordWrap ? EditorView.lineWrapping : []),
          extraExtensionsCompartmentRef.current.of(options.extraExtensions ?? []),
          readOnlyCompartmentRef.current.of(
            options.readOnly ? [EditorState.readOnly.of(true), EditorView.editable.of(false)] : []
          ),
          fontCompartmentRef.current.of(
            EditorView.theme({ '&': { fontSize: `${options.fontSize}px` } })
          ),
          htmlEditorHighlighting,
          htmlEditorTheme,
          keymap.of([
            ...(options.extraKeys ?? []),
            ...closeBracketsKeymap,
            ...searchKeymap,
            ...foldKeymap,
            ...defaultKeymap,
            ...historyKeymap
          ]),
          indentCompartmentRef.current.of(indentUnit.of(options.indentUnit ?? DEFAULT_INDENT_UNIT)),
          EditorView.contentAttributes.of({ 'aria-label': options.ariaLabel }),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) {
              const doc = update.state.doc.toString()
              lastValueRef.current = doc
              onChangeRef.current(doc)
            }
            if (update.docChanged || update.selectionSet) {
              scheduleEmitStats(update.view)
            }
          })
        ]
      })
    })
    viewRef.current = view
    appliedCompartmentsRef.current = {
      wordWrap: options.wordWrap,
      fontSize: options.fontSize,
      indentUnit: options.indentUnit,
      extraExtensions: options.extraExtensions,
      readOnly: options.readOnly
    }
    const unregisterProbe = registerCompositionProbe(
      `cm-${nextCodeMirrorProbeId++}`,
      () => view.composing || view.compositionStarted
    )
    return () => {
      if (statsRafRef.current !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(statsRafRef.current)
        statsRafRef.current = null
      }
      unregisterProbe()
      view.destroy()
      viewRef.current = null
      appliedCompartmentsRef.current = null
    }
  }, [])

  // Field switches arrive as a changed language prop: swap the language
  // extension AND reset history so undo never crosses field boundaries.
  // Language changes (a Code Note's language picker, a Render note's JSX/TSX
  // choice): reconfigure the compartment AND reset history so undo never
  // crosses languages. A lazy grammar loads asynchronously; a stale load is
  // dropped when the language changes again before it resolves.
  useEffect(() => {
    const view = viewRef.current
    if (!view || options.language === lastLanguageRef.current) {
      return
    }
    lastLanguageRef.current = options.language
    let cancelled = false
    void resolveLanguageExtension(options.language).then((extension) => {
      if (cancelled || viewRef.current !== view) return
      view.dispatch({
        effects: [
          languageCompartmentRef.current.reconfigure(extension),
          historyCompartmentRef.current.reconfigure(history())
        ]
      })
      scheduleEmitStats(view)
    })
    return () => {
      cancelled = true
    }
  }, [options.language, scheduleEmitStats])

  // External value sync (field switch, external reset). Skipped when the
  // incoming value equals what the editor last emitted, so typing never
  // resets the cursor.
  useEffect(() => {
    const view = viewRef.current
    if (!view || options.value === lastValueRef.current) {
      return
    }
    lastValueRef.current = options.value
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: options.value }
    })
  }, [options.value])

  // Batch reactive compartment updates into a single transaction (zero extra
  // dispatches on initial mount, since EditorState.create seeds all compartments).
  useEffect(() => {
    const view = viewRef.current
    const prev = appliedCompartmentsRef.current
    if (!view || !prev) return

    const effects: StateEffect<unknown>[] = []
    if (prev.wordWrap !== options.wordWrap) {
      effects.push(
        wrapCompartmentRef.current.reconfigure(options.wordWrap ? EditorView.lineWrapping : [])
      )
      prev.wordWrap = options.wordWrap
    }
    if (prev.fontSize !== options.fontSize) {
      effects.push(
        fontCompartmentRef.current.reconfigure(
          EditorView.theme({ '&': { fontSize: `${options.fontSize}px` } })
        )
      )
      prev.fontSize = options.fontSize
    }
    if (prev.indentUnit !== options.indentUnit) {
      effects.push(
        indentCompartmentRef.current.reconfigure(
          indentUnit.of(options.indentUnit ?? DEFAULT_INDENT_UNIT)
        )
      )
      prev.indentUnit = options.indentUnit
    }
    if (prev.extraExtensions !== options.extraExtensions) {
      effects.push(extraExtensionsCompartmentRef.current.reconfigure(options.extraExtensions ?? []))
      prev.extraExtensions = options.extraExtensions
    }
    if (prev.readOnly !== options.readOnly) {
      effects.push(
        readOnlyCompartmentRef.current.reconfigure(
          options.readOnly ? [EditorState.readOnly.of(true), EditorView.editable.of(false)] : []
        )
      )
      prev.readOnly = options.readOnly
    }
    if (effects.length > 0) {
      view.dispatch({ effects })
    }
  }, [
    options.wordWrap,
    options.fontSize,
    options.indentUnit,
    options.extraExtensions,
    options.readOnly
  ])
  const attach = useCallback((element: HTMLDivElement | null) => {
    hostRef.current = element
  }, [])
  const getView = useCallback(() => viewRef.current, [])
  return { attach, getView }
}

export { BASE_FONT_SIZE }
