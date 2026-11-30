import { Alert, Stack, Text } from '@mantine/core'
import type { PageType } from '@rtwiki/shared/contracts/pages'
import { IconInfoCircle } from '@tabler/icons-react'
import { pageTypeLabel } from '../../components/page-type-badge.js'
import { UI_TEXT } from '../../config/index.js'

interface PendingPageTypeWorkspaceProps {
  pageType: PageType
}

/**
 * Safe read-only surface for page types whose editor is not implemented yet.
 *
 * Phase 1 adds `code`, `file` and `render` to the shared type union so the API
 * and registry can be exercised end to end, but their editors arrive in later
 * phases. A page of one of those types can still be opened without crashing or
 * silently falling into the HTML editor.
 */
export default function PendingPageTypeWorkspace({
  pageType
}: PendingPageTypeWorkspaceProps): JSX.Element {
  return (
    <Stack gap="sm" p="md">
      <Alert icon={<IconInfoCircle size={16} />} color="blue" variant="light">
        <Text size="sm">{UI_TEXT.pageTypeEditorPending}</Text>
      </Alert>
      <Text size="xs" c="dimmed">
        {pageTypeLabel(pageType)}
      </Text>
    </Stack>
  )
}
