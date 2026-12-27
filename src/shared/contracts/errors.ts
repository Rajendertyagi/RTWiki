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
  'no_file',
  'invalid_field',
  'service_unavailable',
  'confirmation_required',
] as const;

export type ApiErrorCode = (typeof API_ERROR_CODES)[number];

export interface ApiErrorEnvelope {
  error: string;
  code?: ApiErrorCode | string;
}

const API_ERROR_CODE_SET: ReadonlySet<string> = new Set(API_ERROR_CODES);

export function isApiErrorCode(value: unknown): value is ApiErrorCode {
  return typeof value === 'string' && API_ERROR_CODE_SET.has(value);
}
