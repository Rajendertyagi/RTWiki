import { PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES } from '@rtwiki/shared/constants'
import { requestRaw, UPLOAD_TIMEOUT_MS } from '../../../services/http.js'

/**
 * The per-kind wording for one attachment upload.
 *
 * The request shape is one shared contract (see {@link postAttachment}); what
 * differs between an image and a document is only what the user is told: the
 * too-large message, the generic failure message, and the table that picks a
 * message from the server's reason code. Each kind keeps its own table in its
 * own module (`image-upload.ts`, `document-upload.ts`) so a reason code one
 * kind can never produce is never mapped on the other's path.
 */
export interface AttachmentUploadMessages {
  /** Thrown before sending when the file exceeds the shared size limit. */
  readonly tooLarge: string
  /** Generic failure: network error, unreadable reply, unmapped refusal. */
  readonly failed: string
  /** Picks the message for a refusal, from the server's reason code. */
  readonly messageForStatus: (status: number, code: string | null) => string
}

/**
 * Posts one file to the one attachment endpoint and resolves with the parsed
 * response payload.
 *
 * The size check is reported locally for a fast, friendly failure; the
 * authoritative limit lives in the shared constants, so the two cannot drift
 * apart. The file's type is deliberately not checked before sending: the
 * browser only knows the declared type, which is the very thing that cannot
 * be trusted, and the server enforces its rules from the file's actual bytes.
 *
 * The response shape is the server's, so it is checked rather than assumed:
 * an unreadable reply, or one carrying no stored URL, throws the caller's
 * generic failure message instead of becoming a broken link in the document.
 */
export async function postAttachment(
  file: File,
  messages: AttachmentUploadMessages
): Promise<unknown> {
  if (file.size > PROVISIONAL_MAX_ATTACHMENT_SIZE_BYTES) {
    throw new Error(messages.tooLarge)
  }

  const body = new FormData()
  // The field name is the server's contract.
  body.append('file', file, file.name)

  let response: Response
  let text: string
  let bodyError: unknown
  try {
    const raw = await requestRaw('/api/attachments', {
      method: 'POST',
      body,
      timeoutMs: UPLOAD_TIMEOUT_MS
    })
    response = raw.response
    text = raw.text
    bodyError = raw.bodyError
  } catch {
    // A network-level failure says nothing about the file, so it gets the same
    // plain message as a rejection rather than a technical one.
    throw new Error(messages.failed)
  }

  let payload: unknown = null
  try {
    payload = text.trim() ? JSON.parse(text) : null
  } catch {
    payload = null
  }

  if (!response.ok) {
    const code =
      typeof payload === 'object' &&
      payload !== null &&
      typeof (payload as { code?: unknown }).code === 'string'
        ? (payload as { code: string }).code
        : null
    throw new Error(messages.messageForStatus(response.status, code))
  }

  if (bodyError !== undefined || !readAttachmentUrl(payload)) throw new Error(messages.failed)
  return payload
}

/**
 * Reads the server's reason code, if it sent one.
 *
 * The body is consumed here so the caller does not read it twice; a body that is
 * absent or unreadable simply yields `null`, which falls back to the status.
 */
export async function readErrorCode(response: Response): Promise<string | null> {
  const payload: unknown = await response.json().catch(() => null)
  if (typeof payload !== 'object' || payload === null) return null
  const code = (payload as { code?: unknown }).code
  return typeof code === 'string' ? code : null
}

/** The stored attachment object inside an upload response, or null. */
export function readAttachment(payload: unknown): {
  url?: unknown
  mimeType?: unknown
  originalName?: unknown
} | null {
  if (typeof payload !== 'object' || payload === null) return null
  const attachment = (payload as { attachment?: unknown }).attachment
  return typeof attachment === 'object' && attachment !== null
    ? (attachment as { url?: unknown; mimeType?: unknown; originalName?: unknown })
    : null
}

/** Pulls the stored URL out of the upload response, or null if it is not there. */
export function readAttachmentUrl(payload: unknown): string | null {
  const attachment = readAttachment(payload)
  if (attachment === null) return null
  const url = attachment.url
  return typeof url === 'string' && url.length > 0 ? url : null
}

// ---- Attachment mutation & BlockNote commit correlation tracker (P2-6 D3/D4) ----

export interface BlockNoteUploadToken {
  readonly tokenId: number
  readonly editorInstanceId: number
  readonly blockId: string | null
  expectedUrl: string | null
  uploadedAtMs: number | null
  readonly baselineBlockIds: Set<string>
  baselineAnonUrlCount: number
}

export interface BlockNoteLikeBlock {
  readonly id?: string
  readonly props?: Record<string, unknown>
  readonly children?: readonly BlockNoteLikeBlock[]
}

export interface BlockNoteLikeEditor {
  readonly document: readonly BlockNoteLikeBlock[]
  getBlock: (id: string) => BlockNoteLikeBlock | undefined
}

