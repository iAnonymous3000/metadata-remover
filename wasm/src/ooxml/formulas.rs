//! Read-only XLSX review. This scan must never decide whether a worksheet
//! can be deleted. That stricter decision lives in edits/sheets/excel.rs.
pub(crate) mod cache;
mod chart_data;
mod dependencies;
mod parts;
mod ranges;
mod refs;
#[cfg(test)]
mod tests;

use super::{edits::parse, MetadataEntry, ZipArchive};
use parts::{target, Parts};
use refs::{Index, Risk};
use roxmltree::Node;
use std::collections::BTreeSet;

pub(super) const BOOK: &str = "xl/workbook.xml";
const LINKED: &str = "Hidden-sheet references";
const INCOMPLETE: &str = "Formula check incomplete";
const INACTIVE: &str = "Inactive hidden-sheet reference";
pub(super) const XL: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const STRICT: &str = "http://purl.oclc.org/ooxml/spreadsheetml/main";
const CHART: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const STRICT_CHART: &str = "http://purl.oclc.org/ooxml/drawingml/chart";
const CHART_EX: &str = "http://schemas.microsoft.com/office/drawing/2014/chartex";

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM: &str = "http://schemas.microsoft.com/office/excel/2006/main";

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Cell,
    Chart,
    List,
    Mixed,
}

#[derive(Default)]
struct Review {
    source: Option<Source>,
    dependencies: dependencies::Dependencies,
    incomplete: bool,
    calculated: bool,
    inactive_example: Option<String>,
    examples: Vec<String>,
    more: bool,
}

impl Review {
    fn record(&mut self, risk: Risk, source: Source, location: impl FnOnce() -> String) {
        match risk {
            Risk::None => return,
            Risk::Unknown => self.incomplete = true,
            Risk::Calculated => {
                self.incomplete = true;
                self.calculated = true;
            }
            Risk::Hidden => {
                // Prefer locations with a known link over uncertain ones.
                if self.source.is_none() {
                    self.examples.clear();
                    self.more = false;
                }
                self.source = Some(match self.source {
                    Some(kind) if kind != source => Source::Mixed,
                    _ => source,
                });
            }
        }
        if risk == Risk::Hidden || self.source.is_none() {
            if self.examples.len() >= 3 {
                self.more = true;
                return;
            }
            let example = location();
            if !self.examples.contains(&example) {
                self.examples.push(example);
            }
        }
    }

    fn entry(mut self) -> Option<MetadataEntry> {
        let message = match self.source {
            // A fixed IF never overrides a link or an incomplete check elsewhere.
            None if !self.incomplete => return self.inactive_example.map(|location| {
                MetadataEntry::limited(INACTIVE, format!(
                    "The IF formula in {location} skips a hidden cell. Its fixed result matches the saved value. Anyone with the copy can still read the hidden sheet."
                ))
            }),
            None if self.calculated => "A formula builds its address when it runs. It may read hidden data.",
            None => "Some references could not be checked. Excel may display hidden data.",
            Some(Source::Cell) => "Cell formulas can reveal hidden data when recalculated. A preview may show an older result.",
            Some(Source::Chart) => "Chart labels or values can reveal hidden data.",
            Some(Source::List) => "Opening a drop-down list can reveal hidden values.",
            Some(Source::Mixed) => "Excel may display hidden data in several places.",
        };
        let mut text = message.to_owned();
        // A path only explains an existing hold. If any part is uncertain,
        // retain the original review and its examples.
        if self.source == Some(Source::Cell) && !self.incomplete && !self.more {
            if let Some((focus, explanation)) = self.dependencies.example() {
                self.examples.retain(|example| *example != focus);
                text = explanation;
                text.push_str(" A preview may show an older result.");
                if self.examples.is_empty() {
                    return Some(MetadataEntry::limited(LINKED, text));
                }
            }
        }
        if self.incomplete && self.source.is_some() {
            text.push_str(" Other references could not be checked.");
        }
        let locations = if self.examples.is_empty() {
            "the workbook".to_owned()
        } else {
            self.examples.join(", ")
        };
        if self.more {
            text.push_str(&format!(
                " Examples include {locations}. Review all references before sharing."
            ));
        } else {
            text.push_str(&format!(" Check {locations} before sharing."));
        }
        let title = if self.source.is_some() {
            LINKED
        } else {
            INCOMPLETE
        };
        Some(MetadataEntry::limited(title, text))
    }
}

