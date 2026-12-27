//! Change a small number of metadata values using the original XML byte
//! ranges. Never reserialize the surrounding drawing, field or revision.
use super::is_embedded_image_candidate;
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::BTreeMap;
use std::ops::Range;

const WP: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const DC: &str = "http://purl.org/dc/elements/1.1/";

fn rewrite(
    xml: &str,
    mut edit: impl FnMut(Node<'_, '_>) -> Option<(Range<usize>, String)>,
) -> Option<String> {
    // Unknown namespaces, nonstandard markup or excessive complexity leave
    // the existing picture / revision review warning in place.
    let doc = Document::parse_with_options(
        xml,
        ParsingOptions {
            nodes_limit: 100_000,
            ..Default::default()
        },
    )
    .ok()?;
    let mut out = String::new();
    let mut pos = 0;
    for node in doc.descendants().filter(Node::is_element) {
        if let Some((range, replacement)) = edit(node) {
            out.push_str(xml.get(pos..range.start)?);
            out.push_str(&replacement);
            pos = range.end;
        }
    }
    if pos == 0 {
        return None;
    }
    out.push_str(xml.get(pos..)?);
    Some(out)
}

fn only_child<'a, 'input>(
    node: Node<'a, 'input>,
    ns: &str,
    local: &str,
) -> Option<Node<'a, 'input>> {
    let mut matches = node.children().filter(|n| n.has_tag_name((ns, local)));
    let child = matches.next()?;
    matches.next().is_none().then_some(child)
}

// In a Word inline picture, wp:docPr holds the drawing's properties. Some
// writers additionally copy the source filename into the inner picture's
// cNvPr. Only touch the secondary name on a simple embedded picture. Keep
// floating objects, linked pictures, alt text, titles and IDs intact.
pub(super) fn word_picture_names(xml: String) -> String {
    if !xml.contains("cNvPr") {
        return xml;
    }
    rewrite(&xml, |inline| {
        if !inline.has_tag_name((WP, "inline")) {
            return None;
        }
        let props = only_child(inline, WP, "docPr")?;
        let id = props.attribute("id")?.parse::<u32>().ok()?;
        let label = props.attribute("name")?;
        if id == 0 || label.trim().is_empty() || is_embedded_image_candidate(label.trim()) {
            return None;
        }
        let graphic = only_child(inline, DRAW, "graphic")?;
        let data = only_child(graphic, DRAW, "graphicData")?;
        if data.attribute("uri") != Some(PIC) {
            return None;
        }
        let pic = only_child(data, PIC, "pic")?;
        let fill = only_child(pic, PIC, "blipFill")?;
        let blip = only_child(fill, DRAW, "blip")?;
        if blip.attribute((REL, "embed"))?.is_empty() || blip.has_attribute((REL, "link")) {
            return None;
        }
        let inner = only_child(only_child(pic, PIC, "nvPicPr")?, PIC, "cNvPr")?;
        if inner.attribute("id") != Some("0") || inner.has_children() {
            return None;
        }
        let name = inner.attribute_node("name")?;
        let value = name.value();
        if !is_embedded_image_candidate(value) || value.contains(['/', '\\', ':', '\n', '\r']) {
            return None;
        }
        Some((name.range_value(), format!("Picture {id}")))
    })
    .unwrap_or(xml)
}

