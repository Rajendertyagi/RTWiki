/**
 * Minimal blank OOXML files (docx/xlsx/pptx) built byte-by-byte (Track B1).
 *
 * Each kind is the smallest part set the format's readers accept: a content
 * types part, the package rels, and the main document part (plus the
 * presentation parts PPTX strictly requires). Parts are stored uncompressed
 * in a deterministic ZIP (fixed 1980-01-01 timestamps, no extra fields), so
 * the same kind always produces identical bytes. No new dependency: the
 * store-only ZIP writer below is the whole implementation.
 */

export type BlankOfficeKind = 'docx' | 'xlsx' | 'pptx'

export const BLANK_OFFICE_MIME: Record<BlankOfficeKind, string> = {
  docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation'
}

/** The display name a freshly created blank carries, per kind. */
export function blankOfficeDisplayName(kind: BlankOfficeKind): string {
  switch (kind) {
    case 'docx':
      return 'Untitled document.docx'
    case 'xlsx':
      return 'Untitled spreadsheet.xlsx'
    case 'pptx':
      return 'Untitled presentation.pptx'
  }
}

const XML_DECLARATION = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'

const RELS_CONTENT_TYPE = 'application/vnd.openxmlformats-package.relationships+xml'

function contentTypesXml(overrides: ReadonlyArray<readonly [string, string]>): string {
  const overrideXml = overrides
    .map(
      ([partName, contentType]) => `<Override PartName="${partName}" ContentType="${contentType}"/>`
    )
    .join('')
  return (
    `${XML_DECLARATION}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">` +
    `<Default Extension="rels" ContentType="${RELS_CONTENT_TYPE}"/>` +
    `<Default Extension="xml" ContentType="application/xml"/>` +
    overrideXml +
    '</Types>'
  )
}

function packageRelsXml(target: string): string {
  return (
    `${XML_DECLARATION}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">` +
    `<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="${target}"/>` +
    '</Relationships>'
  )
}

function relsXml(entries: ReadonlyArray<readonly [string, string, string]>): string {
  const body = entries
    .map(
      ([id, type, target]) =>
        `<Relationship Id="${id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/${type}" Target="${target}"/>`
    )
    .join('')
  return `${XML_DECLARATION}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">${body}</Relationships>`
}

const DOCX_PARTS: ReadonlyArray<readonly [string, string]> = [
  [
    '[Content_Types].xml',
    contentTypesXml([
      [
        '/word/document.xml',
        'application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml'
      ]
    ])
  ],
  ['_rels/.rels', packageRelsXml('word/document.xml')],
  [
    'word/document.xml',
    `${XML_DECLARATION}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/><w:sectPr/></w:body></w:document>`
  ]
]

const XLSX_PARTS: ReadonlyArray<readonly [string, string]> = [
  [
    '[Content_Types].xml',
    contentTypesXml([
      [
        '/xl/workbook.xml',
        'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml'
      ],
      [
        '/xl/worksheets/sheet1.xml',
        'application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml'
      ]
    ])
  ],
  ['_rels/.rels', packageRelsXml('xl/workbook.xml')],
  [
    'xl/workbook.xml',
    `${XML_DECLARATION}<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>`
  ],
  ['xl/_rels/workbook.xml.rels', relsXml([['rId1', 'worksheet', 'worksheets/sheet1.xml']])],
  [
    'xl/worksheets/sheet1.xml',
    `${XML_DECLARATION}<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>`
  ]
]

const PPTX_NS =
  'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"'

const EMPTY_GROUP_SHAPE =
  '<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr></p:nvGrpSpPr>'

