//! Workbook readers can use document properties to choose address syntax,
//! trust cached results or apply older chart defaults. Preserve address
//! syntax where possible and flag display risks without changing the chart
//! or the calculation mode.
use super::{
    edits::parse,
    formulas::{uses_string_references, BOOK, XL},
    ZipArchive, MAX_XML_BYTES,
};
use roxmltree::{Document, Node};
use std::ops::Range;

#[cfg(test)]
mod tests;

const APP: &str = "docProps/app.xml";
const PROPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const RID: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const TYPES: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
const SYNTAX_URI: &str = "{7626C862-2A13-11E5-B345-FEFF819CDC9F}";

enum Producer {
    Microsoft { legacy_charts: bool },
    LibreOffice,
}

fn producer(props: &str) -> Option<Producer> {
    let doc = parse(props).ok()?;
    let root = doc.root_element();
    let mut apps = root
        .children()
        .filter(|n| n.has_tag_name((PROPS, "Application")));
    let app = apps.next()?;
    if !root.has_tag_name((PROPS, "Properties"))
        || apps.next().is_some()
        || app.children().any(|n| n.is_element())
    {
        return None;
    }
    // Match WorkbookGlobals in sc/source/filter/oox/workbookhelper.cxx.
    // The prefix determines the formula policy. Never write the label to the copy.
    let start: String = app
        .children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .flat_map(str::chars)
        .take("LibreOffice".len())
        .collect();
    let start = start.to_ascii_lowercase();
    if start.starts_with("microsoft") {
        let version = root
            .children()
            .find(|n| n.has_tag_name((PROPS, "AppVersion")))
            .and_then(|n| n.text())
            .unwrap_or_default();
        Some(Producer::Microsoft {
            legacy_charts: legacy_charts(app.text().unwrap_or_default(), version),
        })
    } else if start.starts_with("libreoffice") {
        Some(Producer::LibreOffice)
    } else {
        None
    }
}

// Calc treats a Microsoft prefix with 12.x as Office 2007. In Excel
// for Mac the two exact producer names below also used the old defaults
// for earlier versions. Do not infer this from workbook/fileVersion.
fn legacy_charts(app: &str, version: &str) -> bool {
    version.starts_with("12.")
        || (matches!(app, "Microsoft Excel" | "Microsoft Macintosh Excel")
            && version
                .split_once('.')
                .is_some_and(|(major, _)| major.parse::<u8>().is_ok_and(|v| v < 12)))
}

pub(super) fn regular_xlsx(doc: &Document<'_>) -> Option<()> {
    let mut books = doc.root_element().children().filter(|n| {
        n.has_tag_name((TYPES, "Override")) && n.attribute("PartName") == Some("/xl/workbook.xml")
    });
    (doc.root_element().has_tag_name((TYPES, "Types"))
        && books.next()?.attribute("ContentType")? == XLSX
        && books.next().is_none())
    .then_some(())
}

// The optional edits also require a unique relationship ID. Preserve the
// existing reader check for legacy packages whose writer omitted the ID.
fn linked_parts(rels: &str, base: &str, expected: &[(&str, &str)], require_id: bool) -> Option<()> {
    let doc = parse(rels).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name((REL, "Relationships"))
        || root.children().any(|n| {
            n.attribute("Type")
                .is_some_and(|t| t.ends_with("/digital-signature/origin"))
        })
    {
        return None;
    }
    for &(kind, path) in expected {
        let mut links = root.children().filter(|n| {
            n.has_tag_name((REL, "Relationship"))
                && n.attribute("Type")
                    .and_then(|t| t.rsplit_once('/'))
                    .is_some_and(|(_, k)| k == kind)
        });
        let link = links.next()?;
        let dest = link.attribute("Target")?;
        if require_id {
            let id = link.attribute("Id")?;
            if id.is_empty()
                || root
                    .children()
                    .any(|n| n != link && n.attribute("Id") == Some(id))
            {
                return None;
            }
        }
        if links.next().is_some()
            || link.attribute("Type")?.rsplit_once('/')?.0 != RID
            || !matches!(link.attribute("TargetMode"), None | Some("Internal"))
            || !(dest.strip_prefix('/') == Some(path) || path.strip_prefix(base) == Some(dest))
        {
            return None;
        }
    }
    Some(())
}

pub(super) fn edit_link(rels: &str, base: &str, kind: &str, path: &str) -> Option<()> {
    linked_parts(rels, base, &[(kind, path)], true)
}

