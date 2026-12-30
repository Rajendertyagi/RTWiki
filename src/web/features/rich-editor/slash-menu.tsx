import { combineByGroup, filterSuggestionItems } from '@blocknote/core'
import { getMathSlashMenuItems } from '@blocknote/math-block'
import {
  type DefaultReactSuggestionItem,
  getDefaultReactSlashMenuItems,
  SuggestionMenuController
} from '@blocknote/react'
import type { JSX } from 'react'
import { useMemo } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { listRichSnippets, type SnippetBlocksOption } from '../snippets/snippet-sources.js'
import { useSnippetDocuments } from '../snippets/use-snippet-documents.js'
import { getInsertEntries, runInsertEntry } from './insert-blocks.js'
import type { AnyRichEditor } from './schema.js'
import { filterLinkablePages, insertWikiLink, type LinkablePage } from './wiki-link.js'

/**
 * The Rich Document slash menu: BlockNote's default items plus the official
 * math items plus RTWiki's insertions that belong on this surface.
 *
 * Entries are shared with the toolbar Insert menu via insert-blocks.ts, so the
 * content of an insertion is defined once. The *set* is not shared: an entry
 * declares its own surfaces, and this menu keeps the ones that include `slash`.
 * The Mermaid chooser is toolbar-only, because a slash menu lists block types
 * and a library of Mermaid templates is not a list of block types.
 */
export function getRTWikiSlashMenuItems(
  editor: AnyRichEditor
): ReturnType<typeof getDefaultReactSlashMenuItems> {
  const defaults = getDefaultReactSlashMenuItems(editor)
  const mathItems = getMathSlashMenuItems(editor)
  const insertItems = getInsertEntries(editor)
    .filter((entry) => entry.surfaces?.includes('slash') ?? true)
    .map((entry) => ({
      title: entry.label,
      subtext: undefined,
      // The run names the block family, which is what the slash menu groups by.
      group: entry.run === 'callout' ? 'Callouts' : 'Insert',
      onItemClick: () => {
        runInsertEntry(editor, entry)
      },
      aliases: [entry.key]
    }))
  // Grouped composition keeps BlockNote's default ordering intact while the
  // visual blocks form their own groups directly after the defaults.
  return [...combineByGroup(defaults, mathItems), ...insertItems]
}

/**
 * Renders the slash menu inside a BlockNoteView. Drop this component as a
 * child of BlockNoteView to enable "/" insertions with the RTWiki entries.
 */
export function RTSuggestionMenu({ editor }: { editor: AnyRichEditor }): JSX.Element {
  const getItems = useMemo(() => {
    const items = getRTWikiSlashMenuItems(editor)
    return async (query: string) => filterSuggestionItems(items, query)
  }, [editor])
  return <SuggestionMenuController triggerCharacter="/" getItems={getItems} />
}

/**
 * The `[[` wiki-link menu: typing two opening brackets near the caret opens
 * a searchable page picker. Arrow keys navigate, Enter inserts the selected
 * page as an internal link (ID-stored, title-displayed), Escape closes.
 * Pages are never created implicitly; virtual HTML subfiles do not exist
 * here because only real pages arrive in `pages`.
 */
export function RTWikiLinkMenu({
  editor,
  pages
}: {
  editor: AnyRichEditor
  pages: LinkablePage[]
}): JSX.Element {
  const getItems = useMemo(() => {
    return async (query: string) =>
      filterLinkablePages(pages, query).map(
        (page): DefaultReactSuggestionItem => ({
          title: page.title || UI_TEXT.untitledPage,
          aliases: [page.id],
          onItemClick: () => insertWikiLink(editor, page)
        })
      )
  }, [editor, pages])
  return <SuggestionMenuController triggerCharacter="[[" getItems={getItems} />
}

/**
 * Inserts a rich snippet's blocks after the caret block.
 *
 * BlockNote's suggestion-menu wrapper clears the `/snippet` trigger text
 * (and any query typed after it) before `onItemClick` runs, so the caret
 * block is the block the trigger was typed in, with the trigger already
 * removed. The snippet blocks therefore land immediately after it — the
 * same `insertBlocks(blocks, caretBlock, 'after')` shape the Insert-menu
 * entries in insert-blocks.ts use. An empty block list or a missing caret
 * block is a no-op: `listRichSnippets` already excludes empty documents,
 * so this guard only covers a snippet list that changed under the menu.
 */
function insertSnippetBlocks(editor: AnyRichEditor, snippet: SnippetBlocksOption): void {
  if (snippet.blocks.length === 0) return
  const caretBlock = editor.getTextCursorPosition().block
  if (!caretBlock) return
  editor.insertBlocks(snippet.blocks as never, caretBlock, 'after')
}

/**
 * The `/snippet` rich-snippet menu (plan F2 / T3): typing `/snippet` near
 * the caret opens a searchable picker of rich snippet pages; picking one
 * inserts a copy of its blocks after the caret block. There is no live
 * link back — editing the snippet page later never rewrites this document.
 *
 * `/snippet` is a multi-character trigger, which BlockNote supports with
 * longest-match precedence over the single-character `/` slash menu, so
 * typing the full word hands over from the slash menu to this one. When
 * no rich snippet exists the controller is not mounted at all, so the
 * trigger is never registered and `/` keeps its ordinary slash behaviour
 * instead of opening an empty menu.
 */
export function RTWikiSnippetMenu({
  editor,
  pages
}: {
  editor: AnyRichEditor
  pages: LinkablePage[]
}): JSX.Element | null {
  const hydratedPages = useSnippetDocuments(pages, 'rich')
  const richSnippets = useMemo(() => listRichSnippets(hydratedPages), [hydratedPages])
  const hasPendingRichSnippet = useMemo(
    () =>
      hydratedPages.some(
        (page) =>
          page.isSnippet &&
          page.pageType === 'rich' &&
          !page.deletedAt &&
          page.content === undefined
      ),
    [hydratedPages]
  )
  const hasSnippets = richSnippets.length > 0 || hasPendingRichSnippet
  const getItems = useMemo(() => {
    return async (query: string) => {
      const q = query.trim().toLowerCase()
      return richSnippets
        .filter((snippet) => q === '' || snippet.title.toLowerCase().includes(q))
        .slice(0, 8)
        .map(
          (snippet): DefaultReactSuggestionItem => ({
            title: snippet.title,
            aliases: [snippet.id],
            onItemClick: () => insertSnippetBlocks(editor, snippet)
          })
        )
    }
  }, [editor, richSnippets])
  if (!hasSnippets) return null
  return <SuggestionMenuController triggerCharacter="/snippet" getItems={getItems} />
}
