import { describe, expect, it } from 'bun:test'
import { THEME_TOKENS } from '@p10node/office-engine'
import { fileNoteEngineTheme } from '../src/web/features/file-note/file-note-engine-theme.js'
import {
  fileNoteFormatLabel,
  isMacroOrTemplateFormat
} from '../src/web/features/file-note/preview-strategy.js'
import { formatFileNoteStatus, formatSize } from '../src/web/util/format-size.js'

/**
 * Track C helpers: the one shared byte-size formatter, the status-bar badge
 * label, the File Note format label, and the office-engine theme tokens
 * (every mapped key must exist in the engine's token list, camelised).
 */

describe('formatSize', () => {
  it('renders null as an em dash and small sizes in B', () => {
    expect(formatSize(null)).toBe('—')
    expect(formatSize(0)).toBe('0 B')
    expect(formatSize(512)).toBe('512 B')
  })

  it('renders KB/MB/GB with one decimal', () => {
    expect(formatSize(36147)).toBe('35.3 KB')
    expect(formatSize(2 * 1024 * 1024)).toBe('2.0 MB')
    expect(formatSize(2 * 1024 * 1024 * 1024)).toBe('2.0 GB')
  })

  it('pins the unified display where backup/restore formatting changed', () => {
    // Previously rounded to integers at >= 10 KB ('20 KB'); the shared
    // helper always shows one decimal.
    expect(formatSize(20480)).toBe('20.0 KB')
    expect(formatSize(Math.round(1.5 * 1024 * 1024 * 1024))).toBe('1.5 GB')
  })
})

describe('formatFileNoteStatus', () => {
  it('omits the size until it is known', () => {
    expect(formatFileNoteStatus({ format: 'DOCX', sizeBytes: null })).toBe('DOCX')
  })

  it('joins format and size with a middot', () => {
    expect(formatFileNoteStatus({ format: 'DOCX', sizeBytes: 36147 })).toBe('DOCX · 35.3 KB')
  })
})

describe('fileNoteFormatLabel', () => {
  it('maps known document MIMEs to short labels', () => {
    expect(
      fileNoteFormatLabel(
        'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
        'a.docx'
      )
    ).toBe('DOCX')
    expect(
      fileNoteFormatLabel(
        'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        'a.xlsx'
      )
    ).toBe('XLSX')
    expect(fileNoteFormatLabel('application/pdf', 'a.pdf')).toBe('PDF')
    expect(fileNoteFormatLabel('text/csv', 'a.csv')).toBe('CSV')
  })

  it('prefers the display-name extension for office/ODF/RTF variants', () => {
    const docxMime = 'application/vnd.ms-word.document.macroEnabled.12'
    expect(fileNoteFormatLabel(docxMime, 'a.docm')).toBe('DOCM')
    expect(fileNoteFormatLabel(docxMime, 'a.dotx')).toBe('DOTX')
    expect(fileNoteFormatLabel('application/vnd.ms-excel.sheet.macroEnabled.12', 'a.xlsm')).toBe(
      'XLSM'
    )
    expect(
      fileNoteFormatLabel('application/vnd.ms-powerpoint.presentation.macroEnabled.12', 'a.pptm')
    ).toBe('PPTM')
    expect(
      fileNoteFormatLabel('application/vnd.ms-powerpoint.template.macroEnabled.12', 'a.potx')
    ).toBe('POTX')
    expect(
      fileNoteFormatLabel('application/vnd.ms-powerpoint.slideshow.macroEnabled.12', 'a.ppsx')
    ).toBe('PPSX')
    expect(fileNoteFormatLabel('application/vnd.oasis.opendocument.text', 'a.odt')).toBe('ODT')
    expect(fileNoteFormatLabel('application/rtf', 'a.rtf')).toBe('RTF')
  })

  it('falls back to the display-name extension for signature-less text', () => {
    expect(fileNoteFormatLabel('text/plain', 'diagram.puml')).toBe('PUML')
    expect(fileNoteFormatLabel('text/plain', 'notes.md')).toBe('MD')
    expect(fileNoteFormatLabel('', 'chart.mmd')).toBe('MMD')
    expect(fileNoteFormatLabel('text/plain', 'graph.dot')).toBe('DOT')
  })

  it('lets a recognised MIME win over a cross-family extension', () => {
    const wordMime = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    // The mismatch case: a Word document carrying a spreadsheet name.
    expect(fileNoteFormatLabel(wordMime, 'report.xlsx')).toBe('DOCX')
    expect(fileNoteFormatLabel(wordMime, 'report.pptx')).toBe('DOCX')
    expect(
      fileNoteFormatLabel(
        'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        'report.docx'
      )
    ).toBe('XLSX')
    expect(fileNoteFormatLabel('application/pdf', 'report.docx')).toBe('PDF')
    expect(fileNoteFormatLabel('application/msword', 'report.xlsx')).toBe('DOC')
    expect(fileNoteFormatLabel('application/vnd.oasis.opendocument.text', 'report.docx')).toBe(
      'ODT'
    )
    // A macro MIME with a plain name still labels by its family.
    expect(fileNoteFormatLabel('application/vnd.ms-word.document.macroEnabled.12', 'a.docx')).toBe(
      'DOCX'
    )
    expect(fileNoteFormatLabel('application/vnd.ms-word.document.macroEnabled.12')).toBe('DOCX')
  })

  it('keeps same-family variant spellings under a recognised MIME', () => {
    const wordMime = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    expect(fileNoteFormatLabel(wordMime, 'a.docm')).toBe('DOCM')
    expect(fileNoteFormatLabel(wordMime, 'a.dotx')).toBe('DOTX')
    expect(fileNoteFormatLabel('text/csv', 'a.csv')).toBe('CSV')
    // Generic/unrecognised MIME: the extension is the only signal.
    expect(fileNoteFormatLabel('application/octet-stream', 'a.xlsx')).toBe('XLSX')
    expect(fileNoteFormatLabel('text/plain', 'a.docx')).toBe('DOCX')
  })
})

