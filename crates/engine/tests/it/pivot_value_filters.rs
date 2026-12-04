//! GEOAPP-1875: PivotTable value and Top 10 filters are applied on every refresh and kept on
//! save; a PivotTable with calculated items, which GridCraft doesn't compute, is never refreshed
//! (a refresh would change its report without notice) and is saved as the file had it.

use std::io::{Read, Write};

use gridcraft_core::{CellRef, Value};
use gridcraft_engine::{Session, io};
use gridcraft_model::{PivotLabelFilter, PivotLabelOp, PivotValueFilter, PivotValueOp, SlicerSource, Workbook};
use serde_json::{Value as Json, json};

/// The audit-log records of the QA repro files (Event, User).
const LOG: [(&str, &str); 10] = [
    ("DeviceInsert", "alice"),
    ("DeviceInsert", "bob"),
    ("DeviceInsert", "carol"),
    ("DeviceRemove", "alice"),
    ("DeviceRemove", "bob"),
    ("UserLogin", "alice"),
    ("UserLogin", "carol"),
    ("UserLogin", "dave"),
    ("UserLogin", "erin"),
    ("RuleChange", "bob"),
];

/// The value filter of the repro: Count of User greater than 2.
const COUNT_ABOVE_2: &str = r#"<filters count="1"><filter fld="0" type="valueGreaterThan" evalOrder="-1" id="2" iMeasureFld="0"><autoFilter ref="A1"><filterColumn colId="0"><customFilters><customFilter operator="greaterThan" val="2"/></customFilters></filterColumn></autoFilter></filter></filters>"#;
/// The label filter of the repro: Event contains "Device".
const CONTAINS_DEVICE: &str = r#"<filters count="1"><filter fld="0" type="captionContains" evalOrder="-1" id="1" stringValue1="Device"><autoFilter ref="A1"><filterColumn colId="0"><customFilters><customFilter val="*Device*"/></customFilters></filterColumn></autoFilter></filter></filters>"#;
/// A calculated item on Event: DeviceInsert + DeviceRemove.
const CALCULATED_ITEM: &str = r#"<calculatedItems count="1"><calculatedItem formula="DeviceInsert+DeviceRemove"><pivotArea cacheIndex="1" outline="0" fieldPosition="0"><references count="1"><reference field="0" count="1"><x v="4"/></reference></references></pivotArea></calculatedItem></calculatedItems>"#;

/// The styles part `make.py` writes: one font, fill pair, border and the Normal style.
const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/><family val="2"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#;

