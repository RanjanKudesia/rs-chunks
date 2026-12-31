# Changelog

All notable changes to `rs-chunks` are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

`rs-chunks` is the engine; `py-chunks` (PyPI) and `js-chunks` (npm) are thin
bindings over it and share its version. Anything here that changes chunk
`content`, `content_type` or `metadata` changes all three.

Started 2026-08-16 — this crate had no changelog while its two bindings did.
Earlier history is in the git log.

## [Unreleased]

Markdown changes for many `.docx` files, and chunk text for some, so re-index those
you need the fixes for.

### Changed

- Office files are read faster: most parts of a file are now unpacked and parsed
  once, where they were read again for each feature. Compared with 0.8.3, a
  typical `.xls` takes about a third less time, `.docx` and `.docm` a quarter less,
  `.odt` a fifth less, `.xlsm` and `.xltm` a seventh less and `.xlsx` up to a tenth
  less. Markdown from `.csv` takes about a third of the time it did.
- Markdown shows a list number of more than one level in full, in every format
  with list numbers: `- 10.48. Child`, where it was `48. Child`. Markdown has no
  such number itself, so the item is a bullet that says it. Chunks already had it.
- `.docx` Markdown: a line break inside a paragraph is a hard line break, where it
  started a new paragraph.
- `.docx`: tables nested more than 16 deep are kept as text in the cell they are in.

### Added

- `.docx`: the text of SmartArt, in chunks, Markdown and JSON.
- `.docx` and `.pptx`: axis titles, and the titles of charts that have no data.
  `.pptx` chart titles were missing altogether.
- JSON: a list item has `number` where its `marker` alone reads as another number.

### Fixed

- `.docx`: `get_json` no longer crashes on tables nested thousands deep, and
  `render_markdown` reads back the JSON of any nesting.
- `.docx`: text after a text box that holds a table, in the same paragraph, is no
  longer lost.
- A Word, PowerPoint, Excel, OpenDocument or EPUB file with a part in UTF-16, or
  with a byte that is not valid, keeps its text. Before, the document, slide or
  sheet could come back empty without an error, or the file was refused. When
  nothing in the main part can be read there is now an error.
- `.docx`: "no numbering" set on a paragraph or a style is respected.
- `.docx`: a footnote or endnote referred to from a paragraph of its own is in the
  Markdown and in chunk metadata.
- `.docx`: a text box in a header, footer or note is read once, not twice.
- `.docx` Markdown: links stand where they are in the text. Two links with the same
  words, or words that are also in an address, no longer spoil each other.
- `.docx` Markdown: a list item with a picture keeps its number, and a nested item
  after other content keeps its indent.
- `.docx`: a drop cap is joined to its word, "List Paragraph" text without
  numbering is no longer a bullet, and an empty nested table leaves nothing in its
  cell (`.odt` too).
- `.docx`: the Markdown and chunks made from the JSON match those made from the
  file in many more cases: list numbers, note marks in cells, spaces and tabs.
- `.pdf`: a document of blank pages gives an empty result instead of an error that
  calls it scanned. Pages with only drawn shapes still give an error, which now
  says so.

## [0.8.3] - 2026-12-31

Chunk text changes for `.doc` and `.ppt` files with numbered lists or headings, so
re-index those.

### Added

- `.doc` and `.ppt` keep the numbers of their lists: `1. First step`, `b) Second
  part`, in chunk text, in the Markdown and as `marker` in the JSON. A numbered
  `.doc` heading keeps its number too: `III. Math`.

### Fixed

- `.docx`: list items inside table cells now count, so the items after the table
  get the numbers Word shows. Before, they were too low.
- `.docx`: a paragraph whose formatting was changed with Track Changes on uses
  its new formatting. Before, the old one could win, for example showing a
  numbered item as a bullet.
- `.docx`: a block's `comments` in the JSON names each comment once. A comment on
  a range of text was listed twice.

### Changed

- `formats::doc::text_extractor::extract_paragraphs` and
  `extract_paragraphs_indexed` are no longer public, and
  `ParagraphProp::ilfo` / `ilvl` are `Option`s. The documented functions
  (`get_chunks` and the like) are unchanged.

## [0.8.2] - 2026-12-30

Chunk text changes for every numbered list and heading, so re-index your documents.
JSON saved by an earlier version has no list numbers for most formats, so make
it again to get them in chunks.

### List numbers

