//! Regression tests for GEOAPP-1894 (IT-38579 H8–H14): PivotTable layout collision,
//! multi-filter origin stability, sheet-scoped defined names, sheet copy/delete, table
//! conversion, cell/column shifts, and PivotChart/slicer lifecycle.

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_engine::{DocState, Session, Trust};
use gridcraft_model::{Cell, SlicerSource, Workbook};
use serde_json::{Value as Json, json};

fn run(s: &mut Session, cmd: &str, p: Json) -> Json {
    s.execute(cmd, p.clone()).unwrap_or_else(|e| panic!("{cmd}({p}) failed: {e}"))
}

fn sales_session() -> Session {
    let mut s = Session::new();
    s.new_workbook();
    run(
        &mut s,
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Product", "Channel", "Sales"],
                ["East", "Apple", "Direct", 10],
                ["East", "Pear", "Online", 20],
                ["West", "Apple", "Online", 30],
                ["West", "Pear", "Direct", 40]
            ]
        }),
    );
    s
}

fn cell_val(wb: &Workbook, sheet: usize, addr: &str) -> Value {
    wb.sheet(sheet).unwrap().value(CellRef::parse(addr).unwrap())
}

fn sheet_idx(wb: &Workbook, name: &str) -> usize {
    wb.sheet_index(name).unwrap_or_else(|| panic!("no sheet `{name}`"))
}

fn plotted_values(wb: &Workbook, sheet: usize, chart_idx: usize) -> Vec<Vec<Option<f64>>> {
    let ch = &wb.sheet(sheet).unwrap().charts[chart_idx];
    gridcraft_chart::resolve(wb, sheet, ch).series.into_iter().map(|s| s.values).collect()
}

fn plotted_categories(wb: &Workbook, sheet: usize, chart_idx: usize) -> Vec<String> {
    let ch = &wb.sheet(sheet).unwrap().charts[chart_idx];
    gridcraft_chart::resolve(wb, sheet, ch).categories
}

// ---------------------------------------------------------------- H8

#[test]
fn h8_refresh_refuses_formatted_empty_cells_unless_replace_and_refuses_merged_cells() {
    let mut s = sales_session();
    // Format an empty cell H5 (background fill + bold) outside any PivotTable.
    run(&mut s, "home.fillColor", json!({"range": "H5", "color": "#FFFF00"}));
    let before_style = s.doc().unwrap().wb.sheet(0).unwrap().style_id(CellRef::parse("H5").unwrap());

    // Inserting over the formatted empty cell without replace: true must refuse and preserve style.
    let err = s
        .execute("insert.pivotTable", json!({"source": "A1:D5", "destination": "Sheet1!H3", "rows": ["Region"], "values": ["Sales"]}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Sheet1!H5"), "expected collision at H5, got: {err}");
    assert_eq!(s.doc().unwrap().wb.sheet(0).unwrap().style_id(CellRef::parse("H5").unwrap()), before_style);
    assert!(s.doc().unwrap().wb.sheet(0).unwrap().pivots.is_empty());

    // Inserting with replace: true overwrites the formatted empty cell cleanly.
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "destination": "Sheet1!H3", "rows": ["Region"], "values": ["Sales"], "replace": true}));
    assert_eq!(cell_val(&s.doc().unwrap().wb, 0, "I6"), Value::number(100.0));

    // Growing into a newly formatted empty cell next to the report refuses without replace: true.
    run(&mut s, "home.fillColor", json!({"range": "J4", "color": "#00FF00"}));
    let j4_style = s.doc().unwrap().wb.sheet(0).unwrap().style_id(CellRef::parse("J4").unwrap());
    let err = s.execute("pivot.addField", json!({"field": "Product", "area": "columns"})).unwrap_err().to_string();
    assert!(err.contains("Sheet1!J4"), "expected collision at J4, got: {err}");
    assert_eq!(s.doc().unwrap().wb.sheet(0).unwrap().style_id(CellRef::parse("J4").unwrap()), j4_style);

    // Merged cells overlapping a PivotTable are refused even with replace: true, and stay intact.
    run(&mut s, "home.mergeCells", json!({"range": "K4:L5"}));
    run(&mut s, "cell.set", json!({"cell": "K4", "input": "Banner"}));
    let err = s
        .execute("pivot.addField", json!({"field": "Product", "area": "columns", "replace": true}))
        .unwrap_err()
        .to_string();
    assert!(err.to_ascii_lowercase().contains("merged"), "expected merged-cell refusal, got: {err}");
    let sh = s.doc().unwrap().wb.sheet(0).unwrap();
    assert_eq!(sh.merges.len(), 1);
    assert_eq!(sh.merges[0].a1(), "K4:L5");
    assert_eq!(sh.value(CellRef::parse("K4").unwrap()), Value::text("Banner"));
    assert_eq!(sh.value(CellRef::parse("K5").unwrap()), Value::Empty);

    // Inserting a brand-new PivotTable overlapping a merge whose top-left sits outside the target
    // area is also refused even with replace: true.
    let err = s
        .execute(
            "insert.pivotTable",
            json!({"source": "A1:D5", "destination": "Sheet1!L5", "rows": ["Region"], "values": ["Sales"], "replace": true}),
        )
        .unwrap_err()
        .to_string();
    assert!(err.to_ascii_lowercase().contains("merged"), "expected merged-cell refusal, got: {err}");
}

