import { describe, expect, it } from 'bun:test'
import type { Page } from '@rtwiki/shared/contracts/pages'
import {
  buildForest,
  comparePages,
  comparePagesBySort,
  effectiveTreeSort,
  forestToNodeData,
  resolveDropMove,
  TREE_SORT_KEYS
} from '../src/web/features/sidebar/wb-adapter.js'

function page(id: string, overrides: Partial<Page> = {}): Page {
  return {
    id,
    title: `Page ${id}`,
    pageType: 'rich',
    parentId: null,
    position: 0,
    content: '',
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    ...overrides
  } as Page
}

describe('forestToNodeData', () => {
  it('renders HTML pages as normal rows without virtual subfiles', () => {
    const forest = buildForest([
      page('child1', { parentId: 'parent', position: 0 }),
      page('child2', { parentId: 'parent', position: 1 }),
      page('parent', { pageType: 'html', position: 0 })
    ])
    const data = forestToNodeData(forest, new Set(['parent']), 'Untitled')
    const parent = data.find((n) => n.key === 'parent')
    expect(parent?.children?.map((c) => c.key)).toEqual(['child1', 'child2'])
  })

  it('gives childless HTML pages no synthetic children', () => {
    const forest = buildForest([page('solo', { pageType: 'html' })])
    const data = forestToNodeData(forest, new Set(['solo']), 'Untitled')
    expect(data[0].children).toBeUndefined()
  })
})

describe('comparePages ordering', () => {
  it('sorts by position, then title, then id', () => {
    const sorted = [
      page('b', { position: 1 }),
      page('a', { position: 1 }),
      page('z', { position: 0 }),
      page('a2', { position: 2 }),
      page('a1', { position: 2 })
    ].sort(comparePages)
    expect(sorted.map((p) => p.id)).toEqual(['z', 'a', 'b', 'a1', 'a2'])
  })
})

describe('comparePagesBySort (plan Phase 12)', () => {
  const pages = [
    page('c', {
      title: 'Charlie',
      position: 0,
      createdAt: '2026-01-03T00:00:00Z',
      updatedAt: '2026-01-03T00:00:00Z'
    }),
    page('a', {
      title: 'Alpha',
      position: 1,
      createdAt: '2026-01-01T00:00:00Z',
      updatedAt: '2026-01-05T00:00:00Z'
    }),
    page('b', {
      title: 'Bravo',
      position: 2,
      createdAt: '2026-01-02T00:00:00Z',
      updatedAt: '2026-01-04T00:00:00Z'
    })
  ]
  const order = (sort: (typeof TREE_SORT_KEYS)[number]): string[] =>
    [...pages].sort((x, y) => comparePagesBySort(x, y, sort)).map((p) => p.id)

  it('manual is the server position order', () => {
    expect(order('manual')).toEqual(['c', 'a', 'b'])
  })

  it('title-asc and title-desc order by title', () => {
    expect(order('title-asc')).toEqual(['a', 'b', 'c'])
    expect(order('title-desc')).toEqual(['c', 'b', 'a'])
  })

  it('updated is newest first, independent of created', () => {
    expect(order('updated')).toEqual(['a', 'b', 'c'])
  })

  it('created is newest first', () => {
    expect(order('created')).toEqual(['c', 'b', 'a'])
  })

  it('equal keys fall back to id so order is deterministic', () => {
    const tied = [
      page('z', { title: 'Same', updatedAt: '2026-01-01T00:00:00Z' }),
      page('m', { title: 'Same', updatedAt: '2026-01-01T00:00:00Z' })
    ]
    expect(
      [...tied].sort((x, y) => comparePagesBySort(x, y, 'title-asc')).map((p) => p.id)
    ).toEqual(['m', 'z'])
    expect([...tied].sort((x, y) => comparePagesBySort(x, y, 'updated')).map((p) => p.id)).toEqual([
      'm',
      'z'
    ])
  })

  it('exposes every sort key exactly once', () => {
    expect(TREE_SORT_KEYS).toEqual(['manual', 'title-asc', 'title-desc', 'updated', 'created'])
  })
})

describe('effectiveTreeSort (plan Phase 12)', () => {
  const overrides = new Map([['parent', 'title-desc' as const]])

  it('override wins over the global for its branch', () => {
    expect(effectiveTreeSort('parent', 'title-asc', overrides)).toBe('title-desc')
  })

  it('falls back to the global without an override', () => {
    expect(effectiveTreeSort('other', 'title-asc', overrides)).toBe('title-asc')
  })

  it('the root branch always uses the global', () => {
    expect(effectiveTreeSort(null, 'updated', overrides)).toBe('updated')
  })
})

