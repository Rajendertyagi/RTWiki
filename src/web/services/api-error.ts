/** Normalized HTTP/transport failure surfaced by `src/web/services/http.ts`. */
export class ApiError extends Error {
  readonly status?: number
  readonly code: string
  readonly retryable: boolean
  readonly rawBody?: string

  constructor(options: {
    status?: number
    code: string
    message: string
    retryable: boolean
    rawBody?: string
  }) {
    super(options.message)
    this.name = 'ApiError'
    this.status = options.status
    this.code = options.code
    this.retryable = options.retryable
    this.rawBody = options.rawBody
  }
}
