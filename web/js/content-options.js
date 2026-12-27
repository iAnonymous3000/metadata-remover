// Destructive changes use an explicit per-file allowlist. Neither a scanner
// warning nor a filename can grant permission or supply the label for one.
const options = {
    removeSpeakerNotes: {
        types: ['pptx', 'odp'],
        subject: 'Speaker notes',
        label: n => `Remove speaker notes (${n} ${n === 1 ? 'text box' : 'text boxes'})`,
        warning: 'Presenter text and its formatting will be lost, including in printed notes. Slide content stays. Other objects on notes pages can remain.',
        done: n => `Cleared speaker notes (${n} ${n === 1 ? 'text box' : 'text boxes'})`
    },
    removePictureDescriptions: {
        types: ['pptx', 'odp'],
        subject: 'Picture descriptions',
        label: n => `Remove ${n} picture description${n === 1 ? '' : 's'}`,
        warning: 'This deletes the entire alternative text if it ends in an image extension, even if it is useful. Screen reader users may lose context. Add an accurate description before sharing.',
        done: n => `Removed ${n} picture description${n === 1 ? '' : 's'}`
    },
    removeWorkbookVersion: {
        types: ['xlsx'],
        subject: 'Workbook version details',
        label: () => 'Remove workbook version details',
        warning: 'The copy loses the saved app and build details. This can change chart labels and colors in Excel even when ordinary cleaning leaves them unchanged. Compare print previews before sharing.',
        kept: 'Kept workbook version details',
        done: () => 'Removed workbook version details'
    },
    renameColorScheme: {
        types: ['xlsx'],
        subject: 'Color scheme name',
        label: () => 'Replace the color scheme name with “Colors”',
        warning: 'Palette menus may show “Colors”. The color values and theme name stay the same. Matching words elsewhere remain.',
        kept: 'Kept color scheme name',
        done: () => 'Renamed the color scheme to “Colors”'
    },
    removeHiddenSheets: {
        types: ['xlsx', 'ods'],
        subject: 'Hidden worksheets',
        label: n => `Delete ${n} hidden worksheet${n === 1 ? '' : 's'}`,
        warning: 'All hidden sheets, including their cells and formatting, will be lost. Other workbooks that refer to them can break. Check your totals.',
        done: n => `Deleted ${n} hidden worksheet${n === 1 ? '' : 's'}`
    },
    removePdfCaptions: {
        types: ['pdf'],
        subject: 'Free-text annotations',
        label: n => `Remove ${n} free-text annotation${n === 1 ? '' : 's'}`,
        warning: 'Editable captions, labels and callouts will disappear. This can expose text or images underneath. It does not redact the page.',
        done: n => `Removed ${n} free-text annotation${n === 1 ? '' : 's'}`
    },
    acceptOdtChanges: {
        types: ['odt'],
        subject: 'Tracked changes',
        label: n => `Accept ${n} tracked text change${n === 1 ? '' : 's'}`,
        warning: 'All tracked edits will be accepted. Inserted text stays. Deleted text, edit comments, reviewer names and dates will be lost. The page can change.',
        done: n => `Accepted ${n} tracked text change${n === 1 ? '' : 's'}`
    }
};

export function workbookDetail({ action }) {
    return action === 'removeWorkbookVersion' || action === 'renameColorScheme';
}

export function describeOptions(type, offered = []) {
    const seen = new Set();
    if (!Array.isArray(offered)) throw new Error('Could not read the content options.');
    return offered.map(({ action, count, blocked }) => {
        if (typeof action !== 'string' || !Object.hasOwn(options, action) || !options[action].types.includes(type) || seen.has(action) ||
            !Number.isSafeInteger(count) || (workbookDetail({ action }) && count > 1) || (blocked === undefined ? count <= 0 :
                count !== 0 || typeof blocked !== 'string' || !blocked.trim())) {
            throw new Error('Cannot describe this content change. No copy was created.');
        }
        seen.add(action);
        const { subject, label, warning, done, kept } = options[action];
        if (blocked) return { action, count, blocked, subject };
        return { action, count, blocked, label: label(count), warning, done: done(count), kept };
    });
}

function isSelection(item) {
    return item != null && typeof item.action === 'string' && Object.hasOwn(options, item.action) &&
        Number.isSafeInteger(item.count) && item.count > 0 && (!workbookDetail(item) || item.count === 1) &&
        Object.keys(item).length === 2 &&
        Object.hasOwn(item, 'action') && Object.hasOwn(item, 'count');
}

export function validRemovals(file) {
    const selected = file.removals ?? [];
    const seen = new Set();
    return Array.isArray(selected) && selected.every(item => {
        if (!isSelection(item)) return false;
        const { action, count } = item;
        if (seen.has(action) || !options[action].types.includes(file.type) ||
            (action === 'acceptOdtChanges' && file.approvedChange)) return false;
        seen.add(action);
        return file.contentOptions?.some(item => !item.blocked && item.action === action && item.count === count);
    });
}

export function selectRemoval(file, action, checked) {
    const item = file.contentOptions?.find(option => option.action === action && !option.blocked);
    if (file.status !== 'pending' || !item) return;
    file.removals = file.removals.filter(value => value.action !== action);
    if (checked) {
        if (action === 'acceptOdtChanges') file.approvedChange = null;
        file.removals.push({ action, count: item.count });
    }
}

export function selectedContent(file) {
    return (file.contentOptions ?? []).filter(item => file.removals.some(s => s.action === item.action));
}

export function removalsMatch(requested = [], applied = []) {
    return Array.isArray(requested) && Array.isArray(applied) && requested.length === applied.length &&
        requested.every((item, i) => isSelection(item) && isSelection(applied[i]) &&
            applied[i].action === item.action && applied[i].count === item.count);
}
