import { zipStoreFiles } from '../../src/shared/office/zip-store.js'

/**
 * Synthetic ODF/RTF/TSV fixtures for Track A1, built with the shared
 * store-only ZIP writer — no external tooling. ODF packages put the
 * `mimetype` entry first, uncompressed, as the format requires.
 */

export const ODT_TOKEN = 'SPIKE_TOKEN_ODT'
export const ODS_TOKEN = 'SPIKE_TOKEN_ODS'
export const ODP_TOKEN = 'SPIKE_TOKEN_ODP'
export const RTF_TOKEN = 'SPIKE_TOKEN_RTF'
export const TSV_TOKEN = 'SPIKE_TOKEN_TSV'

const XML_DECLARATION = '<?xml version="1.0" encoding="UTF-8"?>\n'

function manifestXml(mediaType: string): string {
  return (
    `${XML_DECLARATION}<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.2">` +
    `<manifest:file-entry manifest:full-path="/" manifest:media-type="${mediaType}"/>` +
    '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>' +
    '</manifest:manifest>'
  )
}

function odfPackage(mimetype: string, contentXml: string): Uint8Array {
  return zipStoreFiles([
    { name: 'mimetype', data: mimetype },
    { name: 'content.xml', data: contentXml },
    { name: 'META-INF/manifest.xml', data: manifestXml(mimetype) }
  ])
}

export function buildOdtFixture(): Uint8Array {
  return odfPackage(
    'application/vnd.oasis.opendocument.text',
    `${XML_DECLARATION}<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:text><text:p>${ODT_TOKEN}</text:p></office:text></office:body></office:document-content>`
  )
}

export function buildOdsFixture(): Uint8Array {
  return odfPackage(
    'application/vnd.oasis.opendocument.spreadsheet',
    `${XML_DECLARATION}<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:spreadsheet><table:table table:name="Sheet1"><table:table-row><table:table-cell><text:p>${ODS_TOKEN}</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>`
  )
}

export function buildOdpFixture(): Uint8Array {
  return odfPackage(
    'application/vnd.oasis.opendocument.presentation',
    `${XML_DECLARATION}<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:master-styles><style:master-page xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" style:name="Default"/></office:master-styles><office:body><office:presentation><draw:page draw:name="Page1" draw:master-page="Default"><draw:frame svg:x="1cm" svg:y="1cm" svg:width="10cm" svg:height="5cm"><draw:text-box><text:p>${ODP_TOKEN}</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document-content>`
  )
}

export const RTF_FIXTURE_TEXT = '{\\rtf1\\ansi SPIKE_TOKEN_RTF}'

export const TSV_FIXTURE_TEXT = 'name\tvalue\nSPIKE_TOKEN_TSV\t42\n'
