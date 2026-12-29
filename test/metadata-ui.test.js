import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { before, test } from 'node:test';
import { runInNewContext } from 'node:vm';
import { inflateRawSync } from 'node:zlib';

import {
    applyAnalysisFailure,
    applyProcessFailure,
    applyProcessSuccess,
    canDownloadFile,
    canProcessFile,
    flaggedWorkbook,
    clearFileCollection,
    documentChangeLabel,
    removeFileRecord,
    requiredDocumentChange,
    workbookDownloadApproval
} from '../web/js/file-lifecycle.js';
import { cleanedFilename, exportName, sanitizeZipEntryName, uniqueFilename } from '../web/js/download-names.js';
import {
    imageDimensionsFromBytes,
    retainedFileBytesForBudget,
    visualVerificationTransientBytesForBudget
} from '../web/js/memory-budget.js';
import {
    MODAL_LOADING_MESSAGE,
    MODAL_PROCESSING_MESSAGE,
    renderMetadataModalInto,
    resetMetadataModalElement
} from '../web/js/metadata-modal.js';
import {
    calcDownloadNote,
    calcOpeningNote,
    printPreviewNote,
    formulaDownloadWarnings,
    formulaReview,
    groupMetadataEntriesByCategory,
    metadataSummary
} from '../web/js/metadata-summary.js';
import { buildSampleExifSegment } from '../web/js/sample-jpeg.js';
import {
    budgetSkippedVisualProof,
    createVisualVerificationQueue,
    isBudgetSkippedVisualProof,
    isUnavailableVisualProof,
    unavailableVisualProof
} from '../web/js/visual-verification-queue.js';
import { friendlyFileError } from '../web/js/worker-errors.js';
import {
    beginFileMessage,
    createWorkerFileState,
    finishFileMessage,
    forgetFailedRequestData,
    handleWorkerControlMessage,
    shouldSkipFileMessage,
    storeFileData
} from '../web/js/worker-state.js';
import { createZip } from '../web/js/zip-download.js';
import { describeOptions, selectRemoval, selectedContent } from '../web/js/content-options.js';
import initWasm, {
    analyze_file,
    detect_file_type,
    process_file,
    process_file_with_approval,
    process_file_with_options,
    remove_metadata,
    validate_file
} from '../web/wasm/metadata_remover.js';

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

before(async () => {
    const wasmBytes = await readFile(new URL('../web/wasm/metadata_remover_bg.wasm', import.meta.url));
    await initWasm({ module_or_path: wasmBytes });
});

test('file rows name the fields without exposing their sensitive values', () => {
    const entries = [
        { category: 'EXIF', name: 'EXIF Data', value: '253 bytes' },
        { category: 'EXIF', name: 'Camera Model', value: 'SampleCam X1' },
        { category: 'EXIF', name: 'DateTime', value: '2024:01:01 12:00:00' },
        { category: 'EXIF', name: 'DateTimeOriginal', value: '2023:12:31 23:59:58' },
        { category: 'EXIF', name: 'Software', value: 'Browser sample file' },
        { category: 'Location', name: 'GPS / Location data', value: '37.774900, -122.419400' }
    ];

    assert.equal(
        metadataSummary(entries),
        'GPS location / camera model / timestamp / 1 more'
    );
    assert.equal(metadataSummary([
        { category: 'Tracked text edits', name: 'Tracked deletions in word/header1.xml', value: 'Reviewer' },
        { category: 'Embedded image metadata: EXIF', name: 'images/Private.jpg: GPS', value: '37.77' },
        { category: 'Review data', name: 'Reviewer', value: 'Private name' }
    ]), 'GPS location / tracked edits / comments/review data');
    assert.equal(metadataSummary([{ category: 'Attachment', name: 'Private.pdf' }]), 'attachments');
});

test('Office app properties are distinct from JPEG APP segments', () => {
    const entries = ['Core properties', 'Application', 'App properties'].map(name => ({
        category: 'Document properties', name
    }));
    assert.equal(metadataSummary(entries), 'document properties');
    assert.equal(metadataSummary([{ category: 'APP13', name: 'APP13 Segment' }]), 'JPEG app metadata');
    assert.equal(metadataSummary([{ category: 'Other', name: 'Apple' }]), 'other fields');
});

test('Excel reference warnings distinguish confirmed links from incomplete checks', () => {
    const record = (name, category = 'Limited verification') => ({
        file_type: 'xlsx', metadata_found: [{ category, name, value: 'Private data' }]
    });
    const linked = record('Hidden-sheet references');
    const partial = record('Formula check incomplete');
    const plain = record('Hidden worksheets');
    assert.equal(formulaReview(linked), linked.metadata_found[0]);
    assert.equal(formulaReview(partial), partial.metadata_found[0]);
    assert.equal(formulaReview(plain), undefined);
    assert.equal(formulaReview({ file_type: 'xlsx' }), undefined);
    assert.equal(formulaReview(record('Hidden-sheet references', 'Document properties')), undefined);
    assert.equal(formulaReview({ ...linked, file_type: 'ods' }), undefined);
    assert.deepEqual(formulaDownloadWarnings([{ originalMetadata: linked, verification: plain }, {}]), []);
    const notes = formulaDownloadWarnings([linked, plain, partial, linked].map(verification => ({ verification })));
    assert.equal(notes.length, 3);
    assert.match(notes[0], /2 workbooks.*hidden sheets/);
    assert.match(notes[1], /1 workbook.*could not be checked/);
    assert.match(notes[2], /LibreOffice.*Excel.*hidden data/);
    assert.doesNotMatch(notes.join(' '), /Private data/);
});

test('XLSX risk approval is per file and cannot substitute for checking the copy', () => {
    const requiredChange = 'acknowledgeHiddenSheetRisk';
    const verification = { file_type: 'xlsx', metadata_found: [
        { category: 'Limited verification', name: 'Hidden-sheet references', value: 'Review B4' }
    ] };
    const first = { type: 'xlsx', requiredChange, metadata: verification, status: 'pending' };
    const second = { ...first };
    assert.equal(requiredDocumentChange({ metadata: verification }), requiredChange);
    assert.equal(requiredDocumentChange({ metadata: verification, requiredChange: 'unknown' }), 'unknown');
    assert.equal(requiredDocumentChange({ metadata: { file_type: 'xlsx', metadata_found: [] } }), null);
    assert.match(documentChangeLabel(first), /Recipients can read any hidden sheets/);
    assert.equal(canProcessFile(first), false);
    first.approvedChange = requiredChange;
    assert.equal(canProcessFile(first), true);
    assert.equal(canProcessFile(second), false);
    assert.equal(canProcessFile({ ...first, type: 'ods' }), false);
    assert.equal(canProcessFile({ ...first, approvedChange: 'removeHiddenSheets' }), false);
    const deletion = { action: 'removeHiddenSheets', count: 1 };
    assert.equal(canProcessFile({ ...first, contentOptions: [deletion], removals: [deletion] }), false);
    const result = { verification, cleanedBuffer: new ArrayBuffer(8) };
    const ordinary = { ...second, requiredChange: null };
    for (const file of [second, ordinary]) {
        assert.throws(() => applyProcessSuccess(file, result, () => false), /No download/);
        assert.equal(file.cleanedData, undefined);
    }
    const missing = { file_type: 'xlsx', metadata_found: [] };
    assert.throws(() => applyProcessSuccess(first, { ...result, verification: missing }, () => false), /No download/);
    for (const change of [{ name: 'Formula check incomplete' }, { value: 'Review C7' }]) {
        const changed = { ...verification, metadata_found: [{ ...verification.metadata_found[0], ...change }] };
        const file = { ...first };
        assert.throws(() => applyProcessSuccess(file, { ...result, verification: changed }, () => false), /No download/);
        assert.equal(file.cleanedData, undefined);
    }
    applyProcessSuccess(first, result, () => false);
    assert.equal(first.status, 'warning');
    assert.equal(first.cleanedData.byteLength, 8);
});

test('inactive references still require a matching re-scan and a download warning', () => {
    const note = { category: 'Limited verification', name: 'Inactive hidden-sheet reference', value: 'Check B4' };
    const record = (...entries) => ({ file_type: 'xlsx', metadata_found: entries });
    const metadata = record(note);
    const action = 'acknowledgeHiddenSheetRisk';
    const file = { type: 'xlsx', status: 'pending', metadata, requiredChange: requiredDocumentChange({ metadata }) };
    assert.equal(file.requiredChange, null);
    assert.equal(documentChangeLabel(file), '');
    assert.equal(canProcessFile(file), true);
    const result = { cleanedBuffer: new ArrayBuffer(5), verification: metadata };
    const active = { ...note, name: 'Hidden-sheet references' };
    const unknown = { ...note, name: 'Formula check incomplete' };
    for (const mixed of [record(note, active), record(unknown, note)]) {
        assert.equal(requiredDocumentChange({ metadata: mixed }), action);
    }
    for (const verification of [record(), record({ ...note, value: 'Check C4' }), record(active), record(unknown)]) {
        assert.throws(() => applyProcessSuccess(file, { ...result, verification }, () => false), /No download/);
        assert.equal(file.cleanedData, undefined);
    }
    assert.throws(() => applyProcessSuccess({ ...file, approvedChange: action }, result, () => false), /No download/);
    applyProcessSuccess(file, result, () => false);
    assert.equal(file.status, 'warning');
    assert.match(formulaDownloadWarnings([file]).join(' '), /Hidden data remains in 1 workbook/);
    const notes = formulaDownloadWarnings([file, file, { verification: record(note, active) }]).join(' ');
    assert.match(notes, /Hidden data remains in 2 workbooks/);
    assert.match(notes, /1 workbook.*reference hidden sheets/);
    assert.doesNotMatch(notes, /Check B4/);
});

test('metadataSummary handles clean and generic metadata states', () => {
    assert.equal(metadataSummary([]), 'No supported fields detected');
    assert.equal(
        metadataSummary([{ category: 'XMP', name: 'XMP Data', value: '12 bytes' }]),
        'XMP data'
    );
    assert.equal(
        metadataSummary([
            { category: 'Content Credentials', name: 'JPEG APP11/JUMBF', value: '42 bytes' },
            { category: 'Embedded artwork', name: 'Attached picture', value: '128 bytes' },
            { category: 'EPUB metadata', name: 'identifier', value: 'urn:uuid:secret' }
        ]),
        'Content Credentials / embedded audio artwork / EPUB package metadata'
    );
    assert.equal(
        metadataSummary([
            { category: 'Audio metadata', name: 'APEv2 tag', value: '64 bytes; removed during MP3 cleaning' },
            { category: 'Embedded image metadata: XMP', name: 'OPS/images/cover.jpg: XMP Data', value: '95 bytes' }
        ]),
        'audio tail metadata / embedded image metadata'
    );
    assert.equal(
        metadataSummary([{ category: 'Limited verification', name: 'GeoTIFF location', value: 'Review map data' }]),
        'limited verification'
    );
    assert.equal(
        metadataSummary([{ category: 'Limited verification', name: 'Embedded package images', value: '1 packaged image preserved' }]),
        'limited verification'
    );
});

test('metadata grouping treats prototype-like categories as plain data', () => {
    const entries = [
        { category: '__proto__', name: 'polluted', value: 'no' },
        { category: 'constructor', name: 'ctor', value: 'no' },
        { category: 'EXIF', name: 'Camera Model', value: 'SampleCam X1' },
        { category: '__proto__', name: 'second', value: 'still data' }
    ];

    const grouped = groupMetadataEntriesByCategory(entries);

    assert.ok(grouped instanceof Map);
    assert.deepEqual([...grouped.keys()], ['__proto__', 'constructor', 'EXIF']);
    assert.deepEqual(
        grouped.get('__proto__').map((entry) => entry.name),
        ['polluted', 'second']
    );
    assert.equal(Object.getPrototypeOf({}).polluted, undefined);
});

test('sample EXIF segment decodes and cleans through the real WASM parser', () => {
    const sample = concatBytes([
        Uint8Array.of(0xff, 0xd8),
        buildSampleExifSegment(),
        Uint8Array.of(0xff, 0xd9)
    ]);

    assert.equal(detect_file_type(sample), 'jpeg');
    assert.doesNotThrow(() => validate_file(sample));

    const result = analyze_file(sample);
    const entries = result.metadata.metadata_found;
    assert.equal(result.fileType, 'jpeg');
    assert.equal(
        entries.find((entry) => entry.name === 'GPS / Location data')?.value,
        '37.774900, -122.419400'
    );
    assert.equal(
        entries.find((entry) => entry.name === 'Camera Model')?.value,
        'SampleCam X1'
    );
    assert.equal(
        entries.find((entry) => entry.name === 'DateTimeOriginal')?.value,
        '2023:12:31 23:59:58'
    );
    assert.equal(
        entries.find((entry) => entry.name === 'DateTime')?.value,
        '2024:01:01 12:00:00'
    );

    const processed = process_file(sample);
    assert.equal(processed.verification.metadata_found.length, 0);
    assert.equal(containsAscii(processed.cleaned, 'SampleCam X1'), false);
    assert.equal(containsAscii(processed.cleaned, '2023:12:31 23:59:58'), false);
    assert.equal(containsAscii(processed.cleaned, '2024:01:01 12:00:00'), false);
    assert.equal(containsAscii(processed.cleaned, '37.774900'), false);
});

test('WASM process path rejects malformed input before cleaning', () => {
    const malformedJpeg = Uint8Array.of(
        0xff, 0xd8, 0xff, 0xfe, 0x00, 0x08, 0x73, 0x65, 0x63, 0x72, 0x65, 0x74
    );

    assert.equal(detect_file_type(malformedJpeg), 'jpeg');
    assert.throws(
        () => process_file(malformedJpeg),
        (error) => {
            assert.equal(error.fileType, 'jpeg');
            assert.equal(error.error, 'JPEG missing EOI marker');
            return true;
        }
    );
});

