import { RENDER_BRIDGE_VERSION, RENDER_MAX_PAYLOAD_BYTES } from '@rtwiki/shared/constants'
import { z } from 'zod'
import { CHANNEL_ID_PATTERN } from '../html/preview-messages.js'

/**
 * Contract for messages crossing the Render Note bridge.
 *
 * The isolated frame runs on an opaque origin, so `targetOrigin="*"` is
 * unavoidable in both directions. Safety therefore rests on independent checks
 * performed on EACH side before a message is acted upon:
 *   1. source identity (`event.source === iframe.contentWindow` in the host,
 *      `event.source === parent` in the frame),
 *   2. this strict schema (unknown fields rejected), version and type allowlist,
 *   3. exact per-instance channel equality.
 *
 * Messages failing any check are silently ignored — attacker-controlled content
 * is never logged or surfaced. No app token, database handle, filesystem path
 * or arbitrary request function is representable in any message here.
 */

/** Frame -> host message types. */
export const RENDER_FRAME_MESSAGE_TYPES = [
  'rtwiki-render-ready',
  'rtwiki-render-error',
  'rtwiki-render-request',
  'rtwiki-render-heartbeat'
] as const

/** Host -> frame message types. */
export const RENDER_HOST_MESSAGE_TYPES = ['rtwiki-render-response', 'rtwiki-render-stop'] as const

/** The only operations a Render Note may ask the host to perform. */
export const RENDER_REQUEST_OPS = ['readNote', 'createNote', 'showMessage'] as const
export type RenderRequestOp = (typeof RENDER_REQUEST_OPS)[number]

/** Bounded machine tokens, never free text from the frame. */
export const RENDER_ERROR_OPS = [
  'render',
  'bad-component',
  'parent-dom',
  'fetch',
  'popup',
  'runtime',
  'promise',
  'anchor-navigation',
  'form-submission',
  'compile',
  'unknown'
] as const

const VersionLiteral = z.literal(RENDER_BRIDGE_VERSION)
const ChannelField = z.string().regex(CHANNEL_ID_PATTERN)
const RequestIdField = z.string().regex(/^[0-9a-f]{16}$/)

/** A bounded record of primitives — no functions, objects or arrays cross. */
const BoundedPayloadSchema = z
  .record(z.string(), z.union([z.string().max(2000), z.number(), z.boolean()]))
  .refine(
    (value) =>
      new TextEncoder().encode(JSON.stringify(value)).byteLength <= RENDER_MAX_PAYLOAD_BYTES,
    {
      message: 'Render Note bridge payload is too large'
    }
  )

export const RenderFrameMessageSchema = z.strictObject({
  v: VersionLiteral,
  channel: ChannelField,
  type: z.enum(RENDER_FRAME_MESSAGE_TYPES),
  ok: z.boolean().optional(),
  op: z.string().max(64).optional(),
  name: z.string().max(120).optional(),
  requestId: RequestIdField.optional(),
  payload: BoundedPayloadSchema.optional()
})

export type RenderFrameMessage = z.infer<typeof RenderFrameMessageSchema>

export const RenderHostMessageSchema = z.strictObject({
  v: VersionLiteral,
  channel: ChannelField,
  type: z.enum(RENDER_HOST_MESSAGE_TYPES),
  requestId: RequestIdField.optional(),
  ok: z.boolean().optional(),
  value: z.unknown().optional()
})

export type RenderHostMessage = z.infer<typeof RenderHostMessageSchema>

export function isValidRenderFrameMessage(data: unknown): data is RenderFrameMessage {
  return RenderFrameMessageSchema.safeParse(data).success
}

export function isValidRenderHostMessage(data: unknown): data is RenderHostMessage {
  return RenderHostMessageSchema.safeParse(data).success
}

/** True when an op is one of the three allowlisted bridge actions. */
export function isRenderRequestOp(value: string): value is RenderRequestOp {
  return (RENDER_REQUEST_OPS as readonly string[]).includes(value)
}
