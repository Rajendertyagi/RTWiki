import './theme/layers.css'
import { QueryClientProvider } from '@tanstack/react-query'
import React from 'react'
import ReactDOM from 'react-dom/client'
import '@mantine/core/styles.layer.css'
import '@mantine/notifications/styles.layer.css'
/*
 * KaTeX's stylesheet, imported from the **entry** (via the layered wrapper
 * `katex-layered.css`, which places it in `@layer third-party`) rather than
 * from `markdown-workspace.tsx` where it used to live.
 *
 * ## Why it moved: measured, not tidiness
 *
 * At `122e172` this built to its own eager `katex-*.css`. It stopped doing so once
 * syntax highlighting was added, and the cause is a chunk-graph cycle:
 *
 * ```text
 *   markdown-workspace ──imports──▶ katex.min.css
 *         │
 *         └──imports──▶ attachCodeHighlighting ──▶ shiki-service ──▶ shiki/core
 * ```
 *
 * Vite put both in one chunk, so `katex.min.css` was emitted as part of the **lazy**
 * `shiki-service-*.css`. Verified in the built output at the time: it was the only
 * stylesheet containing `.katex-mathml`, and the served `<link>` list carried only
 * `index-*.css`.
 *
 * ## What that looks like to a reader
 *
 * KaTeX's `.katex-mathml` is the MathML subtree that exists for **screen readers
 * only**; its CSS hides it from the page. With the stylesheet absent, that subtree
 * renders visibly, so every formula shows its glyph-by-glyph letterforms *and* the
 * rendered maths side by side. Measured on the running app: "Sectionformula" spelled
 * out one letter per line, beside `(mx₂+nx₁)/(m+n)`.
 *
 * ## Why the entry
 *
 * A note's maths must look right the moment the page is readable, and it must not
 * depend on whether a code fence happened to trigger the highlighter. Only the entry
 * chunk is loaded unconditionally, so this is the one import site that cannot be
 * made lazy. The duplicate import in `markdown-workspace.tsx` is kept — a bare import
 * of a plain `.css` is idempotent — so that module remains correct if it is ever
 * loaded in a context without this entry. The wrapper only adds the cascade
 * layer; the rules themselves are unchanged and still ship in the eagerly
 * served `markdown-content-*.css`.
 */
import './features/markdown/katex-layered.css'
import { App } from './App.js'
import { LazyViewFallback } from './app-lazy-views.js'
import { AppErrorBoundary } from './diagnostics/app-error-boundary.js'
import { configureDebugLoggingFromStorage } from './diagnostics/debug-log.js'
import { installGlobalErrorReporting } from './diagnostics/error-reporter.js'
import { appQueryClient } from './services/query-client.js'
import { createDbColorSchemeManager } from './theme/color-scheme-manager.js'
import { ThemeProvider } from './theme/theme-provider.js'
// Centralized customization entry: loaded last so hierarchy/layout variables
// can override defaults without touching component CSS modules.
import './theme/customization.css'

// Path matches `THEME_SHOWCASE_PATH` in `./features/theme-showcase/theme-showcase.ts`;
// inlined here so the showcase module is never statically bundled into the app entry.
const THEME_SHOWCASE_PATH = '/__theme_showcase'
const ThemeShowcase = React.lazy(() =>
  import('./features/theme-showcase/theme-showcase.js').then((m) => ({
    default: m.ThemeShowcase
  }))
)

// Report uncaught browser errors and promise rejections to the local
// diagnostics endpoint. Inner React boundaries mark their errors as handled,
// so the same failure is never reported twice.
installGlobalErrorReporting()

// Activate opt-in Debug Mode before the app renders so early events
// (session restoration, editor mounts) are captured when enabled.
configureDebugLoggingFromStorage()

const rootElement = document.getElementById('root')
if (!rootElement) {
  throw new Error('RTWiki: root element #root not found in index.html')
}

/**
 * Internal theming reference (gate C4). A dedicated, extensionless path renders
 * the component showcase inside the SAME ThemeProvider as the app, so Playwright
 * reads real computed styles under the active theme. It is never linked from
 * normal navigation; the only way here is typing the path directly.
 */
const isThemeShowcase = window.location.pathname === THEME_SHOWCASE_PATH

/**
 * Self-heal a stale tab.
 *
 * Vite fires `vite:preloadError` when a lazy chunk from an older build can no
 * longer be fetched (the classic "Failed to fetch dynamically imported
 * module"). Reloading once picks up the current build; the short guard stops
 * a broken deployment from looping the tab.
 */
const PRELOAD_RELOAD_KEY = 'rtwiki.preload-reload-at'
const PRELOAD_RELOAD_GUARD_MS = 30_000
window.addEventListener('vite:preloadError', (event) => {
  event.preventDefault()
  try {
    const last = Number(sessionStorage.getItem(PRELOAD_RELOAD_KEY) ?? '0')
    if (Date.now() - last < PRELOAD_RELOAD_GUARD_MS) return
    sessionStorage.setItem(PRELOAD_RELOAD_KEY, String(Date.now()))
  } catch {
    // Storage unavailable: still attempt one reload.
  }
  window.location.reload()
})

ReactDOM.createRoot(rootElement).render(
  <React.StrictMode>
    <QueryClientProvider client={appQueryClient}>
      <ThemeProvider colorSchemeManager={createDbColorSchemeManager()}>
        <AppErrorBoundary>
          {isThemeShowcase ? (
            <React.Suspense fallback={<LazyViewFallback />}>
              <ThemeShowcase />
            </React.Suspense>
          ) : (
            <App />
          )}
        </AppErrorBoundary>
      </ThemeProvider>
    </QueryClientProvider>
  </React.StrictMode>
)
