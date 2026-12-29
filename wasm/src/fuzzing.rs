//! Native entry points for wasm/fuzz. Compiled only for fuzzing and tests, so
//! nothing here reaches the site.
use crate::{content, ooxml};

/// Run every path the page can reach for one file, including each approval and
/// each optional content removal that analysis would offer for it.
pub fn exercise(data: &[u8]) {
    run(data);
}

/// Build a document from an editable text form, so that a mutation reaches the
/// document parsers instead of stopping at a ZIP checksum or a PDF offset.
///
/// Input that starts with `%PDF` gets a fresh cross-reference table. Anything
/// else is a list of package parts, each introduced by a `=== name` line.
pub fn build_document(input: &[u8]) -> Option<Vec<u8>> {
    if input.starts_with(b"%PDF") {
        build_pdf(input)
    } else {
        build_package(input)
    }
}

#[derive(Debug, PartialEq)]
struct Completed {
    approval: &'static str,
    removals: Vec<content::Action>,
}

fn run(data: &[u8]) -> Vec<Completed> {
    let kind = crate::detect_file_type(data);
    let _ = crate::extract_metadata_info(data);
    let _ = crate::remove_metadata_bytes(data);
    if crate::validate_file_bytes(data).is_err() {
        return vec![];
    }
    let analysis = crate::analyze_detected_file(data, kind.clone());

    let approval = match kind.as_str() {
        "pdf" => crate::REMOVE_ATTACHMENTS,
        "docx" => crate::ACCEPT_REVISIONS,
        "xlsx" => crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK,
        "odt" | "ods" | "odp" => crate::REPLACE_ODF_REVIEWERS,
        // Neither has an approval. Slides do have optional removals.
        "pptx" | "epub" => "",
        _ => return vec![],
    };
    let offered: Vec<_> = analysis
        .content_options
        .iter()
        .filter(|choice| choice.blocked.is_none())
        .map(|choice| content::Selection {
            action: choice.action,
            count: choice.count,
        })
        .collect();

    // No removal, each one alone, then all of them together.
    let mut selections = vec![vec![]];
    selections.extend(offered.iter().map(|&item| vec![item]));
    if offered.len() > 1 {
        selections.push(offered);
    }

    let mut completed = Vec::new();
    let mut approvals = vec!["", approval];
    approvals.dedup();
    for approval in approvals {
        for selected in &selections {
            if crate::clean_and_rescan(data, &kind, approval, selected).is_ok() {
                completed.push(Completed {
                    approval,
                    removals: selected.iter().map(|s| s.action).collect(),
                });
            }
        }
    }
    completed
}

const MAX_PARTS: usize = 64;
const MAX_NAME: usize = 256;

fn build_package(input: &[u8]) -> Option<Vec<u8>> {
    const MARKER: &[u8] = b"=== ";
    let mut parts: Vec<(&str, &[u8])> = Vec::new();
    let mut rest = input.strip_prefix(MARKER)?;
    loop {
        let line = find(rest, b"\n")?;
        let name = std::str::from_utf8(&rest[..line]).ok()?;
        if name.len() > MAX_NAME || parts.len() == MAX_PARTS {
            return None;
        }
        rest = &rest[line + 1..];
        let Some(end) = find(rest, b"\n=== ") else {
            parts.push((name, rest));
            return Some(ooxml::stored_zip(&parts));
        };
        parts.push((name, &rest[..end]));
        rest = &rest[end + 1 + MARKER.len()..];
    }
}

