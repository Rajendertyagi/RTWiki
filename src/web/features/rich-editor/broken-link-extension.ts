import { parseInternalLinkHref } from '@rtwiki/shared/schemas/page-links'
import type { Node as ProseMirrorNode } from 'prosemirror-model'
import { Plugin, PluginKey } from 'prosemirror-state'
import { Decoration, DecorationSet, type EditorView } from 'prosemirror-view'

/** Class applied by ProseMirror inline decorations to broken internal wiki links. */
export const BROKEN_LINK_CLASS = 'rtwiki-broken-link'

/** Stable BlockNote extension key matching `spellcheck-extension.ts`. */
export const BROKEN_LINK_EXTENSION_KEY = 'rtwikiBrokenLinks'

const BROKEN_LINK_REFRESH_META = 'rtwikiBrokenLinksRefresh'
const brokenLinkPluginKey = new PluginKey<DecorationSet>('rtwikiBrokenLinks')

/** Shared mutable holder so the ProseMirror plugin reads the latest page-ID set without remounting. */
export interface BrokenLinkHolder {
  knownPageIds: ReadonlySet<string>
}

export function createBrokenLinkHolder(initial: ReadonlySet<string> = new Set()): BrokenLinkHolder {
  return { knownPageIds: initial }
}

/**
 * Collects inline decorations for every internal wiki link (`#/page/<id>`) whose
 * target is missing from `knownPageIds`. Pure ProseMirror document walk — no DOM
 * queries, no `MutationObserver`, and no private `domObserver` access.
 */
export function buildBrokenLinkDecorations(
  doc: ProseMirrorNode,
  knownPageIds: ReadonlySet<string>
): DecorationSet {
  const decorations: Decoration[] = []

  doc.descendants((node, pos) => {
    if (!node.isText) return true
    if (node.marks.length === 0) return false
    const linkMark = node.marks.find(
      (mark) =>
        mark.type.name === 'link' &&
        typeof mark.attrs?.href === 'string' &&
        mark.attrs.href.startsWith('#/page/')
    )
    if (!linkMark) return false

    const id = parseInternalLinkHref(String(linkMark.attrs.href))
    if (id === null || !knownPageIds.has(id)) {
      decorations.push(
        Decoration.inline(pos, pos + node.nodeSize, {
          class: BROKEN_LINK_CLASS
        })
      )
    }
    return false
  })

  return DecorationSet.create(doc, decorations)
}

/**
 * Builds a BlockNote extension factory that maintains broken-link decorations
 * through ProseMirror's native `Plugin` + `DecorationSet` lifecycle.
 */
export function createBrokenLinkExtensionFactory(holder: BrokenLinkHolder) {
  const plugin = new Plugin<DecorationSet>({
    key: brokenLinkPluginKey,
    state: {
      init(_config, state) {
        return buildBrokenLinkDecorations(state.doc, holder.knownPageIds)
      },
      apply(tr, set) {
        if (tr.getMeta(BROKEN_LINK_REFRESH_META) || tr.docChanged) {
          return buildBrokenLinkDecorations(tr.doc, holder.knownPageIds)
        }
        return set.map(tr.mapping, tr.doc)
      }
    },
    props: {
      decorations(state) {
        return brokenLinkPluginKey.getState(state) ?? DecorationSet.empty
      }
    }
  })

  return () => ({
    key: BROKEN_LINK_EXTENSION_KEY,
    prosemirrorPlugins: [plugin]
  })
}

/** Triggers a metadata-only transaction to recompute broken-link decorations when `knownPageIds` changes. */
export function refreshBrokenLinkDecorations(view: EditorView): void {
  view.dispatch(
    view.state.tr.setMeta('addToHistory', false).setMeta(BROKEN_LINK_REFRESH_META, true)
  )
}
