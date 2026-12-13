import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { MantineProvider } from '@mantine/core'
import React from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { listRevisions } from '../src/server/repositories/page-repository.js'
import type { Page } from '../src/shared/contracts/pages.js'
import {
  isNoteColor,
  isNoteIcon,
  NOTE_COLORS,
  NOTE_ICONS,
  NoteColorSchema,
  NoteIconSchema
} from '../src/shared/schemas/note-identity.js'
import { CreatePageSchema, UpdatePageSchema } from '../src/shared/schemas/pages.js'
import { PageIdentityBadge } from '../src/web/components/page-identity-badge.js'
import { pageTypeLabel } from '../src/web/components/page-type-badge.js'
import { UI_TEXT } from '../src/web/config/index.js'
import { forestToNodeData } from '../src/web/features/sidebar/wb-adapter.js'
import { nodeNoteColor, nodeNoteIcon } from '../src/web/features/sidebar/wb-tree-host.js'
import { openInTabs } from '../src/web/features/tabs/tabs-model.js'
import {
  type RecoveryFixture,
  richParagraph,
  setupRecoveryFixture,
  teardownRecoveryFixture
} from './helpers/recovery-fixtures.js'

const ROOT = join(import.meta.dir, '..')

function source(relativePath: string): string {
  return readFileSync(join(ROOT, relativePath), 'utf8')
}

let f: RecoveryFixture

beforeEach(async () => {
  f = await setupRecoveryFixture()
})

afterEach(async () => {
  await teardownRecoveryFixture(f)
})

async function createPage(identity: {
  icon?: string
  color?: string
}): Promise<{ id: string; version: number }> {
  const result = await f.json<{ page: Page }>('POST', '/api/pages', {
    title: 'Identity page',
    pageType: 'rich',
    content: richParagraph('identity body'),
    ...identity
  })
  expect(result.status).toBe(201)
  return { id: result.body.page.id, version: result.body.page.version }
}

function revisionCount(pageId: string): number {
  return listRevisions(f.db, pageId, 100).length
}

function operationCount(pageId: string): number {
  const row = f.db
    .query('SELECT count(*) AS n FROM operation_log WHERE target_page_id = ?')
    .get(pageId) as { n: number }
  return Number(row.n)
}

describe('shared note-identity allowlist (single source of truth)', () => {
  it('defines the exact icon and colour tuples and derives guards and Zod enums', () => {
    expect(NOTE_ICONS).toContain('star')
    expect(NOTE_ICONS).toContain('rocket')
    expect(NOTE_ICONS).toHaveLength(16)
    expect(NOTE_COLORS).toEqual([
      'gray',
      'red',
      'pink',
      'grape',
      'violet',
      'blue',
      'cyan',
      'teal',
      'green',
      'lime',
      'yellow',
      'orange'
    ])
    for (const icon of NOTE_ICONS) {
      expect(isNoteIcon(icon)).toBe(true)
      expect(NoteIconSchema.safeParse(icon).success).toBe(true)
    }
    for (const color of NOTE_COLORS) {
      expect(isNoteColor(color)).toBe(true)
      expect(NoteColorSchema.safeParse(color).success).toBe(true)
    }
    expect(isNoteIcon('not-an-icon')).toBe(false)
    expect(isNoteColor('#ff0000')).toBe(false)
    expect(NoteIconSchema.safeParse('not-an-icon').success).toBe(false)
    expect(NoteColorSchema.safeParse('#ff0000').success).toBe(false)
  })

  it('accepts null/undefined and refuses unknown values in the page schemas', () => {
    expect(CreatePageSchema.safeParse({ title: 'x', icon: null, color: null }).success).toBe(true)
    expect(UpdatePageSchema.safeParse({ version: 1, icon: 'star', color: 'grape' }).success).toBe(
      true
    )
    expect(CreatePageSchema.safeParse({ title: 'x', icon: 'nope' }).success).toBe(false)
    expect(UpdatePageSchema.safeParse({ version: 1, color: '#fff' }).success).toBe(false)
  })
})

