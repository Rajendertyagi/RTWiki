import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page } from '../src/shared/contracts/pages.js'
import {
  PageTreeHost,
  type PageTreeHostCallbacks,
  type PageTreeHostOptions
} from '../src/web/features/sidebar/wb-tree-host.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Sidebar native filter (Phase 5): filtering happens in place via
 * Wunderbaum's `filterNodes` (`host.setFilter`), never by pre-filtering the
 * page list or reloading. Ancestors of matches auto-expand, non-matches are
 * hidden, clearing restores the pre-filter expansion, filter-forced
 * expansion is never persisted, a reload under an active filter re-applies
 * it instead of blanking the tree (B2), and applying a filter clears the
 * selection (Q2).
 *
 * Uses the shared jsdom. Wunderbaum needs a few browser globals that jsdom does
 * not always provide; shims are installed only when missing and restored after.
 */

const globals = globalThis as unknown as Record<string, unknown>
const realResizeObserver = globals.ResizeObserver
const realRequestAnimationFrame = globals.requestAnimationFrame
const realCancelAnimationFrame = globals.cancelAnimationFrame
const realCSS = globals.CSS

const now = new Date().toISOString()

function page(id: string, title: string, parentId: string | null, position = 0): Page {
  return {
    id,
    title,
    content: '',
    preview: '',
    pageType: 'rich',
    parentId,
    position,
    createdAt: now,
    updatedAt: now,
    deletedAt: null,
    version: 1,
    icon: null,
    color: null,
    isTemplate: false,
    isSnippet: false
  }
}

const PAGES: Page[] = [
  page('root', 'Root', null, 0),
  page('parent', 'Parent', 'root', 0),
  page('child', 'Child Target', 'parent', 0),
  page('sibling', 'Sibling', 'root', 1)
]

function noop(): void {}

function makeCallbacks(overrides: Partial<PageTreeHostCallbacks> = {}): PageTreeHostCallbacks {
  return {
    onOpenPage: noop,
    onCreateChild: noop,
    onDropMove: noop,
    onContextMenu: noop,
    onRenameCommit: noop,
    ...overrides
  }
}

function hostOptions(
  pages: Page[],
  callbacks: PageTreeHostCallbacks = makeCallbacks()
): PageTreeHostOptions {
  return {
    pages,
    activePageId: null,
    untitledLabel: 'Untitled',
    isSelfOrDescendant: () => false,
    callbacks
  }
}

async function settle(): Promise<void> {
  await new Promise<void>((resolve) => setTimeout(resolve, 30))
}

async function mountHost(
  container: HTMLElement,
  pages: Page[],
  callbacks: PageTreeHostCallbacks = makeCallbacks()
): Promise<PageTreeHost> {
  const host = new PageTreeHost()
  host.mount(container, hostOptions(pages, callbacks))
  await settle()
  return host
}

