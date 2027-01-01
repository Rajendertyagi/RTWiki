import { CloseButton, Kbd, TextInput } from '@mantine/core'
import { IconSearch } from '@tabler/icons-react'
import { forwardRef } from 'react'
import { UI_TEXT } from '../config/index.js'

interface SearchInputProps {
  value: string
  onChange: (value: string) => void
  placeholder?: string
}

export const SearchInput = forwardRef<HTMLInputElement, SearchInputProps>(function SearchInput(
  { value, onChange, placeholder = UI_TEXT.searchPlaceholder }: SearchInputProps,
  ref
): JSX.Element {
  const hasValue = value.length > 0

  return (
    <TextInput
      ref={ref}
      placeholder={placeholder}
      leftSection={<IconSearch size={16} />}
      rightSection={
        hasValue ? (
          <CloseButton
            size="sm"
            aria-label={UI_TEXT.searchClearLabel}
            data-testid="search-clear"
            onClick={() => onChange('')}
          />
        ) : (
          <Kbd size="xs" data-testid="search-shortcut-hint">
            Ctrl+F
          </Kbd>
        )
      }
      rightSectionWidth={hasValue ? 32 : 56}
      rightSectionPointerEvents={hasValue ? 'all' : 'none'}
      value={value}
      onChange={(event) => onChange(event.currentTarget.value)}
      size="sm"
      radius="md"
      aria-label={UI_TEXT.searchLabel}
    />
  )
})
