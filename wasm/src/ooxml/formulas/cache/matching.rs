//! Compare saved results with plain inputs. This is deliberately a small
//! subset of SpreadsheetML. Any missing evidence leaves the notice in place.
use super::{parse, refs, scalar_result, target, Node, Parts, ZipArchive, BOOK, XL};
use std::collections::{BTreeMap, BTreeSet};

const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const RID: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRINGS: &str = "xl/sharedStrings.xml";
const STYLES: &str = "xl/styles.xml";

pub(super) enum Assessment {
    AllMatch,
    BlankReference,
    ManualText(String),
}

#[derive(Clone, Copy)]
enum Input<'a> {
    Integer(&'a str),
    Label(&'a str),
    Boolean,
    Empty,
}

type Cells<'a> = BTreeMap<(&'a str, &'a str), Input<'a>>;

struct Cached<'a> {
    address: &'a str,
    sheet: &'a str,
    formula: &'a str,
    kind: &'a str,
    saved: &'a str,
}

fn simple_text(s: &str) -> bool {
    (1..=255).contains(&s.len())
        && s.trim() == s
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
}

fn lookup<'a>(cells: &Cells<'a>, local: &str, reference: &str) -> Option<Input<'a>> {
    let (sheet, addr) = match reference.split_once('!') {
        Some((name, addr)) => {
            let name = if let Some(quoted) = name.strip_prefix('\'') {
                quoted.strip_suffix('\'')?
            } else if name.contains(' ') {
                return None;
            } else {
                name
            };
            (name, addr)
        }
        None => (local, reference),
    };
    // Only accept dollar signs at the column and row boundaries.
    let addr = addr.strip_prefix('$').unwrap_or(addr);
    let n = addr.bytes().take_while(u8::is_ascii_uppercase).count();
    let (col, row) = addr.split_at(n);
    let row = row.strip_prefix('$').unwrap_or(row);
    if n == 0 || !row.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    cells.get(&(sheet, &format!("{col}{row}"))).copied()
}

// No coercion, recursive references or formula evaluation. Only compare
// literal inputs, and never use another formula's cache as evidence.
fn matches_result(cells: &Cells<'_>, sheet: &str, f: &str, kind: &str, saved: &str) -> bool {
    use Input::{Boolean, Empty, Integer, Label};
    let input = |s: &str| lookup(cells, sheet, s);
    let zero = kind == "n" && saved == "0";
    let label = kind == "str" && simple_text(saved);
    if let Some(value) = input(f) {
        // A reference to a blank can display 0 yet give a different answer
        // to ISNUMBER or an empty-string comparison. Only accept a real 0.
        return match value {
            Integer("0") => zero,
            Label(s) => label && s == saved,
            _ => false,
        };
    }
    if let Some(arg) = f.strip_prefix("SUM(").and_then(|s| s.strip_suffix(')')) {
        return zero && matches!(input(arg), Some(Integer("0") | Empty));
    }
    if let Some((left, right)) = f.split_once('-') {
        return zero
            && refs::integer(right)
            && (left == right || matches!(input(left), Some(Integer(s)) if s == right));
    }
    let Some(args) = f.strip_prefix("IF(").and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    let mut parts = args.split(',');
    let (Some(test), Some(yes), Some(no), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Some((address, literal)) = test.split_once('=') else {
        return false;
    };
    match (input(address), literal) {
        // The referenced cell is explicitly populated. Empty strings and
        // errors never qualify. The displayed text must be the exact literal.
        (Some(Integer(_) | Label(_) | Boolean), "\"\"") => {
            label && yes == "\"\"" && no == format!("\"{saved}\"")
        }
        (Some(Integer(n)), k) if refs::integer(k) => {
            let (selected, skipped) = if n == k { (yes, no) } else { (no, yes) };
            zero && selected == "0" && input(skipped).is_some()
        }
        _ => false,
    }
}

// Do not send someone to a hidden location or to a view where the
// calculated value is intentionally suppressed. Unfamiliar flags opt out.
fn normal_view(root: Node<'_, '_>) -> bool {
    root.descendants().filter(Node::is_element).all(|node| {
        node.tag_name().name() != "workbookProtection"
            && node.attributes().all(|attr| match attr.name() {
                "hidden" | "collapsed" | "zeroHeight" | "showFormulas" | "minimized" => {
                    matches!(attr.value(), "0" | "false")
                }
                "showZeros" => matches!(attr.value(), "1" | "true"),
                "visibility" => attr.value() == "visible",
                "ht" | "width" | "defaultRowHeight" | "defaultColWidth" => attr
                    .value()
                    .parse::<f64>()
                    .is_ok_and(|n| n > 0.0 && n.is_finite()),
                _ => true,
            })
    })
}

// Selecting a formula in Calc can also recalculate its dependents. Give a
// location only for one independently matched result. Never use another
// formula's cache as evidence, including in the skipped branch of an IF.
fn matches_manual_text(c: &Cached<'_>, cells: &Cells<'_>) -> bool {
    if c.kind != "str"
        || !simple_text(c.saved)
        || !c.saved.bytes().any(|b| b.is_ascii_alphabetic())
        || c.formula.len() > 512
        || c.formula.contains('!')
    {
        return false;
    }
    let input = |s: &str| lookup(cells, c.sheet, s);
    matches!(input(c.formula), Some(Input::Label(v)) if v == c.saved)
        || (c.formula.starts_with('"') && refs::fixed_cache(c.formula, c.kind, c.saved))
        || refs::fixed_local_input(c.formula, c.saved)
            .and_then(input)
            .is_some()
}

fn only<'a, 'i>(parent: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    let mut matching = parent.children().filter(|n| n.has_tag_name((XL, tag)));
    let result = matching.next()?;
    matching.next().is_none().then_some(result)
}

fn plain<'a>(node: Node<'a, '_>) -> Option<&'a str> {
    let child = node.first_child()?;
    (child.is_text() && child.next_sibling().is_none())
        .then(|| child.text())
        .flatten()
}

fn string<'a>(item: Node<'a, '_>) -> Option<&'a str> {
    let t = item.first_element_child()?;
    if !t.has_tag_name((XL, "t")) || t.next_sibling_element().is_some() {
        return None;
    }
    plain(t).filter(|s| simple_text(s))
}

fn literal<'a>(cell: Node<'a, '_>, strings: &[Option<&'a str>]) -> Option<Input<'a>> {
    let kind = cell.attribute("t").unwrap_or("n");
    let Some(child) = cell.first_element_child() else {
        return (kind == "n").then_some(Input::Empty);
    };
    if child.next_sibling_element().is_some() {
        return None;
    }
    if kind == "inlineStr" && child.has_tag_name((XL, "is")) {
        return string(child).map(Input::Label);
    }
    if !child.has_tag_name((XL, "v")) || child.attributes().len() != 0 {
        return None;
    }
    let value = plain(child)?;
    match kind {
        "n" if refs::integer(value) => Some(Input::Integer(value)),
        "b" if matches!(value, "0" | "1") => Some(Input::Boolean),
        "s" if refs::integer(value) => strings.get(value.parse::<usize>().ok()?)?.map(Input::Label),
        _ => None,
    }
}

