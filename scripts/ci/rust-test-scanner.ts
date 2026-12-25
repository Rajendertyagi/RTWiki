import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

const CFG_TEST_ATTR = /#\[\s*cfg\s*\(\s*test\s*\)\s*\]/
const ATTR_ONLY = /^(?:#\[[^\]]+\]\s*)+$/
const INLINE_MOD_OPEN =
  /^(?:#\[[^\]]+\]\s*)*(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{/
const EXTERNAL_TESTS_MOD = /^(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+tests\s*;/

/**
 * Replaces Rust comments (`//`, nested `/* ... *\/`) and string/char literals with
 * spaces while preserving `\n`, solely for accurate `#[cfg(test)]` directive and
 * brace-depth scanning.
 */
export function stripRustCommentsAndStrings(source: string): string {
  const out: string[] = []
  let i = 0
  let blockDepth = 0
  const blank = (ch: string) => (ch === '\n' || ch === '\r' ? ch : ' ')

  while (i < source.length) {
    const ch = source[i]
    const next = i + 1 < source.length ? source[i + 1] : ''
    if (blockDepth > 0) {
      if (ch === '/' && next === '*') {
        blockDepth += 1
        out.push('  ')
        i += 2
      } else if (ch === '*' && next === '/') {
        blockDepth -= 1
        out.push('  ')
        i += 2
      } else {
        out.push(blank(ch))
        i += 1
      }
      continue
    }
    if (ch === '/' && next === '/') {
      while (i < source.length && source[i] !== '\n' && source[i] !== '\r') {
        out.push(' ')
        i += 1
      }
      continue
    }
    if (ch === '/' && next === '*') {
      blockDepth = 1
      out.push('  ')
      i += 2
      continue
    }
    if (ch === 'r' && (i === 0 || !/[A-Za-z0-9_]/.test(source[i - 1]))) {
      let j = i + 1
      let hashes = 0
      while (j < source.length && source[j] === '#') {
        hashes += 1
        j += 1
      }
      if (j < source.length && source[j] === '"') {
        const closer = `"${'#'.repeat(hashes)}`
        const end = source.indexOf(closer, j + 1)
        const stop = end === -1 ? source.length : end + closer.length
        for (let k = i; k < stop; k += 1) out.push(blank(source[k]))
        i = stop
        continue
      }
    }
    if (ch === '"') {
      out.push(' ')
      i += 1
      while (i < source.length) {
        if (source[i] === '\\' && i + 1 < source.length) {
          const esc = source[i + 1]
          if (esc === '\n' || esc === '\r') {
            out.push(' ')
            out.push(esc)
            i += 2
            if (esc === '\r' && i < source.length && source[i] === '\n') {
              out.push('\n')
              i += 1
            }
            continue
          }
          out.push('  ')
          i += 2
          continue
        }
        if (source[i] === '"') {
          out.push(' ')
          i += 1
          break
        }
        out.push(blank(source[i]))
        i += 1
      }
      continue
    }
    if (ch === "'" && i + 2 < source.length) {
      if (source[i + 1] === '\\' && i + 3 < source.length && source[i + 3] === "'") {
        out.push('    ')
        i += 4
        continue
      }
      if (source[i + 2] === "'" && source[i + 1] !== '\n' && source[i + 1] !== '\r') {
        out.push('   ')
        i += 3
        continue
      }
    }
    out.push(ch)
    i += 1
  }
  return out.join('')
}

function braceDelta(line: string): number {
  let delta = 0
  for (const ch of line) {
    if (ch === '{') delta += 1
    else if (ch === '}') delta -= 1
  }
  return delta
}

/** Counts non-blank lines inside inline `#[cfg(test)] mod <name> { ... }` blocks. */
export function countInlineRustTestLines(source: string): number {
  const rawLines = source.split(/\r?\n/)
  const cleanLines = stripRustCommentsAndStrings(source).split(/\r?\n/)
  let pendingCfg = false
  let inMod = false
  let depth = 0
  let count = 0

  for (let idx = 0; idx < cleanLines.length; idx += 1) {
    const clean = cleanLines[idx].trim()
    if (inMod) {
      if (rawLines[idx].trim().length > 0) count += 1
      depth += braceDelta(clean)
      if (depth <= 0) {
        inMod = false
        depth = 0
      }
      continue
    }
    if (clean.length === 0) continue
    if (CFG_TEST_ATTR.test(clean)) {
      const after = clean.replace(CFG_TEST_ATTR, '').trim()
      if (INLINE_MOD_OPEN.test(after)) {
        if (rawLines[idx].trim().length > 0) count += 1
        depth = braceDelta(after)
        inMod = depth > 0
        pendingCfg = false
      } else {
        pendingCfg = after.length === 0 || ATTR_ONLY.test(after)
      }
      continue
    }
    if (pendingCfg) {
      if (ATTR_ONLY.test(clean)) continue
      if (INLINE_MOD_OPEN.test(clean)) {
        if (rawLines[idx].trim().length > 0) count += 1
        depth = braceDelta(clean)
        inMod = depth > 0
      }
      pendingCfg = false
    }
  }
  return count
}

export function hasInlineRustTestModule(source: string): boolean {
  return countInlineRustTestLines(source) > 0
}

/** Verifies parent Rust module gates `mod tests;` with `#[cfg(test)]` and has no ungated `mod tests;`. */
export function hasCfgTestGatedExternalTestsMod(parentSource: string): boolean {
  let pendingCfg = false
  let foundGated = false

  for (const raw of stripRustCommentsAndStrings(parentSource).split(/\r?\n/)) {
    const clean = raw.trim()
    if (clean.length === 0) continue
    if (CFG_TEST_ATTR.test(clean)) {
      const after = clean.replace(CFG_TEST_ATTR, '').trim()
      if (EXTERNAL_TESTS_MOD.test(after)) {
        foundGated = true
        pendingCfg = false
      } else {
        pendingCfg = after.length === 0 || ATTR_ONLY.test(after)
      }
      continue
    }
    if (pendingCfg) {
      if (ATTR_ONLY.test(clean)) continue
      if (EXTERNAL_TESTS_MOD.test(clean)) foundGated = true
      pendingCfg = false
      continue
    }
    if (EXTERNAL_TESTS_MOD.test(clean)) return false
  }
  return foundGated
}

export function verifyRustTestFileGating(repoRoot: string, testFiles: readonly string[]): string[] {
  const violations: string[] = []
  const parents = new Set<string>()
  for (const rel of testFiles) {
    if (!rel.startsWith('src-tauri/src/') || !rel.endsWith('.rs')) continue
    const m = rel.match(/^(.+)\/tests\.rs$/) ?? rel.match(/^(.+?)\/tests\/.+$/)
    if (m) parents.add(m[1])
  }
  for (const dir of [...parents].sort()) {
    const candidates = [
      `${dir}/mod.rs`,
      `${dir}.rs`,
      ...(dir === 'src-tauri/src' ? ['src-tauri/src/lib.rs', 'src-tauri/src/main.rs'] : [])
    ]
    const parent = candidates.find((c) => existsSync(join(repoRoot, c)))
    if (!parent) {
      violations.push(`${dir}/tests: missing parent module declaring #[cfg(test)] mod tests;`)
    } else if (!hasCfgTestGatedExternalTestsMod(readFileSync(join(repoRoot, parent), 'utf8'))) {
      violations.push(`${parent}: ${dir}/tests is not gated by #[cfg(test)] mod tests;`)
    }
  }
  return violations
}
