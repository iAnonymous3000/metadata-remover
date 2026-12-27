//! A classic chart can gain labels when writer properties disappear. The
//! caption itself can also live inside the chart. Check the references and
//! the chart, independent of the writer, so the same hold survives a re-scan.
use super::{
    parse,
    ranges::{area, named_area, Area},
    refs, sheets, target, text, visit_charts, Index, MetadataEntry, Node, Parts, ZipArchive,
    CHART_EX,
};
use std::collections::BTreeMap;

pub(super) const REVIEW: &str = "Chart data needs review";
const MAX_REFERENCES: usize = 4096;

#[derive(Default)]
struct Coverage {
    rows: Vec<(u32, u32)>,
    columns: Vec<(u32, u32)>,
}

// Sort on the start, then store the furthest end seen so far. Even a full
// column or many overlapping ranges take one query per hidden row.
fn prepare(spans: &mut [(u32, u32)]) {
    spans.sort_unstable();
    let mut end = 0;
    for span in spans {
        end = end.max(span.1);
        span.1 = end;
    }
}
fn overlaps(spans: &[(u32, u32)], first: u32, last: u32) -> bool {
    let n = spans.partition_point(|(start, _)| *start <= last);
    n != 0 && spans[n - 1].1 >= first
}
fn flag(n: Node<'_, '_>, key: &str) -> Option<bool> {
    match n.attribute(key).map(str::trim) {
        Some("1" | "true") => Some(true),
        Some("0" | "false") | None => Some(false),
        _ => None,
    }
}

// A zero or invalid dimension can be interpreted differently by readers.
// Don't call it explicitly hidden, or claim its visibility is known.
fn size_known(n: Node<'_, '_>, key: &str) -> bool {
    n.attribute(key).is_none_or(|s| {
        s.trim()
            .parse::<f64>()
            .is_ok_and(|v| v.is_finite() && v > 0.0)
    })
}

impl Coverage {
    fn hidden(&mut self, sheet: Node<'_, '_>, ns: &str) -> Option<bool> {
        if !sheet.has_tag_name((ns, "worksheet")) {
            return None;
        }
        prepare(&mut self.rows);
        prepare(&mut self.columns);
        for group in sheet.children().filter(Node::is_element) {
            if group.has_tag_name((ns, "sheetFormatPr"))
                && (flag(group, "zeroHeight")?
                    || !size_known(group, "defaultRowHeight")
                    || !size_known(group, "defaultColWidth"))
            {
                // Entire sheets can default to hidden with per-row exceptions.
                return None;
            }
            if group.has_tag_name((ns, "cols")) {
                for col in group.children().filter(|c| c.has_tag_name((ns, "col"))) {
                    let hidden = flag(col, "hidden")?;
                    if !hidden && size_known(col, "width") {
                        continue;
                    }
                    let lo = col.attribute("min")?.parse::<u32>().ok()?;
                    let hi = col.attribute("max")?.parse::<u32>().ok()?;
                    if lo == 0 || lo > hi || hi > 16384 {
                        return None;
                    }
                    if overlaps(&self.columns, lo, hi) {
                        return hidden.then_some(true);
                    }
                }
            }
            if group.has_tag_name((ns, "sheetData")) {
                let mut prev = 0;
                for row in group.children().filter(|r| r.has_tag_name((ns, "row"))) {
                    let number = row
                        .attribute("r")
                        .map(str::parse::<u32>)
                        .transpose()
                        .ok()?
                        .unwrap_or(prev + 1);
                    if number <= prev || number > 1_048_576 {
                        return None;
                    }
                    prev = number;
                    if overlaps(&self.rows, number, number) {
                        if flag(row, "hidden")? {
                            return Some(true);
                        }
                        if !size_known(row, "ht") {
                            return None;
                        }
                    }
                }
            }
        }
        Some(false)
    }
}

fn reference(index: &Index, scope: usize, value: &str) -> Option<Area> {
    if value.len() > 1024 {
        return None;
    }
    let tokens = refs::tokens(value.trim().trim_start_matches('='))?;
    let (tab, mut tail) = match tokens.as_slice() {
        [name, "!", rest @ ..] => (*index.sheets.get(&refs::tab(name))?, rest),
        other => (scope, other),
    };
    let (word, rest) = tail.split_first()?;
    tail = rest;
    let span = area(tab, word, &mut tail).or_else(|| named_area(index, tab, word))?;
    tail.is_empty().then_some(span)
}

// Labels can inherit from the chart type or be set per series. Don't pair
// one series' literal text with a different series' label settings.
#[derive(Clone, Copy, Default)]
struct Omitted {
    series: bool,
    category: bool,
}

fn omitted(labels: Node<'_, '_>, ns: &str) -> Omitted {
    let has = |name: &str| labels.children().any(|c| c.has_tag_name((ns, name)));
    if labels.children().any(|c| {
        c.has_tag_name((ns, "delete")) && !matches!(c.attribute("val"), Some("0" | "false"))
    }) {
        return Omitted::default();
    }
    Omitted {
        series: !has("showSerName"),
        category: !has("showCatName"),
    }
}

