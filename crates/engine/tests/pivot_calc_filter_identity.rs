use gridcraft_core::{CellError, CellRef, DateSystem, Value};
use gridcraft_engine::Session;
use gridcraft_engine::pivot::{FilterSelection, detail_cells, detail_records, distinct_items, read_pivot_source, slicer_tiles};
use gridcraft_model::{PivotDateGroup, PivotFilter, PivotSort, SlicerCrossFilter, pivot_date_group_key, pivot_item_key};
use serde_json::json;

fn val(s: &Session, a1: &str) -> Value {
    s.active().unwrap().wb.active().unwrap().value(CellRef::parse(a1).unwrap())
}

fn display_text(s: &Session, a1: &str) -> String {
    let d = s.active().unwrap();
    let si = d.wb.active_sheet();
    let sh = d.wb.sheet(si).unwrap();
    let at = CellRef::parse(a1).unwrap();
    let v = sh.value(at);
    let fmt = d.wb.styles.get(sh.style_id(at)).num_fmt.display_code(d.wb.region);
    gridcraft_engine::display::format(&v, fmt, &d.wb).text
}

fn find_row(s: &Session, label: &str) -> Option<u32> {
    let d = s.active().unwrap();
    let sh = d.wb.active().unwrap();
    let r = sh.pivots[0].last_range?;
    (r.start.row..=r.end.row).find(|&row| display_text(s, &CellRef::new(row, r.start.col).a1()) == label)
}

#[test]
fn h1_empty_and_text_only_groups_return_blank_not_zero() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Group", "Amount", "Bonus"],
                ["BlankOnly", null, 10],
                ["TextOnly", "n/a", 20],
                ["TextOnly", null, 5],
                ["Neg", -10, 1],
                ["Zero", 0, 2]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Group"], "values": ["Amount"]})).unwrap();
    let row_val = |s: &Session, group: &str| -> Value {
        let r = find_row(s, group).unwrap_or_else(|| panic!("missing row {group}"));
        val(s, &CellRef::new(r, 1).a1())
    };

    let cases: &[(&str, [Value; 4])] = &[
        ("sum", [Value::Empty, Value::Empty, Value::Number(-10.0), Value::Number(0.0)]),
        ("max", [Value::Empty, Value::Empty, Value::Number(-10.0), Value::Number(0.0)]),
        ("min", [Value::Empty, Value::Empty, Value::Number(-10.0), Value::Number(0.0)]),
        ("product", [Value::Empty, Value::Empty, Value::Number(-10.0), Value::Number(0.0)]),
        ("countNumbers", [Value::Empty, Value::Empty, Value::Number(1.0), Value::Number(1.0)]),
        ("count", [Value::Empty, Value::Number(1.0), Value::Number(1.0), Value::Number(1.0)]),
        ("distinctCount", [Value::Empty, Value::Number(1.0), Value::Number(1.0), Value::Number(1.0)]),
        ("average", [Value::Error(CellError::Div0), Value::Error(CellError::Div0), Value::Number(-10.0), Value::Number(0.0)]),
    ];
    for (func, [blank, text_only, neg, zero]) in cases {
        s.execute("pivot.valueSettings", json!({"index": 0, "func": func})).unwrap();
        assert_eq!(row_val(&s, "BlankOnly"), *blank, "func={func}");
        assert_eq!(row_val(&s, "TextOnly"), *text_only, "func={func}");
        assert_eq!(row_val(&s, "Neg"), *neg, "func={func}");
        assert_eq!(row_val(&s, "Zero"), *zero, "func={func}");
        if *func == "sum" {
            assert_eq!(row_val(&s, "Grand Total"), Value::Number(-10.0));
        }
    }
    // Calculated field referencing a blank/non-numeric sum treats blank sum as 0.
    s.execute("pivot.calculatedField", json!({"name": "Total", "formula": "=Amount + Bonus"})).unwrap();
    let total_col = 2;
    let calc_val = |s: &Session, group: &str| -> Value {
        let r = find_row(s, group).unwrap();
        val(s, &CellRef::new(r, total_col).a1())
    };
    assert_eq!(calc_val(&s, "BlankOnly"), Value::Number(10.0));
    assert_eq!(calc_val(&s, "TextOnly"), Value::Number(25.0));
    assert_eq!(calc_val(&s, "Neg"), Value::Number(-9.0));
}

