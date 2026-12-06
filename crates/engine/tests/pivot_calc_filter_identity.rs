use gridcraft_core::{CellError, CellRef, DateSystem, Value};
use gridcraft_engine::Session;
use gridcraft_engine::pivot::{distinct_items, read_pivot_source, slicer_tiles};
use gridcraft_model::{PivotDateGroup, PivotSort, SlicerCrossFilter, pivot_item_key};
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
    // Because Amount contains text ("n/a"), insert.pivotTable defaults to Count; switch to Sum first.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "sum"})).unwrap();

    let row_val = |s: &Session, group: &str| -> Value {
        let r = find_row(s, group).unwrap_or_else(|| panic!("missing row {group}"));
        val(s, &CellRef::new(r, 1).a1())
    };

    // Sum: BlankOnly and TextOnly have no numbers -> blank, NOT 0; real 0 stays 0.
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Empty);
    assert_eq!(row_val(&s, "Neg"), Value::Number(-10.0));
    assert_eq!(row_val(&s, "Zero"), Value::Number(0.0));
    assert_eq!(row_val(&s, "Grand Total"), Value::Number(-10.0));

    // Max: BlankOnly and TextOnly must be blank (not 0 next to -10!).
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "max"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Empty);
    assert_eq!(row_val(&s, "Neg"), Value::Number(-10.0));
    assert_eq!(row_val(&s, "Zero"), Value::Number(0.0));

    // Min: blank on non-numeric groups, -10 on Neg.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "min"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Empty);
    assert_eq!(row_val(&s, "Neg"), Value::Number(-10.0));
    assert_eq!(row_val(&s, "Zero"), Value::Number(0.0));

    // Product: blank on non-numeric groups, real 0 stays 0.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "product"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Empty);
    assert_eq!(row_val(&s, "Neg"), Value::Number(-10.0));
    assert_eq!(row_val(&s, "Zero"), Value::Number(0.0));

    // CountNumbers: blank when 0 numeric cells, 1 when a numeric 0 exists.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "countNumbers"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Empty);
    assert_eq!(row_val(&s, "Neg"), Value::Number(1.0));
    assert_eq!(row_val(&s, "Zero"), Value::Number(1.0));

    // Count: BlankOnly has 0 non-empty values -> blank; TextOnly has 1 non-empty text -> 1.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "count"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Number(1.0));
    assert_eq!(row_val(&s, "Neg"), Value::Number(1.0));
    assert_eq!(row_val(&s, "Zero"), Value::Number(1.0));

    // DistinctCount: BlankOnly -> blank, TextOnly -> 1.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "distinctCount"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Empty);
    assert_eq!(row_val(&s, "TextOnly"), Value::Number(1.0));

    // Average: still #DIV/0! when nums == 0.
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "average"})).unwrap();
    assert_eq!(row_val(&s, "BlankOnly"), Value::Error(CellError::Div0));
    assert_eq!(row_val(&s, "TextOnly"), Value::Error(CellError::Div0));
    assert_eq!(row_val(&s, "Neg"), Value::Number(-10.0));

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
