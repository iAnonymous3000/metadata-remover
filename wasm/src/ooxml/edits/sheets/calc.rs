use super::*;

const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const CONFIG: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";
const STYLES: &str = "styles.xml";
const SETTINGS: &str = "settings.xml";

const VISIBILITY: &str = "Spreadsheet editors can disagree about which tabs are hidden here. Check sheet visibility and delete tabs in the original editor.";

// styles.xml commonly contains disabled alternate headers and footers.
// Only table:display describes a hidden table here.
pub(in crate::ooxml) fn hidden_table_style(xml: &str) -> bool {
    xml.contains("display")
        && parse(xml).is_ok_and(|doc| {
            doc.descendants()
                .any(|node| matches!(node.attribute((TABLE, "display")), Some("false" | "0")))
        })
}

// Detection can be cautious. Deletion needs positive evidence. In Calc, 0,
// properties on the sheet itself and styles in a different part can all be
// displayed as *visible*. Never infer a destructive choice from these.
fn hidden_style(part: &str, style: Node<'_, '_>) -> Check<bool> {
    let mut props = style
        .children()
        .filter(|n| n.has_tag_name((STYLE, "table-properties")));
    let display = props.next().and_then(|n| n.attribute((TABLE, "display")));
    if props.next().is_some() {
        return Err(VISIBILITY);
    }
    match display {
        Some("false")
            if part == CONTENT
                && !style.has_attribute((STYLE, "parent-style-name"))
                && style.parent_element().is_some_and(|n| {
                    n.has_tag_name((OFFICE, "automatic-styles"))
                        && n.parent_element() == Some(style.document().root_element())
                }) =>
        {
            Ok(true)
        }
        None | Some("true") => Ok(false),
        _ => Err(VISIBILITY),
    }
}

fn check_dependencies(root: Node<'_, '_>) -> Check<()> {
    for node in root.descendants().filter(Node::is_element) {
        if matches!(
            node.tag_name().name(),
            "named-range"
                | "named-expression"
                | "database-range"
                | "data-pilot-table"
                | "content-validation"
                | "conditional-format"
                | "label-range"
                | "consolidation"
                | "scenario"
        ) || node.attributes().any(|a| {
            a.name().contains("formula")
                || a.name().ends_with("-address")
                || a.name() == "print-ranges"
                || a.name() == "expression"
        }) {
            return Err(FORMULA);
        }
        if matches!(
            node.tag_name().name(),
            "table-source"
                | "tracked-changes"
                | "shapes"
                | "object"
                | "dde-link"
                | "event-listeners"
                | "cell-range-source"
                | "script"
                | "a"
        ) || node.has_attribute((TABLE, "protection-key"))
            || node.has_attribute((TABLE, "structure-protected"))
            || node.has_attribute((TABLE, "protected"))
            || node.has_attribute((STYLE, "next-style-name"))
                && node.has_tag_name((STYLE, "master-page"))
        {
            return Err(MANUAL);
        }
    }
    Ok(())
}

fn remove_views(archive: &ZipArchive<'_>, names: &BTreeSet<&str>, plan: &mut Plan) -> Check<()> {
    if !archive.has_entry(SETTINGS) {
        return Ok(());
    }
    let source = xml(archive, SETTINGS)?;
    let doc = parse(&source)?;
    for n in doc.descendants().filter(Node::is_element) {
        if n.has_tag_name((CONFIG, "config-item-map-entry"))
            && n.attribute((CONFIG, "name"))
                .is_some_and(|s| names.contains(s))
        {
            if n.parent_element()
                .and_then(|p| p.attribute((CONFIG, "name")))
                != Some("Tables")
            {
                return Err(MANUAL);
            }
            plan.delete(SETTINGS, n)?;
        }
        if n.has_tag_name((CONFIG, "config-item"))
            && n.attribute((CONFIG, "name")) == Some("ActiveTable")
            && n.text().is_some_and(|name| names.contains(name))
        {
            return Err(MANUAL);
        }
    }
    Ok(())
}

