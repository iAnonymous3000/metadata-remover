use super::*;
use crate::ooxml::relationship_target_part_name;
use std::ops::Range;
const XL: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RID: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const BOOK: &str = "xl/workbook.xml";
const RELS: &str = "xl/_rels/workbook.xml.rels";
const TYPES: &str = "[Content_Types].xml";
const STRINGS: &str = "xl/sharedStrings.xml";
const ROOT_RELS: &str = "_rels/.rels";

fn worksheet_part(name: &str) -> bool {
    name.strip_prefix("xl/worksheets/")
        .is_some_and(|file| file.ends_with(".xml") && !file.contains('/'))
}

// The shared string table can retain the entire deleted sheet, even when
// the worksheet itself is gone. Keep its visible uses and rewrite indices.
#[derive(Default)]
struct Strings {
    deleted: BTreeSet<usize>,
    kept: Vec<(String, Range<usize>, usize)>,
}
impl Strings {
    fn scan(&mut self, archive: &ZipArchive<'_>, name: &str, hidden: bool) -> Check<()> {
        let input = xml(archive, name)?;
        let doc = parse(&input)?;
        if !doc.root_element().has_tag_name((XL, "worksheet")) {
            return Err(MANUAL);
        }
        for n in doc.descendants().filter(Node::is_element) {
            match n.tag_name().name() {
                "f"
                | "formula"
                | "formula1"
                | "formula2"
                | "dataValidation"
                | "conditionalFormatting" => return Err(FORMULA),
                "sheetProtection" | "hyperlink" | "drawing" | "legacyDrawing" | "oleObject"
                | "extLst" | "controls" | "tableParts" | "AlternateContent" => return Err(MANUAL),
                _ => {}
            }
            if n.has_tag_name((XL, "c")) && n.attribute("t") == Some("s") {
                let value = only(n, XL, "v")?;
                let token = value
                    .first_child()
                    .filter(|t| t.is_text() && t.next_sibling().is_none())
                    .ok_or(MANUAL)?;
                let index = token
                    .text()
                    .ok_or(MANUAL)?
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| MANUAL)?;
                if hidden {
                    self.deleted.insert(index);
                } else {
                    if self.kept.len() >= 100_000 {
                        return Err(COMPLEX);
                    }
                    self.kept.push((name.to_string(), token.range(), index));
                }
            }
        }
        Ok(())
    }

    fn compact(self, archive: &ZipArchive<'_>, plan: &mut Plan) -> Check<()> {
        if !archive.has_entry(STRINGS) {
            return if self.deleted.is_empty() && self.kept.is_empty() {
                Ok(())
            } else {
                Err(MANUAL)
            };
        }
        let input = xml(archive, STRINGS)?;
        let doc = parse(&input)?;
        let table = doc.root_element();
        if !table.has_tag_name((XL, "sst")) {
            return Err(MANUAL);
        }
        let entries: Vec<_> = table.children().filter(Node::is_element).collect();
        if entries.iter().any(|s| !s.has_tag_name((XL, "si")))
            || self.deleted.iter().any(|&i| i >= entries.len())
        {
            return Err(MANUAL);
        }
        let retained: BTreeSet<_> = self.kept.iter().map(|v| v.2).collect();
        let mut new_index = BTreeMap::new();
        for (old, node) in entries.into_iter().enumerate() {
            if retained.contains(&old) {
                new_index.insert(old, new_index.len());
            } else if self.deleted.contains(&old) {
                plan.delete(STRINGS, node)?;
            } else {
                // Do not silently discard unrelated strings with unknown uses.
                return Err(MANUAL);
            }
        }
        for (key, n) in [("count", self.kept.len()), ("uniqueCount", new_index.len())] {
            if let Some(attr) = table.attribute_node(key) {
                plan.replace(STRINGS, attr.range_value(), n.to_string())?;
            }
        }
        for (name, range, old) in self.kept {
            let new = *new_index.get(&old).ok_or(MANUAL)?;
            if old != new {
                plan.replace(&name, range, new.to_string())?;
            }
        }
        Ok(())
    }
}