test('SVG sanitizer handles unquoted attributes, script boundary payloads, and data URI review notes', () => {
    const activeSvg = asciiBytes('<svg xmlns="http://www.w3.org/2000/svg" onload=track()><script>const payload = "</script><image href=https://tracker.example/pixel.png onload=steal()></script>";</script><rect style=filter:url(https://tracker.example/filter.svg#x) width=10 height=10/></svg>');

    assert.equal(detect_file_type(activeSvg), 'svg');
    const analyzed = analyze_file(activeSvg);
    assert.equal(analyzed.fileType, 'svg');
    assert.ok(analyzed.metadata.metadata_found.some((entry) => entry.name === 'script/foreignObject elements'));
    assert.ok(analyzed.metadata.metadata_found.some((entry) => entry.name === 'removable attributes'));

    const processed = process_file(activeSvg);
    const cleanedText = textDecoder.decode(processed.cleaned);
    for (const removed of ['<script', '</script', 'tracker.example', 'onload', 'steal']) {
        assert.equal(cleanedText.includes(removed), false, `cleaned SVG still contains ${removed}`);
    }
    assert.equal(processed.verification.metadata_found.length, 0);

    const dataSvg = asciiBytes('<svg xmlns="http://www.w3.org/2000/svg"><image href="data:image/jpeg;base64,/9j/4AAQSkZJRg==" width="10" height="10"/></svg>');
    assert.throws(
        () => process_file(dataSvg),
        error => error.fileType === 'svg' && error.error.includes('embedded JPEG')
    );
    const opaqueSvg = asciiBytes('<svg xmlns="http://www.w3.org/2000/svg"><image href="data:image/jpeg;base64,QUJD" width="10" height="10"/></svg>');
    const dataProcessed = process_file(opaqueSvg);
    assert.ok(dataProcessed.verification.metadata_found.some((entry) => (
        entry.category === 'Limited verification'
        && entry.name === 'Embedded data URI content'
    )));
    assert.equal(textDecoder.decode(dataProcessed.cleaned).includes('data:image/jpeg'), true);
});

test('MP3, PDF, and DOCX clean through the real WASM process and verification path', () => {
    const mp3 = makeMp3WithId3v1();
    assert.equal(detect_file_type(mp3), 'mp3');
    assert.ok(analyze_file(mp3).metadata.metadata_found.some((entry) => entry.name === 'ID3v1 tag'));
    const cleanMp3 = process_file(mp3);
    assert.equal(cleanMp3.verification.metadata_found.length, 0);
    assert.equal(containsAscii(cleanMp3.cleaned, 'Secret Song'), false);

    const pdf = makePdfWithInfo();
    assert.equal(detect_file_type(pdf), 'pdf');
    assert.ok(analyze_file(pdf).metadata.metadata_found.some((entry) => entry.category === 'Info' && entry.name === 'Author'));
    const cleanPdf = process_file(pdf);
    assert.equal(cleanPdf.verification.metadata_found.length, 0);
    assert.equal(containsAscii(cleanPdf.cleaned, 'Alice Author'), false);

    const docx = makeDocxWithCoreProperties();
    assert.equal(detect_file_type(docx), 'docx');
    assert.ok(analyze_file(docx).metadata.metadata_found.some((entry) => entry.value.includes('Secret Author')));
    const cleanDocx = process_file(docx);
    assert.equal(cleanDocx.verification.metadata_found.length, 0);
    assert.equal(containsAscii(cleanDocx.cleaned, 'Secret Author'), false);
});

test('WASM requires the exact approval for each content change even without UI checks', () => {
    const pdf = makePdfWithInfo({ attachment: true });
    const docx = makeDocxWithCoreProperties('<w:del w:author="Alice"><w:r><w:delText>Gone</w:delText></w:r></w:del>');
    for (const [data, required, wrong] of [
        [pdf, 'removePdfAttachments', 'acceptWordRevisions'],
        [docx, 'acceptWordRevisions', 'removePdfAttachments']
    ]) {
        assert.equal(analyze_file(data).requiredChange, required);
        assert.throws(() => process_file(data), e => /requires approval/.test(e.error));
        assert.throws(() => remove_metadata(data), e => /requires approval/.test(String(e)));
        assert.throws(() => process_file_with_approval(data, wrong), e => /requires approval/.test(e.error));
        const copy = process_file_with_approval(data, required);
        assert.equal(analyze_file(copy.cleaned).requiredChange, undefined);
        assert.deepEqual(process_file(copy.cleaned).cleaned, copy.cleaned);
        assert.equal(containsAscii(copy.cleaned, 'Gone'), false);
        assert.equal(containsAscii(copy.cleaned, 'receipt.txt'), false);
    }
});

test('XLSX print review follows the source, including a saved zero after a text formula', () => {
    const observer = '<row r="15" ht="23" customHeight="1"><c r="D15"><f>2+3</f><v>0</v></c></row>';
    const input = makeWorkbook('Data!A1', { text: 'Private label', mode: 'auto', observer });
    const scan = analyze_file(input);
    assert.equal(scan.requiredChange, 'acknowledgeHiddenSheetRisk');
    assert.equal(scan.calcOnOpen, 'text');
    assert.equal(scan.calcAlsoZero, true);
    assert.equal(scan.calcLayout, 'rowHeights');
    assert.equal(scan.calcTextCell, undefined);
    const file = { ...scan, type: scan.fileType };
    assert.match(calcOpeningNote(file), /saved text and zeros.*even if both previews match/);
    assert.doesNotMatch(calcOpeningNote(file), /D15|B4|select|Private label/);
    assert.match(printPreviewNote(file), /row heights and page breaks.*Calc.*print previews/);
    assert.throws(() => process_file(input), e => /requires approval/.test(e.error));
    const out = process_file_with_approval(input, scan.requiredChange);
    file.verification = out.verification;
    const part = 'xl/worksheets/one.xml';
    assert.equal(zipText(out.cleaned, part), zipText(input, part));
    assert.doesNotMatch(zipText(out.cleaned, 'xl/workbook.xml'), /Microsoft|Private label/);
    const after = analyze_file(out.cleaned);
    assert.equal(after.requiredChange, scan.requiredChange);
    assert.equal(after.calcLayout, undefined);
    assert.equal(after.calcAlsoZero, undefined);
    assert.match(printPreviewNote(file), /print previews/);
    assert.match(calcOpeningNote(file), /saved text and zeros/);
});

test('a print notice is advisory and describes charts and layout without echoing workbook content', () => {
    const observer = '<row r="15" ht="26" customHeight="true"><c r="D15"><v>34</v></c></row>';
    const input = makeWorkbook('0', { singleSheet: true, mode: 'auto', observer });
    const scan = analyze_file(input);
    assert.equal(scan.calcLayout, 'rowHeights');
    assert.equal(scan.calcOnOpen, undefined);
    assert.equal(scan.requiredChange, undefined);
    const { cleaned, verification } = process_file(input);
    const file = { ...scan, type: 'xlsx', verification };
    assert.equal(calcDownloadNote([file]), '');
    assert.deepEqual(formulaDownloadWarnings([file]), []);
    assert.deepEqual(process_file(cleaned).cleaned, cleaned);
    const wellFormed = printPreviewNote({ ...file, chartMayChange: true });
    assert.match(wellFormed, /row heights.*chart colors or labels.*hidden rows or columns.*blank.*data remains/);
    assert.equal(wellFormed.match(/print previews/g).length, 1);
    assert.equal(printPreviewNote({ ...file, type: 'ods' }), '');
    assert.equal(printPreviewNote({ type: 'xlsx', chartMayChange: 'Private', calcLayout: 1 }), '');
    assert.equal(printPreviewNote({ ...file, calcLayout: false }), '');
    for (const application of ['LibreOffice', 'Private application']) {
        const other = makeWorkbook('0', { singleSheet: true, mode: 'auto', observer, application });
        assert.equal(analyze_file(other).calcLayout, undefined);
    }
});

test('chart risks require approval on the original and the copy, even with every sheet visible', () => {
    const observer = '<row r="5" hidden="1"><c r="B5" t="inlineStr"><is><t>Private label</t></is></c></row>';
    const make = chartSource => makeWorkbook('2+3', { chartSource, observer, singleSheet: true, details: true });
    const clear = make('Summary!B2');
    assert.equal(analyze_file(clear).requiredChange, undefined);
    assert.equal(flaggedWorkbook(process_file(clear)), false);
    const action = 'acknowledgeHiddenSheetRisk';
    const version = { action: 'removeWorkbookVersion', count: 1 };
    const checked = [];
    for (const reference of ['Summary!$B$5', 'UnresolvedName']) {
        const input = make(reference);
        const bytes = input.slice();
        const scan = analyze_file(input);
        const warning = formulaReview(scan.metadata);
        assert.equal(warning.name, 'Chart data needs review');
        assert.match(warning.value, reference.includes('!') ? /hidden rows or columns/ : /could not be checked/);
        assert.doesNotMatch(JSON.stringify(warning), /Summary|B5|Private|Unresolved/);
        assert.equal(scan.requiredChange, action);
        assert.equal(requiredDocumentChange({ metadata: scan.metadata }), action);
        const file = { ...scan, type: 'xlsx', status: 'pending', originalMetadata: scan.metadata,
            contentOptions: describeOptions('xlsx', scan.contentOptions), approvedChange: null, removals: [] };
        assert.match(documentChangeLabel(file), /Allow this copy.*Chart labels/);
        const advice = printPreviewNote({ ...file, chartMayChange: true });
        assert.match(advice, /change color or appear blank.*print previews/);
        assert.doesNotMatch(advice, /hidden rows|Private|Summary/);
        selectRemoval(file, version.action, true);
        assert.equal(canProcessFile(file), false);
        const refused = e => /requires approval/.test(e.error);
        assert.throws(() => process_file(input), refused);
        assert.throws(() => process_file_with_options(input, '', [version]), refused);
        file.approvedChange = action;
        assert.equal(canProcessFile(file), true);
        const { cleaned, verification, appliedRemovals } = process_file_with_options(input, action, [version]);
        assert.deepEqual(input, bytes);
        assert.deepEqual(formulaReview(verification), warning);
        assert.throws(() => process_file(cleaned), refused);
        assert.deepEqual(process_file_with_approval(cleaned, action).cleaned, cleaned);
        for (const part of ['xl/worksheets/one.xml', 'xl/charts/c.xml']) {
            assert.equal(zipText(cleaned, part), zipText(input, part));
        }
        assert.equal(zipText(cleaned, 'docProps/app.xml'), undefined);
        assert.doesNotMatch(zipText(cleaned, 'xl/workbook.xml'), /PrivateBuild/);
        applyProcessSuccess(file, { cleanedBuffer: cleaned.buffer, verification, appliedRemovals }, () => false);
        assert.ok(flaggedWorkbook(file) && canDownloadFile(file));
        file.approvedChange = null;
        assert.equal(workbookDownloadApproval(file), 'held');
        assert.equal(canDownloadFile(file), false);
        file.approvedChange = action;
        assert.equal(canDownloadFile(file), true);
        assert.equal(canDownloadFile({ ...file, verification: process_file(clear).verification }), false);
        checked.push(file);
    }
    const notes = formulaDownloadWarnings(checked).join(' ');
    assert.match(notes, /Charts in 2 workbooks.*hidden names or values.*printed pages/);
    assert.doesNotMatch(notes, /Summary|B5|Private|Unresolved/);
});

test('a chart warning takes priority over an inactive IF and coexists with other held files', () => {
    const observer = '<row r="5" hidden="true"><c r="B5"><v>91</v></c></row>';
    const input = makeWorkbook('IF(1=2,Data!B1,0)', { observer, chartSource: 'Summary!B5' });
    const { metadata, requiredChange } = analyze_file(input);
    assert.ok(metadata.metadata_found.some(e => e.name === 'Inactive hidden-sheet reference'));
    assert.equal(formulaReview(metadata).name, 'Chart data needs review');
    assert.equal(requiredChange, 'acknowledgeHiddenSheetRisk');
    const copy = process_file_with_approval(input, requiredChange);
    const other = process_file_with_approval(makeWorkbook('Data!B1'), requiredChange);
    const notes = formulaDownloadWarnings([copy, other]).join(' ');
    assert.match(notes, /Charts in 1 workbook /);
    assert.match(notes, /1 workbook reference hidden sheets/);
    assert.throws(() => process_file_with_options(input, requiredChange, [{ action: 'removeHiddenSheets', count: 1 }]));
});

test('a bounded row check warns without claiming a shift or adding a hold', () => {
    const observer = '<row r="5" ht="34" customHeight="1"><c r="A5"><v>34</v></c></row>' + '<row/>'.repeat(100_001);
    const input = makeWorkbook('0', { singleSheet: true, mode: 'auto', observer });
    const scan = analyze_file(input);
    assert.equal(scan.calcLayout, 'incomplete');
    assert.equal(scan.requiredChange, undefined);
    assert.match(printPreviewNote({ ...scan, type: 'xlsx' }), /could not be checked.*page breaks.*Calc/i);
    assert.equal(printPreviewNote({ type: 'xlsx', calcLayout: 'Private application' }), '');
    const out = process_file(input);
    const part = 'xl/worksheets/one.xml';
    assert.equal(zipText(out.cleaned, part), zipText(input, part));
    assert.equal(analyze_file(out.cleaned).calcLayout, undefined);
});

