import { z } from 'zod'

/**
 * Canonical HTML-page content — the single source of truth shared by the
 * frontend and the server. Stored in `pages.content` as the JSON
 * serialization of this schema whenever `page_type` is `html`.
 *
 * v3 (clean break): one complete HTML document plus the per-page JavaScript
 * flag: `{ version: 3, html, jsEnabled }`. The document is the whole page —
 * inline `<style>` and `<script>` live inside it. There is deliberately no
 * legacy shape: v1/v2 three-field documents are rejected, never normalized,
 * because this pre-release app has no stored data to migrate.
 *
 * Rich Note pages are unaffected: they continue to store canonical BlockNote
 * JSON (see ADR-004). This schema exists so both sides validate one format
 * definition; there is deliberately no duplicate frontend/server copy.
 */

export const HTML_CONTENT_VERSION_LATEST = 3 as const

/**
 * Provisional centralized limit (owner-approved 2026-08-22, carried over):
 * 2 MiB for the whole single HTML document — far beyond any study-note
 * document. Counts UTF-8 bytes, not UTF-16 code units, so multi-byte
 * characters cannot smuggle oversized payloads past validation.
 */
export const MAX_HTML_BYTES = 2 * 1024 * 1024

const textEncoder = new TextEncoder()

function utf8ByteLength(value: string): number {
  return textEncoder.encode(value).byteLength
}

function byteBoundedString(maxBytes: number, field: string) {
  return z.string().refine((value) => utf8ByteLength(value) <= maxBytes, {
    message: `${field} exceeds the maximum of ${maxBytes} UTF-8 bytes`
  })
}

/** The one canonical shape. `strictObject` rejects unknown keys. */
export const HtmlContentV3Schema = z.strictObject({
  version: z.literal(HTML_CONTENT_VERSION_LATEST),
  html: byteBoundedString(MAX_HTML_BYTES, 'html'),
  jsEnabled: z.boolean()
})

export const HtmlContentSchema = HtmlContentV3Schema

export type HtmlPageContentV3 = z.infer<typeof HtmlContentV3Schema>
export type HtmlPageContent = HtmlPageContentV3

const EMPTY_HTML_DOCUMENT = [
  '<!DOCTYPE html>',
  '<html lang="en">',
  '<head>',
  '<meta charset="utf-8">',
  '<meta name="viewport" content="width=device-width, initial-scale=1">',
  '<title></title>',
  '</head>',
  '<body>',
  '',
  '</body>',
  '</html>',
  ''
].join('\n')

export function createEmptyHtmlContent(): HtmlPageContentV3 {
  return {
    version: HTML_CONTENT_VERSION_LATEST,
    html: EMPTY_HTML_DOCUMENT,
    // Own-code trust (ADR-048): a page authored in-app runs its scripts by
    // default; `jsEnabled` is the per-note disable switch. Stored values are
    // never rewritten — only new pages start enabled.
    jsEnabled: true
  }
}

export function serializeHtmlContent(content: HtmlPageContentV3): string {
  return JSON.stringify(content)
}

export type ParsedHtmlContent =
  | { ok: true; content: HtmlPageContent }
  | { ok: false; error: string }

/**
 * Parses and validates a stored or submitted content string against the
 * canonical v3 schema. Returns the first issue's message so API errors keep
 * the existing `{ error: string }` response shape.
 */
export function parseHtmlContent(raw: string): ParsedHtmlContent {
  let parsedJson: unknown
  try {
    parsedJson = JSON.parse(raw)
  } catch {
    return { ok: false, error: 'HTML page content must be canonical JSON.' }
  }

  const parsed = HtmlContentSchema.safeParse(parsedJson)
  if (!parsed.success) {
    return {
      ok: false,
      error: parsed.error.issues[0]?.message ?? 'HTML page content is invalid.'
    }
  }
  return { ok: true, content: parsed.data }
}
