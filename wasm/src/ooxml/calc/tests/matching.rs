//! Withdrawing a first-open notice requires evidence about the entire
//! workbook. Hidden-sheet approval must remain independent of this decision.
use super::*;
use crate::ooxml::CalcOnOpen::{Blank, Manual, ManualBlank, Text, Zero};

const DATA: &str = "xl/worksheets/other.xml";
const LINKS: &str = "xl/_rels/workbook.xml.rels";

fn source(formula: &str, cell: &str) -> Vec<u8> {
    replace(
        &example(formula, "Microsoft Excel", ""),
        DATA,
        r#"<c r="A1"><v>417</v></c>"#,
        cell,
    )
}

fn label(data: &[u8], saved: &str) -> Vec<u8> {
    let b = replace(data, SHEET, r#"<c r="B4">"#, r#"<c r="B4" t="str">"#);
    replace(&b, SHEET, "<v>0</v>", &format!("<v>{saved}</v>"))
}

fn attach(data: &[u8], name: &str, xml: &str) -> Vec<u8> {
    let rel = format!(
        r#"<Relationship Id="new" Type="{RID}/{name}" Target="{name}.xml"/></Relationships>"#
    );
    let linked = replace(data, LINKS, "</Relationships>", &rel);
    let changed = [(format!("xl/{name}.xml"), xml.as_bytes().to_vec())].into();
    crate::ooxml::build_zip(
        &parse_archive(&linked).unwrap(),
        &Default::default(),
        &changed,
    )
    .unwrap()
}

#[test]
fn matching_hidden_input_preserves_hold_and_package_contents() {
    let data = source("Data!$A$1", r#"<c r="A1"><v>0</v></c>"#);
    for settings in ["", r#"<calcPr calcMode="manual"/>"#] {
        let input = replace(
            &data,
            BOOK,
            "</workbook>",
            &format!("{settings}</workbook>"),
        );
        assert_eq!(calc_on_open(&input), None);
        let stale = replace(&input, DATA, "<v>0</v>", "<v>5</v>");
        assert_eq!(
            calc_on_open(&stale),
            Some(if settings.is_empty() { Zero } else { Manual })
        );
        assert!(remove_metadata(&input, "").is_err());
        let copy = remove_metadata(&input, crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK).unwrap();
        assert!(remove_metadata(&copy, "").is_err());
        for part_name in [SHEET, DATA, BOOK] {
            assert_eq!(part(&input, part_name), part(&copy, part_name));
        }
        assert!(!parse_archive(&copy).unwrap().has_entry(APP));
    }
}

#[test]
fn zero_requires_the_right_type_and_an_explicit_source() {
    for cell in [
        "",
        r#"<c r="A1"><v/></c>"#,
        r#"<c r="A1" t="inlineStr"><is><t>0</t></is></c>"#,
        r#"<c r="A1" t="b"><v>0</v></c>"#,
        r#"<c r="A1" t="e"><v>#N/A</v></c>"#,
        r#"<c r="A1"><f>1+2</f><v>0</v></c>"#,
        r#"<c r="A1"><v>0</v><v>1</v></c>"#,
        r#"<c r="A1"><v>1</v></c><c r="A1"><v>0</v></c>"#,
        r#"<c r="A2"><v>0</v></c>"#,
        r#"<c r="A1"><v>0.00001</v></c>"#,
    ] {
        assert_eq!(calc_on_open(&source("Data!A1", cell)), Some(Zero), "{cell}");
    }
    let data = source("Data!A1", r#"<c r="A1"><v>0</v></c>"#);
    assert_eq!(calc_on_open(&label(&data, "0")), Some(Text));
    let manual = replace(
        &data,
        BOOK,
        "</workbook>",
        r#"<calcPr calcMode="manual"/></workbook>"#,
    );
    assert_eq!(
        calc_on_open(&replace(&manual, SHEET, "<v>0</v>", "")),
        Some(Manual)
    );
}

#[test]
fn exact_plain_text_needs_the_correct_string_table_binding() {
    let input = label(
        &source("Data!A1", r#"<c r="A1" t="s"><v>1</v></c>"#),
        "Ready 42",
    );
    let strings = format!(
        r#"<sst xmlns="{XL}"><si><t>Different</t></si><si><t xml:space="preserve">Ready 42</t></si></sst>"#
    );
    let data = attach(&input, "sharedStrings", &strings);
    assert_eq!(calc_on_open(&data), None);
    for (path, from, to) in [
        (DATA, "<v>1</v>", "<v>0</v>"),
        (DATA, "<v>1</v>", "<v>2</v>"),
        (SHEET, "Ready 42", "READY 42"),
        (LINKS, "sharedStrings.xml", "other.xml"),
        ("xl/sharedStrings.xml", "Ready 42", "Ready 43"),
        (
            "xl/sharedStrings.xml",
            "Ready 42",
            "Ready 42</t><r><t> extra</t></r><t>",
        ),
    ] {
        assert_eq!(
            calc_on_open(&replace(&data, path, from, to)),
            Some(Text),
            "{to}"
        );
    }
}

#[test]
fn one_matching_cell_cannot_silence_another_formula() {
    let data = source("Data!A1", r#"<c r="A1"><v>0</v></c>"#);
    let second = |cell: &str| replace(&data, SHEET, "</row>", &format!("{cell}</row>"));
    assert_eq!(
        calc_on_open(&second(r#"<c r="C4"><f>1-1</f><v>0</v></c>"#)),
        None
    );
    for expr in [
        "B4+2",
        "1-2",
        "ISNUMBER(B4)",
        "Data!B2",
        "SUM(A1:B2)",
        "Data!A1+1",
    ] {
        let b = second(&format!(r#"<c r="C4"><f>{expr}</f><v>0</v></c>"#));
        assert_eq!(calc_on_open(&b), Some(Zero), "{expr}");
    }
    let text = second(r#"<c r="C4" t="str"><f>Data!A1</f><v>0</v></c>"#);
    assert_eq!(calc_on_open(&text), Some(Text));
}

#[test]
fn check_only_exact_integer_and_nonempty_literal_identities() {
    let input = |f: &str, v: &str| source(f, &format!(r#"<c r="A1"><v>{v}</v></c>"#));
    for (f, v) in [
        ("Data!A1-47", "47"),
        ("SUM(Data!A1)", "0"),
        ("IF(Data!A1=2,Data!A1,0)", "47"),
    ] {
        assert_eq!(calc_on_open(&input(f, v)), None, "{f}");
        assert_eq!(calc_on_open(&input(f, "2")), Some(Zero), "{f}");
    }
    let populated = r#"IF(Data!A1="","","OK")"#;
    assert_eq!(calc_on_open(&label(&input(populated, "7"), "OK")), None);
    assert_eq!(
        calc_on_open(&label(&input(populated, "7"), "stale")),
        Some(Text)
    );
    assert_eq!(
        calc_on_open(&label(&source(populated, r#"<c r="A1"/>"#), "OK")),
        Some(Text)
    );
    for fx in [
        "Data!A1-047",
        "data!A1-47",
        "Data!A1-47+2",
        "Data!A1-47.0",
        "IF(Data!A1=2,B4,0)",
    ] {
        assert_eq!(calc_on_open(&input(fx, "47")), Some(Zero), "{fx}");
    }
    assert_eq!(
        calc_on_open(&input("Data!A1-1000000000", "1000000000")),
        Some(Zero)
    );
}

#[test]
fn inherited_formats_can_change_a_zero_to_a_date_or_percentage() {
    let style = format!(
        r#"<styleSheet xmlns="{XL}">
        <cellStyleXfs count="2"><xf numFmtId="0"/><xf numFmtId="14"/></cellStyleXfs>
        <cellXfs count="3"><xf numFmtId="0" xfId="0"/>
            <xf numFmtId="10" xfId="0"/><xf numFmtId="0" xfId="1"/></cellXfs>
        </styleSheet>"#
    );
    let data = attach(
        &source("Data!A1", r#"<c r="A1"><v>0</v></c>"#),
        "styles",
        &style,
    );
    assert_eq!(calc_on_open(&data), None, "unused styles");
    for (path, from, to) in [
        (DATA, r#"<c r="A1">"#, r#"<c r="A1" s="1">"#),
        (DATA, r#"<c r="A1">"#, r#"<c r="A1" s="2">"#),
        (
            DATA,
            r#"<row r="1">"#,
            r#"<row r="1" s="2" customFormat="1">"#,
        ),
        (
            DATA,
            "<sheetData>",
            r#"<cols><col min="1" max="1" style="1"/></cols><sheetData>"#,
        ),
        (SHEET, r#"<c r="B4">"#, r#"<c r="B4" s="3">"#),
        (LINKS, "styles.xml", "other.xml"),
    ] {
        assert_eq!(
            calc_on_open(&replace(&data, path, from, to)),
            Some(Zero),
            "{to}"
        );
    }
}

#[test]
fn uncertain_layouts_do_not_suppress_a_notice() {
    let data = source("Data!A1", r#"<c r="A1"><v>0</v></c>"#);
    // Shared numbers in automatic mode already recalculate on import.
    // Exercise the manual and text cases where the existing scan does warn.
    let shared = replace(&data, SHEET, "<f>", r#"<f t="shared" si="3" ref="B4:B8">"#);
    assert_eq!(calc_on_open(&shared), None);
    let manual = replace(
        &shared,
        BOOK,
        "</workbook>",
        r#"<calcPr calcMode="manual"/></workbook>"#,
    );
    assert_eq!(calc_on_open(&manual), Some(Manual));
    assert_eq!(calc_on_open(&label(&shared, "0")), Some(Text));
    for (path, from, to) in [
        (BOOK, r#"name="Summary""#, r#"name="DATA""#),
        (
            BOOK,
            "</workbook>",
            r#"<definedNames><definedName name="Test">Data!A1</definedName></definedNames></workbook>"#,
        ),
        (
            BOOK,
            "</workbook>",
            r#"<calcPr fullPrecision="0"/></workbook>"#,
        ),
        (
            BOOK,
            "</workbook>",
            r#"<calcPr refMode="R1C1"/></workbook>"#,
        ),
        (BOOK, "</workbook>", r#"<calcPr iterate="1"/></workbook>"#),
        (DATA, "r=\"A1\"", "r=\"A1\" cm=\"1\""),
        (
            DATA,
            "</sheetData>",
            r#"</sheetData><mergeCells><mergeCell ref="A1:C1"/></mergeCells>"#,
        ),
        (
            DATA,
            "</worksheet>",
            r#"<tableParts count="1"/></worksheet>"#,
        ),
        (DATA, "</worksheet>", "<sheetData/></worksheet>"),
        (
            DATA,
            "</sheetData>",
            r#"<row r="1"><c r="A1"><v>3</v></c></row></sheetData>"#,
        ),
    ] {
        assert_eq!(
            calc_on_open(&replace(&data, path, from, to)),
            Some(Zero),
            "{to}"
        );
    }
}

#[test]
fn an_explicit_empty_sum_is_distinct_from_a_direct_blank_reference() {
    let blank = r#"<c r="A1"/>"#;
    assert_eq!(calc_on_open(&source("Data!A1", blank)), Some(Blank));
    assert_eq!(calc_on_open(&source("SUM(Data!A1)", blank)), None);
    for expression in [
        "SUM(Data!A1:A1)",
        "SUM(Data!A1,5)",
        "SUM(Data!A1)+1",
        "SUM(Data!A1 )",
    ] {
        assert_eq!(
            calc_on_open(&source(expression, blank)),
            Some(Zero),
            "{expression}"
        );
    }
}

#[test]
fn a_blank_notice_needs_a_saved_zero_and_never_changes_the_workbook() {
    for reference in ["Data!A1", "'Data'!$A$1", "Data!A$1", "Data!$A1"] {
        let auto = source(reference, r#"<c r="A1"></c>"#);
        let manual = replace(
            &auto,
            BOOK,
            "</workbook>",
            r#"<calcPr calcMode="manual"/></workbook>"#,
        );
        for (input, expected) in [(&auto, Blank), (&manual, ManualBlank)] {
            assert_eq!(calc_on_open(input), Some(expected));
            assert!(remove_metadata(input, "").is_err());
            let output = remove_metadata(input, crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK).unwrap();
            for name in [BOOK, SHEET, DATA] {
                assert_eq!(part(input, name), part(&output, name));
            }
            assert!(!parse_archive(&output).unwrap().has_entry(APP));
            assert_eq!(calc_on_open(&output), None);
            assert!(remove_metadata(&output, "").is_err());
        }
        // A manual placeholder isn't evidence of a stored numeric zero.
        assert_eq!(
            calc_on_open(&replace(&manual, SHEET, "<v>0</v>", "")),
            Some(Manual)
        );
        assert_eq!(calc_on_open(&label(&auto, "0")), Some(Text));
        assert_eq!(
            calc_on_open(&replace(&auto, SHEET, "<v>0</v>", "<v>7</v>")),
            None
        );
    }
}

#[test]
fn a_blank_does_not_replace_an_unrelated_warning() {
    let data = source("Data!A1", r#"<c r="A1"/>"#);
    let peer = |expr: &str| {
        replace(
            &data,
            SHEET,
            "</row>",
            &format!(r#"<c r="C4"><f>{expr}</f><v>0</v></c></row>"#),
        )
    };
    assert_eq!(calc_on_open(&peer("1-1")), Some(Blank));
    assert_eq!(calc_on_open(&peer("Data!$A$1")), Some(Blank));
    assert_eq!(calc_on_open(&peer("2-1")), Some(Zero));
    assert_eq!(calc_on_open(&peer("ISNUMBER(B4)")), Some(Zero));
    let hidden = replace(&data, SHEET, "Data!A1", "1-1");
    let hidden = replace(
        &hidden,
        DATA,
        "</row>",
        r#"<c r="B1"><f>A1</f><v>0</v></c></row>"#,
    );
    assert_eq!(calc_on_open(&hidden), Some(Zero));
}

#[test]
fn a_local_blank_can_select_a_hidden_value_through_isnumber() {
    let base = example("C4", "Microsoft Excel", "");
    for cell in ["", r#"<c r="C4"/>"#] {
        let local = replace(&base, SHEET, "</row>", &format!("{cell}</row>"));
        assert!(remove_metadata(&local, "").is_ok());

        // Only the second formula refers to the hidden sheet. Its saved
        // zero says nothing about the branch selected on recalculation.
        let input = replace(
            &local,
            SHEET,
            "</row>",
            r#"<c r="D4"><f>IF(ISNUMBER(B4),0,Data!A1)</f><v>0</v></c></row>"#,
        );
        assert_eq!(calc_on_open(&input), Some(Zero));
        assert!(remove_metadata(&input, "").is_err());
        let copy = remove_metadata(&input, crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK).unwrap();
        assert!(remove_metadata(&copy, "").is_err());
        for name in [BOOK, SHEET, DATA] {
            assert_eq!(part(&input, name), part(&copy, name));
        }
    }
}

#[test]
fn manual_boolean_and_error_cells_can_change_without_any_explicit_formula() {
    let plain = source("Data!A1", r#"<c r="A1"><v>0</v></c>"#);
    let formula = r#"<c r="B4"><f>Data!A1</f><v>0</v></c>"#;
    for (kind, saved) in [
        ("b", "1"),
        ("b", "0"),
        ("b", "true"),
        ("e", "#N/A"),
        ("e", "#REF!"),
    ] {
        let literal = format!(r#"<c r="C4" t="{kind}"><v>{saved}</v></c>"#);
        let manual = |b: &[u8]| {
            replace(
                b,
                BOOK,
                "</workbook>",
                r#"<calcPr calcMode="manual"/></workbook>"#,
            )
        };
        let input = replace(&plain, SHEET, formula, &literal);
        assert_eq!(calc_on_open(&input), None);
        assert_eq!(calc_on_open(&manual(&input)), Some(Manual));
        let with_neighbor = replace(&plain, SHEET, "</row>", &format!("{literal}</row>"));
        assert_eq!(calc_on_open(&manual(&with_neighbor)), Some(Manual));
        let hidden = replace(
            &manual(&input),
            BOOK,
            r#"name="Summary""#,
            r#"name="Summary" state="hidden""#,
        );
        let hidden = replace(&hidden, BOOK, "veryHidden", "visible");
        assert_eq!(calc_on_open(&hidden), None);
        // Calc's decision to hard-recalculate uses all sheets.
        let nonzero = replace(&manual(&input), DATA, "<v>0</v>", "<f>1+1</f><v>2</v>");
        assert_eq!(calc_on_open(&nonzero), None);
    }
}

#[test]
fn a_matching_if_does_not_cover_the_boolean_it_tests() {
    let input = label(
        &source(r#"IF(B2="","","Safe")"#, r#"<c r="A1"><v>0</v></c>"#),
        "Safe",
    );
    let manual = replace(
        &input,
        BOOK,
        "</workbook>",
        r#"<calcPr calcMode="manual"/></workbook>"#,
    );
    for b in ["0", "1"] {
        let before = format!(r#"<sheetData><row r="2"><c r="B2" t="b"><v>{b}</v></c></row>"#);
        let data = replace(&manual, SHEET, "<sheetData>", &before);
        assert_eq!(calc_on_open(&data), Some(Manual));
        let ordinary = replace(&data, SHEET, r#"t="b""#, r#"t="n""#);
        // With a numeric input the text cache itself still matters if
        // recalculation is declined. Automatic calculation can verify it.
        assert_eq!(calc_on_open(&ordinary), Some(Manual));
        let automatic = replace(&ordinary, BOOK, "manual", "auto");
        assert_eq!(calc_on_open(&automatic), None);
    }
}

#[test]
fn ambiguous_sheet_settings_keep_the_advisory() {
    let data = source("Data!A1", r#"<c r="A1"><v>0</v></c>"#);
    for (from, to) in [
        (r#"sheetId="3""#, r#"sheetId="7""#),
        (r#"name="Data""#, r#"name="summary""#),
        ("veryHidden", "unsupported"),
        ("</workbook>", "<calcPr/><calcPr/></workbook>"),
        ("</workbook>", r#"<calcPr refMode="R1C1"/></workbook>"#),
        ("</workbook>", r#"<calcPr iterate="true"/></workbook>"#),
    ] {
        assert_eq!(
            calc_on_open(&replace(&data, BOOK, from, to)),
            Some(Zero),
            "{to}"
        );
    }
}

#[test]
fn large_workbooks_retain_existing_notices() {
    let input = source("Data!A1", r#"<c r="A1"><v>0</v></c>"#);
    assert_eq!(calc_on_open(&input), None);
    let xml = " ".repeat(1024 * 1024);
    let padded = replace(&input, DATA, "</worksheet>", &format!("{xml}</worksheet>"));
    assert_eq!(calc_on_open(&padded), Some(Zero));

    // A large plain tab with no <f> used to be skipped entirely. An
    // optional search for manual Boolean cells can hit the XML node limit.
    let manual = example(
        "Data!A1",
        "Microsoft Excel",
        r#"<calcPr calcMode="manual"/>"#,
    );
    let visible = replace(&manual, BOOK, "veryHidden", "visible");
    let mut rows = String::new();
    for n in 2..=26_000 {
        use std::fmt::Write;
        write!(rows, r#"<row r="{n}"><c r="A{n}"><v>1</v></c></row>"#).unwrap();
    }
    let data = replace(
        &visible,
        DATA,
        "</sheetData>",
        &format!("{rows}</sheetData>"),
    );
    assert!(parse(&part(&data, DATA)).is_err());
    assert_eq!(calc_on_open(&data), Some(Manual));
}

#[test]
fn declining_recalculation_can_leave_manual_text_at_zero() {
    for expression in [
        r#""Safe""#,
        r#"IF(2=2,"Safe",A1)"#,
        r#"IF(Data!A1="","","Safe")"#,
    ] {
        let input = label(&source(expression, r#"<c r="A1"><v>9</v></c>"#), "Safe");
        assert_eq!(calc_on_open(&input), None, "{expression}");
        let manual = replace(
            &input,
            BOOK,
            "</workbook>",
            r#"<calcPr calcMode="manual"/></workbook>"#,
        );
        assert_eq!(calc_on_open(&manual), Some(Manual), "{expression}");
    }
}

fn single_manual_text(f: &str, value: &str) -> Vec<u8> {
    let input = label(
        &example(f, "Microsoft Excel", r#"<calcPr calcMode="manual"/>"#),
        value,
    );
    let one = replace(
        &input,
        BOOK,
        r#"<sheet name="Data" state="veryHidden" sheetId="3" r:id="h"/>"#,
        "",
    );
    let one = replace(
        &one,
        LINKS,
        &format!(r#"<Relationship Id="h" Type="{RID}/worksheet" Target="worksheets/other.xml"/>"#),
        "",
    );
    let one = replace(
        &one,
        SHEET,
        "<sheetData>",
        r#"<sheetData><row r="1"><c r="B1"><v>12</v></c></row>
        <row r="2"><c r="B2" t="inlineStr"><is><t>Visible text</t></is></c></row>"#,
    );
    crate::ooxml::build_zip(
        &parse_archive(&one).unwrap(),
        &std::collections::BTreeSet::from([DATA.to_string()]),
        &Default::default(),
    )
    .unwrap()
}

fn text_cell(data: &[u8]) -> Option<String> {
    opening_advice(data)
        .and_then(|a| a.formulas)
        .and_then(|advice| advice.text_cell)
}

#[test]
fn manual_text_hint_is_local_and_does_not_rewrite_the_result() {
    for (formula, saved) in [
        ("B2", "Visible text"),
        ("$B$2", "Visible text"),
        (r#"IF(2=2,"STABLE",$B$1)"#, "STABLE"),
        (r#"IF(3=2,B1,"STABLE")"#, "STABLE"),
        (r#""Stable 1""#, "Stable 1"),
    ] {
        let input = single_manual_text(formula, saved);
        assert_eq!(calc_on_open(&input), Some(Manual));
        assert_eq!(text_cell(&input).as_deref(), Some("B4"), "{formula}");
        let clean = remove_metadata(&input, "").unwrap();
        assert_eq!(text_cell(&clean), None);
        assert_eq!(calc_on_open(&clean), None);
        for name in [BOOK, SHEET] {
            assert_eq!(part(&clean, name), part(&input, name));
        }
        assert!(!parse_archive(&clean).unwrap().has_entry(APP));
        let relocated = replace(&input, SHEET, r#"r="B4""#, r#"r="XFD4""#);
        assert_eq!(text_cell(&relocated).as_deref(), Some("XFD4"));
    }
}

#[test]
fn targeted_recalculation_requires_one_unambiguous_match() {
    for (formula, saved) in [
        ("B2", "Visible Text"),
        ("B2", "OLDER"),
        ("B1", "12"),
        ("B4", "Circular"),
        ("Summary!B2", "Visible text"),
        (r#"IF(2=3,"STABLE",$B$1)"#, "STABLE"),
        (r#"IF(2=2,"STABLE",B4)"#, "STABLE"),
        (r#"IF(2=2,"STABLE",B9)"#, "STABLE"),
        (r#"IF(B1=12,"STABLE",B1)"#, "STABLE"),
        (r#""0""#, "0"),
    ] {
        let input = single_manual_text(formula, saved);
        assert_eq!(calc_on_open(&input), Some(Manual));
        assert_eq!(text_cell(&input), None, "{formula}");
    }
    let input = single_manual_text("B2", "Visible text");
    for view in [
        r#"<bookViews><workbookView visibility="hidden"/></bookViews>"#,
        r#"<bookViews><workbookView minimized="true"/></bookViews>"#,
        r#"<workbookProtection lockStructure="1"/>"#,
    ] {
        let variant = replace(&input, BOOK, "<sheets>", &format!("{view}<sheets>"));
        assert_eq!(calc_on_open(&variant), Some(Manual));
        assert_eq!(text_cell(&variant), None);
    }
    let second = r#"<c r="C4"><f>IF(ISTEXT(B4),91,0)</f><v>0</v></c></row></sheetData>"#;
    for (before, after) in [
        ("</row></sheetData>", second),
        ("<f>B2</f>", r#"<f t="shared" si="1">B2</f>"#),
        (r#"<row r="2">"#, r#"<row r="2" hidden="1">"#),
        (r#"<row r="4">"#, r#"<row r="4" ht="0">"#),
        (r#"<row r="2">"#, r#"<row r="2" collapsed="1">"#),
        (r#"<row r="4">"#, r#"<row r="4" hidden="unknown">"#),
        (
            "<sheetData>",
            r#"<sheetViews><sheetView workbookViewId="0" showZeros="0"/></sheetViews><sheetData>"#,
        ),
        (
            "<sheetData>",
            r#"<cols><col min="2" max="2" hidden="true"/></cols><sheetData>"#,
        ),
        (
            "<sheetData>",
            r#"<sheetViews><sheetView workbookViewId="0" showFormulas="1"/></sheetViews><sheetData>"#,
        ),
        (r#"r="B4""#, r#"r="B3""#),
        (r#"r="B4""#, r#"r="XFE4""#),
        (r#"r="B4""#, r#"r="Private text""#),
        ("<v>Visible text</v>", ""),
    ] {
        let example = replace(&input, SHEET, before, after);
        assert_eq!(calc_on_open(&example), Some(Manual));
        assert_eq!(text_cell(&example), None, "{after}");
    }
    let hidden = label(
        &example(
            r#"IF(2=2,"STABLE",B1)"#,
            "Microsoft Excel",
            r#"<calcPr calcMode="manual"/>"#,
        ),
        "STABLE",
    );
    assert_eq!(text_cell(&hidden), None);
    assert_eq!(text_cell(&replace(&input, BOOK, "manual", "auto")), None);
}
