use super::*;

const BOOK: &str = "xl/workbook.xml";
const THEME: &str = "xl/theme/custom.xml";
const SHEET: &str = "xl/worksheets/public.xml";
const VERSION: &str = "<s:fileVersion appName='Writer &amp; Co.' lastEdited='7' lowestEdited='6' rupBuild='8213'></s:fileVersion>";
const LABEL: &str = "Café &amp; 芸術 &#x1f3a8;";
const RID: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

fn fixture(record: &str, name: &str, edit: (&str, &str)) -> Vec<u8> {
    let ns = crate::ooxml::formulas::XL;
    let draw = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let palette = [
        "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5",
        "accent6", "hlink", "folHlink",
    ]
    .iter()
    .map(|tag| format!(r#"<{tag}><srgbClr val="008899"><tint val="68000"/></srgbClr></{tag}>"#))
    .collect::<String>();
    let xml = [
        (
            "[Content_Types].xml",
            format!(
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
            <Override PartName="/{BOOK}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
            <Override PartName="/{THEME}" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
            <Override PartName="/{SHEET}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
            <Override PartName="/xl/worksheets/other.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
            </Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"<Relationships xmlns="{REL}"><Relationship Id="w" Type="{RID}/officeDocument" Target="/{BOOK}"/></Relationships>"#
            ),
        ),
        (
            BOOK,
            format!(
                r#"<s:workbook xmlns:s="{ns}" xmlns:r="{RID}">{record}
          <s:workbookPr codeName="ThisWorkbook" date1904="1" defaultThemeVersion="124226"/>
          <s:sheets><s:sheet name="Summary" r:id="a" sheetId="1"/><s:sheet name="Data" r:id="b" state="veryHidden" sheetId="2"/></s:sheets>
          <s:calcPr calcId="191029" calcMode="manual" fullCalcOnLoad="0"/></s:workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                r#"<Relationships xmlns="{REL}">
          <Relationship Id="a" Type="{RID}/worksheet" Target="worksheets/public.xml"/>
          <Relationship Id="b" Type="{RID}/worksheet" Target="worksheets/other.xml"/>
          <Relationship Id="c" Type="{RID}/theme" Target="theme/custom.xml"/></Relationships>"#
            ),
        ),
        (
            THEME,
            format!(
                r#"<theme xmlns="{draw}" name="Independent theme"><themeElements>
          <clrScheme name = '{name}'>{palette}</clrScheme><fontScheme name="Fonts"/><fmtScheme name="Styles"/>
          </themeElements><extraClrSchemeLst/></theme>"#
            ),
        ),
        (
            SHEET,
            format!(
                r#"<worksheet xmlns="{ns}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{LABEL}</t></is></c></row></sheetData></worksheet>"#
            ),
        ),
        (
            "xl/worksheets/other.xml",
            format!(r#"<worksheet xmlns="{ns}"><sheetData/></worksheet>"#),
        ),
    ];
    let changed = xml.map(|(k, s)| {
        (
            k,
            if edit.0.is_empty() {
                s
            } else {
                s.replace(edit.0, edit.1)
            },
        )
    });
    stored_zip(
        &changed
            .iter()
            .map(|(k, s)| (*k, s.as_bytes()))
            .collect::<Vec<_>>(),
    )
}

#[test]
fn edits_are_independent_and_exact_even_with_escaped_names_and_unusual_prefixes() {
    let input = fixture(VERSION, LABEL, ("", ""));
    let standard = crate::remove_metadata_bytes(&input).unwrap();
    let book = part(&input, BOOK);
    let theme = part(&input, THEME);
    assert_eq!(part(&standard, BOOK), book);
    assert_eq!(part(&standard, THEME), theme);
    for (actions, v, p) in [
        (vec![(RemoveWorkbookVersion, 1)], true, false),
        (vec![(RenameColorScheme, 1)], false, true),
        (
            vec![(RenameColorScheme, 1), (RemoveWorkbookVersion, 1)],
            true,
            true,
        ),
    ] {
        let output = edited(&input, &actions);
        assert_eq!(
            part(&output, BOOK),
            if v {
                book.replace(VERSION, "")
            } else {
                book.clone()
            }
        );
        assert_eq!(
            part(&output, THEME),
            if p {
                theme.replace(LABEL, "Colors")
            } else {
                theme.clone()
            }
        );
        for path in [
            SHEET,
            "xl/worksheets/other.xml",
            "xl/_rels/workbook.xml.rels",
        ] {
            assert_eq!(part(&input, path), part(&output, path));
        }
        let meta = crate::ooxml::extract_metadata(&output);
        for (label, kept) in [("Workbook version", !v), ("Color scheme name", !p)] {
            assert_eq!(kept, meta.metadata_found.iter().any(|m| m.name == label));
        }
        assert!(meta
            .metadata_found
            .iter()
            .all(|m| !m.value.contains("Writer &") && !m.value.contains("Café")));
    }
}

#[test]
fn version_never_removes_a_code_project_or_an_unrecognized_record() {
    for record in [
        r#"<s:fileVersion appName="xl" codeName="{12345678-90AB-CDEF-1234-567890ABCDEF}"/>"#,
        r#"<s:fileVersion s:appName="Private"/>"#,
        r#"<s:fileVersion appName="xl" flag="extra"/>"#,
        r#"<s:fileVersion><s:extLst/></s:fileVersion>"#,
        r#"<s:fileVersion appName="xl"><!--keep--></s:fileVersion>"#,
        r#"<s:fileVersion appName="xl"/><s:fileVersion appName="Calc"/>"#,
        r#"<fileVersion xmlns="urn:other" appName="Private"/>"#,
        r#"<s:extLst><s:fileVersion appName="xl"/></s:extLst>"#,
    ] {
        let data = fixture(record, LABEL, ("", ""));
        blocked(&data, RemoveWorkbookVersion);
        assert_eq!(
            part(&edited(&data, &[(RenameColorScheme, 1)]), BOOK),
            part(&data, BOOK)
        );
    }
}

#[test]
fn only_one_linked_primary_color_scheme_is_eligible() {
    let extra = "<extraClrSchemeLst><extraClrScheme><clrScheme name='other'/></extraClrScheme></extraClrSchemeLst>";
    for change in [
        ("name = 'Private'", ""),
        ("Independent theme", "Private"),
        ("<extraClrSchemeLst/>", extra),
        ("accent6", "missing"),
        ("drawingml/2006/main", "drawingml/other"),
        ("theme/custom.xml\"/>", "theme/missing.xml\"/>"),
        (
            "Target=\"theme/custom.xml\"",
            "TargetMode=\"External\" Target=\"theme/custom.xml\"",
        ),
        ("/theme\" Target", "/themeOverride\" Target"),
        ("officedocument.theme+xml", "officedocument.other+xml"),
        ("Id=\"c\"", "Id=\"b\""),
        ("Id=\"c\"", "Id=\"\""),
    ] {
        let data = fixture(VERSION, "Private", change);
        blocked(&data, RenameColorScheme);
        assert_eq!(
            part(&edited(&data, &[(RemoveWorkbookVersion, 1)]), THEME),
            part(&data, THEME)
        );
    }
    for (label, record) in [
        ("Office", ""),
        ("Colors", "<s:fileVersion/>"),
        ("", "<s:fileVersion appName=''/>"),
    ] {
        let input = fixture(record, label, ("", ""));
        assert!(content_options(&input)
            .iter()
            .all(|s| s.action == RemoveHiddenSheets));
        for action in [RemoveWorkbookVersion, RenameColorScheme] {
            assert!(clean(&input, "xlsx", "", &[Selection { action, count: 1 }]).is_err());
        }
    }
}

#[test]
fn both_changes_require_a_standard_workbook_without_signatures_or_macro_types() {
    for change in [
        (r#"Id="w""#, ""),
        (r#"Id="w""#, r#"Id="""#),
        (
            "spreadsheetml.sheet.main+xml",
            "spreadsheetml.sheet.macroEnabled.main+xml",
        ),
        (
            "/officeDocument\" Target",
            "/digital-signature/origin\" Target",
        ),
        ("Target=\"/xl/workbook.xml\"", "Target=\"/xl/other.xml\""),
        (
            "</Types>",
            "<Override PartName='/x' ContentType='application/vnd.ms-office.vbaProject'/></Types>",
        ),
        (
            "</Types>",
            "<Override PartName='/xl/workbook.xml' ContentType='other'/></Types>",
        ),
    ] {
        let data = fixture(VERSION, LABEL, change);
        blocked(&data, RemoveWorkbookVersion);
        blocked(&data, RenameColorScheme);
    }
}

#[test]
fn plain_sheet_removal_composes_with_both_options_but_never_with_risk_approval() {
    let input = fixture(VERSION, "LibreOffice", ("", ""));
    let all = [
        (RemoveHiddenSheets, 1),
        (RemoveWorkbookVersion, 1),
        (RenameColorScheme, 1),
    ];
    let copy = edited(&input, &all);
    assert_eq!(part(&copy, SHEET), part(&input, SHEET));
    assert!(!parse_archive(&copy)
        .unwrap()
        .has_entry("xl/worksheets/other.xml"));
    assert!(!part(&copy, BOOK).contains("fileVersion"));
    assert_eq!(
        part(&copy, THEME),
        part(&input, THEME).replace("LibreOffice", "Colors")
    );
    let mut selected = all.map(|(action, count)| Selection { action, count });
    assert!(clean(
        &input,
        "xlsx",
        crate::ACKNOWLEDGE_HIDDEN_SHEET_RISK,
        &selected
    )
    .is_err());
    for i in 0..2 {
        selected[2] = selected[i];
        assert!(clean(&input, "xlsx", "", &selected).is_err());
    }
}
