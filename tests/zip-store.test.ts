import { describe, expect, it } from 'bun:test'
import { zipStoreFiles } from '../src/shared/office/zip-store.js'

/**
 * The store-only ZIP writer's end-of-central-directory record: the
 * central-directory offset is a 32-bit field. Writing it as 16-bit silently
 * truncated archives over 64 KiB — these tests parse the EOCD back and pin
 * the real offset for both small and large archives.
 */

interface Eocd {
  count: number
  centralSize: number
  centralOffset: number
}

function readEocd(bytes: Uint8Array): Eocd {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const at = bytes.byteLength - 22
  expect(view.getUint32(at, true)).toBe(0x06054b50)
  return {
    count: view.getUint16(at + 10, true),
    centralSize: view.getUint32(at + 12, true),
    centralOffset: view.getUint32(at + 16, true)
  }
}

function centralDirectoryNames(bytes: Uint8Array): string[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const { count, centralOffset } = readEocd(bytes)
  const decoder = new TextDecoder()
  const names: string[] = []
  let pos = centralOffset
  for (let i = 0; i < count; i++) {
    expect(view.getUint32(pos, true)).toBe(0x02014b50)
    const nameLen = view.getUint16(pos + 28, true)
    const extraLen = view.getUint16(pos + 30, true)
    const commentLen = view.getUint16(pos + 32, true)
    names.push(decoder.decode(bytes.slice(pos + 46, pos + 46 + nameLen)))
    pos += 46 + nameLen + extraLen + commentLen
  }
  return names
}

describe('zipStoreFiles', () => {
  it('round-trips a small archive through its central directory', () => {
    const bytes = zipStoreFiles([
      { name: 'a.txt', data: 'hello' },
      { name: 'dir/b.txt', data: 'world' }
    ])
    const eocd = readEocd(bytes)
    expect(eocd.count).toBe(2)
    expect(bytes[eocd.centralOffset]).toBe(0x50) // 'P' of PK\x01\x02
    expect(centralDirectoryNames(bytes)).toEqual(['a.txt', 'dir/b.txt'])
  })

  it('writes the full 32-bit central-directory offset above 64 KiB', () => {
    const data = 'x'.repeat(70_000)
    const bytes = zipStoreFiles([{ name: 'big.txt', data }])
    const eocd = readEocd(bytes)
    // Local header (30) + name (7) + data (70_000) precedes the directory.
    expect(eocd.centralOffset).toBe(30 + 'big.txt'.length + 70_000)
    expect(eocd.centralOffset).toBeGreaterThan(0xffff)
    expect(centralDirectoryNames(bytes)).toEqual(['big.txt'])
  })
})
