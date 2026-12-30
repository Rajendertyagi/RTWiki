/**
 * Date formatting helpers shared across the workspace.
 *
 * `formatDate` is the absolute, locale-stable label (used on cards and in the
 * status-bar detail popover). `formatRelativeTime` is the compact "x minutes
 * ago" form shown inline in the status bar so the modified time stays readable
 * at a glance without widening the bar.
 */

/** Absolute, locale-stable date (e.g. "9/8/2026"). Never throws. */
export function formatDate(value: string): string {
  try {
    return new Date(value).toLocaleDateString()
  } catch {
    return value
  }
}

const relativeTimeFormatter = new Intl.RelativeTimeFormat('en', {
  numeric: 'auto',
  style: 'short'
})

/** Compact relative time (e.g. "just now", "5 min. ago", "3 days ago"). */
export function formatRelativeTime(value: string): string {
  const then = new Date(value).getTime()
  if (Number.isNaN(then)) return formatDate(value)
  const diffSec = Math.round((Date.now() - then) / 1000)
  if (Math.abs(diffSec) < 45) return 'just now'
  const delta = -diffSec
  const absSec = Math.abs(diffSec)
  if (absSec < 3600) return relativeTimeFormatter.format(Math.round(delta / 60), 'minute')
  if (absSec < 86_400) return relativeTimeFormatter.format(Math.round(delta / 3600), 'hour')
  if (absSec < 2_592_000) return relativeTimeFormatter.format(Math.round(delta / 86_400), 'day')
  if (absSec < 31_536_000)
    return relativeTimeFormatter.format(Math.round(delta / 2_592_000), 'month')
  return relativeTimeFormatter.format(Math.round(delta / 31_536_000), 'year')
}