pub(crate) fn needs_sheet_approval(entries: &[MetadataEntry]) -> bool {
    entries.iter().any(|entry| {
        entry.category == super::LIMITED_VERIFICATION_CATEGORY
            && matches!(
                entry.name.as_str(),
                LINKED | INCOMPLETE | chart_data::REVIEW
            )
    })
}

fn unchecked_visibility() -> MetadataEntry {
    MetadataEntry::limited(
        INCOMPLETE,
        "Sheet visibility could not be checked. Look for hidden data before sharing.",
    )
}

pub(super) fn review(archive: &ZipArchive<'_>, entries: &mut Vec<MetadataEntry>) {
    let Ok(Some(xml)) = archive.read_xml(BOOK) else {
        entries.push(unchecked_visibility());
        return;
    };
    // UTF-16 without a BOM can pass UTF-8 decoding as NUL-separated text.
    if xml.contains('\0') {
        entries.push(unchecked_visibility());
        return;
    }
    sheet_review(archive, &xml, entries);
    // Keep an existing hold and its explanation. Charts on otherwise visible
    // sheets can also expose text. The same evidence must survive a re-scan.
    if !needs_sheet_approval(entries) {
        chart_data::review(archive, &xml, entries);
    }
}

fn sheet_review(archive: &ZipArchive<'_>, xml: &str, entries: &mut Vec<MetadataEntry>) {
    if !xml.contains("state") {
        return;
    }
    let doc = parse(xml).ok();
    let mut hidden = false;
    let mut uncertain = doc.is_none();
    if let Some(doc) = &doc {
        for sheet in doc.descendants().filter(|n| n.tag_name().name() == "sheet") {
            match sheet.attribute("state") {
                None | Some("visible") => {}
                Some(s) if matches!(s.trim(), "hidden" | "veryHidden") => hidden = true,
                Some(_) => uncertain = true,
            }
        }
    } else {
        // Keep the general hidden-sheet warning even when full parsing fails.
        hidden = super::collect_attr_values(xml, "state")
            .iter()
            .any(|s| matches!(s.trim(), "hidden" | "veryHidden"));
    }
    if !hidden {
        if uncertain {
            entries.push(unchecked_visibility());
        }
        return;
    }
    entries.push(MetadataEntry::limited(
        "Hidden worksheets",
        "Hidden sheets are preserved because formulas can depend on them. Check their contents before sharing.",
    ));
    let mut review = Review::default();
    if doc
        .as_ref()
        .and_then(|d| inspect(archive, d.root_element(), &mut review))
        .is_none()
    {
        review.incomplete = true;
    }
    if let Some(warning) = review.entry() {
        entries.push(warning);
    }
}

fn text(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}

// This convention is workbook-wide, including visible-only books. Look for
// real calls in formulas, never strings, captions or unattached sheet parts.
pub(super) fn uses_string_references(archive: &ZipArchive<'_>, root: Node<'_, '_>) -> Option<()> {
    let mut parts = Parts::new(archive)?;
    let uses = |n: Node<'_, '_>| refs::uses_string_references(&text(n));
    let sheets = root.children().find(|n| n.has_tag_name((XL, "sheets")))?;
    if root
        .descendants()
        .any(|n| n.has_tag_name((XL, "definedName")) && uses(n))
    {
        return Some(());
    }
    let links = parts.links(BOOK)?;
    for sheet in sheets.children().filter(|n| n.has_tag_name((XL, "sheet"))) {
        let Some(path) = target(&links, sheet, "worksheet") else {
            continue;
        };
        let xml = parts.read(path)?;
        // Avoid building a second tree for data-only sheets. A parenthesis
        // in formula text can also be encoded as a numeric XML reference.
        if !xml.contains('(') && !xml.contains("&#") {
            continue;
        }
        let doc = parse(&xml).ok()?;
        if doc.root_element().has_tag_name((XL, "worksheet"))
            && doc.descendants().any(|n| {
                (n.has_tag_name((XL, "f"))
                    || n.has_tag_name((XL, "formula"))
                    || n.has_tag_name((XL, "formula1"))
                    || n.has_tag_name((XL, "formula2"))
                    || n.has_tag_name((XM, "f")))
                    && uses(n)
            })
        {
            return Some(());
        }
    }
    None
}

