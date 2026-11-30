/**
 * Browser-build stub for @napi-rs/canvas.
 *
 * Both pdfjs-dist and emf-converter reference @napi-rs/canvas only in a
 * Node-only fallback branch (when `document`/`OffscreenCanvas` are absent).
 * In a browser that branch is unreachable. The stub exists solely so the
 * bundler does not try to inline a native `.node` binary into the web bundle —
 * the Phase 0 viewer proof measured exactly this failure and this fix.
 *
 * It is aliased in `vite.config.ts`, not imported by application code.
 */
export function createCanvas(): never {
  throw new Error('@napi-rs/canvas is not available in the browser build')
}
