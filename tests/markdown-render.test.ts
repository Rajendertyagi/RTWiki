import { beforeAll, describe, expect, it } from 'bun:test'
import {
  buildInternalLinkHref,
  isUuid,
  parseInternalLinkHref
} from '../src/shared/schemas/page-links.js'
import { UI_TEXT } from '../src/web/config/index.js'
import { parseFragment, sharedDom } from './utils/dom-harness.js'

/**
 * Markdown rendering, and the sanitiser that guards it.
 *
 * ## Why the DOM is installed before the module is imported
 *
 * `markdown-render.ts` creates its DOMPurify instance at import time, bound to the
 * ambient `window`. Bun has no DOM, so without this the sanitiser would run
 * without a document and the security assertions below would be asserting against
 * a no-op — which is the worst possible failure for a test whose whole job is to
 * prove markup does not survive. The globals are installed first and the module is
 * imported dynamically afterwards, so the instance under test is a real one.
 *
 * The DOM comes from `sharedDom()` and is **never closed**. See that module: the
 * instance is cached for the life of the process, and a second test file closing
 * its own JSDOM would invalidate the sanitiser every later file is still using.
 */
let renderMarkdown: (source: string) => string
let renderMarkdownWithOptions: (
  source: string,
  options?: {
    resolvePageTitle?: (id: string) => string | undefined
    resolvePageContent?: (id: string) => string | undefined
    hostPageId?: string
  }
) => string

beforeAll(async () => {
  sharedDom()
  ;({ renderMarkdown, renderMarkdownWithOptions } = await import(
    '../src/web/features/markdown/markdown-render.js'
  ))
})

/** Parses rendered output so assertions are about structure, not about substrings. */
function parse(html: string): Document {
  return parseFragment(html)
}

describe('GFM features render', () => {
  it('renders a table with its header and body cells', () => {
    const doc = parse(renderMarkdown('| a | b |\n| - | - |\n| 1 | 2 |'))
    expect(doc.querySelector('table')).not.toBeNull()
    expect([...doc.querySelectorAll('th')].map((th) => th.textContent)).toEqual(['a', 'b'])
    expect([...doc.querySelectorAll('td')].map((td) => td.textContent)).toEqual(['1', '2'])
  })

  it('renders a task list as checkboxes, and that is what the CSS now targets', () => {
    // The class the old stylesheet selected is emitted by neither parser, so this
    // asserts the *structure* the stylesheet now matches on instead: an `input`
    // that is the first child of its `li`.
    const doc = parse(renderMarkdown('- [x] done\n- [ ] open'))
    const items = [...doc.querySelectorAll('li')]
    expect(items).toHaveLength(2)
    const boxes = [...doc.querySelectorAll('li > input[type="checkbox"]')]
    expect(boxes).toHaveLength(2)
    expect(boxes[0].hasAttribute('checked')).toBe(true)
    expect(boxes[1].hasAttribute('checked')).toBe(false)
    // Both are disabled: a task list is a record, not a control.
    expect(boxes.every((b) => b.hasAttribute('disabled'))).toBe(true)
    // And the dead class really is absent, which is why the rule had to change.
    expect(doc.querySelectorAll('.task-list-item')).toHaveLength(0)
  })

  it('renders strikethrough as <del>', () => {
    const doc = parse(renderMarkdown('~~gone~~'))
    expect(doc.querySelector('del')?.textContent).toBe('gone')
  })

  it('turns a bare URL into a link', () => {
    const doc = parse(renderMarkdown('see https://example.com now'))
    const link = doc.querySelector('a')
    expect(link?.getAttribute('href')).toBe('https://example.com')
  })

  it('renders a footnote and its definition', () => {
    const doc = parse(renderMarkdown('A claim[^1].\n\n[^1]: the note'))
    const ref = doc.querySelector('sup a')
    expect(ref).not.toBeNull()
    expect(doc.body.textContent).toContain('the note')
  })

  it('renders heading levels, and the preview and outline agree on them', () => {
    const doc = parse(renderMarkdown('# One\n\n### Three'))
    expect(doc.querySelector('h1')?.textContent).toBe('One')
    expect(doc.querySelector('h3')?.textContent).toBe('Three')
  })
})

describe('dangerous markup does not survive', () => {
  it('escapes raw HTML rather than rendering it', () => {
    // A behaviour change from `marked`, and the point of the swap: raw HTML in
    // Markdown is now inert at the parser, not merely stripped afterwards.
    const html = renderMarkdown('<b>bold</b>')
    expect(parse(html).querySelector('b')).toBeNull()
    expect(parse(html).body.textContent).toContain('<b>bold</b>')
  })

  it.each([
    ['a script element', '<script>alert(1)</script>', 'script'],
    ['an iframe', '<iframe src="https://example.com"></iframe>', 'iframe'],
    ['an inline event handler', '<img src="x" onerror="alert(1)">', 'img'],
    ['a form', '<form action="/x"><input name="y"></form>', 'form'],
    ['an object', '<object data="/x"></object>', 'object'],
    ['a style block', '<style>body{display:none}</style>', 'style']
  ])('strips %s', (_label, source, tag) => {
    /**
     * Asserted on the parsed DOM, not on the HTML string.
     *
     * A substring check would be wrong here, and instructive about why: the parser
     * *escapes* the markup, so the output legitimately contains the characters
     * `onerror=` and `<script` — as visible text. `expect(html).not.toMatch(...)`
     * failed against output that was in fact completely inert. The property that
     * matters is that no such element exists and no attribute is an event handler.
     */
    const doc = parse(renderMarkdown(source))
    expect(doc.querySelector(tag)).toBeNull()
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
        expect(attr.value.toLowerCase()).not.toContain('javascript:')
      }
    }
  })

  it('renders a markdown link with a javascript: URL as text, not a link', () => {
    const doc = parse(renderMarkdown('[click](javascript:alert(1))'))
    for (const a of doc.querySelectorAll('a')) {
      expect(a.getAttribute('href')?.toLowerCase()).not.toContain('javascript:')
    }
  })

  it('keeps script out even when the parser is handed HTML that looks like a tag', () => {
    // The parser escapes it, so the sanitiser never sees an element to allow.
    const doc = parse(renderMarkdown('<img src=x onerror=alert(1)>'))
    expect(doc.querySelectorAll('script')).toHaveLength(0)
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase()).not.toMatch(/^on/)
      }
    }
  })

  it('escapes MathML and SVG from Markdown source, so the widened profile is unreachable from user input', () => {
    /**
     * The most important thing this file establishes about the profile widening.
     *
     * Because the parser escapes raw HTML, a user cannot get `<math>` or `<svg>`
     * into the sanitiser at all - the characters arrive escaped and the widened
     * `USE_PROFILES` never sees them. The widening therefore widens what *our own
     * generated markup* may contain (KaTeX, diagrams), not what a user's keystrokes
     * can. That is a much smaller change to the security posture than the profile
     * diff alone suggests, and it is worth a test so a future change that stops
     * escaping raw HTML is noticed here.
     */
    const doc = parse(renderMarkdown('<math><msqrt><mn>2</mn></msqrt></math>'))
    expect(doc.querySelector('math')).toBeNull()
    expect(doc.body.textContent).toContain('<math>')
  })
})

describe('maths render', () => {
  it('renders inline math, with both the MathML and the HTML layers', () => {
    const doc = parse(renderMarkdown('Cost is $E=mc^2$ exactly.'))
    const katex = doc.querySelector('.katex')
    expect(katex, 'KaTeX must produce output').not.toBeNull()
    // The MathML subtree is what a screen reader reads; the `.katex-html` span is
    // what everyone else sees. Losing either is a regression, and the MathML half
    // is the one the old sanitiser profile deleted silently.
    expect(doc.querySelector('.katex-mathml math')).not.toBeNull()
    expect(doc.querySelector('.katex-html')).not.toBeNull()
    expect(katex?.textContent).toContain('E=mc2')
  })

  it('renders display math, but only in the multi-line form', () => {
    /**
     * The form matters and is not obvious. Measured across five shapes:
     *
     *   $$\frac{a}{b}$$          on one line          -> math-INLINE
     *   $$ \frac{a}{b} $$        one line, spaced      -> math-INLINE
     *   $$                       own line, content on  -> math-DISPLAY
     *   \frac{a}{b}
     *   $$
     *
     * `micromark-extension-math` only reaches its `mathFlow` construct when the
     * opening `$$` is alone on its line, so the one-line form is text maths wearing
     * a different delimiter. Asserted both ways, because a user who writes
     * `$$x$$` on one line and gets inline maths has found a real limitation and it
     * should be visible in a test rather than discovered in the app.
     */
    const oneLine = parse(renderMarkdown('$$\\frac{a}{b}$$'))
    expect(oneLine.querySelector('.math-display')).toBeNull()
    expect(oneLine.querySelector('.math-inline')).not.toBeNull()
    // The maths is still correct; only the presentation differs.
    expect(oneLine.querySelector('.katex-mathml math mfrac')).not.toBeNull()

    const block = parse(renderMarkdown('before\n\n$$\n\\frac{a}{b}\n$$\n\nafter'))
    expect(block.querySelector('.math-display'), 'multi-line $$ is display maths').not.toBeNull()
    expect(block.querySelector('.math-display mfrac')).not.toBeNull()
  })

  it('renders a radical with its MathML root and its SVG overlay', () => {
    // The two halves that were being stripped. A radical is a MathML <msqrt> plus an
    // SVG overlay drawn by KaTeX; if either is gone the expression degrades to a
    // bare "2".
    const doc = parse(renderMarkdown('$\\sqrt{2}$'))
    expect(doc.querySelector('.katex-mathml math msqrt')).not.toBeNull()
    expect(doc.querySelector('.katex-html svg'), 'the SVG overlay must survive').not.toBeNull()
  })

  it('renders maths inside a list item and a blockquote', () => {
    const list = parse(renderMarkdown('- item with $a^2$'))
    expect(list.querySelector('li .katex')).not.toBeNull()
    const quote = parse(renderMarkdown('> quoted $a^2$'))
    expect(quote.querySelector('blockquote .katex')).not.toBeNull()
  })

  it('renders a literal dollar for an escaped one', () => {
    const doc = parse(renderMarkdown('Escaped \\$5 and \\$x$.'))
    expect(doc.querySelector('.katex'), 'an escaped dollar is not maths').toBeNull()
    expect(doc.body.textContent).toBe('Escaped $5 and $x$.')
  })
})

describe('the $ delimiter follows GitHub’s adjacency rule', () => {
  /**
   * `micromark-extension-math@3.1.0` decides inline maths by **marker count**: with
   * `singleDollarTextMath` on, one `$` opens maths and anything may sit between the
   * delimiters. It has no option for adjacency, so it cannot express the rule below.
   *
   * RTWiki now owns the inline construct (`math-inline-github-rule.ts`) and implements
   * GitHub's documented rule: the opening `$` is followed by a non-whitespace
   * character, the closing `$` is preceded by a non-whitespace character, and the
   * closing `$` is not followed by a digit.
   *
   * Every case below asserts the **rendered output**, not the parser's intent, and
   * asserts on the DOM rather than by substring-matching the HTML.
   */

  it.each([
    ['Only $100.'],
    ['Earn $5 million.'],
    ['The fee is $100.'],
    ['Pay $5 or $10 today.'],
    ['Between $3 and $4.'],
    ['It cost $20,000 and $30,000 won.'],
    ['Budget is $100 for food and rent.'],
    ['costs \\$100 only'],
    ['Use `$x$` in code']
  ])('leaves %s as text', (source) => {
    const doc = parse(renderMarkdown(source))
    expect(doc.querySelector('.katex'), `"${source}" must not become maths`).toBeNull()
  })

  it.each([['value $E=mc^2$ here'], ['$a+b$'], ['($x$)'], ['$x$, then more']])(
    'renders %s as maths',
    (source) => {
      const doc = parse(renderMarkdown(source))
      expect(doc.querySelector('.katex'), `"${source}" must become maths`).not.toBeNull()
    }
  )

  it('keeps the literal text of a rejected candidate intact', () => {
    // The `$` characters must survive as text, not be swallowed along with the failed
    // attempt. A construct that failed to match but consumed input would drop them.
    expect(parse(renderMarkdown('Pay $5 or $10 today.')).body.textContent).toBe(
      'Pay $5 or $10 today.'
    )
    expect(parse(renderMarkdown('Between $3 and $4.')).body.textContent).toBe('Between $3 and $4.')
  })

  it('leaves a lone unmatched $ as literal text', () => {
    for (const source of ['costs $100', 'a $ b', 'trailing $']) {
      const doc = parse(renderMarkdown(source))
      expect(doc.querySelector('.katex'), `"${source}"`).toBeNull()
    }
  })

  it('refuses a closer followed by a digit, per condition 3', () => {
    // The one condition that needs a character *after* the closer, which is why the
    // construct defers its verdict by one state.
    const doc = parse(renderMarkdown('value $x$5'))
    expect(doc.querySelector('.katex'), 'a closer followed by a digit is not a closer').toBeNull()
  })

  it('resolves $a$$b$ the same way the package did, and pins that', () => {
    /**
     * **Recorded resolution: one expression, and KaTeX cannot render it.**
     *
     * `$a$$b$` opens with a run of one `$` and the next run it meets has two, so the
     * run sizes do not match. The construct then keeps scanning inside the same
     * expression and the final single `$` matches, leaving the TeX source `a$$b`,
     * which KaTeX reports as an error and shows the source for.
     *
     * This is **not** a regression introduced here. The upstream package was measured
     * against this construct and produces byte-identical output for `$a$$b$`,
     * `x $a$$b$ y`, `$a$$b$ $c$`, `$$x$$`, `$a$ $b$` and `$a$$b`, because the run
     * matching and the `previous` guard are both carried over from it. It is pinned
     * so that a future change to either is noticed, and it is written down in
     * Two expressions side by side need a space: `$a$ $b$` is two.
     */
    const doc = parse(renderMarkdown('$a$$b$'))
    expect(doc.querySelectorAll('.math-display').length).toBe(0)
    expect(doc.querySelectorAll('.math-inline').length, 'one expression, not two').toBe(1)
    expect(doc.querySelectorAll('.katex-error').length, 'KaTeX rejects a$$b').toBe(1)
    expect(doc.body.textContent).toBe('a$$b')

    // The documented way to write two adjacent expressions.
    const spaced = parse(renderMarkdown('$a$ $b$'))
    expect(spaced.querySelectorAll('.katex').length, 'a space makes them two').toBe(2)
  })

  it('does not fire where the $ is not text content', () => {
    // The negative cases that must survive the new construct. A `$` inside any of
    // these is not free text, so the construct must never see it.
    //
    // Note what is *not* in this list: link **text**. Measured, `[link $x$](url)`
    // does render maths, and that is the correct result rather than a leak — link text
    // is ordinary inline text and GitHub renders maths in it too. What must stay
    // inert is everything that is a URL or an attribute, which is asserted here.
    for (const source of [
      '`$x$`',
      '```\n$x$\n```',
      '```latex\n$x$\n```',
      '[link](https://example.com/$x$)',
      '![alt $x$](https://example.com/i.png)',
      '![alt](https://example.com/i.png "$x$")',
      '<https://example.com/$x$>'
    ]) {
      expect(parse(renderMarkdown(source)).querySelector('.katex'), `"${source}"`).toBeNull()
    }
  })

  it('does render maths in link text, which is ordinary inline text', () => {
    // The counterpart to the test above, pinned so the boundary is deliberate and not
    // accidental: text content is parsed, attribute content is not.
    const doc = parse(renderMarkdown('[link $x$](https://example.com)'))
    expect(doc.querySelector('a .katex'), 'link text is inline text').not.toBeNull()
  })

  it('still renders a $$ display block unchanged', () => {
    // The package's `flow` construct is reused verbatim, so display maths is untouched.
    const block = parse(renderMarkdown('before\n\n$$\n\\frac{a}{b}\n$$\n\nafter'))
    expect(block.querySelector('.math-display')).not.toBeNull()
    expect(block.querySelector('.math-display mfrac')).not.toBeNull()
    // And the one-line form keeps its commit-2 behaviour, which is left alone
    // deliberately: it matches GitHub's documented syntax to require `$$` on its own line.
    const oneLine = parse(renderMarkdown('$$\\frac{a}{b}$$'))
    expect(oneLine.querySelector('.math-display')).toBeNull()
    expect(oneLine.querySelector('.math-inline')).not.toBeNull()
  })
})

