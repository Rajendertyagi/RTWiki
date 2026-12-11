import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import type { Page } from '../src/shared/contracts/pages.js'
import { PageTreeHost } from '../src/web/features/sidebar/wb-tree-host.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Sidebar filter expansion (B1): when a local filter is active, ancestors of
 * matching descendants must be force-expanded so matches are immediately
 * visible. Clearing the filter restores the pre-filter expansion state.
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

async function settle(): Promise<void> {
  await new Promise<void>((resolve) => setTimeout(resolve, 20))
}

async function mountHost(
  container: HTMLElement,
  pages: Page[],
  filterExpandedIds?: ReadonlySet<string>
): Promise<PageTreeHost> {
  const host = new PageTreeHost()
  host.mount(container, {
    pages,
    activePageId: null,
    untitledLabel: 'Untitled',
    isSelfOrDescendant: () => false,
    callbacks: {
      onOpenPage: noop,
      onDropMove: noop,
      onContextMenu: noop,
      onRenameCommit: noop
    },
    filterExpandedIds
  })
  await settle()
  return host
}

describe('PageTreeHost filter expansion', () => {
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

  it('force-expands ancestors of a matching deep child while filter is active', async () => {
    const host = await mountHost(container, PAGES)
    try {
      // Initially collapsed.
      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(false)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(false)

      host.reload({
        pages: PAGES.filter((p) => p.id !== 'sibling'),
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: new Set(['root', 'parent'])
      })
      await settle()

      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('child')).toBeTruthy()
    } finally {
      host.destroy()
    }
  })

  it('restores pre-filter expansion when filter is cleared', async () => {
    const host = await mountHost(container, PAGES)
    try {
      // Expand only root before filtering; parent stays collapsed.
      host.getInstance()?.findKey('root')?.setExpanded(true)
      await settle()
      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(false)

      // Activate filter: forces root and parent open.
      host.reload({
        pages: PAGES.filter((p) => p.id !== 'sibling'),
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: new Set(['root', 'parent'])
      })
      await settle()
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(true)

      // Clear filter: restore pre-filter expansion.
      host.reload({
        pages: PAGES,
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: undefined
      })
      await settle()

      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('does not persist filter-forced expansion, but persists restored state on clear (F1)', async () => {
    const expandedChanges: Array<ReadonlySet<string>> = []
    const host = new PageTreeHost()
    host.mount(container, {
      pages: PAGES,
      activePageId: null,
      untitledLabel: 'Untitled',
      isSelfOrDescendant: () => false,
      callbacks: {
        onOpenPage: noop,
        onDropMove: noop,
        onContextMenu: noop,
        onRenameCommit: noop,
        onExpandedChange: (ids) => expandedChanges.push(new Set(ids))
      }
    })
    await settle()
    try {
      expandedChanges.length = 0

      // Expand only root before filtering.
      host.getInstance()?.findKey('root')?.setExpanded(true)
      await settle()
      expect(expandedChanges.length).toBeGreaterThan(0)
      const beforeFilter = expandedChanges[expandedChanges.length - 1]
      expect(beforeFilter.has('root')).toBe(true)
      expect(beforeFilter.has('parent')).toBe(false)
      expandedChanges.length = 0

      // Activate filter: forces parent open. This must NOT be persisted.
      host.reload({
        pages: PAGES.filter((p) => p.id !== 'sibling'),
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop,
          onExpandedChange: (ids) => expandedChanges.push(new Set(ids))
        },
        filterExpandedIds: new Set(['root', 'parent'])
      })
      await settle()
      expect(expandedChanges.length).toBe(0)

      // Clear filter: restored pre-filter shape should be persisted.
      host.reload({
        pages: PAGES,
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop,
          onExpandedChange: (ids) => expandedChanges.push(new Set(ids))
        },
        filterExpandedIds: undefined
      })
      await settle()
      expect(expandedChanges.length).toBeGreaterThan(0)
      const restored = expandedChanges[expandedChanges.length - 1]
      expect(restored.has('root')).toBe(true)
      expect(restored.has('parent')).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('does not accumulate forced expansions across filter-text changes (F3)', async () => {
    const host = await mountHost(container, PAGES)
    try {
      // Activate filter forcing root+parent.
      host.reload({
        pages: PAGES.filter((p) => p.id !== 'sibling'),
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: new Set(['root', 'parent'])
      })
      await settle()
      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(true)

      // Change filter so only root is a forced ancestor; parent should no longer
      // be forced open (it was not expanded in the pre-filter snapshot).
      host.reload({
        pages: PAGES.filter((p) => p.id === 'root' || p.id === 'parent'),
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: new Set(['root'])
      })
      await settle()
      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(false)
    } finally {
      host.destroy()
    }
  })

  it('keeps pre-filter snapshot across zero-result filter reloads (F2)', async () => {
    const host = await mountHost(container, PAGES)
    try {
      host.getInstance()?.findKey('root')?.setExpanded(true)
      await settle()
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(false)

      // Filter to no visible pages (empty list) but filter still active.
      host.reload({
        pages: [],
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: new Set<string>()
      })
      await settle()

      // Clear filter: pre-filter expansion must be restored.
      host.reload({
        pages: PAGES,
        activePageId: null,
        untitledLabel: 'Untitled',
        isSelfOrDescendant: () => false,
        callbacks: {
          onOpenPage: noop,
          onDropMove: noop,
          onContextMenu: noop,
          onRenameCommit: noop
        },
        filterExpandedIds: undefined
      })
      await settle()

      expect(host.getInstance()?.findKey('root')?.isExpanded()).toBe(true)
      expect(host.getInstance()?.findKey('parent')?.isExpanded()).toBe(false)
    } finally {
      host.destroy()
    }
  })
})
