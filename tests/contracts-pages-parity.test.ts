import { describe, expect, test } from 'bun:test'
import { z } from 'zod'
import type {
  BatchCreatePagesInput as GeneratedBatchCreatePagesInput,
  BatchDeletePagesInput as GeneratedBatchDeletePagesInput,
  BatchRestorePagesInput as GeneratedBatchRestorePagesInput,
  ConvertPageInput as GeneratedConvertPageInput,
  CreatePageInput as GeneratedCreatePageInput,
  MovePageResult as GeneratedMovePageResult,
  NoteColor as GeneratedNoteColor,
  NoteIcon as GeneratedNoteIcon,
  Page as GeneratedPage,
  PageListResult as GeneratedPageListResult,
  PageType as GeneratedPageType,
  UpdatePageInput as GeneratedUpdatePageInput
} from '../src/shared/contracts/generated/index.js'
import type { NoteColor, NoteIcon } from '../src/shared/schemas/note-identity.js'
import {
  type BatchCreatePagesSchema,
  type BatchDeletePagesSchema,
  type BatchRestorePagesSchema,
  ConvertPageSchema,
  type CreatePageSchema,
  MoveReconciliationSchema,
  PageSchema,
  PagesResultSchema,
  type PageType,
  UpdateDiagramSourceSchema,
  UpdatePageSchema
} from '../src/shared/schemas/pages.js'

type AssertBidirectional<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false

// Compile-time bidirectional parity between Rust-owned ts-rs contracts and Zod schemas.
type _CheckPageType = AssertBidirectional<PageType, GeneratedPageType>
type _CheckNoteIcon = AssertBidirectional<NoteIcon, GeneratedNoteIcon>
type _CheckNoteColor = AssertBidirectional<NoteColor, GeneratedNoteColor>
type _CheckPage = AssertBidirectional<z.infer<typeof PageSchema>, GeneratedPage>
type _CheckPageList = AssertBidirectional<
  z.infer<typeof PagesResultSchema>,
  GeneratedPageListResult
>
type _CheckMoveResult = AssertBidirectional<
  z.infer<typeof MoveReconciliationSchema>,
  GeneratedMovePageResult
>
type _CheckCreateInput = AssertBidirectional<
  z.input<typeof CreatePageSchema>,
  GeneratedCreatePageInput
>
type _CheckUpdateInput = AssertBidirectional<
  z.input<typeof UpdatePageSchema>,
  GeneratedUpdatePageInput
>
type _CheckConvertInput = AssertBidirectional<
  z.input<typeof ConvertPageSchema>,
  GeneratedConvertPageInput
>
type _CheckBatchCreateInput = AssertBidirectional<
  z.input<typeof BatchCreatePagesSchema>,
  GeneratedBatchCreatePagesInput
>
type _CheckBatchDeleteInput = AssertBidirectional<
  z.input<typeof BatchDeletePagesSchema>,
  GeneratedBatchDeletePagesInput
>
type _CheckBatchRestoreInput = AssertBidirectional<
  z.input<typeof BatchRestorePagesSchema>,
  GeneratedBatchRestorePagesInput
>

const _typeChecks: [
  _CheckPageType,
  _CheckNoteIcon,
  _CheckNoteColor,
  _CheckPage,
  _CheckPageList,
  _CheckMoveResult,
  _CheckCreateInput,
  _CheckUpdateInput,
  _CheckConvertInput,
  _CheckBatchCreateInput,
  _CheckBatchDeleteInput,
  _CheckBatchRestoreInput
] = [true, true, true, true, true, true, true, true, true, true, true, true]

const MAX_SAFE = Number.MAX_SAFE_INTEGER // 9007199254740991 (2^53 - 1)
const UNSAFE_ABOVE = MAX_SAFE + 1 // 9007199254740992 (2^53)

const sampleRustPage: GeneratedPage = {
  id: '11111111-1111-4111-8111-111111111111',
  title: 'Architecture Notes',
  content: '# Hello',
  pageType: 'markdown',
  parentId: null,
  position: 0,
  createdAt: '2026-12-30T10:00:00.000Z',
  updatedAt: '2026-12-30T10:00:00.000Z',
  deletedAt: null,
  version: 1,
  icon: null,
  color: null,
  isTemplate: false,
  isSnippet: false
}