test('Calc opening notices survive processing without changing approval, verification or the saved cells', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const reviewed = [];
    for (const [expr, settings, reason, message, required] of [
        ['A1+1', { mode: 'auto' }, 'zero', /application name from document properties.*saved zeros/, undefined],
        ['Data!A1', { mode: 'auto', text: 'Sensitive display' }, 'text', /saved text/, action],
        ['Data!A1', { missing: true }, 'manual', /manual mode/, action]
    ]) {
        const input = makeWorkbook(expr, { ...settings, application: 'Microsoft Excel / Private Editor' });
        const scan = analyze_file(input);
        assert.equal(scan.calcOnOpen, reason);
        assert.equal(scan.requiredChange, required);
        const file = { ...scan, type: scan.fileType, status: 'pending' };
        assert.equal(canProcessFile(file), !required);
        assert.match(calcOpeningNote(file), message);
        assert.equal(calcDownloadNote([file]), '');
        if (required) {
            assert.throws(() => process_file(input), e => /requires approval/.test(e.error));
            file.approvedChange = action;
        }
        const { cleaned, verification } = required ? process_file_with_approval(input, action) : process_file(input);
        applyProcessSuccess(file, { cleanedBuffer: cleaned.buffer, verification }, () => false);
        assert.equal(analyze_file(cleaned).calcOnOpen, undefined);
        assert.equal(analyze_file(cleaned).requiredChange, required);
        assert.deepEqual(verification, analyze_file(cleaned).metadata);
        assert.equal(zipText(cleaned, 'docProps/app.xml'), undefined);
        for (const part of ['xl/workbook.xml', 'xl/worksheets/one.xml', 'xl/worksheets/two.xml']) {
            assert.equal(zipText(cleaned, part), zipText(input, part));
        }
        assert.match(calcOpeningNote(file), message);
        assert.doesNotMatch(calcOpeningNote(file), /Sensitive|Editor|Data!|Hidden example/);
        assert.match(calcDownloadNote([file]), /1 workbook on first open/);
        reviewed.push(file);
    }
    assert.match(calcDownloadNote(reviewed), /3 workbooks on first open/);
    assert.doesNotMatch(calcDownloadNote(reviewed), /Sensitive|Editor|Data!|Hidden example/);
    for (const invalid of [{ type: 'pdf' }, { calcOnOpen: 'untrusted' }, { calcOnOpen: undefined }]) {
        const file = { ...reviewed[0], ...invalid };
        assert.equal(calcOpeningNote(file), '');
        assert.equal(calcDownloadNote([file]), '');
    }
});

test('a displayed zero from a blank keeps the hidden-sheet hold and explains the calculation risk', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const copies = [];
    for (const mode of ['auto', 'manual']) {
        const input = makeWorkbook("'Data'!$A$1", { mode, blank: true });
        const scan = analyze_file(input);
        assert.equal(scan.requiredChange, action);
        assert.equal(scan.calcOnOpen, mode === 'auto' ? 'blank' : 'manualBlank');
        assert.throws(() => process_file(input), e => /requires approval/.test(e.error));
        const file = { ...scan, type: 'xlsx' };
        const note = calcOpeningNote(file);
        assert.match(note, /empty cell.*0 in both files/);
        assert.match(note, /ISNUMBER/);
        assert.equal(note.includes('manual mode'), mode === 'manual');
        assert.doesNotMatch(note, /Microsoft Excel|Data|\$A\$1|Private author/);
        assert.equal(calcDownloadNote([file]), '');
        const { cleaned, verification } = process_file_with_approval(input, action);
        const result = { cleanedBuffer: cleaned.buffer, verification };
        assert.throws(() => applyProcessSuccess(file, result, () => false), /workbook review/);
        file.approvedChange = action;
        applyProcessSuccess(file, result, () => false);
        assert.equal(calcOpeningNote(file), note);
        assert.match(calcDownloadNote([file]), /displayed zero/);
        assert.equal(analyze_file(cleaned).calcOnOpen, undefined);
        assert.equal(analyze_file(cleaned).requiredChange, action);
        assert.equal(zipText(cleaned, 'docProps/app.xml'), undefined);
        assert.equal(zipText(cleaned, 'docProps/core.xml'), undefined);
        for (const part of ['xl/workbook.xml', 'xl/worksheets/one.xml', 'xl/worksheets/two.xml']) {
            assert.equal(zipText(cleaned, part), zipText(input, part));
        }
        copies.push(file);
    }
    assert.match(calcDownloadNote(copies), /2 workbooks.*displayed zero/);
    const pending = analyze_file(makeWorkbook('Data!A1', { blank: true, missing: true }));
    assert.equal(pending.calcOnOpen, 'manual');
    assert.match(calcOpeningNote({ ...pending, type: 'xlsx' }), /temporary/);
    assert.equal(analyze_file(makeWorkbook('SUM(Data!A1)', { blank: true })).calcOnOpen, undefined);
});

test('manual text gives a selected-cell check only for a matching result in a simple workbook', () => {
    for (const [expression, saved] of [['$B$2', 'Visible text'], ['IF(2=2,"STABLE",$B$1)', 'STABLE']]) {
        const input = makeWorkbook(expression, { text: saved, singleSheet: true });
        const scan = analyze_file(input);
        assert.equal(scan.calcOnOpen, 'manual');
        assert.equal(scan.calcTextCell, 'B4');
        assert.equal(scan.requiredChange, undefined);
        const file = { ...scan, type: 'xlsx' };
        const note = calcOpeningNote(file);
        assert.match(note, /manual mode.*choosing No.*0 instead of saved text/);
        assert.match(note, /select B4 and choose Data → Calculate → Recalculate/);
        assert.doesNotMatch(note, /Visible text|STABLE|Private author|Microsoft Excel|Summary|\$B\$|IF\(/);
        const { cleaned, verification } = process_file(input);
        applyProcessSuccess(file, { cleanedBuffer: cleaned.buffer, verification }, () => false);
        assert.equal(calcOpeningNote(file), note);
        assert.doesNotMatch(calcDownloadNote([file]), /B4|STABLE|Visible text/);
        const next = analyze_file(cleaned);
        assert.equal(next.calcOnOpen, undefined);
        assert.equal(next.calcTextCell, undefined);
        assert.equal(zipText(cleaned, 'docProps/app.xml'), undefined);
        assert.equal(zipText(cleaned, 'docProps/core.xml'), undefined);
        for (const part of ['xl/workbook.xml', 'xl/worksheets/one.xml']) {
            assert.equal(zipText(input, part), zipText(cleaned, part));
        }
        const stale = analyze_file(makeWorkbook(expression, { text: 'OLDER', singleSheet: true }));
        assert.equal(stale.calcOnOpen, 'manual');
        assert.equal(stale.calcTextCell, undefined);
    }
});

test('no cell instruction leaks into a hidden-sheet review, general notice or malformed address', () => {
    const scan = analyze_file(makeWorkbook('Data!A1', { text: 'Hidden example' }));
    assert.equal(scan.requiredChange, 'acknowledgeHiddenSheetRisk');
    assert.equal(scan.calcTextCell, undefined);
    const file = { type: 'xlsx', calcOnOpen: 'manual', calcTextCell: 'XFD1048576' };
    assert.match(calcOpeningNote(file), /select XFD1048576/);
    for (const override of [
        { metadata: scan.metadata }, { verification: scan.metadata }, { requiredChange: scan.requiredChange },
        { calcOnOpen: 'zero' }, { type: 'pdf' },
        ...['XFE1', 'AAA1048577', 'ZZZ2', 'a2', 'A0', 'A01', 'B4!', 'A1\nPrivate', 'Data!A1', ['B4']].map(calcTextCell => ({ calcTextCell }))
    ]) assert.doesNotMatch(calcOpeningNote({ ...file, ...override }), /select |Private|Data!/);
});

test('a missing or unrelated producer, fixed zero or automatic text literal needs no opening notice', () => {
    for (const data of [
        makeWorkbook('A1+1', { application: 'Example Writer' }),
        makeWorkbook('A1+1', { linked: false }),
        makeWorkbook('IF(1=2,Data!A1,0)'),
        makeWorkbook('"constant"', { mode: 'auto', text: 'constant' }),
        makeDocxWithCoreProperties()
    ]) assert.equal(analyze_file(data).calcOnOpen, undefined);
});

test('matching text stays under hidden-sheet review and manual results retain the opening notice', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const text = 'Hidden example';
    for (const mode of ['auto', 'manual']) {
        const input = makeWorkbook('Data!A1', { mode, text });
        const scan = analyze_file(input);
        assert.equal(scan.requiredChange, action);
        assert.equal(scan.calcOnOpen, mode === 'manual' ? 'manual' : undefined);
        assert.throws(() => process_file(input), e => /requires approval/.test(e.error));
        const { cleaned, verification } = process_file_with_approval(input, action);
        const file = { ...scan, type: 'xlsx', approvedChange: action };
        applyProcessSuccess(file, { cleanedBuffer: cleaned.buffer, verification }, () => false);
        assert.equal(analyze_file(cleaned).requiredChange, action);
        assert.equal(analyze_file(cleaned).calcOnOpen, undefined);
        if (mode === 'manual') {
            assert.match(calcOpeningNote(file), /zero in place of saved text/);
            assert.match(calcDownloadNote([file]), /1 workbook on first open/);
        } else {
            assert.equal(calcOpeningNote(file), '');
            assert.equal(calcDownloadNote([file]), '');
        }
        assert.doesNotMatch(calcOpeningNote(file), /Hidden example|Data!A1/);
    }
    assert.equal(analyze_file(makeWorkbook('"constant"', { text: 'constant' })).calcOnOpen, 'manual');
});

test('WASM preserves Calc address syntax without copying application properties or changing the result cache', () => {
    const names = '<definedNames><definedName name="Local" localSheetId="0">Summary!$A$1</definedName></definedNames>';
    for (const expression of ['INDIRECT("Summary.A1")', 'INDIRECT("Summary.Local")',
        'SUM(INDIRECT("Summary.B5:B5"))', 'SUM(INDIRECT("Summary.B5"))']) {
        const input = makeWorkbook(expression, { names });
        const copy = process_file(input);
        assert.equal(analyze_file(input).requiredChange, undefined);
        assert.equal(analyze_file(copy.cleaned).requiredChange, undefined);
        assert.equal(zipText(copy.cleaned, 'docProps/app.xml'), undefined);
        assert.equal(zipText(copy.cleaned, 'docProps/core.xml'), undefined);
        assert.equal(zipText(copy.cleaned, 'xl/worksheets/one.xml'), zipText(input, 'xl/worksheets/one.xml'));
        const book = zipText(copy.cleaned, 'xl/workbook.xml');
        assert.match(book, /<loext:extCalcPr stringRefSyntax="ExcelA1"\/>/);
        assert.equal(book.replace(/<extLst>.*<\/extLst>/, ''), zipText(input, 'xl/workbook.xml'));
        assert.deepEqual(process_file(copy.cleaned).cleaned, copy.cleaned);
        const other = makeWorkbook(expression, { names, application: 'Microsoft Excel Compatible / Example Editor 3' });
        assert.deepEqual(process_file(other).cleaned, copy.cleaned);
    }
    for (const input of [makeWorkbook('"INDIRECT(""Summary.A1"")"'), makeWorkbook('1+1'),
        makeWorkbook('INDIRECT("Summary.A1")', { application: 'Other writer' }),
        makeWorkbook('INDIRECT("Summary.A1")', { linked: false })]) {
        assert.equal(zipText(process_file(input).cleaned, 'xl/workbook.xml'), zipText(input, 'xl/workbook.xml'));
    }
});

test('WASM holds linked and unchecked XLSX copies, keeps formulas and strips the producer', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const requiresApproval = e => /requires approval/.test(e.error ?? String(e));
    for (const expression of ['Data!A1', 'INDIRECT(A1)', 'IFERROR(INDIRECT("Data.A1"),"PUBLIC")',
        'IF(1=1,Data!A1,0)', 'IF(1=2,Data!A1,7)', 'IF(Data!A1="","","PUBLIC")']) {
        const data = makeWorkbook(expression);
        const saved = data.slice();
        assert.equal(analyze_file(data).requiredChange, action);
        assert.throws(() => process_file(data), requiresApproval);
        assert.throws(() => remove_metadata(data), requiresApproval);
        assert.throws(() => process_file_with_approval(data, 'removeHiddenSheets'), requiresApproval);
        assert.throws(() => process_file_with_options(data, '', []), requiresApproval);
        const deletion = [{ action: 'removeHiddenSheets', count: 1 }];
        assert.throws(() => process_file_with_options(data, '', deletion));
        assert.throws(() => process_file_with_options(data, action, deletion));
        const copy = process_file_with_approval(data, action);
        assert.deepEqual(data, saved);
        assert.equal(containsAscii(copy.cleaned, 'Microsoft Excel'), false);
        assert.equal(containsAscii(copy.cleaned, 'Private author'), false);
        assert.equal(containsAscii(copy.cleaned, '<f>' + expression + '</f><v>0</v>'), true);
        assert.equal(containsAscii(copy.cleaned, 'Hidden example'), true);
        const book = zipText(copy.cleaned, 'xl/workbook.xml');
        assert.ok(book.includes('state="veryHidden"'));
        assert.ok(book.includes('<calcPr calcMode="manual"/>'));
        assert.equal(book.includes('stringRefSyntax="ExcelA1"'), expression.includes('INDIRECT'));
        assert.ok(formulaReview(copy.verification));
        assert.equal(analyze_file(copy.cleaned).requiredChange, action);
        assert.throws(() => process_file(copy.cleaned), requiresApproval);
        assert.deepEqual(process_file_with_options(copy.cleaned, action, []).cleaned, copy.cleaned);
    }
    const local = makeWorkbook('A1+1');
    assert.equal(analyze_file(local).requiredChange, undefined);
    assert.equal(formulaReview(process_file(local).verification), undefined);
});