#[test]
fn h3_running_total_carries_forward_empty_intersections_and_propagates_errors() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Step", "Region", "Sales"],
                ["1-Jan", "East", 100],
                ["1-Jan", "West", 20],
                ["2-Feb", "West", 30],
                ["3-Mar", "East", 50],
                ["3-Mar", "North", 40],
                ["4-Apr", "West", 10],
                ["5-May", "East", "non-numeric"]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Step"], "columns": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "sum", "showAs": "runningTotal"})).unwrap();

    // Columns are sorted: East (col 1), North (col 2), West (col 3), Grand Total (col 4).
    let cell_at = |step: &str, col: u32| -> Value {
        let r = find_row(&s, step).unwrap_or_else(|| panic!("missing row {step}"));
        val(&s, &CellRef::new(r, col).a1())
    };

    // East: 1-Jan=100, 2-Feb=<empty -> 100>, 3-Mar=150, 4-Apr=<empty -> 150>, 5-May=<text -> 150>
    assert_eq!(cell_at("1-Jan", 1), Value::Number(100.0));
    assert_eq!(cell_at("2-Feb", 1), Value::Number(100.0));
    assert_eq!(cell_at("3-Mar", 1), Value::Number(150.0));
    assert_eq!(cell_at("4-Apr", 1), Value::Number(150.0));
    assert_eq!(cell_at("5-May", 1), Value::Number(150.0));

    // North: leading empty intersections stay blank until 3-Mar=40, then carry forward 40.
    assert_eq!(cell_at("1-Jan", 2), Value::Empty);
    assert_eq!(cell_at("2-Feb", 2), Value::Empty);
    assert_eq!(cell_at("3-Mar", 2), Value::Number(40.0));
    assert_eq!(cell_at("4-Apr", 2), Value::Number(40.0));
    assert_eq!(cell_at("5-May", 2), Value::Number(40.0));

    // West: 1-Jan=20, 2-Feb=50, 3-Mar=<empty -> 50>, 4-Apr=60, 5-May=<empty -> 60>
    assert_eq!(cell_at("1-Jan", 3), Value::Number(20.0));
    assert_eq!(cell_at("2-Feb", 3), Value::Number(50.0));
    assert_eq!(cell_at("3-Mar", 3), Value::Number(50.0));
    assert_eq!(cell_at("4-Apr", 3), Value::Number(60.0));
    assert_eq!(cell_at("5-May", 3), Value::Number(60.0));

    // Now test error propagation in RunningTotal across populated AND empty intersections.
    let mut err_s = Session::new();
    err_s.new_workbook();
    err_s
        .execute(
            "range.setValues",
            json!({
                "range": "A1",
                "values": [
                    ["Step", "Region", "Sales"],
                    ["1-A", "East", 100],
                    ["2-B", "East", 0],
                    ["3-C", "West", 10],
                    ["4-D", "East", 50]
                ]
            }),
        )
        .unwrap();
    // Put a #DIV/0! error into C3 (Step 2-B, East).
    err_s.execute("cell.set", json!({"cell": "C3", "input": "=1/0"})).unwrap();
    err_s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    err_s.execute("insert.pivotTable", json!({"rows": ["Step"], "columns": ["Region"], "values": ["Sales"]})).unwrap();
    err_s.execute("pivot.valueSettings", json!({"index": 0, "func": "sum", "showAs": "runningTotal"})).unwrap();

    let err_cell = |step: &str, col: u32| -> Value {
        let r = find_row(&err_s, step).unwrap_or_else(|| panic!("missing row {step}"));
        val(&err_s, &CellRef::new(r, col).a1())
    };
    // East (col 1): 1-A=100, 2-B=#DIV/0!, 3-C=<empty intersection -> #DIV/0!>, 4-D=#DIV/0!
    assert_eq!(err_cell("1-A", 1), Value::Number(100.0));
    assert_eq!(err_cell("2-B", 1), Value::Error(CellError::Div0));
    assert_eq!(err_cell("3-C", 1), Value::Error(CellError::Div0));
    assert_eq!(err_cell("4-D", 1), Value::Error(CellError::Div0));
    // West (col 2) is unaffected by East's error.
    assert_eq!(err_cell("1-A", 2), Value::Empty);
    assert_eq!(err_cell("2-B", 2), Value::Empty);
    assert_eq!(err_cell("3-C", 2), Value::Number(10.0));
    assert_eq!(err_cell("4-D", 2), Value::Number(10.0));
}

