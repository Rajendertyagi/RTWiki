import { describe, expect, it } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  BASELINE_METRIC,
  countInlineRustTestLines,
  countNonBlankLines,
  evaluateFileSizes,
  hasCfgTestGatedExternalTestsMod,
  hasInlineRustTestModule,
  isTestOnlyFile,
  validateBaselineDocument,
  validateBaselineRatchet,
  verifyRustTestFileGating
} from '../scripts/ci/check-file-sizes'

describe('scripts/ci/check-file-sizes', () => {
  it('counts non-blank lines conservatively without excluding Rust dereference statements or raw strings', () => {
    const rustSource = [
      "pub fn deref_and_raw(ptr: &mut i32) -> &'static str {",
      '  *ptr = 42;',
      '  * ptr = 43;',
      '',
      '  let s = r#"',
      '/*',
      '"#;',
      '  s',
      '}'
    ].join('\n')
    expect(countNonBlankLines(rustSource)).toBe(8)

    const tsSource = ['const s = `', '/*', '`', '', 'export const x = 1'].join('\n')
    expect(countNonBlankLines(tsSource)).toBe(4)
  })

  it('preserves newlines for Rust string line-continuation escapes when scanning inline tests', () => {
    // A backslash-newline line continuation inside a normal string must not erase
    // the newline, or the following test lines shift up and are undercounted.
    const source = [
      '#[cfg(test)]',
      'mod tests {',
      '  const S: &str = "\\',
      'continued";',
      '}'
    ].join('\n')
    expect(countInlineRustTestLines(source)).toBe(4)
  })

  it('distinguishes dedicated test-only files per language', () => {
    expect(isTestOnlyFile('src-tauri/src/features/backup/schedule/tests.rs')).toBe(true)
    expect(
      isTestOnlyFile('src-tauri/src/features/backup/restore_service/native/tests/pipeline.rs')
    ).toBe(true)
    expect(isTestOnlyFile('src-tauri/src/features/backup/__tests__/sneaky.rs')).toBe(false)
    expect(isTestOnlyFile('tests/check-file-sizes.test.ts')).toBe(true)
    expect(isTestOnlyFile('src/web/util/foo.spec.tsx')).toBe(true)
    expect(isTestOnlyFile('src/web/App.tsx')).toBe(false)
  })

  it('detects inline Rust test modules and ignores multiline block comments or external mods', () => {
    const withRawBrace = [
      '#[cfg(test)]',
      'mod tests {',
      '  #[test]',
      '  fn a() {',
      '    let s = r#"{"#;',
      '  }',
      '}'
    ].join('\n')
    expect(hasInlineRustTestModule(withRawBrace)).toBe(true)
    expect(countInlineRustTestLines(withRawBrace)).toBe(6)

    expect(
      hasInlineRustTestModule('#[ cfg ( test ) ]\n#[allow(clippy::all)]\npub(crate) mod tests {\n}')
    ).toBe(true)

    const multilineCommentedMod = [
      '/*',
      '#[cfg(test)]',
      'mod tests {',
      '  #[test] fn fake() {}',
      '}',
      '*/',
      'pub fn prod() {}'
    ].join('\n')
    expect(hasInlineRustTestModule(multilineCommentedMod)).toBe(false)
    expect(hasInlineRustTestModule('// #[cfg(test)] mod tests {\n// }\nfn prod() {}\n')).toBe(false)
    expect(hasInlineRustTestModule('#[cfg(test)]\nmod tests;\n')).toBe(false)
  })

  it('verifies parent #[cfg(test)] gating and rejects commented-out attributes', () => {
    expect(hasCfgTestGatedExternalTestsMod('#[cfg(test)]\nmod tests;\n')).toBe(true)
    expect(
      hasCfgTestGatedExternalTestsMod(
        '#[ cfg( test ) ]\n#[allow(clippy::all)]\npub(crate) mod tests;\n'
      )
    ).toBe(true)
    expect(hasCfgTestGatedExternalTestsMod('mod tests;\n')).toBe(false)
    expect(hasCfgTestGatedExternalTestsMod('// #[cfg(test)]\nmod tests;\n')).toBe(false)
    expect(hasCfgTestGatedExternalTestsMod('/*\n#[cfg(test)]\n*/\nmod tests;\n')).toBe(false)

    const dir = mkdtempSync(join(tmpdir(), 'rtwiki-gating-'))
    try {
      mkdirSync(join(dir, 'src-tauri', 'src', 'good'), { recursive: true })
      mkdirSync(join(dir, 'src-tauri', 'src', 'bad'), { recursive: true })
      writeFileSync(join(dir, 'src-tauri', 'src', 'good', 'mod.rs'), '#[cfg(test)]\nmod tests;\n')
      writeFileSync(join(dir, 'src-tauri', 'src', 'good', 'tests.rs'), '#[test]\nfn ok() {}\n')
      writeFileSync(
        join(dir, 'src-tauri', 'src', 'bad', 'mod.rs'),
        '/* #[cfg(test)] */\nmod tests;\n'
      )
      writeFileSync(join(dir, 'src-tauri', 'src', 'bad', 'tests.rs'), 'pub fn sneaky() {}\n')

      const violations = verifyRustTestFileGating(dir, [
        'src-tauri/src/good/tests.rs',
        'src-tauri/src/bad/tests.rs'
      ])
      expect(violations).toHaveLength(1)
      expect(violations[0]).toContain('src-tauri/src/bad/mod.rs')
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  it('validates baseline document schema', () => {
    expect(
      validateBaselineDocument({
        metric: BASELINE_METRIC,
        files: { 'src/a.ts': { maxLines: 550 } }
      })
    ).toEqual([])
    const bad = validateBaselineDocument({
      metric: 'wrong',
      files: {
        'src/empty.ts': {},
        'src/low.ts': { maxLines: 500 },
        'src/zero.rs': { maxInlineTestLines: 0 },
        'src/legacy.rs': { allowInlineTests: true }
      }
    })
    expect(bad).toHaveLength(5)
  })

  it('enforces 500-line ceiling, bounded inline test ceilings, and stale-entry removal', () => {
    const violations = evaluateFileSizes(
      [
        { path: 'src-tauri/src/new_giant.rs', lines: 501, inlineRustTestLines: 0 },
        { path: 'src-tauri/src/new_inline.rs', lines: 120, inlineRustTestLines: 12 },
        { path: 'src/legacy_grew.ts', lines: 601, inlineRustTestLines: 0 },
        { path: 'src/legacy_fixed.ts', lines: 420, inlineRustTestLines: 0 },
        { path: 'src-tauri/src/legacy_inline_grew.rs', lines: 200, inlineRustTestLines: 51 },
        { path: 'src-tauri/src/legacy_extracted.rs', lines: 200, inlineRustTestLines: 0 }
      ],
      {
        'src/legacy_grew.ts': { maxLines: 600 },
        'src/legacy_fixed.ts': { maxLines: 600 },
        'src-tauri/src/legacy_inline_grew.rs': { maxInlineTestLines: 50 },
        'src-tauri/src/legacy_extracted.rs': { maxInlineTestLines: 40 },
        'src-tauri/src/legacy_deleted.rs': { maxLines: 700, maxInlineTestLines: 20 }
      },
      500
    )
    expect(violations).toHaveLength(7)
  })

  it('ratchets baseline changes: permits shrinks/removals and rejects additions or increases', () => {
    const previous = {
      'src/a.ts': { maxLines: 600 },
      'src/b.ts': { maxLines: 700 },
      'src-tauri/src/c.rs': { maxLines: 550, maxInlineTestLines: 80 },
      'src-tauri/src/d.rs': { maxInlineTestLines: 40 }
    }
    expect(
      validateBaselineRatchet(previous, {
        'src/a.ts': { maxLines: 580 },
        'src-tauri/src/c.rs': { maxInlineTestLines: 75 }
      })
    ).toEqual([])

    const violations = validateBaselineRatchet(previous, {
      'src/a.ts': { maxLines: 601 },
      'src/new_or_restored.ts': { maxLines: 520 },
      'src-tauri/src/c.rs': { maxLines: 550, maxInlineTestLines: 81 },
      'src-tauri/src/d.rs': { maxLines: 510, maxInlineTestLines: 40 }
    })
    expect(violations).toHaveLength(4)
  })
})
