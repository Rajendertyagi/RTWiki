import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import * as repo from '../src/server/repositories/page-repository.js'
import * as service from '../src/server/services/page-service.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'
import { buildInternalLinkHref } from '../src/shared/schemas/page-links.js'

/**
 * Backlink/reference counts on the page list (plan Phase 15).
 *
 * The list endpoints merge one aggregate `page_links` count per list
 * window onto each page DTO as `backlinkCount` — never one lookup per
 * row. These tests pin: multi-source counts (A→B, A→C, B→C ⇒ C=2, B=1,
 * A=0), both list branches (plain and search), the single aggregate
 * query (stub-db statement count), the empty-id guard, living-source
 * semantics (a trashed source stops counting), and the HTTP surface.
 */

function makeTempDir(): string {
  const dir = join(
    tmpdir(),
    `rtwiki-backlink-counts-${Date.now()}-${Math.random().toString(36).slice(2)}`
  )
  mkdirSync(dir, { recursive: true })
  return dir
}

function paragraphWithLinks(id: string, targetIds: string[]): Record<string, unknown> {
  return {
    id,
    type: 'paragraph',
    content: targetIds.map((targetId) => ({
      type: 'link',
      href: buildInternalLinkHref(targetId),
      content: [{ type: 'text', text: 'related', styles: {} }]
    }))
  }
}

const PREFIX = `BLC-${Date.now()}`

