import { afterAll, afterEach, beforeAll, describe, expect, it } from 'bun:test'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import {
  act,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  useMemo,
  useRef,
  useState
} from 'react'
import type { NodeApi, NodeRendererProps, TreeApi } from 'react-arborist'
import type { Root } from 'react-dom/client'
import { LAYOUT } from '../src/web/config/index.js'
import { buildForest, type ForestNode } from '../src/web/features/sidebar/tree-model.js'
import type { TreeDensity, TreeSort } from '../src/web/features/workspace/layout-preferences.js'
import { sharedDom } from './utils/dom-harness.js'

let TreeComponent: typeof import('react-arborist').Tree
let createRootFn: typeof import('react-dom/client').createRoot
let dndCore: typeof import('@dnd-kit/core')
let dndSortable: typeof import('@dnd-kit/sortable')

const TITLE_ONLY_MATCH = (node: NodeApi<ForestNode>, term: string): boolean => {
  const q = term.trim().toLowerCase()
  if (!q) return true
  return node.data.page.title.toLowerCase().includes(q)
}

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

function makeCorpus(count: number): PageSummary[] {
  const rootCount = count >= 5000 ? 100 : 50
  const pageTypes: PageSummary['pageType'][] = ['rich', 'markdown', 'html', 'diagram']
  const pages: PageSummary[] = []
  for (let i = 0; i < count; i++) {
    const id = `pg-${String(i).padStart(5, '0')}`
    let parentId: string | null = null
    let position = i
    if (i >= rootCount && i < rootCount * 6) {
      const parentIdx = (i - rootCount) % rootCount
      parentId = `pg-${String(parentIdx).padStart(5, '0')}`
      position = Math.floor((i - rootCount) / rootCount)
    } else if (i >= rootCount * 6) {
      const level1Span = rootCount * 5
      const parentIdx = rootCount + ((i - rootCount * 6) % level1Span)
      parentId = `pg-${String(parentIdx).padStart(5, '0')}`
      position = Math.floor((i - rootCount * 6) / level1Span)
    }
    const day = String((i % 28) + 1).padStart(2, '0')
    pages.push({
      id,
      title: i === 0 ? 'Alpha Landing Overview' : `Topic Node ${String(i).padStart(5, '0')}`,
      pageType: pageTypes[i % pageTypes.length],
      parentId,
      position,
      icon: null,
      color: null,
      isTemplate: i % 17 === 0,
      isSnippet: i % 19 === 0,
      backlinkCount: i % 5,
      preview: '',
      deletedAt: null,
      version: 1,
      createdAt: `2026-03-${day}T10:00:00Z`,
      updatedAt: `2026-04-${day}T12:00:00Z`
    })
  }
  return pages
}

interface SpikeTreeProps {
  pages: readonly PageSummary[]
  initialExpandedIds?: readonly string[]
  density?: TreeDensity
  sort?: TreeSort
  branchSorts?: ReadonlyMap<string, TreeSort>
  filterTerm?: string
  filterMode?: 'hide' | 'dim'
  width?: number
  height?: number
  paddingBottom?: number
  activePageId?: string | null
  cutIds?: ReadonlySet<string>
  onActiveChange?: (id: string) => void
  onSelectedChange?: (ids: string[]) => void
  onClearCut?: () => void
  onRename?: (id: string, name: string) => void
  onTreeRef?: (api: TreeApi<ForestNode> | null) => void
  onMountCounter?: () => void
}

