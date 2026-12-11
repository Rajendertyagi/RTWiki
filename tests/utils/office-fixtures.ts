import { zipStoreFiles } from '../../src/shared/office/zip-store.js'

/**
 * Synthetic ODF/RTF/TSV fixtures for Track A1, built with the shared
 * store-only ZIP writer — no external tooling. ODF packages put the
 * `mimetype` entry first, uncompressed, as the format requires.
 */

export const ODT_TOKEN = 'SPIKE_TOKEN_ODT'
export const ODS_TOKEN = 'SPIKE_TOKEN_ODS'
export const ODP_TOKEN = 'SPIKE_TOKEN_ODP'
export const RTF_TOKEN = 'SPIKE_TOKEN_RTF'
export const TSV_TOKEN = 'SPIKE_TOKEN_TSV'

const XML_DECLARATION = '<?xml version="1.0" encoding="UTF-8"?>\n'

function manifestXml(mediaType: string): string {
  return (
    `${XML_DECLARATION}<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">` +
    `<manifest:file-entry manifest:full-path="/" manifest:media-type="${mediaType}"/>` +
    '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>' +
    '</manifest:manifest>'
  )
}

function odfPackage(mimetype: string, contentXml: string): Uint8Array {
  return zipStoreFiles([
    { name: 'mimetype', data: mimetype },
    { name: 'content.xml', data: contentXml },
    { name: 'META-INF/manifest.xml', data: manifestXml(mimetype) }
  ])
}

export function buildOdtFixture(): Uint8Array {
  return odfPackage(
    'application/vnd.oasis.opendocument.text',
    `${XML_DECLARATION}<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:text><text:p>${ODT_TOKEN}</text:p></office:text></office:body></office:document-content>`
  )
}

export function buildOdsFixture(): Uint8Array {
  return odfPackage(
    'application/vnd.oasis.opendocument.spreadsheet',
    `${XML_DECLARATION}<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:spreadsheet><table:table table:name="Sheet1"><table:table-row><table:table-cell><text:p>${ODS_TOKEN}</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>`
  )
}

export function buildOdpFixture(): Uint8Array {
  return odfPackage(
    'application/vnd.oasis.opendocument.presentation',
    `${XML_DECLARATION}<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:master-styles><style:master-page xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" style:name="Default"/></office:master-styles><office:body><office:presentation><draw:page draw:name="Page1" draw:master-page="Default"><draw:frame svg:x="1cm" svg:y="1cm" svg:width="10cm" svg:height="5cm"><draw:text-box><text:p>${ODP_TOKEN}</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document-content>`
  )
}

export interface CfbFixtureOptions {
  /** Stream names for the directory (type-2 entries), after the Root Entry. */
  readonly streams?: readonly string[]
  /** Make the directory FAT chain self-referential (cycle test). */
  readonly cyclicDirectoryChain?: boolean
}

/**
 * A synthetic minimal CFB container (Track A2): 512-byte header, FAT
 * sector(s), then directory sector(s) holding a Root Entry storage and the
 * given streams. Stream contents are empty — the fixture proves directory
 * reading and ingest acceptance, never rendering. Sector size is 512 (v3).
 */
export function buildCfbFixture(options: CfbFixtureOptions = {}): Uint8Array {
  const streams = options.streams ?? ['WordDocument']
  const sectorSize = 512
  const entriesPerSector = sectorSize / 128
  const entryNames = ['Root Entry', ...streams]
  const dirSectors = Math.max(1, Math.ceil(entryNames.length / entriesPerSector))
  // FAT sectors come first; each holds sectorSize/4 chain entries.
  const fatEntriesPerSector = sectorSize / 4
  let fatSectors = 1
  while (fatSectors * fatEntriesPerSector < fatSectors + dirSectors) fatSectors++
  const totalSectors = fatSectors + dirSectors

  const bytes = new Uint8Array((totalSectors + 1) * sectorSize)
  const view = new DataView(bytes.buffer)
  const ENDOFCHAIN = 0xfffffffe
  const FREESECT = 0xffffffff
  const FATSECT = 0xfffffffd

  // Header.
  bytes.set([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1], 0)
  view.setUint16(26, 3, true) // major version 3
  view.setUint16(30, 9, true) // sector shift 9 -> 512
  view.setUint16(32, 6, true) // mini sector shift 6 -> 64
  view.setUint32(44, fatSectors, true) // number of FAT sectors
  view.setUint32(48, fatSectors, true) // first directory sector
  view.setUint32(56, 4096, true) // mini stream cutoff
  view.setUint32(60, ENDOFCHAIN, true) // first mini FAT sector
  view.setUint32(68, ENDOFCHAIN, true) // first DIFAT sector
  for (let i = 0; i < 109; i++) {
    view.setUint32(76 + i * 4, i < fatSectors ? i : FREESECT, true)
  }

  // FAT: FAT sectors point at themselves; directory sectors chain in order.
  const fatBase = sectorSize
  for (let i = 0; i < fatEntriesPerSector * fatSectors; i++) {
    view.setUint32(fatBase + i * 4, FREESECT, true)
  }
  for (let i = 0; i < fatSectors; i++) view.setUint32(fatBase + i * 4, FATSECT, true)
  for (let i = 0; i < dirSectors; i++) {
    const sector = fatSectors + i
    const next =
      i + 1 < dirSectors ? sector + 1 : options.cyclicDirectoryChain ? fatSectors : ENDOFCHAIN
    view.setUint32(fatBase + sector * 4, next, true)
  }

  // Directory entries: Root Entry (type 5), then one stream (type 2) each.
  const dirBase = (fatSectors + 1) * sectorSize
  entryNames.forEach((name, index) => {
    const off = dirBase + index * 128
    for (let i = 0; i < name.length; i++) {
      view.setUint16(off + i * 2, name.charCodeAt(i), true)
    }
    view.setUint16(off + 64, (name.length + 1) * 2, true)
    view.setUint8(off + 66, index === 0 ? 5 : 2)
    view.setUint32(off + 116, ENDOFCHAIN, true)
    view.setUint32(off + 120, 0, true)
  })

  return bytes
}

export const RTF_FIXTURE_TEXT = '{\\rtf1\\ansi SPIKE_TOKEN_RTF}'

export const TSV_FIXTURE_TEXT = 'name\tvalue\nSPIKE_TOKEN_TSV\t42\n'