describe('PageTreeHost native filter (setFilter)', () => {
  let dom: ReturnType<typeof sharedDom>
  let container: HTMLElement

  beforeAll(() => {
    dom = sharedDom()
    if (typeof globals.ResizeObserver !== 'function') {
      globals.ResizeObserver = class {
        observe(): void {}
        unobserve(): void {}
        disconnect(): void {}
      }
    }
    if (typeof globals.requestAnimationFrame !== 'function') {
      globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
        setTimeout(() => cb(Date.now()), 0) as unknown as number
    }
    if (typeof globals.cancelAnimationFrame !== 'function') {
      globals.cancelAnimationFrame = (id: number): void => clearTimeout(id)
    }
    if (typeof (globals.CSS as { escape?: unknown } | undefined)?.escape !== 'function') {
      const cssFromWindow = (dom.window as unknown as { CSS?: { escape?: (v: string) => string } })
        .CSS
      globals.CSS = {
        escape:
          typeof cssFromWindow?.escape === 'function'
            ? cssFromWindow.escape.bind(cssFromWindow)
            : (value: string): string => value.replace(/[^a-zA-Z0-9_-]/g, (ch) => `\\${ch}`)
      }
    }
    container = dom.window.document.createElement('div')
    dom.window.document.body.appendChild(container)
  })

  afterAll(() => {
    container.remove()
    globals.ResizeObserver = realResizeObserver
    globals.requestAnimationFrame = realRequestAnimationFrame
    globals.cancelAnimationFrame = realCancelAnimationFrame
    globals.CSS = realCSS
  })

  it('auto-expands ancestors of a match and hides non-matches in place', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()
      expect(tree?.findKey('root')?.isExpanded()).toBe(false)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(false)

      host.setFilter('Child Target')
      await settle()

      expect(tree?.isFilterActive()).toBe(true)
      expect(tree?.countMatches()).toBe(1)
      expect(tree?.findKey('root')?.isExpanded()).toBe(true)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(true)
      expect(tree?.findKey('child')?.isVisible()).toBe(true)
      // Hide mode: the unrelated sibling branch is filtered out.
      expect(tree?.findKey('sibling')?.isVisible()).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('restores pre-filter expansion when the filter is cleared', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()
      // Expand only root before filtering; parent stays collapsed.
      tree?.findKey('root')?.setExpanded(true)
      await settle()
      expect(tree?.findKey('parent')?.isExpanded()).toBe(false)

      host.setFilter('Child Target')
      await settle()
      expect(tree?.findKey('parent')?.isExpanded()).toBe(true)

      host.setFilter('')
      await settle()
      expect(tree?.isFilterActive()).toBe(false)
      expect(tree?.findKey('root')?.isExpanded()).toBe(true)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(false)
      expect(tree?.findKey('sibling')?.isVisible()).toBe(true)
    } finally {
      host.destroy()
    }
  })

  it('does not persist filter-forced expansion (F1)', async () => {
    const expandedChanges: Array<ReadonlySet<string>> = []
    const callbacks = makeCallbacks({
      onExpandedChange: (ids) => expandedChanges.push(new Set(ids))
    })
    const host = await mountHost(container, PAGES, callbacks)
    try {
      const tree = host.getInstance()
      expandedChanges.length = 0

      tree?.findKey('root')?.setExpanded(true)
      await settle()
      expect(expandedChanges.length).toBeGreaterThan(0)
      const beforeFilter = expandedChanges[expandedChanges.length - 1]
      expect(beforeFilter?.has('root')).toBe(true)
      expect(beforeFilter?.has('parent')).toBe(false)
      expandedChanges.length = 0

      // Filtering force-expands parent; that shape must never be persisted.
      host.setFilter('Child Target')
      await settle()
      expect(tree?.findKey('parent')?.isExpanded()).toBe(true)
      expect(expandedChanges.some((ids) => ids.has('parent'))).toBe(false)

      // Clearing collapses it again (library clear, noEvents) — still not
      // persisted, and the tree is back to the pre-filter shape.
      host.setFilter('')
      await settle()
      expect(tree?.findKey('parent')?.isExpanded()).toBe(false)
      expect(expandedChanges.some((ids) => ids.has('parent'))).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('re-applies the filter after a reload instead of blanking the tree (B2)', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()
      tree?.findKey('root')?.setExpanded(true)
      await settle()

      host.setFilter('Child')
      await settle()
      expect(tree?.findKey('child')?.isVisible()).toBe(true)

      // Rename reload: same ids, fresh array/objects, title still matches.
      const renamed = PAGES.map((p) =>
        p.id === 'child' ? { ...p, title: 'Child Renamed' } : { ...p }
      )
      host.reload(hostOptions(renamed))
      await settle()

      expect(tree?.isFilterActive()).toBe(true)
      expect(tree?.countMatches()).toBe(1)
      expect(tree?.findKey('child')?.isVisible()).toBe(true)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(true)
      expect(tree?.findKey('sibling')?.isVisible()).toBe(false)

      // Clearing after the reload still restores the pre-filter shape:
      // the reload seeded from the snapshot, so the library could mark
      // (and collapse) its auto-expanded nodes again.
      host.setFilter('')
      await settle()
      expect(tree?.findKey('root')?.isExpanded()).toBe(true)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('keeps the pre-filter snapshot across a zero-result filter (F2)', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()
      tree?.findKey('root')?.setExpanded(true)
      await settle()

      host.setFilter('does-not-exist')
      await settle()
      expect(tree?.isFilterActive()).toBe(true)
      expect(tree?.countMatches()).toBe(0)

      host.setFilter('')
      await settle()
      expect(tree?.findKey('root')?.isExpanded()).toBe(true)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('clears the selection (and emits) before applying a filter (Q2)', async () => {
    const selectionChanges: string[][] = []
    const callbacks = makeCallbacks({
      onSelectionChange: (ids) => selectionChanges.push([...ids])
    })
    const host = await mountHost(container, PAGES, callbacks)
    try {
      const tree = host.getInstance()
      tree?.findKey('child')?.setSelected(true)
      await settle()
      expect(host.getSelectedIds()).toEqual(['child'])

      host.setFilter('Child Target')
      await settle()
      expect(host.getSelectedIds()).toEqual([])
      expect(selectionChanges[selectionChanges.length - 1]).toEqual([])
    } finally {
      host.destroy()
    }
  })

  it('trims the filter text and treats whitespace-only as clear', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()
      // Root expanded pre-filter, so the sibling is visible again after clear.
      tree?.findKey('root')?.setExpanded(true)
      await settle()

      host.setFilter('  Child  ')
      await settle()
      expect(tree?.isFilterActive()).toBe(true)
      expect(tree?.findKey('child')?.isVisible()).toBe(true)

      host.setFilter('   ')
      await settle()
      expect(tree?.isFilterActive()).toBe(false)
      expect(tree?.findKey('sibling')?.isVisible()).toBe(true)
    } finally {
      host.destroy()
    }
  })

  it('dim mode keeps non-matching rows visible instead of hiding them', async () => {
    const host = new PageTreeHost()
    host.mount(container, { ...hostOptions(PAGES), filterMode: 'dim' })
    await settle()
    try {
      const tree = host.getInstance()
      // Root expanded pre-filter, so the sibling is visible again after clear.
      tree?.findKey('root')?.setExpanded(true)
      await settle()
      host.setFilter('Child Target')
      await settle()

      expect(tree?.isFilterActive()).toBe(true)
      expect(tree?.countMatches()).toBe(1)
      expect(tree?.findKey('child')?.isVisible()).toBe(true)
      // Dim (unlike the default hide mode above): the unrelated sibling
      // branch stays visible, greyed by the library's dim styling.
      expect(tree?.findKey('sibling')?.isVisible()).toBe(true)
      expect(tree?.findKey('parent')?.isExpanded()).toBe(true)

      host.setFilter('')
      await settle()
      expect(tree?.isFilterActive()).toBe(false)
      expect(tree?.findKey('sibling')?.isVisible()).toBe(true)
    } finally {
      host.destroy()
    }
  })

  it('prunes a selection the re-applied filter hides after a reload', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()

      host.setFilter('Child')
      await settle()
      expect(tree?.findKey('child')?.isVisible()).toBe(true)

      // Select the matching child while the filter is active, then a
      // reload renames it away from the filter text: the reload restores
      // the selection by id, re-applies the filter, and must prune the
      // now-hidden id so Trash can never act on an invisible row.
      tree?.findKey('child')?.setSelected(true)
      await settle()
      expect(host.getSelectedIds()).toEqual(['child'])

      const renamed = PAGES.map((p) =>
        p.id === 'child' ? { ...p, title: 'Renamed Away' } : { ...p }
      )
      host.reload(hostOptions(renamed))
      await settle()

      expect(tree?.findKey('child')?.isVisible()).toBe(false)
      expect(host.getSelectedIds()).toEqual([])
    } finally {
      host.destroy()
    }
  })

  it('changing the filter text re-hides previous matches', async () => {
    const host = await mountHost(container, PAGES)
    try {
      const tree = host.getInstance()

      host.setFilter('Child Target')
      await settle()
      expect(tree?.findKey('child')?.isVisible()).toBe(true)
      expect(tree?.findKey('sibling')?.isVisible()).toBe(false)

      host.setFilter('Sibling')
      await settle()
      expect(tree?.findKey('sibling')?.isVisible()).toBe(true)
      expect(tree?.findKey('child')?.isVisible()).toBe(false)
    } finally {
      host.destroy()
    }
  })
})