const THEME_XML =
  `${XML_DECLARATION}<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Office Theme">` +
  '<a:themeElements>' +
  '<a:clrScheme name="Office">' +
  '<a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1>' +
  '<a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1>' +
  '<a:dk2><a:srgbClr val="44546A"/></a:dk2>' +
  '<a:lt2><a:srgbClr val="E7E6E6"/></a:lt2>' +
  '<a:accent1><a:srgbClr val="4472C4"/></a:accent1>' +
  '<a:accent2><a:srgbClr val="ED7D31"/></a:accent2>' +
  '<a:accent3><a:srgbClr val="A5A5A5"/></a:accent3>' +
  '<a:accent4><a:srgbClr val="FFC000"/></a:accent4>' +
  '<a:accent5><a:srgbClr val="5B9BD5"/></a:accent5>' +
  '<a:accent6><a:srgbClr val="70AD47"/></a:accent6>' +
  '<a:hlink><a:srgbClr val="0563C1"/></a:hlink>' +
  '<a:folHlink><a:srgbClr val="954F72"/></a:folHlink>' +
  '</a:clrScheme>' +
  '<a:fontScheme name="Office">' +
  '<a:majorFont><a:latin typeface="Calibri Light"/></a:majorFont>' +
  '<a:minorFont><a:latin typeface="Calibri"/></a:minorFont>' +
  '</a:fontScheme>' +
  '<a:fmtScheme name="Office">' +
  '<a:fillStyleLst>' +
  '<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>'.repeat(3) +
  '</a:fillStyleLst>' +
  '<a:lnStyleLst>' +
  '<a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>'.repeat(3) +
  '</a:lnStyleLst>' +
  '<a:effectStyleLst>' +
  '<a:effectStyle><a:effectLst/></a:effectStyle>'.repeat(3) +
  '</a:effectStyleLst>' +
  '<a:bgFillStyleLst>' +
  '<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>'.repeat(3) +
  '</a:bgFillStyleLst>' +
  '</a:fmtScheme>' +
  '</a:themeElements></a:theme>'

const PPTX_PARTS: ReadonlyArray<readonly [string, string]> = [
  [
    '[Content_Types].xml',
    contentTypesXml([
      [
        '/ppt/presentation.xml',
        'application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml'
      ],
      [
        '/ppt/slides/slide1.xml',
        'application/vnd.openxmlformats-officedocument.presentationml.slide+xml'
      ],
      [
        '/ppt/slideLayouts/slideLayout1.xml',
        'application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml'
      ],
      [
        '/ppt/slideMasters/slideMaster1.xml',
        'application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml'
      ],
      ['/ppt/theme/theme1.xml', 'application/vnd.openxmlformats-officedocument.theme+xml']
    ])
  ],
  ['_rels/.rels', packageRelsXml('ppt/presentation.xml')],
  [
    'ppt/presentation.xml',
    `${XML_DECLARATION}<p:presentation ${PPTX_NS}>` +
      '<p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst>' +
      '<p:notesMasterIdLst/>' +
      '<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>' +
      '<p:sldSz cx="9144000" cy="6858000" type="screen4x3"/>' +
      '<p:notesSz cx="6858000" cy="9144000"/>' +
      '</p:presentation>'
  ],
  [
    'ppt/_rels/presentation.xml.rels',
    relsXml([
      ['rId1', 'slideMaster', 'slideMasters/slideMaster1.xml'],
      ['rId2', 'slide', 'slides/slide1.xml']
    ])
  ],
  [
    'ppt/slides/slide1.xml',
    `${XML_DECLARATION}<p:sld ${PPTX_NS}><p:cSld><p:spTree>${EMPTY_GROUP_SHAPE}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>`
  ],
  [
    'ppt/slides/_rels/slide1.xml.rels',
    relsXml([['rId1', 'slideLayout', '../slideLayouts/slideLayout1.xml']])
  ],
  [
    'ppt/slideLayouts/slideLayout1.xml',
    `${XML_DECLARATION}<p:sldLayout ${PPTX_NS} type="blank" preserve="1"><p:cSld name="Blank"><p:spTree>${EMPTY_GROUP_SHAPE}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>`
  ],
  [
    'ppt/slideLayouts/_rels/slideLayout1.xml.rels',
    relsXml([['rId1', 'slideMaster', '../slideMasters/slideMaster1.xml']])
  ],
  [
    'ppt/slideMasters/slideMaster1.xml',
    `${XML_DECLARATION}<p:sldMaster ${PPTX_NS}>` +
      `<p:cSld><p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree>${EMPTY_GROUP_SHAPE}</p:spTree></p:cSld>` +
      '<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>' +
      '<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst>' +
      '<p:txStyles><p:titleStyle/><p:bodyStyle/><p:otherStyle/></p:txStyles>' +
      '</p:sldMaster>'
  ],
  [
    'ppt/slideMasters/_rels/slideMaster1.xml.rels',
    relsXml([
      ['rId1', 'slideLayout', '../slideLayouts/slideLayout1.xml'],
      ['rId2', 'theme', '../theme/theme1.xml']
    ])
  ],
  ['ppt/theme/theme1.xml', THEME_XML]
]