function SpikeNode({
  node,
  style,
  dragHandle,
  activePageId,
  cutIds,
  filterMode,
  filterTerm,
  rowHeight,
  onActiveChange
}: NodeRendererProps<ForestNode> & {
  activePageId: string | null
  cutIds: ReadonlySet<string>
  filterMode: 'hide' | 'dim'
  filterTerm: string
  rowHeight: number
  onActiveChange: (id: string) => void
}) {
  const hasChildren = (node.children?.length ?? 0) > 0
  const dimmed =
    filterMode === 'dim' && filterTerm.trim().length > 0 && !TITLE_ONLY_MATCH(node, filterTerm)

  const handleRowClick = (event: ReactMouseEvent<HTMLDivElement>): void => {
    event.stopPropagation()
    node.focus()
    if (event.ctrlKey || event.metaKey) {
      if (node.isSelected) node.deselect()
      else node.selectMulti()
      return
    }
    if (event.shiftKey) {
      node.selectContiguous()
      return
    }
    onActiveChange(node.id)
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: parent RowContainer owns role="treeitem" and tree keyboard handling
    // biome-ignore lint/a11y/useKeyWithClickEvents: keyboard activation is handled at the tree level
    <div
      ref={dragHandle}
      style={{
        ...style,
        height: rowHeight,
        display: 'flex',
        alignItems: 'center',
        overflow: 'hidden',
        minWidth: 0
      }}
      data-testid="spike-row"
      data-node-id={node.id}
      data-is-internal={String(node.isInternal)}
      data-has-children={String(hasChildren)}
      data-active={String(activePageId === node.id)}
      data-selected={String(node.isSelected)}
      data-cut={String(cutIds.has(node.id))}
      data-dimmed={String(dimmed)}
      data-editing={String(node.isEditing)}
      data-row-height={String(rowHeight)}
      onClick={handleRowClick}
    >
      {hasChildren ? (
        <button
          type="button"
          data-testid="disclosure"
          aria-expanded={node.isOpen}
          onClick={(e) => {
            e.stopPropagation()
            node.toggle()
          }}
        >
          {node.isOpen ? 'v' : '>'}
        </button>
      ) : (
        <span data-testid="disclosure-spacer" aria-hidden="true" />
      )}
      {node.isEditing ? (
        <input
          data-testid="rename-input"
          defaultValue={node.data.page.title}
          onKeyDown={(e) => {
            if (e.key === 'Enter') node.submit(e.currentTarget.value)
            if (e.key === 'Escape') node.reset()
          }}
        />
      ) : (
        <span
          data-testid="row-title"
          style={{
            flex: 1,
            minWidth: 0,
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap'
          }}
        >
          {node.data.page.title}
        </span>
      )}
    </div>
  )
}

function ArboristSpikeTree({
  pages,
  initialExpandedIds = [],
  density = 'relaxed',
  sort = 'manual',
  branchSorts,
  filterTerm = '',
  filterMode = 'hide',
  width = LAYOUT.treePaneWidth,
  height = 640,
  paddingBottom = 44,
  activePageId: controlledActive = null,
  cutIds: controlledCut,
  onActiveChange,
  onSelectedChange,
  onClearCut,
  onRename,
  onTreeRef
}: SpikeTreeProps) {
  const treeRef = useRef<TreeApi<ForestNode> | null>(null)
  const [internalActive, setInternalActive] = useState<string | null>(controlledActive)
  const activePageId = onActiveChange ? controlledActive : internalActive
  const cutIds = controlledCut ?? EMPTY_SET

  const data = useMemo(() => buildForest(pages, { sort, branchSorts }), [pages, sort, branchSorts])
  const initialOpenState = useMemo(() => {
    const map: Record<string, boolean> = {}
    for (const id of initialExpandedIds) map[id] = true
    return map
  }, [initialExpandedIds])

  const rowHeight = density === 'dense' ? LAYOUT.treeRowHeightDense : LAYOUT.treeRowHeight

  const setActive = (id: string): void => {
    if (onActiveChange) onActiveChange(id)
    else setInternalActive(id)
  }

  const handleKeyDownCapture = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    const tree = treeRef.current
    if (!tree || tree.isEditing) return
    if (e.nativeEvent.isComposing) return
    const target = e.target
    if (
      target instanceof Element &&
      target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])")
    ) {
      return
    }
    if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && !e.shiftKey && !e.altKey) {
      e.preventDefault()
      e.stopPropagation()
      const focused = tree.focusedNode
      if (focused) setActive(focused.id)
      return
    }
    if (e.key === 'F2') {
      e.preventDefault()
      e.stopPropagation()
      const focused = tree.focusedNode
      if (focused) void tree.edit(focused)
      return
    }
    if (e.key === ' ') {
      if (target instanceof Element && target.closest('button')) return
      e.preventDefault()
      e.stopPropagation()
      const focused = tree.focusedNode
      if (focused) {
        if (focused.isSelected) tree.deselect(focused)
        else tree.selectMulti(focused)
      }
      return
    }
    if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      if (cutIds.size > 0) {
        onClearCut?.()
      } else {
        tree.deselectAll()
      }
    }
  }

  return (
    <div
      data-testid="spike-sidebar"
      style={{ width, height, display: 'flex', flexDirection: 'column', overflow: 'hidden' }}
      onKeyDownCapture={handleKeyDownCapture}
    >
      <TreeComponent<ForestNode>
        ref={(api) => {
          const next = api ?? null
          treeRef.current = next
          onTreeRef?.(next)
        }}
        data={data}
        idAccessor={(node) => node.page.id}
        openByDefault={false}
        initialOpenState={initialOpenState}
        selectionFollowsFocus={false}
        rowHeight={rowHeight}
        width={width}
        height={height}
        paddingBottom={paddingBottom}
        dndId="rtwiki-page-tree-spike"
        searchTerm={filterMode === 'hide' ? filterTerm : undefined}
        searchMatch={TITLE_ONLY_MATCH}
        onRename={({ id, name }) => onRename?.(id, name)}
        onSelect={(nodes) => onSelectedChange?.(nodes.map((n) => n.id))}
      >
        {(props) => (
          <SpikeNode
            {...props}
            activePageId={activePageId}
            cutIds={cutIds}
            filterMode={filterMode}
            filterTerm={filterTerm}
            rowHeight={rowHeight}
            onActiveChange={setActive}
          />
        )}
      </TreeComponent>
    </div>
  )
}

