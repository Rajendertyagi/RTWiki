import {
  Alert,
  Button,
  Group,
  Modal,
  Radio,
  SimpleGrid,
  Stack,
  Text,
  TextInput
} from '@mantine/core'
import { FILE_NOTE_UPLOAD_ACCEPT_ATTRIBUTE } from '@rtwiki/shared/attachments/document-formats.js'
import type { PageSummary, PageType } from '@rtwiki/shared/contracts/pages'
import type { BlankOfficeKind } from '@rtwiki/shared/office/blank-office-file.js'
import { IconAlertCircle } from '@tabler/icons-react'
import { type ChangeEvent, useEffect, useRef, useState } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { useMediaQueryBelow } from '../../hooks/use-media-query.js'
import { listPages } from '../../services/pages-api.js'
import { RICH_TEMPLATES, type RichTemplateKey } from '../rich-editor/rich-templates.js'
import { PAGE_TYPE_REGISTRY } from './page-type-registry.js'

/**
 * Viewport width at or below which the dialog switches to full-screen.
 *
 * Named rather than inlined so the media query and the test share one value.
 * Below this width a centred `size="md"` modal leaves too little room for the
 * two-column grids, so the dialog fills the viewport and scrolls internally.
 */
const FULL_SCREEN_BREAKPOINT_PX = 520

const TEMPLATE_OPTIONS = (Object.keys(RICH_TEMPLATES) as RichTemplateKey[]).map((key) => ({
  value: key,
  label: UI_TEXT[RICH_TEMPLATES[key].labelKey]
}))

interface NewPageDialogProps {
  opened: boolean
  onClose: () => void
  onCreate: (
    title: string,
    pageType: PageType,
    template?: RichTemplateKey,
    templateId?: string
  ) => Promise<void>
  /**
   * Creates a blank Office file note (Track B). Shown only when the File
   * Note type is selected; receives the dialog's current trimmed title
   * (empty when the field is blank, so the caller falls back to the blank
   * display name).
   */
  onCreateBlank?: (kind: BlankOfficeKind, title: string) => Promise<void>
  /**
   * One-step upload (Track F): stores the picked file as a new File Note in a
   * single preview → confirm run, with no second question. Shown only when the
   * File Note type is selected; receives the dialog's current trimmed title
   * (empty when blank, so the caller falls back to the filename stem). Must
   * reject on failure so the dialog can show the error in place and stay open.
   */
  onUploadFile?: (file: File, title: string) => Promise<void>
  initialType?: PageType
}