#[test]
fn h4_typed_filter_slicer_and_formatted_number_identity() {
    // 1) Number 100 vs text "100" AND empty cell vs literal "(blank)".
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Code", "BlankField", "Sales"],
                [100, null, 10],
                ["100", "(blank)", 20],
                ["Other", "Alpha", 5]
            ]
        }),
    )
    .unwrap();
    // Ensure A3 is text "100" (not coerced to number).
    s.execute("cell.set", json!({"cell": "A3", "input": "'100"})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Code"], "filters": ["BlankField"], "values": ["Sales"]})).unwrap();

    let (num_key, text_key) = {
        let d = s.active().unwrap();
        let si = d.wb.active_sheet();
        let pt = &d.wb.sheet(si).unwrap().pivots[0];
        let src = read_pivot_source(&d.wb, pt, si).unwrap();
        let items = distinct_items(&d.wb, &src, 0, PivotDateGroup::None, 100);
        assert_eq!(items.len(), 3, "number 100, text '100', and 'Other' must stay distinct");
        let n = items.iter().find(|it| it.key == pivot_item_key(DateSystem::default(), &Value::Number(100.0), PivotDateGroup::None)).unwrap();
        let t = items.iter().find(|it| it.key == pivot_item_key(DateSystem::default(), &Value::text("100"), PivotDateGroup::None)).unwrap();
        assert_eq!(n.label, "100");
        assert_eq!(t.label, "100");
        assert_ne!(n.key, t.key);
        (n.key.clone(), t.key.clone())
    };

    // Filter to number 100 via typed key -> only 10 (not 30!).
    s.execute("pivot.filter", json!({"field": "Code", "selected": ["100"], "keys": [num_key]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(10.0));

    // Filter to text "100" via typed key -> only 20 (not 30!).
    s.execute("pivot.filter", json!({"field": "Code", "selected": ["100"], "keys": [text_key]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(20.0));

    // Filter to number 100 via JSON numeric selected: [100] -> infers typed numeric key -> only 10!
    s.execute("pivot.filter", json!({"field": "Code", "selected": [100]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(10.0));

    // Clear Code filter; test BlankField empty vs literal "(blank)" + GETPIVOTDATA.
    s.execute("pivot.filter", json!({"field": "Code", "selected": null})).unwrap();
    s.execute("pivot.filter", json!({"field": "BlankField", "selected": [null]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(10.0));
    s.execute("cell.set", json!({"cell": "F1", "input": r#"=GETPIVOTDATA("Sales",$A$3,"BlankField","")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "F2", "input": r#"=GETPIVOTDATA("Sales",$A$3,"BlankField","(blank)")"#})).unwrap();
    assert_eq!(val(&s, "F1"), Value::Number(10.0));
    assert_eq!(val(&s, "F2"), Value::Error(CellError::Ref));

    let literal_blank_key = pivot_item_key(DateSystem::default(), &Value::text("(blank)"), PivotDateGroup::None);
    s.execute("pivot.filter", json!({"field": "BlankField", "selected": ["(blank)"], "keys": [literal_blank_key]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(20.0));
    assert_eq!(val(&s, "F1"), Value::Error(CellError::Ref));
    assert_eq!(val(&s, "F2"), Value::Number(20.0));

    // 2) Formatted numbers collapsing to the same display label (1.2 and 1.4 formatted as "0" -> both "1") + Slicer.
    let mut fmt_s = Session::new();
    fmt_s.new_workbook();
    fmt_s
        .execute(
            "range.setValues",
            json!({
                "range": "A1",
                "values": [
                    ["Score", "Sales"],
                    [1.2, 10],
                    [1.4, 20],
                    [-0.0, 3],
                    [0.0, 4]
                ]
            }),
        )
        .unwrap();
    fmt_s.execute("home.formatCells", json!({"range": "A2:A5", "style": {"num_fmt": "0"}})).unwrap();
    fmt_s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    fmt_s.execute("insert.pivotTable", json!({"rows": ["Score"], "values": ["Sales"]})).unwrap();
    fmt_s.execute("insert.slicer", json!({"field": "Score"})).unwrap();

    let (tiles, k12, k14) = {
        let d = fmt_s.active().unwrap();
        let si = d.wb.active_sheet();
        let pt = &d.wb.sheet(si).unwrap().pivots[0];
        let tiles = slicer_tiles(&d.wb, pt, si, "Score", PivotSort::Asc, SlicerCrossFilter::None);
        // -0.0 and +0.0 collapse into ONE item ("0"), while 1.2 and 1.4 stay TWO distinct items both labelled "1".
        assert_eq!(tiles.len(), 3, "expected 0, 1.2, 1.4 (not duplicated -0.0): {tiles:?}");
        assert_eq!(tiles[1].label, "1");
        assert_eq!(tiles[2].label, "1");
        assert_ne!(tiles[1].identity, tiles[2].identity);
        (tiles.clone(), tiles[1].identity.clone(), tiles[2].identity.clone())
    };
    let slicer_id = fmt_s.active().unwrap().wb.active().unwrap().slicers[0].id;

    // Toggle 1.2 tile by identity -> only 10 (not 30!) and tile selection reflects ONLY 1.2.
    fmt_s.execute("slicer.toggle", json!({"slicer": slicer_id, "value": k12})).unwrap();
    let gt_row = find_row(&fmt_s, "Grand Total").unwrap();
    assert_eq!(val(&fmt_s, &CellRef::new(gt_row, 1).a1()), Value::Number(10.0));
    {
        let d = fmt_s.active().unwrap();
        let si = d.wb.active_sheet();
        let pt = &d.wb.sheet(si).unwrap().pivots[0];
        let after = slicer_tiles(&d.wb, pt, si, "Score", PivotSort::Asc, SlicerCrossFilter::None);
        assert_eq!(after.iter().map(|t| t.selected).collect::<Vec<_>>(), vec![false, true, false]);
        assert_eq!(after[1].identity, tiles[1].identity);
    }

    // Toggle 1.4 tile by identity -> only 20!
    fmt_s.execute("slicer.toggle", json!({"slicer": slicer_id, "value": k14})).unwrap();
    let gt_row = find_row(&fmt_s, "Grand Total").unwrap();
    assert_eq!(val(&fmt_s, &CellRef::new(gt_row, 1).a1()), Value::Number(20.0));
}

#[test]
fn h6_format_and_date_detection_scans_past_blank_or_general_first_row() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["DateBlankFirst", "DateGeneralFirst", "Price"],
                [null, 45292, null],
                [45292, 45323, 12.5],
                [45323, 45352, 25.0]
            ]
        }),
    )
    .unwrap();
    // Row 2 has General format for all three columns; rows 3..4 carry date and currency formats.
    s.execute("home.formatCells", json!({"range": "A3:B4", "style": {"num_fmt": "yyyy-mm-dd"}})).unwrap();
    s.execute("home.formatCells", json!({"range": "C3:C4", "style": {"num_fmt": "$#,##0.00"}})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["DateBlankFirst"], "values": ["Price"]})).unwrap();

    // Source detection must mark both date columns as dates and pick up formats from row 3.
    let fields = s.execute("pivot.fields", json!({})).unwrap();
    let by_name = |name: &str| fields["fields"].as_array().unwrap().iter().find(|f| f["name"] == name).unwrap().clone();
    assert_eq!(by_name("DateBlankFirst")["date"], json!(true));
    assert_eq!(by_name("DateGeneralFirst")["date"], json!(true));
    assert_eq!(by_name("Price")["date"], json!(false));

    // Dates must render formatted ("2024-01-01", "2024-02-01"), NOT raw serials 45292/45323!
    assert!(find_row(&s, "2024-01-01").is_some(), "expected formatted date 2024-01-01");
    assert!(find_row(&s, "2024-02-01").is_some(), "expected formatted date 2024-02-01");
    assert!(find_row(&s, "45292").is_none(), "must not render raw serial 45292");

    // Price value column must inherit currency format "$#,##0.00" from row 3.
    let r = find_row(&s, "2024-01-01").unwrap();
    assert_eq!(display_text(&s, &CellRef::new(r, 1).a1()), "$12.50");

    // Date grouping on DateBlankFirst must work even though row 1 was blank.
    s.execute("pivot.group", json!({"field": "DateBlankFirst", "by": "months"})).unwrap();
    assert!(find_row(&s, "Jan").is_some());
    assert!(find_row(&s, "Feb").is_some());
}

#[test]
fn running_total_carried_forward_empty_cells_not_show_details_targets() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Step", "Region", "Sales"],
                ["1-Jan", "East", 100],
                ["2-Feb", "West", 30]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Step"], "columns": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "sum", "showAs": "runningTotal"})).unwrap();

    let jan_row = find_row(&s, "1-Jan").unwrap();
    let feb_row = find_row(&s, "2-Feb").unwrap();
    // (2-Feb, East) carries forward 100.0 even though no source record exists at that intersection.
    assert_eq!(val(&s, &CellRef::new(jan_row, 1).a1()), Value::Number(100.0));
    assert_eq!(val(&s, &CellRef::new(feb_row, 1).a1()), Value::Number(100.0));

    {
        let d = s.active().unwrap();
        let si = d.wb.active_sheet();
        let pt = &d.wb.sheet(si).unwrap().pivots[0];
        let r = pt.last_range.unwrap();
        let jan_rel = (jan_row - r.start.row, 1 - r.start.col);
        let feb_rel = (feb_row - r.start.row, 1 - r.start.col);
        let cells = detail_cells(&d.wb, pt, si).unwrap();
        assert!(cells.contains(&jan_rel), "populated intersection must be a Show Details target");
        assert!(!cells.contains(&feb_rel), "carried-forward empty RunningTotal cell must NOT be a Show Details target");
        assert_eq!(detail_records(&d.wb, pt, si, jan_rel.0, jan_rel.1).unwrap().map(|(_, recs)| recs.len()), Some(1));
        assert!(detail_records(&d.wb, pt, si, feb_rel.0, feb_rel.1).unwrap().is_none());
    }

    // GETPIVOTDATA still reads the carried-forward RunningTotal value.
    s.execute("cell.set", json!({"cell": "F1", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Step","2-Feb","Region","East")"#})).unwrap();
    assert_eq!(val(&s, "F1"), Value::Number(100.0));
}

#[test]
fn getpivotdata_matches_date_grouped_report_filter_with_typed_keys() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Date", "Region", "Sales"],
                [45306, "East", 100],
                [45342, "East", 250],
                [45667, "East", 40]
            ]
        }),
    )
    .unwrap();
    s.execute("home.formatCells", json!({"range": "A2:A4", "style": {"num_fmt": "yyyy-mm-dd"}})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Date", "from": "columns", "to": "filters"})).unwrap();
    // Simulate UI checklist submitting typed date-group key "\0g:1" for "Jan".
    let jan_key = pivot_date_group_key(PivotDateGroup::Months, "Jan").unwrap();
    s.execute("pivot.filter", json!({"field": "Date", "selected": ["Jan"], "keys": [jan_key]})).unwrap();

    s.execute("cell.set", json!({"cell": "F1", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date","Jan")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "F2", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date","Feb")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "F3", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date","")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "F4", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date",45306)"#})).unwrap();
    assert_eq!(val(&s, "F1"), Value::Number(140.0));
    assert_eq!(val(&s, "F2"), Value::Error(CellError::Ref));
    assert_eq!(val(&s, "F3"), Value::Error(CellError::Ref));
    assert_eq!(val(&s, "F4"), Value::Number(140.0));

    // Also verify Years grouping with both string "2024" and numeric 2024 in GETPIVOTDATA.
    s.execute("pivot.filter", json!({"field": "Date", "selected": null})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Date", "from": "filters", "to": "columns"})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "years"})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Date", "from": "columns", "to": "filters"})).unwrap();
    let y2024_key = pivot_date_group_key(PivotDateGroup::Years, "2024").unwrap();
    s.execute("pivot.filter", json!({"field": "Date", "selected": ["2024"], "keys": [y2024_key]})).unwrap();
    s.execute("cell.set", json!({"cell": "F5", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date","2024")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "F6", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date",2024)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "F7", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Date","2025")"#})).unwrap();
    assert_eq!(val(&s, "F5"), Value::Number(350.0));
    assert_eq!(val(&s, "F6"), Value::Number(350.0));
    assert_eq!(val(&s, "F7"), Value::Error(CellError::Ref));
}

#[test]
fn mixed_type_json_filter_preserves_typed_keys() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Code", "BlankField", "Sales"],
                [100, null, 10],
                ["100", "(blank)", 20],
                ["Other", "Alpha", 5]
            ]
        }),
    )
    .unwrap();
    s.execute("cell.set", json!({"cell": "A3", "input": "'100"})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Code"], "values": ["Sales"]})).unwrap();

    // Mixed JSON filter [100, "Other"] must keep typed key for numeric 100 and exclude text "100".
    s.execute("pivot.filter", json!({"field": "Code", "selected": [100, "Other"]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(15.0));
    {
        let d = s.active().unwrap();
        let pt = &d.wb.active().unwrap().pivots[0];
        let f = pt.filters.iter().find(|f| f.source_col == "Code").unwrap();
        assert!(f.selected_keys.is_some(), "mixed JSON filter must retain typed keys");
    }

    // Mixed JSON filter [null, "Alpha"] must keep typed blank key and exclude literal "(blank)".
    s.execute("pivot.filter", json!({"field": "Code", "selected": null})).unwrap();
    s.execute("pivot.filter", json!({"field": "BlankField", "selected": [null, "Alpha"]})).unwrap();
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt_row, 1).a1()), Value::Number(15.0));
}

