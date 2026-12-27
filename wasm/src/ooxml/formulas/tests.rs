use crate::ooxml::{content_options, extract_metadata, parse_archive, tests::stored_zip};

const XML: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const LINKS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const DIRECT: &str = "Hidden-sheet references";
const PARTIAL: &str = "Formula check incomplete";

// Deliberately unrelated sheet IDs, relationship IDs, tab order and part paths.
fn book(cells: &str, names: &str, hidden: &str, target: &str) -> Vec<u8> {
    let workbook = format!(
        r#"<workbook xmlns="{XML}" xmlns:r="{REL}"><sheets>
        <sheet name="First" sheetId="22" r:id="B"/>
        <sheet name="Tax &amp; O'Brien" state="veryHidden" sheetId="8" r:id="A"/>
        <sheet name="Last" sheetId="6" r:id="D"/>
        <sheet name="Payroll" state="hidden" sheetId="91" r:id="C"/>
        </sheets><definedNames>{names}</definedNames></workbook>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="{LINKS}">
        <Relationship Id="A" Type="{REL}/worksheet" Target="worksheets/one.xml"/>
        <Relationship Id="B" Type="{REL}/worksheet" Target="{target}"/>
        <Relationship Id="C" Type="{REL}/worksheet" Target="worksheets/three.xml"/>
        <Relationship Id="D" Type="{REL}/worksheet" Target="/xl/worksheets/four.xml"/>
        </Relationships>"#
    );
    let sheet = |content: &str| {
        format!(
            r#"<worksheet xmlns="{XML}"><sheetData><row r="3">{content}</row></sheetData></worksheet>"#
        )
    };
    stored_zip(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/one.xml", sheet(hidden).as_bytes()),
        ("xl/worksheets/Two.xml", sheet(cells).as_bytes()),
        ("xl/worksheets/three.xml", sheet("").as_bytes()),
        ("xl/worksheets/four.xml", sheet("").as_bytes()),
    ])
}