pub(in crate::ooxml::edits) fn excel(archive: &ZipArchive<'_>, plan: &mut Plan) -> Check<usize> {
    let input = xml(archive, BOOK)?;
    if !input.contains("hidden") && !input.contains("veryHidden") && !input.contains("state") {
        return Ok(0);
    }
    let book = parse(&input)?;
    let root = book.root_element();
    let list = only(root, XL, "sheets")?;
    let sheets: Vec<_> = list.children().filter(Node::is_element).collect();
    let hidden =
        |node: Node<'_, '_>| matches!(node.attribute("state"), Some("hidden" | "veryHidden"));
    let count = sheets.iter().filter(|n| hidden(**n)).count();
    if count == 0 {
        return Ok(0);
    }
    if count == sheets.len() {
        return Err(VISIBLE);
    }
    if tags(root, XL, "definedName").next().is_some() {
        return Err(FORMULA);
    }
    if !root.has_tag_name((XL, "workbook"))
        || root.descendants().any(|n| {
            matches!(
                n.tag_name().name(),
                "externalReferences"
                    | "pivotCaches"
                    | "customWorkbookViews"
                    | "AlternateContent"
                    | "fileSharing"
            ) || (n.has_tag_name((XL, "workbookProtection")) && n.attributes().len() > 0)
        })
    {
        return Err(MANUAL);
    }
    simple_sheet_files(archive, |n| {
        matches!(
            n,
            BOOK | RELS | TYPES | STRINGS | ROOT_RELS | "xl/styles.xml"
        ) || n.starts_with("docProps/")
            || (n.starts_with("xl/theme/") && n.ends_with(".xml"))
            || worksheet_part(n)
    })?;

    // Only workbook relationships may own a worksheet. Avoid leaving a
    // dangling reference from the package root after removing its part.
    if archive.has_entry(ROOT_RELS) {
        let source = xml(archive, ROOT_RELS)?;
        for rel in tags(parse(&source)?.root(), REL, "Relationship") {
            let part =
                relationship_target_part_name(ROOT_RELS, rel.attribute("Target").ok_or(MANUAL)?)
                    .ok_or(MANUAL)?;
            if rel.has_attribute("TargetMode") || !(part == BOOK || part.starts_with("docprops/")) {
                return Err(MANUAL);
            }
        }
    }
    let relations = xml(archive, RELS)?;
    let rels = parse(&relations)?;
    let mut worksheets = BTreeMap::new();
    let mut paths = BTreeSet::new();
    let mut rel_ids = BTreeSet::new();
    for rel in tags(rels.root(), REL, "Relationship") {
        let id = rel.attribute("Id").ok_or(MANUAL)?;
        if !rel_ids.insert(id) || rel.has_attribute("TargetMode") {
            return Err(MANUAL);
        }
        let part = relationship_target_part_name(RELS, rel.attribute("Target").ok_or(MANUAL)?)
            .ok_or(MANUAL)?;
        let kind = rel
            .attribute("Type")
            .and_then(|uri| uri.strip_prefix(RID))
            .ok_or(MANUAL)?;
        match kind {
            "/worksheet"
                if worksheet_part(&part)
                    && archive.has_entry(&part)
                    && paths.insert(part.clone()) =>
            {
                worksheets.insert(id, (part, rel));
            }
            "/styles" if part == "xl/styles.xml" => {}
            "/theme" if part.starts_with("xl/theme/") => {}
            "/sharedStrings" if part == "xl/sharedstrings.xml" => {}
            _ => return Err(MANUAL),
        }
    }
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut strings = Strings::default();
    let mut visible = Vec::new();
    for (position, &sheet) in sheets.iter().enumerate() {
        if !sheet.has_tag_name((XL, "sheet"))
            || !matches!(
                sheet.attribute("state"),
                None | Some("visible" | "hidden" | "veryHidden")
            )
            || !ids.insert(sheet.attribute("sheetId").ok_or(MANUAL)?)
            || !names.insert(sheet.attribute("name").ok_or(MANUAL)?.to_lowercase())
        {
            return Err(MANUAL);
        }
        let (path, rel) = worksheets
            .remove(sheet.attribute((RID, "id")).ok_or(MANUAL)?)
            .ok_or(MANUAL)?;
        strings.scan(archive, &path, hidden(sheet))?;
        if hidden(sheet) {
            plan.delete(BOOK, sheet)?;
            plan.delete(RELS, rel)?;
            plan.remove.insert(path);
        } else {
            visible.push(position);
        }
    }
    // All workbook extensions still block deletion. Check them after the cells
    // so a Calc syntax setting cannot mask the more specific formula warning.
    if root.descendants().any(|n| n.tag_name().name() == "extLst")
        || !worksheets.is_empty()
        || archive.entries.iter().any(|e| {
            e.name.starts_with("xl/worksheets/")
                && !e.name.ends_with('/')
                && !paths.contains(&e.name)
        })
    {
        return Err(MANUAL);
    }
    // View indices are zero-based positions, unlike stable sheetId values.
    for view in tags(root, XL, "workbookView") {
        for attr in ["activeTab", "firstSheet"] {
            if let Some(a) = view.attribute_node(attr) {
                let old = a.value().parse::<usize>().map_err(|_| MANUAL)?;
                let new = visible.iter().position(|&v| v >= old).unwrap_or(0);
                if old != new {
                    plan.replace(BOOK, a.range_value(), new.to_string())?;
                }
            }
        }
    }
    let types = xml(archive, TYPES)?;
    let doc = parse(&types)?;
    let mut deleted = BTreeSet::new();
    for entry in tags(doc.root(), CT, "Override") {
        if let Some(part) = entry
            .attribute("PartName")
            .and_then(|n| n.strip_prefix('/'))
        {
            if plan.remove.contains(part) {
                if !deleted.insert(part) {
                    return Err(MANUAL);
                }
                plan.delete(TYPES, entry)?;
            }
        }
    }
    if deleted.len() != count {
        return Err(MANUAL);
    }
    strings.compact(archive, plan)?;
    Ok(count)
}
