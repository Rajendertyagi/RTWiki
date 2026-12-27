import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import {
  CLIENT_ERROR_EVENTS,
  CLIENT_ERROR_PAGE_TYPES,
  ClientErrorSchema
} from '../src/shared/schemas/client-error.js'
import {
  DEBUG_EVENT_CATEGORIES,
  DEBUG_EVENT_NAMES,
  DEBUG_SOURCE_FIELDS,
  DebugEventBatchSchema
} from '../src/shared/schemas/debug-events.js'

interface ParityVector {
  name: string
  accept: boolean
  payload: unknown
}

interface DiagnosticsParityFixture {
  clientErrorEvents: string[]
  clientErrorPageTypes: string[]
  debugEventCategories: string[]
  debugSourceFields: string[]
  debugEventNames: Record<string, string[]>
  clientErrorVectors: ParityVector[]
  debugEventBatchVectors: ParityVector[]
}

const fixturePath = resolve(import.meta.dir, '../src-tauri/tests/fixtures/diagnostics-parity.json')
const fixture = JSON.parse(readFileSync(fixturePath, 'utf8')) as DiagnosticsParityFixture

describe('diagnostics Rust-Zod parity fixture', () => {
  test('matches client error and debug event allowlists', () => {
    expect([...CLIENT_ERROR_EVENTS] as string[]).toEqual(fixture.clientErrorEvents)
    expect([...CLIENT_ERROR_PAGE_TYPES] as string[]).toEqual(fixture.clientErrorPageTypes)
    expect([...DEBUG_EVENT_CATEGORIES] as string[]).toEqual(fixture.debugEventCategories)
    expect([...DEBUG_SOURCE_FIELDS] as string[]).toEqual(fixture.debugSourceFields)
    expect(DEBUG_EVENT_NAMES as Record<string, readonly string[]>).toEqual(fixture.debugEventNames)
  })

  test('ClientErrorSchema matches shared accept/reject vectors', () => {
    for (const vector of fixture.clientErrorVectors) {
      const parsed = ClientErrorSchema.safeParse(vector.payload)
      expect(parsed.success, vector.name).toBe(vector.accept)
    }
  })

  test('DebugEventBatchSchema matches shared accept/reject vectors', () => {
    for (const vector of fixture.debugEventBatchVectors) {
      const parsed = DebugEventBatchSchema.safeParse(vector.payload)
      expect(parsed.success, vector.name).toBe(vector.accept)
    }
  })
})
