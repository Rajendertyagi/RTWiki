import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { extractDiagrams } from '../src/server/diagrams/diagram-extraction.js'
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
function nestedDiagram(depth: number): unknown {
  let block: unknown = { type: 'diagram', content: 'deep source' }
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
})
