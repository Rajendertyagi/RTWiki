import { DIAGRAM_STARTER_SOURCE } from '@rtwiki/shared/constants'
import type { VisualPageDiagramLanguage } from '@rtwiki/shared/schemas/visual-page-content'
import { GRAPHVIZ_STARTER, PLANTUML_STARTER } from '../rich-editor/insert-blocks.js'

/**
 * The source a newly added diagram starts from, per language.
 *
 * Mermaid keeps the shared starter a brand-new page is created with, so a
 * diagram added to an existing page is immediately recognisable rather than
 * a blank or broken diagram. PlantUML/Graphviz reuse the Rich block
 * starters from `insert-blocks.ts` — one starter per language, defined once.
 */
export function starterSourceFor(language: VisualPageDiagramLanguage = 'mermaid'): string {
  switch (language) {
    case 'plantuml':
      return PLANTUML_STARTER
    case 'graphviz':
      return GRAPHVIZ_STARTER
    case 'mermaid':
      return DIAGRAM_STARTER_SOURCE
  }
}
