import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { listRevisions } from '../src/server/repositories/page-repository.js'
import type { Page } from '../src/shared/contracts/pages.js'
import { serializeMarkdownContent } from '../src/shared/schemas/markdown-content.js'
import {
  type RecoveryFixture,
  richParagraph,
  setupRecoveryFixture,
  teardownRecoveryFixture
} from './helpers/recovery-fixtures.js'

/**
 * Phase T1 (ADR-037): user-defined template/snippet flags, list filters and
 * server-side verbatim copy-on-create. Migration-level assertions (fresh
 * defaults, 016→017 upgrade) live in recovery-migrations.test.ts.
 */

let f: RecoveryFixture

beforeEach(async () => {
  f = await setupRecoveryFixture()
})

afterEach(async () => {
  await teardownRecoveryFixture(f)
})

async function createMarkdownTemplate(): Promise<Page> {
  const result = await f.json<{ page: Page }>('POST', '/api/pages', {
    title: 'T1 Template Source',
    pageType: 'markdown',
    content: serializeMarkdownContent({ version: 1, markdown: '# T1 heading\n\nT1 body text' }),
    icon: 'star',
    color: 'grape',
    isTemplate: true
  })
  expect(result.status).toBe(201)
  return result.body.page
}

async function countByTitle(title: string): Promise<number> {
  const result = await f.json<{ pages: Page[]; total: number }>(
    'GET',
    `/api/pages?q=${encodeURIComponent(title)}&limit=100`
  )
  expect(result.status).toBe(200)
  return result.body.pages.filter((p) => p.title === title).length
}

describe('template/snippet flags', () => {
  it('default to false on create and round-trip through get and PATCH toggles', async () => {
    const created = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'Flag Page',
      pageType: 'rich',
      content: richParagraph('flag body')
    })
    expect(created.status).toBe(201)
    expect(created.body.page.isTemplate).toBe(false)
    expect(created.body.page.isSnippet).toBe(false)

    const marked = await f.json<{ page: Page }>('PATCH', `/api/pages/${created.body.page.id}`, {
      version: created.body.page.version,
      isTemplate: true,
      isSnippet: true
    })
    expect(marked.status).toBe(200)
    expect(marked.body.page.isTemplate).toBe(true)
    expect(marked.body.page.isSnippet).toBe(true)

    const got = await f.json<{ page: Page }>('GET', `/api/pages/${created.body.page.id}`)
    expect(got.body.page.isTemplate).toBe(true)
    expect(got.body.page.isSnippet).toBe(true)

    const unmarked = await f.json<{ page: Page }>('PATCH', `/api/pages/${created.body.page.id}`, {
      version: marked.body.page.version,
      isTemplate: false
    })
    expect(unmarked.status).toBe(200)
    expect(unmarked.body.page.isTemplate).toBe(false)
    // Omitting isSnippet leaves it untouched.
    expect(unmarked.body.page.isSnippet).toBe(true)
  })

  it('accepts flags directly on create', async () => {
    const template = await createMarkdownTemplate()
    expect(template.isTemplate).toBe(true)
    expect(template.isSnippet).toBe(false)
  })

  it('filters lists by template=true and snippet=true, excluding trashed pages', async () => {
    const template = await createMarkdownTemplate()
    const snippet = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 Snippet Source',
      pageType: 'markdown',
      content: serializeMarkdownContent({ version: 1, markdown: 'snippet body' }),
      isSnippet: true
    })
    expect(snippet.status).toBe(201)
    await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 Ordinary Page',
      pageType: 'rich',
      content: richParagraph('ordinary')
    })

    const templates = await f.json<{ pages: Page[]; total: number }>(
      'GET',
      '/api/pages?template=true&limit=100'
    )
    expect(templates.status).toBe(200)
    expect(templates.body.pages.map((p) => p.id)).toContain(template.id)
    expect(templates.body.pages.every((p) => p.isTemplate)).toBe(true)
    expect(templates.body.pages.some((p) => p.id === snippet.body.page.id)).toBe(false)

    const snippets = await f.json<{ pages: Page[]; total: number }>(
      'GET',
      '/api/pages?snippet=true&limit=100'
    )
    expect(snippets.body.pages.map((p) => p.id)).toContain(snippet.body.page.id)
    expect(snippets.body.pages.every((p) => p.isSnippet)).toBe(true)

    // Trashing the template removes it from the filter (and from getPage).
    const trashed = await f.request(`/api/pages/${template.id}`, { method: 'DELETE' })
    expect(trashed.status).toBe(200)
    const afterTrash = await f.json<{ pages: Page[] }>('GET', '/api/pages?template=true&limit=100')
    expect(afterTrash.body.pages.some((p) => p.id === template.id)).toBe(false)
  })

  it('refuses a non-true template/snippet filter value with 400', async () => {
    const badTemplate = await f.json('GET', '/api/pages?template=yes')
    expect(badTemplate.status).toBe(400)
    const badSnippet = await f.json('GET', '/api/pages?snippet=1')
    expect(badSnippet.status).toBe(400)
  })

  it('clears both flags on duplicate', async () => {
    const template = await createMarkdownTemplate()
    const marked = await f.json<{ page: Page }>('PATCH', `/api/pages/${template.id}`, {
      version: template.version,
      isSnippet: true
    })
    expect(marked.body.page.isTemplate).toBe(true)
    expect(marked.body.page.isSnippet).toBe(true)

    const copy = await f.json<{ page: Page }>('POST', `/api/pages/${template.id}/duplicate`)
    expect(copy.status).toBe(201)
    expect(copy.body.page.isTemplate).toBe(false)
    expect(copy.body.page.isSnippet).toBe(false)
    // Identity still copies; only the flags are cleared.
    expect(copy.body.page.icon).toBe('star')
    expect(copy.body.page.color).toBe('grape')
  })
})