#[test]
fn filter_selection_matches_distinct_items_without_quadratic_scan() {
    let mut s = Session::new();
    s.new_workbook();
    let mut rows = Vec::with_capacity(5001);
    rows.push(json!(["Id", "Val"]));
    for i in 0..5000 {
        rows.push(json!([format!("Item{i}"), 1]));
    }
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Id"], "values": ["Val"]})).unwrap();

    let d = s.active().unwrap();
    let si = d.wb.active_sheet();
    let pt = &d.wb.sheet(si).unwrap().pivots[0];
    let src = read_pivot_source(&d.wb, pt, si).unwrap();
    let items = distinct_items(&d.wb, &src, 0, PivotDateGroup::None, 10_000);
    assert_eq!(items.len(), 5000);

    let keys: Vec<String> = items.iter().skip(1).map(|it| it.key.clone()).collect();
    let filter = PivotFilter { source_col: "Id".into(), selected: None, selected_keys: Some(keys), ..PivotFilter::default() };
    let sel = FilterSelection::from_filter(&filter).unwrap();
    let checked_count = items.iter().filter(|it| sel.matches_distinct_item(it)).count();
    assert_eq!(checked_count, 4999);
    assert!(!sel.matches_distinct_item(&items[0]));
}

#[test]
fn report_filter_caption_handles_selected_keys_only_filters() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Code", "Region", "Sales"],
                [100, "East", 10],
                ["100", "West", 20],
                ["Other", "North", 5]
            ]
        }),
    )
    .unwrap();
    s.execute("cell.set", json!({"cell": "A3", "input": "'100"})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"filters": ["Code"], "rows": ["Region"], "values": ["Sales"]})).unwrap();

    let num_100 = pivot_item_key(DateSystem::default(), &Value::Number(100.0), PivotDateGroup::None);
    let text_100 = pivot_item_key(DateSystem::default(), &Value::text("100"), PivotDateGroup::None);
    let other = pivot_item_key(DateSystem::default(), &Value::text("Other"), PivotDateGroup::None);

    let set_keys = |s: &mut Session, keys: Vec<String>| {
        {
            let d = s.active_mut().unwrap();
            let wb = std::sync::Arc::make_mut(&mut d.wb);
            let si = wb.active_sheet();
            let pt = &mut wb.sheet_mut(si).unwrap().pivots[0];
            let f = pt.filters.iter_mut().find(|f| f.source_col == "Code").unwrap();
            f.selected = None;
            f.selected_keys = Some(keys);
        }
        s.execute("pivot.refresh", json!({})).unwrap();
    };

    set_keys(&mut s, vec![]);
    assert_eq!(val(&s, "B1"), Value::text("(None)"));

    set_keys(&mut s, vec![num_100.clone()]);
    assert_eq!(val(&s, "B1"), Value::text("100"));

    set_keys(&mut s, vec![num_100.clone(), text_100.clone()]);
    assert_eq!(val(&s, "B1"), Value::text("(Multiple Items)"));

    set_keys(&mut s, vec![num_100, text_100, other]);
    assert_eq!(val(&s, "B1"), Value::text("(All)"));
}

