use super::{parse, Node, ZipArchive};
use crate::ooxml::relationship_target_part_name;
use std::collections::BTreeMap;

const RID: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT_RID: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

// Only follow internal package relationships. Worksheet filenames and sheetId
// need not match tab order. Never read a URL or a linked workbook.
pub(super) struct Parts<'a, 'd> {
    archive: &'a ZipArchive<'d>,
    paths: BTreeMap<String, &'a str>,
    bytes: usize,
}

pub(super) type Links<'a> = BTreeMap<String, (String, &'a str)>;

pub(super) fn target<'a>(links: &Links<'a>, node: Node<'_, '_>, kind: &str) -> Option<&'a str> {
    let id = node
        .attribute((RID, "id"))
        .or_else(|| node.attribute((STRICT_RID, "id")))?;
    let (ty, path) = links.get(id)?;
    (ty == kind).then_some(*path)
}

fn relationships(path: &str) -> Option<String> {
    let (dir, file) = path.rsplit_once('/')?;
    Some(format!("{dir}/_rels/{file}.rels"))
}

impl<'a, 'd> Parts<'a, 'd> {
    pub fn new(archive: &'a ZipArchive<'d>) -> Option<Self> {
        let mut paths = BTreeMap::new();
        for item in &archive.entries {
            if item.name.len() > 1024
                || paths
                    .insert(item.name.to_ascii_lowercase(), item.name.as_str())
                    .is_some()
            {
                return None;
            }
        }
        Some(Self {
            archive,
            paths,
            bytes: 32 * 1024 * 1024,
        })
    }

    pub fn has_links(&self, source: &str) -> bool {
        relationships(source).is_some_and(|p| self.paths.contains_key(&p.to_ascii_lowercase()))
    }

    pub fn read(&mut self, part: &str) -> Option<String> {
        let len = self.archive.entry(part)?.uncompressed_size as usize;
        self.bytes = self.bytes.checked_sub(len)?;
        self.archive.read_xml(part).ok()?
    }

    pub fn links(&mut self, source: &str) -> Option<Links<'a>> {
        let path = relationships(source)?;
        let part = *self.paths.get(&path.to_ascii_lowercase())?;
        let xml = self.read(part)?;
        let doc = parse(&xml).ok()?;
        if !doc.root_element().has_tag_name((REL, "Relationships")) {
            return None;
        }
        let mut links = Links::new();
        for rel in doc
            .root_element()
            .children()
            .filter(|n| n.has_tag_name((REL, "Relationship")))
        {
            let (base, kind) = rel.attribute("Type")?.rsplit_once('/')?;
            match (base, kind) {
                (RID | STRICT_RID, "worksheet" | "chartsheet" | "table" | "drawing" | "chart")
                | ("http://schemas.microsoft.com/office/2014/relationships", "chartEx") => {}
                _ => continue,
            }
            if !matches!(rel.attribute("TargetMode"), None | Some("Internal")) {
                return None;
            }
            let dest = rel.attribute("Target")?;
            if dest.len() > 1024 || dest.contains([':', '\\', '?', '#']) || dest.starts_with("//") {
                return None;
            }
            let path = relationship_target_part_name(part, dest)?;
            let actual = *self.paths.get(&path)?;
            if links
                .insert(rel.attribute("Id")?.to_owned(), (kind.to_owned(), actual))
                .is_some()
            {
                return None;
            }
        }
        Some(links)
    }
}
