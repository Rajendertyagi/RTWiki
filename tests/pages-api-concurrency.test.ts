import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { MAX_BATCH_MOVE_PAGES } from '../src/shared/constants/index.js'
import type { BatchMovePageInput, Page } from '../src/shared/contracts/pages.js'
import { pageDocumentToSummary } from '../src/shared/schemas/pages.js'
import {
  FileNoteAmbiguousUploadError,
  reconcileAmbiguousFileNoteRevision
} from '../src/web/features/file-note/file-note-api.js'
import type { Scheduler } from '../src/web/features/rich-editor/autosave-controller.js'
import { createAutosaveController } from '../src/web/features/rich-editor/autosave-controller.js'
import { ApiError } from '../src/web/services/http.js'
import * as api from '../src/web/services/pages-api.js'
import {
  __resetConflictsForTests,
  bumpEditorGeneration,
  getConflictRecord,
  recordConflict,
  resolveConflict
} from '../src/web/services/pages-conflict.js'

// Namespace import (never a named one) so a missing export is a failing
// assertion rather than a module-link error.
//
// Every test uses its own page id: the client keeps per-page state (the observed
// version, and the latch set by a conflict) for the life of the module, so a
// shared id would leak one test's conflict into the next.

interface FetchCall {
  url: string
  method: string
  body: unknown
}

let calls: FetchCall[] = []
let responder: (call: FetchCall) => Response
const realFetch = globalThis.fetch

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' }
  })
}

function makePage(id: string, overrides: Partial<Page> = {}): Page {
  const now = new Date().toISOString()
  return {
    id,
    title: 'Concurrency page',
    content: 'stored',
    pageType: 'rich',
    parentId: null,
    position: 0,
    createdAt: now,
    updatedAt: now,
    deletedAt: null,
    version: 1,
    icon: null,
    color: null,
    ...overrides,
    preview: overrides.preview ?? '',
    isTemplate: overrides.isTemplate ?? false,
    isSnippet: overrides.isSnippet ?? false
  }
}

/** The list endpoint returning PageSummary (strictly without content). */
function listResponder(page: Page) {
  return (call: FetchCall): Response => {
    if (call.method === 'GET') {
      return jsonResponse(200, { pages: [pageDocumentToSummary(page)], total: 1 })
    }
    throw new Error(`unexpected ${call.method} ${call.url}`)
  }
}

/** The single-page document endpoint that seeds observedVersions. */
function getResponder(page: Page) {
  return (call: FetchCall): Response => {
    if (call.method === 'GET') return jsonResponse(200, { page })
    throw new Error(`unexpected ${call.method} ${call.url}`)
  }
}

beforeEach(() => {
  calls = []
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
    const call: FetchCall = {
      url,
      method: init?.method ?? 'GET',
      body: typeof init?.body === 'string' ? JSON.parse(init.body) : undefined
    }
    calls.push(call)
    return responder(call)
  }) as typeof fetch
})

afterEach(() => {
  globalThis.fetch = realFetch
})

