export interface WindowWakeOptions {
  /** Also subscribe to `pageshow` so tabs restored from bfcache wake cleanly. */
  includePageShow?: boolean
  /** When true, only invoke `onWake` while `document.visibilityState === 'visible'`. */
  requireVisible?: boolean
}

/**
 * Subscribes to browser tab/window wake signals (`visibilitychange`, `focus`,
 * and optionally `pageshow`) and returns an idempotent unsubscribe function.
 *
 * Guards `window` and `document` lookups so callers remain safe in headless
 * unit tests that run without a full browser DOM.
 */
export function subscribeWindowWake(
  onWake: () => void,
  options: WindowWakeOptions = {}
): () => void {
  const { includePageShow = false, requireVisible = false } = options
  const invoke = (): void => {
    if (
      requireVisible &&
      typeof document !== 'undefined' &&
      document.visibilityState !== 'visible'
    ) {
      return
    }
    onWake()
  }
  const onVisibilityChange = (): void => {
    if (typeof document !== 'undefined' && document.visibilityState === 'visible') {
      onWake()
    }
  }

  const hasWindow = typeof window !== 'undefined' && typeof window.addEventListener === 'function'
  const hasDocument =
    typeof document !== 'undefined' && typeof document.addEventListener === 'function'

  if (hasDocument) {
    document.addEventListener('visibilitychange', onVisibilityChange)
  }
  if (hasWindow) {
    window.addEventListener('focus', invoke)
    if (includePageShow) {
      window.addEventListener('pageshow', invoke)
    }
  }

  return () => {
    if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
      document.removeEventListener('visibilitychange', onVisibilityChange)
    }
    if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') {
      window.removeEventListener('focus', invoke)
      if (includePageShow) {
        window.removeEventListener('pageshow', invoke)
      }
    }
  }
}
