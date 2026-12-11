import { describe, expect, it } from 'bun:test'
import { detectUpload } from '../src/server/ingest/detect-upload.js'
import {
  BLANK_OFFICE_MIME,
  type BlankOfficeKind,
  blankOfficeDisplayName,
  buildBlankOfficeFile
} from '../src/shared/office/blank-office-file.js'

/**
 * Blank OOXML generator (Track B1): store-only ZIPs that the real detection
 * pipeline recognises as the right document kind, byte-for-byte
 * deterministic across calls.
 */

const KINDS: BlankOfficeKind[] = ['docx', 'xlsx', 'pptx']

describe('buildBlankOfficeFile', () => {
  it('starts with the ZIP local-file signature and is non-empty', () => {
    for (const kind of KINDS) {
      const bytes = buildBlankOfficeFile(kind)
      expect(bytes.length).toBeGreaterThan(0)
      expect(Array.from(bytes.slice(0, 4))).toEqual([0x50, 0x4b, 0x03, 0x04])
    }
  })

  it('is deterministic across calls', () => {
    for (const kind of KINDS) {
      expect(buildBlankOfficeFile(kind)).toEqual(buildBlankOfficeFile(kind))
    }
  })

  it('is detected as the right document MIME by the ingest detector', async () => {
    for (const kind of KINDS) {
      const detected = await detectUpload(buildBlankOfficeFile(kind), BLANK_OFFICE_MIME[kind])
      expect(detected.ok, `${kind} should detect`).toBe(true)
      if (!detected.ok) continue
      expect(detected.kind).toBe('document')
      if (detected.kind !== 'document') continue
      expect(detected.format.mime).toBe(BLANK_OFFICE_MIME[kind])
    }
  })

  it('names each blank by kind', () => {
    expect(blankOfficeDisplayName('docx')).toBe('Untitled document.docx')
    expect(blankOfficeDisplayName('xlsx')).toBe('Untitled spreadsheet.xlsx')
    expect(blankOfficeDisplayName('pptx')).toBe('Untitled presentation.pptx')
  })
})
