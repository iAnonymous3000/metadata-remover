export const CHART_REVIEW = 'Chart data needs review';
const HIDDEN_REFERENCES = 'Hidden-sheet references';
const INCOMPLETE_FORMULAS = 'Formula check incomplete';
const INACTIVE_REFERENCE = 'Inactive hidden-sheet reference';

export function formulaReview(metadata) {
    if (metadata?.file_type !== 'xlsx' || !Array.isArray(metadata.metadata_found)) return;
    let inactive;
    for (const entry of metadata.metadata_found) {
        if (entry.category !== 'Limited verification') continue;
        if (entry.name === HIDDEN_REFERENCES || entry.name === INCOMPLETE_FORMULAS ||
            entry.name === CHART_REVIEW) return entry;
        if (entry.name === INACTIVE_REFERENCE) inactive = entry;
    }
    return inactive;
}

export function requiresFormulaApproval(warning) {
    return Boolean(warning && warning.name !== INACTIVE_REFERENCE);
}

// The address comes only from the current source scan. A combined review
// must never suggest a calculation that could expose a hidden dependency.
function textFormulaCell(file) {
    if (typeof file.calcTextCell !== 'string' || file.requiredChange ||
        formulaReview(file.metadata) || formulaReview(file.verification)) return '';
    const match = /^([A-Z]{1,3})([1-9][0-9]{0,6})$/.exec(file.calcTextCell);
    if (!match || (match[1].length === 3 && match[1] > 'XFD') || Number(match[2]) > 1048576) return '';
    return file.calcTextCell;
}

// The original file gives clues about Calc's handling of saved results. Keep this
// notice separate from the metadata re-scan and the hidden-sheet decision.
export function calcOpeningNote(file) {
    if (file.type !== 'xlsx') return '';
    switch (file.calcOnOpen) {
        case 'zero':
            return 'Removing the application name from document properties can make LibreOffice Calc recalculate saved zeros when the copy opens.';
        case 'text': {
            const results = file.calcAlsoZero === true ? 'saved text and zeros' : 'saved text';
            if (requiresFormulaApproval(formulaReview(file.metadata))) {
                return `LibreOffice Calc may recalculate ${results} on opening even if both previews match.`;
            }
            return `Removing the application name from document properties can make LibreOffice Calc recalculate ${results} on opening.`;
        }
        case 'manual': {
            const cell = textFormulaCell(file);
            if (cell) {
                return `In manual mode, choosing No at LibreOffice Calc’s recalculation prompt may show 0 instead of saved text. In a copy, select ${cell} and choose Data → Calculate → Recalculate.`;
            }
            return 'In manual mode, LibreOffice Calc may recalculate on opening or show zero in place of saved text. A displayed zero may be temporary.';
        }
        case 'blank':
        case 'manualBlank': {
            const mode = file.calcOnOpen === 'manualBlank' ? ', even in manual mode' : '';
            return `A reference to an empty cell can show 0 in both files. In LibreOffice Calc, ISNUMBER may change from TRUE to FALSE${mode}.`;
        }
        default:
            return '';
    }
}

// Based on the source only. Never copy untrusted XML, sheet names or values
// into the file row, confirmation or download description.
export function printPreviewNote(file) {
    if (file.type !== 'xlsx') return '';
    const notes = [];
    if (file.calcLayout === 'rowHeights') {
        notes.push('Removing app details can change row heights and page breaks in LibreOffice Calc.');
    } else if (file.calcLayout === 'incomplete') {
        notes.push('Some row heights could not be checked. Page breaks may change in LibreOffice Calc.');
    }
    if (file.chartMayChange === true) {
        notes.push(formulaReview(file.metadata)?.name === CHART_REVIEW
            ? 'The chart may also change color or appear blank.'
            : 'Excel or Calc may change chart colors or labels, including names from hidden cells. A chart using hidden rows or columns may appear blank even when the data remains.');
    }
    return notes.length ? notes.join(' ') + ' Compare print previews with the original.' : '';
}

export function calcDownloadNote(selection) {
    const affected = selection.filter(file => file.verification?.file_type === 'xlsx' && calcOpeningNote(file));
    const count = affected.length;
    if (!count) return '';
    const label = count === 1 ? '1 workbook' : `${count} workbooks`;
    let check = 'Compare results before sharing.';
    if (affected.some(file => requiresFormulaApproval(formulaReview(file.verification)))) {
        check = 'Keep workbooks with private data on hold.';
    }
    if (affected.some(file => file.calcOnOpen === 'blank' || file.calcOnOpen === 'manualBlank')) {
        check = 'Check formulas that use a displayed zero, even if it looks unchanged.';
    }
    return `LibreOffice Calc may show different results in ${label} on first open. ${check}`;
}

