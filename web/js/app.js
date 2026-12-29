import { describeOptions, selectedContent, selectRemoval, workbookDetail } from './content-options.js';
import {
    applyAnalysisFailure,
    applyProcessFailure,
    applyProcessSuccess,
    canDownloadFile,
    canProcessFile,
    clearFileCollection,
    flaggedWorkbook,
    documentChangeLabel,
    removeFileRecord,
    requiredDocumentChange,
    workbookDownloadApproval
} from './file-lifecycle.js';
import { exportName, uniqueFilename } from './download-names.js';
import {
    calcDownloadNote,
    calcOpeningNote,
    printPreviewNote,
    formulaDownloadWarnings,
    CHART_REVIEW,
    formulaReview,
    requiresFormulaApproval,
    groupMetadataEntriesByCategory,
    metadataSummary
} from './metadata-summary.js';
import {
    imageDimensionsFromBlob,
    imageDimensionsFromBytes,
    retainedFileBytesForBudget,
    sourceFileBytesForBudget,
    VISUAL_PIXEL_COMPARE_MAX,
    VISUAL_PROOF_BUDGET_OPTIONS,
    VISUAL_THUMBNAIL_MAX_HEIGHT,
    VISUAL_THUMBNAIL_MAX_WIDTH,
    visualVerificationTransientBytesForBudget
} from './memory-budget.js';
import { renderMetadataModalInto, resetMetadataModalElement } from './metadata-modal.js';
import { createSampleJpegFile } from './sample-jpeg.js';
import {
    budgetSkippedVisualProof,
    createVisualVerificationQueue,
    isBudgetSkippedVisualProof,
    isUnavailableVisualProof,
    unavailableVisualProof
} from './visual-verification-queue.js';

// Best-effort direct-open guard for the GitHub Pages build. A real
// clickjacking block requires a frame-ancestors response header.
const isFramed = window.self !== window.top;
const MAX_FILE_BYTES = 100 * 1024 * 1024;
const BASE_MEMORY_BUDGET_BYTES = 512 * 1024 * 1024;
const MIN_MEMORY_BUDGET_BYTES = 128 * 1024 * 1024;
const VISUAL_VERIFICATION_CONCURRENCY = 1;
const VISUAL_UNAVAILABLE_RETRY_LIMIT = 1;
const ACTIVE_WORKER_SOURCE_COPY_FACTOR = 2;
const VISUAL_RASTER_TYPES = new Set(['jpeg', 'png', 'webp', 'avif', 'gif']);

let wasmReady = false;
let requestId = 0;
const files = new Map();
const pendingRequests = new Map();
let queuedFiles = [];
let addFilesChain = Promise.resolve();
let fileCollectionGeneration = 0;
let worker = null;
let workerReadyPromise = Promise.resolve();
let resolveWorkerReady = null;
let rejectWorkerReady = null;
let workerRestarting = false;
let processorUnavailable = false;
let dragDepth = 0;
let activeVisualVerificationTransientBytes = 0;
let budgetRetryTimer = null;
let processingBatch = false;
let activeZip = null;
const visualVerificationQueue = createVisualVerificationQueue({
    concurrency: VISUAL_VERIFICATION_CONCURRENCY
});

// DOM Elements
const dropZone = document.getElementById('drop-zone');
const dropFeedback = document.getElementById('drop-feedback');
const fileInput = document.getElementById('file-input');
const fileList = document.getElementById('file-list');
const actions = document.getElementById('actions');
const processBtn = document.getElementById('process-btn');
const downloadAllBtn = document.getElementById('download-all-btn');
const keepNames = document.getElementById('keep-names');
const excludeWorkbooks = document.getElementById('exclude-workbooks');
const zipExclusionLabel = document.getElementById('zip-exclusion-label');
const documentNotice = document.getElementById('document-notice');
const removalDialog = document.getElementById('removal-dialog');
const removalList = document.getElementById('removal-list');
const removalTitle = document.getElementById('removal-title');
const removalCancel = document.getElementById('removal-cancel');
const removalConfirm = document.getElementById('removal-confirm');
// A cached page from a previous release can load newer scripts. Never offer
// a destructive choice if any part of its confirmation UI is unavailable.
const canReviewContent = Boolean(removalList && removalTitle && removalCancel && removalConfirm &&
    document.getElementById('removal-help') && typeof removalDialog?.showModal === 'function');
const clearBtn = document.getElementById('clear-btn');
const sampleBtn = document.getElementById('sample-btn');
const modal = document.getElementById('modal');
const modalBody = document.getElementById('modal-body');
const modalClose = document.querySelector('.modal-close');
const srStatus = document.getElementById('sr-status');
let lastFocusedElement = null;

clearDropFeedback();
if (isFramed) {
    bustFrame();
    showLoadError('Open Metadata Remover directly in a new tab to clean files safely.');
} else {
    startWorker();
}

function bustFrame() {
    try {
        window.top.location = window.self.location.href;
    } catch {
        document.documentElement.classList.add('framed');
    }
}

function startWorker() {
    wasmReady = false;
    processorUnavailable = false;
    fileInput.disabled = false;
    if (sampleBtn) sampleBtn.disabled = false;
    workerReadyPromise = new Promise((resolve, reject) => {
        resolveWorkerReady = resolve;
        rejectWorkerReady = reject;
    });

    worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });
    worker.addEventListener('message', handleWorkerMessage);
    worker.addEventListener('error', handleWorkerError);
    worker.addEventListener('messageerror', handleWorkerError);
    workerReadyPromise.catch(() => {});
}

function handleWorkerError(event) {
    const message = event.message || 'The file processor stopped unexpectedly.';
    console.error('Worker failed:', message);

    if (wasmReady) {
        restartWorker('The file processor recovered from an unexpected error.');
    } else {
        workerRestarting = false;
        rejectWorkerReady?.(new Error(message));
        rejectPendingRequests(new Error(message));
        showLoadError('Failed to start the file processor. Please refresh or try a different browser.');
    }
}

function restartWorker(message) {
    if (workerRestarting) {
        return workerReadyPromise;
    }

    workerRestarting = true;
    wasmReady = false;
    dropZone.classList.remove('ready');
    if (message) {
        dropFeedback.textContent = message;
        dropFeedback.classList.add('visible');
    }
    rejectPendingRequests(new Error(message || 'The file processor restarted.'));

    worker?.terminate();
    startWorker();
    workerReadyPromise.catch((error) => {
        workerRestarting = false;
        showLoadError(error.message || 'Failed to restart the file processor.');
    });
    return workerReadyPromise;
}

function rejectPendingRequests(error) {
    for (const { reject } of pendingRequests.values()) {
        reject(error);
    }
    pendingRequests.clear();
}

function postWorkerControl(message) {
    try {
        worker?.postMessage(message);
    } catch (e) {
        console.warn('Unable to send worker control message:', e);
    }
}

// Event Listeners
dropZone.addEventListener('click', (e) => {
    if (processorUnavailable) return;
    if (e.target.tagName !== 'LABEL') fileInput.click();
});
window.addEventListener('dragenter', handleDragEnter);
window.addEventListener('dragover', handleDragOver);
window.addEventListener('dragleave', handleDragLeave);
window.addEventListener('drop', handleDrop);
fileInput.addEventListener('change', handleFileSelect);
processBtn.addEventListener('click', processAllFiles);
if (canReviewContent) {
    removalCancel.addEventListener('click', () => removalDialog.close('cancel'));
    removalConfirm.addEventListener('click', () => removalDialog.close('remove'));
}
downloadAllBtn.addEventListener('click', downloadAllFiles);
keepNames.addEventListener('change', cancelActiveZipDownload);
excludeWorkbooks?.addEventListener('change', () => {
    cancelActiveZipDownload();
    for (const label of fileList.querySelectorAll('.zip-omitted')) {
        label.hidden = !excludeWorkbooks.checked;
    }
    updateActions();
});
clearBtn.addEventListener('click', clearAllFiles);
sampleBtn?.addEventListener('click', loadSampleFile);
modalClose.addEventListener('click', closeModal);
modal.addEventListener('click', (e) => {
    if (e.target === modal) closeModal();
});
document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') closeModal();
    if (e.key === 'Tab' && !modal.classList.contains('hidden')) trapModalFocus(e);
});
dropZone.addEventListener('keydown', (e) => {
    if (processorUnavailable) return;
    if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        fileInput.click();
    }
});

function handleWorkerMessage(event) {
    const message = event.data;

    if (message.type === 'ready' && message.supportsDocumentApproval && message.supportsContentRemoval) {
        wasmReady = true;
        processorUnavailable = false;
        workerRestarting = false;
        fileInput.disabled = false;
        if (sampleBtn) sampleBtn.disabled = false;
        dropZone.classList.add('ready');
        resolveWorkerReady?.();
        registerServiceWorker();
        updateActions();
        flushQueuedFiles();
        return;
    }

    if (message.type === 'fatal' || message.type === 'ready') {
        registerServiceWorker();
        const error = new Error(message.error || 'The file processor is out of date. Reload while online to update it.');
        wasmReady = false;
        workerRestarting = false;
        dropZone.classList.remove('ready');
        rejectWorkerReady?.(error);
        rejectPendingRequests(error);
        showLoadError(error.message);
        return;
    }

    if (!message.requestId || !pendingRequests.has(message.requestId)) {
        return;
    }

    const pending = pendingRequests.get(message.requestId);
    if (message.type === 'zip-progress') {
        pending.onProgress?.(message);
        return;
    }

    const { resolve, reject } = pending;
    pendingRequests.delete(message.requestId);

    if (message.type === 'failed') {
        const error = new Error(message.error || 'Processing failed');
        error.fileType = message.fileType;
        reject(error);
        if (message.fatal) {
            restartWorker('The file processor recovered from a fatal file error. Re-add any failed file to try again.');
        }
    } else {
        resolve(message);
    }
}

