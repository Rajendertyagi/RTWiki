import { BUILD_UPDATE_CHECK_INTERVAL_MS } from '@rtwiki/shared/constants'
import { useEffect, useState } from 'react'
import { requestRaw } from '../../services/http.js'
import { isNativeMode } from '../../services/native-bridge.js'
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
    // Native desktop shells ship bundled assets alongside the embedded binary;
    // polling `/` for a newer web build is browser-only (`Item 10(b)`).
    if (isNativeMode()) return
    const loaded = loadedIndexAsset(document)
    if (loaded === null) return
    let activeController: AbortController | null = null

    const check = async (): Promise<void> => {
      activeController?.abort()
      const controller = new AbortController()
      activeController = controller
      try {
        const { response, text, bodyError } = await requestRaw('/', {
          cache: 'no-store',
          signal: controller.signal
        })
        if (controller.signal.aborted || !response.ok || bodyError !== undefined) return
        if (isNewerBuild(loaded, text)) setUpdateAvailable(true)
      } catch {
        // Offline, aborted, or server restarting: try again on the next check.
      } finally {
        if (activeController === controller) {
          activeController = null
        }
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
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('focus', onVisible)
      window.removeEventListener('pageshow', onVisible)
      activeController?.abort()
      activeController = null
      window.clearInterval(timer)
    }
  }, [])

  return updateAvailable
}
