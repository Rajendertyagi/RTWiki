/**
 * The audio and video formats RTWiki accepts for File Note preview.
 *
 * Same shape as the image allowlist: policy only, no byte parsing. Detection
 * happens in the Rust backend (`src-tauri/src/documents/detect`) in the one
 * ingest pipeline, and the detected MIME is looked up here. The browser's actual
 * playback capability is checked client-side; this list only decides what RTWiki
 * will store.
 */

export interface AcceptedMediaFormat {
  readonly mime: string
  readonly ext: string
  readonly mediaType: 'audio' | 'video'
}

export const ACCEPTED_MEDIA_FORMATS: readonly AcceptedMediaFormat[] = [
  { mime: 'audio/mpeg', ext: 'mp3', mediaType: 'audio' },
  { mime: 'audio/wav', ext: 'wav', mediaType: 'audio' },
  { mime: 'audio/ogg', ext: 'ogg', mediaType: 'audio' },
  { mime: 'audio/flac', ext: 'flac', mediaType: 'audio' },
  { mime: 'audio/aac', ext: 'aac', mediaType: 'audio' },
  { mime: 'audio/mp4', ext: 'm4a', mediaType: 'audio' },
  { mime: 'audio/webm', ext: 'weba', mediaType: 'audio' },
  { mime: 'video/mp4', ext: 'mp4', mediaType: 'video' },
  { mime: 'video/webm', ext: 'webm', mediaType: 'video' },
  { mime: 'video/ogg', ext: 'ogv', mediaType: 'video' },
  { mime: 'video/quicktime', ext: 'mov', mediaType: 'video' }
]

const ACCEPTED_BY_MIME: ReadonlyMap<string, AcceptedMediaFormat> = new Map(
  ACCEPTED_MEDIA_FORMATS.map((format) => [format.mime, format])
)

export function acceptedMediaFormatFor(
  mime: string | null | undefined
): AcceptedMediaFormat | null {
  if (!mime) return null
  return ACCEPTED_BY_MIME.get(mime.toLowerCase()) ?? null
}
