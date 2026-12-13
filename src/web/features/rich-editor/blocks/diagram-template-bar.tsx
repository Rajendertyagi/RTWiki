import {
  ActionIcon,
  type ActionIconProps,
  Menu,
  type PolymorphicComponentProps,
  ScrollArea,
  Tooltip,
  useMantineTheme
} from '@mantine/core'
import { IconDotsVertical } from '@tabler/icons-react'
import { forwardRef, isValidElement, type ReactNode, useState } from 'react'
import { LAYOUT, UI_TEXT } from '../../../config/index.js'
import { useToolbarOverflow } from '../../../hooks/use-toolbar-overflow.js'
import { type DiagramTemplateLanguage, diagramTemplateForLanguage } from '../insert-blocks.js'
import classes from './diagram-template-bar.module.css'
import {
  BUTTON_SIZE,
  type DiagramTemplateOption,
  diagramTemplateOptions,
  type Family,
  hasVariants,
  ICON_SIZE,
  presentationFor,
  ROW_ICON_SIZE,
  type Variant
} from './diagram-template-catalog.js'

/**
 * The flat diagram-template bar component.
 *
 * The catalogue itself lives in `./diagram-template-catalog.ts`. It is separate
 * because the Playwright specs that verify every template render run in Node,
 * which cannot parse a `.module.css` import - and `insert-blocks.ts` needs the
 * catalogue. The names below are re-exported so existing importers of this module
 * keep working unchanged.
 */
export {
  DIAGRAM_TEMPLATE_FAMILIES,
  type DiagramTemplateOption,
  diagramTemplateOptions,
  diagramTemplatePresentationIds
} from './diagram-template-catalog.js'

/**
 * One template's icon, at whatever size the surface around it uses.
 *
 * The single definition of how a template looks, used on the bar, in the bar's own
 * overflow dropdown and in the Rich Note's Insert menu. Those were three renderings
 * of the same list and they had drifted: the bar drew a 24px icon coloured by
 * family, and both menus drew an 18px icon in the default text colour, so the same
 * template looked like a different thing depending on which row of controls it had
 * been pushed into. `size` is the only thing that varies, because a text row and a
 * 40px toolbar row genuinely want different icon sizes; the colour and the shape do
 * not.
 *
 * `aria-hidden` because every surface that uses this already names the template in
 * text - a tooltip, a menu row's label, or the button's own `aria-label` - and an
 * icon announced on its own would just repeat it.
 */
export function TemplateFamilyIcon({
  option,
  size
}: {
  option: Pick<DiagramTemplateOption, 'Icon' | 'family'>
  size: number
}): JSX.Element {
  const { Icon, family } = option
  return (
    <span className={classes.familyIcon} data-family={family} aria-hidden="true">
      <Icon size={size} />
    </span>
  )
}

/**
 * Whether a bar node is a family separator. Module-level, like the
 * `DocumentToolbar` predicate it mirrors: an inline arrow here would be a
 * new function identity on every render, and `useToolbarOverflow` keys its
 * measure effect on the predicate — so the bar tore down and re-measured on
 * every render.
 */
/**
 * `forwardRef` trigger wrapper for template buttons that are both a
 * `Menu.Target` and a `Tooltip` child.
 *
 * A `Tooltip` between the menu target and the DOM node takes the ref, so
 * the menu's wiring lands on the wrong element and the menu never opens —
 * the reason variant buttons used a native `title` instead of a tooltip.
 * The wrapper forwards the merged ref (menu target + tooltip reference) to
 * the `ActionIcon`, so both anchors are the same DOM node and the tooltip
 * works beside the menu. Module-level so a button keeps its identity
 * across renders. The same composition as the document toolbar's menu
 * triggers (`document-toolbar.tsx`).
 */
const RefActionIcon = forwardRef<
  HTMLButtonElement,
  PolymorphicComponentProps<'button', ActionIconProps>
>(function RefActionIcon(props, ref) {
  return <ActionIcon ref={ref} {...props} />
})

function isTemplateSeparator(node: ReactNode): boolean {
  return (
    isValidElement(node) && (node.props as { className?: string }).className === classes.templateSep
  )
}