export function NewPageDialog({
  opened,
  onClose,
  onCreate,
  onCreateBlank,
  onUploadFile,
  initialType = 'rich'
}: NewPageDialogProps): JSX.Element {
  const [title, setTitle] = useState('')
  const [pageType, setPageType] = useState<PageType>(initialType)
  const [template, setTemplate] = useState<RichTemplateKey>('blank')
  const [userTemplates, setUserTemplates] = useState<PageSummary[]>([])
  const [userTemplateId, setUserTemplateId] = useState<string | null>(null)
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const isNarrow = useMediaQueryBelow(FULL_SCREEN_BREAKPOINT_PX)

  useEffect(() => {
    if (opened) {
      setTitle('')
      setPageType(initialType)
      setTemplate('blank')
      setUserTemplateId(null)
      setError(null)
      setSubmitting(false)
      // User-defined templates for the picker, fetched dialog-locally on open
      // through the same list endpoint (template=true filter). A failed fetch
      // leaves the built-in presets working; it never blocks creation.
      let cancelled = false
      listPages(undefined, { template: true, limit: 100 })
        .then((result) => {
          if (!cancelled) setUserTemplates(result.pages)
        })
        .catch(() => {
          if (!cancelled) setUserTemplates([])
        })
      return () => {
        cancelled = true
      }
    }
  }, [opened, initialType])

  // The picker is filtered by the selected type, so a chosen user template's
  // type always matches; the server still lets the template win on create.
  const visibleUserTemplates = userTemplates.filter((t) => t.pageType === pageType)

  const handleSubmit = async (): Promise<void> => {
    // The title field's Enter key calls this directly, bypassing the Create
    // button's `loading` disable. Guard here so rapid Enter presses cannot
    // issue duplicate creates while one is in flight.
    if (submitting) return
    const trimmed = title.trim()
    if (!trimmed) {
      setError(UI_TEXT.titleRequired)
      return
    }
    if (trimmed.length > 200) {
      setError(UI_TEXT.titleTooLong)
      return
    }
    setSubmitting(true)
    setError(null)
    try {
      if (userTemplateId !== null) {
        await onCreate(trimmed, pageType, undefined, userTemplateId)
      } else {
        await onCreate(trimmed, pageType, pageType === 'rich' ? template : undefined)
      }
      onClose()
    } catch (err) {
      const message = err instanceof Error ? err.message : UI_TEXT.errorCreatingPage
      setError(message)
    } finally {
      setSubmitting(false)
    }
  }

  const handleCreateBlank = async (kind: BlankOfficeKind): Promise<void> => {
    if (submitting || !onCreateBlank) return
    setSubmitting(true)
    setError(null)
    try {
      await onCreateBlank(kind, title.trim())
      onClose()
    } catch (err) {
      const message = err instanceof Error ? err.message : UI_TEXT.errorCreatingPage
      setError(message)
    } finally {
      setSubmitting(false)
    }
  }

  const handleUploadFile = async (file: File): Promise<void> => {
    if (submitting || !onUploadFile) return
    setSubmitting(true)
    setError(null)
    try {
      await onUploadFile(file, title.trim())
      onClose()
    } catch (err) {
      const message = err instanceof Error ? err.message : UI_TEXT.errorCreatingPage
      setError(message)
    } finally {
      setSubmitting(false)
    }
  }

  const handleFileInputChange = (event: ChangeEvent<HTMLInputElement>): void => {
    const file = event.currentTarget.files?.[0]
    // Reset so picking the same file again after an error re-fires `change`.
    event.currentTarget.value = ''
    if (file) void handleUploadFile(file)
  }

  return (
    <Modal
      opened={opened}
      // Dismissal (X, Escape, overlay) is disabled while a create/upload is in
      // flight (Track F decision): closing mid-flight would strand the result
      // behind a closed dialog. The guarded onClose covers the X button, which
      // Mantine routes through the same prop; Cancel is disabled separately.
      onClose={() => {
        if (!submitting) onClose()
      }}
      closeOnEscape={!submitting}
      closeOnClickOutside={!submitting}
      title={UI_TEXT.newPageTitle}
      centered
      size="md"
      fullScreen={isNarrow}
    >
      <Stack gap="md">
        {error ? (
          <Alert icon={<IconAlertCircle size={16} />} color="red" variant="light">
            {error}
          </Alert>
        ) : null}

        <TextInput
          label={UI_TEXT.titleLabel}
          placeholder={UI_TEXT.titlePlaceholder}
          value={title}
          onChange={(event) => setTitle(event.currentTarget.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter') handleSubmit()
          }}
          // BOTH are required, and `autoFocus` alone is not sufficient.
          //
          // Mantine's `Modal` wraps its content in a focus trap
          // (`useFocusTrap`, node_modules/@mantine/hooks) that picks an initial
          // target on a `setTimeout(0)`, i.e. one macrotask AFTER React has
          // already applied `autoFocus`. Its selection is: an element carrying
          // `data-autofocus`, else the first tabbable descendant. This Modal
          // renders a `title`, so `withCloseButton` defaults to true and the
          // close button precedes the body in DOM order - it was therefore
          // first tabbable, and the trap moved focus onto the CLOSE BUTTON.
          //
          // The consequence is the same one the Ctrl+K finder had and fixed in
          // f145259: the first characters of a title were swallowed, and any
          // Space activated the focused button. Here that means `onClose` fired
          // and the dialog vanished mid-title - no data loss, since a title is
          // not a document, but the field looks like it is ignoring the
          // keyboard. `data-autofocus` makes the trap and `autoFocus` agree;
          // `autoFocus` stays as the fallback for a no-trap render.
          //
          // The finder's other half - the editor's focus poll reclaiming the
          // caret from a button while a dialog is open - is already in place
          // (`rich-editor.tsx:423`), so it does not need repeating here.
          data-autofocus
          autoFocus
          maxLength={200}
          aria-label={UI_TEXT.titleLabel}
        />

        <Radio.Group
          label={UI_TEXT.typeLabel}
          value={pageType}
          onChange={(v) => {
            setPageType(v as PageType)
            // A user-template selection belongs to the type it was picked
            // under; changing type clears it rather than carrying a stale id.
            setUserTemplateId(null)
          }}
        >
          <SimpleGrid cols={2} spacing="sm" mt="xs">
            {Object.values(PAGE_TYPE_REGISTRY)
              .filter((meta) => meta.editor !== null)
              .map((meta) => (
                <Radio
                  key={meta.id}
                  value={meta.id}
                  label={UI_TEXT[meta.labelKey]}
                  data-testid={`new-page-type-${meta.id}`}
                />
              ))}
          </SimpleGrid>
        </Radio.Group>

        {pageType === 'rich' ? (
          <Stack gap={4}>
            <Text size="sm" fw={500}>
              {UI_TEXT.richTemplateLabel}
            </Text>
            {/*
             * A 2x2 grid of toggle buttons replaces the old full-width
             * SegmentedControl, which clipped "Revision Sheet" at narrow
             * widths. `aria-pressed` exposes the single selection to assistive
             * tech; `variant` paints it with Mantine theme tokens only.
             *
             * Unselected buttons use `default`, not `light`. `light` derives its
             * fill from the theme's primary accent, and a monochrome accent
             * (Vercel) resolves to a dark fill with black text in the light
             * scheme — unreadable. `default` uses Mantine's neutral surface and
             * its paired text token, which stay legible in every theme/scheme.
             */}
            <SimpleGrid cols={2} spacing="sm" role="group" aria-label={UI_TEXT.richTemplateLabel}>
              {TEMPLATE_OPTIONS.map((option) => {
                const selected = template === option.value
                return (
                  <Button
                    key={option.value}
                    fullWidth
                    variant={selected ? 'filled' : 'default'}
                    aria-pressed={selected}
                    data-testid={`new-page-template-${option.value}`}
                    onClick={() => {
                      setTemplate(option.value)
                      setUserTemplateId(null)
                    }}
                  >
                    {option.label}
                  </Button>
                )
              })}
            </SimpleGrid>
          </Stack>
        ) : null}

        {visibleUserTemplates.length > 0 ? (
          <Stack gap={4}>
            <Text size="sm" fw={500}>
              {UI_TEXT.yourTemplates}
            </Text>
            <SimpleGrid cols={2} spacing="sm" role="group" aria-label={UI_TEXT.yourTemplates}>
              {visibleUserTemplates.map((userTemplate) => {
                const selected = userTemplateId === userTemplate.id
                return (
                  <Button
                    key={userTemplate.id}
                    fullWidth
                    variant={selected ? 'filled' : 'default'}
                    aria-pressed={selected}
                    data-testid={`new-page-user-template-${userTemplate.id}`}
                    onClick={() => {
                      if (selected) {
                        setUserTemplateId(null)
                      } else {
                        setUserTemplateId(userTemplate.id)
                        setPageType(userTemplate.pageType)
                      }
                    }}
                  >
                    {userTemplate.title || UI_TEXT.untitledPage}
                  </Button>
                )
              })}
            </SimpleGrid>
          </Stack>
        ) : null}

        {pageType === 'file' && onCreateBlank ? (
          <Group gap="sm" wrap="wrap">
            <Button
              variant="light"
              disabled={submitting}
              onClick={() => void handleCreateBlank('docx')}
              data-testid="new-page-blank-docx"
            >
              {UI_TEXT.fileNoteNewDocument}
            </Button>
            <Button
              variant="light"
              disabled={submitting}
              onClick={() => void handleCreateBlank('xlsx')}
              data-testid="new-page-blank-xlsx"
            >
              {UI_TEXT.fileNoteNewSpreadsheet}
            </Button>
            <Button
              variant="light"
              disabled={submitting}
              onClick={() => void handleCreateBlank('pptx')}
              data-testid="new-page-blank-pptx"
            >
              {UI_TEXT.fileNoteNewPresentation}
            </Button>
          </Group>
        ) : null}

        {pageType === 'file' && onUploadFile ? (
          <Stack gap={4}>
            <Group gap="sm" wrap="wrap">
              <Button
                variant="light"
                disabled={submitting}
                onClick={() => fileInputRef.current?.click()}
                data-testid="new-page-upload-file"
              >
                {UI_TEXT.fileNoteUploadFile}
              </Button>
            </Group>
            <Text size="xs" c="dimmed" data-testid="new-page-upload-hint">
              {UI_TEXT.fileNoteUploadHint}
            </Text>
            <input
              ref={fileInputRef}
              type="file"
              hidden
              accept={FILE_NOTE_UPLOAD_ACCEPT_ATTRIBUTE}
              onChange={handleFileInputChange}
              data-testid="new-page-upload-input"
              aria-label={UI_TEXT.fileNoteUpload}
            />
          </Stack>
        ) : null}

        <Group justify="flex-end" gap="sm">
          {/* Cancel stays disabled while submitting: closing mid-flight would
              unmount the dialog and strand the in-flight create, whose result
              could then select a page behind a closed dialog. The Create button's
              `loading` state blocks its own re-entry; this blocks the other exit. */}
          <Button variant="subtle" onClick={onClose} disabled={submitting}>
            {UI_TEXT.cancelButton}
          </Button>
          <Button onClick={handleSubmit} loading={submitting}>
            {UI_TEXT.createButton}
          </Button>
        </Group>
      </Stack>
    </Modal>
  )
}