#[test]
fn h8_shrunk_report_drops_old_internal_merges_so_regrowth_succeeds() {
    let mut s = sales_session();
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "destination": "Sheet1!H3", "rows": ["Region"], "values": ["Sales"]}));
    let initial_range = s.doc().unwrap().wb.sheet(0).unwrap().pivots[0].last_range.unwrap();
    assert_eq!(initial_range.a1(), "H3:I6");

    // Simulate an internal merge inside the bottom row of last_range (H6:I6) plus an unrelated
    // external merge (K10:L11).
    let internal_merge = RangeRef::parse("H6:I6").unwrap();
    let external_merge = RangeRef::parse("K10:L11").unwrap();
    {
        let sh = std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb).sheet_mut(0).unwrap();
        sh.merges.push(internal_merge);
        sh.merges.push(external_merge);
    }

    // Filter down to a single Region so the report shrinks to H3:I5 (H6:I6 is now in old \ area).
    run(&mut s, "pivot.filter", json!({"pivot": "PivotTable1", "field": "Region", "selected": ["East"]}));
    {
        let sh = s.doc().unwrap().wb.sheet(0).unwrap();
        assert_eq!(sh.pivots[0].last_range.unwrap().a1(), "H3:I5");
        assert_eq!(sh.merges, vec![external_merge], "internal merge in old \\ area must be dropped while external merge stays");
    }

    // Clearing the filter regrows back to H3:I6 without hitting a stale merged-cell error.
    run(&mut s, "pivot.filter", json!({"pivot": "PivotTable1", "field": "Region", "selected": null}));
    let wb = &s.doc().unwrap().wb;
    assert_eq!(wb.sheet(0).unwrap().pivots[0].last_range.unwrap().a1(), "H3:I6");
    assert_eq!(cell_val(wb, 0, "I6"), Value::number(100.0));
}

