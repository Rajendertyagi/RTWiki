import { BUILD_UPDATE_CHECK_INTERVAL_MS } from '@rtwiki/shared/constants'
import { useEffect, useState } from 'react'
import { isNewerBuild, loadedIndexAsset } from './build-update.js'

/**
 * Reports whether the server is serving a newer build than this tab runs.
 *
 * Checks on tab focus/visibility and on a slow interval; failures (offline,
 * server restarting) are ignored and retried later. Once true it stays true:
 * the only remedy is reloading, so re-hiding it would just be noise.
 */
export function useBuildUpdate(): boolean {
  const [updateAvailable, setUpdateAvailable] = useState(false)

  useEffect(() => {
    const loaded = loadedIndexAsset(document)
    if (loaded === null) return
    let cancelled = false

    const check = async (): Promise<void> => {
      try {
        const response = await fetch('/', { cache: 'no-store' })
        if (!response.ok) return
        const html = await response.text()
        if (!cancelled && isNewerBuild(loaded, html)) setUpdateAvailable(true)
      } catch {
        // Offline or server restarting: try again on the next check.
      }
    }

    const onVisible = (): void => {
      if (document.visibilityState === 'visible') void check()
    }
    document.addEventListener('visibilitychange', onVisible)
    window.addEventListener('focus', onVisible)
    // A tab restored from the back/forward cache may not fire either event.
    window.addEventListener('pageshow', onVisible)
    const timer = window.setInterval(onVisible, BUILD_UPDATE_CHECK_INTERVAL_MS)

    return () => {
      cancelled = true
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('focus', onVisible)
      window.removeEventListener('pageshow', onVisible)
      window.clearInterval(timer)
    }
  }, [])

  return updateAvailable
}
