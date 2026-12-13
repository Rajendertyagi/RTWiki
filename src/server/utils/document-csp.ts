/**
 * Leaf module for the per-response document CSP context key.
 *
 * Both `app.ts` (which applies the override after `secureHeaders`) and
 * `attachments/attachment-routes.ts` (which requests it) need the key.
 * It lives here, importing nothing, so neither module imports the other:
 * `app.ts` mounts the attachment routes, so an import back into `app.ts`
 * from the routes was a cycle.
 */
export const DOCUMENT_CSP_KEY = 'rtwikiDocumentCsp' as const
