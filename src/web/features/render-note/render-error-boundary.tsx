import { Alert, Button, Stack, Text } from '@mantine/core'
import { IconAlertCircle } from '@tabler/icons-react'
import { Component, type ErrorInfo, Fragment, type ReactNode } from 'react'
import { UI_TEXT } from '../../config/index.js'
import { markHandled, reportClientError } from '../../diagnostics/error-reporter.js'

interface RenderErrorBoundaryProps {
  children: ReactNode
}

interface RenderErrorBoundaryState {
  attempt: number
  failed: boolean
}

/**
 * Contains render-phase failures of user JSX mounted by `RenderMount`
 * (ADR-048 own-code mount) so a throwing note shows an in-place error
 * instead of replacing the whole app via `AppErrorBoundary`. The workspace
 * shell — including the per-note disable switch and the Edit toggle in the
 * shared toolbar — stays mounted and reachable. Nothing here exposes error
 * text, paths, tokens or page content. Retry remounts the mount; editing
 * the source recompiles to new code, and the workspace keys this boundary
 * by that code, so a fix retries automatically.
 */
export class RenderErrorBoundary extends Component<
  RenderErrorBoundaryProps,
  RenderErrorBoundaryState
> {
  state: RenderErrorBoundaryState = { attempt: 0, failed: false }

  static getDerivedStateFromError(): Partial<RenderErrorBoundaryState> {
    return { failed: true }
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    markHandled(error)
    reportClientError('react_error_boundary', {
      component: 'RenderErrorBoundary',
      error
    })
    void info
  }

  private readonly retry = (): void => {
    this.setState((prev) => ({ failed: false, attempt: prev.attempt + 1 }))
  }

  render(): ReactNode {
    if (!this.state.failed) {
      return <Fragment key={this.state.attempt}>{this.props.children}</Fragment>
    }
    return (
      <Stack gap="md" p="md" data-testid="render-note-runtime-error">
        <Alert
          icon={<IconAlertCircle size={16} />}
          color="yellow"
          variant="light"
          title={UI_TEXT.renderFrameErrorTitle}
        >
          <Text size="sm">{UI_TEXT.renderFrameRuntimeError}</Text>
        </Alert>
        <Stack gap="xs">
          <Button variant="light" onClick={this.retry}>
            {UI_TEXT.retry}
          </Button>
        </Stack>
      </Stack>
    )
  }
}