describe('buildForest', () => {
  it('nests children under parents in stable order', () => {
    const forest = buildForest([
      page('kid2', { parentId: 'p', position: 2 }),
      page('kid1', { parentId: 'p', position: 1 }),
      page('p', { position: 0 })
    ])
    expect(forest.length).toBe(1)
    expect(forest[0].page.id).toBe('p')
    expect(forest[0].children.map((n) => n.page.id)).toEqual(['kid1', 'kid2'])
  })

  it('promotes orphaned and cyclic pages to visible root rows', () => {
    const forest = buildForest([
      page('orphan', { parentId: 'missing-parent' }),
      page('c1', { parentId: 'c2' }),
      page('c2', { parentId: 'c1' })
    ])
    expect(forest.map((n) => n.page.id).sort()).toEqual(['c1', 'c2', 'orphan'])
  })
})

describe('forestToNodeData', () => {
  it('rich pages carry no synthetic children', () => {
    const forest = buildForest([page('rich1')])
    const data = forestToNodeData(forest, new Set(), 'Untitled')
    expect(data[0].children).toBeUndefined()
  })

  it('expansion flags and untitled labels are honoured', () => {
    const forest = buildForest([
      page('p', { position: 0 }),
      page('k', { parentId: 'p' }),
      page('u', { title: '', position: 1 })
    ])
    const data = forestToNodeData(forest, new Set(['p']), 'Untitled')
    const p = data.find((n) => n.key === 'p')
    expect(p?.expanded).toBe(true)
    expect(data.find((n) => n.key === 'u')?.title).toBe('Untitled')
  })
})

describe('resolveDropMove', () => {
  const pages = [
    page('a', { position: 0 }),
    page('b', { position: 1 }),
    page('c', { position: 2 }),
    page('parent', { position: 3 }),
    page('kid', { parentId: 'parent', position: 0 })
  ]
  const deps = { pages, isSelfOrDescendant: (): boolean => false }

  it('computes before/after indices after source removal', () => {
    expect(
      resolveDropMove({ ...deps, sourcePageId: 'a', targetPageId: 'b', region: 'after' })
    ).toEqual({ pageId: 'a', newParentId: null, newPosition: 1 })
    expect(
      resolveDropMove({ ...deps, sourcePageId: 'c', targetPageId: 'a', region: 'before' })
    ).toEqual({ pageId: 'c', newParentId: null, newPosition: 0 })
  })

  it('over appends at the end of the target parent', () => {
    expect(
      resolveDropMove({ ...deps, sourcePageId: 'a', targetPageId: 'parent', region: 'over' })
    ).toEqual({ pageId: 'a', newParentId: 'parent', newPosition: null })
  })

  it('null target appends as the last root', () => {
    expect(
      resolveDropMove({ ...deps, sourcePageId: 'kid', targetPageId: null, region: 'over' })
    ).toEqual({ pageId: 'kid', newParentId: null, newPosition: null })
  })

  it('rejects self and descendant targets', () => {
    const guarded = {
      pages,
      isSelfOrDescendant: (ancestor: string, candidate: string): boolean =>
        ancestor === candidate || (ancestor === 'parent' && candidate === 'kid')
    }
    expect(
      resolveDropMove({ ...guarded, sourcePageId: 'parent', targetPageId: 'kid', region: 'over' })
    ).toBeNull()
    expect(
      resolveDropMove({ ...guarded, sourcePageId: 'a', targetPageId: 'a', region: 'over' })
    ).toBeNull()
  })

  it('rejects unknown source or target pages', () => {
    expect(
      resolveDropMove({ ...deps, sourcePageId: 'ghost', targetPageId: 'a', region: 'over' })
    ).toBeNull()
    expect(
      resolveDropMove({ ...deps, sourcePageId: 'a', targetPageId: 'ghost', region: 'over' })
    ).toBeNull()
  })

  it('moving into an HTML parent never lands inside the virtual group', () => {
    // The virtual group is not made of pages: an "over" drop on the HTML
    // parent appends after script.js by construction (append-at-end).
    const htmlPages = [page('h', { pageType: 'html' }), page('m', { position: 1 })]
    const move = resolveDropMove({
      pages: htmlPages,
      isSelfOrDescendant: (): boolean => false,
      sourcePageId: 'm',
      targetPageId: 'h',
      region: 'over'
    })
    expect(move).toEqual({ pageId: 'm', newParentId: 'h', newPosition: null })
  })
})
