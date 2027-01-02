import { type KeyboardEvent as ReactKeyboardEvent, type RefObject, useCallback } from 'react'
import type { TreeApi } from 'react-arborist'
import type { ContextMenuState, PageTreeControllerHooks } from './page-tree-types.js'
import type { ForestNode } from './tree-model.js'
import type { TreeClipboard } from './use-tree-moves.js'

export interface UseTreeKeyboardParams {
  containerRef: RefObject<HTMLDivElement | null>
  treeRef: RefObject<TreeApi<ForestNode> | null>
  clipboardRef: RefObject<TreeClipboard | null>
  selectionAnchorRef: RefObject<string | null>
  activePageId: string | null
  onOpen: (id: string) => void
  hooks: PageTreeControllerHooks
  clearClipboard: () => void
  clearSelection: () => void
  captureRenameVersion: (pageId: string) => void
  openPageContextMenu: (pageId: string, x: number, y: number) => void
  setContextMenu: (menu: ContextMenuState | null) => void
  applyHierarchyMove: (direction: 'indent' | 'outdent') => Promise<void>
  hierarchyTargetIds: () => string[]
  cutIdsToClipboard: (ids: string[]) => void
  getSelectedIds: () => string[]
  pasteClipboard: (destinationId: string | null) => Promise<void>
  restoreFocus: (preferredId: string | null) => void
  expandPage: (pageId: string) => void
}

/**
 * Capture-phase keyboard handler for `<PageTree>`: enforces RTWiki's exact
 * keymap before react-arborist's `DefaultContainer` processes Enter (rename)
 * or Space (expand).
 */
export function useTreeKeyboard({
  containerRef,
  treeRef,
  clipboardRef,
  selectionAnchorRef,
  activePageId,
  onOpen,
  hooks,
  clearClipboard,
  clearSelection,
  captureRenameVersion,
  openPageContextMenu,
  setContextMenu,
  applyHierarchyMove,
  hierarchyTargetIds,
  cutIdsToClipboard,
  getSelectedIds,
  pasteClipboard,
  restoreFocus,
  expandPage
}: UseTreeKeyboardParams): (event: ReactKeyboardEvent<HTMLDivElement>) => void {
  return useCallback(
    (event: ReactKeyboardEvent<HTMLDivElement>): void => {
      const target = event.target as HTMLElement | null
      if (
        target &&
        (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)
      ) {
        return
      }
      if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return

      const tree = treeRef.current
      const focused = tree?.focusedNode ?? null
      const focusedId = focused?.id ?? activePageId
      const ctrl = event.ctrlKey || event.metaKey

      if (event.key === 'Escape') {
        if (clipboardRef.current !== null) {
          event.preventDefault()
          event.stopPropagation()
          clearClipboard()
          return
        }
        if (tree && tree.selectedIds.size > 0) {
          event.preventDefault()
          event.stopPropagation()
          clearSelection()
          return
        }
        return
      }

      if (event.key === 'F2') {
        const targetNode = focused ?? (activePageId ? tree?.get(activePageId) : null)
        if (targetNode) {
          event.preventDefault()
          event.stopPropagation()
          captureRenameVersion(targetNode.id)
          void targetNode.edit()
        }
        return
      }

      if (event.key === 'Enter' && !ctrl && !event.altKey && !event.shiftKey) {
        if (target?.closest('button')) return
        if (focused) {
          event.preventDefault()
          event.stopPropagation()
          onOpen(focused.id)
        }
        return
      }

      if (event.key === ' ' && !ctrl && !event.altKey && !event.shiftKey) {
        if (target?.closest('button')) return
        if (focused) {
          event.preventDefault()
          event.stopPropagation()
          if (focused.isSelected) {
            focused.deselect()
          } else {
            focused.selectMulti()
            selectionAnchorRef.current = focused.id
          }
          focused.focus()
        }
        return
      }

      if (ctrl && event.key.toLowerCase() === 'a') {
        if (tree) {
          event.preventDefault()
          event.stopPropagation()
          tree.selectAll()
        }
        return
      }

      if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
        event.preventDefault()
        event.stopPropagation()
        if (focusedId) {
          const row = containerRef.current?.querySelector<HTMLElement>(
            `[role="treeitem"][data-page-id="${CSS.escape(focusedId)}"]`
          )
          const rect = row?.getBoundingClientRect() ?? containerRef.current?.getBoundingClientRect()
          openPageContextMenu(
            focusedId,
            rect ? rect.left + Math.min(rect.width / 2, 120) : 120,
            rect ? rect.top + rect.height / 2 : 120
          )
        } else {
          const rect = containerRef.current?.getBoundingClientRect()
          setContextMenu({
            kind: 'root',
            x: rect ? rect.left + 40 : 80,
            y: rect ? rect.top + 40 : 80
          })
        }
        return
      }

      if (ctrl && event.key === 'ArrowRight') {
        event.preventDefault()
        event.stopPropagation()
        void applyHierarchyMove('indent')
        return
      }
      if (ctrl && event.key === 'ArrowLeft') {
        event.preventDefault()
        event.stopPropagation()
        void applyHierarchyMove('outdent')
        return
      }
      if (ctrl && event.key.toLowerCase() === 'x') {
        const targets = hierarchyTargetIds()
        if (targets.length > 0) {
          event.preventDefault()
          event.stopPropagation()
          cutIdsToClipboard(targets)
        }
        return
      }
      if (ctrl && event.key.toLowerCase() === 'v') {
        if (clipboardRef.current !== null) {
          event.preventDefault()
          event.stopPropagation()
          const selected = getSelectedIds()
          void pasteClipboard(focusedId ?? selected[0] ?? null)
        }
        return
      }
      if (event.key === 'Delete') {
        if (target?.closest('button')) return
        const targets = hierarchyTargetIds()
        const first = targets[0]
        if (first !== undefined) {
          event.preventDefault()
          event.stopPropagation()
          if (targets.length > 1 && hooks.onDeleteMany) {
            hooks.onDeleteMany(targets)
          } else {
            hooks.onDelete(first)
          }
          restoreFocus(null)
        }
        return
      }
      if (ctrl && event.key.toLowerCase() === 'd') {
        if (focusedId) {
          event.preventDefault()
          event.stopPropagation()
          hooks.onDuplicate(focusedId)
        }
        return
      }
      if (ctrl && event.key === 'Enter') {
        event.preventDefault()
        event.stopPropagation()
        if (event.shiftKey) {
          if (focusedId) hooks.onCreateAfterOfType?.(focusedId, 'rich')
        } else if (focusedId) {
          expandPage(focusedId)
          hooks.onCreateChild(focusedId)
        }
      }
    },
    [
      containerRef,
      treeRef,
      clipboardRef,
      selectionAnchorRef,
      activePageId,
      onOpen,
      hooks,
      clearClipboard,
      clearSelection,
      captureRenameVersion,
      openPageContextMenu,
      setContextMenu,
      applyHierarchyMove,
      hierarchyTargetIds,
      cutIdsToClipboard,
      getSelectedIds,
      pasteClipboard,
      restoreFocus,
      expandPage
    ]
  )
}
