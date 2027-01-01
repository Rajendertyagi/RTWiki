import { UnstyledButton } from '@mantine/core'
import type { JSX } from 'react'
import { UI_TEXT } from '../../config/index.js'
import classes from './page-tree.module.css'

/** Floating multi-selection action bar rendered beneath the page tree. */
export function TreeSelectionBar({
  count,
  busy = false,
  onTrash,
  onClear
}: {
  count: number
  busy?: boolean
  onTrash: () => void
  onClear: () => void
}): JSX.Element | null {
  if (count <= 0) return null
  return (
    <div className={classes.selectionBar} data-testid="selection-bar">
      <span
        className={classes.selectionCount}
        data-testid="selection-count"
        role="status"
        aria-live="polite"
      >
        {UI_TEXT.selectionCount.replace('{count}', String(count))}
      </span>
      <UnstyledButton
        type="button"
        className={classes.selectionTrash}
        data-testid="selection-trash"
        disabled={busy}
        onClick={onTrash}
      >
        {UI_TEXT.selectionTrashAction}
      </UnstyledButton>
      <UnstyledButton
        type="button"
        className={classes.selectionClear}
        data-testid="selection-clear"
        disabled={busy}
        onClick={onClear}
      >
        {UI_TEXT.selectionClearAction}
      </UnstyledButton>
    </div>
  )
}
