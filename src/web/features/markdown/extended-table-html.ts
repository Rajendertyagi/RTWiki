import { types } from 'micromark-extension-extended-table'
import type { Handle, HtmlExtension, Token } from 'micromark-util-types'

/** Column alignments, exactly the values `micromark-extension-gfm-table` infers. */
type TableAlign = 'center' | 'left' | 'none' | 'right'

/** What a buffered cell's marker token said, if it said anything. */
type CellMarker = 'colspan' | 'rowspan' | undefined

/** One source cell, as buffered between its enter and exit handlers. */
interface BufferedCell {
  /** Already-compiled inline HTML of the cell (empty for a pure marker cell). */
  html: string
  /** Set by the marker handlers; `undefined` for an ordinary cell. */
  marker: CellMarker
  /** True for a `tableHeader` cell, false for a `tableData` cell. */
  header: boolean
}

/** One source row: its buffered cells, and whether it sat inside `tableHead`. */
interface BufferedRow {
  cells: BufferedCell[]
  header: boolean
}

/** A cell after grid placement, with its final spans. */
interface PlacedCell {
  html: string
  header: boolean
  align: TableAlign
  colspan: number
  rowspan: number
  row: number
  col: number
}

/** A row after grid placement: placed cells, plus the padding cells gfm-table adds. */
interface AssembledRow {
  cells: PlacedCell[]
  padding: PlacedCell[]
  header: boolean
}

/**
 * Augment compile data, as `heading-id-inline-rule.ts` does.
 *
 * `tableAlign` is gfm-table's own key, declared here because this module now
 * writes it: gfm-table's `codeTextData` exit handler (which this extension
 * deliberately does not replace — see below) reads it to unescape `\|` inside
 * cells, so the key and its lifetime must match gfm-table's exactly. The
 * `rtExtendedTable*` keys are this module's whole-table buffer state.
 * `setData`/`getData` accept only keys of this interface, so both sets must
 * be declared here or the handlers do not typecheck.
 *
 * `TokenTypeMap` is augmented for the same reason: gfm-table's token names
 * are not declared there (its package ships untyped JS handlers), and
 * `Handles` accepts only keys of that map, so the table handlers below
 * would not typecheck without these entries. The marker token names are
 * already declared by the syntax package's own types and are not repeated
 * here.
 */
declare module 'micromark-util-types' {
  interface TokenTypeMap {
    table: 'table'
    tableBody: 'tableBody'
    tableData: 'tableData'
    tableHead: 'tableHead'
    tableHeader: 'tableHeader'
    tableRow: 'tableRow'
  }

  interface CompileData {
    /** gfm-table's alignment array for the table being compiled. */
    tableAlign?: TableAlign[] | undefined
    /** Rows buffered for the table currently being compiled. */
    rtExtendedTableRows?: BufferedRow[] | undefined
    /** Cells buffered for the row currently being compiled. */
    rtExtendedTableCurrentRow?: BufferedCell[] | undefined
    /** Marker recorded for the cell currently being compiled. */
    rtExtendedTableCurrentMarker?: CellMarker | undefined
    /** True between `tableHead` enter and exit. */
    rtExtendedTableInHead?: boolean | undefined
    /** True once a `tableHead` was seen in the current table. */
    rtExtendedTableHasHead?: boolean | undefined
    /** True once a `tableBody` was seen in the current table. */
    rtExtendedTableHasBody?: boolean | undefined
  }
}

/**
 * The alignment attribute per column alignment — gfm-table's map, replicated
 * exactly (`micromark-extension-gfm-table/lib/html.js`), so a plain table
 * renders byte-identically to the handler this extension replaces.
 */
const ALIGNMENT_ATTR: Record<TableAlign, string> = {
  none: '',
  left: ' align="left"',
  right: ' align="right"',
  center: ' align="center"'
}

