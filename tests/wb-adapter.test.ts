import { describe, expect, it } from 'bun:test'
import type { Page } from '@rtwiki/shared/contracts/pages'
import {
  buildForest,
  comparePages,
  comparePagesBySort,
  dedupeAncestorIds,
  effectiveTreeSort,
  flattenForestOrder,
  forestToNodeData,
  resolveDropMove,
  resolveIndentMove,
  resolveMultiDropMoves,
  resolveOutdentMove,
  selectedDescendantCounts,
  TREE_SORT_KEYS,
  TREE_SORT_LABELS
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

  it('labels every sort key from the single shared definition', () => {
    expect(Object.keys(TREE_SORT_LABELS).sort()).toEqual([...TREE_SORT_KEYS].sort())
    for (const key of TREE_SORT_KEYS) {
      expect(TREE_SORT_LABELS[key].length).toBeGreaterThan(0)
    }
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

describe('resolveMultiDropMoves (plan Phase 9)', () => {
  // Roots [a, b, c, parent]; parent children [kid, kid2].
  const pages = [
    page('a', { position: 0 }),
    page('b', { position: 1 }),
    page('c', { position: 2 }),
    page('parent', { position: 3 }),
    page('kid', { parentId: 'parent', position: 0 }),
    page('kid2', { parentId: 'parent', position: 1 })
  ]
  const deps = { pages, isSelfOrDescendant: (): boolean => false }

  it('over appends every dragged page under the target, in order', () => {
    expect(
      resolveMultiDropMoves({
        ...deps,
        draggedIds: ['a', 'b'],
        targetPageId: 'parent',
        region: 'over'
      })
    ).toEqual([
      { pageId: 'a', newParentId: 'parent', newPosition: null },
      { pageId: 'b', newParentId: 'parent', newPosition: null }
    ])
  })

  it('before/after offsets each page past the previous one, excluding all dragged siblings', () => {
    // Dragging [a, c] after b: destination siblings excluding dragged are
    // [b, parent], so base = 1 and the pair lands at 1, 2.
    expect(
      resolveMultiDropMoves({ ...deps, draggedIds: ['a', 'c'], targetPageId: 'b', region: 'after' })
    ).toEqual([
      { pageId: 'a', newParentId: null, newPosition: 1 },
      { pageId: 'c', newParentId: null, newPosition: 2 }
    ])
    expect(
      resolveMultiDropMoves({
        ...deps,
        draggedIds: ['a', 'c'],
        targetPageId: 'b',
        region: 'before'
      })
    ).toEqual([
      { pageId: 'a', newParentId: null, newPosition: 0 },
      { pageId: 'c', newParentId: null, newPosition: 1 }
    ])
  })

  it('regression: mixed non-contiguous dragged set lands contiguously before the target (no interleaving)', () => {
    // Measured defect: root S(0) with children a(0), d2(1), X(2), Y(3);
    // dragged [a, d2] dropped before Y used to yield [a, X, d2, Y] —
    // the untouched X interleaved between the dragged pair because the
    // later removal of d2 (still sitting before the insertion point)
    // shifted the already-inserted a left. The fix simulates the
    // server's sequential remove-then-insert splice.
    const sPages = [
      page('S', { position: 0 }),
      page('a', { parentId: 'S', position: 0 }),
      page('d2', { parentId: 'S', position: 1 }),
      page('X', { parentId: 'S', position: 2 }),
      page('Y', { parentId: 'S', position: 3 })
    ]
    const moves = resolveMultiDropMoves({
      pages: sPages,
      isSelfOrDescendant: (): boolean => false,
      draggedIds: ['a', 'd2'],
      targetPageId: 'Y',
      region: 'before'
    })
    expect(moves).toEqual([
      { pageId: 'a', newParentId: 'S', newPosition: 2 },
      { pageId: 'd2', newParentId: 'S', newPosition: 2 }
    ])
    // Simulate the server splice (remove, clamp, insert) sequentially
    // and assert the final sibling order is contiguous before Y.
    const order = ['a', 'd2', 'X', 'Y']
    for (const move of moves ?? []) {
      const at = order.indexOf(move.pageId)
      if (at >= 0) order.splice(at, 1)
      const clamped = Math.max(0, Math.min(move.newPosition ?? order.length, order.length))
      order.splice(clamped, 0, move.pageId)
    }
    expect(order).toEqual(['X', 'a', 'd2', 'Y'])
  })

  it('null target appends every dragged page at the root', () => {
    expect(
      resolveMultiDropMoves({
        ...deps,
        draggedIds: ['kid', 'kid2'],
        targetPageId: null,
        region: 'over'
      })
    ).toEqual([
      { pageId: 'kid', newParentId: null, newPosition: null },
      { pageId: 'kid2', newParentId: null, newPosition: null }
    ])
  })

  it('refuses when the target is any dragged page or inside a dragged subtree', () => {
    const guarded = {
      pages,
      isSelfOrDescendant: (ancestor: string, candidate: string): boolean =>
        ancestor === candidate ||
        (ancestor === 'parent' && (candidate === 'kid' || candidate === 'kid2'))
    }
    // Over a descendant of a dragged page.
    expect(
      resolveMultiDropMoves({
        ...guarded,
        draggedIds: ['a', 'parent'],
        targetPageId: 'kid',
        region: 'over'
      })
    ).toBeNull()
    // Before a descendant of a dragged page (destination parent is dragged).
    expect(
      resolveMultiDropMoves({
        ...guarded,
        draggedIds: ['a', 'parent'],
        targetPageId: 'kid',
        region: 'before'
      })
    ).toBeNull()
    // Onto a dragged page itself.
    expect(
      resolveMultiDropMoves({
        ...guarded,
        draggedIds: ['a', 'b'],
        targetPageId: 'b',
        region: 'over'
      })
    ).toBeNull()
  })

  it('refuses unknown dragged ids and unknown targets', () => {
    expect(
      resolveMultiDropMoves({
        ...deps,
        draggedIds: ['a', 'ghost'],
        targetPageId: 'parent',
        region: 'over'
      })
    ).toBeNull()
    expect(
      resolveMultiDropMoves({ ...deps, draggedIds: ['a'], targetPageId: 'ghost', region: 'over' })
    ).toBeNull()
    expect(
      resolveMultiDropMoves({ ...deps, draggedIds: [], targetPageId: 'parent', region: 'over' })
    ).toBeNull()
  })
})

describe('keyboard hierarchy moves (plan Phase 13)', () => {
  // Root order [gp, other]; gp children [p, q]; p children [a, b, c].
  const pages = [
    page('gp', { position: 0 }),
    page('other', { position: 1 }),
    page('p', { parentId: 'gp', position: 0 }),
    page('q', { parentId: 'gp', position: 1 }),
    page('a', { parentId: 'p', position: 0 }),
    page('b', { parentId: 'p', position: 1 }),
    page('c', { parentId: 'p', position: 2 })
  ]

  it('indent reparents under the previous sibling as an append', () => {
    expect(resolveIndentMove(pages, 'b')).toEqual({
      pageId: 'b',
      newParentId: 'a',
      newPosition: null
    })
    expect(resolveIndentMove(pages, 'c')).toEqual({
      pageId: 'c',
      newParentId: 'b',
      newPosition: null
    })
  })

  it('indent with no previous sibling is a no-op', () => {
    expect(resolveIndentMove(pages, 'a')).toBeNull()
    expect(resolveIndentMove(pages, 'gp')).toBeNull()
    expect(resolveIndentMove(pages, 'ghost')).toBeNull()
  })

  it('indent under a filter chooses the previous FILTER-VISIBLE sibling', () => {
    // Siblings under p are [a, b, c] in manual order. With b hidden by
    // the filter, indenting c must land under a (previous visible), not
    // under the hidden b; indenting b itself (hidden source) is a no-op.
    const visible = new Set(['gp', 'p', 'a', 'c', 'other'])
    expect(resolveIndentMove(pages, 'c', visible)).toEqual({
      pageId: 'c',
      newParentId: 'a',
      newPosition: null
    })
    expect(resolveIndentMove(pages, 'b', visible)).toBeNull()
    // Without a visible set the full manual list still governs.
    expect(resolveIndentMove(pages, 'c')?.newParentId).toBe('b')
  })

  it('outdent promotes after the current parent among grandparent children', () => {
    expect(resolveOutdentMove(pages, 'b')).toEqual({
      pageId: 'b',
      newParentId: 'gp',
      newPosition: 1
    })
  })

  it('outdent offset preserves order for a top-down multi-outdent', () => {
    expect(resolveOutdentMove(pages, 'a', 0)?.newPosition).toBe(1)
    expect(resolveOutdentMove(pages, 'b', 1)?.newPosition).toBe(2)
  })

  it('outdent at the root is a no-op', () => {
    expect(resolveOutdentMove(pages, 'gp')).toBeNull()
    expect(resolveOutdentMove(pages, 'ghost')).toBeNull()
  })

  it('flattenForestOrder is depth-first display order', () => {
    expect(flattenForestOrder(pages)).toEqual(['gp', 'p', 'a', 'b', 'c', 'q', 'other'])
  })

  it('dedupeAncestorIds keeps only the ancestor of a cut set', () => {
    expect(dedupeAncestorIds(pages, ['p', 'a', 'b'])).toEqual(['p'])
    expect(dedupeAncestorIds(pages, ['a', 'b'])).toEqual(['a', 'b'])
    expect(dedupeAncestorIds(pages, ['ghost', 'a'])).toEqual(['ghost', 'a'])
  })
})

describe('selectedDescendantCounts (plan Phase 6)', () => {
  // gp > p > a, b; gp > q; other (root).
  const pages = [
    page('gp', { position: 0 }),
    page('other', { position: 1 }),
    page('p', { parentId: 'gp', position: 0 }),
    page('q', { parentId: 'gp', position: 1 }),
    page('a', { parentId: 'p', position: 0 }),
    page('b', { parentId: 'p', position: 1 })
  ]

  it('counts strict descendants at every ancestor, never the page itself', () => {
    // Selecting a alone: p and gp each hide one selected descendant;
    // a itself carries no entry.
    expect(selectedDescendantCounts(pages, ['a'])).toEqual(
      new Map([
        ['p', 1],
        ['gp', 1]
      ])
    )
    // Selecting p alone: gp hides one; p does not count itself.
    expect(selectedDescendantCounts(pages, ['p'])).toEqual(new Map([['gp', 1]]))
  })

  it('nested selected nodes count at every ancestor', () => {
    // Parent + child both selected: gp hides 2, p hides 1 (the child).
    expect(selectedDescendantCounts(pages, ['p', 'a'])).toEqual(
      new Map([
        ['gp', 2],
        ['p', 1]
      ])
    )
    expect(selectedDescendantCounts(pages, ['a', 'b'])).toEqual(
      new Map([
        ['p', 2],
        ['gp', 2]
      ])
    )
  })

  it('a selected root page contributes to no badge', () => {
    expect(selectedDescendantCounts(pages, ['gp'])).toEqual(new Map())
    expect(selectedDescendantCounts(pages, ['other'])).toEqual(new Map())
  })

  it('duplicate and unknown ids count once / not at all', () => {
    expect(selectedDescendantCounts(pages, ['a', 'a', 'b', 'b'])).toEqual(
      new Map([
        ['p', 2],
        ['gp', 2]
      ])
    )
    expect(selectedDescendantCounts(pages, ['ghost'])).toEqual(new Map())
    expect(selectedDescendantCounts(pages, [])).toEqual(new Map())
  })
})
