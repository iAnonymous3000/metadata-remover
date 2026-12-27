//! Calc floors point heights on Microsoft documents before converting to
//! twentieths of a point (twips). Compare the two import paths, never edit
//! the stored heights or impose fixed heights on auto-sized rows.
//! See sheetdatacontext.cxx and worksheetfragment.cxx in sc/source/filter/oox.
use super::{Node, XL};

fn differs(value: Option<&str>) -> bool {
    let Some(points) = value.and_then(|s| s.trim().parse::<f64>().ok()) else {
        return false;
    };
    if !points.is_finite() || points <= 0.0 {
        return false;
    }
    let floored = points - points % 0.75;
    (floored * 20.0).round() != (points * 20.0).round()
}

fn yes(node: Node<'_, '_>, key: &str) -> bool {
    matches!(node.attribute(key), Some("1" | "true"))
}

pub(super) fn may_resize(sheet: Node<'_, '_>) -> bool {
    let default_changes = sheet.children().any(|n| {
        n.has_tag_name((XL, "sheetFormatPr"))
            && !yes(n, "zeroHeight")
            && differs(n.attribute("defaultRowHeight"))
    });
    // A gap or a sized blank row can move later content. Ignore trailing
    // empty rows. Print ranges, fonts, drawings and automatic sizing can
    // still change what is on a page, so this is only a review notice.
    let mut previous = 0_u32;
    let mut shifted = false;
    for row in sheet
        .children()
        .filter(|n| n.has_tag_name((XL, "sheetData")))
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name((XL, "row")))
    {
        let next = previous.saturating_add(1);
        let index = row
            .attribute("r")
            .and_then(|v| v.parse().ok())
            .unwrap_or(next);
        shifted |= default_changes && index > next;
        previous = index;
        if yes(row, "hidden") {
            continue;
        }
        shifted |= if yes(row, "customHeight") && row.has_attribute("ht") {
            differs(row.attribute("ht"))
        } else {
            default_changes
        };
        if shifted && row.children().any(|n| n.has_tag_name((XL, "c"))) {
            return true;
        }
    }
    false
}
