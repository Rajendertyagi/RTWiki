import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import {
  extractDiagrams,
  parseDiagramIndex,
  updateDiagramSource
} from '../src/server/diagrams/diagram-extraction.js'
import { extractSearchableContent } from '../src/server/services/search-extraction.js'
import { writeAiToolsSettings } from '../src/server/settings/index.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'

/**
 * Diagram source read (ADR-057, Phase 3): `extractDiagrams` unit behaviour and
 * the `GET /api/pages/:id/diagrams[/:index]` routes. Source only — nothing is
 * rendered or executed, and entries are addressed by traversal index.
 */

function rich(blocks: unknown[]): string {
  return JSON.stringify(blocks)
}

/** A diagram block nested so the block itself sits at `depth` (top level = 1). */
function nestedDiagram(depth: number, source = 'deep source'): unknown {
  let block: unknown = { type: 'diagram', content: source }
  for (let level = 1; level < depth; level += 1) {
    block = { type: 'paragraph', content: [], children: [block] }
  }
  return block
}

describe('extractDiagrams — rich pages', () => {
  it('reads a top-level diagram block with bare-string content', () => {
    const result = extractDiagrams(
      'rich',
      rich([
        { type: 'paragraph', content: [{ type: 'text', text: 'intro', styles: {} }] },
        {
          type: 'diagram',
          id: 'd1',
          props: { language: 'plantuml' },
          content: '@startuml\nA --> B\n@enduml'
        }
      ])
    )
    expect(result).toEqual({
      ok: true,
      diagrams: [
        {
          index: 0,
          blockId: 'd1',
          language: 'plantuml',
          source: '@startuml\nA --> B\n@enduml',
          truncated: false
        }
      ]
    })
  })

  it('joins PlainContent[] text nodes with no separator', () => {
    const result = extractDiagrams(
      'rich',
      rich([
        {
          type: 'diagram',
          content: [
            { type: 'text', text: 'graph TD\n  A', styles: {} },
            { type: 'text', text: ' --> B', styles: {} },
            {
              type: 'link',
              href: 'https://example.invalid',
              content: [{ type: 'text', text: '!', styles: {} }]
            }
          ]
        }
      ])
    )
    expect(result.ok && result.diagrams[0]?.source).toBe('graph TD\n  A --> B!')
  })

  it('walks nested children and reads the mindMap alias, addressing by index', () => {
    const result = extractDiagrams(
      'rich',
      rich([
        {
          type: 'bulletListItem',
          content: [],
          children: [
            { type: 'diagram', content: 'first' },
            { type: 'mindMap', id: 'm1', content: 'second' }
          ]
        }
      ])
    )
    expect(result).toEqual({
      ok: true,
      diagrams: [
        { index: 0, language: 'mermaid', source: 'first', truncated: false },
        { index: 1, blockId: 'm1', language: 'mermaid', source: 'second', truncated: false }
      ]
    })
  })

  it('addresses duplicate and missing block ids by traversal index', () => {
    const result = extractDiagrams(
      'rich',
      rich([
        { type: 'diagram', id: 'dup', content: 'one' },
        { type: 'diagram', id: 'dup', content: 'two' },
        { type: 'diagram', content: 'three' }
      ])
    )
    expect(result.ok && result.diagrams.map((d) => [d.index, d.blockId, d.source])).toEqual([
      [0, 'dup', 'one'],
      [1, 'dup', 'two'],
      [2, undefined, 'three']
    ])
  })

  it('normalises language against the shared union, defaulting to mermaid', () => {
    const result = extractDiagrams(
      'rich',
      rich([
        { type: 'diagram', content: 'a' },
        { type: 'diagram', props: { language: 'graphviz' }, content: 'b' },
        { type: 'diagram', props: { language: 'bogus' }, content: 'c' },
        { type: 'diagram', props: { language: 42 }, content: 'd' }
      ])
    )
    expect(result.ok && result.diagrams.map((d) => d.language)).toEqual([
      'mermaid',
      'graphviz',
      'mermaid',
      'mermaid'
    ])
  })

  it('stops at the depth cap of 64', () => {
    const atCap = extractDiagrams('rich', rich([nestedDiagram(64)]))
    expect(atCap.ok && atCap.diagrams).toHaveLength(1)
    const beyondCap = extractDiagrams('rich', rich([nestedDiagram(65)]))
    expect(beyondCap).toEqual({ ok: true, diagrams: [] })
  })

  it('caps the list at 50 entries', () => {
    const blocks = Array.from({ length: 55 }, (_, i) => ({
      type: 'diagram',
      content: `source ${i}`
    }))
    const result = extractDiagrams('rich', rich(blocks))
    expect(result.ok && result.diagrams).toHaveLength(50)
    expect(result.ok && result.diagrams[49]).toEqual({
      index: 49,
      language: 'mermaid',
      source: 'source 49',
      truncated: false
    })
  })

  it('truncates a source over 100_000 characters and flags it', () => {
    const over = extractDiagrams('rich', rich([{ type: 'diagram', content: 'x'.repeat(100_001) }]))
    expect(over.ok && over.diagrams[0]?.truncated).toBe(true)
    expect(over.ok && over.diagrams[0]?.source.length).toBe(100_000)

    const exact = extractDiagrams('rich', rich([{ type: 'diagram', content: 'x'.repeat(100_000) }]))
    expect(exact.ok && exact.diagrams[0]?.truncated).toBe(false)
  })

  it('reads empty rich content as no diagrams', () => {
    expect(extractDiagrams('rich', '')).toEqual({ ok: true, diagrams: [] })
    expect(extractDiagrams('rich', '[]')).toEqual({ ok: true, diagrams: [] })
  })

  it('refuses non-empty malformed rich content', () => {
    expect(extractDiagrams('rich', 'not json').ok).toBe(false)
    // Canonical array only: search extraction's `{ blocks }` tolerance is not
    // applied here.
    expect(extractDiagrams('rich', '{"blocks":[]}').ok).toBe(false)
    expect(extractDiagrams('rich', 'null').ok).toBe(false)
  })
})

