import { UnstyledButton } from '@mantine/core'
import type { JSX } from 'react'
import { UI_TEXT } from '../../config/index.js'
import classes from './page-tree.module.css'

/** Floating multi-selection or cut-clipboard action bar rendered beneath the page tree. */
export function TreeSelectionBar({
  count,
  cutCount = 0,
  busy = false,
  onTrash,
  onClear,
  onCancelCut
}: {
  count: number
  cutCount?: number
  busy?: boolean
  onTrash: () => void
  onClear: () => void
  onCancelCut?: () => void
}): JSX.Element | null {
  if (count > 0) {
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
  if (cutCount <= 0) return null
  return (
    <div className={classes.selectionBar} data-testid="cut-clipboard-bar">
      <span
        className={classes.selectionCount}
        data-testid="cut-clipboard-count"
        role="status"
        aria-live="polite"
      >
        {UI_TEXT.cutClipboardCount.replace('{count}', String(cutCount))}
      </span>
      <UnstyledButton
        type="button"
        className={classes.selectionClear}
        data-testid="cut-clipboard-cancel"
        onClick={onCancelCut}
      >
        {UI_TEXT.cutClipboardCancel}
      </UnstyledButton>
    </div>
  )
}