// A list can apply to a range. Show just its first valid cell, never verbatim XML.
fn feature_location(node: Node<'_, '_>, feature: &str, sheet: &str) -> String {
    let range = node.attribute("sqref").or_else(|| {
        node.children()
            .find(|n| n.has_tag_name((XM, "sqref")))?
            .text()
    });
    match range
        .and_then(|s| s.split([':', ' ']).next())
        .filter(|s| refs::cell(s))
    {
        Some(cell) => format!("the {feature} at {} on {sheet}", cell.to_ascii_uppercase()),
        None => format!("a {feature} on {sheet}"),
    }
}

struct Sheets<'a> {
    index: Index,
    visible: Vec<(usize, &'a str)>,
    hidden: Vec<&'a str>,
}

fn sheets<'a>(parts: &mut Parts<'a, '_>, root: Node<'_, '_>) -> Option<Sheets<'a>> {
    let ns = root.tag_name().namespace()?;
    if !matches!(ns, XL | STRICT) || !root.has_tag_name((ns, "workbook")) {
        return None;
    }
    let list = root.children().find(|n| n.has_tag_name((ns, "sheets")))?;
    let links = parts.links(BOOK)?;
    let mut seen = BTreeSet::new();
    let mut index = Index::default();
    let mut hidden = Vec::new();
    let mut visible = Vec::new();
    for (i, sheet) in list.children().filter(Node::is_element).enumerate() {
        if !sheet.has_tag_name((ns, "sheet"))
            || index
                .sheets
                .insert(sheet.attribute("name")?.to_uppercase(), i)
                .is_some()
        {
            return None;
        }
        let path =
            target(&links, sheet, "worksheet").or_else(|| target(&links, sheet, "chartsheet"))?;
        if !seen.insert(path) {
            return None;
        }
        match sheet.attribute("state") {
            Some("hidden" | "veryHidden") => {
                index.hidden.insert(i);
                hidden.push(path);
            }
            None | Some("visible") => visible.push((i, path)),
            _ => return None,
        }
    }
    if visible.is_empty() {
        return None;
    }
    for name in root
        .descendants()
        .filter(|n| n.has_tag_name((ns, "definedName")))
    {
        let scope = name
            .attribute("localSheetId")
            .map(str::parse::<usize>)
            .transpose()
            .ok()?;
        if scope.is_some_and(|i| i >= seen.len())
            || name.attribute("name")?.len() > 1024
            || index
                .names
                .insert((scope, name.attribute("name")?.to_uppercase()), text(name))
                .is_some()
        {
            return None;
        }
    }
    Some(Sheets {
        index,
        visible,
        hidden,
    })
}

fn inspect(archive: &ZipArchive<'_>, root: Node<'_, '_>, review: &mut Review) -> Option<()> {
    let ns = root.tag_name().namespace()?;
    let mut parts = Parts::new(archive)?;
    let Sheets {
        mut index,
        visible,
        hidden,
    } = sheets(&mut parts, root)?;
    if hidden.is_empty() {
        return None;
    }
    // A structured reference can use a table name with no sheet prefix.
    // Only bind tables actually attached to a hidden worksheet.
    for path in hidden {
        if parts.has_links(path) && index_tables(&mut parts, path, ns, &mut index).is_none() {
            review.incomplete = true;
        }
    }

    let mut fuel = 8 * 1024 * 1024;
    for (ordinal, (scope, path)) in visible.into_iter().enumerate() {
        let mut scan = |formula: &str| index.check(formula, scope, &mut fuel);
        if inspect_sheet(
            &mut parts,
            path,
            ns,
            (scope, ordinal + 1),
            &index,
            &mut scan,
            review,
        )
        .is_none()
        {
            review.incomplete = true;
        }
    }
    Some(())
}

