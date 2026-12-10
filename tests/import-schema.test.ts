import { describe, expect, it } from 'bun:test'
import { ImportErrorCode } from '../src/shared/schemas/import.js'

describe('ImportErrorCode', () => {
  it('contains every code the server and client share', () => {
    expect(ImportErrorCode).toEqual([
      'wrong_media_type',
      'too_large',
      'forbidden',
      'no_file',
      'empty',
      'unsupported_source',
      'invalid_field',
      'text_too_long',
      'unsupported_type',
      'svg_not_supported',
      'too_many_pixels',
      'extract_failed',
      'legacy_office',
      'password_protected',
      'conversion_failed',
      'parent_not_found',
      'version_conflict',
      'internal'
    ])
  })

  it('is a const tuple usable as a type', () => {
    const code: (typeof ImportErrorCode)[number] = 'conversion_failed'
    expect(code).toBe('conversion_failed')
  })
})
