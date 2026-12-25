import { describe, expect, it } from 'bun:test'
import {
  countCodeLines,
  evaluateFileSizes,
  hasInlineRustTestModule,
  isTestOnlyFile
} from '../scripts/ci/check-file-sizes'

describe('scripts/ci/check-file-sizes', () => {
  it('counts non-comment, non-blank code lines deterministically for Rust and TypeScript', () => {
    const rustSource = [
      '// single-line comment',
      '/// doc comment',
      '',
      '/* outer /* nested */ still comment */',
      "pub fn hello() -> &'static str {",
      '  "alpha//beta /* not a comment */" // trailing comment',
      '}'
    ].join('\n')
    expect(countCodeLines(rustSource, true)).toBe(3)

    const tsSource = [
      '/* block',
      ' * comment',
      ' */',
      '',
      "export const pattern = 'alpha//beta'",
      'export const x = 1 // inline comment'
    ].join('\n')
    expect(countCodeLines(tsSource, false)).toBe(2)
  })

  it('distinguishes dedicated test-only files from production files', () => {
    expect(isTestOnlyFile('src-tauri/src/features/backup/schedule/tests.rs')).toBe(true)
    expect(
      isTestOnlyFile('src-tauri/src/features/backup/restore_service/native/tests/pipeline.rs')
    ).toBe(true)
    expect(isTestOnlyFile('tests/check-file-sizes.test.ts')).toBe(true)
    expect(isTestOnlyFile('src/web/util/foo.spec.tsx')).toBe(true)

    expect(isTestOnlyFile('src-tauri/src/features/backup/backup_service/create.rs')).toBe(false)
    expect(isTestOnlyFile('src/web/App.tsx')).toBe(false)
  })

  it('flags inline Rust test modules while allowing external mod tests declarations', () => {
    expect(hasInlineRustTestModule('#[cfg(test)]\nmod tests {\n  #[test]\n  fn a() {}\n}')).toBe(
      true
    )
    expect(
      hasInlineRustTestModule('#[cfg(test)]\n#[allow(clippy::all)]\nmod lifecycle_tests {\n}')
    ).toBe(true)
    expect(hasInlineRustTestModule('#[cfg(test)]\nmod tests;\n')).toBe(false)
    expect(hasInlineRustTestModule('#[cfg(test)]\npub(crate) fn hook() {}\n')).toBe(false)
  })

  it('rejects new oversized files and new inline Rust test blocks', () => {
    const violations = evaluateFileSizes(
      [
        { path: 'src-tauri/src/new_giant.rs', codeLines: 501, hasInlineRustTests: false },
        { path: 'src-tauri/src/new_inline.rs', codeLines: 120, hasInlineRustTests: true }
      ],
      {},
      500
    )
    expect(violations).toHaveLength(2)
    expect(violations[0]).toContain('no new exemptions allowed')
    expect(violations[1]).toContain('inline #[cfg(test)] mod block is prohibited')
  })

  it('enforces grandfathered ceilings and fails on stale resolved exemptions', () => {
    const baseline = {
      'src/legacy_grew.ts': { maxCodeLines: 600 },
      'src/legacy_fixed.ts': { maxCodeLines: 600 },
      'src-tauri/src/legacy_extracted.rs': { allowInlineTests: true },
      'src-tauri/src/legacy_deleted.rs': { maxCodeLines: 700, allowInlineTests: true }
    }
    const violations = evaluateFileSizes(
      [
        { path: 'src/legacy_grew.ts', codeLines: 601, hasInlineRustTests: false },
        { path: 'src/legacy_fixed.ts', codeLines: 420, hasInlineRustTests: false },
        { path: 'src-tauri/src/legacy_extracted.rs', codeLines: 200, hasInlineRustTests: false }
      ],
      baseline,
      500
    )
    expect(violations).toHaveLength(4)
    expect(violations[0]).toContain('exceeds grandfathered ceiling of 600')
    expect(violations[1]).toContain('permanently remove maxCodeLines')
    expect(violations[2]).toContain('permanently remove allowInlineTests')
    expect(violations[3]).toContain('stale entry in LEGACY_BASELINE')
  })
})
