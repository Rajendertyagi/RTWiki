import { HTML_BRIDGE_MAX_PAYLOAD_BYTES, HTML_BRIDGE_VERSION } from '@rtwiki/shared/constants'
import { z } from 'zod'
import { CHANNEL_ID_PATTERN } from './preview-messages.js'

/**
 * Contract for the authored-HTML bridge (ADR-035).
 *
 * The preview frame runs on an opaque origin, so `targetOrigin="*"` is
 * unavoidable in both directions. The handler in `preview-frame.tsx` checks,
 * in order: source identity (`event.source === iframe.contentWindow`), this
 * strict schema (unknown fields rejected), exact per-preview channel equality,
 * and a sliding-window rate limit. Messages failing a check are ignored; a
 * valid request that exceeds the rate limit receives a bounded `rate_limited`
 * error response. Nothing outside the allowlisted operations is
 * representable, and no function, token or database handle crosses.
 *
 * Accepted risk (owner sign-off 2026-12-08): the preview may also make HTTPS
 * requests, so authored HTML is trusted like a local script. See ADR-035.
 */

export const HTML_BRIDGE_REQUEST_OPS = ['readNote', 'listPages', 'showMessage'] as const
export type HtmlBridgeRequestOp = (typeof HTML_BRIDGE_REQUEST_OPS)[number]

const VersionLiteral = z.literal(HTML_BRIDGE_VERSION)
const ChannelField = z.string().regex(CHANNEL_ID_PATTERN)
const RequestIdField = z.string().regex(/^[0-9a-f]{16}$/)
const UuidField = z
  .string()
  .regex(/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i)

/** Bounded primitive record; oversized payloads are refused before use. */
const BoundedArgsSchema = z
  .record(z.string(), z.union([z.string().max(4000), z.number(), z.boolean()]))
  .refine(
    (value) =>
      new TextEncoder().encode(JSON.stringify(value)).byteLength <= HTML_BRIDGE_MAX_PAYLOAD_BYTES,
    { message: 'HTML bridge payload is too large' }
  )

export const HtmlBridgeRequestSchema = z.strictObject({
  v: VersionLiteral,
  channel: ChannelField,
  type: z.literal('rtwiki-bridge-request'),
  requestId: RequestIdField,
  op: z.enum(HTML_BRIDGE_REQUEST_OPS),
  args: BoundedArgsSchema.optional()
})

export type HtmlBridgeRequest = z.infer<typeof HtmlBridgeRequestSchema>

export const HtmlBridgeResponseSchema = z.strictObject({
  v: VersionLiteral,
  channel: ChannelField,
  type: z.literal('rtwiki-bridge-response'),
  requestId: RequestIdField,
  ok: z.boolean(),
  value: z.unknown().optional(),
  code: z
    .string()
    .regex(/^[A-Za-z0-9_-]{1,64}$/)
    .optional()
})

export type HtmlBridgeResponse = z.infer<typeof HtmlBridgeResponseSchema>

export function isValidHtmlBridgeRequest(data: unknown): data is HtmlBridgeRequest {
  return HtmlBridgeRequestSchema.safeParse(data).success
}

export function isValidHtmlBridgeResponse(data: unknown): data is HtmlBridgeResponse {
  return HtmlBridgeResponseSchema.safeParse(data).success
}

const encoder = new TextEncoder()

/**
 * Largest prefix of `value` whose UTF-8 encoding fits `maxBytes`, never
 * splitting a character. Used for the readNote content cap, which is stated
 * in bytes (a JS string slice counts UTF-16 code units and would under-count
 * multi-byte text).
 */
export function capUtf8Bytes(value: string, maxBytes: number): string {
  if (encoder.encode(value).byteLength <= maxBytes) return value
  let lo = 0
  let hi = value.length
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2)
    if (encoder.encode(value.slice(0, mid)).byteLength <= maxBytes) lo = mid
    else hi = mid - 1
  }
  // Do not end on half of a surrogate pair.
  if (lo > 0 && value.charCodeAt(lo - 1) >= 0xd800 && value.charCodeAt(lo - 1) <= 0xdbff) lo -= 1
  return value.slice(0, lo)
}

/** Per-operation argument validation. Returns an error code, or null when valid. */
export function validateBridgeArgs(
  op: HtmlBridgeRequestOp,
  args: Record<string, unknown>
): string | null {
  if (op === 'readNote') {
    return UuidField.safeParse(args.id).success ? null : 'invalid_id'
  }
  if (op === 'showMessage') {
    const message = args.message
    return typeof message === 'string' && message.length > 0 && message.length <= 2000
      ? null
      : 'invalid_message'
  }
  // listPages takes no arguments; extra keys are ignored by the handler.
  return null
}
