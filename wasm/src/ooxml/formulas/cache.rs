//! An opening advisory for XLSX readers. No formula evaluation, cell contents,
//! producer strings or sheet names are passed to the UI by this check.
use super::{parse, refs, scalar_result, target, text, Node, Parts, ZipArchive, BOOK, XL};

mod heights;
mod matching;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CalcOnOpen {
    Zero,
    Text,
    Manual,
    Blank,
    ManualBlank,
}

pub(crate) struct OpeningAdvice {
    pub kind: CalcOnOpen,
    pub text_cell: Option<String>,
    pub also_zero: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CalcLayout {
    RowHeights,
    Incomplete,
}

// Calc's workbookfragment.cxx checks the entire workbook for a nonzero
// numeric formula result. formulabuffer.cxx handles text separately, even
// if a different formula already has a nonzero result.
#[derive(Default)]
struct Results {
    nonzero: bool,
    zero_or_missing: bool,
    text: bool,
    layout: Option<CalcLayout>,
}

impl Results {
    fn inspect(&mut self, cell: Node<'_, '_>, visible: bool, manual: bool) {
        let kind = cell.attribute("t").unwrap_or("n");
        let Some(f) = cell.children().find(|n| n.has_tag_name((XL, "f"))) else {
            // SheetDataBuffer imports Boolean and error values as formulas
            // without caches. Even a sheet with no <f> can change from zero
            // to TRUE, FALSE or an error after a hard recalculation.
            if manual
                && visible
                && matches!(kind, "b" | "e")
                && cell
                    .children()
                    .any(|v| v.has_tag_name((XL, "v")) && v.text().is_some_and(|s| !s.is_empty()))
            {
                self.zero_or_missing = true;
            }
            return;
        };
        // Calc imports array formulas separately. Even a nonzero value on
        // the array anchor does not establish trust in the scalar caches.
        if f.attribute("t") == Some("array") && f.has_attribute("ref") {
            return;
        }
        let saved = cell
            .children()
            .find(|n| n.has_tag_name((XL, "v")))
            .and_then(|v| v.text())
            .unwrap_or("");
        let number = if kind == "n" {
            saved.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        } else {
            None
        };
        if number.is_some_and(|v| v != 0.0) {
            self.nonzero = true;
            return;
        }
        let is_text = kind == "str" && !saved.is_empty();
        if !visible || (!is_text && (self.nonzero || self.zero_or_missing)) {
            return;
        }
        // In automatic mode applySharedFormulas leaves numbers dirty.
        // Manual groups can still show zero for a follower with no saved
        // value. Text in either mode follows the separate trust rule.
        let shared = f.attribute("t") == Some("shared") && f.has_attribute("si");
        if !is_text && !manual && (number != Some(0.0) || shared) {
            return;
        }
        let formula = text(f);
        // Declining Calc's recalculation prompt can leave even a literal
        // text formula displaying zero in a manual workbook.
        if refs::recalculated_on_load(&formula, manual)
            || (!(manual && is_text)
                && scalar_result(cell, f, XL).is_some()
                && refs::fixed_cache(&formula, kind, saved))
        {
            return;
        }
        if is_text {
            self.text = true;
        } else {
            // In manual mode Calc may display zero even with no stored value.
            self.zero_or_missing = true;
        }
    }
}

/// Inspect each worksheet once for both warnings. The first text risk
/// remains valid even if a later worksheet cannot be read. A zero result
/// depends on the absence of a nonzero formula cache in the *whole* file.
pub(in crate::ooxml) fn notice(
    archive: &ZipArchive<'_>,
    root: Node<'_, '_>,
    check_heights: bool,
) -> (Option<OpeningAdvice>, Option<CalcLayout>) {
    if !root.has_tag_name((XL, "workbook")) {
        return (None, None);
    }
    let manual = root
        .children()
        .any(|n| n.has_tag_name((XL, "calcPr")) && n.attribute("calcMode") == Some("manual"));
    let mut results = Results::default();
    let complete = scan(archive, root, manual, check_heights, &mut results).is_some();
    let zero = complete && results.zero_or_missing && !results.nonzero;
    let kind = if manual && (results.text || zero) {
        CalcOnOpen::Manual
    } else if results.text {
        CalcOnOpen::Text
    } else if zero {
        CalcOnOpen::Zero
    } else {
        return (None, results.layout);
    };
    let also_zero = kind == CalcOnOpen::Text && zero;
    (refine(archive, root, kind, also_zero), results.layout)
}

fn refine(
    archive: &ZipArchive<'_>,
    root: Node<'_, '_>,
    notice: CalcOnOpen,
    also_zero: bool,
) -> Option<OpeningAdvice> {
    use matching::Assessment::{AllMatch, BlankReference, ManualText};
    // Refining the opening advisory must never affect hidden-sheet review,
    // removal, or the bytes we return.
    let (kind, text_cell) = match (notice, matching::assess(archive, root)) {
        (_, Some(AllMatch)) => return None,
        (CalcOnOpen::Zero, Some(BlankReference)) => (CalcOnOpen::Blank, None),
        (CalcOnOpen::Manual, Some(BlankReference)) => (CalcOnOpen::ManualBlank, None),
        (CalcOnOpen::Manual, Some(ManualText(cell))) => (notice, Some(cell)),
        _ => (notice, None),
    };
    Some(OpeningAdvice {
        kind,
        text_cell,
        also_zero,
    })
}

fn scan(
    archive: &ZipArchive<'_>,
    root: Node<'_, '_>,
    manual: bool,
    check_heights: bool,
    results: &mut Results,
) -> Option<()> {
    let sheets = root.children().find(|n| n.has_tag_name((XL, "sheets")))?;
    let mut parts = Parts::new(archive)?;
    let links = parts.links(BOOK)?;
    let mut complete = true;
    for sheet in sheets.children().filter(|n| n.has_tag_name((XL, "sheet"))) {
        let Some(path) = target(&links, sheet, "worksheet") else {
            continue;
        };
        let visible = matches!(sheet.attribute("state"), None | Some("visible"));
        let check_sheet =
            visible && check_heights && results.layout != Some(CalcLayout::RowHeights);
        // A truncated formula scan cannot establish a zero-only workbook.
        // We can still check the layout of later visible sheets within budget.
        if !complete && !check_sheet {
            continue;
        }
        let Some(xml) = parts.read(path) else {
            if check_sheet {
                results.layout = Some(CalcLayout::Incomplete);
            }
            complete = false;
            continue;
        };
        let formulas = complete && (xml.contains("<f") || xml.contains(":f"));
        let layout =
            check_sheet && (xml.contains("customHeight") || xml.contains("defaultRowHeight"));
        if !formulas && (!complete || !visible || !manual) && !layout {
            continue;
        }
        let doc = match parse(&xml) {
            Ok(doc) => doc,
            Err(_) => {
                if layout {
                    results.layout = Some(CalcLayout::Incomplete);
                }
                // A layout-only parse must not suppress an existing formula warning.
                if formulas {
                    complete = false;
                }
                continue;
            }
        };
        let ws = doc.root_element();
        if !ws.has_tag_name((XL, "worksheet")) {
            continue;
        }
        if layout && heights::may_resize(ws) {
            results.layout = Some(CalcLayout::RowHeights);
        }
        if !complete || (!formulas && !manual) {
            continue;
        }
        for cell in ws
            .children()
            .filter(|n| n.has_tag_name((XL, "sheetData")))
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name((XL, "row")))
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name((XL, "c")))
        {
            results.inspect(cell, visible, manual);
        }
        if results.text
            && (manual || results.nonzero)
            && (!check_heights || results.layout == Some(CalcLayout::RowHeights))
        {
            break;
        }
    }
    complete.then_some(())
}
