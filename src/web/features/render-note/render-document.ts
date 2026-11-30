import { RENDER_BRIDGE_VERSION, RENDER_FRAME_RUNTIME_PATH } from '@rtwiki/shared/constants'
import { generateChannelId } from '../html/preview-document.js'
import { CHANNEL_ID_PATTERN } from '../html/preview-messages.js'

/**
 * Builds the `srcdoc` payload for the isolated Render Note frame.
 *
 * This mirrors `src/web/features/html/preview-document.ts` and the Phase 0
 * iframe proof exactly:
 *
 * - The CSP meta is emitted BEFORE any script. It is stricter than the inherited
 *   app policy, and multiple CSPs intersect, so the frame is at least this strict.
 *   No app-wide directive is added or weakened (no `unsafe-eval`, no
 *   `wasm-unsafe-eval`, no `connect-src` to the app origin).
 * - `sandbox="allow-scripts"` without `allow-same-origin` is set by the host
 *   component, never here; the frame therefore has an opaque origin.
 * - Every script carries the per-build nonce. The runtime is a LOCAL, same-origin
 *   asset loaded with a nonce'd `<script src>`; the compiled user code is a
 *   nonce'd inline classic script. No module imports are evaluated by the frame.
 * - Closing `</script` sequences in user code are escaped so authored text can
 *   never terminate its container early.
 */

export interface RenderDocumentInput {
  /** Per-response parent CSP nonce (base64), reused as the frame nonce. */
  nonce: string
  /** Per-build channel ID (32 hex chars). */
  channelId: string
  /** Adapted, classic-script user code produced by the compiler module. */
  userScript: string
  /** Local runtime path; defaults to the one shared constant. */
  runtimePath?: string
}

export class RenderBuildError extends Error {}

function escapeHtmlAttribute(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/** Escapes closing-sequence breakouts inside `<script>` content. */
export function escapeScriptContent(js: string): string {
  return js.replace(/<\/(script)/gi, (_match, tag: string) => `<\\/${tag}`)
}

/**
 * The exact Phase 0 frame policy. Kept as a pure function so tests can pin the
 * directive set without mounting a React component or a browser.
 */
export function buildRenderCsp(nonce: string): string {
  return [
    "default-src 'none'",
    `script-src 'nonce-${nonce}'`,
    "script-src-attr 'none'",
    "style-src 'unsafe-inline'",
    "connect-src 'none'",
    "img-src 'none'",
    "font-src 'none'",
    "media-src 'none'",
    "object-src 'none'",
    "frame-src 'none'",
    "worker-src 'none'",
    "base-uri 'none'",
    "form-action 'none'"
  ].join('; ')
}

/** Fresh per-build channel. Reuses the one implementation in the HTML preview. */
export function generateRenderChannelId(): string {
  return generateChannelId()
}

/** Builds the complete srcdoc string. Throws RenderBuildError on bad inputs. */
export function buildRenderDocument(input: RenderDocumentInput): string {
  const { nonce, channelId } = input
  if (!/^[A-Za-z0-9+/=]+$/.test(nonce)) {
    throw new RenderBuildError('Invalid render nonce')
  }
  if (!CHANNEL_ID_PATTERN.test(channelId)) {
    throw new RenderBuildError('Invalid render channel id')
  }

  const csp = buildRenderCsp(nonce)
  const nonceAttr = ` nonce="${escapeHtmlAttribute(nonce)}"`
  const runtimePath = input.runtimePath ?? RENDER_FRAME_RUNTIME_PATH
  // The path is a constant owned by the app, never user input. Still escaped so
  // a future caller that supplies a path cannot inject markup.
  const escapedRuntimePath = escapeHtmlAttribute(runtimePath)

  // The config script runs first so the runtime bundle can read the channel and
  // version synchronously. Both are machine tokens, never authored text.
  const configScript = [
    'window.__rtwikiRenderConfig = {',
    `  channel: ${JSON.stringify(channelId)},`,
    `  version: ${RENDER_BRIDGE_VERSION}`,
    '};'
  ].join('\n')

  return [
    '<!DOCTYPE html>',
    '<html>',
    '<head>',
    '<meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${escapeHtmlAttribute(csp)}">`,
    '<style>html,body{margin:0;font-family:system-ui,sans-serif;color-scheme:light dark}</style>',
    '</head>',
    '<body>',
    '<div id="root"></div>',
    `<script${nonceAttr}>\n${configScript}\n</script>`,
    `<script src="${escapedRuntimePath}"${nonceAttr}></script>`,
    `<script${nonceAttr}>\n${escapeScriptContent(input.userScript)}\n</script>`,
    '</body>',
    '</html>'
  ].join('\n')
}
