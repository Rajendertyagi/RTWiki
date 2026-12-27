//! Static SPA serving (Phase 4 task 6) — port of
//! `src/server/static.ts` plus the pre-paint theme bootstrap from
//! `src/server/theme/bootstrap.ts` (with `web/theme/{css-variables,
//! tokens,theme-definition}.ts` and the `LAYOUT`/`MOTION`/`Z_INDEX`
//! values from `web/config/index.ts` it depends on).
//!
//! Behaviour, exactly as Bun:
//! - `/api*` and `/health` pass through (here: the router `notFound`
//!   body, since those routes are matched before this fallback);
//! - malformed percent-encoding → `400 {"error":"Bad request","code":"invalid_request"}`;
//! - path traversal outside the frontend root →
//!   `403 {"error":"Forbidden","code":"forbidden"}`;
//! - existing files served byte-exact with the Bun content-type map
//!   and `public, max-age=31536000, immutable` caching;
//! - `.html` files (and the SPA fallback document) get the
//!   per-request preview nonce injected as
//!   `<meta name="rtwiki-preview-nonce">` before `</head>`, then the
//!   nonced pre-paint theme `<script>` + inline `<style>` before
//!   `</head>`, with `Cache-Control: no-store` so a cached body can
//!   never be paired with another response's nonce;
//! - a missing path with a file extension → `404 {"error":"Not found","code":"not_found"}`;
//! - a missing extensionless path falls back to `index.html`, or
//!   `notFound` when there is no index (missing dist dir);
//! - `/render-compiler-worker.js` carries the narrow
//!   `wasm-unsafe-eval` CSP on every outcome (`app.ts:382-385`).

mod serving;
mod theme;
mod theme_css;
mod theme_variables;

pub use serving::serve_static;

#[cfg(test)]
mod tests;
