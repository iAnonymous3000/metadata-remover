# Metadata Remover

[![Build and Deploy](https://github.com/iAnonymous3000/metadata-remover/actions/workflows/deploy.yml/badge.svg)](https://github.com/iAnonymous3000/metadata-remover/actions/workflows/deploy.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Privacy-focused metadata removal that runs entirely in your browser with WebAssembly. Files are processed locally and are never uploaded.

Live demo: https://ianonymous3000.github.io/metadata-remover/

## Supported Formats

- **JPEG** - removes APP metadata except display fields, EXIF except minimal orientation and chroma positioning, XMP, IPTC, Content Credentials/JUMBF, comments, and trailing appended data
- **PNG** - removes text, EXIF except minimal orientation, Content Credentials/JUMBF chunks, timestamps and unknown ancillary chunks
- **WebP** - removes EXIF except minimal orientation, XMP, Content Credentials/JUMBF chunks, and unknown non-visual RIFF chunks
- **AVIF** - removes identifiable EXIF, XMP, and Content Credentials metadata from ISO-BMFF image containers
- **GIF** - removes comments, XMP blocks, and unknown application extensions
- **HEIC/HEIF** - removes identifiable EXIF, XMP, and Content Credentials metadata from ISO-BMFF image containers
- **TIFF** - removes EXIF, GPS, XMP, IPTC, camera, software, author, timestamp and copyright tags from supported classic TIFF pages and subimages
- **SVG** - removes metadata elements, title/description text, XML comments, processing instructions, active content, event handlers, external references, and common editor namespace attributes
- **MP4/MOV** - removes QuickTime/MP4 user-data, Content Credentials boxes, metadata boxes, handler display names and recording timestamps while preserving media tracks
- **MP3** - removes ID3v1/ID3v2, APEv2, and Lyrics3 tags, including title/artist/album/comment frames, private frames, and embedded artwork, while preserving MPEG audio frames
- **FLAC** - removes Vorbis comments, embedded artwork, application blocks, cue sheets, and prepended/appended ID3 and APE tags while preserving stream info, seek tables, and audio frames
- **WAV** - removes LIST/INFO tags, Broadcast Wave bext, iXML/XMP, ID3 chunks, cue labels, and other non-audio chunks while preserving format and sample data
- **OGG** - removes Vorbis comments from Vorbis and Opus streams, including tags, vendor strings, and embedded artwork comments, while preserving codec headers and audio packets
- **PDF** - removes info dictionaries, XMP metadata streams, document IDs, app-specific metadata and supported JPEG metadata. Removing attachments and file references requires approval.
- **DOCX** - removes package properties, comments, review authors and revision IDs. Replaces source filenames in supported inline pictures. Accepting tracked text edits requires approval.
- **PPTX** - removes package properties, comments, comment authors, threaded comments, and modern author parts
- **XLSX** - removes package properties, comments, threaded comments, person records and revision trails. Optionally removes workbook version details and renames the color scheme. Workbooks with hidden-sheet references or an incomplete formula check require approval.
- **ODT/ODS/ODP** - removes ODF package metadata and annotations. Optionally replaces supported text revision authors with document-local reviewer numbers.
- **EPUB** - replaces the book identifier and modification time, removes secondary identifiers, OPF author, publisher, subject, description, calibre metadata, metadata links and known reading-position sidecars

Cleaned files are validated as the same file type and checked again with the same parser. An empty re-scan only means that scanner found no further matches. Names in content, unknown fields and embedded data can remain. Keep the original and inspect the copy before sharing. For sensitive files, check the result independently.

## Use

1. Drop files into the browser.
2. Review detected fields. The list shows categories. Open the eye icon to see values such as GPS coordinates. PDFs with attachments, Word documents with tracked text edits and flagged XLSX workbooks stay on hold until you approve each file. Leave the box unchecked to skip it.
3. Choose **Remove known metadata** for standard cleaning. Open **Optional workbook changes** or **Optional content removal** on a file to make additional changes. Read the consequences, review your selections and confirm the batch. Check each result marked Review.
4. Download copies individually or as a ZIP. Downloads use generic names unless you choose to retain source names. Files on hold or with errors are omitted. The app asks before including review results in a download.

All processing happens client-side in a browser worker. The app has no analytics and sends no file data to a server.

### Optional content removal

Each choice starts off and applies to all matching items in that one copy. Choices are independent, even for files with the same name. Keep the originals. The app cannot undo these changes in a downloaded copy.

| Choice | What the downloaded copy loses |
| --- | --- |
| Speaker notes in PPTX or ODP | Text and formatting in supported presenter text boxes, including in printed notes. Page numbers and unrelated objects can remain. |
| Picture descriptions in PPTX or ODP | Entire alternative descriptions ending in a recognized image extension. A description can be meaningful even if it ends in `.jpg`. Add accurate alternative text for screen reader users. Picture titles and object names can still identify you. |
| Hidden sheets in XLSX or ODS | Whole hidden worksheets, including Excel’s very hidden sheets, with their data and formatting. References from other workbooks can break. This does not remove hidden rows or columns. |
| Free-text annotations in PDF | Editable labels, callouts and their displayed appearances. Removing one can reveal text or images underneath. This is not redaction. Flattened page text stays. Attachment approval is separate. |
| Accept tracked changes in ODT | Deleted text, edit comments, reviewer names and dates in the change records. Insertions stay and page layout can change. To retain the history, leave this off. The separate reviewer numbering option keeps dates and deleted text. |

The app can discard cached previews that show old content. It declines changes it cannot safely isolate, such as deleting sheets in a workbook with formulas, removing linked PDF replies or accepting protected revisions. Use the original editor to resolve these cases. A re-scan cannot certify anonymity or check every reference, layout or accessibility consequence.

### Optional workbook changes in XLSX

Standard cleaning removes document properties, including the application name and version. Two other fields live inside the workbook and theme. Custom values there can identify a person or organization. Both choices start off. For a supported file, open **Optional workbook changes**, select either or both, then choose **Review selected changes**. The result shows what you kept and what changed.

- **Remove workbook version details** deletes a simple [fileVersion record](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.spreadsheet.fileversion?view=openxml-3.0.1). The copy loses the writer, editing versions and build number stored there. Readers can use this record to interpret the file. In an Excel for Mac test, a chart kept both blue bars after ordinary cleaning. Removing the version record also changed the labels and turned the second bar red. Compare print previews after choosing this option. The app leaves project identifiers (`codeName`), calculation settings and [default theme settings](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-oi29500/a251e7c6-7b8a-4e2f-b284-025f9f09ba3e) alone.
- **Replace the color scheme name with “Colors”** changes the [palette label](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.drawing.colorscheme?view=openxml-3.0.1) you may see in a menu. Removing the name attribute would make the theme invalid. The color values, tints, theme name, fonts, formatting and chart definitions stay intact. The app skips empty labels, “Office” and “Colors”. A label such as “LibreOffice” can still identify software.

Only ordinary unsigned XLSX packages with recognized links qualify. An unusual version record, multiple palettes or a name shared elsewhere in the same theme can require manual review. Look for identifying text elsewhere too, including cells, styles and theme names. The app never searches for and replaces matching words across the file. Neither choice authorizes a hidden-sheet risk or deletes a worksheet.

### Check the printed workbook

Keep the original private. Even with both workbook choices off, removing application properties can change what a reader displays. Compare the original and the copy in the recipient’s app, using the same fonts, page size and print settings.

- **Values.** Check results before printing. A formula such as `2+3` can have an old saved result of `0`. A reader can show that zero or calculate `5`. Calc can recalculate both saved text and zeros in the same workbook. Avoid using recalculation as a check for files that may reveal hidden data.
- **Spacing.** Check page breaks, clipped text and the final page. Calc can round [fixed row heights](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/sheetdatacontext.cxx#L303-L317) and [the sheet default](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/worksheetfragment.cxx#L680-L690) down to multiples of 0.75 points when it recognizes a Microsoft writer. A 34-point row can print at 33.75 points in the original and 34 in the copy. Writing the rounded height into the file can move rows in Excel.
- **Charts.** Check labels, colors, axes and which data points appear. Older charts can rely on [application properties](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/oox/source/core/xmlfilterbase.cxx#L240-L264) to choose [chart defaults](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/oox/source/drawingml/chart/chartspacemodel.cxx#L25-L31), including whether to plot hidden rows. In an Excel preview, hiding a source column left both bars visible in the original and a blank chart in the cleaned copy. The worksheet still contained both values. In another test, a chart that originally printed just two numbers gained three names from hidden cells. Removing document properties triggered this in Calc. In Excel it happened when we also removed workbook version details.

The app leaves the stored results, calculation mode, row heights and chart definitions alone. It cannot predict exact pagination or every reader’s behavior. If the pages must match and the previews differ, keep the workbook out of the files you share. Prepare a separate version containing only reviewed public material and check its metadata and printed pages as well.

### Hidden data in XLSX workbooks

A visible cell can show a hidden sheet’s contents. A preview may show a [saved result](https://learn.microsoft.com/en-us/office/open-xml/spreadsheet/working-with-formulas) such as `0` even when recalculation displays a name. Removing the application name from document properties can change how [LibreOffice Calc imports formulas](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/workbookhelper.cxx#L562-L576). For example, `INDIRECT("Data.A4")` can refer to a public named range in Excel but read cell A4 on a hidden Data tab in Calc. The workbook can display different values even when its formulas, saved results and calculation settings are identical.

- **Hidden-sheet references** means a visible XLSX sheet links to a hidden or very hidden sheet. A conditional formula might never display the value. Review the marked cells, charts or lists in the app your recipients use.
- **Formula check incomplete** means the app could not resolve a reference or finish the inspection. Examples include an address built from another cell, conflicting sheet links and sheets beyond the inspection limits.
- **Chart data needs review** means a linked chart reads hidden rows or columns, contains a label that may appear in the copy, or uses sources the app could not check. This can happen even when every sheet is visible. Hiding rows elsewhere does not by itself trigger the warning.

Any of these warnings puts the file on hold. Where shown, locations count visible tabs from 1. The warning gives up to three examples and omits sheet names, formulas and values. Approval allows one copy to be cleaned and included in downloads. It leaves the formulas and hidden sheets intact. The app checks the copy again and warns before individual and ZIP downloads. Adding a copy again requires fresh approval.

**Review chart sources as well as printed labels.** Check series names, categories and values. The app checks direct chart references and simple named ranges against hidden rows and columns. It also checks for text stored inside classic charts with unspecified label choices. It cannot trace every formula feeding a chart, predict what a reader will show, or detect every way of hiding text. Approval keeps the source cells, the chart and its saved data intact.

**Matching previews can still reveal private data.** If B4 contains `=Data!A4`, both previews can already show the hidden value. If B4 contains `=IF(Data!A4="","","Ready")`, the label can tell a reader whether the hidden cell compares equal to empty text. The app can point out these two patterns without displaying the hidden value or the label. It never uses matching previews to clear a hold. If the hidden information is private, keep the workbook on hold. Share only reviewed public values in a separate file. [Hidden sheets remain accessible](https://support.microsoft.com/en-us/excel/hide-or-unhide-worksheets) to someone with the workbook.

**Recalculating one cell can reveal data in another.** In a manual workbook, suppose B4 returns text and B5 contains `=IF(ISTEXT(B4),Data!B1,0)`. A preview shows the saved zero. Selecting B4 and using [Recalculate](https://help.libreoffice.org/latest/en-US/text/scalc/01/06080000.html) in Calc can also update B5, revealing the hidden value in Data!B1. This can happen in the original and in the cleaned copy. Choosing **No** when Calc asks about recalculation only affects opening the file.

When the app can follow a link, the warning names one possible path using cell addresses and visible tab numbers. It can show which formula might trigger the change or where the result might appear. A reference alone cannot tell you if a result will change. For example, `ISNUMBER(B4)` can stay false for either of two text labels in B4. Conditions, saved values and reader settings affect what actually appears. A general warning still requires approval. The app never recommends recalculating a specific cell in a workbook on hold.

**To withdraw approval after cleaning**, uncheck **Allow this copy in downloads and ZIPs**. The copy stays in memory. The app removes its download button, leaves it out of ZIPs and cancels any ZIP still being prepared. Checking the box again approves only this copy. Withdrawing approval cannot recall a download already handed to the browser.

**To exclude copies from a batch**, select **Leave flagged workbooks out of the ZIP** after cleaning. This skips processed XLSX copies with hidden or very hidden worksheets or incomplete formula checks, even if you previously approved them. Look for **Left out of ZIP** on each skipped file. The batch option alone leaves individual downloads available with their usual warnings. The selection resets when you clear the list. If the hidden data is private, keep the whole workbook out of the files you share.

**Inactive hidden-sheet reference** leaves the file available for cleaning and marks the copy **Review**. For example, `IF(1=2,Data!A4,0)` always selects `0`. The check only accepts a simple cell formula comparing two small whole numbers for equality, a single hidden cell in the unused branch and a literal result that matches the saved value and type. A missing or different saved result, a calculated address, a condition that reads a cell or any other unresolved risk keeps the hold. The formula and hidden data stay in the workbook. Sheet deletion stays blocked and downloads still show a warning.

### Preserving references in LibreOffice Calc

Calc uses the application property to choose how to read [addresses written as text](https://help.libreoffice.org/latest/en-US/text/shared/optionen/detailedcalculation.html). For example, `INDIRECT("Summary.A1")` can change from `#REF!` to the contents of A1 after that property disappears. Preserving the original behavior includes keeping an existing error.

For standard XLSX files where Calc infers Excel A1 syntax from an application name beginning with `Microsoft`, the cleaner looks for `INDIRECT`, `ADDRESS` and `CELL("address", …)` calls in worksheet formulas and defined names. It can add [Calc’s own syntax setting](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/extlstcontext.cxx#L431-L457) to `xl/workbook.xml`. Every copy that needs the setting gets the same `ExcelA1` value and fixed extension identifier. No author, organization, producer name or version is copied from the document properties. Existing syntax choices, formulas, cached values, calculation mode and worksheets stay intact.

If the original convention is unclear, a part exceeds inspection limits or the workbook layout is unsupported, the cleaner skips this adjustment. It still removes document properties. A reader may ignore the setting or recalculate a stale saved value on opening. Compare the original and copy in the intended app, including after recalculation. Hidden-sheet checks always consider both address conventions.

### When the first result changes

An XLSX formula and its last saved result are stored separately. Calc [uses the application name](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/workbookhelper.cxx#L562-L576) to decide which results to trust. Removing that name can make Calc [recalculate on opening](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/workbookfragment.cxx#L637-L693), even with manual calculation. It can also [ignore saved text](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/formulabuffer.cxx#L313-L377). A saved zero may be a placeholder, and a freshly calculated result can expose hidden data.

The app flags common cases on the original workbook and keeps the notice beside the download. In manual mode, declining recalculation can leave a zero where the original showed saved text. Calc also [imports Boolean and error values as formulas](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/sheetdatabuffer.cxx#L169-L183), so a cell can change on opening even if it contains no Excel formula.

For small, simple workbooks the app can skip an opening notice when it can account for every formula and its saved result. It checks direct references to a numeric zero or plain text, one-cell sums, exact integer differences and a few simple `IF` expressions. It keeps the notice for uncertain cases such as shared formulas, inherited date formats and missing results. It never relaxes hidden-sheet approval.

**If saved text appears as 0 in manual mode**, Calc may have [ignored the saved text](https://github.com/LibreOffice/core/blob/5c56e20be6e87f32decd2f2b2a1193561a2fb49b/sc/source/filter/oox/formulabuffer.cxx#L345-L373) after you chose **No** at its recalculation prompt. If the app identifies a cell, open a disposable copy and select that formula cell first. Choose **Data → Calculate → [Recalculate](https://help.libreoffice.org/latest/en-US/text/scalc/01/06080000.html)** (F9). Compare the result with the original before saving or sharing. Selecting an unrelated cell can leave the zero in place.

Recalculation can change other results, including formulas that read hidden sheets. A saved result may also differ intentionally from the current inputs. Avoid applying this advice to a whole batch or changing Calc’s global settings.

**The same displayed zero can have different meanings.** Suppose B4 points to an [empty cell](https://help.libreoffice.org/latest/en-US/text/scalc/05/empty_cells.html?DbPAR=CALC) and has a saved numeric result of 0. Calc can show 0 in both files while `ISNUMBER(B4)` changes from TRUE to FALSE. An `IF` using that test could then display a value from a hidden sheet. A zero in manual mode can also be temporary when the file has no saved result.

Check dependent formulas on first open. For a separate comparison, use [Recalculate Hard](https://help.libreoffice.org/latest/en-US/text/scalc/01/recalculate_hard.html?DbPAR=CALC) on disposable copies of both files without saving. This can change the original result too. If Calc asks about recalculation, choosing **No** can preserve some saved zeros, but may leave stale values or replace saved text with zero.

A warning means the display could change. Unsupported layouts, large sheets, reader settings and other formulas can affect the result even without a warning. Cleaning removes the application name from document properties and leaves saved results, formulas and calculation mode alone. If the first display matters, open both files in the recipient’s app and compare the important cells before sharing.

**If the hidden data is private, skip the workbook.** Create a separate file containing only the values you intend to share and inspect it before sending. A calculation setting, preview or hidden tab cannot keep data in a shared file confidential.

The check reads workbook parts locally. It follows direct references, ranges across tabs, many defined names, table references, literal `INDIRECT` addresses, chart sources, sparklines and drop-down lists. It never runs formulas, opens linked files, changes cells or authorizes sheet deletion. It cannot predict every displayed result or check every Excel feature, hidden row, column, external link or pivot cache. Review hidden content even when there is no specific formula warning.

## Development

The WebAssembly API returns an optional `requiredChange` from `analyze_file`. The ordinary `process_file` and `remove_metadata` entry points refuse changes that require approval. Only after the user consents for this particular file, pass its exact action (`removePdfAttachments`, `acceptWordRevisions` or `acknowledgeHiddenSheetRisk`) to `process_file_with_approval(bytes, action)`. Never automatically accept an action returned by analysis. XLSX approval does not allow sheet deletion. Expect the warning to remain in `verification` after successful cleaning.

The hidden-sheet warning can include one example of a formula dependency. A separate, bounded check follows ordinary A1 references on visible tabs, rectangular ranges, whole rows and columns, and simple absolute named ranges. It skips uncertain paths and never grants approval. It considers at most 4,096 formulas, 256 KiB of formula text, 16,384 references and 65,536 visits to formula cells. It never expands a full column into individual cells. The copy must carry the same warning as the original. The app rechecks approval before download and discards a pending ZIP if the selection changes.

When `optionalChange` is `replaceOdfReviewers`, the ordinary entry points keep reviewer names. Pass this action to `process_file_with_approval` only if the user selected it for that file.

`analyze_file` may return `calcOnOpen` (`zero`, `text`, `manual`, `blank` or `manualBlank`) for a standard XLSX with a recognized application property. The two blank notices require a visible direct reference to an explicitly empty cell, a saved numeric zero and no other unexplained results. They describe a possible effect on dependent formulas, including formulas added later. This advisory belongs to the source file. It contains no cell contents and grants no approval. Keep it alongside the copy’s independent `verification` result.

Two optional source fields refine the review. `calcAlsoZero: true` can accompany `calcOnOpen: "text"` when the scan also finds a visible formula with a saved numeric zero that Calc may recalculate. `calcLayout: "rowHeights"` flags a possible difference in Calc’s imported heights on a visible worksheet. `calcLayout: "incomplete"` means the reader could not inspect all the relevant row heights within its limits. Automatic sizing, hidden or trailing rows, fonts, drawings and print areas can affect whether a page actually moves. Neither flag changes the copy, adds an approval step or substitutes for a hidden-sheet check.

For a manual workbook with a single visible sheet and one matching text formula, the source scan may include an optional `calcTextCell` such as `B4`. It checks a direct local reference to plain text, a simple literal or a fixed `IF` with a matching literal and a known local input. Uncertain results keep the general notice. Only the validated coordinate is used in the local hint. It is omitted from batch confirmations and never written to the file.

`analyze_file` can also return `contentOptions`. A blocked entry has a reason and a zero count. For a confirmed selection, call `process_file_with_options(bytes, approvedChange, removals)` with the same bytes, an independently approved change or the empty string, and only the selected `{ action, count }` pairs. Supported actions are `removeSpeakerNotes`, `removePictureDescriptions`, `removeHiddenSheets`, `removeWorkbookVersion`, `renameColorScheme`, `removePdfCaptions` and `acceptOdtChanges`. Never pass the entire list automatically. Reject the copy if `appliedRemovals` differs from the request or verification is missing. Accepting ODT changes and replacing reviewers are mutually exclusive.

Each supported XLSX detail has a count of 1. A hidden-sheet risk requires separate `acknowledgeHiddenSheetRisk` approval even if only the writer or palette is selected. That approval cannot be combined with sheet deletion. A source scan may also return `chartMayChange: true` for a declared chart with legacy Microsoft application properties. Show the warning with the result because the source properties are gone after cleaning.

Prerequisites:

- Node.js 22 or newer for the JavaScript checks and static server commands.
- The Rust toolchain in `rust-toolchain.toml`, including `wasm32-unknown-unknown`, `rustfmt`, and `clippy`.
- `wasm-pack` 0.14.x and Binaryen `wasm-opt` for release WASM builds. CI currently pins wasm-pack 0.14.0 and Binaryen 129.
- `cargo-audit` if you want to run the same Rust advisory check as CI.

```bash
npm run build
npm test
npm run dist
npm run serve:dist
```

Use `npm run serve` to work directly from `web/`. For a release, serve the full
`dist/` directory. The build gives the stylesheet, JavaScript modules, worker
and WebAssembly processor a shared directory name based on their contents.
This keeps a returning browser from pairing a new page with an older processor
while it updates its offline copy. Open tabs keep their current version until
you reload. Finish any work in the tab first.

For a full local release check, also run:

```bash
(cd wasm && cargo fmt --check)
(cd wasm && cargo test --locked)
(cd wasm && cargo clippy --locked --all-targets -- -D warnings)
(cd wasm && cargo audit --deny warnings)
npm test
npm run dist
```

Rust tests include a real-encoder fixture corpus (`wasm/tests/fixtures/real-device`). Set `METADATA_REMOVER_FIXTURE_DIR` to a local folder of your own files to run them through the same clean-and-verify pipeline without committing them.

Two fuzz targets run in their own workflow, apart from the site build. `parsers` mutates whole files, starting from the real-encoder fixtures. `documents` edits text versions of Office, ODF, EPUB and PDF files and rebuilds the container each time, so changes reach approvals and optional removals. To run both locally for 60 seconds, install `cargo-fuzz` 0.13.2 and the nightly toolchain named in `scripts/fuzz.sh`, then:

```bash
bash scripts/fuzz.sh 60
```

A failing input is saved in `wasm/fuzz/artifacts`.

The GitHub Pages deployment cannot apply Cloudflare Pages or Netlify `_headers` rules. The hosted demo uses HTTPS from GitHub Pages, an in-document CSP for same-origin app resources, and a no-referrer meta policy. Header-only protections such as HSTS, `frame-ancestors`, COOP/COEP/CORP, `X-Content-Type-Options`, and Permissions-Policy require a host or proxy that can set HTTP response headers.

## Limitations

- The browser UI rejects individual files over 100 MB and applies a device-memory-aware batch budget. Download or clear finished files before adding more.
- JPEG, PNG and WebP can retain minimal orientation data. The copy can preserve JFIF density, PNG pixel dimensions and TIFF resolution. Check intended print dimensions separately.
- Color profiles stay attached and trigger Review. For supported v4 RGB matrix display profiles with no recorded ID, the cleaner substitutes a generic display name. It leaves the color transforms, copyright and header intact. Other names, profile creation dates and device information may remain. Unsupported profiles, including split JPEG profiles, stay unchanged. If your workflow uses the profile name, keep the original.
- Classic TIFF supports up to 1,024 directories in total, including linked pages, SubIFDs and metadata directories. It also limits fields to 2,048 per directory and 131,072 overall, and image blocks to 262,144. Repeated or conflicting links, unsafe storage overlaps and out-of-range data stop the export. GeoTIFF spatial tags and recognized structured image descriptions are preserved with a warning.
- Accepting tracked text edits in a DOCX keeps inserted text and discards deleted text. Resolve moves, formatting and structural revisions in Word first. The setting for tracking future changes is preserved.
- For simple, embedded Word inline pictures, a secondary filename can become `Picture N`. The drawing name, alternative text and title stay in place. Review any revealing object names or descriptions in the editor. Keep descriptions useful for people who rely on them.
- When you choose to remove speaker notes from a PPTX, each cleared text box keeps one empty paragraph. Extra blank lines can make PowerPoint report that a slide still has notes. Notes pages, their layout and page numbers stay in the file. If macOS Quick Look cannot preview a deck, compare the original and copy in PowerPoint and inspect the notes pane.
- Spreadsheet readers can recalculate formulas or draw charts differently after the application name and version are removed. A formula can display values from a hidden sheet. Check the copy in the intended reader before sharing it.
- Speaker notes, hidden worksheets and OpenDocument change history can survive. Reviewer names stay by default. If you choose to replace names, supported ODF text revision authors become `Reviewer 1`, `Reviewer 2` and so on within the document. This can change the colors used to show edits in an editor or PDF export. Revision dates, links, explanations and deleted text stay with this option. Other reviewer names can remain.
- PDF annotations can change even without attachments. Free-text captions retain editable text, rich text and appearance streams by default. Review the caption and any text in the annotation editor. JPEG images in image objects and supported inline drawing instructions are processed directly or through one ASCII85 or ASCIIHex wrapper. The cleaner compares the drawing operations after rewriting inline images. Drawing streams over 16 MiB decoded, unsupported image encodings and uninspectable page instructions can remain and trigger Review. Inspect rendered pages, forms, visible annotations and embedded content separately.
- BigTIFF is not supported; save or export as classic TIFF first.
- AVIF, HEIC/HEIF, and MP4/MOV cleaning target known ISO-BMFF metadata structures this parser can identify.
- EPUB cleaning preserves required package fields by deriving a UUIDv8 from the cleaned, uncompressed package entries and resetting the modification time to 1970. The primary identifier and recognized NCX navigation IDs stay in sync. Matching copies can be linked by ID, so check them before sharing. Signed books, books with protected resources and multiple editions in one archive require separate handling. Keep the original for your library.
- OGG cleaning supports single-stream Vorbis and Opus files; multiplexed (e.g. video) and chained OGG streams are rejected. Encoder signatures embedded inside audio frames (such as LAME headers) are preserved.
- Embedded images inside Office, ODF, and EPUB packages are recursively cleaned. The app checks image extensions, common media folders and file signatures, including HEIC, HEIF and AVIF. Candidates over 32 MiB, unreadable images and unknown formats are preserved for review. A cleaning failure in a recognized, supported image stops the package download. Other embedded objects may escape inspection.
- Visual verification is limited to browser-renderable JPEG, PNG, WebP, AVIF, GIF, and cleaned SVG previews, and runs after cleaning when local memory headroom allows.
- SVG active content and external references are removed, which can change interactive or externally styled SVGs.
- SVG base64 data URIs holding supported raster images are decoded, recursively cleaned, and re-encoded. A failure cleaning a recognized raster stops the download. Other data URI content (CSS references, non-base64 payloads, nested SVG) is preserved and keeps the result in review.
- Unknown/private TIFF tags and uncommon or `ftyp`-less video variants may be preserved or rejected.
- Legacy binary Office files (`.doc`, `.xls`, `.ppt`) are not supported; save them as `.docx`, `.xlsx`, or `.pptx` first.
- This tool removes structural metadata; it does not detect steganographic content embedded in pixels or document bodies.

## License

MIT
