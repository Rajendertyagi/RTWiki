import { describe, expect, it } from 'bun:test'
import {
  createEmptyHtmlContent,
  HtmlContentSchema,
  MAX_HTML_BYTES,
  parseHtmlContent,
  serializeHtmlContent
} from '../src/shared/schemas/html-content.js'

function v3Content(overrides: Partial<Record<string, unknown>> = {}): Record<string, unknown> {
  return { version: 3, html: '', jsEnabled: false, ...overrides }
}

describe('canonical HTML-page content schema (clean-break v3)', () => {
  it('accepts a v3 document with either toggle state', () => {
    expect(HtmlContentSchema.safeParse(v3Content()).success).toBe(true)
    expect(
      HtmlContentSchema.safeParse(
        v3Content({ html: '<!DOCTYPE html><p>Hello</p>', jsEnabled: true })
      ).success
    ).toBe(true)
  })

  it('rejects legacy v1 and v2 shapes (clean break, no legacy support)', () => {
    expect(
      HtmlContentSchema.safeParse({ version: 1, html: '', css: '', javascript: '' }).success
    ).toBe(false)
    expect(
      HtmlContentSchema.safeParse({
        version: 2,
        html: '',
        css: '',
        javascript: '',
        jsEnabled: false
      }).success
    ).toBe(false)
  })

  it('rejects css/javascript keys on a v3 document', () => {
    expect(HtmlContentSchema.safeParse(v3Content({ css: 'p{}' })).success).toBe(false)
    expect(HtmlContentSchema.safeParse(v3Content({ javascript: 'x()' })).success).toBe(false)
  })

  it('rejects a wrong or missing version', () => {
    expect(HtmlContentSchema.safeParse(v3Content({ version: 2 })).success).toBe(false)
    expect(HtmlContentSchema.safeParse(v3Content({ version: '3' })).success).toBe(false)
    const { version: _version, ...withoutVersion } = v3Content()
    expect(HtmlContentSchema.safeParse(withoutVersion).success).toBe(false)
  })

  it('requires a boolean jsEnabled flag', () => {
    const { jsEnabled: _flag, ...withoutFlag } = v3Content()
    expect(HtmlContentSchema.safeParse(withoutFlag).success).toBe(false)
    expect(HtmlContentSchema.safeParse(v3Content({ jsEnabled: 'yes' })).success).toBe(false)
    expect(HtmlContentSchema.safeParse(v3Content({ jsEnabled: null })).success).toBe(false)
  })

  it('rejects non-string html and unknown keys', () => {
    expect(HtmlContentSchema.safeParse(v3Content({ html: 123 })).success).toBe(false)
    expect(HtmlContentSchema.safeParse(v3Content({ unexpected: 'x' })).success).toBe(false)
  })

  it('rejects a BlockNote document array (rich format is not HTML content)', () => {
    expect(HtmlContentSchema.safeParse([{ type: 'paragraph' }]).success).toBe(false)
  })

  it('enforces the document byte limit at the exact boundary', () => {
    const atLimit = 'a'.repeat(MAX_HTML_BYTES)
    expect(HtmlContentSchema.safeParse(v3Content({ html: atLimit })).success).toBe(true)
    expect(HtmlContentSchema.safeParse(v3Content({ html: `${atLimit}a` })).success).toBe(false)
  })

  it('counts UTF-8 bytes, not UTF-16 code units', () => {
    // Each U+1F600 emoji encodes as 4 UTF-8 bytes but is 2 UTF-16 code units.
    const emojisAtByteLimit = '\u{1F600}'.repeat(MAX_HTML_BYTES / 4)
    expect(HtmlContentSchema.safeParse(v3Content({ html: emojisAtByteLimit })).success).toBe(true)
    expect(
      HtmlContentSchema.safeParse(v3Content({ html: `${emojisAtByteLimit}\u{1F600}` })).success
    ).toBe(false)
  })
})

describe('HTML-page content serialization helpers (v3)', () => {
  it('creates a complete starter document with JavaScript enabled (ADR-048)', () => {
    const empty = createEmptyHtmlContent()
    expect(empty.version).toBe(3)
    expect(empty.jsEnabled).toBe(true)
    expect(empty.html).toContain('<!DOCTYPE html>')
    expect(empty.html).toContain('<html')
    expect(empty.html).toContain('</html>')
    expect(HtmlContentSchema.safeParse(empty).success).toBe(true)
  })

  it('round-trips a populated v3 document without altering strings', () => {
    const content = {
      version: 3 as const,
      html: '<!DOCTYPE html><html><body><button onclick="go()">Go</button><script>go()</script></body></html>',
      jsEnabled: true
    }
    const parsed = parseHtmlContent(serializeHtmlContent(content))
    expect(parsed.ok).toBe(true)
    if (parsed.ok) {
      // Serialization is lossless — preview transformation is never storage's job.
      expect(parsed.content).toEqual(content)
    }
  })

  it('serializes a toggled flag without disturbing the document', () => {
    const base = createEmptyHtmlContent()
    const enabled = { ...base, jsEnabled: true }
    expect(serializeHtmlContent(enabled)).toContain('"jsEnabled":true')
    const parsed = parseHtmlContent(serializeHtmlContent(enabled))
    expect(parsed.ok).toBe(true)
    if (parsed.ok) {
      expect(parsed.content).toEqual(enabled)
    }
  })

  it('rejects legacy v2 JSON and non-JSON content with a clear error', () => {
    const legacy = parseHtmlContent(
      '{"version":2,"html":"<p>old</p>","css":"","javascript":"","jsEnabled":false}'
    )
    expect(legacy.ok).toBe(false)
    const nonJson = parseHtmlContent('<p>not json</p>')
    expect(nonJson.ok).toBe(false)
    if (!nonJson.ok) {
      expect(nonJson.error).toContain('canonical JSON')
    }
  })

  it('surfaces the first validation issue as the error message', () => {
    const parsed = parseHtmlContent(JSON.stringify(v3Content({ version: 99 })))
    expect(parsed.ok).toBe(false)
    if (!parsed.ok) {
      expect(typeof parsed.error).toBe('string')
      expect(parsed.error.length).toBeGreaterThan(0)
    }
  })
})