describe('code is never maths', () => {
  it('leaves inline code literal', () => {
    const doc = parse(renderMarkdown('Use `$x$` literally.'))
    expect(doc.querySelector('.katex')).toBeNull()
    const code = doc.querySelector('code')
    expect(code?.textContent).toBe('$x$')
  })

  it('leaves a latex fence literal — no react-katex recipe here', () => {
    const doc = parse(renderMarkdown('```latex\n\\sqrt{2}\n```'))
    expect(doc.querySelector('.katex')).toBeNull()
    expect(doc.querySelector('code.language-latex')?.textContent).toContain('\\sqrt{2}')
  })

  it('leaves a fence with an unknown language literal', () => {
    const doc = parse(renderMarkdown('```\n$x$\n```'))
    expect(doc.querySelector('.katex')).toBeNull()
  })
})

describe('invalid TeX degrades instead of breaking the page', () => {
  it('renders the source in an error span and keeps the rest of the page', () => {
    // `throwOnError: false` is chosen precisely so one typo cannot blank a note.
    // With throwing enabled, this input would make the whole preview fail.
    const doc = parse(renderMarkdown('Before.\n\nBroken $\\frac{1}{$ here.\n\nAfter.'))
    const error = doc.querySelector('.katex-error')
    expect(error, 'the failure must be visible, not silent').not.toBeNull()
    // The rest of the document is intact, which is the point of the option.
    expect(doc.body.textContent).toContain('Before.')
    expect(doc.body.textContent).toContain('After.')
    // And the error is a styled span, not a live element.
    expect(doc.querySelectorAll('script')).toHaveLength(0)
  })
})

describe('maths cannot become an injection vector', () => {
  /**
   * Every one of KaTeX's `trust`-gated commands, fed through the real pipeline.
   *
   * `trust: false` is the control, and it is asserted by **effect** rather than by
   * reading the flag: with trust on, `\href` would emit a live anchor. These must
   * render as visible TeX in KaTeX's error colour with no live element and no
   * `javascript:` URL anywhere.
   */
  it.each([
    ['\\href{javascript:alert(1)}{x}', 'href'],
    ['\\url{javascript:alert(1)}', 'url'],
    ['\\htmlClass{evil}{y}', 'htmlClass'],
    ['\\htmlId{evil}{y}', 'htmlId'],
    ['\\htmlData{foo=bar}{z}', 'htmlData'],
    ['\\includegraphics{https://evil.test/x.png}', 'includegraphics']
  ])('refuses the trust-gated command %s', (tex) => {
    const html = renderMarkdown(`Text ${tex} more.`)
    const doc = parse(html)

    // No live element of any kind, and no event handler - asserted on the DOM, not
    // by matching the HTML string. A string match on escaped text reports a leak
    // that is not one, which is how a wrong call gets made.
    expect(doc.querySelectorAll('script')).toHaveLength(0)
    expect(doc.querySelectorAll('iframe')).toHaveLength(0)
    expect(doc.querySelectorAll('object')).toHaveLength(0)
    expect(doc.querySelectorAll('embed')).toHaveLength(0)
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
        expect(attr.value.toLowerCase(), `${el.tagName}[${attr.name}]`).not.toContain('javascript:')
      }
    }
    // The image-loading command must not have produced an <img> either.
    expect(doc.querySelectorAll('img')).toHaveLength(0)
  })

  it('renders a refused command as visible TeX rather than dropping it', () => {
    // Silently swallowing it would be worse than refusing it: the author would have
    // no idea why their expression did nothing.
    const doc = parse(renderMarkdown('Click $\\href{javascript:alert(1)}{x}$ now.'))
    expect(doc.body.textContent).toContain('href')
    expect(doc.querySelector('a')).toBeNull()
  })

  it('keeps hostile TeX from smuggling anything through the sanitiser', () => {
    // The `-->` trap in reverse: TeX travels as text content, and this is the
    // property that makes that safe. Asserted on the parsed DOM.
    for (const tex of [
      '\\text{</div><script>alert(1)</script>}',
      '\\text{--><img src=x onerror=alert(1)>}',
      '\\text{javascript:alert(1)}',
      '\\rule{1em}{\\text{</style><script>alert(1)</script>}}'
    ]) {
      const doc = parse(renderMarkdown(`Math $${tex}$ end.`))
      expect(doc.querySelectorAll('script'), tex).toHaveLength(0)
      expect(doc.querySelectorAll('style'), tex).toHaveLength(0)
      for (const el of doc.querySelectorAll('*')) {
        for (const attr of [...el.attributes]) {
          expect(attr.name.toLowerCase()).not.toMatch(/^on/)
        }
      }
    }
  })
})

describe('existing behaviour survives the math extension', () => {
  it('still renders tables, task lists, strikethrough, autolinks and footnotes', () => {
    // The extension was added to a working pipeline; this is the regression guard
    // for the composition rather than for maths.
    const doc = parse(
      renderMarkdown(
        [
          '| a | b |',
          '| - | - |',
          '| 1 | 2 |',
          '',
          '- [x] done',
          '',
          '~~gone~~',
          '',
          'https://example.com',
          '',
          'A note[^1].',
          '',
          '[^1]: the note'
        ].join('\n')
      )
    )
    expect(doc.querySelector('table th')?.textContent).toBe('a')
    expect(doc.querySelector('li input[type="checkbox"]')).not.toBeNull()
    expect(doc.querySelector('del')?.textContent).toBe('gone')
    expect(doc.querySelector('a[href="https://example.com"]')).not.toBeNull()
    expect(doc.body.textContent).toContain('the note')
  })

  it('still escapes raw HTML, now that maths output is in the same stream', () => {
    const doc = parse(renderMarkdown('<b>raw</b> and <script>alert(1)</script>'))
    expect(doc.querySelector('b')).toBeNull()
    expect(doc.querySelectorAll('script')).toHaveLength(0)
  })
})

describe('the page-break directive', () => {
  it('renders a leaf ::page-break as an empty page-break div', () => {
    const doc = parse(renderMarkdown('before\n\n::page-break\n\nafter'))
    const breakEl = doc.querySelector('div.page-break')
    expect(breakEl, 'a leaf ::page-break must render the break element').not.toBeNull()
    expect(breakEl?.textContent).toBe('')
    expect(breakEl?.getAttributeNames()).toEqual(['class'])
    expect(doc.querySelector('.rt-unknown-directive'), 'a claimed leaf is not unknown').toBeNull()
    expect(doc.body.textContent).toContain('before')
    expect(doc.body.textContent).toContain('after')
  })

  it('leaves ::page-break literal inside a code span', () => {
    const doc = parse(renderMarkdown('`::page-break`'))
    expect(doc.querySelector('.page-break')).toBeNull()
    expect(doc.querySelector('code')?.textContent).toBe('::page-break')
  })

  it('leaves ::page-break literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n::page-break\n```'))
    expect(doc.querySelector('.page-break')).toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain('::page-break')
  })

  it('leaves an escaped \\:\\:page-break literal', () => {
    // The supported escape, measured: `\:\:page-break` stays literal text.
    const doc = parse(renderMarkdown('\\:\\:page-break'))
    expect(doc.querySelector('.page-break')).toBeNull()
    expect(doc.body.textContent).toContain('::page-break')
  })

  it('documents that \\::page-break is not a break and is not special-cased', () => {
    // Plan invariant 7: `\::page-break` is measured to parse as `:` plus a
    // text directive, not as the supported escape. It is deliberately not
    // special-cased: the leading `\:` escapes to a literal colon and the
    // remaining `::page-break` is an unclaimed text directive, so it surfaces
    // through the fallback as an unknown directive rather than a break. This
    // test pins that observable shape so a future change cannot silently turn
    // this form into a break.
    const doc = parse(renderMarkdown('\\::page-break'))
    expect(doc.querySelector('.page-break')).toBeNull()
    const unknown = doc.querySelector('.rt-unknown-directive')
    expect(unknown, 'the text directive surfaces through the fallback').not.toBeNull()
    expect(unknown?.getAttribute('data-directive')).toBe('page-break')
    expect(doc.body.textContent).toBe('::::page-break')
  })

  it('hands a container :::page-break to the fallback, preserving its content', () => {
    // Only the leaf form is a break. A container returns `false` from the
    // named handler, so the `'*'` fallback renders it exactly as it renders
    // any unclaimed directive: visible, named, and with its body intact.
    const doc = parse(renderMarkdown('before\n\n:::page-break\n**be careful**\n:::\n\nafter'))
    expect(doc.querySelector('.page-break'), 'a container is not a break').toBeNull()
    const unknown = doc.querySelector('.rt-unknown-directive')
    expect(unknown, 'the container must surface through the fallback').not.toBeNull()
    expect(unknown?.getAttribute('data-directive')).toBe('page-break')
    expect(unknown?.querySelector('.rt-unknown-directive__name')?.textContent).toContain(
      'page-break'
    )
    expect(unknown?.querySelector('strong')?.textContent).toBe('be careful')
    expect(doc.body.textContent).toContain('before')
    expect(doc.body.textContent).toContain('after')
  })
})

describe('the ==highlight== construct', () => {
  /**
   * `==highlight==` → `<mark>highlight</mark>`, hand-rolled in
   * `highlight-inline-rule.ts` because the pinned package's runtime entry
   * imports a test framework (`uvu/assert`). The cases below are the
   * compatibility matrix for the feature: normal, code span, fenced code,
   * escaped, malformed/unmatched, sanitization, and import/export round trip.
   * Every case asserts the rendered output on the parsed DOM, not substrings.
   */

  it('renders ==highlight== as a <mark> element', () => {
    const doc = parse(renderMarkdown('==highlight=='))
    expect(doc.querySelector('mark')?.textContent).toBe('highlight')
  })

  it('renders a highlight inside a sentence, and keeps spaces in its content', () => {
    // The space is pinned because content whitespace is emitted as
    // `highlightText`, not as a `space` token the compiler would drop.
    const doc = parse(renderMarkdown('a ==hello world== b'))
    expect(doc.querySelector('mark')?.textContent).toBe('hello world')
    expect(doc.body.textContent).toBe('a hello world b')
  })

  it('renders two highlights on one line as two marks', () => {
    const doc = parse(renderMarkdown('==a== and ==b=='))
    expect([...doc.querySelectorAll('mark')].map((m) => m.textContent)).toEqual(['a', 'b'])
  })

  it('leaves ==x== literal inside a code span', () => {
    const doc = parse(renderMarkdown('`==x==`'))
    expect(doc.querySelector('mark')).toBeNull()
    expect(doc.querySelector('code')?.textContent).toBe('==x==')
  })

  it('leaves ==x== literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n==x==\n```'))
    expect(doc.querySelector('mark')).toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain('==x==')
  })

  it('leaves an escaped \\==x== literal', () => {
    const doc = parse(renderMarkdown('\\==x=='))
    expect(doc.querySelector('mark')).toBeNull()
    expect(doc.body.textContent).toBe('==x==')
  })

  it('keeps inner = runs as content when a closing run has a different length', () => {
    // The mismatch-retype path: a `=` run inside the candidate that is not the
    // same length as the opener is re-typed as content, so nothing before it is
    // lost and the real closer still highlights the whole span.
    for (const [source, content] of [
      ['==a=b==', 'a=b'],
      ['==a===b==', 'a===b'],
      ['==x = y==', 'x = y']
    ]) {
      const doc = parse(renderMarkdown(source))
      expect(doc.querySelector('mark')?.textContent, source).toBe(content)
    }
  })

  it('does not consume a candidate across a line ending', () => {
    // `==` on the next line is a setext underline, not a closer: the construct
    // fails at the line ending and rewinds, so no highlight is produced.
    const doc = parse(renderMarkdown('==x\n=='))
    expect(doc.querySelector('mark')).toBeNull()
    expect(doc.body.textContent).toContain('==x')
  })

  it('opens after an escaped = when the remaining run is a valid pair', () => {
    // The `previous` guard lets a `=` after a backslash escape open, so
    // `\===x==` is a literal `=` followed by a highlight of `x`.
    const doc = parse(renderMarkdown('\\===x=='))
    expect([...doc.querySelectorAll('mark')].map((m) => m.textContent)).toEqual(['x'])
    expect(doc.body.textContent).toBe('=x')
  })

  it.each([['==x'], ['== x=='], ['==x =='], ['===x==='], ['====']])(
    'leaves the malformed %s as literal text, with no <mark>',
    (source) => {
      const doc = parse(renderMarkdown(source))
      expect(doc.querySelector('mark'), `"${source}" must not become a highlight`).toBeNull()
      // The characters survive as text, not swallowed by the failed attempt.
      expect(doc.body.textContent).toBe(source)
    }
  )

  it('survives the sanitiser as <mark> without mark being an ADD_TAGS entry', async () => {
    // `mark` is allowed by the sanitiser's html profile, not by an ADD_TAGS
    // entry — asserted both ways, so the survival is attributed to the right
    // control and a future profile change is noticed here.
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    expect(MARKDOWN_SANITIZE_OPTIONS.ADD_TAGS).not.toContain('mark')
    const doc = parse(renderMarkdown('==x=='))
    expect(doc.querySelector('mark')?.textContent).toBe('x')
  })

  it('escapes a raw <mark> with an event handler from source, so the profile is not a general HTML pass', () => {
    // The parser escapes raw HTML, so a hand-written `<mark onclick=…>` never
    // becomes an element: the widened profile widens what our own generated
    // markup may contain, not what a user's keystrokes can.
    const doc = parse(renderMarkdown('<mark onclick="alert(1)">x</mark>'))
    expect(doc.querySelector('mark')).toBeNull()
    expect(doc.body.textContent).toContain('<mark')
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    // The round-trip case for a dialect feature: the stored Markdown envelope
    // is written out verbatim by export and read back unchanged, and the
    // feature must not depend on anything the renderer adds that the source
    // lacks. Rendering is a pure function of the source, so rendering the
    // same source twice is stable — and the `<mark>` comes from the source's
    // `==` pair alone, which is what export preserves.
    const source = 'a ==highlight== b'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    expect(parse(first).querySelector('mark')?.textContent).toBe('highlight')
    expect(parse(second).querySelector('mark')?.textContent).toBe('highlight')
  })
})

