import type { PageType } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'

export type ConflictActionKind =
  | 'content'
  | 'rename'
  | 'identity'
  | 'convert'
  | 'file-note-revision'

export interface PendingFileNotePayload {
  readonly file: File
  readonly displayName: string
  readonly detectedFormat: string
  readonly expectedVersion?: number
}

export interface ConflictRecord {
  readonly pageId: string
  readonly editorId: string
  readonly actionKind: ConflictActionKind
  readonly offeredVersion: number
  readonly serverVersion: number | null
  readonly localContent: string | null
  readonly pendingTitle?: string
  readonly pendingIdentity?: { icon: NoteIcon | null; color: NoteColor | null }
  readonly pendingConvertTarget?: string
  readonly pendingFileNote?: PendingFileNotePayload
  readonly pageType: PageType
  readonly localRevision: number
  readonly generation: number
  readonly serverMissing: boolean
  readonly dismissed: boolean
  readonly message: string
}

type ConflictListener = () => void

const TRANSPORT_EDITOR_ID = '__transport__'

/** Single source of truth for per-editor conflicts and derived page-level latches. */
const conflicts = new Map<string, ConflictRecord>()
const editorGenerations = new Map<string, number>()
const listeners = new Set<ConflictListener>()

function keyFor(pageId: string, editorId: string): string {
  return `${pageId}:${editorId}`
}

function notifyListeners(): void {
  for (const listener of listeners) {
    try {
      listener()
    } catch {
      // Observer errors must not break conflict state management.
    }
  }
}

export function subscribeConflicts(listener: ConflictListener): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function bumpEditorGeneration(pageId: string, editorId: string): number {
  const key = keyFor(pageId, editorId)
  const next = (editorGenerations.get(key) ?? 0) + 1
  editorGenerations.set(key, next)
  return next
}

export function getEditorGeneration(pageId: string, editorId: string): number {
  return editorGenerations.get(keyFor(pageId, editorId)) ?? 0
}

export function getConflictRecord(pageId: string, editorId: string): ConflictRecord | null {
  return conflicts.get(keyFor(pageId, editorId)) ?? null
}

export function hasAnyConflictForPage(pageId: string, excludeEditorId?: string): boolean {
  for (const record of conflicts.values()) {
    if (record.pageId === pageId && record.editorId !== excludeEditorId) return true
  }
  return false
}

/** Derived page-level latch — no duplicate map outside the conflict registry. */
export function isPageConflicted(pageId: string): boolean {
  return hasAnyConflictForPage(pageId)
}

/** Derived conflicted version for `pageId`, or undefined when unconflicted. */
export function getConflictedVersion(pageId: string): number | undefined {
  for (const record of conflicts.values()) {
    if (record.pageId === pageId) return record.offeredVersion
  }
  return undefined
}

/**
 * Records a transport-level 409 latch in the single conflict registry when no
 * mounted editor has recorded a richer editor-scoped conflict yet.
 */
export function latchTransportConflict(pageId: string, offeredVersion: number): void {
  const transportKey = keyFor(pageId, TRANSPORT_EDITOR_ID)
  if (hasAnyConflictForPage(pageId, TRANSPORT_EDITOR_ID)) return
  conflicts.set(transportKey, {
    pageId,
    editorId: TRANSPORT_EDITOR_ID,
    actionKind: 'content',
    offeredVersion,
    serverVersion: null,
    localContent: null,
    pageType: 'rich',
    localRevision: 0,
    generation: 0,
    serverMissing: false,
    dismissed: false,
    message: 'This page was changed elsewhere, so your changes were not saved.'
  })
  notifyListeners()
}

export function recordConflict(
  input: Omit<ConflictRecord, 'generation' | 'serverMissing' | 'dismissed'> & {
    serverMissing?: boolean
    dismissed?: boolean
  }
): ConflictRecord {
  // Replace any transport-only placeholder with the authoritative editor record.
  conflicts.delete(keyFor(input.pageId, TRANSPORT_EDITOR_ID))
  const key = keyFor(input.pageId, input.editorId)
  const generation = getEditorGeneration(input.pageId, input.editorId)
  const record: ConflictRecord = {
    ...input,
    generation,
    serverMissing: input.serverMissing ?? false,
    dismissed: input.dismissed ?? false
  }
  conflicts.set(key, record)
  notifyListeners()
  return record
}

export function updateConflictRecord(
  pageId: string,
  editorId: string,
  updater: (prev: ConflictRecord) => ConflictRecord
): ConflictRecord | null {
  const key = keyFor(pageId, editorId)
  const prev = conflicts.get(key)
  if (!prev) return null
  const next = updater(prev)
  conflicts.set(key, next)
  notifyListeners()
  return next
}

export function clearEditorConflict(pageId: string, editorId: string): void {
  const removedEditor = conflicts.delete(keyFor(pageId, editorId))
  const removedTransport = conflicts.delete(keyFor(pageId, TRANSPORT_EDITOR_ID))
  if (removedEditor || removedTransport) {
    notifyListeners()
  }
}

export function clearTransportConflict(pageId: string): void {
  if (conflicts.delete(keyFor(pageId, TRANSPORT_EDITOR_ID))) {
    notifyListeners()
  }
}

/** @internal Test helper to reset conflict registry and editor generations. */
export function __resetConflictRegistryForTests(): void {
  conflicts.clear()
  editorGenerations.clear()
  notifyListeners()
}