async function sendWorkerMessage(type, payload = {}, {
    onProgress = null,
    onRequestId = null
} = {}) {
    if (!wasmReady) {
        await workerReadyPromise;
    }

    return new Promise((resolve, reject) => {
        const id = ++requestId;
        pendingRequests.set(id, { resolve, reject, onProgress });
        onRequestId?.(id);
        try {
            worker.postMessage({ type, requestId: id, ...payload });
        } catch (e) {
            pendingRequests.delete(id);
            reject(e);
        }
    });
}

function showLoadError(message) {
    wasmReady = false;
    processorUnavailable = true;
    queuedFiles = [];
    fileCollectionGeneration += 1;
    fileInput.disabled = true;
    if (sampleBtn) sampleBtn.disabled = true;
    clearDragState();
    dropZone.innerHTML = `
        <div class="drop-zone-content error">
            <p>${escapeHtml(message)}</p>
        </div>
    `;
    updateActions();
}

function handleDragEnter(e) {
    if (processorUnavailable) {
        if (isFileDrag(e)) e.preventDefault();
        return;
    }
    if (!isFileDrag(e)) return;
    e.preventDefault();
    dragDepth += 1;
    document.body.classList.add('file-drag-active');
    dropZone.classList.add('drag-over');
}

function handleDragOver(e) {
    if (processorUnavailable) {
        if (isFileDrag(e)) {
            e.preventDefault();
            if (e.dataTransfer) e.dataTransfer.dropEffect = 'none';
        }
        return;
    }
    if (!isFileDrag(e)) return;
    e.preventDefault();
    if (e.dataTransfer) {
        e.dataTransfer.dropEffect = 'copy';
    }
    document.body.classList.add('file-drag-active');
    dropZone.classList.add('drag-over');
}

function handleDragLeave(e) {
    if (!isFileDrag(e)) return;
    e.preventDefault();
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0 || didDragLeaveWindow(e)) clearDragState();
}

function handleDrop(e) {
    if (processorUnavailable) {
        if (isFileDrag(e)) {
            e.preventDefault();
            clearDragState();
            showDropFeedback('The local file processor is unavailable. Refresh the page to try again.');
        }
        return;
    }
    if (!isFileDrag(e)) return;
    e.preventDefault();
    const droppedFiles = Array.from(e.dataTransfer?.files || []);
    clearDragState();
    if (droppedFiles.length > 0) addFiles(droppedFiles);
}

function isFileDrag(e) {
    return Array.from(e.dataTransfer?.types || []).includes('Files');
}

function didDragLeaveWindow(e) {
    return e.clientX <= 0
        || e.clientY <= 0
        || e.clientX >= window.innerWidth
        || e.clientY >= window.innerHeight;
}

function clearDragState() {
    dragDepth = 0;
    document.body.classList.remove('file-drag-active');
    dropZone.classList.remove('drag-over');
}

function handleFileSelect(e) {
    if (processorUnavailable) {
        fileInput.value = '';
        return;
    }
    addFiles(Array.from(e.target.files));
    fileInput.value = '';
}

async function loadSampleFile() {
    if (!sampleBtn || processorUnavailable) return;

    sampleBtn.disabled = true;
    try {
        clearDropFeedback();
        const sampleFile = await createSampleJpegFile();
        await addFiles([sampleFile]);
    } catch (e) {
        showDropFeedback(e.message || 'Unable to create the sample JPEG.');
    } finally {
        sampleBtn.disabled = processorUnavailable;
    }
}

function addFiles(newFiles) {
    const filesToAdd = Array.from(newFiles);
    if (processorUnavailable) {
        showDropFeedback('The local file processor is unavailable. Refresh the page to try again.');
        return Promise.resolve();
    }
    if (!wasmReady) {
        queueFiles(filesToAdd);
        return Promise.resolve();
    }

    const generation = fileCollectionGeneration;
    addFilesChain = addFilesChain.then(
        () => addFilesNow(filesToAdd, generation),
        () => addFilesNow(filesToAdd, generation)
    );
    return addFilesChain;
}

async function addFilesNow(newFiles, generation) {
    if (generation !== fileCollectionGeneration) {
        return;
    }

    const filesToCheck = Array.from(newFiles);
    const memoryFiltered = filterByMemoryBudget(filesToCheck, candidateSourceFileBytes);
    const filesToAnalyze = memoryFiltered.accepted;

    const feedbackMessages = [];
    if (memoryFiltered.rejected.length > 0) {
        feedbackMessages.push(memoryLimitMessage(memoryFiltered.rejected, memoryFiltered.budget));
    }

    if (feedbackMessages.length > 0) {
        showDropFeedback(feedbackMessages.join(' '));
    } else {
        clearDropFeedback();
    }

    for (const file of filesToAnalyze) {
        if (generation !== fileCollectionGeneration) {
            break;
        }

        const id = crypto.randomUUID();
        const record = {
            id,
            name: file.name,
            size: file.size,
            sourceFile: file,
            type: 'unknown',
            metadata: emptyMetadata('unknown'),
            originalMetadata: emptyMetadata('unknown'),
            verification: null,
            status: 'loading',
            requiredChange: null,
            optionalChange: null,
            approvedChange: null,
            contentOptions: [],
            removals: [],
            choiceVersion: 0,
            cleanedData: null,
            cleanedSize: null,
            visualProof: null,
            visualProofPromise: null,
            visualProofGeneration: 0,
            visualProofAbortController: null,
            visualUnavailableRetryCount: 0,
            visualSourceFile: null,
            visualSourceDimensions: null,
            cleanedVisualDimensions: null,
            errorMessage: null
        };
        files.set(id, record);
        upsertFileRow(id);
        updateActions();

        if (file.size > MAX_FILE_BYTES) {
            record.status = 'error';
            record.sourceFile = null;
            record.errorMessage = `File exceeds the ${formatSize(MAX_FILE_BYTES)} limit.`;
            upsertFileRow(id);
            updateActions();
            continue;
        }

        try {
            const result = await sendWorkerMessage('analyze', { id, file });
            if (generation !== fileCollectionGeneration) {
                postWorkerControl({ type: 'forget', id });
                continue;
            }
            const current = files.get(id);
            if (!current) {
                postWorkerControl({ type: 'forget', id });
                continue;
            }
            current.type = result.fileType;
            current.metadata = result.metadata;
            current.originalMetadata = result.metadata;
            current.calcOnOpen = result.calcOnOpen;
            current.calcTextCell = result.calcTextCell;
            current.chartMayChange = result.chartMayChange === true;
            current.calcLayout = result.calcLayout;
            current.calcAlsoZero = result.calcAlsoZero === true;
            current.requiredChange = requiredDocumentChange(result);
            current.optionalChange = result.optionalChange ?? null;
            current.contentOptions = describeOptions(current.type, result.contentOptions);
            if ((current.requiredChange != null || current.optionalChange != null) && !documentChangeLabel(current)) {
                throw new Error('Cannot describe this document change. No copy was created.');
            }
            current.status = 'pending';
        } catch (e) {
            if (generation !== fileCollectionGeneration) {
                postWorkerControl({ type: 'forget', id });
                continue;
            }
            const current = files.get(id);
            if (!current) {
                postWorkerControl({ type: 'forget', id });
                continue;
            }
            postWorkerControl(applyAnalysisFailure(current, e));
        }

        upsertFileRow(id);
        refreshMetadataModal(id);
        updateActions();
    }

    if (generation === fileCollectionGeneration) {
        announce(addedSummary(filesToAnalyze.length));
    }
}

function queueFiles(newFiles) {
    if (newFiles.length === 0) return;
    const memoryFiltered = filterByMemoryBudget(newFiles, queuedSourceFileBytes);
    queuedFiles.push(...memoryFiltered.accepted);

    const messages = [];
    if (queuedFiles.length > 0) {
        const fileText = queuedFiles.length === 1 ? 'file' : 'files';
        messages.push(`Queued ${queuedFiles.length} ${fileText} until the local processor is ready.`);
    }
    if (memoryFiltered.rejected.length > 0) {
        messages.push(memoryLimitMessage(memoryFiltered.rejected, memoryFiltered.budget));
    }

    if (messages.length > 0) {
        showDropFeedback(messages.join(' '));
    }
}

function flushQueuedFiles() {
    if (!wasmReady || queuedFiles.length === 0) return;
    const filesToAdd = queuedFiles;
    queuedFiles = [];
    addFiles(filesToAdd);
}

function filterByMemoryBudget(candidateFiles, byteCounter = sourceFileBytesForBudget) {
    const budget = memoryBudgetBytes();
    let projectedBytes = currentMemoryBytes();
    const accepted = [];
    const rejected = [];

    for (const file of candidateFiles) {
        const sourceBytes = byteCounter(file);
        if (sourceBytes === 0 || projectedBytes + sourceBytes <= budget) {
            accepted.push(file);
            projectedBytes += sourceBytes;
        } else {
            rejected.push(file);
        }
    }

    return { accepted, rejected, budget };
}

function memoryBudgetBytes() {
    const deviceMemory = Number(navigator.deviceMemory);
    if (!Number.isFinite(deviceMemory) || deviceMemory <= 0) {
        return BASE_MEMORY_BUDGET_BYTES;
    }

    const scaledBudget = Math.floor(deviceMemory * 1024 * 1024 * 1024 * 0.25);
    return Math.min(BASE_MEMORY_BUDGET_BYTES, Math.max(MIN_MEMORY_BUDGET_BYTES, scaledBudget));
}

function currentMemoryBytes() {
    let total = activeVisualVerificationTransientBytes
        + queuedFiles.reduce((sum, file) => sum + queuedSourceFileBytes(file), 0);
    for (const file of files.values()) {
        total += retainedFileBytesForBudget(file, VISUAL_PROOF_BUDGET_OPTIONS);
    }
    return total;
}

