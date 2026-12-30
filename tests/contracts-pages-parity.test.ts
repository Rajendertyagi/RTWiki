import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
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
  PageDocument as GeneratedPageDocument,
  PageListResult as GeneratedPageListResult,
  PageSummary as GeneratedPageSummary,
  PageType as GeneratedPageType,
  UpdatePageInput as GeneratedUpdatePageInput
} from '../src/shared/contracts/generated/index.js'
import type { NoteColor, NoteIcon } from '../src/shared/schemas/note-identity.js'
import {
  BatchCreatePagesSchema,
  BatchDeletePagesSchema,
  BatchRestorePagesSchema,
  ConvertPageSchema,
  CreatePageSchema,
  MoveReconciliationSchema,
  PageDocumentSchema,
  PageSummarySchema,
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
type _CheckPageDocument = AssertBidirectional<
  z.infer<typeof PageDocumentSchema>,
  GeneratedPageDocument
>
type _CheckPageSummary = AssertBidirectional<
  z.infer<typeof PageSummarySchema>,
  GeneratedPageSummary
>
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
  _CheckPageDocument,
  _CheckPageSummary,
  _CheckPageList,
  _CheckMoveResult,
  _CheckCreateInput,
  _CheckUpdateInput,
  _CheckConvertInput,
  _CheckBatchCreateInput,
  _CheckBatchDeleteInput,
  _CheckBatchRestoreInput
] = [true, true, true, true, true, true, true, true, true, true, true, true, true]

const MAX_SAFE = Number.MAX_SAFE_INTEGER // 9007199254740991 (2^53 - 1)
const UNSAFE_ABOVE = MAX_SAFE + 1 // 9007199254740992 (2^53)

interface PagesWireParityFixture {
  pageMinimal: Record<string, unknown>
  pageFull: Record<string, unknown>
  pageMaxSafe: Record<string, unknown>
  pageUnsafeVersionAbove: Record<string, unknown>
  pageUnsafeVersionZero: Record<string, unknown>
  pageSummaryMinimal: Record<string, unknown>
  pageSummaryFull: Record<string, unknown>
  pageSummaryMaxSafe: Record<string, unknown>
  pageListResult: Record<string, unknown>
  movePageResult: Record<string, unknown>
  createPageMinimal: Record<string, unknown>
  createPageFull: Record<string, unknown>
  updatePageOmitted: Record<string, unknown>
  updatePageClearIdentity: Record<string, unknown>
  updatePageSetIdentity: Record<string, unknown>
  convertPageInput: Record<string, unknown>
  batchCreatePagesInput: Record<string, unknown>
  batchDeletePagesInput: Record<string, unknown>
  batchRestorePagesInput: Record<string, unknown>
}

const wireFixturePath = resolve(
  import.meta.dir,
  '../src-tauri/tests/fixtures/pages-wire-parity.json'
)
const wireFixture = JSON.parse(readFileSync(wireFixturePath, 'utf8')) as PagesWireParityFixture