test('a visible formula can trigger a hidden value downstream without changing the workbook', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const observer = '<row r="5"><c r="B5"><f>IF(ISTEXT(B4),Data!B1,0)</f><v>0</v></c></row>';
    for (const formula of ['B2', 'IF(2=2,"STABLE",$B$1)']) {
        const data = makeWorkbook(formula, { text: 'STABLE', observer });
        const scan = analyze_file(data);
        const warning = formulaReview(scan.metadata);
        assert.equal(warning.name, 'Hidden-sheet references');
        assert.match(warning.value, /B5 on visible sheet 1.*Recalculating B4 can update B5/);
        assert.doesNotMatch(warning.value, /STABLE|ISTEXT|Data|91|B1|B2|Summary/);
        assert.equal(scan.requiredChange, action);
        assert.equal(scan.calcTextCell, undefined);
        assert.ok(scan.contentOptions.find(s => s.action === 'removeHiddenSheets').blocked);
        const file = { ...scan, status: 'pending', type: 'xlsx', originalMetadata: scan.metadata };
        assert.doesNotMatch(calcOpeningNote(file), /select|choose|B4|B5/);
        assert.equal(canProcessFile(file), false);
        for (const attempt of [
            () => remove_metadata(data),
            () => process_file(data),
            () => process_file_with_approval(data, 'removeHiddenSheets'),
            () => process_file_with_options(data, '', []),
            () => process_file_with_options(data, action, [{ action: 'removeHiddenSheets', count: 1 }])
        ]) assert.throws(attempt);
        const { cleaned, verification } = process_file_with_approval(data, action);
        assert.deepEqual(formulaReview(verification), warning);
        assert.equal(analyze_file(cleaned).requiredChange, action);
        assert.throws(() => process_file(cleaned), e => /requires approval/.test(e.error));
        for (const part of ['xl/worksheets/one.xml', 'xl/worksheets/two.xml', 'xl/workbook.xml']) {
            assert.equal(zipText(cleaned, part), zipText(data, part));
        }
        assert.equal(zipText(cleaned, 'docProps/app.xml'), undefined);
        assert.equal(zipText(cleaned, 'docProps/core.xml'), undefined);
        assert.match(zipText(cleaned, 'xl/worksheets/two.xml'), /<v>91<\/v>/);
        file.approvedChange = action;
        const result = { cleanedBuffer: cleaned.buffer, verification };
        applyProcessSuccess(file, result, () => false);
        assert.ok(canDownloadFile(file));
        assert.ok(flaggedWorkbook(file));
        const prompt = formulaDownloadWarnings([file]).join(' ');
        assert.match(prompt, /Recalculating one cell can update others/);
        assert.doesNotMatch(prompt, /B4|B5|STABLE|ISTEXT|Data!|91/);
        const changed = { ...warning, value: warning.value.replace('B4', 'C4') };
        const inconsistent = { ...verification, metadata_found: [changed] };
        for (const stale of [
            { verification: inconsistent }, { originalMetadata: inconsistent }, { verification: null },
            { originalMetadata: null }, { approvedChange: null }, { requiredChange: null },
            { approvedChange: 'acceptWordRevisions' }, { cleanedData: null }, { type: 'ods' }
        ]) assert.equal(canDownloadFile({ ...file, ...stale }), false);
    }
});

test('matching text never releases a hidden value, an empty-text test or its dependents', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const peer = '<row r="5"><c r="C5"><f>ISNUMBER(B4)</f><v>0</v></c></row>';
    for (const [formula, text, warning, matches] of [
        ['Data!A1', 'Hidden example', /display a hidden cell’s value/, true],
        ["'Data'!$A$1", '0', /display a hidden cell’s value/, false],
        ['IF(Data!A1="","","Private label")', 'Private label', /a label to reveal whether a hidden cell equals empty text/, true],
        ['IF(Data!A1&lt;&gt;"","Private label","")', 'Private label', /a label to reveal whether a hidden cell equals empty text/, false]
    ]) {
        for (const observer of ['', peer]) {
            const input = makeWorkbook(formula, { mode: 'auto', text, observer, blank: text === '0' });
            const before = input.slice();
            const scan = analyze_file(input);
            assert.equal(scan.requiredChange, action);
            // First-open advice and permission to share answer different questions.
            const opening = observer || !matches ? 'text' : undefined;
            assert.equal(scan.calcOnOpen, opening, formula);
            assert.equal(scan.calcTextCell, undefined);
            const note = formulaReview(scan.metadata);
            assert.equal(note.name, 'Hidden-sheet references');
            assert.match(note.value, /B4 on visible sheet 1/);
            assert.match(note.value, warning);
            assert.equal(note.value.includes('C5 refers to this result'), Boolean(observer));
            assert.doesNotMatch(note.value, /Private label|Hidden example|Data!|A1|ISNUMBER|Microsoft/);
            const file = { ...scan, type: 'xlsx', status: 'pending', originalMetadata: scan.metadata };
            assert.equal(canProcessFile(file), false);
            if (opening) assert.match(calcOpeningNote(file), /both previews match/);
            else assert.equal(calcOpeningNote(file), '');
            assert.throws(() => process_file(input), e => /requires approval/.test(e.error));
            const { cleaned, verification } = process_file_with_approval(input, action);
            assert.deepEqual(input, before);
            assert.deepEqual(formulaReview(verification), note);
            for (const part of ['xl/worksheets/one.xml', 'xl/worksheets/two.xml', 'xl/workbook.xml']) {
                assert.equal(zipText(cleaned, part), zipText(input, part));
            }
            for (const part of ['docProps/core.xml', 'docProps/app.xml']) assert.equal(zipText(cleaned, part), undefined);
            assert.throws(() => process_file(cleaned), e => /requires approval/.test(e.error));
        }
    }
});

test('a download grant can be withdrawn and restored only for the verified workbook', () => {
    const copies = [];
    for (const expression of ['Data!A1', 'INDIRECT(A2)']) {
        const input = makeWorkbook(expression, { mode: 'auto', text: 'Private label' });
        const scan = analyze_file(input);
        const file = { ...scan, type: 'xlsx', status: 'pending', originalMetadata: scan.metadata };
        assert.equal(workbookDownloadApproval(file), null);
        file.approvedChange = file.requiredChange;
        assert.equal(workbookDownloadApproval(file), null);
        const { cleaned, verification } = process_file_with_approval(input, file.approvedChange);
        applyProcessSuccess(file, { cleanedBuffer: cleaned.buffer, verification }, () => false);
        assert.equal(workbookDownloadApproval(file), 'allowed');
        assert.equal(canDownloadFile(file), true);
        for (const status of ['pending', 'processing', 'done', 'error']) {
            assert.equal(workbookDownloadApproval({ ...file, status }), null);
            assert.equal(canDownloadFile({ ...file, status }), false);
        }
        const bytes = file.cleanedData.slice();
        file.approvedChange = null;
        assert.equal(workbookDownloadApproval(file), 'held');
        assert.equal(canDownloadFile(file), false);
        assert.equal(canProcessFile(file), false);
        assert.equal(flaggedWorkbook(file), true);
        const inconsistent = { ...verification, metadata_found: [{ ...formulaReview(verification), value: 'different' }] };
        for (const invalid of [
            { originalMetadata: null }, { verification: null }, { type: 'ods' },
            { originalMetadata: inconsistent }, { verification: inconsistent }, { cleanedData: new Uint8Array() },
            { approvedChange: undefined }, { approvedChange: 'removeHiddenSheets' }, { requiredChange: null }
        ]) {
            const stale = { ...file, ...invalid };
            assert.equal(workbookDownloadApproval(stale), null);
            assert.equal(canDownloadFile(stale), false);
        }
        file.approvedChange = file.requiredChange;
        assert.equal(workbookDownloadApproval(file), 'allowed');
        assert.equal(canDownloadFile(file), true);
        assert.deepEqual(file.cleanedData, bytes);
        copies.push(file);
    }
    copies[0].approvedChange = null;
    assert.deepEqual(copies.filter(canDownloadFile), [copies[1]]);
    assert.match(formulaDownloadWarnings(copies).join(' '), /both previews look identical/);
    assert.doesNotMatch(formulaDownloadWarnings(copies).join(' '), /Data!|Private label|B4|A1/);
    assert.match(calcDownloadNote(copies), /private data on hold/);
});

test('the ZIP exclusion follows hidden sheets and incomplete checks in copies, including inactive links', () => {
    for (const expr of ['IF(1=2,Data!A1,0)', 'A1+1', 'INDIRECT(B1)', 'Data!A1']) {
        const input = makeWorkbook(expr);
        const scan = analyze_file(input);
        const { verification } = process_file_with_approval(input, scan.requiredChange ?? '');
        assert.ok(flaggedWorkbook({ verification }));
    }
    const originalMetadata = analyze_file(makeWorkbook('A1+1')).metadata;
    const verification = process_file(makeWorkbook('A1+1', { singleSheet: true })).verification;
    assert.equal(flaggedWorkbook({ originalMetadata, verification }), false);
    assert.equal(flaggedWorkbook({ verification: { ...originalMetadata, file_type: 'docx' } }), false);
    assert.equal(flaggedWorkbook({}), false);
});

test('WASM skips approval only for fixed IF results and keeps the workbook intact', () => {
    for (const expression of ['IF(1=2,Data!A1,0)', 'IF(9=9,0,Data!$A$1)']) {
        const bytes = makeWorkbook(expression);
        const { metadata, requiredChange, contentOptions } = analyze_file(bytes);
        assert.equal(requiredChange, undefined);
        assert.equal(requiredDocumentChange({ metadata }), null);
        assert.ok(contentOptions.find(item => item.action === 'removeHiddenSheets').blocked);
        const copy = process_file(bytes);
        assert.deepEqual(remove_metadata(bytes), copy.cleaned);
        assert.deepEqual(process_file(copy.cleaned).cleaned, copy.cleaned);
        assert.equal(formulaReview(metadata).name, 'Inactive hidden-sheet reference');
        assert.deepEqual(formulaReview(metadata), formulaReview(copy.verification));
        for (const value of ['Private author', 'Microsoft Excel']) assert.equal(containsAscii(copy.cleaned, value), false);
        for (const value of [expression, 'Hidden example', 'veryHidden', 'calcMode="manual"', '<v>0</v>']) {
            assert.equal(containsAscii(copy.cleaned, value), true);
        }
        const deletion = [{ action: 'removeHiddenSheets', count: 1 }];
        assert.throws(() => process_file_with_options(bytes, '', deletion));
    }
});

test('structural Word changes cannot be accepted as simple text edits', () => {
    const doc = makeDocxWithCoreProperties('<w:pPr><w:rPr><w:del w:id="6"/></w:rPr></w:pPr>');
    const explain = e => e.fileType === 'docx' && /Resolve .* in Word/.test(e.error);
    assert.throws(() => analyze_file(doc), explain);
    assert.throws(() => process_file_with_approval(doc, 'acceptWordRevisions'), explain);
});

test('metadata modal renders lifecycle states before empty or cleaned fallbacks', () => {
    const { modalBody, calls, renderers } = modalHarness();

    renderMetadataModalInto({
        id: 'loading-file',
        status: 'loading',
        metadata: emptyMetadataForTest('svg')
    }, modalBody, renderers);
    assert.equal(modalBody.dataset.fileId, 'loading-file');
    assert.equal(modalBody.textContent, MODAL_LOADING_MESSAGE);
    assert.deepEqual(calls.splice(0), ['pending']);
    assert.doesNotMatch(modalBody.textContent, /No removable metadata/);

    renderMetadataModalInto({
        id: 'processing-file',
        status: 'processing',
        cleanedData: Uint8Array.of(1, 2, 3),
        metadata: emptyMetadataForTest('svg')
    }, modalBody, renderers);
    assert.equal(modalBody.dataset.fileId, 'processing-file');
    assert.equal(modalBody.textContent, MODAL_PROCESSING_MESSAGE);
    assert.deepEqual(calls.splice(0), ['pending']);
    assert.doesNotMatch(modalBody.textContent, /Cleaned details/);

    renderMetadataModalInto({
        id: 'pending-empty-file',
        status: 'pending',
        metadata: emptyMetadataForTest('svg')
    }, modalBody, renderers);
    assert.equal(modalBody.textContent, 'No supported fields detected. Other identifying information may remain.');
    assert.deepEqual(calls.splice(0), ['no-metadata']);

    renderMetadataModalInto({
        id: 'cleaned-file',
        status: 'done',
        cleanedData: Uint8Array.of(1),
        metadata: emptyMetadataForTest('jpeg')
    }, modalBody, renderers);
    assert.equal(modalBody.textContent, 'Cleaned details');
    assert.deepEqual(calls.splice(0), ['cleaned']);
});

test('document approval is specific to one change on one pending file', () => {
    const pdf = { type: 'pdf', status: 'pending', requiredChange: 'removePdfAttachments' };
    const otherPdf = { ...pdf };
    const doc = { type: 'docx', status: 'pending', requiredChange: 'acceptWordRevisions' };
    assert.equal(canProcessFile({ status: 'pending' }), true);
    assert.match(documentChangeLabel(pdf), /attachments/);
    assert.match(documentChangeLabel(doc), /deletions/);
    assert.equal(canProcessFile(pdf), false);
    assert.equal(canProcessFile(doc), false);
    pdf.approvedChange = doc.requiredChange;
    assert.equal(canProcessFile(pdf), false);
    pdf.approvedChange = pdf.requiredChange;
    assert.equal(canProcessFile(pdf), true);
    assert.equal(canProcessFile(otherPdf), false);
    assert.equal(canProcessFile({ ...pdf, type: 'docx' }), false);
    assert.equal(canProcessFile({ ...pdf, status: 'processing' }), false);
    assert.equal(canProcessFile({ ...doc, requiredChange: 'other', approvedChange: 'other' }), false);
    doc.approvedChange = doc.requiredChange;
    assert.equal(canProcessFile(doc), true);
    doc.approvedChange = null;
    assert.equal(canProcessFile(doc), false);
});

test('OpenDocument reviewer replacement is optional and scoped to the selected file', () => {
    const choice = 'replaceOdfReviewers';
    const file = { status: 'pending', type: 'odt', optionalChange: choice };
    assert.equal(canProcessFile(file), true);
    assert.match(documentChangeLabel(file), /colors may change/);
    assert.equal(canProcessFile({ ...file, approvedChange: choice }), true);
    assert.equal(canProcessFile({ ...file, approvedChange: 'acceptWordRevisions' }), false);
    assert.equal(documentChangeLabel({ ...file, type: 'pdf' }), '');
    assert.equal(documentChangeLabel({ ...file, requiredChange: 'acceptWordRevisions' }), '');
    const xml = `<o:document-content xmlns:o="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:t="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:d="http://purl.org/dc/elements/1.1/">
        <o:body><o:text><t:tracked-changes><t:changed-region xml:id="a"><t:deletion>
        <o:change-info><d:creator>Private Reviewer</d:creator><d:date>2025-01-01T15:00:00</d:date></o:change-info>
        <t:p>Prior text</t:p></t:deletion></t:changed-region></t:tracked-changes>
        <t:p><t:change t:change-id="a"/>Current text</t:p></o:text></o:body></o:document-content>`;
    const data = storedZip([
        ['mimetype', asciiBytes('application/vnd.oasis.opendocument.text')],
        ['content.xml', asciiBytes(xml)]
    ]);
    const scan = analyze_file(data);
    assert.equal(scan.requiredChange, undefined);
    assert.equal(scan.optionalChange, choice);
    const accept = { action: 'acceptOdtChanges', count: 1 };
    assert.deepEqual(scan.contentOptions, [accept]);
    const accepted = process_file_with_options(data, '', [accept]);
    assert.deepEqual(accepted.appliedRemovals, [accept]);
    assert.equal(analyze_file(accepted.cleaned).optionalChange, undefined);
    assert.equal(analyze_file(accepted.cleaned).contentOptions, undefined);
    assert.throws(() => process_file_with_options(data, choice, [accept]));
    const unchanged = process_file(data);
    assert.equal(analyze_file(unchanged.cleaned).optionalChange, choice);
    assert.deepEqual(process_file_with_approval(data, 'acceptWordRevisions').cleaned, unchanged.cleaned);
    const numbered = process_file_with_approval(data, choice);
    assert.notDeepEqual(numbered.cleaned, unchanged.cleaned);
    assert.equal(analyze_file(numbered.cleaned).optionalChange, undefined);
    assert.ok(numbered.verification.metadata_found.some(e => e.name.includes('Tracked changes')));
    assert.deepEqual(process_file(numbered.cleaned).cleaned, numbered.cleaned);
    assert.deepEqual(process_file(data).cleaned, unchanged.cleaned);
});

