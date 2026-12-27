import { removalsMatch, validRemovals, workbookDetail } from './content-options.js';
import { CHART_REVIEW, formulaReview, requiresFormulaApproval } from './metadata-summary.js';

const noop = () => {};
const SHEET_RISK = 'acknowledgeHiddenSheetRisk';

// Keep the hold if an offline update briefly pairs this UI with an older
// worker that reports the warning but has no corresponding approval field.
export function requiredDocumentChange(analysis) {
    return analysis.requiredChange ?? (requiresFormulaApproval(formulaReview(analysis.metadata)) ? SHEET_RISK : null);
}

// Only allow changes the UI can describe for this particular file type.
// The processor checks the file contents and the matching approval again.
export function documentChangeLabel(file) {
    if (file.optionalChange != null) {
        return file.requiredChange == null && ['odt', 'ods', 'odp'].includes(file.type) &&
            file.optionalChange === 'replaceOdfReviewers'
            ? 'Replace reviewer names with numbers. Edit colors may change. Dates and deleted text stay.'
            : '';
    }
    if (file.type === 'pdf' && file.requiredChange === 'removePdfAttachments') {
        return 'Remove attachments and file references from this PDF copy.';
    }
    if (file.type === 'docx' && file.requiredChange === 'acceptWordRevisions') {
        return 'Accept tracked edits in this Word copy, including deletions.';
    }
    if (file.type === 'xlsx' && file.requiredChange === SHEET_RISK) {
        if (formulaReview(file.metadata)?.name === CHART_REVIEW) {
            return 'Allow this copy in downloads and ZIPs. Chart labels may reveal names or values.';
        }
        return 'Allow this copy in downloads and ZIPs. Recipients can read any hidden sheets.';
    }
    return '';
}

export function canProcessFile(file) {
    if (file.status !== 'pending' || !validRemovals(file)) return false;
    if (file.requiredChange === SHEET_RISK && file.removals?.some(item => !workbookDetail(item))) return false;
    if (file.requiredChange == null && file.approvedChange == null) return true;
    return Boolean(documentChangeLabel(file)) &&
        file.approvedChange === (file.requiredChange ?? file.optionalChange);
}

function sameFormulaReview(file, source, verification) {
    const before = formulaReview(source);
    const after = formulaReview(verification);
    const held = requiresFormulaApproval(after);
    return before?.name === after?.name && before?.value === after?.value &&
        held === (file.requiredChange === SHEET_RISK);
}

function approvalMatches(file) {
    return (file.requiredChange === SHEET_RISK) === (file.approvedChange === SHEET_RISK);
}

function verifiedWorkbook(file) {
    const { originalMetadata, verification } = file;
    return [originalMetadata, verification].every(scan =>
        scan?.file_type === 'xlsx' && Array.isArray(scan.metadata_found)) &&
        sameFormulaReview(file, originalMetadata, verification);
}

// Only this exact, re-scanned workbook can be put back on hold and released
// again. A missing scan or a changed warning requires a fresh review.
export function workbookDownloadApproval(file) {
    if (file?.type !== 'xlsx' || !file.cleanedData?.byteLength || file.status !== 'warning' ||
        file.requiredChange !== SHEET_RISK || !verifiedWorkbook(file)) return null;
    if (file.approvedChange === null) return 'held';
    return file.approvedChange === SHEET_RISK ? 'allowed' : null;
}

// Recheck the per-file approval at the download boundary as well as when
// accepting the worker result. Never treat a different copy as approved.
export function canDownloadFile(file) {
    if (!file?.cleanedData?.byteLength) return false;
    if (file.type !== 'xlsx') return file.verification?.file_type !== 'xlsx';
    if (file.requiredChange === SHEET_RISK) return workbookDownloadApproval(file) === 'allowed';
    return verifiedWorkbook(file) && approvalMatches(file);
}

// Filter on the copy. Hidden sheets may still contain private data when
// there is no known link or when a fixed IF skips the hidden cell.
export function flaggedWorkbook(file) {
    const scan = file.verification;
    return scan?.file_type === 'xlsx' && Boolean(formulaReview(scan) ||
        scan.metadata_found?.some(e => e.category === 'Limited verification' && e.name === 'Hidden worksheets'));
}

export function forgetFileMessage(id) {
    return { type: 'forget', id };
}

export function applyAnalysisFailure(file, error) {
    if (error?.fileType && error.fileType !== 'unknown') {
        file.type = error.fileType;
    }
    file.sourceFile = null;
    file.visualSourceFile = null;
    file.visualSourceDimensions = null;
    file.cleanedVisualDimensions = null;
    file.status = 'error';
    file.errorMessage = error?.message;
    return forgetFileMessage(file.id);
}

export function applyProcessSuccess(file, result, isVisualVerificationType) {
    if (!removalsMatch(file.removals, result.appliedRemovals)) {
        throw new Error('Could not confirm the selected removals. No download was created.');
    }
    if (!Array.isArray(result.verification?.metadata_found) ||
        result.verification.file_type !== file.type || !result.cleanedBuffer?.byteLength) {
        throw new Error('Could not re-scan the copy. No download was created.');
    }
    // Both held and inactive references must survive the re-scan unchanged.
    if (!sameFormulaReview(file, file.metadata, result.verification) || !approvalMatches(file)) {
        throw new Error('Could not confirm the workbook review. No download was created.');
    }
    file.cleanedData = new Uint8Array(result.cleanedBuffer);
    file.cleanedSize = file.cleanedData.byteLength;
    file.verification = result.verification;
    file.metadata = result.verification;
    file.visualSourceFile = isVisualVerificationType(file.type) ? file.sourceFile : null;
    file.visualSourceDimensions = null;
    file.cleanedVisualDimensions = null;
    file.sourceFile = null;
    // 'done' describes what the re-scan found. It cannot certify anonymity.
    file.status = result.verification.metadata_found.length === 0 ? 'done' : 'warning';
}

export function applyProcessFailure(file, error) {
    file.errorMessage = error?.message;
    file.cleanedData = null;
    file.cleanedSize = null;
    file.verification = null;
    file.sourceFile = null;
    file.visualSourceFile = null;
    file.visualSourceDimensions = null;
    file.cleanedVisualDimensions = null;
    file.status = 'error';
    return forgetFileMessage(file.id);
}

export function clearFileCollection(files, {
    revokeVisualProof = noop,
    postWorkerControl = noop,
    clearDropFeedback = noop,
    resetMetadataModal = noop,
    renderFileList = noop,
    updateActions = noop
} = {}) {
    for (const file of files.values()) {
        revokeVisualProof(file);
    }
    files.clear();
    postWorkerControl({ type: 'clear' });
    clearDropFeedback();
    resetMetadataModal({ restoreFocus: false });
    renderFileList();
    updateActions();
}

export function removeFileRecord(files, id, {
    revokeVisualProof = noop,
    postWorkerControl = noop,
    fileRowElement = () => null,
    shouldResetMetadataModal = () => false,
    resetMetadataModal = noop,
    updateActions = noop
} = {}) {
    const file = files.get(id);
    if (file) revokeVisualProof(file);
    files.delete(id);
    postWorkerControl(forgetFileMessage(id));
    fileRowElement(id)?.remove();
    if (shouldResetMetadataModal(id)) {
        resetMetadataModal({ restoreFocus: false });
    }
    updateActions();
}
