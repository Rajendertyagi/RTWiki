import { plainContentToString } from '@blocknote/core'
import { createReactBlockSpec } from '@blocknote/react'
import { type DiagramLanguage, isDiagramLanguage } from './diagram-render.js'
import { MermaidBlockView } from './mermaid-block-view.js'

/** The registered Mermaid/diagram block type name. */
export type MermaidBlockType = 'diagram'

/**
 * Container dimensions persist as pixel strings ('' = auto) so reload and
 * duplicate preserve sizes; existing documents without these props fall back to
 * the defaults — no migration, fully compatible. `language` defaults to
 * Mermaid, so documents written before PlantUML/Graphviz existed render
 * exactly as they did.
 */
const SIZE_PROPS = {
  width: { default: '' },
  height: { default: '' },
  language: { default: 'mermaid' }
} as const

/**
 * The view both specs render, so the two cannot drift apart.
 *
 * It is reached through a component rather than a shared factory because
 * `createReactBlockSpec` infers the block type from a literal in `config.type`,
 * and every downstream type — `block.props.width`, the plain-content union — is
 * then derived from that literal. A factory parameterised by the type leaves all
 * of them unresolved, so the two casts below are the price of writing the render
 * body once. Writing it twice is the alternative, and that is how the retired
 * blocks/mindmap.tsx came to disagree with blocks/diagram.tsx in the first place.
 */
function MermaidBlockSurface({
  blockId,
  content,
  props,
  blockType,
  editor,
  contentRef,
  onCommitSize,
  onCommitLanguage
}: {
  blockId: string
  content: unknown
  props: { width: string; height: string; language: string }
  blockType: MermaidBlockType
  editor: unknown
  contentRef: (element: HTMLElement | null) => void
  onCommitSize: (width: string, height: string) => void
  onCommitLanguage: (language: DiagramLanguage) => void
}) {
  return (
    <MermaidBlockView
      blockId={blockId}
      source={plainContentToString(content as never)}
      blockType={blockType}
      editor={editor as never}
      contentRef={contentRef}
      width={props.width}
      height={props.height}
      onCommitSize={onCommitSize}
      language={isDiagramLanguage(props.language) ? props.language : 'mermaid'}
      onCommitLanguage={onCommitLanguage}
    />
  )
}

/**
 * The Mermaid diagram block RTWiki offers. The diagram source is the block's
 * plain-text content, so stored documents stay canonical BlockNote JSON with no
 * custom attributes and no migration. Rendering goes through RTWiki's secure
 * Mermaid pipeline (fixed strict config, deterministic IDs, sanitized SVG).
 */
export const createReactDiagramSpec = () =>
  createReactBlockSpec(
    { type: 'diagram', propSchema: SIZE_PROPS, content: 'plain' },
    {
      render: ({ block, editor, contentRef }) => (
        <MermaidBlockSurface
          blockId={block.id}
          content={block.content}
          props={block.props as { width: string; height: string; language: string }}
          blockType="diagram"
          editor={editor}
          contentRef={contentRef}
          onCommitSize={(width, height) =>
            editor.updateBlock(block, { props: { ...block.props, width, height } })
          }
          onCommitLanguage={(language) =>
            editor.updateBlock(block, { props: { ...block.props, language } })
          }
        />
      )
    }
  )()


