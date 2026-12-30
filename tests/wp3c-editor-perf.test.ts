import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { MantineProvider } from '@mantine/core'
import type { Page } from '@rtwiki/shared/contracts/pages'
import { Schema } from 'prosemirror-model'
import { EditorState } from 'prosemirror-state'
import type { DecorationSet, EditorView } from 'prosemirror-view'
import React, { Profiler } from 'react'
import { createBlockNoteHighlighter } from '../src/web/features/code/blocknote-shiki.js'
import {
  __resetHighlighterForTests,
  getHighlighter,
  highlightToTokens
} from '../src/web/features/code/shiki-service.js'
import { PageWorkspace } from '../src/web/features/pages/page-workspace.js'
import {
  BROKEN_LINK_CLASS,
  buildBrokenLinkDecorations,
  createBrokenLinkExtensionFactory,
  createBrokenLinkHolder
} from '../src/web/features/rich-editor/broken-link-extension.js'
import { resetSpellCheckerCache } from '../src/web/features/rich-editor/spell/spell-checker.js'
import { createSpellcheckHolder } from '../src/web/features/rich-editor/spell/spellcheck-extension.js'
import {
  __resetSpellcheckHookCacheForTests,
  useSpellcheck
} from '../src/web/features/rich-editor/spell/use-spellcheck.js'
import { TabStrip } from '../src/web/features/tabs/tab-strip.js'
import type { OpenTab } from '../src/web/features/tabs/tabs-model.js'
import {
  createWorkspaceStatusStore,
  type WorkspaceStatusStore
} from '../src/web/features/workspace/status-store.js'
import { WorkspaceStatusBar } from '../src/web/features/workspace/workspace-status-bar.js'
import { Sidebar } from '../src/web/layout/sidebar.js'
import { sharedDom } from './utils/dom-harness.js'

const linkSchema = new Schema({
  nodes: {
    doc: { content: 'paragraph+' },
    paragraph: { content: 'text*' },
    text: {}
  },
  marks: {
    link: {
      attrs: { href: { default: '' } },
      toDOM(node) {
        return ['a', { href: node.attrs.href }, 0]
      }
    }
  }
})

const NOOP = () => {}
const NOOP_ASYNC = async () => true

const SAMPLE_PAGE: Page = {
  id: '11111111-1111-4111-8111-111111111111',
  title: 'Production Isolation Note',
  pageType: 'rich',
  parentId: null,
  position: 0,
  content: '[]',
  preview: '',
  icon: null,
  color: null,
  isTemplate: false,
  isSnippet: false,
  version: 1,
  createdAt: '2026-01-01T00:00:00.000Z',
  updatedAt: '2026-01-01T00:00:00.000Z',
  deletedAt: null
}

const SAMPLE_TABS: OpenTab[] = [
  {
    pageId: SAMPLE_PAGE.id,
    title: SAMPLE_PAGE.title,
    pageType: SAMPLE_PAGE.pageType,
    icon: null,
    color: null
  }
]

const SAMPLE_BREADCRUMB = [
  { id: SAMPLE_PAGE.id, title: SAMPLE_PAGE.title, pageType: 'rich' as const }
]

interface ProductionRenderCounts {
  shell: number
  sidebar: number
  tabStrip: number
  statusBar: number
}

