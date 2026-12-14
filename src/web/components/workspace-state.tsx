import { Loader, Stack, Text, Title } from '@mantine/core'
import { IconAlertCircle } from '@tabler/icons-react'
import type { ReactNode } from 'react'
import classes from './workspace-state.module.css'

export interface LoadingStateProps {
  label?: ReactNode
  testId?: string
}

export interface EmptyStateProps {
  icon?: ReactNode
  title: ReactNode
  description?: ReactNode
  action?: ReactNode
  testId?: string
}

export interface ErrorStateProps {
  title: ReactNode
  description?: ReactNode
  action?: ReactNode
  testId?: string
}

export function LoadingState({ label, testId }: LoadingStateProps): JSX.Element {
  return (
    <Stack align="center" gap="sm" className={classes.root} data-testid={testId}>
      <Loader size="sm" />
      {label ? (
        <Text size="sm" c="dimmed" ta="center">
          {label}
        </Text>
      ) : null}
    </Stack>
  )
}

export function EmptyState({
  icon,
  title,
  description,
  action,
  testId
}: EmptyStateProps): JSX.Element {
  return (
    <Stack align="center" gap="md" className={classes.root} data-testid={testId}>
      {icon ? <span className={classes.icon}>{icon}</span> : null}
      <Title order={3} ta="center">
        {title}
      </Title>
      {description ? (
        <Text size="sm" c="dimmed" ta="center">
          {description}
        </Text>
      ) : null}
      {action}
    </Stack>
  )
}

export function ErrorState({ title, description, action, testId }: ErrorStateProps): JSX.Element {
  return (
    <Stack align="center" gap="sm" className={classes.root} role="alert" data-testid={testId}>
      <span className={classes.icon}>
        <IconAlertCircle size={32} />
      </span>
      <Title order={4} ta="center">
        {title}
      </Title>
      {description ? (
        <Text size="sm" c="dimmed" ta="center">
          {description}
        </Text>
      ) : null}
      {action}
    </Stack>
  )
}