#[test]
fn getpivotdata_cross_type_queries_match_keyed_single_item_report_filters() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Year", "When", "Flag", "Region", "Sales"],
                [2024, 45292, true, "East", 100],
                [2024, 45323, false, "East", 40],
                [2025, 45658, true, "East", 250]
            ]
        }),
    )
    .unwrap();
    s.execute("home.formatCells", json!({"range": "B2:B4", "style": {"num_fmt": "yyyy-mm-dd"}})).unwrap();
    s.execute("selection.set", json!({"cell": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"filters": ["Year", "When", "Flag"], "rows": ["Region"], "values": ["Sales"]})).unwrap();

    let anchor = {
        let d = s.active().unwrap();
        let pt = &d.wb.active().unwrap().pivots[0];
        pt.anchor.a1()
    };
    let gp = |s: &mut Session, cell: &str, field: &str, item_expr: &str| -> Value {
        let formula = format!(r#"=GETPIVOTDATA("Sales",{anchor},"{field}",{item_expr})"#);
        s.execute("cell.set", json!({"cell": cell, "input": formula})).unwrap();
        val(s, cell)
    };

    // 1) Numeric report filter Year = 2024 with typed selected_keys.
    let y2024_key = pivot_item_key(DateSystem::default(), &Value::Number(2024.0), PivotDateGroup::None);
    s.execute("pivot.filter", json!({"field": "Year", "selected": ["2024"], "keys": [y2024_key]})).unwrap();
    assert_eq!(gp(&mut s, "H1", "Year", r#""2024""#), Value::Number(140.0));
    assert_eq!(gp(&mut s, "H2", "Year", "2024"), Value::Number(140.0));
    assert_eq!(gp(&mut s, "H3", "Year", r#""2025""#), Value::Error(CellError::Ref));
    assert_eq!(gp(&mut s, "H4", "Year", "TRUE"), Value::Error(CellError::Ref));

    // 2) Formatted date report filter When = 2024-01-01 (serial 45292) with typed selected_keys.
    let d_jan_key = pivot_item_key(DateSystem::default(), &Value::Number(45292.0), PivotDateGroup::None);
    s.execute("pivot.filter", json!({"field": "When", "selected": ["2024-01-01"], "keys": [d_jan_key]})).unwrap();
    assert_eq!(gp(&mut s, "H5", "When", r#""2024-01-01""#), Value::Number(100.0));
    assert_eq!(gp(&mut s, "H6", "When", "45292"), Value::Number(100.0));
    assert_eq!(gp(&mut s, "H7", "When", r#""45292""#), Value::Number(100.0));
    assert_eq!(gp(&mut s, "H8", "When", r#""2024-02-01""#), Value::Error(CellError::Ref));

    // 3) Boolean report filter Flag = TRUE with typed selected_keys.
    let true_key = pivot_item_key(DateSystem::default(), &Value::Bool(true), PivotDateGroup::None);
    s.execute("pivot.filter", json!({"field": "Flag", "selected": ["TRUE"], "keys": [true_key]})).unwrap();
    assert_eq!(gp(&mut s, "H9", "Flag", r#""TRUE""#), Value::Number(100.0));
    assert_eq!(gp(&mut s, "H10", "Flag", "TRUE"), Value::Number(100.0));
    assert_eq!(gp(&mut s, "H11", "Flag", r#""FALSE""#), Value::Error(CellError::Ref));
    assert_eq!(gp(&mut s, "H12", "Flag", "1"), Value::Error(CellError::Ref));
}

#[test]
fn pivot_date_group_key_bounds_days_and_quarters_without_overflow_or_aliasing() {
    // Days: reject out-of-range values that would overflow u32 or alias another month.
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "4294967295-Jan"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "101-Jan"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "0-Jan"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "32-Jan"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "+1-Jan"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "1-Jan").as_deref(), Some("\0g:101"));
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "1-Feb").as_deref(), Some("\0g:201"));
    assert_eq!(pivot_date_group_key(PivotDateGroup::Days, "31-Dec").as_deref(), Some("\0g:1231"));

    // Quarters: bound strictly to 1..=4.
    assert_eq!(pivot_date_group_key(PivotDateGroup::Quarters, "Qtr0"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Quarters, "Qtr5"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Quarters, "Qtr4294967295"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Quarters, "Qtr+1"), None);
    assert_eq!(pivot_date_group_key(PivotDateGroup::Quarters, "Qtr1").as_deref(), Some("\0g:1"));
    assert_eq!(pivot_date_group_key(PivotDateGroup::Quarters, "Qtr4").as_deref(), Some("\0g:4"));

    // Time-only serials under D1900 (dt.day == 0) stay plain numeric keys, matching make_item.
    let k = pivot_item_key(DateSystem::D1900, &Value::Number(0.5), PivotDateGroup::Days);
    assert!(k.starts_with("\0n:"), "expected plain numeric key for time-only serial, got {k:?}");
}