const PARTS_BY_KIND: Record<BlankOfficeKind, ReadonlyArray<readonly [string, string]>> = {
  docx: DOCX_PARTS,
  xlsx: XLSX_PARTS,
  pptx: PPTX_PARTS
}

/** CRC-32 (IEEE) table, built once. */
const CRC_TABLE: Uint32Array = (() => {
  const table = new Uint32Array(256)
  for (let n = 0; n < 256; n++) {
    let c = n
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
    table[n] = c >>> 0
  }
  return table
})()

function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff
  for (const byte of bytes) {
    crc = (CRC_TABLE[(crc ^ byte) & 0xff] as number) ^ (crc >>> 8)
  }
  return (crc ^ 0xffffffff) >>> 0
}

/** Fixed DOS timestamp (1980-01-01) so output is byte-for-byte deterministic. */
const DOS_TIME = 0
const DOS_DATE = 0x21

interface ZipEntry {
  name: string
  data: Uint8Array
  crc: number
  offset: number
}

/** Store-only ZIP writer: local headers, central directory, EOCD. No compression. */
function buildStoreZip(parts: ReadonlyArray<readonly [string, string]>): Uint8Array<ArrayBuffer> {
  const encoder = new TextEncoder()
  const entries: ZipEntry[] = []
  const chunks: Uint8Array[] = []
  let offset = 0

  for (const [name, content] of parts) {
    const nameBytes = encoder.encode(name)
    const data = encoder.encode(content)
    const crc = crc32(data)
    const header = new DataView(new ArrayBuffer(30))
    header.setUint32(0, 0x04034b50, true)
    header.setUint16(4, 20, true)
    header.setUint16(6, 0, true)
    header.setUint16(8, 0, true)
    header.setUint16(10, DOS_TIME, true)
    header.setUint16(12, DOS_DATE, true)
    header.setUint32(14, crc, true)
    header.setUint32(18, data.byteLength, true)
    header.setUint32(22, data.byteLength, true)
    header.setUint16(26, nameBytes.byteLength, true)
    header.setUint16(28, 0, true)
    const headerBytes = new Uint8Array(header.buffer)
    chunks.push(headerBytes, nameBytes, data)
    entries.push({ name, data, crc, offset })
    offset += headerBytes.byteLength + nameBytes.byteLength + data.byteLength
  }

  const centralStart = offset
  for (const entry of entries) {
    const nameBytes = encoder.encode(entry.name)
    const central = new DataView(new ArrayBuffer(46))
    central.setUint32(0, 0x02014b50, true)
    central.setUint16(4, 20, true)
    central.setUint16(6, 20, true)
    central.setUint16(8, 0, true)
    central.setUint16(10, 0, true)
    central.setUint16(12, DOS_TIME, true)
    central.setUint16(14, DOS_DATE, true)
    central.setUint32(16, entry.crc, true)
    central.setUint32(20, entry.data.byteLength, true)
    central.setUint32(24, entry.data.byteLength, true)
    central.setUint16(28, nameBytes.byteLength, true)
    central.setUint32(42, entry.offset, true)
    const centralBytes = new Uint8Array(central.buffer)
    chunks.push(centralBytes, nameBytes)
    offset += centralBytes.byteLength + nameBytes.byteLength
  }
  const centralSize = offset - centralStart

  const end = new DataView(new ArrayBuffer(22))
  end.setUint32(0, 0x06054b50, true)
  end.setUint16(8, entries.length, true)
  end.setUint16(10, entries.length, true)
  end.setUint32(12, centralSize, true)
  end.setUint32(16, centralStart, true)
  chunks.push(new Uint8Array(end.buffer))

  const out = new Uint8Array(offset + 22)
  let pos = 0
  for (const chunk of chunks) {
    out.set(chunk, pos)
    pos += chunk.byteLength
  }
  return out
}

/** Builds a minimal blank OOXML file of the given kind, byte-for-byte deterministic. */
export function buildBlankOfficeFile(kind: BlankOfficeKind): Uint8Array<ArrayBuffer> {
  return buildStoreZip(PARTS_BY_KIND[kind])
}
