import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { API_ERROR_CODES, isApiErrorCode } from '../src/shared/contracts/errors.js'

const errorCatalogPath = resolve(import.meta.dir, '../src-tauri/tests/fixtures/error-catalog.json')
const rustErrorCatalog = JSON.parse(readFileSync(errorCatalogPath, 'utf8')) as string[]

describe('API_ERROR_CODES parity with Rust error-catalog.json (WP-2-D)', () => {
  test('TypeScript API_ERROR_CODES matches error-catalog.json exactly', () => {
    expect([...API_ERROR_CODES] as string[]).toEqual(rustErrorCatalog)
    expect(new Set(API_ERROR_CODES).size).toBe(API_ERROR_CODES.length)
  })

  test('isApiErrorCode accepts all catalog entries and rejects unknown values', () => {
    for (const code of rustErrorCatalog) {
      expect(isApiErrorCode(code)).toBe(true)
    }
    expect(isApiErrorCode('not_a_real_error_code')).toBe(false)
    expect(isApiErrorCode(null)).toBe(false)
    expect(isApiErrorCode(404)).toBe(false)
  })
})