test('workbook details require their own choices, even when a hidden formula is approved', () => {
    const action = 'acknowledgeHiddenSheetRisk';
    const version = { action: 'removeWorkbookVersion', count: 1 };
    const colors = { action: 'renameColorScheme', count: 1 };
    const hidden = { action: 'removeHiddenSheets', count: 1 };
    const choices = [version, colors];
    const bytes = makeWorkbook('Data!A1', { details: true });
    const original = bytes.slice();
    const scan = analyze_file(bytes);
    assert.equal(scan.requiredChange, action);
    assert.doesNotMatch(JSON.stringify(scan), /PrivateBuild|PrivatePalette/);
    const options = describeOptions('xlsx', scan.contentOptions);
    const file = { type: 'xlsx', status: 'pending', contentOptions: options, removals: [],
        metadata: scan.metadata, originalMetadata: scan.metadata, requiredChange: requiredDocumentChange(scan), approvedChange: null };
    assert.equal(options.find(o => o.action === hidden.action).count, 0);
    assert.match(options.find(o => o.action === colors.action).warning, /menus.*color values/);
    assert.match(options.find(o => o.action === version.action).warning, /app and build details.*chart labels and colors in Excel.*ordinary cleaning.*print previews/);
    for (const choice of choices) {
        assert.throws(() => describeOptions('ods', [choice]));
        assert.throws(() => describeOptions('xlsx', [{ ...choice, count: 2 }]));
        selectRemoval(file, choice.action, true);
        assert.equal(file.approvedChange, null);
        assert.equal(canProcessFile(file), false);
        assert.throws(() => process_file_with_options(bytes, '', file.removals), e => /approval/.test(e.error));
    }
    file.approvedChange = action;
    assert.equal(canProcessFile(file), true);
    assert.deepEqual(file.removals, choices);
    for (const bad of [[...choices, hidden], [...choices, version], [...choices, colors, version],
        [{ ...colors, count: 0 }], [{ ...version, count: 2 }], [{ ...version, blocked: true }]]) {
        assert.equal(canProcessFile({ ...file, removals: bad }), false);
        assert.throws(() => process_file_with_options(bytes, action, bad));
    }
    const standard = process_file_with_approval(bytes, action);
    const copy = process_file_with_options(bytes, action, choices);
    assert.deepEqual(copy.appliedRemovals, choices);
    for (const [part,from,to] of [
        ['xl/workbook.xml', '<fileVersion appName="PrivateBuild" rupBuild="573"/>', ''],
        ['xl/theme/theme1.xml', 'PrivatePalette', 'Colors']
    ]) {
        const raw = zipText(bytes, part);
        assert.ok(raw.includes(from));
        assert.equal(zipText(standard.cleaned, part), raw);
        assert.equal(zipText(copy.cleaned, part), raw.replace(from, to));
    }
    for (const part of ['xl/worksheets/one.xml', 'xl/worksheets/two.xml']) {
        assert.equal(zipText(copy.cleaned, part), zipText(bytes, part));
    }
    assert.equal(analyze_file(copy.cleaned).requiredChange, action);
    assert.throws(() => process_file(copy.cleaned));
    assert.throws(() => process_file_with_options(copy.cleaned, action, choices));
    const result = { ...copy, cleanedBuffer: copy.cleaned.buffer };
    assert.throws(() => applyProcessSuccess({ ...file }, { ...result, appliedRemovals: [version] }, () => false));
    applyProcessSuccess(file, result, () => false);
    assert.equal(workbookDownloadApproval(file), 'allowed');
    file.approvedChange = null;
    assert.equal(workbookDownloadApproval(file), 'held');
    assert.equal(canDownloadFile(file), false);
    assert.deepEqual(bytes, original);
});

test('version removal preserves Calc address syntax and does not change manual calculation', () => {
    const data = makeWorkbook('INDIRECT("Summary.B1")', { details: true, singleSheet: true });
    const copy = process_file_with_options(data, '', [{ action: 'removeWorkbookVersion', count: 1 }]);
    const xml = zipText(copy.cleaned, 'xl/workbook.xml');
    assert.match(xml, /stringRefSyntax="ExcelA1"/);
    assert.match(xml, /calcMode="manual"/);
    assert.doesNotMatch(xml, /PrivateBuild|fileVersion/);
    assert.equal(zipText(copy.cleaned, 'xl/theme/theme1.xml'), zipText(data, 'xl/theme/theme1.xml'));
    assert.deepEqual(copy.verification.metadata_found.map(item => item.name), ['Color scheme name']);
    assert.equal(zipText(copy.cleaned, 'docProps/app.xml'), undefined);
    assert.deepEqual(process_file(copy.cleaned).cleaned, copy.cleaned);
});

test('destructive actions require a specific, current selection with a visible warning', () => {
    for (const [type, action, risk] of [
        ['pptx', 'removeSpeakerNotes', /Presenter text/],
        ['odp', 'removePictureDescriptions', /Screen reader/],
        ['xlsx', 'removeHiddenSheets', /Other workbooks/],
        ['ods', 'removeHiddenSheets', /cells and formatting/],
        ['pdf', 'removePdfCaptions', /underneath.*does not redact/],
        ['odt', 'acceptOdtChanges', /Deleted text.*reviewer names and dates/]
    ]) {
        const selected = { action, count: 2 };
        const contentOptions = describeOptions(type, [selected]);
        assert.match(contentOptions[0].label, /2/);
        assert.match(contentOptions[0].warning, risk);
        const file = { type, status: 'pending', contentOptions, removals: [] };
        const sibling = { ...file };
        assert.deepEqual(selectedContent(file), []);
        selectRemoval(file, action, true);
        assert.deepEqual(selectedContent(file), contentOptions);
        assert.deepEqual(sibling.removals, []);
        assert.equal(canProcessFile(file), true);
        for (const removals of [[selected, selected], [{ action, count: 3 }], [null], [{ ...selected, blocked: true }]]) {
            assert.equal(canProcessFile({ ...file, removals }), false);
        }
        const blocked = describeOptions(type, [{ action, count: 0, blocked: 'Check manually' }]);
        assert.equal(canProcessFile({ ...file, contentOptions: blocked }), false);
        selectRemoval(file, action, false);
        assert.deepEqual(file.removals, []);
        assert.throws(() => describeOptions('jpeg', [selected]));
        assert.throws(() => describeOptions(type, [selected, selected]));
        assert.throws(() => describeOptions(type, [{ ...selected, blocked: 'Check manually' }]));
        assert.throws(() => describeOptions(type, [{ action, count: 0 }]));
    }
    assert.throws(() => describeOptions('pdf', [{ action: 'constructor', count: 1 }]));
    const action = 'acceptOdtChanges';
    const file = { type: 'odt', status: 'pending', approvedChange: 'replaceOdfReviewers', removals: [],
        contentOptions: describeOptions('odt', [{ action, count: 1 }]) };
    selectRemoval(file, action, true);
    assert.equal(file.approvedChange, null);
    assert.equal(canProcessFile({ ...file, approvedChange: 'replaceOdfReviewers' }), false);
    selectRemoval(file, action, false);
    assert.equal(file.approvedChange, null);
});

test('PDF caption removal requires separate attachment consent and rejects stale or malformed requests', () => {
    const pdf = makePdfWithInfo({ caption: true, attachment: true });
    const approval = 'removePdfAttachments';
    const action = 'removePdfCaptions';
    const item = { action, count: 1 };
    assert.deepEqual(analyze_file(pdf).contentOptions, [item]);
    const ordinary = process_file_with_approval(pdf, approval);
    assert.deepEqual(analyze_file(ordinary.cleaned).contentOptions, [item]);
    assert.deepEqual(process_file_with_options(pdf, approval, []).cleaned, ordinary.cleaned);
    assert.throws(() => process_file_with_options(pdf, '', [item]), err => /requires approval/.test(err.error));
    for (const bad of [
        null, item, [null], [item, item], [item, item, item], [{ ...item, blocked: false }],
        [{ action: 'acceptOdtChanges', count: 1 }], [{ action: 'removeAll', count: 1 }],
        ...[0, 2, -1, 1.1, '1', NaN, Infinity, null, true, 1n].map(count => [{ action, count }])
    ]) {
        assert.throws(() => process_file_with_options(pdf, approval, bad), e => e.fileType === 'pdf');
    }
    const copy = process_file_with_options(pdf, approval, [item]);
    assert.deepEqual(copy.appliedRemovals, [item]);
    assert.equal(analyze_file(copy.cleaned).contentOptions, undefined);
    assert.equal(analyze_file(copy.cleaned).requiredChange, undefined);
    assert.throws(() => process_file_with_options(copy.cleaned, '', [item]));
    assert.throws(() => process_file_with_options(ordinary.cleaned, approval, [item]));
    assert.deepEqual(process_file(copy.cleaned).cleaned, copy.cleaned);
});

test('a download requires a matching removal receipt even after a successful re-scan', () => {
    const item = { action: 'removePdfCaptions', count: 1 };
    const file = { type: 'pdf', removals: [item] };
    const result = { verification: emptyMetadataForTest('pdf'), cleanedBuffer: new Uint8Array([1]).buffer };
    for (const appliedRemovals of [undefined, [], [null], [item, item], [{ ...item, count: 2 }],
        [{ ...item, action: 'removeSpeakerNotes' }], [{ ...item, blocked: 'error' }]]) {
        assert.throws(() => applyProcessSuccess(file, { ...result, appliedRemovals }, () => false), /confirm/);
        assert.equal(file.cleanedData, undefined);
    }
    assert.throws(() => applyProcessSuccess({ type: 'pdf' }, { ...result, appliedRemovals: [item] }, () => false));
    applyProcessSuccess(file, { ...result, appliedRemovals: [item] }, () => false);
    assert.equal(file.status, 'done');
});

test('missing or inconsistent re-scans never offer the copy for download', () => {
    const cleanedBuffer = new Uint8Array([1, 2]).buffer;
    const verification = emptyMetadataForTest('jpeg');
    for (const result of [
        { cleanedBuffer },
        { cleanedBuffer, verification: { file_type: 'jpeg' } },
        { cleanedBuffer, verification: emptyMetadataForTest('png') },
        { cleanedBuffer: new ArrayBuffer(0), verification }
    ]) {
        const file = { type: 'jpeg', cleanedData: null, status: 'processing' };
        assert.throws(() => applyProcessSuccess(file, result, () => true), /re-scan/);
        assert.equal(file.cleanedData, null);
        assert.equal(file.status, 'processing');
    }
});

test('file lifecycle releases source bytes and asks the worker to forget failed files', () => {
    const analyzedFile = {
        id: 'analysis-failed',
        type: 'unknown',
        sourceFile: { size: 12 },
        status: 'loading',
        errorMessage: null
    };
    const analysisForget = applyAnalysisFailure(
        analyzedFile,
        Object.assign(new Error('Invalid SVG'), { fileType: 'svg' })
    );

    assert.equal(analyzedFile.type, 'svg');
    assert.equal(analyzedFile.sourceFile, null);
    assert.equal(analyzedFile.status, 'error');
    assert.equal(analyzedFile.errorMessage, 'Invalid SVG');
    assert.deepEqual(analysisForget, { type: 'forget', id: 'analysis-failed' });

    const processedFile = {
        id: 'process-failed',
        sourceFile: { size: 34 },
        visualSourceFile: { size: 34 },
        status: 'processing',
        errorMessage: null
    };
    const processForget = applyProcessFailure(processedFile, new Error('Invalid PDF'));

    assert.equal(processedFile.sourceFile, null);
    assert.equal(processedFile.visualSourceFile, null);
    assert.equal(processedFile.status, 'error');
    assert.equal(processedFile.errorMessage, 'Invalid PDF');
    assert.deepEqual(processForget, { type: 'forget', id: 'process-failed' });
});

test('file lifecycle releases source bytes after successful processing', () => {
    const sourceFile = { size: 56 };
    const file = {
        id: 'processed',
        type: 'jpeg',
        sourceFile,
        visualSourceFile: null,
        metadata: emptyMetadataForTest('jpeg'),
        verification: null,
        cleanedData: null,
        cleanedSize: null,
        status: 'processing'
    };

    applyProcessSuccess(
        file,
        {
            cleanedBuffer: Uint8Array.of(1, 2, 3).buffer,
            verification: emptyMetadataForTest('jpeg')
        },
        (fileType) => fileType === 'jpeg'
    );

    assert.deepEqual([...file.cleanedData], [1, 2, 3]);
    assert.equal(file.cleanedSize, 3);
    assert.equal(file.sourceFile, null);
    assert.equal(file.visualSourceFile, sourceFile);
    assert.equal(file.status, 'done');

    const reviewFile = {
        id: 'review',
        type: 'pdf',
        sourceFile: { size: 78 },
        visualSourceFile: null,
        metadata: emptyMetadataForTest('pdf'),
        verification: null,
        cleanedData: null,
        cleanedSize: null,
        status: 'processing'
    };

    applyProcessSuccess(
        reviewFile,
        {
            cleanedBuffer: Uint8Array.of(9).buffer,
            verification: {
                file_type: 'pdf',
                metadata_found: [{ category: 'Limited verification', name: 'Embedded content', value: 'review' }],
                total_metadata_bytes: 0
            }
        },
        () => false
    );

    assert.equal(reviewFile.sourceFile, null);
    assert.equal(reviewFile.visualSourceFile, null);
    assert.equal(reviewFile.status, 'warning');
});

