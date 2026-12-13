import { describe, expect, it } from 'bun:test'
import { blobToFile, mimeFromExtension } from '../src/web/features/file-note/file-note-api.js'

/**
 * Phase 2 Blob→File adapter (ADR-038): the engine's saved Blob may carry an
 * empty type, so the display name's extension supplies the advisory MIME type.
 * The server still decides the stored format from bytes; these tests pin the
 * client-side contract only.
 */
describe('mimeFromExtension', () => {
  it('maps the editable Office extensions', () => {
    expect(mimeFromExtension('report.docx')).toBe(
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    )
    expect(mimeFromExtension('book.xlsx')).toBe(
      'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    )
    expect(mimeFromExtension('deck.pptx')).toBe(
      'application/vnd.openxmlformats-officedocument.presentationml.presentation'
    )
  })

  it('maps pdf/csv/text extensions', () => {
    expect(mimeFromExtension('a.pdf')).toBe('application/pdf')
    expect(mimeFromExtension('a.csv')).toBe('text/csv')
    expect(mimeFromExtension('a.txt')).toBe('text/plain')
    expect(mimeFromExtension('a.md')).toBe('text/markdown')
  })

  it('is case-insensitive and falls back to octet-stream', () => {
    expect(mimeFromExtension('REPORT.DOCX')).toBe(
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    )
    expect(mimeFromExtension('archive.zip')).toBe('application/octet-stream')
    expect(mimeFromExtension('no-extension')).toBe('application/octet-stream')
    expect(mimeFromExtension('trailingdot.')).toBe('application/octet-stream')
  })
})

describe('blobToFile', () => {
  it('falls back to the extension MIME type when the Blob type is empty', async () => {
    const blob = new Blob(['hello'], { type: '' })
    const file = blobToFile(blob, 'edited.docx')
    expect(file.name).toBe('edited.docx')
    expect(file.type).toBe(
      'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    )
    expect(await file.text()).toBe('hello')
  })

  it('preserves an explicit Blob type over the extension fallback', () => {
    const blob = new Blob(['x'], {
      type: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    })
    const file = blobToFile(blob, 'book.xlsx')
    expect(file.type).toBe('application/vnd.openxmlformats-officedocument.spreadsheetml.sheet')
    expect(file.name).toBe('book.xlsx')
  })

  it('uses octet-stream for unknown extensions with an empty Blob type', () => {
    const file = blobToFile(new Blob(['x'], { type: '' }), 'mystery.bin')
    expect(file.type).toBe('application/octet-stream')
    expect(file.name).toBe('mystery.bin')
  })
})
