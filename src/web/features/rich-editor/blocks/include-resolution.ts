import type { PageType } from '@rtwiki/shared/contracts/pages'
import {
  codePlainText,
  emptyPlainText,
  filePlainText,
  htmlPlainText,
  markdownPlainText,
  richPlainText
} from '../../pages/page-plain-text.js'

/**
 * Pure resolution for the read-only Include block.
 *
 * An include stores only the target page ID. This module turns that ID into a
 * safe, read-only preview using the same plain-text reductions the cards and
 * status bar use — it never builds an editor, never runs page JavaScript and
 * never copies rendered content back into the host page. Keeping the whole
 * decision here (with no React) makes the cycle, depth, missing-target and
 * file-policy guards directly testable.
 */

/** Maximum number of include hops followed while building a preview. */
export const MAX_INCLUDE_DEPTH = 4 as const

/** The minimum data an include target needs. `content` is canonical stored JSON. */
export interface IncludePage {
  id: string
  title: string
  pageType: PageType
  /** Canonical stored content, or `undefined` when only a PageSummary is loaded. */
  content?: string
  /** Async document hydration state when loaded via TanStack Query. */
  loadState?: 'ready' | 'loading' | 'error'
  /** A trashed page is not includable; absent means living. */
  deletedAt?: string | null
}

export type IncludePreviewKind =
  | 'rich'
  | 'html'
  | 'markdown'
  | 'code'
  | 'file'
  | 'diagram'
  | 'render'

export interface IncludePreview {
  /** Safe, read-only text. HTML is tag-stripped; no script is ever executed. */
  text: string
  kind: IncludePreviewKind
}

export type IncludeResolution =
  | { kind: 'ok'; page: IncludePage; preview: IncludePreview }
  | { kind: 'loading' }
  | { kind: 'error' }
  | { kind: 'missing' }
  | { kind: 'cycle' }
  | { kind: 'too-deep' }
  | { kind: 'excluded' }

export interface IncludeResolutionOptions {
  /** Page IDs already on the include chain, host first. */
  ancestorIds: readonly string[]
  /** 1 for a top-level include; incremented for each nested include. */
  depth: number
}

interface BlockLike {
  type?: string
  props?: { targetId?: unknown }
  content?: unknown
  children?: unknown
}

/**
 * Collects `include` block target IDs from a canonical BlockNote document.
 * Bounded by the same depth cap the other block walkers use, so a hostile
 * document cannot make preview construction expensive.
 */
function nestedIncludeTargets(blocks: unknown, out: string[], depth: number): void {
  if (depth > 64 || !Array.isArray(blocks)) return
  for (const raw of blocks) {
    if (!raw || typeof raw !== 'object') continue
    const block = raw as BlockLike
    if (
      block.type === 'include' &&
      block.props !== undefined &&
      typeof block.props.targetId === 'string' &&
      block.props.targetId !== ''
    ) {
      out.push(block.props.targetId)
    }
    if (Array.isArray(block.content)) nestedIncludeTargets(block.content, out, depth + 1)
    if (Array.isArray(block.children)) nestedIncludeTargets(block.children, out, depth + 1)
  }
}

/**
 * Parses a canonical BlockNote JSON string and extracts nested `include` block
 * target IDs (bounded by the block walker depth cap).
 */
export function extractNestedIncludeTargets(content: string): string[] {
  let parsed: unknown = null
  try {
    parsed = JSON.parse(content)
  } catch {
    return []
  }
  const targets: string[] = []
  nestedIncludeTargets(parsed, targets, 0)
  return targets
}

/** Builds the safe preview for one resolved page, following nested includes. */
function previewForPage(
  page: IncludePage,
  pages: readonly IncludePage[],
  ancestorIds: readonly string[],
  depth: number
): IncludePreview {
  const content = page.content ?? ''
  switch (page.pageType) {
    case 'rich': {
      const base = richPlainText(content)
      const targets = extractNestedIncludeTargets(content)
      const extras: string[] = []
      for (const target of targets) {
        const nested = resolveInclude(target, pages, {
          ancestorIds: [...ancestorIds, page.id],
          depth: depth + 1
        })
        if (nested.kind === 'ok' && nested.preview.text !== '') {
          extras.push(nested.preview.text)
        }
      }
      return {
        text: [base, ...extras].filter((part) => part !== '').join(' '),
        kind: 'rich'
      }
    }
    case 'html':
      // htmlPlainText strips tags and scripts; the include never mounts the
      // sandboxed HTML preview, so no authored JS can run here.
      return { text: htmlPlainText(content), kind: 'html' }
    case 'markdown':
      return { text: markdownPlainText(content), kind: 'markdown' }
    case 'code':
      return { text: codePlainText(content), kind: 'code' }
    case 'file':
      return { text: filePlainText(content), kind: 'file' }
    case 'diagram':
      return { text: emptyPlainText(content), kind: 'diagram' }
    case 'render':
      // Active Render Notes are excluded before this point; kept exhaustive so
      // a future type cannot silently inherit another branch's renderer.
      return { text: '', kind: 'render' }
  }
}

/**
 * Resolves one include target into a guarded, read-only preview.
 *
 * Order matters: depth and cycle checks run before any lookup, so a circular
 * chain is reported as a cycle even if every target still exists, and a chain
 * deeper than the cap degrades to a clear state instead of recursing forever.
 */
export function resolveInclude(
  targetId: string,
  pages: readonly IncludePage[],
  options: IncludeResolutionOptions
): IncludeResolution {
  if (options.depth > MAX_INCLUDE_DEPTH) return { kind: 'too-deep' }
  if (options.ancestorIds.includes(targetId)) return { kind: 'cycle' }
  const page = pages.find(
    (candidate) => candidate.id === targetId && (candidate.deletedAt ?? null) === null
  )
  if (page === undefined) return { kind: 'missing' }
  // Active Render Notes are deliberately excluded from inclusion for now.
  if (page.pageType === 'render') return { kind: 'excluded' }
  if (page.loadState === 'error') return { kind: 'error' }
  if (page.loadState === 'loading' || page.content === undefined) return { kind: 'loading' }
  return {
    kind: 'ok',
    page,
    preview: previewForPage(page, pages, options.ancestorIds, options.depth)
  }
}