/**
 * Extended tables: `>` / `^` cell markers → `colspan` / `rowspan`, as a
 * hand-rolled micromark HTML extension over the pinned syntax package
 * `micromark-extension-extended-table@2.0.3`.
 *
 * ## Why the package's HTML half is not used
 *
 * The package's README states it does not generate colspan/rowspan HTML by
 * itself: its `extendedTableHtml` merely writes the marker characters back
 * as raw text, and its events are meant for `mdast-util-extended-table`.
 * RTWiki's pipeline is micromark-compile (source → HTML string), with no
 * mdast stage, so registering the package HTML could only ever reproduce
 * the literal `>` / `^`. Only the syntax half is adopted (pinned exactly);
 * the HTML assembly below is ours. Measured against the pinned source:
 * `extendedTable` is a plain extension object (uncalled) with text
 * constructs on `^` (94) and `>` (62) that fire only at cell start, and a
 * `resolveAll` that re-types the marker as ordinary data when the cell
 * contains anything else — so a marker cell with other content
 * (`> text`) never reaches these handlers and renders as literal text.
 *
 * ## Semantics (Markdown Preview Enhanced extended-table syntax)
 *
 * - A cell whose entire content is `>` merges to the right: the next
 *   placed cell in the same row gets `colspan` grown by one per
 *   consecutive marker, and the marker cell emits nothing. This is the
 *   direction both reference implementations use — crossnote's
 *   `extended-table-syntax.ts` ("merge to right") and
 *   `mdast-util-extended-table` (`tableCellColspanWithRight`) — so
 *   documents port between them and RTWiki unchanged.
 * - A cell whose entire content is `^` merges into the cell above in the
 *   same column: that cell's `rowspan` grows by one and the marker cell
 *   emits nothing. This follows crossnote, including in the first body
 *   row (merging into the header cell); `mdast-util-extended-table`
 *   diverges there, literalizing a first-body-row `^`, and this module
 *   deliberately does not copy that guard.
 *
 * ## Why the whole table is buffered
 *
 * Both markers mutate a cell that a streaming serializer has already
 * emitted or closed: `^` widens a cell in a previous row, already closed;
 * `>` widens the next cell in its row, whose `rowspan` a later `^` can
 * still grow after its opening tag was written. gfm-table's handlers
 * stream tags as tokens arrive and cannot edit them retroactively. So
 * this extension buffers the whole
 * table — each cell's compiled HTML is captured with `buffer()`/`resume()`
 * (the heading-id serialiser's precedent), rows are collected in compile
 * data, and the grid is assembled and emitted at `exit.table`, the first
 * point where every span is final. Tables cannot nest (cell content is
 * inline text), so single-level compile-data state is safe — the same
 * assumption gfm-table's own `tableAlign`/`tableColumn` state makes.
 *
 * ## Registration order is load-bearing
 *
 * This extension must be registered **after** `gfmHtml()`. micromark's
 * `combineHtmlExtensions` assigns handlers in order (`left[type] =
 * right[type]`), so a later extension's handler for a token+phase replaces
 * an earlier one. Ours therefore replaces gfm-table's
 * `table`/`tableHead`/`tableBody`/`tableRow`/`tableData`/`tableHeader`
 * handlers, and replicates the behaviour they provided: the alignment map
 * above, short-row padding with empty `<td>` cells, and dropping overflow
 * cells beyond the delimiter row's column count. One gfm-table handler is
 * deliberately **not** replaced: `codeTextData`, which unescapes `\|` in
 * table cells. It keeps working because `enter.table` below still stores
 * the alignment array under gfm-table's `tableAlign` key for exactly the
 * lifetime gfm-table used.
 *
 * ## Grid placement, and the decisions it forced
 *
 * Rows are placed top-to-bottom, cells left-to-right, skipping slots
 * already occupied by a rowspan from above. A `>` marker occupies its own
 * column slot and is held pending: the next placed cell in the same row
 * takes the pending markers' slots as its leftmost columns, so its
 * `colspan` is one plus the pending count and its alignment is that of
 * its leftmost covered column. A `^` marker places no cell and does not
 * consume pending `>` markers. `^` increments the rowspan of the cell
 * occupying the slot above in the same column — which may be a colspan
 * extension of a cell originating further left, so a 2×2 block is written
 * with two `^` markers and the second one finds its target already
 * covering its row and does not increment again. When `^` extends a cell
 * with `colspan > 1`, every column of that cell is marked occupied in the
 * new row, because HTML gives the cell the whole rectangle; a following
 * ordinary cell therefore shifts right past it.
 *
 * Orphan markers degrade to ordinary empty cells in their own column,
 * rather than literal text or a dropped slot: a `>` with no following
 * placed cell in its row (a trailing marker, or a row of only markers)
 * and a `^` in the first row (no cell above) each emit an empty cell, so
 * the grid keeps its column count and following cells stay under their
 * headers. The marker character is swallowed, exactly as a valid
 * marker's is; the empty slot is the visible residue. Interleaving `>`
 * and `^` markers before a placed cell is pathological author input with
 * no upstream-defined meaning; it does not crash and loses no source
 * cell beyond these orphan/overflow rules.
 *
 * Overflow cells (source cells beyond the delimiter row's column count)
 * are dropped, replicating gfm-table's body-row behaviour. In the header
 * row overflow is unreachable: the parser only forms a table when the
 * header cell count equals the delimiter count (measured), so a header
 * `>`/`^` always lands inside the grid. Short rows are padded with empty
 * `<td>` cells — always `<td>`, even in the header row, replicating
 * gfm-table's `exit.tableRow` (header padding is likewise unreachable for
 * the reason above) — one per visual column not covered by a placed cell
 * or a span, carrying that column's alignment.
 *
 * ## Sanitiser
 *
 * No sanitiser change is needed: `colspan`, `rowspan` and `align` all
 * survive DOMPurify's html profile on `td`/`th` (measured, and asserted by
 * test), so `MARKDOWN_SANITIZE_OPTIONS` is untouched. Raw HTML from the
 * source never reaches this extension as markup — micromark escapes it —
 * so a hand-written `<td colspan="2" onclick=…>` stays visible text.
 */