function queuedSourceFileBytes(file) {
    if (file.size > MAX_FILE_BYTES) {
        return 0;
    }
    return file.size;
}

function candidateSourceFileBytes(file) {
    return file.size > MAX_FILE_BYTES ? 0 : file.size * ACTIVE_WORKER_SOURCE_COPY_FACTOR;
}

function memoryLimitMessage(rejectedFiles, budget) {
    const shownNames = rejectedFiles
        .slice(0, 3)
        .map((file) => file.name || 'unnamed file');
    const extraCount = rejectedFiles.length - shownNames.length;
    const extraText = extraCount > 0 ? ` and ${extraCount} more` : '';
    const fileText = rejectedFiles.length === 1 ? 'file' : 'files';
    return `Skipped ${rejectedFiles.length} ${fileText} because the local memory budget is ${formatSize(budget)}: ${shownNames.join(', ')}${extraText}. Download or clear finished files before adding more.`;
}

function showDropFeedback(message) {
    dropFeedback.textContent = message;
    dropFeedback.classList.add('visible');
}

function showZipProgress({
    completedEntries = 0,
    totalEntries = 0,
    processedBytes = 0,
    totalBytes = 0
} = {}) {
    const fileText = totalEntries === 1 ? 'file' : 'files';
    const boundedCompleted = Math.min(completedEntries, totalEntries);
    const fileProgress = totalEntries > 0
        ? `${boundedCompleted} of ${totalEntries} ${fileText}`
        : 'files';
    const byteProgress = totalBytes > 0
        ? `, ${formatSize(Math.min(processedBytes, totalBytes))} of ${formatSize(totalBytes)}`
        : '';
    showDropFeedback(`Preparing ZIP download (${fileProgress}${byteProgress})...`);
}

function clearDropFeedback() {
    dropFeedback.textContent = '';
    dropFeedback.classList.remove('visible');
}

// The file list is no longer an aria-live region (it churned on every row
// update). Instead we announce batch milestones once, through a dedicated
// visually-hidden status region.
function announce(message) {
    if (srStatus) srStatus.textContent = message;
}

function addedSummary(count) {
    if (count === 0) return '';
    return `${count} ${count === 1 ? 'file' : 'files'} added and analyzed.`;
}

function processedSummary() {
    let clean = 0;
    let review = 0;
    let failed = 0;
    let held = 0;
    for (const file of files.values()) {
        if (workbookDownloadApproval(file) === 'held') held += 1;
        else if (file.status === 'done') clean += 1;
        else if (file.status === 'warning') review += 1;
        else if (file.status === 'error') failed += 1;
        else if (file.status === 'pending' && !canProcessFile(file)) held += 1;
    }

    const parts = [];
    if (clean > 0) parts.push(`${clean} re-scanned with no further matches`);
    if (review > 0) parts.push(`${review} need review`);
    if (failed > 0) parts.push(`${failed} could not be processed`);
    if (held > 0) parts.push(`${held} on hold`);
    return parts.length > 0 ? `Cleaning complete: ${parts.join(', ')}.` : '';
}

const VIEW_ICON_SVG = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/></svg>`;
const DOWNLOAD_ICON_SVG = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>`;
const REMOVE_ICON_SVG = `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>`;

function fileTypeLabel(file) {
    return file.type === 'unknown' ? extensionFor(file.name) || 'file' : file.type;
}

function fileRowElement(id) {
    return fileList.querySelector(`.file-item[data-id="${id}"]`);
}

function downloadButtonHtml(file) {
    const description = formulaReview(file.verification) || calcOpeningNote(file) || printPreviewNote(file)
        ? `aria-describedby="formula-${file.id}"` : '';
    return `
                <button class="btn-icon" title="Download" aria-label="Download cleaned ${escapeAttribute(file.name)}" ${description} data-action="download" data-id="${file.id}">
                    ${DOWNLOAD_ICON_SVG}
                </button>`;
}

function fileRowHtml(file) {
    const typeLabel = fileTypeLabel(file);
    const typeClass = safeClassName(typeLabel);
    return `
            <div class="file-icon ${typeClass}">${escapeHtml(typeLabel)}</div>
            <div class="file-info">
                <div class="file-name" id="file-name-${file.id}" title="${escapeAttribute(file.name)}">${escapeHtml(file.name)}</div>
                <div class="file-meta">${renderMetaText(file)}</div>
            </div>
            <div class="file-status">${renderStatus(file)}</div>
            <div class="file-actions">
                <button class="btn-icon" title="View metadata" aria-label="View metadata for ${escapeAttribute(file.name)}" data-action="view" data-id="${file.id}">
                    ${VIEW_ICON_SVG}
                </button>${canDownloadFile(file) ? downloadButtonHtml(file) : ''}
                <button class="btn-icon" title="Remove" aria-label="Remove ${escapeAttribute(file.name)} from the list" data-action="remove" data-id="${file.id}">
                    ${REMOVE_ICON_SVG}
                </button>
            </div>
        `;
}

function createFileRow(file) {
    const item = document.createElement('div');
    item.className = 'file-item';
    item.dataset.id = file.id;
    item.innerHTML = fileRowHtml(file);
    return item;
}

// Full rebuild; used only when the whole list changes at once (e.g. Clear All).
function renderFileList() {
    fileList.innerHTML = '';
    for (const file of files.values()) {
        fileList.appendChild(createFileRow(file));
    }
}

// Patch only the parts of one row that change across its lifecycle. Updating one
// file never re-renders the rest of the list, so a finishing file can't steal
// focus from a button the user is on or trigger list-wide screen-reader churn.
function upsertFileRow(id) {
    const file = files.get(id);
    if (!file) return;

    const row = fileRowElement(id);
    if (!row) {
        fileList.appendChild(createFileRow(file));
        return;
    }

    const icon = row.querySelector('.file-icon');
    const typeLabel = fileTypeLabel(file);
    icon.className = `file-icon ${safeClassName(typeLabel)}`;
    icon.textContent = typeLabel;

    row.querySelector('.file-meta').innerHTML = renderMetaText(file);
    row.querySelector('.file-status').innerHTML = renderStatus(file);

    const actionsEl = row.querySelector('.file-actions');
    const downloadBtn = actionsEl.querySelector('[data-action="download"]');
    const ready = canDownloadFile(file);
    if (ready && !downloadBtn) {
        actionsEl.querySelector('[data-action="view"]')
            .insertAdjacentHTML('afterend', downloadButtonHtml(file));
    } else if (!ready && downloadBtn) {
        downloadBtn.remove();
    }
}

function renderDocumentChange(file) {
    const accepting = file.removals.some(choice => choice.action === 'acceptOdtChanges');
    if (file.cleanedData && accepting) return '';
    const label = documentChangeLabel(file);
    if (!label) return '';
    if (file.status === 'pending') {
        const note = formulaReview(file.metadata) ? ` formula-${file.id}` : '';
        return `<label class="file-approval">
            <input type="checkbox" ${file.optionalChange ? 'data-optional' : 'data-approve'}="${file.id}" autocomplete="off"
                aria-describedby="file-name-${file.id}${note}" ${file.approvedChange ? 'checked' : ''} ${accepting ? 'disabled' : ''}>
            <span>${accepting ? acceptingNotice : escapeHtml(label)}</span>
        </label>`;
    }
    const approval = workbookDownloadApproval(file);
    if (approval) {
        return `<label class="file-approval">
            <input type="checkbox" data-release="${file.id}" autocomplete="off"
                aria-describedby="file-name-${file.id} formula-${file.id}" ${approval === 'allowed' ? 'checked' : ''}>
            <span>${approval === 'allowed' ? 'Allow this copy in downloads and ZIPs. Uncheck to put it back on hold.' : escapeHtml(label)}</span>
        </label>`;
    }
    if (!file.cleanedData || file.type === 'xlsx') return '';
    if (file.optionalChange) {
        return file.approvedChange
            ? '<span>Supported reviewer names replaced</span>'
            : '<span>Reviewer names kept</span>';
    }
    return file.type === 'pdf'
        ? '<span>Attachments and file references removed</span>'
        : '<span>Tracked edits accepted</span>';
}

const acceptingNotice = 'Accepting changes also removes the review records.';

function removalSummary(file) {
    const total = file.removals.length;
    if (file.contentOptions.some(workbookDetail)) {
        return total ? `Workbook changes · ${total} selected` : 'Optional workbook changes';
    }
    return total ? `Remove content · ${total} selected` : 'Optional content removal';
}

function renderContentReview(file) {
    const warning = formulaReview(file.metadata);
    const calculation = calcOpeningNote(file);
    const opening = [calculation, printPreviewNote(file)].filter(Boolean).join(' ');
    const approval = renderDocumentChange(file);
    if (!warning && !opening) return approval + renderRemovals(file);
    const note = `<p role="note" class="formula-review" id="formula-${file.id}">
        <strong>${escapeHtml(warning?.name ?? (calculation ? 'Compare results before sharing' : 'Check the printed copy'))}</strong>
        ${warning ? escapeHtml(warning.value) : ''}
        ${opening ? escapeHtml(opening) : ''}
    </p>`;
    if (!warning) return note + approval + renderRemovals(file);
    const chart = warning.name === CHART_REVIEW;
    const held = requiresFormulaApproval(warning);
    const title = chart ? 'Why chart data may appear' :
        (held ? 'Why hidden data may appear' : 'Why the hidden sheet stays');
    const blocked = file.contentOptions.find(item => item.action === 'removeHiddenSheets')?.blocked;
    return `${note}${approval}
    <details class="removal-options">
        <summary aria-describedby="file-name-${file.id}">${title}</summary>
        ${chart ? '<p>Charts can read hidden cells or store their own labels. Removing app or version details can make Excel or Calc show more labels. The data stays in the workbook.</p>' : ''}
        ${held && !chart ? '<p>Anyone with the copy can read the hidden sheets. The formulas stay active. Even matching previews can show a hidden value or reveal whether a hidden cell equals empty text. LibreOffice Calc may recalculate and show hidden values on opening. Recalculating one cell can update others.</p>' : ''}
        ${blocked ? `<p>${escapeHtml(blocked)}</p>` : ''}
        <p>If the data is private, put only reviewed public values in a separate file.</p>
    </details>${renderRemovals(file, file.contentOptions.filter(workbookDetail))}`;
}

