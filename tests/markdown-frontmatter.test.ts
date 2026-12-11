import { beforeAll, describe, expect, it } from 'bun:test'
import {
  MAX_FRONTMATTER_BYTES,
  parseMarkdownFrontmatter,
  splitMarkdownFrontmatter
} from '../src/web/features/markdown/markdown-frontmatter.js'
import { sharedDom } from './utils/dom-harness.js'

/**
 * Frontmatter splitting/parsing and its agreement with the renderer
 * (plan M7c1 / F3, invariants 4 and 5).
 *
 * The splitter in `markdown-frontmatter.ts` must agree with what the
 * renderer consumes through `micromark-extension-frontmatter`: for every
 * source in the corpus below, the splitter finds a fence exactly when the
 * rendered output contains none of the frontmatter text. The rules were
 * measured against the pinned renderer first (BOM skipped, CRLF and lone
 * CR line endings, tab/space trailing after fences, closing fence at EOF
 * with no newline, vertical tab/form feed rejected) and are pinned here
 * so a package change or a splitter edit that drifts is caught by test,
 * not by a panel that disagrees with the preview.
 */
let renderMarkdown: (source: string) => string

beforeAll(async () => {
  sharedDom()
  ;({ renderMarkdown } = await import('../src/web/features/markdown/markdown-render.js'))
})

describe('splitMarkdownFrontmatter', () => {
  it('splits a basic YAML block', () => {
    const source = '---\ntitle: X\ntags:\n  - a\n---\n\nBody'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.raw).toBe('title: X\ntags:\n  - a\n')
    expect(source.slice(split?.bodyStart)).toBe('\nBody')
  })

  it('splits a basic TOML block', () => {
    const source = '+++\ntitle = "X"\n+++\n\nBody'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('toml')
    expect(split?.raw).toBe('title = "X"\n')
    expect(source.slice(split?.bodyStart)).toBe('\nBody')
  })

  it('tolerates trailing spaces and tabs after both fences', () => {
    const source = '---  \ntitle: X\n--- \t\nBody'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.raw).toBe('title: X\n')
    expect(source.slice(split?.bodyStart)).toBe('Body')
  })

  it('handles CRLF line endings', () => {
    const source = '---\r\ntitle: X\r\n---\r\nBody'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.raw).toBe('title: X\r\n')
    expect(source.slice(split?.bodyStart)).toBe('Body')
  })

  it('handles lone-CR line endings', () => {
    const source = '---\rtitle: X\r---\rBody'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.raw).toBe('title: X\r')
    expect(source.slice(split?.bodyStart)).toBe('Body')
  })

  it('accepts a closing fence at EOF with no trailing newline', () => {
    const source = '---\ntitle: X\n---'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.bodyStart).toBe(source.length)
  })

  it('accepts a closing fence at EOF with trailing spaces', () => {
    const source = '---\ntitle: X\n---  '
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.bodyStart).toBe(source.length)
  })

  it('returns null for an unclosed block', () => {
    expect(splitMarkdownFrontmatter('---\ntitle: X\n\nBody')).toBeNull()
    expect(splitMarkdownFrontmatter('+++\ntitle = "X"\n\nBody')).toBeNull()
  })

  it('returns null when the fence is not at the start of the document', () => {
    expect(splitMarkdownFrontmatter('Intro paragraph.\n\n---\ntitle: X\n---\n\nAfter')).toBeNull()
    expect(splitMarkdownFrontmatter('\n---\ntitle: X\n---\n\nBody')).toBeNull()
  })

  it('returns null for an indented opening fence', () => {
    expect(splitMarkdownFrontmatter(' ---\ntitle: X\n---\n\nBody')).toBeNull()
    expect(splitMarkdownFrontmatter('\t---\ntitle: X\n---\n\nBody')).toBeNull()
  })

  it('skips a leading byte-order mark (measured: the renderer consumes it)', () => {
    const source = '\uFEFF---\ntitle: X\n---\nBody'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(split?.raw).toBe('title: X\n')
    expect(source.slice(split?.bodyStart)).toBe('Body')
    expect(splitMarkdownFrontmatter('\uFEFF+++\ntitle = "X"\n+++\nBody')?.fence).toBe('toml')
  })

  it('leaves fence-like lines in the body untouched', () => {
    const source = '---\ntitle: X\n---\n\n---\n\nAfter'
    const split = splitMarkdownFrontmatter(source)
    expect(split?.fence).toBe('yaml')
    expect(source.slice(split?.bodyStart)).toBe('\n---\n\nAfter')
    // A fenced code block at the start is not frontmatter at all.
    expect(splitMarkdownFrontmatter('```\n---\ntitle: X\n---\n```')).toBeNull()
  })

  it('returns null for near-miss fences', () => {
    // Four dashes: the fourth dash is neither space/tab nor a line ending.
    expect(splitMarkdownFrontmatter('----\ntitle: X\n---\n\nBody')).toBeNull()
    // Closing fence with trailing junk is content, so the block is unclosed.
    expect(splitMarkdownFrontmatter('---\ntitle: X\n---x\n\nBody')).toBeNull()
    // The closing fence must match the opening fence.
    expect(splitMarkdownFrontmatter('---\ntitle: X\n+++\n\nBody')).toBeNull()
    // An indented closing fence does not close.
    expect(splitMarkdownFrontmatter('---\ntitle: X\n ---\n\nBody')).toBeNull()
    // Vertical tab / form feed after the fence are not markdown space.
    expect(splitMarkdownFrontmatter('---\x0b\ntitle: X\n---\n\nBody')).toBeNull()
    expect(splitMarkdownFrontmatter('---\x0c\ntitle: X\n---\n\nBody')).toBeNull()
  })

  it('returns null for a lone opening fence at EOF', () => {
    expect(splitMarkdownFrontmatter('---')).toBeNull()
    expect(splitMarkdownFrontmatter('---\n')).toBeNull()
    expect(splitMarkdownFrontmatter('---\t')).toBeNull()
  })

  it('splits an empty block with empty raw content', () => {
    const split = splitMarkdownFrontmatter('---\n---\nBody')
    expect(split?.fence).toBe('yaml')
    expect(split?.raw).toBe('')
  })
})