test('memory budget drops processed visual source after background proof is ready', () => {
    const sourceFile = { size: 10_000_000 };
    const file = {
        id: 'processed-visual',
        type: 'jpeg',
        sourceFile,
        visualSourceFile: null,
        visualProof: null,
        metadata: emptyMetadataForTest('jpeg'),
        verification: null,
        cleanedData: null,
        cleanedSize: null,
        status: 'processing'
    };

    applyProcessSuccess(
        file,
        {
            cleanedBuffer: Uint8Array.of(1, 2, 3).buffer,
            verification: emptyMetadataForTest('jpeg')
        },
        (fileType) => fileType === 'jpeg'
    );

    assert.equal(retainedFileBytesForBudget(file), sourceFile.size + file.cleanedData.byteLength);

    file.visualProof = {
        originalSnapshot: { width: 720, height: 520 },
        cleanedSnapshot: { width: 720, height: 520 }
    };
    file.visualSourceFile = null;

    assert.equal(retainedFileBytesForBudget(file), file.cleanedData.byteLength + (360 * 260 * 4 * 2));
    assert.ok(retainedFileBytesForBudget(file) < sourceFile.size);
});

test('memory budget estimates transient visual decode and compare headroom', () => {
    assert.equal(
        visualVerificationTransientBytesForBudget({
            type: 'jpeg',
            visualSourceFile: { size: 10 },
            cleanedData: Uint8Array.of(1, 2)
        }, {
            pixelCompareMax: 10,
            pixelBufferMultiplier: 6,
            decodeExpansionFactor: 2
        }),
        240
    );

    assert.equal(
        visualVerificationTransientBytesForBudget({
            type: 'jpeg',
            visualSourceFile: { size: 100 },
            cleanedData: new Uint8Array(200)
        }, {
            pixelCompareMax: 1,
            pixelBufferMultiplier: 1,
            decodeExpansionFactor: 3
        }),
        900
    );

    assert.equal(
        visualVerificationTransientBytesForBudget({
            type: 'jpeg',
            visualSourceFile: { size: 2_000_000 },
            cleanedData: new Uint8Array(1)
        }, {
            pixelCompareMax: 1,
            pixelBufferMultiplier: 1,
            decodeExpansionFactor: 1,
            unknownDimensionThresholdBytes: 1_000_000,
            unknownDimensionTransientBytes: 512_000_000
        }),
        512_000_000
    );

    assert.equal(
        visualVerificationTransientBytesForBudget({
            type: 'svg',
            visualSourceFile: { size: 1_000_000 },
            cleanedData: new Uint8Array(100)
        }, {
            pixelCompareMax: 1_000_000,
            decodeExpansionFactor: 2
        }),
        200
    );

    assert.equal(
        visualVerificationTransientBytesForBudget({
            type: 'jpeg',
            visualSourceFile: { size: 10 },
            cleanedData: new Uint8Array(10),
            visualSourceDimensions: { width: 10_000, height: 10_000 },
            cleanedVisualDimensions: { width: 10_000, height: 10_000 }
        }, {
            pixelCompareMax: 4_000_000,
            pixelBufferMultiplier: 6,
            decodedImageBufferMultiplier: 2,
            decodeExpansionFactor: 1
        }),
        800_000_000
    );
});

test('memory budget parses raster dimensions without browser decode', () => {
    assert.deepEqual(imageDimensionsFromBytes('png', Uint8Array.of(
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
        0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x04, 0x00,
        0x00, 0x00, 0x02, 0x00
    )), { width: 1024, height: 512 });
    assert.deepEqual(imageDimensionsFromBytes('gif', Uint8Array.of(
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61,
        0x20, 0x03, 0x58, 0x02
    )), { width: 800, height: 600 });
    assert.deepEqual(imageDimensionsFromBytes('jpeg', Uint8Array.of(
        0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08,
        0x02, 0x58, 0x03, 0x20,
        0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00
    )), { width: 800, height: 600 });
    assert.deepEqual(imageDimensionsFromBytes('webp', Uint8Array.of(
        0x52, 0x49, 0x46, 0x46, 0x1e, 0x00, 0x00, 0x00,
        0x57, 0x45, 0x42, 0x50,
        0x56, 0x50, 0x38, 0x58, 0x0a, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00,
        0x1f, 0x03, 0x00,
        0x57, 0x02, 0x00,
        0x00, 0x00
    )), { width: 800, height: 600 });
    assert.deepEqual(imageDimensionsFromBytes('avif', concatBytes([
        bmffBox('ftyp', concatBytes([asciiBytes('avif'), Uint8Array.of(0, 0, 0, 0)])),
        bmffBox('meta', concatBytes([
            Uint8Array.of(0, 0, 0, 0),
            bmffBox('iprp', bmffBox('ipco', bmffBox('ispe', concatBytes([
                Uint8Array.of(0, 0, 0, 0),
                u32be(640),
                u32be(480)
            ]))))
        ]))
    ])), { width: 640, height: 480 });
});

test('visual verification queue caps concurrent background work', async () => {
    const queue = createVisualVerificationQueue({ concurrency: 2 });
    const releases = [];
    let active = 0;
    let maxActive = 0;

    const jobs = Array.from({ length: 4 }, (_, index) => queue.enqueue(async () => {
        active += 1;
        maxActive = Math.max(maxActive, active);
        await new Promise((resolve) => {
            releases[index] = resolve;
        });
        active -= 1;
        return index;
    }));

    await settleMicrotasks();
    assert.equal(queue.activeCount, 2);
    assert.equal(queue.pendingCount, 2);
    assert.equal(maxActive, 2);

    releases[0]();
    await jobs[0];
    await settleMicrotasks();

    assert.equal(queue.activeCount, 2);
    assert.equal(queue.pendingCount, 1);
    assert.equal(maxActive, 2);

    releases[1]();
    releases[2]();
    await Promise.all([jobs[1], jobs[2]]);
    await settleMicrotasks();
    assert.equal(queue.activeCount, 1);
    assert.equal(queue.pendingCount, 0);

    releases[3]();
    assert.deepEqual(await Promise.all(jobs), [0, 1, 2, 3]);
    assert.equal(queue.activeCount, 0);
    assert.equal(queue.pendingCount, 0);
    assert.equal(maxActive, 2);
});

test('visual verification queue skips aborted pending jobs', async () => {
    const queue = createVisualVerificationQueue({ concurrency: 1 });
    const firstRelease = deferred();
    let ranSecond = false;
    const abortController = new AbortController();

    const first = queue.enqueue(async () => {
        await firstRelease.promise;
        return 'first';
    });
    const second = queue.enqueue(async () => {
        ranSecond = true;
        return 'second';
    }, { signal: abortController.signal });

    await settleMicrotasks();
    assert.equal(queue.activeCount, 1);
    assert.equal(queue.pendingCount, 1);

    abortController.abort();
    await second;
    assert.equal(ranSecond, false);
    assert.equal(queue.pendingCount, 0);

    firstRelease.resolve();
    assert.equal(await first, 'first');
    await settleMicrotasks();
    assert.equal(queue.activeCount, 0);
});

test('budget-skipped visual proof stays identifiable for modal retry', () => {
    const proof = budgetSkippedVisualProof();

    assert.equal(proof.status, 'unavailable');
    assert.equal(proof.summary, 'Visual check skipped');
    assert.equal(isBudgetSkippedVisualProof(proof), true);
    assert.equal(isBudgetSkippedVisualProof({ ...proof, retryReason: 'other' }), false);
    assert.equal(isBudgetSkippedVisualProof(null), false);
});

test('unavailable visual proof stays identifiable for one explicit retry', () => {
    const proof = unavailableVisualProof('Browser decode failed.');

    assert.equal(proof.status, 'unavailable');
    assert.equal(proof.summary, 'Visual check unavailable');
    assert.equal(proof.detail, 'Browser decode failed.');
    assert.equal(isUnavailableVisualProof(proof), true);
    assert.equal(isUnavailableVisualProof(budgetSkippedVisualProof()), false);
});

test('app source gates visual proof retries and retention by headroom and retry reason', async () => {
    const app = await readFile(new URL('../web/js/app.js', import.meta.url), 'utf8');

    assert.match(app, /scheduleVisualVerification\(file, \{ force: true, requireHeadroom: true \}\)/);
    assert.match(app, /scheduleVisualVerification\(current, \{ requireHeadroom: true \}\);/);
    assert.match(app, /force && isBudgetSkippedVisualProof\(file\.visualProof\) && !!file\.visualSourceFile/);
    assert.match(app, /canRetryUnavailableVisualProof\(file, force\)/);
    assert.match(app, /VISUAL_UNAVAILABLE_RETRY_LIMIT = 1/);
    assert.match(app, /file\.visualProofPromise && !retryBudgetSkip && !retryUnavailable/);
    assert.match(app, /revokeVisualProof\(file, \{ keepVisualSource: true \}\)/);
    assert.match(app, /shouldRetainVisualSourceAfterProof\(current\)/);
    assert.match(app, /releaseBudgetSkippedVisualSource\(file\)/);
    assert.match(app, /file\.visualProofAbortController\?\.abort\(\)/);
    assert.match(app, /hasVisualVerificationHeadroom\(file\)/);
    assert.match(app, /retryBudgetSkippedVisualVerificationsSoon\(\)/);
    assert.match(app, /isCurrentVisualProofJob\(current, generation\)/);
    assert.doesNotMatch(app, /await visualPromise/);
});

test('app lets WASM content detection decide files with missing or wrong extensions', async () => {
    const [app, html] = await Promise.all([
        readFile(new URL('../web/js/app.js', import.meta.url), 'utf8'),
        readFile(new URL('../web/index.html', import.meta.url), 'utf8')
    ]);

    assert.match(app, /const filesToCheck = Array\.from\(newFiles\);/);
    assert.doesNotMatch(app, /SUPPORTED_EXTENSIONS/);
    assert.doesNotMatch(html, /\baccept=/);
});

test('worker state helpers clear and forget retained file data', () => {
    const state = createWorkerFileState();
    state.fileData.set('a', Uint8Array.of(1));
    state.fileData.set('b', Uint8Array.of(2));

    assert.equal(handleWorkerControlMessage(state, null), true);
    assert.equal(state.fileData.size, 2);

    beginFileMessage(state, { type: 'analyze', id: 'a' });
    assert.equal(handleWorkerControlMessage(state, { type: 'forget', id: 'a' }), true);
    assert.equal(state.fileData.has('a'), false);
    assert.equal(state.forgottenIds.has('a'), true);
    finishFileMessage(state, { type: 'analyze', id: 'a' });
    assert.equal(state.forgottenIds.has('a'), false);

    assert.equal(handleWorkerControlMessage(state, { type: 'analyze', id: 'b' }), false);
    forgetFailedRequestData(state, { type: 'analyze', id: 'b' });
    assert.equal(state.fileData.has('b'), false);

    state.fileData.set('c', Uint8Array.of(3));
    forgetFailedRequestData(state, { type: 'ready', id: 'c' });
    assert.equal(state.fileData.has('c'), true);

    assert.equal(handleWorkerControlMessage(state, { type: 'clear' }), true);
    assert.equal(state.fileData.size, 0);
    assert.equal(state.forgottenIds.size, 0);
    assert.equal(state.pendingFileRequests.size, 0);
});

test('worker state skips stale queued jobs after forget or clear', () => {
    const state = createWorkerFileState();
    const firstGeneration = beginFileMessage(state, { type: 'analyze', id: 'forgotten' });

    assert.equal(storeFileData(state, 'forgotten', Uint8Array.of(1), firstGeneration), true);
    assert.equal(handleWorkerControlMessage(state, { type: 'forget', id: 'forgotten' }), true);
    assert.equal(shouldSkipFileMessage(state, { type: 'analyze', id: 'forgotten' }, firstGeneration), true);
    assert.equal(storeFileData(state, 'forgotten', Uint8Array.of(2), firstGeneration), false);
    finishFileMessage(state, { type: 'analyze', id: 'forgotten' });
    assert.equal(state.forgottenIds.has('forgotten'), false);

    const secondGeneration = beginFileMessage(state, { type: 'process', id: 'older' });
    assert.equal(handleWorkerControlMessage(state, { type: 'clear' }), true);
    assert.equal(shouldSkipFileMessage(state, { type: 'process', id: 'older' }, secondGeneration), true);
    assert.equal(storeFileData(state, 'older', Uint8Array.of(3), secondGeneration), false);
    finishFileMessage(state, { type: 'process', id: 'older' });
    assert.equal(state.pendingFileRequests.size, 0);
});

test('embedded image errors name the part that stopped document cleaning', () => {
    const message = 'Could not clean an embedded TIFF image. Unsupported TIFF field type';
    assert.equal(friendlyFileError('docx', new Error(message)), message);
});

test('worker file errors keep ZIP compression failures specific', () => {
    assert.equal(
        friendlyFileError('docx', new Error('Unsupported ZIP compression method 9')),
        'DOCX uses unsupported ZIP compression.'
    );
    assert.equal(
        friendlyFileError('unknown', new Error('Unsupported file type')),
        'This file type is not supported.'
    );
});