function renderRemovals(file, options = file.contentOptions) {
    if (!options.length) return '';
    if (file.cleanedData) {
        const selected = selectedContent(file);
        return options.map(option => {
            const message = selected.includes(option) ? option.done : option.kept;
            if (option.blocked && workbookDetail(option)) {
                return `<span class="removal-blocked">Review the ${escapeHtml(option.subject.toLowerCase())} manually.</span>`;
            }
            return message ? `<span class="removal-done">${escapeHtml(message)}</span>` : '';
        }).join('');
    }
    if (file.status !== 'pending') return '';
    if (!canReviewContent) {
        return '<p class="removal-blocked">The confirmation screen is unavailable. You can still remove known metadata. Reload while online to try optional removal.</p>';
    }
    const allBlocked = options.every(item => item.blocked);
    const rows = options.map(option => {
        if (option.blocked) return `<p class="removal-blocked"><strong>${escapeHtml(option.subject)} must be reviewed manually.</strong> ${escapeHtml(option.blocked)}</p>`;
        const id = `warning-${file.id}-${option.action}`;
        const checked = file.removals.some(choice => choice.action === option.action);
        return `<div class="removal-option">
            <label class="file-approval">
                <input type="checkbox" data-removal="${option.action}" data-id="${file.id}" autocomplete="off"
                    aria-describedby="file-name-${file.id} ${id}" ${checked ? 'checked' : ''}>
                <span>${escapeHtml(option.label)}</span>
            </label>
            <p id="${id}">${escapeHtml(option.warning)}</p>
        </div>`;
    }).join('');
    if (allBlocked) return rows;
    return `<details class="removal-options">
        <summary aria-describedby="file-name-${file.id}">${removalSummary(file)}</summary>
        ${options.some(workbookDetail) ? '<p>Custom names can identify you or your organization. Unchecked details stay in the copy.</p>' : ''}
        ${rows}
    </details>`;
}

function renderMetaText(file) {
    if (file.status === 'error') {
        return escapeHtml(file.errorMessage || 'Unable to process this file.');
    }

    if (file.status === 'loading') {
        return `
            <span>${formatSize(file.size)}</span>
            <span>Reading metadata</span>
        `;
    }

    if (file.status === 'done') {
        const kept = file.contentOptions.some(item => workbookDetail(item) &&
            !file.removals.some(s => s.action === item.action));
        return `
            <span>${formatSize(file.size)} → ${formatSize(file.cleanedSize)}</span>
            <span class="metadata-count neutral">${kept ? 'No other matches' : 'No further matches'}</span>
            ${renderContentReview(file)}
            ${renderVisualProofMetaText(file)}
        `;
    }

    if (file.status === 'warning') {
        const remainingEntries = file.verification?.metadata_found ?? [];
        const chartOnly = remainingEntries.length === 1 && formulaReview(file.verification)?.name === CHART_REVIEW;
        const summary = file.visualProof?.status === 'changed' ? 'Appearance changed' : reviewSummary(remainingEntries);
        return `
            <span>${formatSize(file.size)} → ${formatSize(file.cleanedSize)}</span>
            ${chartOnly ? '' : `<span class="metadata-count">${escapeHtml(summary)}</span>`}
            ${flaggedWorkbook(file) && workbookDownloadApproval(file) !== 'held' ? `<span class="zip-omitted" ${excludeWorkbooks?.checked ? '' : 'hidden'}>Left out of ZIP</span>` : ''}
            ${renderContentReview(file)}
            ${renderVisualProofMetaText(file)}
        `;
    }

    const isClean = file.metadata.metadata_found.length === 0;
    const empty = file.contentOptions.some(workbookDetail) ? 'Workbook details detected' : 'No supported fields detected';
    return `
        <span>${formatSize(file.size)}</span>
        <span class="metadata-count ${isClean ? 'neutral' : ''}">
            ${escapeHtml(isClean ? empty : metadataSummary(file.metadata.metadata_found))}
        </span>
        ${renderContentReview(file)}
    `;
}

function renderVisualProofMetaText(file) {
    if (!isVisualVerificationType(file.type) || !file.cleanedData) {
        return '';
    }
    if (file.visualProofPromise) {
        return '<span class="metadata-count visual-pending">Visual check pending</span>';
    }
    if (isBudgetSkippedVisualProof(file.visualProof)) {
        return file.visualSourceFile
            ? '<span class="metadata-count visual-warning">Visual check waiting for memory</span>'
            : '<span class="metadata-count visual-warning">Visual check skipped</span>';
    }
    if (!file.visualProof) {
        return '';
    }
    if (file.visualProof.status === 'matched') {
        return '<span class="metadata-count clean">Preview pixels match</span>';
    }
    if (['cleaned-only', 'preview-only'].includes(file.visualProof.status)) {
        return '<span class="metadata-count neutral">Preview only</span>';
    }
    return '<span class="metadata-count visual-warning">Visual check review</span>';
}

// Event delegation for file actions
fileList.addEventListener('click', (e) => {
    const btn = e.target.closest('[data-action]');
    if (!btn) return;

    const { action, id } = btn.dataset;
    if (action === 'view') showMetadata(id);
    else if (action === 'download') downloadFile(id);
    else if (action === 'remove') removeFile(id);
});

fileList.addEventListener('change', (event) => {
    const release = event.target.closest('input[data-release]');
    if (release) {
        const file = files.get(release.dataset.release);
        if (!workbookDownloadApproval(file)) return;
        // A later reapproval must never revive a ZIP we already canceled.
        cancelActiveZipDownload();
        file.approvedChange = release.checked ? file.requiredChange : null;
        upsertFileRow(file.id);
        updateActions();
        fileRowElement(file.id).querySelector('input[data-release]').focus({ preventScroll: true });
        announce(release.checked ? 'Workbook approved for download.' : 'Workbook on hold. Excluded from all downloads.');
        return;
    }
    const input = event.target.closest('input[data-approve],input[data-optional],input[data-removal]');
    if (!input) return;
    const file = files.get(input.dataset.approve ?? input.dataset.optional ?? input.dataset.id);
    if (file?.status !== 'pending') return;
    const row = fileRowElement(file.id);
    if (input.dataset.removal) {
        selectRemoval(file, input.dataset.removal, input.checked);
        input.closest('.removal-options').querySelector('summary').textContent = removalSummary(file);
        // Accepting the edits erases the history. Never promise that the
        // reviewer was merely renamed, or restore a previous choice silently.
        if (input.dataset.removal === 'acceptOdtChanges') {
            const numbering = row.querySelector('input[data-optional]');
            if (numbering) {
                numbering.checked = false;
                numbering.disabled = input.checked;
                numbering.nextElementSibling.textContent = input.checked ? acceptingNotice : documentChangeLabel(file);
            }
        }
    } else {
        if (!documentChangeLabel(file) || input.disabled) return;
        file.approvedChange = input.checked ? (file.requiredChange ?? file.optionalChange) : null;
    }
    file.choiceVersion += 1;
    row.querySelector('.file-status').innerHTML = renderStatus(file);
    updateActions();
});

function renderStatus(file) {
    if ((file.status === 'pending' && !canProcessFile(file)) || workbookDownloadApproval(file) === 'held') {
        return '<span class="status-held">On hold</span>';
    }
    const statuses = {
        loading: '<span class="status-loading"><span class="spinner"></span> Reading</span>',
        pending: '<span class="status-pending">Pending</span>',
        processing: '<span class="status-processing"><span class="spinner"></span> Processing</span>',
        done: '<span class="status-done">Re-scanned</span>',
        warning: '<span class="status-warning">Review</span>',
        error: '<span class="status-error">Error</span>'
    };
    return statuses[file.status] || '';
}