describe('Rust-owned wire contracts & Zod runtime parity (WP-2-A / WP-2-B3)', () => {
  test('compile-time bidirectional assignability checks are inhabited', () => {
    expect(_typeChecks.length).toBe(13)
  })

  test('Zod accepts actual Rust-serialized PageDocument, PageSummary, PageListResult, and MovePageResult JSON', () => {
    // Rust #[serde(skip)] and skip_serializing_if must omit internal/absent keys on the wire.
    expect('structureVersion' in wireFixture.pageMinimal).toBe(false)
    expect('backlinkCount' in wireFixture.pageMinimal).toBe(false)
    expect('preview' in wireFixture.pageMinimal).toBe(true)
    expect('content' in wireFixture.pageMinimal).toBe(true)

    expect('content' in wireFixture.pageSummaryMinimal).toBe(false)
    expect('preview' in wireFixture.pageSummaryMinimal).toBe(true)
    expect('structureVersion' in wireFixture.pageSummaryMinimal).toBe(false)
    expect('backlinkCount' in wireFixture.pageSummaryMinimal).toBe(false)

    expect(PageDocumentSchema.parse(wireFixture.pageMinimal)).toEqual(
      wireFixture.pageMinimal as unknown as GeneratedPageDocument
    )
    expect(PageDocumentSchema.parse(wireFixture.pageFull)).toEqual(
      wireFixture.pageFull as unknown as GeneratedPageDocument
    )
    expect(PageDocumentSchema.parse(wireFixture.pageMaxSafe)).toEqual(
      wireFixture.pageMaxSafe as unknown as GeneratedPageDocument
    )

    expect(PageSummarySchema.parse(wireFixture.pageSummaryMinimal)).toEqual(
      wireFixture.pageSummaryMinimal as unknown as GeneratedPageSummary
    )
    expect(PageSummarySchema.parse(wireFixture.pageSummaryFull)).toEqual(
      wireFixture.pageSummaryFull as unknown as GeneratedPageSummary
    )
    expect(PageSummarySchema.parse(wireFixture.pageSummaryMaxSafe)).toEqual(
      wireFixture.pageSummaryMaxSafe as unknown as GeneratedPageSummary
    )

    // PageSummarySchema must strictly reject `content` so summary endpoints can never leak full bodies.
    expect(
      PageSummarySchema.safeParse({ ...wireFixture.pageSummaryMinimal, content: '# Leaked' })
        .success
    ).toBe(false)

    // Both PageDocumentSchema and PageSummarySchema must require `preview`.
    const { preview: _docPreview, ...docWithoutPreview } = wireFixture.pageMinimal
    expect(PageDocumentSchema.safeParse(docWithoutPreview).success).toBe(false)
    const { preview: _summaryPreview, ...summaryWithoutPreview } = wireFixture.pageSummaryMinimal
    expect(PageSummarySchema.safeParse(summaryWithoutPreview).success).toBe(false)

    expect(PagesResultSchema.parse(wireFixture.pageListResult)).toEqual(
      wireFixture.pageListResult as unknown as GeneratedPageListResult
    )
    expect(MoveReconciliationSchema.parse(wireFixture.movePageResult)).toEqual(
      wireFixture.movePageResult as unknown as GeneratedMovePageResult
    )
  })

  test('Zod accepts actual Rust-serialized request DTOs including omitted vs explicit null fields', () => {
    expect('templateId' in wireFixture.createPageMinimal).toBe(false)
    expect(CreatePageSchema.safeParse(wireFixture.createPageMinimal).success).toBe(true)
    expect(CreatePageSchema.safeParse(wireFixture.createPageFull).success).toBe(true)

    // UpdatePageInput: outer None omits keys; Some(None) serializes explicit null to clear.
    expect('icon' in wireFixture.updatePageOmitted).toBe(false)
    expect('color' in wireFixture.updatePageOmitted).toBe(false)
    expect(UpdatePageSchema.parse(wireFixture.updatePageOmitted)).toEqual(
      wireFixture.updatePageOmitted as unknown as GeneratedUpdatePageInput
    )

    expect(wireFixture.updatePageClearIdentity.icon).toBeNull()
    expect(wireFixture.updatePageClearIdentity.color).toBeNull()
    expect(UpdatePageSchema.parse(wireFixture.updatePageClearIdentity)).toEqual(
      wireFixture.updatePageClearIdentity as unknown as GeneratedUpdatePageInput
    )

    expect(UpdatePageSchema.parse(wireFixture.updatePageSetIdentity)).toEqual(
      wireFixture.updatePageSetIdentity as unknown as GeneratedUpdatePageInput
    )

    expect(ConvertPageSchema.parse(wireFixture.convertPageInput)).toEqual(
      wireFixture.convertPageInput as unknown as GeneratedConvertPageInput
    )
    expect(BatchCreatePagesSchema.safeParse(wireFixture.batchCreatePagesInput).success).toBe(true)
    expect(BatchDeletePagesSchema.parse(wireFixture.batchDeletePagesInput)).toEqual(
      wireFixture.batchDeletePagesInput as unknown as GeneratedBatchDeletePagesInput
    )
    expect(BatchRestorePagesSchema.parse(wireFixture.batchRestorePagesInput)).toEqual(
      wireFixture.batchRestorePagesInput as unknown as GeneratedBatchRestorePagesInput
    )
  })

  test('enforces JavaScript safe-integer bounds against Rust-serialized and boundary payloads', () => {
    expect(PageDocumentSchema.safeParse(wireFixture.pageUnsafeVersionAbove).success).toBe(false)
    expect(PageDocumentSchema.safeParse(wireFixture.pageUnsafeVersionZero).success).toBe(false)

    expect(
      PageDocumentSchema.safeParse({ ...wireFixture.pageMinimal, position: UNSAFE_ABOVE }).success
    ).toBe(false)
    expect(PageDocumentSchema.safeParse({ ...wireFixture.pageMinimal, position: -1 }).success).toBe(
      false
    )
    expect(
      PageDocumentSchema.safeParse({ ...wireFixture.pageMinimal, backlinkCount: UNSAFE_ABOVE })
        .success
    ).toBe(false)
    expect(
      PageSummarySchema.safeParse({ ...wireFixture.pageSummaryMinimal, version: UNSAFE_ABOVE })
        .success
    ).toBe(false)

    expect(
      PagesResultSchema.safeParse({ ...wireFixture.pageListResult, total: UNSAFE_ABOVE }).success
    ).toBe(false)
    expect(
      MoveReconciliationSchema.safeParse({
        ...wireFixture.movePageResult,
        originSiblings: [{ id: wireFixture.pageMinimal.id, position: UNSAFE_ABOVE }]
      }).success
    ).toBe(false)

    expect(UpdatePageSchema.safeParse({ version: MAX_SAFE }).success).toBe(true)
    expect(UpdatePageSchema.safeParse({ version: UNSAFE_ABOVE }).success).toBe(false)
    expect(UpdatePageSchema.safeParse({ version: 0 }).success).toBe(false)

    expect(
      ConvertPageSchema.safeParse({ targetType: 'markdown', expectedVersion: MAX_SAFE }).success
    ).toBe(true)
    expect(
      ConvertPageSchema.safeParse({ targetType: 'markdown', expectedVersion: UNSAFE_ABOVE }).success
    ).toBe(false)
    expect(
      ConvertPageSchema.safeParse({ targetType: 'markdown', expectedVersion: 0 }).success
    ).toBe(false)

    expect(
      UpdateDiagramSourceSchema.safeParse({ version: MAX_SAFE, source: 'graph TD; A-->B' }).success
    ).toBe(true)
    expect(
      UpdateDiagramSourceSchema.safeParse({ version: UNSAFE_ABOVE, source: 'graph TD; A-->B' })
        .success
    ).toBe(false)
    expect(
      UpdateDiagramSourceSchema.safeParse({ version: 0, source: 'graph TD; A-->B' }).success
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