// ODF requires both dc:creator and dc:date in office:change-info. Keep real
// dates, deletion bodies and change links. Number authors by first use in
// this document, without deriving a durable identifier from their names.
pub(super) fn odf_reviewers(xml: &str) -> Option<String> {
    if !xml.contains("change-info") {
        return None;
    }
    let mut reviewers = BTreeMap::new();
    rewrite(xml, |info| {
        if !info.has_tag_name((OFFICE, "change-info")) {
            return None;
        }
        let change = info.parent_element()?;
        if change.tag_name().namespace() != Some(TEXT)
            || !matches!(
                change.tag_name().name(),
                "deletion" | "insertion" | "format-change"
            )
        {
            return None;
        }
        let region = change.parent_element()?;
        let history = region.parent_element()?;
        if !region.has_tag_name((TEXT, "changed-region"))
            || !history.has_tag_name((TEXT, "tracked-changes"))
            || history.has_attribute((TEXT, "protection-key"))
        {
            return None;
        }
        let creator = only_child(info, DC, "creator")?;
        let author = creator.first_child()?;
        if !author.is_text() || author.next_sibling().is_some() {
            return None;
        }
        let text = author.text()?;
        if text.trim().is_empty() {
            return None;
        }
        let next = reviewers.len() + 1;
        let index = reviewers.entry(text.to_owned()).or_insert(next);
        Some((author.range(), format!("Reviewer {index}")))
    })
    .filter(|copy| copy != xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> String {
        format!(
            r#"<w:inline xmlns:w="{WP}" xmlns:d="{DRAW}" xmlns:i="{PIC}" xmlns:r="{REL}">
<w:docPr id="17" name="Chart" descr="Accessible caption" title="Location"/>
<d:graphic><d:graphicData uri="{PIC}"><i:pic><i:nvPicPr>
<i:cNvPr id="0" name='Private &amp; Family.jpg' descr="Keep this.png" title="Keep this too"/>
</i:nvPicPr><i:blipFill><d:blip r:embed="rId12"/></i:blipFill></i:pic></d:graphicData></d:graphic>
</w:inline>"#
        )
    }

    #[test]
    fn changes_only_the_secondary_word_filename() {
        let original = picture();
        let cleaned = word_picture_names(original.clone());
        assert_eq!(
            cleaned,
            original.replace("Private &amp; Family.jpg", "Picture 17")
        );
        assert_eq!(word_picture_names(cleaned.clone()), cleaned);
    }

    #[test]
    fn leaves_named_linked_floating_and_ambiguous_objects_alone() {
        for (from, to) in [
            ("w:inline", "w:anchor"),
            ("Private &amp; Family.jpg", "Photograph of the coast"),
            ("r:embed", "r:link"),
            ("r:embed=", r#"r:link="elsewhere" r:embed="#),
            (r#"id="0""#, r#"id="42""#),
            (r#"name="Chart""#, r#"name="Cover.jpg""#),
            ("<w:docPr", "<w:docPr/><w:docPr"),
            (PIC, "urn:not-a-picture"),
            ("</i:pic>", ""),
        ] {
            let original = picture().replace(from, to);
            assert_eq!(word_picture_names(original.clone()), original, "{from}");
        }
    }

    fn history() -> String {
        let mut xml = format!(
            r#"<root xmlns:c="{DC}" xmlns:t="{TEXT}" xmlns:o="{OFFICE}">
<c:creator>Visible attribution</c:creator>
<t:tracked-changes>"#
        );
        for (i, author) in ["Coast &amp; Co", "Beyond", "Coast &#38; Co"]
            .into_iter()
            .enumerate()
        {
            xml.push_str(&format!(
                r#"<t:changed-region t:id="change{i}"><t:deletion><o:change-info>
<c:creator>{author}</c:creator><c:date>2011-02-03T04:05:06</c:date><t:p>Why this changed</t:p>
</o:change-info><t:p>Recoverable text</t:p></t:deletion></t:changed-region>"#
            ));
        }
        xml.push_str("</t:tracked-changes><t:p>Current text</t:p></root>");
        xml
    }

    #[test]
    fn numbers_authors_locally_but_preserves_edits_dates_and_other_attribution() {
        let original = history();
        let cleaned = odf_reviewers(&original).unwrap();
        let expected = original
            .replace("Coast &amp; Co", "Reviewer 1")
            .replace("Coast &#38; Co", "Reviewer 1")
            .replace("Beyond", "Reviewer 2");
        assert_eq!(cleaned, expected);
        assert!(odf_reviewers(&cleaned).is_none());
        assert!(Document::parse(&cleaned).is_ok());
    }

    #[test]
    fn leaves_unknown_or_protected_history_unchanged() {
        for (from, to) in [
            (OFFICE, "urn:some-other-format"),
            (DC, "urn:other-author"),
            ("t:deletion", "t:span"),
            (
                "<t:tracked-changes>",
                r#"<t:tracked-changes t:protection-key="protected">"#,
            ),
            ("</root>", ""),
        ] {
            let original = history().replace(from, to);
            assert!(odf_reviewers(&original).is_none());
        }
    }

    #[test]
    fn preserves_mixed_markup_outside_the_supported_simple_creator() {
        let original = history().replace("Beyond", "<t:span>Beyond</t:span>");
        let cleaned = odf_reviewers(&original).unwrap();
        assert!(cleaned.contains("<t:span>Beyond</t:span>"));
        let original = history().replace("Beyond", "<![CDATA[Hills]]>");
        let cleaned = odf_reviewers(&original).unwrap();
        let doc = Document::parse(&cleaned).unwrap();
        assert!(doc
            .descendants()
            .any(|e| e.has_tag_name((DC, "creator")) && e.text() == Some("Reviewer 2")));
        assert!(!cleaned.contains("Hills"));
    }
}
