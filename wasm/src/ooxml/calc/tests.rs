use super::*;
use crate::ooxml::CalcLayout::{Incomplete, RowHeights};
use crate::ooxml::{content_options, parse_archive, remove_metadata, tests::stored_zip};

mod matching;

fn calc_on_open(data: &[u8]) -> Option<crate::ooxml::CalcOnOpen> {
    opening_advice(data)
        .and_then(|a| a.formulas)
        .map(|advice| advice.kind)
}

const SHEET: &str = "xl/worksheets/visible.xml";
const CALL: &str = r#"INDIRECT("Summary.A1")"#;
const SETTING: &str = r#"<ext xmlns:loext="http://schemas.libreoffice.org/" uri="{7626C862-2A13-11E5-B345-FEFF819CDC9F}"><loext:extCalcPr stringRefSyntax="ExcelA1"/></ext>"#;

fn example(formula: &str, application: &str, tail: &str) -> Vec<u8> {
    let types = format!(
        r#"<Types xmlns="{TYPES}"><Override PartName="/{BOOK}" ContentType="{XLSX}"/></Types>"#
    );
    let links = format!(
        r#"<Relationships xmlns="{REL}">
        <Relationship Id="b" Type="{RID}/officeDocument" Target="{BOOK}"/>
        <Relationship Id="p" Type="{RID}/extended-properties" Target="{APP}"/>
        </Relationships>"#
    );
    let props = format!(
        r#"<Properties xmlns="{PROPS}"><Application>{application}</Application><AppVersion>16.0400</AppVersion><Company>Sample Firm</Company></Properties>"#
    );
    let book = format!(
        r#"<workbook xmlns="{XL}" xmlns:r="{RID}"><sheets>
        <sheet name="Summary" sheetId="7" r:id="v"/>
        <sheet name="Data" state="veryHidden" sheetId="3" r:id="h"/></sheets>
        {tail}</workbook>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="{REL}">
        <Relationship Id="v" Type="{RID}/worksheet" Target="worksheets/visible.xml"/>
        <Relationship Id="h" Type="{RID}/worksheet" Target="worksheets/other.xml"/>
        </Relationships>"#
    );
    let cells = format!(
        r#"<worksheet xmlns="{XL}"><sheetData><row r="4"><c r="B4"><f>{formula}</f><v>0</v></c></row></sheetData></worksheet>"#
    );
    let hidden = format!(
        r#"<worksheet xmlns="{XL}"><sheetData><row r="1"><c r="A1"><v>417</v></c></row></sheetData></worksheet>"#
    );
    stored_zip(&[
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", links.as_bytes()),
        (APP, props.as_bytes()),
        (
            "docProps/core.xml",
            b"<coreProperties><creator>Sample Author</creator></coreProperties>",
        ),
        (BOOK, book.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        (SHEET, cells.as_bytes()),
        ("xl/worksheets/other.xml", hidden.as_bytes()),
    ])
}

fn part(data: &[u8], path: &str) -> String {
    parse_archive(data)
        .unwrap()
        .read_xml(path)
        .unwrap()
        .unwrap()
}

fn replace(data: &[u8], path: &str, from: &str, to: &str) -> Vec<u8> {
    let xml = part(data, path);
    assert_eq!(xml.matches(from).count(), 1);
    let changed = [(path.to_owned(), xml.replace(from, to).into_bytes())].into();
    crate::ooxml::build_zip(&parse_archive(data).unwrap(), &Default::default(), &changed).unwrap()
}

#[test]
fn opening_advisory_is_independent_of_hidden_sheet_approval() {
    use crate::ooxml::CalcOnOpen::Zero;
    for app in [
        "Microsoft Excel",
        "libreoffice/26",
        "MiCroSoft Excel / Private writer",
    ] {
        let input = example("Data!A1", app, "");
        assert_eq!(calc_on_open(&input), Some(Zero));
        assert!(remove_metadata(&input, "").is_err());
        let copy = remove_metadata(&input, crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK).unwrap();
        assert_eq!(calc_on_open(&copy), None);
        assert!(remove_metadata(&copy, "").is_err());
        assert_eq!(part(&input, SHEET), part(&copy, SHEET));
        assert_eq!(part(&input, BOOK), part(&copy, BOOK));
        let visible = replace(&input, BOOK, r#" state="veryHidden""#, "");
        assert_eq!(calc_on_open(&visible), Some(Zero));
        assert!(remove_metadata(&visible, "").is_ok());
    }
}

#[test]
fn counts_only_numeric_formula_values_across_the_workbook() {
    use crate::ooxml::CalcOnOpen::{Text, Zero};
    let input = example("A1+3", "Microsoft Excel", "");
    let other = "xl/worksheets/other.xml";
    for value in ["0", "-0.0", "0E+3", "&#48;"] {
        let zero = replace(&input, SHEET, "<v>0</v>", &format!("<v>{value}</v>"));
        assert_eq!(calc_on_open(&zero), Some(Zero));
    }
    for result in [
        "<v>417</v>",
        "<f>1-1</f><v>0</v>",
        r#"<f t="array" ref="A1">1+1</f><v>2</v>"#,
    ] {
        assert_eq!(
            calc_on_open(&replace(&input, other, "<v>417</v>", result)),
            Some(Zero)
        );
    }
    for result in [
        "<f>1-3</f><v>-2</v>",
        r#"<f t="shared" ref="A1" si="0">1+1</f><v>2</v>"#,
    ] {
        let mixed = replace(&input, other, "<v>417</v>", result);
        assert_eq!(calc_on_open(&mixed), None);
        let text = replace(&mixed, SHEET, r#"<c r="B4">"#, r#"<c r="B4" t="str">"#);
        assert_eq!(calc_on_open(&text), Some(Text));
    }
    for value in ["", "<v>15</v>", "<v>not a number</v>"] {
        assert_eq!(
            calc_on_open(&replace(&input, SHEET, "<v>0</v>", value)),
            None
        );
    }
}

#[test]
fn covers_manual_files_without_a_saved_result_and_skips_fixed_results() {
    use crate::ooxml::CalcOnOpen::{Manual, Zero};
    let manual = r#"<calcPr calcMode="manual"/>"#;
    let empty = replace(
        &example("A1+3", "Microsoft Excel", manual),
        SHEET,
        "<v>0</v>",
        "",
    );
    assert_eq!(calc_on_open(&empty), Some(Manual));
    for f in [CALL, "OFFSET(A1,0,1)", "TODAY()"] {
        assert_eq!(calc_on_open(&example(f, "Microsoft Excel", "")), None);
        assert_eq!(
            calc_on_open(&example(f, "Microsoft Excel", manual)),
            Some(Manual)
        );
    }
    for f in [
        "0",
        "IF(1=2,Data!A1,0)",
        "IF(1=1,0,$A$1)",
        r#"CELL("address",A1)"#,
    ] {
        assert_eq!(calc_on_open(&example(f, "Microsoft Excel", manual)), None);
    }
    for f in [
        "IF(1=2,Data!A1,1)",
        "IF(A1=2,0,B1)",
        r#""INDIRECT(""A1"")""#,
        r#""CELL(""type"",A1)""#,
    ] {
        assert_eq!(calc_on_open(&example(f, "Microsoft Excel", "")), Some(Zero));
    }
}

#[test]
fn shared_followers_can_have_their_own_first_open_risk() {
    use crate::ooxml::CalcOnOpen::{Manual, Text};
    let shared = |settings, result: &str| {
        replace(
            &example("B1+3", "Microsoft Excel", settings),
            SHEET,
            r#"<c r="B4"><f>B1+3</f><v>0</v></c></row>"#,
            &format!(
                r#"<c r="B4"><f t="shared" ref="B4:B5" si="7">B1+3</f></c></row>
                <row r="5">{result}</row>"#
            ),
        )
    };
    let manual = r#"<calcPr calcMode="manual"/>"#;
    for follower in [
        r#"<c r="B5"><f t="shared" si="7"/></c>"#,
        r#"<c r="B5"><f t="shared" si="7"/><v>0</v></c>"#,
    ] {
        assert_eq!(calc_on_open(&shared(manual, follower)), Some(Manual));
        assert_eq!(calc_on_open(&shared("", follower)), None);
    }
    let label = r#"<c r="B5" t="str"><f t="shared" si="7"/><v>Public</v></c>"#;
    assert_eq!(calc_on_open(&shared("", label)), Some(Text));
    assert_eq!(calc_on_open(&shared(manual, label)), Some(Manual));
}

#[test]
fn only_bound_workbook_properties_and_visible_results_can_trigger_an_advisory() {
    for app in [
        "",
        " Microsoft Excel",
        "Excel",
        "Other",
        "Microsoft</Application><Application>Excel",
    ] {
        assert_eq!(calc_on_open(&example("A1+3", app, "")), None);
    }
    let input = example("A1+3", "Microsoft Excel", "");
    assert_eq!(
        calc_on_open(&replace(&input, "_rels/.rels", APP, "docProps/other.xml")),
        None
    );
    let no_formula = replace(&input, SHEET, "<f>A1+3</f>", "");
    let hidden = replace(
        &no_formula,
        "xl/worksheets/other.xml",
        "<v>417</v>",
        "<f>1+1</f><v>0</v>",
    );
    assert_eq!(calc_on_open(&hidden), None);
}

#[test]
fn preserves_the_four_visible_indirect_cases_with_one_fixed_setting() {
    let tail = r#"<definedNames><definedName name="Local" localSheetId="0">Summary!$A$1</definedName></definedNames><calcPr calcId="124519" fullCalcOnLoad="1"/>"#;
    for expression in [
        CALL,
        r#"INDIRECT("Summary.Local")"#,
        r#"SUM(INDIRECT("Summary.B5:B5"))"#,
        r#"SUM(INDIRECT("Summary.B5"))"#,
    ] {
        let input = example(expression, "Microsoft Excel", tail);
        let copy = remove_metadata(&input, "").unwrap();
        let expected = part(&input, BOOK).replace(
            "</workbook>",
            &format!("<extLst>{SETTING}</extLst></workbook>"),
        );
        assert_eq!(part(&copy, BOOK), expected);
        for path in [
            SHEET,
            "xl/worksheets/other.xml",
            "xl/_rels/workbook.xml.rels",
        ] {
            assert_eq!(part(&copy, path), part(&input, path));
        }
        assert!(!part(&copy, "_rels/.rels").contains("extended-properties"));
        let archive = parse_archive(&copy).unwrap();
        assert!(!archive
            .entries
            .iter()
            .any(|e| e.name.starts_with("docProps/")));
        let other = example(expression, "mICROSOFT Excel Compatible / Writer 765", tail);
        assert_eq!(copy, remove_metadata(&other, "").unwrap());
        assert_eq!(copy, remove_metadata(&copy, "").unwrap());
    }
}

#[test]
fn approval_and_deletion_stay_independent_of_the_reader_setting() {
    for expression in [r#"INDIRECT("Data.A1")"#, "INDIRECT(A1)"] {
        let input = example(
            expression,
            "Microsoft Excel",
            r#"<calcPr calcMode="manual"/>"#,
        );
        let approved = crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK;
        assert!(remove_metadata(&input, "").is_err());
        let copy = remove_metadata(&input, approved).unwrap();
        assert!(part(&copy, BOOK).contains(SETTING));
        assert!(part(&copy, BOOK).contains(r#"<calcPr calcMode="manual"/>"#));
        assert!(remove_metadata(&copy, "").is_err());
        let before = content_options(&input);
        assert!(before[0].blocked.is_some());
        assert_eq!(before[0].blocked, content_options(&copy)[0].blocked);
        assert_eq!(copy, remove_metadata(&copy, approved).unwrap());
    }
}

#[test]
fn leaves_other_producers_literals_and_explicit_or_ambiguous_settings_alone() {
    let unchanged = |formula, app, tail| {
        let input = example(formula, app, tail);
        let copy = remove_metadata(&input, "").unwrap();
        assert_eq!(
            part(&copy, BOOK),
            part(&input, BOOK),
            "{formula}, {app}, {tail}"
        );
        assert!(!parse_archive(&copy).unwrap().has_entry(APP));
    };
    for app in [
        "",
        "LibreOffice",
        "Other Microsoft Excel",
        " Microsoft Excel",
        "Microsoft Excel</Application><Application>Other",
    ] {
        unchanged(CALL, app, "");
    }
    for expression in [
        "1+1",
        r#""INDIRECT(""Summary.A1"")""#,
        r#"CELL("type",A1)"#,
        r#"MYINDIRECT("Summary.A1")"#,
    ] {
        unchanged(expression, "Microsoft Excel", "");
    }
    for ext in [
        r#"<extLst><ext xmlns:l="http://schemas.libreoffice.org/" uri="other"><l:extCalcPr stringRefSyntax="CalcA1"/></ext></extLst>"#,
        r#"<extLst><ext uri="{7626c862-2a13-11e5-b345-feff819cdc9f}"/></extLst>"#,
        "<extLst/><extLst/>",
        "<extLst/><calcPr/>",
        r#"<extLst xmlns="urn:another"/>"#,
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Fallback><extLst/></mc:Fallback></mc:AlternateContent>"#,
    ] {
        unchanged(CALL, "Microsoft Excel", ext);
    }
}

#[test]
fn requires_an_unambiguous_standard_package_before_inserting_a_setting() {
    use crate::ooxml::build_zip;
    use std::collections::{BTreeMap, BTreeSet};

    let input = example(CALL, "Microsoft Excel", "");
    let source = parse_archive(&input).unwrap();
    let rels = part(&input, "_rels/.rels");
    let types = part(&input, "[Content_Types].xml");
    let extra = |kind: &str| {
        rels.replace("</Relationships>", &format!(
        r#"<Relationship Id="extra" Type="{RID}/{kind}" Target="other.xml"/></Relationships>"#
    ))
    };
    for (name, xml) in [
        ("_rels/.rels", rels.replace(APP, "docProps/elsewhere.xml")),
        ("_rels/.rels", rels.replace(BOOK, "other.xml")),
        (
            "_rels/.rels",
            rels.replace("Id=\"p\"", "Id=\"p\" TargetMode=\"External\""),
        ),
        ("_rels/.rels", extra("extended-properties")),
        ("_rels/.rels", extra("digital-signature/origin")),
        (
            "[Content_Types].xml",
            types.replace(XLSX, "application/vnd.ms-excel.sheet.macroEnabled.main+xml"),
        ),
        (APP, part(&input, APP).replace(PROPS, "urn:unrelated")),
        (
            BOOK,
            part(&input, BOOK).replace(XL, "http://purl.oclc.org/ooxml/spreadsheetml/main"),
        ),
        ("xl/_rels/workbook.xml.rels", "<Relationships/>".to_owned()),
    ] {
        let changed = BTreeMap::from([(name.to_owned(), xml.into_bytes())]);
        let bytes = build_zip(&source, &BTreeSet::new(), &changed).unwrap();
        assert!(
            preserve_string_references(&parse_archive(&bytes).unwrap(), &Default::default())
                .is_none(),
            "{name}"
        );
    }
}

#[test]
fn detects_real_calls_in_names_and_nested_formulas_without_changing_them() {
    for (expr, tail) in [
        (
            "Location",
            r#"<definedNames><definedName name="Location">INDIRECT("Summary.A1")</definedName></definedNames>"#,
        ),
        (r#"IFERROR(ind&#105;rect("Summary.A1"),"")"#, ""),
        (r#"INDIRECT&#40;"Summary.A1"&#41;"#, ""),
        (r#"ADDRESS(1,1,1,TRUE,"Summary")"#, ""),
        (r#"CELL("ADDRESS",Summary!A1)"#, ""),
    ] {
        let input = example(expr, "Microsoft Excel", tail);
        let copy = remove_metadata(&input, crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK).unwrap();
        let book = part(&copy, BOOK);
        assert!(book.contains(SETTING) && book.contains(tail));
        assert_eq!(part(&copy, SHEET), part(&input, SHEET));
    }
}

#[test]
fn view_alternatives_do_not_override_the_workbook_syntax() {
    let views = r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Fallback><bookViews><workbookView/></bookViews></mc:Fallback></mc:AlternateContent>"#;
    let xml = format!(r#"<workbook xmlns="{XL}">{views}<sheets/></workbook>"#);
    let (range, addition) = insertion(&xml, parse(&xml).unwrap().root_element()).unwrap();
    assert_eq!(&xml[range.start..], "</workbook>");
    assert_eq!(addition, format!("<extLst>{SETTING}</extLst>"));
}

#[test]
fn appends_in_the_correct_namespace_without_rewriting_other_extensions() {
    let other = r#"<s:ext uri="other"><q:option xmlns:q="urn:q" keep="true"/></s:ext>"#;
    for list in [
        "".to_owned(),
        "<s:extLst />".to_owned(),
        format!("<s:extLst>{other}</s:extLst>"),
    ] {
        let mut xml = format!(
            r#"<s:workbook xmlns:s="{XL}" xmlns:loext="urn:unrelated"><s:sheets/>{list}<!-- </s:workbook> --></s:workbook><!-- trailing -->"#
        );
        let (range, addition) = insertion(&xml, parse(&xml).unwrap().root_element()).unwrap();
        xml.replace_range(range, &addition);
        let doc = parse(&xml).unwrap();
        assert_eq!(
            doc.descendants()
                .filter(|n| n.has_tag_name((XL, "extLst")))
                .count(),
            1
        );
        let setting = doc
            .descendants()
            .find(|n| n.has_tag_name(("http://schemas.libreoffice.org/", "extCalcPr")))
            .unwrap();
        assert!(setting.parent_element().unwrap().has_tag_name((XL, "ext")));
        assert_eq!(setting.attribute("stringRefSyntax"), Some("ExcelA1"));
        if list.contains(other) {
            assert!(xml.contains(other));
        }
        assert!(xml.contains("<!-- </s:workbook> -->"));
        assert!(xml.ends_with("</s:workbook><!-- trailing -->"));
    }
}

#[test]
fn legacy_chart_notice_depends_on_package_properties_and_a_declared_chart() {
    const CHART: &str = "xl/charts/chart1.xml";
    let base = example("1+1", "Microsoft Excel", "");
    let types = format!(
        r#"<Override PartName="/{CHART}" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/></Types>"#
    );
    let declared = replace(&base, "[Content_Types].xml", "</Types>", &types);
    let with_chart = |data: &[u8]| {
        let archive = parse_archive(data).unwrap();
        let xml: Vec<_> = archive
            .entries
            .iter()
            .map(|e| (e.name.as_str(), archive.read_xml(&e.name).unwrap().unwrap()))
            .collect();
        let mut parts: Vec<_> = xml.iter().map(|(k, s)| (*k, s.as_bytes())).collect();
        parts.push((CHART, b"<chartSpace/>"));
        stored_zip(&parts)
    };
    let warn = |data: &[u8]| opening_advice(data).is_some_and(|a| a.chart_may_change);
    for no_chart in [&base, &declared, &with_chart(&base)] {
        assert!(!warn(&replace(no_chart, APP, "16.0400", "12.0000")));
    }
    let original = with_chart(&declared);
    for (label, version, expected) in [
        ("Microsoft Excel", "11.9999", true),
        ("Microsoft Macintosh Excel", "10.0400", true),
        ("Microsoft Excel", "12.0000", true),
        ("microsoft excel", "12.9999", true),
        ("Microsoft Excel for Mac", "12.0001", true),
        ("Microsoft Excel for Mac", "11.0000", false),
        ("Microsoft Excel", "13.0000", false),
        ("Microsoft Excel", "16.0400", false),
        ("Microsoft Excel", "", false),
        ("LibreOffice", "12.0000", false),
        ("Spreadsheet", "12.0000", false),
    ] {
        let data = replace(&original, APP, "Microsoft Excel", label);
        let data = replace(&data, APP, "16.0400", version);
        assert_eq!(warn(&data), expected, "{label} {version}");
    }
    let legacy = replace(&original, APP, "16.0400", "12.0000");
    assert!(!warn(&replace(
        &legacy,
        "_rels/.rels",
        APP,
        "docProps/other.xml"
    )));
    let cleaned = remove_metadata(&legacy, "").unwrap();
    assert!(!warn(&cleaned));
    assert_eq!(part(&original, CHART), part(&cleaned, CHART));
}

fn replace_grid(data: &[u8], path: &str, layout: &str) -> Vec<u8> {
    let doc = part(data, path);
    let replacement = format!(r#"<worksheet xmlns="{XL}">{layout}</worksheet>"#);
    replace(data, path, &doc, &replacement)
}

#[test]
fn print_notice_follows_visible_microsoft_worksheet_links_without_editing_rows() {
    let layout = r#"<sheetData><row r="2" customHeight="1" ht="34"/><row r="4"><c r="A4"><v>2</v></c></row></sheetData>"#;
    let warn =
        |data: &[u8]| opening_advice(data).is_some_and(|a| a.calc_layout == Some(RowHeights));
    for (writer, expected) in [
        ("Microsoft Excel", true),
        ("mIcRoSoFt test build", true),
        ("LibreOffice", false),
        ("Other Microsoft", false),
        ("", false),
    ] {
        let input = example("2+3", writer, "");
        let data = replace_grid(&input, SHEET, layout);
        assert_eq!(warn(&data), expected, "{writer}");
        assert!(calc_on_open(&data).is_none());
        assert!(!warn(&replace_grid(
            &input,
            "xl/worksheets/other.xml",
            layout
        )));
        let output = remove_metadata(&data, "").unwrap();
        assert_eq!(part(&output, SHEET), part(&data, SHEET));
        assert!(!warn(&output));
        assert!(!parse_archive(&output).unwrap().has_entry(APP));
        assert!(!warn(&replace(
            &data,
            "_rels/.rels",
            "extended-properties",
            "unrelated"
        )));
    }
}

#[test]
fn height_check_uses_twips_and_ignores_hidden_automatic_and_trailing_rows() {
    let base = example("2+3", "Microsoft Excel", "");
    let cell = r#"<c r="B4"><v>9</v></c>"#;
    for (attr, expected) in [
        (r#"customHeight="1" ht="33.75""#, false),
        (r#"customHeight="1" ht="33.774""#, false),
        (r#"customHeight="1" ht="33.775""#, true),
        (r#"customHeight="1" ht="33.749""#, true),
        ("ht = '35' customHeight='true'", true),
        (r#"customHeight="1" ht="34" hidden="true""#, false),
        (r#"customHeight="1" ht="34" hidden="1""#, false),
        (r#"customHeight="1" ht="-1""#, false),
        (r#"customHeight="1" ht="NaN""#, false),
        (r#"customHeight="1" ht="0""#, false),
        (r#"customHeight="0" ht="34""#, false),
        (r#"ht="34""#, false),
    ] {
        let layout = format!(
            r#"<sheetData><row r="4" {attr}>{cell}</row><row r="5" ht="34" customHeight="1"/></sheetData>"#
        );
        let data = replace_grid(&base, SHEET, &layout);
        assert_eq!(
            opening_advice(&data).unwrap().calc_layout,
            expected.then_some(RowHeights),
            "{attr}"
        );
    }
    for (default, expected) in [
        (r#"defaultRowHeight="16""#, true),
        (r#"defaultRowHeight="16" customHeight="1""#, true),
        (r#"defaultRowHeight="16" zeroHeight="1""#, false),
        (r#"defaultRowHeight="15""#, false),
    ] {
        let layout = format!(
            r#"<sheetFormatPr {default}/><sheetData><row r="4" customHeight="1" ht="15">{cell}</row></sheetData>"#
        );
        let data = replace_grid(&base, SHEET, &layout);
        assert_eq!(
            opening_advice(&data).unwrap().calc_layout,
            expected.then_some(RowHeights),
            "{default}"
        );
    }
}

#[test]
fn saved_text_does_not_mask_a_zero_or_a_later_row_height() {
    use crate::ooxml::CalcOnOpen::Text;
    let base = example("2+3", "Microsoft Excel", "");
    let text = r#"<row r="4"><c r="B4" t="str"><f>Data!A1</f><v>sample</v></c></row>"#;
    let zero = r#"<row r="15" ht="23" customHeight="1"><c r="D15"><f>2+3</f><v>0</v></c></row>"#;
    let data = replace_grid(
        &base,
        SHEET,
        &format!("<sheetData>{text}{zero}</sheetData>"),
    );
    let advice = opening_advice(&data).unwrap();
    assert!(advice.calc_layout == Some(RowHeights));
    let calc = advice.formulas.unwrap();
    assert_eq!(calc.kind, Text);
    assert!(calc.also_zero);
    assert!(calc.text_cell.is_none());

    // A nonzero numeric formula cache on a hidden tab changes Calc's
    // import policy. An unreadable tab must not erase the text warning.
    for tail in [
        r#"<sheetData><row r="1"><c r="A1"><f>3+2</f><v>5</v></c></row></sheetData>"#,
        "<f>",
    ] {
        let altered = replace_grid(&data, "xl/worksheets/other.xml", tail);
        let note = opening_advice(&altered).unwrap().formulas.unwrap();
        assert_eq!(note.kind, Text);
        assert!(!note.also_zero);
    }
}

#[test]
fn bounded_layout_scan_reports_unknown_separately_and_keeps_positive_findings() {
    let input = example("2+3", "Microsoft Excel", "");
    let rows = format!(
        r#"<sheetData><row r="1" ht="34" customHeight="1"><c r="A1"><v>9</v></c></row>{}</sheetData>"#,
        "<row/>".repeat(100_001)
    );
    let huge = replace_grid(&input, SHEET, &rows);
    assert_eq!(opening_advice(&huge).unwrap().calc_layout, Some(Incomplete));
    let hidden = replace_grid(&input, "xl/worksheets/other.xml", &rows);
    assert_eq!(opening_advice(&hidden).unwrap().calc_layout, None);
    let shown = replace(&huge, BOOK, r#" state="veryHidden""#, "");
    let mixed = replace_grid(
        &shown,
        "xl/worksheets/other.xml",
        r#"<sheetData><row r="1" ht="34" customHeight="1"><c r="A1"><v>4</v></c></row></sheetData>"#,
    );
    assert_eq!(
        opening_advice(&mixed).unwrap().calc_layout,
        Some(RowHeights)
    );
    let other = replace(&huge, APP, "Microsoft Excel", "LibreOffice");
    assert_eq!(opening_advice(&other).unwrap().calc_layout, None);
}

#[test]
fn unreadable_formula_sheet_cannot_manufacture_a_zero_notice() {
    let input = example("2+3", "Microsoft Excel", "");
    let other = "xl/worksheets/other.xml";
    let bad = replace_grid(&input, other, "<sheetData><f>");
    assert!(opening_advice(&bad).unwrap().formulas.is_none());
    assert_eq!(opening_advice(&bad).unwrap().calc_layout, None);
    let first = replace_grid(&input, SHEET, "<sheetData><f>");
    let both = replace(&first, BOOK, r#" state="veryHidden""#, "");
    let printed = replace_grid(
        &both,
        other,
        r#"<sheetData><row customHeight="1" ht="17"><c><f>2+3</f><v>0</v></c></row></sheetData>"#,
    );
    let review = opening_advice(&printed).unwrap();
    assert!(review.formulas.is_none());
    assert_eq!(review.calc_layout, Some(RowHeights));
}