describe('pages-api write concurrency', () => {
  it('sends the version the client last observed for the page', async () => {
    const id = '10000000-0000-0000-0000-000000000001'
    responder = getResponder(makePage(id, { version: 3 }))
    await api.getPage(id)

    responder = (call) => {
      if (call.method !== 'PATCH') throw new Error(`unexpected ${call.method}`)
      return jsonResponse(200, { page: makePage(id, { version: 4, content: 'next' }) })
    }

    const saved = await api.updatePage(id, { content: 'next' })
    expect(saved.version).toBe(4)

    const patch = calls.at(-1)
    expect(patch?.method).toBe('PATCH')
    const sent = patch?.body as { version: number } | undefined
    expect(sent?.version).toBe(3)
  })

  it('advances its baseline after a successful write so sequential saves keep working', async () => {
    const id = '10000000-0000-0000-0000-000000000002'
    responder = getResponder(makePage(id, { version: 1 }))
    await api.getPage(id)

    let serverVersion = 1
    responder = (call) => {
      const body = call.body as { version: number }
      expect(body.version).toBe(serverVersion)
      serverVersion += 1
      return jsonResponse(200, { page: makePage(id, { version: serverVersion }) })
    }

    await api.updatePage(id, { content: 'first' })
    await api.updatePage(id, { content: 'second' })
    expect(serverVersion).toBe(3)
  })

  it('an explicit version in the request wins over the cached baseline', async () => {
    const id = '10000000-0000-0000-0000-000000000003'
    responder = getResponder(makePage(id, { version: 1 }))
    await api.getPage(id)

    responder = () => jsonResponse(200, { page: makePage(id, { version: 8 }) })
    await api.updatePage(id, { content: 'x', version: 7 })
    const patch = calls.at(-1)
    const sent = patch?.body as { version: number } | undefined
    expect(sent?.version).toBe(7)
  })

  it('throws a distinguishable conflict error and never silently overwrites', async () => {
    const id = '10000000-0000-0000-0000-000000000004'
    responder = getResponder(makePage(id, { version: 2 }))
    await api.getPage(id)

    responder = () =>
      jsonResponse(409, {
        error: 'This page changed since you opened it. Your changes were not saved.'
      })

    let thrown: unknown
    try {
      await api.updatePage(id, { content: 'the other tab wins' })
    } catch (err) {
      thrown = err
    }

    expect(thrown).toBeInstanceOf(api.PageVersionConflictError)
    const conflict = thrown as InstanceType<(typeof api)['PageVersionConflictError']>
    expect(conflict.status).toBe(409)
    expect(conflict.pageId).toBe(id)
    expect(conflict.offeredVersion).toBe(2)
    expect(conflict.message).toContain('not saved')
  })

  it('does not retry a conflicted page, even after a background list refresh', async () => {
    const id = '10000000-0000-0000-0000-000000000005'
    responder = getResponder(makePage(id, { version: 2 }))
    await api.getPage(id)

    responder = () => jsonResponse(409, { error: 'changed elsewhere' })
    await expect(api.updatePage(id, { content: 'mine' })).rejects.toThrow()

    // A later refresh reports the newer version (as a second tab's write would).
    const callsAfterConflict = calls.length
    responder = listResponder(makePage(id, { version: 3, content: 'the other tab wins' }))
    await api.listPages(undefined)
    expect(calls.length).toBe(callsAfterConflict + 1)

    responder = () => jsonResponse(409, { error: 'changed elsewhere' })
    await expect(api.updatePage(id, { content: 'mine again' })).rejects.toThrow()
    // The retry never reached the network: only the list call above did.
    expect(calls.length).toBe(callsAfterConflict + 1)
  })

  it('keeps the autosave pending content and does not loop on a conflict', async () => {
    const id = '10000000-0000-0000-0000-000000000006'
    responder = getResponder(makePage(id, { version: 2 }))
    await api.getPage(id)

    let patched = 0
    responder = (call) => {
      if (call.method === 'PATCH') patched += 1
      return jsonResponse(409, { error: 'This page changed since you opened it.' })
    }

    const pendingTimers = new Map<number, () => void>()
    let nextTimerId = 0
    const scheduler: Scheduler = {
      setTimeout(fn: () => void): number {
        const timerId = nextTimerId++
        pendingTimers.set(timerId, fn)
        return timerId
      },
      clearTimeout(timerId: number): void {
        pendingTimers.delete(timerId)
      }
    }

    const controller = createAutosaveController({
      debounceMs: 2000,
      scheduler,
      onSave: async (pageId, content) => {
        await api.updatePage(pageId, { content })
      }
    })

    const localText = 'text the user typed in this tab'
    controller.notifyEdit(id, localText)

    // Fire the debounce timer: one attempt, which the server rejects. The fake
    // scheduler drops a fired entry the way a real timer is gone afterwards, so
    // anything left behind was re-armed by the failed save.
    const armed = Array.from(pendingTimers.keys())
    const fired = armed.map((timerId) => {
      const fn = pendingTimers.get(timerId) as () => Promise<void>
      pendingTimers.delete(timerId)
      return fn
    })
    await Promise.all(fired.map((fn) => fn()))

    const state = controller.getState()
    expect(state.status).toBe('error')
    expect(state.error).toContain('changed')
    // The user's text is still there, byte for byte, and still pending.
    expect(state.pendingContent).toBe(localText)
    expect(state.pendingPageId).toBe(id)
    expect(patched).toBe(1)

    // No timer was re-armed by the failure: nothing can loop on its own.
    expect(pendingTimers.size).toBe(0)

    // The explicit retry/flush paths cannot loop either: the conflict is
    // remembered, so no further write is even attempted.
    await controller.retry()
    await controller.flush()
    expect(patched).toBe(1)
    expect(controller.getState().pendingContent).toBe(localText)
  })

  it('keeps the conflict scoped to the page that conflicted', async () => {
    const first = makePage('10000000-0000-0000-0000-000000000007', { version: 1 })
    const second = makePage('10000000-0000-0000-0000-000000000008', { version: 5 })
    responder = (call) => {
      if (call.method === 'GET' && call.url.endsWith(first.id)) {
        return jsonResponse(200, { page: first })
      }
      if (call.method === 'GET' && call.url.endsWith(second.id)) {
        return jsonResponse(200, { page: second })
      }
      return jsonResponse(200, { page: first })
    }
    await api.getPage(first.id)
    await api.getPage(second.id)

    responder = (call) =>
      call.url.includes(first.id)
        ? jsonResponse(409, { error: 'changed elsewhere' })
        : jsonResponse(200, { page: makePage(second.id, { version: 6 }) })
    await expect(api.updatePage(first.id, { content: 'mine' })).rejects.toThrow()

    const saved = await api.updatePage(second.id, { content: 'unrelated edit' })
    expect(saved.version).toBe(6)
  })

  it('performs no write at all when the page version is unknown', async () => {
    responder = () => jsonResponse(200, { page: makePage('unused') })
    const before = calls.length
    let thrown: unknown
    try {
      await api.updatePage('10000000-0000-0000-0000-000000000009', { content: 'blind write' })
    } catch (err) {
      thrown = err
    }
    expect(thrown).toBeInstanceOf(Error)
    expect((thrown as Error).message.length).toBeGreaterThan(0)
    // No blind write: the failure happened before any request.
    expect(calls.length).toBe(before)
  })

  it('registers the version of a created page so its first save is guarded', async () => {
    const id = '10000000-0000-0000-0000-00000000000a'
    const page = makePage(id, { version: 1, title: 'Fresh' })
    responder = (call) =>
      call.method === 'POST' ? jsonResponse(201, { page }) : jsonResponse(200, { page })
    const created = await api.createPage({ title: 'Fresh', pageType: 'rich', content: '' })
    expect(created.version).toBe(1)

    let sent: number | undefined
    responder = (call) => {
      sent = (call.body as { version: number }).version
      return jsonResponse(200, { page: makePage(id, { version: 2 }) })
    }
    await api.updatePage(id, { content: 'first edit' })
    expect(sent).toBe(1)
  })

  it('passes the search query through unchanged', async () => {
    responder = () => jsonResponse(200, { pages: [], total: 0 })
    const result = await api.listPages(undefined, { q: 'quantum' })
    expect(result.total).toBe(0)
    expect(calls[0]?.url).toContain('q=quantum')
  })

  it('observePage is strictly monotonic and never regresses a higher version', async () => {
    const id = '10000000-0000-0000-0000-00000000000b'
    responder = getResponder(makePage(id, { version: 5 }))
    await api.getPage(id)

    responder = getResponder(makePage(id, { version: 3 }))
    await api.getPage(id)

    let sentVersion: number | undefined
    responder = (call) => {
      sentVersion = (call.body as { version: number }).version
      return jsonResponse(200, { page: makePage(id, { version: 6 }) })
    }
    await api.updatePage(id, { content: 'forward' })
    expect(sentVersion).toBe(5)
  })

  it('keeps conflicts isolated per editorId and handles second-409 and stale-generation', async () => {
    __resetConflictsForTests()
    const id = '10000000-0000-0000-0000-00000000000c'
    api.latchPageConflict(id, 2)

    recordConflict({
      pageId: id,
      editorId: 'main',
      actionKind: 'content',
      offeredVersion: 2,
      serverVersion: 3,
      localContent: 'main local',
      pageType: 'rich',
      localRevision: 1,
      message: 'changed'
    })
    recordConflict({
      pageId: id,
      editorId: 'quick-edit',
      actionKind: 'content',
      offeredVersion: 2,
      serverVersion: 3,
      localContent: 'qe local',
      pageType: 'rich',
      localRevision: 1,
      message: 'changed'
    })

    // Reloading main clears main's conflict but preserves quick-edit's conflict and page latch.
    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 3 }) })
      return jsonResponse(200, { page: makePage(id, { version: 4 }) })
    }
    const mainOutcome = await resolveConflict(id, 'main', 'reload', { baseTitle: 'Doc' })
    expect(mainOutcome.kind).toBe('resolved')
    expect(getConflictRecord(id, 'main')).toBeNull()
    expect(getConflictRecord(id, 'quick-edit')).not.toBeNull()
    expect(api.isPageConflicted(id)).toBe(true)

    // Second 409 during overwrite keeps quick-edit conflicted.
    let patchCount = 0
    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 4 }) })
      patchCount += 1
      return jsonResponse(409, { error: 'changed again' })
    }
    const secondConflict = await resolveConflict(id, 'quick-edit', 'overwrite', {
      baseTitle: 'Doc'
    })
    expect(secondConflict.kind).toBe('second-conflict')
    expect(patchCount).toBe(1)
    expect(getConflictRecord(id, 'quick-edit')).not.toBeNull()

    // Stale editor generation stops overwrite if newer local edits land while awaiting.
    responder = (call) => {
      if (call.method === 'GET') {
        bumpEditorGeneration(id, 'quick-edit')
        return jsonResponse(200, { page: makePage(id, { version: 4 }) })
      }
      return jsonResponse(200, { page: makePage(id, { version: 5 }) })
    }
    const stale = await resolveConflict(id, 'quick-edit', 'overwrite', { baseTitle: 'Doc' })
    expect(stale.kind).toBe('stale-generation')
    __resetConflictsForTests()
  })

  it('reconciles ambiguous File Note revision uploads by fresh GET + byte check', async () => {
    const id = '10000000-0000-0000-0000-00000000000d'
    const bytes = new Uint8Array([1, 2, 3, 4])
    const file = new File([bytes], 'note.pdf', { type: 'application/pdf' })
    const content = JSON.stringify({
      version: 1,
      attachmentUrl: '/api/attachments/att-1',
      displayName: 'note.pdf',
      detectedFormat: 'application/pdf'
    })

    // Committed: version advanced and bytes match.
    responder = (call) => {
      if (call.url.includes('/api/attachments/att-1')) {
        return new Response(bytes, { status: 200 })
      }
      return jsonResponse(200, { page: makePage(id, { version: 3, pageType: 'file', content }) })
    }
    const committed = await reconcileAmbiguousFileNoteRevision(id, 2, file)
    expect(committed.kind).toBe('committed')

    // Conflict: version advanced with different bytes.
    responder = (call) => {
      if (call.url.includes('/api/attachments/att-1')) {
        return new Response(new Uint8Array([9, 9, 9]), { status: 200 })
      }
      return jsonResponse(200, { page: makePage(id, { version: 3, pageType: 'file', content }) })
    }
    const conflicted = await reconcileAmbiguousFileNoteRevision(id, 2, file)
    expect(conflicted.kind).toBe('conflict')

    // Unchanged: version did not advance.
    responder = () =>
      jsonResponse(200, { page: makePage(id, { version: 2, pageType: 'file', content }) })
    const unchanged = await reconcileAmbiguousFileNoteRevision(id, 2, file)
    expect(unchanged.kind).toBe('unchanged')

    // Missing: 404.
    responder = () => jsonResponse(404, { error: 'Not found' })
    const missing = await reconcileAmbiguousFileNoteRevision(id, 2, file)
    expect(missing.kind).toBe('missing')
    expect(new FileNoteAmbiguousUploadError('timeout').name).toBe('FileNoteAmbiguousUploadError')
  })

  it('uses atomic live snapshot on dirty-reconciliation conflicts and refuses missing content', async () => {
    const id = '10000000-0000-0000-0000-00000000000e'
    recordConflict({
      pageId: id,
      editorId: 'main',
      actionKind: 'content',
      offeredVersion: 1,
      serverVersion: 2,
      localContent: null,
      pageType: 'rich',
      localRevision: 0,
      message: 'changed elsewhere'
    })

    // Without live snapshot or recorded localContent, never substitute "".
    let writes = 0
    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 2 }) })
      writes += 1
      return jsonResponse(200, { page: makePage(id, { version: 3 }) })
    }
    const missingOverwrite = await resolveConflict(id, 'main', 'overwrite', { baseTitle: 'Doc' })
    expect(missingOverwrite.kind).toBe('missing-content')
    const missingDup = await resolveConflict(id, 'main', 'duplicate', { baseTitle: 'Doc' })
    expect(missingDup.kind).toBe('missing-content')
    expect(writes).toBe(0)

    // With live atomic snapshot, Overwrite sends exact live content and returns matching revision.
    let sentBody: unknown = null
    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 2 }) })
      sentBody = call.body
      return jsonResponse(200, {
        page: makePage(id, { version: 3, content: 'unsaved live body' })
      })
    }
    const resolved = await resolveConflict(id, 'main', 'overwrite', {
      baseTitle: 'Doc',
      getPendingSnapshot: () => ({ pageId: id, content: 'unsaved live body', revision: 7 })
    })
    expect(resolved.kind).toBe('resolved')
    if (resolved.kind === 'resolved') {
      expect(resolved.acknowledgedRevision).toBe(7)
    }
    expect(sentBody).toEqual({ content: 'unsaved live body', version: 2 })
    __resetConflictsForTests()
  })

  it('allows pre-click typing without deadlocking, supports dismiss/reopen, and derives page latch from registry', async () => {
    const id = '10000000-0000-0000-0000-00000000000f'
    recordConflict({
      pageId: id,
      editorId: 'main',
      actionKind: 'content',
      offeredVersion: 1,
      serverVersion: 2,
      localContent: 'main v1',
      pageType: 'rich',
      localRevision: 2,
      message: 'changed'
    })
    recordConflict({
      pageId: id,
      editorId: 'quick-edit',
      actionKind: 'rename',
      offeredVersion: 1,
      serverVersion: 2,
      localContent: null,
      pendingTitle: 'Renamed Title',
      pageType: 'rich',
      localRevision: 0,
      message: 'changed'
    })

    // Typing BEFORE clicking Overwrite must not deadlock resolution.
    bumpEditorGeneration(id, 'quick-edit')
    bumpEditorGeneration(id, 'main')

    // Dismiss then reopen main conflict.
    const dismissed = await resolveConflict(id, 'main', 'dismiss', { baseTitle: 'Doc' })
    expect(dismissed.kind).toBe('dismissed')
    expect(getConflictRecord(id, 'main')?.dismissed).toBe(true)
    const reopened = await resolveConflict(id, 'main', 'reopen', { baseTitle: 'Doc' })
    expect(reopened.kind).toBe('reopened')
    expect(getConflictRecord(id, 'main')?.dismissed).toBe(false)

    // Resolving quick-edit's rename overwrite must keep page latch active while main still holds a conflict,
    // and must NOT return a content acknowledgedRevision.
    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 2 }) })
      return jsonResponse(200, { page: makePage(id, { version: 3, title: 'Renamed Title' }) })
    }
    const qeOutcome = await resolveConflict(id, 'quick-edit', 'overwrite', { baseTitle: 'Doc' })
    expect(qeOutcome.kind).toBe('resolved')
    if (qeOutcome.kind === 'resolved') {
      expect(qeOutcome.acknowledgedRevision).toBeNull()
      expect(qeOutcome.actionKind).toBe('rename')
    }
    expect(getConflictRecord(id, 'quick-edit')).toBeNull()
    expect(getConflictRecord(id, 'main')).not.toBeNull()
    expect(api.isPageConflicted(id)).toBe(true)

    // Resolving main clears the final conflict and releases the derived page latch.
    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 3 }) })
      return jsonResponse(200, { page: makePage(id, { version: 4, content: 'main v1' }) })
    }
    const mainOutcome = await resolveConflict(id, 'main', 'overwrite', { baseTitle: 'Doc' })
    expect(mainOutcome.kind).toBe('resolved')
    expect(api.isPageConflicted(id)).toBe(false)
    __resetConflictsForTests()
  })

  it('reconciles ambiguous File Note uploads using pageType, displayName, authoritative server MIME, and bytes', async () => {
    const id = '10000000-0000-0000-0000-000000000010'
    const bytes = new Uint8Array([5, 6, 7, 8])
    const file = new File([bytes], 'report.pdf', { type: 'application/octet-stream' })
    const makeContent = (displayName: string, detectedFormat: string) =>
      JSON.stringify({
        version: 1,
        attachmentUrl: '/api/attachments/att-meta',
        displayName,
        detectedFormat
      })

    // Authoritative Rust Content-Type (application/pdf) overrides browser hint (application/octet-stream) -> committed.
    responder = (call) => {
      if (call.url.includes('/api/attachments/att-meta')) {
        return new Response(bytes, {
          status: 200,
          headers: { 'Content-Type': 'application/pdf' }
        })
      }
      return jsonResponse(200, {
        page: makePage(id, {
          version: 3,
          pageType: 'file',
          content: makeContent('report.pdf', 'application/pdf')
        })
      })
    }
    const ok = await reconcileAmbiguousFileNoteRevision(id, 2, file, {
      displayName: 'report.pdf',
      detectedFormat: 'application/octet-stream'
    })
    expect(ok.kind).toBe('committed')

    // Matching bytes but wrong displayName -> conflict.
    responder = (call) => {
      if (call.url.includes('/api/attachments/att-meta')) {
        return new Response(bytes, {
          status: 200,
          headers: { 'Content-Type': 'application/pdf' }
        })
      }
      return jsonResponse(200, {
        page: makePage(id, {
          version: 3,
          pageType: 'file',
          content: makeContent('other.pdf', 'application/pdf')
        })
      })
    }
    const wrongName = await reconcileAmbiguousFileNoteRevision(id, 2, file, {
      displayName: 'report.pdf',
      detectedFormat: 'application/octet-stream'
    })
    expect(wrongName.kind).toBe('conflict')

    // Matching bytes but page detectedFormat disagrees with authoritative attachment Content-Type -> conflict.
    responder = (call) => {
      if (call.url.includes('/api/attachments/att-meta')) {
        return new Response(bytes, {
          status: 200,
          headers: { 'Content-Type': 'application/pdf' }
        })
      }
      return jsonResponse(200, {
        page: makePage(id, {
          version: 3,
          pageType: 'file',
          content: makeContent('report.pdf', 'text/plain')
        })
      })
    }
    const wrongFormat = await reconcileAmbiguousFileNoteRevision(id, 2, file, {
      displayName: 'report.pdf',
      detectedFormat: 'application/octet-stream'
    })
    expect(wrongFormat.kind).toBe('conflict')

    // Non-file pageType -> conflict.
    responder = (call) => {
      if (call.url.includes('/api/attachments/att-meta')) {
        return new Response(bytes, {
          status: 200,
          headers: { 'Content-Type': 'application/pdf' }
        })
      }
      return jsonResponse(200, {
        page: makePage(id, {
          version: 3,
          pageType: 'rich',
          content: makeContent('report.pdf', 'application/pdf')
        })
      })
    }
    const wrongType = await reconcileAmbiguousFileNoteRevision(id, 2, file, {
      displayName: 'report.pdf',
      detectedFormat: 'application/octet-stream'
    })
    expect(wrongType.kind).toBe('conflict')
    __resetConflictsForTests()
  })

  it('keeps conflict intact when beforeClear rejects adoption on reload or overwrite', async () => {
    const id = '10000000-0000-0000-0000-000000000011'
    recordConflict({
      pageId: id,
      editorId: 'main',
      actionKind: 'content',
      offeredVersion: 1,
      serverVersion: 2,
      localContent: 'unsaved draft',
      pageType: 'rich',
      localRevision: 4,
      message: 'changed'
    })

    responder = (call) => {
      if (call.method === 'GET') return jsonResponse(200, { page: makePage(id, { version: 2 }) })
      return jsonResponse(200, { page: makePage(id, { version: 3, content: 'unsaved draft' }) })
    }

    const rejectedReload = await resolveConflict(id, 'main', 'reload', {
      baseTitle: 'Doc',
      beforeClear: () => false
    })
    expect(rejectedReload.kind).toBe('stale-generation')
    expect(getConflictRecord(id, 'main')).not.toBeNull()
    expect(api.isPageConflicted(id)).toBe(true)

    const rejectedOverwrite = await resolveConflict(id, 'main', 'overwrite', {
      baseTitle: 'Doc',
      beforeClear: () => false
    })
    expect(rejectedOverwrite.kind).toBe('stale-generation')
    expect(getConflictRecord(id, 'main')).not.toBeNull()
    expect(api.isPageConflicted(id)).toBe(true)
    __resetConflictsForTests()
  })
  it('settles cleanly on unchanged-version 200 OK no-op save and keeps baseline version usable', async () => {
    const id = '10000000-0000-0000-0000-000000000012'
    let patchCount = 0
    responder = (call) => {
      if (call.method === 'GET') {
        return jsonResponse(200, { page: makePage(id, { version: 4, content: 'same body' }) })
      }
      if (call.method === 'PATCH') {
        patchCount += 1
        const body = call.body as { content?: string; version?: number }
        if (patchCount === 1) {
          // Server returns unchanged version 4 on no-op write.
          return jsonResponse(200, {
            page: makePage(id, { version: 4, content: body.content ?? 'same body' })
          })
        }
        return jsonResponse(200, {
          page: makePage(id, { version: 5, content: body.content ?? 'updated' })
        })
      }
      return jsonResponse(404, { error: 'unexpected' })
    }

    const loaded = await api.getPage(id)
    expect(loaded.version).toBe(4)

    const noopSaved = await api.updatePage(id, { content: 'same body' })
    expect(noopSaved.version).toBe(4)
    expect(api.isPageConflicted(id)).toBe(false)

    const nextSaved = await api.updatePage(id, { content: 'real edit' })
    expect(nextSaved.version).toBe(5)
    expect((calls.at(-1)?.body as { version?: number })?.version).toBe(4)
  })
  it('rejects oversized explicit-order batchMovePages without sending any request', async () => {
    const oversized: BatchMovePageInput[] = Array.from(
      { length: MAX_BATCH_MOVE_PAGES + 1 },
      (_, idx) => ({
        id: `20000000-0000-0000-0000-${String(idx + 1).padStart(12, '0')}`,
        newParentId: null,
        newPosition: idx
      })
    )
    responder = () => {
      throw new Error('fetch should not be called for oversized explicit-order batchMovePages')
    }

    let caught: unknown = null
    try {
      await api.batchMovePages(oversized, undefined, { preserveSubtrees: false })
    } catch (err) {
      caught = err
    }

    expect(caught).toBeInstanceOf(ApiError)
    expect((caught as ApiError).status).toBe(400)
    expect((caught as ApiError).code).toBe('invalid_request')
    expect(calls).toHaveLength(0)
  })

  it('sends explicit-order batchMovePages up to MAX_BATCH_MOVE_PAGES in a single request and still chunks default moves', async () => {
    const exactLimit: BatchMovePageInput[] = Array.from(
      { length: MAX_BATCH_MOVE_PAGES },
      (_, idx) => ({
        id: `30000000-0000-0000-0000-${String(idx + 1).padStart(12, '0')}`,
        newParentId: null,
        newPosition: idx
      })
    )
    responder = (call) => {
      const body = call.body as { moves: BatchMovePageInput[]; preserveSubtrees?: boolean }
      return jsonResponse(200, { movedIds: body.moves.map((m) => m.id) })
    }

    const explicitMoved = await api.batchMovePages(exactLimit, undefined, {
      preserveSubtrees: false
    })
    expect(explicitMoved).toHaveLength(MAX_BATCH_MOVE_PAGES)
    expect(calls).toHaveLength(1)
    expect((calls[0]?.body as { preserveSubtrees?: boolean } | undefined)?.preserveSubtrees).toBe(
      false
    )

    calls = []
    const oversizedDefault: BatchMovePageInput[] = [
      ...exactLimit,
      {
        id: '30000000-0000-0000-0000-000000009999',
        newParentId: null,
        newPosition: MAX_BATCH_MOVE_PAGES
      }
    ]
    const defaultMoved = await api.batchMovePages(oversizedDefault)
    expect(defaultMoved).toHaveLength(MAX_BATCH_MOVE_PAGES + 1)
    expect(calls).toHaveLength(2)
    expect(
      (calls[0]?.body as { preserveSubtrees?: boolean } | undefined)?.preserveSubtrees
    ).toBeUndefined()
  })
})