export function extendedTableHtml(): HtmlExtension {
  const onEnterTable: Handle = function (token) {
    const align = (token as Token & { _align?: TableAlign[] | undefined })._align ?? []
    this.setData('tableAlign', align)
    this.setData('rtExtendedTableRows', [])
    this.setData('rtExtendedTableCurrentRow', undefined)
    this.setData('rtExtendedTableCurrentMarker', undefined)
    this.setData('rtExtendedTableInHead', false)
    this.setData('rtExtendedTableHasHead', false)
    this.setData('rtExtendedTableHasBody', false)
    // Buffer the whole table instead of tagging `<table>` here (gfm-table
    // tags at enter). The `lineEndingIfNeeded()` gfm-table calls before
    // `<table>` is made at exit instead, against the outer buffer — which
    // has not moved while the table was buffered, so the newline decision
    // is the same one gfm-table would have made at enter.
    this.buffer()
  }

  const onEnterTableHead: Handle = function () {
    this.setData('rtExtendedTableInHead', true)
    this.setData('rtExtendedTableHasHead', true)
  }

  const onExitTableHead: Handle = function () {
    this.setData('rtExtendedTableInHead', false)
  }

  const onEnterTableBody: Handle = function () {
    this.setData('rtExtendedTableHasBody', true)
  }

  const onEnterTableRow: Handle = function () {
    this.setData('rtExtendedTableCurrentRow', [])
  }

  const onExitTableRow: Handle = function () {
    const rows = this.getData('rtExtendedTableRows') ?? []
    rows.push({
      cells: this.getData('rtExtendedTableCurrentRow') ?? [],
      header: this.getData('rtExtendedTableInHead') ?? false
    })
    this.setData('rtExtendedTableRows', rows)
    this.setData('rtExtendedTableCurrentRow', undefined)
  }

  const onEnterTableData: Handle = function () {
    this.buffer()
    this.setData('rtExtendedTableCurrentMarker', undefined)
  }

  const onEnterTableHeader: Handle = function () {
    this.buffer()
    this.setData('rtExtendedTableCurrentMarker', undefined)
  }

  const onExitTableData: Handle = function () {
    const html = this.resume()
    const row = this.getData('rtExtendedTableCurrentRow') ?? []
    row.push({ html, marker: this.getData('rtExtendedTableCurrentMarker'), header: false })
    this.setData('rtExtendedTableCurrentRow', row)
  }

  const onExitTableHeader: Handle = function () {
    const html = this.resume()
    const row = this.getData('rtExtendedTableCurrentRow') ?? []
    row.push({ html, marker: this.getData('rtExtendedTableCurrentMarker'), header: true })
    this.setData('rtExtendedTableCurrentRow', row)
  }

  // The marker handlers record the flag and emit nothing. The package's own
  // HTML writes the marker character back as text; here the character must
  // never reach the output — the cell it came from either merges (and is
  // dropped at assembly) or degrades to an empty cell. A marker token with
  // other content never reaches these handlers at all: the syntax package's
  // `resolveAll` re-types it as `data`, so the cell renders normally.
  const onEnterColspanMarker: Handle = function () {
    this.setData('rtExtendedTableCurrentMarker', 'colspan')
  }

  const onEnterRowspanMarker: Handle = function () {
    this.setData('rtExtendedTableCurrentMarker', 'rowspan')
  }

  const onExitTable: Handle = function () {
    // Discard the buffered inner HTML: the table is re-emitted from the
    // buffered cells below, with final spans. Resuming first restores the
    // outer buffer, so the emission's `lineEndingIfNeeded()` calls judge
    // the same preceding output gfm-table's enter handler would have.
    this.resume()
    const align = this.getData('tableAlign') ?? []
    const rows = this.getData('rtExtendedTableRows') ?? []
    const hasHead = this.getData('rtExtendedTableHasHead') ?? false
    const hasBody = this.getData('rtExtendedTableHasBody') ?? false
    // Clear exactly what gfm-table's exit clears, plus this module's state.
    this.setData('tableAlign', undefined)
    this.setData('slurpAllLineEndings', undefined)
    this.setData('rtExtendedTableRows', undefined)
    this.setData('rtExtendedTableCurrentRow', undefined)
    this.setData('rtExtendedTableCurrentMarker', undefined)
    this.setData('rtExtendedTableInHead', undefined)
    this.setData('rtExtendedTableHasHead', undefined)
    this.setData('rtExtendedTableHasBody', undefined)

    const assembled = assembleRows(align, rows)
    const headRows = assembled.filter((row) => row.header)
    const bodyRows = assembled.filter((row) => !row.header)

    this.lineEndingIfNeeded()
    this.tag('<table>')
    if (hasHead) {
      this.lineEndingIfNeeded()
      this.tag('<thead>')
      for (const row of headRows) {
        emitRow(this, row)
      }
      this.lineEndingIfNeeded()
      this.tag('</thead>')
    }
    if (hasBody) {
      // gfm-table's `enter.tableBody` has no `lineEndingIfNeeded()` — its
      // newline before `<tbody>` comes from a line-ending token between the
      // head and body, which whole-table buffering discards. The call here
      // reproduces that newline (and its CRLF form) explicitly.
      this.lineEndingIfNeeded()
      this.tag('<tbody>')
      for (const row of bodyRows) {
        emitRow(this, row)
      }
      this.lineEndingIfNeeded()
      this.tag('</tbody>')
    }
    this.lineEndingIfNeeded()
    this.tag('</table>')
  }

  return {
    enter: {
      table: onEnterTable,
      tableHead: onEnterTableHead,
      tableBody: onEnterTableBody,
      tableRow: onEnterTableRow,
      tableData: onEnterTableData,
      tableHeader: onEnterTableHeader,
      [types.extendedTableCellColspanMarker]: onEnterColspanMarker,
      [types.extendedTableCellRowspanMarker]: onEnterRowspanMarker
    },
    exit: {
      table: onExitTable,
      tableHead: onExitTableHead,
      tableRow: onExitTableRow,
      tableData: onExitTableData,
      tableHeader: onExitTableHeader
    }
  }
}

