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
import { MAX_BATCH_RESTORE_PAGES } from '../src/shared/constants/index.js'

/**
 * Batch trash restore (`POST /api/pages/batch-restore`).
 *
 * The parent/child decision under test: survivors restore SHALLOWEST-FIRST
 * through the same repository core as the single restore, so a child whose
 * pre-delete snapshot records its parent (the batch-delete case, where the
 * child was trashed deepest-first) lands under the restored parent instead
 * of taking the single-restore root fallback. Each page still returns to
 * the location its own snapshot recorded, and a restored parent only
 * reclaims LIVING promoted children — never a trashed one.
 */

const ORIGIN = 'http://localhost'

function makeTempDir(): string {
  const dir = join(tmpdir(), `rtwiki-batch-restore-${Date.now()}-${randomUUID().slice(0, 8)}`)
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

function livingChildren(parentId: string | null): Array<{ id: string; position: number }> {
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

function countRows(sql: string, id: string): number {
  const row = db.query(sql).get(id) as { c: number }
  return Number(row.c)
}

describe('POST /api/pages/batch-restore', () => {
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

  it('restores a trashed parent, child and grandchild together, shallowest-first, back under each other', async () => {
    const grandparent = await createPage('BR Grandparent')
    const parent = await createPage('BR Parent', grandparent.id)
    const child = await createPage('BR Child', parent.id)
    const grandchild = await createPage('BR Grandchild', child.id)
    // An UNSELECTED living child of the parent: trashing the parent promotes
    // it to the grandparent, and restoring the parent must reclaim it —
    // the single-restore eligible-children rule, preserved in the batch.
    const unselected = await createPage('BR Unselected', parent.id)

    // Trash parent+child+grandchild in one batch (deepest-first server-side,
    // so each snapshot records its original parent).
    const trashed = await postJson('/api/pages/batch-delete', {
      ids: [parent.id, child.id, grandchild.id]
    })
    expect(trashed.status).toBe(200)
    expect(pageRow(parent.id).deleted_at).not.toBeNull()
    expect(pageRow(child.id).deleted_at).not.toBeNull()
    expect(pageRow(grandchild.id).deleted_at).not.toBeNull()
    // The unselected child was promoted, not trashed.
    expect(pageRow(unselected.id).deleted_at).toBeNull()
    expect(pageRow(unselected.id).parent_id).toBe(grandparent.id)

    // Restore with the input deliberately deepest-first: the service must
    // still restore shallowest-first (parent, child, grandchild).
    const res = await postJson('/api/pages/batch-restore', {
      ids: [grandchild.id, child.id, parent.id]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { restoredIds: string[]; total: number }
    expect(body.restoredIds).toEqual([parent.id, child.id, grandchild.id])
    expect(body.total).toBe(3)

    for (const restored of [parent, child, grandchild]) {
      expect(pageRow(restored.id).deleted_at).toBeNull()
      expect(
        countRows(
          "SELECT COUNT(*) AS c FROM operation_log WHERE target_page_id = ? AND operation_kind IN ('page.restore', 'page.revision.restore')",
          restored.id
        )
      ).toBe(1)
      const fetched = await app.request(`/api/pages/${restored.id}`)
      expect(fetched.status).toBe(200)
    }

    // Hierarchy is whole again: parent under grandparent, child under
    // parent, grandchild under child — no root fallbacks.
    expect(pageRow(parent.id).parent_id).toBe(grandparent.id)
    expect(pageRow(child.id).parent_id).toBe(parent.id)
    expect(pageRow(grandchild.id).parent_id).toBe(child.id)
    // The promoted unselected child was reclaimed under the parent, after
    // the restored child at its recorded position.
    expect(pageRow(unselected.id).parent_id).toBe(parent.id)
    expect(livingChildren(parent.id).map((row) => row.id)).toEqual([child.id, unselected.id])
    expect(livingChildren(parent.id).map((row) => row.position)).toEqual([0, 1])
    expect(livingChildren(child.id).map((row) => row.id)).toEqual([grandchild.id])
  })

  it('skips unknown and not-trashed ids and restores only the trashed ones', async () => {
    const living = await createPage('BR Living')
    const trashedPage = await createPage('BR Trashed')
    const single = await app.request(`/api/pages/${trashedPage.id}`, {
      method: 'DELETE',
      headers: { origin: ORIGIN }
    })
    expect(single.status).toBe(200)

    const res = await postJson('/api/pages/batch-restore', {
      ids: [randomUUID(), living.id, trashedPage.id, trashedPage.id]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { restoredIds: string[]; total: number }
    // The duplicate also proves input dedupe: restored exactly once.
    expect(body.restoredIds).toEqual([trashedPage.id])
    expect(body.total).toBe(1)
    expect(pageRow(trashedPage.id).deleted_at).toBeNull()
    // The living page was skipped, untouched.
    expect(pageRow(living.id).deleted_at).toBeNull()
    const fetched = await app.request(`/api/pages/${living.id}`)
    expect(fetched.status).toBe(200)
  })

  it('restores a child whose parent stays trashed to the root, exactly like the single restore', async () => {
    const parent = await createPage('BR Orphan Parent')
    const child = await createPage('BR Orphan Child', parent.id)

    const trashed = await postJson('/api/pages/batch-delete', { ids: [parent.id, child.id] })
    expect(trashed.status).toBe(200)

    // Only the child is requested: its recorded parent is still trashed, so
    // the repository core's root fallback applies — no fabricated hierarchy.
    const res = await postJson('/api/pages/batch-restore', { ids: [child.id] })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { restoredIds: string[]; total: number }
    expect(body.restoredIds).toEqual([child.id])
    expect(pageRow(child.id).deleted_at).toBeNull()
    expect(pageRow(child.id).parent_id).toBeNull()
    expect(pageRow(parent.id).deleted_at).not.toBeNull()
  })

  it('refuses empty, non-uuid and over-cap batches with 400 and changes nothing', async () => {
    const trashedPage = await createPage('BR Survivor')
    const single = await app.request(`/api/pages/${trashedPage.id}`, {
      method: 'DELETE',
      headers: { origin: ORIGIN }
    })
    expect(single.status).toBe(200)

    const empty = await postJson('/api/pages/batch-restore', { ids: [] })
    expect(empty.status).toBe(400)

    const nonUuid = await postJson('/api/pages/batch-restore', { ids: ['not-a-uuid'] })
    expect(nonUuid.status).toBe(400)

    const overCap = await postJson('/api/pages/batch-restore', {
      ids: Array.from({ length: MAX_BATCH_RESTORE_PAGES + 1 }, () => randomUUID())
    })
    expect(overCap.status).toBe(400)

    // Nothing changed: the trashed page is still trashed.
    expect(pageRow(trashedPage.id).deleted_at).not.toBeNull()
    const fetched = await app.request(`/api/pages/${trashedPage.id}`)
    expect(fetched.status).toBe(404)
  })

  it('answers 200 with an empty list for an all-unknown batch', async () => {
    const res = await postJson('/api/pages/batch-restore', {
      ids: [randomUUID(), randomUUID()]
    })
    expect(res.status).toBe(200)
    const body = (await res.json()) as { restoredIds: string[]; total: number }
    expect(body).toEqual({ restoredIds: [], total: 0 })
  })

  it('answers 410 recovery_data_expired and rolls the whole batch back when one snapshot is invalid', async () => {
    const valid = await createPage('BR Rollback Valid')
    const invalid = await createPage('BR Rollback Invalid')
    for (const page of [valid, invalid]) {
      const single = await app.request(`/api/pages/${page.id}`, {
        method: 'DELETE',
        headers: { origin: ORIGIN }
      })
      expect(single.status).toBe(200)
      expect(pageRow(page.id).deleted_at).not.toBeNull()
    }

    // Invalidate ONE page's pre-delete snapshot. There is no `expires_at`
    // column: expiry is derived from `captured_at` age, and
    // `findLatestPreDeleteRevision` EXCLUDES expired or partial (NULL-field)
    // snapshots, returning null so a normal restore succeeds with reduced
    // fidelity — aging `captured_at` or NULLing a field would therefore NOT
    // answer 410 on this path. A corrupt-but-non-NULL `children_snapshot`
    // passes that filter and reaches `restoreTrashedPageCore`'s strict
    // validation, which throws RecoveryDataExpiredError (410).
    const latestPreDeleteRevision = (pageId: string): { id: string; children_snapshot: string } => {
      const row = db
        .query(
          `SELECT id, children_snapshot FROM page_revisions
           WHERE page_id = ? AND capture_kind = 'before_soft_delete'
           ORDER BY captured_at DESC, rowid DESC LIMIT 1`
        )
        .get(pageId) as { id: string; children_snapshot: string } | undefined
      if (!row) throw new Error(`no pre-delete revision for ${pageId}`)
      return row
    }
    const invalidRevision = latestPreDeleteRevision(invalid.id)
    // Sanity: both snapshots are well-formed before invalidation.
    expect(Array.isArray(JSON.parse(invalidRevision.children_snapshot))).toBe(true)
    expect(Array.isArray(JSON.parse(latestPreDeleteRevision(valid.id).children_snapshot))).toBe(
      true
    )
    db.run('UPDATE page_revisions SET children_snapshot = ? WHERE id = ?', [
      'not-valid-json',
      invalidRevision.id
    ])

    // Valid page first: shallowest-first ordering keeps input order for
    // equal depths, so the valid page is restored inside the transaction
    // BEFORE the invalid one throws — the rollback must undo it.
    const res = await postJson('/api/pages/batch-restore', { ids: [valid.id, invalid.id] })
    expect(res.status).toBe(410)
    const body = (await res.json()) as { error: string; code: string }
    expect(body.code).toBe('recovery_data_expired')

    // Whole transaction rolled back: BOTH pages are still trashed, and the
    // valid page recorded no restore operation.
    expect(pageRow(valid.id).deleted_at).not.toBeNull()
    expect(pageRow(invalid.id).deleted_at).not.toBeNull()
    expect(
      countRows(
        "SELECT COUNT(*) AS c FROM operation_log WHERE target_page_id = ? AND operation_kind IN ('page.restore', 'page.revision.restore')",
        valid.id
      )
    ).toBe(0)
    expect((await app.request(`/api/pages/${valid.id}`)).status).toBe(404)
    expect((await app.request(`/api/pages/${invalid.id}`)).status).toBe(404)
  })

  it('appears in the AI tool manifest while permanent delete stays absent', async () => {
    const res = await app.request('/api/ai/tools')
    expect(res.status).toBe(200)
    const body = (await res.json()) as {
      tools: Array<{ method: string; path: string }>
    }
    expect(
      body.tools.some((tool) => tool.method === 'POST' && tool.path === '/api/pages/batch-restore')
    ).toBe(true)
    expect(body.tools.some((tool) => tool.path.includes('/permanent'))).toBe(false)
  })
})