describe('set and clear icon/colour through the API', () => {
  it('stores identity on create and returns it in get, list and search payloads', async () => {
    const { id } = await createPage({ icon: 'star', color: 'grape' })

    const got = await f.json<{ page: Page }>('GET', `/api/pages/${id}`)
    expect(got.status).toBe(200)
    expect(got.body.page.icon).toBe('star')
    expect(got.body.page.color).toBe('grape')

    const list = await f.json<{ pages: Page[] }>('GET', '/api/pages')
    expect(list.body.pages.find((p) => p.id === id)?.icon).toBe('star')
    expect(list.body.pages.find((p) => p.id === id)?.color).toBe('grape')

    const search = await f.json<{ pages: Page[] }>('GET', '/api/pages?q=identity')
    expect(search.body.pages.find((p) => p.id === id)?.icon).toBe('star')
    expect(search.body.pages.find((p) => p.id === id)?.color).toBe('grape')
  })

  it('sets and clears identity through PATCH, capturing a revision for each change', async () => {
    const { id, version } = await createPage({ icon: 'star', color: 'grape' })
    expect(revisionCount(id)).toBe(0)

    const set = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version,
      icon: 'heart',
      color: 'blue'
    })
    expect(set.status).toBe(200)
    expect(set.body.page.icon).toBe('heart')
    expect(set.body.page.color).toBe('blue')
    expect(revisionCount(id)).toBe(1)

    const clear = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version: set.body.page.version,
      icon: null,
      color: null
    })
    expect(clear.status).toBe(200)
    expect(clear.body.page.icon).toBeNull()
    expect(clear.body.page.color).toBeNull()
    expect(revisionCount(id)).toBe(2)

    const revisions = listRevisions(f.db, id, 10)
    // Newest first: the clear captured heart/blue, the set captured star/grape.
    expect(revisions[0]?.icon).toBe('heart')
    expect(revisions[0]?.color).toBe('blue')
    expect(revisions[1]?.icon).toBe('star')
    expect(revisions[1]?.color).toBe('grape')
  })

  it('refuses values outside the shared allowlist', async () => {
    const badIcon = await f.json('POST', '/api/pages', { title: 'x', icon: 'not-an-icon' })
    expect(badIcon.status).toBe(400)
    const badColor = await f.json('POST', '/api/pages', { title: 'x', color: '#ff0000' })
    expect(badColor.status).toBe(400)
  })

  it('copies identity when a page is duplicated', async () => {
    const { id } = await createPage({ icon: 'rocket', color: 'teal' })
    const result = await f.json<{ page: Page }>('POST', `/api/pages/${id}/duplicate`)
    expect(result.status).toBe(201)
    expect(result.body.page.icon).toBe('rocket')
    expect(result.body.page.color).toBe('teal')
  })

  it('carries identity through the one import pipeline', async () => {
    const form = new FormData()
    form.append('file', new File(['# Imported\n\nBody'], 'identity.md', { type: 'text/markdown' }))
    form.append('icon', 'book')
    form.append('color', 'cyan')
    const response = await f.request('/api/import', { method: 'POST', body: form })
    expect(response.status).toBe(201)
    const body = (await response.json()) as { page: { id: string } }
    const got = await f.json<{ page: Page }>('GET', `/api/pages/${body.page.id}`)
    expect(got.body.page.icon).toBe('book')
    expect(got.body.page.color).toBe('cyan')
  })
})

describe('revision capture and undo restore', () => {
  it('restores icon/colour from a revision, including NULL = unset', async () => {
    const { id, version } = await createPage({ icon: 'star', color: 'grape' })
    const changed = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version,
      icon: 'heart',
      color: 'blue'
    })
    expect(changed.status).toBe(200)

    const revisions = listRevisions(f.db, id, 10)
    const beforeChange = revisions.find((r) => r.icon === 'star' && r.color === 'grape')
    expect(beforeChange).toBeDefined()
    if (!beforeChange) throw new Error('missing pre-change revision')

    const undone = await f.json<{ page: Page }>(
      'POST',
      `/api/pages/${id}/revisions/${beforeChange.id}/restore`
    )
    expect(undone.status).toBe(200)
    expect(undone.body.page.icon).toBe('star')
    expect(undone.body.page.color).toBe('grape')

    // Now clear both and undo again: the revision captured before the clear
    // holds star/grape, so undo must put them back (not leave them unset).
    const cleared = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version: undone.body.page.version,
      icon: null,
      color: null
    })
    expect(cleared.body.page.icon).toBeNull()
    const beforeClear = listRevisions(f.db, id, 10).find((r) => r.icon === 'star')
    expect(beforeClear).toBeDefined()
    if (!beforeClear) throw new Error('missing pre-clear revision')
    const restored = await f.json<{ page: Page }>(
      'POST',
      `/api/pages/${id}/revisions/${beforeClear.id}/restore`
    )
    expect(restored.body.page.icon).toBe('star')
    expect(restored.body.page.color).toBe('grape')

    // A revision whose identity is NULL clears it on undo.
    const nullRevision = listRevisions(f.db, id, 10).find(
      (r) => r.icon === null && r.color === null
    )
    expect(nullRevision).toBeDefined()
    if (!nullRevision) throw new Error('missing null-identity revision')
    const clearedAgain = await f.json<{ page: Page }>(
      'POST',
      `/api/pages/${id}/revisions/${nullRevision.id}/restore`
    )
    expect(clearedAgain.body.page.icon).toBeNull()
    expect(clearedAgain.body.page.color).toBeNull()
  })
})

