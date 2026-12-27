use super::{
    amended, book, content_options, extract_metadata, parse_archive, warning, DIRECT, PARTIAL,
};

fn fixture(rows: &str, names: &str) -> Vec<u8> {
    let data = book("", names, "", "worksheets/Two.xml");
    amended(
        &data,
        |path, xml| match path {
            "xl/worksheets/Two.xml" => xml.replace(r#"<row r="3"></row>"#, rows),
            "xl/worksheets/three.xml" => xml.replace(
                r#"<row r="3"></row>"#,
                r#"<row r="1"><c r="B1"><v>91</v></c></row>"#,
            ),
            _ => xml,
        },
        &[],
    )
}

fn row(cell: &str, formula: &str) -> String {
    let number = cell.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    format!(r#"<row r="{number}"><c r="{cell}"><f>{formula}</f><v>0</v></c></row>"#)
}

fn depends(input: &[u8]) -> String {
    let (name, message) = warning(input).unwrap();
    assert_eq!(name, DIRECT);
    assert_eq!(
        crate::required_change(&extract_metadata(input)).as_deref(),
        Some("acknowledgeHiddenSheetRisk")
    );
    assert!(crate::remove_metadata_bytes(input)
        .unwrap_err()
        .contains("requires approval"));
    message
}

#[test]
fn recalculating_a_visible_formula_can_expose_a_hidden_value_in_a_different_cell() {
    for trigger in ["B2", r#"IF(2=2,"STABLE",$B$1)"#] {
        let rows = format!(
            r#"<row r="2"><c r="B2" t="inlineStr"><is><t>STABLE</t></is></c></row>
            <row r="4"><c r="B4" t="str"><f>{trigger}</f><v>STABLE</v></c></row>
            <row r="5"><c r="B5"><f>IF(ISTEXT(B4),Payroll!B1,0)</f><v>0</v></c></row>"#
        );
        let data = fixture(&rows, "");
        let note = depends(&data);
        assert!(note.contains(
            "B5 on visible sheet 1 links to hidden data. Recalculating B4 can update B5"
        ));
        for private in ["Payroll", "First", "STABLE", "ISTEXT", "B1", "91", "B2"] {
            assert!(!note.contains(private));
        }
        assert!(content_options(&data)[0].blocked.is_some());
        let copy = crate::content::clean(&data, "xlsx", "acknowledgeHiddenSheetRisk", &[]).unwrap();
        assert_eq!(depends(&copy), note);
        for path in [
            "xl/workbook.xml",
            "xl/worksheets/Two.xml",
            "xl/worksheets/three.xml",
        ] {
            assert_eq!(
                parse_archive(&copy).unwrap().read_xml(path).unwrap(),
                parse_archive(&data).unwrap().read_xml(path).unwrap()
            );
        }
    }
}

#[test]
fn indirect_dependencies_follow_coordinates_across_visible_tabs_in_either_order() {
    let base = fixture(&row("D5", "IF(ISTEXT('Last'!$b$4),Payroll!B1,0)"), "");
    let input = amended(
        &base,
        |path, xml| {
            if path.ends_with("four.xml") {
                xml.replace("</sheetData>", &format!("{}</sheetData>", row("B4", "B2")))
            } else {
                xml
            }
        },
        &[],
    );
    let note = depends(&input);
    assert!(
        note.contains("D5 on visible sheet 1")
            && note.contains("Recalculating B4 on visible sheet 2")
    );
    assert!(!note.contains("Last"));
    // The earlier cell is the downstream result.
    let rows = row("A1", "B4+1") + &row("B4", "'Tax &amp; O''Brien'!$A$1");
    let output = depends(&fixture(&rows, ""));
    assert!(
        output.contains("B4 on visible sheet 1") && output.contains("A1 refers to this result")
    );
}

#[test]
fn follows_absolute_names_ranges_and_long_chains_without_evaluation() {
    let names = r#"<definedName name="Trigger">First!$B$4</definedName>"#;
    for arg in [
        "$B4",
        "b$4",
        "First!b4",
        "SUM(A3:C4)",
        "SUM(First!$C$4:$A$3)",
        "Trigger",
    ] {
        let rows = row("B4", "1+2") + &row("B5", arg) + &row("B6", "IF(B5=3,Payroll!B1,0)");
        let note = depends(&fixture(&rows, names));
        assert!(
            note.contains("Recalculating B4 can update B6 through B5"),
            "{arg}: {note}"
        );
        assert!(!note.contains("Trigger"));
    }
    let mut rows = row("A1", "5");
    for i in 2..=200 {
        rows.push_str(&row(&format!("A{i}"), &format!("A{}", i - 1)));
    }
    rows.push_str(&row("A201", "A200+Payroll!A1"));
    let note = depends(&fixture(&rows, ""));
    assert!(note.contains("Recalculating A1 can update A201 through other formulas"));
    assert!(note.len() < 200);
}

#[test]
fn whole_rows_and_columns_stay_on_the_named_sheet() {
    // The second visible sheet also has a formula. Its C6 depends on
    // First!B4. A match at the same coordinates on another tab is unrelated.
    for (refs, trigger) in [
        (
            &[
                "B4", "$B$4", "B3:C5", "C5:A3", "B:B", "$B:$B", "$A:$D", "$D:$B", "4:4", "$4:$4",
                "3:5", "$5:$3",
            ][..],
            true,
        ),
        (&["Last!$C$6", "Last!$C:$C", "Last!$6:$6"][..], true),
        (
            &[
                "F:F",
                "9:9",
                "Last!$B:$B",
                "Last!$4:$4",
                "Payroll!B4",
                "Payroll!B:B",
                "Payroll!4:4",
            ][..],
            false,
        ),
    ] {
        for target in refs {
            let expr = format!(r#"IF(COUNTIF({target},"Target")&gt;0,Payroll!$B$1,0)"#);
            let base = fixture(&(row("B4", "$E$2") + &row("G7", &expr)), "");
            let input = amended(
                &base,
                |path, xml| {
                    if path.ends_with("four.xml") {
                        xml.replace(
                            "</sheetData>",
                            &format!("{}</sheetData>", row("C6", "First!$B$4")),
                        )
                    } else {
                        xml
                    }
                },
                &[],
            );
            let note = depends(&input);
            assert_eq!(
                note.contains("Recalculating B4 can update G7"),
                trigger,
                "{target}: {note}"
            );
            assert_eq!(
                note.contains("through C6 on visible sheet 2"),
                trigger && target.starts_with("Last!"),
                "{target}: {note}"
            );
        }
    }
}

#[test]
fn does_not_turn_hidden_coordinates_quoted_text_or_unrelated_inputs_into_triggers() {
    for expr in [
        "Payroll!B4",
        "SUM(Payroll!A2:B4)",
        "SUM(A4:B)+Payroll!B1",
        "SUM(B:XFE)+Payroll!B1",
        "SUM(0:4)+Payroll!B1",
        "IF(B1=2,Payroll!B1,0)",
        r#"IF("B4"="B4",Payroll!B1,0)"#,
        "SUM(First!C3:D4)+Payroll!B1",
        "SUM(Last!B4:B5)+Payroll!B1",
        "SUM(First:Last!B4)",
        "Payroll!B1+[1]First!B4",
        "Payroll!B1+LOG10(10)",
        "Payroll!B1+Table1[B4]",
        "Payroll!B1+LET(Trigger,1,Trigger)",
    ] {
        let rows = row("B4", "B2") + &row("B5", expr) + &row("LOG10", "1+1");
        let msg = depends(&fixture(
            &rows,
            r#"<definedName name="Trigger">First!$B$4</definedName>"#,
        ));
        assert!(
            !msg.contains("B4") && !msg.contains("LOG10"),
            "{expr}: {msg}"
        );
    }
    let local = fixture(&(row("B4", "B2") + &row("B5", "IF(ISTEXT(B4),91,0)")), "");
    assert!(warning(&local).is_none());
    let inactive = fixture(
        &(row("B4", "IF(1=2,Payroll!B1,0)") + &row("B5", "B4+1")),
        "",
    );
    assert!(warning(&inactive).is_none());
    assert!(crate::remove_metadata_bytes(&inactive).is_ok());
}

#[test]
fn matching_previews_can_disclose_a_value_or_an_empty_text_test() {
    let value = "can display a hidden cell’s value";
    let label = "can use a label to reveal whether a hidden cell equals empty text";
    for (formula, effect) in [
        ("Payroll!B1", value),
        ("'Tax &amp; O''Brien'!$A$4", value),
        (r#"IF(Payroll!B1="","","PUBLIC")"#, label),
        (
            r#"if( "" = 'Tax &amp; O''Brien'!A$4, "PUBLIC", "" )"#,
            label,
        ),
        (r#"IF(Payroll!$B1&lt;&gt;"","PUBLIC","")"#, label),
        (r#"IF(""&lt;&gt;Payroll!$B$1,"","PUBLIC")"#, label),
    ] {
        for saved in ["PUBLIC", "0", "91", "Private"] {
            let first =
                format!(r#"<row r="4"><c r="B4" t="str"><f>{formula}</f><v>{saved}</v></c></row>"#);
            for (extra, downstream) in [
                (String::new(), false),
                (row("D9", "2+3"), false),
                (row("C5", "ISNUMBER(B4)"), true),
            ] {
                let input = fixture(&(first.clone() + &extra), "");
                let message = depends(&input);
                assert!(
                    message.contains(&format!("B4 on visible sheet 1 {effect}")),
                    "{message}"
                );
                assert_eq!(message.contains("C5 refers to this result"), downstream);
                assert!(!message.contains("can affect"), "{message}");
                for private in [
                    "Payroll", "Brien", "B1", "A4", "PUBLIC", "Private", "91", "ISNUMBER",
                ] {
                    assert!(!message.contains(private), "{message}");
                }
                let approved =
                    crate::content::clean(&input, "xlsx", "acknowledgeHiddenSheetRisk", &[])
                        .unwrap();
                assert_eq!(depends(&approved), message);
                assert!(content_options(&input)
                    .iter()
                    .all(|option| option.blocked.is_some()));
            }
        }
    }
}

#[test]
fn only_describe_a_whole_direct_link_or_a_definite_label_test() {
    let unknown = fixture(&row("B4", "Payroll!DefinedName"), "");
    assert_eq!(warning(&unknown).unwrap().0, PARTIAL);
    assert!(crate::remove_metadata_bytes(&unknown).is_err());
    for expr in [
        r#"IF(Payroll!B1="","SAME","SAME")"#,
        r#"IF(Payroll!B1="","","")"#,
        r#"IF(Payroll!B1="","","  ")"#,
        r#"IF(Payroll!B1="","","_x0020_")"#,
        r#"IF(Payroll!B1="","","Yes")&amp;"" "#,
        r#"IF(Payroll!B1="","",Payroll!A1)"#,
        r#"IF(Payroll!B1="word","","Label")"#,
        r#"IF(Payroll!B1=0,"","Label")"#,
        r#"IF(Payroll!B1="",0,1)"#,
        r#"IF(First!B1="","Payroll!A1",Payroll!B2)"#,
        r#"IF(Payroll!B1:B2="","","Label")"#,
        "Payroll!A1:B4",
        "SUM(Payroll!B1)",
        "First!A1+Payroll!B1",
    ] {
        let sample = fixture(&row("B4", expr), "");
        assert_eq!(warning(&sample).unwrap().0, DIRECT, "{expr}");
        let msg = depends(&sample);
        assert!(
            !msg.contains("equals empty text") && !msg.contains("can display a hidden cell"),
            "{expr}: {msg}"
        );
        assert!(!msg.contains("Payroll"));
    }
    for expr in [
        r#"IF(First!B1="","","Label")"#,
        r#""Payroll!B1""#,
        "First!A1",
    ] {
        assert!(warning(&fixture(&row("B4", expr), "")).is_none());
    }
    for rows in [
        row("B4", "Payroll!B1") + &row("B5", "INDIRECT(A1)"),
        row("B4", "Payroll!B1") + &row("B4", "First!A1"),
        row("B4", "Payroll!B1").replace("<f>", r#"<f t="array" ref="B4">"#),
        row("B4", "Payroll!B1").replace("r=\"4\"", "r=\"3\""),
        row("B4", "Payroll!B1").replace("B4", "Private"),
    ] {
        let input = fixture(&rows, "");
        assert_eq!(warning(&input).unwrap().0, DIRECT, "{rows}");
        let msg = depends(&input);
        assert!(
            !msg.contains("can display a hidden cell") && !msg.contains("Private"),
            "{msg}"
        );
    }
}

#[test]
fn ambiguous_or_incomplete_dependencies_never_cancel_a_hold() {
    for rows in [
        row("B4", "B5") + &row("B5", "B4+Payroll!B1"),
        row("B4", "B2") + &row("B5", "SUM(B:B)+Payroll!B1"),
        row("B4", "1") + &row("B4", "2") + &row("B5", "B4+Payroll!B1"),
        row("B4", "1") + &row("B5", "B4+Payroll!B1") + &row("B6", "INDIRECT(A2)"),
        row("B4", "1").replace("r=\"4\"", "r=\"3\"") + &row("B5", "B4+Payroll!B1"),
        row("B4", "1").replace("<f>", r#"<f t="array" ref="B4">"#) + &row("B5", "B4+Payroll!B1"),
    ] {
        let msg = depends(&fixture(&rows, ""));
        assert!(!msg.contains("Recalculating B4"), "{msg}");
    }
    let unresolved = fixture(
        &(row("B4", "B2") + &row("B5", "IF(ISTEXT(B4),INDIRECT(A2),0)")),
        "",
    );
    assert_eq!(warning(&unresolved).unwrap().0, PARTIAL);
    assert!(crate::remove_metadata_bytes(&unresolved).is_err());
}

#[test]
fn large_or_dense_reference_sets_fall_back_to_the_original_warning() {
    let fallback = |rows: &str| {
        let msg = depends(&fixture(rows, ""));
        assert!(msg.contains("Check A2 on visible sheet 1"));
        assert!(!msg.contains("Recalculating A1"));
    };
    let base = row("A1", "1") + &row("A2", "A1+Payroll!B1");
    let mut rows = base.clone();
    for i in 3..=260 {
        rows.push_str(&row(&format!("A{i}"), "1"));
    }
    // 260 x 260 visits to actual cells, with no circular references.
    for i in 261..=520 {
        rows.push_str(&row(&format!("A{i}"), "SUM(A1:XFD260)"));
    }
    fallback(&rows);
    for (count, expr) in [
        (4100, "1".to_owned()),
        (20, format!("SUM({}0)", "B1,".repeat(900))),
        (12, format!(r#""{}""#, "x".repeat(24_000))),
    ] {
        let mut rows = base.clone();
        for i in 3..=count + 2 {
            rows.push_str(&row(&format!("A{i}"), &expr));
        }
        fallback(&rows);
    }
}
