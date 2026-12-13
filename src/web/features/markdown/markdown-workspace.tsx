import { markdownLanguage } from '@codemirror/lang-markdown'
import type { Command } from '@codemirror/view'
import { Button, Group, Text, useComputedColorScheme } from '@mantine/core'
import { parseMarkdownPageContent } from '@rtwiki/shared/schemas/markdown-content'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import {
  buildInternalLinkHref,
  isUuid,
  parseInternalLinkHref
} from '@rtwiki/shared/schemas/page-links'
import { IconEye, IconPencil } from '@tabler/icons-react'
// KaTeX's stylesheet, imported here so maths are styled on a **Markdown** page.
//
// `@blocknote/math-block` already imports this exact file, but only from the Rich
// Note's lazily-loaded chunk. A Markdown page never mounts the rich editor, so that
// chunk is never fetched and its CSS never arrives - measured: the full stylesheet
// (19 font references) lives in the lazy `rich-editor-*.css`, while the eagerly
// loaded `index-*.css` carried 9. Maths would have rendered with the correct DOM and
// no glyphs, which throws no error and looks merely wrong.
//
// This is the same file, not a second copy, so the CSS has one source. Verified after
// building rather than assumed; see the note in `markdown-workspace.module.css`.
/*
 * KaTeX's stylesheet.
 *
 * **Also imported from `main.tsx`, and that is deliberate.** Importing it only here
 * put it in the lazy `shiki-service-*.css` chunk once syntax highlighting existed —
 * because this module both imports the highlighter and imports this stylesheet, so
 * Vite grouped them. With the stylesheet absent, KaTeX's `.katex-mathml` subtree (the
 * screen-reader-only copy) rendered visibly, and every formula showed its
 * letter-by-letter glyphs beside the rendered maths. Measured on the running app.
 *
 * Keeping it here as well means this module is still correct when loaded outside the
 * app entry; a bare import of a plain `.css` is idempotent, so the two cannot
 * conflict.
 */