describe('trashed restore and permanent delete', () => {
  it('keeps row identity on a normal trash restore but overrides it on explicit undo', async () => {
    const { id } = await createPage({ icon: 'star', color: 'grape' })

    // The pre-delete snapshot carries star/grape plus the hierarchy/link data an
    // explicit trashed-page undo requires.
    expect((await f.json('DELETE', `/api/pages/${id}`)).status).toBe(200)
    const preDelete = listRevisions(f.db, id, 10).find((r) => r.icon === 'star')
    expect(preDelete).toBeDefined()
    if (!preDelete) throw new Error('missing pre-delete revision')

    // Simulate a row whose identity differs from the captured revision. A normal
    // restore must return the ROW values, not silently travel back in time.
    f.db.run('UPDATE pages SET icon = ?, color = ? WHERE id = ?', ['rocket', 'red', id])
    const restored = await f.json<{ page: Page }>('POST', `/api/pages/${id}/restore`)
    expect(restored.status).toBe(200)
    expect(restored.body.page.icon).toBe('rocket')
    expect(restored.body.page.color).toBe('red')

    // Trash again, then an explicit undo to the first pre-delete revision
    // overrides the row values with the snapshot's (NULL included).
    expect((await f.json('DELETE', `/api/pages/${id}`)).status).toBe(200)
    const undone = await f.json<{ page: Page }>(
      'POST',
      `/api/pages/${id}/revisions/${preDelete.id}/restore`
    )
    expect(undone.status).toBe(200)
    expect(undone.body.page.icon).toBe('star')
    expect(undone.body.page.color).toBe('grape')
  })

  it('purges identity with the row and all revisions on permanent delete', async () => {
    const { id } = await createPage({ icon: 'star', color: 'grape' })
    const revisionId = listRevisions(f.db, id, 10)[0]?.id
    expect((await f.json('DELETE', `/api/pages/${id}`)).status).toBe(200)
    expect((await f.json('DELETE', `/api/pages/${id}/permanent?confirm=permanent`)).status).toBe(
      200
    )

    expect(f.db.query('SELECT 1 FROM pages WHERE id = ?').get(id)).toBeNull()
    expect(
      (
        f.db.query('SELECT count(*) AS n FROM page_revisions WHERE page_id = ?').get(id) as {
          n: number
        }
      ).n
    ).toBe(0)
    expect((await f.json('GET', `/api/pages/${id}/revisions`)).status).toBe(404)
    if (revisionId !== undefined) {
      expect(
        (await f.json('POST', `/api/pages/${id}/revisions/${revisionId}/restore`)).status
      ).toBe(404)
    }
  })
})

describe('optimistic concurrency', () => {
  it('leaves no revision and no operation row after a 409 identity write', async () => {
    const { id, version } = await createPage({ icon: 'star', color: 'grape' })
    const first = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version,
      icon: 'heart',
      color: 'blue'
    })
    expect(first.status).toBe(200)

    const revisionsBefore = revisionCount(id)
    const operationsBefore = operationCount(id)
    const stale = await f.json('PATCH', `/api/pages/${id}`, {
      version,
      icon: 'rocket',
      color: 'red'
    })
    expect(stale.status).toBe(409)
    expect(revisionCount(id)).toBe(revisionsBefore)
    expect(operationCount(id)).toBe(operationsBefore)

    const page = await f.json<{ page: Page }>('GET', `/api/pages/${id}`)
    expect(page.body.page.icon).toBe('heart')
    expect(page.body.page.color).toBe('blue')
  })
})