- A numbered list item's chunk text starts with its number, in every mode:
  `1. First step`, `b) Second part`, `iv. Third part`. Until now only plain text
  files and Word files in `semantic` mode kept it. Bullets are unchanged.
- This covers Word, PDF, Markdown, HTML, EPUB, email, notebooks, OpenDocument,
  RTF and PowerPoint. Numbers in legacy `.doc` and `.ppt` files are not read.
- In the JSON, a numbered item has its number in `marker` in the same formats.
  A PDF item's `marker` is the label as printed (`a)`, `(4)`, `3)`), and a
  lettered PDF list is `ordered`.

### Heading numbers

- A heading numbered by Word, LibreOffice or another word processor (`.docx`
  family, ODT, RTF) keeps its number: `2.1 Fees`, `Article II. Term`. It is in
  the chunk text, in `heading_path`, `section_heading` and `headings`, and in
  the Markdown. If you match headings by their exact text, allow for the number.
- In the JSON, `numbering` holds it for ODT and RTF too, and `text` stays
  without it. A heading's bullet is no longer given as its `numbering`.

### Fixed

- Word numbering is counted as Word counts it for lists that start at 0, lists
  that continue one another, lists restarted under a bullet, levels that never
  restart, legal numbering (`Section 1.01` under `Article I`) and levels
  changed for one list only.
- Markdown lists from HTML, OpenDocument and PowerPoint start at the number the
  file says. A bullet inside a numbered HTML list, and bullet levels of an
  OpenDocument list, are no longer written as numbers, and a second paragraph
  stays in its HTML list item.
- An RTF list item right after a heading keeps its number or bullet.
- PDF chunks no longer lose an initial or area code that starts a line, as in
  `D. E. Rumelhart` or `(202) 707-6577`.
- `sentence` mode no longer cuts `4.1.` from the title after it.
- Markdown made from a Word file's JSON counts Roman lists correctly.
- A Markdown list number may have up to nine digits, as CommonMark says.

## [0.8.1] - 2026-12-30

Page keys and chunk text change in some formats, so re-index your documents.

### Page numbers

- Word chunks carry `page_number` in every mode, with `page_start` and
  `page_end` when a chunk runs over several pages, and `page_break_type` when the
  break is explicit or the page is estimated.
- OpenDocument text and RTF chunks carry `page_start` and `page_end` when the
  file marks its page breaks. They have no `page_number`.
- `fit_tokens` in py-chunks and js-chunks keeps chunks of different
  `page_number` apart, so it no longer merges Word chunks across pages.
  OpenDocument text and RTF chunks still merge across pages, and the merged
  chunk's `page_end` names the last one; add `page_start` to its boundary
  keys to keep them apart.

### Changed

- `metadata_truncated: true` says that a header, footer, note, column name or
  category value in a chunk's metadata was shortened.
- `has_hidden_text` also marks hidden text in Word headers, footers, notes and
  comments, and text of hidden PowerPoint shapes. The JSON marks the same text
  with `hidden`.
- Legacy `.doc` footnote and endnote marks are in the Markdown and the JSON.
  DOCX notes referred to in table cells are marked and listed.
- OpenDocument tables repeat merged and repeated cells as Word tables do.
- `.odp` image chunks carry `slide_number`, `alt_text` and
  `document_metadata`. `.ppt` speaker notes are read in files without a slide
  index.
- PowerPoint: `Table:` stands before the table, and in `semantic` mode a slide
  outside every section no longer takes the section before it.
- HTML and EPUB: of an inline SVG only its text is read; `<noscript>` is read
  only when the page has no other text; comments give no images; a long
  paragraph stays whole in the JSON and Markdown.
- In email bodies, JSON values, raw notebook cells and PDF paragraphs, text
  that looks like Markdown at the start of a line is kept as written.
- Spreadsheets and CSV: `page_aware` gives the data inside any print area;
  `Column N` counts the sheet's own columns; comments of old `.xls` files are
  read; merged cells in `.ods` and in further tables of a sheet are filled; a
  tag in a cell stays visible in the Markdown.
- RTF titles and authors written as `\u` escapes are decoded.
- Pictures of the same file name in one email are numbered, not dropped.
- EPUB: the JSON names a picture as its image chunk does.
- Unusually long values are shortened where they are repeated. A name in
  chunk metadata (a heading, a `heading_path` part, a slide or section
  title, a document title or subject, a message field) is cut at 4 KB and
  ends in ` […]`. A contents list or address list copied into every chunk is
  cut to its share of 128 MB over all chunks, never below 16 KB a chunk.
  Such chunks say `metadata_truncated: true`. Chunk text is unchanged.
