import { HTML_BRIDGE_REQUEST_TIMEOUT_MS, RENDER_CHANNEL_BYTES } from '@rtwiki/shared/constants'
import { LAYOUT } from '../../config/index.js'
import { DIAGRAM_RUNTIME_SOURCE } from './diagram-runtime-source.js'
import { CHANNEL_ID_PATTERN } from './preview-messages.js'

/**
 * Secure preview-document builder.
 *
 * Assembles the `srcdoc` payload for the sandboxed preview iframe:
 *
 * - The Content-Security-Policy meta is emitted BEFORE any user content and
 *   enforces the Phase 4A directive set. The script nonce is the parent
 *   document's per-response nonce (authorized Option A): srcdoc frames
 *   inherit the parent CSP, so both policies must allow the same scripts.
 * - Only the JavaScript pane is executable, via a nonce'd script element.
 *   No eval, no new Function, no unsafe-eval, no script unsafe-inline.
 * - Closing `</script` / `</style` sequences in user content are escaped
 *   case-insensitively so authored text can never terminate its container
 *   early or inject markup into the document skeleton.
 */

export interface PreviewDocumentInput {
  /** Normalized HTML (see normalize-html.ts) — never the raw stored source. */
  normalizedHead: string
  normalizedBody: string
  css: string
  javascript: string
  /**
   * Whether the page's JavaScript pane is allowed to execute. When false the
   * user script element is omitted entirely; the bootstrap (our own code,
   * required for navigation defense and status reporting) always runs.
   */
  jsEnabled: boolean
  /** Per-response parent CSP nonce (base64). */
  nonce: string
  /** Per-preview channel ID (32 hex chars). */
  channelId: string
  /**
   * Resolved document-canvas colour for the active theme, e.g. `#242424`.
   *
   * The sandboxed document has no same-origin access and cannot observe the
   * app's theme, so the shell resolves the colour and states it here. Anything
   * that is not recognisably a colour is discarded.
   */
  documentBackground?: string
  /**
   * Resolved default text colour for the active theme, e.g. `#cccccc`.
   *
   * Stated for the same reason as the background. A page that brings no CSS of
   * its own would otherwise inherit the browser's black text, which is
   * unreadable once the background follows a dark theme.
   */
  documentColor?: string
}