describe('PageIdentityBadge (one shared renderer)', () => {
  it('shows the custom icon and Mantine colour token when set', () => {
    const html = renderToStaticMarkup(
      React.createElement(PageIdentityBadge, {
        pageType: 'rich',
        icon: 'star',
        color: 'grape',
        size: 14
      })
    )
    expect(html).toContain('tabler-icon-star')
    expect(html).toContain('var(--mantine-color-grape-filled)')
    expect(html).toContain('role="img"')
  })

  it('falls back to the page-type icon with no colour override when unset', () => {
    const html = renderToStaticMarkup(
      React.createElement(PageIdentityBadge, { pageType: 'rich', size: 14 })
    )
    expect(html).toContain('tabler-icon-file-text')
    expect(html).not.toContain('--mantine-color-')
  })

  it('uses the one shared pageTypeLabel when a label is requested', () => {
    const html = renderToStaticMarkup(
      React.createElement(
        MantineProvider,
        { env: 'test' },
        React.createElement(PageIdentityBadge, {
          pageType: 'markdown',
          icon: 'book',
          color: 'teal',
          withLabel: true
        })
      )
    )
    expect(html).toContain(pageTypeLabel('markdown'))
    expect(html).toContain(UI_TEXT.markdownNote)
  })
})

describe('identity plumbing into the six surfaces', () => {
  it('resolves icon/colour from tree node data with the shared guards', () => {
    type Node = Parameters<typeof nodeNoteIcon>[0]
    const node = {
      data: { data: { icon: 'star', color: 'grape' } }
    } as unknown as Node
    expect(nodeNoteIcon(node)).toBe('star')
    expect(nodeNoteColor(node)).toBe('grape')
    expect(nodeNoteIcon({ data: { data: { icon: 'nope' } } } as unknown as Node)).toBeNull()
    expect(nodeNoteColor({ data: { data: { color: '#fff' } } } as unknown as Node)).toBeNull()
  })

  it('carries identity into tree node data', () => {
    const page: Page = {
      id: 'p1',
      title: 'Identity',
      content: '',
      pageType: 'rich',
      parentId: null,
      position: 0,
      createdAt: '2026-01-01T00:00:00.000Z',
      updatedAt: '2026-01-01T00:00:00.000Z',
      deletedAt: null,
      version: 1,
      icon: 'rocket',
      color: 'orange',
      isTemplate: false,
      isSnippet: false
    }
    const nodes = forestToNodeData([{ page, children: [] }], new Set(), 'Untitled')
    expect(nodes[0]?.data.icon).toBe('rocket')
    expect(nodes[0]?.data.color).toBe('orange')
  })

  it('mirrors identity into open tabs', () => {
    const tabs = openInTabs(
      [],
      {
        id: 'p1',
        title: 'Identity',
        pageType: 'rich',
        icon: 'heart',
        color: 'pink'
      },
      'Untitled'
    )
    expect(tabs[0]?.icon).toBe('heart')
    expect(tabs[0]?.color).toBe('pink')
  })

  it('wires the shared badge into all six named surfaces', () => {
    const tree = source('src/web/features/sidebar/wb-tree-host.ts')
    expect(tree).toContain('pageIdentityIconElement')
    expect(tree).toContain('noteIdentityColorVar')

    const tabs = source('src/web/features/tabs/tab-strip.tsx')
    expect(tabs).toContain('PageIdentityBadge')

    const status = source('src/web/features/workspace/status-bar.tsx')
    expect(status).toContain('PageIdentityBadge')

    const right = source('src/web/features/workspace/right-sidebar.tsx')
    expect(right).toContain('PageIdentityBadge')

    const breadcrumb = source('src/web/App.tsx')
    expect(breadcrumb).toContain('pageType: parent.pageType')
    expect(breadcrumb).toContain('icon: parent.icon')

    const cards = source('src/web/features/dashboard/page-card.tsx')
    expect(cards).toContain('PageIdentityBadge')
  })
})
