import { afterAll, afterEach, beforeAll, describe, expect, it, mock } from 'bun:test'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import { QueryClient } from '@tanstack/react-query'
import { act, createElement, type ReactElement } from 'react'
import type { Root } from 'react-dom/client'
import type { PageTreeControllerHooks } from '../src/web/features/sidebar/page-tree.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Sidebar native filter (Phase 5 / React Arborist): filtering happens in place
 * via React Arborist's `searchTerm` + `searchMatch`, never by pre-filtering the
 * page list or refetching. Ancestors of matches auto-expand, non-matches are
 * hidden in `hide` mode or kept visible in `dim` mode, clearing restores the
 * pre-filter expansion, filter-forced expansion is never persisted, a refresh
 * under an active filter keeps the filter active, and hidden selections are
 * pruned so bulk actions never target invisible rows.
 */

let MantineProviderComp: typeof import('@mantine/core').MantineProvider
let QueryClientProviderComp: typeof import('@tanstack/react-query').QueryClientProvider
let PageTreeComp: typeof import('../src/web/features/sidebar/page-tree.js').PageTree
let createRootFn: typeof import('react-dom/client').createRoot

const now = '2026-01-01T00:00:00Z'

function summary(id: string, title: string, parentId: string | null, position = 0): PageSummary {
  return {
    id,
    title,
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
    isSnippet: false,
    backlinkCount: 0
  }
}

const PAGES: PageSummary[] = [
  summary('root', 'Root', null, 0),
  summary('parent', 'Parent', 'root', 0),
  summary('child', 'Child Target', 'parent', 0),
  summary('sibling', 'Sibling', 'root', 1)
]

function makeHooks(): PageTreeControllerHooks {
  return {
    onRename: mock(async () => true),
    onDuplicate: mock(() => {}),
    onDelete: mock(() => {}),
    onDeleteMany: mock(() => {}),
    onCreateChild: mock(() => {}),
    onMoveTo: mock(async () => true),
    onMoveRelative: mock(async () => true),
    onDropMove: mock(async () => true),
    onDropMoves: mock(async () => true)
  }
}