describe('page list backlink counts', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>
  let app: ReturnType<typeof createApp>
  let aId: string
  let bId: string
  let cId: string

  beforeAll(async () => {
    tempDir = makeTempDir()
    db = initDatabase(tempDir)
    await runMigrations(db)

    const deps: AppDependencies = {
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
      debugEventSink: { append: () => {} },
      host: '127.0.0.1'
    }
    app = createApp(deps)

    // Seed A→B, A→C, B→C (targets first so their ids exist).
    const b = service.createPage(db, { title: `${PREFIX}-B`, pageType: 'rich', content: '' })
    const c = service.createPage(db, { title: `${PREFIX}-C`, pageType: 'rich', content: '' })
    const a = service.createPage(db, {
      title: `${PREFIX}-A`,
      pageType: 'rich',
      content: JSON.stringify([paragraphWithLinks('pa', [b.id, c.id])])
    })
    service.updatePage(db, b.id, {
      content: JSON.stringify([paragraphWithLinks('pb', [c.id])]),
      version: b.version
    })
    aId = a.id
    bId = b.id
    cId = c.id
  })

  afterAll(async () => {
    await closeDatabase()
    try {
      rmSync(tempDir, { recursive: true, force: true })
    } catch {}
  })

  function countById(pages: Array<{ id: string; backlinkCount?: number }>): Map<string, number> {
    return new Map(pages.map((p) => [p.id, p.backlinkCount ?? 0]))
  }

  it('plain list branch: C referenced by 2 pages → 2, B → 1, A → 0', () => {
    const counts = countById(service.listPages(db, { limit: 100 }).pages)
    expect(counts.get(cId)).toBe(2)
    expect(counts.get(bId)).toBe(1)
    expect(counts.get(aId)).toBe(0)
  })

  it('search list branch carries the same counts', () => {
    const result = service.listPages(db, { search: PREFIX, limit: 100 })
    const counts = countById(result.pages)
    expect(result.pages.length).toBeGreaterThanOrEqual(3)
    expect(counts.get(cId)).toBe(2)
    expect(counts.get(bId)).toBe(1)
    expect(counts.get(aId)).toBe(0)
  })

  it('repository aggregate returns a Map and guards the empty id list', () => {
    const counts = repo.countBacklinksByTarget(db, [aId, bId, cId])
    expect(counts.get(cId)).toBe(2)
    expect(counts.get(bId)).toBe(1)
    expect(counts.has(aId)).toBe(false)
    expect(repo.countBacklinksByTarget(db, []).size).toBe(0)
  })

  it('issues exactly one aggregate query for the whole window (no N+1)', () => {
    const statements: string[] = []
    const paramsSeen: unknown[][] = []
    const stubDb = {
      query(sql: string) {
        statements.push(sql)
        return {
          all: (...params: unknown[]) => {
            paramsSeen.push(params)
            return [{ target_id: 'target-x', c: 2 }]
          }
        }
      }
    } as unknown as Parameters<typeof repo.countBacklinksByTarget>[0]

    const counts = repo.countBacklinksByTarget(stubDb, ['target-x', 'target-y'])
    expect(statements.length).toBe(1)
    expect(statements[0]).toContain('page_links')
    expect(statements[0]).toContain('GROUP BY')
    expect(paramsSeen).toEqual([['target-x', 'target-y']])
    expect(counts.get('target-x')).toBe(2)
    expect(counts.has('target-y')).toBe(false)

    // Empty window: no statement at all.
    const empty = repo.countBacklinksByTarget(stubDb, [])
    expect(empty.size).toBe(0)
    expect(statements.length).toBe(1)
  })

  it('chunks the IN list at 500 ids so >999 targets cannot hit SQLite’s variable limit', () => {
    const statements: string[] = []
    const paramsSeen: unknown[][] = []
    const stubDb = {
      query(sql: string) {
        statements.push(sql)
        return {
          all: (...params: unknown[]) => {
            paramsSeen.push(params)
            // One count row per bound target, as the real GROUP BY would emit.
            return params.map((targetId) => ({ target_id: targetId, c: 1 }))
          }
        }
      }
    } as unknown as Parameters<typeof repo.countBacklinksByTarget>[0]

    const targetIds = Array.from({ length: 1001 }, (_, i) => `target-${i}`)
    const counts = repo.countBacklinksByTarget(stubDb, targetIds)

    // 1001 ids = chunks of 500 + 500 + 1; no statement binds more than 500.
    expect(statements.length).toBe(3)
    expect(paramsSeen.map((params) => params.length)).toEqual([500, 500, 1])
    for (const sql of statements) expect(sql).toContain('GROUP BY')
    // Every target's count is merged across chunks.
    expect(counts.size).toBe(1001)
    expect(counts.get('target-0')).toBe(1)
    expect(counts.get('target-999')).toBe(1)
    expect(counts.get('target-1000')).toBe(1)
  })

  it('HTTP list returns backlinkCount matching the service (both branches)', async () => {
    const serviceCounts = countById(service.listPages(db, { limit: 100 }).pages)

    const plain = await app.fetch(new Request('http://127.0.0.1:8080/api/pages?limit=100'))
    expect(plain.status).toBe(200)
    const plainBody = (await plain.json()) as {
      pages: Array<{ id: string; backlinkCount?: number }>
    }
    const httpCounts = countById(plainBody.pages)
    expect(httpCounts.get(cId)).toBe(serviceCounts.get(cId))
    expect(httpCounts.get(bId)).toBe(serviceCounts.get(bId))
    expect(httpCounts.get(aId)).toBe(serviceCounts.get(aId))

    const searched = await app.fetch(
      new Request(`http://127.0.0.1:8080/api/pages?q=${encodeURIComponent(PREFIX)}&limit=100`)
    )
    expect(searched.status).toBe(200)
    const searchedBody = (await searched.json()) as {
      pages: Array<{ id: string; backlinkCount?: number }>
    }
    const searchedCounts = countById(searchedBody.pages)
    expect(searchedCounts.get(cId)).toBe(2)
    expect(searchedCounts.get(bId)).toBe(1)
    expect(searchedCounts.get(aId)).toBe(0)
  })

  it('a trashed source stops counting (living sources only)', () => {
    const d = service.createPage(db, {
      title: `${PREFIX}-D`,
      pageType: 'rich',
      content: JSON.stringify([paragraphWithLinks('pd', [cId])])
    })
    expect(countById(service.listPages(db, { limit: 100 }).pages).get(cId)).toBe(3)

    service.softDeletePage(db, d.id)
    expect(countById(service.listPages(db, { limit: 100 }).pages).get(cId)).toBe(2)
  })
})
