import { describe, expect, it } from 'bun:test'
import { extractSearchableContent } from '../src/server/services/search-extraction.js'
import {
  CODE_CONTENT_VERSION_LATEST,
  CODE_PLAIN_TEXT_LANGUAGE,
  CodeContentSchema,
  createEmptyCodeContent,
  parseCodeContent,
  serializeCodeContent
} from '../src/shared/schemas/code-content.js'
import {
  hasEditingGrammar,
  resolveEditorLanguage
} from '../src/web/features/code/code-editor-language.js'
import { CODE_LANGUAGES, resolveCodeLanguage } from '../src/web/features/code/code-registry.js'
import { highlightToTokens } from '../src/web/features/code/shiki-service.js'
import { createSourceCapabilities } from '../src/web/features/html-editor/source-capabilities.js'
import { DEFAULT_INDENT_UNIT } from '../src/web/features/html-editor/use-codemirror.js'
import { PAGE_TYPE_REGISTRY } from '../src/web/features/pages/page-type-registry.js'

describe('Code Note content schema', () => {
  it('round-trips source byte-for-byte, including hostile and multiline text', () => {
    const sources = [
      'const x = 1',
      'line one\r\nline two\nline three',
      '  indented\tand "quoted" \'single\' \\ backslash',
      'unicode: café 日本語 🚀',
      '<script>alert("xss")</script>',
      ''
    ]
    for (const source of sources) {
      const stored = serializeCodeContent({
        version: CODE_CONTENT_VERSION_LATEST,
        language: 'javascript',
        source
      })
      const parsed = parseCodeContent(stored)
      expect(parsed.ok).toBe(true)
      if (!parsed.ok) continue
      expect(parsed.content.source).toBe(source)
      expect(parsed.content.language).toBe('javascript')
      expect(parsed.content.version).toBe(1)
    }
  })

  it('is strict: unknown keys, wrong versions and non-string fields are rejected', () => {
    expect(
      CodeContentSchema.safeParse({ version: 1, language: 'js', source: 'x', extra: 1 }).success
    ).toBe(false)
    expect(CodeContentSchema.safeParse({ version: 2, language: 'js', source: 'x' }).success).toBe(
      false
    )
    expect(CodeContentSchema.safeParse({ version: 1, language: 7, source: 'x' }).success).toBe(
      false
    )
    expect(CodeContentSchema.safeParse({ version: 1, language: 'js', source: null }).success).toBe(
      false
    )
    expect(parseCodeContent('{broken').ok).toBe(false)
    expect(parseCodeContent('[]').ok).toBe(false)
  })

  it('creates an empty document with the plain-text sentinel language', () => {
    const empty = createEmptyCodeContent()
    expect(empty).toEqual({ version: 1, language: CODE_PLAIN_TEXT_LANGUAGE, source: '' })
    expect(CODE_LANGUAGES.some((entry) => (entry.id as string) === CODE_PLAIN_TEXT_LANGUAGE)).toBe(
      false
    )
  })
})

describe('Code Note language resolution', () => {
  it('resolves aliases through the one shared registry', () => {
    expect(resolveCodeLanguage('JS')).toBe('javascript')
    expect(resolveEditorLanguage('js')).toBe('javascript')
    expect(resolveEditorLanguage('jsx')).toBe('javascript')
    expect(resolveEditorLanguage('md')).toBe('markdown')
    expect(resolveEditorLanguage('HTML')).toBe('html')
    expect(resolveEditorLanguage('css')).toBe('css')
  })

  it('resolves every registry language to an editor grammar', () => {
    // The lazy grammar catalogue covers every CODE_LANGUAGES entry, so a
    // stored language is always editable with highlighting (or a native grammar).
    for (const language of [
      'ts',
      'typescript',
      'py',
      'python',
      'json',
      'yaml',
      'sql',
      'java',
      'csharp',
      'bash',
      'html',
      'css',
      'markdown',
      'javascript'
    ]) {
      expect(resolveEditorLanguage(language), language).not.toBeNull()
      expect(hasEditingGrammar(language), language).toBe(true)
    }
  })

  it('keeps unknown language ids readable and editable as plain text', () => {
    for (const language of ['rust', 'C++', 'brainfuck', CODE_PLAIN_TEXT_LANGUAGE, '']) {
      expect(resolveEditorLanguage(language)).toBeNull()
      expect(hasEditingGrammar(language)).toBe(false)
    }
    // The fallback is a real CodeEditorLanguage, not an error path.
    expect(DEFAULT_INDENT_UNIT).toBe('  ')
  })
})