function updateActions() {
    const hasFiles = files.size > 0;
    if (!hasFiles) {
        keepNames.checked = false;
        if (excludeWorkbooks) excludeWorkbooks.checked = false;
    }
    actions.classList.toggle('hidden', !hasFiles);

    let hasPending = false;
    let hasRemovals = false;
    let hasWorkbookEdits = false;
    let held = 0;
    let withheld = 0;
    let zipCount = 0;
    let flagged = 0;
    let keptOptionalContent = false;
    let busy = false;
    const documentTypes = new Set();
    for (const file of files.values()) {
        if (['pdf', 'docx', 'xlsx', 'pptx', 'odt', 'ods', 'odp', 'epub'].includes(file.type)) documentTypes.add(file.type);
        if (canProcessFile(file)) {
            hasPending = true;
            if (file.removals.length) hasRemovals = true;
            if (file.removals.some(workbookDetail)) hasWorkbookEdits = true;
        } else if (file.status === 'pending') held += 1;
        if (workbookDownloadApproval(file) === 'held') {
            withheld++;
        } else if (file.cleanedData) {
            if (flaggedWorkbook(file)) flagged++;
            zipCount++;
            if (file.contentOptions.some(item => !item.blocked && !file.removals.some(s => s.action === item.action))) {
                keptOptionalContent = true;
            }
        }
        if (file.status === 'loading' || file.status === 'processing') busy = true;
    }
    documentNotice.hidden = documentTypes.size === 0;
    if (documentTypes.size) {
        const notes = [documentTypes.has('xlsx')
            ? 'Keep the original. Formula results and spacing can change. Check the copy in the app your recipient uses.'
            : 'Keep the original and check the copy before sharing.'];
        if (withheld) notes.unshift(`${withheld} cleaned ${withheld === 1 ? 'workbook is' : 'workbooks are'} on hold and excluded from all downloads.`);
        if (held) notes.unshift(`${held} ${held === 1 ? 'file is' : 'files are'} on hold and excluded from cleaning and ZIP downloads.`);
        if (documentTypes.has('pdf')) notes.push('PDF comments can change. Text captions stay by default.');
        if (documentTypes.has('epub')) notes.push('Book IDs and modification times are replaced.');
        if ([...documentTypes].some(type => type !== 'pdf' && type !== 'epub')) notes.push('Comments can be removed.');
        if (['xlsx', 'pptx', 'odp', 'ods', 'odt'].some(type => documentTypes.has(type))) {
            notes.push('Notes, hidden content and change history can remain.');
        }
        if (keptOptionalContent) notes.push('To change what you keep, add the original again.');
        documentNotice.textContent = notes.join(' ');
    }
    processBtn.textContent = hasWorkbookEdits ? 'Review selected changes' :
        hasRemovals ? 'Review selected removals' : 'Remove known metadata';
    processBtn.disabled = processingBatch || !hasFiles || !wasmReady || !hasPending || busy || activeZip !== null;
    if (excludeWorkbooks && zipExclusionLabel) {
        excludeWorkbooks.closest('label').hidden = !flagged;
        zipExclusionLabel.textContent = `Leave ${flagged} flagged ${flagged === 1 ? 'workbook' : 'workbooks'} out of the ZIP`;
        if (excludeWorkbooks.checked) zipCount -= flagged;
    }
    downloadAllBtn.textContent = withheld || (flagged && excludeWorkbooks?.checked) ? `Download ZIP (${zipCount})` : 'Download ZIP';
    downloadAllBtn.disabled = !zipCount || busy || activeZip !== null;
}

function confirmRemovals(batch) {
    if (!batch.some(entry => entry.removals.length)) return true;
    // Include approved document edits and workbook risks in the same review.
    const changed = batch.filter(entry => entry.removals.length || entry.approvedChange);
    if (!canReviewContent) {
        announce('This browser cannot show the removal review. No files were processed.');
        return false;
    }
    const rows = changed.map(({ file, position, approvedChange }) => {
        const choices = selectedContent(file).map(option =>
            `<li><strong>${escapeHtml(option.label)}</strong><p>${escapeHtml(option.warning)}</p></li>`).join('');
        const required = approvedChange ? `<li>${escapeHtml(documentChangeLabel(file))}</li>` : '';
        const preview = printPreviewNote(file);
        const layout = preview ? `<li>${escapeHtml(preview)}</li>` : '';
        return `<section><h3>${position}. <bdi>${escapeHtml(file.name)}</bdi></h3><ul>${choices}${required}${layout}</ul></section>`;
    });
    const other = batch.length - changed.length;
    if (other) rows.push(`<p>${other} other ${other === 1 ? 'file will' : 'files will'} receive ordinary metadata cleaning.</p>`);
    if (changed.some(({ file, removals }) => removals.length && ['pdf', 'odp', 'ods', 'odt'].includes(file.type))) {
        rows.push('<p>Saved thumbnails may be removed so they cannot show old content.</p>');
    }
    const workbookEdits = changed.some(({ removals }) => removals.some(workbookDetail));
    const title = workbookEdits ? 'Apply these changes?' : 'Remove this content?';
    removalTitle.textContent = changed.length === 1 ? title : `Review choices for ${changed.length} files`;
    removalConfirm.textContent = workbookEdits ? 'Apply selected changes' : 'Remove selected content';
    removalList.innerHTML = rows.join('');
    removalDialog.returnValue = '';
    removalDialog.showModal();
    removalDialog.scrollTop = 0;
    removalList.scrollTop = 0;
    return new Promise(resolve => {
        removalDialog.addEventListener('close', () => {
            removalList.replaceChildren();
            resolve(removalDialog.returnValue === 'remove');
        }, { once: true });
    });
}

async function processAllFiles() {
    if (processingBatch || processBtn.disabled) return;
    processingBatch = true;
    // Freeze choices at the click. Even toggling an option off and back on
    // while another file runs leaves the changed file for a fresh review.
    const batch = [...files.values()].map((file, index) => ({
        file, position: index + 1, approvedChange: file.approvedChange,
        removals: file.removals, choiceVersion: file.choiceVersion
    })).filter(entry => canProcessFile(entry.file));
    try {
        if (!await confirmRemovals(batch)) return;
        processBtn.disabled = true;
        for (const { file, approvedChange, removals, choiceVersion } of batch) {
            const id = file.id;
            if (files.get(id) !== file || !canProcessFile(file) || file.choiceVersion !== choiceVersion) continue;
            file.status = 'processing';
            upsertFileRow(id);
            refreshMetadataModal(id);
            updateActions();

            try {
                const result = await sendWorkerMessage('process', {
                    id, file: file.sourceFile, approvedChange, removals
                });
                const current = files.get(id);
                if (current !== file) continue;
                applyProcessSuccess(current, result, isVisualVerificationType);
                scheduleVisualVerification(current, { requireHeadroom: true });
            } catch (error) {
                if (files.get(id) !== file) continue;
                postWorkerControl(applyProcessFailure(file, error));
            }

            upsertFileRow(id);
            refreshMetadataModal(id);
            updateActions();
        }
        announce(processedSummary());
    } finally {
        processingBatch = false;
        updateActions();
    }
}

function clearAllFiles() {
    if (removalDialog?.open) removalDialog.close('cancel');
    keepNames.checked = false;
    fileCollectionGeneration += 1;
    cancelActiveZipDownload();
    queuedFiles = [];
    clearBudgetRetryTimer();
    clearFileCollection(files, {
        revokeVisualProof,
        postWorkerControl,
        clearDropFeedback,
        resetMetadataModal,
        renderFileList,
        updateActions
    });
}

function removeFile(id) {
    if (files.get(id)?.cleanedData) cancelActiveZipDownload();
    removeFileRecord(files, id, {
        revokeVisualProof,
        postWorkerControl,
        fileRowElement,
        shouldResetMetadataModal: (fileId) => modalBody.dataset.fileId === fileId,
        resetMetadataModal,
        updateActions
    });
    retryBudgetSkippedVisualVerificationsSoon();
}

function cancelActiveZipDownload() {
    if (!activeZip) return;
    const request = activeZip;
    request.canceled = true;
    // Release the page now. The worker may be busy, and its late reply is
    // ignored once the request is no longer pending.
    activeZip = null;
    if (request.id !== null) {
        const pending = pendingRequests.get(request.id);
        pendingRequests.delete(request.id);
        postWorkerControl({ type: 'cancel-zip', requestId: request.id });
        pending?.reject(new Error('ZIP download was canceled.'));
    }
    showDropFeedback('The selection changed. Download the ZIP again.');
    updateActions();
}

function showMetadata(id) {
    const file = files.get(id);
    if (!file) return;

    if (file.cleanedData) {
        scheduleVisualVerification(file, { force: true, requireHeadroom: true });
    }
    renderMetadataModal(file);

    modal.classList.remove('hidden');
    lastFocusedElement = document.activeElement;
    modalClose.focus();
}

function renderMetadataModal(file) {
    renderMetadataModalInto(file, modalBody, {
        renderError: renderModalMessage,
        renderPending: renderPendingMetadata,
        renderCleaned: renderCleanedMetadataDetails,
        renderNoMetadata,
        renderMetadataDetails
    });
}

function refreshMetadataModal(id) {
    if (modal.classList.contains('hidden') || modalBody.dataset.fileId !== id) {
        return;
    }
    const file = files.get(id);
    if (file) renderMetadataModal(file);
}

function renderCleanedMetadataDetails(file) {
    const originalEntries = file.originalMetadata?.metadata_found ?? [];
    const remainingEntries = file.verification?.metadata_found ?? [];
    const remainingKeys = new Set(remainingEntries.map(metadataEntryKey));
    const removedEntries = originalEntries.filter((entry) => !remainingKeys.has(metadataEntryKey(entry)));
    const fileType = file.type || file.metadata.file_type || file.originalMetadata?.file_type;
    const remainingTitle = hasLimitedVerification(remainingEntries)
        ? 'Review after cleaning'
        : 'Still present after cleaning';

    if (originalEntries.length === 0 && remainingEntries.length === 0) {
        return renderNoMetadata(file, 'Neither scan found a supported field. Other identifying information may remain.');
    }

    return `
        ${renderVisualVerification(file)}
        ${renderPreservedMetadataNote(fileType)}
        ${renderEntrySection('No longer detected', removedEntries, 'No detected fields disappeared.')}
        ${renderEntrySection(remainingTitle, remainingEntries, 'The second scan found no further matches. Other identifying information may remain.')}
        <div class="metadata-section">
            <h3>Summary</h3>
            <table class="metadata-table">
                <tr>
                    <td>Estimated size of detected fields</td>
                    <td>${hasLimitedVerification(originalEntries) ? 'Unknown' : formatSize(file.originalMetadata?.total_metadata_bytes ?? 0)}</td>
                </tr>
                <tr>
                    <td>Estimated size after cleaning</td>
                    <td>${hasLimitedVerification(remainingEntries) ? 'Unknown' : formatSize(file.verification?.total_metadata_bytes ?? 0)}</td>
                </tr>
            </table>
        </div>
    `;
}

function renderMetadataDetails(file, metadata, title, totalLabel) {
    return `
        ${renderEntrySection(title, metadata.metadata_found, 'No supported fields detected. Other identifying information may remain.')}
        ${renderPreservedMetadataNote(file.type || metadata.file_type)}
        <div class="metadata-section">
            <h3>Summary</h3>
            <table class="metadata-table">
                <tr>
                    <td>${escapeHtml(totalLabel)}</td>
                    <td>${hasLimitedVerification(metadata.metadata_found) ? 'Unknown' : formatSize(metadata.total_metadata_bytes)}</td>
                </tr>
            </table>
        </div>
    `;
}