- Link targets over 256 bytes that are repeated on many runs come out of a
  16 MB budget for each document. Once it is spent, the text stays and the
  link is left out, in the JSON and the Markdown.
- A DOCX list marker over 255 bytes becomes the plain marker of its level, a
  notebook language name over 64 bytes is ignored, and a heading style name
  in the JSON is cut at 4 KB.

### Security and robustness

- Time and memory are bounded for: workbooks with very many print areas, very
  long column names or large shared formulas; Word files with comments that are
  never closed or very many notes and page breaks.
- An `<svg>` or `<noscript>` that is never closed no longer loses the rest of
  the page.
- CSV and TSV files are refused past the same text limit as workbooks. Legacy
  `.xls` files whose shared formulas come to more than 256 MB are refused.
- Small files that repeat one long value many times could make the library
  use several GB. This is now bounded.

### Fixed in py-chunks and js-chunks

- `fit_tokens` / `fitTokens`: with merge metadata `"first"`, the `page_end`
  of a merged chunk names the last page it reaches, not the first chunk's.
  PDF chunks had this wrong range in 0.8.0.

## [0.8.0] - 2026-12-29

Chunk text and chunk boundaries change in many formats, so re-index your
documents.

### Changed

- Invalid mode arguments are errors, with the same messages in every format.
- `chunks_rs::document` has new public fields and a `Revision` type; code that
  builds these structs by hand must set them. `pagination.basis` can be
  `"estimated"`, which a 0.7.1 reader refuses.
- PDFium is called directly; `liteparse` and `tokio` are no longer
  dependencies. `calamine` is 0.40, `zip` 9.10 and `cfb` 0.17.
- `csv::stream` accepts `encoding = "auto"`.

### Security

- Local images named by an HTML file are read only from that file's folder.
- Files that unpack to too much, and workbooks with huge grids, are refused.
- Repeated column, sheet and table names are bounded for each file.

### Word

- Charts are read, and embedded objects are named.
- Text formatted as hidden is marked. Tracked changes are listed in the JSON,
  moved text is no longer repeated, and footnotes are marked in the Markdown.
- Ruby readings are kept in the JSON.
- Files with no saved layout get one page estimate in every mode.
- Short paragraphs, headings and tables are no longer dropped by some modes,
  and `default` keeps reading order.
- Equations are written in linear form, such as `x^2` and `(p-v)/dg`, also in
  headers, footers, notes and comments.

### PowerPoint, legacy `.doc` and `.ppt`

- Slides follow the presentation's slide list.
- `.ppt` text boxes are no longer lost, and speaker notes are read. Paragraphs
  that are only digits are kept.
- `.doc` keeps tabs and the paragraph after a page break.

### Spreadsheets and CSV

- Numbers read as the sheet shows them: `25%`, `$1,148.00`, `00501`,
  `36:30:00`. The stored number is in the JSON as `value`. Dates stay ISO.
- A merged cell's value is repeated down its rows and across the header row.
  The JSON lists the merged cells.
- Cell comments are in the JSON and the Markdown.
- A two-column form keeps its first row as data.
- A title above a table is no longer taken as its header.
- `table` mode keeps the rows outside declared tables.
- Hidden sheets, rows and columns are marked.
- In CSV and other delimited files, an opening quote with no closing quote at
  the end of the field is plain text, so the lines after it are no longer lost.
  Valid RFC 4180 files are read as before.
- One line below a plain header no longer decides a CSV file's delimiter.
- `header_row` in chunk metadata holds at most the first 1,024 column names,
  and at most 256 in the parts of a cut chunk. `col_count` gives the real
  number.
- A sheet with a cell past row 1,048,576 or column 16,384 is
  unreadable. A workbook that gives
  nothing else raises an error instead of returning an empty result.

### PDF

- Text chunks say which pages they hold.
- Scanned pages are drawn with PDFium directly.

### HTML, EPUB, Markdown and text

- HTML keeps text that was lost around comments, tables and `<pre>`, and nested
  lists keep their levels.
