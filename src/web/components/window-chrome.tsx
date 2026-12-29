/**
 * Desktop window chrome (ADR-011 extended).
 *
 * A single band at the top of the Tauri shell: the tab strip with the window
 * controls overlaid at its right end. The launcher rail and page tree run the
 * full window height beside the band, so this is the only chrome row.
 *
 * The component renders into `AppShell.Header` with `layout="alt"`, so Mantine
 * derives the band's height and offsets the content regions from it rather
 * than this component computing offsets by hand.
 *
 * Window dragging uses Tauri's native `data-tauri-drag-region` attribute on the
 * band and its content row — the attribute only applies to the element that
 * actually receives the click, so a backdrop alone leaves the row undraggable.
 * The tab strip carries its own drag spacer (see tab-strip.tsx) so the packed
 * strip stays grabbable. Caption buttons sit outside the drag regions.
 * Double-click on a non-interactive part of the band toggles maximize.
 */

import { getCurrentWindow, type Window as TauriWindow } from '@tauri-apps/api/window'
import { useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../config/index.js'
import { isNativeMode } from '../services/native-bridge.js'
import classes from './window-chrome.module.css'

interface WindowChromeProps {
  /** The existing tab strip, rendered across the band. */
  tabStrip?: React.ReactNode
}

/** Interactive elements that must not trigger window drag or double-click maximize. */
const INTERACTIVE_SELECTOR = 'button, [role="tab"], a, input, select, textarea'

function reportFailure(action: string): (error: unknown) => void {
  return (error) => {
    console.error(`[window-chrome] failed to ${action}:`, error)
  }
}

export function WindowChrome({ tabStrip }: WindowChromeProps): React.ReactElement | null {
  const [isMaximized, setIsMaximized] = useState(false)
  const windowRef = useRef<TauriWindow | null>(null)

  useEffect(() => {
    if (!isNativeMode()) return

    let disposed = false
    let unlistenResize: (() => void) | null = null
    let resizeFrame: number | null = null

    const appWindow = getCurrentWindow()
    windowRef.current = appWindow

    const syncMaximized = async (): Promise<void> => {
      try {
        const maximized = await appWindow.isMaximized()
        if (!disposed) setIsMaximized(maximized)
      } catch {
        // The shell may be unavailable; the restore glyph is the safe default.
        if (!disposed) setIsMaximized(false)
      }
    }

    // Coalesce resize bursts: Windows emits these continuously while dragging.
    const scheduleSync = (): void => {
      if (resizeFrame !== null) return
      resizeFrame = window.requestAnimationFrame(() => {
        resizeFrame = null
        void syncMaximized()
      })
    }

    void syncMaximized()
    appWindow
      .onResized(scheduleSync)
      .then((unlisten) => {
        if (disposed) unlisten()
        else unlistenResize = unlisten
      })
      .catch(() => {
        unlistenResize = null
      })

    return () => {
      disposed = true
      if (resizeFrame !== null) window.cancelAnimationFrame(resizeFrame)
      unlistenResize?.()
    }
  }, [])

  if (!isNativeMode()) return null

  const handleMinimize = (): void => {
    void windowRef.current?.minimize().catch(reportFailure('minimize'))
  }

  const handleMaximize = (): void => {
    void windowRef.current?.toggleMaximize().catch(reportFailure('toggle maximize'))
  }

  /**
   * The Rust shell's CloseRequested handler owns the close decision and routes
   * it through CloseRequestManager so every close path flushes unsaved work
   * consistently.
   */
  const handleClose = (): void => {
    const appWindow = windowRef.current
    if (!appWindow) return
    void appWindow.close().catch(reportFailure('close window'))
  }

  /** Double-click on empty chrome toggles maximize. */
  const handleDoubleClick = (event: React.MouseEvent<HTMLDivElement>): void => {
    if (event.button !== 0) return
    if ((event.target as HTMLElement).closest(INTERACTIVE_SELECTOR)) return
    void windowRef.current?.toggleMaximize().catch(reportFailure('toggle maximize'))
  }

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: this band is a native window drag region; double-click-to-maximize is a mouse-only OS convention, and the keyboard-accessible maximize control is the dedicated button below, so adding a role/tabIndex/keyboard handler here would be semantically wrong
    <div className={classes.root} data-testid="window-chrome" onDoubleClick={handleDoubleClick}>
      {/* Backdrop and content row are drag regions; the root is not, so the
          caption buttons below stay outside them and keep their clicks. */}
      <div data-tauri-drag-region className={classes.dragBackdrop} />
      <span className={classes.titleText} data-tauri-drag-region>
        {UI_TEXT.appName}
      </span>

      <div className={classes.tabSlot} data-tauri-drag-region>
        {tabStrip}
      </div>

      <div className={classes.controls}>
        <button
          type="button"
          className={classes.ctrlBtn}
          aria-label={UI_TEXT.minimizeWindow}
          title={UI_TEXT.minimizeWindow}
          onClick={handleMinimize}
        >
          <span className={classes.glyphMinimize} />
        </button>
        <button
          type="button"
          className={classes.ctrlBtn}
          aria-label={isMaximized ? UI_TEXT.restoreWindow : UI_TEXT.maximizeWindow}
          title={isMaximized ? UI_TEXT.restoreWindow : UI_TEXT.maximizeWindow}
          onClick={handleMaximize}
        >
          {isMaximized ? (
            <span className={classes.glyphRestore} />
          ) : (
            <span className={classes.glyphMaximize} />
          )}
        </button>
        <button
          type="button"
          className={`${classes.ctrlBtn} ${classes.closeBtn}`}
          aria-label={UI_TEXT.closeWindow}
          title={UI_TEXT.closeWindow}
          onClick={handleClose}
        >
          <span className={classes.glyphClose} />
        </button>
      </div>
    </div>
  )
}
