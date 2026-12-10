import type { PageType } from '../../shared/contracts/pages.js'
import type { ImportIntent, ImportSourceKind } from '../../shared/schemas/import.js'
import type { NoteColor, NoteIcon } from '../../shared/schemas/note-identity.js'
import type { DocumentResourceLimits } from '../attachments/document-detect.js'
import type { Logger } from '../logging/index.js'

/** The only import source the ingest core accepts. */
export type { ImportSourceKind }

/** A file handed to the ingest core. Bytes are already in memory. */
export interface IngestFileInput {
  /** Must be `'file'`; paste and API sources are rejected before bytes are read. */
  readonly sourceKind: ImportSourceKind
  /** The original bytes. Stored verbatim, including for signature-less files (D1-A). */
  readonly bytes: Uint8Array
  /** Browser-reported media type. A hint for signature-less formats only. */
  readonly reportedType?: string | null
  /** Original file name, used for the page title and provenance snapshot. */
  readonly originalName: string
  /**
   * Explicit page title. When omitted, derived from `originalName` by the shared
   * policy so the HTTP layer and any direct caller agree on the default.
   */
  readonly title?: string
  /** Optional parent for the created page. Validated inside the write transaction. */
  readonly parentId?: string | null
  /** False for attachment-only ingest; true also creates a page and provenance. */
  readonly createPage: boolean
  /**
   * Typed intent from the HTTP layer (Phase 2). When absent, the core derives
   * `convert`/`attach` from `createPage` so old direct callers are unchanged.
   */
  readonly intent?: ImportIntent
  /** Explicit page-type override for `convert`; the routing registry supplies the default. */
  readonly targetType?: PageType
  /** Optional per-page identity carried onto a converted page. */
  readonly icon?: NoteIcon | null
  /** Optional per-page identity colour carried onto a converted page. */
  readonly color?: NoteColor | null
  /**
   * Pre-converted canonical page content supplied by the client. Used for
   * targets that require browser-side conversion (e.g. Markdown → BlockNote JSON
   * for a `rich` target). When present, the server validates it against the
   * target type's parser instead of generating content itself.
   */
  readonly content?: string
  /**
   * When present, an `attach` ingest also adds the stored attachment's reference
   * to this existing page through the versioned (compare-and-swap) save path.
   * No provenance row is written for this action.
   */
  readonly attachToPage?: {
    readonly pageId: string
    readonly expectedVersion: number
  }
  /**
   * Set by the HTTP import routes so routing defaults (notably image → attach)
   * apply even when the caller omitted `intent`. Direct core callers keep the
   * historical `createPage` semantics.
   */
  readonly applyRoutingDefaults?: boolean
}

/** Things the user should know that did not stop the import. */
export interface IngestWarning {
  readonly code:
    | 'images_not_imported'
    | 'document_size_warning'
    | 'empty_extraction'
    | 'parts_not_read'
    | 'html_scripts_disabled'
    | 'lossy_conversion'
    | 'extension_mismatch'
    | 'csv/truncated'
    | 'csv/parse_fallback'
  readonly message: string
}

/** Why an import was refused. */
export type IngestRejectionReason =
  | 'no_file'
  | 'empty'
  | 'unsupported_type'
  | 'svg_not_supported'
  | 'too_many_pixels'
  | 'extract_failed'
  | 'legacy_office'
  | 'password_protected'
  | 'unsupported_source'
  | 'invalid_field'
  | 'text_too_long'
  | 'conversion_failed'
  | 'parent_not_found'
  | 'version_conflict'

/** The outcome of an ingest. Failure is a value, never a thrown error. */
export type IngestResult =
  | {
      readonly ok: true
      readonly attachmentId: string
      readonly pageId: string | null
      readonly mimeType: string
      readonly byteSize: number
      readonly warnings: readonly IngestWarning[]
    }
  | IngestFailure

/** The shared failure shape of every ingest stage. */
export interface IngestFailure {
  readonly ok: false
  readonly reason: IngestRejectionReason
  readonly status: 400 | 404 | 409 | 413 | 415 | 422
  readonly message: string
}

/**
 * A fully prepared, not-yet-committed import. Detection and conversion have
 * already run; every value the write transaction needs is present, including
 * the original bytes. Nothing here touches the database, so a preview can build
 * one without creating a page, attachment, provenance row or search row.
 *
 * IDs are allocated during preparation (not during commit) so provenance can
 * reference the exact page id inside the same transaction, exactly as the
 * original single-file ingest did.
 */
export interface PreparedImport {
  /** The primary attachment: the uploaded file's verbatim bytes. */
  readonly attachment: {
    readonly id: string
    readonly mimeType: string
    readonly byteSize: number
    readonly kind: 'image' | 'document' | 'media'
    readonly extractedText: string | null
    readonly originalName: string
    readonly checksum: string
    readonly data: Uint8Array
  }
  /** The page to create, or null for an attachment-only ingest. */
  readonly page: {
    readonly id: string
    readonly title: string
    readonly pageType: PageType
    readonly content: string
    readonly parentId: string | null
    readonly icon: NoteIcon | null
    readonly color: NoteColor | null
  } | null
  /** Existing page to attach to via the versioned save path, when requested. */
  readonly attachToPage?: {
    readonly pageId: string
    readonly expectedVersion: number
  }
  /** Detected format MIME, surfaced in the preview so the UI can explain the route. */
  readonly detectedFormat?: string
  /** Effective intent, echoed in the preview and revalidated at confirm. */
  readonly intent?: ImportIntent
  /**
   * The Markdown representation produced during conversion, when available.
   * Exposed in previews so the browser can convert it to BlockNote JSON for a
   * `rich` target before confirm. Not persisted.
   */
  readonly markdown?: string | null
  /** Images extracted from a document, stored under the ids the Markdown uses. */
  readonly images: readonly {
    readonly id: string
    readonly mimeType: string
    readonly byteSize: number
    readonly originalName: string
    readonly checksum: string
    readonly data: Uint8Array
  }[]
  /** The provenance snapshot, present exactly when a page is created. */
  readonly provenance: {
    readonly id: string
    readonly sourceKind: 'file'
    readonly originalName: string
    readonly byteSize: number
    readonly checksum: string
    readonly mimeType: string
  } | null
  readonly warnings: readonly IngestWarning[]
  readonly mimeType: string
  readonly byteSize: number
}

/** `prepareImport` either yields a descriptor or a structured refusal. */
export type PrepareResult = ({ readonly ok: true } & PreparedImport) | IngestFailure

/** One committed item, reported by the multi-page confirm path. */
export interface CommittedImport {
  readonly pageId: string | null
  readonly attachmentId: string
  readonly mimeType: string
  readonly byteSize: number
  readonly warnings: readonly IngestWarning[]
}

/** `commitPreparedImports` commits every prepared item or none of them. */
export type CommitResult =
  | { readonly ok: true; readonly committed: readonly CommittedImport[] }
  | IngestFailure

/** Explicit dependencies. No hidden globals, per the development standards. */
export interface IngestDependencies {
  readonly logger: Logger
  /** Advisory document-size threshold. Defaults to the shared constant. */
  readonly documentSizeWarningBytes?: number
  /** Resource ceilings for a document parse. Defaults to the production limits. */
  readonly limits?: Readonly<DocumentResourceLimits>
  /** Pixel ceiling for an image. Defaults to the shared constant. */
  readonly maxImagePixels?: number
}
