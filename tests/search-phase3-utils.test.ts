import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { app } from '../src/server/app.js'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import type { Page } from '../src/shared/contracts/pages.js'
import {
  filterAncestorIds,
  filterPagesByQuery,
  visiblePagesForTree
} from '../src/web/hooks/pages-controller-utils.js'

/**
 * Phase 3 (Search) — pure sidebar-filter helpers and the server-backed LIKE
 * search the global Quick Finder relies on. No DOM is created here: the
 * controller/harness behaviour is covered in `search-phase3-controller.test.ts`.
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

describe('visiblePagesForTree (local sidebar tree filter)', () => {
  // root -> parent -> child, plus an unrelated sibling branch.
  const pages: Page[] = [
    page('root', 'Root', null, 0),
    page('parent', 'Parent', 'root', 0),
    page('child', 'Child Target', 'parent', 0),
    page('sibling', 'Sibling', 'root', 1),
    page('other', 'Other Branch', null, 1)
  ]

  it('returns the full collection unchanged for an empty query', () => {
    const result = visiblePagesForTree(pages, '')
    expect(result).toBe(pages)
    expect(result).toHaveLength(pages.length)
  })

  it('treats a whitespace-only query as empty', () => {
    expect(visiblePagesForTree(pages, '   ')).toBe(pages)
  })

  it('shows a matching child together with its whole ancestor path', () => {
    const result = visiblePagesForTree(pages, 'child')
    expect(result.map((p) => p.id)).toEqual(['root', 'parent', 'child'])
  })

  it('is case-insensitive', () => {
    expect(visiblePagesForTree(pages, 'CHILD TARGET').map((p) => p.id)).toEqual([
      'root',
      'parent',
      'child'
    ])
  })

  it('matches on title only, never on content', () => {
    const withContent: Page = { ...page('hidden', 'Plain Title', null), content: 'needle in body' }
    expect(filterPagesByQuery([withContent], 'needle')).toHaveLength(0)
    expect(visiblePagesForTree([withContent], 'needle')).toHaveLength(0)
  })

  it('returns an empty view when nothing matches', () => {
    expect(visiblePagesForTree(pages, 'does-not-exist')).toEqual([])
  })

  it('does not mutate or reorder the real page list', () => {
    const before = JSON.stringify(pages)
    const result = visiblePagesForTree(pages, 'child')
    expect(JSON.stringify(pages)).toBe(before)
    // The result is a filtered view in original order, not a re-sorted list.
    expect(result.map((p) => p.id)).toEqual(['root', 'parent', 'child'])
    expect(result[0]).toBe(pages[0])
  })

  it('de-duplicates shared ancestors across multiple matches', () => {
    const result = visiblePagesForTree(pages, 'a')
    // 'Parent', 'Child Target', 'Sibling' and 'Branch' all contain 'a';
    // 'root' is the shared ancestor and must appear exactly once.
    const ids = result.map((p) => p.id)
    expect(new Set(ids).size).toBe(ids.length)
    expect(ids.filter((id) => id === 'root')).toHaveLength(1)
  })

  it('does not hang on a cyclic parent chain', () => {
    const cyclic: Page[] = [{ ...page('a', 'Alpha', 'b') }, { ...page('b', 'Beta', 'a') }]
    expect(visiblePagesForTree(cyclic, 'Alpha').map((p) => p.id)).toEqual(['a', 'b'])
  })

  it('stops at a missing ancestor instead of throwing', () => {
    const orphan: Page[] = [page('orphan', 'Orphan', 'missing-parent')]
    expect(visiblePagesForTree(orphan, 'orphan').map((p) => p.id)).toEqual(['orphan'])
  })
})

describe('filterAncestorIds (ancestor expansion for filtered tree)', () => {
  const pages: Page[] = [
    page('root', 'Root', null, 0),
    page('parent', 'Parent', 'root', 0),
    page('child', 'Child Target', 'parent', 0),
    page('sibling', 'Sibling', 'root', 1),
    page('other', 'Other Branch', null, 1)
  ]

  it('returns an empty set for an empty or whitespace-only query', () => {
    expect([...filterAncestorIds(pages, '')]).toEqual([])
    expect([...filterAncestorIds(pages, '   ')]).toEqual([])
  })

  it('returns ancestor IDs needed to reveal a deeply nested match', () => {
    const ids = filterAncestorIds(pages, 'child')
    expect([...ids].sort()).toEqual(['parent', 'root'])
  })

  it('does not include the matching page itself when it is not an ancestor', () => {
    const ids = filterAncestorIds(pages, 'child')
    expect(ids.has('child')).toBe(false)
  })

  it('includes a matching page when it is also an ancestor of another match', () => {
    const nested: Page[] = [
      page('root', 'Root', null, 0),
      page('mid', 'Mid Match', 'root', 0),
      page('leaf', 'Leaf Match', 'mid', 0)
    ]
    const ids = filterAncestorIds(nested, 'match')
    expect(ids.has('root')).toBe(true)
    expect(ids.has('mid')).toBe(true)
    expect(ids.has('leaf')).toBe(false)
  })

  it('returns an empty set when nothing matches', () => {
    expect([...filterAncestorIds(pages, 'does-not-exist')]).toEqual([])
  })

  it('is cycle-guarded and stops at missing ancestors', () => {
    const cyclic: Page[] = [{ ...page('a', 'Alpha', 'b') }, { ...page('b', 'Beta', 'a') }]
    expect(() => filterAncestorIds(cyclic, 'Alpha')).not.toThrow()
    const orphan: Page[] = [page('orphan', 'Orphan', 'missing-parent')]
    expect([...filterAncestorIds(orphan, 'orphan')]).toEqual([])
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