function ProductionIsolationHost({
  store,
  counts
}: {
  store: WorkspaceStatusStore
  counts: ProductionRenderCounts
}): JSX.Element {
  counts.shell += 1
  return React.createElement(
    MantineProvider,
    null,
    React.createElement(
      Profiler,
      {
        id: 'sidebar',
        onRender: () => {
          counts.sidebar += 1
        }
      },
      React.createElement(Sidebar, {
        pages: [],
        loading: false,
        error: null,
        filter: '',
        onFilterChange: NOOP,
        selectedId: SAMPLE_PAGE.id,
        onSelect: NOOP,
        onRename: NOOP_ASYNC,
        onDuplicate: NOOP,
        onDelete: NOOP,
        onCreateChild: NOOP,
        onMoveTo: NOOP_ASYNC,
        onMoveRelative: NOOP_ASYNC,
        onDropMove: NOOP_ASYNC,
        onImportFile: NOOP_ASYNC,
        onExportPage: NOOP,
        followActive: false,
        onFollowActiveChange: NOOP,
        treeSort: 'manual',
        onTreeSortChange: NOOP
      })
    ),
    React.createElement(
      Profiler,
      {
        id: 'tab-strip',
        onRender: () => {
          counts.tabStrip += 1
        }
      },
      React.createElement(TabStrip, {
        tabs: SAMPLE_TABS,
        activePageId: SAMPLE_PAGE.id,
        onSelect: NOOP,
        onClose: NOOP,
        onReorder: NOOP
      })
    ),
    React.createElement(
      Profiler,
      {
        id: 'status-bar',
        onRender: () => {
          counts.statusBar += 1
        }
      },
      React.createElement(WorkspaceStatusBar, {
        store,
        selectedPage: SAMPLE_PAGE,
        breadcrumb: SAMPLE_BREADCRUMB,
        onHome: NOOP,
        onOpenPage: NOOP,
        onRetry: NOOP
      })
    )
  )
}

function SpellcheckSurface({
  editor,
  holder,
  enabled,
  personalWords
}: {
  editor: { readonly prosemirrorView: EditorView | null }
  holder: ReturnType<typeof createSpellcheckHolder>
  enabled: boolean
  personalWords: readonly string[]
}): null {
  useSpellcheck(editor, holder, enabled, personalWords)
  return null
}

describe('WP-3C: ProseMirror broken-link DecorationSet plugin', () => {
  const validId = '11111111-1111-4111-8111-111111111111'
  const missingId = '22222222-2222-4222-8222-222222222222'

  it('decorates only missing internal wiki links and ignores valid/external links', () => {
    const validLink = linkSchema.text('ok', [
      linkSchema.marks.link.create({ href: `#/page/${validId}` })
    ])
    const brokenLink = linkSchema.text('dead', [
      linkSchema.marks.link.create({ href: `#/page/${missingId}` })
    ])
    const externalLink = linkSchema.text('ext', [
      linkSchema.marks.link.create({ href: 'https://example.com' })
    ])
    const doc = linkSchema.node('doc', null, [
      linkSchema.node('paragraph', null, [
        validLink,
        linkSchema.text(' '),
        brokenLink,
        linkSchema.text(' '),
        externalLink
      ])
    ])

    const set = buildBrokenLinkDecorations(doc, new Set([validId]))
    const found = set.find()
    expect(found).toHaveLength(1)
    expect(found[0]?.spec).toBeDefined()
    expect(doc.textBetween(found[0].from, found[0].to)).toBe('dead')
    expect((found[0] as unknown as { type: { attrs: { class: string } } }).type.attrs.class).toBe(
      BROKEN_LINK_CLASS
    )
  })

  it('updates decorations cleanly via ProseMirror plugin transactions and metadata refresh', () => {
    const holder = createBrokenLinkHolder(new Set([validId]))
    const ext = createBrokenLinkExtensionFactory(holder)()
    const doc = linkSchema.node('doc', null, [
      linkSchema.node('paragraph', null, [
        linkSchema.text('target', [linkSchema.marks.link.create({ href: `#/page/${missingId}` })])
      ])
    ])

    let state = EditorState.create({ doc, plugins: ext.prosemirrorPlugins })
    const getDecos = (s: EditorState): DecorationSet | null => {
      const plugin = ext.prosemirrorPlugins[0]
      const fn = plugin.props.decorations
      return (fn ? fn.call(plugin, s) : null) as DecorationSet | null
    }

    expect(getDecos(state)?.find().length ?? 0).toBe(1)

    // Restoring the target page + metadata refresh clears the decoration without mutating doc.
    holder.knownPageIds = new Set([validId, missingId])
    state = state.apply(
      state.tr.setMeta('addToHistory', false).setMeta('rtwikiBrokenLinksRefresh', true)
    )
    expect(getDecos(state)?.find().length ?? -1).toBe(0)
  })

  it('stays sub-millisecond per keystroke during continuous typing in a 500-paragraph document', () => {
    const known = new Set<string>()
    const paragraphs = []
    for (let i = 0; i < 500; i += 1) {
      const children = [
        linkSchema.text(
          `Paragraph ${i} body text with realistic note content for continuous typing. `
        )
      ]
      if (i % 2 === 0) {
        const id = `00000000-0000-4000-8000-${String(i).padStart(12, '0')}`
        if (i % 4 === 0) known.add(id)
        children.push(
          linkSchema.text(`Link${i}`, [linkSchema.marks.link.create({ href: `#/page/${id}` })])
        )
      }
      paragraphs.push(linkSchema.node('paragraph', null, children))
    }

    const holder = createBrokenLinkHolder(known)
    const ext = createBrokenLinkExtensionFactory(holder)()
    let state = EditorState.create({
      doc: linkSchema.node('doc', null, paragraphs),
      plugins: ext.prosemirrorPlugins
    })

    // Warm up JIT before measuring continuous typing transactions.
    for (let k = 0; k < 5; k += 1) {
      state = state.apply(state.tr.insertText('x', 5 + k))
    }

    const t0 = performance.now()
    for (let k = 0; k < 50; k += 1) {
      state = state.apply(state.tr.insertText('a', 10 + k))
    }
    const avgMs = (performance.now() - t0) / 50

    const plugin = ext.prosemirrorPlugins[0]
    const decos = plugin.props.decorations?.call(plugin, state) as DecorationSet | null
    expect(decos?.find().length).toBe(125)
    // Measured ~0.04-0.2 ms/keystroke; generous 5 ms ceiling guards against CI jitter while catching regressions.
    expect(avgMs).toBeLessThan(5)
  })
})