- Header, navigation, footer and sidebar text is labelled.
- Images are blocks in the structured JSON.
- Sentences end at Chinese, Japanese, Hindi and Arabic marks, and a sentence
  chunk keeps paragraph breaks.
- Fenced code stays fenced when it is split.
- Text files with a few bad bytes are still read as UTF-8, and UTF-32 and
  EBCDIC files are read.

### E-mail, OpenDocument, RTF and notebooks

- An embedded Outlook message is written with a `**Subject:**` label, its
  recipients and its own attachments, not as headings.
- OpenDocument comments, headers and footers are annotations; `default` and
  `structural` chunks carry `header_text` / `footer_text`. Every picture is
  returned.
- Deleted tracked text is left out of `.odt`, `.odp` and `.rtf`.
- Notebooks keep JPEG, GIF and WebP outputs.

## [0.7.1] - 2026-12-22

### Fixed

- A new project could not build the crate with its default features: a later
  release of the `liteparse-pdfium` dependency does not compile with the
  `liteparse` version we use. Its version is now fixed. 0.6.4 and 0.7.0 are
  affected; `default-features = false` avoids it there.
- The API documentation on docs.rs builds again.

## [0.7.0] - 2026-12-22

### Added
- **`get_json(path)` / `get_json_from_bytes(data, filename)`** — the structured
  document (`chunk-engine/document@1`) as compact JSON; types in
  `chunks_rs::document`, supported extensions in `JSON_FORMATS`. Typed blocks
  in reading order, table cells with spans, formatting, list markers, comments,
  notes, headers, footers and properties. Every format the engine reads.
  Schema: `schema/document-1.schema.json`.

- **`chunk_document(json, mode, …)` / `render_markdown(json)`** — chunks and
  markdown from a structured document (`get_json` output, edited or not), with
  the modes and parameters of `get_chunks`. For an unedited document the output
  equals `get_chunks` / `get_markdown` on the file, except the cases listed per
  format below and, in Word, three documented ones (nested-table position in a cell, headings with direct list
  numbering, chart-only list paragraphs). `Document::from_json` reads a
  document back and refuses any other schema or an unknown block type.
- **JSON: `drawing` blocks and `paragraph` links.** A chart, shape or SmartArt
  with no picture behind it is a `drawing` block with its alt text (it was
  missing). Pictures, drawings and breaks that share a paragraph with an
  earlier block carry `paragraph: <id>`.
- **Structured JSON for PDF.** `.pdf` joins the structured document: headings
  (inferred from type size, ranked across the document), paragraphs with
  bold / italic / link spans, lists, tables, images by their published name,
  each with its real page (`pagination.basis: "physical"`), plus the file's
  properties (`/Info` and XMP, XMP winning unless `/Info` is newer —
  ISO 32000-1 §14.3.2; `/Lang`). Chunks and markdown from a PDF
  document equal the file's in every mode except `default`, which ranks
  headings per page on the file path (23 of 48 test PDFs differ there).
- **Structured JSON for PowerPoint** (`.pptx` `.potx` `.potm` `.ppsx`
  `.ppsm`). Each slide's title is a level-1 heading, followed by its text
  (paragraphs and lists, with bold / italic / link spans), tables with real
  merged cells (`colspan` / `rowspan`), pictures by their published name,
  and SmartArt and charts as `drawing` blocks holding their text or data
  table. Every block carries `location.slide`, and text also carries
  `location.shape`. `annotations.slides` holds one record per slide:
  `number`, `title`, `hidden`, `section`, `notes`. The schema adds
  `location.shape`, `drawing.blocks` and `annotations.slides`, all optional.
  For an unedited deck, `chunk_document` / `render_markdown` give exactly what
  `get_chunks` / `get_markdown` give on the file, in every mode (all 64 test
  decks, no exceptions).
- **Structured JSON for spreadsheets and delimited text** (`.xlsx` `.xls`
  `.xlsm` `.xlsb` `.ods` `.xltx` `.xltm` `.csv` `.tsv`).
  - Each sheet is one `table` block with `location.sheet` and
    `location.range` (`"B5:K200"`); the workbook's pictures follow all the
    tables, each naming its sheet. A table's `id` is its sheet's position.
  - Cells carry the text chunks show, plus a `type` (`number`, `boolean`,
    `date`, `duration`, `error`, or `string` for an empty string) where the
    text does not say it.
  - `annotations.sheets` holds one record per worksheet: `name`, `error`,
    named `tables`, ODS `named_ranges`, `print_areas`.
  - A CSV/TSV file is one `table` of its records, with the detected
    delimiter in `metadata.custom.delimiter`.
  - For an unedited file, `chunk_document` / `render_markdown` give exactly
    what `get_chunks` / `get_markdown` give, in every spreadsheet and
    delimited mode (all 148 test files, no exceptions).