describe('radio list items', () => {
  /**
   * `* (x)` / `* ( )` → a disabled radio input as the first child of its list
   * item, for multiple-choice study notes. The syntax half is the pinned
   * `micromark-extension-misc-radio-list-item@2.1.0`, composed after `gfm()`
   * because it relies on the flag GFM sets for task-list items; the HTML half
   * emits `<input type="radio" disabled>` plus `checked` when chosen. The
   * cases below are the F6a compatibility matrix for the feature: normal,
   * code span, fenced code, escaped, malformed, sanitization, and
   * import/export round trip (unknown/deleted refs do not exist for radio).
   * Every case asserts the rendered output on the parsed DOM, not substrings.
   */

  it('renders * (x) as a checked, disabled radio input and * ( ) as an unchecked one', () => {
    const doc = parse(renderMarkdown('* (x) chosen\n* ( ) open'))
    const items = [...doc.querySelectorAll('li')]
    expect(items).toHaveLength(2)
    const radios = [...doc.querySelectorAll('li > input[type="radio"]')]
    expect(radios).toHaveLength(2)
    expect(radios[0].getAttribute('type')).toBe('radio')
    expect(radios[0].hasAttribute('disabled')).toBe(true)
    expect(radios[0].hasAttribute('checked')).toBe(true)
    expect(radios[1].getAttribute('type')).toBe('radio')
    expect(radios[1].hasAttribute('disabled')).toBe(true)
    expect(radios[1].hasAttribute('checked')).toBe(false)
    // The answer text survives beside the input, in its own item. The leading
    // space is the package's: its serialiser closes the input and the source
    // space before the answer text remains a text node.
    expect(items[0].textContent).toBe(' chosen')
    expect(items[1].textContent).toBe(' open')
  })

  it('renders an uppercase * (X) as checked', () => {
    const doc = parse(renderMarkdown('* (X) chosen'))
    const radio = doc.querySelector('li > input[type="radio"]')
    expect(radio, 'an uppercase X must render a radio input').not.toBeNull()
    expect(radio?.hasAttribute('checked')).toBe(true)
    expect(radio?.hasAttribute('disabled')).toBe(true)
  })

  it('coexists with a GFM task list in the same document', () => {
    // The radio construct keys on `(` and the task-list construct on `[`, and
    // both rely on the same GFM first-content flag — pinned so neither
    // silently claims the other's items.
    const doc = parse(renderMarkdown('- [x] done\n\n* (x) chosen'))
    expect(doc.querySelector('li > input[type="checkbox"]')?.hasAttribute('checked')).toBe(true)
    expect(doc.querySelector('li > input[type="radio"]')?.hasAttribute('checked')).toBe(true)
  })

  it('leaves * (x) literal inside a code span', () => {
    const doc = parse(renderMarkdown('`* (x)`'))
    expect(doc.querySelector('input[type="radio"]')).toBeNull()
    expect(doc.querySelector('code')?.textContent).toBe('* (x)')
  })

  it('leaves * (x) literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n* (x) chosen\n```'))
    expect(doc.querySelector('input[type="radio"]')).toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain('* (x) chosen')
  })

  it('leaves an escaped \\* (x) literal', () => {
    const doc = parse(renderMarkdown('\\* (x) chosen'))
    expect(doc.querySelector('input[type="radio"]')).toBeNull()
    expect(doc.querySelector('li')).toBeNull()
    expect(doc.body.textContent).toBe('* (x) chosen')
  })

  it.each([
    ['* (xx) chosen', '(xx) chosen'],
    ['* (x', '(x']
  ])('leaves the malformed %s as literal list text, with no radio input', (source, text) => {
    const doc = parse(renderMarkdown(source))
    expect(doc.querySelector('input[type="radio"]'), `"${source}"`).toBeNull()
    expect(doc.querySelector('li')?.textContent).toBe(text)
  })

  it.each([['*x) chosen'], ['(x) chosen']])(
    'leaves the markerless %s as literal text, with no radio input and no list item',
    (source) => {
      const doc = parse(renderMarkdown(source))
      expect(doc.querySelector('input[type="radio"]'), `"${source}"`).toBeNull()
      expect(doc.querySelector('li'), `"${source}" must not become a list item`).toBeNull()
      expect(doc.body.textContent).toBe(source)
    }
  )

  it('survives the sanitiser as a radio input carrying only type, disabled and checked', async () => {
    // No sanitiser change was needed for this feature: `input` is already an
    // ADD_TAGS entry and `type`/`checked`/`disabled` are already ADD_ATTR
    // entries for GFM task lists. Asserted both ways — the profile entries
    // are present, and the rendered input carries exactly those attributes
    // and no others — so a future profile narrowing is noticed here.
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    expect(MARKDOWN_SANITIZE_OPTIONS.ADD_TAGS).toContain('input')
    expect(MARKDOWN_SANITIZE_OPTIONS.ADD_ATTR).toEqual(
      expect.arrayContaining(['type', 'checked', 'disabled'])
    )
    const checked = parse(renderMarkdown('* (x) chosen')).querySelector('input[type="radio"]')
    expect(checked?.getAttributeNames().sort()).toEqual(['checked', 'disabled', 'type'])
    const open = parse(renderMarkdown('* ( ) open')).querySelector('input[type="radio"]')
    expect(open?.getAttributeNames().sort()).toEqual(['disabled', 'type'])
  })

  it('escapes a raw <input type="radio" onclick=...> from source, so no live attribute survives', () => {
    // The parser escapes raw HTML, so a hand-written radio input never
    // becomes an element: the allowlisted `input` tag widens what our own
    // generated markup may contain, not what a user's keystrokes can.
    const doc = parse(renderMarkdown('<input type="radio" onclick="alert(1)">'))
    expect(doc.querySelector('input')).toBeNull()
    expect(doc.body.textContent).toContain('<input')
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    // The round-trip case for a dialect feature: the stored Markdown
    // envelope is written out verbatim by export and read back unchanged,
    // and the feature must not depend on anything the renderer adds that the
    // source lacks. Rendering is a pure function of the source, so rendering
    // the same source twice is stable — and the radios come from the
    // source's `* (x)` / `* ( )` markers alone, which is what export preserves.
    const source = '* (x) chosen\n* ( ) open'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    for (const html of [first, second]) {
      const radios = [...parse(html).querySelectorAll('li > input[type="radio"]')]
      expect(radios).toHaveLength(2)
      expect(radios[0].hasAttribute('checked')).toBe(true)
      expect(radios[1].hasAttribute('checked')).toBe(false)
    }
  })
})

describe('definition lists', () => {
  /**
   * `Term` followed by `: definition` → `<dl><dt>Term</dt><dd>definition</dd></dl>`.
   * The syntax and serialiser halves are the pinned
   * `micromark-extension-definition-list@2.0.2`, composed after `gfm()`; both
   * halves are plain objects in that package, not factories. The cases below
   * are the F6b compatibility matrix for the feature: normal, code span,
   * fenced code, escaped, malformed/unmatched, sanitization, and
   * import/export round trip (unknown/deleted refs do not exist for
   * definition lists). Every case asserts the rendered output on the parsed
   * DOM, not substrings.
   */

  it('renders a term and its definition as a dl with one dt and one dd', () => {
    const doc = parse(renderMarkdown('Term\n: definition'))
    const dl = doc.querySelector('dl')
    expect(dl, 'a term followed by `: definition` must render a dl').not.toBeNull()
    expect(dl?.querySelector('dt')?.textContent).toBe('Term')
    expect(dl?.querySelector('dd')?.textContent).toBe('definition')
    expect(doc.querySelectorAll('dt')).toHaveLength(1)
    expect(doc.querySelectorAll('dd')).toHaveLength(1)
  })

  it('renders multiple terms for one definition, and multiple definitions for one term', () => {
    const terms = parse(renderMarkdown('Term 1\nTerm 2\n: definition'))
    expect([...terms.querySelectorAll('dt')].map((dt) => dt.textContent)).toEqual([
      'Term 1',
      'Term 2'
    ])
    expect([...terms.querySelectorAll('dd')].map((dd) => dd.textContent)).toEqual(['definition'])

    const defs = parse(renderMarkdown('Term\n: def one\n: def two'))
    expect([...defs.querySelectorAll('dt')].map((dt) => dt.textContent)).toEqual(['Term'])
    expect([...defs.querySelectorAll('dd')].map((dd) => dd.textContent)).toEqual([
      'def one',
      'def two'
    ])
  })

  it('renders successive term/definition pairs as one dl', () => {
    const doc = parse(renderMarkdown('Term 1\n: def 1\n\nTerm 2\n: def 2'))
    expect(doc.querySelectorAll('dl')).toHaveLength(1)
    expect([...doc.querySelectorAll('dt')].map((dt) => dt.textContent)).toEqual([
      'Term 1',
      'Term 2'
    ])
    expect([...doc.querySelectorAll('dd')].map((dd) => dd.textContent)).toEqual(['def 1', 'def 2'])
  })

  it('renders a loose list (blank line between term and definition) with the definition wrapped in a paragraph', () => {
    // Measured: the blank line makes the list loose, so the serialiser wraps
    // the definition in a `<p>` inside the `<dd>` — the same tight/loose
    // distinction ordinary lists make.
    const doc = parse(renderMarkdown('Term\n\n: definition'))
    const dl = doc.querySelector('dl')
    expect(dl, 'a loose term/definition pair must still render a dl').not.toBeNull()
    expect(dl?.querySelector('dt')?.textContent).toBe('Term')
    expect(dl?.querySelector('dd p')?.textContent).toBe('definition')
  })

  it('renders inline formatting inside the term and the definition', () => {
    const doc = parse(renderMarkdown('**Term**\n: definition with *emph*'))
    expect(doc.querySelector('dt strong')?.textContent).toBe('Term')
    expect(doc.querySelector('dd em')?.textContent).toBe('emph')
  })

  it('renders a code span as the term, and as the definition', () => {
    // A code span that *is* the term or the definition is ordinary inline
    // content of that part — only a `: definition` written *inside* code
    // stays literal (next test).
    const term = parse(renderMarkdown('`Term`\n: definition'))
    expect(term.querySelector('dt code')?.textContent).toBe('Term')
    const def = parse(renderMarkdown('Term\n: `definition`'))
    expect(def.querySelector('dd code')?.textContent).toBe('definition')
  })

  it('leaves `: definition` literal inside a code span', () => {
    for (const source of ['Use `: definition` here', '`Term: definition`', '`: definition`']) {
      const doc = parse(renderMarkdown(source))
      expect(doc.querySelector('dl'), `"${source}" must not become a definition list`).toBeNull()
      expect(doc.querySelector('code')?.textContent, `"${source}"`).toContain(': definition')
    }
  })

  it('documents that a code span spanning the term/definition lines becomes a dl with literal backticks', () => {
    // Measured against the pinned package: the construct is document-level
    // and claims the preceding paragraph as the term before inline parsing,
    // so a backtick opened on the term line and closed on the definition
    // line does not protect the `:`. The backticks survive as literal text
    // in the dt/dd rather than being swallowed. Pinned so a future package
    // change here is noticed, not silently absorbed.
    const doc = parse(renderMarkdown('`Term\n: definition`'))
    expect(doc.querySelector('dl')).not.toBeNull()
    expect(doc.querySelector('dt')?.textContent).toBe('`Term')
    expect(doc.querySelector('dd')?.textContent).toBe('definition`')
  })

  it('leaves a term and `: definition` literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\nTerm\n: definition\n```'))
    expect(doc.querySelector('dl')).toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain('Term\n: definition')
  })

  it('leaves an escaped \\: literal: no dl, and the colon survives as text', () => {
    // Measured: `\:` escapes the marker, so the construct never fires and
    // the two lines stay one paragraph; the backslash is consumed by the
    // escape and the colon arrives as literal text.
    const doc = parse(renderMarkdown('Term\n\\: definition'))
    expect(doc.querySelector('dl'), 'an escaped colon must not become a definition list').toBeNull()
    expect(doc.querySelector('p')?.textContent).toBe('Term\n: definition')
  })

  it('leaves a lone `: definition` with no preceding term as a paragraph', () => {
    const doc = parse(renderMarkdown(': definition'))
    expect(doc.querySelector('dl')).toBeNull()
    expect(doc.querySelector('p')?.textContent).toBe(': definition')
  })

  it('leaves a term with no definition as a paragraph', () => {
    const alone = parse(renderMarkdown('Term'))
    expect(alone.querySelector('dl')).toBeNull()
    expect(alone.querySelector('p')?.textContent).toBe('Term')

    const followed = parse(renderMarkdown('Term\n\nSome paragraph.'))
    expect(followed.querySelector('dl')).toBeNull()
    expect([...followed.querySelectorAll('p')].map((p) => p.textContent)).toEqual([
      'Term',
      'Some paragraph.'
    ])
  })

  it('leaves `:definition` with no space after the colon as a paragraph, with no dl', () => {
    // Measured: the marker must be followed by whitespace (or end of line);
    // without it the definition-list construct rewinds and no dl is produced.
    // The paragraph text is not quite the source, though: `:definition` is
    // then claimed by the directive extension's text construct and rendered
    // through the unknown-directive fallback, which prefixes `:::` — the
    // same measured shape as `\::page-break` in the page-break tests. Pinned
    // so the interaction is on record rather than discovered later.
    const doc = parse(renderMarkdown('Term\n:definition'))
    expect(doc.querySelector('dl')).toBeNull()
    expect(doc.querySelector('p')?.textContent).toBe('Term\n:::definition')
  })

  it('survives the sanitiser as bare dl/dt/dd with no attributes and no ADD_TAGS entry', async () => {
    // No sanitiser change was needed for this feature: `dl`, `dt` and `dd`
    // are in DOMPurify's html profile, which `MARKDOWN_SANITIZE_OPTIONS`
    // already enables, and the serialiser emits them with no attributes.
    // Asserted both ways — the tags are not ADD_TAGS entries, and the
    // rendered elements carry no attributes at all — so a future profile
    // narrowing is noticed here.
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    for (const tag of ['dl', 'dt', 'dd']) {
      expect(
        MARKDOWN_SANITIZE_OPTIONS.ADD_TAGS,
        `${tag} must not be an ADD_TAGS entry`
      ).not.toContain(tag)
    }
    const doc = parse(renderMarkdown('Term\n: definition'))
    for (const tag of ['dl', 'dt', 'dd']) {
      const el = doc.querySelector(tag)
      expect(el, `the rendered ${tag} must survive the sanitiser`).not.toBeNull()
      expect(el?.getAttributeNames(), `the rendered ${tag} must carry no attributes`).toEqual([])
    }
  })

  it('escapes a raw <dl onclick=...> from source, so no live attribute survives', () => {
    // The parser escapes raw HTML, so a hand-written definition list never
    // becomes elements: the html profile widens what our own generated
    // markup may contain, not what a user's keystrokes can.
    const doc = parse(renderMarkdown('<dl onclick="alert(1)"><dt>x</dt></dl>'))
    expect(doc.querySelector('dl')).toBeNull()
    expect(doc.querySelector('dt')).toBeNull()
    expect(doc.body.textContent).toContain('<dl')
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('coexists with a footnote definition in the same document', () => {
    // `[^1]: …` also carries a colon, but its marker line starts with `[`,
    // not `:`, so the definition-list construct must not claim it — and a
    // real definition list beside it must still render.
    const doc = parse(renderMarkdown('A claim[^1].\n\n[^1]: the note\n\nTerm\n: definition'))
    expect(doc.querySelector('sup a')).not.toBeNull()
    expect(doc.body.textContent).toContain('the note')
    expect(doc.querySelector('dl dt')?.textContent).toBe('Term')
    expect(doc.querySelector('dl dd')?.textContent).toBe('definition')
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    // The round-trip case for a dialect feature: the stored Markdown
    // envelope is written out verbatim by export and read back unchanged,
    // and the feature must not depend on anything the renderer adds that the
    // source lacks. Rendering is a pure function of the source, so rendering
    // the same source twice is stable — and the dl comes from the source's
    // term and `: definition` lines alone, which is what export preserves.
    const source = 'Term\n: definition'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    for (const html of [first, second]) {
      const doc = parse(html)
      expect(doc.querySelector('dl dt')?.textContent).toBe('Term')
      expect(doc.querySelector('dl dd')?.textContent).toBe('definition')
    }
  })
})