fn build_pdf(input: &[u8]) -> Option<Vec<u8>> {
    const MAX_OBJECTS: usize = 256;
    let trailer = input.windows(9).rposition(|w| w == b"\ntrailer\n")? + 1;
    let (body, trailer) = input.split_at(trailer);
    let mut offsets = vec![0; MAX_OBJECTS];
    let mut at = 0;
    for line in body.split_inclusive(|&byte| byte == b'\n') {
        let id = std::str::from_utf8(line)
            .ok()
            .and_then(|line| line.trim_end().strip_suffix(" 0 obj"))
            .and_then(|id| id.parse::<usize>().ok());
        if let Some(slot) = id.and_then(|id| offsets.get_mut(id)) {
            *slot = at;
        }
        at += line.len();
    }

    let mut out = body.to_vec();
    out.extend_from_slice(format!("xref\n0 {MAX_OBJECTS}\n").as_bytes());
    for offset in offsets {
        let entry = match offset {
            0 => "0000000000 65535 f \n".to_string(),
            _ => format!("{offset:010} 00000 n \n"),
        };
        out.extend_from_slice(entry.as_bytes());
    }
    out.extend_from_slice(trailer);
    out.extend_from_slice(format!("\nstartxref\n{}\n%%EOF\n", body.len()).as_bytes());
    Some(out)
}

fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use content::Action::{self, *};
    use std::path::Path;

    fn seed(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fuzz/seeds/documents")
            .join(name);
        build_document(&std::fs::read(path).unwrap()).unwrap()
    }

    // A seed that stops short of its path would leave the fuzzer to find the
    // document structure by chance, and the job would still pass.
    #[test]
    fn seeds_reach_every_approval_and_every_optional_removal() {
        let cases: &[(&str, &str, &[Action])] = &[
            ("docx-tracked-edits.txt", crate::ACCEPT_REVISIONS, &[]),
            (
                "pdf-attachment-and-caption.txt",
                crate::REMOVE_ATTACHMENTS,
                &[RemovePdfCaptions],
            ),
            ("pdf-caption.txt", "", &[RemovePdfCaptions]),
            (
                "xlsx-linked-hidden-sheet.txt",
                crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK,
                &[],
            ),
            (
                "xlsx-chart-labels.txt",
                crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK,
                &[],
            ),
            (
                "xlsx-version-and-colors.txt",
                "",
                &[RemoveHiddenSheets, RemoveWorkbookVersion, RenameColorScheme],
            ),
            ("xlsx-hidden-sheet.txt", "", &[RemoveHiddenSheets]),
            ("ods-hidden-sheets.txt", "", &[RemoveHiddenSheets]),
            ("odt-tracked-changes.txt", "", &[AcceptOdtChanges]),
            (
                "pptx-notes-and-descriptions.txt",
                "",
                &[RemoveSpeakerNotes, RemovePictureDescriptions],
            ),
            (
                "odp-notes-and-descriptions.txt",
                "",
                &[RemoveSpeakerNotes, RemovePictureDescriptions],
            ),
            (
                "odp-reviewers.txt",
                crate::REPLACE_ODF_REVIEWERS,
                &[RemoveSpeakerNotes],
            ),
        ];
        for &(name, approval, removals) in cases {
            let completed = run(&seed(name));
            let expected = Completed {
                approval,
                removals: removals.to_vec(),
            };
            assert!(completed.contains(&expected), "{name}: {completed:?}");
        }
    }

    // These notices depend on properties that cleaning removes, so analysis is
    // the only place that reads them.
    #[test]
    fn seeds_reach_each_spreadsheet_opening_notice() {
        let analyze = |name| crate::analyze_detected_file(&seed(name), "xlsx".into());
        assert!(analyze("xlsx-row-heights.txt").calc_layout.is_some());
        assert_eq!(
            analyze("xlsx-legacy-chart.txt").chart_may_change,
            Some(true)
        );
        assert!(analyze("xlsx-manual-text.txt").calc_text_cell.is_some());
        assert!(matches!(
            analyze("xlsx-manual-blank.txt").calc_on_open,
            Some(ooxml::CalcOnOpen::ManualBlank)
        ));
    }

    #[test]
    fn every_document_seed_is_a_cleanable_file() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds/documents");
        for entry in std::fs::read_dir(dir).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!run(&seed(&name)).is_empty(), "{name}");
        }
    }

    #[test]
    fn every_parser_seed_is_a_cleanable_file() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = root.join("fuzz/seeds/parsers");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let data = std::fs::read(&path).unwrap();
            let cleaned = crate::remove_metadata_bytes(&data).is_ok() || !run(&data).is_empty();
            assert!(cleaned, "{}", path.display());
        }
    }
}