#[test]
fn h8_refresh_on_open_allows_format_only_cells_but_still_refuses_content() {
    // 1. Empty last_range (e.g. Google Sheets export) with a format-only styled cell in the area.
    let mut s = sales_session();
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "destination": "Sheet1!H3", "rows": ["Region"], "values": ["Sales"]}));
    let mut wb = Workbook::clone(&s.doc().unwrap().wb);
    let old = wb.sheet(0).unwrap().pivots[0].last_range.unwrap();
    wb.sheet_mut(0).unwrap().take_cells(old);
    wb.sheet_mut(0).unwrap().pivots[0].last_range = None;
    let mut styled = gridcraft_model::Style::default();
    styled.font.bold = true;
    let sid = wb.styles.intern(styled);
    wb.sheet_mut(0).unwrap().set_cell(CellRef::parse("H5").unwrap(), Cell::styled(Value::Empty, sid));

    let doc = DocState::new(wb, None, "gsheets.xlsx".into(), Trust::FromFile);
    assert!(doc.open_notices.is_empty(), "format-only cell must not abort refresh_on_open: {:?}", doc.open_notices);
    assert_eq!(doc.wb.sheet(0).unwrap().pivots[0].last_range.unwrap().a1(), "H3:I6");
    assert_eq!(cell_val(&doc.wb, 0, "I6"), Value::number(100.0));

    // 2. Expanding refresh_on_load pivot: succeeds over a format-only neighbour cell.
    let mut s2 = sales_session();
    run(&mut s2, "insert.pivotTable", json!({"source": "A1:D5", "destination": "Sheet1!H3", "rows": ["Region"], "values": ["Sales"]}));
    run(&mut s2, "pivot.filter", json!({"pivot": "PivotTable1", "field": "Region", "selected": ["East"]}));
    run(&mut s2, "home.fillColor", json!({"range": "H6", "color": "#FFEEAA"}));
    let mut wb_fmt = Workbook::clone(&s2.doc().unwrap().wb);
    {
        let pt = &mut wb_fmt.sheet_mut(0).unwrap().pivots[0];
        pt.set_filter("Region", None, pt.field_group("Region"));
        pt.import.refresh_on_load = true;
    }
    let mut wb_content = wb_fmt.clone();
    wb_content.sheet_mut(0).unwrap().set_cell(CellRef::parse("H6").unwrap(), Cell::value(Value::text("Keep me")));

    let doc_fmt = DocState::from_saved(wb_fmt, None, "styled.xlsx".into(), Trust::FromFile);
    assert!(doc_fmt.open_notices.is_empty(), "expanding refresh_on_open over format-only cell must succeed: {:?}", doc_fmt.open_notices);
    assert_eq!(doc_fmt.wb.sheet(0).unwrap().pivots[0].last_range.unwrap().a1(), "H3:I6");
    assert_eq!(cell_val(&doc_fmt.wb, 0, "I6"), Value::number(100.0));

    // 3. Expanding refresh_on_load pivot over a cell with actual content still refuses with notice.
    let doc_content = DocState::from_saved(wb_content, None, "blocked.xlsx".into(), Trust::FromFile);
    assert_eq!(doc_content.open_notices.len(), 1, "expected refresh_on_open notice when content blocks expansion");
    assert_eq!(cell_val(&doc_content.wb, 0, "H6"), Value::text("Keep me"));
    assert_eq!(doc_content.wb.sheet(0).unwrap().pivots[0].last_range.unwrap().a1(), "H3:I5");
}

// ---------------------------------------------------------------- H9