describe('extractDiagrams — diagram pages and other types', () => {
  it('reads a v1 diagram page as one synthetic main entry', () => {
    const result = extractDiagrams(
      'diagram',
      JSON.stringify({ version: 1, type: 'diagram', source: 'graph TD\n A --> B' })
    )
    expect(result).toEqual({
      ok: true,
      diagrams: [
        {
          index: 0,
          blockId: 'main',
          language: 'mermaid',
          source: 'graph TD\n A --> B',
          truncated: false
        }
      ]
    })
  })

  it('reads a v2 diagram page as one entry per block', () => {
    const result = extractDiagrams(
      'diagram',
      JSON.stringify({
        version: 2,
        type: 'diagram',
        blocks: [
          { id: 'a', source: 'first' },
          { id: 'b', source: 'second', language: 'plantuml' }
        ]
      })
    )
    expect(result).toEqual({
      ok: true,
      diagrams: [
        { index: 0, blockId: 'a', language: 'mermaid', source: 'first', truncated: false },
        { index: 1, blockId: 'b', language: 'plantuml', source: 'second', truncated: false }
      ]
    })
  })

  it('refuses malformed diagram-page content', () => {
    expect(extractDiagrams('diagram', 'garbage').ok).toBe(false)
    expect(extractDiagrams('diagram', '').ok).toBe(false)
  })

  it('returns no diagrams for non-diagram page types', () => {
    for (const pageType of ['markdown', 'html', 'code', 'file', 'render'] as const) {
      expect(extractDiagrams(pageType, 'anything').ok).toBe(true)
      expect(extractDiagrams(pageType, 'anything')).toEqual({ ok: true, diagrams: [] })
    }
  })
})

describe('parseDiagramIndex', () => {
  it('accepts plain decimal addresses', () => {
    expect(parseDiagramIndex('0')).toEqual({ ok: true, index: 0 })
    expect(parseDiagramIndex('1')).toEqual({ ok: true, index: 1 })
    expect(parseDiagramIndex('49')).toEqual({ ok: true, index: 49 })
  })

  it('refuses hex, exponent, whitespace and signed forms Number() would accept', () => {
    for (const raw of ['0x10', '1e1', '  ', '-1', '1.5', 'abc', '', ' 1', '1 ', '+1']) {
      expect(parseDiagramIndex(raw).ok, JSON.stringify(raw)).toBe(false)
    }
  })

  it('addresses an over-range digit string as out of range, not malformed', () => {
    const parsed = parseDiagramIndex('99999999999999999999')
    expect(parsed.ok).toBe(true)
    expect(parsed.ok && parsed.index).toBe(Number.MAX_SAFE_INTEGER)
  })
})