export function DiagramTemplateBar({
  onPick,
  embedded = false,
  language = 'mermaid'
}: {
  onPick: (source: string) => void
  /**
   * Which language's templates to offer. Defaults to Mermaid, which is what
   * the Diagram page's toolbar offers; a Diagram block in edit mode passes
   * its own language, so the bar never offers a template in a language the
   * block is not in.
   */
  language?: DiagramTemplateLanguage
  /**
   * Render inside the shared document toolbar instead of as a standalone bar.
   * The shell owns `role="toolbar"` and its accessible name, so an embedded bar
   * drops its own — two nested toolbars on one page is the defect R-A removes.
   * Every control, tooltip, family colour, test id and its own overflow stays.
   */
  embedded?: boolean
}): JSX.Element {
  const [moreOpen, setMoreOpen] = useState(false)

  const pickDefault = (id: string): void => onPick(diagramTemplateForLanguage(language, id).source)

  /**
   * The toolbar button. A template with variants opens a menu instead, so it
   * gets no click handler; one without loads its source on a single click.
   */
  const barButton = (id: string): ReactNode => {
    const def = diagramTemplateForLanguage(language, id)
    const { Icon, family } = presentationFor(id, language)
    const button = (
      <RefActionIcon
        variant="subtle"
        size={BUTTON_SIZE}
        // `familyIcon` on the button itself, not on the icon inside it, so the
        // colour comes from `currentColor` exactly as it does in the menu rows. One
        // class for all three surfaces is the point; see `TemplateFamilyIcon`.
        className={`${classes.templateButton} ${classes.familyIcon}`}
        data-family={family}
        aria-label={def.label}
        data-testid={`template-${id}`}
        // Omit `onClick` entirely for a variant button, rather than setting
        // it undefined: `Menu.Target` composes its toggle onto the Tooltip,
        // and Tooltip clones this button spreading its own props after its
        // reference props — an explicit `onClick: undefined` here would
        // overwrite the menu's toggle and the menu would never open.
        {...(hasVariants(id, language) ? {} : { onClick: () => pickDefault(id) })}
      >
        <Icon size={ICON_SIZE} />
      </RefActionIcon>
    )
    // Every template button gets a hover tooltip, including the variant
    // buttons that are `Menu.Target`s: the `forwardRef` wrapper above keeps
    // the menu anchor and the tooltip anchor on the same node, so the menu
    // still opens. (These buttons previously used a native `title` when
    // they were menu targets, because a bare Tooltip took the ref.)
    return (
      <Tooltip key={id} label={def.label} position="bottom">
        {button}
      </Tooltip>
    )
  }

  /**
   * The source a variant row loads: its own, or the template's canonical source
   * when the row is the default form. One definition per diagram, never two.
   */
  const variantSource = (id: string, variant: Variant): string =>
    variant.source ?? diagramTemplateForLanguage(language, id).source

  /** One row inside the trailing dropdown, as a real menu item. */
  const menuRow = (id: string): ReactNode => {
    const def = diagramTemplateForLanguage(language, id)
    const { Icon, family, variants } = presentationFor(id, language)
    // The same coloured glyph the bar shows, at text scale. It was a bare
    // `<Icon size={18} />` before, which Mantine painted in the default text
    // colour, so every template in this dropdown looked like every other one and
    // unlike itself on the bar.
    const section = <TemplateFamilyIcon option={{ Icon, family }} size={ROW_ICON_SIZE} />
    if (!variants || variants.length < 2) {
      return (
        <Menu.Item
          key={id}
          leftSection={section}
          data-testid={`template-row-${id}`}
          onClick={() => pickDefault(id)}
        >
          {def.label}
        </Menu.Item>
      )
    }
    // Mantine documents Menu.Sub as the supported nesting mechanism. A Menu
    // inside a Menu.Dropdown does not work: the outer dropdown's focus handling
    // fights the inner one and the submenu never opens.
    return (
      <Menu.Sub key={id} openDelay={120} closeDelay={150}>
        <Menu.Sub.Target>
          <Menu.Sub.Item leftSection={section} data-testid={`template-row-${id}`}>
            {def.label}
          </Menu.Sub.Item>
        </Menu.Sub.Target>
        <Menu.Sub.Dropdown>
          {variants.map((v) => (
            <Menu.Item
              key={v.label}
              leftSection={<span className={classes.variantMark}>{v.mark}</span>}
              data-testid={`template-variant-${id}-${v.label.replace(/\s+/g, '-')}`}
              onClick={() => onPick(variantSource(id, v))}
            >
              {v.label}
            </Menu.Item>
          ))}
        </Menu.Sub.Dropdown>
      </Menu.Sub>
    )
  }

  // Ordered by family, with a separator wherever the family changes. Separators
  // take part in the measurement so the fit calculation accounts for them.
  const ordered = diagramTemplateOptions(language).map((option) => option.id)

  // `slots[i]` records what item i is, so the overflow dropdown can be rebuilt
  // as real menu rows instead of the nodes that overflowed.
  const slots: Array<{ kind: 'template'; id: string } | { kind: 'separator'; family: Family }> = []
  const items: ReactNode[] = []
  let lastFamily: Family | null = null
  for (const id of ordered) {
    const family = presentationFor(id, language).family
    if (lastFamily !== null && family !== lastFamily) {
      slots.push({ kind: 'separator', family })
      items.push(<span className={classes.templateSep} key={`sep-${family}`} aria-hidden="true" />)
    }
    lastFamily = family
    slots.push({ kind: 'template', id })
    if (hasVariants(id, language)) {
      items.push(
        <Menu key={id} position="bottom-end" withinPortal returnFocus={false}>
          <Menu.Target>{barButton(id)}</Menu.Target>
          <Menu.Dropdown className={classes.moreMenu}>
            {presentationFor(id, language).variants?.map((v) => (
              <Menu.Item
                key={v.label}
                leftSection={<span className={classes.variantMark}>{v.mark}</span>}
                data-testid={`template-variant-${id}-${v.label.replace(/\s+/g, '-')}`}
                onClick={() => onPick(variantSource(id, v))}
              >
                {v.label}
              </Menu.Item>
            ))}
          </Menu.Dropdown>
        </Menu>
      )
    } else {
      items.push(barButton(id))
    }
  }

  // Same theme cache key as the document toolbar: a theme switch does not
  // remount the app, so cached widths must not survive it.
  const theme = useMantineTheme()
  const { split, barRef, slotProps } = useToolbarOverflow(items, {
    // The trailing button is the same width as every other control in the bar, so
    // the fit calculation budgets exactly the row it will actually occupy.
    moreButtonWidth: BUTTON_SIZE,
    // Without this the split can land immediately after a separator, and the
    // dropdown then opens on a divider with no family above it.
    isDivider: isTemplateSeparator,
    cacheKey: `${theme.primaryColor}|${theme.fontFamily}|${theme.scale}|${theme.fontSizes.sm}`
  })

  const visible = split === null ? items : items.slice(0, split)
  const overflowedSlots = split === null ? [] : slots.slice(split)

  /**
   * A control's stable identity, for the wrapper that carries its measured width.
   * Every node pushed into `items` above is keyed by its template id, so this
   * keeps a button's DOM node across a resize instead of rebuilding it, which
   * would drop the tooltip's open state and the menu's own open state with it.
   */
  const keyFor = (item: ReactNode): string =>
    isValidElement(item) && item.key !== null ? String(item.key) : ''

  return (
    <Tooltip.Group openDelay={400} closeDelay={100}>
      <div
        className={classes.templateBar}
        ref={barRef}
        {...(embedded ? {} : { role: 'toolbar', 'aria-label': UI_TEXT.diagramTemplateLabel })}
        data-testid="template-bar"
      >
        {visible.map((item, index) => (
          <span className={classes.templateSlot} key={keyFor(item)} {...slotProps(index)}>
            {item}
          </span>
        ))}
        {overflowedSlots.length > 0 ? (
          <Menu
            position="bottom-end"
            withinPortal
            opened={moreOpen}
            onChange={setMoreOpen}
            returnFocus={false}
          >
            <Menu.Target>
              <Tooltip label={UI_TEXT.toolbarMoreLabel} position="bottom">
                <RefActionIcon
                  variant="subtle"
                  size={BUTTON_SIZE}
                  className={classes.moreButton}
                  data-testid="template-more"
                  aria-label={UI_TEXT.toolbarMoreLabel}
                  onClick={() => setMoreOpen((v) => !v)}
                >
                  <IconDotsVertical size={ICON_SIZE} />
                </RefActionIcon>
              </Tooltip>
            </Menu.Target>
            {/* Real Menu.Items and Menu.Subs rather than the nodes that overflowed.
              As well as making the submenus open, this is what makes the
              dropdown reachable by keyboard: Mantine moves focus with the arrow
              keys and gives each row role="menuitem".

              `ScrollArea` wraps the rows so this dropdown carries RTWiki's
              scrollbar like every other floating list. The class on the dropdown
              keeps the single-column shape and the padding; the cap and the
              scrolling are the component's, read from `LAYOUT.panelMaxHeight`. */}
            <Menu.Dropdown className={classes.moreMenu}>
              <ScrollArea.Autosize mah={LAYOUT.panelMaxHeight} type="always" scrollbars="y">
                {overflowedSlots.map((slot) =>
                  slot.kind === 'separator' ? (
                    // Each family appears once in the ordered list, so the family
                    // names the separator uniquely - no array index needed.
                    <Menu.Divider key={`sep-${slot.family}`} />
                  ) : (
                    menuRow(slot.id)
                  )
                )}
              </ScrollArea.Autosize>
            </Menu.Dropdown>
          </Menu>
        ) : null}
      </div>
    </Tooltip.Group>
  )
}
