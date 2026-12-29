/**
 * Reproducible SQLite query-plan and warm-timing baseline harness (WP-3A).
 *
 * Uses Bun's built-in `bun:sqlite` against `src-tauri/src/core/db/migrations/001_initial.sql`
 * with a deterministic synthetic corpus:
 * - 500 active pages (20 root pages + 24 child pages per root)
 * - 1,500 page revisions (3 revisions per page)
 * - 500 `search_index` rows (every 10th page contains `benchmarktarget`)
 *
 * Run:
 *   bun scripts/measure-baseline-sqlite.ts [--json]
 */
import { Database } from 'bun:sqlite'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import os from 'node:os'
import { join } from 'node:path'

interface QuerySpec {
  name: string
  sql: string
  params: (string | number)[]
}

const WARMUP_RUNS = 5
const TIMED_RUNS = 100

const QUERIES: QuerySpec[] = [
  {
    name: 'list_active_pages_tree',
    sql: 'SELECT id, title, parent_id, position, page_type, version, updated_at FROM pages WHERE deleted_at IS NULL ORDER BY parent_id, position, title, id',
    params: []
  },
  {
    name: 'list_children_by_parent',
    sql: 'SELECT id, title, parent_id, position, page_type, version, updated_at FROM pages WHERE deleted_at IS NULL AND parent_id = ? ORDER BY position, title, id',
    params: ['root-00']
  },
  {
    name: 'list_page_revisions',
    sql: 'SELECT id, page_id, version, title, created_at FROM page_revisions WHERE page_id = ? ORDER BY version DESC',
    params: ['root-00']
  },
  {
    name: 'list_trash_pages',
    sql: 'SELECT id, title, parent_id, deleted_at FROM pages WHERE deleted_at IS NOT NULL ORDER BY deleted_at DESC',
    params: []
  },
  {
    name: 'like_search_pages',
    sql: 'SELECT p.id, p.title, p.page_type FROM pages p JOIN search_index s ON s.page_id = p.id WHERE p.deleted_at IS NULL AND (p.title LIKE ? OR s.content LIKE ?) ORDER BY p.updated_at DESC LIMIT 50',
    params: ['%benchmarktarget%', '%benchmarktarget%']
  }
]

function seedCorpus(db: Database): void {
  const insertPage = db.prepare(
    `INSERT INTO pages (id, title, content, page_type, parent_id, position, version, created_at, updated_at, deleted_at)
     VALUES (?, ?, '[]', 'rich', ?, ?, 3, '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z', NULL)`
  )
  const insertRev = db.prepare(
    `INSERT INTO page_revisions (id, page_id, version, title, content, page_type, position, capture_kind, captured_at, created_at)
     VALUES (?, ?, ?, ?, '[]', 'rich', 0, 'save', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')`
  )
  const insertSearch = db.prepare(
    'INSERT INTO search_index (page_id, title, content) VALUES (?, ?, ?)'
  )

  const tx = db.transaction(() => {
    let idx = 0
    for (let r = 0; r < 20; r++) {
      const rootId = `root-${String(r).padStart(2, '0')}`
      const rootTitle = `Root Section ${r}`
      insertPage.run(rootId, rootTitle, null, r)
      for (let v = 1; v <= 3; v++) {
        insertRev.run(`${rootId}-v${v}`, rootId, v, rootTitle)
      }
      const rootBody =
        idx % 10 === 0 ? `Root overview with benchmarktarget token ${idx}` : `Root overview ${idx}`
      insertSearch.run(rootId, rootTitle, rootBody)
      idx++

      for (let c = 0; c < 24; c++) {
        const childId = `${rootId}-child-${String(c).padStart(2, '0')}`
        const childTitle = `Child Page ${r}-${c}`
        insertPage.run(childId, childTitle, rootId, c)
        for (let v = 1; v <= 3; v++) {
          insertRev.run(`${childId}-v${v}`, childId, v, childTitle)
        }
        const childBody =
          idx % 10 === 0
            ? `Child note containing benchmarktarget token ${idx}`
            : `Child note content ${idx}`
        insertSearch.run(childId, childTitle, childBody)
        idx++
      }
    }
  })
  tx()
  insertPage.finalize()
  insertRev.finalize()
  insertSearch.finalize()
}

function main(): void {
  const repoRoot = join(import.meta.dir, '..')
  const migrationPath = join(
    repoRoot,
    'src-tauri',
    'src',
    'core',
    'db',
    'migrations',
    '001_initial.sql'
  )
  const jsonMode = process.argv.includes('--json')

  const tmpDir = mkdtempSync(join(os.tmpdir(), 'rtwiki-wp3a-sqlite-'))
  const dbPath = join(tmpDir, 'baseline.sqlite')

  let db: Database | null = null
  try {
    db = new Database(dbPath)
    db.exec('PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;')
    db.exec(readFileSync(migrationPath, 'utf8'))
    seedCorpus(db)

    const results = QUERIES.map((q) => {
      const planStmt = db.prepare(`EXPLAIN QUERY PLAN ${q.sql}`)
      const planRows = planStmt.all(...q.params) as Array<{ detail: string }>
      planStmt.finalize()
      const plan = planRows.map((r) => r.detail).join(' | ')
      const stmt = db.prepare(q.sql)

      let rowCount = 0
      for (let i = 0; i < WARMUP_RUNS; i++) {
        rowCount = stmt.all(...q.params).length
      }

      const start = performance.now()
      for (let i = 0; i < TIMED_RUNS; i++) {
        stmt.all(...q.params)
      }
      const avgMs = (performance.now() - start) / TIMED_RUNS
      stmt.finalize()
      return {
        name: q.name,
        rows: rowCount,
        warmAvgMs: Number(avgMs.toFixed(3)),
        explainQueryPlan: plan,
        sql: q.sql
      }
    })

    db.exec('PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;')
    db.close(true)
    db = null

    const payload = {
      machine: {
        platform: os.platform(),
        release: os.release(),
        arch: os.arch(),
        cpu: os.cpus()[0]?.model ?? 'unknown',
        cores: os.cpus().length,
        totalMemGiB: Number((os.totalmem() / 1024 ** 3).toFixed(1)),
        bun: Bun.version
      },
      corpus: {
        activePages: 500,
        revisions: 1500,
        searchRows: 500,
        warmupRuns: WARMUP_RUNS,
        timedRuns: TIMED_RUNS
      },
      queries: results
    }

    if (jsonMode) {
      console.log(JSON.stringify(payload, null, 2))
      return
    }

    console.log(
      `Machine: ${payload.machine.platform} ${payload.machine.release} ${payload.machine.arch}, ${payload.machine.cpu} (${payload.machine.cores} logical cores), ${payload.machine.totalMemGiB} GiB RAM, Bun ${payload.machine.bun}`
    )
    console.log(
      'Corpus: 500 active pages, 1,500 revisions, 500 search_index rows (5 warmup + 100 timed runs)'
    )
    for (const r of results) {
      console.log(
        `${r.name}: rows=${r.rows} warmAvgMs=${r.warmAvgMs.toFixed(3)} | ${r.explainQueryPlan}`
      )
    }
  } finally {
    if (db) {
      try {
        db.close(true)
      } catch {
        // ignore close failure on error path
      }
    }
    try {
      rmSync(tmpDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 })
    } catch {
      // Best-effort cleanup on Windows if SQLite file handles settle asynchronously.
    }
  }
}

if (import.meta.main) {
  main()
}