export type AttachmentWaitResult =
  | { settled: true }
  | { settled: false; reason: 'attachment-commit-timeout' | 'attachment-upload-timeout' }

export const BLOCKNOTE_COMMIT_GRACE_MS = 1_000

let nextMutationTokenId = 1
const genericMutationTokens = new Set<number>()
const blockNoteUploadTokens = new Map<number, BlockNoteUploadToken>()
const mutationChangeListeners = new Set<() => void>()
const markdownUploadProbes = new Set<() => boolean>()

function notifyMutationChange(): void {
  for (const listener of Array.from(mutationChangeListeners)) listener()
}

export function beginAttachmentMutation(): number {
  const id = nextMutationTokenId
  nextMutationTokenId += 1
  genericMutationTokens.add(id)
  return id
}

export function endAttachmentMutation(tokenId: number): void {
  if (genericMutationTokens.delete(tokenId)) {
    notifyMutationChange()
  }
}

export function registerBlockNoteUploadToken(
  editorInstanceId: number,
  blockId: string | null
): number {
  const tokenId = nextMutationTokenId
  nextMutationTokenId += 1
  blockNoteUploadTokens.set(tokenId, {
    tokenId,
    editorInstanceId,
    blockId,
    expectedUrl: null,
    uploadedAtMs: null,
    baselineBlockIds: new Set<string>(),
    baselineAnonUrlCount: 0
  })
  return tokenId
}

export function markBlockNoteUploadCompleted(
  tokenId: number,
  expectedUrl: string,
  nowMs: number = typeof performance !== 'undefined' ? performance.now() : Date.now(),
  editor?: BlockNoteLikeEditor | null
): void {
  const token = blockNoteUploadTokens.get(tokenId)
  if (!token) return
  token.expectedUrl = expectedUrl
  token.uploadedAtMs = nowMs
  if (token.blockId === null && editor) {
    const existing = collectUrlOccurrences(editor.document, expectedUrl)
    token.baselineBlockIds.clear()
    for (const id of existing.blockIds) token.baselineBlockIds.add(id)
    token.baselineAnonUrlCount = existing.anonCount
  }
  notifyMutationChange()
}

export function releaseBlockNoteUploadToken(tokenId: number): void {
  if (blockNoteUploadTokens.delete(tokenId)) {
    notifyMutationChange()
  }
}

export function releaseBlockNoteEditorTokens(editorInstanceId: number): void {
  let removed = false
  for (const [tokenId, token] of blockNoteUploadTokens) {
    if (token.editorInstanceId === editorInstanceId) {
      blockNoteUploadTokens.delete(tokenId)
      removed = true
    }
  }
  if (removed) notifyMutationChange()
}

function collectUrlOccurrences(
  blocks: readonly BlockNoteLikeBlock[] | undefined,
  expectedUrl: string,
  out: { blockIds: string[]; anonCount: number } = { blockIds: [], anonCount: 0 }
): { blockIds: string[]; anonCount: number } {
  if (!blocks) return out
  for (const block of blocks) {
    if (block.props && block.props.url === expectedUrl) {
      if (typeof block.id === 'string' && block.id.length > 0) {
        out.blockIds.push(block.id)
      } else {
        out.anonCount += 1
      }
    }
    if (block.children) collectUrlOccurrences(block.children, expectedUrl, out)
  }
  return out
}

function claimUrlForNullBlockTokens(
  editorInstanceId: number,
  expectedUrl: string,
  claimedBlockId: string | null
): void {
  for (const other of blockNoteUploadTokens.values()) {
    if (
      other.editorInstanceId === editorInstanceId &&
      other.blockId === null &&
      other.expectedUrl === expectedUrl
    ) {
      if (claimedBlockId !== null) {
        other.baselineBlockIds.add(claimedBlockId)
      } else {
        other.baselineAnonUrlCount += 1
      }
    }
  }
}

/**
 * Called in `RichEditorInner`'s `editor.onChange` immediately AFTER synchronous
 * `notifyEdit(content)`. Releases each pending token for `editorInstanceId`
 * whose upload has completed (`expectedUrl !== null`) iff the target block now
 * carries `expectedUrl`, its placeholder was deleted, or (when `blockId === null`)
 * the document tree gained a new block (distinct block ID or anonymous count
 * above baseline) carrying `expectedUrl`.
 */
