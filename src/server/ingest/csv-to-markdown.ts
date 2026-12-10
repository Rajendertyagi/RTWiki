import { CSV_TABLE_MAX_ROWS } from '../../shared/constants/index.js'
import type { IngestWarning } from './ingest-types.js'
import { CSV_PARSE_FALLBACK_WARNING, CSV_TRUNCATED_WARNING } from './routing.js'

/**
 * Bounded CSV → Markdown table conversion (Phase 2 import routing).
 *
 * A `.csv` has no magic bytes, so detection identifies it from the reported
 * type and hands us the raw text. This module turns it into a readable table
 * without ever losing the original: the ingest core always stores the verbatim
 * bytes as an attachment (D1-A), so a bounded table is a *preview*, not the only
 * copy. A malformed file falls back to plain text with a warning, and a file
 * past the row cap is bounded with a warning — never silently truncated.
 */

export interface CsvConversion {
  readonly markdown: string
  readonly warnings: readonly IngestWarning[]
}

/** Parses RFC-4180-style CSV. `null` means the input is malformed. */
function parseCsv(text: string): string[][] | null {
  const rows: string[][] = []
  let row: string[] = []
  let field = ''
  let inQuotes = false
  let index = 0

  while (index < text.length) {
    const char = text[index]
    if (inQuotes) {
      if (char === '"') {
        if (text[index + 1] === '"') {
          field += '"'
          index += 2
          continue
        }
        inQuotes = false
        index += 1
        continue
      }
      field += char
      index += 1
      continue
    }
    if (char === '"') {
      // A quote inside an unquoted field is malformed, not a cell value.
      if (field.length !== 0) return null
      inQuotes = true
      index += 1
      continue
    }
    if (char === ',') {
      row.push(field)
      field = ''
      index += 1
      continue
    }
    if (char === '\n' || char === '\r') {
      if (char === '\r' && text[index + 1] === '\n') index += 1
      row.push(field)
      field = ''
      rows.push(row)
      row = []
      index += 1
      continue
    }
    field += char
    index += 1
  }

  if (inQuotes) return null
  if (field.length > 0 || row.length > 0) {
    row.push(field)
    rows.push(row)
  }
  // A trailing newline produces one empty final row; that is a terminator, not
  // content. Any other blank row is kept so nothing is dropped.
  const last = rows[rows.length - 1]
  if (last !== undefined && last.length === 1 && last[0] === '') rows.pop()
  return rows
}

/** Escapes a cell so it cannot break out of a Markdown table row. */
function escapeCell(value: string): string {
  return value.replace(/\|/g, '\\|').replace(/[\r\n]+/g, ' ')
}

export function csvToMarkdown(rawText: string): CsvConversion {
  const rows = parseCsv(rawText)
  if (rows === null) {
    return { markdown: rawText, warnings: [CSV_PARSE_FALLBACK_WARNING] }
  }
  const header = rows[0]
  if (header === undefined) {
    return { markdown: rawText, warnings: [] }
  }

  const warnings: IngestWarning[] = []
  const bounded = rows.slice(0, CSV_TABLE_MAX_ROWS + 1)
  if (rows.length > bounded.length) warnings.push(CSV_TRUNCATED_WARNING)

  const lines = [
    `| ${header.map(escapeCell).join(' | ')} |`,
    `| ${header.map(() => '---').join(' | ')} |`,
    ...bounded.slice(1).map((cells) => `| ${cells.map(escapeCell).join(' | ')} |`)
  ]
  return { markdown: lines.join('\n'), warnings }
}
