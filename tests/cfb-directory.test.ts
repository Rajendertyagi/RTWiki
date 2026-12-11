import { describe, expect, it } from 'bun:test'
import { readCfbStreamNames } from '../src/server/attachments/cfb-directory.js'
import {
  classifyCfbContainer,
  DOCUMENT_RESOURCE_LIMITS
} from '../src/server/attachments/document-detect.js'
import { buildCfbFixture } from './utils/office-fixtures.js'

/**
 * The bounded CFB directory reader (Track A2): it names legacy formats from
 * directory stream names and refuses — with `null`, never a partial answer —
 * anything malformed, cyclic, truncated or over its caps.
 */

describe('readCfbStreamNames', () => {
  it('returns exactly the stream names of a minimal CFB', () => {
    const names = readCfbStreamNames(buildCfbFixture())
    expect(names).toEqual(new Set(['WordDocument']))
  })

  it('returns every stream name and excludes the Root Entry storage', () => {
    const names = readCfbStreamNames(
      buildCfbFixture({ streams: ['WordDocument', 'Workbook', 'PowerPoint Document'] })
    )
    expect(names).toEqual(new Set(['WordDocument', 'Workbook', 'PowerPoint Document']))
  })

  it('returns null for truncated input', () => {
    const full = buildCfbFixture()
    expect(readCfbStreamNames(full.subarray(0, 100))).toBeNull()
    // Header intact but the directory sector is cut off.
    expect(readCfbStreamNames(full.subarray(0, 512 + 512))).toBeNull()
  })

  it('returns null for garbage and for a signature-only container', () => {
    expect(readCfbStreamNames(new Uint8Array(2048))).toBeNull()
    const signatureOnly = new Uint8Array(512)
    signatureOnly.set([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1], 0)
    expect(readCfbStreamNames(signatureOnly)).toBeNull()
  })

  it('terminates with null on a cyclic FAT chain', () => {
    expect(readCfbStreamNames(buildCfbFixture({ cyclicDirectoryChain: true }))).toBeNull()
  })

  it('respects the directory-entry cap', () => {
    // 2050 streams + Root Entry exceeds the 2048-entry cap.
    const streams = Array.from({ length: 2050 }, (_, i) => `Stream${i}`)
    expect(readCfbStreamNames(buildCfbFixture({ streams }))).toBeNull()
  })
})

describe('classifyCfbContainer (legacy stream-name mapping)', () => {
  it('maps WordDocument to application/msword', async () => {
    const result = await classifyCfbContainer(buildCfbFixture(), DOCUMENT_RESOURCE_LIMITS)
    expect(result?.outcome).toBe('legacy-document')
    if (result?.outcome === 'legacy-document') {
      expect(result.format.mime).toBe('application/msword')
      expect(result.format.ext).toBe('doc')
    }
  })

  it('maps Workbook and Book to application/vnd.ms-excel', async () => {
    for (const stream of ['Workbook', 'Book']) {
      const result = await classifyCfbContainer(
        buildCfbFixture({ streams: [stream] }),
        DOCUMENT_RESOURCE_LIMITS
      )
      expect(result?.outcome).toBe('legacy-document')
      if (result?.outcome === 'legacy-document') {
        expect(result.format.mime).toBe('application/vnd.ms-excel')
      }
    }
  })

  it('maps PowerPoint Document to application/vnd.ms-powerpoint', async () => {
    const result = await classifyCfbContainer(
      buildCfbFixture({ streams: ['PowerPoint Document'] }),
      DOCUMENT_RESOURCE_LIMITS
    )
    expect(result?.outcome).toBe('legacy-document')
    if (result?.outcome === 'legacy-document') {
      expect(result.format.mime).toBe('application/vnd.ms-powerpoint')
    }
  })

  it('refuses a CFB whose streams name no known legacy format', async () => {
    const result = await classifyCfbContainer(
      buildCfbFixture({ streams: ['SomethingElse'] }),
      DOCUMENT_RESOURCE_LIMITS
    )
    expect(result).toEqual({ outcome: 'legacy_office' })
  })

  it('keeps an encrypted container password-protected, never legacy', async () => {
    const result = await classifyCfbContainer(
      buildCfbFixture({ streams: ['EncryptionInfo', 'EncryptedPackage'] }),
      DOCUMENT_RESOURCE_LIMITS
    )
    expect(result).toEqual({ outcome: 'password_protected' })
  })

  it('returns null for non-CFB bytes', async () => {
    const result = await classifyCfbContainer(
      new TextEncoder().encode('not a container'),
      DOCUMENT_RESOURCE_LIMITS
    )
    expect(result).toBeNull()
  })
})