fn index_tables(parts: &mut Parts<'_, '_>, path: &str, ns: &str, index: &mut Index) -> Option<()> {
    let sheet = parts.read(path)?;
    let sheet = parse(&sheet).ok()?;
    let links = parts.links(path)?;
    for link in sheet
        .descendants()
        .filter(|n| n.has_tag_name((ns, "tablePart")))
    {
        let xml = parts.read(target(&links, link, "table")?)?;
        let table = parse(&xml).ok()?;
        let root = table.root_element();
        if !root.has_tag_name((ns, "table")) {
            return None;
        }
        index
            .hidden_tables
            .insert(root.attribute("displayName")?.to_uppercase());
    }
    Some(())
}

// A preview or a manual workbook may show the stored value indefinitely.
// Require one plain cell formula and one unambiguous, typed result in order.
fn scalar_result<'a>(c: Node<'a, '_>, f: Node<'a, '_>, ns: &str) -> Option<(&'a str, &'a str)> {
    let row = c.parent_element()?;
    let data = row.parent_element()?;
    let address = c.attribute("r")?;
    if !row.has_tag_name((ns, "row"))
        || !data.has_tag_name((ns, "sheetData"))
        || !data.parent_element()?.has_tag_name((ns, "worksheet"))
        || !refs::cell(address)
        || row.attribute("r")? != address.trim_start_matches(|ch: char| ch.is_ascii_alphabetic())
        || !c
            .attributes()
            .all(|a| a.namespace().is_none() && matches!(a.name(), "r" | "s" | "t"))
        || !f.attributes().all(|a| {
            a.namespace().is_none()
                && matches!(
                    (a.name(), a.value()),
                    ("t", "normal") | ("aca", "false" | "0")
                )
        })
    {
        return None;
    }
    let plain_text = |node: Node<'_, '_>| {
        node.first_child()
            .is_some_and(|t| t.is_text() && t.next_sibling().is_none())
    };
    let mut children = c.children().filter(Node::is_element);
    if children.next()? != f || !plain_text(f) {
        return None;
    }
    let v = children.next()?;
    if children.next().is_some()
        || !v.has_tag_name((ns, "v"))
        || v.attributes().len() != 0
        || !plain_text(v)
    {
        return None;
    }
    Some((c.attribute("t").unwrap_or("n"), v.text()?))
}