#[test]
fn h9_multiple_report_filters_keep_origin_at_row_1_and_push_body_down() {
    let mut s = sales_session();
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "rows": ["Region"], "values": ["Sales"], "filters": ["Product"]}));
    {
        let wb = &s.doc().unwrap().wb;
        let si = wb.active_sheet();
        let pt = &wb.sheet(si).unwrap().pivots[0];
        assert_eq!(pt.anchor, CellRef::parse("A3").unwrap());
        assert_eq!(pt.last_range.unwrap().start, CellRef::parse("A1").unwrap());
        assert_eq!(cell_val(wb, si, "A1"), Value::text("Product"));
        assert_eq!(cell_val(wb, si, "A2"), Value::Empty);
        assert_eq!(cell_val(wb, si, "A3"), Value::text("Row Labels"));
    }

    // Adding a 2nd report filter must keep origin at A1 (no blank rows 1-2) and push body to A4.
    run(&mut s, "pivot.addField", json!({"field": "Channel", "area": "filters"}));
    {
        let wb = &s.doc().unwrap().wb;
        let si = wb.active_sheet();
        let pt = &wb.sheet(si).unwrap().pivots[0];
        assert_eq!(pt.anchor, CellRef::parse("A4").unwrap(), "body anchor must move to A4");
        assert_eq!(pt.last_range.unwrap().start, CellRef::parse("A1").unwrap(), "origin must stay at A1");
        assert_eq!(cell_val(wb, si, "A1"), Value::text("Product"));
        assert_eq!(cell_val(wb, si, "A2"), Value::text("Channel"));
        assert_eq!(cell_val(wb, si, "A3"), Value::Empty);
        assert_eq!(cell_val(wb, si, "A4"), Value::text("Row Labels"));
        assert_eq!(cell_val(wb, si, "B7"), Value::number(100.0));
    }

    // GETPIVOTDATA against the updated anchor works.
    run(&mut s, "cell.set", json!({"cell": "E1", "input": r#"=GETPIVOTDATA("Sales", A4)"#}));
    let si = s.doc().unwrap().wb.active_sheet();
    assert_eq!(cell_val(&s.doc().unwrap().wb, si, "E1"), Value::number(100.0));

    // Creating directly with 2 report filters on a new sheet starts at A1 with anchor A4.
    let mut s2 = sales_session();
    let res = run(
        &mut s2,
        "insert.pivotTable",
        json!({"source": "A1:D5", "rows": ["Region"], "values": ["Sales"], "filters": ["Product", "Channel"]}),
    );
    assert_eq!(res["anchor"], "A4");
    assert!(res["range"].as_str().unwrap().starts_with("A1:"), "got {}", res["range"]);
}

// ---------------------------------------------------------------- H10

#[test]
fn h10_sheet_scoped_defined_name_works_on_new_sheet_other_sheet_and_qualified() {
    let mut s = sales_session();
    run(&mut s, "sheet.rename", json!({"name": "Q1 Data"}));
    run(&mut s, "formulas.defineName", json!({"name": "LocalSales", "refersTo": "='Q1 Data'!$A$1:$D$5", "scope": "Q1 Data"}));

    // 1. Bare sheet-scoped name when creating a PivotTable on a new sheet.
    let res = run(&mut s, "insert.pivotTable", json!({"source": "LocalSales", "rows": ["Region"], "values": ["Sales"]}));
    assert_eq!(res["source"], "'Q1 Data'!LocalSales");
    let si = s.doc().unwrap().wb.active_sheet();
    assert_eq!(cell_val(&s.doc().unwrap().wb, si, "B6"), Value::number(100.0));

    // 2. Bare sheet-scoped name from active sheet targeting another existing sheet.
    run(&mut s, "home.insertSheet", json!({"name": "Summary"}));
    run(&mut s, "sheet.activate", json!({"sheet": "Q1 Data"}));
    run(
        &mut s,
        "insert.pivotTable",
        json!({"source": "LocalSales", "destination": "Summary!A3", "rows": ["Region"], "values": ["Sales"]}),
    );
    let sum_i = sheet_idx(&s.doc().unwrap().wb, "Summary");
    assert_eq!(cell_val(&s.doc().unwrap().wb, sum_i, "B6"), Value::number(100.0));

    // 3. Explicit Sheet!Name syntax while on another sheet.
    run(&mut s, "sheet.activate", json!({"sheet": "Summary"}));
    run(
        &mut s,
        "insert.pivotTable",
        json!({"source": "'Q1 Data'!LocalSales", "destination": "Summary!E3", "rows": ["Product"], "values": ["Sales"]}),
    );
    assert_eq!(cell_val(&s.doc().unwrap().wb, sum_i, "F6"), Value::number(100.0));

    // Renaming the source sheet keeps all PivotTables refreshable.
    run(&mut s, "sheet.rename", json!({"sheet": "Q1 Data", "name": "FY Data"}));
    run(&mut s, "cell.set", json!({"sheet": "FY Data", "cell": "D2", "input": 110}));
    let out = run(&mut s, "data.refreshAll", json!({}));
    assert_eq!(out["errors"], json!([]));
    assert_eq!(cell_val(&s.doc().unwrap().wb, sum_i, "B6"), Value::number(200.0));
    assert_eq!(cell_val(&s.doc().unwrap().wb, sum_i, "F6"), Value::number(200.0));
}

// ---------------------------------------------------------------- H11

#[test]
fn h11_copying_sheet_assigns_unique_pivot_id_name_and_retargets_charts_and_slicers() {
    let mut s = sales_session();
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "rows": ["Region"], "values": ["Sales"]}));
    run(&mut s, "insert.pivotChart", json!({"pivot": "A3"}));
    run(&mut s, "insert.slicer", json!({"pivot": "PivotTable1", "field": "Product"}));

    let orig_si = s.doc().unwrap().wb.active_sheet();
    let orig_sheet = s.doc().unwrap().wb.sheet(orig_si).unwrap().name.clone();
    let orig_pt = s.doc().unwrap().wb.sheet(orig_si).unwrap().pivots[0].clone();

    // Copy the PivotTable sheet.
    run(&mut s, "sheet.move", json!({"sheet": orig_si, "to": orig_si + 1, "copy": true}));
    let copy_si = s.doc().unwrap().wb.active_sheet();
    assert_ne!(copy_si, orig_si);

    let (copy_sheet, copy_pt, copy_slicer_id) = {
        let wb = &s.doc().unwrap().wb;
        let sh = wb.sheet(copy_si).unwrap();
        let copy_pt = sh.pivots[0].clone();
        assert_ne!(copy_pt.id, orig_pt.id, "copied PivotTable must have a fresh id");
        assert_ne!(copy_pt.name, orig_pt.name, "copied PivotTable must have a fresh name");

        // Copied PivotChart links to the copied PivotTable on the copied sheet.
        let ch = &sh.charts[0];
        let expected_link = format!("'{}'!{}", sh.name, copy_pt.name);
        assert_eq!(ch.pivot.as_deref(), Some(expected_link.as_str()));

        // Original PivotChart still links to original PivotTable.
        let orig_ch = &wb.sheet(orig_si).unwrap().charts[0];
        assert_eq!(orig_ch.pivot.as_deref(), Some(format!("{orig_sheet}!{}", orig_pt.name).as_str()));

        // Copied slicer targets the copied sheet, copied pivot name, and copied pivot id.
        let sl = &sh.slicers[0];
        match &sl.source {
            SlicerSource::Pivot { pivots, .. } => {
                assert_eq!(pivots.len(), 1);
                assert_eq!(pivots[0].sheet, sh.name);
                assert_eq!(pivots[0].name, copy_pt.name);
                assert_eq!(pivots[0].id, Some(copy_pt.id));
            }
            other => panic!("expected Pivot slicer, got {other:?}"),
        }
        (sh.name.clone(), copy_pt, sl.id)
    };

    // Filtering via the copied slicer updates ONLY the copied PivotTable and its PivotChart.
    run(&mut s, "slicer.toggle", json!({"slicer": copy_slicer_id, "value": "Apple"}));
    {
        let wb = &s.doc().unwrap().wb;
        assert_eq!(cell_val(wb, copy_si, "B6"), Value::number(40.0), "copied pivot filtered to Apple");
        assert_eq!(cell_val(wb, orig_si, "B6"), Value::number(100.0), "original pivot untouched");
        assert_eq!(plotted_values(wb, copy_si, 0), vec![vec![Some(10.0), Some(30.0)]]);
        assert_eq!(plotted_values(wb, orig_si, 0), vec![vec![Some(30.0), Some(70.0)]]);
    }
    let _ = (copy_sheet, copy_pt);
}