import 'katex/dist/katex.min.css'
import { Fragment, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { updatePage } from '../../services/pages-api.js'
import { RTWIKI_SCROLL } from '../../theme/registry.js'
import type { CodeColorScheme } from '../code/code-registry.js'
import { CodeEditor } from '../html-editor/code-editor.js'
import type {
  EditorStats,
  EditorStatus,
  UseCodeMirrorResult
} from '../html-editor/use-codemirror.js'
import {
  renderDiagramSvg,
  warmGraphvizWorker,
  warmPlantumlEngine
} from '../rich-editor/blocks/diagram-render.js'
import { renderMermaidSvg } from '../rich-editor/blocks/mermaid-render.js'
import { useAutosave } from '../rich-editor/use-autosave.js'
import type { LinkablePage } from '../rich-editor/wiki-link.js'
import { listTextSnippets } from '../snippets/snippet-sources.js'
import type { EditorCapabilities } from '../workspace/capabilities.js'
import {
  createMarkdownCapabilities,
  INLINE_DELIMITERS
} from '../workspace/codemirror-capabilities.js'
import { wrapSelection } from '../workspace/codemirror-markdown-actions.js'
import { useEditorPreferences } from '../workspace/editor-preferences.js'
import { RightSidebarRegion } from '../workspace/right-sidebar-region.js'
import type { StatusSaveState } from '../workspace/save-state.js'
import { isAutosaveDirty, mapAutosaveStatus } from '../workspace/save-state.js'
import { attachCodeHighlighting } from './markdown-code-highlight.js'
import { attachColumnDividers } from './markdown-columns-divider.js'
import { markdownCommentDecoration } from './markdown-comment-decoration.js'
import { fenceLanguageCompletion } from './markdown-fence-completion.js'
import {
  frontmatterByteLength,
  MAX_FRONTMATTER_BYTES,
  parseMarkdownFrontmatter,
  splitMarkdownFrontmatter
} from './markdown-frontmatter.js'
import { markdownImagePasteExtension } from './markdown-image-paste.js'
import {
  markdownSourceHasGraphvizFence,
  markdownSourceHasPlantumlFence
} from './markdown-mermaid.js'
import { attachMermaidDiagrams } from './markdown-mermaid-hydrate.js'
import { extractMarkdownOutline, MARKDOWN_HEADING_SELECTOR } from './markdown-outline.js'
import { createMarkdownOptions, renderMarkdownWithBuiltOptions } from './markdown-render.js'
import { snippetCompletionFactory } from './markdown-snippet-completion.js'
import {
  anchorageRatio,
  buildAnchors,
  findAnchorForOffset,
  MARKER_PROPERTY,
  MIN_ANCHORAGE_RATIO
} from './markdown-sync-scroll.js'
import { wikiLinkCompletionFactory } from './markdown-wiki-link-completion.js'
import classes from './markdown-workspace.module.css'
import './markdown-content.css'
/**
 * The `:::columns` stylesheet, imported for its side effect.
 *
 * A **plain** `.css` on purpose, and the import shape matters as much as the
 * file type. Measured with this repo's Vite: a bare `import './x.module.css'`
 * emits no CSS at all, while a bare import of a plain `.css` does — and a bare
 * `.module.css` import sitting alongside a class-map import of another module
 * contributes nothing, silently, with no build error. That is how this feature
 * shipped with correct markup, 1030 passing unit tests, and no stylesheet at all.
 *
 * The class names are global rather than hashed because the markup is produced
 * as a string by `renderMarkdown`; see the header of the stylesheet. Do not add
 * `:global(...)` to it: a plain stylesheet passes that syntax through to the
 * browser, where it matches nothing.
 */
import './markdown-columns.css'

/**
 * The ` ```mermaid ` diagram stylesheet, imported for its side effect, and
 * **after** the `:::columns` one deliberately.
 *
 * `tests/markdown-columns-styles.test.ts` discovers the column stylesheet by
 * reading the *first* bare `.css` import in this file, so putting this one ahead
 * of it would silently repoint that test at the wrong file. Both are plain
 * `.css` side-effect imports for the same measured reason; see the header of
 * `markdown-mermaid.css`.
 */
import './markdown-mermaid.css'

/*
 * Frontmatter property values (M7c1), formatted for the read-only panel.
 *
 * Values are **atomic text** (plan F3): no Markdown rendering inside a
 * value — `**bold**` displays literally. The one recognition a string
 * value gets is `[[<uuid>]]`, rendered as a link to that page (the same
 * canonical form the preview uses), because a property pointing at a note
 * is a reference, not prose. Everything else is scalar text: numbers and
 * booleans via `String`, dates as their ISO day, arrays comma-joined
 * scalar-wise, and nested values as JSON truncated to a readable length.
 * Nothing here writes back to the source or to page fields (C1 is
 * display-only; editable write-back is the later C2 phase).
 */
const PROPERTY_LINK_SEGMENT = /\[\[([0-9a-fA-F-]{36,})\]\]/g
const PROPERTY_JSON_MAX_LENGTH = 80

function truncatePropertyJson(value: unknown): string {
  let json: string
  try {
    json = JSON.stringify(value) ?? String(value)
  } catch {
    json = String(value)
  }
  return json.length > PROPERTY_JSON_MAX_LENGTH
    ? `${json.slice(0, PROPERTY_JSON_MAX_LENGTH)}…`
    : json
}

/**
 * A stable key for one segment of a formatted value: the segment's own
 * text plus how many times that text has already occurred in this value.
 * Segments are positional pieces of one immutable string, so content plus
 * occurrence is unique and stable across renders without using the array
 * index as a key.
 */
function nextSegmentKey(seen: Map<string, number>, base: string): string {
  const occurrence = seen.get(base) ?? 0
  seen.set(base, occurrence + 1)
  return `${base}#${occurrence}`
}

function renderPropertyString(
  text: string,
  resolvePageTitle: (id: string) => string | undefined,
  onOpenPage: ((pageId: string) => void) | undefined
): ReactNode {
  // `split` with a capture group interleaves text and captured ids:
  // even positions are literal text, odd positions are `[[…]]` candidates.
  // A candidate that is not a canonical uuid keeps its brackets as text.
  const seen = new Map<string, number>()
  return text.split(PROPERTY_LINK_SEGMENT).map((part, position) => {
    if (position % 2 === 1 && isUuid(part)) {
      return (
        <a
          key={nextSegmentKey(seen, `link:${part}`)}
          href={buildInternalLinkHref(part)}
          onClick={(event) => {
            event.preventDefault()
            onOpenPage?.(part)
          }}
        >
          {resolvePageTitle(part) ?? part}
        </a>
      )
    }
    const literal = position % 2 === 1 ? `[[${part}]]` : part
    return <Fragment key={nextSegmentKey(seen, `text:${literal}`)}>{literal}</Fragment>
  })
}

function formatPropertyScalar(
  value: unknown,
  resolvePageTitle: (id: string) => string | undefined,
  onOpenPage: ((pageId: string) => void) | undefined
): ReactNode {
  if (typeof value === 'string') return renderPropertyString(value, resolvePageTitle, onOpenPage)
  if (value instanceof Date) {
    return Number.isNaN(value.getTime()) ? String(value) : value.toISOString().slice(0, 10)
  }
  if (
    typeof value === 'number' ||
    typeof value === 'boolean' ||
    typeof value === 'bigint' ||
    value === null ||
    value === undefined
  ) {
    return String(value)
  }
  return truncatePropertyJson(value)
}

function isPropertyScalar(value: unknown): boolean {
  return (
    value === null ||
    value === undefined ||
    typeof value === 'string' ||
    typeof value === 'number' ||
    typeof value === 'boolean' ||
    typeof value === 'bigint' ||
    value instanceof Date
  )
}

function formatPropertyValue(
  value: unknown,
  resolvePageTitle: (id: string) => string | undefined,
  onOpenPage: ((pageId: string) => void) | undefined
): ReactNode {
  if (!Array.isArray(value)) return formatPropertyScalar(value, resolvePageTitle, onOpenPage)
  const seen = new Map<string, number>()
  const nodes: ReactNode[] = []
  value.forEach((item, index) => {
    if (index > 0) nodes.push(<Fragment key={nextSegmentKey(seen, 'sep:, ')}>, </Fragment>)
    const base = isPropertyScalar(item)
      ? `item:${String(item)}`
      : `item:${truncatePropertyJson(item)}`
    nodes.push(
      <Fragment key={nextSegmentKey(seen, base)}>
        {isPropertyScalar(item)
          ? formatPropertyScalar(item, resolvePageTitle, onOpenPage)
          : truncatePropertyJson(item)}
      </Fragment>
    )
  })
  return nodes
}

export interface MarkdownPageWorkspaceProps {
  pageId: string
  /**
   * Declared and deliberately not destructured: the title is rendered by
   * `EditorHeader` in the row above, not by the editor surface. It stays on the
   * interface because this workspace is handed the same prop set as every other
   * surface, and narrowing that per surface would be a second thing to keep in
   * step. The one consumer that did read it here — the `Export .md` button — was
   * removed from this row; the tree pane still offers that export and reads the
   * title there.
   */
  pageTitle: string
  storedContent: string
  createdDate?: string
  updatedDate?: string
  /** Per-page identity for the shared badge in the right sidebar. */
  icon?: NoteIcon | null
  color?: NoteColor | null
  onSaveContent?: (id: string, content: string) => Promise<boolean>
  onFlushRef?: (fn: (() => Promise<boolean>) | null) => void
  onSaveStateChange?: (state: {
    isDirty: boolean
    saveState: StatusSaveState
    error?: string | null
  }) => void
  onEditorStatusChange?: (status: EditorStatus) => void
  /**
   * Hands this page's editing capabilities to the workspace's shared toolbar row.
   *
   * Capabilities rather than a rendered node, which is the one deliberate
   * difference from `html-editor.tsx`'s `onToolbarReady`. That seam hands up JSX
   * because the HTML toolbar is popover-heavy and predates the model; handing up
   * capabilities instead means the toolbar row — not the editor — owns the shell,
   * the roving focus, the overflow and the disabled treatment, so a Markdown Note
   * cannot grow a second bar that behaves differently.
   *
   * Null whenever the editor is not mounted, so the row renders nothing rather
   * than a bar whose commands would throw.
   */
  onCapabilitiesReady?: (capabilities: EditorCapabilities | null) => void
  /**
   * Hands the Edit/Preview switch up to the shared toolbar row.
   *
   * A rendered node rather than capabilities, and deliberately so: a view switch
   * is not a formatting command, so putting it in the capability model would
   * force the toolbar to know that "edit" and "preview" are modes of an editor
   * rather than things a reader can format. The row's `trailing` slot exists for
   * exactly this kind of surface-owned control.
   *
   * It used to render as a row of its own, directly under the tab strip, which
   * put a second bar between the tabs and the real toolbar — measured at 6px of
   * gap, because the workspace's own `gap` was all that separated them.
   */
  onViewSwitchReady?: (node: ReactNode | null) => void
  /** Opens a page through the controller/tab flow, for the sidebar's backlinks. */
  onOpenPage?: (pageId: string) => void
  /**
   * Every living page, for `[[ ]]` note-link completion and for resolving a
   * `[[<page-id>]]` source reference to its current title in the preview.
   * The same list the rich surfaces receive; without it the Markdown editor
   * could neither offer links nor render their titles.
   */
  linkablePages: LinkablePage[]
}

/**
 * Dedicated full-page workspace for the Markdown page type.
 *
 * Opens in rendered Preview by default; the Edit/Preview switch reveals a
 * CodeMirror source editor whose draft is the real Markdown text (never a
 * second Rich Note). Autosave flows through the shared autosave controller, so
 * save state, flush-on-navigation and late-response guards behave exactly like
 * every other editor.
 */
export default function MarkdownPageWorkspace({
  pageId,
  storedContent,
  createdDate,
  updatedDate,
  icon,
  color,
  onSaveContent,
  onFlushRef,
  onSaveStateChange,
  onEditorStatusChange,
  onCapabilitiesReady,
  onViewSwitchReady,
  onOpenPage,
  linkablePages
}: MarkdownPageWorkspaceProps): JSX.Element {
  const parsed = parseMarkdownPageContent(storedContent)
  const committedSource = parsed.ok ? parsed.value.markdown : ''
  const parseFailed = !parsed.ok

  const [mode, setMode] = useState<'edit' | 'preview'>('preview')
  const [draft, setDraft] = useState(committedSource)

  /*
   * Frontmatter metadata for the read-only properties panel (M7c1).
   *
   * The cheap synchronous splitter runs first on every draft change: no
   * fence (or a block over the size cap) clears the panel without ever
   * importing a parser. Only a fenced, in-cap block reaches
   * `parseMarkdownFrontmatter`, which lazy-loads `yaml`/`smol-toml` by
   * dynamic import. The cancellation flag drops a stale result when the
   * draft moves on while a parse is in flight. A parse failure resolves
   * `null` — no panel, no throw; the renderer still consumes the block.
   * This workspace imports no diagnostics logger, so a failure is silent
   * here rather than adding a new logging call site for it.
   */
  const [metadata, setMetadata] = useState<{
    fence: 'yaml' | 'toml'
    data: Record<string, unknown>
  } | null>(null)
  useEffect(() => {
    const split = splitMarkdownFrontmatter(draft)
    if (!split || frontmatterByteLength(split.raw) > MAX_FRONTMATTER_BYTES) {
      setMetadata(null)
      return
    }
    let cancelled = false
    void parseMarkdownFrontmatter(draft).then((result) => {
      if (!cancelled) setMetadata(result)
    })
    return () => {
      cancelled = true
    }
  }, [draft])

  /*
   * The live CodeMirror view accessor, for the toolbar.
   *
   * A **ref holding a function**, not a view: the view does not exist until CodeMirror
   * mounts and is replaced if it remounts, so storing a view would capture a detached
   * one. This is the same seam `html-editor.tsx` uses for its own toolbar — the
   * `onViewAccessor` prop already exists on `CodeEditor` for exactly this purpose.
   */
  const getViewRef = useRef<UseCodeMirrorResult['getView'] | null>(null)

  /*
   * The capability record handed to the shared toolbar row.
   *
   * Built once, from the `getView` accessor, and *not* rebuilt when the caret
   * moves. The toolbar reads `capabilities.state()` itself, once per render, so
   * a caret movement updates the pressed and disabled marks without producing a
   * new object — which is what made the first attempt's bar visibly re-lay-out
   * on every keystroke.
   */
  const capabilities = useMemo(
    // `getViewRef.current` is the accessor itself, so it is *called* here to reach
    // the view. Calling it per read rather than storing its result is what makes a
    // remounted editor safe: a stored view would be the detached one.
    () => createMarkdownCapabilities(() => getViewRef.current?.() ?? null),
    []
  )

  /*
   * Formatting shortcuts for the Markdown source editor.
   *
   * Extra keys are first in the shared keymap (`use-codemirror.ts`), so `Mod-i`
   * here beats `defaultKeymap`'s `selectParentSyntax`; the Markdown language
   * keymap binds only Enter/Backspace, so nothing else competes for these keys.
   * Memoized with `[]` because M0's contract keys the keymap on array identity —
   * a fresh array per render would churn it. Delimiters come from
   * `INLINE_DELIMITERS`, the same map the toolbar reads, via the shared
   * `wrapSelection` helper.
   */
  const markdownExtraKeys = useMemo<Array<{ key: string; run: Command }>>(
    () => [
      {
        key: 'Mod-b',
        run: (view) => {
          wrapSelection(view, INLINE_DELIMITERS['mark.bold'])
          return true
        }
      },
      {
        key: 'Mod-i',
        run: (view) => {
          wrapSelection(view, INLINE_DELIMITERS['mark.italic'])
          return true
        }
      },
      {
        key: 'Mod-m',
        run: (view) => {
          wrapSelection(view, INLINE_DELIMITERS['insert.formula'])
          return true
        }
      },
      {
        key: 'Mod-Shift-x',
        run: (view) => {
          wrapSelection(view, INLINE_DELIMITERS['mark.strikethrough'], true)
          return true
        }
      }
    ],
    []
  )

  /*
   * The current linkable pages, mirrored into a ref for the completion source.
   *
   * The wiki-link source is built once inside the `[]`-memoized extension
   * array below, so it cannot close over the `linkablePages` prop without
   * freezing the first render's list. Reading through this ref instead keeps
   * the extension identity stable (M0 contract, plan invariant 1) while the
   * source always filters the current pages. The ref is seeded with the
   * first render's list and refreshed by effect whenever the prop changes.
   */
  const linkablePagesRef = useRef(linkablePages)
  useEffect(() => {
    linkablePagesRef.current = linkablePages
  }, [linkablePages])

  /*
   * Fence-language and note-link completion for the Markdown source editor.
   *
   * Registered on the shared `markdownLanguage` data facet, so they compose
   * with the editor's existing autocompletion. Memoized with `[]` because
   * M0's contract keys the extra-extensions compartment on array identity —
   * a fresh array per render would reconfigure on every render. The fence
   * source reads only the editor state it is handed; the wiki-link and
   * snippet sources read changing state (the page list) from
   * `linkablePagesRef` above, so neither needs the array to change. The
   * snippet source derives its options from that same ref via
   * `listTextSnippets` (Markdown snippets only, T2), so a snippet marked or
   * edited elsewhere is offered in its current form.
   *
   * Separate `data.of` entries, deliberately: CodeMirror reads every
   * `autocomplete` facet value as one source, but an *array* value is read
   * as a completion list (`completeFromList`), not as several sources — so
   * `[fenceSource, wikiSource]` in one entry would offer the functions
   * themselves as options.
   *
   * The image paste/drop extension (plan F5) joins them: its widget field
   * and DOM handlers are static and read no changing state, so the `[]`
   * identity contract holds for it exactly as for the completions.
   *
   * The `%%comment%%` dimming decoration (M7a) joins them for the same
   * reason: the ViewPlugin is static and recomputes from the view it is
   * handed, so the `[]` identity contract holds for it too.
   */
  const extraExtensions = useMemo(
    () => [
      markdownLanguage.data.of({ autocomplete: fenceLanguageCompletion }),
      markdownLanguage.data.of({
        autocomplete: wikiLinkCompletionFactory(() => linkablePagesRef.current)
      }),
      markdownLanguage.data.of({
        autocomplete: snippetCompletionFactory(() =>
          listTextSnippets(linkablePagesRef.current, 'markdown')
        )
      }),
      markdownImagePasteExtension,
      markdownCommentDecoration
    ],
    []
  )

  /*
   * Publishes the capabilities upward, and withdraws them on unmount.
   *
   * The withdrawal matters as much as the publish: the row outlives this
   * workspace when the reader switches tabs, and a row still holding a dead
   * record would render a full bar of controls whose commands act on a detached
   * view. An object is stored rather than a bare function for the reason
   * documented on `diagramActions` in `page-workspace.tsx` — a `setState` given a
   * function calls it as an updater.
   */
  /*
   * Publishes upward without withdrawing on identity change: the cleanup
   * nulls only on unmount. (The previous shape — cleanup nulling on every
   * dep change — flashed the skeleton row whenever the published value
   * changed identity, e.g. on a mode switch.)
   */
  useEffect(() => {
    onCapabilitiesReady?.(capabilities)
  }, [capabilities, onCapabilitiesReady])
  useEffect(() => () => onCapabilitiesReady?.(null), [onCapabilitiesReady])

  /*
   * The view switch, handed up to the same row.
   *
   * Built in an effect rather than inline in the JSX because the row stores what
   * it is given, and a fresh element on every render would re-publish on every
   * render — the churn the stable capability record above exists to avoid. `mode`
   * is a real dependency, so the row's copy does reflect the current mode.
   */
  useEffect(() => {
    onViewSwitchReady?.(
      <Button
        size="compact-xs"
        variant="subtle"
        leftSection={mode === 'preview' ? <IconPencil size={12} /> : <IconEye size={12} />}
        onClick={() => setMode(mode === 'preview' ? 'edit' : 'preview')}
        data-testid="markdown-view-toggle"
        aria-pressed={mode === 'edit'}
      >
        {mode === 'preview'
          ? UI_TEXT.markdownWorkspaceEditLabel
          : UI_TEXT.markdownWorkspacePreviewLabel}
      </Button>
    )
  }, [mode, onViewSwitchReady])
  useEffect(() => () => onViewSwitchReady?.(null), [onViewSwitchReady])
  const [stats, setStats] = useState<EditorStatus>({
    line: 1,
    column: 1,
    selectedChars: 0,
    formatError: null
  })

  // The reader's colour scheme, read the same way the editor's Diagram block
  // reads it. Mermaid bakes the theme into the SVG it emits, so this is a
  // **render input** and not something CSS can answer: the same diagram, drawn
  // twice, has two different documents.
  const colorScheme = useComputedColorScheme('light')

  // The same scheme, narrowed to what the code registry accepts. Written as a
  // variable rather than repeated at each call site so the two schemes the registry
  // carries are the only two this component can ask for.
  const codeColorScheme: CodeColorScheme = colorScheme === 'dark' ? 'dark' : 'light'

  const handleSave = async (pid: string, content: string): Promise<void> => {
    if (onSaveContent) {
      const ok = await onSaveContent(pid, content)
      if (!ok) throw new Error('Failed to save')
      return
    }
    await updatePage(pid, { content })
  }

  const { status, error, notifyEdit, flush } = useAutosave({
    pageId,
    onSave: handleSave
  })

  useEffect(() => {
    onSaveStateChange?.({
      isDirty: isAutosaveDirty(status),
      // Shared mapping. This workspace had its own `mapStatus`, which folded
      // `'dirty'` into `'clean'` - so a Markdown page reported "Saved" while the
      // edit was still pending, exactly as a Rich Note did.
      saveState: mapAutosaveStatus(status),
      error: status === 'error' ? error : null
    })
  }, [status, error, onSaveStateChange])

  useEffect(() => {
    onFlushRef?.(flush)
    return () => {
      onFlushRef?.(null)
    }
  }, [flush, onFlushRef])

  // Lift caret/selection to the global status bar.
  useEffect(() => {
    onEditorStatusChange?.({ ...stats, formatError: null })
  }, [stats, onEditorStatusChange])

  const updateMarkdown = (value: string): void => {
    setDraft(value)
    notifyEdit(JSON.stringify({ version: 1, markdown: value }))
  }

  /*
   * Title resolution for `[[<page-id>]]` note links in the preview.
   *
   * Stabilized with `useCallback` on `linkablePages` alone, and the options
   * object below is memoized on the resolver alone — never on `draft`, which
   * changes per keystroke and would rebuild the options (and re-render every
   * link) on every keypress (plan invariant 2). An id the list does not know
   * — never existed, or deleted and therefore absent — resolves to
   * `undefined`, which the renderer draws as the unresolved literal.
   *
   * The built extension set is memoized on the resolver alone, so a keystroke
   * (which changes only `draft`) reuses the same micromark configuration and
   * only the source string changes. `renderMarkdownWithBuiltOptions` takes that
   * opaque set; the resolver is captured inside it at build time.
   *
   * `resolvePageContent` is the `:::include` counterpart, built from the
   * same list on the same dependency: a Markdown page's stored envelope is
   * unwrapped to its source, and anything else — unknown, deleted, another
   * page type, or unparseable content — resolves to `undefined`, which the
   * renderer draws as the missing or unsupported placeholder. Because both
   * resolvers are rebuilt when `linkablePages` changes, editing a target
   * note re-renders the host embed without reopening it. `hostPageId` seeds
   * the include ancestor chain with this page, so a self-include is a cycle
   * immediately; `pageId` is stable for the life of this workspace mount
   * (the workspace is keyed by page id), so including it in the memo deps
   * costs nothing.
   */
  const resolvePageTitle = useCallback(
    (id: string): string | undefined => {
      const page = linkablePages.find((candidate) => candidate.id === id)
      return page && !page.deletedAt ? page.title : undefined
    },
    [linkablePages]
  )
  const resolvePageContent = useCallback(
    (id: string): string | undefined => {
      const page = linkablePages.find((candidate) => candidate.id === id)
      if (!page || page.deletedAt || page.pageType !== 'markdown') return undefined
      if (page.content === undefined) return undefined
      const parsed = parseMarkdownPageContent(page.content)
      return parsed.ok ? parsed.value.markdown : undefined
    },
    [linkablePages]
  )
  const markdownOptions = useMemo(
    () => createMarkdownOptions({ resolvePageTitle, resolvePageContent, hostPageId: pageId }),
    [resolvePageTitle, resolvePageContent, pageId]
  )

  const html = useMemo(
    () => renderMarkdownWithBuiltOptions(draft, markdownOptions),
    [draft, markdownOptions]
  )

  // The outline follows the draft, not the saved document, so it updates as the
  // reader types. It is built by the same lexer that renders the preview, so the
  // entry order and the heading order cannot drift apart.
  const outline = useMemo(() => extractMarkdownOutline(draft), [draft])

  // Preview element, so an outline click can scroll to the heading it names.
  const previewRef = useRef<HTMLDivElement | null>(null)
  // Set on click and consumed by the effect below. Navigation has to survive the
  // switch from Edit to Preview, where the target element does not exist yet.
  const [pendingHeading, setPendingHeading] = useState<string | null>(null)

  /*
   * One-way sync-scroll for the split Edit view (plan F4): source → preview
   * only, best-effort, no reverse sync.
   *
   * Anchors are recomputed from the live preview DOM and the live editor
   * document whenever the rendered HTML or the source changes (effect
   * below), and again inside the rAF-throttled cursor handler, because a
   * keystroke replaces the preview's children from scratch — an anchor
   * computed before that replacement points at detached nodes. Reading the
   * view through the existing `getViewRef` accessor seam (no new view ref)
   * keeps both reads on the current document. When fewer than half the
   * text-bearing blocks anchor, both the marker and the automatic scroll
   * are disabled for that document (see `markdown-sync-scroll.ts`).
   */
  const markedElementRef = useRef<Element | null>(null)
  const syncRafRef = useRef<number | null>(null)
  const modeRef = useRef(mode)
  useEffect(() => {
    modeRef.current = mode
  }, [mode])

  const clearCursorMarker = useCallback((): void => {
    const marked = markedElementRef.current as HTMLElement | null
    marked?.style?.removeProperty(MARKER_PROPERTY)
    markedElementRef.current = null
  }, [])

  const syncPreviewToCursor = useCallback((): void => {
    syncRafRef.current = null
    if (modeRef.current !== 'edit') return
    const view = getViewRef.current?.() ?? null
    const preview = previewRef.current
    if (!view || !preview) return
    const blocks = Array.from(preview.children).map((element) => ({
      element,
      text: element.textContent ?? ''
    }))
    const anchors = buildAnchors(blocks, view.state.doc.toString())
    if (anchorageRatio(blocks, anchors) < MIN_ANCHORAGE_RATIO) {
      clearCursorMarker()
      return
    }
    const anchor = findAnchorForOffset(anchors, view.state.selection.main.head)
    if (!anchor) {
      clearCursorMarker()
      return
    }
    const target = anchor.element as HTMLElement
    if (markedElementRef.current !== target) {
      clearCursorMarker()
      // Custom-property-only inline style (the inline-style gate's allowed
      // form); `markdown-content.css` consumes it with token/calc CSS.
      target.style?.setProperty(MARKER_PROPERTY, '1')
      markedElementRef.current = target
    }
    // `scrollIntoView` scrolls without moving focus, so the caret stays in
    // the source editor. `nearest` leaves an already-visible block alone.
    target.scrollIntoView({ block: 'nearest' })
  }, [clearCursorMarker])

  const scheduleSync = useCallback((): void => {
    if (syncRafRef.current !== null) return
    syncRafRef.current = requestAnimationFrame(() => {
      syncPreviewToCursor()
    })
  }, [syncPreviewToCursor])

  /*
   * Caret/selection stats from the editor, plus a sync-scroll schedule.
   *
   * `onStatsChange` already fires on every doc change and selection change
   * (`use-codemirror.ts`), so it is the existing seam for "the cursor
   * moved" — no new CodeMirror extension and no new view ref. The sync
   * itself is rAF-throttled inside `scheduleSync`.
   */
  const handleEditorStats = useCallback(
    (next: EditorStats): void => {
      setStats((prev) => ({ ...prev, ...next }))
      scheduleSync()
    },
    [scheduleSync]
  )

  // Recompute anchors when the rendered HTML or the source changes, and
  // disable the marker when the document falls below the anchorage floor.
  // Scheduling a sync here re-marks the new preview children after a
  // keystroke replaced them (the previously marked node is detached).
  // biome-ignore lint/correctness/useExhaustiveDependencies: `html` is a trigger, not a value read in the body — anchors must recompute when the rendered HTML changes; the body reads the live preview DOM.
  useEffect(() => {
    if (mode !== 'edit') {
      clearCursorMarker()
      return
    }
    const preview = previewRef.current
    if (!preview) return
    const blocks = Array.from(preview.children).map((element) => ({
      element,
      text: element.textContent ?? ''
    }))
    const anchors = buildAnchors(blocks, draft)
    if (anchorageRatio(blocks, anchors) < MIN_ANCHORAGE_RATIO) {
      clearCursorMarker()
      return
    }
    scheduleSync()
  }, [draft, html, mode, clearCursorMarker, scheduleSync])

  useEffect(
    () => () => {
      if (syncRafRef.current !== null) cancelAnimationFrame(syncRafRef.current)
      syncRafRef.current = null
      clearCursorMarker()
    },
    [clearCursorMarker]
  )

  const navigateToHeading = useCallback((blockId: string): void => {
    setMode('preview')
    setPendingHeading(blockId)
  }, [])

  /*
   * Makes a rendered `:::columns` divider draggable.
   *
   * Deliberately **not** a React child of the preview: the preview is a
   * `dangerouslySetInnerHTML` element whose contents are replaced from scratch,
   * so anything React-owned inside it would remount constantly. The preview
   * element itself is a stable container that `innerHTML` does not replace, so
   * the wiring lives on the container and is delegated.
   *
   * Keyed on `mode` alone, and that is deliberate rather than an oversight. This
   * effect owns exactly one thing: the *identity of the preview element*, which
   * `mode` changes and nothing else does. The wiring's other dependency — the
   * divider elements inside it — is owned by `attachColumnDividers` itself,
   * which watches the container for changes to its children.
   *
   * That split exists because the two signals are not interchangeable. Measured
   * in a browser: the framework replaced the preview's `innerHTML` **17 ms after**
   * this effect ran, with the row already present, and **no React dependency
   * changed** — `html` was byte-identical. An effect keyed on `html` therefore
   * does not re-run, the wiring keeps references to detached dividers, and every
   * `pointerdown` and `keydown` lookup misses: the listener still fires, still
   * gets the right event on the right target, still does not throw, and silently
   * does nothing. Drag and keyboard were dead on every page opened from the
   * sidebar, and worked only after an Edit → Preview round trip, which *does*
   * change `mode`. A `MutationObserver` on the container is the signal that
   * actually arrives.
   */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `mode` is a re-attach trigger, not a value read in the body — see the note above; the preview is visible in both modes now, so there is no mode guard to read.
  useEffect(() => {
    const preview = previewRef.current
    if (!preview) return
    return attachColumnDividers(preview)
  }, [mode])

  /*
   * Renders every ` ```mermaid ` fence in the preview.
   *
   * **The same shape as the divider wiring above, and for the same reasons**:
   * the preview's `innerHTML` is replaced from scratch whenever the rendered
   * Markdown changes, so nothing React owns may live inside it, and the signal
   * that the contents changed is a `MutationObserver` on the container rather
   * than a React dependency. `attachMermaidDiagrams` owns that observer.
   *
   * Measured for this effect, with the hydration module instrumented: the
   * framework writes the preview's children at 1105 ms, the first scan runs at
   * 1115 ms and does find the placeholder, and the framework writes the children
   * **again** at 1164 ms with new nodes. A render started by the first scan
   * therefore lands in a node nobody can see. With the observer removed, every
   * test in `tests/browser/markdown-mermaid.pwspec.ts` fails - not only the
   * re-rendering one.
   *
   * Keyed on `mode` **and** `colorScheme`, and both are load-bearing:
   *
   * - `mode` is the identity of the preview element, which only this changes.
   * - `colorScheme` is the render input. Mermaid's theme is baked into the SVG it
   *   emits, so a scheme change cannot be handled in CSS and has to be a
   *   re-render. The teardown aborts the renders in flight and the fresh attach
   *   re-renders every fence, which is also why `attachMermaidDiagrams` resets a
   *   placeholder to its pre-render state before starting.
   *
   * `renderMermaidSvg` is the editor's single renderer, passed in rather than
   * wrapped, so this feature cannot grow a second Mermaid configuration.
   */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `mode` is a re-attach trigger, not a value read in the body — see the note above; the preview is visible in both modes now, so there is no mode guard to read.
  useEffect(() => {
    const preview = previewRef.current
    if (!preview) return
    return attachMermaidDiagrams(preview, {
      pageId,
      theme: colorScheme === 'dark' ? 'dark' : 'default',
      render: renderMermaidSvg,
      renderDiagram: (language, source, opts) => renderDiagramSvg(language, source, opts)
    })
  }, [mode, colorScheme, pageId])

  /*
   * Warms the diagram engines during idle time when this page contains a
   * matching fence — the Graphviz worker for graphviz/dot/gv fences, the
   * PlantUML engine (import + Viz hand-over, no render) for plantuml/puml
   * fences — so the first real render is not a cold multi-MB load mid-read.
   * A cheap scan of the committed source at page load; no fences, no
   * warm-up (zero startup cost preserved), and failure is silent — the lazy
   * render path still applies. Keyed on `pageId` only: the scan reads the
   * source as loaded, and both warm-ups are at-most-once.
   */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `committedSource` is read once at page load by design — see the note above; re-scanning on every save would only re-schedule a no-op warm.
  useEffect(() => {
    const hasGraphvizFence = markdownSourceHasGraphvizFence(committedSource)
    const hasPlantumlFence = markdownSourceHasPlantumlFence(committedSource)
    if (!hasGraphvizFence && !hasPlantumlFence) return
    const warm = (): void => {
      if (hasGraphvizFence) warmGraphvizWorker()
      if (hasPlantumlFence) warmPlantumlEngine()
    }
    if (typeof requestIdleCallback === 'function') {
      const handle = requestIdleCallback(warm, { timeout: 2000 })
      return () => {
        cancelIdleCallback(handle)
      }
    }
    const timer = setTimeout(warm, 0)
    return () => {
      clearTimeout(timer)
    }
  }, [pageId])

  /*
   * Syntax-highlights every fenced code block in the preview.
   *
   * **The same shape as the two effects above, and for the same reasons.** The
   * preview's children are replaced from scratch on every edit, so nothing React
   * owns may live inside it, and the signal that they changed is a
   * `MutationObserver` on the container. `attachCodeHighlighting` owns it.
   *
   * Keyed on `mode` and `colorScheme`, both load-bearing:
   *
   * - `mode` is the identity of the preview element.
   * - `colorScheme` is a render input. Shiki bakes token colours into the HTML it
   *   emits, so a scheme change cannot be handled in CSS and needs a re-render —
   *   exactly as Mermaid's does, for the same reason.
   *
   * Shiki itself is reached through `src/web/features/code/shiki-service.ts`, which
   * shares one lazy instance with the Rich Editor. Nothing here imports an engine.
   */
  // biome-ignore lint/correctness/useExhaustiveDependencies: `mode` is a re-attach trigger, not a value read in the body — see the note above; the preview is visible in both modes now, so there is no mode guard to read.
  useEffect(() => {
    const preview = previewRef.current
    if (!preview) return
    return attachCodeHighlighting(preview, { colorScheme: codeColorScheme })
  }, [mode, codeColorScheme])

  useEffect(() => {
    if (pendingHeading === null) return
    // `blockId` is the heading's position in the lexer's output, which is the same
    // order the preview emits heading elements in.
    const index = Number(pendingHeading)
    const headings = previewRef.current?.querySelectorAll(MARKDOWN_HEADING_SELECTOR)
    const target = Number.isInteger(index) ? headings?.[index] : undefined
    target?.scrollIntoView({ block: 'start' })
    setPendingHeading(null)
    // Only `pendingHeading` is read here. Switching to Preview happens in the same
    // event as the click, so React batches both into one commit and the preview
    // element is already mounted by the time this effect runs. A stale index (the
    // outline is derived from the draft, which can change under the reader) simply
    // finds no element and does nothing.
  }, [pendingHeading])

  const editorPrefs = useEditorPreferences()

  if (parseFailed) {
    return (
      <div className={classes.root} data-testid="markdown-workspace">
        <Group justify="center" className={classes.parseError} role="alert">
          <Text size="sm" c="red">
            {UI_TEXT.richEditorLoadError}
          </Text>
        </Group>
      </div>
    )
  }

  return (
    <div className={classes.root} data-testid="markdown-workspace">
      {/*
       * Nothing is rendered above the document, deliberately. Both the formatting
       * bar and the Edit/Preview switch are published upward to the workspace's
       * shared toolbar row, so there is one bar per window rather than one per
       * surface.
       *
       * They used to render here, which put a row of their own between the tab
       * strip and the real toolbar — measured at 6px of gap, since the
       * workspace's own `gap` was all that separated them, and the row was
       * neither the tab strip nor the toolbar.
       */}
      {/*
       * The frontmatter properties panel (M7c1): read-only, in the root
       * column directly above `contentRow`, so it spans the document width
       * and never covers the right sidebar. Shown only when the parsed
       * block is a non-empty plain object; the source is never mutated and
       * no page field is written from it.
       */}
      {metadata !== null && Object.keys(metadata.data).length > 0 && (
        <section
          className={classes.propertiesPanel}
          data-testid="markdown-properties"
          aria-label={UI_TEXT.markdownPropertiesLabel}
        >
          <div className={classes.propertiesHeading}>{UI_TEXT.markdownPropertiesLabel}</div>
          <dl className={classes.propertiesList}>
            {Object.entries(metadata.data).map(([key, value]) => (
              <div className={classes.propertiesRow} key={key}>
                <dt className={classes.propertiesKey}>{key}</dt>
                <dd className={classes.propertiesValue}>
                  {formatPropertyValue(value, resolvePageTitle, onOpenPage)}
                </dd>
              </div>
            ))}
          </dl>
        </section>
      )}
      <div className={classes.contentRow}>
        {/*
         * The document area is a grid inside the row (plan F4): source and
         * preview side by side in Edit mode, preview alone in Preview mode.
         * Both panes stay mounted in both modes; the editor pane is hidden
         * by CSS class only in Preview, so its undo history, caret and
         * scroll survive the toggle and the formatting toolbar stays live
         * in both views — the same pattern the HTML and Render workspaces
         * use. Previously the editor unmounted in Preview, which left a
         * full toolbar whose commands acted on no view at all. The right
         * sidebar stays beside the grid, unchanged.
         */}
        <div className={`${classes.split} ${mode === 'preview' ? classes.splitPreviewOnly : ''}`}>
          <div
            className={`${classes.editorPane} ${mode === 'preview' ? classes.editorPaneHidden : ''}`}
          >
            <CodeEditor
              value={draft}
              onChange={updateMarkdown}
              language="markdown"
              label={UI_TEXT.markdownEditorLabel}
              extraKeys={markdownExtraKeys}
              extraExtensions={extraExtensions}
              wordWrap={editorPrefs.wordWrap}
              onStatsChange={handleEditorStats}
              onViewAccessor={(getView) => {
                getViewRef.current = getView
              }}
            />
          </div>
          {/* biome-ignore lint/a11y/noStaticElementInteractions: delegation only — the interactive elements are the real anchors inside the preview, which are natively focusable; this container is a document, not a control, so a role would be wrong */}
          {/* biome-ignore lint/a11y/useKeyWithClickEvents: keyboard activation needs no handler here — Enter on a focused inner anchor fires a click that bubbles to this delegation, which is the only path the handler serves */}
          <div
            ref={previewRef}
            // `RTWIKI_SCROLL` rather than a `ScrollArea` wrapper. The preview is the
            // scroll target for in-page navigation — `pendingHeading` calls
            // `scrollIntoView` on a heading inside it — and it is full of nested
            // one-axis scrollers (wide tables, code fences, diagrams) whose height has
            // to stay content-driven. Inserting a viewport around it would change
            // which element those nested strips and the heading jump scroll inside,
            // for no gain over restyling the element that already scrolls.
            className={`${classes.previewPane} ${RTWIKI_SCROLL}`}
            data-testid="markdown-rendered"
            // The scope hook `markdown-content.css` selects on. An attribute rather than
            // the `previewPane` class, because that class belongs to a CSS module and is
            // therefore emitted hashed (`._previewPane_1ndoc_42`) - a global stylesheet
            // selecting `.previewPane` matches nothing. See that file's header.
            data-rt-markdown-preview=""
            // Internal-link clicks are delegated here rather than left to the
            // browser: the preview is `dangerouslySetInnerHTML`, so its anchors
            // are not React children and no per-anchor handler can exist. Only
            // `#/page/<id>` anchors are intercepted — every other link keeps
            // its default behaviour. The id is read back through the shared
            // `parseInternalLinkHref`, the same parser stored rich links use.
            // A `[[<uuid>#slug]]` note link carries a heading fragment after
            // the page id (see the handler): same-page fragments scroll to
            // the named heading in this preview; cross-page fragments are
            // dropped and navigation lands on the target page.
            onClick={(event) => {
              const anchor = (event.target as HTMLElement | null)?.closest?.('a[href^="#/page/"]')
              if (!anchor) return
              const href = anchor.getAttribute('href')
              const parsed = href ? parseInternalLinkHref(href) : null
              if (!parsed) return
              // `parseInternalLinkHref` returns everything after `#/page/`,
              // heading fragment included — split the fragment off before
              // comparing page ids.
              const hashIndex = parsed.indexOf('#')
              const targetPageId = hashIndex === -1 ? parsed : parsed.slice(0, hashIndex)
              const rawSlug = hashIndex === -1 ? '' : parsed.slice(hashIndex + 1)
              // Only a slug in the heading-id charset can name a rendered
              // heading; anything else (an ordinary Markdown link that
              // merely starts with `#/page/`) falls through to plain page
              // navigation below.
              const slug = /^[A-Za-z0-9_-]+$/.test(rawSlug) ? rawSlug : ''
              if (slug && targetPageId === pageId) {
                event.preventDefault()
                // Attribute selector, not a bare `#slug`: the slug is
                // document data, and `[id="…"]` needs no selector escaping
                // for the id charset.
                previewRef.current
                  ?.querySelector(`[id="${slug}"]`)
                  ?.scrollIntoView({ block: 'start' })
                return
              }
              if (!targetPageId) return
              event.preventDefault()
              // Cross-page fragments are dropped: navigation lands on the
              // target page without scrolling to the named heading. The
              // target page's preview is not mounted yet at click time, so
              // there is nothing to scroll to — same-page fragments above
              // are the supported case.
              onOpenPage?.(targetPageId)
            }}
            // biome-ignore lint/security/noDangerouslySetInnerHtml: sanitized Markdown HTML via DOMPurify (micromark escapes raw HTML; strict allowlist on top)
            dangerouslySetInnerHTML={{ __html: html }}
          />
        </div>

        <RightSidebarRegion
          pageId={pageId}
          outline={outline}
          pageTypeLabel={UI_TEXT.markdownPage}
          pageType="markdown"
          icon={icon}
          color={color}
          createdDate={createdDate ?? ''}
          updatedDate={updatedDate ?? ''}
          onNavigateToHeading={navigateToHeading}
          onOpenPage={onOpenPage}
        />
      </div>
    </div>
  )
}
