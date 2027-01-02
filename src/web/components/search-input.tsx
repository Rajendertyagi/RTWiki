import { CloseButton, Group, Kbd, Text, TextInput } from '@mantine/core'
import { IconSearch } from '@tabler/icons-react'
import { forwardRef } from 'react'
import { UI_TEXT } from '../config/index.js'
import classes from './search-input.module.css'

interface SearchInputProps {
  value: string
  onChange: (value: string) => void
  placeholder?: string
  /** Optional live match count badge shown next to the clear button while filtering. */
  matchCount?: number
}

export const SearchInput = forwardRef<HTMLInputElement, SearchInputProps>(function SearchInput(
  { value, onChange, placeholder = UI_TEXT.searchPlaceholder, matchCount }: SearchInputProps,
  ref
): JSX.Element {
  const hasValue = value.length > 0
  const showCount = value.trim().length > 0 && matchCount !== undefined

  return (
    <TextInput
      ref={ref}
      placeholder={placeholder}
      leftSection={<IconSearch size={16} />}
      rightSection={
        hasValue ? (
          <Group gap={4} wrap="nowrap" pr={4}>
            {showCount ? (
              <Text
                span
                size="xs"
                c="dimmed"
                data-testid="search-match-count"
                aria-live="polite"
                aria-atomic="true"
                aria-label={(matchCount === 1
                  ? UI_TEXT.searchMatchCountOne
                  : UI_TEXT.searchMatchCountMany
                ).replace('{count}', String(matchCount))}
                className={classes.matchCount}
              >
                {matchCount}
              </Text>
            ) : null}
            <CloseButton
              size="sm"
              aria-label={UI_TEXT.searchClearLabel}
              data-testid="search-clear"
              onClick={() => onChange('')}
            />
          </Group>
        ) : (
          <Kbd size="xs" data-testid="search-shortcut-hint">
            Ctrl+F
          </Kbd>
        )
      }
      rightSectionWidth={
        showCount ? Math.max(58, 38 + String(matchCount).length * 8) : hasValue ? 32 : 56
      }
      rightSectionPointerEvents={hasValue ? 'all' : 'none'}
      value={value}
      onChange={(event) => onChange(event.currentTarget.value)}
      size="sm"
      radius="md"
      aria-label={UI_TEXT.searchLabel}
    />
  )
})