// ---------------------------------------------------------------- H12

#[test]
fn h12_converting_source_table_to_range_rewrites_pivot_source_excluding_totals_row() {
    let mut s = sales_session();
    run(&mut s, "insert.table", json!({"range": "A1:D5", "name": "SalesTbl", "header": true}));
    run(&mut s, "table.totalRow", json!({"table": "SalesTbl", "on": true}));
    run(&mut s, "insert.pivotTable", json!({"source": "SalesTbl", "rows": ["Region"], "values": ["Sales"]}));
    let piv_si = s.doc().unwrap().wb.active_sheet();
    assert_eq!(cell_val(&s.doc().unwrap().wb, piv_si, "B6"), Value::number(100.0));

    // Convert SalesTbl to a plain range.
    run(&mut s, "table.convertToRange", json!({"table": "SalesTbl", "sheet": "Sheet1"}));
    {
        let wb = &s.doc().unwrap().wb;
        assert!(wb.sheet(sheet_idx(wb, "Sheet1")).unwrap().tables.is_empty());
        let pt = &wb.sheet(piv_si).unwrap().pivots[0];
        assert_eq!(pt.source, "Sheet1!$A$1:$D$5", "totals row 6 must be excluded");
        assert!(pt.binding.0.is_none());
    }

    // Mutate data and refresh: must succeed and not double-count the old totals row.
    run(&mut s, "cell.set", json!({"sheet": "Sheet1", "cell": "D2", "input": 60}));
    run(&mut s, "pivot.refresh", json!({"pivot": "PivotTable1"}));
    assert_eq!(cell_val(&s.doc().unwrap().wb, piv_si, "B6"), Value::number(150.0));

    // Undo restores the table and original table source.
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    let wb = &s.doc().unwrap().wb;
    assert_eq!(wb.sheet(sheet_idx(wb, "Sheet1")).unwrap().tables.len(), 1);
    assert_eq!(wb.sheet(piv_si).unwrap().pivots[0].source, "SalesTbl");
}