test('download names are safe for ZIP entries and remain unique', () => {
    assert.equal(sanitizeZipEntryName('../secret.jpg'), 'secret.jpg');
    assert.equal(sanitizeZipEntryName('..\\..\\secret.pdf'), 'secret.pdf');
    assert.equal(sanitizeZipEntryName('...\u0000\t'), 'file');
    assert.equal(sanitizeZipEntryName('CON'), 'CON_file');
    assert.equal(sanitizeZipEntryName('NUL.txt'), 'NUL_file.txt');
    assert.equal(cleanedFilename('../album/photo.jpg...'), 'photo_clean.jpg');
    assert.equal(cleanedFilename('NUL.txt'), 'NUL_file_clean.txt');

    const usedNames = new Set();
    assert.equal(uniqueFilename('../photo_clean.jpg', usedNames), 'photo_clean.jpg');
    assert.equal(uniqueFilename('folder\\PHOTO_clean.jpg', usedNames), 'PHOTO_clean-2.jpg');
    assert.equal(uniqueFilename('..', usedNames), 'file');
    assert.equal(uniqueFilename('CON', usedNames), 'CON_file');
});

test('ZIP download helper accepts blobs and reports build progress', async () => {
    const progress = [];
    const zipBlob = await createZip([
        { name: 'one.txt', data: new Blob([asciiBytes('one')]) },
        { name: 'two.txt', data: asciiBytes('two') }
    ], {
        onProgress(update) {
            progress.push({ ...update });
        }
    });

    assert.equal(zipBlob.type, 'application/zip');
    const zipBytes = new Uint8Array(await zipBlob.arrayBuffer());
    const view = new DataView(zipBytes.buffer, zipBytes.byteOffset, zipBytes.byteLength);

    assert.equal(view.getUint32(0, true), 0x04034b50);
    assert.equal(view.getUint32(zipBytes.byteLength - 22, true), 0x06054b50);
    assert.equal(containsAscii(zipBytes, 'one.txt'), true);
    assert.equal(containsAscii(zipBytes, 'two.txt'), true);
    assert.equal(progress[0].completedEntries, 0);
    assert.equal(progress.at(-1).completedEntries, 2);
    assert.equal(progress.at(-1).totalEntries, 2);
    assert.equal(progress.at(-1).processedBytes, 6);
    assert.equal(progress.at(-1).totalBytes, 6);
});

test('ZIP download helper can cancel during chunked CRC work', async () => {
    const controller = new AbortController();
    await assert.rejects(
        createZip([
            { name: 'large.bin', data: new Uint8Array((4 * 1024 * 1024) + 1) }
        ], {
            signal: controller.signal,
            onProgress(update) {
                if (update.processedBytes > 0) {
                    controller.abort();
                }
            }
        }),
        /ZIP download was canceled/
    );
});

test('ZIP download bytes stay the same for a normal batch', async () => {
    const entries = [
        { name: 'one.txt', data: new Blob([asciiBytes('one')]) },
        { name: 'two.txt', data: asciiBytes('two') }
    ];
    for (const options of [{}, { signal: new AbortController().signal }]) {
        const zip = await createZip(entries, options);
        assert.equal(
            createHash('sha256').update(Buffer.from(await zip.arrayBuffer())).digest('hex'),
            'd51dfbc231830fcb3c0f6eb405693725a373bbc7fe2f41dc08703d26480c4fd4'
        );
    }
});

test('canceling a ZIP with a stuck read frees the worker queue', async () => {
    const worker = await workerHarness();
    const stuck = stuckEntry();
    worker.send({ type: 'zip', requestId: 1, entries: [stuck.entry] });
    assert.equal(await settlesTo(() => stuck.reads === 1), true, 'the ZIP read starts');

    worker.send({ type: 'analyze', requestId: 2, id: 'later', file: new Blob([makeMp3WithId3v1()]) });
    // Control: without a cancel, the read really does hold up the queue.
    assert.equal(await settlesTo(() => worker.reply(2)), false);
    assert.equal(worker.reply(1), undefined);

    worker.send({ type: 'cancel-zip', requestId: 1 });
    assert.equal(await settlesTo(() => worker.reply(2)), true, 'later messages run after the cancel');
    assert.equal(worker.reply(1).type, 'failed');
    assert.match(worker.reply(1).error, /ZIP download was canceled/);
    assert.equal(worker.reply(2).type, 'analyzed');

    // The abandoned read may still finish. It must not revive the archive.
    stuck.read.resolve(new ArrayBuffer(3));
    worker.send({ type: 'zip', requestId: 3, entries: [{ name: 'ok.txt', data: new Blob(['ok']) }] });
    assert.equal(await settlesTo(() => worker.reply(3)), true);
    assert.equal(worker.reply(3).type, 'zip-created');
    assert.equal(worker.posted.filter(({ requestId, type }) => requestId === 1 && type !== 'zip-progress').length, 1);
});

test('canceling a ZIP frees the page at once and ignores late worker replies', async () => {
    const app = await zipAppHarness();
    const first = app.downloadAllFiles();
    assert.equal(app.sent.at(-1).type, 'zip');
    assert.equal(app.zipActive(), true);

    app.cancelActiveZipDownload();
    assert.equal(app.zipActive(), false, 'the page does not wait for the worker');
    assert.equal(app.actionsActive.at(-1), false, 'the buttons are refreshed after the ZIP is released');
    assert.deepEqual({ ...app.sent.at(-1) }, { type: 'cancel-zip', requestId: 1 });
    assert.equal(app.feedback.at(-1), 'The selection changed. Download the ZIP again.');

    // Start another ZIP before the first one's replies arrive.
    const second = app.downloadAllFiles();
    const shown = app.feedback.length;
    app.receive({ type: 'zip-progress', requestId: 1, completedEntries: 1, totalEntries: 1 });
    app.receive({ type: 'zip-created', requestId: 1, blob: new Blob(['canceled']) });
    app.receive({ type: 'failed', requestId: 1, error: 'ZIP download was canceled.' });
    await first;
    assert.equal(app.feedback.length, shown);
    assert.equal(app.zipActive(), true, 'the old request must not release the new one');
    assert.deepEqual(app.downloads, []);

    const blob = new Blob(['current']);
    app.receive({ type: 'zip-created', requestId: 2, blob });
    await second;
    assert.deepEqual(app.downloads, [blob]);
    assert.equal(app.zipActive(), false);
});

test('a ZIP canceled while the worker restarts is never sent', async () => {
    const app = await zipAppHarness({ ready: false });
    const download = app.downloadAllFiles();
    app.cancelActiveZipDownload();
    assert.equal(app.zipActive(), false);

    app.becomeReady();
    await settlesTo(() => app.sent.length);
    assert.deepEqual(app.sent, []);
    await download;
    assert.deepEqual(app.downloads, []);
});

test('a ZIP finished after the selection changed is not downloaded', async () => {
    const app = await zipAppHarness();
    const download = app.downloadAllFiles();
    app.files.clear();
    app.receive({ type: 'zip-created', requestId: 1, blob: new Blob(['stale']) });
    await download;
    assert.deepEqual(app.downloads, []);
    assert.equal(app.feedback.at(-1), 'The selection changed. Download the ZIP again.');
});

test('metadata modal reset helper clears stale state and restores focus only when open', () => {
    const { modalBody } = modalHarness();
    const modal = modalHarnessElement();
    let focusCount = 0;
    const focusedElement = {
        focus() {
            focusCount += 1;
        }
    };

    modalBody.dataset.fileId = 'removed-file';
    modalBody.innerHTML = '<section>Stale details</section>';

    resetMetadataModalElement(modal, modalBody, { lastFocusedElement: focusedElement });

    assert.equal(modal.classList.contains('hidden'), true);
    assert.equal(Object.hasOwn(modalBody.dataset, 'fileId'), false);
    assert.equal(modalBody.innerHTML, '');
    assert.equal(modalBody.textContent, '');
    assert.equal(focusCount, 1);

    modalBody.dataset.fileId = 'another-file';
    modalBody.innerHTML = '<section>More stale details</section>';

    resetMetadataModalElement(modal, modalBody, { lastFocusedElement: focusedElement });

    assert.equal(Object.hasOwn(modalBody.dataset, 'fileId'), false);
    assert.equal(modalBody.innerHTML, '');
    assert.equal(focusCount, 1);
});

test('file collection helpers reset modal state when records are cleared or removed', () => {
    const calls = [];
    const files = new Map([
        ['open-file', { id: 'open-file' }],
        ['other-file', { id: 'other-file' }]
    ]);

    clearFileCollection(files, lifecycleHarness(calls));

    assert.equal(files.size, 0);
    assert.deepEqual(calls, [
        'revoke:open-file',
        'revoke:other-file',
        'worker:clear',
        'drop-feedback',
        'reset:false',
        'render-list',
        'actions'
    ]);

    calls.length = 0;
    const removableFiles = new Map([
        ['open-file', { id: 'open-file' }],
        ['other-file', { id: 'other-file' }]
    ]);
    removeFileRecord(removableFiles, 'open-file', lifecycleHarness(calls, 'open-file'));

    assert.equal(removableFiles.has('open-file'), false);
    assert.equal(removableFiles.has('other-file'), true);
    assert.deepEqual(calls, [
        'revoke:open-file',
        'worker:forget:open-file',
        'row:open-file',
        'reset:false',
        'actions'
    ]);

    calls.length = 0;
    removeFileRecord(removableFiles, 'other-file', lifecycleHarness(calls, 'open-file'));

    assert.equal(removableFiles.has('other-file'), false);
    assert.deepEqual(calls, [
        'revoke:other-file',
        'worker:forget:other-file',
        'row:other-file',
        'actions'
    ]);
});

function asciiBytes(value) {
    return textEncoder.encode(value);
}

function emptyMetadataForTest(fileType) {
    return {
        file_type: fileType,
        metadata_found: [],
        total_metadata_bytes: 0
    };
}

function modalHarness() {
    const calls = [];
    const modalBody = {
        dataset: {},
        _innerHTML: '',
        textContent: '',
        set innerHTML(value) {
            this._innerHTML = value;
            this.textContent = stripTags(value).trim();
        },
        get innerHTML() {
            return this._innerHTML;
        }
    };
    const renderers = {
        renderError(message) {
            calls.push('error');
            return `<div>${escapeHtmlForTest(message)}</div>`;
        },
        renderPending(message) {
            calls.push('pending');
            return `<div>${escapeHtmlForTest(message)}</div>`;
        },
        renderCleaned() {
            calls.push('cleaned');
            return '<section>Cleaned details</section>';
        },
        renderNoMetadata(_file, message) {
            calls.push('no-metadata');
            return `<section>${escapeHtmlForTest(message)}</section>`;
        },
        renderMetadataDetails(_file, metadata, title) {
            calls.push('details');
            return `<section>${escapeHtmlForTest(title)} ${escapeHtmlForTest(metadata.metadata_found[0]?.name || '')}</section>`;
        }
    };

    return { modalBody, calls, renderers };
}

function modalHarnessElement(initiallyHidden = false) {
    const classes = new Set(initiallyHidden ? ['hidden'] : []);
    return {
        classList: {
            add(name) {
                classes.add(name);
            },
            contains(name) {
                return classes.has(name);
            }
        }
    };
}

function lifecycleHarness(calls, openModalFileId = null) {
    return {
        revokeVisualProof(file) {
            calls.push(`revoke:${file.id}`);
        },
        postWorkerControl(message) {
            calls.push(message.id ? `worker:${message.type}:${message.id}` : `worker:${message.type}`);
        },
        clearDropFeedback() {
            calls.push('drop-feedback');
        },
        resetMetadataModal(options) {
            calls.push(`reset:${options.restoreFocus}`);
        },
        renderFileList() {
            calls.push('render-list');
        },
        fileRowElement(id) {
            return {
                remove() {
                    calls.push(`row:${id}`);
                }
            };
        },
        shouldResetMetadataModal(id) {
            return id === openModalFileId;
        },
        updateActions() {
            calls.push('actions');
        }
    };
}

function stripTags(value) {
    return value.replace(/<[^>]*>/g, '');
}

function escapeHtmlForTest(value) {
    return String(value)
        .replaceAll('&', '&amp;')
        .replaceAll('<', '&lt;')
        .replaceAll('>', '&gt;')
        .replaceAll('"', '&quot;')
        .replaceAll("'", '&#039;');
}

async function settleMicrotasks() {
    await Promise.resolve();
    await Promise.resolve();
}

// True once the condition holds, or false after a bounded number of event loop
// turns, so a stall fails its assertion instead of hanging the test run.
async function settlesTo(condition, turns = 100) {
    for (let turn = 0; turn < turns; turn++) {
        if (condition()) return true;
        await new Promise((resolve) => setTimeout(resolve, 0));
    }
    return Boolean(condition());
}

function stuckEntry() {
    const read = deferred();
    const stuck = {
        read,
        reads: 0,
        entry: {
            name: 'stuck.bin',
            data: {
                size: 3,
                arrayBuffer() {
                    stuck.reads += 1;
                    return read.promise;
                }
            }
        }
    };
    return stuck;
}

// Run the real worker module against a stand-in for its global scope.
let workerLoads = 0;
async function workerHarness() {
    const posted = [];
    let send;
    globalThis.self = {
        addEventListener(_type, listener) {
            send = (data) => listener({ data });
        },
        postMessage(message) {
            posted.push(message);
        },
        close() {}
    };
    await import(`../web/js/worker.js?harness=${++workerLoads}`);
    assert.equal(await settlesTo(() => posted.length), true);
    assert.equal(posted[0].type, 'ready');
    return {
        posted,
        send,
        reply: (id) => posted.find(({ requestId, type }) => requestId === id && type !== 'zip-progress')
    };
}