fn position(addr: &str) -> Option<(u32, (usize, &str))> {
    let n = addr.bytes().take_while(u8::is_ascii_uppercase).count();
    if n == 0 || !refs::cell(addr) {
        return None;
    }
    Some((addr[n..].parse().ok()?, (n, &addr[..n])))
}

// Decline implicit or duplicate coordinates and ambiguous cell payloads.
// Ignore label rows containing horizontal merges. A formula in one of those
// rows, or a merge spanning rows, makes the entire proof inconclusive.
fn collect<'a>(
    sheet: &'a str,
    allow_boolean: bool,
    ws: Node<'a, '_>,
    strings: &[Option<&'a str>],
    styles: &[bool],
    cells: &mut Cells<'a>,
    checks: &mut Vec<Cached<'a>>,
) -> Option<()> {
    if !ws.has_tag_name((XL, "worksheet")) {
        return None;
    }
    let general =
        |index: &str| index.parse::<usize>().ok().and_then(|i| styles.get(i)) == Some(&true);
    let mut merged = BTreeSet::new();
    for node in ws.children().filter(Node::is_element) {
        if node.tag_name().namespace() != Some(XL) {
            return None;
        }
        match node.tag_name().name() {
            "sheetPr" | "dimension" | "sheetViews" | "sheetFormatPr" | "sheetData"
            | "pageMargins" | "pageSetup" | "printOptions" | "headerFooter" => {}
            "cols"
                if node.children().filter(Node::is_element).all(|col| {
                    col.has_tag_name((XL, "col")) && general(col.attribute("style").unwrap_or("0"))
                }) => {}
            "mergeCells" => {
                for m in node.children().filter(Node::is_element) {
                    if !m.has_tag_name((XL, "mergeCell")) {
                        return None;
                    }
                    let (a, b) = m.attribute("ref")?.split_once(':')?;
                    let (row, start) = position(a)?;
                    let (end_row, end) = position(b)?;
                    if row != end_row || start >= end {
                        return None;
                    }
                    merged.insert(row);
                }
            }
            _ => return None,
        }
    }
    let mut last_row = 0;
    for row in only(ws, "sheetData")?.children().filter(Node::is_element) {
        let index = row.attribute("r")?.parse::<u32>().ok()?;
        if !row.has_tag_name((XL, "row"))
            || index <= last_row
            || !general(row.attribute("s").unwrap_or("0"))
        {
            return None;
        }
        last_row = index;
        let mut previous = (0, "");
        for c in row.children().filter(Node::is_element) {
            let addr = c.attribute("r")?;
            let (r, column) = position(addr)?;
            if r != index
                || column <= previous
                || !c.has_tag_name((XL, "c"))
                || !c
                    .attributes()
                    .all(|a| a.namespace().is_none() && matches!(a.name(), "r" | "s" | "t"))
                || !general(c.attribute("s").unwrap_or("0"))
            {
                return None;
            }
            previous = column;
            if let Some(f) = c.children().find(|n| n.has_tag_name((XL, "f"))) {
                let (kind, saved) = scalar_result(c, f, XL)?;
                if merged.contains(&index) {
                    return None;
                }
                checks.push(Cached {
                    address: addr,
                    sheet,
                    formula: plain(f)?,
                    kind,
                    saved,
                });
            } else {
                // Check even unrelated cells and merged headings. Calc
                // imports some literal types as formulas without a cache.
                match c.attribute("t").unwrap_or("n") {
                    "n" | "s" | "inlineStr" => {}
                    "b" if allow_boolean => {}
                    _ => return None,
                }
                if !merged.contains(&index) {
                    if let Some(value) = literal(c, strings) {
                        cells.insert((sheet, addr), value);
                    }
                }
            }
        }
    }
    Some(())
}