// An inline name can be absent from the original page altogether. Check
// nonempty literals when the ordinary legend or category axis is absent.
// A strCache under strRef belongs to the reference check below.
fn stored_caption(root: Node<'_, '_>, ns: &str) -> bool {
    let legend = root.descendants().any(|n| {
        n.has_tag_name((ns, "legend")) && !n.children().any(|c| c.has_tag_name((ns, "legendEntry")))
    });
    let mut visible_axis = false;
    for axis in root
        .descendants()
        .filter(|n| n.has_tag_name((ns, "catAx")) || n.has_tag_name((ns, "dateAx")))
    {
        visible_axis = !axis.children().any(|c| {
            (c.has_tag_name((ns, "tickLblPos")) && c.attribute("val") == Some("none"))
                || (c.has_tag_name((ns, "delete"))
                    && !matches!(c.attribute("val"), Some("0" | "false")))
        });
        if !visible_axis {
            break;
        }
    }
    if legend && visible_axis {
        return false;
    }
    let labels = |n: Node<'_, '_>| {
        n.children()
            .find(|c| c.has_tag_name((ns, "dLbls")))
            .map(|c| omitted(c, ns))
    };
    let value = |v: Node<'_, '_>| {
        v.has_tag_name((ns, "v"))
            && v.children()
                .any(|t| t.is_text() && t.text().is_some_and(|s| !s.trim().is_empty()))
    };
    for group in root
        .descendants()
        .filter(|n| n.has_tag_name((ns, "plotArea")))
        .flat_map(|n| n.children().filter(Node::is_element))
    {
        let defaults = labels(group).unwrap_or_default();
        for ser in group.children().filter(|n| n.has_tag_name((ns, "ser"))) {
            let open = labels(ser).unwrap_or(defaults);
            for src in ser.children().filter(Node::is_element) {
                if !legend
                    && open.series
                    && src.has_tag_name((ns, "tx"))
                    && src.children().any(value)
                {
                    return true;
                }
                if !visible_axis
                    && open.category
                    && src.has_tag_name((ns, "cat"))
                    && src
                        .children()
                        .filter(|n| {
                            n.has_tag_name((ns, "strLit")) || n.has_tag_name((ns, "numLit"))
                        })
                        .flat_map(|n| n.children().filter(|pt| pt.has_tag_name((ns, "pt"))))
                        .any(|pt| pt.children().any(value))
                {
                    return true;
                }
            }
        }
    }
    false
}

enum Finding {
    Hidden,
    Caption,
    Clear,
}
fn inspect(archive: &ZipArchive<'_>, xml: &str) -> Option<Finding> {
    let doc = parse(xml).ok()?;
    let root = doc.root_element();
    let ns = root.tag_name().namespace()?;
    let mut parts = Parts::new(archive)?;
    let book = sheets(&mut parts, root)?;
    let mut coverage = BTreeMap::<usize, Coverage>::new();
    let mut remaining = MAX_REFERENCES;
    let mut caption = false;
    for &(scope, path) in &book.visible {
        if !parts.has_links(path) {
            continue;
        }
        let links = parts.links(path)?;
        if !links.values().any(|(kind, _)| kind == "drawing") {
            continue;
        }
        let xml = parts.read(path)?;
        let sheet = parse(&xml).ok()?;
        for item in sheet
            .descendants()
            .filter(|n| n.has_tag_name((ns, "drawing")))
        {
            visit_charts(
                &mut parts,
                target(&links, item, "drawing")?,
                |chart, chart_ns| {
                    if chart_ns != CHART_EX {
                        caption |= stored_caption(chart, chart_ns);
                    }
                    for f in chart
                        .descendants()
                        .filter(|n| n.has_tag_name((chart_ns, "f")))
                    {
                        remaining = remaining.checked_sub(1)?;
                        let (a, b) = reference(&book.index, scope, &text(f))?;
                        if book.index.hidden.contains(&a.sheet) {
                            return None;
                        }
                        let src = coverage.entry(a.sheet).or_default();
                        src.rows.push((a.row, b.row));
                        src.columns.push((u32::from(a.col), u32::from(b.col)));
                    }
                    Some(())
                },
            )?;
        }
    }
    // Only revisit sheets that supply chart data. Visibility elsewhere does
    // not trigger approval. All reads share the same per-inspection budget.
    for (scope, path) in book.visible {
        if let Some(ranges) = coverage.get_mut(&scope) {
            let xml = parts.read(path)?;
            let sheet = parse(&xml).ok()?;
            if ranges.hidden(sheet.root_element(), ns)? {
                return Some(Finding::Hidden);
            }
        }
    }
    Some(if caption {
        Finding::Caption
    } else {
        Finding::Clear
    })
}

pub(super) fn review(archive: &ZipArchive<'_>, xml: &str, entries: &mut Vec<MetadataEntry>) {
    if !archive.entries.iter().any(|p| {
        p.name
            .get(..10)
            .is_some_and(|s| s.eq_ignore_ascii_case("xl/charts/"))
    }) && !archive
        .read_xml("[Content_Types].xml")
        .ok()
        .flatten()
        .is_some_and(|s| s.contains("drawingml.chart+xml") || s.contains("chartex+xml"))
    {
        return;
    }
    let message = match inspect(archive, xml) {
        Some(Finding::Clear) => return,
        Some(Finding::Hidden) => "A chart uses hidden rows or columns. Names or values from those cells may appear in chart labels or on printed pages.",
        Some(Finding::Caption) => "A chart stores text that may be absent from the original page. Excel or Calc can add it to labels in the copy.",
        None => "Some chart sources could not be checked. Excel or Calc may display hidden names or values in the copy.",
    };
    entries.push(MetadataEntry::limited(REVIEW, message));
}
