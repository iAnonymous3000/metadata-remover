//! Give one example of how a visible formula can affect a hidden-sheet
//! result, or use that result. Never use a path (or its absence) to decide
//! whether to allow cleaning. The normal reference scan owns that decision.
use super::{
    ranges::{address, area, named_area, Area, Cell},
    refs, Index, Node, Risk,
};
use std::collections::{BTreeMap, BTreeSet};

// Keep the optional explanation cheaper than the reference check. In
// particular, never expand a rectangle into all the cells it could contain.
const MAX_FORMULAS: usize = 4096;
const MAX_TEXT: usize = 256 * 1024;
const MAX_RANGES: usize = 16_384;
const MAX_VISITS: usize = 65_536;

// Describe the operation, never the hidden value, a sheet name, or a
// literal from the formula. Identical saved text is not evidence of safety.
// Only recognize a complete reference or a test with two distinct outcomes.
fn disclosure(index: &Index, tokens: &[&str]) -> Option<&'static str> {
    const EMPTY: &str = "\"\"";
    let (sheet, cell, effect) = match tokens {
        [sheet, "!", cell] => (sheet, cell, "can display a hidden cell’s value"),
        [func, "(", test @ .., ",", yes, ",", no, ")"] if func.eq_ignore_ascii_case("IF") => {
            let (sheet, cell) = match test {
                [sheet, "!", cell, "=", EMPTY]
                | [EMPTY, "=", sheet, "!", cell]
                | [sheet, "!", cell, "<", ">", EMPTY]
                | [EMPTY, "<", ">", sheet, "!", cell] => (sheet, cell),
                _ => return None,
            };
            let label = match (*yes, *no) {
                (EMPTY, label) | (label, EMPTY) => label,
                _ => return None,
            };
            if label
                .strip_prefix('"')?
                .strip_suffix('"')?
                .trim()
                .is_empty()
                || label.contains("_x")
                || label.contains("_X")
            {
                return None;
            }
            (
                sheet,
                cell,
                "can use a label to reveal whether a hidden cell equals empty text",
            )
        }
        _ => return None,
    };
    let sheet = *index.sheets.get(&refs::tab(sheet))?;
    (index.hidden.contains(&sheet) && address(sheet, cell).is_some()).then_some(effect)
}

fn inputs(index: &Index, sheet: usize, mut t: &[&str]) -> Option<Vec<Area>> {
    let mut result = Vec::new();
    while let Some((&first, rest)) = t.split_first() {
        t = rest;
        if first.starts_with('"') {
            continue;
        }
        // Avoid treating an external target, structured reference, 3-D
        // endpoint or function name like LOG10 as a local formula cell.
        if first.contains(['[', ']'])
            || matches!(first, ":" | "!" | "#")
            || matches!(t, [":", _, "!", ..])
        {
            return None;
        }
        if t.first() == Some(&"(") {
            if matches!(
                first.to_ascii_uppercase().as_str(),
                "LET" | "LAMBDA" | "_XLFN.LET" | "_XLFN.LAMBDA"
            ) {
                return None;
            }
            continue;
        }
        let (scope, token) = if let ["!", target, tail @ ..] = t {
            t = tail;
            (*index.sheets.get(&refs::tab(first))?, *target)
        } else {
            (sheet, first)
        };
        let target = area(scope, token, &mut t).or_else(|| named_area(index, scope, token));
        if let Some(span) = target {
            if !index.hidden.contains(&span.0.sheet) {
                result.push(span);
            }
        }
    }
    Some(result)
}

struct Formula {
    ordinal: usize,
    label: String,
    linked: bool,
    disclosure: Option<&'static str>,
    inputs: Vec<Area>,
}

#[derive(Default)]
pub(super) struct Dependencies {
    formulas: BTreeMap<Cell, Formula>,
    bytes: usize,
    ranges: usize,
    stopped: bool,
}