pub(in crate::ooxml::edits) fn calc(archive: &ZipArchive<'_>, plan: &mut Plan) -> Check<usize> {
    let input = xml(archive, CONTENT)?;
    let content = parse(&input)?;
    let styles = archive.read_xml(STYLES).map_err(|_| XML_ERROR)?;
    let style_doc = styles.as_deref().map(parse).transpose()?;
    let mut sources = vec![(CONTENT, content.root())];
    if let Some(ref doc) = style_doc {
        sources.push((STYLES, doc.root()));
    }
    let mut definitions = BTreeMap::new();
    for &(name, root) in &sources {
        for style in
            tags(root, STYLE, "style").filter(|n| n.attribute((STYLE, "family")) == Some("table"))
        {
            let id = style.attribute((STYLE, "name")).ok_or(MANUAL)?;
            if definitions.insert(id, (name, style)).is_some() {
                return Err(MANUAL);
            }
        }
    }
    let Some(spreadsheet) = tags(content.root(), OFFICE, "spreadsheet").next() else {
        return Ok(0);
    };
    let mut names = BTreeSet::new();
    let mut deleted = BTreeSet::new();
    let mut used_styles = BTreeSet::new();
    let mut kept_styles = BTreeSet::new();
    for sheet in spreadsheet
        .children()
        .filter(|n| n.has_tag_name((TABLE, "table")))
    {
        let name = sheet.attribute((TABLE, "name")).ok_or(MANUAL)?;
        if !names.insert(name) {
            return Err(MANUAL);
        }
        let style = sheet.attribute((TABLE, "style-name"));
        if sheet.has_attribute((TABLE, "display")) || sheet.has_attribute((TABLE, "visibility")) {
            return Err(VISIBILITY);
        }
        let hidden = style
            .and_then(|s| definitions.get(s))
            .map(|(part, node)| hidden_style(part, *node))
            .transpose()?
            .unwrap_or(false);
        if hidden {
            deleted.insert(name);
            used_styles.extend(style);
            plan.delete(CONTENT, sheet)?;
        } else {
            kept_styles.extend(style);
        }
    }
    if deleted.is_empty() {
        return Ok(0);
    }
    if deleted.len() == names.len() {
        return Err(VISIBLE);
    }
    if !content
        .root_element()
        .has_tag_name((OFFICE, "document-content"))
        || only(
            only(content.root_element(), OFFICE, "body")?,
            OFFICE,
            "spreadsheet",
        )? != spreadsheet
    {
        return Err(VISIBILITY);
    }
    simple_sheet_files(archive, |n| {
        matches!(
            n,
            CONTENT
                | STYLES
                | SETTINGS
                | "mimetype"
                | "manifest.rdf"
                | "meta.xml"
                | "META-INF/manifest.xml"
        ) || n.starts_with("Thumbnails/")
    })?;
    for &(_, root) in &sources {
        if tags(root, STYLE, "default-style")
            .any(|n| n.attribute((STYLE, "family")) == Some("table"))
        {
            return Err(VISIBILITY);
        }
        check_dependencies(root)?;
    }
    // A retained sheet must have a known visibility. A parent style or a
    // missing definition could otherwise hide the last sheet after deletion.
    for id in &kept_styles {
        let &(_, style) = definitions.get(id).ok_or(MANUAL)?;
        if style.has_attribute((STYLE, "parent-style-name")) {
            return Err(MANUAL);
        }
    }
    if tags(content.root(), TABLE, "table").count() != names.len() {
        return Err(MANUAL);
    }
    remove_views(archive, &deleted, plan)?;

    // LibreOffice frequently uses the sheet name in its dedicated page style.
    // Delete only styles exclusively owned by discarded tables.
    let mut master_names = BTreeSet::new();
    for id in used_styles.difference(&kept_styles) {
        let &(part, node) = definitions.get(id).ok_or(MANUAL)?;
        if definitions
            .values()
            .any(|(_, s)| s.attribute((STYLE, "parent-style-name")) == Some(id))
        {
            return Err(MANUAL);
        }
        plan.delete(part, node)?;
        if let Some(master) = node.attribute((STYLE, "master-page-name")) {
            if !definitions.iter().any(|(key, (_, s))| {
                (!used_styles.contains(key) || kept_styles.contains(key))
                    && s.attribute((STYLE, "master-page-name")) == Some(master)
            }) {
                master_names.insert(master);
            }
        }
    }
    for (part, root) in sources {
        for page in tags(root, STYLE, "master-page") {
            if page
                .attribute((STYLE, "name"))
                .is_some_and(|v| master_names.contains(v))
            {
                if root.descendants().any(|s| {
                    s.attribute((STYLE, "next-style-name")) == page.attribute((STYLE, "name"))
                }) {
                    return Err(MANUAL);
                }
                plan.delete(part, page)?;
            }
        }
    }
    Ok(deleted.len())
}
