/**
 * Neutralises hostile link targets in rendered third-party document output.
 *
 * The File Note viewer renders PDF/DOCX/PPTX bytes through omni-doc-viewer into
 * a host DOM container. Upstream renderers may emit `href`/`xlink:href` values
 * taken from the document (PDF link annotations, DOCX external relationships,
 * PPTX hyperlinks) without scheme validation. RTWiki's CSP is a second layer,
 * not the only layer: executable schemes must not survive in the host DOM.
 *
 * This module is the one narrow URL policy for rendered document links. It does
 * not sanitize full HTML documents; it only neutralises link-target attributes.
 */

const ALLOWED_HREF_SCHEMES: ReadonlySet<string> = new Set(['http:', 'https:', 'mailto:'])

const XLINK_NAMESPACE = 'http://www.w3.org/1999/xlink'

/**
 * Returns true when a href value is safe to keep in the host DOM.
 *
 * Allowed: http:, https:, mailto:, and fragment-only references (#...).
 * Everything else is rejected, including javascript:, data:, vbscript:, file:,
 * blob:, and protocol-relative or ambiguous values.
 */
export function isAllowedDocumentHref(value: string): boolean {
  const trimmed = value.trim()
  if (trimmed === '') return false
  if (trimmed.startsWith('#')) return true

  // Protocol-relative URLs (`//host/path`) resolve to https: against the base
  // but inherit the document's host in a browser; reject them explicitly.
  if (trimmed.startsWith('//')) return false

  // Parse with a base so relative-looking values resolve; we only accept
  // absolute schemes from the allowlist. Fragment-only was handled above.
  try {
    const parsed = new URL(trimmed, 'https://rtwiki.invalid/')
    return ALLOWED_HREF_SCHEMES.has(parsed.protocol)
  } catch {
    return false
  }
}

function neutraliseAttribute(element: Element, attribute: string, namespace?: string): void {
  const value =
    namespace === undefined
      ? element.getAttribute(attribute)
      : element.getAttributeNS(namespace, 'href')
  if (value === null) return
  if (isAllowedDocumentHref(value)) return
  if (namespace === undefined) {
    element.removeAttribute(attribute)
  } else {
    element.removeAttributeNS(namespace, 'href')
    // Some serializers/renderers also keep the prefixed attribute.
    if (element.hasAttribute(attribute)) {
      element.removeAttribute(attribute)
    }
  }
}

/**
 * Removes hostile href/xlink:href attributes from a rendered container in place.
 * The container itself is not inspected as a link target; its descendants are.
 */
export function neutraliseHostileLinks(container: ParentNode): void {
  const elements = container.querySelectorAll('*')
  for (const element of elements) {
    neutraliseAttribute(element, 'href')
    neutraliseAttribute(element, 'xlink:href', XLINK_NAMESPACE)
  }
}