describe('frontmatter', () => {
  /**
   * YAML (`---`) / TOML (`+++`) frontmatter at the very start of the document
   * is consumed by the renderer and never rendered as content: the pinned
   * `micromark-extension-frontmatter@2.0.0` serialiser buffers the block and
   * discards it, so nothing reaches the output HTML and no sanitiser change
   * is needed. This phase only makes the renderer consume frontmatter — no
   * metadata is parsed into page fields and there is no UI for it; the stored
   * source keeps the frontmatter verbatim (round-trip case below). The cases
   * below are the F6b compatibility matrix for the feature. Every case
   * asserts the rendered output on the parsed DOM, not substrings — except
   * the sanitisation case, where absence from the HTML string *is* the
   * property, because the block is discarded rather than escaped.
   */

  it('consumes YAML frontmatter and renders only the body', () => {
    const doc = parse(renderMarkdown('---\ntitle: X\n---\n\n# Heading'))
    expect(doc.querySelector('h1')?.textContent).toBe('Heading')
    // No frontmatter text, no <hr> from the fences, and no setext heading
    // formed by the closing fence underlining `title: X`.
    expect(doc.querySelectorAll('hr')).toHaveLength(0)
    expect(doc.querySelector('h2')).toBeNull()
    expect(doc.body.textContent).not.toContain('title')
  })

  it('consumes TOML frontmatter and renders only the body', () => {
    const doc = parse(renderMarkdown('+++\ntitle = "X"\n+++\n\nBody'))
    expect(doc.querySelector('p')?.textContent).toBe('Body')
    expect(doc.querySelectorAll('hr')).toHaveLength(0)
    expect(doc.body.textContent).not.toContain('title')
  })

  it('does not consume frontmatter that is not at the start of the document', () => {
    // Measured: with `anywhere: false` (the default) the construct only fires
    // at the very start, so after a paragraph the same fences are ordinary
    // Markdown — the first `---` is a thematic break and the second is a
    // setext underline turning `title: X` into an <h2>.
    const doc = parse(renderMarkdown('Intro paragraph.\n\n---\ntitle: X\n---\n\nAfter'))
    expect([...doc.querySelectorAll('p')].map((p) => p.textContent)).toEqual([
      'Intro paragraph.',
      'After'
    ])
    expect(doc.querySelectorAll('hr')).toHaveLength(1)
    expect(doc.querySelector('h2')?.textContent).toBe('title: X')
  })

  it('does not consume unclosed YAML frontmatter: it renders as ordinary Markdown', () => {
    // Measured against the pinned package: with no closing fence the
    // construct rewinds, so the opening `---` is a thematic break and the
    // would-be frontmatter lines are body content. Pinned so a future
    // package change here is noticed rather than silently absorbed.
    const doc = parse(renderMarkdown('---\ntitle: X\n\n# Heading'))
    expect(doc.querySelectorAll('hr')).toHaveLength(1)
    expect(doc.querySelector('p')?.textContent).toBe('title: X')
    expect(doc.querySelector('h1')?.textContent).toBe('Heading')
  })

  it('does not consume unclosed TOML frontmatter: the fences stay literal text', () => {
    // The TOML counterpart, measured: `+++` is not a thematic-break or
    // setext marker, so an unclosed TOML block stays a literal paragraph
    // rather than becoming an <hr> the way unclosed YAML does.
    const doc = parse(renderMarkdown('+++\ntitle = "X"\n\nBody'))
    expect(doc.querySelectorAll('hr')).toHaveLength(0)
    expect([...doc.querySelectorAll('p')].map((p) => p.textContent)).toEqual([
      '+++\ntitle = "X"',
      'Body'
    ])
  })

  it('leaves `---` literal inside a code span', () => {
    const doc = parse(renderMarkdown('Use `---` here'))
    expect(doc.querySelectorAll('hr')).toHaveLength(0)
    expect(doc.querySelector('code')?.textContent).toBe('---')
  })

  it('leaves frontmatter-shaped text literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n---\ntitle: X\n---\n```'))
    expect(doc.querySelectorAll('hr')).toHaveLength(0)
    expect(doc.querySelector('pre code')?.textContent).toContain('---\ntitle: X\n---')
  })

  it('does not treat a document starting with \\--- as frontmatter', () => {
    // Measured: the escape defeats the fence, so nothing is consumed — the
    // escaped dashes are literal text and the later `---` is a setext
    // underline, giving an <h2> of the first two lines.
    const doc = parse(renderMarkdown('\\---\ntitle: X\n---\n\n# Heading'))
    expect(doc.querySelector('h2')?.textContent).toBe('---\ntitle: X')
    expect(doc.querySelector('h1')?.textContent).toBe('Heading')
    expect(doc.body.textContent).toContain('title: X')
  })

  it('never lets frontmatter content reach the output, including raw HTML', () => {
    // The serialiser discards the block rather than escaping it, so absence
    // from the HTML string is the property under test here (unlike raw HTML
    // in the body, which is escaped and therefore legitimately present as
    // text). No leaked text, no leaked attributes, no live elements.
    const html = renderMarkdown(
      '---\ntitle: <script>alert(1)</script>\nbad: <img src=x onerror=alert(1)>\n---\n\nBody'
    )
    const doc = parse(html)
    expect(doc.body.textContent).toBe('Body')
    expect(doc.querySelectorAll('script')).toHaveLength(0)
    expect(doc.querySelectorAll('img')).toHaveLength(0)
    expect(html).not.toContain('alert')
    expect(html).not.toContain('onerror')
    expect(html).not.toContain('title')
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('still renders a --- thematic break later in the document, after frontmatter', () => {
    const doc = parse(renderMarkdown('---\ntitle: X\n---\n\n# Heading\n\n---\n\nAfter'))
    expect(doc.querySelector('h1')?.textContent).toBe('Heading')
    expect(doc.querySelectorAll('hr')).toHaveLength(1)
    expect(doc.querySelector('p')?.textContent).toBe('After')
  })

  it('still renders a setext heading later in the document, after frontmatter', () => {
    const doc = parse(renderMarkdown('---\ntitle: X\n---\n\nHeading\n---\n\nBody'))
    expect(doc.querySelector('h2')?.textContent).toBe('Heading')
    expect(doc.querySelectorAll('hr')).toHaveLength(0)
    expect(doc.querySelector('p')?.textContent).toBe('Body')
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    // The round-trip case for a dialect feature: the stored Markdown
    // envelope is written out verbatim by export and read back unchanged,
    // frontmatter included, and the feature must not depend on anything the
    // renderer adds that the source lacks. Rendering is a pure function of
    // the source, so rendering the same source twice is stable — and the
    // frontmatter is still consumed on every render, because consumption
    // happens at render time, not by rewriting the stored source.
    const source = '---\ntitle: X\n---\n\n# Heading'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    for (const html of [first, second]) {
      const doc = parse(html)
      expect(doc.querySelector('h1')?.textContent).toBe('Heading')
      expect(doc.body.textContent).not.toContain('title')
    }
  })
})

