//! Accept only matched, unprotected text changes. Leave the tracking setting,
//! ordinary paragraphs and inserted text intact. A deletion's old text lives
//! in the history record, not between the markers on the page.
use super::{only, parse, tags, xml, Check, Plan, ZipArchive, CONTENT, OFFICE, TEXT};
use roxmltree::Node;
use std::collections::BTreeMap;

const XML: &str = "http://www.w3.org/XML/1998/namespace";
const MANUAL: &str =
    "This file has complex, protected or unmatched changes. Resolve them in Writer before sharing.";

#[derive(PartialEq)]
enum Edit {
    Deletion,
    Insertion,
}

pub(super) fn accept(archive: &ZipArchive<'_>, plan: &mut Plan) -> Check<usize> {
    let input = xml(archive, CONTENT)?;
    if !input.contains("changed-region") && !input.contains("change-id") {
        return Ok(0);
    }
    let doc = parse(&input)?;
    let root = doc.root();
    let mut histories = tags(root, TEXT, "tracked-changes");
    let history = histories.next().ok_or(MANUAL)?;
    if histories.next().is_some()
        || history.has_attribute((TEXT, "protection-key"))
        || !history
            .parent_element()
            .is_some_and(|p| p.has_tag_name((OFFICE, "text")))
    {
        return Err(MANUAL);
    }
    let mut ids = BTreeMap::new();
    for region in history.children().filter(Node::is_element) {
        let id = region
            .attribute((XML, "id"))
            .or_else(|| region.attribute((TEXT, "id")))
            .ok_or(MANUAL)?;
        if !region.has_tag_name((TEXT, "changed-region"))
            || id.trim().is_empty()
            || region.attribute((TEXT, "id")).is_some_and(|s| s != id)
        {
            return Err(MANUAL);
        }
        let mut children = region.children().filter(Node::is_element);
        let change = children.next().ok_or(MANUAL)?;
        let edit = if change.has_tag_name((TEXT, "deletion")) {
            Edit::Deletion
        } else if change.has_tag_name((TEXT, "insertion")) {
            Edit::Insertion
        } else {
            return Err(MANUAL);
        };
        if children.next().is_some() || ids.insert(id, edit).is_some() {
            return Err(MANUAL);
        }
        only(change, OFFICE, "change-info").map_err(|_| MANUAL)?;
        for node in change.descendants().skip(1).filter(Node::is_element) {
            match (node.tag_name().namespace(), node.tag_name().name()) {
                (Some(OFFICE), "change-info")
                | (Some("http://purl.org/dc/elements/1.1/"), "creator" | "date")
                | (Some(TEXT), "p" | "h" | "span" | "s" | "tab" | "line-break") => {}
                _ => return Err(MANUAL),
            }
        }
        plan.delete(CONTENT, region)?;
    }
    let count = ids.len();
    let mut open = None;
    for marker in root.descendants().filter(|n| {
        n.has_attribute((TEXT, "change-id"))
            || (n.tag_name().namespace() == Some(TEXT)
                && matches!(
                    n.tag_name().name(),
                    "change" | "change-start" | "change-end"
                ))
    }) {
        let id = marker.attribute((TEXT, "change-id")).ok_or(MANUAL)?;
        let parent = marker.parent_element().ok_or(MANUAL)?;
        if marker.has_children()
            || marker.tag_name().namespace() != Some(TEXT)
            || !marker
                .ancestors()
                .any(|n| Some(n) == history.parent_element())
            || !marker
                .ancestors()
                .any(|n| n.has_tag_name((TEXT, "p")) || n.has_tag_name((TEXT, "h")))
            || marker
                .ancestors()
                .any(|n| n == history || n.has_tag_name((OFFICE, "annotation")))
        {
            return Err(MANUAL);
        }
        open = match (marker.tag_name().name(), open) {
            ("change", None) if ids.remove(id) == Some(Edit::Deletion) => None,
            ("change-start", None) if ids.remove(id) == Some(Edit::Insertion) => {
                Some((id, parent.id()))
            }
            ("change-end", Some(pair)) if pair == (id, parent.id()) => None,
            _ => return Err(MANUAL),
        };
        plan.delete(CONTENT, marker)?;
    }
    if !ids.is_empty() || open.is_some() {
        return Err(MANUAL);
    }
    Ok(count)
}
