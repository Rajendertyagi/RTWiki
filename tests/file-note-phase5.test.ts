import { afterEach, beforeEach, describe, expect, it } from 'bun:test'
import { mkdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  attachmentIdsInContent,
  attachmentIdsInRetainedRevisions,
  attachmentTextForContent
} from '../src/server/attachments/attachment-references.js'
import { getAttachment, insertAttachment } from '../src/server/attachments/attachment-repository.js'
import { findUnreferencedAttachments } from '../src/server/attachments/attachment-retention.js'
import { createBackup } from '../src/server/backup/backup-service.js'
import { validateBackupFile } from '../src/server/backup/validation.js'
import { closeDatabase, type getDb, initDatabase } from '../src/server/database/index.js'
import { runMigrations } from '../src/server/database/migrations.js'
import { detectUpload } from '../src/server/ingest/detect-upload.js'
import {
  createPage,
  duplicatePage,
  restorePage,
  softDeletePage,
  updatePage
} from '../src/server/services/page-service.js'
import {
  composeSearchableContent,
  extractSearchableContent
} from '../src/server/services/search-extraction.js'
import {
  attachmentIdFromUrl,
  attachmentUrlFor,
  FileContentSchema,
  parseFileContent,
  serializeFileContent
} from '../src/shared/schemas/file-content.js'
import {
  fetchAttachmentBytes,
  fetchAttachmentText
} from '../src/web/features/file-note/file-note-api.js'
import {
  fileNoteOpenUrl,
  resolvePreviewStrategy
} from '../src/web/features/file-note/preview-strategy.js'
import {
  VIEWER_PDF_ASSETS_URL,
  viewerPdfAssetsUrl
} from '../src/web/features/file-note/viewer-config.js'
import { PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'

const PDF_MIME = 'application/pdf'
const DOCX_MIME = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'

function fileContent(id: string, name: string, mime: string): string {
  return serializeFileContent({
    version: 1,
    attachmentUrl: attachmentUrlFor(id),
    displayName: name,
    detectedFormat: mime
  })
}

describe('File Note content schema', () => {
  it('round-trips the canonical shape and derives the opaque id', () => {
    const id = '11111111-2222-4333-8444-555555555555'
    const stored = fileContent(id, 'lecture.pdf', PDF_MIME)
    const parsed = parseFileContent(stored)
    expect(parsed.ok).toBe(true)
    if (!parsed.ok) return
    expect(parsed.content).toEqual({
      version: 1,
      attachmentUrl: `/api/attachments/${id}`,
      displayName: 'lecture.pdf',
      detectedFormat: PDF_MIME
    })
    expect(attachmentIdFromUrl(parsed.content.attachmentUrl)).toBe(id)
    expect(serializeFileContent(parsed.content)).toBe(stored)
  })

  it('is strict: unknown keys, wrong versions and non-canonical URLs are rejected', () => {
    const id = 'abc123'
    expect(
      FileContentSchema.safeParse({
        version: 1,
        attachmentUrl: attachmentUrlFor(id),
        detectedFormat: PDF_MIME
      }).success
    ).toBe(true)
    expect(
      FileContentSchema.safeParse({
        version: 1,
        attachmentUrl: attachmentUrlFor(id),
        detectedFormat: PDF_MIME,
        extra: 1
      }).success
    ).toBe(false)
    expect(
      FileContentSchema.safeParse({
        version: 2,
        attachmentUrl: attachmentUrlFor(id),
        detectedFormat: PDF_MIME
      }).success
    ).toBe(false)
    expect(
      FileContentSchema.safeParse({
        version: 1,
        attachmentUrl: '/api/attachments/../etc',
        detectedFormat: PDF_MIME
      }).success
    ).toBe(false)
    expect(
      FileContentSchema.safeParse({
        version: 1,
        attachmentUrl: 'https://example.com/x',
        detectedFormat: PDF_MIME
      }).success
    ).toBe(false)
    expect(parseFileContent('{broken').ok).toBe(false)
    expect(parseFileContent('[]').ok).toBe(false)
  })

  it('produces a reference the existing attachment scanner recognises', () => {
    const id = 'opaque-id_123'
    const stored = fileContent(id, 'notes.docx', DOCX_MIME)
    expect(attachmentIdsInContent(stored)).toEqual([id])
    expect(attachmentIdFromUrl('/api/attachments/not a url')).toBeNull()
  })
})

describe('File Note search extraction', () => {
  it('indexes the display name and detected format, never the opaque URL', () => {
    const stored = fileContent('secret-id', 'Quantum Mechanics.pdf', PDF_MIME)
    const indexed = extractSearchableContent('file', stored)
    expect(indexed).toContain('Quantum Mechanics.pdf')
    expect(indexed).toContain(PDF_MIME)
    expect(indexed).not.toContain('secret-id')
    expect(indexed).not.toContain('/api/attachments/')
    expect(extractSearchableContent('file', '{broken')).toBe('')
  })

  it('composes the referenced document text into the one page row', () => {
    const stored = fileContent('doc-1', 'paper.pdf', PDF_MIME)
    const composed = composeSearchableContent(extractSearchableContent('file', stored), [
      'the quick brown fox'
    ])
    expect(composed).toContain('paper.pdf')
    expect(composed).toContain('the quick brown fox')
  })
})

describe('File Note preview policy', () => {
  it('sends PDF/Office/CSV to the viewer', () => {
    for (const mime of [PDF_MIME, DOCX_MIME, 'text/csv']) {
      const strategy = resolvePreviewStrategy(mime, 'file.bin')
      expect(strategy.kind).toBe('viewer')
    }
  })

  it('sends legacy .doc/.xls/.ppt to the viewer, view-only (A2)', () => {
    // Legacy binary Office is stored at ingest (classified from CFB stream
    // names) and previewed by the viewer; ADR-044 supersedes ADR-038's
    // deferred-legacy clause. canEdit stays DOCX/XLSX/PPTX-only, so no Edit
    // toggle is ever offered for these.
    expect(resolvePreviewStrategy('application/msword', 'old.doc')).toEqual({
      kind: 'viewer',
      docType: 'doc'
    })
    expect(resolvePreviewStrategy('application/vnd.ms-excel', 'old.xls')).toEqual({
      kind: 'viewer',
      docType: 'xls'
    })
    expect(resolvePreviewStrategy('application/vnd.ms-powerpoint', 'old.ppt')).toEqual({
      kind: 'viewer',
      docType: 'ppt'
    })
  })

  it('collapses macro/template MIMEs to their base viewer docType', () => {
    // The docType mapping collapses variants to docx/xlsx/pptx; staying
    // view-only for them is `isMacroOrTemplateFormat`'s job in the
    // workspace's canEdit, not the strategy's.
    expect(
      resolvePreviewStrategy('application/vnd.ms-word.document.macroEnabled.12', 'a.docm')
    ).toEqual({ kind: 'viewer', docType: 'docx' })
    expect(
      resolvePreviewStrategy(
        'application/vnd.openxmlformats-officedocument.wordprocessingml.template',
        'a.dotx'
      )
    ).toEqual({ kind: 'viewer', docType: 'docx' })
    expect(
      resolvePreviewStrategy('application/vnd.ms-excel.sheet.macroEnabled.12', 'a.xlsm')
    ).toEqual({ kind: 'viewer', docType: 'xlsx' })
    expect(
      resolvePreviewStrategy('application/vnd.ms-powerpoint.presentation.macroEnabled.12', 'a.pptm')
    ).toEqual({ kind: 'viewer', docType: 'pptx' })
    expect(
      resolvePreviewStrategy(
        'application/vnd.openxmlformats-officedocument.presentationml.template',
        'a.potx'
      )
    ).toEqual({ kind: 'viewer', docType: 'pptx' })
  })

  it('keeps RTWiki renderers for Markdown, code/JSON and raw HTML', () => {
    expect(resolvePreviewStrategy('text/markdown', 'a.md')).toEqual({ kind: 'markdown' })
    expect(resolvePreviewStrategy('text/plain', 'a.md')).toEqual({ kind: 'markdown' })
    expect(resolvePreviewStrategy('application/json', 'a.json')).toEqual({
      kind: 'code',
      language: 'json'
    })
    expect(resolvePreviewStrategy('text/plain', 'a.py')).toEqual({
      kind: 'code',
      language: 'python'
    })
    expect(resolvePreviewStrategy('text/html', 'a.html')).toEqual({ kind: 'html' })
    expect(resolvePreviewStrategy('text/plain', 'a.html')).toEqual({ kind: 'html' })
  })

  it('routes diagram-source extensions to the host dispatcher by language', () => {
    for (const ext of ['mmd', 'mermaid']) {
      expect(resolvePreviewStrategy('text/plain', `a.${ext}`)).toEqual({
        kind: 'diagram',
        language: 'mermaid'
      })
    }
    for (const ext of ['puml', 'plantuml', 'pu', 'wsd', 'iuml']) {
      expect(resolvePreviewStrategy('text/plain', `a.${ext}`)).toEqual({
        kind: 'diagram',
        language: 'plantuml'
      })
    }
    for (const ext of ['dot', 'gv']) {
      expect(resolvePreviewStrategy('text/plain', `a.${ext}`)).toEqual({
        kind: 'diagram',
        language: 'graphviz'
      })
    }
    // Empty mime (signature-less) takes the same extension path.
    expect(resolvePreviewStrategy('', 'a.puml')).toEqual({
      kind: 'diagram',
      language: 'plantuml'
    })
  })

  it('does not route a binary Word .dot template to Graphviz', () => {
    // Detected from bytes as msword: the .dot name is only a hint and the
    // text-like branch is never reached — it previews as a legacy Word file.
    expect(resolvePreviewStrategy('application/msword', 'template.dot')).toEqual({
      kind: 'viewer',
      docType: 'doc'
    })
  })

  it('hides Open externally for diagram sources (/view refuses signature-less text)', () => {
    const url = '/api/attachments/abc'
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy('text/plain', 'a.puml'))).toBe('')
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy('text/plain', 'a.dot'))).toBe('')
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy('text/plain', 'a.mmd'))).toBe('')
    // TSV is signature-less text/plain too: same hidden treatment.
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy('text/plain', 'a.tsv'))).toBe('')
  })

  it('sends ODT/ODS/ODP/RTF to the viewer (A1)', () => {
    expect(resolvePreviewStrategy('application/vnd.oasis.opendocument.text', 'a.odt')).toEqual({
      kind: 'viewer',
      docType: 'odt'
    })
    expect(
      resolvePreviewStrategy('application/vnd.oasis.opendocument.spreadsheet', 'a.ods')
    ).toEqual({ kind: 'viewer', docType: 'ods' })
    expect(
      resolvePreviewStrategy('application/vnd.oasis.opendocument.presentation', 'a.odp')
    ).toEqual({ kind: 'viewer', docType: 'odp' })
    expect(resolvePreviewStrategy('application/rtf', 'a.rtf')).toEqual({
      kind: 'viewer',
      docType: 'rtf'
    })
  })

  it('routes text/plain .tsv to the sheet viewer, never by TSV MIME', () => {
    expect(resolvePreviewStrategy('text/plain', 'a.tsv')).toEqual({
      kind: 'viewer',
      docType: 'tsv'
    })
    // text/tab-separated-values is not an accepted detected format, so it
    // can never be a stored detectedFormat — and must not route by MIME.
    expect(resolvePreviewStrategy('text/tab-separated-values', 'a.tsv').kind).not.toBe('viewer')
  })

  it('refuses unknown formats with a clear reason', () => {
    expect(resolvePreviewStrategy('application/epub+zip', 'a.epub')).toEqual({
      kind: 'unsupported',
      reason: 'no_preview'
    })
  })

  it('uses native image/media elements and the right open-externally target', () => {
    expect(resolvePreviewStrategy('image/png', 'a.png')).toEqual({ kind: 'image' })
    expect(resolvePreviewStrategy('audio/mpeg', 'a.mp3')).toEqual({
      kind: 'media',
      mediaType: 'audio'
    })
    const url = '/api/attachments/abc'
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy(PDF_MIME, 'a.pdf'))).toBe(`${url}/view`)
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy('image/png', 'a.png'))).toBe(url)
    expect(fileNoteOpenUrl('', resolvePreviewStrategy(PDF_MIME, 'a.pdf'))).toBe('')
  })

  it('hides Open externally for legacy Office files (A2: /view excludes them)', () => {
    const url = '/api/attachments/abc'
    expect(fileNoteOpenUrl(url, resolvePreviewStrategy('application/msword', 'old.doc'))).toBe('')
    expect(
      fileNoteOpenUrl(url, resolvePreviewStrategy('application/vnd.ms-excel', 'old.xls'))
    ).toBe('')
    expect(
      fileNoteOpenUrl(url, resolvePreviewStrategy('application/vnd.ms-powerpoint', 'old.ppt'))
    ).toBe('')
  })

  it('registers a real editor for the file type', () => {
    expect(PAGE_TYPE_REGISTRY.file.editor).not.toBeNull()
  })
})