describe('the [[ ]] note link', () => {
  /**
   * `[[<uuid>]]` → an internal-link anchor showing the target's title, or a
   * broken-link span when no living page answers to the id. Hand-rolled in
   * `wiki-link-inline-rule.ts` because the pinned wiki-link package targets
   * micromark ^2. The cases below are the F2 compatibility matrix: known,
   * unknown and deleted ids, non-UUID ids, code span, fenced code, escaped,
   * `[` precedence against ordinary links, nested brackets, the loose
   * stored-href predicate, the no-resolver default, and the round trip.
   * Every case asserts the rendered output on the parsed DOM, not substrings.
   */

  const KNOWN_ID = '123e4567-e89b-12d3-a456-426614174000'
  const UNKNOWN_ID = '550e8400-e29b-41d4-a716-446655440000'
  const DELETED_ID = '6ba7b810-9dad-11d1-80b4-00c04fd430c8'

  /** Only KNOWN_ID is a living page; every other id resolves to undefined. */
  const resolvePageTitle = (id: string): string | undefined =>
    id === KNOWN_ID ? 'Known Title' : undefined
  const renderWiki = (source: string): string =>
    renderMarkdownWithOptions(source, { resolvePageTitle })

  it('renders a known id as an anchor to #/page/<id> showing the resolved title', () => {
    const doc = parse(renderWiki(`[[${KNOWN_ID}]]`))
    const anchor = doc.querySelector('a')
    expect(anchor, 'a known id must render an anchor').not.toBeNull()
    expect(anchor?.getAttribute('href')).toBe(buildInternalLinkHref(KNOWN_ID))
    expect(anchor?.getAttribute('href')).toBe(`#/page/${KNOWN_ID}`)
    expect(anchor?.textContent).toBe('Known Title')
    // The emitted href is one the stored-link reader still accepts.
    expect(parseInternalLinkHref(anchor?.getAttribute('href') ?? '')).toBe(KNOWN_ID)
  })

  it('renders a known id inline, keeping the surrounding sentence intact', () => {
    const doc = parse(renderWiki(`before [[${KNOWN_ID}]] after`))
    expect(doc.querySelector('a')?.textContent).toBe('Known Title')
    expect(doc.body.textContent).toBe('before Known Title after')
  })

  it('emits the resolved title as encoded text, never as markup', () => {
    // Titles may contain brackets, `==`, quotes and angle brackets. The
    // resolver's string must arrive as literal text inside the anchor: no
    // element children, no attribute smuggled out of the title, and the
    // anchor carries the href and nothing else.
    const hostileTitle = 'A [bracket] ==mark== <b>bold</b> " onmouseover="alert(1)'
    const doc = parse(
      renderMarkdownWithOptions(`[[${KNOWN_ID}]]`, {
        resolvePageTitle: (id) => (id === KNOWN_ID ? hostileTitle : undefined)
      })
    )
    const anchor = doc.querySelector('a')
    expect(anchor?.textContent).toBe(hostileTitle)
    expect(anchor?.children.length).toBe(0)
    expect(anchor?.getAttributeNames()).toEqual(['href'])
    expect(doc.querySelector('b'), 'title markup must not become an element').toBeNull()
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('renders an unknown id as the literal source inside a broken-link span', () => {
    const doc = parse(renderWiki(`[[${UNKNOWN_ID}]]`))
    expect(doc.querySelector('a'), 'an unknown id must not become an anchor').toBeNull()
    const span = doc.querySelector('span.rtwiki-broken-link')
    expect(span, 'an unknown id must render the broken-link span').not.toBeNull()
    expect(span?.textContent).toBe(`[[${UNKNOWN_ID}]]`)
  })

  it('renders a deleted id exactly like an unknown id: one unresolved case', () => {
    // The resolver only knows living pages, so a deleted page's id and a
    // never-existed id are indistinguishable by design — same span, same
    // literal. Pinned separately from the unknown case so the equivalence
    // is a decision on record, not an accident of shared code.
    const doc = parse(renderWiki(`[[${DELETED_ID}]]`))
    expect(doc.querySelector('a')).toBeNull()
    expect(doc.querySelector('span.rtwiki-broken-link')?.textContent).toBe(`[[${DELETED_ID}]]`)
  })

  it.each([['[[short]]'], ['[[12345678]]']])(
    'leaves the non-UUID %s as plain literal text, with no anchor and no span',
    (source) => {
      // `12345678` is the interesting half: `parseInternalLinkHref` accepts
      // it (8+ characters), but the wiki construct requires a canonical
      // UUID, so it must not anchor — and it is not an unresolved *link*
      // either, just text that was never a link.
      const doc = parse(renderWiki(source))
      expect(doc.querySelector('a'), `"${source}" must not become an anchor`).toBeNull()
      expect(doc.querySelector('.rtwiki-broken-link'), `"${source}"`).toBeNull()
      expect(doc.body.textContent).toBe(source)
    }
  )

  it('leaves [[<uuid>]] literal inside a code span', () => {
    const doc = parse(renderWiki(`\`[[${KNOWN_ID}]]\``))
    expect(doc.querySelector('a')).toBeNull()
    expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
    expect(doc.querySelector('code')?.textContent).toBe(`[[${KNOWN_ID}]]`)
  })

  it('leaves [[<uuid>]] literal inside a fenced code block', () => {
    const doc = parse(renderWiki(`\`\`\`\n[[${KNOWN_ID}]]\n\`\`\``))
    expect(doc.querySelector('a')).toBeNull()
    expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain(`[[${KNOWN_ID}]]`)
  })

  it('leaves an escaped \\[[<uuid>]] literal', () => {
    const doc = parse(renderWiki(`\\[[${KNOWN_ID}]]`))
    expect(doc.querySelector('a')).toBeNull()
    expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
    expect(doc.body.textContent).toBe(`[[${KNOWN_ID}]]`)
  })

  it('still renders an ordinary [text](url) link as a link', () => {
    // `[` precedence, first half: a single bracket is core link syntax and
    // the wiki construct must rewind without touching it.
    const doc = parse(renderWiki('[text](https://example.com)'))
    const anchor = doc.querySelector('a')
    expect(anchor?.getAttribute('href')).toBe('https://example.com')
    expect(anchor?.textContent).toBe('text')
  })

  it('leaves [[a]](url) to ordinary link parsing, with text [a]', () => {
    // `[` precedence, second half: `a` is not a canonical UUID, so the wiki
    // construct rewinds and core parsing yields the ordinary link whose
    // text is `[a]`. Measured against plain micromark before this construct
    // existed; pinned so the fall-through cannot silently change.
    const doc = parse(renderWiki('[[a]](https://example.com)'))
    const anchor = doc.querySelector('a')
    expect(anchor?.getAttribute('href')).toBe('https://example.com')
    expect(anchor?.textContent).toBe('[a]')
  })

  it('does not swallow following text after a malformed [[', () => {
    // A `[[` that is not a complete `[[<uuid>]]` rewinds as literal text;
    // the words after it must survive byte-for-byte and no anchor or span
    // may be produced from the attempt.
    for (const source of [
      '[[not-a-uuid]] following text',
      `[[${KNOWN_ID}] following text`,
      '[[ following text',
      `[[${KNOWN_ID} following text`
    ]) {
      const doc = parse(renderWiki(source))
      expect(doc.querySelector('a'), `"${source}"`).toBeNull()
      expect(doc.querySelector('.rtwiki-broken-link'), `"${source}"`).toBeNull()
      expect(doc.body.textContent, `"${source}"`).toBe(source)
    }
  })

  it('leaves triple brackets literal instead of opening at the second bracket', () => {
    // The preceding-bracket gate in the tokenizer's first state: a `[`
    // directly after a `[` does not open, so `[[[<uuid>]]]` is literal text
    // rather than `[` + wiki link + `]`. (A `previous` guard cannot enforce
    // this for `[` — measured: core `labelStartLink` has no `previous`, so
    // `[` always breaks and the attempt ignores the guard.)
    const doc = parse(renderWiki(`[[[${KNOWN_ID}]]]`))
    expect(doc.querySelector('a')).toBeNull()
    expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
    expect(doc.body.textContent).toBe(`[[[${KNOWN_ID}]]]`)
  })

  it('consumes exactly [[<uuid>]] and leaves a trailing bracket literal', () => {
    const doc = parse(renderWiki(`[[${KNOWN_ID}]]]`))
    expect(doc.querySelector('a')?.textContent).toBe('Known Title')
    expect(doc.body.textContent).toBe('Known Title]')
  })

  it('lets a complete [[<uuid>]] win over an ordinary link reading', () => {
    // The wiki form is more specific (double bracket, canonical UUID, double
    // close), so `[[<uuid>]](url)` is a wiki link and `(url)` stays literal.
    const doc = parse(renderWiki(`[[${KNOWN_ID}]](url)`))
    expect(doc.querySelector('a')?.getAttribute('href')).toBe(buildInternalLinkHref(KNOWN_ID))
    expect(doc.querySelector('a')?.textContent).toBe('Known Title')
    expect(doc.body.textContent).toBe('Known Title(url)')
  })

  it('documents the nested-link limitation: a wiki link inside link text splits the outer anchor', () => {
    // Link text is ordinary inline text, so the construct fires there too. The
    // sanitiser's parser repairs the nested anchors by closing the outer one
    // before the wiki anchor; the text survives and no attribute is injected.
    const doc = parse(renderWiki(`[a [[${KNOWN_ID}]] b](url)`))
    const links = [...doc.querySelectorAll('a')]
    expect(links.map((a) => a.getAttribute('href'))).toEqual([
      'url',
      buildInternalLinkHref(KNOWN_ID)
    ])
    expect(doc.body.textContent).toBe('a Known Title b')
  })

  it.each([`[[${KNOWN_ID}x]]`, '[[', '[[x'])(
    'leaves an over-long or minimal malformed candidate literal (%s)',
    (source) => {
      // A 37th id character proves the candidate cannot be a canonical UUID, and
      // a bare `[[` / `[[x` never completes — all rewind with nothing swallowed.
      const doc = parse(renderWiki(source))
      expect(doc.querySelector('a')).toBeNull()
      expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
      expect(doc.body.textContent).toBe(source)
    }
  )

  it('does not consume a candidate across a line ending', () => {
    const doc = parse(renderWiki(`[[${KNOWN_ID}\n]]`))
    expect(doc.querySelector('a')).toBeNull()
    expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
    expect(doc.body.textContent).toContain(`[[${KNOWN_ID}`)
    expect(doc.body.textContent).toContain(']]')
  })

  it('renders two wiki links on one line independently', () => {
    const doc = parse(renderWiki(`[[${KNOWN_ID}]] and [[${UNKNOWN_ID}]]`))
    expect(doc.querySelectorAll('a')).toHaveLength(1)
    expect(doc.querySelector('a')?.textContent).toBe('Known Title')
    expect(doc.querySelector('span.rtwiki-broken-link')?.textContent).toBe(`[[${UNKNOWN_ID}]]`)
  })

  it('accepts an uppercase canonical UUID and preserves its case in the href', () => {
    const upper = KNOWN_ID.toUpperCase()
    const doc = parse(
      renderMarkdownWithOptions(`[[${upper}]]`, {
        resolvePageTitle: (id) => (id === upper ? 'Upper Title' : undefined)
      })
    )
    expect(doc.querySelector('a')?.getAttribute('href')).toBe(`#/page/${upper}`)
    expect(doc.querySelector('a')?.textContent).toBe('Upper Title')
  })

  it('treats an empty-string title as a title, not as unresolved', () => {
    // The resolver contract is `string | undefined`: only `undefined` means
    // unresolved. An empty title still anchors (with empty text) rather
    // than falling into the broken-link span.
    const doc = parse(renderMarkdownWithOptions(`[[${KNOWN_ID}]]`, { resolvePageTitle: () => '' }))
    const anchor = doc.querySelector('a')
    expect(anchor, 'an empty-string title is still a title').not.toBeNull()
    expect(anchor?.textContent).toBe('')
    expect(doc.querySelector('.rtwiki-broken-link')).toBeNull()
  })

  it('with no resolver, renders every [[<uuid>]] as the unresolved literal', () => {
    // Invariant 3: the module-level default resolver returns undefined for
    // every id, so the existing no-resolver callers never emit an anchor
    // and never throw — the literal survives inside the broken-link span.
    const doc = parse(renderMarkdown(`[[${KNOWN_ID}]]`))
    expect(doc.querySelector('a'), 'the default resolver must never emit a link').toBeNull()
    expect(doc.querySelector('span.rtwiki-broken-link')?.textContent).toBe(`[[${KNOWN_ID}]]`)
  })

  it('keeps the loose stored-href predicate unchanged while isUuid is strict', () => {
    // Compatibility invariant: `parseInternalLinkHref` accepts any id of
    // 8+ characters because stored rich-editor links depend on it. The new
    // canonical `isUuid` gates only the Markdown construct. Both halves are
    // pinned so tightening one consumer cannot break the other.
    expect(parseInternalLinkHref(buildInternalLinkHref(KNOWN_ID))).toBe(KNOWN_ID)
    expect(parseInternalLinkHref('#/page/12345678')).toBe('12345678')
    expect(parseInternalLinkHref('#/page/short')).toBeNull()
    expect(isUuid(KNOWN_ID)).toBe(true)
    expect(isUuid(KNOWN_ID.toUpperCase())).toBe(true)
    expect(isUuid('12345678')).toBe(false)
    expect(isUuid('short')).toBe(false)
    expect(isUuid(42)).toBe(false)
    expect(isUuid(null)).toBe(false)
    expect(isUuid(undefined)).toBe(false)
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    // The round-trip case for a dialect feature: the stored Markdown
    // envelope is written out verbatim by export and read back unchanged,
    // and the feature must not depend on anything the renderer adds that
    // the source lacks. Rendering is a pure function of the source (plus
    // the resolver), so rendering the same source twice is stable — under
    // both the resolver and the default.
    const source = `see [[${KNOWN_ID}]] and [[${UNKNOWN_ID}]] end`
    const first = renderWiki(source)
    const second = renderWiki(source)
    expect(second).toBe(first)
    expect(parse(first).querySelector('a')?.textContent).toBe('Known Title')
    expect(parse(second).querySelector('span.rtwiki-broken-link')?.textContent).toBe(
      `[[${UNKNOWN_ID}]]`
    )
    expect(renderMarkdown(source)).toBe(renderMarkdown(source))
  })

  it('renders a known [[<uuid>#slug]] as an anchor carrying the fragment', () => {
    // The fragment names a heading id on the target page. The href is the
    // internal page href plus `#slug`, and the loose stored-href reader
    // still accepts it — returning `<uuid>#slug` whole, which is what the
    // workspace click delegation splits back apart.
    const doc = parse(renderWiki(`[[${KNOWN_ID}#section-1]]`))
    const anchor = doc.querySelector('a')
    expect(anchor, 'a known id with a fragment must render an anchor').not.toBeNull()
    expect(anchor?.getAttribute('href')).toBe(`#/page/${KNOWN_ID}#section-1`)
    expect(anchor?.textContent).toBe('Known Title')
    expect(parseInternalLinkHref(anchor?.getAttribute('href') ?? '')).toBe(`${KNOWN_ID}#section-1`)
  })

  it('renders an unknown [[<uuid>#slug]] as the whole literal in a broken-link span', () => {
    // The fragment does not rescue an unknown id, and the span keeps the
    // whole source — fragment included — so the reader sees exactly what
    // was written.
    const doc = parse(renderWiki(`[[${UNKNOWN_ID}#section-1]]`))
    expect(doc.querySelector('a'), 'an unknown id must not become an anchor').toBeNull()
    const span = doc.querySelector('span.rtwiki-broken-link')
    expect(span, 'an unknown id must render the broken-link span').not.toBeNull()
    expect(span?.textContent).toBe(`[[${UNKNOWN_ID}#section-1]]`)
  })

  it.each([
    [`[[${KNOWN_ID}#]]`],
    [`[[${KNOWN_ID}#bad slug]]`],
    ['[[#section-1]]'],
    [`[[${KNOWN_ID}#${'a'.repeat(65)}]]`]
  ])('leaves the malformed fragment candidate %s as plain literal text', (source) => {
    // An empty fragment, a fragment outside the id charset, a fragment with
    // no UUID before it, and a fragment past the length bound are not note
    // links at all — no anchor, and not an unresolved link either: just
    // text that was never a link.
    const doc = parse(renderWiki(source))
    expect(doc.querySelector('a'), `"${source}" must not become an anchor`).toBeNull()
    expect(doc.querySelector('.rtwiki-broken-link'), `"${source}"`).toBeNull()
    expect(doc.body.textContent).toBe(source)
  })
})

describe('heading ids ({#id} on ATX headings)', () => {
  /**
   * `## Title {#my-id}` → `<h2 id="my-id">Title</h2>`. Hand-rolled in
   * `heading-id-inline-rule.ts` because the pinned `micromark-heading-id`
   * package is syntax-only (no HTML serializer), so it cannot emit the
   * attribute in this pipeline. The cases below pin: the id attribute and
   * the swallowed marker, invalid ids staying literal, the ATX-only gate
   * (paragraph and setext stay literal), code and escapes staying literal,
   * duplicate ids both emitting, the sanitiser keeping the generated `id`
   * while raw source markup stays escaped, and the round trip.
   */

  it('puts the id on the heading element and drops the marker from its text', () => {
    const doc = parse(renderMarkdown('## Title {#my-id}'))
    const heading = doc.querySelector('h2')
    expect(heading, 'the ATX heading must render').not.toBeNull()
    expect(heading?.getAttribute('id')).toBe('my-id')
    expect(heading?.textContent).toBe('Title')
  })

  it('applies at every ATX rank', () => {
    const doc = parse(renderMarkdown('# One {#one}\n\n### Three {#three}'))
    expect(doc.querySelector('h1')?.getAttribute('id')).toBe('one')
    expect(doc.querySelector('h1')?.textContent).toBe('One')
    expect(doc.querySelector('h3')?.getAttribute('id')).toBe('three')
    expect(doc.querySelector('h3')?.textContent).toBe('Three')
  })

  it('leaves a heading with no marker exactly as core renders it', () => {
    // Regression pin for the deferred opening tag: a heading carrying no
    // `{#id}` must come out byte-identical to core's — no id attribute, no
    // trimmed or added whitespace.
    const doc = parse(renderMarkdown('## Plain Title'))
    const heading = doc.querySelector('h2')
    expect(heading?.hasAttribute('id')).toBe(false)
    expect(heading?.textContent).toBe('Plain Title')
  })

  it('keeps inline markup inside an id-carrying heading', () => {
    const doc = parse(renderMarkdown('## **Bold** and `code` {#mixed}'))
    const heading = doc.querySelector('h2')
    expect(heading?.getAttribute('id')).toBe('mixed')
    expect(heading?.querySelector('strong')?.textContent).toBe('Bold')
    expect(heading?.querySelector('code')?.textContent).toBe('code')
    expect(heading?.textContent).toBe('Bold and code')
  })

  it.each(['## Title {#bad id}', '## Title {#bad!}', '## Title {#}'])(
    'leaves the invalid id in %s as literal heading text, with no id attribute',
    (source) => {
      // A space or punctuation outside the id charset, and an empty id, can
      // never validate — the candidate rewinds and the marker stays visible.
      const doc = parse(renderMarkdown(source))
      const heading = doc.querySelector('h2')
      expect(heading?.hasAttribute('id')).toBe(false)
      expect(heading?.textContent).toBe(source.slice('## '.length))
    }
  )

  it('leaves {#id} literal in a paragraph', () => {
    const doc = parse(renderMarkdown('Some text {#my-id} here'))
    expect(doc.querySelector('[id="my-id"]'), 'no element may carry the id').toBeNull()
    expect(doc.querySelector('p')?.textContent).toBe('Some text {#my-id} here')
  })

  it('leaves {#id} literal in a setext heading (documented limitation)', () => {
    // Only ATX headings fire. A setext heading's text is ordinary inline
    // text outside an `atxHeading` token, so the marker stays visible and
    // no id is emitted — the documented limitation of the construct.
    const doc = parse(renderMarkdown('Title {#my-id}\n==='))
    const heading = doc.querySelector('h1')
    expect(heading?.hasAttribute('id')).toBe(false)
    expect(heading?.textContent).toBe('Title {#my-id}')
  })

  it('leaves {#id} literal inside a code span in a heading, while a real marker still applies', () => {
    const doc = parse(renderMarkdown('## `{#code}` Title {#real}'))
    const heading = doc.querySelector('h2')
    expect(heading?.getAttribute('id')).toBe('real')
    expect(heading?.querySelector('code')?.textContent).toBe('{#code}')
    expect(heading?.textContent).toBe('{#code} Title')
  })

  it('leaves a heading-shaped line inside a fenced code block as code', () => {
    const doc = parse(renderMarkdown('```\n## Fenced {#no}\n```'))
    expect(doc.querySelector('h2'), 'fenced code must not become a heading').toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain('## Fenced {#no}')
  })

  it('leaves an escaped \\{#id} literal in a heading', () => {
    const doc = parse(renderMarkdown('## Title \\{#esc}'))
    const heading = doc.querySelector('h2')
    expect(heading?.hasAttribute('id')).toBe(false)
    expect(heading?.textContent).toBe('Title {#esc}')
  })

  it('emits duplicate ids on both headings (documented: no de-duplication)', () => {
    // Two headings carrying the same id both emit it. There is deliberately
    // no renaming pass — duplicate ids in the output are the author's doing
    // and stay visible rather than being silently rewritten.
    const doc = parse(renderMarkdown('## One {#dup}\n\n## Two {#dup}'))
    const headings = [...doc.querySelectorAll('h2')]
    expect(headings.map((h) => h.getAttribute('id'))).toEqual(['dup', 'dup'])
    expect(headings.map((h) => h.textContent)).toEqual(['One', 'Two'])
  })

  it('keeps the generated id through the sanitiser, while raw source markup stays escaped', () => {
    // The generated `id` attribute survives DOMPurify's html profile (that
    // survival is what makes the feature work at all). Raw HTML in the
    // source is a different matter: micromark escapes it, so a hand-written
    // `<h2 id=… onclick=…>` in a heading arrives as visible text — no
    // element, no handler attribute, nothing executable.
    const generated = parse(renderMarkdown('## Title {#my-id}'))
    expect(generated.querySelector('h2')?.getAttribute('id')).toBe('my-id')

    const raw = parse(renderMarkdown('## <h2 id="raw" onclick="alert(1)">Title</h2>'))
    const headings = [...raw.querySelectorAll('h2')]
    expect(headings).toHaveLength(1)
    expect(headings[0].getAttribute('id')).toBeNull()
    expect(headings[0].textContent).toContain('<h2 id="raw" onclick="alert(1)">Title</h2>')
    for (const el of raw.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    const source = '## Title {#my-id}\n\nSee [[123e4567-e89b-12d3-a456-426614174000#my-id]].'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    const doc = parse(first)
    expect(doc.querySelector('h2')?.getAttribute('id')).toBe('my-id')
    expect(doc.querySelector('h2')?.textContent).toBe('Title')
  })
})

describe('the sanitiser profile keeps what generated markup needs', () => {
  /**
   * Applied to the configuration directly, because through `renderMarkdown` there
   * is no way to produce `<math>`: the parser escapes it. These are the assertions
   * that cover what a KaTeX- or diagram-producing extension will actually hand to
   * the sanitiser, and they are the ones that justify the widened profile.
   */
  it('preserves <math> and <svg>, which the old profile silently removed', async () => {
    const { default: createDOMPurify } = await import('dompurify')
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    const purify = createDOMPurify(
      sharedDom().window as unknown as Parameters<typeof createDOMPurify>[0]
    )
    // The defect being fixed: with `{ html: true }` only, both were removed while
    // the surrounding KaTeX spans survived byte-identically, so a DOM snapshot
    // looked fine and `\sqrt{2}` rendered as a bare `2`.
    const out = purify.sanitize(
      '<span class="katex-html"></span><math><msqrt><mn>2</mn></msqrt></math>' +
        '<svg viewBox="0 0 10 10"><path d="M0 0"/></svg>',
      MARKDOWN_SANITIZE_OPTIONS
    )
    expect(out).toMatch(/<math/)
    expect(out).toMatch(/<msqrt>/)
    expect(out).toMatch(/<svg/)
    expect(out).toMatch(/<path/)
    // The KaTeX spans are untouched, which is what made the old breakage invisible.
    expect(out).toMatch(/<span class="katex-html">/)
  })

  it('still refuses script and event handlers inside that same markup', async () => {
    // The specific risk of widening two foreign-content profiles, asserted rather
    // than assumed away.
    const { default: createDOMPurify } = await import('dompurify')
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    const purify = createDOMPurify(
      sharedDom().window as unknown as Parameters<typeof createDOMPurify>[0]
    )
    for (const markup of [
      '<math><mtext><script>alert(1)</script></mtext></math>',
      '<svg><script>alert(1)</script></svg>',
      '<svg><animate onbegin="alert(1)" attributeName="x" dur="1s"></svg>',
      '<svg><a xlink:href="javascript:alert(1)"><text>x</text></a></svg>',
      '<math><annotation-xml encoding="text/html"><script>alert(1)</script></annotation-xml></math>'
    ]) {
      const out = purify.sanitize(markup, MARKDOWN_SANITIZE_OPTIONS)
      expect(out, markup.slice(0, 40)).not.toMatch(/<script/i)
      expect(out, markup.slice(0, 40)).not.toMatch(/onbegin|onload|onclick/i)
      expect(out, markup.slice(0, 40)).not.toMatch(/javascript:/i)
    }
  })

  it('still strips a <style> element even with the svg profile enabled', async () => {
    // The svg profile permits styling elements; FORBID_TAGS must still win.
    const { default: createDOMPurify } = await import('dompurify')
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    const purify = createDOMPurify(
      sharedDom().window as unknown as Parameters<typeof createDOMPurify>[0]
    )
    const out = purify.sanitize(
      '<style>body{display:none}</style><svg><style>x{}</style></svg>',
      MARKDOWN_SANITIZE_OPTIONS
    )
    expect(out).not.toMatch(/<style/i)
  })
})

describe('extended tables', () => {
  /**
   * `>` / `^` cell markers → `colspan` / `rowspan`. The syntax half is the
   * pinned `micromark-extension-extended-table@2.0.3` (composed uncalled,
   * after `gfm()`); the HTML half is hand-rolled in
   * `extended-table-html.ts` because the package generates no span HTML —
   * its serialiser only writes the marker characters back as text. The
   * cases below are the F6b compatibility matrix for the feature: normal,
   * code span, fenced code, escaped, malformed/unmatched, sanitization,
   * and import/export round trip (unknown/deleted refs do not exist for
   * tables). Every case asserts the rendered output on the parsed DOM,
   * not substrings — except the plain-table regression, where the exact
   * HTML string *is* the property (byte-identical to gfm-table's output).
   *
   * Direction: `>` widens the next placed cell in its row (merge to
   * right, per crossnote and mdast-util-extended-table, so documents
   * port unchanged) and `^` widens the cell above in its column
   * (crossnote behaviour, including into the header row).
   */

  it('renders a plain GFM table byte-identically to gfm-table alone', () => {
    // Regression pin for replacing gfm-table's handlers: with no markers
    // anywhere, the assembled output must match the streaming output
    // exactly — structure, alignment attributes and line endings.
    expect(renderMarkdown('| a | b |\n| - | - |\n| 1 | 2 |')).toBe(
      '<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n</tr>\n</thead>\n' +
        '<tbody>\n<tr>\n<td>1</td>\n<td>2</td>\n</tr>\n</tbody>\n</table>'
    )
    expect(renderMarkdown('| a | b | c |\n|:--|:-:|--:|\n| 1 | 2 | 3 |')).toBe(
      '<table>\n<thead>\n<tr>\n' +
        '<th align="left">a</th>\n<th align="center">b</th>\n<th align="right">c</th>\n</tr>\n</thead>\n' +
        '<tbody>\n<tr>\n' +
        '<td align="left">1</td>\n<td align="center">2</td>\n<td align="right">3</td>\n</tr>\n</tbody>\n</table>'
    )
  })

  it('widens the next cell for a > marker: colspan, and no marker cell', () => {
    // Right-merge: `1` takes the marker's slot as its leftmost column, so
    // it covers columns 1–2 and `2` sits under the third header.
    const doc = parse(renderMarkdown('| a | b | c |\n|---|---|---|\n| > | 1 | 2 |'))
    const bodyCells = [...doc.querySelectorAll('tbody td')]
    expect(bodyCells.map((td) => td.textContent)).toEqual(['1', '2'])
    expect(bodyCells[0].getAttribute('colspan')).toBe('2')
    expect(bodyCells[1].hasAttribute('colspan')).toBe(false)
    expect(doc.body.textContent).not.toContain('>')
  })

  it('chains consecutive > markers onto the next cell', () => {
    const doc = parse(renderMarkdown('| a | b | c |\n|---|---|---|\n| > | > | 1 |'))
    const bodyCells = [...doc.querySelectorAll('tbody td')]
    expect(bodyCells).toHaveLength(1)
    expect(bodyCells[0].textContent).toBe('1')
    expect(bodyCells[0].getAttribute('colspan')).toBe('3')
  })

  it('widens the cell above for a ^ marker: rowspan, and no marker cell', () => {
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| ^ | 1 |'))
    const header = doc.querySelector('thead th')
    expect(header?.textContent).toBe('a')
    expect(header?.getAttribute('rowspan')).toBe('2')
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual(['1'])
    expect(doc.body.textContent).not.toContain('^')
  })

  it('extends a rowspan over further rows with a ^ in each row', () => {
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| ^ | 1 |\n| ^ | 2 |'))
    expect(doc.querySelector('thead th')?.getAttribute('rowspan')).toBe('3')
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual(['1', '2'])
  })

  it('combines colspan and rowspan on one cell (a 2x2 block)', () => {
    // Under right-merge + merge-above: `x` is widened by the preceding
    // `>` to colspan 2 (covering both columns of body row 1), then the
    // two `^` markers in body row 2 both target `x` — the first extends
    // its rowspan to 2, the second finds it already covering its row
    // (via its colspan) and must not increment again. Body row 2 emits
    // no cells of its own: both its slots are covered by `x`.
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| > | x |\n| ^ | ^ |'))
    const bodyCells = [...doc.querySelectorAll('tbody td')]
    expect(bodyCells.map((td) => td.textContent)).toEqual(['x'])
    expect(bodyCells[0].getAttribute('colspan')).toBe('2')
    expect(bodyCells[0].getAttribute('rowspan')).toBe('2')
    expect(doc.querySelectorAll('tbody tr')[1].querySelectorAll('td')).toHaveLength(0)
  })

  it('applies a > marker in the header row to the next header cell', () => {
    const doc = parse(renderMarkdown('| > | a | c |\n|---|---|---|\n| 1 | 2 | 3 |'))
    const headers = [...doc.querySelectorAll('thead th')]
    expect(headers.map((th) => th.textContent)).toEqual(['a', 'c'])
    expect(headers[0].getAttribute('colspan')).toBe('2')
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual([
      '1',
      '2',
      '3'
    ])
  })

  it('keeps the alignment attribute on a spanned cell', () => {
    // The spanned cell's alignment is its leftmost covered column's:
    // `1` covers columns 1–2, so it carries column 1's `left`.
    const doc = parse(renderMarkdown('| a | b | c |\n|:--|:-:|--:|\n| > | 1 | 2 |'))
    const spanned = doc.querySelector('tbody td')
    expect(spanned?.textContent).toBe('1')
    expect(spanned?.getAttribute('align')).toBe('left')
    expect(spanned?.getAttribute('colspan')).toBe('2')
    expect(doc.querySelectorAll('tbody td')[1].getAttribute('align')).toBe('right')
  })

  it('keeps inline formatting inside a spanned cell', () => {
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| > | *1* |'))
    const cell = doc.querySelector('tbody td')
    expect(cell?.getAttribute('colspan')).toBe('2')
    expect(cell?.querySelector('em')?.textContent).toBe('1')
  })

  it('leaves a > marker literal inside a code span in a cell, with no span', () => {
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| `>` | 1 |'))
    const cell = doc.querySelector('tbody td')
    expect(cell?.querySelector('code')?.textContent).toBe('>')
    expect(cell?.hasAttribute('colspan')).toBe(false)
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual(['>', '1'])
  })

  it('leaves a table-shaped fence literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n| a | b |\n|---|---|\n| > | 1 |\n```'))
    expect(doc.querySelector('table')).toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain('| > | 1 |')
  })

  it('leaves escaped \\> and \\^ markers literal, with no span', () => {
    const gt = parse(renderMarkdown('| a | b |\n|---|---|\n| \\> | 1 |'))
    expect(gt.querySelector('tbody td')?.textContent).toBe('>')
    expect(gt.querySelector('tbody td')?.hasAttribute('colspan')).toBe(false)

    const caret = parse(renderMarkdown('| a | b |\n|---|---|\n| \\^ | 1 |'))
    expect(caret.querySelector('tbody td')?.textContent).toBe('^')
    expect(caret.querySelector('thead th')?.hasAttribute('rowspan')).toBe(false)
  })

  it('degrades a trailing > with no following cell to an ordinary empty cell (documented orphan)', () => {
    // No placed cell follows the marker in its row, so it becomes an
    // empty cell in its own column: the grid keeps its column count and
    // no cell is lost. A row of only markers degrades the same way.
    const trailing = parse(renderMarkdown('| a | b | c |\n|---|---|---|\n| 1 | 2 | > |'))
    const trailingCells = [...trailing.querySelectorAll('tbody td')]
    expect(trailingCells.map((td) => td.textContent)).toEqual(['1', '2', ''])
    for (const cell of trailingCells) {
      expect(cell.hasAttribute('colspan')).toBe(false)
    }

    const onlyMarkers = parse(renderMarkdown('| a | b |\n|---|---|\n| > | > |'))
    const markerCells = [...onlyMarkers.querySelectorAll('tbody td')]
    expect(markerCells.map((td) => td.textContent)).toEqual(['', ''])
    for (const cell of markerCells) {
      expect(cell.hasAttribute('colspan')).toBe(false)
    }
  })

  it('degrades a ^ in the first row to an ordinary empty header cell (documented orphan)', () => {
    const doc = parse(renderMarkdown('| ^ | b |\n|---|---|\n| 1 | 2 |'))
    const headers = [...doc.querySelectorAll('thead th')]
    expect(headers.map((th) => th.textContent)).toEqual(['', 'b'])
    expect(headers[0].hasAttribute('rowspan')).toBe(false)
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual(['1', '2'])
  })

  it('renders a marker with other content as literal text, with no span', () => {
    // The syntax package re-types the marker as data when the cell holds
    // anything else, so these handlers never see a marker flag.
    const gt = parse(renderMarkdown('| a | b |\n|---|---|\n| > text | 1 |'))
    expect(gt.querySelector('tbody td')?.textContent).toBe('> text')
    expect(gt.querySelector('tbody td')?.hasAttribute('colspan')).toBe(false)

    const caret = parse(renderMarkdown('| a | b |\n|---|---|\n| ^ text | 1 |'))
    expect(caret.querySelector('tbody td')?.textContent).toBe('^ text')
    expect(caret.querySelector('thead th')?.hasAttribute('rowspan')).toBe(false)
  })

  it('still pads a short row that contains a span, accounting for the span', () => {
    // `a` rowspan 2 covers the first body row's first column, `1` sits in
    // the second, and the third column is padded — three visual columns,
    // two emitted body cells.
    const doc = parse(renderMarkdown('| a | b | c |\n|---|---|---|\n| ^ | 1 |'))
    expect(doc.querySelector('thead th')?.getAttribute('rowspan')).toBe('2')
    const bodyCells = [...doc.querySelectorAll('tbody td')]
    expect(bodyCells.map((td) => td.textContent)).toEqual(['1', ''])
  })

  it('still drops overflow body cells beyond the delimiter column count', () => {
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| 1 | 2 | 3 |'))
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual(['1', '2'])
  })

  it('still unescapes an escaped pipe in a cell (gfm codeTextData preserved)', () => {
    // Replacing gfm-table's cell handlers must not lose its `codeTextData`
    // handler, which unescapes `\|` inside cells via the `tableAlign` key
    // this extension still sets.
    const doc = parse(renderMarkdown('| a | b |\n|---|---|\n| x\\|y | 2 |'))
    expect([...doc.querySelectorAll('tbody td')].map((td) => td.textContent)).toEqual(['x|y', '2'])
  })

  it('survives the sanitiser as colspan/rowspan via the html profile, with no ADD_ATTR entry', async () => {
    // No sanitiser change was needed for this feature: `colspan`, `rowspan`
    // and `align` are in DOMPurify's html profile, which
    // `MARKDOWN_SANITIZE_OPTIONS` already enables. Asserted both ways —
    // the attributes are not ADD_ATTR entries, and the rendered cells
    // carry them — so a future profile narrowing is noticed here.
    const { MARKDOWN_SANITIZE_OPTIONS } = await import(
      '../src/web/features/markdown/markdown-render.js'
    )
    expect(MARKDOWN_SANITIZE_OPTIONS.ADD_ATTR).not.toContain('colspan')
    expect(MARKDOWN_SANITIZE_OPTIONS.ADD_ATTR).not.toContain('rowspan')

    const doc = parse(renderMarkdown('| a | b | c |\n|---|---|---|\n| > | 1 | 2 |\n| ^ | ^ | 3 |'))
    const spanned = doc.querySelector('tbody td')
    expect(spanned?.getAttribute('colspan')).toBe('2')
    expect(spanned?.getAttribute('rowspan')).toBe('2')
  })

  it('escapes a raw <td colspan="2" onclick=...> from source, so no live attribute survives', () => {
    // The parser escapes raw HTML, so a hand-written spanned cell never
    // becomes an element: the html profile widens what our own generated
    // markup may contain, not what a user's keystrokes can.
    const doc = parse(renderMarkdown('<td colspan="2" onclick="alert(1)">x</td>'))
    expect(doc.querySelector('td')).toBeNull()
    expect(doc.body.textContent).toContain('<td')
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    // The round-trip case for a dialect feature: the stored Markdown
    // envelope is written out verbatim by export and read back unchanged,
    // and the feature must not depend on anything the renderer adds that
    // the source lacks. Rendering is a pure function of the source, so
    // rendering the same source twice is stable — and the spans come from
    // the source's `>`/`^` markers alone, which is what export preserves.
    const source = '| a | b | c |\n|---|---|---|\n| > | 1 | 2 |\n| ^ | ^ | 3 |'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    for (const html of [first, second]) {
      const spanned = parse(html).querySelector('tbody td')
      expect(spanned?.textContent).toBe('1')
      expect(spanned?.getAttribute('colspan')).toBe('2')
      expect(spanned?.getAttribute('rowspan')).toBe('2')
    }
  })
})

