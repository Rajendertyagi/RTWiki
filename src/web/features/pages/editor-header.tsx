import { ActionIcon, Menu, TextInput, Tooltip } from '@mantine/core'
import { getHotkeyHandler } from '@mantine/hooks'
import type { Page } from '@rtwiki/shared/contracts/pages'
import type { NoteColor, NoteIcon } from '@rtwiki/shared/schemas/note-identity'
import { IconArrowLeft, IconCopy, IconDots, IconHistory, IconTrash } from '@tabler/icons-react'
import { useEffect, useRef, useState } from 'react'
import { PageIdentityPicker } from '../../components/page-identity-picker.js'
import { UI_TEXT } from '../../config/index.js'
import { PageHistoryPanel } from '../page-history/page-history-panel.js'
import classes from './editor-header.module.css'

interface EditorHeaderProps {
  page: Page
  onBack: () => void
  onRename: (title: string) => Promise<boolean>
  /** Persists icon/colour through the versioned page-save path. */
  onIdentityChange: (icon: NoteIcon | null, color: NoteColor | null) => Promise<boolean>
  onDuplicate: () => void
  onDelete: () => void
  /** Called after a history restore so the workspace can refresh the page. */
  onHistoryRestored?: () => void
}

/**
 * Slim page header. Holds only navigation, the editable title and a small
 * page-type icon; save state and the Duplicate/Delete actions live elsewhere
 * (the bottom status bar and the overflow menu) so the top row stays calm.
 */
export function EditorHeader({
  page,
  onBack,
  onRename,
  onIdentityChange,
  onDuplicate,
  onDelete,
  onHistoryRestored
}: EditorHeaderProps): JSX.Element {
  const [title, setTitle] = useState(page.title)
  const [editing, setEditing] = useState(false)
  const [historyOpened, setHistoryOpened] = useState(false)
  const inputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    setTitle(page.title)
  }, [page.title])

  useEffect(() => {
    if (editing) inputRef.current?.focus()
  }, [editing])

  const handleBlur = async (): Promise<void> => {
    setEditing(false)
    const trimmed = title.trim()
    if (!trimmed || trimmed === page.title) {
      setTitle(page.title)
      return
    }
    await onRename(trimmed)
  }

  // Enter commits via blur (handleBlur performs the rename); Escape restores
  // the original title before blurring so handleBlur sees no change to save.
  const handleKeyDown = getHotkeyHandler([
    ['Enter', (event) => (event.target as HTMLInputElement).blur()],
    [
      'Escape',
      (event) => {
        setTitle(page.title)
        setEditing(false)
        ;(event.target as HTMLInputElement).blur()
      }
    ]
  ])

  return (
    <>
      <div className={classes.header}>
        <div className={classes.left}>
          <Tooltip label={UI_TEXT.backToDashboard}>
            <ActionIcon variant="subtle" onClick={onBack} aria-label={UI_TEXT.backToDashboard}>
              <IconArrowLeft size={18} />
            </ActionIcon>
          </Tooltip>

          {editing ? (
            <TextInput
              ref={inputRef}
              value={title}
              onChange={(event) => setTitle(event.currentTarget.value)}
              onBlur={handleBlur}
              onKeyDown={handleKeyDown}
              placeholder={UI_TEXT.editorPlaceholderTitle}
              aria-label={UI_TEXT.titleLabel}
              className={classes.titleInput}
              variant="default"
              size="md"
              fw={600}
            />
          ) : (
            <button
              type="button"
              className={classes.titleDisplay}
              onDoubleClick={() => setEditing(true)}
              onKeyDown={getHotkeyHandler([
                ['Enter', () => setEditing(true)],
                ['F2', () => setEditing(true)]
              ])}
              title={UI_TEXT.renameHint}
              aria-label={UI_TEXT.titleLabel}
              data-testid="editor-title"
            >
              {title || UI_TEXT.untitledPage}
            </button>
          )}

          <PageIdentityPicker
            pageType={page.pageType}
            icon={page.icon}
            color={page.color}
            onChange={onIdentityChange}
          />

          <Tooltip label={UI_TEXT.historyOpenLabel}>
            <ActionIcon
              variant="subtle"
              aria-label={UI_TEXT.historyOpenLabel}
              onClick={() => setHistoryOpened(true)}
              data-testid="editor-history"
            >
              <IconHistory size={16} />
            </ActionIcon>
          </Tooltip>
        </div>

        <Menu position="bottom-end" withinPortal>
          <Menu.Target>
            <ActionIcon
              variant="subtle"
              aria-label={`Actions for ${page.title || UI_TEXT.untitledPage}`}
              data-testid="editor-actions"
            >
              <IconDots size={16} />
            </ActionIcon>
          </Menu.Target>
          <Menu.Dropdown>
            <Menu.Item
              leftSection={<IconCopy size={14} />}
              onClick={onDuplicate}
              data-testid="editor-duplicate"
            >
              {UI_TEXT.duplicateAction}
            </Menu.Item>
            <Menu.Item
              leftSection={<IconTrash size={14} />}
              color="red"
              onClick={onDelete}
              data-testid="editor-delete"
            >
              {UI_TEXT.deleteAction}
            </Menu.Item>
          </Menu.Dropdown>
        </Menu>
      </div>

      <PageHistoryPanel
        pageId={page.id}
        opened={historyOpened}
        onClose={() => setHistoryOpened(false)}
        onRestored={onHistoryRestored}
      />
    </>
  )
}
