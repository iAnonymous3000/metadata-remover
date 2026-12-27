//! Optional document edits. Inspect and apply use the same plan. Ranges always
//! refer to the original XML, even when both slide options are selected.
pub(super) mod presentations;
mod revisions;
mod sheets;
pub(super) mod workbook;
pub(super) use sheets::hidden_table_style;
#[cfg(test)]
mod tests;

use super::{detect_kind, parse_archive, OoxmlKind, ZipArchive};
use crate::content::{Action, Check, Choice, Selection, MISMATCH};
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const CONTENT: &str = "content.xml";
const XML_ERROR: &str =
    "Some document parts could not be checked. Edit this content in the original app.";
const COMPLEX: &str =
    "This document is too complex for automatic removal. Edit it in the original app.";
const MAX_EDITS: usize = 100_000;

// A Writer document can keep recording future edits after the last revision
// is accepted. Suppress only that empty setting, never an unfamiliar history.
pub(super) fn empty_tracking_setting(xml: &str) -> bool {
    parse(xml).is_ok_and(|doc| {
        doc.descendants()
            .filter(|n| n.tag_name().name() == "tracked-changes")
            .all(|node| {
                node.has_tag_name((TEXT, "tracked-changes"))
                    && node
                        .children()
                        .all(|n| n.is_text() && n.text().unwrap_or("").trim().is_empty())
            })
    })
}

pub(super) fn parse(xml: &str) -> Check<Document<'_>> {
    Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .map_err(|_| XML_ERROR)
}

fn xml(archive: &ZipArchive<'_>, name: &str) -> Check<String> {
    archive
        .read_xml(name)
        .map_err(|_| XML_ERROR)?
        .ok_or(XML_ERROR)
}

pub(super) fn current_xml(
    archive: &ZipArchive<'_>,
    changed: &BTreeMap<String, Vec<u8>>,
    name: &str,
) -> Result<Option<String>, String> {
    match changed.get(name) {
        Some(bytes) => String::from_utf8(bytes.clone())
            .map(Some)
            .map_err(|_| XML_ERROR.into()),
        None => archive.read_xml(name),
    }
}

fn tags<'a, 'input>(
    node: Node<'a, 'input>,
    ns: &'static str,
    tag: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.descendants()
        .filter(move |n| n.has_tag_name((ns, tag)))
}

fn only<'a, 'input>(node: Node<'a, 'input>, ns: &str, tag: &str) -> Check<Node<'a, 'input>> {
    let mut iter = node.children().filter(|n| n.has_tag_name((ns, tag)));
    let child = iter.next().ok_or(XML_ERROR)?;
    if iter.next().is_some() {
        return Err(XML_ERROR);
    }
    Ok(child)
}

type Span = (Range<usize>, String);
#[derive(Default)]
struct Plan {
    spans: BTreeMap<String, Vec<Span>>,
    remove: BTreeSet<String>,
    edits: usize,
}

impl Plan {
    fn replace(&mut self, part: &str, range: Range<usize>, value: String) -> Check<()> {
        if self.edits >= MAX_EDITS {
            return Err(COMPLEX);
        }
        self.edits += 1;
        self.spans
            .entry(part.to_owned())
            .or_default()
            .push((range, value));
        Ok(())
    }

    fn delete(&mut self, part: &str, node: Node<'_, '_>) -> Check<()> {
        self.replace(part, node.range(), String::new())
    }

    fn run(&mut self, archive: &ZipArchive<'_>, kind: OoxmlKind, action: Action) -> Check<usize> {
        use Action::*;
        match (kind, action) {
            (OoxmlKind::Pptx, RemoveSpeakerNotes | RemovePictureDescriptions) => {
                presentations::powerpoint(archive, action, self)
            }
            (OoxmlKind::Odp, RemoveSpeakerNotes | RemovePictureDescriptions) => {
                presentations::impress(archive, action, self)
            }
            (OoxmlKind::Odt, AcceptOdtChanges) => revisions::accept(archive, self),
            (OoxmlKind::Xlsx, RemoveHiddenSheets) => sheets::excel(archive, self),
            (OoxmlKind::Xlsx, RemoveWorkbookVersion | RenameColorScheme) => {
                workbook::plan(archive, action, self)
            }
            (OoxmlKind::Ods, RemoveHiddenSheets) => sheets::calc(archive, self),
            _ => Err(MISMATCH),
        }
    }