describe('splitter/renderer agreement', () => {
  /**
   * For each source: the splitter's verdict must match the renderer's
   * consumption. Consumption is observed the same way the renderer's own
   * frontmatter tests observe it — the probe token inside the block is
   * absent from the output exactly when the block was consumed.
   */
  const corpus: Array<{ name: string; source: string; fence: 'yaml' | 'toml' | null }> = [
    { name: 'yaml basic', source: '---\nfmprobe: 1\n---\n\nBody', fence: 'yaml' },
    { name: 'toml basic', source: '+++\nfmprobe = 1\n+++\n\nBody', fence: 'toml' },
    { name: 'CRLF yaml', source: '---\r\nfmprobe: 1\r\n---\r\n\r\nBody', fence: 'yaml' },
    { name: 'CR yaml', source: '---\rfmprobe: 1\r---\r\rBody', fence: 'yaml' },
    { name: 'BOM yaml', source: '\uFEFF---\nfmprobe: 1\n---\n\nBody', fence: 'yaml' },
    { name: 'BOM toml', source: '\uFEFF+++\nfmprobe = 1\n+++\n\nBody', fence: 'toml' },
    { name: 'tab after fences', source: '---\t\nfmprobe: 1\n---\t\n\nBody', fence: 'yaml' },
    { name: 'spaces after fences', source: '---  \nfmprobe: 1\n---  \n\nBody', fence: 'yaml' },
    { name: 'EOF close no newline', source: '---\nfmprobe: 1\n---', fence: 'yaml' },
    { name: 'EOF close trailing spaces', source: '---\nfmprobe: 1\n---  ', fence: 'yaml' },
    { name: 'toml EOF close', source: '+++\nfmprobe = 1\n+++', fence: 'toml' },
    { name: 'unclosed yaml', source: '---\nfmprobe: 1\n\nBody', fence: null },
    { name: 'unclosed toml', source: '+++\nfmprobe = 1\n\nBody', fence: null },
    {
      name: 'not at start',
      source: 'Intro paragraph.\n\n---\nfmprobe: 1\n---\n\nAfter',
      fence: null
    },
    { name: 'blank first line', source: '\n---\nfmprobe: 1\n---\n\nBody', fence: null },
    { name: 'indented open', source: ' ---\nfmprobe: 1\n---\n\nBody', fence: null },
    { name: 'four dashes open', source: '----\nfmprobe: 1\n---\n\nBody', fence: null },
    { name: 'close junk', source: '---\nfmprobe: 1\n---x\n\nBody', fence: null },
    { name: 'mixed close', source: '---\nfmprobe: 1\n+++\n\nBody', fence: null },
    { name: 'indented close', source: '---\nfmprobe: 1\n ---\n\nBody', fence: null },
    { name: 'vertical tab after open', source: '---\x0b\nfmprobe: 1\n---\n\nBody', fence: null },
    { name: 'code fence at start', source: '```\n---\nfmprobe: 1\n---\n```', fence: null },
    {
      name: 'frontmatter then thematic break in body',
      source: '---\nfmprobe: 1\n---\n\n---\n\nAfter',
      fence: 'yaml'
    }
  ]

  for (const entry of corpus) {
    it(`agrees on ${entry.name}`, () => {
      const split = splitMarkdownFrontmatter(entry.source)
      expect(split?.fence ?? null).toBe(entry.fence)
      const html = renderMarkdown(entry.source)
      // Consumed iff the probe token never reaches the output.
      expect(html.includes('fmprobe')).toBe(entry.fence === null)
    })
  }
})