fn sample(formula: &str, names: &str) -> Vec<u8> {
    book(
        &format!(r#"<c r="C3"><f>{formula}</f><v>0</v></c>"#),
        names,
        "",
        "worksheets/Two.xml",
    )
}

fn warning(input: &[u8]) -> Option<(String, String)> {
    let entries = extract_metadata(input).metadata_found;
    assert!(entries.iter().any(|e| e.name == "Hidden worksheets"));
    entries
        .into_iter()
        .find(|e| e.name == DIRECT || e.name == PARTIAL)
        .map(|e| {
            assert_eq!(e.category, "Limited verification");
            (e.name, e.value)
        })
}

const INACTIVE: &str = "Inactive hidden-sheet reference";

#[test]
fn fixed_if_requires_a_matching_literal_and_keeps_the_hidden_sheet_warning() {
    for cells in [
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#,
        r#"<c t="n" r="F3"><f t="normal">if(12=12,943,Payroll!$A4)</f><v>943</v></c>"#,
        r#"<c t="str" r="C3"><f aca="false">IF(1=2,'Tax &amp; O''Brien'!$A$4,"PUBLIC")</f><v>PUBLIC</v></c>"#,
        r#"<c t="str" r="C3"><f>IF(0=0,"A &amp; B",Payroll!A$4)</f><v>A &amp; B</v></c>"#,
    ] {
        let input = book(cells, "", "", "worksheets/Two.xml");
        let info = extract_metadata(&input);
        assert_eq!(crate::required_change(&info), None, "{cells}");
        assert!(warning(&input).is_none());
        let notice = info
            .metadata_found
            .iter()
            .find(|e| e.name == INACTIVE)
            .unwrap();
        assert!(notice.value.contains("visible sheet 1"));
        for private in [
            "Payroll", "Brien", "Tax", "PUBLIC", "A & B", "943", "A4", "1=2",
        ] {
            assert!(!notice.value.contains(private));
        }
        assert!(content_options(&input)[0].blocked.is_some());
        let copy = crate::remove_metadata_bytes(&input).unwrap();
        let after = extract_metadata(&copy);
        assert!(after
            .metadata_found
            .iter()
            .any(|e| e.name == INACTIVE && e.value == notice.value));
        assert!(parse_archive(&copy)
            .unwrap()
            .read_xml("xl/worksheets/Two.xml")
            .unwrap()
            .unwrap()
            .contains(cells));
    }
}

#[test]
fn cached_zero_and_errors_do_not_establish_an_inactive_branch() {
    for expr in [
        "IF(1=1,Payroll!A4,0)",
        "IF(1=2,0,Payroll!A4)",
        "IF(Payroll!A4=0,0,0)",
        "IF(A3=2,Payroll!A4,0)",
        "IF(1=2,Payroll!A4,A3)",
        "IF(1=2,Payroll!A4,Payroll!B4)",
        "IF(1=2,Payroll!A4,0)+Payroll!A5",
        "SUM(IF(1=2,Payroll!A4,0))",
        "IF(1=2,INDIRECT(&quot;Payroll.A4&quot;),0)",
        "IF(1=2,Payroll!A4:A5,0)",
        "IF(1=2,First:Last!A4,0)",
        "IF(1=2,'First:Last'!A4,0)",
        "IF(1=2,Payroll!A4,1)",
        "IF(1=2,Payroll!A4,&quot;0&quot;)",
        "IF(01=1,Payroll!A4,0)",
        "IF(1.0=1,Payroll!A4,0)",
        "IF(99999999999999990=99999999999999991,Payroll!A4,0)",
        "IF(1=2;Payroll!A4;0)",
        "IF(1=2,Payroll!A4,0,0)",
        "IF(1=2,Payroll!A$$4,0)",
        "IF(1=2,Payroll!XFE1,0)",
    ] {
        assert!(warning(&sample(expr, "")).is_some(), "{expr}");
    }
    for cells in [
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f></c>"#,
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><v>0</v><v>7</v></c>"#,
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><v>0<x/></v></c>"#,
        r#"<c r="C3" t="s"><f>IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#,
        r#"<c r="C3" t="e"><f>IF(1=2,Payroll!A4,0)</f><v>#REF!</v></c>"#,
        r#"<c r="C3" t="str"><f>IF(1=2,Payroll!A4,"OK")</f><v>ok</v></c>"#,
        r#"<c r="C3" t="str"><f>IF(1=2,Payroll!A4,"_x0041_")</f><v>_x0041_</v></c>"#,
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><v>0</v><extLst/></c>"#,
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><f>1</f><v>0</v></c>"#,
        r#"<c r="C4"><f>IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#,
        r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><v>0<!--split--></v></c>"#,
        r#"<c r="C3" cm="1"><f>IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#,
        r#"<c r="C3"><f t="array" ref="C3:D3">IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#,
        r#"<c r="C3"><f t="shared" si="0">IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#,
    ] {
        assert!(
            warning(&book(cells, "", "", "worksheets/Two.xml")).is_some(),
            "{cells}"
        );
    }
    let names = r#"<definedName name="IF">Payroll!A4</definedName>"#;
    assert!(warning(&sample("IF(1=2,Payroll!A4,0)", names)).is_some());
}

#[test]
fn inactive_if_never_exempts_a_different_worksheet_or_an_unreadable_part() {
    let input = sample("IF(1=2,Payroll!A4,0)", "");
    for (extra, expected) in [
        (r#"<c r="A3"><f>Payroll!A4</f></c>"#, DIRECT),
        (r#"<c r="A3"><f>INDIRECT(A1)</f></c>"#, PARTIAL),
        ("<unclosed>", PARTIAL),
    ] {
        let two_sheets = amended(
            &input,
            |path, xml| {
                if path.ends_with("/four.xml") {
                    xml.replace("</row>", &format!("{extra}</row>"))
                } else {
                    xml
                }
            },
            &[],
        );
        let (name, message) = warning(&two_sheets).unwrap();
        assert_eq!(name, expected);
        assert!(!message.contains("C3"));
        assert!(crate::remove_metadata_bytes(&two_sheets).is_err());
    }
}

#[test]
fn inactive_if_cannot_cancel_another_hold_or_replace_its_location() {
    let fixed = r#"<c r="C3"><f>IF(1=2,Payroll!A4,0)</f><v>0</v></c>"#;
    for (other, expected) in [
        (r#"<c r="D3"><f>Payroll!B1</f></c>"#, DIRECT),
        (r#"<c r="D3"><f>INDIRECT(A2)</f></c>"#, PARTIAL),
        (
            r#"<c r="D3"><f>IF(1=2,Payroll!A4,0)</f><v>7</v></c>"#,
            DIRECT,
        ),
        (
            r#"<dataValidation type="list" sqref="D3"><formula1>Payroll!A1:A2</formula1></dataValidation>"#,
            DIRECT,
        ),
    ] {
        for cells in [format!("{fixed}{other}"), format!("{other}{fixed}")] {
            let input = book(&cells, "", "", "worksheets/Two.xml");
            let (name, value) = warning(&input).unwrap();
            assert_eq!(name, expected);
            assert!(value.contains("D3") && !value.contains("C3"));
            assert!(crate::remove_metadata_bytes(&input).is_err());
        }
    }
}

#[test]
fn hidden_references_require_approval_and_leave_cells_and_caches_intact() {
    let input = sample("SUM('Tax &amp; O''Brien'!$A$1:$B$7)+Payroll!B2", "");
    let before = warning(&input).unwrap();
    assert_eq!(before.0, DIRECT);
    assert!(before.1.contains("C3") && before.1.contains("visible sheet 1"));
    for private in ["Tax", "Brien", "Payroll", "$A$1", "SUM", "B2"] {
        assert!(!before.1.contains(private));
    }
    assert!(content_options(&input)[0].blocked.is_some());
    let action = "acknowledgeHiddenSheetRisk";
    assert_eq!(
        crate::required_change(&extract_metadata(&input)).as_deref(),
        Some(action)
    );
    assert!(crate::remove_metadata_bytes(&input)
        .unwrap_err()
        .contains("requires approval"));
    let cleaned = crate::content::clean(&input, "xlsx", action, &[]).unwrap();
    assert_eq!(warning(&cleaned), Some(before));
    // A previous download does not make the data safe, even with no properties left.
    assert!(crate::remove_metadata_bytes(&cleaned).is_err());
    assert_eq!(
        crate::content::clean(&cleaned, "xlsx", action, &[]).unwrap(),
        cleaned
    );
    let original = parse_archive(&input).unwrap();
    let copy = parse_archive(&cleaned).unwrap();
    for part in &original.entries {
        assert_eq!(
            copy.read_xml(&part.name).unwrap(),
            original.read_xml(&part.name).unwrap()
        );
    }
}

#[test]
fn approval_is_specific_to_linked_or_unchecked_workbooks() {
    let action = "acknowledgeHiddenSheetRisk";
    let incomplete = sample("INDIRECT(A1)", "");
    let linked = sample("IF(FALSE,Payroll!A1,0)", "");
    for input in [incomplete, linked] {
        let info = extract_metadata(&input);
        assert_eq!(crate::required_change(&info).as_deref(), Some(action));
        for wrong in ["", "acceptWordRevisions", "removeHiddenSheets", "other"] {
            let error = crate::content::clean(&input, "xlsx", wrong, &[]).unwrap_err();
            assert!(error.contains("requires approval"), "{error}");
        }
    }
    for formula in ["B1+1", "&quot;Payroll!A1&quot;"] {
        let local = sample(formula, "");
        assert!(crate::required_change(&extract_metadata(&local)).is_none());
        assert!(crate::remove_metadata_bytes(&local).is_ok());
    }
}

#[test]
fn unsupported_workbook_encoding_cannot_silently_hide_sheet_state() {
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16LE"?><workbook xmlns="{XML}"><sheets>
        <sheet name="Summary" sheetId="1"/><sheet name="Data" sheetId="2" state="hidden"/>
        </sheets></workbook>"#
    );
    let bytes: Vec<_> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let with_bom = [b"\xff\xfe".as_slice(), &bytes].concat();
    for workbook in [bytes, with_bom] {
        let input = stored_zip(&[
            ("[Content_Types].xml", b"<Types/>"),
            ("xl/workbook.xml", &workbook),
        ]);
        let info = extract_metadata(&input);
        assert!(info.metadata_found.iter().any(|e| e.name == PARTIAL));
        assert!(crate::required_change(&info).is_some());
        assert!(crate::remove_metadata_bytes(&input).is_err());
    }
}

#[test]
fn unknown_sheet_visibility_cannot_count_as_visible() {
    let input = amended(
        &sample("Payroll!A1", ""),
        |_, xml| {
            xml.replace("veryHidden", "visible")
                .replace("state=\"hidden\"", "state=\"unknown\"")
        },
        &[],
    );
    let info = extract_metadata(&input);
    assert!(info.metadata_found.iter().any(|e| e.name == PARTIAL));
    assert!(crate::required_change(&info).is_some());
    assert!(crate::remove_metadata_bytes(&input).is_err());
}

#[test]
fn recognizes_ranges_quoted_tabs_and_static_indirect_references() {
    for f in [
        "pAyRoLl!B7",
        "'Tax &amp; O''Brien'!$B7",
        "SUM(First:Last!A1)",
        "SUM('Last:First'!C4)",
        "SUM(Payroll!$A:$B)",
        "SUM(Payroll!1:5)",
        r#"INDIRECT("Payroll!B8")"#,
        r#"INDIRECT("Payroll!R2C1",FALSE)"#,
        r#"INDIRECT("Payroll!r2c1",0)"#,
        "IF(FALSE,Payroll!A1,0)",
        "Last!A1+Payroll!B2",
    ] {
        assert_eq!(
            warning(&sample(f, "")).map(|w| w.0).as_deref(),
            Some(DIRECT),
            "{f}"
        );
    }
}

#[test]
fn calc_can_resolve_a_dotted_indirect_address_after_properties_are_removed() {
    let names = r#"<definedName name="Payroll.A4">First!$A$1</definedName>
        <definedName localSheetId="0" name="Rate">Payroll!$A$1</definedName>
        <definedName localSheetId="0" name="Safe">First!$A$1</definedName>"#;
    for formula in [
        r#"IFERROR(INDIRECT("Payroll.A4"),"PUBLIC")"#,
        r#"INDIRECT("$Payroll.$A$4")"#,
        r#"INDIRECT("$'Tax &amp; O''Brien'.$B$7",1)"#,
        r#"INDIRECT("First.Rate")"#,
        r#"SUM(INDIRECT("payroll.A1:B2"))"#,
        r#"SUM(INDIRECT("Payroll.$A:$B"))"#,
        r#"SUM(INDIRECT("Payroll.1:2"))"#,
        r#"SUM(INDIRECT("First.A1:Last.B2"))"#,
        r#"SUM(INDIRECT("A1:Last.B2"))"#,
        r#"SUM(INDIRECT("Last!B2:First!A1"))"#,
        "SUM('First'!$B$5:'Last'!$B$5)",
    ] {
        let input = sample(formula, names);
        let (kind, text) = warning(&input).unwrap_or_else(|| panic!("{formula}"));
        assert_eq!(kind, DIRECT, "{formula}");
        assert!(text.contains("C3") && !text.contains("Payroll") && !text.contains("PUBLIC"));
        assert!(crate::remove_metadata_bytes(&input).is_err());
    }
    for formula in [
        r#""Payroll.A4""#,
        r#"INDIRECT("Last.A1")"#,
        r#"INDIRECT("First.Safe")"#,
        r#"INDIRECT("Payroll.R4C1",0)"#,
        r#"INDIRECT("'[other.xlsx]Payroll'!A4")"#,
        r#"SUM(INDIRECT("Last.A1:B2"))"#,
        "SUM(First!A1:First!B2)",
    ] {
        assert_eq!(warning(&sample(formula, names)), None, "{formula}");
    }
}

#[test]
fn excludes_text_other_workbooks_unused_names_and_hidden_only_formulas() {
    let defs = r#"<definedName name="PrivateRate">Payroll!$B$2</definedName>"#;
    for f in [
        "1+2",
        "Last!A1",
        "SUM(A1:B7)",
        "SUM(1:2)",
        "SUM(A:A)",
        r#"IF(A1=1,"Payroll!A1","a ""PrivateRate""")"#,
        r#"INDIRECT("B1")"#,
        r#"INDIRECT("Last!R2C1",FALSE)"#,
        "[1]Payroll!A1",
        "'[job.xlsx]Payroll'!A1",
        "'C:\\dir\\[foreign.xlsx]Payroll'!A1",
        r##"HYPERLINK("#Payroll!A1","Open")"##,
        "COUNTA(Table1[PrivateRate])",
    ] {
        assert_eq!(warning(&sample(f, defs)), None, "{f}");
    }
    let input = book(
        r#"<c r="C3" t="str"><v>Payroll!C3</v></c>"#,
        defs,
        "<c><f>Payroll!C3</f></c>",
        "worksheets/Two.xml",
    );
    assert_eq!(warning(&input), None);
}

#[test]
fn resolves_used_names_with_local_scope_and_a_bound_on_cycles() {
    let names = r#"<definedName name="Salary">Payroll!$B$2</definedName>
        <definedName name="Combined">Salary+1</definedName>
        <definedName name="Local" localSheetId="2">Salary</definedName>
        <definedName name="Rate">Salary</definedName>
        <definedName name="Rate" localSheetId="0">Last!$D$4</definedName>
        <definedName name="Cycle">Cycle</definedName>"#;
    for f in ["SUM(Combined)", "salary", "Last!Local"] {
        assert_eq!(warning(&sample(f, names)).unwrap().0, DIRECT, "{f}");
    }
    assert_eq!(warning(&sample("Rate+1", names)), None);
    assert_eq!(warning(&sample("Cycle+2", names)).unwrap().0, PARTIAL);
}

#[test]
fn distinguishes_dynamic_or_incomplete_checks_from_confirmed_references() {
    for f in [
        "INDIRECT(A1)",
        r#"INDIRECT("Payroll!"&amp;B2)"#,
        r#"INDIRECT("Payroll!A1",FALSE)"#,
        r#"INDIRECT("Payroll!R1C1",C3)"#,
        "'Missing tab'!C3",
    ] {
        assert_eq!(warning(&sample(f, "")).unwrap().0, PARTIAL, "{f}");
    }
    assert_eq!(
        warning(&book("", "", "", "worksheets/missing.xml"))
            .unwrap()
            .0,
        PARTIAL
    );
    assert_eq!(
        warning(&book("", "", "", "worksheets/one.xml")).unwrap().0,
        PARTIAL
    );
}

fn amended(
    input: &[u8],
    mut change: impl FnMut(&str, String) -> String,
    extra: &[(&str, &str)],
) -> Vec<u8> {
    let zip = parse_archive(input).unwrap();
    let parts: Vec<_> = zip
        .entries
        .iter()
        .map(|e| {
            (
                e.name.as_str(),
                change(&e.name, zip.read_xml(&e.name).unwrap().unwrap()),
            )
        })
        .collect();
    let mut entries: Vec<_> = parts.iter().map(|(k, v)| (*k, v.as_bytes())).collect();
    entries.extend(extra.iter().map(|(k, v)| (*k, v.as_bytes())));
    stored_zip(&entries)
}

#[test]
fn respects_xml_namespaces_escaped_visibility_and_only_actual_sheet_state() {
    let input = sample("Payroll!A1", "");
    let strict = amended(
        &input,
        |_, xml| {
            xml.replace(XML, super::STRICT)
                .replace(
                    REL,
                    "http://purl.oclc.org/ooxml/officeDocument/relationships",
                )
                .replace("state=\"hidden\"", "state=\"h&#105;dden\"")
        },
        &[],
    );
    assert_eq!(warning(&strict).unwrap().0, DIRECT);
    let plain = amended(
        &input,
        |_, xml| {
            xml.replace("veryHidden", "visible")
                .replace("state=\"hidden\"", "state=\"visible\"")
                .replace("<sheets>", r#"<unrelated state="hidden"/><sheets>"#)
        },
        &[],
    );
    assert!(!extract_metadata(&plain)
        .metadata_found
        .iter()
        .any(|e| matches!(e.name.as_str(), "Hidden worksheets" | DIRECT | PARTIAL)));
}

#[test]
fn handles_shared_and_array_formulas_and_limits_location_disclosure() {
    let cells = r#"<c r="A1"><f t="shared" si="2" ref="A1:B1">Payroll!C3</f></c>
      <c r="B1"><f t="shared" si="2"/></c>
      <c r="XFD1048576"><f t="array" ref="XFD1048576">Payroll!A1</f></c>
      <c r="private-name"><f>Payroll!A1</f></c>
      <c r="D42"><f>Payroll!A1</f></c>
      <c r="E42"><f>INDIRECT(A1)</f></c>"#;
    let input = book(cells, "", "", "worksheets/Two.xml");
    let (name, message) = warning(&input).unwrap();
    assert_eq!(name, DIRECT);
    assert!(message.contains("A1 on") && message.contains("XFD1048576"));
    assert!(message.contains("Other references could not be checked"));
    for omitted in ["B1", "private-name", "D42", "E42"] {
        assert!(!message.contains(omitted));
    }
    let orphan = book(
        r#"<c r="B3"><f t="shared" si="6"/></c>"#,
        "",
        "",
        "worksheets/Two.xml",
    );
    assert_eq!(warning(&orphan).unwrap().0, PARTIAL);
    for bad in [
        "XFE1", "A0", "A1048577", "LOC0001", "A1:Z42", "<b>", "B١", "1A", "$C$4",
    ] {
        assert!(!super::refs::cell(bad));
    }
}

#[test]
fn resolves_named_functions_and_stops_on_ambiguous_or_costly_expressions() {
    let defs = r#"<definedName name="Cost">_xlfn.LAMBDA(_xlpm.arg,Payroll!$B$2*_xlpm.arg)</definedName>
          <definedName name="Bonus">Payroll!A1</definedName>
          <definedName name="Loop">Loop+Loop+Loop+Loop+Loop+Loop+Loop+Loop+Loop+Loop</definedName>"#;
    assert_eq!(warning(&sample("Cost(5)", defs)).unwrap().0, DIRECT);
    assert_eq!(
        warning(&sample("_xlfn.LET(Bonus,3,Bonus)", defs))
            .unwrap()
            .0,
        PARTIAL
    );
    assert_eq!(warning(&sample("Loop", defs)).unwrap().0, PARTIAL);
    assert_eq!(
        warning(&sample(&"1+".repeat(17_000), "")).unwrap().0,
        PARTIAL
    );
    assert_eq!(
        warning(&sample("INDIRECT(&quot;Bonus&quot;)", defs))
            .unwrap()
            .0,
        DIRECT
    );
    assert_eq!(warning(&sample("[1]!Bonus", defs)), None);
    let mut fuel = 3;
    let index = super::Index::default();
    assert!(index.check("1+1", 0, &mut fuel) == super::Risk::None);
    assert!(index.check("1+1", 0, &mut fuel) == super::Risk::Unknown);
}

#[test]
fn reviews_hidden_tables_and_only_charts_linked_to_visible_sheets() {
    let table = format!(r#"<table xmlns="{XML}" displayName="Costs"/>"#);
    let links = format!(
        r#"<Relationships xmlns="{LINKS}"><Relationship Id="T" Type="{REL}/table" Target="../tables/t.xml"/></Relationships>"#
    );
    let chart = format!(
        r#"<c:chartSpace xmlns:c="{}"><c:chart><c:numRef><c:f>Payroll!$B$1:$B$3</c:f></c:numRef></c:chart></c:chartSpace>"#,
        super::CHART
    );
    let drawing = format!(
        r#"<drawing xmlns:c="{}" xmlns:r="{REL}"><c:chart r:id="C"/></drawing>"#,
        super::CHART
    );
    let drawing_rels = format!(
        r#"<Relationships xmlns="{LINKS}"><Relationship Id="C" Type="{REL}/chart" Target="../charts/c.xml"/></Relationships>"#
    );
    let visible_rels = format!(
        r#"<Relationships xmlns="{LINKS}"><Relationship Id="D" Type="{REL}/drawing" Target="../drawings/d.xml"/></Relationships>"#
    );
    let input = |f: &str, attachment: bool| {
        amended(
            &sample(f, ""),
            |part, xml| {
                let link = match part {
                    "xl/worksheets/one.xml" => "tablePart r:id=\"T\"",
                    "xl/worksheets/Two.xml" if attachment => "drawing r:id=\"D\"",
                    _ => return xml,
                };
                xml.replace(
                    "</worksheet>",
                    &format!(r#"<{link} xmlns:r="{REL}"/></worksheet>"#),
                )
            },
            &[
                ("xl/tables/t.xml", &table),
                ("xl/worksheets/_rels/one.xml.rels", &links),
                ("xl/charts/c.xml", &chart),
                ("xl/drawings/d.xml", &drawing),
                ("xl/drawings/_rels/d.xml.rels", &drawing_rels),
                ("xl/worksheets/_rels/Two.xml.rels", &visible_rels),
            ],
        )
    };
    assert_eq!(warning(&input("SUM(Costs[Net])", false)).unwrap().0, DIRECT);
    assert_eq!(warning(&input("1", false)), None);
    let (name, text) = warning(&input("1", true)).unwrap();
    assert_eq!(name, DIRECT);
    assert!(text.contains("chart on visible sheet 1"));
    let extended = amended(
        &input("1", true),
        |_, xml| {
            xml.replace(super::CHART, super::CHART_EX).replace(
                &format!("{REL}/chart\""),
                "http://schemas.microsoft.com/office/2014/relationships/chartEx\"",
            )
        },
        &[],
    );
    assert_eq!(warning(&extended).unwrap().0, DIRECT);
    let (name, text) = warning(&input("SUM(Costs)", true)).unwrap();
    assert_eq!(name, DIRECT);
    assert!(text.contains("C3 on visible sheet 1") && text.contains("chart on visible sheet 1"));
}

#[test]
fn recognizes_range_backed_lists_and_sparklines_but_ignores_literal_choices() {
    let input = |extra: &str| {
        amended(
            &sample(
                "1",
                r#"<definedName name="Choices">Payroll!$B$1:$B$3</definedName>"#,
            ),
            |part, xml| {
                if part.ends_with("Two.xml") {
                    xml.replace("</worksheet>", &format!("{extra}</worksheet>"))
                } else {
                    xml
                }
            },
            &[],
        )
    };
    let list = |formula: &str| {
        input(&format!(
            r#"<dataValidation type="list" sqref="D1"><formula1>{formula}</formula1></dataValidation>"#
        ))
    };
    assert_eq!(warning(&list(r#""Choices,Payroll!B1""#)), None);
    assert!(warning(&list("Choices"))
        .unwrap()
        .1
        .contains("drop-down list at D1"));
    let spark = format!(
        r#"<x:sparkline xmlns:x="{}" xmlns:xm="{}"><xm:f>Payroll!B1:B3</xm:f><xm:sqref>D5</xm:sqref></x:sparkline>"#,
        super::X14,
        super::XM
    );
    assert!(warning(&input(&spark))
        .unwrap()
        .1
        .contains("sparkline at D5"));
}

mod chart_data;
mod dependencies;
