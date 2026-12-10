import { describe, expect, it } from 'bun:test'
import { readFileSync } from 'node:fs'
import { CODE_LANGUAGES } from '../src/web/features/code/code-registry.js'
import {
  EDITOR_LANGUAGES,
  hasEditorLanguage,
  loadEditorLanguage,
  loadLanguageSupport
} from '../src/web/features/code/editor-language-loader.js'

/**
 * The lazy grammar catalogue: every registry language has a grammar, nothing
 * loads eagerly, and concurrent loads share one download.
 */
describe('editor language loader', () => {
  it('has a grammar for every CODE_LANGUAGES id', () => {
    expect(CODE_LANGUAGES.length).toBe(12)
    for (const entry of CODE_LANGUAGES) {
      expect(hasEditorLanguage(entry.id), entry.id).toBe(true)
    }
  })

  it('has no grammar for an unknown id and resolves null', async () => {
    expect(hasEditorLanguage('brainfuck-not-registered')).toBe(false)
    expect(await loadEditorLanguage('brainfuck-not-registered')).toBeNull()
  })

  it('caches one pending load per language', () => {
    const first = loadLanguageSupport('python')
    const second = loadLanguageSupport('python')
    expect(first).toBe(second)
  })

  it('imports grammars lazily, never at module load', () => {
    // A build check the bundler cannot lie about: the loader module must not
    // statically import any grammar package, only the CodeMirror core modules.
    const source = readFileSync(
      new URL('../src/web/features/code/editor-language-loader.ts', import.meta.url),
      'utf8'
    )
    const staticImports = source.match(/^import .*$/gm) ?? []
    expect(staticImports.some((line) => line.includes('legacy-modes'))).toBe(false)
    expect(staticImports.some((line) => line.includes('lang-json'))).toBe(false)
    expect(staticImports.some((line) => line.includes('lang-python'))).toBe(false)
  })

  it('exposes one LanguageDescription per registry entry for Markdown fences', () => {
    expect(EDITOR_LANGUAGES.length).toBe(CODE_LANGUAGES.length)
    const names = EDITOR_LANGUAGES.map((entry) => entry.name)
    expect(names).toContain('Python')
    expect(names).toContain('JSON')
    expect(names).toContain('YAML')
  })
})
