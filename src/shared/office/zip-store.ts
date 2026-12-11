/**
 * Store-only ZIP writer shared by the blank Office generator and test
 * fixtures. No compression, no extra fields, fixed 1980-01-01 timestamps —
 * output is byte-for-byte deterministic for identical input.
 */

export interface ZipStoreFile {
  name: string
  data: Uint8Array | string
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

/** Store-only ZIP: local headers, central directory, EOCD. No compression. */
export function zipStoreFiles(files: ReadonlyArray<ZipStoreFile>): Uint8Array<ArrayBuffer> {
  const encoder = new TextEncoder()
  const entries: ZipEntry[] = []
  const chunks: Uint8Array[] = []
  let offset = 0

  for (const file of files) {
    const nameBytes = encoder.encode(file.name)
    const data = typeof file.data === 'string' ? encoder.encode(file.data) : file.data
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
    entries.push({ name: file.name, data, crc, offset })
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
  end.setUint16(16, centralStart, true)
  chunks.push(new Uint8Array(end.buffer))

  const out = new Uint8Array(offset + 22)
  let pos = 0
  for (const chunk of chunks) {
    out.set(chunk, pos)
    pos += chunk.byteLength
  }
  return out
}