// Only the final scan of the chosen downloads counts. Do not put any file,
// sheet or cell contents in a shared batch prompt.
export function formulaDownloadWarnings(selection) {
    let linked = 0;
    let incomplete = 0;
    let inactive = 0;
    let charts = 0;
    for (const file of selection) {
        const warning = formulaReview(file.verification);
        if (warning?.name === HIDDEN_REFERENCES) linked++;
        if (warning?.name === INCOMPLETE_FORMULAS) incomplete++;
        if (warning?.name === INACTIVE_REFERENCE) inactive++;
        if (warning?.name === CHART_REVIEW) charts++;
    }
    const messages = [];
    const count = n => n === 1 ? '1 workbook' : `${n} workbooks`;
    if (linked) messages.push(`Visible sheets in ${count(linked)} reference hidden sheets.`);
    if (incomplete) messages.push(`Some references in ${count(incomplete)} could not be checked.`);
    if (inactive) messages.push(`Hidden data remains in ${count(inactive)} even though a fixed IF formula skips it.`);
    if (charts) messages.push(`Charts in ${count(charts)} may reveal hidden names or values, including on printed pages.`);
    if (linked || incomplete) messages.push('LibreOffice or Excel may reveal hidden data even when both previews look identical. Recalculating one cell can update others.');
    return messages;
}

export function metadataSummary(entries) {
    if (entries.length === 0) {
        return 'No supported fields detected';
    }

    const labels = [];
    const seen = new Set();
    const summaries = entries
        .map(metadataEntrySummary)
        .filter(Boolean)
        .sort((a, b) => a.priority - b.priority);

    for (const summary of summaries) {
        const key = summary.label.toLowerCase();
        if (seen.has(key)) continue;
        seen.add(key);
        labels.push(summary.label);
    }

    if (labels.length === 0) {
        const entryText = entries.length === 1 ? 'entry' : 'entries';
        return `${entries.length} metadata ${entryText}`;
    }

    const visible = labels.slice(0, 3);
    const hidden = labels.length - visible.length;
    if (hidden > 0) {
        visible.push(`${hidden} more`);
    }

    return visible.join(' / ');
}

export function groupMetadataEntriesByCategory(entries) {
    const grouped = new Map();
    for (const entry of entries) {
        const category = String(entry.category);
        const categoryEntries = grouped.get(category);
        if (categoryEntries) {
            categoryEntries.push(entry);
        } else {
            grouped.set(category, [entry]);
        }
    }
    return grouped;
}

function metadataEntrySummary(entry) {
    const category = String(entry.category || '');
    const name = String(entry.name || '');
    // Avoid displaying coordinates, personal names and device identifiers in
    // the list. Values are available when the user opens the file details.
    const haystack = `${category} ${name}`.toLowerCase();

    if (category.toLowerCase() === 'limited verification') {
        return { priority: 30, label: 'limited verification' };
    }
    if (haystack.includes('gps') || haystack.includes('location')) {
        return { priority: 1, label: 'GPS location' };
    }
    if (category === 'Attachment') {
        return { priority: 2, label: 'attachments' };
    }
    if (category === 'Tracked text edits') {
        return { priority: 2, label: 'tracked edits' };
    }
    if (haystack.includes('content credentials') || haystack.includes('c2pa') || haystack.includes('jumb')) {
        return { priority: 2, label: 'Content Credentials' };
    }
    if (haystack.includes('camera model')) {
        return { priority: 3, label: 'camera model' };
    }
    if (haystack.includes('date') || haystack.includes('time')) {
        return { priority: 5, label: 'timestamp' };
    }
    if (haystack.includes('camera make')) {
        return { priority: 6, label: 'camera make' };
    }
    if (haystack.includes('comment') || haystack.includes('review')) {
        return { priority: 7, label: 'comments/review data' };
    }
    if (haystack.includes('author') || haystack.includes('creator') || haystack.includes('producer')) {
        return { priority: 8, label: 'author/creator data' };
    }
    if (haystack.includes('embedded artwork') || haystack.includes('attached picture')) {
        return { priority: 9, label: 'embedded audio artwork' };
    }
    if (haystack.includes('apev2') || haystack.includes('lyrics3') || haystack.includes('unsupported audio metadata')) {
        return { priority: 10, label: 'audio tail metadata' };
    }
    if (haystack.includes('audio metadata') || haystack.includes('id3')) {
        return { priority: 11, label: 'ID3/audio metadata' };
    }
    if (haystack.includes('embedded image metadata')) {
        return { priority: 12, label: 'embedded image metadata' };
    }
    if (haystack.includes('epub metadata')) {
        return { priority: 13, label: 'EPUB package metadata' };
    }
    if (category === 'Document properties') {
        return { priority: 14, label: 'document properties' };
    }
    if (haystack.includes('exif')) {
        return { priority: 20, label: 'EXIF data' };
    }
    if (haystack.includes('xmp')) {
        return { priority: 21, label: 'XMP data' };
    }
    if (haystack.includes('jfif') || /\bapp(?:1[0-5]|[0-9])\b/.test(haystack)) {
        return { priority: 22, label: 'JPEG app metadata' };
    }
    if (haystack.includes('trailing')) {
        return { priority: 23, label: 'trailing data' };
    }

    return { priority: 50, label: 'other fields' };
}