fn inspect_sheet(
    parts: &mut Parts<'_, '_>,
    path: &str,
    ns: &str,
    tab: (usize, usize),
    index: &Index,
    scan: &mut impl FnMut(&str) -> Risk,
    review: &mut Review,
) -> Option<()> {
    let location = format!("visible sheet {}", tab.1);
    let location = location.as_str();
    let xml = parts.read(path)?;
    let doc = parse(&xml).ok()?;
    let root = doc.root_element();
    if !(root.has_tag_name((ns, "worksheet")) || root.has_tag_name((ns, "chartsheet"))) {
        return None;
    }
    // A shared formula's text lives on its anchor. Report examples instead
    // of counting its empty follower cells as unrelated formulas.
    let mut shared = BTreeSet::new();
    let mut followers = BTreeSet::new();
    for f in root.descendants().filter(|n| n.has_tag_name((ns, "f"))) {
        let c = f.parent_element()?;
        if !c.has_tag_name((ns, "c")) {
            continue;
        }
        let formula = text(f);
        if f.attribute("t") == Some("shared") {
            let id = f.attribute("si")?;
            if formula.is_empty() {
                followers.insert(id);
                continue;
            }
            if !shared.insert(id) {
                review.incomplete = true;
            }
        }
        let risk = if formula.trim().is_empty() || f.attribute("t") == Some("dataTable") {
            Risk::Unknown
        } else {
            scan(&formula)
        };
        let example = || match c.attribute("r").filter(|s| refs::cell(s)) {
            Some(r) => format!("{} on {location}", r.to_ascii_uppercase()),
            None => location.to_owned(),
        };
        if risk == Risk::Hidden
            && formula
                .as_bytes()
                .get(..3)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"IF("))
            && scalar_result(c, f, ns)
                .is_some_and(|(kind, saved)| index.inactive_if(&formula, kind, saved))
        {
            review.inactive_example.get_or_insert_with(example);
        } else {
            review.record(risk, Source::Cell, example);
            if matches!(risk, Risk::None | Risk::Hidden)
                && matches!(f.attribute("t"), None | Some("normal"))
            {
                review.dependencies.add(index, tab, c, &formula, risk);
            }
        }
    }
    if !followers.is_subset(&shared) {
        review.incomplete = true;
    }
    // A drop-down can display the contents of a hidden range without any
    // cell formula. Excel also stores sparkline sources as extension formulas.
    for node in root.descendants().filter(Node::is_element) {
        if node.has_tag_name((X14, "sparkline")) {
            let f = node.children().find(|n| n.has_tag_name((XM, "f")))?;
            review.record(scan(&text(f)), Source::Chart, || {
                feature_location(node, "sparkline", location)
            });
        }
        if (node.has_tag_name((ns, "dataValidation")) || node.has_tag_name((X14, "dataValidation")))
            && node.attribute("type") == Some("list")
        {
            let f = node
                .descendants()
                .find(|n| n.has_tag_name((ns, "formula1")) || n.has_tag_name((XM, "f")))?;
            review.record(scan(&text(f)), Source::List, || {
                feature_location(node, "drop-down list", location)
            });
        }
    }
    let attachments = root
        .descendants()
        .filter(|n| n.has_tag_name((ns, "drawing")) || n.has_tag_name((ns, "tablePart")));
    let mut links = None;
    for link in attachments {
        if links.is_none() {
            links = Some(parts.links(path)?);
        }
        let rels = links.as_ref()?;
        if link.has_tag_name((ns, "tablePart")) {
            let xml = parts.read(target(rels, link, "table")?)?;
            for f in parse(&xml).ok()?.descendants().filter(|n| {
                n.has_tag_name((ns, "calculatedColumnFormula"))
                    || n.has_tag_name((ns, "totalsRowFormula"))
            }) {
                review.record(scan(&text(f)), Source::Cell, || {
                    format!("a table on {location}")
                });
            }
            continue;
        }
        let drawing = target(rels, link, "drawing")?;
        visit_charts(parts, drawing, |chart, chart_ns| {
            for f in chart
                .descendants()
                .filter(|n| n.has_tag_name((chart_ns, "f")))
            {
                review.record(scan(&text(f)), Source::Chart, || {
                    format!("a chart on {location}")
                });
            }
            Some(())
        })?;
    }
    Some(())
}

// Resolve the same attached drawing, chart and namespace in both checks.
// Unlinked files and external resources are never alternate data sources.
fn visit_charts(
    parts: &mut Parts<'_, '_>,
    drawing: &str,
    mut visit: impl FnMut(Node<'_, '_>, &str) -> Option<()>,
) -> Option<()> {
    let xml = parts.read(drawing)?;
    let doc = parse(&xml).ok()?;
    let mut charts = None;
    for chart in doc.descendants().filter(|n| {
        n.tag_name().name() == "chart"
            && matches!(
                n.tag_name().namespace(),
                Some(CHART | STRICT_CHART | CHART_EX)
            )
    }) {
        if charts.is_none() {
            charts = Some(parts.links(drawing)?);
        }
        let chart_ns = chart.tag_name().namespace()?;
        let kind = if chart_ns == CHART_EX {
            "chartEx"
        } else {
            "chart"
        };
        let xml = parts.read(target(charts.as_ref()?, chart, kind)?)?;
        let chart_doc = parse(&xml).ok()?;
        if !chart_doc
            .root_element()
            .has_tag_name((chart_ns, "chartSpace"))
        {
            return None;
        }
        visit(chart_doc.root_element(), chart_ns)?;
    }
    Some(())
}
