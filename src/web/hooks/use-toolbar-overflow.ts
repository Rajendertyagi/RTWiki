import {
  isValidElement,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useRef,
  useState
} from 'react'

/**
 * Measures a single-row toolbar and decides how many of its controls fit.
 *
 * Shared by every toolbar that holds more controls than fit on screen: the rich
 * document toolbar and the diagram template toolbar. Both want the same
 * behaviour — one row, never wrapping, never scrolling, and whatever does not
 * fit moves into a trailing "more" dropdown. The measurement lives here so the
 * two toolbars cannot drift apart, and so a fix to one is a fix to both.
 *
 * Why a measured split rather than a scroll or a wrap: a scrolling row slices
 * the last control mid-icon with nothing to indicate there is more, and a
 * wrapping row changes the toolbar's height as the window resizes.
 *
 * @param items      The controls, in order, as they will be rendered. Rebuilt
 *                   on every render, so it is read through a ref rather than
 *                   captured: depending on it directly would give `measure` a
 *                   new identity each render and re-run the observer every pass.
 *                   Only its stable key signature (`itemsKey` below) is a
 *                   dependency, so an in-place list change re-measures and
 *                   re-observes while an ordinary re-render does not.
 * @param options    `isDivider` identifies separator nodes so the split never
 *                   strands one at the end; `moreButtonWidth` is the room
 *                   reserved for the trailing button; `reservedWidth` is the
 *                   room taken by controls rendered after the measured run.
 * @returns `split` is the number of leading items that fit, or `null` when they
 *          all do. `barRef` goes on the row; `slotProps(index)` goes on the
 *          wrapper around item `index` so its width can be measured.
 *
 * ## Why not Mantine's `OverflowList` (evaluated against pinned 9.8.2)
 *
 * `OverflowList` was considered as a replacement and rejected as not
 * drop-in equivalent, on evidence from its pinned types and source:
 *
 * - It has no `reservedWidth`: nothing reserves room for flex siblings
 *   rendered after the measured run (the shell's trailing view controls),
 *   which this hook must budget before deciding the split.
 * - It has no divider handling: separators are ordinary data items, so a
 *   split can strand one at the end of the bar, and `renderOverflow`
 *   receives raw items rather than this shell's rebuilt labelled controls
 *   with dividers stripped and dismissal wired in.
 * - Its measurement is a render-all measuring phase keyed by a data
 *   signature, with the overflow indicator measured in a second phase —
 *   there is no equivalent of the shell's measurement pass (placeholder
 *   entries that decide the split without mounting the tail) or of the
 *   explicit `moreButtonWidth` budget.
 * - Both callers render slot wrappers carrying pinned-end margins and
 *   roving tab indices keyed to the split; `OverflowList` owns its
 *   children's rendering outright.
 *
 * Adopting it would mean reworking both callers around those gaps for no
 * behavioural gain, so the hand-rolled cache is fixed instead (stable
 * keys, pruning, theme invalidation above).
 */
export interface ToolbarOverflowOptions {
  isDivider?: (node: ReactNode) => boolean
  moreButtonWidth?: number
  /**
   * Identity of everything outside the item list that can change a control's
   * width — in practice the active theme's font/primary tokens. When it
   * changes, the width cache is cleared and any applied split is lifted so
   * every control renders once and is re-measured at its new width (see the
   * cache note in the hook body). Callers pass a string built from theme
   * values, so an unchanged theme is a stable value across renders.
   */
  cacheKey?: string
  /**
   * Width already spoken for by controls rendered *after* the measured run —
   * the shell's trailing view controls. They are flex siblings of the measured
   * items, so the split cannot see them unless their width is reserved here.
   * Without it they paint past the bar's right edge at narrow widths.
   */
  reservedWidth?: number
}

export interface ToolbarOverflow {
  split: number | null
  barRef: RefObject<HTMLDivElement | null>
  slotProps: (index: number) => { ref: (node: HTMLSpanElement | null) => void }
}

const DEFAULT_MORE_BUTTON_WIDTH = 28