// Run the page's own ZIP and messaging functions without its DOM.
async function zipAppHarness({ ready = true } = {}) {
    const source = await readFile(new URL('../web/js/app.js', import.meta.url), 'utf8');
    const functions = [
        'handleWorkerMessage', 'sendWorkerMessage', 'postWorkerControl',
        'cancelActiveZipDownload', 'downloadAllFiles'
    ].map((name) => {
        const match = source.match(new RegExp(`^(?:async )?function ${name}\\([\\s\\S]*?^}$`, 'm'));
        assert.ok(match, `${name} is in app.js`);
        return match[0];
    });
    const file = { id: 'a', name: 'a.jpg', type: 'jpeg', cleanedData: asciiBytes('clean') };
    const readiness = deferred();
    const app = {
        files: new Map([[file.id, file]]),
        sent: [],
        downloads: [],
        feedback: [],
        actionsActive: []
    };
    const context = {
        Blob,
        files: app.files,
        worker: { postMessage: (message) => app.sent.push(message) },
        workerReadyPromise: readiness.promise,
        workbookDownloadApproval,
        flaggedWorkbook,
        canDownloadFile: () => true,
        excludeWorkbooks: { checked: false },
        keepNames: { checked: false },
        confirmDownload: () => true,
        uniqueFilename,
        exportName,
        URL: { createObjectURL: (blob) => blob },
        triggerDownload: (blob) => app.downloads.push(blob),
        showZipProgress: () => app.feedback.push('progress'),
        showDropFeedback: (message) => app.feedback.push(message),
        clearDropFeedback: () => app.feedback.push(''),
        updateActions: () => app.actionsActive.push(app.zipActive())
    };
    const page = runInNewContext(`
        let requestId = 0;
        let activeZip = null;
        let wasmReady = ${ready};
        let fileCollectionGeneration = 0;
        const pendingRequests = new Map();
        ${functions.join('\n')}
        ({
            downloadAllFiles,
            cancelActiveZipDownload,
            receive: (data) => handleWorkerMessage({ data }),
            zipActive: () => activeZip !== null,
            markReady: () => { wasmReady = true; }
        })
    `, context);
    return Object.assign(app, page, {
        becomeReady() {
            page.markReady();
            readiness.resolve();
        }
    });
}

function deferred() {
    let resolve;
    let reject;
    const promise = new Promise((promiseResolve, promiseReject) => {
        resolve = promiseResolve;
        reject = promiseReject;
    });
    return { promise, resolve, reject };
}

function concatBytes(parts) {
    const totalLength = parts.reduce((sum, part) => sum + part.length, 0);
    const combined = new Uint8Array(totalLength);
    let offset = 0;
    for (const part of parts) {
        combined.set(part, offset);
        offset += part.length;
    }
    return combined;
}

function bmffBox(type, payload) {
    const typeBytes = asciiBytes(type);
    const box = new Uint8Array(8 + payload.length);
    box.set(u32be(box.length), 0);
    box.set(typeBytes, 4);
    box.set(payload, 8);
    return box;
}

function u32be(value) {
    return Uint8Array.of(
        (value >>> 24) & 0xff,
        (value >>> 16) & 0xff,
        (value >>> 8) & 0xff,
        value & 0xff
    );
}

function containsAscii(data, value) {
    const needle = textEncoder.encode(value);
    for (let i = 0; i <= data.length - needle.length; i++) {
        let matched = true;
        for (let j = 0; j < needle.length; j++) {
            if (data[i + j] !== needle[j]) {
                matched = false;
                break;
            }
        }
        if (matched) return true;
    }
    return false;
}

function makeMp3WithId3v1() {
    const audio = Uint8Array.of(0xff, 0xfb, 0x90, 0x64, 1, 2, 3, 4);
    const tag = new Uint8Array(128);
    tag.set(asciiBytes('TAG'), 0);
    tag.set(asciiBytes('Secret Song'), 3);
    tag.set(asciiBytes('Secret Artist'), 33);
    tag.set(asciiBytes('2026'), 93);
    return concatBytes([audio, tag]);
}

function makePdfWithInfo({ attachment = false, caption = false } = {}) {
    const names = attachment ? ' /Names << /EmbeddedFiles << /Names [(receipt.txt) 5 0 R] >> >>' : '';
    const annotations = caption ? ' /Annots [<< /Type /Annot /Subtype /FreeText /Contents (Label) /Rect [0 0 6 6] >>]' : '';
    const objects = [
        `1 0 obj\n<< /Type /Catalog /Pages 2 0 R${names} >>\nendobj\n`,
        '2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n',
        `3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10]${annotations} >>\nendobj\n`,
        '4 0 obj\n<< /Author (Alice Author) /Producer (Secret Producer) >>\nendobj\n'
    ];
    if (attachment) {
        // Embedded files can be identified by a name tree alone.
        objects.push('5 0 obj\n<< /F (receipt.txt) /EF << /F 6 0 R >> >>\nendobj\n');
        objects.push('6 0 obj\n<< /Length 4 >>\nstream\nGone\nendstream\nendobj\n');
    }
    let body = '%PDF-1.4\n';
    const offsets = [];
    for (const object of objects) {
        offsets.push(body.length);
        body += object;
    }
    const xrefOffset = body.length;
    body += `xref\n0 ${objects.length + 1}\n`;
    body += '0000000000 65535 f \n';
    for (const offset of offsets) {
        body += `${String(offset).padStart(10, '0')} 00000 n \n`;
    }
    body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R /Info 4 0 R >>\n`;
    body += `startxref\n${xrefOffset}\n%%EOF\n`;
    return asciiBytes(body);
}

function makeDocxWithCoreProperties(changes = '') {
    return storedZip([
        ['[Content_Types].xml', asciiBytes('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/></Types>')],
        ['word/document.xml', asciiBytes(`<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p>${changes}<w:r><w:t>Keep me</w:t></w:r></w:p></w:body></w:document>`)],
        ['docProps/core.xml', asciiBytes('<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>Secret Author</dc:creator><cp:lastModifiedBy>Secret Reviewer</cp:lastModifiedBy></cp:coreProperties>')]
    ]);
}

// Read one part of these test ZIPs, including parts compressed during cleaning.
function zipText(bytes, name) {
    const zip = Buffer.from(bytes);
    let at = 0;
    while (zip.readUInt32LE(at) === 0x04034b50) {
        const method = zip.readUInt16LE(at + 8);
        const nameEnd = at + 30 + zip.readUInt16LE(at + 26);
        const start = nameEnd + zip.readUInt16LE(at + 28);
        const end = start + zip.readUInt32LE(at + 18);
        if (zip.toString('utf8', at + 30, nameEnd) === name) {
            const data = zip.subarray(start, end);
            assert.ok(method === 0 || method === 8);
            return (method === 0 ? data : inflateRawSync(data)).toString('utf8');
        }
        at = end;
    }
}

function makeWorkbook(expression, {
    names = '', application = 'Microsoft Excel', linked = true, mode = 'manual',
    text, missing = false, blank = false, singleSheet = false, observer = '', details = false, chartSource = ''
} = {}) {
    const ns = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main';
    const rid = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships';
    const rel = 'http://schemas.openxmlformats.org/package/2006/relationships';
    const entries = [
        ['[Content_Types].xml', asciiBytes('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>')],
        ['_rels/.rels', asciiBytes(`<Relationships xmlns="${rel}">
            <Relationship Id="b" Type="${rid}/officeDocument" Target="xl/workbook.xml"/>
            ${linked ? `<Relationship Id="p" Type="${rid}/extended-properties" Target="docProps/app.xml"/>` : ''}
            </Relationships>`)],
        ['docProps/app.xml', asciiBytes(`<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>${application}</Application></Properties>`)],
        ['docProps/core.xml', asciiBytes('<coreProperties><creator>Private author</creator></coreProperties>')],
        ['xl/workbook.xml', asciiBytes(`<workbook xmlns="${ns}" xmlns:r="${rid}"><sheets>
            <sheet name="Summary" sheetId="1" r:id="a"/>${singleSheet ? '' : '<sheet name="Data" state="veryHidden" sheetId="2" r:id="b"/>'}
            </sheets>${names}<calcPr calcMode="${mode}"/></workbook>`)],
        ['xl/_rels/workbook.xml.rels', asciiBytes(`<Relationships xmlns="${rel}">
            <Relationship Id="a" Type="${rid}/worksheet" Target="worksheets/one.xml"/>
            ${singleSheet ? '' : `<Relationship Id="b" Type="${rid}/worksheet" Target="worksheets/two.xml"/>`}</Relationships>`)],
        ['xl/worksheets/one.xml', asciiBytes(`<worksheet xmlns="${ns}"><sheetData>
            ${singleSheet || observer ? `<row r="1"><c r="B1"><v>12</v></c></row><row r="2"><c r="B2" t="inlineStr"><is><t>${observer ? 'STABLE' : 'Visible text'}</t></is></c></row>` : ''}
            <row r="4"><c r="B4"${text === undefined ? '' : ' t="str"'}><f>${expression}</f>${missing ? '' : `<v>${text ?? '0'}</v>`}</c></row>${observer}</sheetData>${chartSource ? `<drawing xmlns:r="${rid}" r:id="a"/>` : ''}</worksheet>`)]
    ];
    if (!singleSheet) {
        entries.push(['xl/worksheets/two.xml', asciiBytes(`<worksheet xmlns="${ns}"><sheetData>
            <row r="1">${blank ? '<c r="A1"/>' : '<c r="A1" t="inlineStr"><is><t>Hidden example</t></is></c>'}${observer ? '<c r="B1"><v>91</v></c>' : ''}</row></sheetData></worksheet>`)]);
    }
    if (chartSource) {
        const chart = 'http://schemas.openxmlformats.org/drawingml/2006/chart';
        const link = (kind, target) => asciiBytes(`<Relationships xmlns="${rel}"><Relationship Id="a" Type="${rid}/${kind}" Target="../${target}"/></Relationships>`);
        entries.push(['xl/worksheets/_rels/one.xml.rels', link('drawing', 'drawings/d.xml')],
            ['xl/drawings/d.xml', asciiBytes(`<drawing xmlns:c="${chart}" xmlns:r="${rid}"><c:chart r:id="a"/></drawing>`)],
            ['xl/drawings/_rels/d.xml.rels', link('chart', 'charts/c.xml')],
            ['xl/charts/c.xml', asciiBytes(`<c:chartSpace xmlns:c="${chart}"><c:chart><c:plotArea><c:barChart>
                <c:ser><c:tx><c:strRef><c:f>${chartSource}</c:f></c:strRef></c:tx></c:ser>
                </c:barChart></c:plotArea></c:chart></c:chartSpace>`)]);
    }
    if (details) {
        const rewrite = (path, search, replacement) => {
            const row = entries.find(([part]) => part === path);
            const xml = new TextDecoder().decode(row[1]);
            assert.ok(xml.includes(search));
            row[1] = asciiBytes(xml.replace(search, replacement));
        };
        rewrite('xl/workbook.xml', '<sheets>', '<fileVersion appName="PrivateBuild" rupBuild="573"/><sheets>');
        rewrite('[Content_Types].xml', '</Types>',
            '<Override PartName="/xl/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/></Types>');
        rewrite('xl/_rels/workbook.xml.rels', '</Relationships>',
            `<Relationship Id="t" Type="${rid}/theme" Target="/xl/theme/theme1.xml"/></Relationships>`);
        const slots = 'dk1 lt1 dk2 lt2 accent1 accent2 accent3 accent4 accent5 accent6 hlink folHlink'.split(' ');
        const palette = slots.map(tag => `<a:${tag}><a:srgbClr val="156FA1"/></a:${tag}>`).join('');
        entries.push(['xl/theme/theme1.xml', asciiBytes(`<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
            <a:themeElements><a:clrScheme name="PrivatePalette">${palette}</a:clrScheme></a:themeElements></a:theme>`)]);
    }
    return storedZip(entries);
}

function storedZip(entries) {
    const localParts = [];
    const centralParts = [];
    let offset = 0;

    for (const [name, data] of entries) {
        const nameBytes = asciiBytes(name);
        const crc = crc32(data);
        const local = new Uint8Array(30 + nameBytes.length);
        writeU32(local, 0, 0x04034b50);
        writeU16(local, 4, 20);
        writeU16(local, 6, 0x0800);
        writeU16(local, 8, 0);
        writeU32(local, 14, crc);
        writeU32(local, 18, data.length);
        writeU32(local, 22, data.length);
        writeU16(local, 26, nameBytes.length);
        local.set(nameBytes, 30);
        localParts.push(local, data);

        const central = new Uint8Array(46 + nameBytes.length);
        writeU32(central, 0, 0x02014b50);
        writeU16(central, 4, 20);
        writeU16(central, 6, 20);
        writeU16(central, 8, 0x0800);
        writeU16(central, 10, 0);
        writeU32(central, 16, crc);
        writeU32(central, 20, data.length);
        writeU32(central, 24, data.length);
        writeU16(central, 28, nameBytes.length);
        writeU32(central, 42, offset);
        central.set(nameBytes, 46);
        centralParts.push(central);

        offset += local.length + data.length;
    }

    const centralOffset = offset;
    const centralSize = centralParts.reduce((sum, part) => sum + part.length, 0);
    const eocd = new Uint8Array(22);
    writeU32(eocd, 0, 0x06054b50);
    writeU16(eocd, 8, entries.length);
    writeU16(eocd, 10, entries.length);
    writeU32(eocd, 12, centralSize);
    writeU32(eocd, 16, centralOffset);

    return concatBytes([...localParts, ...centralParts, eocd]);
}

function writeU16(data, offset, value) {
    data[offset] = value & 0xff;
    data[offset + 1] = (value >>> 8) & 0xff;
}

function writeU32(data, offset, value) {
    data[offset] = value & 0xff;
    data[offset + 1] = (value >>> 8) & 0xff;
    data[offset + 2] = (value >>> 16) & 0xff;
    data[offset + 3] = (value >>> 24) & 0xff;
}

const CRC32_TABLE = (() => {
    const table = new Uint32Array(256);
    for (let i = 0; i < table.length; i++) {
        let value = i;
        for (let bit = 0; bit < 8; bit++) {
            value = value & 1 ? 0xedb88320 ^ (value >>> 1) : value >>> 1;
        }
        table[i] = value >>> 0;
    }
    return table;
})();

function crc32(data) {
    let crc = 0xffffffff;
    for (const byte of data) {
        crc = CRC32_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
    }
    return (crc ^ 0xffffffff) >>> 0;
}

test('export names omit source identifiers unless explicitly requested', () => {
    const file = { name: 'Patient_123.jpg', type: 'jpeg' };
    assert.equal(exportName(file, 0), 'file-1.jpg');
    assert.equal(exportName(file, 2, true), 'Patient_123_clean.jpg');
    assert.equal(exportName({ name: 'Private.Address', type: 'pdf' }, 1, false), 'file-2.pdf');
    assert.equal(exportName({ name: 'Interview.OPUS', type: 'ogg' }, 2), 'file-3.opus');
});