describe('PageTree native filter (React Arborist)', () => {
  const globals = globalThis as unknown as Record<string, unknown>
  const saved: Record<string, unknown> = {}
  const mounted: Array<{ root: Root; host: HTMLElement }> = []

  beforeAll(async () => {
    const dom = sharedDom()
    const win = dom.window as unknown as Record<string, unknown>
    for (const key of [
      'IS_REACT_ACT_ENVIRONMENT',
      'ResizeObserver',
      'requestAnimationFrame',
      'cancelAnimationFrame',
      'matchMedia',
      'getComputedStyle',
      'HTMLElement',
      'SVGElement',
      'Event',
      'MouseEvent',
      'KeyboardEvent',
      'FocusEvent',
      'navigator'
    ]) {
      saved[key] = globals[key]
    }
    globals.IS_REACT_ACT_ENVIRONMENT = true
    globals.HTMLElement = win.HTMLElement
    globals.SVGElement = win.SVGElement
    globals.Event = win.Event
    globals.MouseEvent = win.MouseEvent
    globals.KeyboardEvent = win.KeyboardEvent
    globals.FocusEvent = win.FocusEvent
    globals.navigator = win.navigator
    globals.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
    globals.matchMedia = () => ({
      matches: false,
      media: '',
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false
    })
    globals.ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
    globals.requestAnimationFrame = (cb: FrameRequestCallback): number =>
      setTimeout(() => cb(Date.now()), 0) as unknown as number
    globals.cancelAnimationFrame = (id: number): void => clearTimeout(id)

    const mantine = await import('@mantine/core')
    const rq = await import('@tanstack/react-query')
    const client = await import('react-dom/client')
    const pt = await import('../src/web/features/sidebar/page-tree.js')
    MantineProviderComp = mantine.MantineProvider
    QueryClientProviderComp = rq.QueryClientProvider
    createRootFn = client.createRoot
    PageTreeComp = pt.PageTree
  })

  afterEach(() => {
    for (const { root, host } of mounted.splice(0)) {
      act(() => {
        root.unmount()
      })
      host.remove()
    }
  })

  afterAll(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete globals[key]
      else globals[key] = value
    }
  })

  function renderTree(props: Parameters<typeof PageTreeComp>[0]): {
    host: HTMLElement
    rerender: (next: Parameters<typeof PageTreeComp>[0]) => void
  } {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const host = document.createElement('div')
    host.style.width = '300px'
    host.style.height = '400px'
    document.body.appendChild(host)
    const root = createRootFn(host)
    mounted.push({ root, host })
    const wrap = (p: Parameters<typeof PageTreeComp>[0]): ReactElement =>
      createElement(
        QueryClientProviderComp,
        { client: qc },
        createElement(MantineProviderComp, null, createElement(PageTreeComp, p))
      )
    act(() => {
      root.render(wrap(props))
    })
    return {
      host,
      rerender: (next) => {
        act(() => {
          root.render(wrap(next))
        })
      }
    }
  }

  function hasRow(host: HTMLElement, id: string): boolean {
    return host.querySelector(`[role="treeitem"][data-page-id="${id}"]`) !== null
  }

  it('auto-expands ancestors of a match and hides non-matches in place', () => {
    const hooks = makeHooks()
    const base = { pages: PAGES, activePageId: null, onOpen: () => {}, hooks }
    const { host, rerender } = renderTree(base)
    expect(hasRow(host, 'root')).toBe(true)
    expect(hasRow(host, 'parent')).toBe(false)
    expect(hasRow(host, 'child')).toBe(false)

    rerender({ ...base, filter: 'Child Target', filterMode: 'hide' })
    expect(hasRow(host, 'root')).toBe(true)
    expect(hasRow(host, 'parent')).toBe(true)
    expect(hasRow(host, 'child')).toBe(true)
    expect(hasRow(host, 'sibling')).toBe(false)
  })

  it('restores pre-filter expansion when the filter is cleared', () => {
    const hooks = makeHooks()
    const base = {
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root'])
    }
    const { host, rerender } = renderTree(base)
    expect(hasRow(host, 'parent')).toBe(true)
    expect(hasRow(host, 'child')).toBe(false)

    rerender({ ...base, filter: 'Child Target', filterMode: 'hide' })
    expect(hasRow(host, 'child')).toBe(true)

    rerender({ ...base, filter: '', filterMode: 'hide' })
    expect(hasRow(host, 'parent')).toBe(true)
    expect(hasRow(host, 'sibling')).toBe(true)
    expect(hasRow(host, 'child')).toBe(false)
  })

  it('does not persist filter-forced expansion (F1)', () => {
    const expandedChanges: Array<ReadonlySet<string>> = []
    const hooks = makeHooks()
    const base = {
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root']),
      onExpandedChange: (ids: ReadonlySet<string>) => expandedChanges.push(new Set(ids))
    }
    const { rerender } = renderTree(base)
    expandedChanges.length = 0

    rerender({ ...base, filter: 'Child Target', filterMode: 'hide' })
    expect(expandedChanges.some((ids) => ids.has('parent'))).toBe(false)

    rerender({ ...base, filter: '', filterMode: 'hide' })
    expect(expandedChanges.some((ids) => ids.has('parent'))).toBe(false)
  })

  it('re-applies the filter after a data refresh instead of blanking the tree (B2)', () => {
    const hooks = makeHooks()
    const base = {
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root'])
    }
    const { host, rerender } = renderTree({ ...base, filter: 'Child', filterMode: 'hide' })
    expect(hasRow(host, 'child')).toBe(true)

    const renamed = PAGES.map((p) =>
      p.id === 'child' ? { ...p, title: 'Child Renamed' } : { ...p }
    )
    rerender({ ...base, pages: renamed, filter: 'Child', filterMode: 'hide' })
    expect(hasRow(host, 'child')).toBe(true)
    expect(hasRow(host, 'sibling')).toBe(false)

    rerender({ ...base, pages: renamed, filter: '', filterMode: 'hide' })
    expect(hasRow(host, 'parent')).toBe(true)
    expect(hasRow(host, 'child')).toBe(false)
  })

  it('keeps the pre-filter expansion across a zero-result filter (F2)', () => {
    const hooks = makeHooks()
    const base = {
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root'])
    }
    const { host, rerender } = renderTree(base)
    rerender({ ...base, filter: 'does-not-exist', filterMode: 'hide' })
    expect(host.querySelectorAll('[role="treeitem"]').length).toBe(0)

    rerender({ ...base, filter: '', filterMode: 'hide' })
    expect(hasRow(host, 'parent')).toBe(true)
    expect(hasRow(host, 'child')).toBe(false)
  })

  it('trims the filter text and treats whitespace-only as clear', () => {
    const hooks = makeHooks()
    const base = {
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root'])
    }
    const { host, rerender } = renderTree({ ...base, filter: '  Child  ', filterMode: 'hide' })
    expect(hasRow(host, 'child')).toBe(true)
    expect(hasRow(host, 'sibling')).toBe(false)

    rerender({ ...base, filter: '   ', filterMode: 'hide' })
    expect(hasRow(host, 'sibling')).toBe(true)
  })

  it('dim mode keeps non-matching rows visible instead of hiding them', () => {
    const hooks = makeHooks()
    const { host } = renderTree({
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root', 'parent']),
      filter: 'Child Target',
      filterMode: 'dim'
    })
    expect(hasRow(host, 'child')).toBe(true)
    expect(hasRow(host, 'sibling')).toBe(true)
  })

  it('prunes a selection when a hide filter hides it after refresh', () => {
    const hooks = makeHooks()
    const base = {
      pages: PAGES,
      activePageId: null,
      onOpen: () => {},
      hooks,
      seedExpandedIds: new Set(['root', 'parent'])
    }
    const { host, rerender } = renderTree({ ...base, filter: 'Child', filterMode: 'hide' })
    const childRow = host.querySelector<HTMLElement>('[role="treeitem"][data-page-id="child"]')
    expect(childRow).not.toBeNull()
    const childTitle =
      childRow?.querySelector<HTMLElement>('[data-testid="tree-row-title"]') ?? childRow
    act(() => {
      childTitle?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(
      host.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('1')

    const renamed = PAGES.map((p) =>
      p.id === 'child' ? { ...p, title: 'Renamed Away' } : { ...p }
    )
    rerender({ ...base, pages: renamed, filter: 'Child', filterMode: 'hide' })
    expect(hasRow(host, 'child')).toBe(false)
    expect(
      host.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('0')
  })

  it('changing the filter text re-hides previous matches', () => {
    const hooks = makeHooks()
    const base = { pages: PAGES, activePageId: null, onOpen: () => {}, hooks }
    const { host, rerender } = renderTree({ ...base, filter: 'Child Target', filterMode: 'hide' })
    expect(hasRow(host, 'child')).toBe(true)
    expect(hasRow(host, 'sibling')).toBe(false)

    rerender({ ...base, filter: 'Sibling', filterMode: 'hide' })
    expect(hasRow(host, 'sibling')).toBe(true)
    expect(hasRow(host, 'child')).toBe(false)
  })
})