const EMPTY_SET: ReadonlySet<string> = new Set()

function SortableStub({ id, testId }: { id: string; testId: string }) {
  const { attributes, listeners, setNodeRef } = dndSortable.useSortable({ id })
  return (
    <div ref={setNodeRef} data-testid={testId} {...attributes} {...listeners}>
      {id}
    </div>
  )
}

function DndCoexistenceHarness({
  pages,
  onFileDrop
}: {
  pages: readonly PageSummary[]
  onFileDrop: (names: string[]) => void
}) {
  const { DndContext, PointerSensor, closestCenter, useSensor, useSensors } = dndCore
  const { SortableContext, horizontalListSortingStrategy, rectSortingStrategy } = dndSortable
  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 4 } }))
  return (
    <div data-testid="coexistence-shell">
      <DndContext sensors={sensors} collisionDetection={closestCenter}>
        <SortableContext items={['tab-1', 'tab-2']} strategy={horizontalListSortingStrategy}>
          <SortableStub id="tab-1" testId="tab-stub-1" />
          <SortableStub id="tab-2" testId="tab-stub-2" />
        </SortableContext>
      </DndContext>

      <ArboristSpikeTree pages={pages} />

      <DndContext sensors={sensors} collisionDetection={closestCenter}>
        <SortableContext items={['block-1', 'block-2']} strategy={rectSortingStrategy}>
          <SortableStub id="block-1" testId="diagram-block-1" />
          <SortableStub id="block-2" testId="diagram-block-2" />
        </SortableContext>
      </DndContext>

      <section
        aria-label="BlockNote dropzone"
        data-testid="blocknote-dropzone"
        onDragOver={(e) => e.preventDefault()}
        onDrop={(e) => {
          e.preventDefault()
          const files = Array.from(e.dataTransfer?.files ?? []).map((f) => f.name)
          onFileDrop(files)
        }}
      />
    </div>
  )
}

let container: HTMLDivElement | null = null
let root: Root | null = null

const savedGlobals: Record<string, unknown> = {}
const GLOBAL_KEYS = [
  'IS_REACT_ACT_ENVIRONMENT',
  'KeyboardEvent',
  'MouseEvent',
  'Event',
  'HTMLElement',
  'SVGElement',
  'getComputedStyle',
  'requestAnimationFrame',
  'cancelAnimationFrame',
  'ResizeObserver'
] as const

