//! Cross-cutting HTTP middleware (plan §2.2 `http/middleware/`).
//! Registration order is load-bearing and lives in `http/router.rs`;
//! each module here is the faithful port of one Bun util:
//! `host` ← `utils/request-host.ts`, `origin` ←
//! `utils/request-origin.ts`, `headers` ← `app.ts` secureHeaders /
//! cache gap-filler / nonce / document-CSP, `limits` ←
//! `utils/read-json.ts`.

pub mod headers;
pub mod host;
pub mod limits;
pub mod origin;

pub use headers::{
  api_cache_middleware, document_csp_middleware, nonce_middleware, security_headers_middleware,
  should_fill_api_no_store, with_document_csp, DocumentCsp, PreviewNonce,
  RENDER_COMPILER_WORKER_CSP, SECURITY_HEADERS,
};
pub use host::{host_guard, is_allowed_host, is_loopback_hostname, is_unsafe_method};
pub use limits::{
  declares_json, read_json, read_json_typed, read_json_with_limit, read_json_with_limit_typed,
  JsonBodyError, JsonBodyResult,
};
pub use origin::{is_same_origin, origin_guard, origin_of, request_origin};
