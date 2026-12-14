import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { app } from '../src/server/app.js'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import type { Page } from '../src/shared/contracts/pages.js'
import { filterPagesByQuery } from '../src/web/hooks/pages-controller-utils.js'

/**
 * Phase 3 (Search) — pure title-matching helper and the server-backed LIKE
 * search the global Quick Finder relies on. No DOM is created here: the
 * controller/harness behaviour is covered in `search-phase3-controller.test.ts`.
 *
 * The sidebar tree filter itself is native/in-place since Phase 5
 * (`filterNodes` in `wb-tree-host.ts`, covered by
 * `sidebar-filter-expansion.test.ts`); the former React pre-filter helpers
 * (`visiblePagesForTree`, `filterAncestorIds`) were removed with it.
 */

function makeTempDir(): string {
  const dir = join(
    tmpdir(),
    `rtwiki-search3-test-${Date.now()}-${Math.random().toString(36).slice(2)}`
  )
  mkdirSync(dir, { recursive: true })
  return dir
}

function cleanup(dir: string): void {
  try {
    rmSync(dir, { recursive: true, force: true })
  } catch {
    // Ignore cleanup errors
  }
}

const now = new Date().toISOString()

function page(id: string, title: string, parentId: string | null, position = 0): Page {
  return {
    id,
    title,
    content: '',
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
    isSnippet: false
  }
}

describe('filterPagesByQuery (title matching contract)', () => {
  // root -> parent -> child, plus an unrelated sibling branch.
  const pages: Page[] = [
    page('root', 'Root', null, 0),
    page('parent', 'Parent', 'root', 0),
    page('child', 'Child Target', 'parent', 0),
    page('sibling', 'Sibling', 'root', 1),
    page('other', 'Other Branch', null, 1)
  ]

  it('returns the full collection unchanged for an empty query', () => {
    const result = filterPagesByQuery(pages, '')
    expect(result).toBe(pages)
    expect(result).toHaveLength(pages.length)
  })

  it('treats a whitespace-only query as empty', () => {
    expect(filterPagesByQuery(pages, '   ')).toBe(pages)
  })

  it('matches on title, case-insensitively', () => {
    expect(filterPagesByQuery(pages, 'child').map((p) => p.id)).toEqual(['child'])
    expect(filterPagesByQuery(pages, 'CHILD TARGET').map((p) => p.id)).toEqual(['child'])
  })

  it('matches on title only, never on content', () => {
    const withContent: Page = { ...page('hidden', 'Plain Title', null), content: 'needle in body' }
    expect(filterPagesByQuery([withContent], 'needle')).toHaveLength(0)
  })

  it('returns an empty list when nothing matches', () => {
    expect(filterPagesByQuery(pages, 'does-not-exist')).toEqual([])
  })

  it('does not mutate or reorder the real page list', () => {
    const before = JSON.stringify(pages)
    const result = filterPagesByQuery(pages, 'a')
    expect(JSON.stringify(pages)).toBe(before)
    // Original order preserved: Parent, Child Target and Other Branch
    // contain 'a'; Root and Sibling do not.
    expect(result.map((p) => p.id)).toEqual(['parent', 'child', 'other'])
  })
})

describe('global Quick Finder server search (LIKE over title and extracted text)', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>
  let serverPort: number

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)
    const server = Bun.serve({ fetch: app.fetch, port: 0, hostname: '127.0.0.1' })
    serverPort = server.port as number
  })

  afterAll(async () => {
    await closeDatabase()
    cleanup(tempDir)
  })

  const apiUrl = (): string => `http://127.0.0.1:${serverPort}`

  async function create(title: string, pageType: string, content?: string): Promise<void> {
    const res = await fetch(`${apiUrl()}/api/pages`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ title, pageType, ...(content === undefined ? {} : { content }) })
    })
    expect(res.status).toBe(201)
  }

  async function search(q: string): Promise<Page[]> {
    const res = await fetch(`${apiUrl()}/api/pages?q=${encodeURIComponent(q)}`)
    expect(res.status).toBe(200)
    const body = (await res.json()) as { pages: Page[] }
    return body.pages
  }

  it('finds a page by a word that appears only in its rich content', async () => {
    const rich = JSON.stringify([
      {
        id: 'b1',
        type: 'paragraph',
        props: {},
        content: [{ type: 'text', text: 'zephyrine appears only in the body', styles: {} }],
        children: []
      }
    ])
    await create('Content Needle Host', 'rich', rich)
    const hits = await search('zephyrine')
    expect(hits.some((p) => p.title === 'Content Needle Host')).toBe(true)
  })

  it('finds a page by extracted markdown text', async () => {
    const markdown = JSON.stringify({ version: 1, markdown: 'pangolin extracted markdown text' })
    await create('Markdown Needle Host', 'markdown', markdown)
    const hits = await search('pangolin')
    expect(hits.some((p) => p.title === 'Markdown Needle Host')).toBe(true)
  })

  it('finds a page by title', async () => {
    await create('Title Needle Unicorn', 'rich')
    const hits = await search('Unicorn')
    expect(hits.some((p) => p.title === 'Title Needle Unicorn')).toBe(true)
  })

  it('returns no results for a term that matches nothing', async () => {
    expect(await search('termthatmatchesnothingxyz')).toEqual([])
  })
})
