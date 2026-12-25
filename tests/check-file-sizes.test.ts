import { describe, expect, it } from 'bun:test'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  countCodeLines,
  countInlineRustTestLines,
  evaluateFileSizes,
  hasCfgTestGatedExternalTestsMod,
  hasInlineRustTestModule,
  isTestOnlyFile,
  validateBaselineRatchet,
  validateBaselineSchema,
  verifyRustTestFileGating
} from '../scripts/ci/check-file-sizes'

describe('scripts/ci/check-file-sizes', () => {
  it('counts non-comment, non-blank code lines deterministically for Rust and TypeScript', () => {
    const rustSource = [
      '// single-line comment',
      '/// doc comment',
      '',
      '/* outer /* nested */ still comment */',
      "pub fn hello() -> &'static str {",
      '  /* lead */ "alpha//beta /* not a comment */" /* trail */',
      '}'
    ].join('\n')
    expect(countCodeLines(rustSource)).toBe(3)

    const tsSource = [
      '/* block',
      ' * comment',
      ' */',
      '',
      "export const pattern = 'alpha//beta'",
      '/* a */ export const x = 1 /* b */'
    ].join('\n')
    expect(countCodeLines(tsSource)).toBe(2)
  })

  it('is immune to multiline Rust raw strings and TS template literals containing /*', () => {
    const rustRawString = [
      "pub fn template() -> &'static str {",
      '  let s = r#"',
      '/*',
      '"#;',
      '  let a = 1;',
      '  let b = 2;',
      '  s',
      '}'
    ].join('\n')
    expect(countCodeLines(rustRawString)).toBe(7)

    const tsTemplateLiteral = [
      'export function template(): string {',
      '  const s = `',
      '/*',
      '`',
      '  const a = 1',
      '  return s + a',
      '}'
    ].join('\n')
    expect(countCodeLines(tsTemplateLiteral)).toBe(6)
  })

  it('distinguishes dedicated test-only files from production files per language', () => {
    expect(isTestOnlyFile('src-tauri/src/features/backup/schedule/tests.rs')).toBe(true)
    expect(
      isTestOnlyFile('src-tauri/src/features/backup/restore_service/native/tests/pipeline.rs')
    ).toBe(true)
    expect(isTestOnlyFile('src-tauri/src/features/backup/__tests__/sneaky.rs')).toBe(false)
    expect(isTestOnlyFile('tests/check-file-sizes.test.ts')).toBe(true)
    expect(isTestOnlyFile('src/web/util/foo.spec.tsx')).toBe(true)

    expect(isTestOnlyFile('src-tauri/src/features/backup/backup_service/create.rs')).toBe(false)
    expect(isTestOnlyFile('src/web/App.tsx')).toBe(false)
  })

  it('detects inline Rust test modules with whitespace/visibility/raw strings and ignores comments or external mods', () => {
    const withRawBrace = [
      '#[cfg(test)]',
      'mod tests {',
      '  #[test]',
      '  fn a() {',
      '    let s = r#"{"#;',
      '    let _ = s;',
      '  }',
      '}'
    ].join('\n')
    expect(hasInlineRustTestModule(withRawBrace)).toBe(true)
    expect(countInlineRustTestLines(withRawBrace)).toBe(7)

    expect(
      hasInlineRustTestModule('#[ cfg ( test ) ]\n#[allow(clippy::all)]\npub(crate) mod tests {\n}')
    ).toBe(true)
    expect(
      countInlineRustTestLines(
        '#[ cfg ( test ) ]\n#[allow(clippy::all)]\npub(crate) mod tests {\n}'
      )
    ).toBe(2)

    expect(hasInlineRustTestModule('// #[cfg(test)] mod tests {\n// }\nfn prod() {}\n')).toBe(false)
    expect(hasInlineRustTestModule('#[cfg(test)]\nmod tests;\n')).toBe(false)
    expect(hasInlineRustTestModule('#[cfg(test)]\npub(crate) fn hook() {}\n')).toBe(false)
  })

  it('verifies parent module #[cfg(test)] gating for exempted Rust test files', () => {
    expect(hasCfgTestGatedExternalTestsMod('#[cfg(test)]\nmod tests;\n')).toBe(true)
    expect(
      hasCfgTestGatedExternalTestsMod(
        '#[ cfg( test ) ]\n#[allow(clippy::all)]\npub(crate) mod tests;\n'
      )
    ).toBe(true)
    expect(hasCfgTestGatedExternalTestsMod('mod tests;\n')).toBe(false)
    expect(hasCfgTestGatedExternalTestsMod('// #[cfg(test)]\nmod tests;\n')).toBe(false)

    const dir = mkdtempSync(join(tmpdir(), 'rtwiki-gating-'))
    try {
      mkdirSync(join(dir, 'src-tauri', 'src', 'good'), { recursive: true })
      mkdirSync(join(dir, 'src-tauri', 'src', 'bad'), { recursive: true })
      writeFileSync(join(dir, 'src-tauri', 'src', 'good', 'mod.rs'), '#[cfg(test)]\nmod tests;\n')
      writeFileSync(join(dir, 'src-tauri', 'src', 'good', 'tests.rs'), '#[test]\nfn ok() {}\n')
      writeFileSync(join(dir, 'src-tauri', 'src', 'bad', 'mod.rs'), 'mod tests;\n')
      writeFileSync(join(dir, 'src-tauri', 'src', 'bad', 'tests.rs'), 'pub fn sneaky() {}\n')

      const violations = verifyRustTestFileGating(dir, [
        'src-tauri/src/good/tests.rs',
        'src-tauri/src/bad/tests.rs'
      ])
      expect(violations).toHaveLength(1)
      expect(violations[0]).toContain('src-tauri/src/bad/mod.rs')
      expect(violations[0]).toContain('not gated by #[cfg(test)] mod tests;')
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  })

  it('validates baseline JSON schema against malformed, empty, or unknown entries', () => {
    expect(validateBaselineSchema({ 'src/a.ts': { maxCodeLines: 550 } })).toEqual([])
    const bad = validateBaselineSchema({
      'src/empty.ts': {},
      'src/low.ts': { maxCodeLines: 500 },
      'src/zero_inline.rs': { maxInlineTestLines: 0 },
      'src/legacy_key.rs': { allowInlineTests: true }
    })
    expect(bad).toHaveLength(4)
  })

  it('rejects new oversized files and new inline Rust test blocks', () => {
    const violations = evaluateFileSizes(
      [
        { path: 'src-tauri/src/new_giant.rs', codeLines: 501, inlineRustTestLines: 0 },
        { path: 'src-tauri/src/new_inline.rs', codeLines: 120, inlineRustTestLines: 12 }
      ],
      {},
      500
    )
    expect(violations).toHaveLength(2)
    expect(violations[0]).toContain('no new exemptions allowed')
    expect(violations[1]).toContain('inline #[cfg(test)] mod block')
  })

  it('enforces grandfathered ceilings (including bounded inline test lines) and fails on stale exemptions', () => {
    const baseline = {
      'src/legacy_grew.ts': { maxCodeLines: 600 },
      'src/legacy_fixed.ts': { maxCodeLines: 600 },
      'src-tauri/src/legacy_inline_grew.rs': { maxInlineTestLines: 50 },
      'src-tauri/src/legacy_extracted.rs': { maxInlineTestLines: 40 },
      'src-tauri/src/legacy_deleted.rs': { maxCodeLines: 700, maxInlineTestLines: 20 }
    }
    const violations = evaluateFileSizes(
      [
        { path: 'src/legacy_grew.ts', codeLines: 601, inlineRustTestLines: 0 },
        { path: 'src/legacy_fixed.ts', codeLines: 420, inlineRustTestLines: 0 },
        { path: 'src-tauri/src/legacy_inline_grew.rs', codeLines: 200, inlineRustTestLines: 51 },
        { path: 'src-tauri/src/legacy_extracted.rs', codeLines: 200, inlineRustTestLines: 0 }
      ],
      baseline,
      500
    )
    expect(violations).toHaveLength(5)
    expect(violations[0]).toContain('exceeds grandfathered ceiling of 600')
    expect(violations[1]).toContain('permanently remove maxCodeLines')
    expect(violations[2]).toContain('51 inline Rust test lines exceeds grandfathered ceiling of 50')
    expect(violations[3]).toContain('permanently remove maxInlineTestLines')
    expect(violations[4]).toContain('stale entry in scripts/ci/file-size-baseline.json')
  })

  it('ratchets baseline changes: permits shrinks/removals and rejects additions or increases', () => {
    const previous = {
      'src/a.ts': { maxCodeLines: 600 },
      'src/b.ts': { maxCodeLines: 700 },
      'src-tauri/src/c.rs': { maxCodeLines: 550, maxInlineTestLines: 80 },
      'src-tauri/src/d.rs': { maxInlineTestLines: 40 }
    }

    // Valid shrink + removal
    expect(
      validateBaselineRatchet(previous, {
        'src/a.ts': { maxCodeLines: 580 },
        'src-tauri/src/c.rs': { maxInlineTestLines: 75 }
      })
    ).toEqual([])

    // Invalid additions, restorations, and ceiling increases
    const ratchetViolations = validateBaselineRatchet(previous, {
      'src/a.ts': { maxCodeLines: 601 },
      'src/new_or_restored.ts': { maxCodeLines: 520 },
      'src-tauri/src/c.rs': { maxCodeLines: 550, maxInlineTestLines: 81 },
      'src-tauri/src/d.rs': { maxCodeLines: 510, maxInlineTestLines: 40 }
    })
    expect(ratchetViolations).toHaveLength(4)
    expect(ratchetViolations[0]).toContain('maxCodeLines increased from 600 to 601')
    expect(ratchetViolations[1]).toContain('cannot add or restore exemption')
    expect(ratchetViolations[2]).toContain('maxInlineTestLines increased from 80 to 81')
    expect(ratchetViolations[3]).toContain('cannot add maxCodeLines exemption')
  })
})
