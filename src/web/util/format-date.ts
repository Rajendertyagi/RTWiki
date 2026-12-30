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
  const min = Math.round(delta / 60)
  if (Math.abs(min) < 60) return relativeTimeFormatter.format(min, 'minute')
  const hr = Math.round(min / 60)
  if (Math.abs(hr) < 24) return relativeTimeFormatter.format(hr, 'hour')
  const day = Math.round(hr / 24)
  if (Math.abs(day) < 30) return relativeTimeFormatter.format(day, 'day')
  const mon = Math.round(day / 30)
  if (Math.abs(mon) < 12) return relativeTimeFormatter.format(mon, 'month')
  return relativeTimeFormatter.format(Math.round(mon / 12), 'year')
}