/**
 * Emits one assembled row the way gfm-table's streaming handlers did:
 * `lineEndingIfNeeded()` before `<tr>`, before each cell tag and before
 * `</tr>`, no line ending before a cell's close tag. Cell content is
 * already-compiled HTML, written with `raw` (encoding it again would
 * double-escape the cell's inline markup); the tags go through `tag`, as
 * gfm-table's do. Padding cells are always `<td>` (see the module doc).
 */
function emitRow(
  context: {
    lineEndingIfNeeded: () => undefined
    tag: (value: string) => undefined
    raw: (value: string) => undefined
  },
  row: AssembledRow
): void {
  context.lineEndingIfNeeded()
  context.tag('<tr>')
  for (const cell of row.cells) {
    const tagName = cell.header ? 'th' : 'td'
    context.lineEndingIfNeeded()
    context.tag(`<${tagName}${ALIGNMENT_ATTR[cell.align]}${spanAttrs(cell)}>`)
    context.raw(cell.html)
    context.tag(`</${tagName}>`)
  }
  for (const cell of row.padding) {
    context.lineEndingIfNeeded()
    context.tag(`<td${ALIGNMENT_ATTR[cell.align]}></td>`)
  }
  context.lineEndingIfNeeded()
  context.tag('</tr>')
}

/** ` colspan="n"` / ` rowspan="n"`, each only when greater than one. */
function spanAttrs(cell: PlacedCell): string {
  const colspan = cell.colspan > 1 ? ` colspan="${cell.colspan}"` : ''
  const rowspan = cell.rowspan > 1 ? ` rowspan="${cell.rowspan}"` : ''
  return `${colspan}${rowspan}`
}

/**
 * Places buffered rows on the grid and resolves every marker into a span.
 * See the module doc for the placement rules and the orphan decisions.
 * Pure: it reads the buffered rows and the alignment array, and returns
 * placed cells with final spans plus each row's padding cells.
 */
