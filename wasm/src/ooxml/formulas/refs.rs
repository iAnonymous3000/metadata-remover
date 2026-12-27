//! Inspect references only. Never run a formula or open a link. A cached value
//! can rule out a fixed result, but cannot establish one.
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Risk {
    None,
    Unknown,
    Calculated,
    Hidden,
}
use Risk::{Hidden, Unknown};

#[derive(Default)]
pub(super) struct Index {
    pub sheets: BTreeMap<String, usize>,
    pub hidden: BTreeSet<usize>,
    pub names: BTreeMap<(Option<usize>, String), String>,
    pub hidden_tables: BTreeSet<String>,
}

// Accept only actual Excel addresses when showing a location. The r attribute
// is arbitrary file input and must never become a way to echo worksheet data.
pub(super) fn cell(s: &str) -> bool {
    let col = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    column(&s[..col]) && row(&s[col..])
}

pub(super) fn column(s: &str) -> bool {
    (1..=3).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphabetic())
        && (s.len() < 3 || s.to_ascii_uppercase().as_str() <= "XFD")
}

pub(super) fn row(s: &str) -> bool {
    (1..=7).contains(&s.len())
        && !s.starts_with('0')
        && s.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<u32>().is_ok_and(|r| r <= 1_048_576)
}

fn delimiter(b: u8) -> bool {
    b.is_ascii_whitespace() || b"+-*/^&=<>%,;:!(){}[]\"'@#".contains(&b)
}