fn insertion(xml: &str, book: Node<'_, '_>) -> Option<(Range<usize>, String)> {
    // An explicit choice wins, including unfamiliar versions or prefixes.
    if !book.has_tag_name((XL, "workbook"))
        || book.descendants().any(|n| {
            n.tag_name().name() == "extCalcPr"
                // Alternate views are independent. A conditional extension
                // list could produce a duplicate list in a different reader.
                || (n.tag_name().name() == "extLst" && n.parent_element() != Some(book))
                || n.attribute("uri")
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case(SYNTAX_URI))
                || n.has_attribute("stringRefSyntax")
        })
    {
        return None;
    }
    let mut lists = book.children().filter(|n| n.tag_name().name() == "extLst");
    let parent = lists.next().unwrap_or(book);
    if parent != book
        && (!parent.has_tag_name((XL, "extLst"))
            || lists.next().is_some()
            || parent.next_siblings().skip(1).any(|n| n.is_element()))
    {
        return None;
    }

    // Use Calc's own fixed extension. No original property or identifier is
    // interpolated. Scope the namespaces locally even in a prefixed workbook.
    let ext = format!(
        r#"<ext xmlns:loext="http://schemas.libreoffice.org/" uri="{SYNTAX_URI}"><loext:extCalcPr stringRefSyntax="ExcelA1"/></ext>"#
    );
    let mut addition = if parent == book {
        format!("<extLst>{ext}</extLst>")
    } else {
        ext
    };
    if parent.default_namespace() != Some(XL) {
        addition.insert_str(addition.find('>')?, &format!(r#" xmlns="{XL}""#));
    }

    // Splice into the parsed element only. Re-serializing the workbook risks
    // changing defined names, markup-compatibility prefixes or cached settings.
    let range = parent.range();
    let element = xml.get(range.clone())?;
    if element.ends_with("/>") {
        let name = element
            .strip_prefix('<')?
            .split([' ', '\t', '\r', '\n', '/'])
            .next()?;
        return Some((range.end - 2..range.end, format!(">{addition}</{name}>")));
    }
    let at = range.start + element.rfind("</")?;
    Some((at..at, addition))
}

struct Source {
    producer: Producer,
    chart_may_change: bool,
}

fn known_source(archive: &ZipArchive<'_>) -> Option<Source> {
    let producer = producer(&archive.read_xml(APP).ok()??)?;
    let types = archive.read_xml("[Content_Types].xml").ok()??;
    let doc = parse(&types).ok()?;
    regular_xlsx(&doc)?;
    linked_parts(
        &archive.read_xml("_rels/.rels").ok()??,
        "",
        &[("extended-properties", APP), ("officeDocument", BOOK)],
        false,
    )?;
    let chart_may_change = matches!(
        producer,
        Producer::Microsoft {
            legacy_charts: true
        }
    ) && doc.root_element().children().any(|n| {
        n.has_tag_name((TYPES, "Override"))
            && n.attribute("ContentType")
                == Some("application/vnd.openxmlformats-officedocument.drawingml.chart+xml")
            && n.attribute("PartName")
                .and_then(|p| p.strip_prefix('/'))
                .is_some_and(|p| p.starts_with("xl/charts/") && archive.has_entry(p))
    });
    Some(Source {
        producer,
        chart_may_change,
    })
}

pub(crate) struct WorkbookAdvice {
    pub formulas: Option<super::formulas::cache::OpeningAdvice>,
    pub chart_may_change: bool,
    pub calc_layout: Option<super::CalcLayout>,
}

/// These notices never authorize a download or a sheet edit.
pub(crate) fn opening_advice(data: &[u8]) -> Option<WorkbookAdvice> {
    let archive = super::parse_archive(data).ok()?;
    let source = known_source(&archive)?;
    let xml = archive.read_xml(BOOK).ok()??;
    let doc = parse(&xml).ok()?;
    let (formulas, calc_layout) = super::formulas::cache::notice(
        &archive,
        doc.root_element(),
        matches!(source.producer, Producer::Microsoft { .. }),
    );
    Some(WorkbookAdvice {
        formulas,
        chart_may_change: source.chart_may_change,
        calc_layout,
    })
}

pub(super) fn preserve_string_references(
    archive: &ZipArchive<'_>,
    changed: &std::collections::BTreeMap<String, Vec<u8>>,
) -> Option<Vec<u8>> {
    if !matches!(known_source(archive)?.producer, Producer::Microsoft { .. }) {
        return None;
    }
    let mut xml = super::edits::current_xml(archive, changed, BOOK).ok()??;
    let doc = parse(&xml).ok()?;
    let root = doc.root_element();
    let (range, addition) = insertion(&xml, root)?;
    uses_string_references(archive, root)?;
    xml.replace_range(range, &addition);
    if xml.len() > MAX_XML_BYTES {
        return None;
    }
    parse(&xml).ok()?;
    Some(xml.into_bytes())
}
