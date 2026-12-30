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
  const diffMs = then - Date.now()
  const sign = diffMs < 0 ? -1 : 1
  const absSec = Math.round(Math.abs(diffMs) / 1000)
  if (absSec < 45) return 'just now'
  const absMin = Math.round(absSec / 60)
  if (absMin < 60) return relativeTimeFormatter.format(sign * absMin, 'minute')
  const absHr = Math.round(absMin / 60)
  if (absHr < 24) return relativeTimeFormatter.format(sign * absHr, 'hour')
  const absDay = Math.round(absHr / 24)
  if (absDay < 30) return relativeTimeFormatter.format(sign * absDay, 'day')
  const absMon = Math.round(absDay / 30)
  if (absMon < 12) return relativeTimeFormatter.format(sign * absMon, 'month')
  return relativeTimeFormatter.format(sign * Math.round(absMon / 12), 'year')
}