// Calc can inherit a referenced date or percent format when recalculating,
// even if the result cell itself uses General and the number stays zero.
fn general_styles(archive: &ZipArchive<'_>) -> Option<Vec<bool>> {
    let Some(xml) = archive.read_xml(STYLES).ok()? else {
        return Some(vec![true]);
    };
    let doc = parse(&xml).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name((XL, "styleSheet")) {
        return None;
    }
    let mut general = BTreeSet::from(["0"]);
    for format in root
        .descendants()
        .filter(|n| n.has_tag_name((XL, "numFmt")))
    {
        let id = format.attribute("numFmtId")?;
        if format.attribute("formatCode")? != "General"
            || id.parse::<u32>().ok()? < 164
            || !general.insert(id)
        {
            return None;
        }
    }
    // A named accounting or percent style in an unused slot is harmless.
    // Check both the cell format and its base style for every applied index.
    let xfs = |tag| {
        let group = only(root, tag)?;
        let formats: Vec<_> = group.children().filter(Node::is_element).collect();
        (formats.len() == group.attribute("count")?.parse::<usize>().ok()?
            && formats.iter().all(|xf| xf.has_tag_name((XL, "xf"))))
        .then_some(formats)
    };
    let base = xfs("cellStyleXfs")?;
    let ordinary = |xf: &Node<'_, '_>| general.contains(xf.attribute("numFmtId").unwrap_or("0"));
    let mut styles = Vec::new();
    for xf in xfs("cellXfs")? {
        let parent = xf.attribute("xfId").unwrap_or("0").parse::<usize>().ok()?;
        styles.push(ordinary(&xf) && ordinary(base.get(parent)?));
    }
    Some(styles)
}

// Limit the second look to small workbooks with plain internal worksheets.
// Validate the bindings of styles and shared strings independently of their
// conventional names. A different part could supply a different value.
fn simple_package(archive: &ZipArchive<'_>) -> Option<()> {
    if archive.entries.len() > 64
        || archive
            .entries
            .iter()
            .map(|e| u64::from(e.uncompressed_size))
            .sum::<u64>()
            > 1024 * 1024
    {
        return None;
    }
    let xml = archive.read_xml("xl/_rels/workbook.xml.rels").ok()??;
    let doc = parse(&xml).ok()?;
    let mut ids = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for rel in doc.root_element().children().filter(Node::is_element) {
        let (base, kind) = rel.attribute("Type")?.rsplit_once('/')?;
        if !rel.has_tag_name((REL, "Relationship"))
            || base != RID
            || !ids.insert(rel.attribute("Id")?)
            || rel.attribute("TargetMode").unwrap_or("Internal") != "Internal"
        {
            return None;
        }
        let path = match kind {
            "worksheet" | "theme" => continue,
            "sharedStrings" => STRINGS,
            "styles" => STYLES,
            _ => return None,
        };
        if rel.attribute("Target")? != path.strip_prefix("xl/")? || !seen.insert(path) {
            return None;
        }
    }
    [STRINGS, STYLES]
        .iter()
        .all(|p| seen.contains(p) == archive.has_entry(p))
        .then_some(())
}