/**
 * The stable cache key for one item: its React `key` when it has one, else
 * its position.
 *
 * Both callers key every item by a stable control identity (the toolbar
 * shell by capability key, the diagram template bar by template id), so the
 * width cache follows the control when the list changes around it. The
 * previous index-keyed cache assigned the width measured for the control
 * that *was* at an index to whatever control moved into that index when the
 * list changed (a page-type switch, a language switch), and was never
 * cleared, so the split was computed from another control's width.
 *
 * The index fallback keeps an unkeyed caller working exactly as before;
 * it is a fallback, not the contract.
 */
function itemKey(node: ReactNode, index: number): string {
  return isValidElement(node) && node.key !== null ? String(node.key) : `index:${index}`
}

export function useToolbarOverflow(
  items: ReactNode[],
  options: ToolbarOverflowOptions = {}
): ToolbarOverflow {
  const {
    isDivider,
    moreButtonWidth = DEFAULT_MORE_BUTTON_WIDTH,
    reservedWidth = 0,
    cacheKey
  } = options

  const barRef = useRef<HTMLDivElement | null>(null)
  const slots = useRef<Map<number, HTMLSpanElement>>(new Map())
  // Keyed by stable control key (see `itemKey`), never by index, and pruned
  // to the current item list on every measure — so a control-list change
  // cannot leave one control's width standing in for another's.
  const widths = useRef<Map<string, number>>(new Map())
  const itemsRef = useRef<ReactNode[]>(items)
  itemsRef.current = items
  const [split, setSplit] = useState<number | null>(null)
  /**
   * The split currently applied, mirrored in a ref so `measure` can tell a real
   * change from a repeat.
   *
   * This is the fix for a live defect. React checks its nested-update budget inside
   * `dispatchSetState`, *before* it decides whether the update is redundant — a
   * `setState` to the value a component already holds is still a dispatch and still
   * counts. So `measure` calling `setSplit` unconditionally on every pass, from an
   * effect that depends on `split`, was a dispatch loop: render → measure →
   * `setSplit` → effect re-runs because `split` is a dependency → measure again.
   * React's own bailout never engaged because the dispatch was never skipped.
   *
   * Measured on the running app: editing an HTML source file raised React error #185
   * ("maximum update depth exceeded") repeatedly, because every keystroke re-rendered
   * the toolbar and restarted the loop.
   *
   * Only dispatching on an actual change lets the bailout do its job: a second
   * measurement that reaches the same conclusion is now free.
   */
  const splitRef = useRef<number | null>(null)

  const applySplit = useCallback((next: number | null): void => {
    if (splitRef.current === next) return
    splitRef.current = next
    setSplit(next)
  }, [])

  // The last `cacheKey` a measure ran under. A change means the widths
  // outside the item list changed (a theme switch), so every cached width
  // is suspect — including the tail's, which cannot be re-measured while it
  // is unmounted. Clearing and lifting any split forces one full render in
  // which the whole run is measured again; see the missing-width branch
  // below for why that cannot loop.
  const cacheKeyRef = useRef(cacheKey)

  const measure = useCallback(() => {
    const bar = barRef.current
    if (!bar) return
    const total = itemsRef.current.length
    if (total === 0) return

    if (cacheKeyRef.current !== cacheKey) {
      cacheKeyRef.current = cacheKey
      widths.current.clear()
      if (splitRef.current !== null) {
        applySplit(null)
        return
      }
    }

    // Cache the natural width of every control currently rendered, under its
    // stable key. Widths are cached rather than read live because once a
    // split is applied the tail is no longer in the bar: measuring only what
    // is visible would report "it fits", clear the split, re-overflow, and
    // loop forever.
    for (const [index, node] of slots.current) {
      widths.current.set(itemKey(itemsRef.current[index], index), node.offsetWidth)
    }
    // Prune widths for controls that are no longer in the list. The tail's
    // widths survive a split because the tail is still in `items` — only
    // controls that left the list entirely are dropped, which is what makes
    // a control-list change safe instead of stale.
    const currentKeys = new Set<string>()
    for (let i = 0; i < total; i += 1) currentKeys.add(itemKey(itemsRef.current[i], i))
    for (const key of widths.current.keys()) {
      if (!currentKeys.has(key)) widths.current.delete(key)
    }
    const list: number[] = []
    for (let i = 0; i < total; i += 1) {
      const w = widths.current.get(itemKey(itemsRef.current[i], i))
      // Not every control has been seen at a real width yet; wait rather than
      // guess, or the first pass would strand the row. The one exception is
      // a split already applied with a width missing — a control that joined
      // the list beyond the split, or a cache cleared by a theme change.
      // Its width can only be measured by rendering it, so lift the split
      // (rendering the whole run) and let the next pass measure and
      // re-split. `applySplit` dispatches only on a real change, so this
      // cannot reintroduce the measure loop the cache exists to prevent:
      // after the lift every width is measured, and the recomputed split is
      // either the same (no dispatch) or a genuine new one.
      if (w === undefined) {
        if (splitRef.current !== null) applySplit(null)
        return
      }
      list.push(w)
    }

    const cs = getComputedStyle(bar)
    const gap = Number.parseFloat(cs.columnGap || cs.gap || '0') || 0
    const padding =
      (Number.parseFloat(cs.paddingLeft) || 0) + (Number.parseFloat(cs.paddingRight) || 0)
    /*
     * The trailing group is a flex sibling of the measured run, not one of its
     * items, so the split cannot see it. Reserve its width and the gap that
     * separates it from the overflow button before deciding what fits. Without
     * this the trailing controls are clipped by the bar's `overflow: hidden`
     * at narrow widths — the Edit/Preview switch and the HTML page's back
     * arrow, JS gate and badge were all measured off-screen.
     */
    const trailingReserve = reservedWidth > 0 ? reservedWidth + gap : 0
    const available = bar.clientWidth - padding - trailingReserve
    // Not laid out yet. Measuring against zero would move everything out.
    if (available <= 0) return

    let used = 0
    for (const w of list) used += (used === 0 ? 0 : gap) + w
    if (used <= available) {
      applySplit(null)
      return
    }

    // Recompute with room left for the button that will replace the tail.
    const budget = available - moreButtonWidth - gap
    let fit = 0
    let running = 0
    for (let i = 0; i < list.length; i += 1) {
      const next = running + (running === 0 ? 0 : gap) + list[i]
      if (next > budget) break
      running = next
      fit = i + 1
    }
    // Never strand the row with a lone separator at the split.
    if (isDivider) {
      while (fit > 0 && isDivider(itemsRef.current[fit - 1])) fit -= 1
    }
    applySplit(fit >= list.length ? null : Math.max(fit, 0))
  }, [applySplit, cacheKey, isDivider, moreButtonWidth, reservedWidth])

  // Stable signature of the item list's identities. `measure` reads the list
  // through `itemsRef`, so it never needs `items` itself as a dependency —
  // but an in-place control-list change (a diagram language switch, an
  // optional action appearing) must still re-run `measure` and re-observe
  // the new slot spans, or the split stays stuck until the next resize.
  // Same keys on every keystroke render produce the same string, so this
  // adds no extra runs for the common case.
  const itemsKey = items.map((node, index) => itemKey(node, index)).join('\0')

  // biome-ignore lint/correctness/useExhaustiveDependencies: `split` is a trigger, not a dependency — the observer must re-attach after a split so it can measure the controls that just moved out of the bar. Reading it here would be exactly the loop the width cache exists to prevent. `itemsKey` is likewise a trigger: it carries the item identities `measure` reads through the ref.
  useEffect(() => {
    const bar = barRef.current
    if (!bar) return
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(bar)
    for (const node of slots.current.values()) observer.observe(node)
    return () => observer.disconnect()
  }, [measure, split, itemsKey])

  const slotProps = useCallback(
    (index: number) => ({
      ref: (node: HTMLSpanElement | null) => {
        if (node) slots.current.set(index, node)
        else slots.current.delete(index)
      }
    }),
    []
  )

  return { split, barRef, slotProps }
}
