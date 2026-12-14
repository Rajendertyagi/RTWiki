import { useSortable } from '@dnd-kit/sortable'
import { CSS } from '@dnd-kit/utilities'
import { ActionIcon, Group, Text, Tooltip, UnstyledButton } from '@mantine/core'
import type { NormalisedVisualPageBlock } from '@rtwiki/shared/schemas/visual-page-content'
import {
  IconChevronDown,
  IconChevronUp,
  IconGripVertical,
  IconPencil,
  IconTrash
} from '@tabler/icons-react'
import type { JSX } from 'react'
import { useCallback, useRef } from 'react'
import { LAYOUT, UI_TEXT } from '../../config/index.js'
import { useNearViewport } from '../../hooks/use-near-viewport.js'
import type { CSSVars } from '../../style-props.js'
import { ResizableBlockContainer } from '../rich-editor/blocks/block-resize.js'
import { DiagramView } from '../rich-editor/blocks/diagram-view.js'
import { DiagramCanvas } from './diagram-canvas.js'
import classes from './mermaid-workspace.module.css'

/**
 * One diagram on the Diagram page: a reorderable, resizable card.
 *
 * ## Why this is a component and not a function in the workspace
 *
 * It calls `useDragControls`. That hook has to belong to a component, and the first
 * version of this card was a plain function invoked from `blocks.map(...)`, which
 * put the hook **inside the workspace's** hook list. The count then changed with the
 * number of blocks, so adding a diagram produced a different number of hooks than
 * the previous render — and the page stopped working: adding a diagram did nothing,
 * and `diagram-templates.pwspec.ts` lost five tests. The failure looked like a
 * broken template picker, which is how it was found.
 *
 * Extracting it is the fix and is the rule: a hook called in a loop is not a hook.
 *
 * The card is draggable **from a grip**, not from its whole surface. `dragListener`
 * is off on the item and the grip opts back in, because this card also holds a
 * corner resize handle, a Mermaid canvas that pans and zooms, and a row of action
 * buttons. A card-wide drag listener would fight all three — starting a reorder
 * when the user meant to resize, or swallowing a click on "delete".
 */
export interface DiagramBlockCardProps {
  block: NormalisedVisualPageBlock
  /** Position in the page's block list, used for testids and the visible label. */
  index: number
  total: number
  pageType: 'diagram'
  pageId: string
  colorScheme: string
  fit: boolean
  renderSeq: number
  /** Persists a new stored size for this block. */
  onResize: (blockId: string, width: string, height: string) => void
  onEdit: (index: number) => void
  onMove: (index: number, delta: -1 | 1) => void
  onRemove: (index: number) => void
}

const blockLabel = (position: number, total: number): string =>
  UI_TEXT.diagramBlockLabel
    .replace('{position}', String(position))
    .replace('{total}', String(total))

