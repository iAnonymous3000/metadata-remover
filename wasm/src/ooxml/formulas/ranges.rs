//! Common A1 parsing for chart source checks and formula explanations.
//! A rectangular reference is always two endpoints, never a list of cells.
use super::{refs, Index};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Cell {
    pub sheet: usize,
    pub row: u32,
    pub col: u16,
}

fn column_number(s: &str) -> Option<u16> {
    refs::column(s).then(|| {
        s.bytes().fold(0u16, |v, b| {
            v * 26 + u16::from(b.to_ascii_uppercase() - b'A' + 1)
        })
    })
}

fn without_dollar(s: &str) -> &str {
    s.strip_prefix('$').unwrap_or(s)
}

pub(super) fn address(sheet: usize, word: &str) -> Option<Cell> {
    if word.len() > 12 {
        return None;
    }
    let word = without_dollar(word);
    let n = word.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (letters, digits) = word.split_at(n);
    let digits = without_dollar(digits);
    if !refs::row(digits) {
        return None;
    }
    Some(Cell {
        sheet,
        col: column_number(letters)?,
        row: digits.parse().ok()?,
    })
}

pub(super) type Area = (Cell, Cell);

// Consume both endpoints with the right scope. Data!B3:B5 is entirely
// on Data, even if the current sheet also has a B5 formula. Whole rows
// and columns get two bounds just like a rectangle, never a list of cells.
pub(super) fn area(sheet: usize, first: &str, rest: &mut &[&str]) -> Option<Area> {
    let [":", last, tail @ ..] = rest else {
        let a = address(sheet, first)?;
        return Some((a, a));
    };
    let make = |row, col| Cell { sheet, row, col };
    let (a, b) = if let Some(a) = address(sheet, first) {
        (a, address(sheet, last)?)
    } else {
        let (start, end) = (without_dollar(first), without_dollar(last));
        if refs::row(start) && refs::row(end) {
            (
                make(start.parse().ok()?, 1),
                make(end.parse().ok()?, 16_384),
            )
        } else {
            (
                make(1, column_number(start)?),
                make(1_048_576, column_number(end)?),
            )
        }
    };
    *rest = tail;
    Some((
        make(a.row.min(b.row), a.col.min(b.col)),
        make(a.row.max(b.row), a.col.max(b.col)),
    ))
}

pub(super) fn named_area(index: &Index, scope: usize, token: &str) -> Option<Area> {
    if index.names.is_empty() || token.len() > 1024 {
        return None;
    }
    if !token.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '\\')) {
        return None;
    }
    let name = token.to_uppercase();
    let expr = index
        .names
        .get(&(Some(scope), name.clone()))
        .or_else(|| index.names.get(&(None, name)))?;
    // Relative names depend on an origin. Only use explicitly qualified,
    // fully absolute bindings. Other names need review.
    if expr.len() > 256 {
        return None;
    }
    let tokens = refs::tokens(expr)?;
    let [name, "!", first, rest @ ..] = tokens.as_slice() else {
        return None;
    };
    let sheet = *index.sheets.get(&refs::tab(name))?;
    let absolute = |s: &str| s.starts_with('$') && s.bytes().filter(|&c| c == b'$').count() == 2;
    if !absolute(first) || !(rest.is_empty() || matches!(rest, [":", last] if absolute(last))) {
        return None;
    }
    let mut tail = rest;
    area(sheet, first, &mut tail)
}