describe('create from template (templateId)', () => {
  it('copies content, type, icon and colour verbatim; the template wins over client fields', async () => {
    const template = await createMarkdownTemplate()

    const created = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 From Template',
      // Deliberately wrong client type/content/identity: the template wins.
      pageType: 'rich',
      content: richParagraph('client-sent body that must be ignored'),
      icon: 'heart',
      color: 'blue',
      templateId: template.id
    })
    expect(created.status).toBe(201)
    expect(created.body.page.pageType).toBe('markdown')
    expect(created.body.page.content).toBe(template.content)
    expect(created.body.page.icon).toBe('star')
    expect(created.body.page.color).toBe('grape')
    // A page created from a template is an ordinary page, not itself flagged.
    expect(created.body.page.isTemplate).toBe(false)
    expect(created.body.page.isSnippet).toBe(false)
  })

  it('copies rich template content verbatim', async () => {
    const richTemplate = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 Rich Template',
      pageType: 'rich',
      content: richParagraph('rich template body'),
      isTemplate: true
    })
    expect(richTemplate.status).toBe(201)

    const created = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 Rich From Template',
      templateId: richTemplate.body.page.id
    })
    expect(created.status).toBe(201)
    expect(created.body.page.pageType).toBe('rich')
    expect(created.body.page.content).toBe(richTemplate.body.page.content)
  })

  it('refuses a missing template id with 400 and creates no page', async () => {
    const before = await countByTitle('T1 Never Created')
    const refused = await f.json('POST', '/api/pages', {
      title: 'T1 Never Created',
      templateId: '00000000-0000-0000-0000-000000000000'
    })
    expect(refused.status).toBe(400)
    expect(await countByTitle('T1 Never Created')).toBe(before)
  })

  it('refuses a non-template page id with 400 and creates no page', async () => {
    const ordinary = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 Ordinary Source',
      pageType: 'rich',
      content: richParagraph('not a template')
    })
    expect(ordinary.status).toBe(201)

    const before = await countByTitle('T1 Never Created Either')
    const refused = await f.json('POST', '/api/pages', {
      title: 'T1 Never Created Either',
      templateId: ordinary.body.page.id
    })
    expect(refused.status).toBe(400)
    expect(await countByTitle('T1 Never Created Either')).toBe(before)
  })

  it('refuses a trashed template with 400 and creates no page', async () => {
    const template = await createMarkdownTemplate()
    const trashed = await f.request(`/api/pages/${template.id}`, { method: 'DELETE' })
    expect(trashed.status).toBe(200)

    const before = await countByTitle('T1 Never Created From Trash')
    const refused = await f.json('POST', '/api/pages', {
      title: 'T1 Never Created From Trash',
      templateId: template.id
    })
    expect(refused.status).toBe(400)
    expect(await countByTitle('T1 Never Created From Trash')).toBe(before)
  })
})

describe('revision capture and undo restore of flags', () => {
  it('captures flag state in revisions and restores it on undo', async () => {
    const created = await f.json<{ page: Page }>('POST', '/api/pages', {
      title: 'T1 Flag Revision Page',
      pageType: 'rich',
      content: richParagraph('revision body')
    })
    const id = created.body.page.id

    const marked = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version: created.body.page.version,
      isTemplate: true,
      isSnippet: true
    })
    expect(marked.body.page.isTemplate).toBe(true)

    const unmarked = await f.json<{ page: Page }>('PATCH', `/api/pages/${id}`, {
      version: marked.body.page.version,
      isTemplate: false,
      isSnippet: false
    })
    expect(unmarked.body.page.isTemplate).toBe(false)

    const revisions = listRevisions(f.db, id, 10)
    // Newest first: the unmark captured the marked state; the mark captured
    // the original unmarked state.
    expect(revisions[0]?.isTemplate).toBe(true)
    expect(revisions[0]?.isSnippet).toBe(true)
    expect(revisions[1]?.isTemplate).toBe(false)
    expect(revisions[1]?.isSnippet).toBe(false)

    const markedRevision = revisions.find((r) => r.isTemplate && r.isSnippet)
    expect(markedRevision).toBeDefined()
    if (!markedRevision) throw new Error('missing marked-state revision')

    const undone = await f.json<{ page: Page }>(
      'POST',
      `/api/pages/${id}/revisions/${markedRevision.id}/restore`
    )
    expect(undone.status).toBe(200)
    expect(undone.body.page.isTemplate).toBe(true)
    expect(undone.body.page.isSnippet).toBe(true)
  })
})