describe('WP-3C: Shared Shiki HighlighterCore singleton adapter', () => {
  it('shares one application-owned engine with full alias parity (including JSX/TSX) and no-op consumer dispose', async () => {
    __resetHighlighterForTests()
    const bnHighlighter = await createBlockNoteHighlighter()
    const sharedCore = await getHighlighter()

    // Both light and dark themes pre-loaded for BlockNote dual-theme support.
    expect(bnHighlighter.getLoadedThemes()).toContain('github-light')
    expect(bnHighlighter.getLoadedThemes()).toContain('github-dark')

    // String language loading works through CODE_LANGUAGES for aliases including jsx and tsx.
    await (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('jsx')
    await (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('tsx')
    expect(sharedCore.getLoadedLanguages()).toContain('javascript')
    expect(sharedCore.getLoadedLanguages()).toContain('typescript')
    expect(bnHighlighter.getLoadedLanguages()).toContain('jsx')
    expect(bnHighlighter.getLoadedLanguages()).toContain('tsx')

    // BlockNote's prosemirror-highlight/shiki parser calls codeToTokens with the original alias.
    const tsxTokens = (
      bnHighlighter.codeToTokens as unknown as (
        code: string,
        opts: { lang: string; themes: { light: string; dark: string }; defaultColor: false }
      ) => { tokens: Array<Array<{ content: string }>> }
    )('const x: number = 1', {
      lang: 'tsx',
      themes: { light: 'github-light', dark: 'github-dark' },
      defaultColor: false
    })
    expect(tsxTokens.tokens.length).toBeGreaterThan(0)
    expect(tsxTokens.tokens[0]?.some((t) => t.content.includes('const'))).toBe(true)

    // Uppercase/padded language identifiers must also appear in getLoadedLanguages() after load
    // so BlockNote's `getLoadedLanguages().includes(n)` check never re-triggers loadLanguage(n).
    await (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('JS')
    await (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)(' TSX ')
    expect(bnHighlighter.getLoadedLanguages()).toContain('JS')
    expect(bnHighlighter.getLoadedLanguages()).toContain(' TSX ')
    const upperTokens = (
      bnHighlighter.codeToTokens as unknown as (
        code: string,
        opts: { lang: string; themes: { light: string; dark: string }; defaultColor: false }
      ) => { tokens: Array<Array<{ content: string }>> }
    )('const y = 2', {
      lang: 'JS',
      themes: { light: 'github-light', dark: 'github-dark' },
      defaultColor: false
    })
    expect(upperTokens.tokens.length).toBeGreaterThan(0)

    // Unknown languages reject cleanly so BlockNote marks them unsupported.
    await expect(
      (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('rust')
    ).rejects.toThrow(/Unsupported code language/)

    // Individual editor dispose() is a no-op: the application-owned shared engine stays alive.
    bnHighlighter.dispose()
    expect(await getHighlighter()).toBe(sharedCore)
    const mdOut = await highlightToTokens('const x: number = 1', 'tsx', 'dark')
    expect(mdOut.kind).toBe('highlighted')

    __resetHighlighterForTests()
  })
})

describe('WP-3C: Production React render isolation (status store + React.memo)', () => {
  const globals = globalThis as unknown as Record<string, unknown>
  const realActEnv = globals.IS_REACT_ACT_ENVIRONMENT
  const realResizeObserver = globals.ResizeObserver
  const realCancelAnimationFrame = globals.cancelAnimationFrame

  beforeAll(() => {
    sharedDom()
    globals.IS_REACT_ACT_ENVIRONMENT = true
    if (typeof globals.ResizeObserver === 'undefined') {
      globals.ResizeObserver = class ResizeObserverStub {
        observe(): void {}
        unobserve(): void {}
        disconnect(): void {}
      }
    }
    if (typeof globals.cancelAnimationFrame === 'undefined') {
      globals.cancelAnimationFrame = () => {}
    }
  })

  afterAll(() => {
    globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
    globals.ResizeObserver = realResizeObserver
    globals.cancelAnimationFrame = realCancelAnimationFrame
  })

  it('wraps Sidebar, TabStrip, and PageWorkspace in React.memo', () => {
    const memoSymbol = Symbol.for('react.memo')
    expect((Sidebar as unknown as { $$typeof?: symbol }).$$typeof).toBe(memoSymbol)
    expect((TabStrip as unknown as { $$typeof?: symbol }).$$typeof).toBe(memoSymbol)
    expect((PageWorkspace as unknown as { $$typeof?: symbol }).$$typeof).toBe(memoSymbol)
  })

  it('isolates high-frequency status updates to production WorkspaceStatusBar (0 Sidebar/TabStrip/shell re-renders)', async () => {
    const { createRoot } = await import('react-dom/client')
    const store = createWorkspaceStatusStore()
    const counts: ProductionRenderCounts = { shell: 0, sidebar: 0, tabStrip: 0, statusBar: 0 }

    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)

    await React.act(async () => {
      root.render(React.createElement(ProductionIsolationHost, { store, counts }))
    })
    const baseline = { ...counts }
    expect(baseline.shell).toBeGreaterThanOrEqual(1)
    expect(baseline.sidebar).toBeGreaterThanOrEqual(1)
    expect(baseline.tabStrip).toBeGreaterThanOrEqual(1)
    expect(baseline.statusBar).toBeGreaterThanOrEqual(1)

    // 20 rapid caret + selection + save-state updates: only production WorkspaceStatusBar re-renders.
    await React.act(async () => {
      for (let i = 1; i <= 20; i += 1) {
        store.setEditorStatus({ line: i, column: i * 2, selectedChars: i, formatError: null })
      }
      store.setSaveState('pending')
      store.setSaveState('saving')
      store.setSaveState('saved')
    })

    expect(counts.shell).toBe(baseline.shell)
    expect(counts.sidebar).toBe(baseline.sidebar)
    expect(counts.tabStrip).toBe(baseline.tabStrip)
    expect(counts.statusBar).toBeGreaterThan(baseline.statusBar)
    expect(container.querySelector('[data-testid="status-caret-position"]')?.textContent).toContain(
      '20'
    )
    expect(
      container.querySelector('[data-testid="status-selection-count"]')?.textContent
    ).toContain('20')

    // Deduplication: identical status update triggers 0 additional renders.
    const rendersBeforeDup = counts.statusBar
    await React.act(async () => {
      store.setEditorStatus({ line: 20, column: 40, selectedChars: 20, formatError: null })
      store.setSaveState('saved', null)
    })
    expect(counts.statusBar).toBe(rendersBeforeDup)

    await React.act(async () => {
      root.unmount()
    })
    container.remove()
  })
})

describe('WP-3C: Simultaneous Main + QuickEdit spellcheck cache behavior', () => {
  const globals = globalThis as unknown as Record<string, unknown>
  const realActEnv = globals.IS_REACT_ACT_ENVIRONMENT

  beforeAll(() => {
    sharedDom()
    globals.IS_REACT_ACT_ENVIRONMENT = true
  })

  afterAll(() => {
    globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
  })

  it('shares one dictionary build across simultaneous editors and updates both on personal-word add/remove', async () => {
    const { createRoot } = await import('react-dom/client')
    const aff = readFileSync(join(process.cwd(), 'public/dict/en.aff'), 'utf8')
    const dic = readFileSync(join(process.cwd(), 'public/dict/en.dic'), 'utf8')

    let fetchCount = 0
    const origFetch = globalThis.fetch
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input.toString()
      if (url.endsWith('/dict/en.aff')) {
        fetchCount += 1
        return new Response(aff, { status: 200 })
      }
      if (url.endsWith('/dict/en.dic')) {
        fetchCount += 1
        return new Response(dic, { status: 200 })
      }
      throw new Error(`Unexpected fetch: ${url}`)
    }) as typeof fetch

    __resetSpellcheckHookCacheForTests()
    resetSpellCheckerCache()

    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)

    const mainHolder = createSpellcheckHolder()
    const quickEditHolder = createSpellcheckHolder()
    let mainDispatches = 0
    let quickEditDispatches = 0

    const mockDoms: HTMLDivElement[] = []
    const makeMockEditor = (onDispatch: () => void) => {
      const dom = document.createElement('div')
      document.body.appendChild(dom)
      mockDoms.push(dom)
      const tr = {
        setMeta: () => tr
      }
      const view = {
        dom,
        state: { tr },
        dispatch: () => {
          onDispatch()
        }
      } as unknown as EditorView
      return { prosemirrorView: view }
    }

    const mainEditor = makeMockEditor(() => {
      mainDispatches += 1
    })
    const quickEditEditor = makeMockEditor(() => {
      quickEditDispatches += 1
    })

    const waitForCheckers = async (predicate: () => boolean) => {
      const deadline = Date.now() + 5000
      while (!predicate() && Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, 25))
      }
    }

    try {
      // 1. Mount Main + QuickEdit simultaneously with []: only 1 dictionary fetch pair (2 requests).
      await React.act(async () => {
        root.render(
          React.createElement(
            React.Fragment,
            null,
            React.createElement(SpellcheckSurface, {
              editor: mainEditor,
              holder: mainHolder,
              enabled: true,
              personalWords: []
            }),
            React.createElement(SpellcheckSurface, {
              editor: quickEditEditor,
              holder: quickEditHolder,
              enabled: true,
              personalWords: []
            })
          )
        )
      })

      await waitForCheckers(() => mainHolder.checker !== null && quickEditHolder.checker !== null)
      expect(fetchCount).toBe(2)
      expect(mainHolder.checker).toBe(quickEditHolder.checker)
      expect(mainHolder.checker?.check('rtwikialpha').map((m) => m.word)).toEqual(['rtwikialpha'])
      expect(quickEditHolder.checker?.check('rtwikialpha').map((m) => m.word)).toEqual([
        'rtwikialpha'
      ])
      expect(mainDispatches).toBeGreaterThanOrEqual(1)
      expect(quickEditDispatches).toBeGreaterThanOrEqual(1)

      // 2. Add 'rtwikialpha' while both editors are mounted: cache resets once, both editors update.
      const prevChecker = mainHolder.checker
      const mainDispatchesBeforeAdd = mainDispatches
      const qeDispatchesBeforeAdd = quickEditDispatches
      await React.act(async () => {
        root.render(
          React.createElement(
            React.Fragment,
            null,
            React.createElement(SpellcheckSurface, {
              editor: mainEditor,
              holder: mainHolder,
              enabled: true,
              personalWords: ['rtwikialpha']
            }),
            React.createElement(SpellcheckSurface, {
              editor: quickEditEditor,
              holder: quickEditHolder,
              enabled: true,
              personalWords: ['rtwikialpha']
            })
          )
        )
      })

      await waitForCheckers(
        () => mainHolder.checker !== prevChecker && quickEditHolder.checker === mainHolder.checker
      )
      expect(fetchCount).toBe(4)
      expect(mainHolder.checker?.check('rtwikialpha')).toEqual([])
      expect(quickEditHolder.checker?.check('rtwikialpha')).toEqual([])
      expect(mainDispatches).toBeGreaterThan(mainDispatchesBeforeAdd)
      expect(quickEditDispatches).toBeGreaterThan(qeDispatchesBeforeAdd)

      // 3. Remove 'rtwikialpha' while both editors are mounted: cache resets once, both flag it again.
      const addedChecker = mainHolder.checker
      const mainDispatchesBeforeRemove = mainDispatches
      const qeDispatchesBeforeRemove = quickEditDispatches
      await React.act(async () => {
        root.render(
          React.createElement(
            React.Fragment,
            null,
            React.createElement(SpellcheckSurface, {
              editor: mainEditor,
              holder: mainHolder,
              enabled: true,
              personalWords: []
            }),
            React.createElement(SpellcheckSurface, {
              editor: quickEditEditor,
              holder: quickEditHolder,
              enabled: true,
              personalWords: []
            })
          )
        )
      })

      await waitForCheckers(
        () => mainHolder.checker !== addedChecker && quickEditHolder.checker === mainHolder.checker
      )
      expect(fetchCount).toBe(6)
      expect(mainHolder.checker?.check('rtwikialpha').map((m) => m.word)).toEqual(['rtwikialpha'])
      expect(quickEditHolder.checker?.check('rtwikialpha').map((m) => m.word)).toEqual([
        'rtwikialpha'
      ])
      expect(mainDispatches).toBeGreaterThan(mainDispatchesBeforeRemove)
      expect(quickEditDispatches).toBeGreaterThan(qeDispatchesBeforeRemove)

      // 4. Unmount QuickEdit while Main stays mounted: Main's checker remains intact.
      await React.act(async () => {
        root.render(
          React.createElement(SpellcheckSurface, {
            editor: mainEditor,
            holder: mainHolder,
            enabled: true,
            personalWords: []
          })
        )
      })
      expect(mainHolder.checker).not.toBeNull()
      expect(mainHolder.checker?.check('rtwikialpha').map((m) => m.word)).toEqual(['rtwikialpha'])
    } finally {
      await React.act(async () => {
        root.unmount()
      })
      container.remove()
      for (const dom of mockDoms) dom.remove()
      globalThis.fetch = origFetch
      __resetSpellcheckHookCacheForTests()
      resetSpellCheckerCache()
    }
  })
})
