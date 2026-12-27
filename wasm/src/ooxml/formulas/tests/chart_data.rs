use super::super::{chart_data::REVIEW, CHART};
use super::{amended, extract_metadata, parse_archive, stored_zip, LINKS, REL, XML};
use crate::{ooxml::remove_metadata, required_change, ACKNOWLEDGE_HIDDEN_SHEET_RISK as APPROVE};

const DATA: &str = r#"<cols><col min="4" max="6" hidden="1"/></cols><sheetData>
  <row r="1"/><row hidden="true"/><row r="8" hidden="1"/><row r="17"/></sheetData>"#;

fn workbook(plot: &str, data: &str) -> Vec<u8> {
    let workbook = format!(
        r#"<workbook xmlns="{XML}" xmlns:r="{REL}"><sheets>
      <sheet name="Summary" sheetId="19" r:id="p"/>
      <sheet name="O'Brien" sheetId="3" r:id="t"/>
      </sheets><definedNames>
        <definedName name="SeriesData">'O''Brien'!$B$7:$B$9</definedName>
        <definedName name="Local" localSheetId="0">Summary!$D$2</definedName>
        <definedName name="Relative">'O''Brien'!B8</definedName>
      </definedNames></workbook>"#
    );
    let links = format!(
        r#"<Relationships xmlns="{LINKS}">
        <Relationship Id="p" Type="{REL}/worksheet" Target="/xl/worksheets/page.xml"/>
        <Relationship Id="t" Type="{REL}/worksheet" Target="worksheets/table.xml"/></Relationships>"#
    );
    let page = format!(
        r#"<worksheet xmlns="{XML}" xmlns:r="{REL}"><sheetData/><drawing r:id="d"/></worksheet>"#
    );
    let table = format!(r#"<worksheet xmlns="{XML}">{data}</worksheet>"#);
    let rel = |id: &str, kind: &str, dest: &str| {
        format!(
            r#"<Relationships xmlns="{LINKS}"><Relationship Id="{id}" Type="{REL}/{kind}" Target="../{dest}"/></Relationships>"#
        )
    };
    let drawing =
        format!(r#"<drawing xmlns:c="{CHART}" xmlns:r="{REL}"><c:chart r:id="c"/></drawing>"#);
    let chart = format!(
        r#"<chartSpace xmlns="{CHART}"><chart><plotArea>{plot}</plotArea></chart></chartSpace>"#
    );
    stored_zip(&[
        ("[Content_Types].xml", b"<Types/>"),
        (
            "docProps/app.xml",
            b"<Properties><Application>Test app</Application></Properties>",
        ),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", links.as_bytes()),
        ("xl/worksheets/page.xml", page.as_bytes()),
        ("xl/worksheets/table.xml", table.as_bytes()),
        (
            "xl/worksheets/_rels/page.xml.rels",
            rel("d", "drawing", "drawings/page.xml").as_bytes(),
        ),
        ("xl/drawings/page.xml", drawing.as_bytes()),
        (
            "xl/drawings/_rels/page.xml.rels",
            rel("c", "chart", "charts/c.xml").as_bytes(),
        ),
        ("xl/charts/c.xml", chart.as_bytes()),
    ])
}

fn note(bytes: &[u8]) -> Option<String> {
    let scan = extract_metadata(bytes);
    let approval = required_change(&scan);
    let message = scan
        .metadata_found
        .into_iter()
        .find(|e| e.name == REVIEW)
        .map(|e| {
            assert_eq!(e.category, "Limited verification");
            assert!(!["Brien", "SeriesData", "Private91", "B8", "Summary"]
                .iter()
                .any(|s| e.value.contains(s)));
            e.value
        });
    assert_eq!(approval.as_deref(), message.as_ref().map(|_| APPROVE));
    message
}

fn linked(expr: &str, data: &str) -> Vec<u8> {
    workbook(
        &format!("<barChart><ser><val><numRef><f>{expr}</f></numRef></val></ser></barChart>"),
        data,
    )
}

#[test]
fn only_actual_range_intersections_hold_otherwise_visible_workbooks() {
    for addr in [
        "'O''Brien'!B2",
        "'o''brien'!$D$7",
        "'O''Brien'!G9:C3",
        "'O''Brien'!$3:$5",
        "'O''Brien'!$A:$C",
        "seriesdata",
    ] {
        assert!(
            note(&linked(addr, DATA))
                .unwrap()
                .contains("hidden rows or columns"),
            "{addr}"
        );
    }
    for addr in [
        "Summary!$D$2",
        "B8",
        "Local",
        "'O''Brien'!$A$3:$C$7",
        "'O''Brien'!G9",
        "'O''Brien'!$XFD$1048576",
    ] {
        assert_eq!(note(&linked(addr, DATA)), None, "{addr}");
    }
    let spans = |more: &str| {
        workbook(
            &format!("<f>'O''Brien'!A1:C1</f><f>'O''Brien'!B1</f><f>'O''Brien'!G3</f>{more}"),
            DATA,
        )
    };
    assert_eq!(note(&spans("")), None);
    assert!(note(&spans("<f>'O''Brien'!B3:B17</f><f>'O''Brien'!B6</f>")).is_some());
}

#[test]
fn stable_approval_is_required_even_if_analysis_was_skipped() {
    let original = linked("SeriesData", DATA);
    let before = note(&original).unwrap();
    for approval in ["", "removeHiddenSheets", "removeWorkbookVersion"] {
        assert!(remove_metadata(&original, approval)
            .unwrap_err()
            .contains("approval"));
    }
    let copy = remove_metadata(&original, APPROVE).unwrap();
    assert_eq!(note(&copy).unwrap(), before);
    assert!(remove_metadata(&copy, "").is_err());
    assert_eq!(remove_metadata(&copy, APPROVE).unwrap(), copy);
    let start = parse_archive(&original).unwrap();
    let end = parse_archive(&copy).unwrap();
    assert!(!end.has_entry("docProps/app.xml"));
    for path in [
        "xl/worksheets/page.xml",
        "xl/worksheets/table.xml",
        "xl/charts/c.xml",
        "xl/workbook.xml",
    ] {
        assert_eq!(start.read_xml(path), end.read_xml(path));
    }
}

#[test]
fn orphan_charts_are_ignored_and_uncertain_sources_are_not_cleared() {
    let input = linked("SeriesData", DATA);
    let orphan = amended(
        &input,
        |part, xml| {
            if part.ends_with("worksheets/page.xml") {
                xml.replace(r#"<drawing r:id="d"/>"#, "")
            } else {
                xml
            }
        },
        &[],
    );
    assert_eq!(note(&orphan), None);
    let incomplete = |bytes: &[u8]| assert!(note(bytes).unwrap().contains("could not be checked"));
    for addr in [
        "Relative",
        "[1]Other!$A$1",
        "OFFSET(Summary!A1,1,0)",
        "Unresolved",
        "'O''Brien'!B8:",
        "'O''Brien'!XFE8",
    ] {
        incomplete(&linked(addr, DATA));
    }
    for data in [
        r#"<sheetFormatPr zeroHeight="1"/>"#,
        r#"<cols><col min="2" max="2" width="0"/></cols>"#,
        r#"<sheetData><row r="8" hidden="unknown"/></sheetData>"#,
        r#"<sheetData><row r="8" ht="0"/></sheetData>"#,
    ] {
        incomplete(&linked("SeriesData", data));
    }
    incomplete(&amended(
        &input,
        |_, xml| {
            xml.replace(
                r#"Target="../charts/c.xml""#,
                r#"TargetMode="External" Target="elsewhere""#,
            )
        },
        &[],
    ));
    let many = "<f>Summary!A1</f>".repeat(4096);
    assert_eq!(note(&workbook(&many, DATA)), None);
    incomplete(&workbook(&(many + "<f>Summary!A1</f>"), DATA));
}

#[test]
fn check_literal_labels_only_in_the_series_that_can_gain_them() {
    let tx = "<tx><v>Private91</v></tx>";
    let labels = r#"<dLbls><showVal val="1"/></dLbls>"#;
    let no = r#"<dLbls><showVal val="1"/><showSerName val="0"/></dLbls>"#;
    let cat = r#"<cat><strLit><pt idx="0"><v>Private91</v></pt></strLit></cat>"#;
    let plot = |ser: &str, extra: &str, axis: &str| {
        workbook(
            &format!("<barChart><ser>{ser}</ser>{extra}</barChart>{axis}"),
            DATA,
        )
    };
    let series = plot(&format!("{tx}{labels}"), "", "");
    for input in [
        &series,
        &plot(tx, labels, ""),
        &plot(cat, labels, r#"<catAx><tickLblPos val="none"/></catAx>"#),
    ] {
        assert!(note(input).unwrap().contains("stores text"));
    }
    let legend = amended(
        &series,
        |_, xml| xml.replace("</chart>", "<legend/></chart>"),
        &[],
    );
    for input in [
        legend,
        plot(tx, "", ""),
        plot(tx, no, ""),
        plot(&format!("{tx}{no}"), labels, ""),
        plot(tx, &format!("<ser>{labels}</ser>"), ""),
        plot(cat, labels, "<catAx/>"),
        plot("<tx><v> </v></tx>", labels, ""),
        plot(tx, r#"<dLbls><delete val="1"/></dLbls>"#, ""),
        plot(
            r#"<tx><strRef><f>Summary!A1</f><strCache><pt idx="0"><v>Private91</v></pt></strCache></strRef></tx>"#,
            labels,
            "",
        ),
    ] {
        assert_eq!(note(&input), None);
    }
}