function renderNoMetadata(file, message) {
    return `
        ${file.cleanedData ? renderVisualVerification(file) : ''}
        <div class="no-metadata">${escapeHtml(message)}</div>
        ${renderPreservedMetadataNote(file.type || file.metadata.file_type)}
    `;
}

function renderModalMessage(message) {
    return `<div class="no-metadata">${escapeHtml(message)}</div>`;
}

function renderPendingMetadata(message) {
    return renderModalMessage(message);
}

function renderEntrySection(title, entries, emptyMessage) {
    if (entries.length === 0) {
        return `
            <div class="metadata-section">
                <h3>${escapeHtml(title)}</h3>
                <div class="metadata-empty">${escapeHtml(emptyMessage)}</div>
            </div>
        `;
    }

    return Array.from(groupMetadataEntriesByCategory(entries), ([category, categoryEntries]) => `
        <div class="metadata-section">
            <h3>${escapeHtml(title)}: ${escapeHtml(category)}</h3>
            <table class="metadata-table">
                ${categoryEntries.map((entry) => `
                    <tr>
                        <td>${escapeHtml(entry.name)}</td>
                        <td>${escapeHtml(entry.value)}</td>
                    </tr>
                `).join('')}
            </table>
        </div>
    `).join('');
}

function metadataEntryKey(entry) {
    return `${entry.category}\u0000${entry.name}\u0000${entry.value}`;
}

function isLimitedVerificationEntry(entry) {
    return String(entry.category || '').toLowerCase() === 'limited verification';
}

function hasLimitedVerification(entries) {
    return entries.some(isLimitedVerificationEntry);
}

function reviewSummary(entries) {
    const metadataEntries = entries.filter((entry) => !isLimitedVerificationEntry(entry));
    const hasLimited = metadataEntries.length !== entries.length;

    if (metadataEntries.length === 0) {
        if (!hasLimited) return 'Review recommended';
        const first = entries.find(entry => entry.name === 'Embedded package images') ?? entries[0];
        return entries.length === 1 ? first.name : `${first.name} + ${entries.length - 1} more`;
    }

    const summary = `${metadataSummary(metadataEntries)} still present`;
    return hasLimited ? `${summary} / limited verification` : summary;
}

function scheduleVisualVerification(file, { force = false, requireHeadroom = false } = {}) {
    const visualPromise = ensureVisualVerification(file, { force, requireHeadroom });
    if (visualPromise) {
        upsertFileRow(file.id);
    }
    visualPromise?.finally(() => {
        upsertFileRow(file.id);
        refreshMetadataModal(file.id);
        retryBudgetSkippedVisualVerificationsSoon();
    }).catch(() => {});
    return visualPromise;
}

function ensureVisualVerification(file, { force = false, requireHeadroom = false } = {}) {
    if (!isVisualVerificationType(file.type) || !file.cleanedData) {
        return null;
    }

    const retryBudgetSkip = force && isBudgetSkippedVisualProof(file.visualProof) && !!file.visualSourceFile;
    const retryUnavailable = canRetryUnavailableVisualProof(file, force);
    if (file.visualProofPromise && !retryBudgetSkip && !retryUnavailable) {
        return file.visualProofPromise;
    }

    if (file.visualProof) {
        if (retryBudgetSkip) {
            revokeVisualProof(file, { keepVisualSource: true });
        } else if (retryUnavailable) {
            file.visualUnavailableRetryCount += 1;
            revokeVisualProof(file, { keepVisualSource: true });
        } else {
            return null;
        }
    }

    const fileId = file.id;
    const generation = (file.visualProofGeneration ?? 0) + 1;
    file.visualProofGeneration = generation;
    file.visualProofAbortController?.abort();
    const abortController = new AbortController();
    file.visualProofAbortController = abortController;
    let visualProofPromise;
    visualProofPromise = visualVerificationQueue.enqueue(({ signal }) => (
        runVisualVerification(fileId, { requireHeadroom, generation, signal })
    ), { signal: abortController.signal })
        .finally(() => {
            const current = files.get(fileId);
            if (
                current?.visualProofPromise === visualProofPromise
                && current.visualProofGeneration === generation
            ) {
                current.visualProofPromise = null;
                if (current.visualProofAbortController === abortController) {
                    current.visualProofAbortController = null;
                }
                if (!shouldRetainVisualSourceAfterProof(current)) {
                    current.visualSourceFile = null;
                    current.visualSourceDimensions = null;
                }
            }
        });
    file.visualProofPromise = visualProofPromise;
    return file.visualProofPromise;
}

function canRetryUnavailableVisualProof(file, force) {
    return !!force
        && isUnavailableVisualProof(file.visualProof)
        && !!file.visualSourceFile
        && (file.visualUnavailableRetryCount ?? 0) < VISUAL_UNAVAILABLE_RETRY_LIMIT;
}

function shouldRetainVisualSourceAfterProof(file) {
    if (isBudgetSkippedVisualProof(file.visualProof)) {
        return !!file.visualSourceFile;
    }
    return isUnavailableVisualProof(file.visualProof)
        && !!file.visualSourceFile
        && (file.visualUnavailableRetryCount ?? 0) < VISUAL_UNAVAILABLE_RETRY_LIMIT;
}

async function runVisualVerification(fileId, { requireHeadroom = false, generation = 0, signal = null } = {}) {
    const file = files.get(fileId);
    if (signal?.aborted || !isCurrentVisualProofJob(file, generation) || file.visualProof || !isVisualVerificationType(file.type) || !file.cleanedData) {
        return;
    }

    const dimensionsReady = await refreshVisualVerificationDimensions(file, generation);
    if (signal?.aborted || !dimensionsReady) {
        return;
    }

    if (requireHeadroom && !hasVisualVerificationHeadroom(file)) {
        skipVisualVerificationForBudget(file);
        return;
    }

    const transientBytes = visualVerificationTransientBytesForBudget(file, VISUAL_PROOF_BUDGET_OPTIONS);
    activeVisualVerificationTransientBytes += transientBytes;
    let proof = null;
    let assigned = false;
    try {
        proof = await prepareVisualVerification(file);
        if (signal?.aborted || !proof) {
            revokeVisualProofObject(proof);
            return;
        }

        const current = files.get(fileId);
        if (
            !isCurrentVisualProofJob(current, generation)
            || current.visualProof
            || !isVisualVerificationType(current.type)
            || !current.cleanedData
        ) {
            revokeVisualProofObject(proof);
            return;
        }

        current.visualProof = proof;
        if (proof.status === 'changed') {
            current.status = 'warning';
            announce(`Review ${current.name}. Its appearance changed during cleaning.`);
        }
        assigned = true;
    } finally {
        activeVisualVerificationTransientBytes = Math.max(
            0,
            activeVisualVerificationTransientBytes - transientBytes
        );
        if (!files.has(fileId) && !assigned) {
            revokeVisualProofObject(proof);
        }
    }
}

function isCurrentVisualProofJob(file, generation) {
    return !!file && file.visualProofGeneration === generation;
}

function hasVisualVerificationHeadroom(file) {
    const transientBytes = visualVerificationTransientBytesForBudget(file, VISUAL_PROOF_BUDGET_OPTIONS);
    return currentMemoryBytes() + transientBytes <= memoryBudgetBytes();
}

async function refreshVisualVerificationDimensions(file, generation) {
    if (!VISUAL_RASTER_TYPES.has(file.type)) {
        return isCurrentVisualProofJob(files.get(file.id), generation);
    }

    const sourceFile = file.visualSourceFile || file.sourceFile;
    const [sourceDimensions, cleanedDimensions] = await Promise.all([
        safeImageDimensionsFromBlob(file.type, sourceFile),
        safeImageDimensionsFromBytes(file.type, file.cleanedData)
    ]);
    const current = files.get(file.id);
    if (!isCurrentVisualProofJob(current, generation)) {
        return false;
    }

    current.visualSourceDimensions = sourceDimensions || current.visualSourceDimensions;
    current.cleanedVisualDimensions = cleanedDimensions || current.cleanedVisualDimensions;
    return true;
}

async function safeImageDimensionsFromBlob(fileType, blob) {
    try {
        return await imageDimensionsFromBlob(fileType, blob);
    } catch {
        return null;
    }
}

function safeImageDimensionsFromBytes(fileType, data) {
    try {
        return imageDimensionsFromBytes(fileType, data);
    } catch {
        return null;
    }
}

function skipVisualVerificationForBudget(file) {
    revokeVisualProof(file, { keepVisualSource: true });
    file.visualProof = budgetSkippedVisualProof();
}

function retryBudgetSkippedVisualVerificationsSoon() {
    if (budgetRetryTimer !== null) {
        return;
    }
    budgetRetryTimer = setTimeout(() => {
        budgetRetryTimer = null;
        retryBudgetSkippedVisualVerifications();
    }, 0);
}

function clearBudgetRetryTimer() {
    if (budgetRetryTimer === null) {
        return;
    }
    clearTimeout(budgetRetryTimer);
    budgetRetryTimer = null;
}

function retryBudgetSkippedVisualVerifications() {
    if (visualVerificationQueue.activeCount > 0 || visualVerificationQueue.pendingCount > 0) {
        return;
    }

    const skippedFiles = Array.from(files.values()).filter((file) => (
        isBudgetSkippedVisualProof(file.visualProof)
        && file.visualSourceFile
        && !file.visualProofPromise
    ));

    for (const file of skippedFiles) {
        if (hasVisualVerificationHeadroom(file)) {
            scheduleVisualVerification(file, { force: true, requireHeadroom: true });
            return;
        }
    }

    const candidate = skippedFiles[0];
    if (!candidate) {
        return;
    }

    for (const file of skippedFiles.slice(1)) {
        releaseBudgetSkippedVisualSource(file);
        upsertFileRow(file.id);
        refreshMetadataModal(file.id);
        if (hasVisualVerificationHeadroom(candidate)) {
            scheduleVisualVerification(candidate, { force: true, requireHeadroom: true });
            return;
        }
    }
}