describe('File Note media detection (B3)', () => {
  it('detects audio bytes through the one ingest pipeline as media', async () => {
    // Minimal MP3 frame header that file-type recognises as audio/mpeg.
    const bytes = new Uint8Array(4096)
    bytes[0] = 0xff
    bytes[1] = 0xfb
    bytes[2] = 0x90
    bytes[3] = 0x44
    const detected = await detectUpload(bytes, 'audio/mpeg')
    expect(detected.ok).toBe(true)
    if (!detected.ok) return
    expect(detected.kind).toBe('media')
    if (detected.kind !== 'media') return
    expect(detected.format.mime).toBe('audio/mpeg')
  })

  it('resolves detected audio/video formats to the media preview strategy', () => {
    expect(resolvePreviewStrategy('audio/mpeg', 'song.mp3')).toEqual({
      kind: 'media',
      mediaType: 'audio'
    })
    expect(resolvePreviewStrategy('video/mp4', 'clip.mp4')).toEqual({
      kind: 'media',
      mediaType: 'video'
    })
  })
})

describe('File Note viewer is offline and CSP-clean', () => {
  it('wires pdf.js assets same-origin for PDF only, with no CDN fallback (ADR-038)', () => {
    expect(viewerPdfAssetsUrl('pdf')).toBe(VIEWER_PDF_ASSETS_URL)
    expect(viewerPdfAssetsUrl('docx')).toBeUndefined()
    expect(viewerPdfAssetsUrl('xlsx')).toBeUndefined()
    expect(viewerPdfAssetsUrl('pptx')).toBeUndefined()
    expect(viewerPdfAssetsUrl('csv')).toBeUndefined()
    expect(VIEWER_PDF_ASSETS_URL.startsWith('/')).toBe(true)
    expect(VIEWER_PDF_ASSETS_URL).not.toContain('://')
  })
})