describe('%%comment%%', () => {
  /**
   * Inline `%%comment%%` hidden text → swallowed whole, nothing emitted.
   * Hand-rolled in `comment-inline-rule.ts` (no clean standalone package
   * exists); the serialiser buffers and discards, so preview, export and
   * screen readers never see the content. The block form (M7a2) claims
   * line-start `%%` lines first — see the block describe below; the cases
   * here that start a line with `%%` pin that interaction. Every case
   * asserts the rendered output on the parsed DOM, not substrings, except
   * the sanitisation case where absence from the HTML string *is* the
   * property (the comment is discarded, not escaped).
   */

  it('swallows a normal comment and keeps the surrounding text intact', () => {
    const doc = parse(renderMarkdown('a %%hidden%% b'))
    expect(doc.body.textContent).toBe('a  b')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('swallows an empty comment (%%%% renders nothing)', () => {
    const doc = parse(renderMarkdown('a %%%% b'))
    expect(doc.body.textContent).toBe('a  b')
  })

  it('keeps a single % inside the content: %%a%b%% is one comment', () => {
    // A closing run must be exactly two; the single `%` is re-typed as
    // content and the scan continues to the real closer.
    const doc = parse(renderMarkdown('x %%a%b%% y'))
    expect(doc.body.textContent).toBe('x  y')
  })

  it('swallows two comments on one line', () => {
    // M7a2: a line starting with `%%` is now claimed by the block form, so
    // the first comment closes the block and `and %%b%%` is trailing text
    // (its own paragraph, second comment swallowed inline). The separator
    // space after the closing `%%` is dropped with the paragraph opening,
    // where the inline-only form preserved it (` and `).
    const doc = parse(renderMarkdown('%%a%% and %%b%%'))
    expect(doc.body.textContent).toBe('and ')
  })

  it('leaves %%x%% literal inside a code span', () => {
    const doc = parse(renderMarkdown('`%%x%%`'))
    expect(doc.querySelector('code')?.textContent).toBe('%%x%%')
  })

  it('leaves %%x%% literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n%%x%%\n```'))
    expect(doc.querySelector('pre code')?.textContent).toContain('%%x%%')
  })

  it('leaves an escaped \\%%x%% as literal %%x%% text', () => {
    // Pinned escape form: the character escape consumes `\` + the first
    // `%`, leaving a lone `%` that cannot open — no special-casing.
    const doc = parse(renderMarkdown('\\%%x%%'))
    expect(doc.body.textContent).toBe('%%x%%')
  })

  // `%%x` alone is no longer in this list: at a block start it is an
  // unclosed block comment and hides to EOF (see the block describe below).
  // Mid-line, an unmatched opener still rewinds to literal text.
  it.each([['%x%'], ['a %%x b']])('leaves the malformed %s as literal text', (source) => {
    const doc = parse(renderMarkdown(source))
    expect(doc.body.textContent).toBe(source)
  })

  it('renders %%%x%%% as %: at a block start the block form closes at the next %% substring', () => {
    // Measured and pinned (M7a2): the inline form alone left this literal
    // (its closing run is three long, so it never closes). At a block start
    // the block form claims the line first and closes at the first `%%` of
    // the trailing run, leaving the third `%` as trailing text.
    const doc = parse(renderMarkdown('%%%x%%%'))
    expect(doc.body.textContent).toBe('%')
  })

  it('does not consume a comment across a line ending', () => {
    // Mid-line opener: the inline form cannot span lines, so both halves
    // stay literal. (At a line start the block form hides across lines —
    // see the block describe below.)
    const doc = parse(renderMarkdown('a %%x\ny%% b'))
    expect(doc.body.textContent).toBe('a %%x\ny%% b')
  })

  it('swallows a comment inside a heading', () => {
    // Measured: the trailing space before the swallowed comment survives
    // (`Q `), because core's trailing-whitespace trim only fires for a data
    // token at the end of the text events — the same shape the heading-id
    // construct documents. The comment itself is gone.
    const doc = parse(renderMarkdown('## Q %%a%%'))
    const heading = doc.querySelector('h2')
    expect(heading?.textContent).toBe('Q ')
    expect(heading?.textContent).not.toContain('%%')
  })

  it('swallows a comment inside a table cell', () => {
    const doc = parse(renderMarkdown('| a %%x%% | b |\n| - | - |\n| 1 | 2 |'))
    const cell = doc.querySelector('th')
    expect(cell?.textContent).toBe('a ')
    expect(cell?.textContent).not.toContain('%%')
    expect(cell?.textContent).not.toContain('x')
  })

  it('swallows a comment inside a link label, keeping the link intact', () => {
    // Measured: link text is ordinary inline text, so the comment construct
    // fires there and is discarded; the anchor and href are unaffected.
    const doc = parse(renderMarkdown('[a %%x%% b](https://example.com)'))
    const link = doc.querySelector('a')
    expect(link?.getAttribute('href')).toBe('https://example.com')
    expect(link?.textContent).toBe('a  b')
  })

  it('emits nothing for a comment: raw HTML inside it never reaches the output', () => {
    const html = renderMarkdown('a %%<script>alert(1)</script>%% b')
    const doc = parse(html)
    expect(doc.querySelectorAll('script')).toHaveLength(0)
    expect(doc.body.textContent).toBe('a  b')
    // Absence from the HTML string is the property here: the comment is
    // discarded by the serialiser's buffer, not escaped into visible text.
    expect(html).not.toContain('alert')
    expect(html).not.toContain('%%')
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    const source = 'a %%hidden%% b'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    expect(parse(first).body.textContent).toBe('a  b')
    expect(parse(second).body.textContent).toBe('a  b')
  })
})

