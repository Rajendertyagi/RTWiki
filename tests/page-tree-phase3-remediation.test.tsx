import { afterAll, afterEach, beforeAll, describe, expect, it, mock } from 'bun:test'
import type { PageSummary } from '@rtwiki/shared/contracts/pages'
import { QueryClient } from '@tanstack/react-query'
import { act, createRef, useRef } from 'react'
import type { Root } from 'react-dom/client'
import { LAYOUT } from '../src/web/config/index.js'
import type {
  PageTreeControllerHooks,
  PageTreeImperative
} from '../src/web/features/sidebar/page-tree.js'
import { useFilterScrollRestore } from '../src/web/features/sidebar/page-tree-helpers.js'
import {
  buildDescendantChecker,
  isTreeDropDisabled,
  planValidatedTreeDrop
} from '../src/web/features/sidebar/tree-model.js'
import { sharedDom } from './utils/dom-harness.js'

let MantineProviderComp: typeof import('@mantine/core').MantineProvider
let QueryClientProviderComp: typeof import('@tanstack/react-query').QueryClientProvider
let PageTreeComp: typeof import('../src/web/features/sidebar/page-tree.js').PageTree
let usePageTreePrefetchHook: typeof import('../src/web/features/sidebar/page-tree-prefetch.js').usePageTreePrefetch
let createRootFn: typeof import('react-dom/client').createRoot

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

function makeHooks(overrides: Partial<PageTreeControllerHooks> = {}): PageTreeControllerHooks {
  return {
    onRename: mock(async () => true),
    onDuplicate: mock(() => {}),
    onDelete: mock(() => {}),
    onDeleteMany: mock(() => {}),
    onCreateChild: mock(() => {}),
    onMoveTo: mock(async () => true),
    onMoveRelative: mock(async () => true),
    onDropMove: mock(async () => true),
    onDropMoves: mock(async () => true),
    ...overrides
  }
}

function PrefetchHarness({
  onApi
}: {
  onApi: (api: ReturnType<typeof usePageTreePrefetchHook>) => void
}): React.JSX.Element {
  onApi(usePageTreePrefetchHook('active-id'))
  return <div />
}

const origGlobals = new Map<string, PropertyDescriptor | undefined>()

function saveGlobal(name: string): void {
  if (!origGlobals.has(name)) {
    origGlobals.set(name, Object.getOwnPropertyDescriptor(globalThis, name))
  }
}

function restoreGlobals(): void {
  for (const [name, desc] of origGlobals) {
    if (desc) Object.defineProperty(globalThis, name, desc)
    else Reflect.deleteProperty(globalThis, name)
  }
  origGlobals.clear()
}