export function DiagramBlockCard({
  block,
  index,
  total,
  pageType,
  pageId,
  colorScheme,
  fit,
  renderSeq,
  onResize,
  onEdit,
  onMove,
  onRemove
}: DiagramBlockCardProps): JSX.Element {
  const width = block.width ?? ''
  const height = block.height ?? ''

  const itemRef = useRef<HTMLDivElement | null>(null)

  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id: block.id
  })

  // Near-viewport gate for the render: a Diagram page can hold dozens of
  // blocks, and mounting every canvas eagerly serializes them all through
  // the render queue for diagrams nobody is looking at. Below the fold the
  // placeholder stands in (outside `DiagramView`, so it never feeds zoom
  // measurement — the same rule as the Rich Note's pending placeholder);
  // the first approach to the viewport mounts the canvas, and once active
  // the block stays rendered.
  const { ref: nearViewportRef, nearViewport } = useNearViewport<HTMLElement>()

  // Ref merger: supplies @dnd-kit's setNodeRef while keeping itemRef for the live resize target.
  // Stable identity: React detaches and re-attaches a callback ref when its identity changes,
  // and the detach runs before child layout effects — so an inline function here caused
  // block-resize's clearLive layout effect to see itemRef.current === null after a commit,
  // leaving stale --block-width-live / data-live on the item. The ref indirection keeps the
  // callback stable even if dnd-kit changes setNodeRef identity.
  const setNodeRefRef = useRef(setNodeRef)
  setNodeRefRef.current = setNodeRef
  const setCombinedRef = useCallback((node: HTMLDivElement | null) => {
    itemRef.current = node
    setNodeRefRef.current(node)
  }, [])

  const style = {
    transform: CSS.Translate.toString(transform),
    transition: transition ?? undefined,
    zIndex: isDragging ? 100 : 1,
    '--block-width': width || undefined,
    '--block-height': height || undefined
  } as CSSVars

  return (
    <div
      ref={setCombinedRef}
      key={block.id}
      data-width={width}
      data-height={height}
      style={style}
      className={classes.blockListItem}
      data-testid={`${pageType}-block-item-${index}`}
    >
      <ResizableBlockContainer
        width={width}
        height={height}
        onCommit={(nextWidth, nextHeight) => onResize(block.id, nextWidth, nextHeight)}
        // This card stacks an action row above the canvas inside the same box, so the
        // shared controls floor is 29px short here and the card's `overflow: hidden`
        // clipped the pad. `LAYOUT.visualPageBlockMinHeight` is that floor.
        minHeight={LAYOUT.visualPageBlockMinHeight}
        liveStyleTarget={itemRef}
        testIdPrefix={`${pageType}-block-${index}`}
      >
        <section
          ref={nearViewportRef}
          className={classes.blockCard}
          aria-label={blockLabel(index + 1, total)}
          data-testid={`${pageType}-block-${index}`}
        >
          <Group justify="space-between" wrap="nowrap" gap="xs" className={classes.blockBar}>
            <Group gap={2} wrap="nowrap" className={classes.blockBarStart}>
              <Tooltip label={UI_TEXT.diagramDragBlockLabel}>
                <UnstyledButton
                  type="button"
                  className={classes.blockDragHandle}
                  aria-label={UI_TEXT.diagramDragBlockLabel}
                  data-testid={`${pageType}-block-drag-${index}`}
                  {...attributes}
                  {...listeners}
                >
                  <IconGripVertical size={14} />
                </UnstyledButton>
              </Tooltip>
              <Text size="xs" c="dimmed" data-testid={`${pageType}-block-title-${index}`}>
                {blockLabel(index + 1, total)}
              </Text>
              {/* No language selector here (ADR-051 bar polish): the preview
                  bar is one compact row of title + icons. The selector lives
                  on the workspace's edit bar, beside Apply/Cancel. */}
            </Group>
            <Group gap={2} wrap="nowrap">
              <Tooltip label={UI_TEXT.diagramEditBlockLabel}>
                <ActionIcon
                  size="xs"
                  variant="subtle"
                  aria-label={UI_TEXT.diagramEditBlockLabel}
                  onClick={() => onEdit(index)}
                  data-testid={`${pageType}-block-edit-${index}`}
                >
                  <IconPencil size={14} />
                </ActionIcon>
              </Tooltip>
              <Tooltip label={UI_TEXT.diagramMoveBlockUpLabel}>
                <ActionIcon
                  size="xs"
                  variant="subtle"
                  aria-label={UI_TEXT.diagramMoveBlockUpLabel}
                  // The first block cannot move up, so the control says so rather
                  // than doing nothing when pressed. These buttons remain after
                  // pointer dragging exists: a drag needs a pointer, and these are
                  // focusable, labelled and reachable by Tab.
                  disabled={index === 0}
                  onClick={() => onMove(index, -1)}
                  data-testid={`${pageType}-block-up-${index}`}
                >
                  <IconChevronUp size={14} />
                </ActionIcon>
              </Tooltip>
              <Tooltip label={UI_TEXT.diagramMoveBlockDownLabel}>
                <ActionIcon
                  size="xs"
                  variant="subtle"
                  aria-label={UI_TEXT.diagramMoveBlockDownLabel}
                  disabled={index === total - 1}
                  onClick={() => onMove(index, 1)}
                  data-testid={`${pageType}-block-down-${index}`}
                >
                  <IconChevronDown size={14} />
                </ActionIcon>
              </Tooltip>
              <Tooltip label={UI_TEXT.diagramRemoveBlockLabel}>
                <ActionIcon
                  size="xs"
                  variant="subtle"
                  aria-label={UI_TEXT.diagramRemoveBlockLabel}
                  // The last remaining diagram cannot be removed: a page with none
                  // cannot be rendered at all.
                  disabled={total <= 1}
                  onClick={() => onRemove(index)}
                  data-testid={`${pageType}-block-remove-${index}`}
                >
                  <IconTrash size={14} />
                </ActionIcon>
              </Tooltip>
            </Group>
          </Group>
          {/* The view controls wrap the *canvas* rather than sitting inside it, so
           * that `[data-testid="diagram-rendered"] svg` still resolves to exactly one
           * element: the controls are inline SVG icons, and inside the canvas that
           * selector matched nine — the diagram plus eight icons — which broke every
           * test that reaches for the diagram by that path. */}
          {nearViewport ? (
            <DiagramView testIdPrefix={`${pageType}-block-${index}`}>
              <div
                // **Both** classes when a height is stored: `.blockCanvasSized` only adds
                // the scale-to-fit rules, while `.blockCanvas` still supplies the flex
                // column and the padding. An earlier version applied `blockCanvasSized`
                // *instead of* `blockCanvas`, which quietly cost the canvas
                // `display: flex` and `flex: 1` — so its height went back to being
                // content-driven and the diagram overflowed its box by 6.77px. Measured
                // in the browser; the two classes are not interchangeable.
                className={`${classes.blockCanvas}${height === '' ? '' : ` ${classes.blockCanvasSized}`}`}
                data-testid={`${pageType}-rendered`}
                data-sized={height === '' ? undefined : 'true'}
              >
                <DiagramCanvas
                  source={block.source}
                  renderKey={`${pageId}-${block.id}`}
                  language={block.language}
                  colorScheme={colorScheme}
                  fit={fit}
                  renderSeq={renderSeq}
                  testId={`${pageType}-block-${index}`}
                />
              </div>
            </DiagramView>
          ) : (
            /* Below-fold placeholder: the same canvas box and test id, but
               outside `DiagramView` — the placeholder must never feed zoom
               measurement, and `DiagramView` wraps only rendered content.
               The pending text carries the controls floor as its min-height
               (`.pendingPlaceholder`), so the card does not jump when the
               render lands. */
            <div
              className={`${classes.blockCanvas}${height === '' ? '' : ` ${classes.blockCanvasSized}`}`}
              data-testid={`${pageType}-rendered`}
              data-sized={height === '' ? undefined : 'true'}
            >
              <Text
                size="xs"
                c="dimmed"
                role="status"
                className={classes.pendingPlaceholder}
                data-testid={`${pageType}-block-${index}-pending`}
              >
                {UI_TEXT.diagramRenderingLabel}
              </Text>
            </div>
          )}
        </section>
      </ResizableBlockContainer>
    </div>
  )
}