    // Cached raster previews can show an earlier version, including old text.
    fn drop_preview(&mut self, archive: &ZipArchive<'_>) -> Check<()> {
        // ODF 1.4 Part 2 specifies this one file. Other items under the
        // same directory are not necessarily disposable previews.
        const PREVIEW: &str = "Thumbnails/thumbnail.png";
        const MANIFEST: &str = "META-INF/manifest.xml";
        const NS: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
        if !archive.has_entry(PREVIEW) {
            return Ok(());
        }
        for part in [CONTENT, "styles.xml"] {
            if let Some(source) = archive.read_xml(part).map_err(|_| XML_ERROR)? {
                if source.contains("href")
                    && parse(&source)?.descendants().any(|node| {
                        node.attributes()
                            .any(|attr| attr.name() == "href" && attr.value().contains(PREVIEW))
                    })
                {
                    return Err("The preview image is also used in the document. Edit the original in its own app.");
                }
            }
        }
        self.remove.insert(PREVIEW.into());
        if archive.has_entry(MANIFEST) {
            let text = xml(archive, MANIFEST)?;
            for entry in tags(parse(&text)?.root(), NS, "file-entry") {
                if entry.attribute((NS, "full-path")) == Some(PREVIEW) {
                    self.delete(MANIFEST, entry)?;
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn content_options(data: &[u8]) -> Vec<Choice> {
    use Action::*;
    let Ok(archive) = parse_archive(data) else {
        return vec![];
    };
    let Some(kind) = detect_kind(&archive) else {
        return vec![];
    };
    let actions: &[Action] = match kind {
        OoxmlKind::Odt => &[AcceptOdtChanges],
        OoxmlKind::Pptx | OoxmlKind::Odp => &[RemoveSpeakerNotes, RemovePictureDescriptions],
        OoxmlKind::Xlsx => &[RemoveHiddenSheets, RemoveWorkbookVersion, RenameColorScheme],
        OoxmlKind::Ods => &[RemoveHiddenSheets],
        _ => &[],
    };
    actions
        .iter()
        .filter_map(|&action| {
            let mut plan = Plan::default();
            let count = plan.run(&archive, kind, action).and_then(|n| {
                if n > 0 && kind.is_odf() {
                    plan.drop_preview(&archive)?;
                }
                Ok(n)
            });
            Choice::checked(action, count)
        })
        .collect()
}

pub(super) fn apply(
    archive: &ZipArchive<'_>,
    kind: OoxmlKind,
    selections: &[Selection],
    removed: &mut BTreeSet<String>,
    changed: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let mut plan = Plan::default();
    for selection in selections {
        let count = plan.run(archive, kind, selection.action)?;
        if count == 0 || count != selection.count {
            return Err(MISMATCH.into());
        }
    }
    if kind.is_odf() {
        plan.drop_preview(archive)?;
    }
    removed.extend(plan.remove);
    for (name, mut spans) in plan.spans {
        if removed.contains(&name) {
            return Err(COMPLEX.into());
        }
        let original = xml(archive, &name)?;
        spans.sort_unstable_by_key(|(range, _)| range.start);
        let mut out = String::with_capacity(original.len());
        let mut at = 0;
        for (range, replacement) in spans {
            out.push_str(original.get(at..range.start).ok_or(COMPLEX)?);
            out.push_str(&replacement);
            at = range.end;
        }
        out.push_str(original.get(at..).ok_or(COMPLEX)?);
        parse(&out)?;
        changed.insert(name, out.into_bytes());
    }
    Ok(())
}
