//! Optional destructive edits are separate from the metadata-cleaning path.
//! A selection names both the action and the number of items the user saw.
use crate::{ooxml, pdf, MetadataInfo};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Action {
    RemoveSpeakerNotes,
    RemovePictureDescriptions,
    RemoveHiddenSheets,
    RemoveWorkbookVersion,
    RenameColorScheme,
    RemovePdfCaptions,
    AcceptOdtChanges,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub action: Action,
    pub count: usize,
}

#[derive(Serialize, Debug)]
pub(super) struct Choice {
    pub action: Action,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<&'static str>,
}

pub(super) type Check<T> = Result<T, &'static str>;

impl Choice {
    pub fn checked(action: Action, result: Check<usize>) -> Option<Self> {
        match result {
            Ok(0) => None,
            Ok(count) => Some(Self {
                action,
                count,
                blocked: None,
            }),
            Err(reason) => Some(Self {
                action,
                count: 0,
                blocked: Some(reason),
            }),
        }
    }
}

pub(super) fn options(data: &[u8], metadata: &MetadataInfo) -> Vec<Choice> {
    match metadata.file_type.as_str() {
        "pptx" | "odp" | "odt" | "xlsx" | "ods" => ooxml::content_options(data),
        "pdf"
            if metadata
                .metadata_found
                .iter()
                .any(|entry| entry.name == pdf::CAPTION) =>
        {
            Choice::checked(Action::RemovePdfCaptions, pdf::caption_count(data))
                .into_iter()
                .collect()
        }
        _ => vec![],
    }
}

// A plain workbook can have all three independent choices.
pub(super) const MAX_SELECTIONS: usize = 3;

pub(super) const MISMATCH: &str =
    "The selected content no longer matches this file. Add the original again and review your choices.";

pub(super) fn clean(
    data: &[u8],
    kind: &str,
    approval: &str,
    selected: &[Selection],
) -> Result<Vec<u8>, String> {
    if selected.is_empty() {
        return crate::clean_detected_file(data, kind, approval);
    }
    if selected.len() > MAX_SELECTIONS
        || selected.iter().enumerate().any(|(i, item)| {
            item.count == 0 || selected[..i].iter().any(|s| s.action == item.action)
        })
    {
        return Err(MISMATCH.into());
    }
    crate::validate_detected_file(data, kind)?;
    let output = match (kind, approval, selected) {
        (
            "pdf",
            "" | crate::REMOVE_ATTACHMENTS,
            [Selection {
                action: Action::RemovePdfCaptions,
                count,
            }],
        ) => pdf::remove_with_captions(data, approval == crate::REMOVE_ATTACHMENTS, Some(*count))?,
        // Permission to download a flagged workbook never permits deleting sheets.
        ("xlsx", crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK, _)
            if selected.iter().all(|s| {
                matches!(
                    s.action,
                    Action::RemoveWorkbookVersion | Action::RenameColorScheme
                )
            }) =>
        {
            ooxml::remove_with_options(data, approval, selected)?
        }
        ("odp" | "ods", crate::REPLACE_ODF_REVIEWERS, _)
        | ("odp" | "pptx" | "ods" | "xlsx" | "odt", "", _) => {
            ooxml::remove_with_options(data, approval, selected)?
        }
        _ => return Err(MISMATCH.into()),
    };
    crate::validate_cleaned_file(&output, kind)?;
    Ok(output)
}