beforeAll(async () => {
  const dom = sharedDom()
  const g = globalThis as unknown as Record<string, unknown>
  for (const key of GLOBAL_KEYS) {
    savedGlobals[key] = g[key]
  }
  g.IS_REACT_ACT_ENVIRONMENT = true
  g.KeyboardEvent = dom.window.KeyboardEvent
  g.MouseEvent = dom.window.MouseEvent
  g.Event = dom.window.Event
  g.HTMLElement = dom.window.HTMLElement
  g.SVGElement = dom.window.SVGElement
  g.getComputedStyle = dom.window.getComputedStyle.bind(dom.window)
  g.requestAnimationFrame = (cb: FrameRequestCallback) => setTimeout(() => cb(performance.now()), 0)
  g.cancelAnimationFrame = (id: number) => clearTimeout(id)
  if (!g.ResizeObserver) {
    g.ResizeObserver = class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    }
  }
  const [arboristMod, reactDomClientMod, coreMod, sortableMod] = await Promise.all([
    import('react-arborist'),
    import('react-dom/client'),
    import('@dnd-kit/core'),
    import('@dnd-kit/sortable')
  ])
  TreeComponent = arboristMod.Tree
  createRootFn = reactDomClientMod.createRoot
  dndCore = coreMod
  dndSortable = sortableMod
})

afterAll(() => {
  const g = globalThis as unknown as Record<string, unknown>
  for (const key of GLOBAL_KEYS) {
    if (savedGlobals[key] === undefined) {
      delete g[key]
    } else {
      g[key] = savedGlobals[key]
    }
  }
})

