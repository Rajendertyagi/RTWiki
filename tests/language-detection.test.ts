import { describe, expect, it } from 'bun:test'
import {
  detectCodeLanguage,
  isValidJson,
  shouldApplyDetection
} from '../src/web/features/code/language-detection.js'

const hasGrammar = (language: string): boolean =>
  ['javascript', 'json', 'python', 'yaml', 'sql', 'bash', 'html', 'css', 'markdown'].includes(
    language
  )

describe('code language detection', () => {
  it('detects React/JSX as JavaScript', () => {
    const source = [
      "import React, { useState } from 'react'",
      'export default function App() {',
      '  const [n, setN] = useState(0)',
      '  return <div onClick={() => setN(n + 1)}>{n}</div>',
      '}'
    ].join('\n')
    expect(detectCodeLanguage(source, 'json')).toBe('javascript')
  })

  it('detects valid JSON, using the stored hint only for ambiguity', () => {
    expect(detectCodeLanguage('{ "a": 1, "b": [2, 3] }', 'json')).toBe('json')
    expect(detectCodeLanguage('{ "a": 1 }', 'javascript')).toBe('javascript')
    expect(isValidJson('{ "a": 1 }')).toBe(true)
    expect(isValidJson('{ a: 1 }')).toBe(false)
  })

  it('detects Python, YAML, SQL, HTML and shebang scripts', () => {
    expect(detectCodeLanguage('def add(a, b):\n    return a + b\n', 'plaintext')).toBe('python')
    expect(detectCodeLanguage('name: value\nlist:\n  - one\n', 'plaintext')).toBe('yaml')
    expect(detectCodeLanguage('SELECT id FROM pages WHERE id = 1', 'plaintext')).toBe('sql')
    expect(detectCodeLanguage('<!DOCTYPE html><html><body>x</body></html>', 'plaintext')).toBe(
      'html'
    )
    expect(detectCodeLanguage('#!/bin/bash\necho hi', 'plaintext')).toBe('bash')
    expect(detectCodeLanguage('#!/usr/bin/env python3\nprint(1)', 'plaintext')).toBe('python')
  })

  it('returns null for empty or ambiguous text', () => {
    expect(detectCodeLanguage('', 'plaintext')).toBeNull()
    expect(detectCodeLanguage('   ', 'plaintext')).toBeNull()
    expect(detectCodeLanguage('just some prose about notes', 'plaintext')).toBeNull()
    // Prose with colon-labels is not YAML without YAML structure.
    expect(detectCodeLanguage('Note: remember this\nTODO: and this', 'plaintext')).toBeNull()
    // A JS object literal is not JSON.
    expect(detectCodeLanguage('{ a: 1, b: 2 }', 'plaintext')).toBeNull()
    // A JS array with a trailing comma is not JSON.
    expect(detectCodeLanguage('[1, 2, 3,]', 'plaintext')).toBeNull()
  })

  it('keeps valid JSON as JSON when the stored hint is JavaScript', () => {
    // detectCodeLanguage uses the hint only to break the JSON/JS tie; the
    // caller then refuses to apply an equal language.
    expect(detectCodeLanguage('{ "a": 1 }', 'javascript')).toBe('javascript')
    expect(shouldApplyDetection('javascript', 'javascript', '{ "a": 1 }', hasGrammar)).toBe(false)
  })

  it('detects CSS even with @import, but not JavaScript import lines', () => {
    expect(detectCodeLanguage('@import "x.css";\n.card { color: red; }', 'plaintext')).toBe('css')
    expect(detectCodeLanguage("import x from 'y'\nconst a = 1", 'plaintext')).toBeNull()
  })
})

describe('when detection is applied', () => {
  it('applies to plain text, unknown, grammared-mismatch and invalid JSON', () => {
    expect(shouldApplyDetection('plaintext', 'python', 'def f(): pass', hasGrammar)).toBe(true)
    expect(shouldApplyDetection('', 'python', 'def f(): pass', hasGrammar)).toBe(true)
    expect(shouldApplyDetection('rust', 'javascript', 'const x = 1', hasGrammar)).toBe(true)
    expect(shouldApplyDetection('json', 'javascript', 'import x from "react"', hasGrammar)).toBe(
      true
    )
  })

  it('never overrides a correct or deliberate choice', () => {
    expect(shouldApplyDetection('python', 'python', 'def f(): pass', hasGrammar)).toBe(false)
    expect(shouldApplyDetection('javascript', 'python', 'def f(): pass', hasGrammar)).toBe(false)
    expect(shouldApplyDetection('json', 'json', '{ "a": 1 }', hasGrammar)).toBe(false)
    // A detected language with no grammar is not applied.
    expect(shouldApplyDetection('plaintext', 'brainfuck', '++++', hasGrammar)).toBe(false)
  })
})