function releaseBudgetSkippedVisualSource(file) {
    file.visualSourceFile = null;
    file.visualSourceDimensions = null;
}

async function prepareVisualVerification(file) {
    if (!isVisualVerificationType(file.type) || !file.cleanedData) {
        return null;
    }

    try {
        if (file.type === 'svg') {
            const cleanedSnapshot = await imageSnapshotFromBlob(
                new Blob([file.cleanedData], { type: getMimeType(file.type) })
            );
            delete cleanedSnapshot.image;
            return {
                status: 'cleaned-only',
                summary: 'Cleaned SVG preview rendered',
                detail: 'Raw SVG preview is skipped; the cleaned SVG is rendered locally after active content and external references are removed.',
                cleanedSnapshot
            };
        }

        const originalFile = file.visualSourceFile || file.sourceFile;
        if (!originalFile) {
            throw new Error('Original file data is no longer available for visual verification.');
        }

        let originalSnapshot;
        let cleanedSnapshot;
        try {
            originalSnapshot = await imageSnapshotFromBlob(originalFile);
            cleanedSnapshot = await imageSnapshotFromBlob(
                new Blob([file.cleanedData], { type: getMimeType(file.type) })
            );
            const proof = compareImageSnapshots(originalSnapshot, cleanedSnapshot, file.type);
            delete originalSnapshot.image;
            delete cleanedSnapshot.image;
            return {
                ...proof,
                originalSnapshot,
                cleanedSnapshot
            };
        } catch (error) {
            revokeVisualSnapshot(originalSnapshot);
            revokeVisualSnapshot(cleanedSnapshot);
            throw error;
        }
    } catch (error) {
        return unavailableVisualProof(visualVerificationError(file.type, error));
    }
}

function isVisualVerificationType(fileType) {
    return VISUAL_RASTER_TYPES.has(fileType) || fileType === 'svg';
}

async function imageSnapshotFromBlob(blob) {
    const url = URL.createObjectURL(blob);
    try {
        const image = await loadImage(url);
        const width = image.naturalWidth || image.width;
        const height = image.naturalHeight || image.height;
        if (!width || !height) {
            throw new Error('Browser decoded an empty image.');
        }
        return {
            width,
            height,
            thumbnailUrl: await createThumbnailUrl(image, width, height),
            image
        };
    } finally {
        URL.revokeObjectURL(url);
    }
}

function loadImage(url) {
    return new Promise((resolve, reject) => {
        const image = new Image();
        image.decoding = 'async';
        image.onload = () => resolve(image);
        image.onerror = () => reject(new Error('Browser could not render the image preview.'));
        image.src = url;
    });
}

async function createThumbnailUrl(image, sourceWidth, sourceHeight) {
    const scale = Math.min(
        1,
        VISUAL_THUMBNAIL_MAX_WIDTH / sourceWidth,
        VISUAL_THUMBNAIL_MAX_HEIGHT / sourceHeight
    );
    const width = Math.max(1, Math.round(sourceWidth * scale));
    const height = Math.max(1, Math.round(sourceHeight * scale));
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d', { alpha: true });
    if (!ctx) {
        throw new Error('Browser could not create a preview canvas.');
    }
    ctx.drawImage(image, 0, 0, width, height);
    return canvasToObjectUrl(canvas);
}

function canvasToObjectUrl(canvas) {
    return new Promise((resolve, reject) => {
        canvas.toBlob((blob) => {
            if (!blob) {
                reject(new Error('Browser could not create a preview image.'));
                return;
            }
            resolve(URL.createObjectURL(blob));
        }, 'image/png');
    });
}

function compareImageSnapshots(originalSnapshot, cleanedSnapshot, fileType) {
    if (
        originalSnapshot.width !== cleanedSnapshot.width
        || originalSnapshot.height !== cleanedSnapshot.height
    ) {
        return {
            status: 'changed',
            summary: 'Preview dimensions changed',
            detail: `Original decoded at ${formatDimensions(originalSnapshot)}; cleaned decoded at ${formatDimensions(cleanedSnapshot)}.`
        };
    }

    if (fileType === 'gif') {
        return {
            status: 'preview-only',
            summary: 'First-frame previews match in size',
            detail: 'Animated GIF frames are preserved by the cleaner but not pixel-compared in the browser preview.'
        };
    }

    const pixelCount = originalSnapshot.width * originalSnapshot.height;
    if (pixelCount > VISUAL_PIXEL_COMPARE_MAX) {
        return {
            status: 'preview-only',
            summary: 'Previews match in size',
            detail: `Full-pixel comparison was skipped for this ${formatDimensions(originalSnapshot)} image to keep local memory use bounded.`
        };
    }

    try {
        const matches = decodedPixelsMatch(
            originalSnapshot.image,
            cleanedSnapshot.image,
            originalSnapshot.width,
            originalSnapshot.height
        );
        return matches ? {
            status: 'matched',
            summary: 'Decoded pixels match',
            detail: `Original and cleaned ${formatDimensions(originalSnapshot)} previews decode identically in this browser.`
        } : {
            status: 'changed',
            summary: 'Visual difference detected',
            detail: 'The cleaned image rendered differently from the original in this browser preview.'
        };
    } catch (error) {
        return {
            status: 'preview-only',
            summary: 'Previews loaded',
            detail: `Pixel comparison was unavailable in this browser: ${error.message || 'preview canvas failed'}.`
        };
    }
}

function decodedPixelsMatch(originalImage, cleanedImage, width, height) {
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    if (!ctx) {
        throw new Error('Browser could not create a comparison canvas.');
    }

    ctx.drawImage(originalImage, 0, 0, width, height);
    const originalPixels = ctx.getImageData(0, 0, width, height).data;
    const originalCopy = new Uint8ClampedArray(originalPixels);

    ctx.clearRect(0, 0, width, height);
    ctx.drawImage(cleanedImage, 0, 0, width, height);
    const cleanedPixels = ctx.getImageData(0, 0, width, height).data;

    if (originalCopy.length !== cleanedPixels.length) {
        return false;
    }

    for (let i = 0; i < originalCopy.length; i++) {
        if (originalCopy[i] !== cleanedPixels[i]) {
            return false;
        }
    }
    return true;
}

function renderVisualVerification(file) {
    if (!isVisualVerificationType(file.type) || !file.cleanedData) {
        return '';
    }

    const proof = file.visualProof;
    if (!proof) {
        if (!file.visualProofPromise) {
            return '';
        }

        return `
            <div class="metadata-section visual-proof">
                <h3>Visual verification</h3>
                <div class="visual-proof-summary visual-proof-pending">
                    <strong>Preparing local preview</strong>
                    <span>Metadata cleaning and re-scan are complete; the local visual comparison is still running.</span>
                </div>
            </div>
        `;
    }

    const figures = [
        proof.originalSnapshot ? renderVisualFigure('Original', proof.originalSnapshot, file.name) : '',
        proof.cleanedSnapshot ? renderVisualFigure('Cleaned', proof.cleanedSnapshot, downloadName(file)) : ''
    ].filter(Boolean).join('');
    const grid = figures ? `<div class="visual-proof-grid">${figures}</div>` : '';

    return `
        <div class="metadata-section visual-proof">
            <h3>Visual verification</h3>
            <div class="visual-proof-summary ${visualProofClass(proof.status)}">
                <strong>${escapeHtml(proof.summary)}</strong>
                <span>${escapeHtml(proof.detail)}</span>
            </div>
            ${grid}
        </div>
    `;
}

function renderVisualFigure(label, snapshot, name) {
    return `
        <figure class="visual-proof-figure">
            <div class="visual-proof-frame">
                <img src="${escapeAttribute(snapshot.thumbnailUrl)}" alt="${escapeAttribute(`${label} preview of ${name}`)}" decoding="async">
            </div>
            <figcaption>
                <span>${escapeHtml(label)}</span>
                <small>${escapeHtml(formatDimensions(snapshot))}</small>
            </figcaption>
        </figure>
    `;
}

function visualProofClass(status) {
    return `visual-proof-${safeClassName(status || 'unknown')}`;
}

function formatDimensions(snapshot) {
    return `${snapshot.width} x ${snapshot.height}px`;
}

function visualVerificationError(fileType, error) {
    const typeLabel = (fileType || 'file').toUpperCase();
    const message = error?.message ? ` ${error.message}` : '';
    return `This browser could not render a local ${typeLabel} preview. Metadata cleaning and re-scan still completed.${message}`;
}

function revokeVisualProof(file, { keepVisualSource = false } = {}) {
    if (!file) {
        return;
    }
    abortVisualVerification(file);
    if (!keepVisualSource) {
        file.visualSourceFile = null;
        file.visualSourceDimensions = null;
    }
    if (!file.visualProof) return;

    revokeVisualProofObject(file.visualProof);
    file.visualProof = null;
}

function abortVisualVerification(file) {
    file.visualProofAbortController?.abort();
    file.visualProofAbortController = null;
}

function revokeVisualProofObject(proof) {
    if (!proof) {
        return;
    }
    for (const snapshot of [proof.originalSnapshot, proof.cleanedSnapshot]) {
        revokeVisualSnapshot(snapshot);
    }
}

function revokeVisualSnapshot(snapshot) {
    if (snapshot?.thumbnailUrl) {
        URL.revokeObjectURL(snapshot.thumbnailUrl);
    }
}