describe('isMacroOrTemplateFormat', () => {
  it('detects macro/template variants by extension under a base MIME', () => {
    const docxMime = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
    const xlsxMime = 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
    const pptxMime = 'application/vnd.openxmlformats-officedocument.presentationml.presentation'
    expect(isMacroOrTemplateFormat(docxMime, 'a.docm')).toBe(true)
    expect(isMacroOrTemplateFormat(docxMime, 'a.dotx')).toBe(true)
    expect(isMacroOrTemplateFormat(docxMime, 'a.dotm')).toBe(true)
    expect(isMacroOrTemplateFormat(xlsxMime, 'a.xlsm')).toBe(true)
    expect(isMacroOrTemplateFormat(xlsxMime, 'a.xltx')).toBe(true)
    expect(isMacroOrTemplateFormat(xlsxMime, 'a.xltm')).toBe(true)
    expect(isMacroOrTemplateFormat(pptxMime, 'a.pptm')).toBe(true)
    expect(isMacroOrTemplateFormat(pptxMime, 'a.potx')).toBe(true)
    expect(isMacroOrTemplateFormat(pptxMime, 'a.potm')).toBe(true)
    expect(isMacroOrTemplateFormat(pptxMime, 'a.ppsm')).toBe(true)
  })

  it('detects macro/template variants by MIME under a plain name', () => {
    expect(
      isMacroOrTemplateFormat('application/vnd.ms-word.document.macroEnabled.12', 'a.docx')
    ).toBe(true)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.wordprocessingml.template',
        'a.docx'
      )
    ).toBe(true)
    expect(
      isMacroOrTemplateFormat('application/vnd.ms-excel.sheet.macroEnabled.12', 'a.xlsx')
    ).toBe(true)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.spreadsheetml.template',
        'a.xlsx'
      )
    ).toBe(true)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.ms-powerpoint.presentation.macroEnabled.12',
        'a.pptx'
      )
    ).toBe(true)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.presentationml.template',
        'a.pptx'
      )
    ).toBe(true)
    // Case-insensitive MIME spelling (normalisation lower-cases).
    expect(
      isMacroOrTemplateFormat('Application/Vnd.Ms-Word.Document.MacroEnabled.12', 'a.docx')
    ).toBe(true)
  })

  it('leaves normal docx/xlsx/pptx (and slideshow) editable', () => {
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
        'a.docx'
      )
    ).toBe(false)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
        'a.xlsx'
      )
    ).toBe(false)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.presentationml.presentation',
        'a.pptx'
      )
    ).toBe(false)
    expect(
      isMacroOrTemplateFormat(
        'application/vnd.openxmlformats-officedocument.presentationml.slideshow',
        'a.ppsx'
      )
    ).toBe(false)
    expect(isMacroOrTemplateFormat('application/pdf', 'a.pdf')).toBe(false)
    expect(isMacroOrTemplateFormat('text/plain', 'notes.md')).toBe(false)
    expect(isMacroOrTemplateFormat('', undefined)).toBe(false)
  })
})

describe('fileNoteEngineTheme', () => {
  const camelize = (token: string): string =>
    token
      .split('-')
      .map((part, i) => (i === 0 ? part : part.charAt(0).toUpperCase() + part.slice(1)))
      .join('')

  it('passes the mode through', () => {
    expect(fileNoteEngineTheme('light').mode).toBe('light')
    expect(fileNoteEngineTheme('dark').mode).toBe('dark')
  })

  it('maps only tokens the engine actually defines (camelised)', () => {
    const known = new Set(THEME_TOKENS.map(camelize))
    const tokens = fileNoteEngineTheme('light').tokens ?? {}
    const keys = Object.keys(tokens)
    expect(keys.length).toBeGreaterThan(0)
    for (const key of keys) {
      expect(known.has(key), `unknown engine token: ${key}`).toBe(true)
    }
  })

  it('maps the approved sixty tokens to Mantine variables (Phase 4)', () => {
    const tokens = fileNoteEngineTheme('dark').tokens ?? {}
    expect(Object.keys(tokens)).toHaveLength(60)
    expect(tokens.bg).toBe('var(--mantine-color-body)')
    expect(tokens.chrome).toBe('var(--rtwiki-surface-chrome)')
    expect(tokens.pop).toBe('var(--rtwiki-surface-floating)')
    expect(tokens.backdrop).toBe('color-mix(in srgb, var(--mantine-color-black) 45%, transparent)')
    expect(tokens.accent).toBe('var(--mantine-primary-color-filled)')
    expect(tokens.accentHover).toBe('var(--mantine-primary-color-filled-hover)')
    expect(tokens.accentInk).toBe('var(--mantine-primary-color-contrast)')
    expect(tokens.danger).toBe('var(--mantine-color-red-filled)')
    expect(tokens.radius).toBe('var(--mantine-radius-md)')
    expect(tokens.font).toBe('var(--mantine-font-family)')
    expect(tokens.fontMono).toBe('var(--mantine-font-family-monospace)')
  })
})