describe('Code Note capabilities reuse the shared model', () => {
  it('declares the unified source-editor commands and reports the wrap preference', () => {
    let toggles = 0
    const capabilities = createSourceCapabilities({
      getView: () => null,
      wordWrap: true,
      onToggleWordWrap: () => {
        toggles += 1
      },
      fontSize: 14,
      onFontSizeChange: () => {},
      onOpenFind: () => {},
      onOpenReplace: () => {}
    })
    expect(Object.keys(capabilities.commands).sort()).toEqual(
      [
        'history.undo',
        'history.redo',
        'ide.find',
        'ide.replace',
        'ide.comment',
        'ide.indent',
        'ide.outdent',
        'ide.foldAll',
        'ide.unfoldAll',
        'ide.wordWrap',
        'ide.fontSmaller',
        'ide.fontReset',
        'ide.fontLarger'
      ].sort()
    )
    expect(capabilities.state()['ide.wordWrap']).toEqual({ active: true })
    capabilities.commands['ide.wordWrap']?.()
    expect(toggles).toBe(1)
    // No rich-text commands leaked into a verbatim source editor, and no
    // HTML-only Refresh or Fullscreen the surface does not implement.
    expect(capabilities.commands['mark.bold']).toBeUndefined()
    expect(capabilities.commands['block.heading1']).toBeUndefined()
    expect(capabilities.commands['html.refreshPreview']).toBeUndefined()
    expect(capabilities.commands['ide.fullscreen']).toBeUndefined()
  })
})

describe('Code Note search extraction', () => {
  it('indexes the source text and never the language metadata', () => {
    const stored = serializeCodeContent({
      version: 1,
      language: 'javascript',
      source: 'const secretWord = "zebra"'
    })
    expect(extractSearchableContent('code', stored)).toBe('const secretWord = "zebra"')
    expect(extractSearchableContent('code', stored)).not.toContain('javascript')
    expect(extractSearchableContent('code', '{broken')).toBe('')
  })

  it('leaves the four original page types unchanged', () => {
    expect(extractSearchableContent('diagram', 'anything')).toBe('')
    expect(
      extractSearchableContent(
        'html',
        JSON.stringify({ version: 3, html: '<p>Hi</p>', jsEnabled: false })
      )
    ).toBe('Hi')
    expect(extractSearchableContent('markdown', JSON.stringify({ markdown: '# T' }))).toBe('# T')
    expect(
      extractSearchableContent(
        'rich',
        JSON.stringify([{ type: 'paragraph', content: [{ type: 'text', text: 'Hello' }] }])
      )
    ).toBe('Hello')
    expect(PAGE_TYPE_REGISTRY.code.editor).not.toBeNull()
  })
})

describe('Code Notes are inert', () => {
  it('escapes executable markup in the read-only preview', async () => {
    const source = '<script>window.__pwned = true</script>'
    const outcome = await highlightToTokens(source, 'javascript', 'light')
    expect(outcome.kind).toBe('highlighted')
    if (outcome.kind !== 'highlighted') return
    expect(outcome.html).not.toContain('<script>')
    expect(outcome.html).toMatch(/&#x3C;|&lt;/)
  })

  it('returns a plain outcome for an unknown language instead of executing anything', async () => {
    const outcome = await highlightToTokens('alert(1)', 'not-a-language', 'light')
    expect(outcome.kind).toBe('plain')
    if (outcome.kind !== 'plain') return
    expect(outcome.reason).toBe('unknown_language')
  })
})
