import { Button, Group, Select } from '@mantine/core'
import { IconPlus } from '@tabler/icons-react'

import { UI_TEXT } from '../../config/index.js'
import { type DiagramLanguage, isDiagramLanguage } from '../rich-editor/blocks/diagram-render.js'
import { DiagramTemplateBar } from '../rich-editor/blocks/diagram-template-bar.js'
import type { EditorCapabilities } from '../workspace/capabilities.js'
import { DocumentToolbar } from '../workspace/document-toolbar.js'
import classes from './diagram-toolbar.module.css'
import type { DiagramCreateActions } from './mermaid-workspace.js'

/**
 * The Diagram page's controls, in the one shared toolbar shell.
 *
 * Both the normal workspace and the full-screen overlay render this same
 * component, so fullscreen keeps the shell instead of replacing it with a
 * different strip of icons (F11). The page has no formatting commands; its
 * creation actions ride in the shell's trailing slot, and the template bar
 * keeps its own measured overflow inside that slot.
 */
const DIAGRAM_CAPABILITIES: EditorCapabilities = { commands: {}, state: () => ({}) }

/**
 * The one per-block language selector, used in the workspace edit bar (edit mode only).
 * Switching keeps the block's source text verbatim; the caller persists the
 * new language and the canvas re-renders in it.
 */
export function DiagramLanguageSelect({
  language,
  onChange,
  testId
}: {
  language: DiagramLanguage
  onChange: (language: DiagramLanguage) => void
  testId: string
}): JSX.Element {
  return (
    <Select
      size="xs"
      label={UI_TEXT.diagramLanguageLabel}
      value={language}
      onChange={(value) => {
        if (isDiagramLanguage(value)) onChange(value)
      }}
      data={[
        { value: 'mermaid', label: UI_TEXT.diagramLanguageMermaid },
        { value: 'plantuml', label: UI_TEXT.diagramLanguagePlantuml },
        { value: 'graphviz', label: UI_TEXT.diagramLanguageGraphviz }
      ]}
      data-testid={testId}
    />
  )
}

export function DiagramToolbar({ actions }: { actions: DiagramCreateActions }): JSX.Element {
  return (
    <DocumentToolbar
      capabilities={DIAGRAM_CAPABILITIES}
      testId="diagram-toolbar"
      trailingFill
      trailing={
        <Group gap="xs" wrap="nowrap" className={classes.createRow}>
          <Button
            size="compact-sm"
            variant="light"
            className={classes.addButton}
            leftSection={<IconPlus size={14} />}
            onClick={actions.addDiagram}
            // Disabled rather than failing on click: the cap is a real limit
            // and the control should say so instead of doing nothing.
            disabled={!actions.canAdd}
            data-testid="diagram-add-block"
          >
            {UI_TEXT.diagramAddBlockLabel}
          </Button>
          <DiagramTemplateBar embedded onPick={actions.pickTemplate} />
        </Group>
      }
    />
  )
}