describe('block comments (%% at line start)', () => {
  /**
   * Block form (M7a2): a line beginning with `%%` hides everything until
   * the next `%%`, across blank lines and Markdown; text after the closing
   * `%%` renders as a paragraph; unclosed hides to EOF. Hand-rolled flow
   * construct in `comment-inline-rule.ts` — see that module for the spike
   * findings behind the trailing-text paragraph (a naive mid-line `ok`
   * eats the first trailing character), the paragraph-interruption guard
   * and the substring closing rule. Every case asserts on the parsed DOM.
   */

  it('hides paragraphs, blank lines and Markdown until the closing %%', () => {
    const doc = parse(renderMarkdown('before\n\n%%\n# hidden heading\n\n**hidden**\n%%\n\nafter'))
    expect(doc.body.textContent).toContain('before')
    expect(doc.body.textContent).toContain('after')
    expect(doc.body.textContent).not.toContain('hidden')
    expect(doc.querySelector('h1')).toBeNull()
    expect(doc.querySelector('strong')).toBeNull()
  })

  it('renders text after the closing %% on its line as a paragraph', () => {
    const doc = parse(renderMarkdown('%%\nhidden\n%% visible'))
    expect(doc.querySelector('p')?.textContent).toBe('visible')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('renders Markdown in the trailing text', () => {
    const doc = parse(renderMarkdown('%%\nhidden\n%% **bold** tail'))
    expect(doc.querySelector('strong')?.textContent).toBe('bold')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('hides trailing text on the opening line', () => {
    const doc = parse(renderMarkdown('%% hidden\nmore\n%%'))
    expect(doc.body.textContent.trim()).toBe('')
    expect(doc.querySelector('p')).toBeNull()
  })

  it('closes on the opening line itself: %%x%% tail leaves tail visible', () => {
    const doc = parse(renderMarkdown('%%x%% tail'))
    expect(doc.querySelector('p')?.textContent).toBe('tail')
  })

  it('closes on the opening line with no separator space: %%x%%tail', () => {
    // The spike's corruption case for a naive mid-line exit (`tt<p>ail</p>`);
    // the trailing-paragraph design renders the whole word.
    const doc = parse(renderMarkdown('%%x%%tail'))
    expect(doc.querySelector('p')?.textContent).toBe('tail')
  })

  it('hides to end of document when unclosed', () => {
    const doc = parse(renderMarkdown('before\n\n%%\nhidden\nmore hidden'))
    expect(doc.body.textContent).toContain('before')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('hides a lone unmatched %%x line (unclosed block, not literal)', () => {
    const doc = parse(renderMarkdown('%%x'))
    expect(doc.body.textContent).toBe('')
  })

  it('fires with up to three leading spaces', () => {
    for (const indent of ['  ', '   ']) {
      const doc = parse(renderMarkdown(`${indent}%%\nhidden\n%%\nvisible`))
      expect(doc.body.textContent).toContain('visible')
      expect(doc.body.textContent).not.toContain('hidden')
    }
  })

  it('does not fire with four leading spaces: indented code stays literal', () => {
    const doc = parse(renderMarkdown('    %%\nhidden\n%%\nvisible'))
    expect(doc.querySelector('pre code')?.textContent).toContain('%%')
    expect(doc.body.textContent).toContain('hidden')
    expect(doc.body.textContent).toContain('visible')
  })

  it('fires inside a blockquote, including a lazy closing line', () => {
    const doc = parse(renderMarkdown('> %%\n> hidden\n> %% visible'))
    expect(doc.querySelector('blockquote p')?.textContent).toBe('visible')
    expect(doc.body.textContent).not.toContain('hidden')

    const lazy = parse(renderMarkdown('> %%\n> hidden\n%% visible'))
    expect(lazy.querySelector('blockquote p')?.textContent).toBe('visible')
    expect(lazy.body.textContent).not.toContain('hidden')
  })

  it('fires inside a list item', () => {
    const doc = parse(renderMarkdown('- %%\n  hidden\n  %% visible'))
    expect(doc.querySelector('li')?.textContent).toBe('visible')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('does not interrupt a paragraph: a mid-paragraph %% line is inline text', () => {
    // Interrupt guard: the paragraph continues as one block, and the inline
    // construct swallows %%hidden%% on that line.
    const doc = parse(renderMarkdown('para text\n%%hidden%% more'))
    expect(doc.querySelectorAll('p')).toHaveLength(1)
    expect(doc.querySelector('p')?.textContent).toBe('para text\n more')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('does not interrupt a paragraph with a block-shaped opener either', () => {
    // Measured: with no blank line before it, the %% lines are lazy
    // paragraph continuation; the inline form cannot span lines, so they
    // stay literal inside the one paragraph.
    const doc = parse(renderMarkdown('para text\n%%\nhidden\n%%\nafter'))
    expect(doc.querySelectorAll('p')).toHaveLength(1)
    expect(doc.querySelector('p')?.textContent).toContain('hidden')
  })

  it('leaves %% lines literal inside a fenced code block', () => {
    const doc = parse(renderMarkdown('```\n%%\nhidden\n%%\n```'))
    expect(doc.querySelector('pre code')?.textContent).toContain('%%\nhidden\n%%')
  })

  it('still swallows inline comments mid-line (regression)', () => {
    const doc = parse(renderMarkdown('a %%hidden%% b'))
    expect(doc.body.textContent).toBe('a  b')
  })

  it('closes at the next %% substring: a run of three leaves the third % as trailing text', () => {
    // Pinned divergence from the inline exactly-two run rule (see the
    // module doc in `comment-inline-rule.ts`).
    const doc = parse(renderMarkdown('%%\nhidden\n%%% tail'))
    expect(doc.querySelector('p')?.textContent).toBe('% tail')
    expect(doc.body.textContent).not.toContain('hidden')
  })

  it('emits nothing for a block comment: raw HTML inside never reaches the output', () => {
    const html = renderMarkdown('%%\n<script>alert(1)</script>\n%%\nvisible')
    const doc = parse(html)
    expect(doc.querySelectorAll('script')).toHaveLength(0)
    expect(doc.body.textContent).toContain('visible')
    expect(html).not.toContain('alert')
    expect(html).not.toContain('%%')
  })

  it('round-trips: the source is stored verbatim and re-renders identically', () => {
    const source = 'before\n\n%%\nhidden\n%% visible\nafter'
    const first = renderMarkdown(source)
    const second = renderMarkdown(source)
    expect(second).toBe(first)
    expect(parse(first).body.textContent).not.toContain('hidden')
    expect(parse(first).body.textContent).toContain('visible')
  })
})

describe(':::include', () => {
  /**
   * `:::include` transclusion (M7b, plan F2): a container directive whose
   * body is exactly one `[[<uuid>]]` embeds the target Markdown page's
   * rendered content, read-only, with Rich Include's guards — depth cap 4,
   * ancestor-chain cycle detection, and distinct missing / cycle /
   * too-deep / unsupported placeholders. The handler lives in
   * `markdown-include.ts`; these cases pin the wired behaviour through
   * `renderMarkdownWithOptions` with fake resolvers, asserting on the
   * parsed DOM. The compiled-body extraction itself is pinned separately
   * in `tests/markdown-include.test.ts`.
   */

  const HOST_ID = '00000000-0000-4000-8000-000000000000'
  const TARGET_ID = '11111111-1111-4111-8111-111111111111'
  const NESTED_ID = '22222222-2222-4222-8222-222222222222'
  const THIRD_ID = '33333333-3333-4333-8333-333333333333'
  const RICH_ID = '77777777-7777-4777-8777-777777777777'
  const DELETED_ID = '88888888-8888-4888-8888-888888888888'
  const UNKNOWN_ID = '99999999-9999-4999-8999-999999999999'
  const CHAIN_IDS = [
    'a1111111-1111-4111-8111-111111111111',
    'a2222222-2222-4222-8222-222222222222',
    'a3333333-3333-4333-8333-333333333333',
    'a4444444-4444-4444-8444-444444444444',
    'a5555555-5555-4555-8555-555555555555'
  ]

  const contents = new Map<string, string>([
    [TARGET_ID, '# Target Heading\n\nTarget paragraph with **bold**.'],
    [NESTED_ID, `## Nested Heading\n\nNested body linking to [[${THIRD_ID}]].`],
    [THIRD_ID, '# Third Heading'],
    // A → B → A cycle pair, and a five-deep chain whose fifth hop is too deep.
    [CHAIN_IDS[0], `level 1\n\n:::include\n[[${CHAIN_IDS[1]}]]\n:::`],
    [CHAIN_IDS[1], `level 2\n\n:::include\n[[${CHAIN_IDS[2]}]]\n:::`],
    [CHAIN_IDS[2], `level 3\n\n:::include\n[[${CHAIN_IDS[3]}]]\n:::`],
    [CHAIN_IDS[3], `level 4\n\n:::include\n[[${CHAIN_IDS[4]}]]\n:::`],
    [CHAIN_IDS[4], 'level 5 leaf']
  ])
  const titles = new Map<string, string>([
    [TARGET_ID, 'Target Title'],
    [NESTED_ID, 'Nested Title'],
    [THIRD_ID, 'Third Title'],
    [RICH_ID, 'Rich Target']
  ])
  for (const id of CHAIN_IDS) titles.set(id, 'Chain Page')

  const resolvePageContent = (id: string): string | undefined => contents.get(id)
  const resolvePageTitle = (id: string): string | undefined => titles.get(id)
  const renderInclude = (source: string, extra: { hostPageId?: string } = {}): string =>
    renderMarkdownWithOptions(source, { resolvePageContent, resolvePageTitle, ...extra })
  const includeSource = (id: string): string => `:::include\n[[${id}]]\n:::`

  it('renders a normal include: the target markdown, formatted, inside .rtwiki-include', () => {
    const doc = parse(renderInclude(`before\n\n${includeSource(TARGET_ID)}\n\nafter`))
    const box = doc.querySelector('.rtwiki-include')
    expect(box, 'a normal include must render the embed box').not.toBeNull()
    expect(box?.querySelector('h1')?.textContent).toBe('Target Heading')
    expect(box?.querySelector('strong')?.textContent).toBe('bold')
    expect(doc.body.textContent).toContain('before')
    expect(doc.body.textContent).toContain('after')
    // The successful embed carries no placeholder variant class.
    expect(box?.className).toBe('rtwiki-include')
  })

  it('renders a nested include at depth 2, with the inner wiki link live', () => {
    const nestedContents = new Map(contents)
    nestedContents.set(TARGET_ID, `# Outer\n\n:::include\n[[${NESTED_ID}]]\n:::`)
    const doc = parse(
      renderMarkdownWithOptions(includeSource(TARGET_ID), {
        resolvePageContent: (id) => nestedContents.get(id),
        resolvePageTitle
      })
    )
    const boxes = [...doc.querySelectorAll('.rtwiki-include')]
    expect(boxes).toHaveLength(2)
    const inner = boxes[1]
    expect(inner?.querySelector('h2')?.textContent).toBe('Nested Heading')
    const link = inner?.querySelector(`a[href="#/page/${THIRD_ID}"]`)
    expect(link, 'a wiki link inside included content must render as an anchor').not.toBeNull()
    expect(link?.textContent).toBe('Third Title')
  })

  it('renders a self-include as the cycle placeholder immediately (hostPageId seeding)', () => {
    const doc = parse(renderInclude(includeSource(TARGET_ID), { hostPageId: TARGET_ID }))
    const placeholder = doc.querySelector('.rtwiki-include--cycle')
    expect(placeholder, 'a self-include must be a cycle at once').not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeCycle)
    expect(placeholder?.textContent).toContain(`[[${TARGET_ID}]]`)
    // The target's own content is not embedded.
    expect(doc.querySelector('h1'), 'the cycle must not embed the target').toBeNull()
  })

  it('renders the cycle placeholder at the repeat in an A → B → A chain', () => {
    const cyclic = new Map<string, string>([
      [TARGET_ID, `:::include\n[[${NESTED_ID}]]\n:::`],
      [NESTED_ID, `:::include\n[[${TARGET_ID}]]\n:::`]
    ])
    const doc = parse(
      renderMarkdownWithOptions(includeSource(TARGET_ID), {
        resolvePageContent: (id) => cyclic.get(id),
        resolvePageTitle,
        hostPageId: HOST_ID
      })
    )
    const placeholder = doc.querySelector('.rtwiki-include--cycle')
    expect(placeholder, 'the repeat of A must be the cycle placeholder').not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeCycle)
    expect(placeholder?.textContent).toContain(`[[${TARGET_ID}]]`)
    // Both legitimate hops rendered their boxes around it.
    expect(doc.querySelectorAll('.rtwiki-include')).toHaveLength(3)
  })

  it('renders the too-deep placeholder at the fifth hop of a depth chain', () => {
    const doc = parse(renderInclude(includeSource(CHAIN_IDS[0])))
    const placeholder = doc.querySelector('.rtwiki-include--too-deep')
    expect(placeholder, 'the fifth hop must be too deep').not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeTooDeep)
    expect(placeholder?.textContent).toContain(`[[${CHAIN_IDS[4]}]]`)
    // Hops one to four rendered; the fifth page's own content did not.
    expect(doc.body.textContent).toContain('level 4')
    expect(doc.body.textContent).not.toContain('level 5 leaf')
  })

  it('renders the missing placeholder with the literal [[id]] for an unknown id', () => {
    const doc = parse(renderInclude(includeSource(UNKNOWN_ID)))
    const placeholder = doc.querySelector('.rtwiki-include--missing')
    expect(placeholder, 'an unknown id must render the missing placeholder').not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeMissing)
    expect(placeholder?.textContent).toContain(`[[${UNKNOWN_ID}]]`)
  })

  it('renders a deleted id exactly like an unknown id: both resolvers undefined', () => {
    // A deleted page is absent from both resolvers — one case, pinned
    // separately from unknown so the equivalence stays a decision on record.
    const doc = parse(renderInclude(includeSource(DELETED_ID)))
    const placeholder = doc.querySelector('.rtwiki-include--missing')
    expect(placeholder, 'a deleted id must render the missing placeholder').not.toBeNull()
    expect(placeholder?.textContent).toContain(`[[${DELETED_ID}]]`)
  })

  it('renders the unsupported placeholder with a #/page/<id> anchor for a non-Markdown target', () => {
    // RICH_ID has a title but no Markdown content: it exists, yet cannot be
    // embedded, so the placeholder links to it by title.
    const doc = parse(renderInclude(includeSource(RICH_ID)))
    const placeholder = doc.querySelector('.rtwiki-include--unsupported')
    expect(
      placeholder,
      'a non-Markdown target must render the unsupported placeholder'
    ).not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeUnsupported)
    const anchor = placeholder?.querySelector('a')
    expect(anchor?.getAttribute('href')).toBe(`#/page/${RICH_ID}`)
    expect(anchor?.textContent).toBe('Rich Target')
  })

  it('with no resolvers, renders only the missing placeholder and never throws', () => {
    // The module-level default path (file-note / theme callers): the content
    // resolver returns undefined for every id, so nothing is embedded.
    const doc = parse(renderMarkdown(includeSource(TARGET_ID)))
    const placeholder = doc.querySelector('.rtwiki-include--missing')
    expect(placeholder, 'the default path must render the missing placeholder').not.toBeNull()
    expect(doc.querySelector('h1'), 'the default path must embed nothing').toBeNull()
  })

  it.each([
    ['extra text beside the link', `:::include\nhello [[${TARGET_ID}]]\n:::`],
    ['two links', `:::include\n[[${TARGET_ID}]] [[${NESTED_ID}]]\n:::`],
    ['a non-UUID body', ':::include\n[[short]]\n:::']
  ])('falls back visibly for a body with %s: no embed box, content preserved', (_label, source) => {
    const doc = parse(renderInclude(source))
    expect(doc.querySelector('.rtwiki-include'), 'a non-include body must not embed').toBeNull()
    const fallback = doc.querySelector('.rt-unknown-directive')
    expect(fallback, 'the fallback must render the directive visibly').not.toBeNull()
    expect(fallback?.getAttribute('data-directive')).toBe('include')
  })

  it('keeps the fallback body text visible for extra-text and non-UUID bodies', () => {
    const extra = parse(renderInclude(`:::include\nhello [[${TARGET_ID}]]\n:::`))
    expect(extra.body.textContent).toContain('hello')
    expect(extra.body.textContent).toContain('Target Title')
    const nonUuid = parse(renderInclude(':::include\n[[short]]\n:::'))
    expect(nonUuid.body.textContent).toContain('[[short]]')
  })

  it('does not embed for a leaf ::include: only the container form includes', () => {
    const doc = parse(renderInclude(`::include\n[[${TARGET_ID}]]`))
    expect(doc.querySelector('.rtwiki-include'), 'a leaf include must not embed').toBeNull()
    expect(doc.querySelector('h1'), 'the target heading must not be embedded').toBeNull()
  })

  it('embeds only the named section for a fragment body [[<uuid>#slug]]', () => {
    const sectioned = new Map(contents)
    sectioned.set(
      TARGET_ID,
      [
        '# Target Heading',
        '',
        '## One {#one}',
        '',
        'Section one unique text.',
        '',
        '## Two {#two}',
        '',
        'Section two unique text.'
      ].join('\n')
    )
    const doc = parse(
      renderMarkdownWithOptions(`:::include\n[[${TARGET_ID}#two]]\n:::`, {
        resolvePageContent: (id) => sectioned.get(id),
        resolvePageTitle
      })
    )
    const box = doc.querySelector('.rtwiki-include')
    expect(box, 'a fragment body must embed the named section').not.toBeNull()
    expect(box?.className).toBe('rtwiki-include')
    // The section heading is present, carrying its rendered id.
    const heading = box?.querySelector('h2')
    expect(heading?.textContent).toBe('Two')
    expect(heading?.getAttribute('id')).toBe('two')
    expect(box?.textContent).toContain('Section two unique text.')
    // Everything outside the section is absent from the embed.
    expect(box?.textContent).not.toContain('Section one unique text.')
    expect(box?.querySelector('h1'), 'the page heading is outside the section').toBeNull()
    expect(box?.querySelector('#one'), 'the other section heading must not embed').toBeNull()
  })

  it('includes the whole page, both sections, when the body has no fragment', () => {
    const sectioned = new Map(contents)
    sectioned.set(
      TARGET_ID,
      '## One {#one}\n\nSection one unique text.\n\n## Two {#two}\n\nSection two unique text.'
    )
    const doc = parse(
      renderMarkdownWithOptions(includeSource(TARGET_ID), {
        resolvePageContent: (id) => sectioned.get(id),
        resolvePageTitle
      })
    )
    const box = doc.querySelector('.rtwiki-include')
    expect(box?.textContent).toContain('Section one unique text.')
    expect(box?.textContent).toContain('Section two unique text.')
    expect(box?.querySelector('#one')?.textContent).toBe('One')
    expect(box?.querySelector('#two')?.textContent).toBe('Two')
  })

  it('renders the section-missing placeholder when the fragment names no heading', () => {
    const doc = parse(renderInclude(`:::include\n[[${TARGET_ID}#no-such-section]]\n:::`))
    const placeholder = doc.querySelector('.rtwiki-include--section-missing')
    expect(
      placeholder,
      'an unknown slug must render the section-missing placeholder'
    ).not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeSectionMissing)
    expect(placeholder?.textContent).toContain(`[[${TARGET_ID}#no-such-section]]`)
    // The target page exists, so this is not the missing placeholder, and
    // its content is not embedded as a fallback.
    expect(doc.querySelector('.rtwiki-include--missing')).toBeNull()
    expect(doc.querySelector('h1'), 'a missing section must not embed the whole page').toBeNull()
  })

  it('still bounds a nested include inside a section by the cycle guard', () => {
    const sectioned = new Map(contents)
    sectioned.set(TARGET_ID, `## Sec {#sec}\n\nSection body.\n\n:::include\n[[${NESTED_ID}]]\n:::`)
    sectioned.set(NESTED_ID, `Nested body.\n\n:::include\n[[${TARGET_ID}]]\n:::`)
    const doc = parse(
      renderMarkdownWithOptions(`:::include\n[[${TARGET_ID}#sec]]\n:::`, {
        resolvePageContent: (id) => sectioned.get(id),
        resolvePageTitle
      })
    )
    const boxes = [...doc.querySelectorAll('.rtwiki-include')]
    // Outer section embed, nested embed, then the cycle placeholder where
    // the chain repeats the target — the section slice does not bypass
    // the ancestor guard.
    expect(boxes).toHaveLength(3)
    expect(boxes[0]?.querySelector('h2')?.getAttribute('id')).toBe('sec')
    expect(boxes[0]?.textContent).toContain('Section body.')
    expect(boxes[1]?.textContent).toContain('Nested body.')
    const placeholder = doc.querySelector('.rtwiki-include--cycle')
    expect(placeholder, 'the repeat of the target must be the cycle placeholder').not.toBeNull()
    expect(placeholder?.textContent).toContain(UI_TEXT.includeCycle)
    expect(placeholder?.textContent).toContain(`[[${TARGET_ID}]]`)
  })

  it('leaves :::include literal inside a fenced code block', () => {
    const doc = parse(renderInclude(`\`\`\`\n:::include\n[[${TARGET_ID}]]\n:::\n\`\`\``))
    expect(doc.querySelector('.rtwiki-include'), 'fenced include text must not embed').toBeNull()
    expect(doc.querySelector('pre code')?.textContent).toContain(':::include')
  })

  it('excludes the target frontmatter from the embed', () => {
    const withFrontmatter = (id: string): string | undefined =>
      id === TARGET_ID ? '---\ntitle: SecretFM\n---\n\n# Target Heading' : contents.get(id)
    const doc = parse(
      renderMarkdownWithOptions(includeSource(TARGET_ID), {
        resolvePageContent: withFrontmatter,
        resolvePageTitle
      })
    )
    const box = doc.querySelector('.rtwiki-include')
    expect(box?.querySelector('h1')?.textContent).toBe('Target Heading')
    expect(doc.body.textContent).not.toContain('SecretFM')
    expect(doc.body.textContent).not.toContain('title:')
  })

  it('sanitizes hostile target content: no script element, no event handler survives', () => {
    const hostile = (id: string): string | undefined =>
      id === TARGET_ID
        ? '<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n# Target Heading'
        : contents.get(id)
    const doc = parse(
      renderMarkdownWithOptions(includeSource(TARGET_ID), {
        resolvePageContent: hostile,
        resolvePageTitle
      })
    )
    expect(doc.querySelector('.rtwiki-include h1')?.textContent).toBe('Target Heading')
    expect(doc.querySelectorAll('script')).toHaveLength(0)
    expect(doc.querySelectorAll('img')).toHaveLength(0)
    for (const el of doc.querySelectorAll('*')) {
      for (const attr of [...el.attributes]) {
        expect(attr.name.toLowerCase(), `${el.tagName} kept ${attr.name}`).not.toMatch(/^on/)
      }
    }
  })

  it('round-trips: the host source is verbatim and re-renders identically', () => {
    const source = `before\n\n${includeSource(TARGET_ID)}\n\nafter`
    const first = renderInclude(source)
    const second = renderInclude(source)
    expect(second).toBe(first)
    for (const html of [first, second]) {
      const doc = parse(html)
      expect(doc.querySelector('.rtwiki-include h1')?.textContent).toBe('Target Heading')
      expect(doc.body.textContent).toContain('before')
      expect(doc.body.textContent).toContain('after')
    }
  })
})
