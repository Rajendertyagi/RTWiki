import { z } from 'zod'
import { MAX_BATCH_MOVE_PAGES } from '../constants/index.js'

/**
 * Payload for `POST /api/pages/:id/move`.
 *
 * `newPosition` is the final zero-based index of the moved page among its
 * destination siblings **after** the page has been removed from its origin
 * sibling list. Values beyond the destination end clamp to the last slot;
 * negative or non-integer values are rejected.
 */
export const PageMoveSchema = z.object({
  newParentId: z.string().uuid().nullable(),
  newPosition: z.number().int().min(0)
})

export type PageMoveInput = z.infer<typeof PageMoveSchema>

/**
 * Payload for `POST /api/pages/batch-move` (sidebar-tree Phase 9): several
 * positional moves committed in ONE transaction. Each item is the single-move
 * payload plus the page id it applies to. The batch is all-or-nothing: a
 * hierarchy/cycle conflict in any item rolls the whole batch back.
 */
export const BatchMovePagesSchema = z.object({
  moves: z
    .array(PageMoveSchema.extend({ id: z.string().uuid() }))
    .min(1)
    .max(MAX_BATCH_MOVE_PAGES)
})

export type BatchMovePagesInput = z.infer<typeof BatchMovePagesSchema>
export type BatchMovePageInput = BatchMovePagesInput['moves'][number]
