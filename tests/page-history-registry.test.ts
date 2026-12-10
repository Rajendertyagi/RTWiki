import { describe, expect, it } from 'bun:test'
import { PAGE_TYPES } from '../src/shared/schemas/pages.js'
import { knownPageType } from '../src/web/features/page-history/page-history-api.js'

describe('page history registry reuse (B6)', () => {
  it('resolves known page types through the registry', () => {
    for (const type of PAGE_TYPES) {
      expect(knownPageType(type)).toBe(type)
    }
  })

  it('returns null for unknown page types', () => {
    expect(knownPageType('unknown')).toBeNull()
    expect(knownPageType('')).toBeNull()
  })
})
