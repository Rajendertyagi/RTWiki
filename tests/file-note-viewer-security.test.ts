import { beforeAll, describe, expect, it } from 'bun:test'
import { sharedDom } from './utils/dom-harness.js'

let neutraliseHostileLinks: (container: ParentNode) => void
let isAllowedDocumentHref: (value: string) => boolean

beforeAll(async () => {
  sharedDom()
  ;({ neutraliseHostileLinks, isAllowedDocumentHref } = await import(
    '../src/web/features/file-note/neutralise-hostile-links.js'
  ))
})

function containerWithHtml(html: string): HTMLElement {
  const doc = sharedDom().window.document
  const container = doc.createElement('div')
  container.innerHTML = html
  return container
}

describe('File Note viewer hostile link neutralisation (B1)', () => {
  it('removes javascript: href from PDF-style link annotations', () => {
    // pdf.js annotation layer shape: <a href="javascript:...">text</a>
    const container = containerWithHtml(
      '<div class="annotationLayer"><a href="javascript:alert(1)">click</a></div>'
    )
    neutraliseHostileLinks(container)
    const link = container.querySelector('a')
    expect(link).not.toBeNull()
    expect(link?.getAttribute('href')).toBeNull()
    expect(link?.textContent).toBe('click')
  })

  it('removes javascript: href from DOCX external relationship links', () => {
    // docx-preview emits <a href="..."> for external hyperlinks.
    const container = containerWithHtml(
      '<section><p><a href="javascript:alert(document.domain)">docx link</a></p></section>'
    )
    neutraliseHostileLinks(container)
    expect(container.querySelector('a')?.getAttribute('href')).toBeNull()
  })

  it('removes javascript: href from PPTX hyperlink shapes', () => {
    // pptx-preview renders slide content into the host container.
    const container = containerWithHtml(
      '<div class="slide"><a href="javascript:fetch(\'//evil\')">pptx link</a></div>'
    )
    neutraliseHostileLinks(container)
    expect(container.querySelector('a')?.getAttribute('href')).toBeNull()
  })

  it('removes hostile xlink:href attributes', () => {
    const container = containerWithHtml(
      '<svg><a xlink:href="javascript:alert(1)"><text>x</text></a></svg>'
    )
    neutraliseHostileLinks(container)
    const a = container.querySelector('a')
    expect(a?.getAttribute('xlink:href')).toBeNull()
    expect(a?.getAttributeNS('http://www.w3.org/1999/xlink', 'href')).toBeNull()
  })

  it('preserves safe http, https, mailto, and fragment hrefs', () => {
    const container = containerWithHtml(
      [
        '<a id="h" href="https://example.com/path?q=1">https</a>',
        '<a id="p" href="http://example.com">http</a>',
        '<a id="m" href="mailto:test@example.com">mail</a>',
        '<a id="f" href="#section-1">frag</a>'
      ].join('')
    )
    neutraliseHostileLinks(container)
    expect(container.querySelector('#h')?.getAttribute('href')).toBe('https://example.com/path?q=1')
    expect(container.querySelector('#p')?.getAttribute('href')).toBe('http://example.com')
    expect(container.querySelector('#m')?.getAttribute('href')).toBe('mailto:test@example.com')
    expect(container.querySelector('#f')?.getAttribute('href')).toBe('#section-1')
  })

  it('rejects executable and ambiguous schemes', () => {
    expect(isAllowedDocumentHref('javascript:alert(1)')).toBe(false)
    expect(isAllowedDocumentHref('JAVASCRIPT:alert(1)')).toBe(false)
    expect(isAllowedDocumentHref('data:text/html,<script>alert(1)</script>')).toBe(false)
    expect(isAllowedDocumentHref('vbscript:msgbox(1)')).toBe(false)
    expect(isAllowedDocumentHref('file:///etc/passwd')).toBe(false)
    expect(isAllowedDocumentHref('blob:https://example.com/id')).toBe(false)
    expect(isAllowedDocumentHref('//evil.com/path')).toBe(false)
    expect(isAllowedDocumentHref('')).toBe(false)
    expect(isAllowedDocumentHref('   ')).toBe(false)
  })

  it('neutralises protocol-relative hrefs in the DOM', () => {
    const container = containerWithHtml('<a href="//evil.com/path">x</a>')
    neutraliseHostileLinks(container)
    expect(container.querySelector('a')?.getAttribute('href')).toBeNull()
  })

  it('allows safe schemes case-insensitively', () => {
    expect(isAllowedDocumentHref('HTTPS://EXAMPLE.COM')).toBe(true)
    expect(isAllowedDocumentHref('Mailto:user@example.com')).toBe(true)
    expect(isAllowedDocumentHref('#')).toBe(true)
  })
})