- **Structured JSON for HTML and EPUB** (`.html` `.htm` `.epub`).
  - Headings, paragraphs, code, lists and tables, as the engine's HTML reader
    finds them. HTML properties come from `<head>`.
  - An EPUB's blocks carry `location.chapter`, and `annotations.chapters`
    records each spine document's `href` and whether it is the book's
    navigation. The package's Dublin Core metadata fills `metadata`.
  - Chunks and markdown from the JSON equal the file's in every mode (all 68
    test files).
- **Structured JSON for Markdown and plain text** (`.md` `.txt`).
  - Headings, paragraphs, lists, tables and code as the engine's readers
    find them, with fields cleaned for reading.
  - Each block also keeps `source`, its text as written, so the sources
    joined are the file's body.
  - Markdown front matter fills `metadata`.
  - Chunks and markdown from the JSON equal the file's in every mode (83 test
    files), except the markdown of a file that is only whitespace, which has
    no blocks.
- **Structured JSON for email, OpenDocument, RTF, notebooks and JSON**
  (`.eml` `.mbox` `.msg` `.odt` `.odp` `.rtf` `.ipynb` `.json` `.jsonl`
  `.ndjson`).
  - The blocks of the Markdown each format is chunked from, with `source`.
  - `metadata.custom` is the format's `document_metadata` (common keys also
    typed).
  - `location.record` marks each JSON block's record.
  - `annotations.messages` holds a mailbox's message headers.
  - Chunks and markdown from the JSON equal the file's in every mode (146
    readable test files).
- **Structured JSON for legacy `.doc` and `.ppt`.**
  - Headings, paragraphs, lists (with depth) and tables, with real
    per-row cells.
  - `.doc` blocks carry their hard page; `.ppt` blocks their slide, with one
    `annotations.slides` record per live slide.
  - `metadata.custom.source` is the name chunks report as `source`.
  - Chunks and markdown from the JSON equal the file's in every mode (all 56
    test files). Every format the engine reads now has structured JSON.
- **Every chunk says which JSON blocks it came from: `metadata.blocks`.**
  - The ids, ascending, of the top-level `get_json` blocks whose text is in the
    chunk: go from a search hit back to the table, heading or list it was cut
    from, with its page, rows and formatting.
  - In every format and mode, from `get_chunks` and `chunk_document`. A document you
    edited keeps its own ids.
  - Not on image chunks, and not when streaming a PDF in `default` mode: that
    stream reads a page at a time, and block ids depend on the whole
    document. `default` without streaming has it, and so do the other modes'
    streams.
- **JSON positions.** `.doc` documents say `pagination.basis: "breaks"`,
  `.mbox` blocks carry `location.message` and `.odp` blocks `location.slide`.

### Changed — chunk output

Measured against 0.6.4 on every test file, in every mode and markdown. Every
text chunk gains `metadata.blocks`. Beyond that, output changed in Word and
PowerPoint files, and in the formats read as HTML or Markdown: `.md`, `.html`,
`.epub`, e-mail, `.rtf`, `.odt`, `.odp`, the JSON family and `.pdf`. In `.doc`
and `.ppt` only `source` and section cuts changed. Spreadsheets and `.txt`
changed only where a chunk was too long. No text was lost in a changed file; HTML comments
and tag attributes that leaked into chunks are gone.

- **No chunk is over 6,000 characters**, in any format, mode or parameters. One
  huge table row, cell, line of code, page or window used to come out as a
  single chunk (1.1 million characters in one test file). It is now cut at a
  blank line, line, sentence or word, and each part of a table repeats its
  header rows. The parts share the chunk's metadata, and `metadata.blocks` is
  right for each. Spreadsheet chunkers given a larger `max_chunk_chars` keep it.
  PowerPoint windows are cut the same way instead of shortened, so `truncated`
  is always `false`.
