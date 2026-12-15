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
import { MAX_BATCH_DELETE_PAGES } from '../src/shared/constants/index.js'

/**
 * Batch soft-delete (`POST /api/pages/batch-delete`, sidebar-tree Phase 3).
 *
 * Rollback gap, documented rather than papered over: there is no test-only
 * seam to inject a failure into `softDeletePages` mid-batch (the repository
 * functions are module-level, not injectable), so the all-or-nothing rollback
 * of the single `BEGIN IMMEDIATE` is not exercised here. The transaction shape
 * is identical to `createPagesBatch`, whose rollback is covered in
 * `tests/pages-batch.test.ts`; adding a seam solely for this test would widen
 * the production surface for no behavioural gain.
 */

const ORIGIN = 'http://localhost'

function makeTempDir(): string {
  const dir = join(tmpdir(), `rtwiki-batch-delete-${Date.now()}-${randomUUID().slice(0, 8)}`)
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

function pageRow(id: string): {
  parent_id: string | null
  position: number
  deleted_at: string | null
} {
  const row = db.query('SELECT parent_id, position, deleted_at FROM pages WHERE id = ?').get(id) as
    | { parent_id: string | null; position: number; deleted_at: string | null }
    | undefined
  if (!row) throw new Error(`page row missing: ${id}`)
  return row
}

function countRows(sql: string, id: string): number {
  const row = db.query(sql).get(id) as { c: number }
  return Number(row.c)
}

describe('POST /api/pages/batch-delete', () => {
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

  it('trashes parent, child and grandchild when all are selected, deepest-first', async () => {
    const grandparent = await createPage('BD Grandparent')
    const parent = await createPage('BD Parent', grandparent.id)
    const child = await createPage('BD Child', parent.id)
    const grandchild = await createPage('BD Grandchild', child.id)

    const res = await postJson('/api/pages/batch-delete', {
      ids: [parent.id, child.id, grandchild.id]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { trashedIds: string[]; total: number }
    // Every explicitly requested living page is trashed — a selected
    // descendant is NOT dropped just because its ancestor is also selected
    // (trashing the ancestor alone would PROMOTE it, not cascade). Order is
    // deterministic deepest-first: grandchild, child, parent.
    expect(body.trashedIds).toEqual([grandchild.id, child.id, parent.id])
    expect(body.total).toBe(3)

    for (const trashed of [parent, child, grandchild]) {
      expect(pageRow(trashed.id).deleted_at).not.toBeNull()
      expect(
        countRows('SELECT COUNT(*) AS c FROM page_revisions WHERE page_id = ?', trashed.id)
      ).toBeGreaterThanOrEqual(1)
      expect(
        countRows(
          "SELECT COUNT(*) AS c FROM operation_log WHERE target_page_id = ? AND operation_kind = 'page.trash'",
          trashed.id
        )
      ).toBe(1)
      const fetched = await app.request(`/api/pages/${trashed.id}`)
      expect(fetched.status).toBe(404)
    }

    // The unselected grandparent is untouched and now has no living children.
    expect(pageRow(grandparent.id).deleted_at).toBeNull()
    const grandparentChildren = db
      .query('SELECT id FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position')
      .all(grandparent.id) as Array<{ id: string }>
    expect(grandparentChildren).toEqual([])
  })

  it('promotes an UNSELECTED child of a trashed parent to the grandparent, keeping positions consistent', async () => {
    const grandparent = await createPage('BD Promo Grandparent')
    const parent = await createPage('BD Promo Parent', grandparent.id)
    const uncle = await createPage('BD Promo Uncle', grandparent.id)
    const selectedChild = await createPage('BD Promo Selected Child', parent.id)
    const unselectedChild = await createPage('BD Promo Unselected Child', parent.id)
    const grandchild = await createPage('BD Promo Grandchild', unselectedChild.id)

    const res = await postJson('/api/pages/batch-delete', {
      ids: [parent.id, selectedChild.id]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { trashedIds: string[]; total: number }
    // Deepest-first: the selected child is trashed before its parent.
    expect(body.trashedIds).toEqual([selectedChild.id, parent.id])
    expect(body.total).toBe(2)

    expect(pageRow(parent.id).deleted_at).not.toBeNull()
    expect(pageRow(selectedChild.id).deleted_at).not.toBeNull()

    // The unselected child is NOT trashed: it is promoted to the trashed
    // parent's parent (the grandparent), and its own subtree is untouched.
    expect(pageRow(unselectedChild.id).deleted_at).toBeNull()
    expect(pageRow(unselectedChild.id).parent_id).toBe(grandparent.id)
    expect(pageRow(grandchild.id).deleted_at).toBeNull()
    expect(pageRow(grandchild.id).parent_id).toBe(unselectedChild.id)

    // Consistent tree: the grandparent's living children are the promoted
    // child (at the trashed parent's former position) then the uncle, at
    // contiguous positions [0, 1]; the trashed parent has no living children.
    const grandparentChildren = db
      .query(
        'SELECT id, position FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position'
      )
      .all(grandparent.id) as Array<{ id: string; position: number }>
    expect(grandparentChildren.map((row) => row.id)).toEqual([unselectedChild.id, uncle.id])
    expect(grandparentChildren.map((row) => Number(row.position))).toEqual([0, 1])
    const parentChildren = db
      .query('SELECT id FROM pages WHERE parent_id = ? AND deleted_at IS NULL')
      .all(parent.id)
    expect(parentChildren).toEqual([])
  })

  it('skips unknown and already-trashed ids and trashes only the living ones', async () => {
    const alreadyTrashed = await createPage('BD Already Trashed')
    const single = await app.request(`/api/pages/${alreadyTrashed.id}`, {
      method: 'DELETE',
      headers: { origin: ORIGIN }
    })
    expect(single.status).toBe(200)
    expect(pageRow(alreadyTrashed.id).deleted_at).not.toBeNull()

    const living = await createPage('BD Living')
    const res = await postJson('/api/pages/batch-delete', {
      ids: [randomUUID(), alreadyTrashed.id, living.id]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { trashedIds: string[]; total: number }
    expect(body.trashedIds).toEqual([living.id])
    expect(body.total).toBe(1)
    expect(pageRow(living.id).deleted_at).not.toBeNull()
  })

  it('trashes two unrelated pages with a revision and page.trash log each, keeping sibling positions consistent', async () => {
    const parent = await createPage('BD Sibling Parent')
    const s1 = await createPage('BD S1', parent.id)
    const s2 = await createPage('BD S2', parent.id)
    const s3 = await createPage('BD S3', parent.id)
    const s4 = await createPage('BD S4', parent.id)

    // The duplicate s2 also proves input dedupe: it is trashed exactly once.
    const res = await postJson('/api/pages/batch-delete', {
      ids: [s2.id, s2.id, s4.id]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { trashedIds: string[]; total: number }
    expect(body.trashedIds).toEqual([s2.id, s4.id])
    expect(body.total).toBe(2)

    for (const trashed of [s2, s4]) {
      expect(pageRow(trashed.id).deleted_at).not.toBeNull()
      expect(
        countRows('SELECT COUNT(*) AS c FROM page_revisions WHERE page_id = ?', trashed.id)
      ).toBeGreaterThanOrEqual(1)
      expect(
        countRows(
          "SELECT COUNT(*) AS c FROM operation_log WHERE target_page_id = ? AND operation_kind = 'page.trash'",
          trashed.id
        )
      ).toBe(1)
    }

    // Remaining siblings keep a consistent, contiguous position sequence.
    const remaining = db
      .query(
        'SELECT id, position FROM pages WHERE parent_id = ? AND deleted_at IS NULL ORDER BY position'
      )
      .all(parent.id) as Array<{ id: string; position: number }>
    expect(remaining.map((row) => row.id)).toEqual([s1.id, s3.id])
    expect(remaining.map((row) => Number(row.position))).toEqual([0, 1])
  })

  it('refuses empty, non-uuid and over-cap batches with 400 and changes nothing', async () => {
    const survivor = await createPage('BD Survivor')

    const empty = await postJson('/api/pages/batch-delete', { ids: [] })
    expect(empty.status).toBe(400)

    const nonUuid = await postJson('/api/pages/batch-delete', { ids: ['not-a-uuid'] })
    expect(nonUuid.status).toBe(400)

    const overCap = await postJson('/api/pages/batch-delete', {
      ids: Array.from({ length: MAX_BATCH_DELETE_PAGES + 1 }, () => randomUUID())
    })
    expect(overCap.status).toBe(400)

    // Nothing changed: the living page is untouched and has no trash log row.
    expect(pageRow(survivor.id).deleted_at).toBeNull()
    expect(
      countRows(
        "SELECT COUNT(*) AS c FROM operation_log WHERE target_page_id = ? AND operation_kind = 'page.trash'",
        survivor.id
      )
    ).toBe(0)
    const fetched = await app.request(`/api/pages/${survivor.id}`)
    expect(fetched.status).toBe(200)
  })

  it('answers 200 with an empty list for an all-unknown batch', async () => {
    const res = await postJson('/api/pages/batch-delete', {
      ids: [randomUUID(), randomUUID()]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { trashedIds: string[]; total: number }
    expect(body).toEqual({ trashedIds: [], total: 0 })
  })

  it('appears in the AI tool manifest while permanent delete stays absent', async () => {
    const res = await app.request('/api/ai/tools')
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      tools: Array<{ method: string; path: string }>
    }
    expect(
      body.tools.some((tool) => tool.method === 'POST' && tool.path === '/api/pages/batch-delete')
    ).toBe(true)
    expect(body.tools.some((tool) => tool.path.includes('/permanent'))).toBe(false)
  })
})
