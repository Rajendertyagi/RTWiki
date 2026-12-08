/**
 * Detecting that the running tab is older than the build on disk.
 *
 * A single-page app keeps the JavaScript it loaded when the tab opened; a
 * rebuild on disk changes nothing until the page reloads. Users should never
 * have to know that (or try Ctrl+F5 blindly), so the app compares the asset it
 * is running with the one the server now references and offers a reload.
 *
 * The comparison is on the hashed entry asset (`/assets/index-<hash>.js`),
 * which changes with every production build. The Vite dev server serves
 * `/src/main.tsx` instead, so no entry asset is found there and the check is a
 * no-op in development.
 */

const INDEX_ASSET_PATTERN = /\/assets\/index-[A-Za-z0-9_-]+\.js/

/** Reduces a script src to its pathname so relative and absolute forms match. */
function assetPath(src: string): string | null {
  try {
    const path = new URL(src, 'http://localhost/').pathname
    return INDEX_ASSET_PATTERN.test(path) ? path : null
  } catch {
    return INDEX_ASSET_PATTERN.test(src) ? src : null
  }
}

/** The hashed entry asset referenced by a served index document, or null. */
export function indexAssetFromHtml(html: string): string | null {
  for (const match of html.matchAll(/<script[^>]+src="([^"]+)"/gi)) {
    const path = assetPath(match[1])
    if (path !== null) return path
  }
  return null
}

/** The hashed entry asset this document is running, or null (dev server). */
export function loadedIndexAsset(doc: Document): string | null {
  for (const script of Array.from(doc.querySelectorAll('script[src]'))) {
    const path = assetPath(script.getAttribute('src') ?? '')
    if (path !== null) return path
  }
  return null
}

/** True when the server now serves a different build than the running one. */
export function isNewerBuild(loadedAsset: string, servedHtml: string): boolean {
  const served = indexAssetFromHtml(servedHtml)
  return served !== null && served !== loadedAsset
}