// Keep string literals, quoted sheet names and structured table selectors
// intact. A name inside a string or a column heading is not a sheet reference.
pub(super) fn tokens(mut s: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    s = s.trim_start();
    while let Some(&b) = s.as_bytes().first() {
        let bytes = s.as_bytes();
        let mut i = 1;
        match b {
            b'"' | b'\'' => loop {
                let ch = *bytes.get(i)?;
                i += 1;
                if ch == b {
                    if bytes.get(i) != Some(&b) {
                        break;
                    }
                    i += 1;
                }
            },
            b'[' => {
                let mut depth = 1;
                while depth > 0 {
                    match bytes.get(i)? {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        b'\'' => i += 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            _ if !delimiter(b) => {
                while i < bytes.len() && !delimiter(bytes[i]) {
                    i += 1;
                }
            }
            _ => {}
        }
        out.push(&s[..i]);
        s = s[i..].trim_start();
    }
    Some(out)
}

pub(super) fn uses_string_references(formula: &str) -> bool {
    if formula.len() > 32_768 || !formula.contains('(') {
        return false;
    }
    tokens(formula).is_some_and(|t| {
        t.windows(2).enumerate().any(|(i, pair)| {
            pair[1] == "("
                && (pair[0].eq_ignore_ascii_case("INDIRECT")
                    || pair[0].eq_ignore_ascii_case("_xlfn.INDIRECT")
                    || pair[0].eq_ignore_ascii_case("ADDRESS")
                    || (pair[0].eq_ignore_ascii_case("CELL")
                        && t.get(i + 2)
                            .is_some_and(|s| s.eq_ignore_ascii_case(r#""address""#))))
        })
    })
}

// FormulaCompiler marks CELL for recalculation even with manual calculation.
// Volatile references and time functions normally refresh in automatic mode.
// Use real call tokens, never text inside a quoted string or table heading.
pub(super) fn recalculated_on_load(formula: &str, manual: bool) -> bool {
    formula.len() <= 32_768
        && formula.contains('(')
        && tokens(formula).is_some_and(|t| {
            t.windows(2).any(|pair| {
                pair[1] == "("
                    && (pair[0].eq_ignore_ascii_case("CELL")
                        || (!manual
                            && ["INDIRECT", "OFFSET", "INFO", "TODAY", "NOW", "RAND"]
                                .iter()
                                .any(|name| pair[0].eq_ignore_ascii_case(name))))
            })
        })
}

pub(super) fn tab(name: &str) -> String {
    name.trim_matches('\'').replace("''", "'").to_uppercase()
}

// Small canonical integers compare identically as text and as numbers.
// In particular, avoid leading zeroes and numbers that readers might round.
pub(super) fn integer(s: &str) -> bool {
    (1..=9).contains(&s.len())
        && (s == "0" || !s.starts_with('0'))
        && s.bytes().all(|b| b.is_ascii_digit())
}

#[derive(Clone, Copy)]
enum Style {
    A1,
    R1C1,
}

impl Style {
    fn address(self, token: &str, range: bool) -> bool {
        match self {
            Self::A1 => {
                let addr = token.replace('$', "");
                cell(&addr) || (range && (column(&addr) || row(&addr)))
            }
            Self::R1C1 => {
                // Absolute row and column numbers in literal INDIRECT addresses.
                // Relative offsets and computed address styles stay unconfirmed.
                let address = token.to_ascii_uppercase();
                let Some((r, c)) = address.strip_prefix('R').and_then(|s| s.split_once('C')) else {
                    return false;
                };
                row(r) && row(c) && c.parse::<usize>().is_ok_and(|i| i <= 16_384)
            }
        }
    }
}

fn literal_matches(literal: &str, kind: &str, saved: &str) -> bool {
    match kind {
        "n" => integer(literal) && literal == saved,
        "str" => {
            saved.len() <= 255
                && !saved.contains('"')
                && !saved.chars().any(char::is_control)
                && literal.strip_prefix('"').and_then(|s| s.strip_suffix('"')) == Some(saved)
        }
        _ => false,
    }
}

// A matching constant result needs no opening advisory. Authorizing a
// hidden-sheet reference additionally requires the binding checks below.
pub(super) fn fixed_cache(formula: &str, kind: &str, saved: &str) -> bool {
    if formula.len() > 32_768 {
        return false;
    }
    if literal_matches(formula, kind, saved) {
        return !formula.contains("_x") && !formula.contains("_X");
    }
    formula
        .as_bytes()
        .get(..3)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"IF("))
        && fixed_if(formula, kind, saved).is_some()
}

enum SkippedCell<'a> {
    Local(&'a str),
    Qualified(&'a str),
}

// Only a whole scalar IF with a fixed comparison, one direct cell in the
// unused branch and a matching literal in the selected branch qualifies.
fn fixed_if<'a>(formula: &'a str, kind: &str, saved: &str) -> Option<SkippedCell<'a>> {
    use SkippedCell::{Local, Qualified};
    if formula.contains("_x") || formula.contains("_X") {
        return None;
    }
    let parts = tokens(formula)?;
    let [func, "(", a, "=", b, ",", args @ .., ")"] = parts.as_slice() else {
        return None;
    };
    if !func.eq_ignore_ascii_case("IF")
        || !integer(a)
        || !integer(b)
        || parts.iter().map(|s| s.len()).sum::<usize>() != formula.len()
    {
        return None;
    }
    let (skipped, address, literal) = match args {
        [sheet, "!", address, ",", literal] if a != b => (Qualified(sheet), *address, *literal),
        [literal, ",", sheet, "!", address] if a == b => (Qualified(sheet), *address, *literal),
        [address, ",", literal] if a != b => (Local(address), *address, *literal),
        [literal, ",", address] if a == b => (Local(address), *address, *literal),
        _ => return None,
    };
    let address = address.strip_prefix('$').unwrap_or(address);
    let col = address.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (letters, digits) = address.split_at(col);
    (column(letters)
        && row(digits.strip_prefix('$').unwrap_or(digits))
        && literal_matches(literal, kind, saved))
    .then_some(skipped)
}

// Reuse the same strict IF grammar for a saved text check. A qualified
// reference never qualifies for the single-sheet recalculation hint.
pub(super) fn fixed_local_input<'a>(formula: &'a str, saved: &str) -> Option<&'a str> {
    match fixed_if(formula, "str", saved)? {
        SkippedCell::Local(address) => Some(address),
        SkippedCell::Qualified(_) => None,
    }
}

impl Index {
    pub fn inactive_if(&self, formula: &str, kind: &str, saved: &str) -> bool {
        // Never release a hold with user-defined bindings or an unresolved tab.
        if !self.names.is_empty() || !self.hidden_tables.is_empty() {
            return false;
        }
        let Some(SkippedCell::Qualified(sheet)) = fixed_if(formula, kind, saved) else {
            return false;
        };
        self.sheets
            .get(&tab(sheet))
            .is_some_and(|i| self.hidden.contains(i))
    }

    fn crosses_hidden(&self, a: usize, b: usize) -> bool {
        self.hidden.range(a.min(b)..=a.max(b)).next().is_some()
    }

    // Calc A1 uses $'Tab name'.$A$1. A range's second endpoint can
    // inherit its sheet from the first. A dot inside a quoted tab is data.
    fn calc_endpoint<'r>(&self, part: &'r str, default: usize) -> Option<(usize, &'r str)> {
        let Some((name, target)) = part.rsplit_once('.') else {
            return Some((default, part));
        };
        let name = name.strip_prefix('$').unwrap_or(name);
        if name.contains('.') && !name.starts_with('\'') {
            return None;
        }
        Some((*self.sheets.get(&tab(name))?, target))
    }

    pub fn check(&self, formula: &str, sheet: usize, fuel: &mut usize) -> Risk {
        Scan {
            index: self,
            fuel,
            names: BTreeMap::new(),
        }
        .scan(formula, sheet, 0, Style::A1)
    }
}

struct Scan<'a, 'f> {
    index: &'a Index,
    fuel: &'f mut usize,
    // Cache resolved names for just this formula. Insert a provisional
    // Unknown first so a cycle cannot repeatedly expand itself.
    names: BTreeMap<(usize, &'a str), Risk>,
}

impl Scan<'_, '_> {
    // Only INDIRECT turns an address string into a reference. Never evaluate
    // computed addresses, even if their cached result looks harmless.
    fn indirect(&mut self, args: &[&str], sheet: usize, depth: usize) -> Risk {
        let Some(literal) = args.first().filter(|s| s.starts_with('"')) else {
            return Risk::Calculated;
        };
        let style = match &args[1..] {
            [")", ..] => Style::A1,
            ["," | ";", flag, ")", ..] if *flag == "1" || flag.eq_ignore_ascii_case("TRUE") => {
                Style::A1
            }
            ["," | ";", flag, ")", ..] if *flag == "0" || flag.eq_ignore_ascii_case("FALSE") => {
                Style::R1C1
            }
            _ => return Risk::Calculated,
        };
        let address = literal[1..literal.len() - 1].replace("\"\"", "\"");
        let risk = self.scan(&address, sheet, depth + 1, style);
        if risk == Hidden || !matches!(style, Style::A1) {
            return risk;
        }
        // Check both dialects even if one resolves to a harmless defined name.
        // A reader can ignore a workbook extension or discard it on save.
        risk.max(self.calc_indirect(&address, sheet, depth + 1))
    }

    fn calc_indirect(&mut self, address: &str, sheet: usize, depth: usize) -> Risk {
        let Some((_, target)) = address.rsplit_once('.') else {
            return Risk::None;
        };
        // Excel-qualified, external and structured references were handled above.
        if target.contains('!') || address.contains(['[', ']']) {
            return Risk::None;
        }
        let (start, end) = address
            .split_once(':')
            .map_or((address, None), |(a, b)| (a, Some(b)));
        let Some((a, first)) = self.index.calc_endpoint(start, sheet) else {
            return Unknown;
        };
        let b = if let Some(end) = end {
            let Some((b, last)) = self.index.calc_endpoint(end, a) else {
                return Unknown;
            };
            if !Style::A1.address(first, true) || !Style::A1.address(last, true) {
                return Unknown;
            }
            b
        } else if Style::A1.address(first, false) {
            a
        } else {
            // A sheet-local name on a visible tab can refer to a hidden one.
            if self
                .index
                .names
                .contains_key(&(Some(a), first.to_uppercase()))
            {
                return self.scan(first, a, depth + 1, Style::A1);
            }
            return Unknown;
        };
        if self.index.crosses_hidden(a, b) {
            Hidden
        } else {
            Risk::None
        }
    }

    fn scan(&mut self, formula: &str, sheet: usize, depth: usize, style: Style) -> Risk {
        if depth > 12 || formula.is_empty() || formula.len() > 32_768 || formula.len() > *self.fuel
        {
            return Unknown;
        }
        *self.fuel -= formula.len();
        let Some(t) = tokens(formula) else {
            return Unknown;
        };
        // LET and LAMBDA can shadow workbook names. Without evaluating the
        // binding environment, do not claim a match for an ambiguous name.
        let bindings = t.windows(2).any(|w| {
            w[1] == "("
                && matches!(
                    w[0].to_ascii_uppercase().as_str(),
                    "LET" | "LAMBDA" | "_XLFN.LET" | "_XLFN.LAMBDA"
                )
        });
        let mut result = Risk::None;
        let mut i = 0;
        while i < t.len() {
            let word = t[i];
            let prev = i.checked_sub(1).map_or("", |j| t[j]);
            i += 1;
            if word.starts_with(['"', '['])
                || prev == "#"
                || (!word.starts_with('\'') && delimiter(word.as_bytes()[0]))
            {
                continue;
            }
            let mut scope = sheet;
            let mut token = word;
            // Both 'First:Last'!A1 and First:Last!A1 include every tab
            // between the endpoints in workbook order, even hidden tabs.
            let suffix = match &t[i..] {
                ["!", target, ..] => Some((None, *target, 2)),
                [":", end, "!", target, ..] => Some((Some(*end), *target, 4)),
                ["!"] | [":", _, "!"] => return Unknown,
                _ => None,
            };
            if let Some((end, target, consumed)) = suffix {
                i += consumed;
                // An external book can have a tab with the same name.
                if prev.starts_with('[') || word.contains(['[', ']']) || target == "#" {
                    continue;
                }
                let first = tab(word);
                let (start, end) = if let Some(last) = end {
                    (first, tab(last))
                } else if let Some((a, b)) = first.split_once(':') {
                    (a.to_owned(), b.to_owned())
                } else {
                    (first.clone(), first)
                };
                let (Some(&a), Some(&b)) =
                    (self.index.sheets.get(&start), self.index.sheets.get(&end))
                else {
                    result = result.max(Unknown);
                    continue;
                };
                if style.address(target, t.get(i) == Some(&":")) {
                    if self.index.crosses_hidden(a, b) {
                        return Hidden;
                    }
                    // Calc also accepts First!A1:Last!A1. The two endpoints
                    // may be visible while an intervening sheet contributes.
                    if let [":", last, "!", addr, ..] = &t[i..] {
                        if style.address(addr, true)
                            && self
                                .index
                                .sheets
                                .get(&tab(last))
                                .is_some_and(|&c| self.index.crosses_hidden(b, c))
                        {
                            return Hidden;
                        }
                    }
                    continue;
                }
                scope = a;
                token = target;
            } else if prev.starts_with('[') || (prev == "!" && i >= 3 && t[i - 3].starts_with('['))
            {
                continue;
            }
            let name = token.to_uppercase();
            let call = t.get(i) == Some(&"(");
            if call && matches!(name.as_str(), "INDIRECT" | "_XLFN.INDIRECT") {
                result = result.max(self.indirect(&t[i + 1..], sheet, depth));
                if result == Hidden {
                    return Hidden;
                }
                continue;
            }
            if !call && self.index.hidden_tables.contains(&name) {
                return Hidden;
            }
            if self.index.names.is_empty() && suffix.is_none() {
                continue;
            }
            // localSheetId is a zero-based tab index, unrelated to sheetId.
            // A named LAMBDA can be called like a built-in function.
            let binding = self
                .index
                .names
                .get_key_value(&(Some(scope), name.clone()))
                .or_else(|| self.index.names.get_key_value(&(None, name)));
            if let Some(((_, name), expr)) = binding {
                if bindings && suffix.is_none() {
                    result = result.max(Unknown);
                    continue;
                }
                let key = (scope, name.as_str());
                let risk = match self.names.get(&key) {
                    Some(&risk) => risk,
                    None => {
                        self.names.insert(key, Unknown);
                        let risk = self.scan(expr, scope, depth + 1, Style::A1);
                        self.names.insert(key, risk);
                        risk
                    }
                };
                if risk == Hidden {
                    return Hidden;
                }
                result = result.max(risk);
            } else if suffix.is_some() {
                result = result.max(Unknown);
            }
        }
        result
    }
}
