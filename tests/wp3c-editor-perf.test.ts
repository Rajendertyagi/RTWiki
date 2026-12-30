import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { Schema } from 'prosemirror-model'
import { EditorState } from 'prosemirror-state'
import type { DecorationSet } from 'prosemirror-view'
import React from 'react'
import { createBlockNoteHighlighter } from '../src/web/features/code/blocknote-shiki.js'
import {
  __resetHighlighterForTests,
  disposeHighlighter,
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
import { TabStrip } from '../src/web/features/tabs/tab-strip.js'
import {
  createWorkspaceStatusStore,
  type WorkspaceStatusStore
} from '../src/web/features/workspace/status-store.js'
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

interface RenderCounters {
  shell: number
  sidebar: number
  status: number
}

const ProbeSidebar = React.memo(function ProbeSidebar({
  label,
  counters
}: {
  label: string
  counters: RenderCounters
}): JSX.Element {
  counters.sidebar += 1
  return React.createElement('aside', null, label)
})

function ProbeStatusSubscriber({
  store,
  counters
}: {
  store: WorkspaceStatusStore
  counters: RenderCounters
}): JSX.Element {
  counters.status += 1
  const snap = React.useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot)
  return React.createElement(
    'footer',
    null,
    `${snap.saveState}:${snap.editorStatus?.line ?? 0}:${snap.editorStatus?.column ?? 0}`
  )
}

function ProbeShell({
  store,
  counters
}: {
  store: WorkspaceStatusStore
  counters: RenderCounters
}): JSX.Element {
  counters.shell += 1
  return React.createElement(
    'div',
    null,
    React.createElement(ProbeSidebar, { label: 'tree', counters }),
    React.createElement(ProbeStatusSubscriber, { store, counters })
  )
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
})

describe('WP-3C: Shared Shiki HighlighterCore singleton adapter', () => {
  it('shares one engine between BlockNote and Markdown preview and resolves string language names', async () => {
    __resetHighlighterForTests()
    const bnHighlighter = await createBlockNoteHighlighter()
    const sharedCore = await getHighlighter()

    // Both light and dark themes pre-loaded for BlockNote dual-theme support.
    expect(bnHighlighter.getLoadedThemes()).toContain('github-light')
    expect(bnHighlighter.getLoadedThemes()).toContain('github-dark')

    // String language loading works through CODE_LANGUAGES and populates the shared engine.
    await (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('js')
    expect(sharedCore.getLoadedLanguages()).toContain('javascript')
    expect(bnHighlighter.getLoadedLanguages()).toContain('javascript')

    // Unknown languages reject cleanly so BlockNote marks them unsupported.
    await expect(
      (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('rust')
    ).rejects.toThrow(/Unsupported code language/)

    // Aliases not registered by the loaded Shiki grammar reject cleanly so BlockNote
    // caches them as unsupported instead of retrying loadLanguage on every transaction.
    await expect(
      (bnHighlighter.loadLanguage as unknown as (lang: string) => Promise<void>)('tsx')
    ).rejects.toThrow(/did not register language identifier/)

    // Markdown preview highlights using the exact same shared instance.
    const mdOut = await highlightToTokens('const x = 1', 'js', 'dark')
    expect(mdOut.kind).toBe('highlighted')

    // Explicit dispose resets the singleton AND clears BlockNote's global symbol caches.
    const globalCache = globalThis as Record<symbol, unknown>
    globalCache[Symbol.for('blocknote.shikiHighlighterPromise')] = Promise.resolve(bnHighlighter)
    globalCache[Symbol.for('blocknote.shikiParser')] = () => []
    disposeHighlighter()
    expect(globalCache[Symbol.for('blocknote.shikiHighlighterPromise')]).toBeUndefined()
    expect(globalCache[Symbol.for('blocknote.shikiParser')]).toBeUndefined()
    const nextCore = await getHighlighter()
    expect(nextCore).not.toBe(sharedCore)
    __resetHighlighterForTests()
  })
})

describe('WP-3C: React render isolation (status store + React.memo)', () => {
  const globals = globalThis as unknown as Record<string, unknown>
  const realActEnv = globals.IS_REACT_ACT_ENVIRONMENT

  beforeAll(() => {
    sharedDom()
    globals.IS_REACT_ACT_ENVIRONMENT = true
  })

  afterAll(() => {
    globals.IS_REACT_ACT_ENVIRONMENT = realActEnv
  })

  it('wraps Sidebar, TabStrip, and PageWorkspace in React.memo', () => {
    const memoSymbol = Symbol.for('react.memo')
    expect((Sidebar as unknown as { $$typeof?: symbol }).$$typeof).toBe(memoSymbol)
    expect((TabStrip as unknown as { $$typeof?: symbol }).$$typeof).toBe(memoSymbol)
    expect((PageWorkspace as unknown as { $$typeof?: symbol }).$$typeof).toBe(memoSymbol)
  })

  it('isolates high-frequency status updates to the status-bar subscriber (0 parent/sibling re-renders)', async () => {
    const { createRoot } = await import('react-dom/client')
    const store = createWorkspaceStatusStore()
    const counters: RenderCounters = { shell: 0, sidebar: 0, status: 0 }

    const container = document.createElement('div')
    document.body.appendChild(container)
    const root = createRoot(container)

    await React.act(async () => {
      root.render(React.createElement(ProbeShell, { store, counters }))
    })
    expect(counters.shell).toBe(1)
    expect(counters.sidebar).toBe(1)
    expect(counters.status).toBe(1)

    // 20 rapid caret + save-state updates: only ProbeStatusSubscriber re-renders.
    await React.act(async () => {
      for (let i = 1; i <= 20; i += 1) {
        store.setEditorStatus({ line: i, column: i * 2, selectedChars: 0, formatError: null })
      }
      store.setSaveState('pending')
      store.setSaveState('saving')
      store.setSaveState('saved')
    })

    expect(counters.shell).toBe(1)
    expect(counters.sidebar).toBe(1)
    expect(counters.status).toBeGreaterThan(1)
    expect(container.querySelector('footer')?.textContent).toBe('saved:20:40')

    // Deduplication: identical status update triggers 0 additional renders.
    const rendersBeforeDup = counters.status
    await React.act(async () => {
      store.setEditorStatus({ line: 20, column: 40, selectedChars: 0, formatError: null })
      store.setSaveState('saved', null)
    })
    expect(counters.status).toBe(rendersBeforeDup)

    await React.act(async () => {
      root.unmount()
    })
    container.remove()
  })
})
