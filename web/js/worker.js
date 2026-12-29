import {
    beginFileMessage,
    clearStoredFileData,
    createWorkerFileState,
    deleteStoredFileData,
    finishFileMessage,
    forgetFailedRequestData,
    getStoredFileData,
    handleWorkerControlMessage,
    shouldSkipFileMessage,
    storeFileData
} from './worker-state.js';
import { errorToString, fileError, isFatalWasmError } from './worker-errors.js';
import { createZip } from './zip-download.js';

const scriptUrl = import.meta.url;
const basePath = scriptUrl.substring(0, scriptUrl.lastIndexOf('/js/'));
const WASM_PATH = `${basePath}/wasm/metadata_remover.js`;

let wasmModule = null;
const fileState = createWorkerFileState();
// A late cancel must not retain the ID of an already finished archive.
const pendingZipRequests = new Map();
const ready = initWasm();
let messageQueue = Promise.resolve();

self.addEventListener('message', (event) => {
    const message = event.data;
    if (message?.type === 'cancel-zip' && message.requestId) {
        pendingZipRequests.get(message.requestId)?.abort();
        return;
    }

    if (handleWorkerControlMessage(fileState, message)) {
        return;
    }

    if (message?.type === 'zip') pendingZipRequests.set(message.requestId, new AbortController());
    const generation = beginFileMessage(fileState, message);
    messageQueue = messageQueue.then(
        () => runQueuedMessage(message, generation),
        () => runQueuedMessage(message, generation)
    );
});

async function initWasm() {
    try {
        const wasm = await import(WASM_PATH);
        const binary = await wasm.default();
        if (![wasm, binary].every(api => typeof api?.process_file_with_approval === 'function' &&
            typeof api?.process_file_with_options === 'function')) {
            throw new Error('The file processor is out of date. Reload while online to update it.');
        }
        wasmModule = wasm;
        self.postMessage({ type: 'ready', version: wasm.version?.(), supportsDocumentApproval: true, supportsContentRemoval: true });
    } catch {
        self.postMessage({ type: 'fatal', error: 'Could not load a compatible file processor. Reload while online to update it.' });
    }
}

async function runQueuedMessage(message, generation) {
    try {
        await handleMessage(message, generation);
    } finally {
        finishFileMessage(fileState, message);
    }
}

async function handleMessage(message, generation) {
    try {
        await ready;
        if (!wasmModule || shouldSkipFileMessage(fileState, message, generation)) {
            return;
        }

        if (message.type === 'analyze') {
            await analyzeFile(message, generation);
        } else if (message.type === 'process') {
            await processFile(message, generation);
        } else if (message.type === 'zip') {
            await createZipDownload(message);
        }
    } catch (e) {
        const fatal = isFatalWasmError(e);
        forgetFailedRequestData(fileState, message);
        self.postMessage({
            type: 'failed',
            requestId: message.requestId,
            id: message.id,
            fatal,
            fileType: e.fileType,
            error: errorToString(e)
        });

        if (fatal) {
            clearStoredFileData(fileState);
            setTimeout(() => self.close(), 0);
        }
    } finally {
        if (message.type === 'zip') {
            pendingZipRequests.delete(message.requestId);
        }
    }
}

async function analyzeFile(message, generation) {
    const buffer = await message.file.arrayBuffer();
    const data = new Uint8Array(buffer);
    if (shouldSkipFileMessage(fileState, message, generation)) {
        return;
    }

    let result;
    try {
        result = wasmModule.analyze_file(data);
    } catch (e) {
        throw fileError(e?.fileType || 'unknown', e);
    }

    if (!storeFileData(fileState, message.id, data, generation)) {
        return;
    }

    self.postMessage({
        type: 'analyzed',
        requestId: message.requestId,
        id: message.id,
        fileType: result.fileType,
        requiredChange: result.requiredChange,
        optionalChange: result.optionalChange,
        calcOnOpen: result.calcOnOpen,
        calcTextCell: result.calcTextCell,
        chartMayChange: result.chartMayChange,
        calcLayout: result.calcLayout,
        calcAlsoZero: result.calcAlsoZero,
        contentOptions: result.contentOptions,
        metadata: result.metadata
    });
}

async function processFile(message, generation) {
    let data = getStoredFileData(fileState, message.id);
    if (!data && message.file) {
        const buffer = await message.file.arrayBuffer();
        data = new Uint8Array(buffer);
        if (!storeFileData(fileState, message.id, data, generation)) {
            return;
        }
    }

    if (shouldSkipFileMessage(fileState, message, generation)) {
        return;
    }

    if (!data) {
        throw new Error('File data is no longer available.');
    }

    let result;
    try {
        result = message.removals?.length
            ? wasmModule.process_file_with_options(data, message.approvedChange ?? '', message.removals)
            : wasmModule.process_file_with_approval(data, message.approvedChange ?? '');
    } catch (e) {
        throw fileError(e?.fileType || wasmModule.detect_file_type(data), e);
    }

    const { cleaned, verification } = result;
    const cleanedBuffer = cleaned.buffer.slice(cleaned.byteOffset, cleaned.byteOffset + cleaned.byteLength);

    deleteStoredFileData(fileState, message.id);
    self.postMessage({
        type: 'processed',
        requestId: message.requestId,
        id: message.id,
        verification,
        appliedRemovals: result.appliedRemovals,
        cleanedBuffer
    }, [cleanedBuffer]);
}

async function createZipDownload(message) {
    const zip = await createZip(message.entries || [], {
        signal: pendingZipRequests.get(message.requestId).signal,
        onProgress(progress) {
            self.postMessage({
                type: 'zip-progress',
                requestId: message.requestId,
                ...progress
            });
        }
    });

    self.postMessage({
        type: 'zip-created',
        requestId: message.requestId,
        blob: zip
    });
}
