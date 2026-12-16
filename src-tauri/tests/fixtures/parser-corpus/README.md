# Parser corpus (Phase 6)

Fixtures for parser detection/extraction parity. Provenance per file is in
`manifest.json` (source, size, sha256). Phase 1 spike fixtures are copied
byte-for-byte; legacy CFB, EPUB/ODG/TEX, adversarial and Round C §4.2
coverage files are synthesized deterministically by the generators named in
the manifest (`gen_corpus.py` Round A, `make_missing_epub.py` Round B,
`gen_corpus_round_c.py` Round C). The corpus is append-only: existing
fixtures keep their exact bytes when coverage grows.

The Bun parity baseline is generated from these exact bytes through the
production path (`detectDocumentUpload` + `documentToMarkdown` +
`csvToMarkdown`) and committed as `../parser-corpus-reference.json`.

40 fixture files:

| file | ext | bytes | source |
|---|---|---|---|
| sample.docx | docx | 36125 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.xlsx | xlsx | 6549 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.pptx | pptx | 29069 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.pdf | pdf | 2420 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.csv | csv | 41 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.odt | odt | 1052 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.ods | ods | 1261 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.odp | odp | 1546 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.rtf | rtf | 28 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.txt | txt | 53 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.md | md | 73 | Phase 1 parser spike fixture (parser-spike dir) |
| sample.html | html | 161 | Phase 1 parser spike fixture (parser-spike dir) |
| encrypted.docx | docx | 18944 | tests/fixtures/real-encrypted.docx (real password-protected OOXML, CFB container) |
| legacy.doc | doc | 1536 | Synthesized Phase 6 (minimal CFB v3, stream: WordDocument) |
| legacy.xls | xls | 1536 | Synthesized Phase 6 (minimal CFB v3, stream: Workbook) |
| legacy.ppt | ppt | 1536 | Synthesized Phase 6 (minimal CFB v3, stream: PowerPoint Document) |
| synthetic-encrypted.docx | docx | 1536 | Synthesized Phase 6 (minimal CFB v3, streams: EncryptionInfo, EncryptedPackage) |
| corrupt-cfb.doc | doc | 700 | Synthesized Phase 6 (legacy.doc truncated to 700 bytes) |
| sample.epub | epub | 1001 | Synthesized Phase 6 (minimal EPUB2 package) |
| sample.odg | odg | 411 | Synthesized Phase 6 (minimal ODG package) |
| sample.tex | tex | 89 | Synthesized Phase 6 (plain LaTeX source) |
| zip-bomb.docx | docx | 5580 | Synthesized Phase 6 (5 MiB of 'A' deflated into a docx-shaped package) |
| bomb-entries.zip | zip | 127222 | Synthesized Phase 6 (1200 empty entries) |
| nested.zip | zip | 304 | Synthesized Phase 6 (zip inside zip inside zip) |
| plain.zip | zip | 144 | Synthesized Phase 6 (generic zip, one text entry) |
| truncated.docx | docx | 200 | Synthesized Phase 6 (sample.docx truncated to 200 bytes) |
| truncated.pdf | pdf | 120 | Synthesized Phase 6 (sample.pdf truncated to 120 bytes) |
| corrupt.pdf | pdf | 449 | Synthesized Phase 6 (%PDF header + garbage) |
| epub-missing-chapter.epub | epub | 1023 | Synthesized Phase 6 Round B (sample.epub with a spine itemref + manifest item for missing.xhtml, absent from the archive) |
| multi-page.pdf | pdf | 2212 | Generated Phase 6 Round C (reportlab invariant=1, three A4 pages) |
| images.pdf | pdf | 1774 | Generated Phase 6 Round C (reportlab invariant=1, 32x32 RGBA checkerboard PNG drawn on page 1) |
| scanned.pdf | pdf | 1700 | Generated Phase 6 Round C (reportlab invariant=1, image-only page, no text) |
| encrypted-rc4-40.pdf | pdf | 2463 | Generated Phase 6 Round C (reportlab PDF encrypted by pypdf 7.2, RC4 40-bit, fixed ID) |
| encrypted-aes-128.pdf | pdf | 3041 | Generated Phase 6 Round C (reportlab PDF encrypted by pypdf 7.2, AES-128, fixed ID) |
| encrypted-aes-256.pdf | pdf | 3289 | Generated Phase 6 Round C (reportlab PDF encrypted by pypdf 7.2, AES-256, fixed ID) |
| macro.docm | docm | 35499 | Generated Phase 6 Round C (python-docx package + word/vbaProject.bin + macroEnabled content type) |
| multi-sheet-formulas.xlsx | xlsx | 6012 | Generated Phase 6 Round C (openpyxl, 3 sheets, formulas and cross-sheet reference) |
| comments-headers.docx | docx | 36884 | Generated Phase 6 Round C (python-docx + injected word/comments.xml, header and footer) |
| speaker-notes.pptx | pptx | 33054 | Generated Phase 6 Round C (python-pptx, one slide with speaker notes) |
| broken-page.pdf | pdf | 1003 | Synthesized Phase 6 amendment (hand-built three-page PDF; third page object is null, xref intact) |
