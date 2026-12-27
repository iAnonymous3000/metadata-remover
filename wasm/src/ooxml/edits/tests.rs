use super::*;
use crate::content::{clean, Action::*};
use crate::ooxml::tests::stored_zip;

fn edited(bytes: &[u8], actions: &[(Action, usize)]) -> Vec<u8> {
    let selected: Vec<_> = actions
        .iter()
        .map(|&(action, count)| Selection { action, count })
        .collect();
    let result = clean(bytes, &crate::detect_file_type(bytes), "", &selected).unwrap();
    for item in content_options(&result) {
        assert!(!selected.iter().any(|s| s.action == item.action));
    }
    assert_eq!(result, crate::remove_metadata_bytes(&result).unwrap());
    result
}

fn part(bytes: &[u8], name: &str) -> String {
    xml(&parse_archive(bytes).unwrap(), name).unwrap()
}

fn blocked(bytes: &[u8], action: Action) {
    assert!(content_options(bytes)
        .iter()
        .any(|c| c.action == action && c.blocked.is_some() && c.count == 0));
    assert!(clean(
        bytes,
        &crate::detect_file_type(bytes),
        "",
        &[Selection { action, count: 1 }]
    )
    .is_err());
}

#[test]
fn powerpoint_keeps_slide_names_titles_other_descriptions_and_page_fields() {
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
      <p:pic><p:nvPicPr><p:cNvPr id="2" name="Picture" descr="old&amp;new.JpG" title="Garden"/></p:nvPicPr></p:pic>
      <p:pic><p:nvPicPr><p:cNvPr id="3" descr="Bee on flower"/></p:nvPicPr></p:pic>
      <p:sp><p:txBody>Slide words</p:txBody></p:sp></p:sld>"#;
    let notes = r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
       <p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
       <p:txBody><a:p><a:r><a:t>Personal</a:t></a:r></a:p><a:p><a:r><a:t>reminder</a:t></a:r></a:p></p:txBody></p:sp>
       <p:sp><p:nvSpPr><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr>
       <p:txBody><a:p><a:fld type="slidenum"><a:t>7</a:t></a:fld></a:p></p:txBody></p:sp></p:notes>"#;
    let s = "ppt/slides/slide1.xml";
    let n = "ppt/notesSlides/notesSlide1.xml";
    let package = |note: &str| {
        stored_zip(&[
            ("[Content_Types].xml", b"<Types/>"),
            ("ppt/presentation.xml", b"<presentation/>"),
            (s, slide.as_bytes()),
            (n, note.as_bytes()),
        ])
    };
    let file = package(notes);
    let ordinary = edited(&file, &[]);
    assert_eq!(part(&ordinary, s), slide);
    assert_eq!(part(&ordinary, n), notes);
    let note = (RemoveSpeakerNotes, 1);
    let alt = (RemovePictureDescriptions, 1);
    let one = edited(&file, &[note]);
    assert_eq!(part(&one, s), slide);
    assert_eq!(part(&edited(&file, &[alt]), n), notes);
    let both = edited(&file, &[note, alt]);
    assert_eq!(both, edited(&file, &[alt, note]));
    assert_eq!(
        part(&both, s),
        slide.replace(r#"descr="old&amp;new.JpG""#, "")
    );
    let result = part(&both, n);
    assert!(result.contains("<p:txBody><a:p></a:p></p:txBody>"));
    assert!(result.contains(">7<") && !result.contains("Personal") && !result.contains("reminder"));
    assert!(!crate::extract_metadata_info(&both)
        .metadata_found
        .iter()
        .any(|e| e.name == "Presenter notes"));
    blocked(
        &package(&notes.replace("type=\"body\"", "type=\"obj\"")),
        RemoveSpeakerNotes,
    );
    blocked(
        &package(&notes.replace("<a:r>", "<a:r><a:fld/>")),
        RemoveSpeakerNotes,
    );
}

#[test]
fn powerpoint_clears_paragraph_breaks_only_in_selected_note_bodies() {
    // PowerPoint reports "Has Notes" even for two entirely empty paragraphs.
    let path = "ppt/notesSlides/notesSlide1.xml";
    let xml = r#"<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
        xmlns:d="http://schemas.openxmlformats.org/drawingml/2006/main">
        <p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
        <p:txBody><d:bodyPr/><d:lstStyle/><d:p/><d:p><d:r><d:t>first</d:t></d:r></d:p>
        <d:p><d:r><d:t>second</d:t></d:r></d:p><d:p/></p:txBody></p:sp>
        <p:sp><p:nvSpPr><p:nvPr><p:ph type="ftr"/></p:nvPr></p:nvSpPr>
        <p:txBody><d:bodyPr/><d:p><d:r><d:t>keep</d:t></d:r></d:p><d:p/></p:txBody></p:sp>
        <p:clrMapOvr><d:masterClrMapping/></p:clrMapOvr></p:notes>"#;
    let presentation = br#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:notesMasterIdLst><p:notesMasterId r:id="rId8"/></p:notesMasterIdLst></p:presentation>"#;
    let file = stored_zip(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("ppt/presentation.xml", presentation),
        (path, xml.as_bytes()),
    ]);
    assert_eq!(part(&edited(&file, &[]), path), xml);
    let result = edited(&file, &[(RemoveSpeakerNotes, 1)]);
    assert_eq!(
        part(&result, "ppt/presentation.xml").as_bytes(),
        presentation
    );
    let notes = part(&result, path);
    let doc = parse(&notes).unwrap();
    let bodies: Vec<_> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "txBody")
        .collect();
    assert_eq!(bodies.len(), 2);
    let paragraphs = |n: &Node<'_, '_>| n.children().filter(|c| c.tag_name().name() == "p").count();
    assert_eq!(paragraphs(&bodies[0]), 1);
    assert_eq!(paragraphs(&bodies[1]), 2);
    assert!(notes.contains("<d:bodyPr/><d:lstStyle/><d:p/>"));
    assert!(notes.contains("<p:clrMapOvr><d:masterClrMapping/></p:clrMapOvr>"));
    assert!(notes.contains(">keep<") && !notes.contains("first") && !notes.contains("second"));
}

