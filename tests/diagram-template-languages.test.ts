import { describe, expect, it } from 'bun:test'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  diagramTemplateOptions,
  diagramTemplatePresentationIds
} from '../src/web/features/rich-editor/blocks/diagram-template-catalog.js'
import {
  DIAGRAM_TEMPLATES,
  diagramTemplatesFor,
  GRAPHVIZ_STARTER,
  GRAPHVIZ_TEMPLATES,
  getInsertEntries,
  PLANTUML_STARTER,
  PLANTUML_TEMPLATES
} from '../src/web/features/rich-editor/insert-blocks.js'

/**
 * The per-language template sets (PlantUML / Graphviz starter templates).
 *
 * The properties that matter are the same ones the Mermaid set is guarded
 * by, restated per language: one catalogue per language (a chooser offering
 * another language's templates would insert a diagram that renders as an
 * error in the block's own language), a presentation entry for every
 * template (a missing icon must be a compile error, and parity here proves
 * the total maps stayed total), and distinct icons within a set (the bar
 * shows no labels at button size, so a shared glyph is indistinguishable).
 */

const SETS = [
  ['plantuml', PLANTUML_TEMPLATES],
  ['graphviz', GRAPHVIZ_TEMPLATES]
] as const

describe('per-language diagram template sets', () => {
  it('offers exactly each language’s own templates, filtered by language', () => {
    for (const [language, templates] of SETS) {
      const options = diagramTemplateOptions(language)
      expect(
        options.map((o) => o.id).sort(),
        `${language} options must be exactly its template set`
      ).toEqual(Object.keys(templates).sort())
      for (const option of options) {
        const canonical = diagramTemplatesFor(language)[option.id]
        expect(canonical, `${option.id} must exist in the ${language} set`).toBeDefined()
        expect(option.source).toBe(canonical.source)
        expect(option.label).toBe(canonical.label)
        expect(option.source.trim().length).toBeGreaterThan(0)
        expect(option.label.trim().length).toBeGreaterThan(0)
      }
    }
    // And the Mermaid set is untouched by the additions: still exactly
    // DIAGRAM_TEMPLATES, with no PlantUML/Graphviz id leaking into it.
    const mermaid = diagramTemplateOptions('mermaid')
    expect(mermaid.map((o) => o.id).sort()).toEqual(Object.keys(DIAGRAM_TEMPLATES).sort())
    expect(diagramTemplatesFor('mermaid')).toBe(DIAGRAM_TEMPLATES)
    expect(diagramTemplatesFor('plantuml')).toBe(PLANTUML_TEMPLATES)
    expect(diagramTemplatesFor('graphviz')).toBe(GRAPHVIZ_TEMPLATES)
  })

  it('keeps each language’s starter as its first template, defined once', () => {
    // starter-source.ts reads these constants for a Diagram page block's
    // initial source; the chooser's first template must be the same string,
    // not a restated copy that can drift.
    expect(PLANTUML_TEMPLATES['plantuml-sequence'].source).toBe(PLANTUML_STARTER)
    expect(GRAPHVIZ_TEMPLATES['graphviz-flowchart'].source).toBe(GRAPHVIZ_STARTER)
  })

  it('has a presentation entry for every template, and only templates, per language', () => {
    for (const [language, templates] of SETS) {
      expect(diagramTemplatePresentationIds(language).sort()).toEqual(Object.keys(templates).sort())
    }
  })

  it('uses a different icon for every template within a set', () => {
    for (const [language] of SETS) {
      const byIcon = new Map<unknown, string[]>()
      for (const option of diagramTemplateOptions(language)) {
        byIcon.set(option.Icon, [...(byIcon.get(option.Icon) ?? []), option.id])
      }
      const shared = [...byIcon.entries()]
        .filter(([, ids]) => ids.length > 1)
        .map(([_icon, ids]) => `${ids.join(' = ')}`)
      expect(shared, `${language} templates sharing one icon`).toEqual([])
    }
  })

  it('renders every icon to real SVG markup', () => {
    for (const [language] of SETS) {
      for (const option of diagramTemplateOptions(language)) {
        const markup = renderToStaticMarkup(createElement(option.Icon, { size: 24 }))
        expect(markup, `${option.id} rendered nothing`).toContain('<svg')
      }
    }
  })

  it('has no duplicate labels within a set', () => {
    for (const [language, templates] of SETS) {
      const labels = Object.values(templates).map((t) => t.label)
      const dupes = labels.filter((l, i) => labels.indexOf(l) !== i)
      expect(dupes, `${language} duplicate labels: ${dupes.join(', ')}`).toEqual([])
    }
  })
})

describe('the PlantUML/Graphviz insert entries', () => {
  // A minimal editor stub: building entries only reads the block schema.
  const editor = {
    schema: { blockSchema: { diagram: {} } },
    getTextCursorPosition: () => ({ block: { type: 'paragraph', content: '' } })
  } as never
  const entries = getInsertEntries(editor)

  it('are choosers over their own template sets, like the Mermaid entry', () => {
    const plantuml = entries.find((e) => e.key === 'insert-diagram-plantuml')
    const graphviz = entries.find((e) => e.key === 'insert-diagram-graphviz')
    expect(plantuml, 'the PlantUML entry must exist').toBeDefined()
    expect(graphviz, 'the Graphviz entry must exist').toBeDefined()
    expect((plantuml?.submenu ?? []).map((o) => o.id).sort()).toEqual(
      Object.keys(PLANTUML_TEMPLATES).sort()
    )
    expect((graphviz?.submenu ?? []).map((o) => o.id).sort()).toEqual(
      Object.keys(GRAPHVIZ_TEMPLATES).sort()
    )
    // A chooser inserts nothing until a template is picked.
    expect(plantuml?.insert).toBeUndefined()
    expect(graphviz?.insert).toBeUndefined()
    expect(typeof plantuml?.insertSource).toBe('function')
    expect(typeof graphviz?.insertSource).toBe('function')
    // Toolbar-only, so the slash menu keeps listing block types.
    expect(plantuml?.surfaces).toEqual(['toolbar'])
    expect(graphviz?.surfaces).toEqual(['toolbar'])
  })

  it('inserts the chosen source in its own language', () => {
    const inserted: unknown[] = []
    const recordingEditor = {
      schema: { blockSchema: { diagram: {} } },
      getTextCursorPosition: () => ({ block: { type: 'paragraph', content: '' } }),
      updateBlock: (_block: unknown, next: unknown) => inserted.push(next)
    } as never
    const recordingEntries = getInsertEntries(recordingEditor)
    const plantuml = recordingEntries.find((e) => e.key === 'insert-diagram-plantuml')
    const graphviz = recordingEntries.find((e) => e.key === 'insert-diagram-graphviz')
    plantuml?.insertSource?.(recordingEditor, PLANTUML_TEMPLATES['plantuml-gantt'].source)
    graphviz?.insertSource?.(recordingEditor, GRAPHVIZ_TEMPLATES['graphviz-neato'].source)
    expect(inserted).toEqual([
      {
        type: 'diagram',
        props: { language: 'plantuml' },
        content: PLANTUML_TEMPLATES['plantuml-gantt'].source
      },
      {
        type: 'diagram',
        props: { language: 'graphviz' },
        content: GRAPHVIZ_TEMPLATES['graphviz-neato'].source
      }
    ])
  })
})
