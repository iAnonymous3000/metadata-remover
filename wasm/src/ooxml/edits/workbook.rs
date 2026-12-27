//! Opt-in XLSX edits. Only the optional producer record and the display
//! name of a single primary color scheme have editable byte ranges.
use super::{only, parse, xml, Action, Check, Plan, ZipArchive, MISMATCH};
use crate::ooxml::{
    calc,
    formulas::{BOOK, XL},
    MetadataEntry,
};
use std::ops::Range;

const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const THEME: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
const RELS: &str = "xl/_rels/workbook.xml.rels";
const NEUTRAL: &str = "Colors";
const PACKAGE: &str = "Use an ordinary unsigned XLSX copy with standard workbook and theme links.";
const VERSION: &str =
    "The version record is unusual or includes a project identifier. Check it in the original app.";
const SCHEME: &str =
    "The theme has additional or unfamiliar settings. Check its names in the original app.";

struct Field {
    part: String,
    range: Range<usize>,
    custom: bool,
}

fn version(archive: &ZipArchive<'_>) -> Check<Option<Field>> {
    let text = xml(archive, BOOK)?;
    let doc = parse(&text)?;
    let root = doc.root_element();
    let mut records = root
        .descendants()
        .filter(|n| n.tag_name().name() == "fileVersion");
    let Some(record) = records.next() else {
        return Ok(None);
    };
    if !root.has_tag_name((XL, "workbook"))
        || !record.has_tag_name((XL, "fileVersion"))
        || root.first_element_child() != Some(record)
        || records.next().is_some()
        || record
            .children()
            .any(|n| !n.is_text() || !n.text().unwrap_or("").trim().is_empty())
    {
        return Err(VERSION);
    }
    let mut custom = false;
    for a in record.attributes() {
        if a.namespace().is_some() {
            return Err(VERSION);
        }
        custom |= match a.name() {
            "appName" => !matches!(a.value(), "" | "xl" | "Calc"),
            "lastEdited" | "lowestEdited" | "rupBuild" => {
                !a.value().bytes().all(|b| b.is_ascii_digit())
            }
            // codeName identifies a code project. Never delete it or an
            // unfamiliar extension as if it were just a build number.
            _ => return Err(VERSION),
        };
    }
    Ok(record
        .attributes()
        .any(|a| !a.value().is_empty())
        .then(|| Field {
            part: BOOK.into(),
            range: record.range(),
            custom,
        }))
}

fn scheme(archive: &ZipArchive<'_>) -> Check<Option<Field>> {
    let mut parts = archive
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .filter(|p| p.starts_with("xl/theme/") && p.ends_with(".xml"));
    let Some(part) = parts.next() else {
        return Ok(None);
    };
    if parts.next().is_some() {
        return Err(SCHEME);
    }
    let text = xml(archive, part)?;
    let doc = parse(&text)?;
    let root = doc.root_element();
    let elements = only(root, DRAW, "themeElements").map_err(|_| SCHEME)?;
    let colors = only(elements, DRAW, "clrScheme").map_err(|_| SCHEME)?;
    let name = colors.attribute_node("name").ok_or(SCHEME)?;
    if !root.has_tag_name((DRAW, "theme"))
        || root
            .descendants()
            .any(|n| n.tag_name().name() == "clrScheme" && n != colors)
        || colors.attributes().len() != 1
    {
        return Err(SCHEME);
    }
    // Office is the standard label shared by many producers. Colors is
    // the stable replacement. Neither warrants another destructive choice.
    if matches!(name.value(), "" | "Office" | NEUTRAL) {
        return Ok(None);
    }
    if root
        .descendants()
        .any(|n| n != colors && n.attribute("name") == Some(name.value()))
    {
        return Err("The same name also appears elsewhere in this theme. Review those names together in the original app.");
    }
    // Preserve every color definition and transform. Avoid offering this
    // edit on incomplete themes, alternate representations or extra palettes.
    let mut children = colors.children().filter(|n| n.is_element());
    for slot in [
        "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ] {
        let color = children.next().ok_or(SCHEME)?;
        let mut values = color.children().filter(|n| n.is_element());
        let value = values.next().ok_or(SCHEME)?;
        if !color.has_tag_name((DRAW, slot))
            || values.next().is_some()
            || value.tag_name().namespace() != Some(DRAW)
            || !matches!(
                value.tag_name().name(),
                "scrgbClr" | "srgbClr" | "hslClr" | "sysClr" | "schemeClr" | "prstClr"
            )
        {
            return Err(SCHEME);
        }
    }
    if children.next().is_some() {
        return Err(SCHEME);
    }
    Ok(Some(Field {
        part: part.into(),
        range: name.range_value(),
        custom: name.value() != "LibreOffice",
    }))
}