function assembleRows(align: TableAlign[], rows: BufferedRow[]): AssembledRow[] {
  const columnCount = align.length
  // occupancy[r][c] is the placed cell covering visual slot (r, c) — by
  // origin, by colspan, or by a rowspan extension of a cell above.
  const occupancy: PlacedCell[][] = []
  const ensureRow = (index: number): PlacedCell[] => {
    while (occupancy.length <= index) {
      occupancy.push([])
    }
    return occupancy[index]
  }

  return rows.map((row, rowIndex) => {
    ensureRow(rowIndex)
    const placed: PlacedCell[] = []
    let cursor = 0
    // `>` markers seen in this row that no placed cell has claimed yet.
    // Each occupies its column slot; the next placed cell takes those
    // slots as its leftmost columns (see the module doc).
    const pendingColspan: { col: number; header: boolean }[] = []

    const placeCell = (html: string, header: boolean, col: number, colspan = 1): PlacedCell => {
      const cell: PlacedCell = {
        html,
        header,
        align: align[col] ?? 'none',
        colspan,
        rowspan: 1,
        row: rowIndex,
        col
      }
      for (let c = col; c < col + colspan; c++) {
        if (!ensureRow(rowIndex)[c]) {
          ensureRow(rowIndex)[c] = cell
        }
      }
      placed.push(cell)
      return cell
    }

    for (const source of row.cells) {
      if (source.marker === 'rowspan') {
        const col = cursor
        if (col >= columnCount) {
          continue
        }
        const target = rowIndex > 0 ? ensureRow(rowIndex - 1)[col] : undefined
        if (target) {
          // Extend the target to cover this row, unless an earlier `^` in
          // this same row already did (the second `^` of a 2×2 block,
          // whose target spans several columns).
          if (target.row + target.rowspan <= rowIndex) {
            target.rowspan += 1
          }
          for (let c = target.col; c < target.col + target.colspan; c++) {
            ensureRow(rowIndex)[c] = target
          }
        } else {
          // Orphan `^`: no cell above (first row). Degrades to an ordinary
          // empty cell in its own column — see the module doc.
          placeCell(source.html, source.header, col)
        }
        cursor = col + 1
      } else if (source.marker === 'colspan') {
        const col = cursor
        if (col >= columnCount) {
          continue
        }
        if (ensureRow(rowIndex)[col]) {
          // The slot is already covered by a rowspan extended earlier in
          // this row: the marker cell is a covered slot and emits
          // nothing, claiming no pending colspan.
        } else {
          // Hold the marker pending: it occupies this slot, and the next
          // placed cell in the row widens to cover it. If no placed cell
          // follows, the orphan flush after the loop degrades it to an
          // ordinary empty cell in its own column.
          pendingColspan.push({ col, header: source.header })
        }
        cursor = col + 1
      } else {
        // Ordinary cell: skip slots a rowspan from above already covers.
        while (cursor < columnCount && ensureRow(rowIndex)[cursor]) {
          cursor += 1
        }
        if (cursor >= columnCount) {
          continue
        }
        const leftmost = pendingColspan[0]?.col ?? cursor
        const cell = placeCell(source.html, source.header, leftmost, pendingColspan.length + 1)
        // The cell's own source slot is covered even when pending markers
        // were not contiguous with it (a `^` intervened — pathological
        // input, see the module doc).
        ensureRow(rowIndex)[cursor] = cell
        pendingColspan.length = 0
        cursor += 1
      }
    }

    // Orphan `>` markers: no placed cell followed them in this row, so
    // each degrades to an ordinary empty cell in its own column (unless
    // a rowspan extended earlier in the row already covers the slot).
    for (const pending of pendingColspan) {
      if (!ensureRow(rowIndex)[pending.col]) {
        placeCell('', pending.header, pending.col)
      }
    }

    // Pad the visual columns no placed cell or span covers, in column
    // order, each with its own column's alignment — gfm-table's
    // `exit.tableRow` padding, accounting for spans.
    const padding: PlacedCell[] = []
    for (let col = 0; col < columnCount; col++) {
      if (!ensureRow(rowIndex)[col]) {
        padding.push({
          html: '',
          header: false,
          align: align[col] ?? 'none',
          colspan: 1,
          rowspan: 1,
          row: rowIndex,
          col
        })
      }
    }
    return { cells: placed, padding, header: row.header }
  })
}
