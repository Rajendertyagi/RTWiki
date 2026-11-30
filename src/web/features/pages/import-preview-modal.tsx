import {
  Alert,
  Badge,
  Button,
  Group,
  Loader,
  Modal,
  Select,
  Stack,
  Text,
  TextInput
} from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages.js'
import type { ImportIntent, ImportItemFields } from '@rtwiki/shared/schemas/import.js'
import { IMPORT_INTENTS } from '@rtwiki/shared/schemas/import.js'
import { CreatePageSchema, PAGE_TYPES } from '@rtwiki/shared/schemas/pages.js'
import { IconAlertCircle, IconFileImport } from '@tabler/icons-react'
import { useEffect, useMemo, useState } from 'react'
import { PageTypeBadge, pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'
import type { ImportPreview } from '../../services/import-api.js'

/** Byte units, named so the formatter holds no unexplained literals. */
const BYTES_PER_KB = 1024
const BYTES_PER_MB = BYTES_PER_KB * 1024

function formatSize(bytes: number): string {
  if (bytes >= BYTES_PER_MB) return `${(bytes / BYTES_PER_MB).toFixed(1)} MB`
  if (bytes >= BYTES_PER_KB) return `${(bytes / BYTES_PER_KB).toFixed(1)} KB`
  return `${bytes} B`
}

function intentLabel(intent: ImportIntent | undefined): string {
  if (intent === 'attach') return UI_TEXT.importPreviewIntentAttach
  if (intent === 'file-note') return UI_TEXT.importPreviewIntentFileNote
  return UI_TEXT.importPreviewIntentConvert
}

const INTENT_OPTIONS: Array<{ value: ImportIntent; label: string }> = IMPORT_INTENTS.map(
  (intent) => ({ value: intent, label: intentLabel(intent) })
)

/**
 * Convert targets the user can pick explicitly. `file` is handled by the
 * File Note intent; `diagram` and `render` cannot be produced from a file
 * import conversion and are rejected server-side with a clear message.
 */
const CONVERT_TARGET_TYPES: readonly PageType[] = PAGE_TYPES.filter(
  (type) => type !== 'file' && type !== 'diagram' && type !== 'render'
)

const TARGET_OPTIONS: Array<{ value: PageType; label: string }> = CONVERT_TARGET_TYPES.map(
  (pageType) => ({ value: pageType, label: pageTypeLabel(pageType) })
)

function isImportIntent(value: string | null): value is ImportIntent {
  return value !== null && (IMPORT_INTENTS as readonly string[]).includes(value)
}

function isPageType(value: string | null): value is PageType {
  return value !== null && (PAGE_TYPES as readonly string[]).includes(value)
}

interface ImportPreviewModalProps {
  opened: boolean
  preview: ImportPreview | null
  confirming: boolean
  repreviewing?: boolean
  error?: string | null
  onConfirm: (items: ImportItemFields[]) => void
  onCancel: () => void
  onRepreview?: (items: ImportItemFields[]) => void
  onDismissError?: () => void
}

/**
 * The preview-before-confirm gate for file import.
 *
 * Cancellation is deliberately just `onCancel`: no confirm request is made, so
 * the server creates no page or attachment. The caller may fire a best-effort
 * discard to release the in-memory preview, but this modal only decides whether
 * to spend the one-time preview id.
 *
 * Phase 2 adds an optional per-item page-title rename (the original filename in
 * attachment metadata and provenance is never touched) and surfaces every
 * routing/conversion warning here rather than only in a log. Intent/target
 * choices are sent at preview time and re-previewed when changed; confirm only
 * echoes the previewed choice.
 */
export function ImportPreviewModal({
  opened,
  preview,
  confirming,
  repreviewing = false,
  error = null,
  onConfirm,
  onCancel,
  onRepreview,
  onDismissError
}: ImportPreviewModalProps): JSX.Element {
  // Two identical files produce identical descriptors, so a key derived from
  // their fields can collide. Generate one stable id per page for the lifetime
  // of this preview instead; it changes only when a new preview is supplied.
  const pages = useMemo(
    () => (preview?.pages ?? []).map((page) => ({ page, key: crypto.randomUUID() })),
    [preview]
  )

  // Rename drafts are local to this preview. A new preview resets them so a
  // stale title can never be applied to a different set of files.
  const [titles, setTitles] = useState<string[]>([])
  const [intents, setIntents] = useState<ImportIntent[]>([])
  const [targets, setTargets] = useState<Array<PageType | null>>([])
  useEffect(() => {
    const nextPages = preview?.pages ?? []
    setTitles(nextPages.map((page) => page.title))
    setIntents(
      nextPages.map((page) => page.intent ?? (page.targetType === null ? 'attach' : 'convert'))
    )
    setTargets(nextPages.map((page) => page.targetType ?? null))
  }, [preview])

  const titleErrors = titles.map((title) => CreatePageSchema.shape.title.safeParse(title).success)
  const hasInvalidTitle = titleErrors.some((valid) => !valid)

  const buildItems = (
    nextIntents: ImportIntent[],
    nextTargets: Array<PageType | null>,
    nextTitles: string[]
  ): ImportItemFields[] =>
    pages.map(({ page }, index) => {
      const title = nextTitles[index] ?? page.title
      const intent = nextIntents[index] ?? page.intent ?? 'convert'
      const targetType = nextTargets[index] ?? page.targetType ?? null
      const item: ImportItemFields = { intent }
      if (title !== page.title) item.title = title
      if (intent === 'convert' && targetType !== null) item.targetType = targetType
      if (intent === 'file-note') item.targetType = 'file'
      return item
    })

  const handleConfirm = (): void => {
    onConfirm(buildItems(intents, targets, titles))
  }

  const handleIntentChange = (index: number, value: string | null): void => {
    if (!isImportIntent(value)) return
    const nextIntents = intents.map((current, i) => (i === index ? value : current))
    const nextTargets = targets.map((current, i) => {
      if (i !== index) return current
      if (value === 'attach') return null
      if (value === 'file-note') return 'file'
      return current && current !== 'file' ? current : 'markdown'
    })
    setIntents(nextIntents)
    setTargets(nextTargets)
    onRepreview?.(buildItems(nextIntents, nextTargets, titles))
  }

  const handleTargetChange = (index: number, value: string | null): void => {
    if (!isPageType(value)) return
    const nextTargets = targets.map((current, i) => (i === index ? value : current))
    setTargets(nextTargets)
    onRepreview?.(buildItems(intents, nextTargets, titles))
  }

  return (
    <Modal opened={opened} onClose={onCancel} title={UI_TEXT.importPreviewTitle} centered size="md">
      <Stack gap="md">
        <Text size="sm" c="dimmed">
          {UI_TEXT.importPreviewDescription}
        </Text>

        <Text size="sm" fw={600}>
          {UI_TEXT.importPreviewProposedLabel}
        </Text>

        {pages.map(({ page, key }, index) => {
          const intent = intents[index] ?? page.intent ?? 'convert'
          const targetType = targets[index] ?? page.targetType ?? null
          return (
            <Stack key={key} gap="xs">
              <Group gap="sm" justify="space-between" wrap="nowrap">
                <Group gap="xs" wrap="nowrap">
                  <IconFileImport size={18} aria-hidden="true" />
                  <Text size="sm" fw={600}>
                    {page.title}
                  </Text>
                </Group>
                <Group gap="xs" wrap="nowrap">
                  <Badge variant="light" color="blue">
                    {intentLabel(intent)}
                  </Badge>
                  {targetType !== null ? <PageTypeBadge pageType={targetType} /> : null}
                  <Text size="xs" c="dimmed">
                    {formatSize(page.byteSize)}
                  </Text>
                </Group>
              </Group>
              <Text size="xs" c="dimmed">
                {page.originalName} · {page.mimeType}
                {page.detectedFormat !== undefined && page.detectedFormat !== page.mimeType
                  ? ` · ${page.detectedFormat}`
                  : ''}
              </Text>
              <Group gap="sm" grow>
                <Select
                  label={UI_TEXT.importPreviewIntentLabel}
                  data={INTENT_OPTIONS}
                  value={intent}
                  onChange={(value) => handleIntentChange(index, value)}
                  disabled={confirming || repreviewing}
                  allowDeselect={false}
                />
                {intent === 'convert' ? (
                  <Select
                    label={UI_TEXT.importPreviewTargetLabel}
                    data={TARGET_OPTIONS}
                    value={targetType ?? 'markdown'}
                    onChange={(value) => handleTargetChange(index, value)}
                    disabled={confirming || repreviewing}
                    allowDeselect={false}
                  />
                ) : null}
              </Group>
              {intent === 'attach' ? (
                <Text size="xs" c="dimmed">
                  {UI_TEXT.importPreviewAttachHint}
                </Text>
              ) : null}
              {intent === 'file-note' ? (
                <Text size="xs" c="dimmed">
                  {UI_TEXT.importPreviewFileNoteHint}
                </Text>
              ) : null}
              {intent !== 'attach' ? (
                <TextInput
                  label={UI_TEXT.importPreviewRenameLabel}
                  placeholder={UI_TEXT.importPreviewRenamePlaceholder}
                  value={titles[index] ?? page.title}
                  onChange={(event) => {
                    // React clears `currentTarget` once the handler returns, and
                    // the state updater runs later during render. Read the value
                    // now, while the event still points at the input.
                    const value = event.currentTarget.value
                    setTitles((current) => {
                      const next = [...current]
                      next[index] = value
                      return next
                    })
                  }}
                  error={titleErrors[index] ? undefined : UI_TEXT.importPreviewRenameInvalid}
                  disabled={confirming || repreviewing}
                />
              ) : null}
              {page.warnings.map((warning) => (
                <Alert
                  key={warning.code}
                  icon={<IconAlertCircle size={16} />}
                  color="yellow"
                  variant="light"
                >
                  {warning.message}
                </Alert>
              ))}
            </Stack>
          )
        })}

        {error ? (
          <Alert
            icon={<IconAlertCircle size={16} />}
            color="red"
            variant="light"
            withCloseButton={Boolean(onDismissError)}
            onClose={onDismissError}
            data-testid="import-preview-error"
          >
            <Stack gap={4}>
              <Text size="sm">{error}</Text>
              <Text size="xs" c="dimmed">
                {UI_TEXT.importPreviewErrorRecovery}
              </Text>
            </Stack>
          </Alert>
        ) : null}

        <Group justify="flex-end" gap="sm">
          <Button variant="subtle" onClick={onCancel} disabled={confirming}>
            {UI_TEXT.cancelButton}
          </Button>
          <Button
            onClick={handleConfirm}
            disabled={confirming || repreviewing || preview === null || hasInvalidTitle}
          >
            {confirming ? (
              <Group gap="xs">
                <Loader size="xs" />
                {UI_TEXT.importPreviewConfirming}
              </Group>
            ) : repreviewing ? (
              <Group gap="xs">
                <Loader size="xs" />
                {UI_TEXT.importPreviewRepreviewing}
              </Group>
            ) : (
              UI_TEXT.importPreviewConfirm
            )}
          </Button>
        </Group>
      </Stack>
    </Modal>
  )
}