describe('updateDiagramSource — rich pages', () => {
  it('keeps a bare-string content a string', () => {
    const result = updateDiagramSource(
      'rich',
      rich([{ type: 'diagram', content: 'old source' }]),
      0,
      'new source'
    )
    expect(result.ok).toBe(true)
    const blocks = JSON.parse(result.ok ? result.content : '') as Array<{ content: unknown }>
    expect(blocks[0]?.content).toBe('new source')
  })

  it('turns PlainContent[] into a single text node', () => {
    const result = updateDiagramSource(
      'rich',
      rich([
        {
          type: 'diagram',
          content: [
            { type: 'text', text: 'graph TD\n  A', styles: {} },
            { type: 'text', text: ' --> B', styles: {} }
          ]
        }
      ]),
      0,
      'graph LR\n  X --> Y'
    )
    expect(result.ok).toBe(true)
    const blocks = JSON.parse(result.ok ? result.content : '') as Array<{ content: unknown }>
    expect(blocks[0]?.content).toEqual([{ type: 'text', text: 'graph LR\n  X --> Y', styles: {} }])
  })

  it('addresses the traversal index across nested diagrams and leaves the rest intact', () => {
    const result = updateDiagramSource(
      'rich',
      rich([
        { type: 'diagram', content: 'first' },
        {
          type: 'bulletListItem',
          content: [],
          children: [
            { type: 'diagram', content: 'second' },
            { type: 'mindMap', content: 'third' }
          ]
        }
      ]),
      2,
      'third updated'
    )
    expect(result.ok).toBe(true)
    const blocks = JSON.parse(result.ok ? result.content : '') as Array<{
      content: unknown
      children?: Array<{ content: unknown }>
    }>
    expect(blocks[0]?.content).toBe('first')
    expect(blocks[1]?.children?.[0]?.content).toBe('second')
    expect(blocks[1]?.children?.[1]?.content).toBe('third updated')
  })

  it('sets language only when provided, preserving other props', () => {
    const withProps = updateDiagramSource(
      'rich',
      rich([
        {
          type: 'diagram',
          props: { language: 'mermaid', backgroundColor: 'red' },
          content: 'a'
        }
      ]),
      0,
      'b',
      'plantuml'
    )
    expect(withProps.ok).toBe(true)
    const withPropsBlocks = JSON.parse(withProps.ok ? withProps.content : '') as Array<{
      props: unknown
    }>
    expect(withPropsBlocks[0]?.props).toEqual({ language: 'plantuml', backgroundColor: 'red' })

    const omitted = updateDiagramSource(
      'rich',
      rich([{ type: 'diagram', props: { language: 'graphviz' }, content: 'a' }]),
      0,
      'b'
    )
    expect(omitted.ok).toBe(true)
    const omittedBlocks = JSON.parse(omitted.ok ? omitted.content : '') as Array<{
      props: unknown
    }>
    expect(omittedBlocks[0]?.props).toEqual({ language: 'graphviz' })

    const created = updateDiagramSource(
      'rich',
      rich([{ type: 'diagram', content: 'a' }]),
      0,
      'b',
      'graphviz'
    )
    expect(created.ok).toBe(true)
    const createdBlocks = JSON.parse(created.ok ? created.content : '') as Array<{
      props: unknown
    }>
    expect(createdBlocks[0]?.props).toEqual({ language: 'graphviz' })
  })

  it('reports out-of-range, empty and non-diagram pages as not found', () => {
    const stored = rich([{ type: 'diagram', content: 'a' }])
    expect(updateDiagramSource('rich', stored, 1, 'b')).toEqual({
      ok: false,
      error: 'Diagram not found',
      reason: 'not_found'
    })
    expect(updateDiagramSource('rich', '', 0, 'b').ok).toBe(false)
    expect(updateDiagramSource('markdown', 'anything', 0, 'b')).toEqual({
      ok: false,
      error: 'Diagram not found',
      reason: 'not_found'
    })
  })

  it('reports malformed stored content distinctly', () => {
    expect(updateDiagramSource('rich', 'not json', 0, 'b')).toEqual({
      ok: false,
      error: 'Stored rich content is not valid JSON.',
      reason: 'malformed'
    })
    expect(updateDiagramSource('rich', '{"blocks":[]}', 0, 'b').ok).toBe(false)
  })
})

describe('updateDiagramSource — diagram pages', () => {
  it('updates one v2 entry, keeps the others, and revalidates the schema', async () => {
    const { parseVisualPageContent } = await import('../src/shared/schemas/visual-page-content.js')
    const result = updateDiagramSource(
      'diagram',
      JSON.stringify({
        version: 2,
        type: 'diagram',
        blocks: [
          { id: 'a', source: 'first' },
          { id: 'b', source: 'second', language: 'graphviz' }
        ]
      }),
      1,
      'second updated',
      'plantuml'
    )
    expect(result.ok).toBe(true)
    const reparsed = parseVisualPageContent(result.ok ? result.content : '')
    expect(reparsed.ok).toBe(true)
    expect(reparsed.ok && reparsed.value.blocks).toEqual([
      { id: 'a', source: 'first', language: 'mermaid' },
      { id: 'b', source: 'second updated', language: 'plantuml' }
    ])
  })

  it('preserves language when omitted and rewrites v1 as v2', () => {
    const v2 = updateDiagramSource(
      'diagram',
      JSON.stringify({
        version: 2,
        type: 'diagram',
        blocks: [{ id: 'a', source: 'first', language: 'graphviz' }]
      }),
      0,
      'updated'
    )
    expect(v2.ok).toBe(true)
    expect(JSON.parse(v2.ok ? v2.content : '')).toEqual({
      version: 2,
      type: 'diagram',
      blocks: [{ id: 'a', source: 'updated', language: 'graphviz' }]
    })

    const v1 = updateDiagramSource(
      'diagram',
      JSON.stringify({ version: 1, type: 'diagram', source: 'graph TD\n A --> B' }),
      0,
      'graph LR\n X --> Y'
    )
    expect(v1.ok).toBe(true)
    expect(JSON.parse(v1.ok ? v1.content : '')).toEqual({
      version: 2,
      type: 'diagram',
      blocks: [{ id: 'main', source: 'graph LR\n X --> Y' }]
    })
  })

  it('reports malformed content and out-of-range indexes', () => {
    expect(updateDiagramSource('diagram', 'garbage', 0, 'b').ok).toBe(false)
    expect(updateDiagramSource('diagram', 'garbage', 0, 'b')).toMatchObject({
      reason: 'malformed'
    })
    expect(
      updateDiagramSource(
        'diagram',
        JSON.stringify({ version: 1, type: 'diagram', source: 'a' }),
        1,
        'b'
      )
    ).toEqual({ ok: false, error: 'Diagram not found', reason: 'not_found' })
  })
})