afterEach(() => {
  if (root) {
    act(() => {
      root?.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
})

function mount(element: React.ReactElement): HTMLDivElement {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRootFn(container)
  act(() => {
    root?.render(element)
  })
  return container
}

function rerender(element: React.ReactElement): void {
  act(() => {
    root?.render(element)
  })
}

describe('WP-3A Phase 2: react-arborist@5.3.4 Go/No-Go spike', () => {
  it('seeds openByDefault={false} + initialOpenState and preserves open state across controlled refresh', () => {
    const pages = makeCorpus(120)
    const refBox: { api: TreeApi<ForestNode> | null } = { api: null }
    mount(
      <ArboristSpikeTree
        pages={pages}
        initialExpandedIds={['pg-00000']}
        onTreeRef={(t) => {
          refBox.api = t
        }}
      />
    )
    expect(refBox.api).not.toBeNull()
    expect(refBox.api?.isOpen('pg-00000')).toBe(true)
    expect(refBox.api?.isOpen('pg-00001')).toBe(false)

    // Expand another branch dynamically, then pass a brand-new controlled pages array (refetch).
    act(() => {
      refBox.api?.open('pg-00001')
    })
    expect(refBox.api?.isOpen('pg-00001')).toBe(true)

    const refreshed = pages.map((p) =>
      p.id === 'pg-00000' ? { ...p, title: 'Refreshed Root' } : { ...p }
    )
    rerender(
      <ArboristSpikeTree
        pages={refreshed}
        initialExpandedIds={['pg-00000']}
        onTreeRef={(t) => {
          refBox.api = t
        }}
      />
    )
    // Open state survives controlled refresh without remounting.
    expect(refBox.api?.isOpen('pg-00000')).toBe(true)
    expect(refBox.api?.isOpen('pg-00001')).toBe(true)
    expect(refBox.api?.get('pg-00000')?.data.page.title).toBe('Refreshed Root')
  })

  it('children: [] enables drop-into-leaf (isInternal) while disclosure only renders when children.length > 0', () => {
    const pages: PageSummary[] = [
      summary('parent-1', { title: 'Parent Page', position: 0 }),
      summary('child-1', { title: 'Child Page', parentId: 'parent-1', position: 0 }),
      summary('leaf-1', { title: 'Leaf Page', position: 1 })
    ]
    const refBox: { api: TreeApi<ForestNode> | null } = { api: null }
    const el = mount(
      <ArboristSpikeTree
        pages={pages}
        onTreeRef={(t) => {
          refBox.api = t
        }}
      />
    )
    const leafNode = refBox.api?.get('leaf-1')
    expect(leafNode?.isInternal).toBe(true) // children: [] -> Arborist permits drop-into-leaf nesting

    const parentRow = el.querySelector('[data-node-id="parent-1"]')
    const leafRow = el.querySelector('[data-node-id="leaf-1"]')
    expect(parentRow?.querySelector('[data-testid="disclosure"]')).not.toBeNull()
    expect(leafRow?.querySelector('[data-testid="disclosure"]')).toBeNull()
    expect(leafRow?.getAttribute('data-is-internal')).toBe('true')
    expect(leafRow?.getAttribute('data-has-children')).toBe('false')
  })

  it('selectionFollowsFocus={false} keeps activePageId separate from bulk selectedIds', () => {
    const pages = makeCorpus(30)
    const state: {
      api: TreeApi<ForestNode> | null
      activeId: string | null
      selectedIds: string[]
    } = { api: null, activeId: null, selectedIds: [] }
    const el = mount(
      <ArboristSpikeTree
        pages={pages}
        activePageId={state.activeId}
        onActiveChange={(id) => {
          state.activeId = id
        }}
        onSelectedChange={(ids) => {
          state.selectedIds = ids
        }}
        onTreeRef={(t) => {
          state.api = t
        }}
      />
    )

    // Plain click opens page without selecting it for bulk actions.
    const row0 = el.querySelector('[data-node-id="pg-00000"]') as HTMLElement
    act(() => {
      row0.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(state.activeId).toBe('pg-00000')
    expect(state.selectedIds).toEqual([])

    // Ctrl-click row 1 selects it without changing activePageId.
    const row1 = el.querySelector('[data-node-id="pg-00001"]') as HTMLElement
    act(() => {
      row1.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(state.activeId).toBe('pg-00000')
    expect(state.selectedIds).toEqual(['pg-00001'])

    // Moving focus via TreeApi does NOT alter bulk selection or activePageId.
    act(() => {
      state.api?.focus('pg-00002')
    })
    expect(state.api?.focusedNode?.id).toBe('pg-00002')
    expect(state.activeId).toBe('pg-00000')
    expect(state.selectedIds).toEqual(['pg-00001'])
  })

  it('keyboard overrides: Enter=open, F2=rename, Space=select (yields on button), Escape cancels cut before selection', () => {
    const pages = makeCorpus(60)
    const state: {
      api: TreeApi<ForestNode> | null
      activeId: string | null
      selectedIds: string[]
      cutIds: Set<string>
    } = { api: null, activeId: null, selectedIds: [], cutIds: new Set(['pg-00001']) }

    const renderTree = () => (
      <ArboristSpikeTree
        pages={pages}
        activePageId={state.activeId}
        cutIds={state.cutIds}
        onActiveChange={(id) => {
          state.activeId = id
        }}
        onSelectedChange={(ids) => {
          state.selectedIds = ids
        }}
        onClearCut={() => {
          state.cutIds = new Set()
        }}
        onTreeRef={(t) => {
          state.api = t
        }}
      />
    )
    const el = mount(renderTree())
    const treeEl = el.querySelector('[role="tree"]') as HTMLElement

    act(() => {
      state.api?.focus('pg-00000')
    })

    // Enter = open (NOT rename)
    act(() => {
      treeEl.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(state.activeId).toBe('pg-00000')
    expect(state.api?.isEditing).toBe(false)

    // Space = toggle selection (NOT expand/collapse on parent pg-00000)
    expect(state.api?.isOpen('pg-00000')).toBe(false)
    act(() => {
      treeEl.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }))
    })
    expect(state.selectedIds).toEqual(['pg-00000'])
    expect(state.api?.isOpen('pg-00000')).toBe(false)

    // Space on a <button> yields to the button and does NOT toggle selection
    const disclosureBtn = el.querySelector(
      '[data-node-id="pg-00000"] [data-testid="disclosure"]'
    ) as HTMLButtonElement
    expect(disclosureBtn).not.toBeNull()
    act(() => {
      disclosureBtn.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }))
    })
    expect(state.selectedIds).toEqual(['pg-00000']) // unchanged

    // First Escape cancels cut ONLY, keeping selection intact
    act(() => {
      treeEl.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(state.cutIds.size).toBe(0)
    expect(state.selectedIds).toEqual(['pg-00000'])

    // Re-render with empty cutIds; second Escape clears selection
    rerender(renderTree())
    act(() => {
      treeEl.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(state.selectedIds).toEqual([])

    // F2 enters inline rename
    act(() => {
      treeEl.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true }))
    })
    expect(state.api?.isEditing).toBe(true)
    expect(state.api?.get('pg-00000')?.isEditing).toBe(true)
  })

  it('title-only searchMatch works in both hide and dim modes and never matches IDs, types, dates, or flags', () => {
    const pages: PageSummary[] = [
      summary('secret-uuid-999', {
        title: 'Quarterly Budget Notes',
        pageType: 'diagram',
        position: 0,
        isTemplate: true,
        isSnippet: true,
        backlinkCount: 7,
        createdAt: '2026-07-15T00:00:00Z',
        updatedAt: '2026-08-22T00:00:00Z'
      }),
      summary('other-uuid-111', {
        title: 'Grocery List',
        position: 1
      })
    ]
    const refBox: { api: TreeApi<ForestNode> | null } = { api: null }
    const el = mount(
      <ArboristSpikeTree
        pages={pages}
        filterMode="hide"
        filterTerm="budget"
        onTreeRef={(t) => {
          refBox.api = t
        }}
      />
    )
    expect(refBox.api?.visibleNodes.map((n) => n.id)).toEqual(['secret-uuid-999'])

    // Negative assertions: ID, pageType, createdAt/updatedAt date, and template/snippet flags MUST NOT match.
    for (const forbidden of ['secret-uuid-999', 'diagram', '2026-07-15', '2026-08-22', 'true']) {
      rerender(
        <ArboristSpikeTree
          pages={pages}
          filterMode="hide"
          filterTerm={forbidden}
          onTreeRef={(t) => {
            refBox.api = t
          }}
        />
      )
      expect(refBox.api?.visibleNodes.length).toBe(0)
    }

    // Dim mode keeps all rows visible and dims non-matching rows using the same predicate.
    rerender(
      <ArboristSpikeTree
        pages={pages}
        filterMode="dim"
        filterTerm="budget"
        onTreeRef={(t) => {
          refBox.api = t
        }}
      />
    )
    expect(refBox.api?.visibleNodes.length).toBe(2)
    expect(el.querySelector('[data-node-id="secret-uuid-999"]')?.getAttribute('data-dimmed')).toBe(
      'false'
    )
    expect(el.querySelector('[data-node-id="other-uuid-111"]')?.getAttribute('data-dimmed')).toBe(
      'true'
    )
  })

  it('honors fixed relaxed/dense row heights, narrow-sidebar ellipsis styles, and bottom padding', () => {
    const pages = makeCorpus(40)
    const el = mount(
      <ArboristSpikeTree
        pages={pages}
        density="relaxed"
        width={LAYOUT.treePaneMinWidth}
        paddingBottom={44}
      />
    )
    const firstRow = el.querySelector('[data-testid="spike-row"]') as HTMLElement
    const titleEl = firstRow.querySelector('[data-testid="row-title"]') as HTMLElement
    expect(firstRow.getAttribute('data-row-height')).toBe(String(LAYOUT.treeRowHeight))
    expect(firstRow.style.height).toBe(`${LAYOUT.treeRowHeight}px`)
    expect(titleEl.style.textOverflow).toBe('ellipsis')
    expect(titleEl.style.overflow).toBe('hidden')
    expect(titleEl.style.whiteSpace).toBe('nowrap')

    rerender(
      <ArboristSpikeTree
        pages={pages}
        density="dense"
        width={LAYOUT.treePaneMinWidth}
        paddingBottom={44}
      />
    )
    const denseRow = el.querySelector('[data-testid="spike-row"]') as HTMLElement
    expect(denseRow.getAttribute('data-row-height')).toBe(String(LAYOUT.treeRowHeightDense))
    expect(denseRow.style.height).toBe(`${LAYOUT.treeRowHeightDense}px`)
  })

  it('coexists cleanly with sibling @dnd-kit DndContexts (tab-strip, diagram-blocks) and HTML5 BlockNote file drops', () => {
    const pages = makeCorpus(20)
    let droppedFiles: string[] = []
    const el = mount(
      <DndCoexistenceHarness
        pages={pages}
        onFileDrop={(names) => {
          droppedFiles = names
        }}
      />
    )
    expect(el.querySelector('[data-testid="tab-stub-1"]')).not.toBeNull()
    expect(el.querySelector('[data-testid="diagram-block-1"]')).not.toBeNull()
    expect(el.querySelector('[role="tree"]')).not.toBeNull()

    // Simulate an HTML5 file drop on the BlockNote dropzone without interfering with Arborist.
    const dropzone = el.querySelector('[data-testid="blocknote-dropzone"]') as HTMLElement
    const dropEvent = new Event('drop', { bubbles: true, cancelable: true }) as Event & {
      dataTransfer: { files: Array<{ name: string }> }
    }
    Object.defineProperty(dropEvent, 'dataTransfer', {
      value: { files: [{ name: 'notes.png' }] }
    })
    act(() => {
      dropzone.dispatchEvent(dropEvent)
    })
    expect(droppedFiles).toEqual(['notes.png'])
  })

  for (const corpusSize of [1000, 5000] as const) {
    it(`virtualizes and benchmarks ${corpusSize}-page corpus (initial render, expand/collapse, filter, sort)`, () => {
      const pages = makeCorpus(corpusSize)
      const refBox: { api: TreeApi<ForestNode> | null } = { api: null }

      const t0 = performance.now()
      const el = mount(
        <ArboristSpikeTree
          pages={pages}
          onTreeRef={(t) => {
            refBox.api = t
          }}
        />
      )
      const initialRenderMs = performance.now() - t0
      const renderedDomRows = el.querySelectorAll('[data-testid="spike-row"]').length
      expect(renderedDomRows).toBeGreaterThan(0)
      expect(renderedDomRows).toBeLessThan(60) // Virtualized!

      // Expand/collapse all actual parents (children.length > 0) — avoids
      // dispatching open/close on 4,400+ leaf nodes that carry `children: []`.
      const openParentIds: string[] = []
      const collectParents = (node: NodeApi<ForestNode>): void => {
        if (node.children && node.children.length > 0) {
          if (!node.isRoot) openParentIds.push(node.id)
          for (const child of node.children) collectParents(child)
        }
      }
      if (refBox.api) collectParents(refBox.api.root)

      const tExpand = performance.now()
      act(() => {
        for (const id of openParentIds) refBox.api?.open(id, false)
        refBox.api?.redrawList()
      })
      const expandAllMs = performance.now() - tExpand
      expect(refBox.api?.visibleNodes.length).toBe(corpusSize)
      expect(el.querySelectorAll('[data-testid="spike-row"]').length).toBeLessThan(60)

      const tCollapse = performance.now()
      act(() => {
        for (const id of openParentIds) refBox.api?.close(id, false)
        refBox.api?.redrawList()
      })
      const collapseAllMs = performance.now() - tCollapse
      expect(refBox.api?.visibleNodes.length).toBe(corpusSize >= 5000 ? 100 : 50)

      // Filter timing (hide mode)
      const tFilter = performance.now()
      rerender(
        <ArboristSpikeTree
          pages={pages}
          filterMode="hide"
          filterTerm="0042"
          onTreeRef={(t) => {
            refBox.api = t
          }}
        />
      )
      const filterMs = performance.now() - tFilter
      expect(refBox.api?.visibleNodes.length).toBeGreaterThan(0)
      expect(refBox.api?.visibleNodes.length).toBeLessThan(corpusSize)

      // Sort timing (title-desc)
      const tSort = performance.now()
      rerender(
        <ArboristSpikeTree
          pages={pages}
          sort="title-desc"
          onTreeRef={(t) => {
            refBox.api = t
          }}
        />
      )
      const sortMs = performance.now() - tSort
      expect(refBox.api?.visibleNodes[0]?.data.page.title.startsWith('Topic Node')).toBe(true)

      console.info(
        `[arborist-spike-jsdom ${corpusSize}] initial=${initialRenderMs.toFixed(1)}ms expandAll=${expandAllMs.toFixed(1)}ms collapseAll=${collapseAllMs.toFixed(1)}ms filter=${filterMs.toFixed(1)}ms sort=${sortMs.toFixed(1)}ms domRows=${renderedDomRows}`
      )
    })
  }
})