describe('Rust-owned wire contracts & Zod runtime parity (WP-2-A)', () => {
  test('compile-time bidirectional assignability checks are inhabited', () => {
    expect(_typeChecks.length).toBe(12)
  })

  test('PageSchema accepts serialized Rust Page with omitted or present backlinkCount', () => {
    expect(PageSchema.parse(sampleRustPage)).toEqual(sampleRustPage)

    const withBacklinks: GeneratedPage = {
      ...sampleRustPage,
      icon: 'book',
      color: 'blue',
      backlinkCount: 7
    }
    expect(PageSchema.parse(withBacklinks)).toEqual(withBacklinks)
  })

  test('UpdatePageSchema preserves omitted vs explicit null identity fields', () => {
    const omitted: GeneratedUpdatePageInput = { version: 3, title: 'Renamed' }
    expect(UpdatePageSchema.parse(omitted)).toEqual(omitted)

    const cleared: GeneratedUpdatePageInput = { version: 3, icon: null, color: null }
    expect(UpdatePageSchema.parse(cleared)).toEqual(cleared)
  })

  test('enforces JavaScript safe-integer upper bound (2^53 - 1 accepted, 2^53 rejected)', () => {
    expect(
      PageSchema.safeParse({
        ...sampleRustPage,
        version: MAX_SAFE,
        position: MAX_SAFE,
        backlinkCount: MAX_SAFE
      }).success
    ).toBe(true)

    expect(PageSchema.safeParse({ ...sampleRustPage, version: UNSAFE_ABOVE }).success).toBe(false)
    expect(PageSchema.safeParse({ ...sampleRustPage, position: UNSAFE_ABOVE }).success).toBe(false)
    expect(PageSchema.safeParse({ ...sampleRustPage, backlinkCount: UNSAFE_ABOVE }).success).toBe(
      false
    )

    expect(PagesResultSchema.safeParse({ pages: [sampleRustPage], total: MAX_SAFE }).success).toBe(
      true
    )
    expect(
      PagesResultSchema.safeParse({ pages: [sampleRustPage], total: UNSAFE_ABOVE }).success
    ).toBe(false)

    expect(
      MoveReconciliationSchema.safeParse({
        page: sampleRustPage,
        originParentId: null,
        originSiblings: [{ id: sampleRustPage.id, position: MAX_SAFE }],
        destinationParentId: null,
        destinationSiblings: [{ id: sampleRustPage.id, position: 0 }]
      }).success
    ).toBe(true)
    expect(
      MoveReconciliationSchema.safeParse({
        page: sampleRustPage,
        originParentId: null,
        originSiblings: [{ id: sampleRustPage.id, position: UNSAFE_ABOVE }],
        destinationParentId: null,
        destinationSiblings: []
      }).success
    ).toBe(false)

    expect(UpdatePageSchema.safeParse({ version: MAX_SAFE }).success).toBe(true)
    expect(UpdatePageSchema.safeParse({ version: UNSAFE_ABOVE }).success).toBe(false)

    expect(
      ConvertPageSchema.safeParse({ targetType: 'markdown', expectedVersion: MAX_SAFE }).success
    ).toBe(true)
    expect(
      ConvertPageSchema.safeParse({ targetType: 'markdown', expectedVersion: UNSAFE_ABOVE }).success
    ).toBe(false)

    expect(
      UpdateDiagramSourceSchema.safeParse({ version: MAX_SAFE, source: 'graph TD; A-->B' }).success
    ).toBe(true)
    expect(
      UpdateDiagramSourceSchema.safeParse({ version: UNSAFE_ABOVE, source: 'graph TD; A-->B' })
        .success
    ).toBe(false)
  })

  test('z.toJSONSchema reflects safe-integer bounds and required wire keys', () => {
    const updateInput = z.toJSONSchema(UpdatePageSchema, { io: 'input' }) as {
      required?: string[]
      properties?: Record<string, { maximum?: number; minimum?: number }>
    }
    expect(updateInput.required).toEqual(['version'])
    expect(updateInput.properties?.version?.minimum).toBe(1)
    expect(updateInput.properties?.version?.maximum).toBe(MAX_SAFE)

    const convertInput = z.toJSONSchema(ConvertPageSchema, { io: 'input' }) as {
      required?: string[]
      properties?: Record<string, { maximum?: number; minimum?: number }>
    }
    expect(convertInput.required).toEqual(['targetType', 'expectedVersion'])
    expect(convertInput.properties?.expectedVersion?.maximum).toBe(MAX_SAFE)
  })
})
