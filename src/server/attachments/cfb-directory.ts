/**
 * Bounded OLE/CFB directory reader (Track A2, ADR-044).
 *
 * Legacy binary Office files (.doc/.xls/.ppt) are Compound File Binary
 * containers. RTWiki stores and previews them view-only, but `officeparser`
 * does not parse legacy CFB, so the only question ingest must answer from the
 * bytes is *which* legacy format this is. That answer lives in the directory
 * stream names (`WordDocument`, `Workbook`, `PowerPoint Document` — the same
 * names office-engine's own CFB classifier uses), so this module reads
 * exactly that and nothing else: no stream bytes are ever extracted.
 *
 * Modelled on officeparser's internal reader
 * (`node_modules/officeparser/dist/crypto/cfb.js`), hardened for hostile
 * input: the header is validated, the DIFAT chain is walked (not only the
 * 109 header entries), FAT and directory chains are followed with visited
 * sets, names are clamped to the 64-byte field, and every table is capped by
 * the file's own sector count. Any malformation — truncation, a cycle, an
 * out-of-range sector, an over-cap directory — returns `null` rather than a
 * partial answer, so the caller refuses the file instead of guessing.
 */

/** The 8-byte signature every CFB file begins with (`D0 CF 11 E0 A1 B1 1A E1`). */
const CFB_SIGNATURE: readonly number[] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]

const ENDOFCHAIN = 0xfffffffe
const FREESECT = 0xffffffff

/** The header occupies the first sector; v3 files have 512-byte sectors. */
const HEADER_BYTES = 512

/** Directory entries are 128 bytes; a real legacy document has a handful. */
const DIRECTORY_ENTRY_BYTES = 128
const MAX_DIRECTORY_ENTRIES = 2048

/** The name field is a fixed 64-byte UTF-16LE buffer. */
const NAME_FIELD_BYTES = 64

/** Directory entry object types ([MS-CFB] 2.6.4): 2 is a stream, 5 the root. */
const ENTRY_TYPE_STREAM = 2
const ENTRY_TYPE_EMPTY = 0

/**
 * The stream names in a CFB container's directory, or `null` when the bytes
 * are not a well-formed CFB container within the bounds above.
 */
export function readCfbStreamNames(bytes: Uint8Array): ReadonlySet<string> | null {
  try {
    return readCfbStreamNamesInner(bytes)
  } catch {
    // A DataView read past the end of a truncated file lands here. Malformed
    // input is an expected outcome, never an exception to propagate.
    return null
  }
}

function readCfbStreamNamesInner(bytes: Uint8Array): Set<string> | null {
  if (bytes.length < HEADER_BYTES) return null
  for (let i = 0; i < CFB_SIGNATURE.length; i++) {
    if (bytes[i] !== CFB_SIGNATURE[i]) return null
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const u16 = (offset: number): number => view.getUint16(offset, true)
  const u32 = (offset: number): number => view.getUint32(offset, true)

  const majorVersion = u16(26)
  if (majorVersion !== 3 && majorVersion !== 4) return null
  const sectorShift = u16(30)
  if (sectorShift !== 9 && sectorShift !== 12) return null
  const sectorSize = 1 << sectorShift

  // A file of N bytes has at most ceil(N/sectorSize) sectors; every chain and
  // table below is bounded by this, so a tiny hostile file cannot grow them
  // without bound.
  const maxSectors = Math.ceil(bytes.length / sectorSize) + 1
  const sectorOffset = (sector: number): number => (sector + 1) * sectorSize
  const sectorInFile = (sector: number): boolean =>
    sector < maxSectors && sectorOffset(sector) + sectorSize <= bytes.length

  // Header sanity: there must be at least one FAT sector (declared, or listed
  // in the header DIFAT), and the directory chain must start somewhere real.
  const declaredFatSectors = u32(44)
  if (declaredFatSectors === 0 && u32(76) === FREESECT) return null
  if (declaredFatSectors > maxSectors) return null
  const firstDirectorySector = u32(48)
  if (firstDirectorySector === ENDOFCHAIN || firstDirectorySector === FREESECT) return null
  if (!sectorInFile(firstDirectorySector)) return null

  // DIFAT: the list of FAT sector locations. The first 109 live in the header
  // (offset 76); the rest chain through DIFAT sectors, each holding
  // sectorSize/4 - 1 locations plus the next DIFAT sector id.
  const difat: number[] = []
  for (let i = 0; i < 109; i++) {
    const sector = u32(76 + i * 4)
    if (sector === FREESECT || sector === ENDOFCHAIN) continue
    if (!sectorInFile(sector)) return null
    difat.push(sector)
  }
  const perDifat = sectorSize / 4 - 1
  const seenDifat = new Set<number>()
  let difatSector = u32(68)
  while (difatSector !== ENDOFCHAIN && difatSector !== FREESECT) {
    if (seenDifat.has(difatSector)) return null
    if (!sectorInFile(difatSector)) return null
    seenDifat.add(difatSector)
    const base = sectorOffset(difatSector)
    for (let i = 0; i < perDifat; i++) {
      const sector = u32(base + i * 4)
      if (sector === FREESECT || sector === ENDOFCHAIN) continue
      if (!sectorInFile(sector)) return null
      difat.push(sector)
      if (difat.length > maxSectors) return null
    }
    difatSector = u32(base + perDifat * 4)
  }

  // FAT: the sector-chain table, concatenated from every FAT sector.
  const fat: number[] = []
  for (const fatSector of difat) {
    const base = sectorOffset(fatSector)
    for (let i = 0; i < sectorSize / 4; i++) {
      fat.push(u32(base + i * 4))
    }
  }

  // Directory: follow the FAT chain from the first directory sector,
  // collecting stream names. A cycle or a chain that runs off the FAT is
  // malformed input, not a partial directory.
  const names = new Set<string>()
  const seenSectors = new Set<number>()
  let entryCount = 0
  let sector = firstDirectorySector
  while (sector !== ENDOFCHAIN && sector !== FREESECT) {
    if (seenSectors.has(sector)) return null
    if (!sectorInFile(sector)) return null
    seenSectors.add(sector)
    const base = sectorOffset(sector)
    for (
      let off = base;
      off + DIRECTORY_ENTRY_BYTES <= base + sectorSize;
      off += DIRECTORY_ENTRY_BYTES
    ) {
      const type = view.getUint8(off + 66)
      if (type === ENTRY_TYPE_EMPTY) continue
      entryCount++
      if (entryCount > MAX_DIRECTORY_ENTRIES) return null
      if (type !== ENTRY_TYPE_STREAM) continue
      // Clamp the declared name length to the 64-byte field so a bogus value
      // cannot read into the next entry.
      const nameLen = Math.min(u16(off + 64), NAME_FIELD_BYTES)
      let name = ''
      for (let i = 0; i + 1 < nameLen; i += 2) {
        const code = u16(off + i)
        if (code === 0) break
        name += String.fromCharCode(code)
      }
      if (name.length > 0) names.add(name)
    }
    const next = fat[sector]
    if (next === undefined) return null
    sector = next
  }
  return names
}