// ---------------------------------------------------------------- H13

#[test]
fn h13_insert_delete_cells_and_move_columns_protect_pivots_and_shift_style_grid() {
    let mut s = sales_session();
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "destination": "Sheet1!F4", "rows": ["Region"], "values": ["Sales"]}));

    // Partial shifts into the PivotTable are refused.
    for (cmd, params) in [
        ("home.insertCells", json!({"range": "F2", "shift": "down"})),
        ("home.insertCells", json!({"range": "E5", "shift": "right"})),
        ("home.deleteCells", json!({"range": "F2", "shift": "up"})),
        ("home.deleteCells", json!({"range": "E5", "shift": "left"})),
        ("sheet.moveColumns", json!({"cols": "F:F", "before": 9})),
        ("sheet.moveColumns", json!({"cols": "I:I", "before": 6})),
    ] {
        let err = s.execute(cmd, params).unwrap_err().to_string();
        assert!(err.contains("affect a PivotTable"), "{cmd}: {err}");
    }

    // insertCells/deleteCells with shift="row"/"column" honors explicit `sheet` and shifts style_grid.
    run(&mut s, "home.insertSheet", json!({"name": "Other"}));
    run(&mut s, "home.insertCells", json!({"sheet": "Sheet1", "range": "A2:A2", "shift": "row"}));
    {
        let wb = &s.doc().unwrap().wb;
        let s1 = sheet_idx(wb, "Sheet1");
        let pt = &wb.sheet(s1).unwrap().pivots[0];
        assert_eq!(pt.anchor, CellRef::parse("F5").unwrap());
        assert_eq!(pt.last_range.unwrap().start, CellRef::parse("F5").unwrap());
        assert_eq!(pt.style_grid.0.as_ref().unwrap().body_range.unwrap().start, CellRef::parse("F5").unwrap());
    }

    // moveColumns outside the PivotTable shifts anchor, last_range, and style_grid together.
    run(&mut s, "sheet.moveColumns", json!({"sheet": "Sheet1", "cols": "I:I", "before": 5}));
    {
        let wb = &s.doc().unwrap().wb;
        let s1 = sheet_idx(wb, "Sheet1");
        let pt = &wb.sheet(s1).unwrap().pivots[0];
        assert_eq!(pt.anchor, CellRef::parse("G5").unwrap());
        assert_eq!(pt.last_range.unwrap().start, CellRef::parse("G5").unwrap());
        assert_eq!(pt.style_grid.0.as_ref().unwrap().body_range.unwrap().start, CellRef::parse("G5").unwrap());
    }
}

// ---------------------------------------------------------------- H14