pub(super) fn assess(archive: &ZipArchive<'_>, root: Node<'_, '_>) -> Option<Assessment> {
    simple_package(archive)?;
    let mut automatic = None;
    for node in root.children().filter(Node::is_element) {
        if node.tag_name().namespace() != Some(XL) {
            return None;
        }
        match node.tag_name().name() {
            "fileVersion" | "workbookPr" | "workbookProtection" | "bookViews" | "sheets" => {}
            "calcPr"
                if automatic.is_none()
                    && node.attribute("refMode").unwrap_or("A1") == "A1"
                    && matches!(node.attribute("fullPrecision"), None | Some("1" | "true"))
                    && matches!(node.attribute("iterate"), None | Some("0" | "false")) =>
            {
                automatic = Some(match node.attribute("calcMode").unwrap_or("auto") {
                    "auto" => true,
                    "manual" => false,
                    _ => return None,
                });
            }
            // Calc writes its address convention here. None of the accepted
            // formulas builds an address from text.
            "extLst"
                if node
                    .descendants()
                    .filter(Node::is_element)
                    .all(|n| matches!(n.tag_name().name(), "extLst" | "ext" | "extCalcPr")) => {}
            _ => return None,
        }
    }
    let mut parts = Parts::new(archive)?;
    let links = parts.links(BOOK)?;
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut sheets = Vec::new();
    for sheet in only(root, "sheets")?.children().filter(Node::is_element) {
        let name = sheet.attribute("name")?;
        let path = target(&links, sheet, "worksheet")?;
        let hidden = match sheet.attribute("state").unwrap_or("visible") {
            "visible" => false,
            "hidden" | "veryHidden" => true,
            _ => return None,
        };
        let id = sheet.attribute("sheetId")?.parse::<u32>().ok()?;
        if !sheet.has_tag_name((XL, "sheet"))
            || !sheet.has_attribute((RID, "id"))
            || id == 0
            || !ids.insert(id)
            || !simple_text(name)
            || name.len() > 31
            || !name.as_bytes()[0].is_ascii_alphabetic()
            || !names.insert(name.to_ascii_uppercase())
            || !paths.insert(path)
            || !path.starts_with("xl/worksheets/")
            || parts.has_links(path)
        {
            return None;
        }
        sheets.push((name, hidden, parts.read(path)?));
    }
    if sheets.len() != links.len() {
        return None;
    }
    let styles = general_styles(archive)?;
    let xml = archive.read_xml(STRINGS).ok()?;
    let table = xml.as_deref().map(parse).transpose().ok()?;
    let mut strings = Vec::new();
    if let Some(doc) = &table {
        let sst = doc.root_element();
        if !sst.has_tag_name((XL, "sst")) {
            return None;
        }
        for item in sst.children().filter(Node::is_element) {
            if !item.has_tag_name((XL, "si")) {
                return None;
            }
            strings.push(string(item));
        }
    }
    let docs = sheets
        .iter()
        .map(|(_, _, xml)| parse(xml))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let automatic = automatic.unwrap_or(true);
    let mut cells = Cells::new();
    let mut checks = Vec::new();
    for ((name, hidden, _), doc) in sheets.iter().zip(&docs) {
        collect(
            name,
            *hidden && automatic,
            doc.root_element(),
            &strings,
            &styles,
            &mut cells,
            &mut checks,
        )?;
    }
    if checks.is_empty() {
        return None;
    }
    if let (false, [(_, false, _)], [c]) = (automatic, sheets.as_slice(), checks.as_slice()) {
        if matches_manual_text(c, &cells)
            && normal_view(root)
            && normal_view(docs[0].root_element())
            && archive.entries.iter().all(|part| {
                let name = part.name.to_ascii_lowercase();
                !name.starts_with("xl/worksheets/") || paths.contains(part.name.as_str())
            })
        {
            // collect() checked the coordinate against its row and Excel's bounds.
            return Some(Assessment::ManualText(c.address.to_owned()));
        }
    }
    let mut assessment = Assessment::AllMatch;
    for c in checks {
        // Calc can ignore even a correct text result in manual mode.
        if c.formula.len() > 512 || (!automatic && c.kind != "n") {
            return None;
        }
        if matches_result(&cells, c.sheet, c.formula, c.kind, c.saved) {
            continue;
        }
        // Only specialize the notice for a visible, saved numeric zero
        // pointing directly at an explicit blank. An absent cell or cache
        // and any other unexplained formula keep the general warning.
        if c.kind != "n"
            || c.saved != "0"
            || !matches!(lookup(&cells, c.sheet, c.formula), Some(Input::Empty))
            || !sheets
                .iter()
                .any(|(name, hidden, _)| *name == c.sheet && !hidden)
        {
            return None;
        }
        assessment = Assessment::BlankReference;
    }
    Some(assessment)
}
