use super::{
    only, parse, tags, xml, Action, Check, Node, Plan, ZipArchive, COMPLEX, CONTENT, TEXT,
    XML_ERROR,
};
use crate::ooxml::is_embedded_image_candidate;

const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const SLIDE: &str = "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0";
const SVG: &str = "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0";
const NOTES: &str =
    "Some notes include links, fields or custom objects. Review them in the presentation editor.";

fn has_text(n: Node<'_, '_>) -> bool {
    n.is_text() && n.text().is_some_and(|t| !t.trim().is_empty())
}

// An empty placeholder is still a valid notes page. Ignore the automatic page
// number but keep a warning about any unrecognized text outside the placeholder.
pub(in crate::ooxml) fn empty_notes(xml: &str, odp: bool) -> bool {
    let Ok(doc) = parse(xml) else { return false };
    let (ns, child) = if odp { (SLIDE, "notes") } else { (P, "notes") };
    let mut found = false;
    for note in tags(doc.root(), ns, child) {
        found = true;
        if note.descendants().any(|n| {
            matches!(
                (n.tag_name().namespace(), n.tag_name().name()),
                (Some(P), "pic" | "graphicFrame" | "oleObj")
                    | (Some(DRAW), "image" | "object" | "object-ole" | "plugin")
            )
        }) {
            return false;
        }
        if note.descendants().filter(|&n| has_text(n)).any(|t| {
            !t.ancestors().any(|n| {
                n.has_tag_name((TEXT, "page-number"))
                    || (n.has_tag_name((A, "fld")) && n.attribute("type") == Some("slidenum"))
            })
        }) {
            return false;
        }
    }
    found
}

fn clear_paragraph(part: &str, node: Node<'_, '_>, plan: &mut Plan) -> Check<()> {
    if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
        plan.replace(part, first.range().start..last.range().end, String::new())?;
    }
    Ok(())
}

fn notes_slide(root: Node<'_, '_>, name: &str, plan: &mut Plan) -> Check<usize> {
    if !root.has_tag_name((P, "notes")) {
        return Err(NOTES);
    }
    let mut count = 0;
    for shape in tags(root, P, "sp") {
        let body = shape.children().find(|c| c.has_tag_name((P, "txBody")));
        let Some(body) = body.filter(|b| b.descendants().any(has_text)) else {
            continue;
        };
        let props = only(only(shape, P, "nvSpPr")?, P, "nvPr")?;
        let placeholder = props.children().find(|n| n.has_tag_name((P, "ph")));
        match placeholder.and_then(|ph| ph.attribute("type")) {
            Some("body") => {}
            Some("sldNum" | "dt" | "hdr" | "ftr" | "sldImg") => continue,
            _ => return Err(NOTES),
        }
        if body.descendants().any(|n| {
            n.has_tag_name((A, "fld")) || n.attributes().any(|a| a.namespace() == Some(REL))
        }) {
            return Err(NOTES);
        }
        // PowerPoint treats a break between empty paragraphs as a speaker
        // note. Keep one empty paragraph, as required by DrawingML, and
        // leave the placeholder, body properties and list style in place.
        let mut had_text = false;
        for (i, para) in body
            .children()
            .filter(|n| n.has_tag_name((A, "p")))
            .enumerate()
        {
            had_text |= para.descendants().any(has_text);
            if i == 0 {
                clear_paragraph(name, para, plan)?;
            } else {
                plan.delete(name, para)?;
            }
        }
        if !had_text {
            return Err(NOTES);
        }
        count += 1;
    }
    Ok(count)
}

fn slide_descriptions(root: Node<'_, '_>, name: &str, plan: &mut Plan) -> Check<usize> {
    if !root.has_tag_name((P, "sld")) {
        return Err(XML_ERROR);
    }
    let mut count = 0;
    for picture in tags(root, P, "pic") {
        let props = only(only(picture, P, "nvPicPr")?, P, "cNvPr")?;
        if let Some(attr) = props.attribute_node("descr") {
            if is_embedded_image_candidate(attr.value().trim()) {
                // Never remove the shape name, its ID, title, or drawing.
                plan.replace(name, attr.range(), String::new())?;
                count += 1;
            }
        }
    }
    Ok(count)
}

pub(super) fn powerpoint(
    archive: &ZipArchive<'_>,
    action: Action,
    plan: &mut Plan,
) -> Check<usize> {
    let notes = action == Action::RemoveSpeakerNotes;
    let prefix = if notes {
        "ppt/notesslides/"
    } else {
        "ppt/slides/"
    };
    let mut count = 0;
    let mut remaining = 32 * 1024 * 1024usize;
    for entry in &archive.entries {
        let name = &entry.name;
        if !name.to_ascii_lowercase().starts_with(prefix) || !name.ends_with(".xml") {
            continue;
        }
        remaining = remaining
            .checked_sub(entry.uncompressed_size as usize)
            .ok_or(COMPLEX)?;
        let source = xml(archive, name)?;
        let doc = parse(&source)?;
        count += if notes {
            notes_slide(doc.root_element(), name, plan)?
        } else {
            slide_descriptions(doc.root_element(), name, plan)?
        };
    }
    Ok(count)
}

pub(super) fn impress(archive: &ZipArchive<'_>, action: Action, plan: &mut Plan) -> Check<usize> {
    let source = xml(archive, CONTENT)?;
    let doc = parse(&source)?;
    let mut count = 0;
    for page in tags(doc.root(), DRAW, "page") {
        if action == Action::RemoveSpeakerNotes {
            for note in tags(page, SLIDE, "notes") {
                for frame in tags(note, DRAW, "frame") {
                    let Some(body) = frame
                        .children()
                        .find(|n| n.has_tag_name((DRAW, "text-box")))
                    else {
                        continue;
                    };
                    if !body.descendants().any(has_text) {
                        continue;
                    }
                    match frame.attribute((SLIDE, "class")) {
                        Some("notes") => {}
                        Some("page-number" | "date-time" | "header" | "footer" | "page") => {
                            continue
                        }
                        _ => return Err(NOTES),
                    }
                    // A linked or embedded object could leave note text elsewhere in the archive.
                    if body
                        .descendants()
                        .skip(1)
                        .filter(Node::is_element)
                        .any(|n| {
                            n.tag_name().namespace() != Some(TEXT)
                                || !matches!(
                                    n.tag_name().name(),
                                    "p" | "h"
                                        | "span"
                                        | "s"
                                        | "tab"
                                        | "line-break"
                                        | "list"
                                        | "list-item"
                                        | "list-header"
                                )
                        })
                    {
                        return Err(NOTES);
                    }
                    for para in body
                        .descendants()
                        .filter(|n| n.has_tag_name((TEXT, "p")) || n.has_tag_name((TEXT, "h")))
                    {
                        clear_paragraph(CONTENT, para, plan)?;
                    }
                    count += 1;
                }
            }
        } else {
            for frame in tags(page, DRAW, "frame") {
                if frame.ancestors().any(|n| n.has_tag_name((SLIDE, "notes")))
                    || !frame.children().any(|n| n.has_tag_name((DRAW, "image")))
                {
                    continue;
                }
                for desc in frame.children().filter(|n| n.has_tag_name((SVG, "desc"))) {
                    if desc.children().count() == 1
                        && desc.first_child().is_some_and(|n| n.is_text())
                        && is_embedded_image_candidate(desc.text().unwrap_or_default().trim())
                    {
                        plan.delete(CONTENT, desc)?;
                        count += 1;
                    }
                }
            }
        }
    }
    Ok(count)
}
