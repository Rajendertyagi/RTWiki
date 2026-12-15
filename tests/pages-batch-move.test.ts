import { afterAll, beforeAll, describe, expect, it } from 'bun:test'
import { randomUUID } from 'node:crypto'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { type AppDependencies, createApp } from '../src/server/app.js'
import { closeDatabase, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { writeAiToolsSettings } from '../src/server/settings/index.js'
import { ShutdownCoordinator } from '../src/server/shutdown-coordinator.js'
import { MAX_BATCH_MOVE_PAGES } from '../src/shared/constants/index.js'

/**
 * Batch hierarchy move (`POST /api/pages/batch-move`, sidebar-tree Phase 9).
 *
 * The batch is all-or-nothing: one `BEGIN IMMEDIATE` in the service, the
 * repository's per-page core inside it, rollback on any throw. The cycle
 * test below proves rollback by placing a valid move BEFORE the conflicting
 * one in the same batch and asserting the valid move did not commit either.
 * Unknown page/parent ids answer 404 (the same `HierarchyError` the
 * single-page move raises); schema-invalid bodies answer 400. Both commit
 * nothing.
 */

const ORIGIN = 'http://localhost'

function makeTempDir(): string {
  const dir = join(tmpdir(), `rtwiki-batch-move-${Date.now()}-${randomUUID().slice(0, 8)}`)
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

interface Page {
  id: string
  title: string
  parentId: string | null
  position: number
}

interface Move {
  id: string
  newParentId: string | null
  newPosition: number
}

let tempDir: string
let app: ReturnType<typeof createApp>
let db: ReturnType<typeof initDatabase>

async function postJson(path: string, body: unknown): Promise<Response> {
  return app.request(path, {
    method: 'POST',
    headers: { 'content-type': 'application/json', origin: ORIGIN },
    body: JSON.stringify(body)
  })
}

async function createPage(title: string, parentId?: string): Promise<Page> {
  const res = await postJson('/api/pages', {
    title,
    pageType: 'rich',
    content: '[]',
    ...(parentId === undefined ? {} : { parentId })
  })
  expect(res.status).toBe(201)
  return ((await res.json()) as { page: Page }).page
}

function pageRow(id: string): { parent_id: string | null; position: number } {
  const row = db.query('SELECT parent_id, position FROM pages WHERE id = ?').get(id) as
    | { parent_id: string | null; position: number }
    | undefined
  if (!row) throw new Error(`page row missing: ${id}`)
  return row
}

/** Ordered (id, position) rows for one sibling set; parentId null = roots. */
function siblingRows(parentId: string | null): Array<{ id: string; position: number }> {
  const rows =
    parentId === null
      ? (db
          .query(
            'SELECT id, position FROM pages WHERE parent_id IS NULL AND deleted_at IS NULL ORDER BY position'
          )
          .all() as Array<{ id: string; position: number }>)
      : (db
          .query(
            'SELECT id, position FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position'
          )
          .all(parentId) as Array<{ id: string; position: number }>)
  return rows.map((row) => ({ id: row.id, position: Number(row.position) }))
}

function expectContiguous(parentId: string | null): void {
  const rows = siblingRows(parentId)
  expect(rows.map((row) => row.position)).toEqual(rows.map((_, index) => index))
}

describe('POST /api/pages/batch-move', () => {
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

  it('moves two unrelated pages atomically under a new parent', async () => {
    const target = await createPage('BM Target')
    const existing = await createPage('BM Existing Child', target.id)
    const first = await createPage('BM First')
    const second = await createPage('BM Second')

    const res = await postJson('/api/pages/batch-move', {
      moves: [
        { id: first.id, newParentId: target.id, newPosition: 1 },
        { id: second.id, newParentId: target.id, newPosition: 2 }
      ] satisfies Move[]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { movedIds: string[]; total: number }
    expect(body.movedIds).toEqual([first.id, second.id])
    expect(body.total).toBe(2)

    expect(pageRow(first.id).parent_id).toBe(target.id)
    expect(pageRow(second.id).parent_id).toBe(target.id)
    expect(siblingRows(target.id).map((row) => row.id)).toEqual([existing.id, first.id, second.id])
    // Destination and origin sibling sequences stay contiguous.
    expectContiguous(target.id)
    expectContiguous(null)
  })

  it('moves only the ancestor when parent and child are both in the batch', async () => {
    const target = await createPage('BM Ancestor Target')
    const parent = await createPage('BM Parent')
    const child = await createPage('BM Child', parent.id)

    const res = await postJson('/api/pages/batch-move', {
      moves: [
        { id: parent.id, newParentId: target.id, newPosition: 0 },
        { id: child.id, newParentId: target.id, newPosition: 1 }
      ] satisfies Move[]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { movedIds: string[]; total: number }
    // The child's own move is dropped: the ancestor move carries its subtree.
    expect(body.movedIds).toEqual([parent.id])
    expect(body.total).toBe(1)

    expect(pageRow(parent.id).parent_id).toBe(target.id)
    expect(pageRow(child.id).parent_id).toBe(parent.id)
    expect(siblingRows(target.id).map((row) => row.id)).toEqual([parent.id])
    expectContiguous(target.id)
    expectContiguous(parent.id)
  })

  it('refuses a cycle (move under own descendant) and commits nothing, including earlier valid moves', async () => {
    const ancestor = await createPage('BM Cycle Ancestor')
    const middle = await createPage('BM Cycle Middle', ancestor.id)
    const leaf = await createPage('BM Cycle Leaf', middle.id)
    const bystander = await createPage('BM Cycle Bystander')
    const bystanderHome = await createPage('BM Cycle Bystander Home')

    const res = await postJson('/api/pages/batch-move', {
      moves: [
        // Valid on its own — must still roll back with the batch.
        { id: bystander.id, newParentId: bystanderHome.id, newPosition: 0 },
        // Cycle: the ancestor under its own descendant.
        { id: ancestor.id, newParentId: leaf.id, newPosition: 0 }
      ] satisfies Move[]
    })
    expect(res.status).toBe(400)

    expect(pageRow(bystander.id).parent_id).toBeNull()
    expect(pageRow(ancestor.id).parent_id).toBeNull()
    expect(pageRow(middle.id).parent_id).toBe(ancestor.id)
    expect(pageRow(leaf.id).parent_id).toBe(middle.id)
    expectContiguous(null)
  })

  it('refuses invalid ids and positions with 400 and changes nothing', async () => {
    const survivor = await createPage('BM Survivor')
    const home = await createPage('BM Survivor Home')

    const cases: unknown[] = [
      { moves: [] },
      { moves: [{ id: 'not-a-uuid', newParentId: home.id, newPosition: 0 }] },
      { moves: [{ id: survivor.id, newParentId: 'not-a-uuid', newPosition: 0 }] },
      { moves: [{ id: survivor.id, newParentId: home.id, newPosition: -1 }] },
      { moves: [{ id: survivor.id, newParentId: home.id, newPosition: 1.5 }] },
      {
        moves: Array.from({ length: MAX_BATCH_MOVE_PAGES + 1 }, () => ({
          id: survivor.id,
          newParentId: home.id,
          newPosition: 0
        }))
      }
    ]
    for (const body of cases) {
      const res = await postJson('/api/pages/batch-move', body)
      expect(res.status, JSON.stringify(body).slice(0, 80)).toBe(400)
      expect(pageRow(survivor.id).parent_id).toBeNull()
    }
  })

  it('answers 404 for an unknown page or parent and commits nothing', async () => {
    const survivor = await createPage('BM Unknown Survivor')
    const home = await createPage('BM Unknown Home')

    const unknownPage = await postJson('/api/pages/batch-move', {
      moves: [
        { id: survivor.id, newParentId: home.id, newPosition: 0 },
        { id: randomUUID(), newParentId: home.id, newPosition: 1 }
      ] satisfies Move[]
    })
    expect(unknownPage.status).toBe(404)
    expect(pageRow(survivor.id).parent_id).toBeNull()

    const unknownParent = await postJson('/api/pages/batch-move', {
      moves: [{ id: survivor.id, newParentId: randomUUID(), newPosition: 0 }] satisfies Move[]
    })
    expect(unknownParent.status).toBe(404)
    expect(pageRow(survivor.id).parent_id).toBeNull()
  })

  it('duplicate ids keep their first move (first-wins dedupe)', async () => {
    const firstHome = await createPage('BM Dup First Home')
    const secondHome = await createPage('BM Dup Second Home')
    const mover = await createPage('BM Dup Mover')

    const res = await postJson('/api/pages/batch-move', {
      moves: [
        { id: mover.id, newParentId: firstHome.id, newPosition: 0 },
        { id: mover.id, newParentId: secondHome.id, newPosition: 0 }
      ] satisfies Move[]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { movedIds: string[]; total: number }
    // The duplicate is dropped before anything moves: one move, first wins.
    expect(body.movedIds).toEqual([mover.id])
    expect(body.total).toBe(1)

    expect(pageRow(mover.id).parent_id).toBe(firstHome.id)
    expect(siblingRows(firstHome.id).map((row) => row.id)).toEqual([mover.id])
    expect(siblingRows(secondHome.id).map((row) => row.id)).toEqual([])
    expectContiguous(firstHome.id)
    expectContiguous(secondHome.id)
  })

  it('appears in the AI tool manifest', async () => {
    const res = await app.request('/api/ai/tools')
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      tools: Array<{ method: string; path: string }>
    }
    expect(
      body.tools.some((tool) => tool.method === 'POST' && tool.path === '/api/pages/batch-move')
    ).toBe(true)
  })
})