fn field(archive: &ZipArchive<'_>, action: Action) -> Check<Option<Field>> {
    match action {
        Action::RemoveWorkbookVersion => version(archive),
        Action::RenameColorScheme => scheme(archive),
        _ => Err(MISMATCH),
    }
}

// Emit no raw names. Ordinary producer/build information is described
// beside the choices. Give unfamiliar values a persistent Review entry.
pub(in crate::ooxml) fn review(archive: &ZipArchive<'_>, entries: &mut Vec<MetadataEntry>) {
    for (action, label, note) in [
        (
            Action::RemoveWorkbookVersion,
            "Workbook version",
            "A workbook version field can identify the writer or software.",
        ),
        (
            Action::RenameColorScheme,
            "Color scheme name",
            "A custom color scheme name can identify a person or organization.",
        ),
    ] {
        match field(archive, action) {
            Ok(Some(found)) if found.custom => entries.push(MetadataEntry::limited(label, note)),
            Err(reason) => entries.push(MetadataEntry::limited(label, reason)),
            _ => {}
        }
    }
}

fn check_package(archive: &ZipArchive<'_>, part: &str) -> Check<()> {
    let types = xml(archive, "[Content_Types].xml")?;
    let doc = parse(&types)?;
    calc::regular_xlsx(&doc).ok_or(PACKAGE)?;
    calc::edit_link(&xml(archive, "_rels/.rels")?, "", "officeDocument", BOOK).ok_or(PACKAGE)?;
    if archive
        .entries
        .iter()
        .any(|e| e.name.starts_with("_xmlsignatures/") || e.name.ends_with("/vbaProject.bin"))
        || doc
            .descendants()
            .filter_map(|n| n.attribute("ContentType"))
            .any(|t| {
                t.contains("digital-signature")
                    || t.contains("vbaProject")
                    || t.contains("macroEnabled")
            })
    {
        return Err(PACKAGE);
    }
    if part != BOOK {
        let mut themes = doc.root_element().children().filter(|n| {
            n.has_tag_name((CT, "Override"))
                && (n.attribute("ContentType") == Some(THEME)
                    || n.attribute("PartName").and_then(|s| s.strip_prefix('/')) == Some(part))
        });
        let theme = themes.next().ok_or(PACKAGE)?;
        if theme.attribute("ContentType") != Some(THEME)
            || theme
                .attribute("PartName")
                .and_then(|s| s.strip_prefix('/'))
                != Some(part)
            || themes.next().is_some()
        {
            return Err(PACKAGE);
        }
        calc::edit_link(&xml(archive, RELS)?, "xl/", "theme", part).ok_or(PACKAGE)?;
    }
    Ok(())
}

pub(super) fn plan(archive: &ZipArchive<'_>, action: Action, plan: &mut Plan) -> Check<usize> {
    let Some(found) = field(archive, action)? else {
        return Ok(0);
    };
    check_package(archive, &found.part)?;
    let value = if action == Action::RenameColorScheme {
        NEUTRAL
    } else {
        ""
    };
    plan.replace(&found.part, found.range, value.into())?;
    Ok(1)
}