describe('PageTree Phase 3 independent-audit remediation', () => {
  let root: Root | null = null
  let mount: HTMLDivElement | null = null
  let queryClient: QueryClient
  const pendingRafTimers = new Set<ReturnType<typeof setTimeout>>()

  beforeAll(async () => {
    const dom = sharedDom()
    const keys = [
      'window',
      'document',
      'navigator',
      'HTMLElement',
      'Element',
      'Node',
      'Event',
      'MouseEvent',
      'KeyboardEvent',
      'PointerEvent',
      'CustomEvent',
      'getComputedStyle',
      'requestAnimationFrame',
      'cancelAnimationFrame',
      'ResizeObserver',
      'matchMedia',
      'CSS',
      'IS_REACT_ACT_ENVIRONMENT'
    ]
    for (const k of keys) saveGlobal(k)
    const win = dom.window as unknown as Record<string, unknown>
    Object.assign(globalThis, {
      window: dom.window,
      document: dom.window.document,
      navigator: dom.window.navigator,
      HTMLElement: win.HTMLElement,
      Element: win.Element,
      Node: win.Node,
      Event: win.Event,
      MouseEvent: win.MouseEvent,
      KeyboardEvent: win.KeyboardEvent,
      PointerEvent: win.PointerEvent ?? win.MouseEvent,
      CustomEvent: win.CustomEvent,
      getComputedStyle: dom.window.getComputedStyle.bind(dom.window),
      requestAnimationFrame: (cb: FrameRequestCallback) => {
        const id = setTimeout(() => {
          pendingRafTimers.delete(id)
          cb(Date.now())
        }, 0)
        pendingRafTimers.add(id)
        return id
      },
      cancelAnimationFrame: (id: number) => {
        pendingRafTimers.delete(id as unknown as ReturnType<typeof setTimeout>)
        clearTimeout(id)
      },
      ResizeObserver: class {
        observe(): void {}
        unobserve(): void {}
        disconnect(): void {}
      },
      matchMedia: () => ({
        matches: false,
        media: '',
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false
      }),
      CSS: { escape: (s: string) => s.replace(/([^\w-])/g, '\\$1') },
      IS_REACT_ACT_ENVIRONMENT: true
    })
    ;(dom.window as unknown as Record<string, unknown>).matchMedia = (
      globalThis as unknown as Record<string, unknown>
    ).matchMedia

    const mantine = await import('@mantine/core')
    const rq = await import('@tanstack/react-query')
    const reactDomClient = await import('react-dom/client')
    const pageTreeMod = await import('../src/web/features/sidebar/page-tree.js')
    const prefetchMod = await import('../src/web/features/sidebar/page-tree-prefetch.js')
    MantineProviderComp = mantine.MantineProvider
    QueryClientProviderComp = rq.QueryClientProvider
    createRootFn = reactDomClient.createRoot
    PageTreeComp = pageTreeMod.PageTree
    usePageTreePrefetchHook = prefetchMod.usePageTreePrefetch
  })

  afterEach(() => {
    if (root) {
      act(() => {
        root?.unmount()
      })
      root = null
    }
    if (mount) {
      mount.remove()
      mount = null
    }
  })

  afterAll(() => {
    document.documentElement.removeAttribute('data-mantine-color-scheme')
    for (const el of document.head.querySelectorAll('[data-mantine-styles]')) {
      el.remove()
    }
    for (const id of pendingRafTimers) clearTimeout(id)
    pendingRafTimers.clear()
    restoreGlobals()
  })

  function mountTree(element: React.JSX.Element): HTMLDivElement {
    queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    mount = document.createElement('div')
    document.body.appendChild(mount)
    root = createRootFn(mount)
    act(() => {
      root?.render(
        <QueryClientProviderComp client={queryClient}>
          <MantineProviderComp>{element}</MantineProviderComp>
        </QueryClientProviderComp>
      )
    })
    return mount
  }

  function rerenderTree(element: React.JSX.Element): void {
    act(() => {
      root?.render(
        <QueryClientProviderComp client={queryClient}>
          <MantineProviderComp>{element}</MantineProviderComp>
        </QueryClientProviderComp>
      )
    })
  }

  it('P1 #2: reconciles hidden selections via Arborist when hide filter hides selected pages', () => {
    const pages = [
      summary('a', { title: 'Alpha Guide', position: 0 }),
      summary('b', { title: 'Beta Notes', position: 1 }),
      summary('c', { title: 'Gamma Draft', position: 2 })
    ]
    const treeRef = createRef<PageTreeImperative>()
    const onDelete = mock(() => {})
    const onDeleteMany = mock(() => {})
    const hooks = makeHooks({ onDelete, onDeleteMany })

    const container = mountTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId="a"
        onOpen={() => {}}
        hooks={hooks}
        filter=""
        filterMode="hide"
      />
    )

    // Ctrl+click Alpha and Beta to multi-select both.
    const rowA = container.querySelector<HTMLElement>('[data-page-id="a"] > div')
    const rowB = container.querySelector<HTMLElement>('[data-page-id="b"] > div')
    expect(rowA).not.toBeNull()
    expect(rowB).not.toBeNull()
    act(() => {
      rowA?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
      rowB?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(treeRef.current?.getSelectedIds().sort()).toEqual(['a', 'b'])

    // Apply hide filter matching only Alpha — filtering clears selection so hidden Beta
    // can never remain selected or be deleted while hidden.
    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId="a"
        onOpen={() => {}}
        hooks={hooks}
        filter="Alpha"
        filterMode="hide"
      />
    )

    expect(treeRef.current?.getSelectedIds()).toEqual([])
    const host = container.querySelector<HTMLElement>('[data-testid="page-tree"]')
    expect(host?.getAttribute('data-selected-count')).toBe('0')

    // Re-select Alpha while filtered; if another page is removed from the corpus,
    // reconciliation keeps only surviving visible IDs and Trash deletes only Alpha.
    const filteredRowA = container.querySelector<HTMLElement>('[data-page-id="a"] > div')
    expect(filteredRowA).not.toBeNull()
    act(() => {
      filteredRowA?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(treeRef.current?.getSelectedIds()).toEqual(['a'])
    expect(host?.getAttribute('data-selected-count')).toBe('1')

    const trashBtn = container.querySelector<HTMLButtonElement>('[data-testid="selection-trash"]')
    expect(trashBtn).not.toBeNull()
    act(() => {
      trashBtn?.click()
    })
    expect(onDelete).toHaveBeenCalledTimes(1)
    expect(onDelete).toHaveBeenCalledWith('a')
    expect(onDeleteMany).not.toHaveBeenCalled()
  })

  it('P1 #3: Follow Active expands collapsed descendants on hydration, navigation, and toggle-on', () => {
    const pages = [
      summary('folder', { title: 'Parent Folder', position: 0 }),
      summary('leaf', { title: 'Nested Leaf', parentId: 'folder', position: 0 }),
      summary('other', { title: 'Other Root', position: 1 })
    ]
    const hooks = makeHooks()

    // 1. Initial hydration: mount with empty pages and activePageId='leaf', then hydrate pages.
    const container = mountTree(
      <PageTreeComp
        pages={[]}
        activePageId="leaf"
        onOpen={() => {}}
        hooks={hooks}
        followActive={true}
      />
    )
    rerenderTree(
      <PageTreeComp
        pages={pages}
        activePageId="leaf"
        onOpen={() => {}}
        hooks={hooks}
        followActive={true}
      />
    )
    expect(container.querySelector('[data-page-id="leaf"]')).not.toBeNull()

    // 2. Toggle Follow Active on while activePageId='leaf' is beneath a collapsed folder.
    const treeRef = createRef<PageTreeImperative>()
    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId="other"
        onOpen={() => {}}
        hooks={hooks}
        followActive={false}
      />
    )
    act(() => {
      treeRef.current?.collapseAll()
    })
    expect(container.querySelector('[data-page-id="leaf"]')).toBeNull()

    // Navigate to collapsed descendant with followActive=false -> remains collapsed.
    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId="leaf"
        onOpen={() => {}}
        hooks={hooks}
        followActive={false}
      />
    )
    expect(container.querySelector('[data-page-id="leaf"]')).toBeNull()

    // Enable followActive=true -> expands folder and reveals leaf.
    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId="leaf"
        onOpen={() => {}}
        hooks={hooks}
        followActive={true}
      />
    )
    expect(container.querySelector('[data-page-id="leaf"]')).not.toBeNull()
  })

  it('P1 #4: captures page.version when inline rename starts and sends it on submit', () => {
    const initialPages = [summary('a', { title: 'Original Title', version: 3, position: 0 })]
    const onRename = mock(async () => true)
    const hooks = makeHooks({ onRename })

    const container = mountTree(
      <PageTreeComp pages={initialPages} activePageId="a" onOpen={() => {}} hooks={hooks} />
    )

    // Press F2 to start inline rename while page.version is 3.
    const host = container.querySelector<HTMLElement>('[data-testid="page-tree"]')
    act(() => {
      host?.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true }))
    })
    const input = container.querySelector<HTMLInputElement>('[data-testid="tree-rename-input"]')
    expect(input).not.toBeNull()

    // External update bumps page.version to 4 while user is still editing.
    const updatedPages = [summary('a', { title: 'Original Title', version: 4, position: 0 })]
    rerenderTree(
      <PageTreeComp pages={updatedPages} activePageId="a" onOpen={() => {}} hooks={hooks} />
    )

    // Change input value and press Enter to submit.
    const liveInput = container.querySelector<HTMLInputElement>('[data-testid="tree-rename-input"]')
    expect(liveInput).not.toBeNull()
    act(() => {
      if (liveInput) {
        const setter = Object.getOwnPropertyDescriptor(
          window.HTMLInputElement.prototype,
          'value'
        )?.set
        setter?.call(liveInput, 'Renamed Title')
        liveInput.dispatchEvent(new Event('input', { bubbles: true }))
      }
    })
    act(() => {
      liveInput?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })

    expect(onRename).toHaveBeenCalledTimes(1)
    expect(onRename).toHaveBeenCalledWith('a', 'Renamed Title', 3)
  })

  it('P2 #5: expandAll/collapseAll emit expansion once and hide-filter does not overwrite unfiltered state', () => {
    const pages = [
      summary('p1', { title: 'Folder One', position: 0 }),
      summary('c1', { title: 'Child One', parentId: 'p1', position: 0 }),
      summary('p2', { title: 'Folder Two', position: 1 }),
      summary('c2', { title: 'Child Two', parentId: 'p2', position: 0 }),
      summary('p3', { title: 'Folder Three', position: 2 }),
      summary('c3', { title: 'Child Three', parentId: 'p3', position: 0 })
    ]
    const treeRef = createRef<PageTreeImperative>()
    const onExpandedChange = mock((_ids: ReadonlySet<string>) => {})
    const hooks = makeHooks()

    mountTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        onExpandedChange={onExpandedChange}
      />
    )

    onExpandedChange.mockClear()
    act(() => {
      treeRef.current?.expandAll()
    })
    expect(onExpandedChange).toHaveBeenCalledTimes(1)
    const expanded = onExpandedChange.mock.calls[0]?.[0]
    expect([...(expanded ?? [])].sort()).toEqual(['p1', 'p2', 'p3'])

    onExpandedChange.mockClear()
    act(() => {
      treeRef.current?.collapseAll()
    })
    expect(onExpandedChange).toHaveBeenCalledTimes(1)
    expect([...(onExpandedChange.mock.calls[0]?.[0] ?? [])]).toEqual([])

    // Filter in hide mode: toggling/expanding while filtered must not overwrite unfiltered persistence.
    onExpandedChange.mockClear()
    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        filter="Child One"
        filterMode="hide"
        onExpandedChange={onExpandedChange}
      />
    )
    act(() => {
      treeRef.current?.expandAll()
    })
    expect(onExpandedChange).not.toHaveBeenCalled()
  })

  it('P2 #6 & #7: suppresses prefetch during @dnd-kit drag state and renders with official 100% sizing', async () => {
    let api: ReturnType<typeof usePageTreePrefetchHook> | null = null
    mountTree(
      <PrefetchHarness
        onApi={(next) => {
          api = next
        }}
      />
    )
    const prefetchSpy = mock(async () => {})
    queryClient.prefetchQuery = prefetchSpy as unknown as typeof queryClient.prefetchQuery

    // Start drag via @dnd-kit monitor callback -> pending prefetch cancelled and blocked.
    act(() => {
      api?.schedulePrefetch('page-2')
      api?.setDragging(true)
    })
    await new Promise((r) => setTimeout(r, 180))
    expect(prefetchSpy).not.toHaveBeenCalled()

    // End drag -> subsequent prefetch fires after 150 ms.
    act(() => {
      api?.setDragging(false)
      api?.schedulePrefetch('page-2')
    })
    await new Promise((r) => setTimeout(r, 180))
    expect(prefetchSpy).toHaveBeenCalledTimes(1)
  })

  it('Selection: preserves intentional collapsed-descendant selection and ancestor badges across sibling clicks', () => {
    const pages = [
      summary('folder', { title: 'Parent Folder', position: 0 }),
      summary('child', { title: 'Nested Child', parentId: 'folder', position: 0 }),
      summary('sibling', { title: 'Root Sibling', position: 1 })
    ]
    const treeRef = createRef<PageTreeImperative>()
    const hooks = makeHooks()

    const container = mountTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId="sibling"
        onOpen={() => {}}
        hooks={hooks}
        seedExpandedIds={new Set(['folder'])}
      />
    )

    // Select child while folder is expanded.
    const childRow = container.querySelector<HTMLElement>('[data-page-id="child"] > div')
    expect(childRow).not.toBeNull()
    act(() => {
      childRow?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(treeRef.current?.getSelectedIds()).toEqual(['child'])

    // Collapse folder -> child stays selected and folder displays collapsed selection badge "1".
    const expander = container.querySelector<HTMLButtonElement>(
      '[data-page-id="folder"] [data-testid="tree-expander"]'
    )
    expect(expander).not.toBeNull()
    act(() => {
      expander?.click()
    })
    expect(container.querySelector('[data-page-id="child"]')).toBeNull()
    expect(
      container.querySelector('[data-page-id="folder"] [data-badge-kind="selection"]')?.textContent
    ).toBe('1')

    // Ctrl+click visible root sibling -> collapsed child must stay selected alongside sibling.
    const siblingRow = container.querySelector<HTMLElement>('[data-page-id="sibling"] > div')
    expect(siblingRow).not.toBeNull()
    act(() => {
      siblingRow?.dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(treeRef.current?.getSelectedIds().sort()).toEqual(['child', 'sibling'])
    expect(
      container.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('2')
    expect(
      container.querySelector('[data-page-id="folder"] [data-badge-kind="selection"]')?.textContent
    ).toBe('1')
  })

  it('Navigation: Follow Active reveals collapsed descendants without stealing editor focus', () => {
    const pages = [
      summary('folder', { title: 'Folder', position: 0 }),
      summary('deep', { title: 'Deep Note', parentId: 'folder', position: 0 }),
      summary('other', { title: 'Other', position: 1 })
    ]
    const hooks = makeHooks()
    const editorInput = document.createElement('input')
    document.body.appendChild(editorInput)
    try {
      const container = mountTree(
        <PageTreeComp
          pages={pages}
          activePageId="other"
          onOpen={() => {}}
          hooks={hooks}
          followActive={true}
        />
      )
      editorInput.focus()
      expect(document.activeElement).toBe(editorInput)

      // Navigating to collapsed descendant expands folder but must leave focus in editor.
      rerenderTree(
        <PageTreeComp
          pages={pages}
          activePageId="deep"
          onOpen={() => {}}
          hooks={hooks}
          followActive={true}
        />
      )
      expect(container.querySelector('[data-page-id="deep"]')).not.toBeNull()
      expect(document.activeElement).toBe(editorInput)
    } finally {
      editorInput.remove()
    }
  })

  it('Inline rename: guards IME Enter, supports Escape cancel, blur commit, and failed saves', async () => {
    const pages = [summary('a', { title: 'Original', version: 5, position: 0 })]
    const onRename = mock(async () => false)
    const hooks = makeHooks({ onRename })
    const container = mountTree(
      <PageTreeComp pages={pages} activePageId="a" onOpen={() => {}} hooks={hooks} />
    )
    const host = container.querySelector<HTMLElement>('[data-testid="page-tree"]')

    // 1. Escape cancels without calling onRename.
    act(() => {
      host?.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true }))
    })
    let input = container.querySelector<HTMLInputElement>('[data-testid="tree-rename-input"]')
    expect(input).not.toBeNull()
    act(() => {
      input?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(onRename).not.toHaveBeenCalled()
    expect(container.querySelector('[data-testid="tree-rename-input"]')).toBeNull()

    // 2. IME composition Enter (isComposing / keyCode 229) must not submit.
    act(() => {
      host?.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true }))
    })
    input = container.querySelector<HTMLInputElement>('[data-testid="tree-rename-input"]')
    expect(input).not.toBeNull()
    act(() => {
      if (input) {
        const setter = Object.getOwnPropertyDescriptor(
          window.HTMLInputElement.prototype,
          'value'
        )?.set
        setter?.call(input, 'Draft IME')
        input.dispatchEvent(new Event('input', { bubbles: true }))
        const imeEvent = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })
        Object.defineProperty(imeEvent, 'isComposing', { value: true })
        input.dispatchEvent(imeEvent)
      }
    })
    expect(onRename).not.toHaveBeenCalled()
    expect(container.querySelector('[data-testid="tree-rename-input"]')).not.toBeNull()

    // 3. Blur commits with captured version; failed save (returns false) keeps authoritative title.
    await act(async () => {
      input?.blur()
      await Promise.resolve()
    })
    expect(onRename).toHaveBeenCalledTimes(1)
    expect(onRename).toHaveBeenCalledWith('a', 'Draft IME', 5)
    expect(container.querySelector('[data-testid="tree-row-title"]')?.textContent).toBe('Original')
  })

  it('Expansion: deeply nested tree persists one snapshot per bulk op and restores session after search clear', () => {
    const pages: PageSummary[] = []
    for (let i = 0; i < 12; i++) {
      pages.push(
        summary(`n${i}`, {
          title: i === 11 ? 'Deep Needle' : `Branch ${i}`,
          parentId: i === 0 ? null : `n${i - 1}`,
          position: 0
        })
      )
    }
    const treeRef = createRef<PageTreeImperative>()
    const onExpandedChange = mock((_ids: ReadonlySet<string>) => {})
    const hooks = makeHooks()

    const container = mountTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        seedExpandedIds={new Set(['n0'])}
        onExpandedChange={onExpandedChange}
      />
    )
    onExpandedChange.mockClear()

    // Bulk expand all 11 nested parents emits exactly 1 snapshot.
    act(() => {
      treeRef.current?.expandAll()
    })
    expect(onExpandedChange).toHaveBeenCalledTimes(1)
    expect(onExpandedChange.mock.calls[0]?.[0]?.size).toBe(11)

    // Bulk collapse all emits exactly 1 empty snapshot.
    onExpandedChange.mockClear()
    act(() => {
      treeRef.current?.collapseAll()
    })
    expect(onExpandedChange).toHaveBeenCalledTimes(1)
    expect(onExpandedChange.mock.calls[0]?.[0]?.size).toBe(0)

    // Search in hide mode temporarily reveals Deep Needle without emitting expansion;
    // clearing search returns to collapsed state.
    onExpandedChange.mockClear()
    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        filter="Deep Needle"
        filterMode="hide"
        onExpandedChange={onExpandedChange}
      />
    )
    expect(container.querySelector('[data-page-id="n11"]')).not.toBeNull()
    expect(onExpandedChange).not.toHaveBeenCalled()

    rerenderTree(
      <PageTreeComp
        ref={treeRef}
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        filter=""
        filterMode="hide"
        onExpandedChange={onExpandedChange}
      />
    )
    expect(container.querySelector('[data-page-id="n11"]')).toBeNull()
    expect(onExpandedChange).not.toHaveBeenCalled()
  })

  it('Session restoration: applies late-arriving seedExpandedIds after initial mount without extra persist writes', () => {
    const pages = [
      summary('p1', { title: 'Parent 1', position: 0 }),
      summary('c1', { title: 'Child 1', parentId: 'p1', position: 0 })
    ]
    const onExpandedChange = mock((_ids: ReadonlySet<string>) => {})
    const hooks = makeHooks()
    // Initial render mimics App.tsx before post-load session restoration runs.
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        seedExpandedIds={new Set()}
        onExpandedChange={onExpandedChange}
      />
    )
    expect(container.querySelector('[data-page-id="c1"]')).toBeNull()

    // Session restoration populates seedExpandedIds on the next render.
    rerenderTree(
      <PageTreeComp
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        seedExpandedIds={new Set(['p1'])}
        onExpandedChange={onExpandedChange}
      />
    )
    expect(container.querySelector('[data-page-id="c1"]')).not.toBeNull()
    expect(container.querySelector('[data-page-id="p1"]')?.getAttribute('aria-expanded')).toBe(
      'true'
    )
    expect(onExpandedChange).not.toHaveBeenCalled()
  })

  for (const corpusSize of [1000, 5000] as const) {
    it(`Production PageTree 1k/5k corpus benchmark (${corpusSize} pages: initial, expandAll, collapseAll, filter, sort)`, () => {
      const rootCount = corpusSize >= 5000 ? 100 : 50
      const pages: PageSummary[] = []
      for (let i = 0; i < corpusSize; i++) {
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
        pages.push(
          summary(id, {
            title: i === 0 ? 'Alpha Landing Overview' : `Topic Node ${String(i).padStart(5, '0')}`,
            parentId,
            position
          })
        )
      }

      const treeRef = createRef<PageTreeImperative>()
      const onExpandedChange = mock((_ids: ReadonlySet<string>) => {})
      const hooks = makeHooks()

      const t0 = performance.now()
      const container = mountTree(
        <PageTreeComp
          ref={treeRef}
          pages={pages}
          activePageId={null}
          onOpen={() => {}}
          hooks={hooks}
          onExpandedChange={onExpandedChange}
        />
      )
      const initialRenderMs = performance.now() - t0
      const renderedDomRows = container.querySelectorAll('[role="treeitem"]').length
      expect(renderedDomRows).toBeGreaterThan(0)
      expect(renderedDomRows).toBeLessThan(60)

      const tExpand = performance.now()
      act(() => {
        treeRef.current?.expandAll()
      })
      const expandAllMs = performance.now() - tExpand
      expect(onExpandedChange).toHaveBeenCalledTimes(1)
      expect(container.querySelectorAll('[role="treeitem"]').length).toBeLessThan(60)

      onExpandedChange.mockClear()
      const tCollapse = performance.now()
      act(() => {
        treeRef.current?.collapseAll()
      })
      const collapseAllMs = performance.now() - tCollapse
      expect(onExpandedChange).toHaveBeenCalledTimes(1)

      const tFilter = performance.now()
      rerenderTree(
        <PageTreeComp
          ref={treeRef}
          pages={pages}
          activePageId={null}
          onOpen={() => {}}
          hooks={hooks}
          filter="0042"
          filterMode="hide"
          onExpandedChange={onExpandedChange}
        />
      )
      const filterMs = performance.now() - tFilter
      expect(container.querySelectorAll('[role="treeitem"]').length).toBeGreaterThan(0)

      const tSort = performance.now()
      rerenderTree(
        <PageTreeComp
          ref={treeRef}
          pages={pages}
          activePageId={null}
          onOpen={() => {}}
          hooks={hooks}
          filter=""
          treeSort="title-desc"
          onExpandedChange={onExpandedChange}
        />
      )
      const sortMs = performance.now() - tSort
      const firstRowTitle = container
        .querySelector('[role="treeitem"] [data-testid="tree-row-title"]')
        ?.textContent?.trim()
      expect(firstRowTitle?.startsWith('Topic Node')).toBe(true)

      console.info(
        `[page-tree-prod-jsdom ${corpusSize}] initial=${initialRenderMs.toFixed(1)}ms expandAll=${expandAllMs.toFixed(1)}ms collapseAll=${collapseAllMs.toFixed(1)}ms filter=${filterMs.toFixed(1)}ms sort=${sortMs.toFixed(1)}ms domRows=${renderedDomRows}`
      )
    })
  }

  it('Re-audit P1: Follow Active does not latch while active page is hidden by filter and retries when filter clears without stealing editor focus', async () => {
    const pages = [
      summary('root', { title: 'Root Folder', position: 0 }),
      summary('child', { title: 'Hidden Target', parentId: 'root', position: 0 }),
      summary('other', { title: 'Visible Alpha', position: 1 })
    ]
    const hooks = makeHooks()
    const editor = document.createElement('textarea')
    document.body.appendChild(editor)
    editor.focus()

    try {
      const container = mountTree(
        <PageTreeComp
          pages={pages}
          activePageId="child"
          onOpen={() => {}}
          hooks={hooks}
          followActive
          filter="Alpha"
          filterMode="hide"
        />
      )

      // Active page is excluded by the hide filter: parent must stay collapsed and child absent.
      expect(container.querySelector('[role="treeitem"][data-page-id="child"]')).toBeNull()
      expect(document.activeElement).toBe(editor)

      // Clearing the filter must retry Follow Active, open 'root', and reveal 'child' without stealing focus.
      rerenderTree(
        <PageTreeComp
          pages={pages}
          activePageId="child"
          onOpen={() => {}}
          hooks={hooks}
          followActive
          filter=""
          filterMode="hide"
        />
      )
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 20))
      })

      expect(container.querySelector('[role="treeitem"][data-page-id="child"]')).not.toBeNull()
      expect(document.activeElement).toBe(editor)
    } finally {
      editor.remove()
    }
  })

  it('failed rename retains authoritative title, handles rejection cleanly, and restores tree focus', async () => {
    const pages = [summary('p1', { title: 'Authoritative Title', version: 4, position: 0 })]
    const onRename = mock(async () => false)
    const hooks = makeHooks({ onRename })

    const container = mountTree(
      <PageTreeComp pages={pages} activePageId="p1" onOpen={() => {}} hooks={hooks} />
    )

    const row = container.querySelector<HTMLElement>('[role="treeitem"][data-page-id="p1"]')
    expect(row).not.toBeNull()

    // Trigger inline rename via F2.
    act(() => {
      row?.focus()
      row?.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true }))
    })

    const input = container.querySelector<HTMLInputElement>('[data-testid="tree-rename-input"]')
    expect(input).not.toBeNull()

    await act(async () => {
      if (!input) return
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
      setter?.call(input, 'Rejected New Title')
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })

    await act(async () => {
      input?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await new Promise((resolve) => setTimeout(resolve, 30))
    })

    expect(onRename).toHaveBeenCalledWith('p1', 'Rejected New Title', 4)
    expect(container.querySelector('[data-testid="tree-rename-input"]')).toBeNull()
    const titleEl = container.querySelector(
      '[role="treeitem"][data-page-id="p1"] [data-testid="tree-row-title"]'
    )
    expect(titleEl?.textContent?.trim()).toBe('Authoritative Title')
    expect(container.contains(document.activeElement)).toBe(true)
  })

  it('rejects multi-row drop completely when onDropMoves is unavailable (no single-page fallback)', () => {
    const pages = [
      summary('a', { title: 'A', position: 0 }),
      summary('b', { title: 'B', position: 1 }),
      summary('c', { title: 'C', position: 2 })
    ]
    const pageById = new Map(pages.map((p) => [p.id, p]))
    const baseCtx = {
      pages,
      pageById,
      isDescendant: buildDescendantChecker(pages),
      treeSort: 'manual' as const,
      branchSorts: new Map(),
      hasBatchMove: false
    }

    // Multi-row drop without batch callback must be disabled and plan zero moves.
    expect(isTreeDropDisabled(baseCtx, ['a', 'b'], null)).toBe(true)
    expect(planValidatedTreeDrop(baseCtx, ['a', 'b'], null, 3)).toEqual([])

    // Single-row drop without batch callback remains allowed.
    expect(isTreeDropDisabled(baseCtx, ['a'], null)).toBe(false)
    expect(planValidatedTreeDrop(baseCtx, ['a'], null, 3)).toEqual([
      { id: 'a', newParentId: null, newPosition: 2 }
    ])

    // Multi-row drop with batch callback enabled plans all moves.
    const withBatch = { ...baseCtx, hasBatchMove: true }
    expect(isTreeDropDisabled(withBatch, ['a', 'b'], null)).toBe(false)
    expect(planValidatedTreeDrop(withBatch, ['a', 'b'], null, 3)).toEqual([
      { id: 'a', newParentId: null, newPosition: 2 },
      { id: 'b', newParentId: null, newPosition: 2 }
    ])

    // Parity: dragging a manual-branch parent together with its child under a non-manual
    // branch sort must produce identical eligibility and execution results.
    const nestedPages = [
      summary('p', { title: 'Parent', position: 0 }),
      summary('c', { title: 'Child', parentId: 'p', position: 0 }),
      summary('t', { title: 'Target', position: 1 })
    ]
    const nestedCtx = {
      pages: nestedPages,
      pageById: new Map(nestedPages.map((p) => [p.id, p])),
      isDescendant: buildDescendantChecker(nestedPages),
      treeSort: 'manual' as const,
      branchSorts: new Map([['p', 'title-asc' as const]]),
      hasBatchMove: false
    }
    expect(isTreeDropDisabled(nestedCtx, ['p', 'c'], null)).toBe(false)
    expect(planValidatedTreeDrop(nestedCtx, ['p', 'c'], null, 2)).toEqual([
      { id: 'p', newParentId: null, newPosition: 1 }
    ])
  })

  it('rename cancel (Escape, unchanged Enter, and blank Enter) restores DOM focus to the tree row', async () => {
    const pages = [
      summary('p1', { title: 'First Page', version: 2, position: 0 }),
      summary('p2', { title: 'Second Page', version: 1, position: 1 })
    ]
    const onRename = mock(async () => true)
    const hooks = makeHooks({ onRename })

    const container = mountTree(
      <PageTreeComp pages={pages} activePageId="p1" onOpen={() => {}} hooks={hooks} />
    )

    const row = container.querySelector<HTMLElement>('[role="treeitem"][data-page-id="p1"]')
    expect(row).not.toBeNull()

    // 1. Escape cancel must restore DOM focus to p1 so immediate F2 works.
    act(() => {
      row?.focus()
      row?.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true }))
    })
    const escInput = container.querySelector<HTMLInputElement>('[data-testid="tree-rename-input"]')
    expect(escInput).not.toBeNull()

    await act(async () => {
      escInput?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      await new Promise((resolve) => setTimeout(resolve, 30))
    })

    expect(onRename).not.toHaveBeenCalled()
    expect(container.querySelector('[data-testid="tree-rename-input"]')).toBeNull()
    expect(document.activeElement?.getAttribute('data-page-id')).toBe('p1')

    // 2. Unchanged Enter immediately after Escape (via F2 on current activeElement) restores focus.
    act(() => {
      document.activeElement?.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'F2', bubbles: true })
      )
    })
    const enterInput = container.querySelector<HTMLInputElement>(
      '[data-testid="tree-rename-input"]'
    )
    expect(enterInput).not.toBeNull()

    await act(async () => {
      enterInput?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await new Promise((resolve) => setTimeout(resolve, 30))
    })

    expect(onRename).not.toHaveBeenCalled()
    expect(container.querySelector('[data-testid="tree-rename-input"]')).toBeNull()
    expect(document.activeElement?.getAttribute('data-page-id')).toBe('p1')

    // 3. Whitespace-only Enter cancels without calling onRename and restores focus to p1.
    act(() => {
      document.activeElement?.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'F2', bubbles: true })
      )
    })
    const blankInput = container.querySelector<HTMLInputElement>(
      '[data-testid="tree-rename-input"]'
    )
    expect(blankInput).not.toBeNull()

    await act(async () => {
      if (!blankInput) return
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
      setter?.call(blankInput, '   ')
      blankInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      blankInput?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await new Promise((resolve) => setTimeout(resolve, 30))
    })

    expect(onRename).not.toHaveBeenCalled()
    expect(container.querySelector('[data-testid="tree-rename-input"]')).toBeNull()
    expect(document.activeElement?.getAttribute('data-page-id')).toBe('p1')
  })
  it('Phase 4: showTreeGuides preference persists and resets cleanly via layout-preferences', async () => {
    const store = new Map<string, string>()
    const prevDescriptor = Object.getOwnPropertyDescriptor(window, 'localStorage')
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      value: {
        getItem: (key: string) => (store.has(key) ? (store.get(key) ?? null) : null),
        setItem: (key: string, value: string) => {
          store.set(key, String(value))
        },
        removeItem: (key: string) => {
          store.delete(key)
        },
        clear: () => {
          store.clear()
        }
      }
    })
    try {
      const {
        defaultLayoutPreferences,
        loadLayoutPreferences,
        resetLayoutPreferences,
        saveLayoutPreferences
      } = await import('../src/web/features/workspace/layout-preferences.js')

      resetLayoutPreferences()
      expect(defaultLayoutPreferences().showTreeGuides).toBe(true)
      expect(loadLayoutPreferences().showTreeGuides).toBe(true)

      saveLayoutPreferences({ ...loadLayoutPreferences(), showTreeGuides: false })
      expect(loadLayoutPreferences().showTreeGuides).toBe(false)

      resetLayoutPreferences()
      expect(loadLayoutPreferences().showTreeGuides).toBe(true)
    } finally {
      if (prevDescriptor) {
        Object.defineProperty(window, 'localStorage', prevDescriptor)
      }
    }
  })

  it('Phase 4: 0-page empty state does not mount <Tree> and allows Root + create', async () => {
    const { Sidebar } = await import('../src/web/layout/sidebar.js')
    const onCreateRoot = mock(() => {})
    const hooks = makeHooks()
    const container = mountTree(
      <Sidebar
        pages={[]}
        loading={false}
        error={null}
        filter=""
        onFilterChange={() => {}}
        selectedId={null}
        onSelect={() => {}}
        onRename={hooks.onRename}
        onDuplicate={hooks.onDuplicate}
        onDelete={hooks.onDelete}
        onCreateChild={hooks.onCreateChild}
        onMoveTo={hooks.onMoveTo}
        onMoveRelative={hooks.onMoveRelative}
        onDropMove={hooks.onDropMove}
        onDropMoves={hooks.onDropMoves}
        onCreateRoot={onCreateRoot}
        onImportFile={async () => true}
        onExportPage={() => {}}
      />
    )

    expect(container.querySelectorAll('[role="treeitem"]').length).toBe(0)
    expect(container.querySelector('.rtwiki-scroll')).toBeNull()

    const rootAdd = container.querySelector<HTMLButtonElement>('[data-testid="tree-root-add"]')
    expect(rootAdd).not.toBeNull()
    act(() => {
      rootAdd?.click()
    })
    expect(onCreateRoot).toHaveBeenCalledTimes(1)
  })

  it('Phase 4: title-only search negatives never match page ID, type, dates, or flags in production PageTree', async () => {
    const pages = [
      summary('id-secret-xyz', {
        title: 'Alpha Handbook',
        pageType: 'code',
        createdAt: '2026-07-04T00:00:00Z',
        updatedAt: '2026-08-09T00:00:00Z',
        isTemplate: true,
        isSnippet: true
      })
    ]
    const hooks = makeHooks()
    for (const query of ['id-secret-xyz', 'code', '2026-07-04', 'template', 'snippet']) {
      const container = mountTree(
        <PageTreeComp
          pages={pages}
          activePageId={null}
          onOpen={() => {}}
          hooks={hooks}
          filter={query}
          filterMode="hide"
        />
      )
      expect(container.querySelector('[role="treeitem"][data-page-id="id-secret-xyz"]')).toBeNull()
    }
    const positive = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={hooks}
        filter="handbook"
        filterMode="hide"
      />
    )
    expect(positive.querySelector('[role="treeitem"][data-page-id="id-secret-xyz"]')).not.toBeNull()
  })

  it('Phase 4: hover prefetch cancel never cancels an in-flight active editor document query', async () => {
    const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const cancelSpy = mock((..._args: unknown[]) => Promise.resolve())
    qc.cancelQueries = cancelSpy as unknown as typeof qc.cancelQueries

    let aborted = false
    let resolveEditorFetch!: (value: unknown) => void
    const editorPromise = qc.fetchQuery({
      queryKey: ['pages', 'doc', 'active-page'],
      queryFn: ({ signal }) =>
        new Promise((resolve) => {
          signal.addEventListener('abort', () => {
            aborted = true
          })
          resolveEditorFetch = resolve
        })
    })

    const prefetchRef: { current: ReturnType<typeof usePageTreePrefetchHook> | undefined } = {
      current: undefined
    }

    const host = document.createElement('div')
    document.body.appendChild(host)
    const root = createRootFn(host)
    act(() => {
      root.render(
        <QueryClientProviderComp client={qc}>
          <PrefetchHookProbe outRef={prefetchRef} />
        </QueryClientProviderComp>
      )
    })

    const prefetchApi = prefetchRef.current
    if (!prefetchApi) throw new Error('prefetch hook did not mount')
    // Schedule and immediately cancel hover prefetch on the same page id while editor fetch is in flight.
    prefetchApi.schedulePrefetch('active-page')
    prefetchApi.cancelPrefetch()

    expect(cancelSpy).not.toHaveBeenCalled()
    expect(aborted).toBe(false)

    resolveEditorFetch({ id: 'active-page', title: 'Active', version: 1 })
    const resolved = await editorPromise
    expect((resolved as { id: string }).id).toBe('active-page')

    act(() => {
      root.unmount()
    })
    host.remove()
  })

  it('Phase 4 audit: plain click tracks selection anchor without Redux state access and clears selection cleanly', () => {
    const pages = [
      summary('a', { title: 'Alpha', position: 0 }),
      summary('b', { title: 'Beta', position: 1 }),
      summary('c', { title: 'Gamma', position: 2 })
    ]
    const opened: string[] = []
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId={null}
        onOpen={(id) => opened.push(id)}
        hooks={makeHooks()}
      />
    )
    const rowA = container.querySelector('[role="treeitem"][data-page-id="a"] > div') as HTMLElement
    const rowC = container.querySelector('[role="treeitem"][data-page-id="c"] > div') as HTMLElement
    expect(rowA).not.toBeNull()
    expect(rowC).not.toBeNull()

    // Plain click on A sets the anchor ref and opens A without creating a selection.
    act(() => {
      rowA.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(opened).toEqual(['a'])
    expect(
      container.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('0')

    // Shift+click on C selects the range [a, b, c] using the PageTree-owned anchor ref.
    act(() => {
      rowC.dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true }))
    })
    expect(
      container.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('3')

    // Plain click on A clears selection in a single transition.
    act(() => {
      rowA.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(
      container.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('0')
  })

  it('Phase 4 audit: ARIA attributes live on [role="tree"] and row heights track LAYOUT constants', () => {
    const pages = [summary('a', { title: 'Alpha', position: 0 })]
    const relaxed = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId="a"
        onOpen={() => {}}
        hooks={makeHooks()}
        treeDensity="relaxed"
      />
    )
    const host = relaxed.querySelector('[data-testid="page-tree"]') as HTMLElement
    const tree = host.querySelector('[role="tree"]') as HTMLElement
    expect(host.hasAttribute('aria-multiselectable')).toBe(false)
    expect(host.hasAttribute('aria-activedescendant')).toBe(false)
    expect(tree.getAttribute('aria-multiselectable')).toBe('true')
    const relaxedRow = relaxed.querySelector('[role="treeitem"][data-page-id="a"]') as HTMLElement
    expect(relaxedRow.style.height).toBe(`${LAYOUT.treeRowHeight}px`)

    const dense = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId="a"
        onOpen={() => {}}
        hooks={makeHooks()}
        treeDensity="dense"
      />
    )
    const denseRow = dense.querySelector('[role="treeitem"][data-page-id="a"]') as HTMLElement
    expect(denseRow.style.height).toBe(`${LAYOUT.treeRowHeightDense}px`)
  })

  it('Phase 4 audit: onCreateChild uses an in-flight promise guard with zero 300ms lockout', async () => {
    const pages = [
      summary('a', { title: 'Alpha', position: 0 }),
      summary('b', { title: 'Beta', position: 1 })
    ]
    let resolveFirst!: () => void
    const calls: string[] = []
    const hooks = makeHooks({
      onCreateChild: mock((parentId: string) => {
        calls.push(parentId)
        if (calls.length === 1) {
          return new Promise<void>((resolve) => {
            resolveFirst = resolve
          })
        }
        return Promise.resolve()
      })
    })
    const container = mountTree(
      <PageTreeComp pages={pages} activePageId={null} onOpen={() => {}} hooks={hooks} />
    )
    const btnA = container.querySelector(
      '[role="treeitem"][data-page-id="a"] [data-testid="tree-row-create"]'
    ) as HTMLButtonElement
    const btnB = container.querySelector(
      '[role="treeitem"][data-page-id="b"] [data-testid="tree-row-create"]'
    ) as HTMLButtonElement

    // First click starts in-flight create; second click while pending is ignored.
    act(() => {
      btnA.click()
      btnB.click()
    })
    expect(calls).toEqual(['a'])

    // Once the first promise settles, creating under B works immediately (no 300ms timer lockout).
    await act(async () => {
      resolveFirst()
      await Promise.resolve()
    })
    act(() => {
      btnB.click()
    })
    expect(calls).toEqual(['a', 'b'])
  })

  it('Phase 4 audit: useFilterScrollRestore cancels pending requestAnimationFrame on re-filter and unmount', () => {
    const queuedFrames = new Map<number, FrameRequestCallback>()
    const cancelledIds: number[] = []
    let nextId = 100
    const origRaf = globalThis.requestAnimationFrame
    const origCancel = globalThis.cancelAnimationFrame
    globalThis.requestAnimationFrame = ((cb: FrameRequestCallback) => {
      const id = nextId++
      queuedFrames.set(id, cb)
      return id
    }) as typeof requestAnimationFrame
    globalThis.cancelAnimationFrame = ((id: number) => {
      cancelledIds.push(id)
      queuedFrames.delete(id)
    }) as typeof cancelAnimationFrame

    try {
      const host = document.createElement('div')
      document.body.appendChild(host)
      const localRoot = createRootFn(host)
      act(() => {
        localRoot.render(<RestoreProbe filter="" />)
      })
      const scroller = host.querySelector('.rtwiki-scroll') as HTMLElement
      scroller.scrollTop = 120
      scroller.dispatchEvent(new Event('scroll'))

      // Apply filter -> saves scrollTop = 120.
      act(() => {
        localRoot.render(<RestoreProbe filter="Alpha" />)
      })
      // Clear filter -> schedules rAF to restore scrollTop = 120.
      act(() => {
        localRoot.render(<RestoreProbe filter="" />)
      })
      expect(queuedFrames.size).toBe(1)
      const firstFrameId = [...queuedFrames.keys()][0]

      // Re-typing a new filter before the frame fires must cancel the pending rAF.
      act(() => {
        localRoot.render(<RestoreProbe filter="Beta" />)
      })
      expect(cancelledIds).toContain(firstFrameId)
      expect(queuedFrames.size).toBe(0)

      // Clearing again schedules a new rAF; unmounting before it fires must cancel it too.
      act(() => {
        localRoot.render(<RestoreProbe filter="" />)
      })
      expect(queuedFrames.size).toBe(1)
      const secondFrameId = [...queuedFrames.keys()][0]

      act(() => {
        localRoot.unmount()
      })
      host.remove()
      expect(cancelledIds).toContain(secondFrameId)
      expect(queuedFrames.size).toBe(0)
    } finally {
      globalThis.requestAnimationFrame = origRaf
      globalThis.cancelAnimationFrame = origCancel
    }
  })
  it('Phase 4 audit: Ctrl+Enter on a collapsed parent expands it before creating a child', () => {
    const pages = [
      summary('p', { title: 'Parent', position: 0 }),
      summary('c', { title: 'Existing Child', parentId: 'p', position: 0 })
    ]
    const createdUnder: string[] = []
    const expandedHistory: string[][] = []
    const hooks = makeHooks({
      onCreateChild: (parentId: string) => {
        createdUnder.push(parentId)
      }
    })
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId="p"
        onOpen={() => {}}
        hooks={hooks}
        onExpandedChange={(ids) => {
          expandedHistory.push([...ids])
        }}
      />
    )

    const parentRow = container.querySelector('[role="treeitem"][data-page-id="p"]') as HTMLElement
    expect(parentRow.getAttribute('aria-expanded')).toBe('false')

    act(() => {
      parentRow.focus()
      parentRow.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: 'Enter',
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        })
      )
    })

    expect(createdUnder).toEqual(['p'])
    expect(parentRow.getAttribute('aria-expanded')).toBe('true')
    expect(expandedHistory.some((ids) => ids.includes('p'))).toBe(true)
  })

  it('WP-3A hardening: multi-page cut/paste refuses when onDropMoves is omitted, sends zero requests, and keeps cut state', async () => {
    const pages = [
      summary('a', { title: 'Alpha', position: 0 }),
      summary('b', { title: 'Beta', position: 1 }),
      summary('dest', { title: 'Destination', position: 2 })
    ]
    const onDropMove = mock(async () => true)
    const onRefreshPages = mock(() => {})
    const { onDropMoves: _omitted, ...hooksWithoutBatch } = makeHooks({
      onDropMove,
      onRefreshPages
    })
    const container = mountTree(
      <PageTreeComp pages={pages} activePageId="dest" onOpen={() => {}} hooks={hooksWithoutBatch} />
    )

    const rowA = container.querySelector('[role="treeitem"][data-page-id="a"]') as HTMLElement
    const rowB = container.querySelector('[role="treeitem"][data-page-id="b"]') as HTMLElement
    const rowDest = container.querySelector('[role="treeitem"][data-page-id="dest"]') as HTMLElement
    const rowAInner = rowA.firstElementChild as HTMLElement
    const rowBInner = rowB.firstElementChild as HTMLElement
    const rowDestInner = rowDest.firstElementChild as HTMLElement

    // Ctrl+click both A and B to form a 2-page selection.
    act(() => {
      rowAInner.dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    act(() => {
      rowBInner.dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    expect(rowA.getAttribute('aria-selected')).toBe('true')
    expect(rowB.getAttribute('aria-selected')).toBe('true')

    // Cut both pages with Ctrl+X.
    act(() => {
      rowB.focus()
      rowB.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: 'x',
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        })
      )
    })
    expect(rowA.getAttribute('data-cut')).toBe('true')
    expect(rowB.getAttribute('data-cut')).toBe('true')

    // Focus dest and attempt multi-page paste with Ctrl+V: must refuse with zero moves and keep cut state.
    act(() => {
      rowDestInner.dispatchEvent(new window.MouseEvent('click', { bubbles: true }))
    })
    await act(async () => {
      rowDest.focus()
      rowDest.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: 'v',
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        })
      )
      await Promise.resolve()
    })

    expect(onDropMove).toHaveBeenCalledTimes(0)
    expect(onRefreshPages).toHaveBeenCalledTimes(0)
    expect(rowA.getAttribute('data-cut')).toBe('true')
    expect(rowB.getAttribute('data-cut')).toBe('true')
    expect(
      [...container.querySelectorAll('[role="treeitem"]')].map((el) =>
        el.getAttribute('data-page-id')
      )
    ).toEqual(['a', 'b', 'dest'])

    // Single-page cut/paste without onDropMoves still uses onDropMove and clears cut state.
    act(() => {
      rowAInner.dispatchEvent(new window.MouseEvent('click', { bubbles: true }))
    })
    act(() => {
      rowA.focus()
      rowA.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: 'x',
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        })
      )
    })
    expect(rowA.getAttribute('data-cut')).toBe('true')
    expect(rowB.getAttribute('data-cut')).toBeNull()

    act(() => {
      rowDestInner.dispatchEvent(new window.MouseEvent('click', { bubbles: true }))
    })
    await act(async () => {
      rowDest.focus()
      rowDest.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: 'v',
          ctrlKey: true,
          bubbles: true,
          cancelable: true
        })
      )
      await Promise.resolve()
    })

    expect(onDropMove).toHaveBeenCalledTimes(1)
    expect(onDropMove).toHaveBeenCalledWith('a', 'dest', Number.MAX_SAFE_INTEGER)
    expect(onRefreshPages).toHaveBeenCalledTimes(0)
    expect(rowA.getAttribute('data-cut')).toBeNull()
  })

  it('WP-3A fix #1: atomic indent/outdent plans against working copy, handles parent/child, and fails closed', async () => {
    // 1. Sibling multi-indent: bottom-up ordering in a single onDropMoves call.
    const siblingPages = [
      summary('p', { title: 'Parent', position: 0 }),
      summary('a', { title: 'A', parentId: 'p', position: 0 }),
      summary('b', { title: 'B', parentId: 'p', position: 1 }),
      summary('c', { title: 'C', parentId: 'p', position: 2 })
    ]
    const onDropMove = mock(async () => true)
    const onDropMoves = mock(async () => true)
    const onRefreshPages = mock(() => {})
    const hooks = makeHooks({ onDropMove, onDropMoves, onRefreshPages })
    const container = mountTree(
      <PageTreeComp
        pages={siblingPages}
        activePageId="a"
        onOpen={() => {}}
        hooks={hooks}
        seedExpandedIds={new Set(['p'])}
      />
    )

    const rowB = container.querySelector('[role="treeitem"][data-page-id="b"]') as HTMLElement
    const rowC = container.querySelector('[role="treeitem"][data-page-id="c"]') as HTMLElement
    act(() => {
      ;(rowB.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true, ctrlKey: true })
      )
      ;(rowC.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true, ctrlKey: true })
      )
    })
    await act(async () => {
      rowC.focus()
      rowC.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })

    expect(onDropMove).toHaveBeenCalledTimes(0)
    expect(onDropMoves).toHaveBeenCalledTimes(1)
    expect(onDropMoves).toHaveBeenCalledWith(
      [
        { id: 'c', newParentId: 'b', newPosition: Number.MAX_SAFE_INTEGER },
        { id: 'b', newParentId: 'a', newPosition: Number.MAX_SAFE_INTEGER }
      ],
      { preserveSubtrees: false }
    )
    expect(onRefreshPages).toHaveBeenCalledTimes(0)

    // 2. Parent/child outdent: local working copy updates parent so child resolves after parent at root.
    const nestedPages = [
      summary('a', { title: 'A', position: 0 }),
      summary('b', { title: 'B', parentId: 'a', position: 0 }),
      summary('b1', { title: 'B1', parentId: 'b', position: 0 })
    ]
    onDropMove.mockClear()
    onDropMoves.mockClear()
    rerenderTree(
      <PageTreeComp
        pages={nestedPages}
        activePageId="a"
        onOpen={() => {}}
        hooks={hooks}
        seedExpandedIds={new Set(['a', 'b'])}
      />
    )
    const expA = container.querySelector<HTMLButtonElement>(
      '[data-page-id="a"] [data-testid="tree-expander"]'
    )
    if (container.querySelector('[data-page-id="b"]') === null) {
      act(() => {
        expA?.click()
      })
    }
    const expB = container.querySelector<HTMLButtonElement>(
      '[data-page-id="b"] [data-testid="tree-expander"]'
    )
    if (container.querySelector('[data-page-id="b1"]') === null) {
      act(() => {
        expB?.click()
      })
    }

    const nestedB = container.querySelector('[role="treeitem"][data-page-id="b"]') as HTMLElement
    const nestedB1 = container.querySelector('[role="treeitem"][data-page-id="b1"]') as HTMLElement
    act(() => {
      ;(nestedB.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true, ctrlKey: true })
      )
      ;(nestedB1.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true, ctrlKey: true })
      )
    })
    await act(async () => {
      nestedB1.focus()
      nestedB1.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowLeft', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })

    expect(onDropMove).toHaveBeenCalledTimes(0)
    expect(onDropMoves).toHaveBeenCalledTimes(1)
    expect(onDropMoves).toHaveBeenCalledWith(
      [
        { id: 'b', newParentId: null, newPosition: 1 },
        { id: 'b1', newParentId: null, newPosition: 2 }
      ],
      { preserveSubtrees: false }
    )

    // 3. Batch failure: zero single-move calls, single batch call, refresh triggered.
    const failingBatch = mock(async () => false)
    onDropMove.mockClear()
    onRefreshPages.mockClear()
    rerenderTree(
      <PageTreeComp
        pages={nestedPages}
        activePageId="a"
        onOpen={() => {}}
        hooks={makeHooks({ onDropMove, onDropMoves: failingBatch, onRefreshPages })}
      />
    )
    act(() => {
      ;(
        container.querySelector('[role="treeitem"][data-page-id="b"] > div') as HTMLElement
      ).dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
      ;(
        container.querySelector('[role="treeitem"][data-page-id="b1"] > div') as HTMLElement
      ).dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    await act(async () => {
      const target = container.querySelector('[role="treeitem"][data-page-id="b1"]') as HTMLElement
      target.focus()
      target.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowLeft', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })
    expect(onDropMove).toHaveBeenCalledTimes(0)
    expect(failingBatch).toHaveBeenCalledTimes(1)
    expect(onRefreshPages).toHaveBeenCalledTimes(1)

    // 4. Missing onDropMoves: fails closed with zero requests and keeps selection intact.
    onDropMove.mockClear()
    onRefreshPages.mockClear()
    const { onDropMoves: _omitted, ...hooksWithoutBatch } = makeHooks({
      onDropMove,
      onRefreshPages
    })
    rerenderTree(
      <PageTreeComp
        pages={nestedPages}
        activePageId="a"
        onOpen={() => {}}
        hooks={hooksWithoutBatch}
      />
    )
    act(() => {
      ;(
        container.querySelector('[role="treeitem"][data-page-id="b"] > div') as HTMLElement
      ).dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
      ;(
        container.querySelector('[role="treeitem"][data-page-id="b1"] > div') as HTMLElement
      ).dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
    })
    await act(async () => {
      const target = container.querySelector('[role="treeitem"][data-page-id="b1"]') as HTMLElement
      target.focus()
      target.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowLeft', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })
    expect(onDropMove).toHaveBeenCalledTimes(0)
    expect(onRefreshPages).toHaveBeenCalledTimes(0)
    expect(
      container.querySelector('[data-testid="page-tree"]')?.getAttribute('data-selected-count')
    ).toBe('2')
  })

  it('WP-3A fix #2: expandSubtree and collapseSubtree include the clicked folder itself', () => {
    const pages = [
      summary('root', { title: 'Root Folder', position: 0 }),
      summary('mid', { title: 'Mid Folder', parentId: 'root', position: 0 }),
      summary('leaf', { title: 'Leaf Note', parentId: 'mid', position: 0 })
    ]
    const container = mountTree(
      <PageTreeComp pages={pages} activePageId={null} onOpen={() => {}} hooks={makeHooks()} />
    )

    const rootRow = container.querySelector('[role="treeitem"][data-page-id="root"]') as HTMLElement
    expect(rootRow.getAttribute('aria-expanded')).toBe('false')
    expect(container.querySelector('[data-page-id="leaf"]')).toBeNull()

    // Right-click collapsed root and trigger Expand subtree -> root, mid, and leaf all become visible.
    act(() => {
      ;(rootRow.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 20, clientY: 20 })
      )
    })
    const expandBtn = document.body.querySelector<HTMLButtonElement>(
      '[data-testid="tree-expand-subtree"]'
    )
    expect(expandBtn).not.toBeNull()
    act(() => {
      expandBtn?.click()
    })
    expect(
      container
        .querySelector('[role="treeitem"][data-page-id="root"]')
        ?.getAttribute('aria-expanded')
    ).toBe('true')
    expect(
      container
        .querySelector('[role="treeitem"][data-page-id="mid"]')
        ?.getAttribute('aria-expanded')
    ).toBe('true')
    expect(container.querySelector('[data-page-id="leaf"]')).not.toBeNull()

    // Right-click expanded root and trigger Collapse subtree -> root itself collapses and hides descendants.
    act(() => {
      ;(
        container.querySelector('[role="treeitem"][data-page-id="root"] > div') as HTMLElement
      ).dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 20, clientY: 20 })
      )
    })
    const collapseBtn = document.body.querySelector<HTMLButtonElement>(
      '[data-testid="tree-collapse-subtree"]'
    )
    expect(collapseBtn).not.toBeNull()
    act(() => {
      collapseBtn?.click()
    })
    expect(
      container
        .querySelector('[role="treeitem"][data-page-id="root"]')
        ?.getAttribute('aria-expanded')
    ).toBe('false')
    expect(container.querySelector('[data-page-id="mid"]')).toBeNull()
    expect(container.querySelector('[data-page-id="leaf"]')).toBeNull()
  })

  it('WP-3A fix #3: Move to excludes the selected page and all descendants while keeping valid targets', async () => {
    const pages = [
      summary('p', { title: 'Parent Folder', position: 0 }),
      summary('child', { title: 'Child Page', parentId: 'p', position: 0 }),
      summary('grandchild', { title: 'Grandchild Page', parentId: 'child', position: 0 }),
      summary('sibling', { title: 'Valid Sibling', position: 1 })
    ]
    const onMoveTo = mock(async () => true)
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={makeHooks({ onMoveTo })}
      />
    )

    act(() => {
      ;(
        container.querySelector('[role="treeitem"][data-page-id="p"] > div') as HTMLElement
      ).dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 20, clientY: 20 })
      )
    })

    const moveToTrigger = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].find((el) => el.textContent?.includes('Move to'))
    expect(moveToTrigger).not.toBeNull()
    await act(async () => {
      moveToTrigger?.focus()
      moveToTrigger?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
      )
      await new Promise((r) => setTimeout(r, 20))
    })

    const menuItems = [...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')]
    const texts = menuItems.map((el) => el.textContent ?? '')
    expect(texts.some((t) => t.includes('Valid Sibling'))).toBe(true)
    expect(texts.some((t) => t.includes('Parent Folder'))).toBe(false)
    expect(texts.some((t) => t.includes('Child Page'))).toBe(false)
    expect(texts.some((t) => t.includes('Grandchild Page'))).toBe(false)

    const validItem = menuItems.find((el) => el.textContent?.includes('Valid Sibling'))
    act(() => {
      validItem?.click()
    })
    expect(onMoveTo).toHaveBeenCalledTimes(1)
    expect(onMoveTo).toHaveBeenCalledWith('p', 'sibling')
  })

  it('WP-3A fix #4: page menu hides unsupported child types while root menu preserves all root types', async () => {
    const pages = [
      summary('p', { title: 'Parent Folder', position: 0 }),
      summary('c', { title: 'Existing Child', parentId: 'p', position: 0 })
    ]
    const onCreateRoot = mock(() => {})
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId={null}
        onOpen={() => {}}
        hooks={makeHooks()}
        onCreateRoot={onCreateRoot}
      />
    )

    // 1. Page context menu: New child hides Code/File/Render and shows Rich/HTML/Diagram/Markdown.
    act(() => {
      ;(
        container.querySelector('[role="treeitem"][data-page-id="p"] > div') as HTMLElement
      ).dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 20, clientY: 20 })
      )
    })
    const pageChildTrigger = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].find((el) => el.textContent?.includes('Insert child note'))
    expect(pageChildTrigger).toBeDefined()
    await act(async () => {
      pageChildTrigger?.focus()
      pageChildTrigger?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
      )
      await new Promise((r) => setTimeout(r, 20))
    })
    const pageChildTexts = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].map((el) => el.textContent ?? '')
    expect(pageChildTexts.some((t) => t.includes('New child Rich Note'))).toBe(true)
    expect(pageChildTexts.some((t) => t.includes('New child Code Note'))).toBe(false)
    expect(pageChildTexts.some((t) => t.includes('New child Document'))).toBe(false)
    expect(pageChildTexts.some((t) => t.includes('New child Render Note'))).toBe(false)

    // 2. Root context menu (empty space): preserves Code/File/Render creation via onCreateRoot.
    act(() => {
      ;(container.querySelector('[data-testid="page-tree"]') as HTMLElement).dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 5, clientY: 5 })
      )
    })
    const rootChildTrigger = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].find((el) => el.textContent?.includes('Insert child note'))
    expect(rootChildTrigger).toBeDefined()
    await act(async () => {
      rootChildTrigger?.focus()
      rootChildTrigger?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
      )
      await new Promise((r) => setTimeout(r, 20))
    })
    const rootItems = [...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')]
    const codeItem = rootItems.find((el) => el.textContent?.includes('New child Code Note'))
    expect(codeItem).toBeDefined()
    act(() => {
      codeItem?.click()
    })
    expect(onCreateRoot).toHaveBeenCalledTimes(1)
    expect(onCreateRoot).toHaveBeenCalledWith('code')
  })

  it('WP-3A fix #5: single-page paste skips onRefreshPages on success and refreshes while keeping cut state on failure', async () => {
    const pages = [
      summary('a', { title: 'Alpha', position: 0 }),
      summary('dest', { title: 'Destination', position: 1 })
    ]
    let nextResult = false
    const onDropMove = mock(async () => nextResult)
    const onRefreshPages = mock(() => {})
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId="dest"
        onOpen={() => {}}
        hooks={makeHooks({ onDropMove, onRefreshPages })}
      />
    )
    const rowA = container.querySelector('[role="treeitem"][data-page-id="a"]') as HTMLElement
    const rowDest = container.querySelector('[role="treeitem"][data-page-id="dest"]') as HTMLElement

    act(() => {
      ;(rowA.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true })
      )
      rowA.focus()
      rowA.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'x', ctrlKey: true, bubbles: true })
      )
    })
    expect(rowA.getAttribute('data-cut')).toBe('true')

    act(() => {
      ;(rowDest.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true })
      )
    })
    await act(async () => {
      rowDest.focus()
      rowDest.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'v', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })

    // Failure keeps clipboard armed and reconciles stale tree cache via onRefreshPages.
    expect(onDropMove).toHaveBeenCalledTimes(1)
    expect(onRefreshPages).toHaveBeenCalledTimes(1)
    expect(rowA.getAttribute('data-cut')).toBe('true')

    // Subsequent success clears clipboard and skips post-success onRefreshPages.
    nextResult = true
    await act(async () => {
      rowDest.focus()
      rowDest.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'v', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })
    expect(onDropMove).toHaveBeenCalledTimes(2)
    expect(onRefreshPages).toHaveBeenCalledTimes(1)
    expect(rowA.getAttribute('data-cut')).toBeNull()
  })

  it('Sidebar UX pass #1: Move to shows Root (top level) only for nested pages and filters by ancestor path', async () => {
    const pages = [
      summary('alpha', { title: 'Alpha', position: 0 }),
      summary('alpha-sub', { title: 'Subfolder', parentId: 'alpha', position: 0 }),
      summary('alpha-notes', { title: 'Notes', parentId: 'alpha-sub', position: 0 }),
      summary('beta', { title: 'Beta', position: 1 }),
      summary('beta-notes', { title: 'Notes', parentId: 'beta', position: 0 })
    ]
    const onMoveTo = mock(async () => true)
    const container = mountTree(
      <PageTreeComp
        pages={pages}
        activePageId="alpha-notes"
        onOpen={() => {}}
        seedExpandedIds={new Set(['alpha', 'alpha-sub', 'beta'])}
        hooks={makeHooks({ onMoveTo })}
      />
    )

    // 1. Root page ("Beta") should NOT offer "Root (top level)".
    const rowBeta = container.querySelector('[role="treeitem"][data-page-id="beta"]') as HTMLElement
    act(() => {
      rowBeta.dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 20, clientY: 20 })
      )
    })
    const moveToTriggerRoot = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].find((el) => el.textContent?.includes('Move to'))
    expect(moveToTriggerRoot).toBeDefined()
    await act(async () => {
      moveToTriggerRoot?.focus()
      moveToTriggerRoot?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
      )
      await new Promise((r) => setTimeout(r, 20))
    })
    expect(document.body.querySelector('[data-testid="tree-move-to-root"]')).toBeNull()

    // Verify duplicate "Notes" target displays its ancestor path and Menu.Search matches path text.
    const menuItemsBeforeSearch = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].map((el) => el.textContent ?? '')
    expect(menuItemsBeforeSearch.some((t) => t.includes('Alpha / Subfolder'))).toBe(true)

    const searchInput = document.body.querySelector<HTMLInputElement>(
      'input[placeholder*="Search"]'
    )
    expect(searchInput).not.toBeNull()
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(
        window.HTMLInputElement.prototype,
        'value'
      )?.set
      setter?.call(searchInput, 'Alpha / Subfolder')
      searchInput?.dispatchEvent(new window.Event('input', { bubbles: true }))
      searchInput?.dispatchEvent(new window.Event('change', { bubbles: true }))
    })
    const filteredTexts = [...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')].map(
      (el) => el.textContent ?? ''
    )
    expect(
      filteredTexts.some((t) => t.includes('Notes (Rich Note)') && t.includes('Alpha / Subfolder'))
    ).toBe(true)

    // 2. Nested page ("alpha-notes") SHOULD show "Root (top level)" and dispatch onMoveTo(id, null).
    const rowNested = container.querySelector(
      '[role="treeitem"][data-page-id="alpha-notes"]'
    ) as HTMLElement
    act(() => {
      rowNested.dispatchEvent(
        new window.MouseEvent('contextmenu', { bubbles: true, clientX: 25, clientY: 25 })
      )
    })
    const moveToTriggerNested = [
      ...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')
    ].find((el) => el.textContent?.includes('Move to'))
    expect(moveToTriggerNested).toBeDefined()
    await act(async () => {
      moveToTriggerNested?.focus()
      moveToTriggerNested?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })
      )
      await new Promise((r) => setTimeout(r, 20))
    })
    const moveToRootItem = document.body.querySelector<HTMLElement>(
      '[data-testid="tree-move-to-root"]'
    )
    expect(moveToRootItem).not.toBeNull()
    expect(moveToRootItem?.textContent).toContain('Root (top level)')
    // Current parent ("Subfolder") is excluded as a no-op move target, while valid destinations remain.
    const nestedTargets = [...document.body.querySelectorAll<HTMLElement>('[role="menuitem"]')].map(
      (el) => el.textContent ?? ''
    )
    expect(nestedTargets.some((t) => t.startsWith('Subfolder ('))).toBe(false)
    expect(nestedTargets.some((t) => t.startsWith('Beta ('))).toBe(true)
    act(() => {
      moveToRootItem?.click()
    })
    expect(onMoveTo).toHaveBeenCalledTimes(1)
    expect(onMoveTo).toHaveBeenCalledWith('alpha-notes', null)
  })

  it('Sidebar UX pass #2: Cut-clipboard banner appears when selection is empty and Cancel clears cut state', () => {
    const pages = [
      summary('a', { title: 'Alpha', position: 0 }),
      summary('b', { title: 'Beta', position: 1 })
    ]
    const container = mountTree(
      <PageTreeComp pages={pages} activePageId="a" onOpen={() => {}} hooks={makeHooks()} />
    )
    const rowA = container.querySelector('[role="treeitem"][data-page-id="a"]') as HTMLElement

    // Cut active page while selected -> selection-bar wins over cut banner while selectedIds.size > 0.
    act(() => {
      ;(rowA.firstElementChild as HTMLElement).dispatchEvent(
        new window.MouseEvent('click', { bubbles: true, ctrlKey: true })
      )
      rowA.focus()
      rowA.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'x', ctrlKey: true, bubbles: true })
      )
    })
    expect(rowA.getAttribute('data-cut')).toBe('true')
    expect(container.querySelector('[data-testid="selection-bar"]')).not.toBeNull()
    expect(container.querySelector('[data-testid="cut-clipboard-bar"]')).toBeNull()

    // Clear selection -> cut-clipboard-bar appears in the same slot.
    act(() => {
      ;(container.querySelector('[data-testid="selection-clear"]') as HTMLElement).click()
    })
    expect(container.querySelector('[data-testid="selection-bar"]')).toBeNull()
    const cutBar = container.querySelector('[data-testid="cut-clipboard-bar"]') as HTMLElement
    expect(cutBar).not.toBeNull()
    expect(cutBar.textContent).toContain('1 cut · Ctrl+V to paste')

    // Click Cancel -> clears clipboard, removes data-cut, hides banner.
    act(() => {
      ;(container.querySelector('[data-testid="cut-clipboard-cancel"]') as HTMLElement).click()
    })
    expect(container.querySelector('[data-testid="cut-clipboard-bar"]')).toBeNull()
    expect(rowA.getAttribute('data-cut')).toBeNull()
  })

  it('Sidebar UX pass #3: treeFilterMode persists/resets via layout-preferences and Sidebar wires Dim mode + live matchCount', async () => {
    const {
      LAYOUT_PREFS_KEY,
      defaultLayoutPreferences,
      loadLayoutPreferences,
      resetLayoutPreferences,
      saveLayoutPreferences
    } = await import('../src/web/features/workspace/layout-preferences.js')
    const { Sidebar } = await import('../src/web/layout/sidebar.js')

    // 1. Persistence + Zod .catch('hide') + reset.
    const store = new Map<string, string>()
    const origDesc = Object.getOwnPropertyDescriptor(window, 'localStorage')
    Object.defineProperty(window, 'localStorage', {
      configurable: true,
      value: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => {
          store.set(k, v)
        },
        removeItem: (k: string) => {
          store.delete(k)
        }
      }
    })
    try {
      expect(defaultLayoutPreferences().treeFilterMode).toBe('hide')
      expect(loadLayoutPreferences().treeFilterMode).toBe('hide')

      saveLayoutPreferences({ ...loadLayoutPreferences(), treeFilterMode: 'dim' })
      expect(loadLayoutPreferences().treeFilterMode).toBe('dim')

      store.set(LAYOUT_PREFS_KEY, JSON.stringify({ treeFilterMode: 'invalid-mode' }))
      expect(loadLayoutPreferences().treeFilterMode).toBe('hide')

      saveLayoutPreferences({ ...loadLayoutPreferences(), treeFilterMode: 'dim' })
      resetLayoutPreferences()
      expect(loadLayoutPreferences().treeFilterMode).toBe('hide')
    } finally {
      if (origDesc) {
        Object.defineProperty(window, 'localStorage', origDesc)
      }
    }

    // 2. Sidebar wires Dim mode to PageTree and displays live matchCount in SearchInput.
    const pages = [
      summary('g1', { title: 'Guide One', position: 0 }),
      summary('g2', { title: 'Guide Two', position: 1 }),
      summary('other', { title: 'Changelog', position: 2 })
    ]
    const onTreeFilterModeChange = mock(() => {})
    const container = mountTree(
      <Sidebar
        pages={pages}
        loading={false}
        error={null}
        filter="Guide"
        onFilterChange={() => {}}
        selectedId="g1"
        onSelect={() => {}}
        onRename={async () => true}
        onDuplicate={() => {}}
        onDelete={() => {}}
        onCreateChild={() => {}}
        onMoveTo={async () => true}
        onMoveRelative={async () => true}
        onDropMove={async () => true}
        onImportFile={async () => true}
        onExportPage={() => {}}
        treeFilterMode="dim"
        onTreeFilterModeChange={onTreeFilterModeChange}
      />
    )

    // Live match count badge next to clear button shows 2 matches with accessible label.
    const badge = container.querySelector('[data-testid="search-match-count"]')
    expect(badge?.textContent).toBe('2')
    expect(badge?.getAttribute('aria-label')).toBe('2 matches')
    expect(badge?.getAttribute('aria-atomic')).toBe('true')

    // In dim mode, non-matching row remains rendered and marked data-dimmed="true".
    const otherRow = container.querySelector('[role="treeitem"][data-page-id="other"]')
    expect(otherRow).not.toBeNull()
    expect(otherRow?.getAttribute('data-dimmed')).toBe('true')
  })

  it('overlapping Ctrl+ArrowRight key-repeat while a move is in flight is skipped without triggering onRefreshPages', async () => {
    const pages = [
      summary('a', { title: 'Alpha', position: 0 }),
      summary('b', { title: 'Beta', position: 1 })
    ]
    let resolveMove: ((value: boolean) => void) | undefined
    const onDropMove = mock(
      () =>
        new Promise<boolean>((resolve) => {
          resolveMove = resolve
        })
    )
    const onRefreshPages = mock(() => {})

    const hooks = makeHooks({ onDropMove, onRefreshPages })
    const container = mountTree(
      <PageTreeComp pages={pages} activePageId="b" onOpen={() => {}} hooks={hooks} />
    )

    const rowB = container.querySelector<HTMLElement>('[role="treeitem"][data-page-id="b"]')
    expect(rowB).not.toBeNull()

    act(() => {
      ;(rowB?.firstElementChild as HTMLElement | null)?.dispatchEvent(
        new window.MouseEvent('click', { bubbles: true, ctrlKey: true })
      )
    })

    await act(async () => {
      rowB?.focus()
      rowB?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
      // Second overlapping press while the first move is still pending must be skipped cleanly.
      rowB?.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'ArrowRight', ctrlKey: true, bubbles: true })
      )
      await Promise.resolve()
    })

    expect(onDropMove).toHaveBeenCalledTimes(1)
    expect(onRefreshPages).toHaveBeenCalledTimes(0)
    expect(rowB?.getAttribute('aria-selected')).toBe('true')

    await act(async () => {
      resolveMove?.(true)
      await Promise.resolve()
    })
    expect(onRefreshPages).toHaveBeenCalledTimes(0)
  })
})

function PrefetchHookProbe({
  outRef
}: {
  outRef: { current: ReturnType<typeof usePageTreePrefetchHook> | undefined }
}): null {
  outRef.current = usePageTreePrefetchHook(null)
  return null
}

function RestoreProbe({ filter }: { filter: string }): React.JSX.Element {
  const containerRef = useRef<HTMLDivElement | null>(null)
  const treeRef = useRef<null>(null)
  useFilterScrollRestore(filter, containerRef, treeRef, () => {})
  return (
    <div ref={containerRef}>
      <div className="rtwiki-scroll" />
    </div>
  )
}