fn odf(kind: &str, body: &str) -> Vec<u8> {
    let mime = format!("application/vnd.oasis.opendocument.{kind}");
    let doc = format!(
        r#"<o:document-content xmlns:o="{OFFICE}" xmlns:t="{TEXT}"
       xmlns:d="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
       xmlns:p="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"
       xmlns:g="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
       xmlns:b="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
       xmlns:s="urn:oasis:names:tc:opendocument:xmlns:style:1.0">{body}</o:document-content>"#
    );
    stored_zip(&[("mimetype",mime.as_bytes()),(CONTENT,doc.as_bytes()),
        ("Thumbnails/thumbnail.png",b"stale preview"),
        ("META-INF/manifest.xml",br#"<m:manifest xmlns:m="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
        <m:file-entry m:full-path="Thumbnails/thumbnail.png"/><m:file-entry m:full-path="content.xml"/></m:manifest>"#)])
}

#[test]
fn impress_uses_namespaces_and_drops_only_the_selected_content_and_cached_preview() {
    let doc = r#"<o:body><o:presentation><d:page><d:frame><d:image/><g:desc>Team.png</g:desc></d:frame>
        <d:frame><d:image/><g:desc>Useful description</g:desc><g:title>Keep</g:title></d:frame>
        <p:notes><d:frame p:class="notes"><d:text-box><t:p><t:span>Notes</t:span></t:p></d:text-box></d:frame>
        <d:frame p:class="page-number"><d:text-box><t:p><t:page-number>3</t:page-number></t:p></d:text-box></d:frame></p:notes>
        </d:page></o:presentation></o:body>"#;
    let file = odf("presentation", doc);
    let alt = (RemovePictureDescriptions, 1);
    let notes = (RemoveSpeakerNotes, 1);
    let ordinary = edited(&file, &[]);
    assert!(part(&ordinary, CONTENT).contains(doc));
    assert!(parse_archive(&ordinary)
        .unwrap()
        .has_entry("Thumbnails/thumbnail.png"));
    assert!(part(&edited(&file, &[alt]), CONTENT).contains("Notes"));
    assert!(part(&edited(&file, &[notes]), CONTENT).contains("Team.png"));
    let both = edited(&file, &[alt, notes]);
    let after = part(&both, CONTENT);
    assert!(
        after.contains("Useful description") && after.contains("Keep") && after.contains(">3<")
    );
    assert!(!after.contains("Team.png") && !after.contains("Notes"));
    assert!(!parse_archive(&both)
        .unwrap()
        .has_entry("Thumbnails/thumbnail.png"));
    assert!(!part(&both, "META-INF/manifest.xml").contains("Thumbnails/"));
    let reused = doc.replace(
        "<d:image/>",
        r#"<d:image href="Thumbnails/thumbnail.png"/>"#,
    );
    let reused = odf("presentation", &reused);
    blocked(&reused, RemovePictureDescriptions);
    blocked(&reused, RemoveSpeakerNotes);
    let extra = doc.replace("</p:notes>", "<d:frame><d:image/></d:frame></p:notes>");
    let copy = edited(&odf("presentation", &extra), &[notes]);
    assert!(crate::extract_metadata_info(&copy)
        .metadata_found
        .iter()
        .any(|item| item.name == "Presenter notes"));
    blocked(
        &odf("presentation", &doc.replace("Notes", "<t:a>Notes</t:a>")),
        RemoveSpeakerNotes,
    );
}

#[test]
fn impress_reviewer_approval_is_separate_from_notes_consent() {
    let slide = r#"<o:body><o:presentation><d:page><p:notes><d:frame p:class="notes"><d:text-box>
        <t:p>Personal notes</t:p></d:text-box></d:frame></p:notes>
        <t:tracked-changes><t:changed-region xml:id="x"><t:deletion><o:change-info>
        <dc:creator xmlns:dc="http://purl.org/dc/elements/1.1/">Alice</dc:creator></o:change-info>
        <t:p>Previous text</t:p></t:deletion></t:changed-region></t:tracked-changes></d:page></o:presentation></o:body>"#;
    let file = odf("presentation", slide);
    let only_notes = edited(&file, &[(RemoveSpeakerNotes, 1)]);
    assert!(part(&only_notes, CONTENT).contains("Alice"));
    let both = clean(
        &file,
        "odp",
        crate::REPLACE_ODF_REVIEWERS,
        &[Selection {
            action: RemoveSpeakerNotes,
            count: 1,
        }],
    )
    .unwrap();
    let xml = part(&both, CONTENT);
    assert!(xml.contains("Reviewer 1") && xml.contains("Previous text"));
    assert!(!xml.contains("Alice") && !xml.contains("Personal notes"));
}

#[test]
fn writer_accepts_matched_changes_but_preserves_recording_and_inserted_text() {
    let body = r#"<o:body><o:text><t:tracked-changes t:track-changes="true">
       <t:changed-region xml:id="a"><t:deletion><o:change-info><t:p>Reason</t:p></o:change-info><t:p>Prior</t:p></t:deletion></t:changed-region>
       <t:changed-region t:id="b"><t:insertion><o:change-info/></t:insertion></t:changed-region></t:tracked-changes>
       <t:p>Before<t:change t:change-id="a"/> <t:change-start t:change-id="b"/>accepted<t:change-end t:change-id="b"/> after</t:p></o:text></o:body>"#;
    let file = odf("text", body);
    let ordinary = edited(&file, &[]);
    assert!(part(&ordinary, CONTENT).contains("Prior"));
    let accepted = edited(&file, &[(AcceptOdtChanges, 2)]);
    let text = part(&accepted, CONTENT);
    assert!(text.contains("Before accepted after") && text.contains("track-changes=\"true\""));
    assert!(!text.contains("Reason") && !text.contains("Prior") && !text.contains("change-id"));
    assert!(!crate::extract_metadata_info(&accepted)
        .metadata_found
        .iter()
        .any(|e| e.name.starts_with("Tracked changes")));
    for invalid in [
        body.replace("track-changes=", "protection-key="),
        body.replace("Prior", "<d:image/>"),
        body.replace("deletion", "format-change"),
        body.replace("Before", "Before<t:change/>"),
        body.replace("change-end", "change-start"),
        body.replace("change-id=\"a\"", "change-id=\"z\""),
    ] {
        blocked(&odf("text", &invalid), AcceptOdtChanges);
    }
}

#[test]
fn calc_does_not_treat_disabled_headers_as_hidden_sheets() {
    for (properties, hidden) in [
        (r#"<s:header-left s:display="false"/>"#, false),
        (r#"<s:table-properties b:display="false"/>"#, true),
    ] {
        let styles = format!(
            r#"<styles xmlns:s="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:b="urn:oasis:names:tc:opendocument:xmlns:table:1.0">{properties}</styles>"#
        );
        let file = stored_zip(&[
            (
                "mimetype",
                b"application/vnd.oasis.opendocument.spreadsheet",
            ),
            (CONTENT, b"<content/>"),
            ("styles.xml", styles.as_bytes()),
        ]);
        assert_eq!(
            crate::extract_metadata_info(&file)
                .metadata_found
                .iter()
                .any(|e| e.name == "Hidden content"),
            hidden
        );
    }
}

#[test]
fn calc_removes_hidden_tables_without_touching_visible_cells_or_all_sheets() {
    let doc = r#"<o:automatic-styles><s:style s:name="invisible" s:family="table"><s:table-properties b:display="false"/></s:style></o:automatic-styles>
       <o:body><o:spreadsheet><b:table b:name="Public"><b:table-row><b:table-cell><t:p>15</t:p></b:table-cell></b:table-row></b:table>
       <b:table b:style-name="invisible" b:name="Private"/><b:table b:style-name="invisible" b:name="Also hidden"/></o:spreadsheet></o:body>"#;
    let file = odf("spreadsheet", doc);
    assert!(crate::extract_metadata_info(&file)
        .metadata_found
        .iter()
        .any(|e| e.name == "Hidden content"));
    let text = part(&edited(&file, &[(RemoveHiddenSheets, 2)]), CONTENT);
    assert!(text.contains("Public") && text.contains(">15<"));
    assert!(
        !text.contains("invisible") && !text.contains("Private") && !text.contains("Also hidden")
    );
    for invalid in [
        doc.replace("b:name=\"Public\"", "b:name=\"Public\" b:display=\"false\""),
        doc.replace("b:display=\"false\"", "b:display=\"0\""),
        doc.replace("o:automatic-styles", "o:styles"),
        doc.replace(
            "b:display=\"false\"",
            "b:display=\"false\"/><s:table-properties b:display=\"true\"",
        ),
        doc.replace("<t:p>15", "<b:named-range/><t:p>15"),
        doc.replace("<b:table-cell>", "<b:table-cell b:formula=\"of:=1\">"),
        doc.replace(
            "b:name=\"Private\"",
            "b:name=\"Private\" b:protected=\"true\"",
        ),
    ] {
        blocked(&odf("spreadsheet", &invalid), RemoveHiddenSheets);
    }
}

#[test]
fn excel_remaps_view_and_shared_strings_including_strings_used_on_both_sheets() {
    let ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let r = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let book = format!(
        r#"<workbook xmlns="{ns}" xmlns:r="{r}"><bookViews><workbookView activeTab="1" firstSheet="1"/></bookViews>
        <sheets><sheet state="veryHidden" name="Secret" sheetId="4" r:id="r1"/>
        <sheet name="Public" sheetId="6" r:id="r2"/></sheets></workbook>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Type="{r}/worksheet" Target="worksheets/first.xml" Id="r1"/>
        <Relationship Type="{r}/worksheet" Target="/xl/worksheets/second.xml" Id="r2"/>
        <Relationship Type="{r}/sharedStrings" Target="sharedStrings.xml" Id="r3"/></Relationships>"#
    );
    let types=br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
        <Override PartName="/xl/worksheets/first.xml"/><Override PartName="/xl/worksheets/second.xml"/></Types>"#;
    let strings = format!(
        r#"<sst xmlns="{ns}" count="4" uniqueCount="3"><si><t>Hidden</t></si><si><t>Shared</t></si><si><t>Visible</t></si></sst>"#
    );
    let sheet = |i| {
        format!(
            r#"<worksheet xmlns="{ns}"><sheetData><row><c t="s"><v>1</v></c><c t="s"><v>{i}</v></c></row></sheetData></worksheet>"#
        )
    };
    let a = "xl/worksheets/first.xml";
    let b = "xl/worksheets/second.xml";
    let index = "xl/workbook.xml";
    let links = "xl/_rels/workbook.xml.rels";
    let content_types = "[Content_Types].xml";
    let package = |workbook: &str, references: &str, visible: &str| {
        stored_zip(&[
            (content_types, types),
            (index, workbook.as_bytes()),
            (links, references.as_bytes()),
            ("xl/sharedStrings.xml", strings.as_bytes()),
            (a, sheet(0).as_bytes()),
            (b, visible.as_bytes()),
        ])
    };
    let file = package(&book, &rels, &sheet(2));
    assert!(part(&edited(&file, &[]), "xl/sharedStrings.xml").contains("Hidden"));
    let result = edited(&file, &[(RemoveHiddenSheets, 1)]);
    assert!(!parse_archive(&result).unwrap().has_entry(a));
    assert!(
        !part(&result, links).contains("first.xml")
            && !part(&result, content_types).contains("first.xml")
    );
    let workbook = part(&result, index);
    assert!(
        !workbook.contains("Secret")
            && workbook.contains("sheetId=\"6\"")
            && workbook.contains("activeTab=\"0\" firstSheet=\"0\"")
    );
    assert!(part(&result, "xl/sharedStrings.xml")
        .contains(r#"count="2" uniqueCount="2"><si><t>Shared</t></si><si><t>Visible</t>"#));
    assert!(part(&result, b).contains(r#"<v>0</v></c><c t="s"><v>1</v>"#));
    for invalid in [
        package(&book, &rels, &sheet(4)),
        package(
            &book.replace("</workbook>", "<extLst/></workbook>"),
            &rels,
            &sheet(2),
        ),
        package(&book, &rels.replace("second.xml", "first.xml"), &sheet(2)),
        package(
            &book.replace(
                "<sheets>",
                "<definedNames><definedName/></definedNames><sheets>",
            ),
            &rels,
            &sheet(2),
        ),
        package(
            &book,
            &rels,
            &sheet(2).replace("<row>", "<row><c><f>INDIRECT(A2)</f></c>"),
        ),
        package(
            &book,
            &rels,
            &sheet(2).replace("<row>", "<row><c><f>Secret!A1</f></c>"),
        ),
    ] {
        blocked(&invalid, RemoveHiddenSheets);
    }
}

mod workbook_fields;
