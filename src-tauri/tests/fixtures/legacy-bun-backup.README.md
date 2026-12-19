# Legacy Bun-created backup fixture

`legacy-bun-backup.sqlite` is a real backup taken by the **retired Bun backend's**
production `createBackup` service (`src/server/backup/backup-service.ts`,
`VACUUM INTO` onto the daily slot). `legacy-bun-backup.fingerprint.json` holds its
provenance and the full per-table fingerprint.

It exists so that backups written by the Bun backend stay provably restorable
after `src/server/` is deleted: `src-tauri/tests/legacy_backup.rs` validates the
fixture through the Rust validation path, restores it through the Rust restore
path into a temp directory and compares the fingerprint. No Bun is needed to run
that test. **Do not delete or regenerate this fixture casually** - once the Bun
backend is gone it cannot be regenerated from the tree, only from git history of
a pre-retirement commit.

## Provenance

Recorded in `legacy-bun-backup.fingerprint.json`:

| Field | Value |
|---|---|
| Bun | 1.5.0 |
| SQLite (bun:sqlite) | 3.54.1 |
| Source commit | `e3c0d29` (pre-retirement tree, `feature/rust-backend-migration`) |
| Generated at | 2026-12-19T17:24:43Z |
| Migrations | the 17 migrations `001_create_pages` .. `017_template_snippet_flags` |

Contents: two pages (one nested under the other), one page revision, one
operation-log row, one page link, settings (including `server.port`), one
schedule entry, one reminder, one schedule preset, one attachment with a 4-byte
PNG BLOB, one import-provenance row and the search index.

## How it was generated (one-off; the script is not kept)

The generator imported `src/server` directly, so it cannot live in the tree
after the retirement. It was run once from the repository root as:

```sh
bun run scripts/verification/__tmp_legacy_fixture.ts
```

Its body, for anyone who needs to regenerate the fixture from a pre-retirement
commit:

```ts
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Database } from 'bun:sqlite'
import { createBackup } from '../../src/server/backup/backup-service.js'
import { closeDatabase, initDatabase } from '../../src/server/database/index.js'
import { runMigrations } from '../../src/server/database/migrations.js'

const repoRoot = join(import.meta.dir, '..', '..')
const fixtures = join(repoRoot, 'src-tauri', 'tests', 'fixtures')

const TABLES = [
  'pages', 'page_revisions', 'operation_log', 'page_links', 'settings',
  'schedule_entries', 'schedule_presets', 'reminders', 'attachments',
  'import_sources', 'search_index'
] as const

const SEED = `
INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version, structure_version, icon, color, is_template, is_snippet)
VALUES ('p1', 'Alpha', '<p>alpha</p>', 'rich', NULL, 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 3, 1, 'star', 'red', 0, 0);
INSERT INTO pages (id, title, content, page_type, parent_id, position, created_at, updated_at, version)
VALUES ('p2', 'Beta', '<p>beta</p>', 'rich', 'p1', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 1);
INSERT INTO search_index (page_id, title, content) VALUES ('p1', 'Alpha', 'alpha'), ('p2', 'Beta', 'beta');
INSERT INTO page_links (source_id, target_id) VALUES ('p1', 'p2');
INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, search_content, children_snapshot, links_snapshot, capture_kind, actor, captured_at, created_at, icon, color, is_template, is_snippet)
VALUES ('r1', 'p1', 1, 'Alpha', '<p>alpha</p>', 'rich', NULL, 0, 'alpha', NULL, NULL, 'update', 'user', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, NULL, 0, 0);
INSERT INTO operation_log (id, operation_kind, target_page_id, target_attachment_id, before_revision_id, after_revision_id, actor, status, created_at)
VALUES ('op1', 'page.update', 'p1', NULL, NULL, 'r1', 'user', 'applied', '2026-01-01T00:00:00.000Z');
INSERT INTO settings (key, value) VALUES ('server.port', '8123') ON CONFLICT(key) DO UPDATE SET value = excluded.value;
INSERT INTO settings (key, value) VALUES ('test.interop', '"kept"');
INSERT INTO schedule_entries (id, recurrence_kind, title, weekdays, date, start_time, end_time, linked_page_id, category, color, notes, enabled)
VALUES ('e1', 'weekly', 'Standup', '["monday"]', NULL, '09:00', '09:15', 'p1', 'Work', '#ff0000', 'note', 1);
INSERT INTO reminders (id, title, due_datetime, linked_page_id, message, enabled)
VALUES ('rm1', 'Reminder', '2026-02-01T09:00:00.000Z', 'p1', 'msg', 1);
INSERT INTO schedule_presets (id, name, data) VALUES ('pre1', 'Preset', '{"entries":[]}');
INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data, bytes_stored, kind, extracted_text, deleted_at)
VALUES ('a1', 'image/png', 4, 'pixel.png', 'abc', '2026-01-01T00:00:00.000Z', x'89504E47', 1, 'image', NULL, NULL);
INSERT INTO import_sources (id, page_id, attachment_id, source_kind, original_name, byte_size, checksum, mime_type)
VALUES ('src1', 'p1', 'a1', 'file', 'note.md', 4, 'abc', 'text/markdown');
`

const scratch = mkdtempSync(join(tmpdir(), 'rtwiki-legacy-fixture-'))
const dataDir = join(scratch, 'data')
mkdirSync(join(dataDir, 'attachments'), { recursive: true })

const db = initDatabase(dataDir)
await runMigrations(db, join(dataDir, 'attachments'))
db.exec(SEED)

const outcome = await createBackup(dataDir, db, 'daily')
if (!outcome.ok) throw new Error(`backup failed: ${JSON.stringify(outcome)}`)
await closeDatabase()

copyFileSync(join(dataDir, 'backups', 'rtwiki-backup-daily'), join(fixtures, 'legacy-bun-backup.sqlite'))
rmSync(scratch, { recursive: true, force: true })
```

The fingerprint in the JSON was read from the finished backup file with the
same per-table queries the Rust test runs (`counts`, `titles`, `attachments`
including `length(data)`, `provenance`, `revisions`, `operation_log`, `links`,
`schedule`, `settings`, `search`, `port`).

## What this fixture does not prove

The removed `bun:sqlite` cross-build test (`cross_build_interop_bun_writes_rusqlite_reads`) proved a different property: concurrent Bun writer / rusqlite WAL reader interop on a live database. This static backup artifact proves Bun-created backup restore compatibility; the concurrent read-visibility property is retired with the Bun runtime and is not covered here.

