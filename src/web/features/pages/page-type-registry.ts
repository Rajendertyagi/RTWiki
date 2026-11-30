import type { PageType } from '@rtwiki/shared/contracts/pages'
import type { ComponentType, LazyExoticComponent } from 'react'
import { lazy } from 'react'
import type { UI_TEXT } from '../../config/index.js'
import {
  codePlainText,
  emptyPlainText,
  filePlainText,
  htmlPlainText,
  markdownPlainText,
  renderPlainText,
  richPlainText
} from './page-plain-text.js'

/**
 * Frontend metadata for every page type, exhaustive against the shared
 * {@link PageType} union. This is deliberately small: it answers "which label,
 * which icon class, which editor module, which static flags, which text
 * extractor" and nothing else.
 *
 * It does NOT own editor commands or capability state (`capabilities.ts` does),
 * server/database operations, conversion pipelines, attachment lifecycle, or
 * render-sandbox permissions. Those stay in their own layers. Adding a page type
 * is one entry here plus the enumerated server branches — not a new subsystem.
 */

/** Semantic icon class; each surface maps this key to its own Tabler component. */
export type PageTypeIconKey =
  | 'document'
  | 'html'
  | 'markdown'
  | 'diagram'
  | 'code'
  | 'file'
  | 'render'

/**
 * A lazily loaded editor/workspace component.
 *
 * Props are intentionally not modelled here: each editor has a different
 * composition, and `PageWorkspace` keeps that feature-specific composition
 * rather than forcing every editor into one generic shape. `ComponentType<never>`
 * is the widest component type that still accepts any concrete props.
 */
// React's `LazyExoticComponent<T>` constrains T to `ComponentType<any>`. The
// `any` is intentional and erased here: each editor has a different, concrete
// props shape and PageWorkspace composes those itself; the registry only needs
// to hold the module reference, not call it generically.
// biome-ignore lint/suspicious/noExplicitAny: React's LazyExoticComponent constrains T to ComponentType<any>; concrete editor props are intentionally erased because each editor has a different shape and PageWorkspace composes them itself.
export type PageTypeEditor = LazyExoticComponent<ComponentType<any>>

export interface PageTypeMetadata {
  /** Stable id — the shared `PageType` value itself. */
  readonly id: PageType
  /** Key into the one UI text dictionary; `pageTypeLabel` reads this. */
  readonly labelKey: keyof typeof UI_TEXT
  /** Semantic icon class, mapped to a component by each consuming surface. */
  readonly iconKey: PageTypeIconKey
  /** Lazily loaded editor, or null while the type has no editor yet. */
  readonly editor: PageTypeEditor | null
  /** Whether the status bar shows word/character counts for this type. */
  readonly supportsWordCount: boolean
  /** Whether the tree shows virtual source subfiles under this type. */
  readonly hasSubfiles: boolean
  /** Whether the context menu offers "create child" for this type. */
  readonly supportsCreateChild: boolean
  /** Type-specific plain-text reduction used by cards, status bar and previews. */
  readonly extractPlainText: (content: string) => string
}

// Heavy editors stay in their own chunks. These are the same lazy modules
// PageWorkspace used before the registry existed; defining them once here keeps
// the chunk boundaries and the registry's `editor` field in agreement.
export const RichEditorWorkspace = lazy(() =>
  import('../rich-editor/rich-editor.js').then((m) => ({ default: m.RichEditor }))
)
export const HtmlEditorWorkspace = lazy(() => import('../html-editor/html-editor.js'))
export const MermaidPageWorkspace = lazy(() => import('../visual-pages/mermaid-workspace.js'))
export const MarkdownPageWorkspace = lazy(() => import('../markdown/markdown-workspace.js'))
export const CodeNoteWorkspace = lazy(() => import('../code/code-note-workspace.js'))
export const FileNoteWorkspace = lazy(() => import('../file-note/file-note-workspace.js'))
export const RenderNoteWorkspace = lazy(() => import('../render-note/render-note-workspace.js'))

export const PAGE_TYPE_REGISTRY: Readonly<Record<PageType, PageTypeMetadata>> = {
  rich: {
    id: 'rich',
    labelKey: 'richNote',
    iconKey: 'document',
    editor: RichEditorWorkspace,
    supportsWordCount: true,
    hasSubfiles: false,
    supportsCreateChild: true,
    extractPlainText: richPlainText
  },
  html: {
    id: 'html',
    labelKey: 'htmlPage',
    iconKey: 'html',
    editor: HtmlEditorWorkspace,
    supportsWordCount: true,
    hasSubfiles: false,
    supportsCreateChild: true,
    extractPlainText: htmlPlainText
  },
  diagram: {
    id: 'diagram',
    labelKey: 'diagramPage',
    iconKey: 'diagram',
    editor: MermaidPageWorkspace,
    supportsWordCount: false,
    hasSubfiles: false,
    supportsCreateChild: true,
    extractPlainText: emptyPlainText
  },
  markdown: {
    id: 'markdown',
    labelKey: 'markdownNote',
    iconKey: 'markdown',
    editor: MarkdownPageWorkspace,
    supportsWordCount: true,
    hasSubfiles: false,
    supportsCreateChild: true,
    extractPlainText: markdownPlainText
  },
  code: {
    id: 'code',
    labelKey: 'codeNote',
    iconKey: 'code',
    editor: CodeNoteWorkspace,
    supportsWordCount: false,
    hasSubfiles: false,
    supportsCreateChild: false,
    extractPlainText: codePlainText
  },
  file: {
    id: 'file',
    labelKey: 'fileNote',
    iconKey: 'file',
    editor: FileNoteWorkspace,
    supportsWordCount: false,
    hasSubfiles: false,
    supportsCreateChild: false,
    extractPlainText: filePlainText
  },
  render: {
    id: 'render',
    labelKey: 'renderNote',
    iconKey: 'render',
    editor: RenderNoteWorkspace,
    supportsWordCount: false,
    hasSubfiles: false,
    supportsCreateChild: false,
    extractPlainText: renderPlainText
  }
}

/** True when a real editor is implemented for the type. */
export function hasEditor(pageType: PageType): boolean {
  return PAGE_TYPE_REGISTRY[pageType].editor !== null
}
