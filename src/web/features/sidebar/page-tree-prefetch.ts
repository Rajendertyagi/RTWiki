import { useCallback, useEffect, useRef } from 'react'
import { isCloseReadsSuppressed, isRestoreBlocked } from '../../services/lifecycle-fence.js'
import { pageDocumentQueryOptions, useAppQueryClient } from '../../services/query-client.js'

const PREFETCH_INTENT_DELAY_MS = 150

/**
 * Bounded, non-interrupting hover/focus document prefetch for sidebar tree rows.
 *
 * - Waits 150 ms of hover/focus intent before issuing a prefetch.
 * - Allows at most 1 in-flight prefetch at a time.
 * - Skips during active drags, restore fences, and close quiescence.
 * - Cancels ONLY the pending 150 ms timer on row change / pointer leave / unmount;
 *   NEVER calls `queryClient.cancelQueries()` on a document key that may have an
 *   active editor observer.
 */
export function usePageTreePrefetch(activePageId: string | null): {
  schedulePrefetch: (pageId: string) => void
  cancelPrefetch: (pageId?: string) => void
} {
  const queryClient = useAppQueryClient()
  const activePageIdRef = useRef(activePageId)
  activePageIdRef.current = activePageId

  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pendingIdRef = useRef<string | null>(null)
  const inFlightRef = useRef(false)
  const isDraggingRef = useRef(false)

  useEffect(() => {
    const onDragStart = (): void => {
      isDraggingRef.current = true
      if (timerRef.current !== null) {
        clearTimeout(timerRef.current)
        timerRef.current = null
        pendingIdRef.current = null
      }
    }
    const onDragEnd = (): void => {
      isDraggingRef.current = false
    }
    window.addEventListener('dragstart', onDragStart, true)
    window.addEventListener('dragend', onDragEnd, true)
    window.addEventListener('drop', onDragEnd, true)
    return () => {
      window.removeEventListener('dragstart', onDragStart, true)
      window.removeEventListener('dragend', onDragEnd, true)
      window.removeEventListener('drop', onDragEnd, true)
    }
  }, [])

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        clearTimeout(timerRef.current)
        timerRef.current = null
        pendingIdRef.current = null
      }
    }
  }, [])

  const cancelPrefetch = useCallback((pageId?: string): void => {
    if (pageId !== undefined && pendingIdRef.current !== pageId) return
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current)
      timerRef.current = null
      pendingIdRef.current = null
    }
  }, [])

  const schedulePrefetch = useCallback(
    (pageId: string): void => {
      if (timerRef.current !== null) {
        clearTimeout(timerRef.current)
        timerRef.current = null
      }
      pendingIdRef.current = null
      if (pageId === activePageIdRef.current) return
      if (isDraggingRef.current || isRestoreBlocked() || isCloseReadsSuppressed()) return
      pendingIdRef.current = pageId
      timerRef.current = setTimeout(() => {
        timerRef.current = null
        const targetId = pendingIdRef.current
        pendingIdRef.current = null
        if (!targetId || targetId === activePageIdRef.current) return
        if (inFlightRef.current) return
        if (isDraggingRef.current || isRestoreBlocked() || isCloseReadsSuppressed()) return
        inFlightRef.current = true
        void queryClient
          .prefetchQuery(pageDocumentQueryOptions(targetId, queryClient))
          .catch(() => {
            // Best-effort prefetch; errors are handled on explicit navigation.
          })
          .finally(() => {
            inFlightRef.current = false
          })
      }, PREFETCH_INTENT_DELAY_MS)
    },
    [queryClient]
  )

  return { schedulePrefetch, cancelPrefetch }
}