describe('File Note attachment reads use only the canonical URL', () => {
  const originalFetch = globalThis.fetch

  afterEach(() => {
    globalThis.fetch = originalFetch
  })

  it('fetches bytes from the canonical URL and text from its /text route', async () => {
    const calls: string[] = []
    globalThis.fetch = (async (input: RequestInfo | URL) => {
      const url = String(input)
      calls.push(url)
      if (url.endsWith('/text')) {
        return new Response(JSON.stringify({ text: 'hello from the document' }), {
          status: 200,
          headers: { 'content-type': 'application/json' }
        })
      }
      return new Response(new Uint8Array([1, 2, 3]), { status: 200 })
    }) as typeof fetch

    const url = attachmentUrlFor('abc123')
    const bytes = await fetchAttachmentBytes(url)
    const text = await fetchAttachmentText(url)
    expect(bytes).toEqual(new Uint8Array([1, 2, 3]))
    expect(text).toBe('hello from the document')
    expect(calls).toEqual([url, `${url}/text`])
  })
})

describe('File Note lifecycle', () => {
  let tempDir: string
  let db: ReturnType<typeof getDb>

  function addAttachment(id: string, mime: string, text: string | null): void {
    const bytes = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31])
    insertAttachment(db, {
      id,
      mimeType: mime,
      byteSize: bytes.byteLength,
      kind: 'document',
      extractedText: text,
      originalName: `${id}.pdf`,
      checksum: null,
      data: bytes
    })
  }

  beforeEach(async () => {
    tempDir = join(
      tmpdir(),
      `rtwiki-file-note-${Date.now()}-${Math.random().toString(36).slice(2)}`
    )
    mkdirSync(tempDir, { recursive: true })
    db = initDatabase(tempDir)
    await runMigrations(db)
  })

  afterEach(async () => {
    await closeDatabase()
    rmSync(tempDir, { recursive: true, force: true })
  })

  it('keeps the old attachment protected after a revision replaces the reference', () => {
    addAttachment('old-id', PDF_MIME, 'old document words')
    addAttachment('new-id', PDF_MIME, 'new document words')
    const page = createPage(db, {
      title: 'A File Note',
      pageType: 'file',
      content: fileContent('old-id', 'old.pdf', PDF_MIME)
    })
    expect(page.pageType).toBe('file')

    const updated = updatePage(db, page.id, {
      content: fileContent('new-id', 'new.pdf', PDF_MIME),
      version: page.version
    })
    expect(updated).not.toBeNull()
    if (updated === null) return
    expect(attachmentIdsInContent(updated.content)).toEqual(['new-id'])

    // The pre-update revision still holds the old canonical URL, so the
    // retention sweep must not reclaim the bytes a restore would need.
    expect(attachmentIdsInRetainedRevisions(db).has('old-id')).toBe(true)
    expect(findUnreferencedAttachments(db).map((a) => a.id)).not.toContain('old-id')
    expect(getAttachment(db, 'old-id')).not.toBeNull()
  })

  it('restores the old reference from history and keeps its attachment searchable', () => {
    addAttachment('old-id', PDF_MIME, 'unique old phrase')
    addAttachment('new-id', PDF_MIME, 'new phrase')
    const page = createPage(db, {
      title: 'Revisioned note',
      pageType: 'file',
      content: fileContent('old-id', 'old.pdf', PDF_MIME)
    })
    updatePage(db, page.id, {
      content: fileContent('new-id', 'new.pdf', PDF_MIME),
      version: page.version
    })

    const revisions = db
      .query('SELECT id, content FROM page_revisions WHERE page_id = ? ORDER BY captured_at')
      .all(page.id) as Array<{ id: string; content: string }>
    const oldRevision = revisions.find((r) => attachmentIdsInContent(r.content).includes('old-id'))
    expect(oldRevision).toBeDefined()
    if (oldRevision === undefined) return

    const restored = restorePage(db, page.id, { revisionId: oldRevision.id })
    expect(restored).not.toBeNull()
    if (restored === null) return
    expect(attachmentIdsInContent(restored.content)).toEqual(['old-id'])
    expect(attachmentTextForContent(db, restored.content)).toEqual(['unique old phrase'])
  })

  it('survives trash, restore and duplicate with the same canonical reference', () => {
    addAttachment('kept-id', PDF_MIME, 'searchable words')
    const page = createPage(db, {
      title: 'Trash me',
      pageType: 'file',
      content: fileContent('kept-id', 'kept.pdf', PDF_MIME)
    })

    expect(softDeletePage(db, page.id)).toBe(true)
    expect(db.query('SELECT deleted_at FROM pages WHERE id = ?').get(page.id)).toMatchObject({
      deleted_at: expect.any(String)
    })
    const restored = restorePage(db, page.id, { requireTrashed: true })
    expect(restored).not.toBeNull()
    if (restored === null) return
    expect(attachmentIdsInContent(restored.content)).toEqual(['kept-id'])

    const copy = duplicatePage(db, page.id)
    expect(copy).not.toBeNull()
    if (copy === null) return
    expect(copy.pageType).toBe('file')
    expect(attachmentIdsInContent(copy.content)).toEqual(['kept-id'])
  })

  it('includes the File Note row and attachment bytes in a validated backup', async () => {
    addAttachment('backup-id', PDF_MIME, 'backup words')
    createPage(db, {
      title: 'Backed up',
      pageType: 'file',
      content: fileContent('backup-id', 'backup.pdf', PDF_MIME)
    })

    const outcome = await createBackup(tempDir, db, 'daily')
    expect(outcome.ok).toBe(true)
    if (!outcome.ok) return
    const validation = validateBackupFile(outcome.path)
    expect(validation.ok).toBe(true)

    const backupDb = new (await import('bun:sqlite')).Database(outcome.path, { readonly: true })
    try {
      const row = backupDb
        .query("SELECT page_type, content FROM pages WHERE title = 'Backed up'")
        .get() as { page_type: string; content: string } | null
      expect(row?.page_type).toBe('file')
      expect(attachmentIdsInContent(row?.content ?? '')).toEqual(['backup-id'])
      const size = backupDb
        .query('SELECT length(data) AS size FROM attachments WHERE id = ?')
        .get('backup-id') as { size: number } | null
      expect(size?.size).toBeGreaterThan(0)
    } finally {
      backupDb.close()
    }
  })

  it('refuses malformed File Note content on the authoritative write path', () => {
    const page = createPage(db, {
      title: 'Strict',
      pageType: 'file',
      content: fileContent('strict-id', 'a.pdf', PDF_MIME)
    })
    expect(() =>
      updatePage(db, page.id, {
        content: JSON.stringify({ version: 2, attachmentUrl: '/api/attachments/x' }),
        version: page.version
      })
    ).toThrow()
    expect(() =>
      createPage(db, {
        title: 'Bad',
        pageType: 'file',
        content: JSON.stringify({
          version: 1,
          attachmentUrl: 'https://example.com/x',
          detectedFormat: PDF_MIME
        })
      })
    ).toThrow()
  })
})
