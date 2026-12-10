import { type BlockNoteEditor, BlockNoteSchema, type PartialBlock } from '@blocknote/core'
import { createReactInlineMathSpec, createReactMathBlockSpec } from '@blocknote/math-block'
import { createReactCalloutSpec } from './blocks/callout.js'
import { createReactDiagramSpec, createReactMindMapSpec } from './blocks/diagram.js'
import { createReactDocumentSpec } from './blocks/document-block.js'
import { createReactIncludeSpec } from './blocks/include-block.js'
import { createReactLinkedPageSpec } from './blocks/linked-page-block.js'

/**
 * The RTWiki Rich Document schema: BlockNote's default blocks plus the
 * visual knowledge blocks.
 *
 * - `mathBlock` / inline `math`: the official @blocknote/math-block 0.54
 *   integration. LaTeX lives in the block/inline node's plain-text content,
 *   so stored documents stay canonical BlockNote JSON (ADR-004) with no
 *   custom attributes and no migration.
 * - `callout`: official custom-block API with a stored `variant` prop and
 *   editable inline rich text.
 * - `documentBlock`: an attached document, with three ways to open it — view the
 *   text RTWiki extracted, view the file in a tab, or download it. It exists
 *   because BlockNote's built-in `file` block renders the name in a `div` rather
 *   than an anchor, so an attached document was not clickable at all. See ADR-016
 *   for why the view route is separate and what it costs.
 * - `diagram` / `mindMap`: one Mermaid block under two registered names. Only
 *   `diagram` is offered; `mindMap` is a read alias so documents written before
 *   the Mind Map block was retired still load as live diagrams. Both come from
 *   the single implementation in blocks/diagram.tsx.
 *
 * - `linkedPage`: a navigation card storing only a target page ID.
 * - `include`: a distinct read-only embedding of a referenced page, resolved
 *   through the shared plain-text reductions. It stores only the target ID and
 *   never mounts a second editor or autosave lifecycle.
 */
export const rtwikiBlockSchema = BlockNoteSchema.create().extend({
  blockSpecs: {
    mathBlock: createReactMathBlockSpec(),
    callout: createReactCalloutSpec(),
    diagram: createReactDiagramSpec(),
    // Read alias only. Nothing inserts or offers this type; see blocks/diagram.tsx.
    mindMap: createReactMindMapSpec(),
    linkedPage: createReactLinkedPageSpec(),
    include: createReactIncludeSpec(),
    documentBlock: createReactDocumentSpec()
  },
  inlineContentSpecs: {
    math: createReactInlineMathSpec()
  }
})

/** Every block type the editor schema understands. */
export const KNOWN_BLOCK_TYPES: ReadonlySet<string> = new Set([
  ...Object.keys(rtwikiBlockSchema.blockSchema)
])

/** The concrete RTWiki rich-editor instance type shared across UI helpers. */
export type AnyRichEditor = BlockNoteEditor<
  typeof rtwikiBlockSchema.blockSchema,
  typeof rtwikiBlockSchema.inlineContentSchema,
  typeof rtwikiBlockSchema.styleSchema
>

/** Partial block shape matching the RTWiki schema (for typed inserts). */
export type RTWikiPartialBlock = PartialBlock<
  typeof rtwikiBlockSchema.blockSchema,
  typeof rtwikiBlockSchema.inlineContentSchema,
  typeof rtwikiBlockSchema.styleSchema
>