impl Dependencies {
    pub fn add(
        &mut self,
        index: &Index,
        tab: (usize, usize),
        cell: Node<'_, '_>,
        formula: &str,
        risk: Risk,
    ) {
        if self.stopped {
            return;
        }
        self.bytes += formula.len();
        if self.formulas.len() >= MAX_FORMULAS || self.bytes > MAX_TEXT {
            self.stopped = true;
            return;
        }
        let Some(addr) = cell.attribute("r").filter(|s| refs::cell(s)) else {
            return;
        };
        let row = addr.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        if cell.parent_element().and_then(|r| r.attribute("r")) != Some(row) {
            return;
        }
        let (sheet, ordinal) = tab;
        let Some(key) = address(sheet, addr) else {
            return;
        };
        let tokens = refs::tokens(formula).unwrap_or_default();
        let inputs = inputs(index, sheet, &tokens).unwrap_or_default();
        self.ranges += inputs.len();
        let node = Formula {
            ordinal,
            label: addr.to_ascii_uppercase(),
            linked: risk == Risk::Hidden,
            disclosure: if risk == Risk::Hidden {
                disclosure(index, &tokens)
            } else {
                None
            },
            inputs,
        };
        if self.ranges > MAX_RANGES || self.formulas.insert(key, node).is_some() {
            self.stopped = true;
        }
    }

    // Only follow edges between actual, visible formula cells. Store a
    // single example in each direction, not a transitive closure.
    pub fn example(&self) -> Option<(String, String)> {
        if self.stopped {
            return None;
        }
        let mut previous = BTreeMap::new();
        let mut next = BTreeMap::new();
        let mut visits = MAX_VISITS;
        for (&to, node) in &self.formulas {
            for &(a, b) in &node.inputs {
                for (&from, _) in self.formulas.range(a..=b) {
                    visits = visits.checked_sub(1)?;
                    if (a.col..=b.col).contains(&from.col) {
                        if from == to {
                            return None;
                        }
                        previous.entry(to).or_insert(from);
                        next.entry(from).or_insert(to);
                    }
                }
            }
        }
        // Prefer the case where recalculating an apparently unrelated
        // formula could expose a hidden value in another cell.
        for (edges, incoming) in [(&previous, true), (&next, false)] {
            for (&focus, source) in &self.formulas {
                if !source.linked || !edges.contains_key(&focus) {
                    continue;
                }
                let mut seen = BTreeSet::from([focus]);
                let mut end = focus;
                while let Some(&other) = edges.get(&end) {
                    if !seen.insert(other) {
                        return None;
                    }
                    end = other;
                }
                let place = format!("{} on visible sheet {}", source.label, source.ordinal);
                let describe = |key| {
                    let point = &self.formulas[&key];
                    if point.ordinal == source.ordinal {
                        point.label.clone()
                    } else {
                        format!("{} on visible sheet {}", point.label, point.ordinal)
                    }
                };
                let other = describe(end);
                let via = match seen.len() {
                    2 => String::new(),
                    3 => format!(" through {}", describe(edges[&focus])),
                    _ => " through other formulas".into(),
                };
                let message = if incoming {
                    format!(
                        "{place} links to hidden data. Recalculating {other} can update {}{via}.",
                        source.label
                    )
                } else {
                    let effect = source.disclosure.unwrap_or("references a hidden sheet");
                    // A reference does not guarantee a change. ISNUMBER on
                    // either of two text labels can always return false.
                    format!("{place} {effect}. {other} refers to this result{via}.")
                };
                return Some((place, message));
            }
        }
        // A direct link needs no second formula to be revealing. Prefer
        // an existing dependency example when there is one.
        let mut linked = self.formulas.values().filter(|f| f.linked);
        let source = linked.next()?;
        let effect = source.disclosure?;
        if linked.next().is_some() {
            return None;
        }
        let place = format!("{} on visible sheet {}", source.label, source.ordinal);
        let message = format!("{place} {effect}.");
        Some((place, message))
    }
}