fn cell(r: &str, v: Option<Json>) -> String {
    match v {
        Some(Json::Number(n)) => format!(r#"<c r="{r}"><v>{n}</v></c>"#),
        Some(Json::String(s)) => format!(r#"<c r="{r}" t="inlineStr"><is><t>{s}</t></is></c>"#),
        _ => String::new(),
    }
}

fn sheet(rows: &[[Option<Json>; 2]]) -> String {
    let rows: String = rows
        .iter()
        .zip(1..)
        .map(|([a, b], n)| format!(r#"<row r="{n}">{}{}</row>"#, cell(&format!("A{n}"), a.clone()), cell(&format!("B{n}"), b.clone())))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheetData>{rows}</sheetData></worksheet>"#
    )
}

/// A workbook shaped like the QA repro files (`make.py` on GEOAPP-1875): `LOG` on "Data", and on
/// "Summary" the PivotTable "Audit Log Summary" (Rows = Event, Count of User) with `filters`,
/// showing Excel's report for the events `shown`. Its cache asks for a refresh on open when
/// `refresh_on_load`, and has `cache_extra` after its fields.
fn repro(filters: &str, shown: &[&str], refresh_on_load: bool, cache_extra: &str) -> Vec<u8> {
    let mut events: Vec<&str> = LOG.iter().map(|(e, _)| *e).collect();
    events.sort_unstable();
    events.dedup();
    let mut users: Vec<&str> = LOG.iter().map(|(_, u)| *u).collect();
    users.sort_unstable();
    users.dedup();
    let count = |e: &str| LOG.iter().filter(|(x, _)| *x == e).count();
    let mut data = vec![[Some(json!("Event")), Some(json!("User"))]];
    data.extend(LOG.iter().map(|(e, u)| [Some(json!(e)), Some(json!(u))]));
    let mut summary = vec![[Some(json!("Pivot repro")), None], [None, None], [Some(json!("Row Labels")), Some(json!("Count of User"))]];
    summary.extend(shown.iter().map(|e| [Some(json!(e)), Some(json!(count(e)))]));
    summary.push([Some(json!("Grand Total")), Some(json!(shown.iter().map(|e| count(e)).sum::<usize>()))]);
    let ns = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let shared = |items: &[&str]| items.iter().map(|i| format!(r#"<s v="{i}"/>"#)).collect::<String>();
    let cache = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pivotCacheDefinition {ns} r:id="rId1" refreshOnLoad="{}" createdVersion="6" refreshedVersion="6" minRefreshableVersion="3" recordCount="{}"><cacheSource type="worksheet"><worksheetSource ref="A1:B{}" sheet="Data"/></cacheSource><cacheFields count="2"><cacheField name="Event" numFmtId="0"><sharedItems count="{}">{}</sharedItems></cacheField><cacheField name="User" numFmtId="0"><sharedItems count="{}">{}</sharedItems></cacheField></cacheFields>{cache_extra}</pivotCacheDefinition>"#,
        u8::from(refresh_on_load),
        LOG.len(),
        LOG.len() + 1,
        events.len(),
        shared(&events),
        users.len(),
        shared(&users)
    );
    let index = |list: &[&str], v: &str| list.iter().position(|x| *x == v).unwrap_or_default();
    let records: String = LOG.iter().map(|(e, u)| format!(r#"<r><x v="{}"/><x v="{}"/></r>"#, index(&events, e), index(&users, u))).collect();
    let records = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pivotCacheRecords {ns} count="{}">{records}</pivotCacheRecords>"#,
        LOG.len()
    );
    let row_items: String = shown.iter().map(|e| format!(r#"<i><x v="{}"/></i>"#, index(&events, e))).collect();
    let items: String = (0..events.len()).map(|i| format!(r#"<item x="{i}"/>"#)).collect();
    let table = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><pivotTableDefinition {ns} name="Audit Log Summary" cacheId="1" applyNumberFormats="0" applyBorderFormats="0" applyFontFormats="0" applyPatternFormats="0" applyAlignmentFormats="0" applyWidthHeightFormats="1" dataCaption="Values" updatedVersion="6" minRefreshableVersion="3" useAutoFormatting="1" itemPrintTitles="1" createdVersion="6" indent="0" outline="1" outlineData="1" multipleFieldFilters="0"><location ref="A3:B{}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/><pivotFields count="2"><pivotField axis="axisRow" showAll="0"><items count="{}">{items}<item t="default"/></items></pivotField><pivotField dataField="1" showAll="0"/></pivotFields><rowFields count="1"><field x="0"/></rowFields><rowItems count="{}">{row_items}<i t="grand"><x/></i></rowItems><colItems count="1"><i/></colItems><dataFields count="1"><dataField name="Count of User" fld="1" subtotal="count" baseField="0" baseItem="0"/></dataFields><pivotTableStyleInfo name="PivotStyleLight16" showRowHeaders="1" showColHeaders="1" showRowStripes="0" showColStripes="0" showLastColumn="1"/>{filters}</pivotTableDefinition>"#,
        3 + shown.len() + 1,
        events.len() + 1,
        shown.len() + 1
    );
    let rels = |items: &[(&str, &str, &str)]| {
        let r: String = items
            .iter()
            .map(|(id, kind, target)| {
                format!(
                    r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#
                )
            })
            .collect();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{r}</Relationships>"#
        )
    };
    let ct = |part: &str, kind: &str| {
        format!(r#"<Override PartName="/{part}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.{kind}+xml"/>"#)
    };
    let types = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{}{}{}{}{}{}{}</Types>"#,
        ct("xl/workbook.xml", "sheet.main"),
        ct("xl/worksheets/sheet1.xml", "worksheet"),
        ct("xl/worksheets/sheet2.xml", "worksheet"),
        ct("xl/pivotTables/pivotTable1.xml", "pivotTable"),
        ct("xl/pivotCache/pivotCacheDefinition1.xml", "pivotCacheDefinition"),
        ct("xl/pivotCache/pivotCacheRecords1.xml", "pivotCacheRecords"),
        ct("xl/styles.xml", "styles"),
    );
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook {ns}><sheets><sheet name="Summary" sheetId="1" r:id="rId1"/><sheet name="Data" sheetId="2" r:id="rId2"/></sheets><pivotCaches><pivotCache cacheId="1" r:id="rId3"/></pivotCaches></workbook>"#
    );
    let parts: [(&str, String); 13] = [
        ("[Content_Types].xml", types),
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "xl/workbook.xml")])),
        ("xl/workbook.xml", workbook),
        (
            "xl/_rels/workbook.xml.rels",
            rels(&[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "pivotCacheDefinition", "pivotCache/pivotCacheDefinition1.xml"),
                ("rId4", "styles", "styles.xml"),
            ]),
        ),
        ("xl/styles.xml", STYLES.to_string()),
        ("xl/worksheets/sheet1.xml", sheet(&summary)),
        ("xl/worksheets/sheet2.xml", sheet(&data)),
        ("xl/worksheets/_rels/sheet1.xml.rels", rels(&[("rId1", "pivotTable", "../pivotTables/pivotTable1.xml")])),
        ("xl/pivotTables/pivotTable1.xml", table),
        ("xl/pivotTables/_rels/pivotTable1.xml.rels", rels(&[("rId1", "pivotCacheDefinition", "../pivotCache/pivotCacheDefinition1.xml")])),
        ("xl/pivotCache/pivotCacheDefinition1.xml", cache),
        ("xl/pivotCache/_rels/pivotCacheDefinition1.xml.rels", rels(&[("rId1", "pivotCacheRecords", "pivotCacheRecords1.xml")])),
        ("xl/pivotCache/pivotCacheRecords1.xml", records),
    ];
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, xml) in parts {
        z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(xml.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// The one part of the package whose name starts with `prefix`.
fn part(bytes: &[u8], prefix: &str) -> String {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut found = Vec::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        if f.name().is_ok_and(|n| n.starts_with(prefix) && n.ends_with(".xml")) {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            found.push(s);
        }
    }
    assert_eq!(found.len(), 1, "parts named {prefix}…");
    found.pop().unwrap()
}

/// A session with `bytes` opened as `file.open` does, and the open's warnings.
fn open(bytes: &[u8]) -> (Session, Vec<String>) {
    let mut s = Session::new();
    let r = s.execute("file.open", json!({"name": "r.xlsx", "base64": io::base64_encode(bytes)})).unwrap();
    let warnings = r["warnings"].as_array().map(|w| w.iter().filter_map(|w| w.as_str().map(str::to_string)).collect()).unwrap_or_default();
    (s, warnings)
}

fn wb(s: &Session) -> &Workbook {
    &s.doc().unwrap().wb
}

fn text(v: &Value) -> String {
    match v {
        Value::Text(t) => t.to_string(),
        Value::Number(n) => n.to_string(),
        other => format!("{other:?}"),
    }
}

/// The first PivotTable's report as (row label, value) lines below its header, the grand total
/// last.
fn lines(wb: &Workbook) -> Vec<(String, f64)> {
    let sh = wb.sheet(0).unwrap();
    let area = sh.pivots[0].last_range.expect("a report");
    (area.start.row + 1..=area.end.row)
        .map(|r| (text(&sh.value(CellRef::new(r, area.start.col))), sh.value(CellRef::new(r, area.start.col + 1)).as_f64().unwrap_or(f64::NAN)))
        .collect()
}

fn owned(lines: &[(&str, f64)]) -> Vec<(String, f64)> {
    lines.iter().map(|(l, v)| (l.to_string(), *v)).collect()
}

const FILTERED: [(&str, f64); 3] = [("DeviceInsert", 3.0), ("UserLogin", 4.0), ("Grand Total", 7.0)];

#[test]
fn the_qa_value_filter_file_opens_refreshes_and_saves_with_its_filter() {
    let bytes = repro(COUNT_ABOVE_2, &["DeviceInsert", "UserLogin"], false, "");
    let (mut s, warnings) = open(&bytes);
    assert!(!warnings.iter().any(|w| w.contains("not supported")), "{warnings:?}");
    assert_eq!(lines(wb(&s)), owned(&FILTERED), "as opened");
    s.execute("pivot.refresh", json!({"pivot": "Audit Log Summary"})).unwrap();
    assert_eq!(lines(wb(&s)), owned(&FILTERED), "after Refresh");
    s.execute("data.refreshAll", json!({})).unwrap();
    assert_eq!(lines(wb(&s)), owned(&FILTERED), "after Refresh All");

    // Saved, the filter is there as Excel reads it, and reopening and refreshing keeps it.
    let saved = io::save_bytes(wb(&s), "r.xlsx").unwrap();
    let table = part(&saved, "xl/pivotTables/pivotTable");
    assert!(table.contains(r#"type="valueGreaterThan""#) && table.contains(r#"iMeasureFld="0""#), "{table}");
    assert!(table.contains(r#"<customFilter operator="greaterThan" val="2"/>"#), "{table}");
    let (mut again, warnings) = open(&saved);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(wb(&again).sheet(0).unwrap().pivots[0].value_filters, wb(&s).sheet(0).unwrap().pivots[0].value_filters);
    again.execute("pivot.refresh", json!({"pivot": "Audit Log Summary"})).unwrap();
    assert_eq!(lines(wb(&again)), owned(&FILTERED), "reopened and refreshed");
}

#[test]
fn a_value_filter_set_to_refresh_on_open_is_applied_as_the_file_opens() {
    // Excel saved every event (a stale report); the open refreshes it with the filter.
    let all = ["DeviceInsert", "DeviceRemove", "RuleChange", "UserLogin"];
    let (s, warnings) = open(&repro(COUNT_ABOVE_2, &all, true, ""));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(lines(wb(&s)), owned(&FILTERED));
    assert!(!s.doc().unwrap().is_dirty());
}

#[test]
fn the_qa_label_filter_and_control_files_refresh_as_excel_shows_them() {
    let (mut s, _) = open(&repro(CONTAINS_DEVICE, &["DeviceInsert", "DeviceRemove"], false, ""));
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(lines(wb(&s)), owned(&[("DeviceInsert", 3.0), ("DeviceRemove", 2.0), ("Grand Total", 5.0)]));
    let all = ["DeviceInsert", "DeviceRemove", "RuleChange", "UserLogin"];
    let (mut s, warnings) = open(&repro("", &all, false, ""));
    assert!(warnings.is_empty(), "{warnings:?}");
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(lines(wb(&s)), owned(&[("DeviceInsert", 3.0), ("DeviceRemove", 2.0), ("RuleChange", 1.0), ("UserLogin", 4.0), ("Grand Total", 10.0)]));
}

#[test]
fn a_pivot_with_calculated_items_is_never_refreshed_and_is_saved_as_excel_wrote_it() {
    for refresh_on_load in [false, true] {
        let bytes = repro("", &["DeviceInsert", "DeviceRemove", "RuleChange", "UserLogin"], refresh_on_load, CALCULATED_ITEM);
        let (mut s, warnings) = open(&bytes);
        assert!(warnings.iter().any(|w| w.contains("calculated items are not supported")), "{warnings:?}");
        let before = lines(wb(&s));
        let refused = s.execute("pivot.refresh", json!({})).unwrap_err().to_string();
        assert!(refused.contains("\"Audit Log Summary\"") && refused.contains("calculated items"), "{refused}");
        let all = s.execute("data.refreshAll", json!({})).unwrap();
        assert_eq!(all["refreshed"], json!(0), "{all}");
        assert!(all["errors"][0]["error"].as_str().is_some_and(|e| e.contains("calculated items")), "{all}");
        // A field edit refreshes the report too: it is refused, and the PivotTable stays as it was.
        assert!(s.execute("pivot.addField", json!({"field": "User", "area": "rows"})).is_err());
        assert_eq!(lines(wb(&s)), before, "the report changed");
        let saved = io::save_bytes(wb(&s), "r.xlsx").unwrap();
        assert!(cache_has(&saved, KEPT_ITEM), "{refresh_on_load}: the calculated items were dropped");
    }
}

/// How a kept cache shows [`CALCULATED_ITEM`].
const KEPT_ITEM: &str = "<calculatedItem formula=\"DeviceInsert+DeviceRemove\">";

/// Whether a pivot cache definition of the package holds `needle`. The kept-parts path names the
/// cache part anew (`kept<n>.xml`), so every cache part is looked in.
fn cache_has(saved: &[u8], needle: &str) -> bool {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(saved)).unwrap();
    (0..z.len()).any(|i| {
        let mut f = z.by_index(i).unwrap();
        let mut s = String::new();
        f.name().is_ok_and(|n| n.starts_with("xl/pivotCache/") && !n.contains("/_rels/") && !n.contains("Records"))
            && f.read_to_string(&mut s).is_ok()
            && s.contains(needle)
    })
}

const EVENTS: [&str; 4] = ["DeviceInsert", "DeviceRemove", "RuleChange", "UserLogin"];

/// The Excel 2010 cache extension giving the cache the id slicer caches name it by.
const SLICER_CACHE_ID: &str = r#"<extLst><ext uri="{725AE2AE-9491-48be-B2B4-4EB974FC3084}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:pivotCacheDefinition pivotCacheId="7"/></ext></extLst>"#;

#[test]
fn refresh_all_refreshing_nothing_leaves_the_document_unchanged() {
    let (mut s, _) = open(&repro("", &EVENTS, false, CALCULATED_ITEM));
    let before = s.doc().map(|d| (d.revision, d.undo.len(), d.is_dirty())).unwrap();
    let all = s.execute("data.refreshAll", json!({})).unwrap();
    assert_eq!(all["refreshed"], json!(0), "{all}");
    assert!(all["errors"][0]["error"].as_str().is_some_and(|e| e.contains("calculated items")), "{all}");
    assert_eq!(s.doc().map(|d| (d.revision, d.undo.len(), d.is_dirty())).unwrap(), before);
}

#[test]
fn an_option_change_on_a_pivot_with_calculated_items_is_refused() {
    let (mut s, _) = open(&repro("", &EVENTS, false, CALCULATED_ITEM));
    let refused = s.execute("pivot.options", json!({"pivot": "Audit Log Summary", "enableShowDetails": false})).unwrap_err().to_string();
    assert!(refused.contains("\"Audit Log Summary\"") && refused.contains("calculated items"), "{refused}");
    assert!(wb(&s).sheet(0).unwrap().pivots[0].enable_show_details);
    assert!(cache_has(&io::save_bytes(wb(&s), "r.xlsx").unwrap(), KEPT_ITEM), "the calculated items were dropped");
}

#[test]
fn renaming_the_source_sheet_of_a_pivot_with_calculated_items_keeps_its_parts() {
    let (mut s, _) = open(&repro("", &EVENTS, false, CALCULATED_ITEM));
    s.execute("sheet.rename", json!({"sheet": "Data", "name": "Renamed"})).unwrap();
    let saved = io::save_bytes(wb(&s), "r.xlsx").unwrap();
    assert!(cache_has(&saved, KEPT_ITEM), "the calculated items were dropped");
    // The kept cache reads its records from the renamed sheet.
    assert!(cache_has(&saved, r#"sheet="Renamed""#), "the kept cache names the old sheet");
    let (again, _) = open(&saved);
    assert!(wb(&again).sheet(0).unwrap().pivots[0].source.starts_with("Renamed!"));
}

#[test]
fn a_slicer_on_a_pivot_with_calculated_items_filters_its_kept_cache() {
    let (mut s, _) = open(&repro("", &EVENTS, false, &format!("{CALCULATED_ITEM}{SLICER_CACHE_ID}")));
    s.execute("insert.slicer", json!({"pivot": "Audit Log Summary", "field": "Event"})).unwrap();
    let (saved, warnings) = io::save_bytes_reported(wb(&s), "r.xlsx", io::FileKind::Xlsx).unwrap();
    assert!(!warnings.iter().any(|w| w.contains("Audit Log Summary")), "{warnings:?}");
    assert!(cache_has(&saved, KEPT_ITEM), "the calculated items were dropped");
    // The slicer cache names the PivotTable and the kept cache by the id written into it.
    let slicer_cache = part(&saved, "xl/slicerCaches/slicerCache");
    assert!(slicer_cache.contains(r#"name="Audit Log Summary""#), "{slicer_cache}");
    let id = slicer_cache.split("pivotCacheId=\"").nth(1).and_then(|r| r.split('"').next()).unwrap();
    assert!(cache_has(&saved, &format!("<x14:pivotCacheDefinition pivotCacheId=\"{id}\"/>")), "{slicer_cache}");
    let (again, _) = open(&saved);
    let connected =
        wb(&again).sheets.iter().flat_map(|sh| &sh.slicers).any(|sl| matches!(&sl.source, SlicerSource::Pivot { pivots, .. } if !pivots.is_empty()));
    assert!(connected, "the slicer lost its PivotTable");

    // A cache without that id can't be named by a slicer cache: the parts are kept all the same,
    // and the save says the slicer was left out.
    let (mut s, _) = open(&repro("", &EVENTS, false, CALCULATED_ITEM));
    s.execute("insert.slicer", json!({"pivot": "Audit Log Summary", "field": "Event"})).unwrap();
    let (saved, warnings) = io::save_bytes_reported(wb(&s), "r.xlsx", io::FileKind::Xlsx).unwrap();
    assert!(cache_has(&saved, KEPT_ITEM), "the calculated items were dropped");
    assert!(warnings.iter().any(|w| w.contains("Audit Log Summary") && w.contains("without its slicers")), "{warnings:?}");
}

/// (Name, Score, Amount): each Amount a distinct power of two, so a total names its records.
const RECORDS: [(&str, f64, f64); 6] =
    [("alpha", 1.0, 10.0), ("Alpine", 2.0, 20.0), ("beta", 3.0, 40.0), ("gamma", 9.0, 80.0), ("al*x", 10.0, 160.0), ("alpha", 11.0, 320.0)];

/// A workbook with [`RECORDS`] in `Sheet1!A1:C7` and a PivotTable at F1 with `rows` in Rows and
/// the sum of Amount ("Sum of Amount").
fn workbook(rows: &[&str]) -> Workbook {
    let mut s = Session::new();
    s.new_workbook();
    let mut values = vec![json!(["Name", "Score", "Amount"])];
    values.extend(RECORDS.iter().map(|(n, sc, a)| json!([n, sc.to_string(), a.to_string()])));
    s.execute("range.setValues", json!({"range": "A1", "values": values})).unwrap();
    s.execute(
        "insert.pivotTable",
        json!({"source": "Sheet1!$A$1:$C$7", "destination": "Sheet1!F1", "rows": rows, "values": [{"field": "Amount", "func": "sum"}]}),
    )
    .unwrap();
    Workbook::clone(&s.doc().unwrap().wb)
}

fn value_filter(field: &str, op: PivotValueOp, value: f64, value2: Option<f64>, bottom: bool) -> PivotValueFilter {
    PivotValueFilter { source_col: field.into(), value_field: "Sum of Amount".into(), op, value, value2, bottom, ..Default::default() }
}

/// The report's item labels (sorted) and its grand total, after a refresh with `filters`.
fn filtered(rows: &[&str], label: Vec<PivotLabelFilter>, filters: Vec<PivotValueFilter>) -> (Vec<String>, f64) {
    let mut wb = workbook(rows);
    let pt = &mut wb.sheet_mut(0).unwrap().pivots[0];
    assert_eq!(pt.values[0].name, "Sum of Amount");
    pt.label_filters = label;
    pt.value_filters = filters;
    gridcraft_engine::pivot::refresh(&mut wb, 0, 0, true).unwrap();
    let mut items = Vec::new();
    let mut total = f64::NAN;
    for (l, v) in lines(&wb) {
        if l == "Grand Total" {
            total = v;
        } else {
            items.push(l);
        }
    }
    items.sort();
    (items, total)
}

fn names(items: &[&str], total: f64) -> (Vec<String>, f64) {
    let mut items: Vec<String> = items.iter().map(|s| s.to_string()).collect();
    items.sort();
    (items, total)
}

#[test]
fn value_and_top_10_filters_keep_the_items_excel_keeps() {
    // Sums by name: alpha 330, al*x 160, gamma 80, beta 40, Alpine 20 (630 in all).
    type Case = (PivotValueOp, f64, Option<f64>, bool, &'static [&'static str], f64);
    let cases: [Case; 11] = [
        (PivotValueOp::GreaterThan, 50.0, None, false, &["alpha", "al*x", "gamma"], 570.0),
        (PivotValueOp::LessThanOrEqual, 40.0, None, false, &["Alpine", "beta"], 60.0),
        (PivotValueOp::Equal, 40.0, None, false, &["beta"], 40.0),
        (PivotValueOp::NotEqual, 40.0, None, false, &["alpha", "al*x", "gamma", "Alpine"], 590.0),
        (PivotValueOp::Between, 20.0, Some(80.0), false, &["Alpine", "beta", "gamma"], 140.0),
        (PivotValueOp::NotBetween, 20.0, Some(80.0), false, &["alpha", "al*x"], 490.0),
        (PivotValueOp::Count, 2.0, None, false, &["alpha", "al*x"], 490.0),
        (PivotValueOp::Count, 2.0, None, true, &["Alpine", "beta"], 60.0),
        // The fewest largest items reaching 50 % (315) of 630, and 80 % (504).
        (PivotValueOp::Percent, 50.0, None, false, &["alpha"], 330.0),
        (PivotValueOp::Percent, 80.0, None, false, &["alpha", "al*x", "gamma"], 570.0),
        // The fewest smallest items reaching 100.
        (PivotValueOp::Sum, 100.0, None, true, &["Alpine", "beta", "gamma"], 140.0),
    ];
    for (op, v1, v2, bottom, items, total) in cases {
        let got = filtered(&["Name"], vec![], vec![value_filter("Name", op, v1, v2, bottom)]);
        assert_eq!(got, names(items, total), "{op:?} {v1} {v2:?} bottom {bottom}");
    }
    // A filter testing a value field no longer in the PivotTable filters nothing.
    let mut gone = value_filter("Name", PivotValueOp::Count, 1.0, None, false);
    gone.value_field = "Count of Amount".into();
    assert_eq!(filtered(&["Name"], vec![], vec![gone]).1, 630.0);
}

#[test]
fn a_label_filter_on_the_same_field_applies_before_the_value_filter() {
    // Names not beginning "al" are beta (40) and gamma (80): the largest of those is gamma, not
    // alpha (the largest of all, which the label filter hides).
    let label = PivotLabelFilter { source_col: "Name".into(), op: PivotLabelOp::NotBeginsWith, value: "al".into(), ..Default::default() };
    let got = filtered(&["Name"], vec![label], vec![value_filter("Name", PivotValueOp::Count, 1.0, None, false)]);
    assert_eq!(got, names(&["gamma"], 80.0));
}

#[test]
fn a_value_filter_on_an_inner_field_tests_its_items_within_each_outer_item() {
    // Top 1 Score within each Name: alpha keeps 11 (320) and drops 1 (10); each other name has
    // one score. Over all names it would keep a single record.
    let got = filtered(&["Name", "Score"], vec![], vec![value_filter("Score", PivotValueOp::Count, 1.0, None, false)]);
    assert_eq!(got.1, 620.0);
}

#[test]
fn a_top_n_larger_than_a_group_keeps_the_whole_group() {
    // Top 10 Names of five keeps all five; Top 2 Scores keeps both of alpha's and the one of
    // each other name.
    assert_eq!(filtered(&["Name"], vec![], vec![value_filter("Name", PivotValueOp::Count, 10.0, None, false)]).1, 630.0);
    assert_eq!(filtered(&["Name", "Score"], vec![], vec![value_filter("Score", PivotValueOp::Count, 2.0, None, false)]).1, 630.0);
}
