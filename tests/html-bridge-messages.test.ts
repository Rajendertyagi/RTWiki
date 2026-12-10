import { describe, expect, it } from 'bun:test'
import {
  capUtf8Bytes,
  HtmlBridgeRequestSchema,
  HtmlBridgeResponseSchema,
  validateBridgeArgs
} from '../src/web/features/html/html-bridge-messages.js'

const CHANNEL = 'a'.repeat(32)
const REQUEST_ID = '0123456789abcdef'
const NOTE_ID = '11111111-1111-4111-8111-111111111111'

function request(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    v: 1,
    channel: CHANNEL,
    type: 'rtwiki-bridge-request',
    requestId: REQUEST_ID,
    op: 'listPages',
    ...overrides
  }
}

describe('authored-HTML bridge message contract', () => {
  it('accepts the three allowlisted operations', () => {
    expect(HtmlBridgeRequestSchema.safeParse(request()).success).toBe(true)
    expect(
      HtmlBridgeRequestSchema.safeParse(request({ op: 'readNote', args: { id: NOTE_ID } })).success
    ).toBe(true)
    expect(
      HtmlBridgeRequestSchema.safeParse(request({ op: 'showMessage', args: { message: 'hi' } }))
        .success
    ).toBe(true)
  })

  it('rejects wrong version, channel, request id or operation', () => {
    expect(HtmlBridgeRequestSchema.safeParse(request({ v: 2 })).success).toBe(false)
    expect(HtmlBridgeRequestSchema.safeParse(request({ channel: 'nope' })).success).toBe(false)
    expect(HtmlBridgeRequestSchema.safeParse(request({ requestId: 'XYZ' })).success).toBe(false)
    expect(HtmlBridgeRequestSchema.safeParse(request({ op: 'deleteNote' })).success).toBe(false)
  })

  it('rejects unknown keys and oversized arguments', () => {
    expect(HtmlBridgeRequestSchema.safeParse(request({ extra: 1 })).success).toBe(false)
    expect(
      HtmlBridgeRequestSchema.safeParse(request({ args: { big: 'x'.repeat(9000) } })).success
    ).toBe(false)
  })

  it('validates per-operation arguments', () => {
    expect(validateBridgeArgs('readNote', { id: NOTE_ID })).toBeNull()
    expect(validateBridgeArgs('readNote', { id: 'not-a-uuid' })).toBe('invalid_id')
    expect(validateBridgeArgs('readNote', {})).toBe('invalid_id')
    expect(validateBridgeArgs('showMessage', { message: 'hi' })).toBeNull()
    expect(validateBridgeArgs('showMessage', { message: '' })).toBe('invalid_message')
    expect(validateBridgeArgs('showMessage', { message: 42 })).toBe('invalid_message')
    expect(validateBridgeArgs('showMessage', { message: 'x'.repeat(2001) })).toBe('invalid_message')
    expect(validateBridgeArgs('listPages', {})).toBeNull()
  })

  it('treats prototype-looking argument keys as ordinary data', () => {
    const args = JSON.parse(
      '{"id":"' + NOTE_ID + '","__proto__":{"polluted":true},"constructor":"x"}'
    ) as Record<string, unknown>
    expect(validateBridgeArgs('readNote', args)).toBeNull()
    expect(({} as Record<string, unknown>).polluted).toBeUndefined()
  })

  it('caps note content by UTF-8 bytes without splitting a character', () => {
    expect(capUtf8Bytes('abc', 10)).toBe('abc')
    expect(capUtf8Bytes('ééé', 4)).toBe('éé') // 2 bytes each
    expect(capUtf8Bytes('😀😀', 5)).toBe('😀') // 4 bytes each, never half a surrogate pair
    expect(new TextEncoder().encode(capUtf8Bytes('a'.repeat(100), 10)).byteLength).toBe(10)
  })

  it('validates the host response shape', () => {
    expect(
      HtmlBridgeResponseSchema.safeParse({
        v: 1,
        channel: CHANNEL,
        type: 'rtwiki-bridge-response',
        requestId: REQUEST_ID,
        ok: true,
        value: { title: 'x' }
      }).success
    ).toBe(true)
    expect(
      HtmlBridgeResponseSchema.safeParse({
        v: 1,
        channel: CHANNEL,
        type: 'rtwiki-bridge-response',
        requestId: REQUEST_ID,
        ok: false,
        code: 'not_found'
      }).success
    ).toBe(true)
    expect(
      HtmlBridgeResponseSchema.safeParse({
        v: 1,
        channel: CHANNEL,
        type: 'rtwiki-bridge-response',
        requestId: REQUEST_ID,
        ok: false,
        code: 'bad code with spaces'
      }).success
    ).toBe(false)
  })
})