#[test]
fn h14_pivot_delete_and_delete_sheet_detach_cross_sheet_charts_and_preserve_plotted_data() {
    let mut s = sales_session();
    run(&mut s, "insert.pivotTable", json!({"source": "A1:D5", "rows": ["Region"], "values": ["Sales"]}));
    let piv_sheet_name = s.doc().unwrap().wb.active().unwrap().name.clone();
    // Same-sheet PivotChart + slicer.
    run(&mut s, "insert.pivotChart", json!({"pivot": "A3"}));
    run(&mut s, "insert.slicer", json!({"pivot": "PivotTable1", "field": "Product"}));
    // Add a Dashboard sheet with a cross-sheet PivotChart and a cross-sheet slicer linked to the same PivotTable.
    run(&mut s, "home.insertSheet", json!({"name": "Dashboard"}));
    {
        let d = s.doc_mut().unwrap();
        let piv_i = sheet_idx(&d.wb, &piv_sheet_name);
        let dash_i = sheet_idx(&d.wb, "Dashboard");
        let mut cross_chart = d.wb.sheet(piv_i).unwrap().charts[0].clone();
        cross_chart.id = d.wb.next_object_id();
        let mut cross_slicer = d.wb.sheet(piv_i).unwrap().slicers[0].clone();
        cross_slicer.id = cross_chart.id + 1;
        let wb = std::sync::Arc::make_mut(&mut d.wb);
        let dash = wb.sheet_mut(dash_i).unwrap();
        dash.charts.push(cross_chart);
        dash.slicers.push(cross_slicer);
    }

    let expected_vals = vec![vec![Some(30.0), Some(70.0)]];
    let expected_cats = vec!["East".to_string(), "West".to_string()];

    // 1. pivot.delete detaches BOTH same-sheet and cross-sheet PivotCharts and freezes their data.
    run(&mut s, "sheet.activate", json!({"sheet": piv_sheet_name}));
    run(&mut s, "pivot.delete", json!({"pivot": "PivotTable1"}));
    {
        let wb = &s.doc().unwrap().wb;
        let piv_i = sheet_idx(wb, &piv_sheet_name);
        let dash_i = sheet_idx(wb, "Dashboard");
        assert!(wb.sheet(piv_i).unwrap().pivots.is_empty());
        assert_eq!(wb.sheet(piv_i).unwrap().charts[0].pivot, None);
        assert_eq!(wb.sheet(dash_i).unwrap().charts[0].pivot, None);
        assert_eq!(plotted_values(wb, piv_i, 0), expected_vals, "same-sheet chart must not be blanked");
        assert_eq!(plotted_categories(wb, piv_i, 0), expected_cats);
        assert_eq!(plotted_values(wb, dash_i, 0), expected_vals, "cross-sheet chart must not be blanked");
        assert_eq!(plotted_categories(wb, dash_i, 0), expected_cats);
        assert!(wb.sheet(piv_i).unwrap().slicers.is_empty());
        assert!(wb.sheet(dash_i).unwrap().slicers.is_empty());

        // Frozen charts survive an XLSX round-trip intact.
        let bytes = gridcraft_engine::io::save_bytes(wb, "detached.xlsx").unwrap();
        let (reopened, _) = gridcraft_engine::io::open_bytes("detached.xlsx", &bytes).unwrap();
        let r_dash = sheet_idx(&reopened, "Dashboard");
        assert_eq!(reopened.sheet(r_dash).unwrap().charts[0].pivot, None);
        assert_eq!(plotted_values(&reopened, r_dash, 0), expected_vals);
        assert_eq!(plotted_categories(&reopened, r_dash, 0), expected_cats);
    }

    // 2. Undo pivot.delete, then delete the PivotTable's sheet: cross-sheet chart & slicer must detach cleanly.
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "home.deleteSheet", json!({"sheet": piv_sheet_name}));
    {
        let wb = &s.doc().unwrap().wb;
        let dash_i = sheet_idx(wb, "Dashboard");
        assert_eq!(wb.sheet(dash_i).unwrap().charts[0].pivot, None, "no dangling chart.pivot after deleteSheet");
        assert_eq!(plotted_values(wb, dash_i, 0), expected_vals, "cross-sheet chart keeps plotted data after deleteSheet");
        assert_eq!(plotted_categories(wb, dash_i, 0), expected_cats);
        assert!(wb.sheet(dash_i).unwrap().slicers.is_empty(), "cross-sheet pivot slicer removed on deleteSheet");
    }
}