function renderPreservedMetadataNote(fileType) {
    const preserved = {
        jpeg: 'JPEG orientation, JFIF print density and color data can be kept for display and printing.',
        png: 'PNG transparency, physical dimensions, known color chunks and a minimal orientation field are kept when present. Review the rendered copy.',
        webp: 'WebP image, alpha, animation, color profile and non-default orientation are kept when present. Orientation support varies between viewers.',
        avif: 'AVIF image item data is kept; EXIF/XMP metadata items and Content Credentials boxes are neutralized where the browser parser can identify them.',
        gif: 'GIF frames, transparency controls, plain-text image blocks, and animation loops are kept so animation and appearance are preserved.',
        tiff: 'TIFF image dimensions, resolution, orientation, strip/tile offsets and image data are kept so the raster content remains readable.',
        heic: 'HEIC/HEIF image item data is kept; EXIF/XMP metadata items and Content Credentials boxes are neutralized where the browser parser can identify them.',
        heif: 'HEIC/HEIF image item data is kept; EXIF/XMP metadata items and Content Credentials boxes are neutralized where the browser parser can identify them.',
        mp4: 'Media tracks are retained. Known metadata boxes and handler names are cleared in place.',
        mov: 'Media tracks are retained. Known metadata boxes and handler names are cleared in place.',
        mp3: 'MP3 audio frames are kept; ID3v1/ID3v2, APEv2, and Lyrics3 tags, comments, private frames, and embedded artwork are removed.',
        flac: 'FLAC audio frames, stream info, seek tables, and padding are kept; Vorbis comments, embedded artwork, application blocks, cue sheets, and ID3/APE tags are removed.',
        wav: 'WAV format and sample data are kept; LIST/INFO tags, Broadcast Wave bext, iXML/XMP, ID3 chunks, cue labels, and other non-audio chunks are removed.',
        ogg: 'OGG audio packets and codec headers are kept; the Vorbis comment header (tags, vendor string, and embedded artwork comments) is replaced with an empty one and pages are renumbered.',
        epub: 'Book content and styles are kept. The new book ID is based on the cleaned content. Matching copies can be linked. The modification time is reset.',
        svg: 'SVG drawing elements are kept while metadata elements, title/description text, XML comments, processing instructions, active content, event handlers, external references, and editor namespace attributes are removed. Base64 data URIs holding supported raster images are recursively cleaned; other data URI content is preserved and kept in review.'
    };

    if (preserved[fileType]) {
        return `
        <div class="metadata-note">
            <strong>Kept for correct display:</strong> ${escapeHtml(preserved[fileType])}
        </div>
    `;
    }

    if (fileType === 'docx') {
        const note = 'Cleaning removes comments and reviewer names. Accepting tracked text edits requires your approval and removes deleted text. Review the copy in Word.';
        return `
        <div class="metadata-note">
            <strong>Changes document content.</strong> ${escapeHtml(note)}
        </div>
    `;
    }

    if (fileType === 'pdf') {
        const note = 'Removing attachments requires your approval. Annotations can change. JPEG image streams are checked directly or through a supported ASCII encoding. Other images and visible page content can retain identifying information.';
        return `
        <div class="metadata-note">
            <strong>Check the PDF before sharing.</strong> ${escapeHtml(note)}
        </div>
    `;
    }

    return '';
}

function closeModal() {
    resetMetadataModal();
}

function resetMetadataModal({ restoreFocus = true } = {}) {
    resetMetadataModalElement(modal, modalBody, { lastFocusedElement, restoreFocus });
    lastFocusedElement = null;
}

function trapModalFocus(event) {
    const focusable = modal.querySelectorAll('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])');
    if (focusable.length === 0) return;

    const first = focusable[0];
    const last = focusable[focusable.length - 1];

    if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
    }
}

function downloadName(file) {
    return exportName(file, [...files.keys()].indexOf(file.id), keepNames.checked);
}

function confirmDownload(selection, skipped = 0, excluded = 0) {
    if (!selection.every(canDownloadFile)) {
        showDropFeedback('Could not confirm the workbook review. Add the original again before downloading.');
        return false;
    }
    const review = selection.filter((file) => file.status === 'warning').length;
    const pending = selection.filter((file) => file.visualProofPromise).length;
    const notes = formulaDownloadWarnings(selection);
    if (review) notes.push(`Files marked Review may still contain identifying information or look different (${review}).`);
    if (pending) notes.push(`Visual checks still running (${pending}).`);
    if (excluded) notes.push(`Flagged workbooks left out of this ZIP (${excluded}).`);
    if (skipped) notes.push(`Files without a processed copy will be left out (${skipped}).`);
    // Explain the first-open risk in existing confirmations. A calculation
    // advisory on its own does not add a new approval or download gate.
    const opening = notes.length && calcDownloadNote(selection);
    if (opening) notes.push(opening);
    if (notes.length && selection.some(file => printPreviewNote(file))) {
        notes.push('Compare workbook print previews with the originals before sharing.');
    }
    return !notes.length || window.confirm(notes.join('\n') + '\n\nDownload anyway?');
}

function downloadFile(id) {
    const file = files.get(id);
    if (!file?.cleanedData || !confirmDownload([file])) return;

    const blob = new Blob([file.cleanedData], { type: getMimeType(file.type) });
    const url = URL.createObjectURL(blob);

    triggerDownload(url, downloadName(file));
}

async function downloadAllFiles() {
    if (activeZip) return;

    // Confirm and export one snapshot, preserving the original positions for
    // filename numbering. An omitted file never enters the ZIP worker.
    const cleaned = [...files.values()].map((file, index) => ({ file, index }))
        .filter(({ file }) => file.cleanedData);
    const selected = cleaned.filter(({ file }) => workbookDownloadApproval(file) !== 'held' &&
        (!excludeWorkbooks?.checked || !flaggedWorkbook(file)));
    const copies = selected.map(({ file }) => file);
    if (!copies.length || !confirmDownload(copies, files.size - cleaned.length, cleaned.length - copies.length)) return;

    const usedNames = new Set();
    const entries = selected.map(({ file, index }) => ({
        name: uniqueFilename(exportName(file, index, keepNames.checked), usedNames),
        data: new Blob([file.cleanedData])
    }));
    const generation = fileCollectionGeneration;
    const request = { id: null, canceled: false };
    activeZip = request;
    showZipProgress({
        completedEntries: 0,
        totalEntries: entries.length,
        processedBytes: 0,
        totalBytes: entries.reduce((sum, entry) => sum + entry.data.size, 0)
    });
    updateActions();

    try {
        // The selection can change while the worker restarts.
        if (!wasmReady) await workerReadyPromise;
        if (request.canceled) return;
        const result = await sendWorkerMessage('zip', { entries }, {
            onProgress: showZipProgress,
            onRequestId(id) {
                request.id = id;
            }
        });
        if (generation !== fileCollectionGeneration) {
            return;
        }
        // Cancellation can race the worker's final reply. Never download a
        // completed archive containing a removed or newly excluded workbook.
        if (request.canceled || copies.some(file => files.get(file.id) !== file || !canDownloadFile(file) ||
            (excludeWorkbooks?.checked && flaggedWorkbook(file)))) {
            showDropFeedback('The selection changed. Download the ZIP again.');
            return;
        }
        const url = URL.createObjectURL(result.blob);
        triggerDownload(url, 'metadata-cleaned.zip');
        clearDropFeedback();
    } catch (e) {
        if (!request.canceled && generation === fileCollectionGeneration) {
            showDropFeedback(e.message || 'Unable to create ZIP file.');
        }
    } finally {
        // A canceled request has already released the page, and a newer ZIP
        // may be running by now.
        if (activeZip === request) {
            activeZip = null;
            updateActions();
        }
    }
}

function triggerDownload(url, filename) {
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

function extensionFor(name) {
    const index = name.lastIndexOf('.');
    if (index <= 0 || index === name.length - 1) {
        return '';
    }
    return name.slice(index + 1).toLowerCase();
}

function emptyMetadata(fileType) {
    return {
        file_type: fileType,
        metadata_found: [],
        total_metadata_bytes: 0
    };
}

const MIME_TYPES = {
    jpeg: 'image/jpeg',
    png: 'image/png',
    webp: 'image/webp',
    avif: 'image/avif',
    gif: 'image/gif',
    heic: 'image/heic',
    heif: 'image/heif',
    tiff: 'image/tiff',
    svg: 'image/svg+xml',
    mp4: 'video/mp4',
    mov: 'video/quicktime',
    mp3: 'audio/mpeg',
    flac: 'audio/flac',
    wav: 'audio/wav',
    ogg: 'audio/ogg',
    pdf: 'application/pdf',
    docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
    odt: 'application/vnd.oasis.opendocument.text',
    ods: 'application/vnd.oasis.opendocument.spreadsheet',
    odp: 'application/vnd.oasis.opendocument.presentation',
    epub: 'application/epub+zip'
};

function getMimeType(type) {
    return MIME_TYPES[type] || 'application/octet-stream';
}

function formatSize(bytes) {
    if (bytes === 0) return '0 B';
    const k = 1024;
    const sizes = ['B', 'KB', 'MB', 'GB'];
    const i = Math.min(Math.floor(Math.log(bytes) / Math.log(k)), sizes.length - 1);
    return `${(bytes / k ** i).toFixed(1)} ${sizes[i]}`;
}

function escapeHtml(text) {
    const div = document.createElement('div');
    div.textContent = String(text);
    return div.innerHTML;
}

function escapeAttribute(text) {
    return escapeHtml(text).replaceAll('"', '&quot;').replaceAll("'", '&#39;');
}

function safeClassName(text) {
    return String(text).toLowerCase().replace(/[^a-z0-9_-]/g, '-');
}

function registerServiceWorker() {
    if (!('serviceWorker' in navigator) || location.protocol === 'file:') {
        return;
    }

    // The worker lives beside the page, outside the build-specific assets.
    navigator.serviceWorker.register(new URL('./sw.js', location.href)).catch((e) => {
        console.warn('Service worker registration failed:', e);
    });
}