describe('parseMarkdownFrontmatter', () => {
  it('parses YAML scalars', async () => {
    const result = await parseMarkdownFrontmatter(
      '---\ntitle: Hello\ncount: 3\nflag: true\n---\n\nBody'
    )
    expect(result).toEqual({ fence: 'yaml', data: { title: 'Hello', count: 3, flag: true } })
  })

  it('parses a YAML list', async () => {
    const result = await parseMarkdownFrontmatter('---\ntags:\n  - alpha\n  - beta\n---\n\nBody')
    expect(result).toEqual({ fence: 'yaml', data: { tags: ['alpha', 'beta'] } })
  })

  it('parses nested YAML', async () => {
    const result = await parseMarkdownFrontmatter(
      '---\nmeta:\n  author: Ada\n  year: 2026\n---\n\nBody'
    )
    expect(result).toEqual({ fence: 'yaml', data: { meta: { author: 'Ada', year: 2026 } } })
  })

  it('leaves a YAML timestamp as a string (measured default core schema)', async () => {
    // eemeli/yaml's default schema is YAML 1.2 core: `2026-01-15` stays the
    // string "2026-01-15" rather than becoming a Date. Pinned so a parser
    // option change here is noticed; the panel displays it verbatim, which
    // is the same text the Date formatting would produce.
    const result = await parseMarkdownFrontmatter('---\nwhen: 2026-01-15\n---\n\nBody')
    expect(result).toEqual({ fence: 'yaml', data: { when: '2026-01-15' } })
  })

  it('parses TOML', async () => {
    const result = await parseMarkdownFrontmatter('+++\ntitle = "Hello"\ncount = 3\n+++\n\nBody')
    expect(result).toEqual({ fence: 'toml', data: { title: 'Hello', count: 3 } })
  })

  it('parses a TOML date to a Date', async () => {
    const result = await parseMarkdownFrontmatter('+++\nwhen = 2026-01-15\n+++\n\nBody')
    expect(result?.fence).toBe('toml')
    const when = result?.data.when
    expect(when).toBeInstanceOf(Date)
    expect((when as Date).toISOString().slice(0, 10)).toBe('2026-01-15')
  })

  it('returns null for invalid YAML', async () => {
    expect(await parseMarkdownFrontmatter('---\ntitle: [unclosed\n---\n\nBody')).toBeNull()
  })

  it('returns null for invalid TOML', async () => {
    expect(await parseMarkdownFrontmatter('+++\ntitle = \n+++\n\nBody')).toBeNull()
  })

  it('returns null for a non-object root', async () => {
    expect(await parseMarkdownFrontmatter('---\n- alpha\n- beta\n---\n\nBody')).toBeNull()
    expect(await parseMarkdownFrontmatter('---\njustastring\n---\n\nBody')).toBeNull()
    expect(await parseMarkdownFrontmatter('---\n---\n\nBody')).toBeNull()
  })

  it('returns null when the block exceeds the size cap', async () => {
    const oversized = `---\nkey: "${'x'.repeat(MAX_FRONTMATTER_BYTES + 1)}"\n---\n\nBody`
    expect(await parseMarkdownFrontmatter(oversized)).toBeNull()
  })

  it('returns null when there is no fence', async () => {
    expect(await parseMarkdownFrontmatter('# Heading\n\nBody')).toBeNull()
    expect(await parseMarkdownFrontmatter('---\ntitle: X\n\nBody')).toBeNull()
  })
})