function makeTempDir(): string {
  const dir = join(tmpdir(), `rtwiki-diagram-read-${Date.now()}-${randomUUID().slice(0, 8)}`)
  mkdirSync(dir, { recursive: true })
  return dir
}

function makeDeps(tempDir: string, db: ReturnType<typeof initDatabase>): AppDependencies {
  return {
    coordinator: new ShutdownCoordinator({
      stopGracefully: async () => {},
      closeDatabase: async () => {},
      logInfo: () => {},
      logWarn: () => {},
      logError: () => {},
      closeLogger: async () => {}
    }),
    token: randomUUID(),
    getDb: () => db,
    logger: {
      info: () => {},
      warn: () => {},
      error: () => {},
      close: async () => {}
    } as unknown as import('../src/server/logging/index.js').Logger,
    frontendDistDir: '',
    dataDir: tempDir,
    debugEventSink: { append: () => {} },
    host: '127.0.0.1'
  }
}

describe('diagram read routes', () => {
  let tempDir: string
  let db: ReturnType<typeof initDatabase>
  let app: ReturnType<typeof createApp>

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
    writeAiToolsSettings(() => db, {
      enabled: true,
      groups: { pages: true, attachments: true, schedule: true, settings: true, import: true }
    })
    app = createApp(makeDeps(tempDir, db))
  })

  afterAll(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  async function createPage(pageType: string, content: string): Promise<string> {
    const res = await app.request('/api/pages', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ title: `diagram probe ${randomUUID()}`, pageType, content })
    })
    expect(res.status, 'page create').toBe(201)
    const body = (await res.json()) as { page: { id: string } }
    return body.page.id
  }

  function richPageWithDiagrams(): Promise<string> {
    return createPage(
      'rich',
      rich([
        {
          type: 'diagram',
          id: 'd1',
          props: { language: 'plantuml' },
          content: '@startuml\nA --> B'
        },
        {
          type: 'bulletListItem',
          content: [],
          children: [{ type: 'diagram', content: 'graph TD\n X --> Y' }]
        }
      ])
    )
  }

  interface PageBody {
    page: { id: string; version: number; content: string; pageType: string }
  }

  async function getPage(pageId: string): Promise<PageBody['page']> {
    const res = await app.request(`/api/pages/${pageId}`)
    expect(res.status, 'page read').toBe(200)
    return ((await res.json()) as PageBody).page
  }

  function patchDiagram(
    pageId: string,
    index: string,
    body: { version?: number; source?: string; language?: string }
  ) {
    return app.request(`/api/pages/${pageId}/diagrams/${encodeURIComponent(index)}`, {
      method: 'PATCH',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(body)
    })
  }

  it('lists diagram sources with total equal to the returned count', async () => {
    const pageId = await richPageWithDiagrams()
    const res = await app.request(`/api/pages/${pageId}/diagrams`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as { diagrams: unknown[]; total: number }
    expect(body.total).toBe(2)
    expect(body.diagrams).toEqual([
      {
        index: 0,
        blockId: 'd1',
        language: 'plantuml',
        source: '@startuml\nA --> B',
        truncated: false
      },
      { index: 1, language: 'mermaid', source: 'graph TD\n X --> Y', truncated: false }
    ])
  })

  it('reads one diagram by traversal index', async () => {
    const pageId = await richPageWithDiagrams()
    const res = await app.request(`/api/pages/${pageId}/diagrams/1`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as { diagram: { index: number; source: string } }
    expect(body.diagram.index).toBe(1)
    expect(body.diagram.source).toBe('graph TD\n X --> Y')
  })

  it('lists diagram-page blocks through the same envelope', async () => {
    const pageId = await createPage(
      'diagram',
      JSON.stringify({
        version: 2,
        type: 'diagram',
        blocks: [
          { id: 'a', source: 'first' },
          { id: 'b', source: 'second', language: 'graphviz' }
        ]
      })
    )
    const res = await app.request(`/api/pages/${pageId}/diagrams`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as { diagrams: Array<{ blockId?: string }>; total: number }
    expect(body.total).toBe(2)
    expect(body.diagrams.map((d) => d.blockId)).toEqual(['a', 'b'])
  })

  it('returns an empty list for a page with no diagrams and 404 for its index', async () => {
    const pageId = await createPage(
      'rich',
      rich([{ type: 'paragraph', content: [{ type: 'text', text: 'prose', styles: {} }] }])
    )
    const list = await app.request(`/api/pages/${pageId}/diagrams`)
    expect(list.status).toBe(200)
    expect(await list.json()).toEqual({ diagrams: [], total: 0 })
    expect((await app.request(`/api/pages/${pageId}/diagrams/0`)).status).toBe(404)
  })

  it('returns an empty list for a non-diagram page type', async () => {
    const pageId = await createPage(
      'markdown',
      JSON.stringify({ version: 1, markdown: '# heading\n\n```mermaid\ngraph TD\n```' })
    )
    const list = await app.request(`/api/pages/${pageId}/diagrams`)
    expect(list.status).toBe(200)
    expect(await list.json()).toEqual({ diagrams: [], total: 0 })
    expect((await app.request(`/api/pages/${pageId}/diagrams/0`)).status).toBe(404)
  })

  it('returns an empty list for empty rich content', async () => {
    const pageId = await createPage('rich', '[]')
    db.run('UPDATE pages SET content = ? WHERE id = ?', ['', pageId])
    const list = await app.request(`/api/pages/${pageId}/diagrams`)
    expect(list.status).toBe(200)
    expect(await list.json()).toEqual({ diagrams: [], total: 0 })
  })

  it('answers 422 for malformed stored rich content', async () => {
    const pageId = await richPageWithDiagrams()
    db.run('UPDATE pages SET content = ? WHERE id = ?', ['not json', pageId])
    expect((await app.request(`/api/pages/${pageId}/diagrams`)).status).toBe(422)
    expect((await app.request(`/api/pages/${pageId}/diagrams/0`)).status).toBe(422)
  })

  it('answers 404 for an unknown or trashed page', async () => {
    const missing = randomUUID()
    expect((await app.request(`/api/pages/${missing}/diagrams`)).status).toBe(404)
    expect((await app.request(`/api/pages/${missing}/diagrams/0`)).status).toBe(404)

    const pageId = await richPageWithDiagrams()
    const trash = await app.request(`/api/pages/${pageId}`, { method: 'DELETE' })
    expect(trash.status).toBe(200)
    expect((await app.request(`/api/pages/${pageId}/diagrams`)).status).toBe(404)
    expect((await app.request(`/api/pages/${pageId}/diagrams/0`)).status).toBe(404)
  })

  it('answers 400 for a non-integer or negative index and 404 out of range', async () => {
    const pageId = await richPageWithDiagrams()
    for (const bad of ['-1', '1.5', 'abc']) {
      const res = await app.request(`/api/pages/${pageId}/diagrams/${bad}`)
      expect(res.status, bad).toBe(400)
    }
    expect((await app.request(`/api/pages/${pageId}/diagrams/2`)).status).toBe(404)
    expect((await app.request(`/api/pages/${pageId}/diagrams/99`)).status).toBe(404)
  })

  it('refuses hex, exponent and whitespace indexes on read and edit', async () => {
    const pageId = await richPageWithDiagrams()
    const { version } = await getPage(pageId)
    for (const bad of ['0x10', '1e1', '  ', '-1']) {
      const read = await app.request(`/api/pages/${pageId}/diagrams/${encodeURIComponent(bad)}`)
      expect(read.status, `GET ${JSON.stringify(bad)}`).toBe(400)
      const edit = await patchDiagram(pageId, bad, { version, source: 'graph TD\n A --> B' })
      expect(edit.status, `PATCH ${JSON.stringify(bad)}`).toBe(400)
    }
  })

  it('answers 404 for a missing page even when the index is invalid', async () => {
    const missing = randomUUID()
    const edit = await patchDiagram(missing, 'abc', { version: 1, source: 'graph TD\n A --> B' })
    expect(edit.status).toBe(404)
    expect((await app.request(`/api/pages/${missing}/diagrams/abc`)).status).toBe(404)
  })

  it('answers 422 for malformed stored diagram-page content', async () => {
    const pageId = await createPage(
      'diagram',
      JSON.stringify({ version: 1, type: 'diagram', source: 'graph TD\n A --> B' })
    )
    db.run('UPDATE pages SET content = ? WHERE id = ?', ['garbage', pageId])
    expect((await app.request(`/api/pages/${pageId}/diagrams`)).status).toBe(422)
    expect((await app.request(`/api/pages/${pageId}/diagrams/0`)).status).toBe(422)
    const { version } = await getPage(pageId)
    expect(
      (await patchDiagram(pageId, '0', { version, source: 'graph LR\n X --> Y' })).status
    ).toBe(422)
  })

  it('updates a rich diagram by index, preserving content form and other props', async () => {
    const pageId = await createPage(
      'rich',
      rich([
        {
          type: 'diagram',
          id: 'd1',
          props: { language: 'plantuml', backgroundColor: 'red' },
          content: '@startuml\nA --> B'
        },
        {
          type: 'bulletListItem',
          content: [],
          children: [
            {
              type: 'diagram',
              content: [
                { type: 'text', text: 'graph TD\n  X', styles: {} },
                { type: 'text', text: ' --> Y', styles: {} }
              ]
            }
          ]
        }
      ])
    )
    const before = await getPage(pageId)
    const res = await patchDiagram(pageId, '1', {
      version: before.version,
      source: 'graph LR\n  P --> Q',
      language: 'graphviz'
    })
    expect(res.status).toBe(200)
    const updated = ((await res.json()) as PageBody).page
    expect(updated.version).toBe(before.version + 1)

    const blocks = JSON.parse(updated.content) as Array<{
      content: unknown
      props?: unknown
      children?: Array<{ content: unknown; props?: unknown }>
    }>
    // The untouched bare-string block keeps its form and props.
    expect(blocks[0]?.content).toBe('@startuml\nA --> B')
    expect(blocks[0]?.props).toEqual({ language: 'plantuml', backgroundColor: 'red' })
    // The edited PlainContent[] block is now one text node with the new language.
    expect(blocks[1]?.children?.[0]?.content).toEqual([
      { type: 'text', text: 'graph LR\n  P --> Q', styles: {} }
    ])
    expect(blocks[1]?.children?.[0]?.props).toEqual({ language: 'graphviz' })

    const list = await app.request(`/api/pages/${pageId}/diagrams`)
    const body = (await list.json()) as {
      diagrams: Array<{ index: number; language: string; source: string }>
    }
    expect(body.diagrams.map((d) => [d.index, d.language, d.source])).toEqual([
      [0, 'plantuml', '@startuml\nA --> B'],
      [1, 'graphviz', 'graph LR\n  P --> Q']
    ])

    // Omitting language leaves the stored language unchanged.
    const again = await patchDiagram(pageId, '0', {
      version: updated.version,
      source: '@startuml\nC --> D'
    })
    expect(again.status).toBe(200)
    const againBlocks = JSON.parse(((await again.json()) as PageBody).page.content) as Array<{
      props?: unknown
    }>
    expect(againBlocks[0]?.props).toEqual({ language: 'plantuml', backgroundColor: 'red' })
  })

  it('updates a diagram-page entry and rewrites v1 as v2 on save', async () => {
    const v2PageId = await createPage(
      'diagram',
      JSON.stringify({
        version: 2,
        type: 'diagram',
        blocks: [
          { id: 'a', source: 'first' },
          { id: 'b', source: 'second', language: 'graphviz' }
        ]
      })
    )
    const v2Before = await getPage(v2PageId)
    const v2Res = await patchDiagram(v2PageId, '1', {
      version: v2Before.version,
      source: 'second updated',
      language: 'plantuml'
    })
    expect(v2Res.status).toBe(200)
    expect(JSON.parse(((await v2Res.json()) as PageBody).page.content)).toEqual({
      version: 2,
      type: 'diagram',
      blocks: [
        { id: 'a', source: 'first' },
        { id: 'b', source: 'second updated', language: 'plantuml' }
      ]
    })

    const v1PageId = await createPage(
      'diagram',
      JSON.stringify({ version: 1, type: 'diagram', source: 'graph TD\n A --> B' })
    )
    const v1Before = await getPage(v1PageId)
    const v1Res = await patchDiagram(v1PageId, '0', {
      version: v1Before.version,
      source: 'graph LR\n X --> Y'
    })
    expect(v1Res.status).toBe(200)
    // Actual behaviour: serializeVisualPageBlocks keeps synthetic id 'main' (visual-page-content.ts comment claiming replacement is inaccurate).
    expect(JSON.parse(((await v1Res.json()) as PageBody).page.content)).toEqual({
      version: 2,
      type: 'diagram',
      blocks: [{ id: 'main', source: 'graph LR\n X --> Y' }]
    })
  })

  it('answers 409 for a stale version on rich and diagram pages', async () => {
    const richId = await richPageWithDiagrams()
    const richBefore = await getPage(richId)
    expect(
      (await patchDiagram(richId, '0', { version: richBefore.version, source: 'updated' })).status
    ).toBe(200)
    expect(
      (await patchDiagram(richId, '0', { version: richBefore.version, source: 'stale write' }))
        .status
    ).toBe(409)

    const diagramId = await createPage(
      'diagram',
      JSON.stringify({ version: 1, type: 'diagram', source: 'graph TD\n A --> B' })
    )
    const diagramBefore = await getPage(diagramId)
    expect(
      (
        await patchDiagram(diagramId, '0', {
          version: diagramBefore.version,
          source: 'graph LR\n X --> Y'
        })
      ).status
    ).toBe(200)
    expect(
      (
        await patchDiagram(diagramId, '0', {
          version: diagramBefore.version,
          source: 'graph TD\n stale'
        })
      ).status
    ).toBe(409)
  })

  it('answers 400 for an invalid edit body', async () => {
    const pageId = await richPageWithDiagrams()
    const { version } = await getPage(pageId)
    expect((await patchDiagram(pageId, '0', { source: 'x' })).status).toBe(400)
    expect((await patchDiagram(pageId, '0', { version: 0, source: 'x' })).status).toBe(400)
    expect((await patchDiagram(pageId, '0', { version, source: 'x'.repeat(100_001) })).status).toBe(
      400
    )
    expect(
      (await patchDiagram(pageId, '0', { version, source: 'x', language: 'bogus' })).status
    ).toBe(400)
  })

  it('answers 404 for unknown, trashed, non-diagram, empty and out-of-range edits', async () => {
    expect((await patchDiagram(randomUUID(), '0', { version: 1, source: 'x' })).status).toBe(404)

    const trashedId = await richPageWithDiagrams()
    const trashedVersion = (await getPage(trashedId)).version
    expect((await app.request(`/api/pages/${trashedId}`, { method: 'DELETE' })).status).toBe(200)
    expect(
      (await patchDiagram(trashedId, '0', { version: trashedVersion, source: 'x' })).status
    ).toBe(404)

    const markdownId = await createPage(
      'markdown',
      JSON.stringify({ version: 1, markdown: '# heading' })
    )
    const markdownVersion = (await getPage(markdownId)).version
    expect(
      (await patchDiagram(markdownId, '0', { version: markdownVersion, source: 'x' })).status
    ).toBe(404)

    const emptyId = await createPage('rich', '[]')
    db.run('UPDATE pages SET content = ? WHERE id = ?', ['', emptyId])
    const emptyVersion = (await getPage(emptyId)).version
    expect((await patchDiagram(emptyId, '0', { version: emptyVersion, source: 'x' })).status).toBe(
      404
    )

    const richId = await richPageWithDiagrams()
    const richVersion = (await getPage(richId)).version
    expect((await patchDiagram(richId, '99', { version: richVersion, source: 'x' })).status).toBe(
      404
    )
  })

  it('answers 422 for malformed stored rich content on edit', async () => {
    const pageId = await richPageWithDiagrams()
    db.run('UPDATE pages SET content = ? WHERE id = ?', ['not json', pageId])
    const { version } = await getPage(pageId)
    expect((await patchDiagram(pageId, '0', { version, source: 'x' })).status).toBe(422)
  })

  it('captures the pre-edit snapshot as the newest revision', async () => {
    const pageId = await richPageWithDiagrams()
    const before = await getPage(pageId)
    const res = await patchDiagram(pageId, '0', {
      version: before.version,
      source: '@startuml\nEdited --> Diagram'
    })
    expect(res.status).toBe(200)
    const revisionsRes = await app.request(`/api/pages/${pageId}/revisions`)
    expect(revisionsRes.status).toBe(200)
    const body = (await revisionsRes.json()) as { revisions: Array<{ content: string }> }
    expect(body.revisions[0]?.content).toBe(before.content)
  })

  it('reindexes search through the normal update path after an edit', async () => {
    // Diagram source is deliberately withheld from the search index
    // (search-extraction.ts), so the edit is proven through the shared
    // reindex: the page stays findable by its prose and the stored row is
    // recomputed from the edited content.
    const proseToken = `diagramprose${randomUUID().replace(/-/g, '').slice(0, 12)}`
    const sourceToken = `diagramedited${randomUUID().replace(/-/g, '').slice(0, 12)}`
    const pageId = await createPage(
      'rich',
      rich([
        { type: 'paragraph', content: [{ type: 'text', text: proseToken, styles: {} }] },
        { type: 'diagram', content: 'graph TD\n A --> B' }
      ])
    )
    const before = await getPage(pageId)
    const res = await patchDiagram(pageId, '0', {
      version: before.version,
      source: `graph TD\n ${sourceToken} --> B`
    })
    expect(res.status).toBe(200)
    const updated = ((await res.json()) as PageBody).page

    const search = await app.request(`/api/pages?q=${proseToken}`)
    expect(search.status).toBe(200)
    const searchBody = (await search.json()) as { pages: Array<{ id: string }> }
    expect(searchBody.pages.some((page) => page.id === pageId)).toBe(true)

    const row = db.query('SELECT content FROM search_index WHERE page_id = ?').get(pageId) as
      | { content: string }
      | undefined
    expect(row?.content).toBe(extractSearchableContent('rich', updated.content))
    expect(row?.content).toContain(proseToken)
    expect(row?.content).not.toContain(sourceToken)
  })

  it('honours the 50-entry cap on the update path (51 blocks: 49 edits, 50 is 404)', async () => {
    const pageId = await createPage(
      'rich',
      rich(Array.from({ length: 51 }, (_, i) => ({ type: 'diagram', content: `source ${i}` })))
    )
    const list = await app.request(`/api/pages/${pageId}/diagrams`)
    expect(list.status).toBe(200)
    const listBody = (await list.json()) as {
      diagrams: Array<{ index: number; language: string; source: string; truncated: boolean }>
      total: number
    }
    expect(listBody.total).toBe(50)
    expect(listBody.diagrams).toHaveLength(50)
    expect(listBody.diagrams[49]).toEqual({
      index: 49,
      language: 'mermaid',
      source: 'source 49',
      truncated: false
    })

    const before = await getPage(pageId)
    const edit49 = await patchDiagram(pageId, '49', {
      version: before.version,
      source: 'source 49 updated'
    })
    expect(edit49.status).toBe(200)
    const after49 = ((await edit49.json()) as PageBody).page
    const blocksAfter49 = JSON.parse(after49.content) as Array<{ content: unknown }>
    expect(blocksAfter49[49]?.content).toBe('source 49 updated')
    // The 51st block, which the list never exposes, is untouched.
    expect(blocksAfter49[50]?.content).toBe('source 50')

    const edit50 = await patchDiagram(pageId, '50', {
      version: after49.version,
      source: 'source 50 updated'
    })
    expect(edit50.status).toBe(404)
    const blocksAfter50 = JSON.parse((await getPage(pageId)).content) as Array<{
      content: unknown
    }>
    expect(blocksAfter50[50]?.content).toBe('source 50')
  })

  it('honours the depth cap on the update path (depth 64 reachable, depth 65 omitted)', async () => {
    // A depth-64 diagram on an otherwise valid page: read, edited, and the
    // index beyond the returned count is 404.
    const atCapId = await createPage('rich', rich([nestedDiagram(64, 'at-cap source')]))
    const atCapList = await app.request(`/api/pages/${atCapId}/diagrams`)
    expect(atCapList.status).toBe(200)
    expect(await atCapList.json()).toEqual({
      diagrams: [{ index: 0, language: 'mermaid', source: 'at-cap source', truncated: false }],
      total: 1
    })
    const atCapBefore = await getPage(atCapId)
    const atCapEdit = await patchDiagram(atCapId, '0', {
      version: atCapBefore.version,
      source: 'at-cap updated'
    })
    expect(atCapEdit.status).toBe(200)
    const atCapAfter = ((await atCapEdit.json()) as PageBody).page
    expect(
      (await patchDiagram(atCapId, '1', { version: atCapAfter.version, source: 'beyond' })).status
    ).toBe(404)

    // Stored depth-65 content (inserted directly, as API creation rejects it):
    // GET omits it. PATCH answers 422, not the 404 the audit note expected:
    // updateDiagramSource runs validateRichDocument before the shared walker,
    // so a depth-65 document is malformed for the update path. It is still
    // never edited — the stored content is unchanged after the attempt.
    const beyondId = await createPage('rich', '[]')
    const beyondContent = rich([nestedDiagram(65, 'beyond-cap source')])
    db.run('UPDATE pages SET content = ? WHERE id = ?', [beyondContent, beyondId])
    const beyondList = await app.request(`/api/pages/${beyondId}/diagrams`)
    expect(beyondList.status).toBe(200)
    expect(await beyondList.json()).toEqual({ diagrams: [], total: 0 })
    const beyondBefore = await getPage(beyondId)
    expect(
      (await patchDiagram(beyondId, '0', { version: beyondBefore.version, source: 'edited' }))
        .status
    ).toBe(422)
    expect((await getPage(beyondId)).content).toBe(beyondContent)
  })

  it('leaves content, version, revisions and search_index unchanged after a 409', async () => {
    async function snapshotPage(pageId: string) {
      const page = await getPage(pageId)
      const revisionRow = db
        .query('SELECT COUNT(*) AS count FROM page_revisions WHERE page_id = ?')
        .get(pageId) as { count: number }
      const searchRow = db
        .query('SELECT page_id, title, content FROM search_index WHERE page_id = ?')
        .get(pageId) as { page_id: string; title: string; content: string } | null
      return {
        content: page.content,
        version: page.version,
        revisionCount: revisionRow.count,
        searchRow
      }
    }

    const richId = await richPageWithDiagrams()
    const richBeforeEdit = await getPage(richId)
    expect(
      (
        await patchDiagram(richId, '0', {
          version: richBeforeEdit.version,
          source: '@startuml\nEdited --> Diagram'
        })
      ).status
    ).toBe(200)
    const richSnapshot = await snapshotPage(richId)
    expect(richSnapshot.searchRow).not.toBeNull()
    expect(
      (await patchDiagram(richId, '0', { version: richBeforeEdit.version, source: 'stale write' }))
        .status
    ).toBe(409)
    expect(await snapshotPage(richId)).toEqual(richSnapshot)

    const diagramId = await createPage(
      'diagram',
      JSON.stringify({
        version: 2,
        type: 'diagram',
        blocks: [
          { id: 'a', source: 'first' },
          { id: 'b', source: 'second', language: 'graphviz' }
        ]
      })
    )
    const diagramBeforeEdit = await getPage(diagramId)
    expect(
      (
        await patchDiagram(diagramId, '1', {
          version: diagramBeforeEdit.version,
          source: 'second updated'
        })
      ).status
    ).toBe(200)
    const diagramSnapshot = await snapshotPage(diagramId)
    expect(diagramSnapshot.searchRow).not.toBeNull()
    expect(
      (
        await patchDiagram(diagramId, '1', {
          version: diagramBeforeEdit.version,
          source: 'stale write'
        })
      ).status
    ).toBe(409)
    expect(await snapshotPage(diagramId)).toEqual(diagramSnapshot)
  })
})
