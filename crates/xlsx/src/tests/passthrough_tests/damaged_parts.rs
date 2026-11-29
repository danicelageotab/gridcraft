//! Kept parts whose zip entry is empty or can't be read. A part whose directory entry declares no
//! bytes is an empty part (Excel and other producers write an empty thumbnail that way, some as a
//! deflate entry with no stream at all) and is kept as one. An entry that can't be decoded is
//! dropped with a warning that names it, and costs the package's decompression budget only what
//! was read of it: the parts read after it (the document properties) are still read.

use super::*;
use crate::testing::{Entry, damaged_zip};

const TY_THUMBNAIL: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail";
const CORE_TYPE: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
const CORE: &str = r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Budget</dc:title><cp:revision>7</cp:revision></cp:coreProperties>"#;
const APP: &str = r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Application>Microsoft Excel</Application><Manager>Ann</Manager></Properties>"#;
const TYPES: &str = r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="wmf" ContentType="image/x-wmf"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#;
const THUMBNAIL: &str = "docProps/thumbnail.wmf";

/// A package whose thumbnail is the entry `thumbnail` (listed first, before the properties parts
/// that are read after it).
fn package_with_thumbnail(thumbnail: Entry<'_>) -> Vec<u8> {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let sheet =
        format!(r#"<?xml version="1.0"?><worksheet xmlns="{NS_MAIN}"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#);
    let root = rels(&[
        ("rId1", "officeDocument", "xl/workbook.xml"),
        ("rId2", TY_THUMBNAIL, THUMBNAIL),
        ("rId3", CORE_TYPE, "docProps/core.xml"),
        ("rId4", "extended-properties", "docProps/app.xml"),
    ]);
    let wb_rels = rels(&[("rId1", "worksheet", "worksheets/sheet1.xml")]);
    damaged_zip(&[
        Entry::Intact("[Content_Types].xml", TYPES.as_bytes()),
        Entry::Intact("_rels/.rels", root.as_bytes()),
        thumbnail,
        Entry::Intact("docProps/core.xml", CORE.as_bytes()),
        Entry::Intact("docProps/app.xml", APP.as_bytes()),
        Entry::Intact("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        Entry::Intact("xl/workbook.xml", workbook.as_bytes()),
        Entry::Intact("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

fn assert_properties_kept(u: &Unpacked) {
    let core = u.text("docProps/core.xml");
    assert!(core.contains("<cp:revision>7</cp:revision>"), "{core}");
    assert!(u.text("docProps/app.xml").contains("<Manager>Ann</Manager>"));
}

/// The warnings about kept content (the test packages have no styles part, which is reported too).
fn notices(warnings: &[String]) -> Vec<&String> {
    warnings.iter().filter(|w| !w.contains("styles")).collect()
}

#[test]
fn a_thumbnail_declared_empty_is_kept_as_an_empty_part() {
    // The directory says 0 bytes; the entry is a deflate entry with no stream at all (a data
    // descriptor follows its header), which no reader can decode.
    let (wb, rep) = read_xlsx(&package_with_thumbnail(Entry::EmptyWithoutStream(THUMBNAIL))).unwrap();
    assert_eq!(notices(&rep.warnings), Vec::<&String>::new());
    let out = write_xlsx(&wb).unwrap();
    let u = Unpacked::new(&out);
    u.assert_valid();
    let kept = u.rels("").into_iter().find(|r| r.1.ends_with("/thumbnail")).expect("the thumbnail relationship is kept");
    assert_eq!(u.parts.get(&kept.2).map(Vec::as_slice), Some(&[][..]), "the part is written with 0 bytes");
    assert!(u.parts.contains_key(THUMBNAIL));
    assert_properties_kept(&u);
    // The written package reads and writes again the same way.
    let (again, rep) = read_xlsx(&out).unwrap();
    assert_eq!(notices(&rep.warnings), Vec::<&String>::new());
    let u2 = Unpacked::new(&write_xlsx(&again).unwrap());
    assert!(u2.parts.get(THUMBNAIL).is_some_and(|d| d.is_empty()));
}

#[test]
fn an_unreadable_thumbnail_is_dropped_with_a_warning_and_costs_the_budget_nothing() {
    for (what, thumbnail) in [
        ("a stream that isn't deflate", Entry::BadStream(THUMBNAIL, 40)),
        ("a bad checksum", Entry::BadChecksum(THUMBNAIL, b"\xD7\xCD\xC6\x9A not really a wmf")),
    ] {
        let (wb, rep) = read_xlsx(&package_with_thumbnail(thumbnail)).unwrap();
        let w = rep.warnings.join("\n");
        // Dropping the relationship is announced, naming the part and why.
        assert!(w.contains("thumbnail part docProps/thumbnail.wmf was dropped"), "{what}: {w}");
        // The parts read after it were not starved of the package's budget.
        assert!(!w.contains("1 GB"), "{what}: {w}");
        assert!(!w.contains("elements GridCraft does not model were dropped"), "{what}: {w}");
        let u = Unpacked::new(&write_xlsx(&wb).unwrap());
        u.assert_valid();
        assert!(u.rels("").iter().all(|r| !r.1.ends_with("/thumbnail")), "{what}");
        assert!(!u.parts.contains_key(THUMBNAIL), "{what}");
        assert_properties_kept(&u);
    }
}

/// The worksheet `sheet` (sheet "Data") with a wrong checksum, its relationships `sheet_rels` and
/// the parts `extra` beside it.
fn package_with_damaged_sheet(sheet: &str, sheet_rels: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
    let workbook = format!(
        r#"<?xml version="1.0"?><workbook xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
    );
    let root = rels(&[("rId1", "officeDocument", "xl/workbook.xml")]);
    let wb_rels = rels(&[("rId1", "worksheet", "worksheets/sheet1.xml")]);
    let mut entries = vec![
        Entry::Intact("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        Entry::Intact("_rels/.rels", root.as_bytes()),
        Entry::Intact("xl/workbook.xml", workbook.as_bytes()),
        Entry::Intact("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        Entry::BadChecksum("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        Entry::Intact("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
    ];
    entries.extend(extra.iter().map(|&(name, data)| Entry::Intact(name, data)));
    damaged_zip(&entries)
}

/// The warnings about sheet "Data".
fn about_data(warnings: &[String]) -> Vec<&String> {
    warnings.iter().filter(|w| w.contains("sheet \"Data\"")).collect()
}

/// A worksheet whose entry can't be read (a wrong checksum) opens as an empty sheet, and what only
/// its XML places is dropped. The warning names what the sheet's relationships held there and
/// nothing else: a sheet whose only such relationship is its printer settings loses those, and no
/// controls, embedded objects or custom views.
#[test]
fn a_damaged_sheet_names_the_printer_settings_it_drops() {
    let sheet = format!(
        r#"<?xml version="1.0"?><worksheet xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><pageSetup orientation="landscape" r:id="rId1"/></worksheet>"#
    );
    let sheet_rels = rels(&[("rId1", "printerSettings", "../printerSettings/printerSettings1.bin")]);
    let (wb, rep) = read_xlsx(&package_with_damaged_sheet(&sheet, &sheet_rels, &[("xl/printerSettings/printerSettings1.bin", PRINTER)])).unwrap();
    let about = about_data(&rep.warnings);
    assert!(about.iter().any(|w| w.starts_with("sheet \"Data\" could not be read: ")), "the damage is reported: {about:?}");
    assert!(about.iter().any(|w| *w == "sheet \"Data\": printer settings could not be read and were dropped"), "{about:?}");
    assert!(about.iter().all(|w| !w.contains("controls") && !w.contains("embedded objects") && !w.contains("custom views")), "{about:?}");
    assert_eq!(about.len(), 2, "{about:?}");
    // The saved workbook has the sheet and no printer settings, as before.
    assert_eq!(wb.sheets.len(), 1);
    let u = Unpacked::new(&write_xlsx(&wb).unwrap());
    u.assert_valid();
    assert!(u.parts.keys().all(|p| !p.contains("printerSettings")), "{:?}", u.parts.keys().collect::<Vec<_>>());
}

/// Each relationship-backed kind is named once. An orphan VML part is only a possible loss:
/// with an unreadable sheet the VML relationship alone does not establish an attachment.
#[test]
fn a_damaged_sheet_names_every_kind_of_content_it_drops_once() {
    let sheet =
        format!(r#"<?xml version="1.0"?><worksheet xmlns="{NS_MAIN}"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#);
    let sheet_rels = rels(&[
        ("rId1", "printerSettings", "../printerSettings/printerSettings1.bin"),
        ("rId2", "oleObject", "../embeddings/oleObject1.bin"),
        ("rId3", "package", "../embeddings/Doc1.docx"),
        ("rId4", "image", "../media/image1.emf"),
        ("rId5", "oleObject", "../embeddings/oleObject2.bin"),
        ("rId6", "vmlDrawing", "../drawings/vmlDrawing1.vml"),
    ]);
    let extra: &[(&str, &[u8])] = &[
        ("xl/printerSettings/printerSettings1.bin", PRINTER),
        ("xl/embeddings/oleObject1.bin", OLE),
        ("xl/embeddings/oleObject2.bin", OLE),
        ("xl/embeddings/Doc1.docx", OLE),
        ("xl/media/image1.emf", EMF),
        ("xl/drawings/vmlDrawing1.vml", VML.as_bytes()),
    ];
    let (_, rep) = read_xlsx(&package_with_damaged_sheet(&sheet, &sheet_rels, extra)).unwrap();
    let about = about_data(&rep.warnings);
    let expected = "sheet \"Data\": embedded objects, pictures and printer settings could not be read and were dropped";
    assert!(about.iter().any(|w| *w == expected), "{about:?}");
    // There is a VML relationship, but the damaged worksheet did not actually reference it.
    assert!(
        about.iter().any(|w| *w == "sheet \"Data\": shapes of a legacy drawing (buttons, pictures, controls) may also have been dropped"),
        "{about:?}"
    );
    assert!(about.iter().all(|w| !w.contains("shapes of the legacy drawing")), "{about:?}");
}

/// Form controls read into the model are written by GridCraft, so a sheet whose XML the sheet
/// reader recovers but pass-through can't read (an end tag that doesn't match, after the controls)
/// doesn't drop them: neither their properties parts nor their shapes in the legacy drawing are
/// named, only the printer settings beside them.
#[test]
fn a_damaged_sheet_does_not_name_the_controls_it_reads() {
    use gridcraft_core::CellRef;
    use gridcraft_model::{Anchor, ControlKind, FormControl, Workbook};
    let mut wb = Workbook::default();
    let mut sh = Sheet::new("Data");
    sh.set_value(CellRef::new(0, 0), gridcraft_core::Value::Number(1.0));
    sh.controls.push(FormControl {
        id: 1,
        kind: ControlKind::Slider,
        anchor: Anchor { cell: CellRef::new(2, 2), width: 150.0, height: 20.0, ..Default::default() },
        link: Some("$B$1".into()),
        max: 100,
        step: 1,
        page: 10,
        name: "Rate".into(),
        ..Default::default()
    });
    wb.sheets = vec![Arc::new(sh)];
    let written = Unpacked::new(&write_xlsx(&wb).unwrap());
    let rels_part = "xl/worksheets/_rels/sheet1.xml.rels";
    let with_rels = |extra: &str| {
        written.text(rels_part).replace(
            "</Relationships>",
            &format!(
                r#"<Relationship Id="rIdP" Type="{NS_R}/printerSettings" Target="../printerSettings/printerSettings1.bin"/>{extra}</Relationships>"#
            ),
        )
    };
    let sheet_rels = with_rels("");
    // An ActiveX control's part beside it: nothing reads that control, so it is really dropped.
    let activex_rels = with_rels(&format!(r#"<Relationship Id="rIdX" Type="{NS_R}/control" Target="../activeX/activeX1.xml"/>"#));
    assert!(sheet_rels.contains("/ctrlProp\"") && sheet_rels.contains("/vmlDrawing\""), "{sheet_rels}");
    let sheet = written.text("xl/worksheets/sheet1.xml").replace("</worksheet>", "<extra></mismatched></worksheet>");
    let mut kept: Vec<_> = written.parts.iter().filter(|(name, _)| !name.starts_with("xl/worksheets/")).collect();
    kept.sort();
    for (unreadable_properties, activex) in [(false, false), (true, false), (true, true)] {
        let mut entries: Vec<_> =
            kept.iter()
                .map(|&(name, data)| {
                    if unreadable_properties && name.starts_with("xl/ctrlProps/") {
                        Entry::BadChecksum(name, data)
                    } else {
                        Entry::Intact(name, data)
                    }
                })
                .collect();
        entries.extend([
            Entry::Intact("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            Entry::Intact(rels_part, if activex { activex_rels.as_bytes() } else { sheet_rels.as_bytes() }),
            Entry::Intact("xl/printerSettings/printerSettings1.bin", PRINTER),
        ]);
        let (back, rep) = read_xlsx(&damaged_zip(&entries)).unwrap();
        assert_eq!(back.sheet(0).unwrap().controls.len(), 1, "the control is read from the recovered sheet");
        let saved = read_xlsx(&write_xlsx(&back).unwrap()).unwrap().0;
        assert_eq!(saved.sheet(0).unwrap().controls.len(), 1, "the recovered control is saved");
        let expected = match (unreadable_properties, activex) {
            (true, true) => {
                "sheet \"Data\": controls and printer settings could not be read and were dropped; a control's properties part could not be read and was dropped, but the control was kept"
            }
            (true, false) => {
                "sheet \"Data\": printer settings could not be read and were dropped; a control's properties part could not be read and was dropped, but the control was kept"
            }
            _ => "sheet \"Data\": printer settings could not be read and were dropped",
        };
        assert_eq!(about_data(&rep.warnings), [expected], "{:?}", rep.warnings);
    }
}

/// Recovered worksheet metadata distinguishes the header/footer drawing from an orphan VML part.
#[test]
fn recovered_worksheet_identifies_header_footer_and_custom_sheet_views() {
    let workbook = format!(
        r#"<workbook xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets><customWorkbookViews><customWorkbookView name="Print" guid="{{B71C7875-0893-4D0D-802A-951C1F8094C6}}"/></customWorkbookViews></workbook>"#
    );
    let root = rels(&[("rId1", "officeDocument", "xl/workbook.xml")]);
    let wb_rels = rels(&[("rId1", "worksheet", "worksheets/sheet1.xml")]);
    let sheet = format!(
        r#"<worksheet xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheetData/><customSheetViews><customSheetView guid="{{B71C7875-0893-4D0D-802A-951C1F8094C6}}"/></customSheetViews><legacyDrawingHF r:id="header"/><extra></mismatched></worksheet>"#
    );
    let sheet_rels = rels(&[("header", "vmlDrawing", "../drawings/header.vml"), ("orphan", "vmlDrawing", "../drawings/orphan.vml")]);
    let (wb, report) = read_xlsx(&damaged_zip(&[
        Entry::Intact("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
        Entry::Intact("_rels/.rels", root.as_bytes()),
        Entry::Intact("xl/workbook.xml", workbook.as_bytes()),
        Entry::Intact("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        Entry::Intact("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        Entry::Intact("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
        Entry::Intact("xl/drawings/header.vml", VML.as_bytes()),
        Entry::Intact("xl/drawings/orphan.vml", VML.as_bytes()),
    ]))
    .unwrap();
    assert_eq!(
        about_data(&report.warnings),
        ["sheet \"Data\": header and footer pictures and custom sheet views could not be read and were dropped"],
        "{:?}",
        report.warnings
    );
    let saved = Unpacked::new(&write_xlsx(&wb).unwrap());
    assert!(saved.text("xl/workbook.xml").contains("<customWorkbookViews"));
    let sheet = saved.text("xl/worksheets/sheet1.xml");
    assert!(!sheet.contains("<customSheetViews") && !sheet.contains("<legacyDrawingHF"));
}

/// Only incomplete worksheet metadata warrants possible-loss warnings; legal trailing XML
/// whitespace, comments and processing instructions do not make the metadata incomplete.
#[test]
fn only_incomplete_sheet_metadata_reports_possible_losses() {
    let workbook = format!(
        r#"<workbook xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets><customWorkbookViews><customWorkbookView name="Print" guid="{{B71C7875-0893-4D0D-802A-951C1F8094C6}}"/></customWorkbookViews></workbook>"#
    );
    let root = rels(&[("rId1", "officeDocument", "xl/workbook.xml")]);
    let wb_rels = rels(&[("rId1", "worksheet", "worksheets/sheet1.xml")]);
    // EOF in an attribute is a parser error; EOF after an open child, or inside the cells, is a
    // normal event; a stray end tag closes the worksheet early and what follows is left out. In
    // each case the rest of the sheet is missing.
    let head = format!(r#"<worksheet xmlns="{NS_MAIN}" xmlns:r="{NS_R}"><sheetData><row r="1"><c r="A1"><v>1</v></c></row>"#);
    let prefix = format!("{head}</sheetData>");
    let sheet_rels = rels(&[("rId9", "vmlDrawing", "../drawings/vmlDrawing1.vml")]);
    let unterminated_view = r#"<customSheetViews guid="{"#;
    let view = r#"<customSheetViews><customSheetView guid="{B71C7875-0893-4D0D-802A-951C1F8094C6}"/></customSheetViews>"#;
    let read = |sheet: &str| {
        read_xlsx(&damaged_zip(&[
            Entry::Intact("[Content_Types].xml", CONTENT_TYPES.as_bytes()),
            Entry::Intact("_rels/.rels", root.as_bytes()),
            Entry::Intact("xl/workbook.xml", workbook.as_bytes()),
            Entry::Intact("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
            Entry::Intact("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            Entry::Intact("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
            Entry::Intact("xl/drawings/vmlDrawing1.vml", VML.as_bytes()),
        ]))
        .unwrap()
        .1
    };
    for sheet in [
        format!("{prefix}{unterminated_view}"),
        format!("{prefix}<headerFooter>"),
        format!(r#"{head}<row r="2">"#),
        format!("{prefix}</stray>{view}</worksheet>"),
        // The strict scanner fails inside the first root. The recovered metadata omits
        // the second root, even though the first root has a matching end tag here.
        format!("{prefix}<extra></mismatched></worksheet>{view}"),
    ] {
        let suffix = &sheet[head.len()..];
        let report = read(&sheet);
        let about = about_data(&report.warnings);
        assert!(
            about.iter().any(
                |w| *w == "sheet \"Data\": shapes of a legacy drawing (buttons, pictures, controls) and custom sheet views may have been dropped"
            ),
            "{suffix}: {about:?}"
        );
    }

    for trailer in ["", " \r\n\t", "<!-- trailing comment -->", "<?test trailing?>"] {
        // Check a clean worksheet and force the warning decision on metadata recovered
        // whole by the lenient reader. A clean sheet alone bypasses that decision.
        for end in ["</worksheet>", "<extra></mismatched></worksheet>"] {
            let report = read(&format!("{prefix}{end}{trailer}"));
            assert!(about_data(&report.warnings).is_empty(), "{end}{trailer}: {:?}", report.warnings);
        }
    }
}