function escapeHtmlAttribute(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/**
 * Accepts only values that are recognisably a single CSS colour: a hex triplet
 * or quad, an rgb/rgba/hsl/hsla function, or an oklch/oklab function. The value
 * is interpolated into a CSS declaration inside a sandboxed document, so this
 * is an allowlist - there is no escaping path, because a rejected value simply
 * falls back to the transparent default.
 *
 * Oklab-based functions are first-class here rather than an afterthought: the
 * palette is authored in Oklab, so a hex-only allowlist would silently discard
 * the resolved canvas colour and leave the preview backgroundless.
 */
function isPlainCssColor(value: string | undefined): value is string {
  if (!value) return false
  return /^(#[0-9a-fA-F]{3,8}|rgba?\([\d.\s,%/]+\)|hsla?\([\d.\s,%/deg]+\)|(?:oklch|oklab)a?\([\d.\s,%/deg]+\))$/.test(
    value
  )
}

/**
 * Escapes closing-sequence breakouts inside <style> content, preserving the
 * authored tag casing.
 */
export function escapeStyleContent(css: string): string {
  return css.replace(/<\/(style)/gi, (_match, tag: string) => `<\\/${tag}`)
}

/**
 * Escapes closing-sequence breakouts inside <script> content, preserving the
 * authored tag casing. `<\/script` is semantically identical to `</script`
 * inside JavaScript strings and regexes, so user code behavior is preserved.
 */
export function escapeScriptContent(js: string): string {
  return js.replace(/<\/(script)/gi, (_match, tag: string) => `<\\/${tag}`)
}

/**
 * The child policy is stricter than the inherited parent policy; multiple
 * CSPs intersect, so effective enforcement is at least this strict.
 * img-src stays data:-only for Phase 4A (no blob:, per owner decision).
 */
export function buildPreviewCsp(nonce: string): string {
  return [
    "default-src 'none'",
    `script-src 'nonce-${nonce}'`,
    "script-src-attr 'none'",
    "style-src 'unsafe-inline'",
    'img-src data:',
    "connect-src 'none'",
    "font-src 'none'",
    "media-src 'none'",
    "object-src 'none'",
    "frame-src 'none'",
    "worker-src 'none'",
    "base-uri 'none'",
    "form-action 'none'"
  ].join('; ')
}

/**
 * In-frame bootstrap: defense-in-depth navigation/form prevention plus
 * sanitized error reporting to the parent through the approved channel.
 * Injected as a literal with only the channel ID substituted (validated
 * hex), so it can introduce no injection surface of its own.
 */
const BOOTSTRAP_SCRIPT = [
  '(function () {',
  "  'use strict';",
  "  var CHANNEL = '__CHANNEL_ID__';",
  '  function post(message) {',
  "    try { parent.postMessage(message, '*'); } catch (e) { /* opaque-origin messaging is best-effort */ }",
  '  }',
  '  // In-memory storage compatibility layer.',
  '  //',
  '  // The opaque-origin sandbox has no real storage: merely reading',
  '  // window.localStorage throws a SecurityError, which kills an authored',
  '  // script on its first line. These stand-ins keep the ordinary Storage',
  '  // API working for the lifetime of the preview document, backed by a',
  '  // plain object. Nothing is persisted and nothing reaches the host: the',
  '  // values reset whenever the preview reloads. sessionStorage uses a',
  '  // separate instance, as in a real browser.',
  '  function memoryStorage() {',
  '    var data = Object.create(null);',
  '    var keys = [];',
  '    return {',
  '      get length() { return keys.length; },',
  '      key: function (index) {',
  '        return index >= 0 && index < keys.length ? keys[index] : null;',
  '      },',
  '      getItem: function (key) {',
  '        var k = String(key);',
  '        return Object.prototype.hasOwnProperty.call(data, k) ? data[k] : null;',
  '      },',
  '      setItem: function (key, value) {',
  '        var k = String(key);',
  '        if (!Object.prototype.hasOwnProperty.call(data, k)) keys.push(k);',
  '        data[k] = String(value);',
  '      },',
  '      removeItem: function (key) {',
  '        var k = String(key);',
  '        if (!Object.prototype.hasOwnProperty.call(data, k)) return;',
  '        delete data[k];',
  '        keys = keys.filter(function (existing) { return existing !== k; });',
  '      },',
  '      clear: function () {',
  '        data = Object.create(null);',
  '        keys = [];',
  '      }',
  '    };',
  '  }',
  '  function installStorage(name) {',
  '    try { void window[name]; return; } catch (e) { /* opaque origin: no real storage */ }',
  '    try {',
  '      Object.defineProperty(window, name, { value: memoryStorage(), configurable: true });',
  '    } catch (e) { /* best effort; the script still runs without storage */ }',
  '  }',
  "  installStorage('localStorage');",
  "  installStorage('sessionStorage');",
  '  function installBridge() {',
  '    var pending = Object.create(null);',
  '    function randomId() {',
  '      var bytes = new Uint8Array(8);',
  '      crypto.getRandomValues(bytes);',
  '      var out = "";',
  '      for (var i = 0; i < bytes.length; i++) out += bytes[i].toString(16).padStart(2, "0");',
  '      return out;',
  '    }',
  '    window.addEventListener("message", function (event) {',
  '      if (event.source !== parent) return;',
  '      var data = event.data;',
  '      if (!data || data.type !== "rtwiki-bridge-response" || data.channel !== CHANNEL || !data.requestId) return;',
  '      var entry = pending[data.requestId];',
  '      if (!entry) return;',
  '      delete pending[data.requestId];',
  '      clearTimeout(entry.timer);',
  '      if (data.ok) entry.resolve(data.value);',
  '      else entry.reject(new Error(typeof data.code === "string" ? data.code : "The request failed."));',
  '    });',
  '    function call(op, args) {',
  '      return new Promise(function (resolve, reject) {',
  '        var requestId = randomId();',
  '        var timer = setTimeout(function () {',
  '          delete pending[requestId];',
  '          reject(new Error("The request timed out."));',
  '        }, __BRIDGE_TIMEOUT_MS__);',
  '        pending[requestId] = { resolve: resolve, reject: reject, timer: timer };',
  '        parent.postMessage({ v: 1, channel: CHANNEL, type: "rtwiki-bridge-request",',
  '          requestId: requestId, op: op, args: args || {} }, "*");',
  '      });',
  '    }',
  '    window.rtwiki = {',
  '      readNote: function (id) { return call("readNote", { id: String(id) }); },',
  '      listPages: function () { return call("listPages", {}); },',
  '      showMessage: function (message) { return call("showMessage", { message: String(message).slice(0, 2000) }); }',
  '    };',
  '  }',
  '  __BRIDGE_INSTALL__',
  "  window.addEventListener('error', function (event) {",
  "    post({ type: 'rtwiki-preview-error', channel: CHANNEL, operation: 'runtime',",
  "      errorName: (event.error && event.error.name) || 'Error' });",
  '  });',
  "  window.addEventListener('unhandledrejection', function (event) {",
  '    var reason = event.reason;',
  "    post({ type: 'rtwiki-preview-error', channel: CHANNEL, operation: 'promise',",
  "      errorName: (reason && reason.name) || 'Error' });",
  '  });',
  "  document.addEventListener('click', function (event) {",
  '    var target = event.target;',
  "    var anchor = target && target.closest ? target.closest('a') : null;",
  '    if (anchor) {',
  '      event.preventDefault();',
  "      post({ type: 'rtwiki-preview-error', channel: CHANNEL, operation: 'anchor-navigation' });",
  '    }',
  '  }, true);',
  "  document.addEventListener('submit', function (event) {",
  '    event.preventDefault();',
  "    post({ type: 'rtwiki-preview-error', channel: CHANNEL, operation: 'form-submission' });",
  '  }, true);',
  "  post({ type: 'rtwiki-preview-ready', channel: CHANNEL });",
  '})();'
].join('\n')

/** The in-frame bootstrap with its per-preview channel substituted. */
export function buildBootstrapScript(
  channelId: string,
  options: { bridge?: boolean } = {}
): string {
  const bootstrap = BOOTSTRAP_SCRIPT.replace('__CHANNEL_ID__', channelId)
    .replace('__BRIDGE_TIMEOUT_MS__', String(HTML_BRIDGE_REQUEST_TIMEOUT_MS))
    .replace('__BRIDGE_INSTALL__', options.bridge ? 'installBridge();' : '')
  // Diagram hydration (E5, ADR-041) rides in the same nonce'd/inline script
  // element: appended after the bootstrap IIFE so its storage shim and
  // defenses install first. Escaped exactly like authored JS so a
  // `</script` sequence in the bundle can never terminate the element.
  return `${bootstrap}\n${escapeScriptContent(DIAGRAM_RUNTIME_SOURCE)}`
}

export class PreviewBuildError extends Error {}

/**
 * Per-preview channel ID: 16 cryptographically random bytes, hex-encoded.
 * Lives in this pure module so tests and non-DOM consumers never need to
 * import the React component graph.
 */
export function generateChannelId(): string {
  const bytes = new Uint8Array(RENDER_CHANNEL_BYTES)
  crypto.getRandomValues(bytes)
  let id = ''
  for (const byte of bytes) {
    id += byte.toString(16).padStart(2, '0')
  }
  return id
}

/**
 * The scrollbar rules for the sandboxed preview document.
 *
 * ## Why the preview needs its own copy
 *
 * Evidence, not assumption: the iframe element (`.frame` in
 * `html-preview.module.css`) is `flex: 1` with no `overflow`, and its comment
 * records that the sandboxed document scrolls *inside* the frame. So the scroll
 * container for a previewed page is the `srcdoc` document, not any element in the
 * application tree.
 *
 * That has two consequences. A Mantine `ScrollArea` cannot reach it — the component
 * lives in the parent document and the frame is a separate one — and neither can
 * `.rtwiki-scroll` from `customization.css`, because custom properties and
 * stylesheets do not cross an iframe boundary.
 *
 * ## Why it is a copy rather than the shared class
 *
 * This string cannot read the application's tokens, and it should not try: it is
 * injected into a document whose background and text colour are the *page
 * author's*, chosen at runtime. So the geometry comes from `LAYOUT.scrollbar.size`,
 * which is the same number the application's own scrollbars use, and the thumb is
 * mixed from `currentColor` rather than from a literal grey.
 *
 * `currentColor` is what makes this work without knowing the theme: the thumb takes
 * the document's own text colour at low alpha, so it is dark on a light preview and
 * light on a dark one. A hardcoded grey would be invisible against one of them, and
 * `prefers-color-scheme` inside the frame follows the OS, not RTWiki's own theme
 * toggle, so it could not be trusted either.
 *
 * The standard properties and the vendor pseudo-elements are kept as two separate
 * mechanisms for the same reason as in `customization.css`: a Chromium browser that
 * sees a non-`auto` `scrollbar-width` ignores `::-webkit-scrollbar` entirely, so
 * declaring both without resetting the standard property would silently leave the
 * browser's own thick bar in place.
 */
function previewScrollbarCss(): string {
  const size = LAYOUT.scrollbar.size
  const radius = size / 2
  return [
    'html {',
    '  scrollbar-width: auto;',
    '  scrollbar-color: color-mix(in srgb, currentColor 32%, transparent) transparent;',
    '}',
    'html::-webkit-scrollbar {',
    `  width: ${size}px;`,
    `  height: ${size}px;`,
    '}',
    'html::-webkit-scrollbar-track { background: transparent; }',
    'html::-webkit-scrollbar-thumb {',
    '  background: color-mix(in srgb, currentColor 32%, transparent);',
    `  border-radius: ${radius}px;`,
    '}',
    'html::-webkit-scrollbar-thumb:hover {',
    '  background: color-mix(in srgb, currentColor 48%, transparent);',
    '}'
  ].join('\n')
}

/**
 * Theme canvas CSS for preview documents, shared by the inert srcdoc builder
 * and the authored-document builder so both paint identically.
 *
 * The sandboxed document must not paint the browser's own canvas. Two things
 * force this:
 *
 *  1. A browser gives an iframe document an opaque base background when the
 *     document declares none, and that base background paints *over* the
 *     iframe element's own colour. Leaving it alone put a light rectangle in
 *     the middle of a dark document area.
 *  2. Declaring the document `transparent` is not enough on its own - a
 *     transparent root canvas lets the same base background through from
 *     underneath. The colour therefore has to be stated explicitly.
 *
 * The colour is allowlisted rather than escaped, because it is interpolated
 * into a CSS declaration: a value that is not recognisably a colour is
 * discarded and the document falls back to transparent.
 *
 * Emitted before the page's own head and CSS on purpose: a page is still
 * allowed to choose its own background, and its declaration should win.
 */
export function previewThemeCss(documentBackground?: string, documentColor?: string): string {
  const background = isPlainCssColor(documentBackground) ? documentBackground : 'transparent'
  // The default text colour is optional: with no value the document simply
  // inherits the browser default, which is the correct behaviour for a page
  // that supplies its own colours.
  const color = isPlainCssColor(documentColor) ? `\n  color: ${documentColor};` : ''
  return `html,\nbody {\n  background: ${background};${color}\n}\n${previewScrollbarCss()}`
}

/**
 * Builds the complete srcdoc string. Throws PreviewBuildError on invalid
 * inputs (bad nonce/channel) — callers must render recoverable UI.
 */
export function buildPreviewDocument(input: PreviewDocumentInput): string {
  const { nonce, channelId } = input
  if (!/^[A-Za-z0-9+/=]+$/.test(nonce)) {
    throw new PreviewBuildError('Invalid preview nonce')
  }
  if (!CHANNEL_ID_PATTERN.test(channelId)) {
    throw new PreviewBuildError('Invalid preview channel id')
  }

  const csp = buildPreviewCsp(nonce)
  const bootstrap = buildBootstrapScript(channelId)

  const styleBlock =
    input.css.trim().length > 0 ? `<style>\n${escapeStyleContent(input.css)}\n</style>` : ''

  const transparentCanvasBlock = `<style>\n${previewThemeCss(
    input.documentBackground,
    input.documentColor
  )}\n</style>`

  const scriptBlock =
    input.jsEnabled && input.javascript.trim().length > 0
      ? `<script nonce="${escapeHtmlAttribute(nonce)}">\n${escapeScriptContent(
          input.javascript
        )}\n</script>`
      : ''

  return [
    '<!DOCTYPE html>',
    '<html>',
    '<head>',
    '<meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${escapeHtmlAttribute(csp)}">`,
    transparentCanvasBlock,
    input.normalizedHead,
    styleBlock,
    '</head>',
    '<body>',
    input.normalizedBody,
    `<script nonce="${escapeHtmlAttribute(nonce)}">\n${bootstrap}\n</script>`,
    scriptBlock,
    '</body>',
    '</html>'
  ].join('\n')
}
