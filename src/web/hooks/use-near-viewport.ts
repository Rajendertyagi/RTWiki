import { useEffect, useRef, useState } from 'react'

/**
 * Whether an element has come near the viewport — and stays "near" forever
 * after.
 *
 * ## Why once-active, never inactive again
 *
 * The consumers are diagram renders: expensive, and pointless for a block
 * nobody is looking at. Once a block has been near the viewport its render
 * is paid for, and un-rendering it when the reader scrolls away would only
 * buy a blank box on the way back. So the observer disconnects at the first
 * intersection and the answer latches.
 *
 * ## The margin
 *
 * `rootMargin: '400px'` starts the render before the block is actually on
 * screen, so by the time it scrolls in the picture is usually already
 * there. 400px is the Codeg precedent's figure (`mermaid-block.tsx`), kept
 * as the one named constant here rather than restated per call site.
 *
 * ## No IntersectionObserver, no gate
 *
 * Where the platform has no `IntersectionObserver` (jsdom unit tests), the
 * hook reports active immediately: gating on an observer that can never
 * fire would leave every diagram permanently unrendered there, which is
 * worse than rendering eagerly in an environment with no viewport at all.
 */
export const NEAR_VIEWPORT_ROOT_MARGIN = '400px'

export function useNearViewport<T extends HTMLElement>(): {
  ref: React.RefObject<T | null>
  nearViewport: boolean
} {
  const ref = useRef<T | null>(null)
  const [nearViewport, setNearViewport] = useState(false)

  useEffect(() => {
    if (nearViewport) return
    const element = ref.current
    if (element === null) return
    if (typeof IntersectionObserver === 'undefined') {
      setNearViewport(true)
      return
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setNearViewport(true)
          observer.disconnect()
        }
      },
      { rootMargin: NEAR_VIEWPORT_ROOT_MARGIN }
    )
    observer.observe(element)
    return () => observer.disconnect()
  }, [nearViewport])

  return { ref, nearViewport }
}