- **Word and `.doc` sections and pages are no longer cut mid-word.**
- **Characters that look like markup are kept.** Citations `[12]`, `arr[0]`,
  `M*A*S*H`, `__init__`, `List<String>`, `<name>` and backslash paths came out
  of e-mails, JSON, RTF, OpenDocument, PDF and HTML with characters missing.
  Chunks now hold them as written, and markdown escapes them where a Markdown
  reader would otherwise swallow them.
- **A wrapped list item is one item.** A Markdown item typed over several
  lines was cut into an item and a paragraph; it now stays together, on one
  line. Lists give fewer, longer chunks.
- **HTML: a line break in the source is a space.** It no longer splits a
  heading, a list item or a table cell over two lines.
- **HTML: table values stay in their column.** Empty cells keep their place,
  `colspan` and `rowspan` are counted, and `<th>` and `<td>` keep their order.
  Columns with no text at all are left out.
- **HTML: `<` before a space or digit is text** (`3 < 4`), and a quoted
  attribute may contain `>`.
- **E-mail: a message with only an HTML body is read by the HTML reader**, so
  headings and table cells no longer run together. `text/enriched` and
  `text/richtext` bodies show their words, not their commands.
- **`.doc` / `.ppt`: `source` is the file's name** in all three SDKs. Python
  and Rust reported the path, JavaScript the name.
- **Word: no phantom spaces inside words or before punctuation.** Runs are
  joined as written, not with a space. `Hope this works .` → `Hope this
  works.`; `[ править ]` → `[править]`.
- **Word: a page break inside a paragraph separates the text on either side.**
  `BLA BLA` → `BLA` / `BLA` (`poi_saut_page.docx`).
- **Word: headings defined through styles are headings.** A paragraph whose
  style is based on a heading style, or is named like one, is now a heading
  in markdown and in chunk metadata: markdown `Test` → `# Test`, and
  `section_heading` `null` → `"Репортажи"`.
- **Word: list nesting and numbering.** Nested bullets indent in markdown
  (`- Text-based formats` → `  - Text-based formats`). Numbered lists use
  Word's own numbers, and `semantic` writes Word's marker.
- **Word: page numbers come from Word's saved layout.** When the file
  records where Word broke its pages, `page_number` follows Word
  (`all_round.docx`: 3 → 2) and `page_aware` groups by Word's pages.
  `page_break_type` is now `explicit`, `rendered` or `estimated`. Files
  without that record behave as before.
- **Word `document_metadata`.** The header/footer is the first section's
  default one (was the first `header*.xml` in the zip), and `image_count`
  counts the pictures the document uses (was every file under
  `word/media/`).
- **PowerPoint** — see the phantom-space, alt-text and placeholder entries
  under Fixed. `slide_title` and `section_heading` lose the same stray
  spaces, and `keyword_density` is recomputed from the corrected text.
- Where a change moves chunk boundaries, `chunk_index`, `total_chunks` and
  `paragraph_count` follow.

### Fixed
- **Word: the first footnote's text** was missing from `footnotes`.
- **Word: non-breaking hyphens and line breaks in cells** are kept:
  `555‑1234` came out as `5551234`.
- **Word: a cell marked as merged with nothing above it** lost its text.
- **CSV: a file whose every line starts with `#`** (a colour list) was read as
  comments only and came out empty.
- **PowerPoint image chunks: alt text is decoded.** `alt_text` came through
  with escapes such as `&#xA;` still in it. It is now decoded, with whitespace
  collapsed, as markdown already did (11 images, one test deck).
- **PowerPoint: "Content Placeholder N" is not alt text.** Markdown showed
  `[Image: Content Placeholder 6]` for a picture whose only name is
  PowerPoint's generic one. It now shows `[Image]`, as image chunks already
  did (3 test decks).
- **PowerPoint: no phantom spaces inside words.** A word split across
  formatting runs (`Ki` + `-Yung`) came out with a space inside it
  (`Ki -Yung`), and repeated spaces were kept. Runs are now joined as written;
  a line break is still one space. Markdown wraps emphasis around merged runs
  (`**Ki-Yung**`, not `**Ki** **-Yung**`). Affects 13 of 64 test decks.
- **Every image in a paragraph is returned.** Markdown, `section` and
  `semantic` looked only at a paragraph's first drawing, so a paragraph whose
  first picture was a `.wmf`/`.emf` returned no images at all, and later
  pictures in the same paragraph were dropped. All outputs now return the same
  images for the same file.