export function reconcileBlockNoteEditorChange(
  editorInstanceId: number,
  editor: BlockNoteLikeEditor
): void {
  let changed = false
  const entries = Array.from(blockNoteUploadTokens.entries())
  for (const [tokenId, token] of entries) {
    if (token.editorInstanceId !== editorInstanceId || token.expectedUrl === null) continue
    if (token.blockId === null) continue
    const block = editor.getBlock(token.blockId)
    if (!block || block.props?.url === token.expectedUrl) {
      blockNoteUploadTokens.delete(tokenId)
      if (block?.props?.url === token.expectedUrl) {
        claimUrlForNullBlockTokens(editorInstanceId, token.expectedUrl, token.blockId)
      }
      changed = true
    }
  }
  const occurrencesByUrl = new Map<string, { blockIds: string[]; anonCount: number }>()
  for (const [tokenId, token] of entries) {
    if (token.editorInstanceId !== editorInstanceId || token.expectedUrl === null) continue
    if (token.blockId !== null) continue
    let occ = occurrencesByUrl.get(token.expectedUrl)
    if (!occ) {
      occ = collectUrlOccurrences(editor.document, token.expectedUrl)
      occurrencesByUrl.set(token.expectedUrl, occ)
    }
    const newBlockId = occ.blockIds.find((id) => !token.baselineBlockIds.has(id))
    if (newBlockId !== undefined) {
      blockNoteUploadTokens.delete(tokenId)
      claimUrlForNullBlockTokens(editorInstanceId, token.expectedUrl, newBlockId)
      changed = true
    } else if (occ.anonCount > token.baselineAnonUrlCount) {
      blockNoteUploadTokens.delete(tokenId)
      claimUrlForNullBlockTokens(editorInstanceId, token.expectedUrl, null)
      changed = true
    }
  }
  if (changed) notifyMutationChange()
}

export function hasPendingAttachmentMutations(): boolean {
  return genericMutationTokens.size > 0 || blockNoteUploadTokens.size > 0
}

export function registerMarkdownUploadProbe(probe: () => boolean): () => void {
  markdownUploadProbes.add(probe)
  return () => {
    markdownUploadProbes.delete(probe)
  }
}

export function hasPendingMarkdownUploadWidgets(): boolean {
  for (const probe of markdownUploadProbes) {
    try {
      if (probe()) return true
    } catch {
      // Ignore torn-down view probe errors.
    }
  }
  return false
}

/**
 * Waits for admitted attachment mutations to settle within `remainingMs` (and
 * within `commitGraceMs` from `uploadedAtMs` for BlockNote tokens awaiting
 * `onChange` commit).
 *
 * CRITICAL: Never evicts an unsettled BlockNote token on timeout — elapsed time
 * fails the current flush while preserving tracking until confirmed commit,
 * cancellation/failure, or editor unmount.
 */
export async function waitForPendingAttachmentMutations(
  remainingMs: number,
  commitGraceMs: number = BLOCKNOTE_COMMIT_GRACE_MS
): Promise<AttachmentWaitResult> {
  if (!hasPendingAttachmentMutations()) return { settled: true }
  const nowFn = (): number => (typeof performance !== 'undefined' ? performance.now() : Date.now())
  const deadline = nowFn() + Math.max(0, remainingMs)

  return await new Promise<AttachmentWaitResult>((resolve) => {
    let done = false
    let timer: ReturnType<typeof setTimeout> | null = null

    const finish = (result: AttachmentWaitResult): void => {
      if (done) return
      done = true
      mutationChangeListeners.delete(evaluate)
      if (timer !== null) clearTimeout(timer)
      resolve(result)
    }

    const evaluate = (): void => {
      if (timer !== null) {
        clearTimeout(timer)
        timer = null
      }
      if (!hasPendingAttachmentMutations()) {
        finish({ settled: true })
        return
      }
      const now = nowFn()
      let earliestCommitDeadline = Number.POSITIVE_INFINITY
      for (const token of blockNoteUploadTokens.values()) {
        if (token.expectedUrl !== null && token.uploadedAtMs !== null) {
          const tokenDeadline = token.uploadedAtMs + commitGraceMs
          if (now >= tokenDeadline) {
            finish({ settled: false, reason: 'attachment-commit-timeout' })
            return
          }
          if (tokenDeadline < earliestCommitDeadline) earliestCommitDeadline = tokenDeadline
        }
      }
      if (now >= deadline) {
        const hasUploadedUncommitted = Array.from(blockNoteUploadTokens.values()).some(
          (t) => t.expectedUrl !== null
        )
        finish({
          settled: false,
          reason: hasUploadedUncommitted ? 'attachment-commit-timeout' : 'attachment-upload-timeout'
        })
        return
      }
      const nextWakeMs = Math.max(1, Math.min(deadline, earliestCommitDeadline) - now)
      timer = setTimeout(evaluate, nextWakeMs)
    }

    mutationChangeListeners.add(evaluate)
    evaluate()
  })
}

export function resetAttachmentMutationTrackerForTests(): void {
  genericMutationTokens.clear()
  blockNoteUploadTokens.clear()
  mutationChangeListeners.clear()
  markdownUploadProbes.clear()
}

export function bindBlockNoteCloseQuiescence(
  instanceId: number,
  editor: BlockNoteLikeEditor,
  registerProbe: (key: string, probe: () => boolean) => () => void
): () => void {
  const unregisterProbe = registerProbe(`pm-${instanceId}`, () =>
    Boolean(
      (editor as unknown as { prosemirrorView?: { composing?: boolean } }).prosemirrorView
        ?.composing
    )
  )
  return () => {
    unregisterProbe()
    releaseBlockNoteEditorTokens(instanceId)
  }
}
