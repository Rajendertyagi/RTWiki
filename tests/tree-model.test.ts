import { describe, expect, it } from 'bun:test'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import { PAGE_TYPES } from '@rtwiki/shared/schemas/pages'
import { adjustMoveIndex } from 'react-arborist'
import { pageTypeLabel } from '../src/web/components/page-type-badge.js'
import { PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'
import { buildMoveTargets } from '../src/web/features/sidebar/page-tree-helpers.js'
import {
  buildDescendantChecker,
  buildForest,
  comparePages,
  comparePagesBySort,
  computeAllowedSelectionIds,
  computeTreeFilterState,
  dedupeAncestorIds,
  effectiveTreeSort,
  flattenForest,
  flattenForestOrder,
  planBatchDropMoves,
  resolveIndentMove,
  resolveOutdentMove,
  selectedDescendantCounts,
  TREE_SORT_KEYS,
  TREE_SORT_LABELS
} from '../src/web/features/sidebar/tree-model.js'

function summary(id: string, overrides: Partial<PageSummary> = {}): PageSummary {
  return {
    id,
    title: `Page ${id}`,
    pageType: 'rich',
    parentId: null,
    position: 0,
    icon: null,
    color: null,
    isTemplate: false,
    isSnippet: false,
    backlinkCount: 0,
    preview: '',
    deletedAt: null,
    version: 1,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    ...overrides
  }
}

describe('tree-model: sorting helpers', () => {
  it('comparePages orders by position, then title, then id', () => {
    const sorted = [
      summary('b', { position: 1 }),
      summary('a', { position: 1 }),
      summary('z', { position: 0 }),
      summary('a2', { position: 2, title: 'Same' }),
      summary('a1', { position: 2, title: 'Same' })
    ].sort(comparePages)
    expect(sorted.map((p) => p.id)).toEqual(['z', 'a', 'b', 'a1', 'a2'])
  })

  it('comparePagesBySort supports all 5 sort keys with deterministic id tie-breakers', () => {
    const pages = [
      summary('c', {
        title: 'Charlie',
        position: 0,
        createdAt: '2026-01-03T00:00:00Z',
        updatedAt: '2026-01-03T00:00:00Z'
      }),
      summary('a', {
        title: 'Alpha',
        position: 1,
        createdAt: '2026-01-01T00:00:00Z',
        updatedAt: '2026-01-05T00:00:00Z'
      }),
      summary('b', {
        title: 'Bravo',
        position: 2,
        createdAt: '2026-01-02T00:00:00Z',
        updatedAt: '2026-01-04T00:00:00Z'
      })
    ]
    const order = (sort: (typeof TREE_SORT_KEYS)[number]): string[] =>
      [...pages].sort((x, y) => comparePagesBySort(x, y, sort)).map((p) => p.id)

    expect(order('manual')).toEqual(['c', 'a', 'b'])
    expect(order('title-asc')).toEqual(['a', 'b', 'c'])
    expect(order('title-desc')).toEqual(['c', 'b', 'a'])
    expect(order('updated')).toEqual(['a', 'b', 'c'])
    expect(order('created')).toEqual(['c', 'b', 'a'])

    const tied = [
      summary('z', { title: 'Same', updatedAt: '2026-01-01T00:00:00Z' }),
      summary('m', { title: 'Same', updatedAt: '2026-01-01T00:00:00Z' })
    ]
    expect(
      [...tied].sort((x, y) => comparePagesBySort(x, y, 'title-asc')).map((p) => p.id)
    ).toEqual(['m', 'z'])
    expect([...tied].sort((x, y) => comparePagesBySort(x, y, 'updated')).map((p) => p.id)).toEqual([
      'm',
      'z'
    ])
  })

  it('exposes every sort key and non-empty label', () => {
    expect(TREE_SORT_KEYS).toEqual(['manual', 'title-asc', 'title-desc', 'updated', 'created'])
    expect(Object.keys(TREE_SORT_LABELS).sort()).toEqual([...TREE_SORT_KEYS].sort())
    for (const key of TREE_SORT_KEYS) {
      expect(TREE_SORT_LABELS[key].length).toBeGreaterThan(0)
    }
  })

  it('effectiveTreeSort lets per-branch override win while root always uses global', () => {
    const overrides = new Map([['parent', 'title-desc' as const]])
    expect(effectiveTreeSort('parent', 'title-asc', overrides)).toBe('title-desc')
    expect(effectiveTreeSort('other', 'title-asc', overrides)).toBe('title-asc')
    expect(effectiveTreeSort(null, 'updated', overrides)).toBe('updated')
  })
})

describe('tree-model: buildForest', () => {
  it('nests children in stable order and leaves carry children: []', () => {
    const forest = buildForest([
      summary('kid2', { parentId: 'p', position: 2 }),
      summary('kid1', { parentId: 'p', position: 1 }),
      summary('p', { position: 0 })
    ])
    expect(forest.length).toBe(1)
    expect(forest[0].page.id).toBe('p')
    expect(forest[0].children.map((n) => n.page.id)).toEqual(['kid1', 'kid2'])
    expect(forest[0].children[0].children).toEqual([])
  })

  it('promotes orphaned, self-cyclic, and mutually cyclic pages to root rows', () => {
    const forest = buildForest([
      summary('orphan', { parentId: 'missing-parent' }),
      summary('self', { parentId: 'self' }),
      summary('c1', { parentId: 'c2' }),
      summary('c2', { parentId: 'c1' })
    ])
    expect(forest.map((n) => n.page.id).sort()).toEqual(['c1', 'c2', 'orphan', 'self'])
    for (const node of forest) {
      expect(Array.isArray(node.children)).toBe(true)
    }
  })

  it('applies global sort and per-branch overrides without mutating input positions', () => {
    const pages = [
      summary('r2', { title: 'Zulu', position: 0 }),
      summary('r1', { title: 'Alpha', position: 1 }),
      summary('k1', { parentId: 'r1', title: 'Alpha Kid', position: 0 }),
      summary('k2', { parentId: 'r1', title: 'Zulu Kid', position: 1 })
    ]
    const forest = buildForest(pages, {
      sort: 'title-asc',
      branchSorts: new Map([['r1', 'title-desc']])
    })
    expect(forest.map((n) => n.page.id)).toEqual(['r1', 'r2'])
    expect(forest[0].children.map((n) => n.page.id)).toEqual(['k2', 'k1'])
  })
})

describe('tree-model: descendant & ancestor helpers', () => {
  it('buildDescendantChecker detects self, descendants, unrelated, and cycles safely', () => {
    const pages = [
      summary('gp'),
      summary('p', { parentId: 'gp' }),
      summary('c', { parentId: 'p' }),
      summary('other'),
      summary('loop1', { parentId: 'loop2' }),
      summary('loop2', { parentId: 'loop1' })
    ]
    const isSelfOrDescendant = buildDescendantChecker(pages)
    expect(isSelfOrDescendant('gp', 'gp')).toBe(true)
    expect(isSelfOrDescendant('gp', 'p')).toBe(true)
    expect(isSelfOrDescendant('gp', 'c')).toBe(true)
    expect(isSelfOrDescendant('p', 'gp')).toBe(false)
    expect(isSelfOrDescendant('gp', 'other')).toBe(false)
    expect(isSelfOrDescendant('loop1', 'loop2')).toBe(true)
    expect(isSelfOrDescendant('other', 'loop1')).toBe(false)
  })

  it('dedupeAncestorIds keeps ancestors, preserves order/unknowns, and handles cycles', () => {
    const pages = [
      summary('p'),
      summary('a', { parentId: 'p' }),
      summary('b', { parentId: 'a' }),
      summary('loop1', { parentId: 'loop2' }),
      summary('loop2', { parentId: 'loop1' })
    ]
    expect(dedupeAncestorIds(pages, ['p', 'a', 'b'])).toEqual(['p'])
    expect(dedupeAncestorIds(pages, ['a', 'b'])).toEqual(['a'])
    expect(dedupeAncestorIds(pages, ['ghost', 'b', 'p'])).toEqual(['ghost', 'p'])
    expect(dedupeAncestorIds(pages, ['loop1', 'loop2'])).toEqual([])
  })

  it('flattenForestOrder and selectedDescendantCounts stay consistent', () => {
    const pages = [
      summary('gp', { position: 0 }),
      summary('other', { position: 1 }),
      summary('p', { parentId: 'gp', position: 0 }),
      summary('a', { parentId: 'p', position: 0 }),
      summary('b', { parentId: 'p', position: 1 })
    ]
    expect(flattenForestOrder(pages)).toEqual(['gp', 'p', 'a', 'b', 'other'])
    expect(selectedDescendantCounts(pages, ['p', 'a'])).toEqual(
      new Map([
        ['gp', 2],
        ['p', 1]
      ])
    )
  })
})

describe('tree-model: positional moves', () => {
  const pages = [
    summary('gp', { position: 0 }),
    summary('other', { position: 1 }),
    summary('p', { parentId: 'gp', position: 0 }),
    summary('q', { parentId: 'gp', position: 1 }),
    summary('a', { parentId: 'p', position: 0 }),
    summary('b', { parentId: 'p', position: 1 }),
    summary('c', { parentId: 'p', position: 2 })
  ]

  it('resolveIndentMove reparents under previous sibling and respects visibleIds filter', () => {
    expect(resolveIndentMove(pages, 'b')).toEqual({
      pageId: 'b',
      newParentId: 'a',
      newPosition: null
    })
    expect(resolveIndentMove(pages, 'a')).toBeNull()
    expect(resolveIndentMove(pages, 'gp')).toBeNull()
    expect(resolveIndentMove(pages, 'ghost')).toBeNull()

    const visible = new Set(['gp', 'p', 'a', 'c', 'other'])
    expect(resolveIndentMove(pages, 'c', visible)).toEqual({
      pageId: 'c',
      newParentId: 'a',
      newPosition: null
    })
    expect(resolveIndentMove(pages, 'b', visible)).toBeNull()
  })

  it('resolveOutdentMove promotes after parent with optional multi-outdent offset', () => {
    expect(resolveOutdentMove(pages, 'b')).toEqual({
      pageId: 'b',
      newParentId: 'gp',
      newPosition: 1
    })
    expect(resolveOutdentMove(pages, 'a', 0)?.newPosition).toBe(1)
    expect(resolveOutdentMove(pages, 'b', 1)?.newPosition).toBe(2)
    expect(resolveOutdentMove(pages, 'gp')).toBeNull()
    expect(resolveOutdentMove(pages, 'ghost')).toBeNull()
  })
})

describe('react-arborist adjustMoveIndex: same-parent, cross-parent, and multi-row moves', () => {
  function applyRemoveThenInsert(
    siblings: readonly string[],
    dragIds: readonly string[],
    preRemovalIndex: number
  ): string[] {
    const to = adjustMoveIndex({
      index: preRemovalIndex,
      dragIds: [...dragIds],
      siblingIds: [...siblings]
    })
    const dragSet = new Set(dragIds)
    const rest = siblings.filter((id) => !dragSet.has(id))
    rest.splice(to, 0, ...dragIds)
    return rest
  }

  it('same-parent downward single-row move shifts index left by 1 (issue #247)', () => {
    const siblings = ['a', 'b', 'c', 'd']
    // Drop 'a' after 'b' (pre-removal slot 2) -> post-removal index 1 -> ['b', 'a', 'c', 'd']
    expect(adjustMoveIndex({ index: 2, dragIds: ['a'], siblingIds: siblings })).toBe(1)
    expect(applyRemoveThenInsert(siblings, ['a'], 2)).toEqual(['b', 'a', 'c', 'd'])
  })

  it('same-parent upward single-row move keeps index unchanged', () => {
    const siblings = ['a', 'b', 'c', 'd']
    // Drop 'd' before 'b' (pre-removal slot 1) -> post-removal index 1 -> ['a', 'd', 'b', 'c']
    expect(adjustMoveIndex({ index: 1, dragIds: ['d'], siblingIds: siblings })).toBe(1)
    expect(applyRemoveThenInsert(siblings, ['d'], 1)).toEqual(['a', 'd', 'b', 'c'])
  })

  it('cross-parent single and multi-row moves leave index unchanged', () => {
    const destSiblings = ['x', 'y', 'z']
    expect(adjustMoveIndex({ index: 1, dragIds: ['a'], siblingIds: destSiblings })).toBe(1)
    expect(applyRemoveThenInsert(destSiblings, ['a', 'b'], 2)).toEqual(['x', 'y', 'a', 'b', 'z'])
  })

  it('multi-row same-parent non-contiguous downward move lands contiguously without interleaving', () => {
    const siblings = ['a', 'd2', 'X', 'Y']
    // Drop ['a', 'd2'] before 'Y' (pre-removal slot 3) -> both started before slot 3 -> index 1
    expect(adjustMoveIndex({ index: 3, dragIds: ['a', 'd2'], siblingIds: siblings })).toBe(1)
    expect(applyRemoveThenInsert(siblings, ['a', 'd2'], 3)).toEqual(['X', 'a', 'd2', 'Y'])

    // Drop ['a', 'X'] before 'Y' (pre-removal slot 3) -> both started before slot 3 -> index 1
    expect(applyRemoveThenInsert(siblings, ['a', 'X'], 3)).toEqual(['d2', 'a', 'X', 'Y'])
  })

  it('mixed same-parent + cross-parent multi-row move only shifts for same-parent predecessors', () => {
    const destSiblings = ['a', 'b', 'c']
    // 'a' is before slot 3; 'ext' is from another parent -> shift = 1 -> index 2
    expect(adjustMoveIndex({ index: 3, dragIds: ['a', 'ext'], siblingIds: destSiblings })).toBe(2)
    expect(applyRemoveThenInsert(destSiblings, ['a', 'ext'], 3)).toEqual(['b', 'c', 'a', 'ext'])
  })

  it('clamps out-of-range indices defensively', () => {
    expect(adjustMoveIndex({ index: -5, dragIds: ['a'], siblingIds: ['a', 'b'] })).toBe(0)
    expect(adjustMoveIndex({ index: 99, dragIds: ['a'], siblingIds: ['a', 'b'] })).toBe(1)
  })
})

describe('planBatchDropMoves (production multi-row move planner)', () => {
  function executePlannedMoves(
    initialPages: PageSummary[],
    parentId: string | null,
    orderedDragIds: string[],
    rawIndex: number
  ): string[] {
    const siblingIds = initialPages
      .filter((p) => (p.parentId ?? null) === parentId)
      .sort(comparePages)
      .map((p) => p.id)
    const moves = planBatchDropMoves(siblingIds, orderedDragIds, parentId, rawIndex)
    // Simulate server's sequential remove-then-insert at final-index-after-removal.
    const childrenByParent = new Map<string | null, string[]>()
    const parentOf = new Map<string, string | null>()
    for (const p of [...initialPages].sort(comparePages)) {
      const pid = p.parentId ?? null
      parentOf.set(p.id, pid)
      const list = childrenByParent.get(pid) ?? []
      list.push(p.id)
      childrenByParent.set(pid, list)
    }
    for (const move of moves) {
      const oldParent = parentOf.get(move.id) ?? null
      const oldList = childrenByParent.get(oldParent)
      if (oldList) {
        const idx = oldList.indexOf(move.id)
        if (idx >= 0) oldList.splice(idx, 1)
      }
      const destList = childrenByParent.get(move.newParentId) ?? []
      const clamped = Math.max(0, Math.min(move.newPosition, destList.length))
      destList.splice(clamped, 0, move.id)
      childrenByParent.set(move.newParentId, destList)
      parentOf.set(move.id, move.newParentId)
    }
    return childrenByParent.get(parentId) ?? []
  }

  it('dragging contiguous rows B and C to the end of A..E produces A, D, E, B, C', () => {
    const pages = ['A', 'B', 'C', 'D', 'E'].map((id, position) => summary(id, { position }))
    expect(executePlannedMoves(pages, null, ['B', 'C'], 5)).toEqual(['A', 'D', 'E', 'B', 'C'])
  })

  it('dragging non-contiguous rows B and D before E produces A, C, B, D, E', () => {
    const pages = ['A', 'B', 'C', 'D', 'E'].map((id, position) => summary(id, { position }))
    expect(executePlannedMoves(pages, null, ['B', 'D'], 4)).toEqual(['A', 'C', 'B', 'D', 'E'])
  })

  it('dragging rows D and E upward before B produces A, D, E, B, C', () => {
    const pages = ['A', 'B', 'C', 'D', 'E'].map((id, position) => summary(id, { position }))
    expect(executePlannedMoves(pages, null, ['D', 'E'], 1)).toEqual(['A', 'D', 'E', 'B', 'C'])
  })

  it('dragging cross-parent rows X and Y into A, B, C at slot 1 produces A, X, Y, B, C', () => {
    const pages = [
      summary('dest', { position: 0 }),
      summary('src', { position: 1 }),
      summary('A', { parentId: 'dest', position: 0 }),
      summary('B', { parentId: 'dest', position: 1 }),
      summary('C', { parentId: 'dest', position: 2 }),
      summary('X', { parentId: 'src', position: 0 }),
      summary('Y', { parentId: 'src', position: 1 })
    ]
    expect(executePlannedMoves(pages, 'dest', ['X', 'Y'], 1)).toEqual(['A', 'X', 'Y', 'B', 'C'])
  })

  it('handles mixed same-parent and cross-parent drags to end without interleaving', () => {
    const pages = [
      summary('dest', { position: 0 }),
      summary('src', { position: 1 }),
      summary('A', { parentId: 'dest', position: 0 }),
      summary('B', { parentId: 'dest', position: 1 }),
      summary('C', { parentId: 'dest', position: 2 }),
      summary('X', { parentId: 'src', position: 0 })
    ]
    expect(executePlannedMoves(pages, 'dest', ['A', 'X'], 3)).toEqual(['B', 'C', 'A', 'X'])
  })

  it('handles single-row downward and upward drops and empty input', () => {
    const pages = ['A', 'B', 'C'].map((id, position) => summary(id, { position }))
    expect(executePlannedMoves(pages, null, ['A'], 2)).toEqual(['B', 'A', 'C'])
    expect(executePlannedMoves(pages, null, ['C'], 0)).toEqual(['C', 'A', 'B'])
    expect(planBatchDropMoves(['A', 'B'], [], null, 1)).toEqual([])
  })
})

describe('computeAllowedSelectionIds', () => {
  it('returns all living pages when unfiltered or in dim mode, and only matches + ancestors in hide mode', () => {
    const pages = [
      summary('root', { title: 'Root Folder', position: 0 }),
      summary('match', { title: 'Target Note', parentId: 'root', position: 0 }),
      summary('hidden', { title: 'Unrelated Page', position: 1 })
    ]
    expect([...computeAllowedSelectionIds(pages, '', 'hide')]).toEqual(['root', 'match', 'hidden'])
    expect([...computeAllowedSelectionIds(pages, 'target', 'dim')]).toEqual([
      'root',
      'match',
      'hidden'
    ])
    expect([...computeAllowedSelectionIds(pages, 'target', 'hide')].sort()).toEqual([
      'match',
      'root'
    ])
  })
  it('title-only search negatives: never matches page ID, pageType, dates, or template/snippet flags', () => {
    const pages = [
      summary('uuid-alpha-9999', {
        title: 'Ordinary Note',
        pageType: 'code',
        createdAt: '2026-07-04T00:00:00Z',
        updatedAt: '2026-08-09T00:00:00Z',
        isTemplate: true,
        isSnippet: true
      })
    ]
    for (const negativeQuery of [
      'uuid-alpha',
      'code',
      '2026-07-04',
      '2026-08-09',
      'template',
      'snippet'
    ]) {
      expect([...computeAllowedSelectionIds(pages, negativeQuery, 'hide')]).toEqual([])
    }
    expect([...computeAllowedSelectionIds(pages, 'ordinary', 'hide')]).toEqual(['uuid-alpha-9999'])
  })
})

describe('tree-model: migrated HTML & page-type invariants', () => {
  it('renders HTML pages as normal forest nodes with no synthetic subfile children', () => {
    const withChildren = buildForest([
      summary('child1', { parentId: 'parent', position: 0 }),
      summary('child2', { parentId: 'parent', position: 1 }),
      summary('parent', { pageType: 'html', position: 0 })
    ])
    const parent = withChildren.find((n) => n.page.id === 'parent')
    expect(parent?.children.map((c) => c.page.id)).toEqual(['child1', 'child2'])

    const solo = buildForest([summary('solo', { pageType: 'html' })])
    expect(solo[0]?.children).toEqual([])
  })

  it('resolves every canonical pageType (including code/file/render) without falling back to rich', () => {
    for (const type of PAGE_TYPES) {
      expect(PAGE_TYPE_REGISTRY[type]).toBeDefined()
      expect(pageTypeLabel(type).length).toBeGreaterThan(0)
    }
    const expected = {
      code: { label: 'Code Note', iconKey: 'code' },
      file: { label: 'Document', iconKey: 'file' },
      render: { label: 'Render Note', iconKey: 'render' }
    } as const
    for (const type of ['code', 'file', 'render'] as const) {
      expect(pageTypeLabel(type)).toBe(expected[type].label)
      expect(pageTypeLabel(type)).not.toBe('Rich Note')
      expect(PAGE_TYPE_REGISTRY[type].iconKey).toBe(expected[type].iconKey)
      expect(PAGE_TYPE_REGISTRY[type].iconKey).not.toBe('document')
    }
  })

  it('preserves valid subtrees when promoting an orphaned root and handles deep chains iteratively', () => {
    const forest = buildForest([
      summary('grandchild', { parentId: 'child', position: 0 }),
      summary('child', { parentId: 'orphan', position: 0 }),
      summary('orphan', { parentId: 'missing-parent', position: 0 }),
      summary('normal', { parentId: null, position: 0 })
    ])
    expect(forest.map((n) => n.page.id)).toEqual(['normal', 'orphan'])
    const promoted = forest[1]
    expect(promoted?.children.map((n) => n.page.id)).toEqual(['child'])
    expect(promoted?.children[0]?.children.map((n) => n.page.id)).toEqual(['grandchild'])

    // Multiple promoted orphaned roots respect the active globalSort order.
    const sortedOrphans = buildForest(
      [
        summary('orphan-z', { title: 'Zebra', parentId: 'missing-a', position: 0 }),
        summary('orphan-a', { title: 'Alpha', parentId: 'missing-b', position: 1 }),
        summary('root-m', { title: 'Middle', parentId: null, position: 0 })
      ],
      { sort: 'title-asc' }
    )
    expect(sortedOrphans.map((n) => n.page.id)).toEqual(['root-m', 'orphan-a', 'orphan-z'])

    // Deep linear chain (6,000 levels) builds and flattens iteratively without stack overflow.
    const depth = 6000
    const chain: PageSummary[] = []
    for (let i = 0; i < depth; i++) {
      chain.push(summary(`n-${i}`, { parentId: i === 0 ? null : `n-${i - 1}`, position: 0 }))
    }
    const deepForest = buildForest(chain)
    expect(deepForest).toHaveLength(1)
    const flat = flattenForest(deepForest)
    expect(flat).toHaveLength(depth)
    expect(flat[0]).toBe('n-0')
    expect(flat[depth - 1]).toBe(`n-${depth - 1}`)
  })

  it('computeTreeFilterState reports live matchCount in both hide and dim modes', () => {
    const pages = [
      summary('p1', { title: 'Guide Overview', position: 0 }),
      summary('p2', { title: 'API Guide', parentId: 'p1', position: 0 }),
      summary('p3', { title: 'Changelog', position: 1 })
    ]
    const byId = new Map(pages.map((p) => [p.id, p]))
    expect(computeTreeFilterState(pages, byId, '', 'hide').matchCount).toBe(3)
    expect(computeTreeFilterState(pages, byId, 'guide', 'hide').matchCount).toBe(2)
    expect(computeTreeFilterState(pages, byId, 'guide', 'dim').matchCount).toBe(2)
    expect(computeTreeFilterState(pages, byId, 'missing', 'dim').matchCount).toBe(0)
  })
  it('buildMoveTargets caps ancestor paths in O(1) per node on deep chains and prunes excluded subtrees', () => {
    const depth = 6000
    const chain: PageSummary[] = []
    for (let i = 0; i < depth; i++) {
      chain.push(
        summary(`n-${i}`, {
          title: `Level ${i}`,
          parentId: i === 0 ? null : `n-${i - 1}`,
          position: 0
        })
      )
    }
    const deepForest = buildForest(chain)
    const targets = buildMoveTargets(deepForest)
    expect(targets).toHaveLength(depth)
    expect(targets[0]?.path).toBeUndefined()
    expect(targets[1]?.path).toBe('Level 0')
    expect(targets[2]?.path).toBe('Level 0 / Level 1')
    expect(targets[3]?.path).toBe('Level 0 / Level 1 / Level 2')
    expect(targets[4]?.path).toBe('Level 0 / … / Level 2 / Level 3')
    expect(targets[depth - 1]?.path).toBe('Level 0 / … / Level 5997 / Level 5998')
    expect(targets[depth - 1]?.searchText).toBe(
      'level 5999 (rich note) level 0 / … / level 5997 / level 5998'
    )

    // Excluding a subtree + current parent prunes the entire tail in one pass.
    const pruned = buildMoveTargets(deepForest, {
      excludeSubtreeId: 'n-3',
      excludeParentId: 'n-2'
    })
    expect(pruned.map((t) => t.id)).toEqual(['n-0', 'n-1'])
  })
})
