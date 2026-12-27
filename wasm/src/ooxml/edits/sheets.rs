// Dependency discovery for arbitrary formulas is not reliable (e.g. INDIRECT,
// macros, external links). Offer deletion only for plain, self-contained tables.
mod calc;
mod excel;
pub(super) use calc::calc;
pub(in crate::ooxml) use calc::hidden_table_style;
pub(super) use excel::excel;

use super::{
    only, parse, tags, xml, Check, Node, Plan, ZipArchive, COMPLEX, CONTENT, OFFICE, XML_ERROR,
};
use std::collections::{BTreeMap, BTreeSet};

const MANUAL: &str = "Hidden sheets have references, protection or other features that cannot be checked. Review them in your spreadsheet editor.";
const FORMULA: &str = "This workbook has formulas or named ranges. Deleting a hidden sheet could change results. Check dependencies in your spreadsheet editor.";
const VISIBLE: &str = "At least one visible worksheet must remain. Check sheet visibility in your spreadsheet editor.";

fn simple_sheet_files(archive: &ZipArchive<'_>, allowed: impl Fn(&str) -> bool) -> Check<()> {
    let mut budget = 32 * 1024 * 1024usize;
    for entry in &archive.entries {
        if entry.name.ends_with('/') {
            continue;
        }
        if !allowed(&entry.name) {
            return Err(MANUAL);
        }
        budget = budget
            .checked_sub(entry.uncompressed_size as usize)
            .ok_or(COMPLEX)?;
    }
    Ok(())
}