- **Pictures inside table cells appear in markdown**, after their table.
- **Image `alt_text` in `default` / `structural` image chunks** was empty
  whenever the paragraph also contained text; it now carries the alt text.
- **Escaped characters in Word attributes are decoded**: image alt text
  (`&#xA;`, `&quot;`, `&amp;`), comment authors, and URLs inside HYPERLINK
  fields. `[Image: …]` markers stay on one line.
- **Numbered sub-lists nest in markdown.** Children are indented to their
  parent's content column (3 spaces under `1. `), which CommonMark requires.

## [0.6.4] - 2026-09-12

No engine changes: this release carried Python and JavaScript token-budget
features. Output is identical to 0.6.3.

## [0.6.3] - 2026-08-18

### Changed

- **Empty documents return `[]` instead of an error** for `.txt`, `.html` and
  `.md`, matching what `.docx`/`.ppt`/`.xlsx` always did. Whether "no content"
  was an error used to depend on the file extension. The rule is now one line:
  *parsed fine but nothing to chunk → `[]`; structurally invalid → typed error
  carrying a remedy* (a PDF with no text layer still says to pass `list_images`).
  24 raise-sites across `formats/{txt,html,md,pptx}` were converted.
- **CSV/TSV decode auto-detects the encoding**, via a new `"auto"` label that is
  now the default. UTF-8 is attempted **strictly first**, so any file that
  already decoded is byte-identical; detection only runs where the old code
  returned an error. The same latin-1 bytes now read as `.csv` exactly as they
  always did as `.txt`.
- **CommonMark autolinks survive chunking.** `<user@host>` and `<scheme:…>` are
  autolinks, not raw inline HTML; they were being discarded along with real
  tags, which deleted **254 email addresses** from chunk content across
  `.eml`/`.mbox`/`.msg`. Raw HTML is still stripped, and `.md` keeps exact
  CommonMark behaviour. `get_markdown` was never affected and is unchanged.
- Spreadsheet `semantic` mode now respects the documented 1,500-character cap,
  splitting at row boundaries. A single row wider than the cap is indivisible and
  is emitted whole.
- The XLSX invalid-mode message lists `default`, which the dispatch arm
  (`"row" | "default"`) has always accepted.

### Fixed

- **HTML that is not UTF-8 now decodes instead of failing or mangling.** The
  same document was read three different ways: `fs::read_to_string` at two entry
  points, which **errors** on non-UTF-8, and `String::from_utf8_lossy` at six
  others, which silently replaces every non-ASCII byte with `U+FFFD`. So a
  `windows-1251` page errored, produced mojibake, or worked depending on which
  function you called.

  A new `formats/html/encoding.rs` decodes once for every path: BOM, then valid
  UTF-8, then the document's own `<meta charset>` (via `encoding_rs`, so any
  WHATWG label works), then detection. **Valid UTF-8 deliberately outranks the
  declaration** — contrary to the WHATWG order — so no document that already
  decoded can change. Found by the neutral x86 full-corpus run: these were 2 of
  only 3 legitimate documents in 638 the engine could not read, and both
  competitors read them.


- **A malformed `.xls` could exhaust memory and get the process OOM-killed.**
  Nine of Apache POI's fifteen fuzzer fixtures allocated past 2 GB in ~0.3 s from
  inputs as small as 1,782 bytes. The allocation happened inside the spreadsheet
  reader *before* any panic, so `catch_unwind` could not intercept it — an OOM
  kill takes the host process down and no caller can defend against it. Fixed by
  upgrading calamine 0.26 → 0.35. Guarded by `tests/xls_allocation_bound.rs`.
- That upgrade also corrected four parsing defects: a declared custom number
  format is now applied, stray carriage returns are normalised out of cell text,
  an ODS column offset is fixed, and one XLSB file that previously failed to open
  now parses.
- **DOCX `list_images=true` no longer drops paragraph prose** when images are
  anchored outside any heading. Text is now identical with and without image
  extraction.
- **PPTX `get_markdown` no longer spaces out resolved entities** — `AT&amp;T`
  rendered as `AT & T` because an entity reference splits one `<a:t>` into
  several XML events which were then space-joined.
- **EPUB no longer swallows per-chapter parse failures.** A real failure now
  propagates with its spine index and href instead of silently yielding a
  shorter book.
- `formats/ppt/cfb_reader.rs` opens the compound file once via `PptCfb` rather
  than re-parsing the whole CFB directory tree for every image-bearing deck.
