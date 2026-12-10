import { describe, expect, it } from 'bun:test'
import { PAGE_TYPES } from '../src/shared/schemas/pages.js'
import { pageTypeLabel } from '../src/web/components/page-type-badge.js'
import { PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'
import { nodePageType } from '../src/web/features/sidebar/wb-tree-host.js'

type WbNode = Parameters<typeof nodePageType>[0]

/** Minimal Wunderbaum-shaped node carrying only the adapter payload the host reads. */
function nodeWithPageType(pageType: unknown): WbNode {
  return { data: { data: { pageType } } } as unknown as WbNode
}

describe('nodePageType (tree row type resolution)', () => {
  it('resolves every canonical page type to itself', () => {
    for (const type of PAGE_TYPES) {
      expect(nodePageType(nodeWithPageType(type))).toBe(type)
    }
  })

  it('resolves code/file/render to their own type, never falling back to rich', () => {
    const expected = {
      code: { label: 'Code Note', iconKey: 'code' },
      file: { label: 'File Note', iconKey: 'file' },
      render: { label: 'Render Note', iconKey: 'render' }
    } as const

    for (const type of ['code', 'file', 'render'] as const) {
      const resolved = nodePageType(nodeWithPageType(type))
      expect(resolved).toBe(type)
      if (resolved === null) throw new Error(`expected ${type} to resolve to a page type`)

      // These are exactly the two lookups the row renderer feeds the resolved
      // type into (aria-label and icon). A 'rich' fallback would produce
      // "Rich Note" and the 'document' icon key instead.
      expect(pageTypeLabel(resolved)).toBe(expected[type].label)
      expect(pageTypeLabel(resolved)).not.toBe('Rich Note')
      expect(PAGE_TYPE_REGISTRY[resolved].iconKey).toBe(expected[type].iconKey)
      expect(PAGE_TYPE_REGISTRY[resolved].iconKey).not.toBe('document')
    }
  })

  it('returns null for unknown or missing values (no invented type)', () => {
    expect(nodePageType(nodeWithPageType('mindmap'))).toBeNull()
    expect(nodePageType(nodeWithPageType(undefined))).toBeNull()
    expect(nodePageType(nodeWithPageType(null))).toBeNull()
    expect(nodePageType(nodeWithPageType(42))).toBeNull()
    expect(nodePageType({} as WbNode)).toBeNull()
  })
})
