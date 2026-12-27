/**
 * Stable machine-readable API error codes mirrored from Rust
 * (`src-tauri/src/core/error.rs` `ApiErrorCode`) and pinned by
 * `src-tauri/tests/fixtures/error-catalog.json`.
 */
export const API_ERROR_CODES = [
  'forbidden',
  'not_found',
  'method_not_allowed',
  'invalid_request',
  'unsupported_media_type',
  'payload_too_large',
  'rate_limited',
  'version_conflict',
  'recovery_data_expired',
  'internal_error',
  'service_unavailable',
  'confirmation_required',
  'too_large',
  'wrong_media_type',
  'no_file',
  'empty',
  'unsupported_type',
  'svg_not_supported',
  'too_many_pixels',
  'extract_failed',
  'legacy_office',
  'password_protected',
  'unsupported_source',
  'invalid_field',
  'text_too_long',
  'conversion_failed',
  'parent_not_found',
  'bytes_unavailable',
  'legacy_view_only',
  'internal',
] as const;

export type ApiErrorCode = (typeof API_ERROR_CODES)[number];

/** Standard JSON error envelope returned by non-exempt API routes. */
export interface ApiErrorEnvelope {
  error: string;
  code: ApiErrorCode;
}

const API_ERROR_CODE_SET: ReadonlySet<string> = new Set(API_ERROR_CODES);

export function isApiErrorCode(value: unknown): value is ApiErrorCode {
  return typeof value === 'string' && API_ERROR_CODE_SET.has(value);
}
