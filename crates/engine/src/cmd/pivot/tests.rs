use gridcraft_core::{CellError, CellRef, Value};
use gridcraft_model::{PivotLayout, PivotSort};
use serde_json::{Value as Json, json};

use crate::Session;

/// Region, Product, Date, Units, Sales — 12 records over 2026.
fn sales() -> Session {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([
        ["Region", "Product", "Date", "Units", "Sales"],
        ["East", "Apples", "1/15/2026", 10, 100],
        ["West", "Apples", "2/10/2026", 5, 50],
        ["East", "Pears", "3/3/2026", 8, 120],
        ["North", "Pears", "4/20/2026", 2, 30],
        ["West", "Plums", "5/5/2026", 7, 70],
        ["East", "Plums", "6/30/2026", 4, 60],
        ["North", "Apples", "7/4/2026", 9, 90],
        ["West", "Pears", "8/8/2026", 3, 45],
        ["East", "Apples", "9/9/2026", 6, 60],
        ["North", "Plums", "10/10/2026", 1, 15],
        ["West", "Apples", "11/11/2026", 12, 120],
        ["East", "Pears", "12/12/2026", 5, 75]
    ]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s
}
const TOTAL: f64 = 835.0;

fn val(s: &Session, a: &str) -> Value {
    s.doc().unwrap().wb.active().unwrap().value(CellRef::parse(a).unwrap())
}
fn text(s: &Session, a: &str) -> String {
    val(s, a).display()
}
fn pt(s: &Session) -> gridcraft_model::PivotTable {
    s.doc().unwrap().wb.active().unwrap().pivots.last().unwrap().clone()
}
/// Finds the row (0-based) whose first report column holds `label`.
fn find_row(s: &Session, label: &str) -> Option<u32> {
    let p = pt(s);
    let r = p.last_range.unwrap();
    (r.start.row..=r.end.row).find(|row| val(s, &CellRef::new(*row, r.start.col).a1()).display() == label)
}

#[test]
fn insert_creates_placeholder_on_new_sheet() {
    let mut s = sales();
    let r = s.execute("insert.pivotTable", json!({})).unwrap();
    assert_eq!(r["name"], "PivotTable1");
    assert_eq!(r["anchor"], "A3");
    assert_eq!(r["fields"], json!(["Region", "Product", "Date", "Units", "Sales"]));
    let d = s.doc().unwrap();
    assert_eq!(d.wb.sheets.len(), 2);
    assert_eq!(d.wb.active_sheet(), 0, "new sheet goes before the current one");
    assert_eq!(d.wb.active().unwrap().name, "Sheet2");
    assert!(text(&s, "A3").starts_with("PivotTable1"));
    assert_eq!(pt(&s).source, "Sheet1!$A$1:$E$13");
    // One undo step removes it.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 1);
}

#[test]
fn region_by_product_sum_of_sales() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "region", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Product", "area": "columns"})).unwrap();
    let r = s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    assert_eq!(r["range"], "A3:E8");
    assert_eq!(text(&s, "A3"), "Sum of Sales");
    assert_eq!(text(&s, "B3"), "Column Labels");
    assert_eq!(text(&s, "A4"), "Row Labels");
    assert_eq!(text(&s, "B4"), "Apples");
    assert_eq!(text(&s, "C4"), "Pears");
    assert_eq!(text(&s, "D4"), "Plums");
    assert_eq!(text(&s, "E4"), "Grand Total");
    assert_eq!(text(&s, "A5"), "East");
    assert_eq!(text(&s, "A6"), "North");
    assert_eq!(text(&s, "A7"), "West");
    assert_eq!(text(&s, "A8"), "Grand Total");
    assert_eq!(val(&s, "B5"), Value::Number(160.0));
    assert_eq!(val(&s, "C5"), Value::Number(195.0));
    assert_eq!(val(&s, "E5"), Value::Number(415.0));
    assert_eq!(val(&s, "E8"), Value::Number(TOTAL));
    // Column grand totals add up too.
    let sum: f64 = ["B8", "C8", "D8"].iter().map(|a| val(&s, a).as_f64().unwrap()).sum();
    assert_eq!(sum, TOTAL);
    let rows: f64 = ["E5", "E6", "E7"].iter().map(|a| val(&s, a).as_f64().unwrap()).sum();
    assert_eq!(rows, TOTAL);
    // Styles: resolved dynamically via pivot_cell_style (refresh does not bake fills/bold into cell xf).
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    let p = &sh.pivots[0];
    let a4 = CellRef::parse("A4").unwrap();
    assert!(!d.wb.styles.get(sh.style_id(a4)).font.bold);
    assert!(crate::pivot::pivot_cell_style(&d.wb, sh, p, a4).font.bold);
    let g = crate::pivot::pivot_cell_style(&d.wb, sh, p, CellRef::parse("B8").unwrap());
    assert!(g.font.bold && !g.borders.top.is_none());
    // Listing.
    let l = s.execute("pivot.list", json!({})).unwrap();
    assert_eq!(l[0]["values"][0]["name"], "Sum of Sales");
}

#[test]
fn multiple_value_fields_make_a_values_dimension() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales", {"field": "Units", "func": "average"}]})).unwrap();
    assert_eq!(text(&s, "A3"), "Row Labels");
    assert_eq!(text(&s, "B3"), "Sum of Sales");
    assert_eq!(text(&s, "C3"), "Average of Units");
    assert_eq!(text(&s, "A7"), "Grand Total");
    assert_eq!(val(&s, "B7"), Value::Number(TOTAL));
    assert_eq!(val(&s, "C7"), Value::Number(72.0 / 12.0));
    // With a column field the values become the innermost column level.
    s.execute("pivot.addField", json!({"field": "Product", "area": "columns"})).unwrap();
    assert_eq!(text(&s, "B4"), "Apples");
    assert_eq!(text(&s, "B5"), "Sum of Sales");
    assert_eq!(text(&s, "C5"), "Average of Units");
    assert_eq!(text(&s, "D4"), "Pears");
    assert_eq!(text(&s, "H4"), "Total Sum of Sales");
    assert_eq!(text(&s, "I4"), "Total Average of Units");
    let last = pt(&s).last_range.unwrap();
    assert_eq!(val(&s, &CellRef::new(last.end.row, 7).a1()), Value::Number(TOTAL));
}

#[test]
fn date_grouping_by_quarter_and_month() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    // Ungrouped: one row per date, shown with the source date format.
    assert_eq!(pt(&s).last_range.unwrap().height(), 14);
    s.execute("pivot.group", json!({"field": "Date", "by": "quarters"})).unwrap();
    assert_eq!(text(&s, "A4"), "Qtr1");
    assert_eq!(text(&s, "A7"), "Qtr4");
    assert_eq!(val(&s, "B4"), Value::Number(270.0));
    assert_eq!(val(&s, "B5"), Value::Number(160.0));
    assert_eq!(val(&s, "B8"), Value::Number(TOTAL));
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    assert_eq!(text(&s, "A4"), "Jan");
    assert_eq!(text(&s, "A15"), "Dec");
    s.execute("pivot.group", json!({"field": "Date", "by": "years"})).unwrap();
    assert_eq!(text(&s, "A4"), "2026");
    assert!(s.execute("pivot.group", json!({"field": "Region", "by": "years"})).is_err());
}

#[test]
fn move_field_keeps_the_date_grouping() {
    use gridcraft_model::PivotDateGroup;
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    // Columns → Filters: the report filter keeps the months.
    s.execute("pivot.moveField", json!({"field": "Date", "from": "columns", "to": "filters"})).unwrap();
    let p = pt(&s);
    assert!(p.columns.is_empty());
    let f = p.filters.iter().find(|f| f.source_col == "Date").unwrap();
    assert_eq!(p.filter_group(f), PivotDateGroup::Months);
    // Filters → Rows: Date on rows grouped by the filter's grouping.
    s.execute("pivot.moveField", json!({"field": "Date", "from": "filters", "to": "rows"})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows.iter().find(|f| f.source_col == "Date").map(|f| f.date_group), Some(PivotDateGroup::Months));
    assert!(p.filters.is_empty());
    assert!(find_row(&s, "Jan").is_some());
    // Undo brings back the report filter with its months.
    s.execute("edit.undo", json!({})).unwrap();
    let p = pt(&s);
    assert!(p.rows.iter().all(|f| f.source_col != "Date"));
    assert_eq!(p.filters.first().map(|f| p.filter_group(f)), Some(PivotDateGroup::Months));
    // Rows → Values takes the field off Rows.
    s.execute("pivot.moveField", json!({"field": "Region", "from": "rows", "to": "values"})).unwrap();
    assert!(pt(&s).rows.is_empty());
}

#[test]
fn filters_and_report_filter_rows() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "values": ["Sales"], "filters": ["Region"]})).unwrap();
    // Report filter above the body; the body stays at A3.
    assert_eq!(text(&s, "A1"), "Region");
    assert_eq!(text(&s, "B1"), "(All)");
    assert_eq!(text(&s, "A3"), "Row Labels");
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();
    assert_eq!(text(&s, "B1"), "East");
    let gt = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt, 1).a1()), Value::Number(415.0));
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East", "west"]})).unwrap();
    assert_eq!(text(&s, "B1"), "(Multiple Items)");
    s.execute("pivot.filter", json!({"field": "Region", "selected": null})).unwrap();
    let gt = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt, 1).a1()), Value::Number(TOTAL));
    // Hidden items on a row field.
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Apples"]})).unwrap();
    assert_eq!(text(&s, "A4"), "Apples");
    assert_eq!(text(&s, "A5"), "Grand Total");
    assert_eq!(val(&s, "B5"), Value::Number(420.0));
    assert!(s.execute("pivot.filter", json!({"field": "Product", "selected": []})).is_err());
}

#[test]
fn unicode_filters_match_interned_labels_and_survive_xlsx_refresh() {
    let mut s = Session::new();
    s.new_workbook();
    let records = json!([
        ["Bucket", "Item", "Amount"],
        ["North", "Éclair", 1],
        ["North", "éclair", 2],
        ["North", "Café", 4],
        ["North", "CAFÉ", 8],
        ["North", "ΑΘΗΝΑΣ", 16],
        ["North", "αθηνας", 32],
        ["North", "МОСКВА", 64],
        ["North", "москва", 128],
        ["North", "東京", 256],
        ["North", "東京", 512],
        ["North", "东京", 1024]
    ]);
    s.execute("range.setValues", json!({"range": "A1", "values": records})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:C12", "rows": ["Bucket"], "filters": ["Item"], "values": ["Amount"]})).unwrap();

    for (label, total) in [("éCLAIR", 3.0), ("CAFé", 12.0), ("αθηνας", 48.0), ("москва", 192.0), ("東京", 768.0), ("东京", 1024.0)]
    {
        s.execute("pivot.filter", json!({"field": "Item", "selected": [label]})).unwrap();
        assert_eq!(text(&s, "B1"), label);
        assert_eq!(shown(&s, "Grand Total"), Value::Number(total), "{label}");
    }

    // The XLSX row field stores the complement as hidden items, by cache index.
    s.execute("pivot.moveField", json!({"field": "Item", "from": "filters", "to": "rows"})).unwrap();
    s.execute("pivot.filter", json!({"field": "Item", "selected": ["éCLAIR", "CAFé"]})).unwrap();
    reopen(&mut s);
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(shown(&s, "Éclair"), Value::Number(3.0));
    assert_eq!(shown(&s, "Café"), Value::Number(12.0));
    assert_eq!(shown(&s, "Grand Total"), Value::Number(15.0));
    s.execute("pivot.filter", json!({"field": "Item", "selected": null})).unwrap();
    assert_eq!(shown(&s, "Grand Total"), Value::Number(2047.0));
}

/// A selection of the most labels allowed (100,000) is looked up once per record, not scanned: the
/// report still filters case-insensitively.
#[test]
fn a_huge_filter_selection_is_matched_through_a_set() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "values": ["Sales"], "filters": ["Region"]})).unwrap();
    let mut selected: Vec<String> = (0..99_999).map(|i| format!("Region {i}")).collect();
    selected.push("EAST".into());
    s.execute("pivot.filter", json!({"field": "Region", "selected": selected})).unwrap();
    let gt = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt, 1).a1()), Value::Number(415.0));
}

#[test]
fn show_values_as() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"field": "Sum of Sales", "showAs": "percentOfGrandTotal"})).unwrap();
    let east = val(&s, "B4").as_f64().unwrap();
    assert!((east - 415.0 / TOTAL).abs() < 1e-12);
    assert_eq!(val(&s, "B7"), Value::Number(1.0));
    assert_eq!(text(&s, "B7"), "1");
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    assert_eq!(d.wb.styles.get(sh.style_id(CellRef::parse("B4").unwrap())).num_fmt.as_str(), "0.00%");
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Number(415.0));
    assert_eq!(val(&s, "B5"), Value::Number(415.0 + 135.0));
    assert_eq!(val(&s, "B6"), Value::Number(TOTAL));
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rank"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Number(1.0));
    assert_eq!(val(&s, "B5"), Value::Number(3.0));
    assert_eq!(val(&s, "B6"), Value::Number(2.0));
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "normal", "func": "max", "numberFormat": "#,##0"})).unwrap();
    assert_eq!(text(&s, "B3"), "Max of Sales");
    assert_eq!(val(&s, "B4"), Value::Number(120.0));
    assert!(s.execute("pivot.valueSettings", json!({"index": 0, "name": "Sales"})).is_err());
    s.execute("pivot.valueSettings", json!({"index": 0, "name": "Biggest sale"})).unwrap();
    assert_eq!(text(&s, "B3"), "Biggest sale");
}

/// Running Total over nested rows adds up each child's value across the top-level items, in the
/// order they appear: the same value as summing the plain values of the earlier items' rows.
#[test]
fn running_total_over_nested_rows_adds_up_across_the_top_level_items() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    let r = pt(&s).last_range.unwrap();
    let rows: Vec<u32> = (r.start.row + 1..r.end.row).collect();
    let read = |s: &Session| -> Vec<(String, f64)> {
        rows.iter().map(|row| (text(s, &CellRef::new(*row, 0).a1()), val(s, &CellRef::new(*row, 1).a1()).as_f64().unwrap_or(0.0))).collect()
    };
    let before = read(&s);
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal"})).unwrap();
    let after = read(&s);
    // Region rows carry the report's top-level items (not indented); the others are products.
    let indent = |s: &Session, row: u32| {
        let d = s.doc().unwrap();
        let sh = d.wb.active().unwrap();
        d.wb.styles.get(sh.style_id(CellRef::new(row, 0))).align.indent
    };
    let (mut regions, mut products) = (0.0, std::collections::HashMap::<String, f64>::new());
    for (i, row) in rows.iter().enumerate() {
        let name = &before[i].0;
        let total = if indent(&s, *row) == 0 {
            regions += before[i].1;
            regions
        } else {
            let t = products.entry(name.clone()).or_insert(0.0);
            *t += before[i].1;
            *t
        };
        assert!((after[i].1 - total).abs() < 1e-9, "row {name}: {} vs {total}", after[i].1);
    }
}

#[test]
fn compact_vs_tabular_shapes() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    // Compact: one label column; parents carry subtotals at the top; children indented.
    let r = pt(&s).last_range.unwrap();
    assert_eq!(r.width(), 2);
    // header + 3 regions + 9 (region, product) pairs present + grand total
    assert_eq!(r.height(), 1 + 3 + 9 + 1);
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(val(&s, "B4"), Value::Number(415.0));
    assert_eq!(text(&s, "A5"), "Apples");
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    assert_eq!(d.wb.styles.get(sh.style_id(CellRef::parse("A5").unwrap())).align.indent, 1);
    assert!(crate::pivot::pivot_cell_style(&d.wb, sh, &sh.pivots[0], CellRef::parse("A4").unwrap()).font.bold);
    // Outline: one column per field.
    s.execute("pivot.layout", json!({"layout": "outline"})).unwrap();
    let r = pt(&s).last_range.unwrap();
    assert_eq!(r.width(), 3);
    assert_eq!(text(&s, "A3"), "Region");
    assert_eq!(text(&s, "B3"), "Product");
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(text(&s, "B5"), "Apples");
    // Tabular: first child on its parent's row; "East Total" rows below each group.
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    let r = pt(&s).last_range.unwrap();
    assert_eq!(r.width(), 3);
    assert_eq!(r.height(), 1 + 9 + 3 + 1);
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(text(&s, "B4"), "Apples");
    assert_eq!(text(&s, "A5"), "");
    assert_eq!(text(&s, "B5"), "Pears");
    assert_eq!(text(&s, "A7"), "East Total");
    assert_eq!(val(&s, "C7"), Value::Number(415.0));
    // No subtotals, no grand totals.
    s.execute("pivot.layout", json!({"subtotals": false, "grandTotalsCols": false})).unwrap();
    assert_eq!(pt(&s).last_range.unwrap().height(), 1 + 9);
    // Collapse East in compact layout: its children disappear.
    s.execute("pivot.layout", json!({"layout": "compact", "subtotals": "top"})).unwrap();
    s.execute("pivot.collapse", json!({"field": "Region", "items": ["East"]})).unwrap();
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(text(&s, "A5"), "North");
    s.execute("pivot.collapse", json!({"field": "Region", "collapse": false})).unwrap();
    assert_eq!(text(&s, "A5"), "Apples");
}

fn assert_values_on_rows_default(s: &Session) {
    let p = pt(s);
    assert!(p.values_on_rows);
    assert_eq!(p.values_position, None);
    let r = p.last_range.unwrap();
    assert_eq!(r.width(), 2);
    // header + 3 × (region + 2 values) + 2 grand totals
    assert_eq!(r.height(), 1 + 9 + 2);
    assert_eq!(text(s, "A4"), "East");
    assert_eq!(val(s, "B4"), Value::Empty);
    assert_eq!(text(s, "A5"), "Sum of Sales");
    assert_eq!(val(s, "B5"), Value::Number(415.0));
    assert_eq!(text(s, "A6"), "Sum of Units");
    assert_eq!(val(s, "B6"), Value::Number(33.0));
    assert_eq!(text(s, "A13"), "Total Sum of Sales");
    assert_eq!(val(s, "B13"), Value::Number(TOTAL));
    assert_eq!(text(s, "A14"), "Total Sum of Units");
    assert_eq!(val(s, "B14"), Value::Number(72.0));
}

fn assert_values_on_rows_tabular(s: &mut Session) {
    // Tabular, no column field: "Total" heads the data column, as Excel saves it.
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    assert_eq!(text(s, "A3"), "Region");
    assert_eq!(text(s, "B3"), "Values");
    assert_eq!(text(s, "C3"), "Total");
    // The Values field's caption heads its column, as in Excel's saved reports.
    edit_pt(s, |p| p.data_caption = Some("Data".into()));
    assert_eq!(text(s, "B3"), "Data");
    edit_pt(s, |p| p.data_caption = None);
}

fn assert_values_on_rows_position(s: &mut Session) {
    s.execute("pivot.layout", json!({"layout": "compact"})).unwrap();
    // Σ Values before Region: the value fields are the outer items.
    s.execute("pivot.moveField", json!({"field": "Values", "from": "rows", "to": "rows", "position": 0})).unwrap();
    assert_eq!(pt(s).values_position, Some(0));
    assert_eq!(text(s, "A4"), "Sum of Sales");
    assert_eq!(val(s, "B4"), Value::Empty);
    assert_eq!(text(s, "A5"), "East");
    assert_eq!(val(s, "B5"), Value::Number(415.0));
    assert_eq!(text(s, "A8"), "Sum of Units");
    assert_eq!(text(s, "A9"), "East");
    assert_eq!(val(s, "B9"), Value::Number(33.0));
    assert_eq!(text(s, "A12"), "Total Sum of Sales");
    assert_eq!(val(s, "B13"), Value::Number(72.0));
    // Adding a row field in front keeps Σ Values ahead of Region.
    s.execute("pivot.addField", json!({"field": "Product", "area": "rows", "position": 0})).unwrap();
    assert_eq!(pt(s).values_position, Some(1));
    s.execute("pivot.removeField", json!({"field": "Product", "area": "rows"})).unwrap();
    assert_eq!(pt(s).values_position, Some(0));
    // No row field: one line per value field and no grand total.
    s.execute("pivot.removeField", json!({"field": "Region", "area": "rows"})).unwrap();
    let r = pt(s).last_range.unwrap();
    assert_eq!(r.height(), 1 + 2);
    assert_eq!(text(s, "A4"), "Sum of Sales");
    assert_eq!(val(s, "B4"), Value::Number(TOTAL));
    assert_eq!(text(s, "A5"), "Sum of Units");
    assert_eq!(val(s, "B5"), Value::Number(72.0));
    // Back to Columns.
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "rows", "to": "columns"})).unwrap();
    assert!(!pt(s).values_on_rows);
    assert_eq!(text(s, "A3"), "Sum of Sales");
    assert_eq!(text(s, "B3"), "Sum of Units");
    assert!(s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "filters"})).is_err());
    assert!(s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "rows", "to": "columns"})).is_err());
}

#[test]
fn values_on_rows_layouts() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales", "Units"]})).unwrap();
    assert_eq!(text(&s, "C3"), "Sum of Units");
    // Σ Values after Region: each region holds one line per value field.
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows"})).unwrap();
    assert_values_on_rows_default(&s);
    assert_values_on_rows_tabular(&mut s);
    assert_values_on_rows_position(&mut s);
}

#[test]
fn collapsed_item_puts_values_in_the_values_column() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows"})).unwrap();
    s.execute("pivot.collapse", json!({"field": "Region", "items": ["East"]})).unwrap();
    for layout in ["tabular", "outline"] {
        s.execute("pivot.layout", json!({"layout": layout})).unwrap();
        assert_eq!(text(&s, "C3"), "Values", "{layout}");
        let east = (4..20).find(|r| text(&s, &format!("A{r}")) == "East").unwrap();
        let first = if layout == "tabular" { east } else { east + 1 };
        assert_eq!(text(&s, &format!("B{first}")), "", "{layout}");
        assert_eq!(text(&s, &format!("C{first}")), "Sum of Sales", "{layout}");
        assert_eq!(val(&s, &format!("D{first}")), Value::Number(415.0), "{layout}");
        assert_eq!(text(&s, &format!("C{}", first + 1)), "Sum of Units", "{layout}");
    }
}

#[test]
fn unicode_case_variants_collapse_and_expand_the_same_item() {
    let mut s = Session::new();
    s.new_workbook();
    let records = json!([["Item", "Detail", "Amount"], ["Éclair", "First", 1], ["éclair", "Second", 2], ["Café", "Third", 8]]);
    s.execute("range.setValues", json!({"range": "A1", "values": records})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:C4", "rows": ["Item", "Detail"], "values": ["Amount"]})).unwrap();

    let out = s.execute("pivot.collapse", json!({"field": "Item", "items": ["éclair", "ÉCLAIR"]})).unwrap();
    assert_eq!(out["collapsed"], json!(["éclair"]));
    assert!(find_row(&s, "First").is_none());
    assert!(find_row(&s, "Second").is_none());
    assert_eq!(shown(&s, "Éclair"), Value::Number(3.0));
    assert_eq!(shown(&s, "Third"), Value::Number(8.0));
    assert_eq!(shown(&s, "Grand Total"), Value::Number(11.0));

    s.execute("pivot.collapse", json!({"field": "Item", "items": ["ÉCLAIR"], "collapse": false})).unwrap();
    assert_eq!(shown(&s, "First"), Value::Number(1.0));
    assert_eq!(shown(&s, "Second"), Value::Number(2.0));
    assert_eq!(shown(&s, "Grand Total"), Value::Number(11.0));
}

#[test]
fn values_can_be_positioned_in_columns() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "columns": ["Region"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "columns", "position": 0})).unwrap();
    let p = pt(&s);
    assert!(!p.values_on_rows);
    assert_eq!(p.values_position, Some(0));
    // Σ Values to Rows and back to position 0 in Columns keeps position 0.
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows"})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "rows", "to": "columns", "position": 0})).unwrap();
    assert_eq!(pt(&s).values_position, Some(0));
    assert_eq!(text(&s, "B4"), "Sum of Sales");
    assert_eq!(text(&s, "B5"), "East");
}

#[test]
fn change_source_keeps_values_ahead_of_its_field() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows", "position": 1})).unwrap();
    // The new source has no Region: Σ Values stays ahead of Product.
    s.execute("pivot.changeSource", json!({"source": "Sheet1!B1:E13"})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.values_position, Some(0));
    assert_eq!(text(&s, "A4"), "Sum of Sales");
    assert_eq!(text(&s, "A5"), "Apples");
}

#[test]
fn change_source_recovers_after_deleting_the_source_sheet() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("home.insertSheet", json!({"name": "Replacement"})).unwrap();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 12], ["West", 8]]})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    s.execute("home.deleteSheet", json!({"sheet": "Sheet1"})).unwrap();

    let broken = pt(&s).source;
    assert!(s.execute("pivot.refresh", json!({})).is_err());
    assert!(s.execute("pivot.changeSource", json!({"source": "Replacement!A2:C3"})).is_err());
    assert_eq!(pt(&s).source, broken);
    assert_eq!(shown(&s, "Grand Total"), Value::Number(TOTAL));

    s.execute("pivot.changeSource", json!({"source": "Replacement!A1:B3"})).unwrap();
    assert_eq!(shown(&s, "East"), Value::Number(12.0));
    assert_eq!(shown(&s, "West"), Value::Number(8.0));
    assert_eq!(shown(&s, "Grand Total"), Value::Number(20.0));

    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(pt(&s).source, broken);
    assert_eq!(shown(&s, "Grand Total"), Value::Number(TOTAL));
}

#[test]
fn change_source_recalculates_calculated_values_and_prunes_missing_columns() {
    let mut s = sales();
    s.execute("range.setValues", json!({"range": "G1", "values": [["Region", "Units", "Sales"], ["East", 2, 10], ["East", 3, 30], ["West", 3, 12]]}))
        .unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:E13", "rows": ["Region"], "values": ["Sales", "Date"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Price", "formula": "Sales / Units"})).unwrap();

    let out = s.execute("pivot.changeSource", json!({"source": "Sheet1!G1:I4"})).unwrap();
    assert_eq!(out["dropped"], json!(["Date"]));
    assert_eq!(text(&s, "C3"), "Sum of Price");
    assert_eq!(shown(&s, "East"), Value::Number(8.0));
    assert_eq!(shown(&s, "West"), Value::Number(4.0));
    assert_eq!(shown(&s, "Grand Total"), Value::Number(6.5));
}

fn assert_values_between_compact_rows(s: &Session) {
    // Compact: East, then per value field its products, then per-value subtotals of East.
    assert_eq!(text(s, "A4"), "East");
    assert_eq!(text(s, "A5"), "Sum of Sales");
    assert_eq!(text(s, "A6"), "Apples");
    assert_eq!(val(s, "B6"), Value::Number(160.0));
    assert_eq!(text(s, "A9"), "Sum of Units");
    assert_eq!(text(s, "A10"), "Apples");
    assert_eq!(val(s, "B10"), Value::Number(16.0));
    assert_eq!(text(s, "A13"), "East Sum of Sales");
    assert_eq!(val(s, "B13"), Value::Number(415.0));
    assert_eq!(text(s, "A14"), "East Sum of Units");
    assert_eq!(val(s, "B14"), Value::Number(33.0));
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    assert_eq!(d.wb.styles.get(sh.style_id(CellRef::parse("A5").unwrap())).align.indent, 1);
    assert_eq!(d.wb.styles.get(sh.style_id(CellRef::parse("A6").unwrap())).align.indent, 2);
}

fn assert_values_between_outline(s: &mut Session) {
    // Outline: one column per level, "Values" heads the Σ Values column.
    s.execute("pivot.layout", json!({"layout": "outline"})).unwrap();
    assert_eq!(pt(s).last_range.unwrap().width(), 4);
    assert_eq!(text(s, "A3"), "Region");
    assert_eq!(text(s, "B3"), "Values");
    assert_eq!(text(s, "C3"), "Product");
    assert_eq!(text(s, "B5"), "Sum of Sales");
    assert_eq!(text(s, "C6"), "Apples");
    assert_eq!(val(s, "D6"), Value::Number(160.0));
}

fn assert_values_between_tabular(s: &mut Session) {
    // Tabular: labels start on their parent's row; totals per value field below each group.
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    assert_eq!(text(s, "A4"), "East");
    assert_eq!(text(s, "B4"), "Sum of Sales");
    assert_eq!(text(s, "C4"), "Apples");
    assert_eq!(val(s, "D4"), Value::Number(160.0));
    assert_eq!(text(s, "B7"), "Sum of Units");
    assert_eq!(text(s, "C7"), "Apples");
    assert_eq!(val(s, "D7"), Value::Number(16.0));
    assert_eq!(text(s, "A10"), "East Sum of Sales");
    assert_eq!(val(s, "D10"), Value::Number(415.0));
    assert_eq!(text(s, "A11"), "East Sum of Units");
    let r = pt(s).last_range.unwrap();
    let last = r.end.row + 1;
    assert_eq!(text(s, &format!("A{}", last - 1)), "Total Sum of Sales");
    assert_eq!(text(s, &format!("A{last}")), "Total Sum of Units");
    assert_eq!(val(s, &format!("D{last}")), Value::Number(72.0));
}

#[test]
fn values_on_rows_between_row_fields() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows", "position": 1})).unwrap();
    assert_values_between_compact_rows(&s);
    assert_values_between_outline(&mut s);
    assert_values_between_tabular(&mut s);
}

#[test]
fn refresh_after_source_edits() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "E2", "input": "1100"})).unwrap();
    // Refresh All picks the change up.
    let r = s.execute("data.refreshAll", json!({})).unwrap();
    assert_eq!(r["refreshed"], 1);
    let d = s.doc().unwrap();
    let si = d.wb.sheet_index("Sheet2").unwrap();
    let sh = d.wb.sheet(si).unwrap();
    assert_eq!(sh.value(CellRef::parse("B4").unwrap()), Value::Number(1415.0));
    assert_eq!(sh.value(CellRef::parse("B7").unwrap()), Value::Number(TOTAL + 1000.0));
    // pivot.refresh by name; change source to fewer rows.
    s.execute("pivot.changeSource", json!({"pivot": "PivotTable1", "source": "Sheet1!A1:E3"})).unwrap();
    let d = s.doc().unwrap();
    let sh = d.wb.sheet(si).unwrap();
    assert_eq!(sh.value(CellRef::parse("A6").unwrap()).display(), "Grand Total");
    assert_eq!(sh.value(CellRef::parse("B6").unwrap()), Value::Number(1150.0));
    // Old rows were cleared.
    assert_eq!(sh.value(CellRef::parse("A7").unwrap()), Value::Empty);
    s.execute("pivot.refresh", json!({"pivot": "PivotTable1"})).unwrap();
}

/// Edits the active sheet's last PivotTable in the model (settings only a file sets) and
/// refreshes it.
fn edit_pt(s: &mut Session, f: impl FnOnce(&mut gridcraft_model::PivotTable)) {
    let d = s.doc_mut().unwrap();
    let wb = std::sync::Arc::make_mut(&mut d.wb);
    let si = wb.active_sheet();
    f(wb.sheet_mut(si).unwrap().pivots.last_mut().unwrap());
    s.execute("pivot.refresh", json!({})).unwrap();
}

#[test]
fn items_tied_in_a_sort_by_value_keep_the_order_the_sheet_shows() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Item", "N"], ["A", 1], ["B", 1], ["C", 2], ["D", 1]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Item"], "values": ["N"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Item", "order": "desc", "by": "Sum of N"})).unwrap();
    let labels = |s: &Session| [text(s, "A4"), text(s, "A5"), text(s, "A6"), text(s, "A7")];
    assert_eq!(text(&s, "A4"), "C");
    // The tied A, B and D as a file from Excel lays them out, in no label order.
    lay_out(&mut s, 0, 4, &["A", "D", "B"]);
    let shown = labels(&s);
    assert_eq!(shown, ["C", "A", "D", "B"]);
    // The report is current, so Show Details takes it, and a refresh keeps that order.
    assert_eq!(s.execute("pivot.showDetails", json!({"cell": "B6"})).unwrap()["records"], 1);
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(labels(&s), shown);
}

/// Writes `labels` down column `col` from `row` as Excel could have laid out tied items.
fn lay_out(s: &mut Session, col: u32, row: u32, labels: &[&str]) {
    let d = s.doc_mut().unwrap();
    let wb = std::sync::Arc::make_mut(&mut d.wb);
    let si = wb.active_sheet();
    let sh = wb.sheet_mut(si).unwrap();
    for (i, l) in labels.iter().enumerate() {
        sh.set_value(CellRef::new(row + i as u32, col), Value::text(*l));
    }
}

/// The first sheet row (0-based) in column `col` showing `label`.
fn row_of(s: &Session, col: &str, label: &str) -> u32 {
    (1..40).find(|r| text(s, &format!("{col}{r}")) == label).map(|r| r - 1).unwrap()
}

#[test]
fn tied_items_keep_their_order_under_each_parent_in_tabular_layout() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Group", "Item", "N"], ["P", "A", 1], ["P", "B", 1], ["Q", "A", 3], ["Q", "B", 3]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Group", "Item"], "values": ["N"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    // Only the items sort by value; each group's tied items in their own order, the first on the
    // group's row.
    s.execute("pivot.sort", json!({"field": "Item", "order": "desc", "by": "Sum of N"})).unwrap();
    let (p, q) = (row_of(&s, "A", "P"), row_of(&s, "A", "Q"));
    lay_out(&mut s, 1, p, &["B", "A"]);
    lay_out(&mut s, 1, q, &["A", "B"]);
    let labels = |s: &Session| [p, p + 1, q, q + 1].map(|r| text(s, &format!("B{}", r + 1)));
    let shown = labels(&s);
    assert!(s.execute("pivot.showDetails", json!({"cell": format!("C{}", q + 1)})).is_ok());
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(labels(&s), shown);
}

#[test]
fn a_column_item_named_like_a_tied_row_item_does_not_reorder_it() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Item", "Type", "N"], ["B", "A", 1], ["A", "A", 1]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Item"], "columns": ["Type"], "values": ["N"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Item", "order": "desc", "by": "Sum of N"})).unwrap();
    // The column item A sits above both rows; the rows show B before A.
    let first = row_of(&s, "A", "A");
    lay_out(&mut s, 0, first, &["B", "A"]);
    let labels = |s: &Session| [first, first + 1].map(|r| text(s, &format!("A{}", r + 1)));
    let shown = labels(&s);
    assert!(s.execute("pivot.showDetails", json!({"cell": format!("B{}", first + 1)})).is_ok());
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(labels(&s), shown);
}

#[test]
fn a_tied_group_is_not_taken_for_an_item_of_the_same_name_in_compact_layout() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Group", "Item", "N"], ["A", "C", 1], ["B", "X", 1], ["C", "Y", 1]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Group", "Item"], "values": ["N"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Group", "order": "asc", "by": "Sum of N"})).unwrap();
    // Group C shows below item C of group A, in the same column.
    let a = row_of(&s, "A", "A");
    let labels = |s: &Session| (a..a + 6).map(|r| text(s, &format!("A{}", r + 1))).collect::<Vec<_>>();
    let shown = labels(&s);
    assert_eq!(shown, ["A", "C", "B", "X", "C", "Y"]);
    assert!(s.execute("pivot.showDetails", json!({"cell": format!("B{}", a + 2)})).is_ok());
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(labels(&s), shown);
}

#[test]
fn a_tied_number_item_keeps_its_place_among_text_items() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Item", "N"], [1, 1], ["A", 1], ["B", 1]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Item"], "values": ["N"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Item", "order": "desc", "by": "Sum of N"})).unwrap();
    // The sheet shows the number between the two texts.
    let first = 3;
    {
        let d = s.doc_mut().unwrap();
        let wb = std::sync::Arc::make_mut(&mut d.wb);
        let si = wb.active_sheet();
        let sh = wb.sheet_mut(si).unwrap();
        for (i, v) in [Value::text("B"), Value::Number(1.0), Value::text("A")].into_iter().enumerate() {
            sh.set_value(CellRef::new(first + i as u32, 0), v);
        }
    }
    let labels = |s: &Session| (first..first + 3).map(|r| val(s, &format!("A{}", r + 1))).collect::<Vec<_>>();
    let shown = labels(&s);
    assert!(s.execute("pivot.showDetails", json!({"cell": format!("B{}", first + 1)})).is_ok());
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(labels(&s), shown);
}

#[test]
fn a_report_that_grew_does_not_read_its_header_as_a_tied_item() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Item", "N"], ["Z", 1], ["A", 1], ["Item", 1]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:B3", "rows": ["Item"], "values": ["N"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    s.execute("pivot.sort", json!({"field": "Item", "order": "asc", "by": "Sum of N"})).unwrap();
    // The header reads Item; the sheet shows Z above A.
    let first = row_of(&s, "A", "A");
    assert_eq!(text(&s, &format!("A{first}")), "Item");
    lay_out(&mut s, 0, first, &["Z", "A"]);
    // The source gains an item named like the header: the taller report keeps ties by label.
    s.execute("pivot.changeSource", json!({"source": "Sheet1!A1:B4"})).unwrap();
    assert_eq!([first, first + 1, first + 2].map(|r| text(&s, &format!("A{}", r + 1))), ["A", "Item", "Z"]);
}

#[test]
fn sort_by_value_within_each_parent() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    // East 415, West 285, North 135.
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc", "by": "Sum of Sales"})).unwrap();
    assert_eq!(pt(&s).rows[0].sort_by.as_deref(), Some("Sum of Sales"));
    assert_eq!([text(&s, "A4"), text(&s, "A5"), text(&s, "A6")], ["East", "West", "North"]);
    s.execute("pivot.sort", json!({"field": "Region", "order": "asc", "by": "Sales"})).unwrap();
    assert_eq!([text(&s, "A4"), text(&s, "A5"), text(&s, "A6")], ["North", "West", "East"]);
    assert!(s.execute("pivot.sort", json!({"field": "Region", "order": "asc", "by": "Nope"})).is_err());
    // The sort follows a renamed value field; sorting without `by` sorts by label again.
    s.execute("pivot.valueSettings", json!({"field": "Sum of Sales", "name": "Revenue"})).unwrap();
    assert_eq!(pt(&s).rows[0].sort_by.as_deref(), Some("Revenue"));
    assert_eq!(text(&s, "A4"), "North");
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc"})).unwrap();
    assert_eq!(pt(&s).rows[0].sort_by, None);
    assert_eq!(text(&s, "A4"), "West");
    // Inner items sort within their parent; subtotals stay with their group.
    s.execute("pivot.addField", json!({"field": "Product", "area": "rows"})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc", "by": "Revenue"})).unwrap();
    s.execute("pivot.sort", json!({"field": "Product", "order": "desc", "by": "Revenue"})).unwrap();
    // East: Pears 195, Apples 160, Plums 60.
    assert_eq!([text(&s, "A4"), text(&s, "B4"), text(&s, "B5"), text(&s, "B6"), text(&s, "A7")], ["East", "Pears", "Apples", "Plums", "East Total"]);
    assert_eq!(val(&s, "C4"), Value::Number(195.0));
    // West: Apples 170, Plums 70, Pears 45.
    assert_eq!([text(&s, "A8"), text(&s, "B8"), text(&s, "B9"), text(&s, "B10")], ["West", "Apples", "Plums", "Pears"]);
    // Columns sort by their row totals.
    s.execute("pivot.moveField", json!({"field": "Region", "from": "rows", "to": "columns"})).unwrap();
    assert_eq!([text(&s, "B4"), text(&s, "C4"), text(&s, "D4")], ["East", "West", "North"]);
}

#[test]
fn captions_renamed_items_and_manual_order() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    edit_pt(&mut s, |p| {
        p.row_header_caption = Some("Area".into());
        p.col_header_caption = Some("Fruit".into());
        p.grand_total_caption = Some("Everything".into());
        p.rows[0].item_captions = vec![("East".into(), "Eastern".into())];
        p.columns[0].sort = PivotSort::None;
        p.columns[0].item_order = vec!["Plums".into(), "Pears".into()];
    });
    assert_eq!(text(&s, "A4"), "Area");
    assert_eq!(text(&s, "B3"), "Fruit");
    // Listed items first, the rest after.
    assert_eq!([text(&s, "B4"), text(&s, "C4"), text(&s, "D4"), text(&s, "E4")], ["Plums", "Pears", "Apples", "Everything"]);
    assert_eq!(text(&s, "A5"), "Eastern");
    assert_eq!(text(&s, "A8"), "Everything");
    // A renamed item sorts by its label still, and a filter still names it by its label.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();
    assert_eq!(text(&s, "A5"), "Eastern");
    assert_eq!(val(&s, "E5"), Value::Number(415.0));
    // Outline layout: the field's custom name heads its column.
    edit_pt(&mut s, |p| {
        p.layout = PivotLayout::Outline;
        p.rows[0].caption = Some("Sales area".into());
        p.columns[0].caption = Some("Kind".into());
    });
    assert_eq!(text(&s, "A4"), "Sales area");
    assert_eq!(text(&s, "B3"), "Kind");
}

#[test]
fn field_subtotals_repeat_labels_and_values_row() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    assert_eq!(text(&s, "A7"), "East Total");
    // Region without subtotals although the table has them; labels repeated on every row.
    edit_pt(&mut s, |p| {
        p.rows[0].subtotal = Some(false);
        p.rows[0].repeat_labels = true;
    });
    assert_eq!(pt(&s).last_range.unwrap().height(), 1 + 9 + 1);
    assert_eq!([text(&s, "A4"), text(&s, "A5"), text(&s, "A6"), text(&s, "A7")], ["East", "East", "East", "North"]);
    assert_eq!(text(&s, "B7"), "Apples");
    // Outline repeats the labels too.
    s.execute("pivot.layout", json!({"layout": "outline"})).unwrap();
    assert_eq!([text(&s, "A4"), text(&s, "B4"), text(&s, "A5"), text(&s, "B5")], ["East", "", "East", "Apples"]);
    // Two values without a column field: the Values row (Outline/Tabular) holds the caption.
    s.execute("pivot.removeField", json!({"field": "Product"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Units", "area": "values"})).unwrap();
    assert_eq!(text(&s, "B3"), "Values");
    assert_eq!([text(&s, "A4"), text(&s, "B4"), text(&s, "C4")], ["Region", "Sum of Sales", "Sum of Units"]);
    edit_pt(&mut s, |p| p.data_caption = Some("Data".into()));
    assert_eq!(text(&s, "B3"), "Data");
    edit_pt(&mut s, |p| p.show_values_row = false);
    assert_eq!([text(&s, "A3"), text(&s, "B3")], ["Region", "Sum of Sales"]);
    // Compact layout never shows it.
    edit_pt(&mut s, |p| {
        p.show_values_row = true;
        p.layout = PivotLayout::Compact;
    });
    assert_eq!([text(&s, "A3"), text(&s, "B3")], ["Row Labels", "Sum of Sales"]);
}

#[test]
fn empty_cell_caption_classic_layout_and_date_order() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Units"], "values": ["Sales"]})).unwrap();
    // East has no record with 1 unit: blank, or the "For empty cells show" caption.
    assert_eq!([text(&s, "A5"), text(&s, "B4"), text(&s, "B5")], ["East", "1", ""]);
    edit_pt(&mut s, |p| p.empty_caption = Some("0".into()));
    assert_eq!(text(&s, "B5"), "0");
    // Classic layout, one value and no column field: the value caption above the row
    // headers and a "Total" column.
    s.execute("pivot.removeField", json!({"field": "Units"})).unwrap();
    edit_pt(&mut s, |p| {
        p.layout = PivotLayout::Tabular;
        p.classic_layout = true;
    });
    assert_eq!([text(&s, "A3"), text(&s, "A4"), text(&s, "B4"), text(&s, "A5")], ["Sum of Sales", "Region", "Total", "East"]);
    assert_eq!(pt(&s).last_range.unwrap().height(), 2 + 3 + 1);
    // A field number format applies to the item labels; date items sort after text, as in
    // Excel.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "C13", "input": "NA"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    s.execute("pivot.removeField", json!({"field": "Region"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Date", "area": "rows"})).unwrap();
    edit_pt(&mut s, |p| p.rows[0].number_format = Some("m/d/yyyy".into()));
    assert_eq!(text(&s, "A5"), "NA");
}

#[test]
fn only_date_formatted_cells_sort_as_dates() {
    // The two mixed columns of ClosedXML's VariousDataTypesInTableColumns, in source order.
    // Excel caches each date-formatted cell as `<d>` and each General one as `<n>`, and its
    // saved items list numbers first and dates after errors, whatever the first cell is.
    let mixed = ["", "TRUE", "14.5", "10", "ABC", "=1/0", "8/10/2020", "16:30"];
    // 1 and 1.52… are 12/31/1899 and 12/31/1899 12:30, which typed input reads as text.
    let with_num = ["1", "1.5208333333333333", "12/24/2020", "16:30", "0.1", "45000", ""];
    let order = |inputs: &[&str], dates: Option<&str>| -> Vec<String> {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("cell.set", json!({"cell": "A1", "input": "K"})).unwrap();
        s.execute("cell.set", json!({"cell": "B1", "input": "V"})).unwrap();
        for (i, input) in inputs.iter().enumerate() {
            s.execute("cell.set", json!({"cell": format!("A{}", i + 2), "input": input})).unwrap();
            s.execute("cell.set", json!({"cell": format!("B{}", i + 2), "input": "1"})).unwrap();
        }
        if let Some(range) = dates {
            s.execute("home.formatCells", json!({"range": range, "style": {"num_fmt": "m/d/yyyy h:mm"}})).unwrap();
        }
        s.execute("selection.set", json!({"range": "A1"})).unwrap();
        s.execute("insert.pivotTable", json!({"rows": ["K"], "values": ["V"]})).unwrap();
        edit_pt(&mut s, |p| p.rows[0].sort = PivotSort::Asc);
        let wb = &s.doc().unwrap().wb;
        let si = wb.active_sheet();
        let out = crate::pivot::compute(wb, wb.sheet(si).unwrap().pivots.last().unwrap(), si).unwrap();
        out.grid.iter().skip(1).filter_map(|r| r.first().map(|c| c.value.display())).filter(|l| l != "Grand Total").collect()
    };
    // Excel's saved <items> order for each field.
    let excel_mixed = ["10", "14.5", "ABC", "TRUE", "#DIV/0!", "0.6875", "44053", "(blank)"];
    let excel_with_num = ["0.1", "45000", "0.6875", "1", "1.52083333333333", "44189", "(blank)"];
    assert_eq!(order(&mixed, None), excel_mixed);
    assert_eq!(order(&with_num, Some("A2:A3")), excel_with_num);
    // One number in a date cell and in a General cell is one item, which sorts as a number
    // whichever cell comes first.
    let number = ["5", "44053", "ABC"];
    assert_eq!(order(&["5", "8/10/2020", "44053", "ABC"], None), number);
    assert_eq!(order(&["5", "44053", "8/10/2020", "ABC"], None), number);
}

#[test]
fn a_general_cell_filtered_out_still_makes_its_number_sort_as_a_number() {
    // 3/15/2023 is 45000: the General 45000 in row 3 makes that item a number, as in Excel's
    // cache, even when the report filter leaves only the date cell.
    let order = |filter: bool| -> Vec<String> {
        let mut s = Session::new();
        s.new_workbook();
        for (cell, input) in [("A1", "K"), ("B1", "V"), ("C1", "R"), ("A2", "3/15/2023"), ("A3", "45000"), ("A4", "ABC")] {
            s.execute("cell.set", json!({"cell": cell, "input": input})).unwrap();
        }
        for (row, r) in [(2, "a"), (3, "b"), (4, "a")] {
            s.execute("cell.set", json!({"cell": format!("B{row}"), "input": "1"})).unwrap();
            s.execute("cell.set", json!({"cell": format!("C{row}"), "input": r})).unwrap();
        }
        s.execute("selection.set", json!({"range": "A1"})).unwrap();
        s.execute("insert.pivotTable", json!({"rows": ["K"], "values": ["V"], "filters": ["R"]})).unwrap();
        s.execute("pivot.sort", json!({"field": "K", "order": "asc"})).unwrap();
        if filter {
            s.execute("pivot.filter", json!({"field": "R", "selected": ["a"]})).unwrap();
        }
        let wb = &s.doc().unwrap().wb;
        let si = wb.active_sheet();
        let out = crate::pivot::compute(wb, wb.sheet(si).unwrap().pivots.last().unwrap(), si).unwrap();
        out.grid.iter().filter_map(|r| r.first().map(|c| c.value.display())).filter(|l| l == "45000" || l == "ABC").collect()
    };
    assert_eq!(order(false), ["45000", "ABC"]);
    assert_eq!(order(true), ["45000", "ABC"]);
}

#[test]
fn dates_sort_after_logicals_and_errors() {
    // Excel's ascending item order: numbers, text, logicals, errors, dates, blanks.
    let mut s = sales();
    s.execute("cell.set", json!({"cell": "C11", "input": "TRUE"})).unwrap();
    s.execute("cell.set", json!({"cell": "C12", "input": "=1/0"})).unwrap();
    s.execute("cell.set", json!({"cell": "C13", "input": "NA"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    edit_pt(&mut s, |p| {
        p.rows[0].number_format = None;
        p.rows[0].sort = PivotSort::Asc;
    });
    let p = pt(&s);
    let r = p.last_range.unwrap();
    let labels: Vec<String> = (r.start.row + 1..=r.end.row).map(|row| text(&s, &CellRef::new(row, r.start.col).a1())).collect();
    // 46037 is 1/15/2026, the first date.
    assert_eq!(labels[..4], ["NA", "TRUE", "#DIV/0!", "46037"]);
}

fn pivot_chart(s: &Session) -> gridcraft_model::Chart {
    s.doc().unwrap().wb.active().unwrap().charts.last().unwrap().clone()
}
/// The PivotChart's series names as Excel writes them: each series' column from `skip` rows
/// below the report's top row (Excel starts at the top row, the "Column Labels" caption) down
/// to the row above the data.
fn header_refs(s: &Session, skip: u32) -> Vec<String> {
    let sh = s.doc().unwrap().wb.active().unwrap();
    let top = sh.pivots[0].anchor.row + skip + 1;
    let q = crate::pivot::quote_sheet(&sh.name);
    pivot_chart(s)
        .series
        .iter()
        .map(|x| {
            // The series' column and first data row, from its values reference: `Sheet!$C$7:$C$9`.
            let rest = x.values.split_once("!$").unwrap().1;
            let col: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
            let row: u32 = rest[col.len() + 1..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap();
            format!("{q}!${col}${top}:${col}${}", row - 1)
        })
        .collect()
}
/// Names the PivotChart's series by `refs` (as a PivotChart read from a file is) and types
/// `formats` on their data labels.
fn name_series(s: &mut Session, refs: &[String], formats: &[Option<String>]) {
    let d = s.doc_mut().unwrap();
    let si = d.wb.active_sheet();
    let ch = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().charts.last_mut().unwrap();
    assert_eq!(ch.series.len(), refs.len());
    for ((x, r), f) in ch.series.iter_mut().zip(refs).zip(formats) {
        x.name = Some(r.clone());
        x.label_number_format.clone_from(f);
    }
}
fn chart_labels(s: &Session) -> Vec<Option<String>> {
    pivot_chart(s).series.iter().map(|x| x.label_number_format.clone()).collect()
}
fn set_text(s: &mut Session, cells: &[(&str, &str)]) {
    let d = s.doc_mut().unwrap();
    let si = d.wb.active_sheet();
    let sh = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap();
    for (a, t) in cells {
        let c = CellRef::parse(a).unwrap();
        let mut cell = sh.cells.get(c).cloned().unwrap_or_default();
        cell.value = Value::text(*t);
        sh.set_cell(c, cell);
    }
}
fn plotted(s: &Session) -> Vec<Vec<Option<f64>>> {
    let d = s.doc().unwrap();
    let data = gridcraft_chart::resolve(&d.wb, d.wb.active_sheet(), &pivot_chart(s));
    data.series.into_iter().map(|x| x.values).collect()
}

#[test]
fn pivot_chart_follows_the_report() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    // Any cell of the report picks the PivotTable.
    let r = s.execute("insert.pivotChart", json!({"pivot": "B5"})).unwrap();
    assert_eq!(r["series"], 1);
    let ch = pivot_chart(&s);
    assert_eq!(ch.pivot.as_deref(), Some("Sheet2!PivotTable1"));
    assert_eq!(ch.title.as_deref(), Some("Total"));
    assert_eq!(ch.series[0].values, "Sheet2!$B$4:$B$6");
    assert_eq!(ch.series[0].categories.as_deref(), Some("Sheet2!$A$4:$A$6"));
    assert_eq!(plotted(&s), vec![vec![Some(415.0), Some(135.0), Some(285.0)]]);
    // A column field: one series per item, rebound by the layout change.
    s.execute("pivot.addField", json!({"field": "Product", "area": "columns"})).unwrap();
    let ch = pivot_chart(&s);
    let names: Vec<_> = ch.series.iter().map(|x| x.name.clone().unwrap_or_default()).collect();
    assert_eq!(names, vec!["\"Apples\"", "\"Pears\"", "\"Plums\""]);
    assert_eq!(plotted(&s)[0], vec![Some(160.0), Some(90.0), Some(170.0)]);
    // Nested row fields: the innermost items only, as a union around the parent rows.
    s.execute("pivot.moveField", json!({"field": "Product", "from": "columns", "to": "rows"})).unwrap();
    let ch = pivot_chart(&s);
    assert!(ch.series[0].values.starts_with('('), "{}", ch.series[0].values);
    let pts = plotted(&s);
    assert_eq!(pts[0].len(), 9);
    assert_eq!(pts[0].iter().flatten().sum::<f64>(), TOTAL);
    // Survives an XLSX round trip as a PivotChart.
    let wb = (*s.doc().unwrap().wb).clone();
    let (back, _) = gridcraft_xlsx::read_xlsx(&gridcraft_xlsx::write_xlsx(&wb).unwrap()).unwrap();
    let si = back.sheet_index("Sheet2").unwrap();
    assert_eq!(back.sheet(si).unwrap().charts.first().and_then(|c| c.pivot.clone()).as_deref(), Some("Sheet2!PivotTable1"));
    // Renaming the sheet keeps the link; a refresh still rebinds.
    s.execute("sheet.rename", json!({"name": "Report"})).unwrap();
    assert_eq!(pivot_chart(&s).pivot.as_deref(), Some("Report!PivotTable1"));
    s.execute("pivot.moveField", json!({"field": "Region", "from": "rows", "to": "columns"})).unwrap();
    assert_eq!(pivot_chart(&s).series.len(), 3);
    // Deleting the PivotTable leaves an ordinary chart.
    s.execute("pivot.delete", json!({})).unwrap();
    assert_eq!(pivot_chart(&s).pivot, None);
}

#[test]
fn pivot_chart_label_formats_follow_their_items() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "B5"})).unwrap();
    let labels = |s: &Session| pivot_chart(s).series.iter().map(|x| x.label_number_format.clone()).collect::<Vec<_>>();
    let typed = ["0;;;", "0.0", "#,##0"].map(|f| Some(f.to_string()));
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        let ch = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().charts.last_mut().unwrap();
        for (x, f) in ch.series.iter_mut().zip(&typed) {
            x.label_number_format.clone_from(f);
        }
    }
    assert_eq!(labels(&s), typed);
    // Filtering to one product drops the other two series; clearing the filter restores
    // them with the formats they had.
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Apples"]})).unwrap();
    assert_eq!(labels(&s), typed[..1]);
    s.execute("pivot.filter", json!({"field": "Product", "selected": null})).unwrap();
    assert_eq!(labels(&s), typed);
    // Hiding the leading item leaves each remaining series its own format, not the one of
    // the series before it.
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    let names: Vec<_> = pivot_chart(&s).series.iter().map(|x| x.name.clone()).collect();
    assert_eq!(names, [Some("\"Pears\"".to_string()), Some("\"Plums\"".to_string())]);
    assert_eq!(labels(&s), typed[1..]);
    s.execute("pivot.filter", json!({"field": "Product", "selected": null})).unwrap();
    assert_eq!(labels(&s), typed);
    // A PivotChart read from a file names its series by the report's header cells, from
    // the report's top row as Excel writes them (`$C$3:$C$4`: the "Column Labels" caption,
    // then the product); those are read before the refresh moves the headers.
    assert_eq!(header_refs(&s, 0), ["Sheet2!$B$3:$B$4", "Sheet2!$C$3:$C$4", "Sheet2!$D$3:$D$4"]);
    assert_eq!(text(&s, "B3"), "Column Labels");
    let refs = header_refs(&s, 0);
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    assert_eq!(labels(&s), typed[1..]);
    // With two value fields each series has two items, product and value, so a series read
    // from a file names its header cells in three rows: caption, product, value. Excel
    // writes the product only above the first of its two columns.
    s.execute("pivot.filter", json!({"field": "Product", "selected": null})).unwrap();
    s.execute("pivot.addField", json!({"field": "Units", "area": "values"})).unwrap();
    let typed: Vec<Option<String>> = (0..6).map(|i| Some(format!("0.{}", "0".repeat(i)))).collect();
    let refs = header_refs(&s, 0);
    assert_eq!(refs[1], "Sheet2!$C$3:$C$5");
    assert_eq!((text(&s, "C4"), text(&s, "C5")), (String::new(), "Sum of Units".to_string()));
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    assert_eq!(labels(&s), typed[2..]);
}

#[test]
fn pivot_chart_label_formats_read_collapsed_excel_headers() {
    // The shape of an Excel PivotChart over collapsed column fields (forum-mso-de-104083.xlsx
    // in LibreOffice's test files): each series is named `$B$3:$B$6`, the colHeaderCaption
    // ("Datum"), the outer item, then blank rows for the collapsed inner fields; the last
    // header row has the rowHeaderCaption ("KW") in the label column.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "columns": ["Product", "Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.collapse", json!({"field": "Product", "items": ["Apples", "Pears", "Plums"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    let names: Vec<_> = pivot_chart(&s).series.iter().map(|x| x.name.clone().unwrap()).collect();
    assert_eq!(names, ["\"Apples\"", "\"Pears\"", "\"Plums\""]);
    let refs = header_refs(&s, 0);
    assert_eq!(refs, ["Sheet2!$B$3:$B$5", "Sheet2!$C$3:$C$5", "Sheet2!$D$3:$D$5"]);
    set_text(&mut s, &[("B3", "Datum"), ("A5", "KW")]);
    assert_eq!([text(&s, "B4"), text(&s, "B5"), text(&s, "C5")], ["Apples", "", ""]);
    let fmt = vec![Some("#,##0.0".to_string()); 3];
    name_series(&mut s, &refs, &fmt);
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(chart_labels(&s), fmt);
}

#[test]
fn pivot_chart_label_formats_keep_column_items_in_order() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Name", "Plan", "Done", "Hours"], ["A", "No", "No", 1], ["B", "No", "Yes", 2], ["C", "Yes", "No", 3], ["D", "Yes", "Yes", 4]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Name"], "columns": ["Plan", "Done"], "values": ["Hours"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    let names: Vec<_> = pivot_chart(&s).series.iter().map(|x| x.name.clone().unwrap()).collect();
    assert_eq!(names, ["\"No - No\"", "\"No - Yes\"", "\"Yes - No\"", "\"Yes - Yes\""]);
    // "No - Yes" and "Yes - No" are different series with the same labels; only the first
    // has a format. Named by the item rows, then by Excel's caption-row form.
    let pct = Some("0.0%".to_string());
    let typed = [None, pct.clone(), None, None];
    for skip in [1, 0] {
        let refs = header_refs(&s, skip);
        name_series(&mut s, &refs, &typed);
        s.execute("pivot.refresh", json!({})).unwrap();
        assert_eq!(chart_labels(&s), typed, "names from {skip} rows below the top");
    }
    // A filter that drops "No - Yes" remembers its format; "Yes - No" doesn't take it.
    let refs = header_refs(&s, 1);
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.filter", json!({"field": "Plan", "selected": ["Yes"]})).unwrap();
    assert_eq!(chart_labels(&s), [None, None]);
    s.execute("pivot.filter", json!({"field": "Plan", "selected": null})).unwrap();
    assert_eq!(chart_labels(&s), typed);
}

#[test]
fn pivot_chart_label_formats_match_values_above_column_items() {
    // Excel can show Σ Values above the column items; its series then name [value, product]
    // where GridCraft has [product, value].
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    let refs = header_refs(&s, 0);
    assert_eq!(refs.len(), 6);
    let mut cells = Vec::new();
    for (i, col) in ["B", "C", "D", "E", "F", "G"].iter().enumerate() {
        cells.push((format!("{col}4"), ["Sum of Sales", "Sum of Units"][i % 2]));
        cells.push((format!("{col}5"), ["Apples", "Pears", "Plums"][i / 2]));
    }
    set_text(&mut s, &cells.iter().map(|(a, t)| (a.as_str(), *t)).collect::<Vec<_>>());
    let typed: Vec<Option<String>> = (0..6).map(|i| Some(format!("0.{}", "0".repeat(i)))).collect();
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(chart_labels(&s), typed);
}

#[test]
fn pivot_chart_label_formats_fall_back_to_position_for_unknown_names() {
    // Header cells whose captions aren't GridCraft's item labels (items renamed in the file):
    // no series' items match, so a refresh that keeps the series count keeps the formats by
    // position; one that changes the series drops them rather than shift them.
    let typed = ["0;;;", "0.0", "#,##0"].map(|f| Some(f.to_string()));
    let opened = || {
        let mut s = sales();
        s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
        s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
        let refs = header_refs(&s, 0);
        set_text(&mut s, &[("B4", "Äpfel"), ("C4", "Birnen"), ("D4", "Pflaumen")]);
        name_series(&mut s, &refs, &typed);
        s
    };
    let mut s = opened();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(chart_labels(&s), typed);
    // Remembered under the rebuilt items from then on.
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    assert_eq!(chart_labels(&s), typed[1..]);
    let mut s = opened();
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    assert_eq!(chart_labels(&s), [None, None]);
}

#[test]
fn pivot_chart_label_formats_follow_items_a_filter_swaps() {
    // A filter that shows other items keeps the series count; names that show the pivot's
    // own items (hidden ones included) are still matched by item, not by position, and a
    // hidden item gets its format back when it returns.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Apples"]})).unwrap();
    let refs = header_refs(&s, 0);
    assert_eq!(refs, ["Sheet2!$B$3:$B$4"]);
    let fmt = Some("0.0".to_string());
    name_series(&mut s, &refs, std::slice::from_ref(&fmt));
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears"]})).unwrap();
    assert_eq!(chart_labels(&s), [None]);
    s.execute("pivot.filter", json!({"field": "Product", "selected": null})).unwrap();
    assert_eq!(chart_labels(&s), [fmt, None, None]);
    // East and West shown, then North and West: North takes neither format.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "columns": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East", "West"]})).unwrap();
    let refs = header_refs(&s, 0);
    let typed = ["0.0", "0.00"].map(|f| Some(f.to_string()));
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["North", "West"]})).unwrap();
    assert_eq!(chart_labels(&s), [None, typed[1].clone()]);
    s.execute("pivot.filter", json!({"field": "Region", "selected": null})).unwrap();
    assert_eq!(chart_labels(&s), [typed[0].clone(), None, typed[1].clone()]);
}

#[test]
fn pivot_chart_label_formats_fall_back_to_position_with_two_value_fields() {
    // With two value fields every Excel name ends in a value field's name; renamed product
    // captions still show no pivot item, so the formats are kept by position.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    let refs = header_refs(&s, 0);
    assert_eq!(refs[0], "Sheet2!$B$3:$B$5");
    set_text(&mut s, &[("B4", "Äpfel"), ("D4", "Birnen"), ("F4", "Pflaumen")]);
    let typed: Vec<Option<String>> = (0..6).map(|i| Some(format!("0.{}", "0".repeat(i)))).collect();
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(chart_labels(&s), typed);
}

#[test]
fn pivot_chart_label_formats_forget_captions_after_a_fallback() {
    // Formats kept by position are remembered under the rebuilt items, not under the file's
    // captions: a source item that later reads like a caption doesn't take its format.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "PivotTable1"})).unwrap();
    let refs = header_refs(&s, 0);
    set_text(&mut s, &[("B4", "Kiwis"), ("C4", "Birnen"), ("D4", "Pflaumen")]);
    let typed = ["0;;;", "0.0", "#,##0"].map(|f| Some(f.to_string()));
    name_series(&mut s, &refs, &typed);
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(chart_labels(&s), typed);
    // The last record's product (one of several Pears) becomes Kiwis.
    {
        let d = s.doc_mut().unwrap();
        let wb = std::sync::Arc::make_mut(&mut d.wb);
        let si = wb.sheet_index("Sheet1").unwrap();
        let sh = wb.sheet_mut(si).unwrap();
        let c = CellRef::parse("B13").unwrap();
        assert_eq!(sh.cells.get(c).unwrap().value, Value::text("Pears"));
        let mut cell = sh.cells.get(c).cloned().unwrap();
        cell.value = Value::text("Kiwis");
        sh.set_cell(c, cell);
    }
    s.execute("pivot.refresh", json!({})).unwrap();
    let names: Vec<_> = pivot_chart(&s).series.iter().map(|x| x.name.clone().unwrap()).collect();
    assert_eq!(names, ["\"Apples\"", "\"Kiwis\"", "\"Pears\"", "\"Plums\""]);
    assert_eq!(chart_labels(&s), [typed[0].clone(), None, typed[1].clone(), typed[2].clone()]);
}

#[test]
fn pivot_chart_series_styles_follow_their_items_across_filters() {
    use gridcraft_model::{Color, DataLabelPos, DataLabels};
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "B5"})).unwrap();
    let colors = [Color::Rgb(0x93C83D), Color::Rgb(0xEA184D), Color::Rgb(0x2B7DE9)];
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        let ch = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().charts.last_mut().unwrap();
        for (x, &c) in ch.series.iter_mut().zip(&colors) {
            x.color = Some(c);
            x.line_color = Some(c);
            x.data_labels = Some(DataLabels { show_val: true, pos: DataLabelPos::InsideEnd, ..Default::default() });
        }
    }
    // Hiding Apples drops its series; Pears and Plums must keep their own colors (not shift).
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    let after_hide: Vec<_> = pivot_chart(&s).series.iter().map(|x| x.color).collect();
    assert_eq!(after_hide, [Some(colors[1]), Some(colors[2])]);
    // Unhiding Apples restores its green color.
    s.execute("pivot.filter", json!({"field": "Product", "selected": null})).unwrap();
    let restored: Vec<_> = pivot_chart(&s).series.iter().map(|x| (x.color, x.line_color, x.data_labels.as_ref().map(|d| d.pos))).collect();
    assert_eq!(
        restored,
        [
            (Some(colors[0]), Some(colors[0]), Some(DataLabelPos::InsideEnd)),
            (Some(colors[1]), Some(colors[1]), Some(DataLabelPos::InsideEnd)),
            (Some(colors[2]), Some(colors[2]), Some(DataLabelPos::InsideEnd)),
        ]
    );
    // Detaching clears the remembered pivot styles while keeping the frozen series colors.
    s.execute("pivot.delete", json!({})).unwrap();
    let ch = pivot_chart(&s);
    assert!(ch.pivot_series_styles.is_empty());
    assert_eq!(ch.series.iter().map(|x| x.color).collect::<Vec<_>>(), colors.map(Some));
}

#[test]
fn pivot_chart_preserves_series_label_text_style_across_refresh() {
    use gridcraft_model::{Color, ShapeTextAlign};
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    let chart_id = s.execute("insert.pivotChart", json!({"pivot": "B5"})).unwrap()["chart"].as_u64().unwrap() as u32;
    s.execute(
        "chart.formatSelection",
        json!({
            "chart": chart_id,
            "element": "dataLabels",
            "series": 0,
            "font": "Georgia",
            "fontSize": 13,
            "bold": true,
            "textColor": "#AA2244",
            "align": "right"
        }),
    )
    .unwrap();
    // Filter out Apples (series 0), refresh, then unhide it — its label text style must return intact.
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Pears", "Plums"]})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert!(pivot_chart(&s).series.iter().all(|ser| ser.label_text_style.is_default()));
    s.execute("pivot.filter", json!({"field": "Product", "selected": null})).unwrap();
    let st = &pivot_chart(&s).series[0].label_text_style;
    assert_eq!(st.font.as_deref(), Some("Georgia"));
    assert_eq!(st.size, Some(13.0));
    assert_eq!(st.bold, Some(true));
    assert_eq!(st.color, Some(Color::Rgb(0xAA2244)));
    assert_eq!(st.align, Some(ShapeTextAlign::Right));
}

#[test]
fn pivot_chart_dropped_styles_do_not_collide_on_joined_dash_keys() {
    use gridcraft_model::{Color, PivotSeriesStyle};
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotChart", json!({"pivot": "B5"})).unwrap();
    let key_a = vec!["A - B".to_string(), "C".to_string()];
    let key_b = vec!["A".to_string(), "B - C".to_string()];
    let style_b = PivotSeriesStyle { color: Some(Color::Rgb(0xEA184D)), ..Default::default() };
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        let ch = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().charts.last_mut().unwrap();
        ch.pivot_label_formats = vec![(key_a.clone(), "0.0%".to_string())];
        ch.pivot_series_styles = vec![(key_b.clone(), style_b.clone())];
    }
    s.execute("pivot.refresh", json!({})).unwrap();
    let ch = pivot_chart(&s);
    assert_eq!(ch.pivot_label_formats, vec![(key_a, "0.0%".to_string())]);
    assert_eq!(ch.pivot_series_styles, vec![(key_b, style_b)]);
}

#[test]
fn pivot_chart_errors() {
    let mut s = sales();
    // No PivotTable yet.
    assert!(s.execute("insert.pivotChart", json!({})).is_err());
    s.execute("insert.pivotTable", json!({"rows": ["Region"]})).unwrap();
    // Not in the report; no values.
    assert!(s.execute("insert.pivotChart", json!({"pivot": "Z99"})).is_err());
    assert!(s.execute("insert.pivotChart", json!({})).unwrap_err().to_string().contains("Values"));
    s.execute("pivot.addField", json!({"field": "Units", "area": "values"})).unwrap();
    let r = s.execute("insert.pivotChart", json!({"pivot": "PivotTable1", "type": "line", "title": null})).unwrap();
    assert_eq!(r["series"], 1);
    let ch = pivot_chart(&s);
    assert_eq!(ch.kind, gridcraft_model::ChartKind::Line);
    assert_eq!(ch.title, None);
    // One undo step.
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.doc().unwrap().wb.active().unwrap().charts.is_empty());
}

/// What the last chart on the active sheet draws: its categories and series.
fn chart_data(s: &Session) -> gridcraft_chart::ChartData {
    let d = s.doc().unwrap();
    gridcraft_chart::resolve(&d.wb, d.wb.active_sheet(), &pivot_chart(s))
}
/// The sum of a series' plotted values.
fn plotted_sum(x: &gridcraft_chart::SeriesData) -> f64 {
    x.values.iter().flatten().sum()
}

/// Insert › Chart (the ribbon's chart types, the Insert Chart dialog, Alt+F1) with the active cell
/// in a PivotTable charts the PivotTable: its date row items are the categories and the value
/// field the one series, not a "Row Labels" series of date serials beside it.
#[test]
fn insert_chart_in_a_pivot_table_makes_its_pivot_chart() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    // The report's dates are numbers under a "Row Labels" caption.
    assert!(val(&s, "A4").as_f64().is_some());
    s.execute("selection.set", json!({"range": "A6"})).unwrap();
    let r = s.execute("insert.chart", json!({"type": "column"})).unwrap();
    let ch = pivot_chart(&s);
    // The result names the new chart, so the app selects it as after any insert.
    assert_eq!(r["chart"], json!(ch.id));
    assert_eq!(ch.pivot.as_deref(), Some("Sheet2!PivotTable1"));
    assert_eq!(ch.kind, gridcraft_model::ChartKind::ColumnClustered);
    // The categories are the dates the report shows, without the caption and the grand total.
    let report = pt(&s).last_range.unwrap();
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    let dates: Vec<String> =
        (report.start.row + 1..report.end.row).map(|r| crate::display::cell_text(&d.wb, sh, CellRef::new(r, report.start.col))).collect();
    let gridcraft_chart::ChartData { categories, series, .. } = chart_data(&s);
    assert_eq!(categories, dates);
    assert!(categories[0].contains("2026"), "{categories:?}");
    assert_eq!(series.len(), 1);
    assert_eq!(plotted_sum(&series[0]), TOTAL);
    // The chart Insert › PivotChart makes.
    s.execute("insert.pivotChart", json!({})).unwrap();
    let twin = pivot_chart(&s);
    assert_eq!((&twin.kind, &twin.series, &twin.pivot, &twin.title), (&ch.kind, &ch.series, &ch.pivot, &ch.title));
}

#[test]
fn insert_chart_in_a_pivot_table_follows_its_layout() {
    // Dates grouped by month, two value fields: the months are the categories, one series per
    // value field, whichever report cell is active.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales", "Units"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    s.execute("selection.set", json!({"range": "C9"})).unwrap();
    s.execute("insert.chart", json!({"type": "line", "subtype": "markers"})).unwrap();
    assert_eq!(pivot_chart(&s).kind, gridcraft_model::ChartKind::LineMarkers);
    let gridcraft_chart::ChartData { categories, series, .. } = chart_data(&s);
    assert_eq!((categories.len(), categories.first().map(String::as_str)), (12, Some("Jan")));
    let names: Vec<&str> = series.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["Sum of Sales", "Sum of Units"]);
    assert_eq!(plotted_sum(&series[0]), TOTAL);
}

#[test]
fn insert_chart_in_a_pivot_table_saves_a_pivot_chart() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("selection.set", json!({"range": "A5"})).unwrap();
    s.execute("insert.chart", json!({})).unwrap();
    let bytes = save(&s);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("xl/charts/chart1.xml").unwrap(), &mut xml).unwrap();
    assert!(xml.contains("<c:pivotSource>") && xml.contains("PivotTable1</c:name>"), "{xml}");
    reopen_bytes(&mut s, &bytes);
    assert_eq!(pivot_chart(&s).pivot.as_deref(), Some("Sheet2!PivotTable1"));
    let gridcraft_chart::ChartData { categories, series, .. } = chart_data(&s);
    assert_eq!((categories.len(), series.len()), (12, 1));
    assert_eq!(plotted_sum(&series[0]), TOTAL);
}

#[test]
fn insert_chart_of_cells_stays_an_ordinary_chart() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("selection.set", json!({"range": "A5"})).unwrap();
    // A range named explicitly is charted as cells, even inside the report.
    s.execute("insert.chart", json!({"range": "A3:B16", "type": "column"})).unwrap();
    let ch = pivot_chart(&s);
    assert_eq!((ch.pivot.as_deref(), ch.source.as_deref()), (None, Some("Sheet2!A3:B16")));
    // So is a selection outside every PivotTable.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("selection.set", json!({"range": "D2"})).unwrap();
    s.execute("insert.chart", json!({"type": "column"})).unwrap();
    let ch = pivot_chart(&s);
    assert_eq!((ch.pivot.as_deref(), ch.source.as_deref()), (None, Some("Sheet1!A1:E13")));
}

#[test]
fn insert_chart_in_a_pivot_table_it_cannot_chart_says_why() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"]})).unwrap();
    s.execute("selection.set", json!({"range": "A4"})).unwrap();
    let charts = |s: &Session| s.doc().unwrap().wb.active().unwrap().charts.len();
    // No Values: Insert › PivotChart's message, from every way in, and no chart.
    let no_values = s.execute("insert.pivotChart", json!({})).unwrap_err().to_string();
    assert!(no_values.contains("Values"), "{no_values}");
    for p in [json!({"type": "column"}), json!({"type": "auto"})] {
        assert_eq!(s.execute("insert.chart", p).unwrap_err().to_string(), no_values);
    }
    assert_eq!(s.execute("insert.chartRecommendations", json!({})).unwrap_err().to_string(), no_values);
    // Not refreshed yet: the report has no extent, so its first cell finds it.
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().pivots[0].last_range = None;
    }
    s.execute("selection.set", json!({"range": pt(&s).anchor.a1()})).unwrap();
    let stale = s.execute("insert.pivotChart", json!({})).unwrap_err().to_string();
    assert!(stale.contains("Refresh"), "{stale}");
    assert_eq!(s.execute("insert.chart", json!({})).unwrap_err().to_string(), stale);
    assert_eq!(charts(&s), 0);
}

#[test]
fn chart_recommendations_in_a_pivot_table_suit_its_pivot_chart() {
    // The report's cells read as two numeric columns (dates, sums), which suggest a scatter
    // plot; its PivotChart is one series over the dates.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("selection.set", json!({"range": "B5"})).unwrap();
    let recs = s.execute("insert.chartRecommendations", json!({})).unwrap();
    let types: Vec<&str> = recs.as_array().unwrap().iter().filter_map(|r| r["type"].as_str()).collect();
    assert!(!types.is_empty() && !types.contains(&"scatter"), "{types:?}");
    s.execute("insert.recommendedCharts", json!({})).unwrap();
    let ch = pivot_chart(&s);
    assert_eq!(ch.pivot.as_deref(), Some("Sheet2!PivotTable1"));
    assert_eq!(ch.kind, crate::cmd::insert::chart_kind(types[0], recs[0]["subtype"].as_str().unwrap_or("")));
}

#[test]
fn a_calculated_field_cannot_use_distinct_count() {
    // It is computed from the report's totals, so there are no per-record values to count.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Price", "formula": "Sales / Units"})).unwrap();
    assert_eq!(text(&s, "C3"), "Sum of Price");
    let before = s.doc().unwrap().wb.clone();
    let set = s.execute("pivot.valueSettings", json!({"field": "Price", "func": "distinctCount"}));
    assert!(set.unwrap_err().to_string().contains("Distinct Count"));
    assert_eq!(s.doc().unwrap().wb, before, "a rejected change leaves the workbook as it was");
    s.execute("pivot.removeField", json!({"field": "Price", "area": "values"})).unwrap();
    let add = s.execute("pivot.addField", json!({"field": "Price", "area": "values", "func": "distinctCount"}));
    assert!(add.unwrap_err().to_string().contains("Distinct Count"));
    // A source field still takes it, and a calculated field keeps its other functions.
    s.execute("pivot.addField", json!({"field": "Product", "area": "values", "func": "distinctCount"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Price", "area": "values", "func": "sum"})).unwrap();
}

#[test]
fn calculated_field_on_sums() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    let r = s.execute("pivot.calculatedField", json!({"name": "Price", "formula": "Sales / Units"})).unwrap();
    assert_eq!(r["formula"], "=Sales / Units");
    assert_eq!(text(&s, "C3"), "Sum of Price");
    assert_eq!(text(&s, "A4"), "East");
    // East: 415 sales over 33 units, from the sums.
    let east = val(&s, "C4").as_f64().unwrap();
    assert!((east - 415.0 / 33.0).abs() < 1e-12, "{east}");
    // The grand total applies the formula to the totals, not the sum of the rows.
    assert_eq!(text(&s, "A7"), "Grand Total");
    let total = val(&s, "C7").as_f64().unwrap();
    assert!((total - TOTAL / 72.0).abs() < 1e-12, "{total}");
    // Quoted names, functions, and another calculated field.
    s.execute("pivot.calculatedField", json!({"name": "Rounded", "formula": "=ROUND('Price'*2,1)"})).unwrap();
    assert_eq!(val(&s, "D4"), Value::Number(25.2));
    // Division by zero shows #DIV/0! cells.
    s.execute("pivot.calculatedField", json!({"name": "Zero", "formula": "=Sales/(Units-Units)"})).unwrap();
    assert_eq!(val(&s, "E4"), Value::Error(CellError::Div0));
    // Change and delete.
    s.execute("pivot.calculatedField", json!({"name": "zero", "formula": "=Units*2"})).unwrap();
    assert_eq!(val(&s, "E4"), Value::Number(66.0));
    s.execute("pivot.calculatedField", json!({"name": "Zero", "delete": true})).unwrap();
    assert_eq!(pt(&s).values.len(), 3);
    assert_eq!(pt(&s).calculated_fields.len(), 2);
    // The field list shows calculated fields.
    let f = s.execute("pivot.fields", json!({})).unwrap();
    assert!(f["fields"].as_array().unwrap().iter().any(|x| x["name"] == "Price" && x["calculated"] == true));
}

#[test]
fn calculated_field_errors() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    let mut e = |p: Json| s.execute("pivot.calculatedField", p).unwrap_err().to_string();
    assert!(e(json!({"name": "Bad", "formula": "=Sales*Bogus"})).contains("Bogus"));
    assert!(e(json!({"name": "Bad", "formula": "=A1*2"})).contains("cells"));
    assert!(e(json!({"name": "Bad", "formula": "=Sales*("})).contains("error"));
    assert!(e(json!({"name": "Sales", "formula": "=1"})).contains("already exists"));
    assert!(e(json!({"name": "Bad"})).contains("formula"));
    assert!(e(json!({"name": "Gone", "delete": true})).contains("Gone"));
    // A cycle is refused.
    s.execute("pivot.calculatedField", json!({"name": "X", "formula": "=Sales"})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Y", "formula": "=X*2"})).unwrap();
    let err = s.execute("pivot.calculatedField", json!({"name": "X", "formula": "=Y"})).unwrap_err().to_string();
    assert!(err.contains("itself"), "{err}");
    // Calculated fields only go to Values; nothing changed after the failures.
    assert!(s.execute("pivot.addField", json!({"field": "Y", "area": "rows"})).is_err());
    assert_eq!(pt(&s).calculated_fields.len(), 2);
    // Without a name the dialog opens (menu-style call).
    s.ui_requests.clear();
    s.execute("pivot.calculatedField", json!({})).unwrap();
    assert!(matches!(s.ui_requests.last(), Some(crate::UiRequest::Dialog(n, _)) if n == "pivotCalculatedField"));
}

#[test]
fn getpivotdata_reads_the_report() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    assert_eq!(pt(&s).last_range.unwrap().a1(), "A3:E8");
    let gp = |s: &mut Session, cell: &str, f: &str| {
        s.execute("cell.set", json!({"cell": cell, "input": f})).unwrap();
        val(s, cell)
    };
    // Item cell, row subtotal by any cell of the report, grand total; names and items ignore case.
    assert_eq!(gp(&mut s, "G1", r#"=GETPIVOTDATA("Sales",$A$3,"Region","East","Product","Apples")"#), Value::Number(160.0));
    assert_eq!(gp(&mut s, "G2", r#"=GETPIVOTDATA("sales",C6,"region","east")"#), Value::Number(415.0));
    assert_eq!(gp(&mut s, "G3", r#"=GETPIVOTDATA("Sum of Sales",A3)"#), Value::Number(TOTAL));
    assert_eq!(gp(&mut s, "G4", r#"=GETPIVOTDATA("Sales",A3,"Product","Pears")"#), Value::Number(270.0));
    // Not in the report: unknown item, value field, field, unpaired field, not a pivot cell.
    for (cell, f) in [
        ("H1", r#"=GETPIVOTDATA("Sales",A3,"Region","South")"#),
        ("H2", r#"=GETPIVOTDATA("Units",A3)"#),
        ("H3", r#"=GETPIVOTDATA("Sales",A3,"Date","East")"#),
        ("H4", r#"=GETPIVOTDATA("Sales",A3,"Region")"#),
        ("H5", r#"=GETPIVOTDATA("Sales",Z99)"#),
        ("H6", r#"=GETPIVOTDATA("Sales",A3,"Region","East","Region","East")"#),
    ] {
        assert_eq!(gp(&mut s, cell, f), Value::Error(CellError::Ref), "{f}");
    }
    assert_eq!(gp(&mut s, "H7", r#"=GETPIVOTDATA("Sales",A3,"Region",NA())"#), Value::Error(CellError::NA));
    // A refresh after a source edit updates the result.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "E2", "input": "1100"})).unwrap();
    s.execute("data.refreshAll", json!({})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(val(&s, "G1"), Value::Number(1160.0));
    // Opening a saved workbook starts without an index (files don't carry it); the first
    // GETPIVOTDATA builds it.
    let wb = (*s.doc().unwrap().wb).clone();
    let (back, _) = gridcraft_xlsx::read_xlsx(&gridcraft_xlsx::write_xlsx(&wb).unwrap()).unwrap();
    s.add_document(crate::DocState::new(back, None, "Reopened".into(), crate::Trust::FromFile));
    let d = s.doc().unwrap();
    let sh = d.wb.sheet(d.wb.sheet_index("Sheet2").unwrap()).unwrap();
    assert!(sh.pivots.first().unwrap().data_index.cells().is_some());
    assert_eq!(sh.value(CellRef::parse("G1").unwrap()), Value::Number(1160.0));
    assert_eq!(sh.value(CellRef::parse("G3").unwrap()), Value::Number(TOTAL + 1000.0));
}

#[test]
fn getpivotdata_reads_the_displayed_report() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    // The source changes after the last refresh, then the workbook is saved and reopened:
    // the report still shows the old numbers, and the formula agrees with the cell.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "E2", "input": "1100"})).unwrap();
    let wb = (*s.doc().unwrap().wb).clone();
    let back = saved_without_refresh_on_open(&wb);
    s.add_document(crate::DocState::new(back, None, "Reopened".into(), crate::Trust::FromFile));
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    let r = pt(&s).last_range.unwrap();
    let at = r.start.a1();
    s.execute("cell.set", json!({"cell": "K1", "input": format!(r#"=GETPIVOTDATA("Sales",{at},"Region","East")"#)})).unwrap();
    let d = s.doc().unwrap();
    let sh = d.wb.sheet(d.wb.sheet_index("Sheet2").unwrap()).unwrap();
    let east = (r.start.row..=r.end.row).find(|row| sh.value(CellRef::new(*row, r.start.col)) == Value::Text("East".into())).unwrap();
    let shown = sh.value(CellRef::new(east, r.start.col + 1));
    assert_eq!(shown, Value::Number(415.0));
    assert_eq!(val(&s, "K1"), shown);
}

/// `=GETPIVOTDATA("Sales", <report>, "Region", <region>)` evaluated in K1 of the active sheet.
fn region_sales(s: &mut Session, region: &str) -> Value {
    let at = pt(s).last_range.unwrap().start.a1();
    s.execute("cell.set", json!({"cell": "K1", "input": format!(r#"=GETPIVOTDATA("Sales",{at},"Region","{region}")"#)})).unwrap();
    val(s, "K1")
}

/// `wb` saved and read back as from a file that doesn't ask for a refresh on open (GridCraft's
/// own files do, and opening one refreshes its PivotTables), so the reports stay as saved.
fn saved_without_refresh_on_open(wb: &gridcraft_model::Workbook) -> gridcraft_model::Workbook {
    let (mut back, _) = gridcraft_xlsx::read_xlsx(&gridcraft_xlsx::write_xlsx(wb).unwrap()).unwrap();
    for sh in &mut back.sheets {
        for pt in &mut std::sync::Arc::make_mut(sh).pivots {
            pt.import.refresh_on_load = false;
        }
    }
    back
}

fn reopen(s: &mut Session) {
    let wb = (*s.doc().unwrap().wb).clone();
    let back = saved_without_refresh_on_open(&wb);
    s.add_document(crate::DocState::new(back, None, "Reopened".into(), crate::Trust::FromFile));
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
}

#[test]
fn getpivotdata_retries_after_a_lazy_build_fails() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    // A pivot read from a file carries no index, so the first lookup builds one.
    reopen(&mut s);
    assert!(pt(&s).data_index.cells().is_none());
    // The source changes, so the stored report is stale and the build finds nothing to trust.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "A2", "input": "Alpha"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "West"), Value::Error(CellError::Ref));
    assert!(pt(&s).data_index.cells().is_none(), "the failed build caches nothing");
    // The lookup is shared, so caching a failure as an empty index would leave every state that
    // shares it #REF! for good. Restoring the source lets the lookup build the index.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "A2", "input": "East"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
    assert!(pt(&s).data_index.cells().is_some(), "the lookup rebuilt after the failure");
}

#[test]
fn getpivotdata_saves_no_index_when_the_lazy_build_fails() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    // A pivot read from a file carries no index; a source change makes the stored report stale,
    // so the lazy build fails and the lookup is #REF!.
    reopen(&mut s);
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "A2", "input": "Alpha"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "West"), Value::Error(CellError::Ref));
    // Saving the pivot must save no index at all, not an empty one: restoring an empty index
    // would count as an index and lock the reopened pivot against the lazy rebuild.
    let json = serde_json::to_string(&pt(&s)).unwrap();
    let back: gridcraft_model::PivotTable = serde_json::from_str(&json).unwrap();
    assert!(json.contains(r#""data_index":null"#), "a failed build saves no index, not an empty one: {json}");
    assert!(back.data_index.cells().is_none());
    // Reopened with the source restored, the lookup builds the index.
    reopen(&mut s);
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "A2", "input": "East"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
}

#[test]
fn getpivotdata_keeps_the_refreshed_report_when_an_item_is_inserted() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
    // A new first item in the source shifts every item of a fresh report down one row.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "A2", "input": "Alpha"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    // Before the refresh the report still shows the old items, and the lookup reads that report.
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
    assert_eq!(region_sales(&mut s, "Alpha"), Value::Error(CellError::Ref));
    // Saved and reopened unrefreshed: the stored report no longer matches the source, so there
    // is no index to trust (never the shifted cell of a different item).
    reopen(&mut s);
    assert_eq!(region_sales(&mut s, "West"), Value::Error(CellError::Ref));
    assert_eq!(region_sales(&mut s, "Alpha"), Value::Error(CellError::Ref));
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("data.refreshAll", json!({})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "Alpha"), Value::Number(100.0));
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
    assert_eq!(region_sales(&mut s, "East"), Value::Number(315.0));
}

#[test]
fn getpivotdata_keeps_the_refreshed_report_when_an_item_is_removed() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(region_sales(&mut s, "North"), Value::Number(135.0));
    // Every North row becomes East: North leaves the report and West moves up.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    for a in ["A5", "A8", "A11"] {
        s.execute("cell.set", json!({"cell": a, "input": "East"})).unwrap();
    }
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "North"), Value::Number(135.0));
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
    reopen(&mut s);
    assert_eq!(region_sales(&mut s, "North"), Value::Error(CellError::Ref));
    assert_eq!(region_sales(&mut s, "West"), Value::Error(CellError::Ref));
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("data.refreshAll", json!({})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert_eq!(region_sales(&mut s, "North"), Value::Error(CellError::Ref));
    assert_eq!(region_sales(&mut s, "West"), Value::Number(285.0));
    assert_eq!(region_sales(&mut s, "East"), Value::Number(550.0));
}

#[test]
fn getpivotdata_index_is_saved_with_an_unrefreshed_pivot() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("cell.set", json!({"cell": "A2", "input": "Alpha"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    // The pivot as saved by the native format: the index of the stored report comes back with
    // it even though the source has since changed.
    let back: gridcraft_model::PivotTable = serde_json::from_str(&serde_json::to_string(&pt(&s)).unwrap()).unwrap();
    let cells = back.data_index.cells().expect("index saved");
    assert_eq!(cells, pt(&s).data_index.cells().unwrap());
    let west = back.data_index.find("Sales", &[("Region", "West", false)]).unwrap();
    assert_eq!((west.row, west.col), (3, 1));
}

#[test]
fn getpivotdata_calculated_field() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Double", "formula": "=Sales*2"})).unwrap();
    let at = pt(&s).last_range.unwrap().start.a1();
    s.execute("cell.set", json!({"cell": "K1", "input": format!(r#"=GETPIVOTDATA("Double",{at},"Region","East")"#)})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(830.0));
}

#[test]
fn getpivotdata_report_filter() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "values": ["Sales"], "filters": ["Region"]})).unwrap();
    let at = pt(&s).last_range.unwrap().start.a1();
    let f = |region: &str| format!(r#"=GETPIVOTDATA("Sales",{at},"Region","{region}","Product","Apples")"#);
    // With every item shown, naming the filter field is #REF!.
    s.execute("cell.set", json!({"cell": "H1", "input": f("East")})).unwrap();
    assert_eq!(val(&s, "H1"), Value::Error(CellError::Ref));
    // Filtered to East: East matches, West doesn't.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();
    assert_eq!(val(&s, "H1"), Value::Number(160.0));
    s.execute("cell.set", json!({"cell": "H2", "input": f("West")})).unwrap();
    assert_eq!(val(&s, "H2"), Value::Error(CellError::Ref));
}

/// A workbook whose Sheet1 holds `rows` under a two-column header, with a PivotTable of the first
/// column (rows) and the second (sum) on a new sheet; the report sheet is active.
fn two_column_pivot(header: [&str; 2], rows: Json, key_format: Option<&str>) -> Session {
    let mut s = Session::new();
    s.new_workbook();
    let n = rows.as_array().map_or(0, Vec::len);
    let mut all = vec![json!(header)];
    all.extend(rows.as_array().cloned().unwrap_or_default());
    s.execute("range.setValues", json!({"range": "A1", "values": all})).unwrap();
    if let Some(code) = key_format {
        s.execute("home.numberFormat", json!({"range": format!("A2:A{}", n + 1), "code": code})).unwrap();
    }
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": [header[0]], "values": [header[1]]})).unwrap();
    s
}

/// The value the report shows for the row item `label` (one value field: the report's last column).
fn shown(s: &Session, label: &str) -> Value {
    let r = pt(s).last_range.unwrap();
    let row = find_row(s, label).unwrap_or_else(|| panic!("{label} is not in the report"));
    val(s, &CellRef::new(row, r.end.col).a1())
}

/// Inserting or deleting rows or columns inside a report keeps GETPIVOTDATA on the requested
/// item's cell (the stored offsets move with the cells), and undo restores the old positions.
#[test]
fn getpivotdata_follows_rows_and_columns_edited_inside_the_report() {
    let mut s = two_column_pivot(["Region", "Sales"], json!([["East", 10], ["North", 30], ["West", 20]]), None);
    assert_eq!(pt(&s).last_range.unwrap().start.a1(), "A3");
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Region","West")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Region","North")"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(20.0));
    // Row 4 splits the header from the items; column B splits the labels from the values (and
    // moves the formulas from K to L).
    for (cmd, lines, west, north) in
        [("home.insertRows", json!({"rows": "4:4"}), "K1", "K2"), ("home.insertColumns", json!({"cols": "B:B"}), "L1", "L2")]
    {
        s.execute(cmd, lines).unwrap();
        assert_eq!(shown(&s, "West"), Value::Number(20.0), "{cmd}");
        assert_eq!(val(&s, west), shown(&s, "West"), "{cmd}");
        assert_eq!(val(&s, north), shown(&s, "North"), "{cmd}");
    }
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(pt(&s).last_range.unwrap().start.a1(), "A3");
    s.execute("cell.set", json!({"cell": "K3", "input": r#"=GETPIVOTDATA("Sales",A3,"Region","West")"#})).unwrap();
    assert_eq!(val(&s, "K3"), Value::Number(20.0), "undo restores the report and its offsets");
    // Deleting North's row moves West up; North itself is gone from the report.
    let north = find_row(&s, "North").unwrap() + 1;
    s.execute("home.deleteRows", json!({"rows": format!("{north}:{north}")})).unwrap();
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Region","West")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Region","North")"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(20.0));
    assert_eq!(val(&s, "K1"), shown(&s, "West"));
    assert_eq!(val(&s, "K2"), Value::Error(CellError::Ref), "a deleted value cell is not read from its old place");
    // Lines inserted at the report's first line move the whole report, and lines right after it
    // leave it alone; either way the offsets stay what they were.
    for rows in ["3:3", "9:9"] {
        s.execute("home.insertRows", json!({"rows": rows})).unwrap();
        let at = pt(&s).last_range.unwrap().start.a1();
        s.execute("cell.set", json!({"cell": "K1", "input": format!(r#"=GETPIVOTDATA("Sales",{at},"Region","West")"#)})).unwrap();
        assert_eq!(val(&s, "K1"), Value::Number(20.0), "insert {rows}");
        assert_eq!(val(&s, "K1"), shown(&s, "West"), "insert {rows}");
    }
}

/// Numeric items whose formatted labels collide are told apart by value: an exact numeric item
/// wins over another item that only displays the same label.
#[test]
fn getpivotdata_matches_numeric_items_by_value_before_label() {
    let mut s = two_column_pivot(["Key", "Sales"], json!([[0.6, 10], [1, 20]]), Some("0"));
    let p = pt(&s);
    let labels: Vec<&str> = p.data_index.cells().unwrap().iter().flat_map(|c| c.items.iter().map(|i| i.label.as_str())).collect();
    assert_eq!(labels, ["1", "1"], "both items display as 1");
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Key",1)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Key",0.6)"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(20.0));
    assert_eq!(val(&s, "K2"), Value::Number(10.0));
    // Dates: two times on one day show the same date label; each serial finds its own item.
    let mut s = two_column_pivot(["Day", "Sales"], json!([[45000, 10], [45000.25, 20]]), Some("m/d/yyyy"));
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Day",45000.25)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Day",45000)"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(20.0));
    assert_eq!(val(&s, "K2"), Value::Number(10.0));
    // Near-equal numeric item (`0.9999999999995`) preceding exact `1` (both formatted as `"1"`):
    // querying `1` returns `1`'s total, while querying `1 + 6e-13` matches `1` via tolerance.
    let mut s = two_column_pivot(["Key", "Sales"], json!([[0.999_999_999_999_5, 10], [1, 20]]), Some("0"));
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Key",1)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Key",0.9999999999995)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K3", "input": r#"=GETPIVOTDATA("Sales",A3,"Key",1+6E-13)"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(20.0));
    assert_eq!(val(&s, "K2"), Value::Number(10.0));
    assert_eq!(val(&s, "K3"), Value::Number(20.0));
}

#[test]
fn getpivotdata_separates_literal_blank_text_and_empty_cells() {
    let mut s = two_column_pivot(["Group", "Sales"], json!([["(blank)", 100], [null, 7]]), None);
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Group","")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Group",)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K3", "input": r#"=GETPIVOTDATA("Sales",A3,"Group","(blank)")"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Number(7.0));
    assert_eq!(val(&s, "K2"), Value::Number(7.0));
    assert_eq!(val(&s, "K3"), Value::Number(100.0));

    // Only literal `"(blank)"` text present: blank queries return `#REF!`, literal query returns 100.
    let mut s = two_column_pivot(["Group", "Sales"], json!([["(blank)", 100]]), None);
    s.execute("cell.set", json!({"cell": "K1", "input": r#"=GETPIVOTDATA("Sales",A3,"Group","")"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K2", "input": r#"=GETPIVOTDATA("Sales",A3,"Group",)"#})).unwrap();
    s.execute("cell.set", json!({"cell": "K3", "input": r#"=GETPIVOTDATA("Sales",A3,"Group","(blank)")"#})).unwrap();
    assert_eq!(val(&s, "K1"), Value::Error(CellError::Ref));
    assert_eq!(val(&s, "K2"), Value::Error(CellError::Ref));
    assert_eq!(val(&s, "K3"), Value::Number(100.0));
}

#[test]
fn replace_protection() {
    let mut s = sales();
    s.execute("cell.set", json!({"cell": "H5", "input": "keep me"})).unwrap();
    let e = s.execute("insert.pivotTable", json!({"destination": "Sheet1!H3", "rows": ["Region"], "values": ["Sales"]})).unwrap_err().to_string();
    assert!(e.contains("There's already data in Sheet1!H5"), "{e}");
    assert_eq!(s.doc().unwrap().wb.active().unwrap().pivots.len(), 0);
    // Growing into data is refused as well.
    s.execute("insert.pivotTable", json!({"destination": "Sheet1!H3"})).unwrap();
    assert!(s.execute("pivot.addField", json!({"field": "Region", "area": "rows"})).is_err());
    s.execute("pivot.addField", json!({"field": "Region", "area": "rows", "replace": true})).unwrap();
    assert_eq!(text(&s, "H5"), "North");
    // A second pivot can't overlap the first.
    let e = s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E13", "destination": "Sheet1!H6", "replace": true})).unwrap_err().to_string();
    assert!(e.contains("overlap"), "{e}");
    // Nor its own source data.
    let e = s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E13", "destination": "Sheet1!B2", "replace": true})).unwrap_err().to_string();
    assert!(e.contains("source data"), "{e}");
    // Delete clears the report.
    s.execute("pivot.delete", json!({})).unwrap();
    assert_eq!(val(&s, "H5"), Value::Empty);
    assert!(s.doc().unwrap().wb.active().unwrap().pivots.is_empty());
}

#[test]
fn fields_move_remove_sort() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    let f = s.execute("pivot.fields", json!({})).unwrap();
    assert_eq!(f["fields"][0]["name"], "Region");
    assert_eq!(f["fields"][0]["samples"], json!(["East", "North", "West"]));
    assert_eq!(f["fields"][0]["areas"], json!(["rows"]));
    assert_eq!(f["fields"][4]["numeric"], true);
    assert_eq!(f["fields"][2]["date"], true);
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc"})).unwrap();
    assert_eq!(text(&s, "A4"), "West");
    s.execute("pivot.moveField", json!({"field": "Region", "from": "rows", "to": "columns"})).unwrap();
    assert_eq!(text(&s, "A4"), "West");
    s.execute("pivot.removeField", json!({"field": "Sum of Sales", "area": "values"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Region", "area": "values"})).unwrap();
    assert_eq!(pt(&s).values[0].name, "Count of Region");
    s.execute("pivot.removeField", json!({"field": "Region"})).unwrap();
    assert!(pt(&s).columns.is_empty() && pt(&s).values.is_empty());
    assert!(text(&s, "A3").contains("choose fields"));
    assert!(s.execute("pivot.addField", json!({"field": "Nope", "area": "rows"})).is_err());
    assert!(s.execute("pivot.addField", json!({"field": "Region", "area": "sideways"})).is_err());
}

#[test]
fn recommended_and_summarize() {
    let mut s = sales();
    let r = s.execute("insert.recommendedPivotTables", json!({})).unwrap();
    let list = r["suggestions"].as_array().unwrap();
    assert!((3..=5).contains(&list.len()), "{list:?}");
    assert_eq!(list[0]["title"], "Sum of Units by Region");
    let r = s.execute("insert.recommendedPivotTables", json!({"apply": 2})).unwrap();
    assert!(r["suggestion"]["title"].as_str().unwrap().contains("quarters"));
    assert_eq!(text(&s, "A4"), "Qtr1");
    // From a table.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("insert.table", json!({"range": "A1:E13"})).unwrap();
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    let r = s.execute("table.summarizePivot", json!({"rows": ["Product"], "values": ["Units"]})).unwrap();
    assert_eq!(pt(&s).source, "Table1");
    assert_eq!(r["name"], "PivotTable2");
    let gt = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt, 1).a1()), Value::Number(72.0));
}

#[test]
fn repeated_headers_get_numbered_names() {
    let mut s = Session::new();
    s.new_workbook();
    let mut header = vec![json!("a"), json!("A"), json!("a"), json!("a2")];
    // Thousands of equal headers (a row of check boxes, say) used to take cubic time; this would
    // hang rather than fail a wall-clock check, which is flaky on a loaded machine.
    header.extend((0..3000).map(|_| json!("x")));
    let data: Vec<_> = (0..header.len()).map(|i| json!(i)).collect();
    let end = CellRef::new(1, header.len() as u32 - 1).a1();
    s.execute("range.setValues", json!({"range": "A1", "values": [header, data]})).unwrap();
    let src = crate::pivot::read_source(&s.doc().unwrap().wb, &format!("Sheet1!A1:{end}"), 0).unwrap();
    assert_eq!(&src.headers[..4], ["a", "A2", "a3", "a22"]);
    assert_eq!(src.headers[4], "x");
    assert_eq!(src.headers.last().map(String::as_str), Some("x3000"));
    // Table column names follow the same rule.
    s.execute("insert.table", json!({"range": format!("A1:{end}"), "header": true})).unwrap();
    let text = |s: &mut Session, a: &str| s.execute("cell.get", json!({"cell": a})).unwrap()["text"].clone();
    assert_eq!(text(&mut s, "B1"), "A2");
    let last = CellRef::new(0, 3003).a1();
    assert_eq!(text(&mut s, &last), "x3000");
}

#[test]
fn hostile_params_never_panic() {
    let mut s = sales();
    let cmds = [
        "insert.pivotTable",
        "insert.recommendedPivotTables",
        "table.summarizePivot",
        "pivot.fields",
        "pivot.fieldList",
        "pivot.list",
        "pivot.addField",
        "pivot.removeField",
        "pivot.moveField",
        "pivot.valueSettings",
        "pivot.filter",
        "pivot.sort",
        "pivot.group",
        "pivot.collapse",
        "pivot.layout",
        "pivot.grandTotals",
        "pivot.subtotals",
        "pivot.reportLayout",
        "pivot.style",
        "pivot.refresh",
        "data.refreshAll",
        "pivot.changeSource",
        "pivot.delete",
        "pivot.showDetails",
        "pivot.options",
    ];
    let hostile = [
        json!({}),
        json!([1, 2]),
        json!({"pivot": 99999, "field": 5, "area": null}),
        json!({"source": "ZZZ999999999", "destination": "Nope!A1"}),
        json!({"source": "A:XFD", "destination": "Sheet1!XFD1048576"}),
        json!({"source": "''!A1", "destination": "!"}),
        json!({"field": "Sales", "area": "values", "func": "bogus", "position": 4294967295u64}),
        json!({"field": "Region", "selected": [null, 1, {"x": 1}], "index": 18446744073709551615u64, "showAs": "rank"}),
        json!({"apply": 99, "layout": "weird", "subtotals": 7, "style": "x".repeat(500)}),
        json!({"field": "Date", "by": "decades", "items": "nope", "order": "sideways"}),
    ];
    for c in cmds {
        for h in &hostile {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let spec = crate::find_command(c).unwrap();
                let _ = (spec.run)(&mut s, h);
            }));
            assert!(r.is_ok(), "{c} panicked on {h}");
        }
    }
    // And on a real pivot.
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E13", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    for c in cmds {
        for h in &hostile {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let spec = crate::find_command(c).unwrap();
                let _ = (spec.run)(&mut s, h);
            }));
            assert!(r.is_ok(), "{c} panicked on {h}");
        }
    }
}

#[test]
fn empty_header_is_refused() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Region", ""], ["East", 1]]})).unwrap();
    let e = s.execute("insert.pivotTable", json!({"source": "A1:B2"})).unwrap_err().to_string();
    assert!(e.contains("field name is not valid"), "{e}");
    assert!(s.execute("insert.pivotTable", json!({"source": "NoSuchTable"})).is_err());
}

/// Excel arranges a PivotTable from its cache and reads the source only to refresh it, so a blank
/// header that reaches the source afterwards (here a column inserted inside the list) stops
/// Refresh but not the field list or removing a field (GEOAPP-2218).
#[test]
fn a_blank_header_added_to_the_source_stops_refresh_but_not_layout_edits() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    let field_names = |s: &mut Session| -> Vec<String> {
        let info = s.execute("pivot.fields", json!({})).unwrap();
        assert!(info.get("error").is_none(), "{info}");
        info["fields"].as_array().unwrap().iter().filter_map(|f| f["name"].as_str().map(str::to_string)).collect()
    };
    let before = field_names(&mut s);
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("home.insertColumns", json!({"cols": "B:B"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();

    let e = s.execute("pivot.refresh", json!({})).unwrap_err().to_string();
    assert!(e.contains("field name is not valid"), "{e}");

    let after = field_names(&mut s);
    assert_eq!(after.len(), before.len() + 1, "the inserted column is a field: {after:?}");
    assert!(before.iter().all(|f| after.contains(f)), "{before:?} -> {after:?}");

    s.execute("pivot.removeField", json!({"field": "Product"})).unwrap();
    assert!(pt(&s).rows.iter().all(|f| f.source_col != "Product"));
    assert!(find_row(&s, "Apples").is_none(), "the removed field's items leave the report");
    assert_eq!(shown(&s, "Grand Total"), Value::Number(TOTAL));
}

#[test]
fn too_many_value_columns_are_refused() {
    let mut s = Session::new();
    s.new_workbook();
    let mut records: Vec<Json> = vec![json!(["Cat", "Sub", "V"])];
    for r in 0..64 {
        for c in 0..64 {
            records.push(json!([format!("c{r}"), format!("s{c}"), 1.0]));
        }
    }
    s.execute("range.setValues", json!({"range": "A1", "values": records})).unwrap();
    let req = |n: usize| {
        let values: Vec<Json> = (0..n).map(|_| json!({"field": "V"})).collect();
        json!({"source": "A1:C4097", "rows": ["Cat"], "columns": ["Sub"], "values": values})
    };
    let e = s.execute("insert.pivotTable", req(256)).unwrap_err().to_string();
    assert!(e.contains("will not fit"), "{e}");
    assert!(s.execute("insert.pivotTable", req(128)).is_ok());
}

#[test]
fn collapsed_column_items_count_as_one_column_group() {
    let mut s = Session::new();
    s.new_workbook();
    let mut records: Vec<Json> = vec![json!(["Grp", "Sub", "V"])];
    records.extend((0..64).map(|c| json!(["Café", format!("s{c}"), 1.0])));
    s.execute("range.setValues", json!({"range": "A1", "values": records})).unwrap();
    let values: Vec<Json> = (0..256).map(|_| json!({"field": "V"})).collect();
    s.execute("insert.pivotTable", json!({"source": "A1:C65", "columns": ["Grp"], "values": values})).unwrap();
    s.execute("pivot.collapse", json!({"field": "Grp", "items": ["CAFÉ"]})).unwrap();
    // 64 Sub items under the collapsed "Café" show as one column group: (1 + grand total) x 256 columns fit.
    s.execute("pivot.addField", json!({"field": "Sub", "area": "columns"})).unwrap();
}

/// A slicer on `field` of the PivotTables `pivots` (names on the active sheet).
fn add_pivot_slicer(s: &mut Session, id: u32, field: &str, pivots: &[&str]) {
    use gridcraft_model::{Anchor, PivotSort, Slicer, SlicerCrossFilter, SlicerPivot, SlicerSource};
    let d = s.doc_mut().unwrap();
    let si = d.wb.active_sheet();
    let sheet = d.wb.sheets[si].name.clone();
    let sh = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap();
    sh.slicers.push(Slicer {
        id,
        source: SlicerSource::Pivot {
            pivots: pivots.iter().map(|n| SlicerPivot { sheet: sheet.clone(), name: n.to_string(), id: None }).collect(),
            field: field.into(),
            sort: PivotSort::Asc,
            cross_filter: SlicerCrossFilter::default(),
            show_missing: true,
        },
        caption: field.into(),
        anchor: Anchor { width: 150.0, height: 200.0, ..Anchor::default() },
        columns: 1,
        name: String::new(),
        style: String::new(),
        row_height: None,
        imported_cache: Default::default(),
    });
}

/// The slicer's tiles as (label, selected).
fn slicer_tiles(s: &Session, id: u32) -> Vec<(String, bool)> {
    let d = s.doc().unwrap();
    let sl = d.wb.active().unwrap().slicers.iter().find(|x| x.id == id).unwrap();
    crate::cmd::slicer::slicer_items(&d.wb, d.wb.active_sheet(), sl).into_iter().map(|t| (t.label, t.selected)).collect()
}

#[test]
fn pivot_slicer_selects_items_of_its_pivot_tables() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "Region", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    add_pivot_slicer(&mut s, 1, "Region", &["PivotTable1"]);
    add_pivot_slicer(&mut s, 2, "Product", &["PivotTable1"]);
    // A slicer whose PivotTable is gone shows no tiles and ignores clicks.
    add_pivot_slicer(&mut s, 3, "Region", &["Missing"]);
    let tiles = slicer_tiles;
    assert_eq!(tiles(&s, 1), vec![("East".into(), true), ("North".into(), true), ("West".into(), true)]);
    assert!(tiles(&s, 3).is_empty());
    assert!(s.execute("slicer.toggle", json!({"slicer": 3, "value": "East"})).is_err());

    // A field on Rows: clicking a tile selects that item of the field and refreshes the table.
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "East"})).unwrap();
    assert_eq!(tiles(&s, 1), vec![("East".into(), true), ("North".into(), false), ("West".into(), false)]);
    let f = pt(&s).filters.into_iter().find(|f| f.source_col == "Region").unwrap();
    assert_eq!((f.selected, f.hidden), (Some(vec!["East".to_string()]), false));
    assert!(find_row(&s, "East").is_some());
    assert!(find_row(&s, "North").is_none() && find_row(&s, "West").is_none());
    s.execute("slicer.clear", json!({"slicer": 1})).unwrap();
    assert!(pt(&s).filters.is_empty());
    assert!(find_row(&s, "North").is_some());

    // A field the table doesn't show: a hidden filter, with no report filter cell.
    let anchor = pt(&s).anchor;
    assert!(s.execute("slicer.toggle", json!({"slicer": 2, "value": " Apples "})).is_err(), "PivotTable item keys must not be trimmed");
    s.execute("slicer.toggle", json!({"slicer": 2, "value": "Apples"})).unwrap();
    let f = pt(&s).filters.into_iter().find(|f| f.source_col == "Product").unwrap();
    assert_eq!((f.selected, f.hidden), (Some(vec!["Apples".to_string()]), true));
    assert_eq!(pt(&s).anchor, anchor, "a hidden filter adds no filter rows");
    let total = find_row(&s, "Grand Total").map(|r| val(&s, &CellRef::new(r, anchor.col + 1).a1()).as_f64().unwrap()).unwrap();
    assert!(total > 0.0 && total < TOTAL, "{total}");
    s.execute("slicer.toggle", json!({"slicer": 2, "value": "Pears", "multi": true})).unwrap();
    assert_eq!(tiles(&s, 2), vec![("Apples".into(), true), ("Pears".into(), true), ("Plums".into(), false)]);
    s.execute("slicer.selectAll", json!({"slicer": 2})).unwrap();
    assert!(pt(&s).filters.is_empty());
}

#[test]
fn move_field_rejects_hidden_slicer_filter_as_filters_area() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    add_pivot_slicer(&mut s, 1, "Product", &["PivotTable1"]);
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "Apples"})).unwrap();
    assert!(s.execute("pivot.moveField", json!({"field": "Product", "from": "filters", "to": "filters"})).is_err());
    let p = pt(&s);
    let f = p.filters.iter().find(|f| f.source_col == "Product").unwrap();
    assert!(f.hidden);
}

#[test]
fn move_axis_to_values_keeps_slicer_selection_and_grouping() {
    use gridcraft_model::PivotDateGroup;
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    add_pivot_slicer(&mut s, 1, "Date", &["PivotTable1"]);
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "Jan"})).unwrap();
    let d = s.doc().unwrap();
    assert!(super::has_connected_slicer(&d.wb, d.wb.active_sheet(), &pt(&s), "Date"));
    let before = pt(&s);
    let bf = before.filters.iter().find(|f| f.source_col == "Date").unwrap();
    assert_eq!(before.filter_group(bf), PivotDateGroup::Months);
    s.execute("pivot.moveField", json!({"field": "Date", "from": "columns", "to": "values"})).unwrap();
    let p = pt(&s);
    let f = p.filters.iter().find(|f| f.source_col == "Date").unwrap();
    assert_eq!(f.selected, Some(vec!["Jan".to_string()]));
    assert!(f.hidden);
    assert_eq!(p.filter_group(f), PivotDateGroup::Months);
    assert_eq!(slicer_tiles(&s, 1), months_on(&["Jan"]));
    let mut removed = sales();
    removed.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Date"], "values": ["Sales"]})).unwrap();
    removed.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    add_pivot_slicer(&mut removed, 1, "Date", &["PivotTable1"]);
    removed.execute("slicer.toggle", json!({"slicer": 1, "value": "Jan"})).unwrap();
    removed.execute("pivot.removeField", json!({"field": "Date", "area": "columns"})).unwrap();
    let rp = pt(&removed);
    let rf = rp.filters.iter().find(|f| f.source_col == "Date").unwrap();
    assert_eq!(rf.selected, Some(vec!["Jan".to_string()]));
    assert!(rf.hidden);
    assert_eq!(rp.filter_group(rf), PivotDateGroup::Months);
}

#[test]
fn move_axis_to_values_drops_manual_axis_filter() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();
    s.execute("pivot.moveField", json!({"field": "Region", "from": "rows", "to": "values"})).unwrap();
    assert!(pt(&s).filters.iter().all(|f| f.source_col != "Region"));
}
#[test]
fn pivot_slicer_on_grouped_dates_shows_the_groups() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "Date", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "quarters"})).unwrap();
    add_pivot_slicer(&mut s, 1, "Date", &["PivotTable1"]);
    let quarters = |on: [bool; 4]| ["Qtr1", "Qtr2", "Qtr3", "Qtr4"].into_iter().zip(on).map(|(q, o)| (q.to_string(), o)).collect::<Vec<_>>();
    assert_eq!(slicer_tiles(&s, 1), quarters([true; 4]));
    // The PivotTable's filter selects groups, and the tiles show it.
    s.execute("pivot.filter", json!({"field": "Date", "selected": ["Qtr1"]})).unwrap();
    assert_eq!(slicer_tiles(&s, 1), quarters([true, false, false, false]));
    // Clicking a tile filters the PivotTable to that group.
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "Qtr3"})).unwrap();
    assert_eq!(slicer_tiles(&s, 1), quarters([false, false, true, false]));
    assert_eq!(text(&s, "A4"), "Qtr3");
    assert_eq!(val(&s, "B4"), Value::Number(195.0));
    assert_eq!(text(&s, "A5"), "Grand Total");
}

#[test]
fn pivot_slicer_keeps_one_item_selected() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "Region", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    add_pivot_slicer(&mut s, 1, "Region", &["PivotTable1"]);
    for r in ["East", "North", "West"] {
        s.execute("slicer.toggle", json!({"slicer": 1, "value": r, "multi": true})).unwrap();
    }
    // Ctrl-clicking the last selected item leaves it selected, as in Excel.
    assert_eq!(slicer_tiles(&s, 1), vec![("East".into(), false), ("North".into(), false), ("West".into(), true)]);
    let f = pt(&s).filters.into_iter().find(|f| f.source_col == "Region").unwrap();
    assert_eq!(f.selected, Some(vec!["West".to_string()]));
    assert!(find_row(&s, "West").is_some());
}

/// The package `bytes` with part `name` replaced by `edit` of it.
fn edit_part(bytes: &[u8], name: &str, edit: impl Fn(&str) -> String) -> Vec<u8> {
    use std::io::{Read, Write};
    let mut zin = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut zout = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..zin.len() {
        let mut f = zin.by_index(i).unwrap();
        let mut data = Vec::new();
        f.read_to_end(&mut data).unwrap();
        let part = f.name().unwrap().into_owned();
        if part == name {
            data = edit(&String::from_utf8(data).unwrap()).into_bytes();
        }
        zout.start_file(part, zip::write::SimpleFileOptions::default()).unwrap();
        zout.write_all(&data).unwrap();
    }
    zout.finish().unwrap().into_inner()
}
fn save(s: &Session) -> Vec<u8> {
    gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap()
}
/// Opens `bytes` on the PivotTable's sheet and refreshes.
fn reopen_bytes(s: &mut Session, bytes: &[u8]) {
    s.execute("file.open", json!({"name": "x.xlsx", "base64": crate::io::base64_encode(bytes)})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    s.execute("data.refreshAll", json!({})).unwrap();
}
/// A copied sheet's slicers get caches of their own: the original keeps its imported cache name.
#[test]
fn a_copied_slicer_does_not_take_the_original_cache_name() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "Region", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    add_pivot_slicer(&mut s, 1, "Region", &["PivotTable1"]);
    let mut bytes = save(&s);
    for part in ["xl/workbook.xml", "xl/slicerCaches/slicerCache1.xml", "xl/slicers/slicer1.xml"] {
        bytes = edit_part(&bytes, part, |x| x.replace("Slicer_Region", "Slicer_Custom"));
    }
    reopen_bytes(&mut s, &bytes);
    let original = s.doc().unwrap().wb.active_sheet();
    assert_eq!(s.doc().unwrap().wb.sheets[original].slicers[0].imported_cache.name, "Slicer_Custom");
    s.execute("sheet.move", json!({"sheet": original, "to": 0, "copy": true})).unwrap();
    let bytes = save(&s);
    reopen_bytes(&mut s, &bytes);
    let wb = &s.doc().unwrap().wb;
    let at = wb.sheet_index("Sheet2").unwrap();
    assert_eq!(wb.sheets[at].slicers[0].imported_cache.name, "Slicer_Custom");
    assert_eq!(wb.sheets[0].slicers.len(), 1);
    assert_ne!(wb.sheets[0].slicers[0].imported_cache.name, "Slicer_Custom");
}

/// The active sheet's first slicer.
fn first_slicer(s: &Session) -> u32 {
    s.doc().unwrap().wb.active().unwrap().slicers[0].id
}
/// The value next to row label `label` in the PivotTable.
fn sum_of(s: &Session, label: &str) -> Option<Value> {
    let col = pt(s).last_range.unwrap().start.col + 1;
    find_row(s, label).map(|r| val(s, &CellRef::new(r, col).a1()))
}
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
fn months_on(on: &[&str]) -> Vec<(String, bool)> {
    MONTHS.iter().map(|m| (m.to_string(), on.contains(m))).collect()
}

/// Excel's usual dashboard: a slicer on Date grouped by months, and a PivotTable by Region
/// with Date in no area. The grouping belongs to the cache field, so the PivotTable filters
/// by month, the tiles are months, and both survive a save.
#[test]
fn pivot_slicer_on_grouped_date_in_no_area_keeps_the_grouping() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "Region", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Date", "area": "columns"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    add_pivot_slicer(&mut s, 1, "Date", &["PivotTable1"]);
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "Jan"})).unwrap();
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "Feb", "multi": true})).unwrap();
    // Take Date out of the PivotTable's areas in the file, keeping the cache's grouping.
    let bytes = edit_part(&save(&s), "xl/pivotTables/pivotTable1.xml", |x| {
        let (a, b) = (x.find("<colFields").unwrap(), x.find("</colFields>").unwrap() + "</colFields>".len());
        format!("{}{}", &x[..a], &x[b..]).replace(" axis=\"axisCol\"", "")
    });
    reopen_bytes(&mut s, &bytes);
    assert!(pt(&s).columns.is_empty());
    assert_eq!(slicer_tiles(&s, first_slicer(&s)), months_on(&["Jan", "Feb"]));
    assert_eq!(sum_of(&s, "East"), Some(Value::Number(100.0)));
    assert_eq!(sum_of(&s, "West"), Some(Value::Number(50.0)));
    assert_eq!(sum_of(&s, "North"), None);
    assert_eq!(sum_of(&s, "Grand Total"), Some(Value::Number(150.0)));

    // A click filters by month, and the selection survives a save.
    s.execute("slicer.toggle", json!({"slicer": first_slicer(&s), "value": "Mar", "multi": true})).unwrap();
    assert_eq!(sum_of(&s, "East"), Some(Value::Number(220.0)));
    let bytes = save(&s);
    reopen_bytes(&mut s, &bytes);
    assert_eq!(slicer_tiles(&s, first_slicer(&s)), months_on(&["Jan", "Feb", "Mar"]));
    assert_eq!(sum_of(&s, "Grand Total"), Some(Value::Number(270.0)));
    // Selecting everything keeps the months.
    s.execute("slicer.selectAll", json!({"slicer": first_slicer(&s)})).unwrap();
    assert_eq!(slicer_tiles(&s, first_slicer(&s)), months_on(&MONTHS));
    assert_eq!(sum_of(&s, "Grand Total"), Some(Value::Number(TOTAL)));
    let bytes = save(&s);
    reopen_bytes(&mut s, &bytes);
    assert_eq!(slicer_tiles(&s, first_slicer(&s)), months_on(&MONTHS));
}

/// With Date on Rows by quarters then months, the slicer lists the base cache field's months
/// (as Excel's does), a click filters by month, and it's saved the same way in the slicer
/// cache and the PivotTable.
#[test]
fn pivot_slicer_on_multi_level_dates_lists_the_base_level() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({})).unwrap();
    s.execute("pivot.addField", json!({"field": "Date", "area": "rows"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "quarters"})).unwrap();
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        let p = std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().pivots.last_mut().unwrap();
        p.rows.push(gridcraft_model::PivotField {
            source_col: "Date".into(),
            date_group: gridcraft_model::PivotDateGroup::Months,
            ..Default::default()
        });
    }
    s.execute("pivot.refresh", json!({})).unwrap();
    add_pivot_slicer(&mut s, 1, "Date", &["PivotTable1"]);
    assert_eq!(slicer_tiles(&s, 1), months_on(&MONTHS));
    s.execute("slicer.toggle", json!({"slicer": 1, "value": "Mar"})).unwrap();
    assert_eq!(slicer_tiles(&s, 1), months_on(&["Mar"]));
    assert_eq!(sum_of(&s, "Qtr1"), Some(Value::Number(120.0)));
    assert_eq!(sum_of(&s, "Mar"), Some(Value::Number(120.0)));
    assert_eq!(sum_of(&s, "Qtr2"), None);
    assert_eq!(sum_of(&s, "Grand Total"), Some(Value::Number(120.0)));

    // The slicer cache selects the base field's Mar item (after `<1/1/2026` and Jan, Feb).
    let bytes = save(&s);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut cache = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("xl/slicerCaches/slicerCache1.xml").unwrap(), &mut cache).unwrap();
    assert!(cache.contains("<i x=\"3\" s=\"1\"/>") && cache.matches("s=\"1\"").count() == 1, "{cache}");
    reopen_bytes(&mut s, &bytes);
    assert_eq!(slicer_tiles(&s, first_slicer(&s)), months_on(&["Mar"]));
    assert_eq!(sum_of(&s, "Grand Total"), Some(Value::Number(120.0)));
}
#[test]
fn design_subtotals_replace_field_settings() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    // A file's field can override the table default (`defaultSubtotal`).
    edit_pt(&mut s, |p| {
        p.subtotals = false;
        p.rows[0].subtotal = Some(true);
    });
    assert!(find_row(&s, "East Total").is_some());
    // Design › Subtotals › Do Not Show Subtotals applies to every field.
    s.execute("pivot.subtotals", json!({"mode": "none"})).unwrap();
    assert!(pt(&s).rows.iter().all(|f| f.subtotal.is_none()));
    assert_eq!(find_row(&s, "East Total"), None);
    edit_pt(&mut s, |p| p.rows[0].subtotal = Some(false));
    s.execute("pivot.subtotals", json!({"mode": "bottom"})).unwrap();
    assert!(find_row(&s, "East Total").is_some());
}

#[test]
fn numeric_empty_cell_caption_is_a_number() {
    let mut s = sales();
    s.execute("range.setValues", json!({"range": "A14", "values": [["South", "Kiwis", "1/1/2026", 1, 10]]})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    // South has no Apples: the cell shows the caption, a number as Excel stores it.
    edit_pt(&mut s, |p| p.empty_caption = Some("0".into()));
    let south = find_row(&s, "South").unwrap();
    let apples = CellRef::new(south, 1);
    assert_eq!(text(&s, &CellRef::new(south - 3, 1).a1()), "Apples");
    assert_eq!(val(&s, &apples.a1()), Value::Number(0.0));
    edit_pt(&mut s, |p| p.empty_caption = Some("n/a".into()));
    assert_eq!(val(&s, &apples.a1()), Value::text("n/a"));
}

/// Saves the active workbook, applies `patch` to the first PivotTable part and reopens it.
fn reopen_patched(s: &Session, patch: impl Fn(&str) -> String) -> (gridcraft_model::Workbook, Vec<String>) {
    reopen_patched_part(s, "xl/pivotTables/pivotTable1.xml", patch)
}
/// Saves the active workbook, applies `patch` to `part` and reopens it.
fn reopen_patched_part(s: &Session, part: &str, patch: impl Fn(&str) -> String) -> (gridcraft_model::Workbook, Vec<String>) {
    use std::io::{Read, Write};
    let bytes = crate::io::save_bytes(&s.doc().unwrap().wb, "t.xlsx").unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        if name == part {
            b = patch(&String::from_utf8(b).unwrap()).into_bytes();
        }
        out.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(&b).unwrap();
    }
    let bytes = out.finish().unwrap().into_inner();
    crate::io::open_bytes("t.xlsx", &bytes).unwrap()
}

#[test]
fn sort_by_value_in_a_column_keeps_its_scope() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc", "by": "Sum of Sales"})).unwrap();
    // Excel's "sort by the values in the Apples column": the scope also names Product's
    // item 0 (Apples). Apples: East 160, West 170, North 90; totals East 415, West 285.
    let one = "<references count=\"1\"><reference field=\"4294967294\" count=\"1\" selected=\"0\"><x v=\"0\"/></reference>";
    let values_ref = "<reference field=\"4294967294\" count=\"1\" selected=\"0\"><x v=\"0\"/></reference>";
    let two = format!("<references count=\"2\">{values_ref}<reference field=\"1\" count=\"1\" selected=\"0\"><x v=\"0\"/></reference>");
    let (wb, _) = reopen_patched(&s, |x| {
        assert!(x.contains(one), "{x}");
        x.replace(one, &two)
    });
    let si = wb.active_sheet();
    let p = wb.sheet(si).unwrap().pivots.last().unwrap();
    let apples = gridcraft_model::PivotScopeItem { source_col: "Product".into(), item: "Apples".into(), ..Default::default() };
    assert_eq!(p.rows[0].sort_scope, vec![apples]);
    let out = crate::pivot::compute(&wb, p, si).unwrap();
    let labels: Vec<String> = out.grid.iter().filter_map(|r| r.first()).map(|c| c.value.display()).collect();
    let order: Vec<&str> = labels.iter().map(String::as_str).filter(|l| ["East", "West", "North"].contains(l)).collect();
    assert_eq!(order, ["West", "East", "North"]);
    // Saving writes the scope back.
    let again = crate::io::save_bytes(&wb, "t.xlsx").unwrap();
    let (back, _) = crate::io::open_bytes("t.xlsx", &again).unwrap();
    assert_eq!(back.sheet(si).unwrap().pivots.last().unwrap().rows[0].sort_scope, p.rows[0].sort_scope);
    // A scope GridCraft can't represent (two Product items) loads as a sort by label, with
    // a warning, instead of as a sort by the grand total.
    let bad = format!("<references count=\"2\">{values_ref}<reference field=\"1\" count=\"2\" selected=\"0\"><x v=\"0\"/><x v=\"1\"/></reference>");
    let (wb2, warnings) = reopen_patched(&s, |x| x.replace(one, &bad));
    let p2 = wb2.sheet(wb2.active_sheet()).unwrap().pivots.last().unwrap();
    assert_eq!(p2.rows[0].sort_by, None);
    assert!(p2.rows[0].sort_scope.is_empty());
    assert!(warnings.iter().any(|w| w.contains("scope")), "{warnings:?}");
}

/// Saves and reopens a workbook.
fn reopen_wb(wb: &gridcraft_model::Workbook) -> gridcraft_model::Workbook {
    let bytes = crate::io::save_bytes(wb, "t.xlsx").unwrap();
    crate::io::open_bytes("t.xlsx", &bytes).unwrap().0
}
/// The labels in the report's first column, as computed from `wb`, keeping only `keep`.
fn first_col(wb: &gridcraft_model::Workbook, keep: &[&str]) -> Vec<String> {
    let si = wb.active_sheet();
    let p = wb.sheet(si).unwrap().pivots.last().unwrap();
    let out = crate::pivot::compute(wb, p, si).unwrap();
    out.grid.iter().filter_map(|r| r.first()).map(|c| c.value.display()).filter(|l| keep.contains(&l.as_str())).collect()
}
const VALUES_REF: &str = "<reference field=\"4294967294\" count=\"1\" selected=\"0\"><x v=\"0\"/></reference>";
/// The Values-only sort scope the writer emits, as a `<references>` opening.
fn values_only() -> String {
    format!("<references count=\"1\">{VALUES_REF}")
}

#[test]
fn sort_scope_tells_date_levels_of_one_column_apart() {
    use gridcraft_model::{PivotDateGroup, PivotField};
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Date"], "values": ["Sales"]})).unwrap();
    edit_pt(&mut s, |p| {
        let date = p.columns[0].clone();
        p.columns =
            vec![PivotField { date_group: PivotDateGroup::Years, ..date.clone() }, PivotField { date_group: PivotDateGroup::Quarters, ..date }];
    });
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc", "by": "Sum of Sales"})).unwrap();
    // Sort by the values in the 2026 › Qtr2 column: Years is cache field 5 (item 1 = 2026,
    // after "<1/15/2026"), Quarters the Date field 2 (item 2 = Qtr2). Qtr2 holds West 70,
    // East 60, North 30; the totals are East 415, West 285, North 135.
    let refs = format!(
        "<references count=\"3\">{VALUES_REF}<reference field=\"5\" count=\"1\" selected=\"0\"><x v=\"1\"/></reference><reference field=\"2\" count=\"1\" selected=\"0\"><x v=\"2\"/></reference>"
    );
    let (wb, _) = reopen_patched(&s, |x| {
        assert!(x.contains(&values_only()), "{x}");
        x.replace(&values_only(), &refs)
    });
    let regions = ["East", "West", "North"];
    assert_eq!(first_col(&wb, &regions), ["West", "East", "North"]);
    // Saving writes both references back.
    let back = reopen_wb(&wb);
    let scope = |wb: &gridcraft_model::Workbook| wb.sheet(wb.active_sheet()).unwrap().pivots.last().unwrap().rows[0].sort_scope.clone();
    assert_eq!(scope(&back).len(), 2);
    assert_eq!(scope(&back), scope(&wb));
    assert_eq!(first_col(&back, &regions), ["West", "East", "North"]);
}

#[test]
fn custom_subtotal_functions_keep_the_subtotal_rows() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Units"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    // Field Settings › Subtotals › Custom (Sum and Count) on Product, as Excel stores it.
    let (wb, warnings) = reopen_patched(&s, |x| {
        let start = x.match_indices("<pivotField ").nth(1).unwrap().0;
        let end = start + x[start..].find("</pivotField>").unwrap();
        let field = x[start..end]
            .replacen("<pivotField ", "<pivotField defaultSubtotal=\"0\" sumSubtotal=\"1\" countSubtotal=\"1\" ", 1)
            .replace("<item t=\"default\"/>", "<item t=\"sum\"/><item t=\"count\"/>");
        assert!(field.contains("t=\"sum\""), "{field}");
        format!("{}{field}{}", &x[..start], &x[end..])
    });
    let p = wb.sheet(wb.active_sheet()).unwrap().pivots.last().unwrap();
    assert_ne!(p.rows[1].subtotal, Some(false));
    // Shown with the automatic subtotal, with a warning.
    let plain = reopen_wb(&s.doc().unwrap().wb);
    let all = |wb: &gridcraft_model::Workbook| {
        let si = wb.active_sheet();
        let out = crate::pivot::compute(wb, wb.sheet(si).unwrap().pivots.last().unwrap(), si).unwrap();
        out.grid.iter().map(|r| r.iter().map(|c| c.value.display()).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    assert_eq!(all(&wb), all(&plain));
    assert!(warnings.iter().any(|w| w.contains("subtotal")), "{warnings:?}");
}

#[test]
fn custom_subtotals_on_the_first_field_keep_the_table_default() {
    use std::io::Read;
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Units"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    // Custom Sum subtotal on Region (cache field 0, the first axis field), no xpdl extension.
    let (wb, _) = reopen_patched(&s, |x| {
        assert!(!x.contains("pivotTableDefinition16"), "{x}");
        let start = x.find("<pivotField ").unwrap();
        let end = start + x[start..].find("</pivotField>").unwrap();
        let field = x[start..end]
            .replacen("<pivotField ", "<pivotField defaultSubtotal=\"0\" sumSubtotal=\"1\" ", 1)
            .replace("<item t=\"default\"/>", "<item t=\"sum\"/>");
        assert!(field.contains("t=\"sum\""), "{field}");
        format!("{}{field}{}", &x[..start], &x[end..])
    });
    let p = wb.sheet(wb.active_sheet()).unwrap().pivots.last().unwrap();
    assert!(p.subtotals);
    assert_eq!([p.rows[0].subtotal, p.rows[1].subtotal], [None, None]);
    // Saving doesn't add a table default of "off" the file never had.
    let bytes = crate::io::save_bytes(&wb, "t.xlsx").unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    z.by_name("xl/pivotTables/pivotTable1.xml").unwrap().read_to_string(&mut xml).unwrap();
    assert!(!xml.contains("EnabledSubtotalsDefault=\"0\""), "{xml}");
}

#[test]
fn sort_scope_on_a_vanished_item_sorts_as_after_saving() {
    let mut s = sales();
    s.execute("range.setValues", json!({"range": "A14", "values": [["South", "Kiwis", "1/1/2026", 1, 10]]})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc", "by": "Sum of Sales"})).unwrap();
    // Sorted by the values in the Kiwis column (Product item 3)…
    let refs = format!("<references count=\"2\">{VALUES_REF}<reference field=\"1\" count=\"1\" selected=\"0\"><x v=\"3\"/></reference>");
    let (mut wb, _) = reopen_patched(&s, |x| x.replace(&values_only(), &refs));
    assert_eq!(wb.sheet(wb.active_sheet()).unwrap().pivots.last().unwrap().rows[0].sort_scope.len(), 1);
    // …then Kiwis leaves the source: the rows sort by the grand total, before and after saving.
    let src = wb.sheets.iter().position(|sh| sh.name == "Sheet1").unwrap();
    wb.sheet_mut(src).unwrap().set_value(CellRef::parse("B14").unwrap(), Value::text("Apples"));
    let regions = ["East", "West", "North", "South"];
    let total_order = ["East", "West", "North", "South"];
    assert_eq!(first_col(&wb, &regions), total_order);
    assert_eq!(first_col(&reopen_wb(&wb), &regions), total_order);
}

#[test]
fn date_groups_not_sorted_are_in_date_order() {
    let mut s = sales();
    // The first record is in Qtr4.
    s.execute("cell.set", json!({"cell": "C2", "input": "12/1/2026"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "quarters"})).unwrap();
    s.execute("pivot.sort", json!({"field": "Date", "order": "none"})).unwrap();
    let quarters = ["Qtr1", "Qtr2", "Qtr3", "Qtr4"];
    assert_eq!(first_col(&s.doc().unwrap().wb, &quarters), quarters);
    let back = reopen_wb(&s.doc().unwrap().wb);
    assert_eq!(first_col(&back, &quarters), quarters);
    // A reordered list still wins; items it doesn't name follow in date order.
    let mut wb = back;
    let si = wb.active_sheet();
    wb.sheet_mut(si).unwrap().pivots.last_mut().unwrap().rows[0].item_order = vec!["Qtr3".into()];
    assert_eq!(first_col(&wb, &quarters), ["Qtr3", "Qtr1", "Qtr2", "Qtr4"]);
    assert_eq!(first_col(&reopen_wb(&wb), &quarters), ["Qtr3", "Qtr1", "Qtr2", "Qtr4"]);
}

#[test]
fn manual_order_of_time_items_from_an_excel_cache() {
    // Excel caches times as `<d v="1899-12-30T08:00:00"/>`: those items must name the
    // report's 8:00 and 9:30, or a refresh puts the blank ahead of them.
    let mut s = Session::new();
    s.new_workbook();
    for (cell, input) in [("A1", "Shift"), ("B1", "Sales"), ("A2", "8:00"), ("B2", "10"), ("A3", "9:30"), ("B3", "20"), ("B4", "5")] {
        s.execute("cell.set", json!({"cell": cell, "input": input})).unwrap();
    }
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Shift"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.sort", json!({"field": "Shift", "order": "none"})).unwrap();
    // The report's first column: times as minutes, and the blank item.
    let shifts = |wb: &gridcraft_model::Workbook| -> Vec<String> {
        let si = wb.active_sheet();
        let out = crate::pivot::compute(wb, wb.sheet(si).unwrap().pivots.last().unwrap(), si).unwrap();
        out.grid
            .iter()
            .filter_map(|r| match &r.first()?.value {
                Value::Number(n) => Some(format!("{}", (n * 1440.0).round())),
                v if v.display() == "(blank)" => Some(v.display()),
                _ => None,
            })
            .collect()
    };
    let order = ["480", "570", "(blank)"];
    assert_eq!(shifts(&s.doc().unwrap().wb), order);
    let excel_items = "<d v=\"1899-12-30T08:00:00\"/><d v=\"1899-12-30T09:30:00\"/><m/>";
    let (back, _) = reopen_patched_part(&s, "xl/pivotCache/pivotCacheDefinition1.xml", |x| {
        let ours = "<n v=\"0.3333333333333333\"/><n v=\"0.3958333333333333\"/><m/>";
        assert!(x.contains(ours), "{x}");
        x.replace(ours, excel_items)
    });
    assert_eq!(shifts(&back), order);
    // Saving writes that order back.
    assert_eq!(shifts(&reopen_wb(&back)), order);
}

#[test]
fn inserting_or_deleting_lines_moves_the_pivot_with_its_cells() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E13", "destination": "Sheet1!H10", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(pt(&s).last_range.unwrap().a1(), "H10:I14");
    s.execute("home.insertRows", json!({"rows": "16:17"})).unwrap();
    s.execute("home.insertRows", json!({"rows": "6:7"})).unwrap();
    assert_eq!(text(&s, "H12"), "Row Labels");
    let l = s.execute("pivot.list", json!({})).unwrap();
    assert_eq!(l[0]["anchor"], "H12");
    assert_eq!(l[0]["range"], "H12:I16");
    assert_eq!(l[0]["source"], "Sheet1!A1:E15");
    s.execute("home.insertRows", json!({"rows": "1:1"})).unwrap();
    let p = pt(&s);
    assert_eq!(p.source, "Sheet1!A2:E16");
    assert_eq!(p.anchor.a1(), "H13");
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(pt(&s).last_range.unwrap().a1(), "H13:I17");
    assert_eq!(text(&s, "H13"), "Row Labels");
    assert_eq!(val(&s, "I17"), Value::Number(TOTAL));
    s.execute("home.deleteColumns", json!({"cols": "F:F"})).unwrap();
    let p = pt(&s);
    assert_eq!(p.anchor.a1(), "G13");
    assert_eq!(p.last_range.unwrap().a1(), "G13:H17");
    s.execute("home.deleteRows", json!({"rows": "1:1"})).unwrap();
    assert_eq!(pt(&s).source, "Sheet1!A1:E15");
    assert_eq!(pt(&s).anchor.a1(), "G12");
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(text(&s, "G12"), "Row Labels");
    assert_eq!(val(&s, "H16"), Value::Number(TOTAL));
}

#[test]
fn inserting_rows_on_the_source_sheet_moves_another_sheets_pivot_source() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E13", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("home.insertRows", json!({"rows": "1:2"})).unwrap();
    let l = s.execute("pivot.list", json!({})).unwrap();
    assert_eq!(l[0]["source"], "Sheet1!A3:E15");
    assert_eq!(l[0]["anchor"], "A3");
    s.execute("pivot.refresh", json!({"pivot": "PivotTable1"})).unwrap();
}

/// The active sheet's first five columns as shown, down to the first blank row.
fn sheet_rows(s: &mut Session) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for r in 0..30u32 {
        let row: Vec<String> = (0..5)
            .map(|c| s.execute("cell.get", json!({"cell": CellRef::new(r, c).a1()})).unwrap()["text"].as_str().unwrap_or("").to_string())
            .collect();
        if row.iter().all(String::is_empty) {
            break;
        }
        out.push(row);
    }
    out
}

#[test]
fn show_details_lists_a_value_cells_records_on_a_new_sheet() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    // B5 is East × Apples (100 + 60); the active cell is the default.
    s.execute("selection.set", json!({"range": "B5"})).unwrap();
    let r = s.execute("pivot.showDetails", json!({})).unwrap();
    assert_eq!(r["records"], 2);
    let d = s.doc().unwrap();
    assert_eq!(d.wb.sheets.len(), 3);
    assert_eq!(d.wb.active_sheet(), 0, "the new sheet goes before the PivotTable's");
    assert_eq!(d.wb.active().unwrap().name, "Sheet3");
    assert_eq!(
        sheet_rows(&mut s),
        vec![
            vec!["Region", "Product", "Date", "Units", "Sales"],
            vec!["East", "Apples", "1/15/2026", "10", "100"],
            vec!["East", "Apples", "9/9/2026", "6", "60"],
        ]
    );
    // The dates fit their column instead of showing ####.
    let sh = s.doc().unwrap().wb.active().unwrap().clone();
    assert!(sh.col_width(2) > sh.col_width(5), "{} vs {}", sh.col_width(2), sh.col_width(5));
    // One undo step takes the sheet away.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
    assert_eq!(val(&s, "B5"), Value::Number(160.0));
}

#[test]
fn show_details_on_a_total_takes_every_record_it_adds_up() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    let records = |s: &mut Session, cell: &str| {
        let n = s.execute("pivot.showDetails", json!({"cell": cell})).unwrap()["records"].as_u64().unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        n
    };
    assert_eq!(records(&mut s, "E5"), 5, "East's row total");
    assert_eq!(records(&mut s, "C8"), 4, "Pears' column total");
    assert_eq!(records(&mut s, "E8"), 12, "the grand total");
    // A subtotal at the top of its group, in a two-level row axis.
    s.execute("pivot.moveField", json!({"field": "Product", "from": "columns", "to": "rows"})).unwrap();
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(records(&mut s, "B4"), 5);
    assert_eq!(text(&s, "A6"), "Pears");
    assert_eq!(records(&mut s, "B6"), 2);
}

#[test]
fn show_details_leaves_out_the_records_the_report_filters_out() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "values": ["Sales"], "filters": ["Region"]})).unwrap();
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Apples"]})).unwrap();
    let gt = find_row(&s, "Grand Total").unwrap();
    let r = s.execute("pivot.showDetails", json!({"cell": CellRef::new(gt, 1).a1()})).unwrap();
    assert_eq!(r["records"], 2);
    let rows = sheet_rows(&mut s);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().skip(1).all(|row| row[0] == "East" && row[1] == "Apples"), "{rows:?}");
}

#[test]
fn show_details_refuses_a_report_its_source_has_moved_on_from() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    // B5 still shows East × Apples (160), but the first East record is now Central's.
    s.execute("range.setValues", json!({"range": "Sheet1!A2", "values": [["Central"]]})).unwrap();
    assert_eq!(val(&s, "B5"), Value::Number(160.0));
    let e = s.execute("pivot.showDetails", json!({"cell": "B5"})).unwrap_err().to_string();
    assert!(e.contains("out of date"), "{e}");
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
    // After a refresh East × Apples (now B6) has the one record left.
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(text(&s, "A6"), "East");
    assert_eq!(s.execute("pivot.showDetails", json!({"cell": "B6"})).unwrap()["records"], 1);
}

#[test]
fn show_details_refuses_a_report_that_would_now_be_shorter() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    // North goes away: the source now gives one row fewer, so row 8 is no longer the Grand Total.
    s.execute("range.setValues", json!({"range": "Sheet1!A5", "values": [["East"]]})).unwrap();
    s.execute("range.setValues", json!({"range": "Sheet1!A8", "values": [["East"]]})).unwrap();
    s.execute("range.setValues", json!({"range": "Sheet1!A11", "values": [["East"]]})).unwrap();
    assert_eq!(text(&s, "A8"), "Grand Total");
    let e = s.execute("pivot.showDetails", json!({"cell": "E8"})).unwrap_err().to_string();
    assert!(e.contains("out of date"), "{e}");
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
}

#[test]
fn show_details_needs_a_value_cell() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    for cell in ["A3", "B3", "A4", "B4", "A5", "A8", "H20"] {
        assert!(s.execute("pivot.showDetails", json!({"cell": cell})).is_err(), "{cell}");
    }
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
}

#[test]
fn enable_show_details_off_stops_show_details() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    assert_eq!(s.execute("pivot.options", json!({})).unwrap()["enableShowDetails"], true);
    s.execute("pivot.options", json!({"enableShowDetails": false})).unwrap();
    assert!(!pt(&s).enable_show_details);
    assert_eq!(s.execute("pivot.fields", json!({})).unwrap()["enableShowDetails"], false);
    let e = s.execute("pivot.showDetails", json!({"cell": "B5"})).unwrap_err().to_string();
    assert_eq!(e, "Show Details is turned off for this PivotTable.");
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
    // A label still reports that it is not a value cell.
    let e = s.execute("pivot.showDetails", json!({"cell": "A5"})).unwrap_err().to_string();
    assert!(!e.contains("turned off"), "{e}");
    // Setting the same value again adds no undo step.
    let after = s.doc().unwrap().revision;
    s.execute("pivot.options", json!({"enableShowDetails": false})).unwrap();
    assert_eq!(s.doc().unwrap().revision, after);
    assert!(s.execute("pivot.options", json!({"enableShowDetails": "no"})).is_err());
    // One undo turns the option back on.
    s.execute("edit.undo", json!({})).unwrap();
    assert!(pt(&s).enable_show_details);
    assert_eq!(s.execute("pivot.showDetails", json!({"cell": "B5"})).unwrap()["records"], 2);
}

#[test]
fn enable_show_details_off_is_reported_before_an_out_of_date_report() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.options", json!({"enableShowDetails": false})).unwrap();
    // The source changes after the report was written, so the report is out of date.
    s.execute("range.setValues", json!({"range": "Sheet1!A2", "values": [["Central"]]})).unwrap();
    let e = s.execute("pivot.showDetails", json!({"cell": "B5"})).unwrap_err().to_string();
    assert!(e.contains("turned off") && !e.contains("out of date"), "{e}");
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
}

#[test]
fn detail_cells_are_the_cells_show_details_takes() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    for layout in 0..2 {
        if layout == 1 {
            // A two-level row axis, with subtotals at the top of each group.
            s.execute("pivot.moveField", json!({"field": "Product", "from": "columns", "to": "rows"})).unwrap();
        }
        let d = s.doc().unwrap();
        let si = d.wb.active_sheet();
        let pt = &d.wb.active().unwrap().pivots[0];
        let r = pt.last_range.unwrap();
        let cells = crate::pivot::detail_cells(&d.wb, pt, si).unwrap();
        let mut values = 0;
        for row in 0..r.height() {
            for col in 0..r.width() {
                let one = crate::pivot::detail_records(&d.wb, pt, si, row, col).unwrap();
                assert_eq!(cells.contains(&(row, col)), one.is_some(), "layout {layout}, cell ({row}, {col})");
                values += usize::from(one.is_some());
            }
        }
        assert!(values > 4, "layout {layout} has value cells");
    }
    // An out-of-date report answers as Show Details does.
    s.execute("range.setValues", json!({"range": "Sheet1!A2", "values": [["Central"]]})).unwrap();
    let d = s.doc().unwrap();
    let pt = &d.wb.active().unwrap().pivots[0];
    assert!(crate::pivot::detail_cells(&d.wb, pt, d.wb.active_sheet()).unwrap_err().contains("out of date"));
}

/// Measurement, not a check: `perf stat -e instructions:u` of this test with `PIVOT_BENCH_EDITS=0`
/// and `=20` (and `PIVOT_BENCH_REOPEN=0/1`) gives the cost of edits on the report's sheet and of
/// opening a saved workbook, with the setup subtracted. `PIVOT_BENCH_ROWS` is the source size.
#[test]
#[ignore = "measurement only"]
fn bench_edit_on_sheet_with_large_report() {
    let env = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (n, edits) = (env("PIVOT_BENCH_ROWS", 100_000), env("PIVOT_BENCH_EDITS", 0));
    let mut s = Session::new();
    s.new_workbook();
    let mut rows = vec![json!(["Id", "Product", "Sales"])];
    rows.extend((0..n).map(|i| {
        let (id, product) = (format!("id{i:07}"), ["Apples", "Pears", "Plums"][i % 3]);
        json!([id, product, i])
    }));
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Id"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    for i in 0..edits {
        s.execute("cell.set", json!({"cell": "K1", "input": i.to_string()})).unwrap();
    }
    if env("PIVOT_BENCH_REOPEN", 0) == 1 {
        let wb = (*s.doc().unwrap().wb).clone();
        let (back, _) = gridcraft_xlsx::read_xlsx(&gridcraft_xlsx::write_xlsx(&wb).unwrap()).unwrap();
        s.add_document(crate::DocState::new(back, None, "Reopened".into(), crate::Trust::FromFile));
    }
}

#[test]
fn rank_ties_are_dense_and_count_numbers_is_captioned_count_of() {
    // #1448 items 10 and 12: Excel ranks 5, 4, 3, 3, 4 as 1, 2, 3, 3, 2 (GridCraft gave 1, 2, 4,
    // 4, 2), and captions a Count Numbers field "Count of Val".
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Key", "Val"], ["A", 5], ["B", 4], ["C", 3], ["D", 3], ["E", 4]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!$A$1:$B$6", "destination": "Sheet1!D3", "rows": ["Key"], "values": ["Val"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rank"})).unwrap();
    let ranks: Vec<Value> = ["E4", "E5", "E6", "E7", "E8"].iter().map(|a| val(&s, a)).collect();
    assert_eq!(ranks, [1.0, 2.0, 3.0, 3.0, 2.0].map(Value::Number));
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "normal", "func": "countNumbers"})).unwrap();
    assert_eq!(text(&s, "E3"), "Count of Val");
}

#[test]
fn legacy_count_numbers_caption_follows_the_function() {
    // Workbooks saved before Count Numbers was captioned "Count of" carry "Count Numbers of Val";
    // that is still an automatic caption, so it follows a new function. A custom name stays.
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Key", "Val"], ["A", 5], ["B", 4]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!$A$1:$B$3", "destination": "Sheet1!D3", "rows": ["Key"], "values": ["Val"]})).unwrap();
    for (legacy, after) in [("Count Numbers of Val", "Sum of Val"), ("Count Numbers of Val2", "Sum of Val"), ("Numbers counted", "Numbers counted")] {
        s.execute("pivot.valueSettings", json!({"index": 0, "func": "countNumbers", "name": legacy})).unwrap();
        assert_eq!(text(&s, "E3"), legacy);
        s.execute("pivot.valueSettings", json!({"index": 0, "func": "sum"})).unwrap();
        assert_eq!(text(&s, "E3"), after, "{legacy}");
    }
}

#[test]
fn changing_pivot_style_clears_imported_custom_style() {
    use gridcraft_model::{PivotCustomStyle, PivotStyleElement};

    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Region", "Sales"], ["North", 10], ["South", 20]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!$A$1:$B$3", "destination": "Sheet1!D3", "rows": ["Region"], "values": ["Sales"]}))
        .unwrap();

    {
        let sh = std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb).sheet_mut(0).unwrap();
        let pt = &mut sh.pivots[0];
        pt.style = "ImportedCustom1".into();
        pt.custom_style = PivotCustomStyle(Some(std::sync::Arc::new(vec![PivotStyleElement {
            kind: "headerRow".into(),
            size: 1,
            style: gridcraft_model::Style::default(),
        }])));
    }
    assert!(!s.doc().unwrap().wb.sheet(0).unwrap().pivots[0].custom_style.is_none());

    // Re-sending the current custom style name must keep custom_style intact.
    s.execute("pivot.style", json!({"style": "ImportedCustom1"})).unwrap();
    let pt_same = &s.doc().unwrap().wb.sheet(0).unwrap().pivots[0];
    assert_eq!(pt_same.style, "ImportedCustom1");
    assert!(!pt_same.custom_style.is_none(), "re-sending the current custom style name must preserve custom_style");

    // Switching to a different style name must clear imported custom_style.
    s.execute("pivot.style", json!({"style": "PivotStyleMedium9"})).unwrap();
    let pt = &s.doc().unwrap().wb.sheet(0).unwrap().pivots[0];
    assert_eq!(pt.style, "PivotStyleMedium9");
    assert!(pt.custom_style.is_none(), "switching pivot style must clear imported custom_style");
}

#[test]
fn distinct_count_counts_each_different_value_once_per_cell_and_in_the_totals() {
    // #3336: Alice, Bob, Alice, Charlie is 3 distinct customers, where Count says 4. Case does not
    // make a name different, and an empty cell is not a value.
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([
        ["Region", "Customer"],
        ["East", "Alice"],
        ["East", "Bob"],
        ["East", "alice"],
        ["East", null],
        ["West", "Alice"],
        ["West", "Charlie"]
    ]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    let make = json!({"source": "Sheet1!$A$1:$B$7", "destination": "Sheet1!D3", "rows": ["Region"], "values": ["Customer"]});
    s.execute("insert.pivotTable", make).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "count"})).unwrap();
    let counts: Vec<Value> = ["E4", "E5", "E6"].iter().map(|a| val(&s, a)).collect();
    assert_eq!(counts, [3.0, 2.0, 5.0].map(Value::Number), "Count counts every non-empty cell");
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "distinctCount"})).unwrap();
    assert_eq!(text(&s, "E3"), "Distinct Count of Customer");
    let distinct: Vec<Value> = ["E4", "E5", "E6"].iter().map(|a| val(&s, a)).collect();
    assert_eq!(distinct, [2.0, 2.0, 3.0].map(Value::Number), "East has Alice and Bob, West Alice and Charlie, 3 in all");
}

#[test]
fn distinct_count_survives_an_xlsx_round_trip_and_a_refresh() {
    // #3385: saving wrote Distinct Count as Count, so Alice, Bob, Alice became 3 after reopening
    // and refreshing. The sheet keeps the computed distinct counts for other readers too.
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Region", "Customer"], ["East", "Alice"], ["East", "Bob"], ["East", "alice"], ["West", "Alice"], ["West", "Charlie"]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    let make = json!({"source": "Sheet1!$A$1:$B$6", "destination": "Sheet1!D3", "rows": ["Region"], "values": ["Customer"]});
    s.execute("insert.pivotTable", make).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "distinctCount"})).unwrap();
    let cells = ["E4", "E5", "E6"];
    let expected = [2.0, 2.0, 3.0].map(Value::Number);
    assert_eq!(cells.map(|a| val(&s, a)), expected);
    let bytes = crate::io::save_bytes(&s.doc().unwrap().wb, "book.xlsx").unwrap();

    // The written sheet holds the distinct counts, and the cache doesn't ask for a refresh on open.
    let (written, _) = gridcraft_xlsx::read_xlsx(&bytes).unwrap();
    let sheet = written.sheet(0).unwrap();
    assert_eq!(cells.map(|a| sheet.value(CellRef::parse(a).unwrap())), expected);
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
    let mut cache = String::new();
    std::io::Read::read_to_string(&mut z.by_name("xl/pivotCache/pivotCacheDefinition1.xml").unwrap(), &mut cache).unwrap();
    assert!(!cache.contains("refreshOnLoad"), "{cache}");

    let mut back = Session::new();
    back.execute("file.open", json!({"name": "book.xlsx", "base64": crate::io::base64_encode(&bytes)})).unwrap();
    assert_eq!(pt(&back).values[0].func, gridcraft_model::PivotFunc::DistinctCount);
    back.execute("pivot.refresh", json!({"pivot": "PivotTable1"})).unwrap();
    assert_eq!(text(&back, "E3"), "Distinct Count of Customer");
    assert_eq!(cells.map(|a| val(&back, a)), expected, "a refresh after reopening still counts distinct customers");
}

#[test]
fn saving_a_distinct_count_pivot_as_xlsx_says_only_gridcraft_reads_it() {
    // #3385: the file stores a plain Count; Excel's Refresh turns it into a count, so the user is told.
    let notices =
        |s: &mut Session| s.take_ui_requests().iter().filter(|r| matches!(r, crate::UiRequest::Message(m) if m.contains("Distinct Count"))).count();
    let dir = std::env::temp_dir().join(format!("gridcraft-distinct-notice-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Region", "Customer"], ["East", "Alice"], ["East", "Bob"], ["West", "Alice"]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    let make = json!({"source": "Sheet1!$A$1:$B$4", "destination": "Sheet1!D3", "rows": ["Region"], "values": ["Customer"]});
    s.execute("insert.pivotTable", make).unwrap();
    s.take_ui_requests();

    s.execute("file.saveAs", json!({"path": dir.join("plain.xlsx")})).unwrap();
    assert_eq!(notices(&mut s), 0, "a plain Count is saved as it is");

    s.execute("pivot.valueSettings", json!({"index": 0, "func": "distinctCount"})).unwrap();
    s.execute("file.saveBytes", json!({"format": "csv"})).unwrap();
    s.execute("file.saveAs", json!({"path": dir.join("book.csv")})).unwrap();
    assert_eq!(notices(&mut s), 0, "only an .xlsx file stores the marker");
    s.execute("file.saveAs", json!({"path": dir.join("book.xlsx")})).unwrap();
    assert_eq!(notices(&mut s), 1);
    s.execute("file.save", json!({})).unwrap();
    assert_eq!(notices(&mut s), 0, "saving the same file again does not repeat it");
    // The path is known now, but a Distinct Count added later was never disclosed.
    s.execute("insert.pivotTable", json!({"source": "Sheet1!$A$1:$B$4", "destination": "Sheet1!H3", "rows": ["Region"], "values": ["Customer"]}))
        .unwrap();
    s.execute("file.save", json!({})).unwrap();
    assert_eq!(notices(&mut s), 0, "a plain Count adds nothing to disclose");
    s.execute("pivot.valueSettings", json!({"index": 0, "func": "distinctCount"})).unwrap();
    s.execute("file.save", json!({})).unwrap();
    assert_eq!(notices(&mut s), 1, "a new Distinct Count field is disclosed on an ordinary Save to the same path");
    s.execute("file.save", json!({})).unwrap();
    assert_eq!(notices(&mut s), 0, "and only once");
    s.execute("file.saveBytes", json!({"format": "xlsx"})).unwrap();
    assert_eq!(notices(&mut s), 1, "a download is an export too");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A defined name with a table's name doesn't stop a PivotTable's table source following a rename
/// of the table: a bare source binds to the table first.
#[test]
fn a_table_rename_moves_a_pivot_source_a_defined_name_shadows() {
    let mut s = sales();
    s.execute("insert.table", json!({"range": "A1:E13"})).unwrap();
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    s.execute("table.summarizePivot", json!({"rows": ["Product"], "values": ["Units"]})).unwrap();
    assert_eq!(pt(&s).source, "Table1");
    crate::tests::seed_name(&mut s, "Table1", None, "Sheet1!$A$1:$B$3");
    s.execute("table.rename", json!({"table": "Table1", "name": "Data"})).unwrap();
    assert_eq!(pt(&s).source, "Data");
    s.execute("pivot.refresh", json!({})).unwrap();
    let gt = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt, 1).a1()), Value::Number(72.0));
}

/// A PivotTable source that is a table's name reads the table before a defined name of that name,
/// so renaming the defined name leaves it on the table; a source that is the defined name's own
/// follows the rename.
#[test]
fn renaming_a_defined_name_leaves_a_table_source_on_its_table() {
    let mut s = sales();
    s.execute("insert.table", json!({"range": "A1:E13", "name": "Data"})).unwrap();
    crate::tests::seed_name(&mut s, "Data", None, "Sheet1!$A$1:$E$3");
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    s.execute("table.summarizePivot", json!({"rows": ["Product"], "values": ["Units"]})).unwrap();
    assert_eq!(pt(&s).source, "Data");
    s.execute("formulas.defineName", json!({"name": "Choices", "oldName": "Data", "refersTo": "=Sheet1!$A$1:$E$3"})).unwrap();
    assert_eq!(pt(&s).source, "Data");
    s.execute("pivot.refresh", json!({})).unwrap();
    let gt = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(gt, 1).a1()), Value::Number(72.0));
}

#[test]
fn getpivotdata_renamed_axis_field_works_with_source_and_caption_before_and_after_refresh() {
    use std::io::Read;

    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    edit_pt(&mut s, |p| p.rows[0].caption = Some("Area".into()));
    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();

    // Patch OOXML `<rowItems>`/`<colItems>` into pivotTable1.xml as Excel writes them,
    // keeping `<pivotField name="Area">` on cache field `"Region"`.
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&raw)).unwrap();
    let mut parts: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        parts.insert(f.name().unwrap().into_owned(), b);
    }
    let pt_xml = String::from_utf8(parts["xl/pivotTables/pivotTable1.xml"].clone()).unwrap();
    assert!(pt_xml.contains(r#"name="Area""#), "pivotField caption written: {pt_xml}");
    let injected = r#"<rowItems count="4"><i><x v="0"/></i><i><x v="1"/></i><i><x v="2"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i><x/></i></colItems>"#;
    let patched_pt = pt_xml.replace("<dataFields", &format!("{injected}<dataFields"));
    parts.insert("xl/pivotTables/pivotTable1.xml".into(), patched_pt.into_bytes());
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in &parts {
            zw.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
        }
        zw.finish().unwrap();
    }

    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "x.xlsx", "base64": crate::io::base64_encode(buf.get_ref())})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    let eval_gp = |s: &mut Session, cell: &str, f: &str| {
        s.execute("cell.set", json!({"cell": cell, "input": f})).unwrap();
        val(s, cell)
    };
    // Freshly opened from XML (before refresh): BOTH source name ("Region") and caption ("Area") work.
    assert!(pt(&reopened).data_index.cells().is_some(), "OOXML data_index populated on open");
    assert_eq!(eval_gp(&mut reopened, "G1", r#"=GETPIVOTDATA("Sales",$A$3,"Region","East")"#), Value::Number(415.0));
    assert_eq!(eval_gp(&mut reopened, "G2", r#"=GETPIVOTDATA("Sales",$A$3,"Area","East")"#), Value::Number(415.0));
    // After pivot.refresh: BOTH continue to work identically.
    reopened.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(eval_gp(&mut reopened, "G3", r#"=GETPIVOTDATA("Sales",$A$3,"Region","East")"#), Value::Number(415.0));
    assert_eq!(eval_gp(&mut reopened, "G4", r#"=GETPIVOTDATA("Sales",$A$3,"Area","East")"#), Value::Number(415.0));
}

#[test]
fn getpivotdata_renamed_item_and_numeric_date_parity_before_and_after_refresh() {
    use std::io::Read;

    type ZipParts = std::collections::HashMap<String, Vec<u8>>;
    let repack = |raw: &[u8], patch: &dyn Fn(&mut ZipParts)| -> Vec<u8> {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(raw)).unwrap();
        let mut parts: ZipParts = ZipParts::new();
        for i in 0..z.len() {
            let mut f = z.by_index(i).unwrap();
            let mut b = Vec::new();
            f.read_to_end(&mut b).unwrap();
            parts.insert(f.name().unwrap().into_owned(), b);
        }
        patch(&mut parts);
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            for (name, data) in &parts {
                zw.start_file(name, opts).unwrap();
                std::io::Write::write_all(&mut zw, data).unwrap();
            }
            zw.finish().unwrap();
        }
        buf.into_inner()
    };
    let eval_gp = |s: &mut Session, cell: &str, f: &str| {
        s.execute("cell.set", json!({"cell": cell, "input": f})).unwrap();
        val(s, cell)
    };

    // 1. Renamed item `<item n="Eastern" x="0"/>`: `"East"` must work identically before and after `pivot.refresh`.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    edit_pt(&mut s, |p| p.rows[0].item_captions = vec![("East".into(), "Eastern".into())]);
    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();
    let patched = repack(&raw, &|parts| {
        let pt_xml = String::from_utf8(parts["xl/pivotTables/pivotTable1.xml"].clone()).unwrap();
        assert!(pt_xml.contains(r#"n="Eastern""#), "item caption written: {pt_xml}");
        let injected = r#"<rowItems count="4"><i><x v="0"/></i><i><x v="1"/></i><i><x v="2"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i><x/></i></colItems>"#;
        parts.insert("xl/pivotTables/pivotTable1.xml".into(), pt_xml.replace("<dataFields", &format!("{injected}<dataFields")).into_bytes());
    });
    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "x.xlsx", "base64": crate::io::base64_encode(&patched)})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert!(pt(&reopened).data_index.cells().is_some(), "OOXML data_index populated on open");
    assert_eq!(eval_gp(&mut reopened, "G1", r#"=GETPIVOTDATA("Sales",$A$3,"Region","East")"#), Value::Number(415.0));
    assert_eq!(eval_gp(&mut reopened, "G2", r#"=GETPIVOTDATA("Sales",$A$3,"Region","Eastern")"#), Value::Error(CellError::Ref));
    reopened.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(eval_gp(&mut reopened, "G3", r#"=GETPIVOTDATA("Sales",$A$3,"Region","East")"#), Value::Number(415.0));
    assert_eq!(eval_gp(&mut reopened, "G4", r#"=GETPIVOTDATA("Sales",$A$3,"Region","Eastern")"#), Value::Error(CellError::Ref));

    // 2. Formatted numeric and date items: numeric serial and raw numeric text match identically before and after refresh.
    let s = two_column_pivot(["Day", "Sales"], json!([[45000, 10], [45001, 25]]), Some("m/d/yyyy"));
    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();
    let patched = repack(&raw, &|parts| {
        let pt_xml = String::from_utf8(parts["xl/pivotTables/pivotTable1.xml"].clone()).unwrap();
        let injected =
            r#"<rowItems count="3"><i><x v="0"/></i><i><x v="1"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i><x/></i></colItems>"#;
        parts.insert("xl/pivotTables/pivotTable1.xml".into(), pt_xml.replace("<dataFields", &format!("{injected}<dataFields")).into_bytes());
    });
    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "d.xlsx", "base64": crate::io::base64_encode(&patched)})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert!(pt(&reopened).data_index.cells().is_some());
    assert_eq!(eval_gp(&mut reopened, "G1", r#"=GETPIVOTDATA("Sales",$A$3,"Day",45000)"#), Value::Number(10.0));
    assert_eq!(eval_gp(&mut reopened, "G2", r#"=GETPIVOTDATA("Sales",$A$3,"Day","45000")"#), Value::Number(10.0));
    reopened.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(eval_gp(&mut reopened, "G3", r#"=GETPIVOTDATA("Sales",$A$3,"Day",45000)"#), Value::Number(10.0));
    assert_eq!(eval_gp(&mut reopened, "G4", r#"=GETPIVOTDATA("Sales",$A$3,"Day","45000")"#), Value::Number(10.0));
}

#[test]
fn getpivotdata_range_pr_group_without_grand_total_returns_ref() {
    use std::io::Read;

    let mut s = two_column_pivot(["Amount", "Sales"], json!([[5, 100], [15, 250]]), None);
    edit_pt(&mut s, |p| {
        p.grand_totals_rows = false;
        p.grand_totals_cols = false;
    });
    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&raw)).unwrap();
    let mut parts: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        parts.insert(f.name().unwrap().into_owned(), b);
    }
    let cache_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotCacheDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" refreshOnLoad="0" recordCount="2">
  <cacheSource type="worksheet"><worksheetSource ref="A1:B3" sheet="Sheet1"/></cacheSource>
  <cacheFields count="2">
    <cacheField name="Amount" numFmtId="0">
      <sharedItems containsNumber="1" count="2"><n v="5"/><n v="15"/></sharedItems>
      <fieldGroup base="0">
        <rangePr startNum="0" endNum="20" groupInterval="10"/>
        <groupItems count="2"><s v="0-10"/><s v="10-20"/></groupItems>
      </fieldGroup>
    </cacheField>
    <cacheField name="Sales" numFmtId="0"><sharedItems containsNumber="1" count="0"/></cacheField>
  </cacheFields>
</pivotCacheDefinition>"#;
    let pt_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotTableDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" name="PivotTable1" cacheId="1" colGrandTotals="0" rowGrandTotals="0" dataCaption="Values">
  <location ref="A3:B5" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="0" colPageCount="0"/>
  <pivotFields count="2">
    <pivotField axis="axisRow" showAll="0"><items count="2"><item x="0"/><item x="1"/></items></pivotField>
    <pivotField dataField="1" showAll="0"/>
  </pivotFields>
  <rowFields count="1"><field x="0"/></rowFields>
  <rowItems count="2"><i><x v="0"/></i><i><x v="1"/></i></rowItems>
  <colItems count="1"><i><x/></i></colItems>
  <dataFields count="1"><dataField name="Sum of Sales" fld="1"/></dataFields>
</pivotTableDefinition>"#;
    parts.insert("xl/pivotCache/pivotCacheDefinition1.xml".into(), cache_xml.as_bytes().to_vec());
    parts.insert("xl/pivotTables/pivotTable1.xml".into(), pt_xml.as_bytes().to_vec());
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in &parts {
            zw.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
        }
        zw.finish().unwrap();
    }
    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "r.xlsx", "base64": crate::io::base64_encode(buf.get_ref())})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert!(pt(&reopened).data_index.cells().is_some());
    reopened.execute("cell.set", json!({"cell": "G1", "input": r#"=GETPIVOTDATA("Sum of Sales",$A$3)"#})).unwrap();
    reopened.execute("cell.set", json!({"cell": "G2", "input": r#"=GETPIVOTDATA("Sum of Sales",$A$3,"Amount","0-10")"#})).unwrap();
    assert_eq!(val(&reopened, "G1"), Value::Error(CellError::Ref), "grand totals off must return #REF!, not first bucket");
    assert_eq!(val(&reopened, "G2"), Value::Number(100.0));
}

#[test]
fn getpivotdata_displayed_date_and_number_labels_before_and_after_refresh() {
    use std::io::Read;

    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Day", "Amount", "Rate", "Sales"],
                [45000, 1000, 0.05, 120],
                [45001, 2500, 0.12, 340]
            ]
        }),
    )
    .unwrap();
    s.execute("home.numberFormat", json!({"range": "A2:A3", "code": "m/d/yyyy"})).unwrap();
    s.execute("home.numberFormat", json!({"range": "B2:B3", "code": "#,##0"})).unwrap();
    s.execute("home.numberFormat", json!({"range": "C2:C3", "code": "0%"})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Day", "Amount", "Rate"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    s.execute("pivot.subtotals", json!({"mode": "none"})).unwrap();

    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&raw)).unwrap();
    let mut parts: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        parts.insert(f.name().unwrap().into_owned(), b);
    }

    // Patch Excel-authored `pivotCacheDefinition1.xml` (with `numFmtId="14"` / `"3"` / `"9"`
    // and `<d v="2023-03-15T00:00:00"/>` / `<n v="1000"/>` / `<n v="0.05"/>`) and `<rowItems>`/`<colItems>`.
    let cache_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotCacheDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" refreshOnLoad="0" recordCount="2">
  <cacheSource type="worksheet"><worksheetSource ref="A1:D3" sheet="Sheet1"/></cacheSource>
  <cacheFields count="4">
    <cacheField name="Day" numFmtId="14"><sharedItems containsDate="1" count="2"><d v="2023-03-15T00:00:00"/><d v="2023-03-16T00:00:00"/></sharedItems></cacheField>
    <cacheField name="Amount" numFmtId="3"><sharedItems containsNumber="1" count="2"><n v="1000"/><n v="2500"/></sharedItems></cacheField>
    <cacheField name="Rate" numFmtId="9"><sharedItems containsNumber="1" count="2"><n v="0.05"/><n v="0.12"/></sharedItems></cacheField>
    <cacheField name="Sales" numFmtId="0"><sharedItems containsNumber="1" count="0"/></cacheField>
  </cacheFields>
</pivotCacheDefinition>"#;
    parts.insert("xl/pivotCache/pivotCacheDefinition1.xml".into(), cache_xml.as_bytes().to_vec());

    let pt_xml = String::from_utf8(parts["xl/pivotTables/pivotTable1.xml"].clone()).unwrap();
    let injected = r#"<rowItems count="3"><i><x v="0"/><x v="0"/><x v="0"/></i><i><x v="1"/><x v="1"/><x v="1"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i><x/></i></colItems>"#;
    parts.insert("xl/pivotTables/pivotTable1.xml".into(), pt_xml.replace("<dataFields", &format!("{injected}<dataFields")).into_bytes());

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in &parts {
            zw.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
        }
        zw.finish().unwrap();
    }

    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "fmt.xlsx", "base64": crate::io::base64_encode(buf.get_ref())})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert!(pt(&reopened).data_index.cells().is_some(), "OOXML data_index populated on open");

    let check_all = |s: &mut Session, col: &str| {
        let formulas = [
            r#"=GETPIVOTDATA("Sales",$A$3,"Day","3/15/2023","Amount","1,000","Rate","5%")"#,
            r#"=GETPIVOTDATA("Sales",$A$3,"Day",DATE(2023,3,15),"Amount",1000,"Rate",0.05)"#,
            r#"=GETPIVOTDATA("Sales",$A$3,"Day","3/15/2023","Amount",1000,"Rate","5%")"#,
            r#"=GETPIVOTDATA("Sales",$A$3,"Day",45000,"Amount","1,000","Rate",0.05)"#,
        ];
        for (i, f) in formulas.iter().enumerate() {
            let cell = format!("{col}{}", i + 1);
            s.execute("cell.set", json!({"cell": cell, "input": f})).unwrap();
            assert_eq!(val(s, &cell), Value::Number(120.0), "{f}");
        }
        let cell2 = format!("{col}5");
        s.execute("cell.set", json!({"cell": cell2, "input": r#"=GETPIVOTDATA("Sales",$A$3,"Day","3/16/2023","Amount","2,500","Rate","12%")"#}))
            .unwrap();
        assert_eq!(val(s, &cell2), Value::Number(340.0));
    };

    // Before pivot.refresh (OOXML index): displayed labels AND numeric/DATE serials all hit.
    check_all(&mut reopened, "G");
    // After pivot.refresh (engine index): identical hits.
    reopened.execute("pivot.refresh", json!({})).unwrap();
    check_all(&mut reopened, "H");
}

#[test]
fn getpivotdata_hostile_overlong_numfmt_falls_back_to_general_without_hanging() {
    use std::io::Read;

    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Amount", "Sales"],
                [1000, 120],
                [1001, 340]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Amount"], "values": ["Sales"]})).unwrap();

    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&raw)).unwrap();
    let mut parts: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        parts.insert(f.name().unwrap().into_owned(), b);
    }

    // Custom `<numFmt formatCode>` >100 KiB (well beyond `4 * MAX_FORMAT_CODE_CHARS`):
    // `read_plain` uses `display::parsed(code)` so every item falls back to General in O(1).
    let huge_code = "#,##0;".repeat(20_000);
    assert!(huge_code.len() > 4 * gridcraft_numfmt::MAX_FORMAT_CODE_CHARS);
    let styles_xml = String::from_utf8(parts["xl/styles.xml"].clone()).unwrap();
    let numfmt_el = format!(r#"<numFmt numFmtId="164" formatCode="{huge_code}"/>"#);
    let patched_styles = if styles_xml.contains("<numFmts") {
        styles_xml.replacen("</numFmts>", &format!("{numfmt_el}</numFmts>"), 1)
    } else {
        styles_xml.replacen("<fonts", &format!(r#"<numFmts count="1">{numfmt_el}</numFmts><fonts"#), 1)
    };
    parts.insert("xl/styles.xml".into(), patched_styles.into_bytes());

    let n_items = 500usize;
    let shared_nums: String = (0..n_items).map(|i| format!(r#"<n v="{}"/>"#, 1000 + i)).collect();
    let cache_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotCacheDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" refreshOnLoad="0" recordCount="{n_items}">
  <cacheSource type="worksheet"><worksheetSource ref="A1:B3" sheet="Sheet1"/></cacheSource>
  <cacheFields count="2">
    <cacheField name="Amount" numFmtId="164"><sharedItems containsNumber="1" count="{n_items}">{shared_nums}</sharedItems></cacheField>
    <cacheField name="Sales" numFmtId="0"><sharedItems containsNumber="1" count="0"/></cacheField>
  </cacheFields>
</pivotCacheDefinition>"#
    );
    let pf_items: String = (0..n_items).map(|i| format!(r#"<item x="{i}"/>"#)).collect();
    let row_items: String = (0..n_items).map(|i| format!(r#"<i><x v="{i}"/></i>"#)).collect();
    let pt_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotTableDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" name="PivotTable1" cacheId="1" colGrandTotals="0" rowGrandTotals="0" dataCaption="Values">
  <location ref="A3:B{}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1" rowPageCount="0" colPageCount="0"/>
  <pivotFields count="2">
    <pivotField axis="axisRow" numFmtId="164" showAll="0"><items count="{n_items}">{pf_items}</items></pivotField>
    <pivotField dataField="1" showAll="0"/>
  </pivotFields>
  <rowFields count="1"><field x="0"/></rowFields>
  <rowItems count="{n_items}">{row_items}</rowItems>
  <colItems count="1"><i><x/></i></colItems>
  <dataFields count="1"><dataField name="Sum of Sales" fld="1"/></dataFields>
</pivotTableDefinition>"#,
        3 + n_items
    );
    parts.insert("xl/pivotCache/pivotCacheDefinition1.xml".into(), cache_xml.into_bytes());
    parts.insert("xl/pivotTables/pivotTable1.xml".into(), pt_xml.into_bytes());

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in &parts {
            zw.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
        }
        zw.finish().unwrap();
    }

    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "huge-numfmt.xlsx", "base64": crate::io::base64_encode(buf.get_ref())})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    let index = &pt(&reopened).data_index;
    assert!(index.cells().is_some(), "OOXML data_index populated");
    let first = index.find("Sales", &[("Amount", "1000", false)]).expect("General-formatted label 1000 indexed");
    assert_eq!(first.items[0].value, Value::Number(1000.0));
    let last = index.find("Sales", &[("Amount", "1499", false)]).expect("General-formatted label 1499 indexed");
    assert_eq!(last.items[0].value, Value::Number(1499.0));
    assert!(index.find("Sales", &[("Amount", "1,000", false)]).is_none(), "overlong formatCode fell back to General, not #,##0");
}

#[test]
fn getpivotdata_ooxml_missing_and_literal_blank_before_and_after_refresh() {
    use std::io::Read;

    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Group", "Sales"],
                ["(blank)", 100],
                [null, 7],
                ["Alpha", 42]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Group"], "values": ["Sales"]})).unwrap();

    let raw = gridcraft_xlsx::write_xlsx(&s.doc().unwrap().wb).unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(&raw)).unwrap();
    let mut parts: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        parts.insert(f.name().unwrap().into_owned(), b);
    }

    // Patch Excel-authored `pivotCacheDefinition1.xml` with literal `<s v="(blank)"/>`, `<m/>`
    // (missing/empty), and `<s v="Alpha"/>`, plus matching `<rowItems>`/`<colItems>` so the
    // literal `"(blank)"` item precedes the genuinely empty `<m/>` item in the stored layout.
    let cache_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pivotCacheDefinition xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" refreshOnLoad="0" recordCount="3">
  <cacheSource type="worksheet"><worksheetSource ref="A1:B4" sheet="Sheet1"/></cacheSource>
  <cacheFields count="2">
    <cacheField name="Group" numFmtId="0"><sharedItems containsBlank="1" count="3"><s v="(blank)"/><s v="Alpha"/><m/></sharedItems></cacheField>
    <cacheField name="Sales" numFmtId="0"><sharedItems containsNumber="1" count="0"/></cacheField>
  </cacheFields>
</pivotCacheDefinition>"#;
    parts.insert("xl/pivotCache/pivotCacheDefinition1.xml".into(), cache_xml.as_bytes().to_vec());

    let pt_xml = String::from_utf8(parts["xl/pivotTables/pivotTable1.xml"].clone()).unwrap();
    let injected = r#"<rowItems count="4"><i><x v="0"/></i><i><x v="1"/></i><i><x v="2"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i><x/></i></colItems>"#;
    parts.insert("xl/pivotTables/pivotTable1.xml".into(), pt_xml.replace("<dataFields", &format!("{injected}<dataFields")).into_bytes());

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in &parts {
            zw.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
        }
        zw.finish().unwrap();
    }

    let mut reopened = Session::new();
    reopened.execute("file.open", json!({"name": "blank-items.xlsx", "base64": crate::io::base64_encode(buf.get_ref())})).unwrap();
    reopened.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    assert!(pt(&reopened).data_index.cells().is_some(), "OOXML data_index populated on open");

    let check_all = |s: &mut Session, col: &str| {
        let cases = [
            (r#"=GETPIVOTDATA("Sales",$A$3,"Group","")"#, 7.0),
            (r#"=GETPIVOTDATA("Sales",$A$3,"Group",)"#, 7.0),
            (r#"=GETPIVOTDATA("Sales",$A$3,"Group",Z1)"#, 7.0),
            (r#"=GETPIVOTDATA("Sales",$A$3,"Group","(blank)")"#, 100.0),
            (r#"=GETPIVOTDATA("Sales",$A$3,"Group","Alpha")"#, 42.0),
        ];
        for (i, (f, expected)) in cases.iter().enumerate() {
            let cell = format!("{col}{}", i + 1);
            s.execute("cell.set", json!({"cell": cell, "input": f})).unwrap();
            assert_eq!(val(s, &cell), Value::Number(*expected), "{f}");
        }
    };

    // Before pivot.refresh (OOXML index): `<m/>` blank queries hit 7, literal `"(blank)"` hits 100.
    check_all(&mut reopened, "G");
    // After pivot.refresh (engine index): identical separation.
    reopened.execute("pivot.refresh", json!({})).unwrap();
    check_all(&mut reopened, "H");
}

// ---------------------------------------------------------------- GEOAPP-1898 (M4, M8, M9, M10, M11)

#[test]
fn recommended_charts_on_pivot_range_creates_linked_pivot_chart() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    let report_range = pt(&s).last_range.unwrap().a1();
    // Passing the PivotTable's report range explicitly to recommendedCharts still creates a linked PivotChart
    // without plotting Subtotals or Grand Total as data points.
    s.execute("insert.recommendedCharts", json!({"range": report_range})).unwrap();
    let ch = pivot_chart(&s);
    assert_eq!(ch.pivot.as_deref(), Some("Sheet2!PivotTable1"));
    let wb = &s.doc().unwrap().wb;
    let data = gridcraft_chart::resolve(wb, wb.active_sheet(), &ch);
    assert!(!data.categories.iter().any(|c| c.contains("Total")), "categories must exclude totals: {:?}", data.categories);
}

#[test]
fn pivot_chart_collapsed_parents_in_outline_and_tabular_emit_non_blank_categories() {
    for layout in ["outline", "tabular"] {
        let mut s = sales();
        s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
        s.execute("pivot.layout", json!({"layout": layout})).unwrap();
        s.execute("pivot.collapse", json!({"field": "Region", "items": ["East"], "collapse": true})).unwrap();
        s.execute("insert.pivotChart", json!({})).unwrap();
        let ch = pivot_chart(&s);
        let wb = &s.doc().unwrap().wb;
        let data = gridcraft_chart::resolve(wb, wb.active_sheet(), &ch);
        assert!(data.categories.iter().all(|c| !c.is_empty()), "{layout}: collapsed parent must not emit blank category: {:?}", data.categories);
        assert_eq!(data.categories.first().map(String::as_str), Some("East"), "{layout}: {:?}", data.categories);
        assert_eq!(data.series.len(), 1);
        assert_eq!(data.series[0].values.len(), data.categories.len());
        assert_eq!(data.series[0].values[0], Some(415.0));
    }
}

#[test]
fn pivot_chart_with_values_on_rows_splits_heterogeneous_value_fields_into_series() {
    for layout in ["compact", "tabular"] {
        let mut s = sales();
        s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales", "Units"]})).unwrap();
        s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows"})).unwrap();
        s.execute("pivot.layout", json!({"layout": layout})).unwrap();
        s.execute("insert.pivotChart", json!({})).unwrap();
        let ch = pivot_chart(&s);
        let wb = &s.doc().unwrap().wb;
        let data = gridcraft_chart::resolve(wb, wb.active_sheet(), &ch);
        assert_eq!(data.series.len(), 2, "{layout}: each value field must be its own series");
        assert_eq!(data.series[0].name, "Sum of Sales");
        assert_eq!(data.series[1].name, "Sum of Units");
        assert_eq!(data.categories, vec!["East", "North", "West"], "{layout}");
        assert_eq!(data.series[0].values, vec![Some(415.0), Some(135.0), Some(285.0)], "{layout}");
        assert_eq!(data.series[1].values, vec![Some(33.0), Some(12.0), Some(27.0)], "{layout}");
    }
}

#[test]
fn values_on_rows_does_not_false_overflow_column_budget() {
    // 100 column items × 200 value fields = 20,000 > MAX_COLS (16,384) when values are on columns,
    // but only 101 data columns when values are on rows.
    let mut s = Session::new();
    s.new_workbook();
    let mut rows_data: Vec<Vec<Json>> = vec![vec![json!("Col"), json!("Val")]];
    for i in 0..100 {
        rows_data.push(vec![json!(format!("C{i:03}")), json!(i + 1)]);
    }
    s.execute("range.setValues", json!({"range": "A1", "values": rows_data})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:B101", "columns": ["Col"], "values": ["Val"]})).unwrap();
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        let pt = &mut std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().pivots[0];
        pt.values_on_rows = true;
        for i in 2..=200 {
            pt.values.push(gridcraft_model::PivotValue { source_col: "Val".into(), name: format!("Sum of Val {i}"), ..Default::default() });
        }
    }
    s.execute("pivot.refresh", json!({"replace": true})).unwrap();
    let r = pt(&s).last_range.unwrap();
    // 1 row-label col + 100 col items + 1 grand total = 102 cols, well within sheet width.
    assert_eq!(r.width(), 102);
}

#[test]
fn show_headers_false_zero_value_and_zero_row_pivots_render_cleanly() {
    // 1. showHeaders=false with column fields must not leave an empty shaded header bar.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"showHeaders": false})).unwrap();
    assert_eq!(text(&s, "B3"), "Apples", "first row is the column item row, no blank Column Labels bar");
    assert_eq!(text(&s, "A4"), "East");

    // 2. Zero-value pivots keep Excel's Grand Total row and column labels when grand totals are on.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"]})).unwrap();
    assert_eq!(text(&s, "E4"), "Grand Total");
    assert_eq!(text(&s, "A8"), "Grand Total");
    s.execute("pivot.grandTotals", json!({"mode": "off"})).unwrap();
    let r = pt(&s).last_range.unwrap();
    for c in r.iter() {
        let t = text(&s, &c.a1());
        assert!(!t.contains("Grand Total"), "unexpected grand total with grand totals off at {}: {t}", c.a1());
    }
    // With showHeaders=false and zero values + no columns, no empty header bar is emitted.
    s.execute("pivot.removeField", json!({"field": "Product", "area": "columns"})).unwrap();
    s.execute("pivot.layout", json!({"showHeaders": false})).unwrap();
    assert_eq!(text(&s, "A3"), "East");
    s.execute("pivot.grandTotals", json!({"mode": "columns"})).unwrap();
    assert_eq!(text(&s, "A3"), "East");
    assert_eq!(text(&s, "A6"), "Grand Total");
    // 3. Zero-row pivot with column fields must not have a ghost column 0.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"columns": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(text(&s, "A3"), "Column Labels");
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(val(&s, "A5"), Value::Number(415.0));
    let p0 = pt(&s);
    let sl = p0.style_grid.0.as_ref().unwrap();
    assert_eq!(sl.first_data_col, 0);
}

#[test]
fn refreshed_pivot_styles_grand_total_and_subtotal_columns_bold() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "columns": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    let p = &sh.pivots[0];
    let sl = p.style_grid.0.as_ref().unwrap();
    assert!(!sl.col_roles.is_empty(), "col_roles must be populated on refresh");
    assert!(sl.col_roles.contains(&gridcraft_model::PivotColRole::GrandTotal));
    assert!(sl.col_roles.iter().any(|r| matches!(r, gridcraft_model::PivotColRole::Subtotal(_))));

    // Find the data row for East and check bold on a normal data cell vs subtotal col vs grand total col.
    let body_r = p.anchor.row + 3; // cap + 2 col levels = 3 header rows
    let first_data_c = p.anchor.col + sl.first_data_col;
    let data_idx = sl.col_roles.iter().position(|r| *r == gridcraft_model::PivotColRole::Data).unwrap() as u32;
    let sub_idx = sl.col_roles.iter().position(|r| matches!(r, gridcraft_model::PivotColRole::Subtotal(_))).unwrap() as u32;
    let grand_idx = sl.col_roles.iter().position(|r| *r == gridcraft_model::PivotColRole::GrandTotal).unwrap() as u32;

    assert!(!crate::pivot::pivot_cell_style(&d.wb, sh, p, CellRef::new(body_r, first_data_c + data_idx)).font.bold);
    assert!(crate::pivot::pivot_cell_style(&d.wb, sh, p, CellRef::new(body_r, first_data_c + sub_idx)).font.bold);
    assert!(crate::pivot::pivot_cell_style(&d.wb, sh, p, CellRef::new(body_r, first_data_c + grand_idx)).font.bold);
}

#[test]
fn tabular_layout_rejects_top_subtotals_mismatch_and_supports_all_layout_options() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    let res = s.execute("pivot.layout", json!({"subtotals": "top"})).unwrap();
    assert_eq!(res["subtotals"], json!("bottom"), "tabular form cannot store top subtotals");
    assert!(!pt(&s).subtotals_top);
    let res2 = s.execute("pivot.subtotals", json!({"mode": "top"})).unwrap();
    assert_eq!(res2["subtotals"], json!("bottom"));
    assert!(!pt(&s).subtotals_top);

    // Repeat All Item Labels via command.
    s.execute("pivot.reportLayout", json!({"repeatLabels": true})).unwrap();
    assert!(pt(&s).rows.iter().all(|f| f.repeat_labels));
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(text(&s, "A5"), "East");

    // Blank Rows inserts a blank separator row between outer items.
    s.execute("pivot.blankRows", json!({"blankRows": true})).unwrap();
    assert!(pt(&s).has_blank_rows());
    assert!(pt(&s).rows.iter().all(|f| f.insert_blank_row));
    assert_eq!(text(&s, "A7"), "East Total");
    assert_eq!(text(&s, "A8"), "");
    assert_eq!(text(&s, "B8"), "");
    assert_eq!(text(&s, "A9"), "North");

    // Per-field subtotals disables Region subtotal without turning off table subtotals.
    s.execute("pivot.subtotals", json!({"field": "Region", "subtotal": false})).unwrap();
    assert_eq!(pt(&s).rows[0].subtotal, Some(false));
    assert!(pt(&s).subtotals);
    assert_eq!(text(&s, "A7"), "", "East Total removed, blank row follows East items");
    assert_eq!(text(&s, "A8"), "North");

    // Banded Rows / Banded Columns / Row Headers / Column Headers.
    s.execute("pivot.layout", json!({"bandedRows": true, "bandedCols": true, "rowHeaders": false, "colHeaders": false})).unwrap();
    let o = pt(&s).style_options;
    assert!(o.show_row_stripes && o.show_col_stripes && !o.show_row_headers && !o.show_col_headers);
}

#[test]
fn pivot_options_empty_error_captions_and_preserve_formatting() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Region", "Product", "Sales", "Units"],
            ["East", "Apples", 100, 10],
            ["West", "Oranges", 50, 0]
        ]}),
    )
    .unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:D3", "rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Price", "formula": "Sales / Units"})).unwrap();

    // East×Oranges is empty, West×Oranges Price is #DIV/0!.
    s.execute("pivot.options", json!({"forEmptyCellsShow": "0", "forErrorValuesShow": "N/A"})).unwrap();
    assert_eq!(pt(&s).empty_caption.as_deref(), Some("0"));
    assert_eq!(pt(&s).error_caption.as_deref(), Some("N/A"));
    let r = pt(&s).last_range.unwrap();
    let mut saw_zero_empty = false;
    let mut saw_na_error = false;
    for c in r.iter() {
        match val(&s, &c.a1()) {
            Value::Number(0.0) => saw_zero_empty = true,
            Value::Text(t) if t.as_ref() == "N/A" => saw_na_error = true,
            Value::Error(_) => panic!("error at {} should have been replaced by N/A", c.a1()),
            _ => {}
        }
    }
    assert!(saw_zero_empty && saw_na_error);

    // Apply explicit fill to a cell inside the PivotTable, then verify preserveFormatting=true keeps it and false clears it.
    let target = CellRef::new(r.start.row + 3, r.start.col + 1);
    s.execute("home.fillColor", json!({"range": target.a1(), "color": "#FFFF00"})).unwrap();
    let yellow_before = s.doc().unwrap().wb.styles.get(s.doc().unwrap().wb.active().unwrap().style_id(target)).fill;
    assert_ne!(yellow_before, gridcraft_model::Fill::default());

    s.execute("pivot.refresh", json!({})).unwrap();
    let after_keep = s.doc().unwrap().wb.styles.get(s.doc().unwrap().wb.active().unwrap().style_id(target)).fill;
    assert_eq!(after_keep, yellow_before, "preserveFormatting=true keeps explicit fill");

    s.execute("pivot.options", json!({"preserveFormatting": false})).unwrap();
    let after_clear = s.doc().unwrap().wb.styles.get(s.doc().unwrap().wb.active().unwrap().style_id(target)).fill;
    assert_eq!(after_clear, gridcraft_model::Fill::default(), "preserveFormatting=false clears explicit fill on refresh");
}

#[test]
fn autofit_grows_and_shrinks_column_widths_on_update() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Region", "Sales"],
            ["Short", 10],
            ["A Very Very Very Very Very Long Region Label Indeed", 20]
        ]}),
    )
    .unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:B3", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    let wide = s.doc().unwrap().wb.active().unwrap().col_width(0);
    assert!(wide > 150.0, "expected wide column for long label, got {wide}");

    // Filter out the long label; autofit must shrink column A back down.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["Short"]})).unwrap();
    let shrunk = s.doc().unwrap().wb.active().unwrap().col_width(0);
    assert!(shrunk < wide - 50.0, "expected column A to shrink from {wide}, got {shrunk}");

    // With autofitOnUpdate=false, re-including the long label leaves width unchanged.
    s.execute("pivot.options", json!({"autofitOnUpdate": false})).unwrap();
    s.execute("pivot.filter", json!({"field": "Region", "selected": null})).unwrap();
    let kept = s.doc().unwrap().wb.active().unwrap().col_width(0);
    assert_eq!(kept, shrunk);
}

#[test]
fn multi_cell_and_full_column_selections_do_not_truncate_source() {
    // 1. Multi-cell selection A1:B10 with data only in A1:B3 must keep A1:B10 so appended rows refresh.
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 10], ["North", 20]]})).unwrap();
    s.execute("selection.set", json!({"range": "A1:B10"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(pt(&s).source, "Sheet1!$A$1:$B$10");
    assert_eq!(shown(&s, "Grand Total"), Value::Number(30.0));

    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("range.setValues", json!({"range": "A4", "values": [["West", 70]]})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(shown(&s, "Grand Total"), Value::Number(100.0));

    // 2. Full-column selection A:B must stay Sheet1!$A:$B so appended rows refresh.
    let mut s2 = Session::new();
    s2.new_workbook();
    s2.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 10], ["North", 20]]})).unwrap();
    s2.execute("selection.set", json!({"range": "A:B"})).unwrap();
    s2.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(pt(&s2).source, "Sheet1!$A:$B");
    assert_eq!(shown(&s2, "Grand Total"), Value::Number(30.0));

    s2.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s2.execute("range.setValues", json!({"range": "A4", "values": [["West", 70]]})).unwrap();
    s2.execute("sheet.activate", json!({"sheet": "Sheet2"})).unwrap();
    s2.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(shown(&s2, "Grand Total"), Value::Number(100.0));
}

#[test]
fn values_position_before_and_between_column_fields() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "columns": ["Region", "Product"], "values": ["Sales", "Units"]})).unwrap();
    // Move Σ Values before all column fields (position 0): [Σ Values, Region, Product].
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "columns", "position": 0})).unwrap();
    assert!(!pt(&s).values_on_rows);
    assert_eq!(pt(&s).values_position, Some(0));
    // Level 0 header row (row 4) starts with Sum of Sales, then later Sum of Units.
    assert_eq!(text(&s, "B4"), "Sum of Sales");
    assert_eq!(text(&s, "B5"), "East");
    assert_eq!(text(&s, "B6"), "Apples");
    // Verify GETPIVOTDATA resolves accurately under Σ Values before column fields.
    s.execute("cell.set", json!({"cell": "A25", "input": r#"=GETPIVOTDATA("Sales",$A$3,"Region","East","Product","Apples")"#})).unwrap();
    assert_eq!(val(&s, "A25"), Value::Number(160.0));

    // Move Σ Values between Region and Product (position 1): [Region, Σ Values, Product].
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "columns", "position": 1})).unwrap();
    assert_eq!(pt(&s).values_position, Some(1));
    assert_eq!(text(&s, "B4"), "East");
    assert_eq!(text(&s, "B5"), "Sum of Sales");
    assert_eq!(text(&s, "B6"), "Apples");
    assert_eq!(val(&s, "A25"), Value::Number(160.0));
}

#[test]
fn preserve_formatting_ignores_imported_baked_styles_and_tracks_user_overrides_semantically() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    let r = pt(&s).last_range.unwrap();
    let hdr = r.start;

    // 1. Simulate an imported XLSX PivotTable with Excel's baked-in header fill & bold font.
    {
        let wb = std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb);
        let si = wb.active_sheet();
        let mut baked =
            gridcraft_model::Style { fill: gridcraft_model::Fill::solid(gridcraft_model::Color::Rgb(0xFF_00_55_AA)), ..Default::default() };
        baked.font.bold = true;
        let sid = wb.styles.intern(baked);
        let sh = wb.sheet_mut(si).unwrap();
        sh.set_style(hdr, sid);
        sh.pivots[0].import.baked_styles = true;
    }
    // First refresh / style change must NOT snapshot baked-in imported fills into cell xf.
    s.execute("pivot.layout", json!({"style": "PivotStyleMedium9"})).unwrap();
    {
        let d = s.doc().unwrap();
        let sh = d.wb.active().unwrap();
        let st = d.wb.styles.get(sh.style_id(hdr));
        assert_eq!(st.fill, gridcraft_model::Fill::default(), "baked imported fill must be cleared on first render");
        assert!(!st.font.bold, "baked imported bold must not be frozen onto cell xf");
        assert!(!sh.pivots[0].import.baked_styles);
    }

    // 2. Apply explicit user fill to East's Sales cell, then sort descending so East moves rows.
    let east_row = (r.start.row..=r.end.row).find(|&rr| text(&s, &CellRef::new(rr, r.start.col).a1()) == "East").unwrap();
    let east_val = CellRef::new(east_row, r.start.col + 1);
    s.execute("home.fillColor", json!({"range": east_val.a1(), "color": "#FFFF00"})).unwrap();
    let yellow = s.doc().unwrap().wb.styles.get(s.doc().unwrap().wb.active().unwrap().style_id(east_val)).fill;
    assert_ne!(yellow, gridcraft_model::Fill::default());

    s.execute("pivot.sort", json!({"field": "Region", "order": "desc"})).unwrap();
    let r2 = pt(&s).last_range.unwrap();
    let new_east_row = (r2.start.row..=r2.end.row).find(|&rr| text(&s, &CellRef::new(rr, r2.start.col).a1()) == "East").unwrap();
    assert_ne!(new_east_row, east_row, "descending sort must move East to a different row");
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    assert_eq!(
        d.wb.styles.get(sh.style_id(CellRef::new(new_east_row, r2.start.col + 1))).fill,
        yellow,
        "explicit user fill follows East across sort"
    );
    assert_eq!(
        d.wb.styles.get(sh.style_id(east_val)).fill,
        gridcraft_model::Fill::default(),
        "old coordinate does not keep East's fill after another item moves into it"
    );

    // Filtering out East must not stamp its fill onto any remaining cell.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["North"]})).unwrap();
    let r3 = pt(&s).last_range.unwrap();
    let d = s.doc().unwrap();
    let sh = d.wb.active().unwrap();
    for c in r3.iter() {
        assert_ne!(d.wb.styles.get(sh.style_id(c)).fill, yellow, "filtered-out item's fill must not leak to {}", c.a1());
    }
}

#[test]
fn preserve_formatting_keys_row_and_col_labels_by_full_path_without_cross_parent_leak() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Region", "Product", "Channel", "Sales"],
            ["East", "Apples", "Online", 100],
            ["East", "Oranges", "Store", 40],
            ["West", "Apples", "Online", 200],
            ["West", "Oranges", "Store", 80]
        ]}),
    )
    .unwrap();
    // 1. Compact layout: East/Apples and West/Apples share col 0 with identical text "Apples".
    s.execute("insert.pivotTable", json!({"source": "A1:D5", "rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    let r = pt(&s).last_range.unwrap();
    let find_apples_rows = |s: &Session| -> Vec<u32> {
        let area = pt(s).last_range.unwrap();
        (area.start.row..=area.end.row).filter(|&rr| text(s, &CellRef::new(rr, area.start.col).a1()) == "Apples").collect()
    };
    let apples_rows = find_apples_rows(&s);
    assert_eq!(apples_rows.len(), 2);
    let east_apples = CellRef::new(apples_rows[0], r.start.col);
    let west_apples = CellRef::new(apples_rows[1], r.start.col);
    s.execute("home.fillColor", json!({"range": east_apples.a1(), "color": "#FFFF00"})).unwrap();
    let yellow = s.doc().unwrap().wb.styles.get(s.doc().unwrap().wb.active().unwrap().style_id(east_apples)).fill;
    assert_ne!(yellow, gridcraft_model::Fill::default());

    // Refresh and sort Region descending (West moves before East): yellow must follow East/Apples only.
    s.execute("pivot.refresh", json!({})).unwrap();
    {
        let d = s.doc().unwrap();
        let sh = d.wb.active().unwrap();
        assert_eq!(d.wb.styles.get(sh.style_id(east_apples)).fill, yellow, "East/Apples keeps yellow on refresh");
        assert_eq!(d.wb.styles.get(sh.style_id(west_apples)).fill, gridcraft_model::Fill::default(), "West/Apples must not receive East/Apples fill");
    }
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc"})).unwrap();
    let sorted_apples = find_apples_rows(&s);
    assert_eq!(sorted_apples.len(), 2);
    {
        let d = s.doc().unwrap();
        let sh = d.wb.active().unwrap();
        let new_west_apples = CellRef::new(sorted_apples[0], r.start.col);
        let new_east_apples = CellRef::new(sorted_apples[1], r.start.col);
        assert_eq!(d.wb.styles.get(sh.style_id(new_east_apples)).fill, yellow, "yellow follows East/Apples across sort");
        assert_eq!(d.wb.styles.get(sh.style_id(new_west_apples)).fill, gridcraft_model::Fill::default(), "West/Apples stays unformatted after sort");
    }

    // 2. Multi-level column labels [Region, Product]: formatting East/Apples column header must not leak to West/Apples.
    let mut s2 = Session::new();
    s2.new_workbook();
    s2.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Region", "Product", "Channel", "Sales"],
            ["East", "Apples", "Online", 100],
            ["West", "Apples", "Online", 200]
        ]}),
    )
    .unwrap();
    s2.execute(
        "insert.pivotTable",
        json!({"source": "A1:D3", "rows": ["Channel"], "columns": ["Region", "Product"], "values": ["Sales"], "filters": []}),
    )
    .unwrap();
    let find_col_apples = |s: &Session| -> Vec<CellRef> {
        let area = pt(s).last_range.unwrap();
        area.iter().filter(|c| text(s, &c.a1()) == "Apples").collect()
    };
    let col_apples = find_col_apples(&s2);
    assert_eq!(col_apples.len(), 2);
    s2.execute("home.fillColor", json!({"range": col_apples[0].a1(), "color": "#00FF00"})).unwrap();
    let green = s2.doc().unwrap().wb.styles.get(s2.doc().unwrap().wb.active().unwrap().style_id(col_apples[0])).fill;
    s2.execute("pivot.sort", json!({"field": "Region", "order": "desc"})).unwrap();
    let col_apples2 = find_col_apples(&s2);
    assert_eq!(col_apples2.len(), 2);
    {
        let d = s2.doc().unwrap();
        let sh = d.wb.active().unwrap();
        assert_eq!(
            d.wb.styles.get(sh.style_id(col_apples2[0])).fill,
            gridcraft_model::Fill::default(),
            "West/Apples col header must stay unformatted"
        );
        assert_eq!(d.wb.styles.get(sh.style_id(col_apples2[1])).fill, green, "East/Apples col header keeps green after sort");
    }
}

#[test]
fn pivot_options_error_caption_requires_show_error_values_for_blank_and_clears_cleanly() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales", "Units"], ["West", 50, 0]]})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:C2", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Price", "formula": "Sales / Units"})).unwrap();

    // Setting a caption replaces #DIV/0!.
    let res = s.execute("pivot.options", json!({"forErrorValuesShow": "ERR"})).unwrap();
    assert_eq!(res["showErrorValues"], json!(true));
    assert_eq!(pt(&s).error_caption.as_deref(), Some("ERR"));

    // Clearing to "" without showErrorValues=true restores None instead of trapping user in Some("").
    let res = s.execute("pivot.options", json!({"forErrorValuesShow": ""})).unwrap();
    assert_eq!(res["showErrorValues"], json!(false));
    assert_eq!(pt(&s).error_caption, None);

    // Explicitly checking showErrorValues=true with "" hides errors as blank.
    let res = s.execute("pivot.options", json!({"showErrorValues": true, "forErrorValuesShow": ""})).unwrap();
    assert_eq!(res["showErrorValues"], json!(true));
    assert_eq!(pt(&s).error_caption.as_deref(), Some(""));

    // Unchecking showErrorValues=false restores None so #DIV/0! displays again.
    let res = s.execute("pivot.options", json!({"showErrorValues": false, "forErrorValuesShow": ""})).unwrap();
    assert_eq!(res["showErrorValues"], json!(false));
    assert_eq!(pt(&s).error_caption, None);
}

#[test]
fn autofit_preserves_custom_width_on_vacated_columns_with_other_cells() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Region", "Product", "Sales"],
            ["East", "Apples", 10],
            ["East", "Oranges", 20],
            ["East", "Pears", 30]
        ]}),
    )
    .unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:C4", "rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    let r = pt(&s).last_range.unwrap();
    let vacated_col = r.end.col; // Grand Total column when all 3 products are shown
    // Place an unrelated note below the PivotTable in `vacated_col` and give that column a custom width.
    s.execute("cell.set", json!({"cell": CellRef::new(r.end.row + 10, vacated_col).a1(), "input": "Unrelated note"})).unwrap();
    {
        let wb = std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb);
        let si = wb.active_sheet();
        let sh = wb.sheet_mut(si).unwrap();
        let entry = sh.cols.entry(vacated_col).or_default();
        entry.size = Some(220.0);
        entry.custom = true;
    }
    // Filter to 1 product so the PivotTable shrinks horizontally and vacates `vacated_col`.
    s.execute("pivot.filter", json!({"field": "Product", "selected": ["Apples"]})).unwrap();
    let r_after = pt(&s).last_range.unwrap();
    assert!(r_after.end.col < vacated_col, "expected PivotTable to shrink past col {vacated_col}");
    let col_info = s.doc().unwrap().wb.active().unwrap().cols.get(&vacated_col).copied().unwrap();
    assert!(col_info.custom, "vacated column must keep entry.custom = true");
    assert_eq!(col_info.size, Some(220.0), "vacated column must keep its custom width");
}

#[test]
fn report_filter_caption_handles_zero_and_all_explicitly_selected_items() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Product"], "values": ["Sales"], "filters": ["Region"]})).unwrap();
    assert_eq!(text(&s, "B1"), "(All)");
    // Listing every distinct item in the field displays "(All)", not "(Multiple Items)".
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East", "North", "West"]})).unwrap();
    assert_eq!(text(&s, "B1"), "(All)");
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["east", "NORTH", "west"]})).unwrap();
    assert_eq!(text(&s, "B1"), "(All)");
    // Duplicate case variants of one item display that single item.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East", "east"]})).unwrap();
    assert_eq!(text(&s, "B1"), "East");
    // A proper subset of 2+ items displays "(Multiple Items)".
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["East", "West"]})).unwrap();
    assert_eq!(text(&s, "B1"), "(Multiple Items)");
    // Zero selected items (e.g. from an imported workbook with every item hidden) displays "(None)".
    edit_pt(&mut s, |p| {
        p.filters[0].selected = Some(vec![]);
    });
    assert_eq!(text(&s, "B1"), "(None)");
    assert!(find_row(&s, "Apples").is_none());
}

#[test]
fn single_row_header_only_source_is_rejected() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Product", "Sales"]]})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    assert!(s.execute("insert.pivotTable", json!({"source": "A1:C1"})).is_err());
    assert!(s.execute("insert.pivotTable", json!({})).is_err());
    // Header + at least one data row (even blank) is accepted; repointing back to a single row fails.
    s.execute("insert.pivotTable", json!({"source": "A1:C2", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert!(s.execute("pivot.changeSource", json!({"source": "Sheet1!A1:C1"})).is_err());
}

#[test]
fn outline_and_tabular_multi_column_fields_use_column_labels_caption() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "columns": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    assert_eq!(text(&s, "B3"), "Column Labels");
    for layout in ["outline", "tabular"] {
        s.execute("pivot.layout", json!({"layout": layout})).unwrap();
        assert_eq!(text(&s, "B3"), "Column Labels", "{layout} with 2 column fields");
    }
    edit_pt(&mut s, |p| {
        p.col_header_caption = Some("Segments".into());
    });
    assert_eq!(text(&s, "B3"), "Segments");
    // Removing the second column field reverts Outline/Tabular to the single column field's header.
    s.execute("pivot.removeField", json!({"field": "Product", "area": "columns"})).unwrap();
    assert_eq!(text(&s, "B3"), "Region");
}

// ---------------------------------------------------------------- GEOAPP-1899

#[test]
fn calculated_field_rejects_all_non_sum_functions() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Price", "formula": "= Sales / Units"})).unwrap();
    let before = s.doc().unwrap().wb.clone();
    for func in ["average", "count", "countNumbers", "max", "min", "product", "distinctCount", "stdDev", "stdDevP", "var", "varP"] {
        let err = s.execute("pivot.valueSettings", json!({"field": "Price", "func": func})).unwrap_err();
        assert!(err.to_string().contains("Sum") || err.to_string().contains("Distinct Count"), "valueSettings({func}): {err}");
        assert!(std::sync::Arc::ptr_eq(&s.doc().unwrap().wb, &before), "rejected valueSettings({func}) mutated workbook");
        let err = s.execute("pivot.addField", json!({"field": "Price", "area": "values", "func": func})).unwrap_err();
        assert!(err.to_string().contains("Sum") || err.to_string().contains("Distinct Count"), "addField({func}): {err}");
        assert!(std::sync::Arc::ptr_eq(&s.doc().unwrap().wb, &before), "rejected addField({func}) mutated workbook");
    }
    s.execute("pivot.valueSettings", json!({"field": "Price", "func": "sum"})).unwrap();
    s.execute("pivot.addField", json!({"field": "Price", "area": "values", "func": "sum"})).unwrap();
    assert_eq!(pt(&s).values.iter().filter(|v| v.source_col == "Price").count(), 2);
}

#[test]
fn pivot_group_clears_stale_item_filters_when_granularity_changes() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Date", "Sales"],
            [45292, 100],
            [45323, 200],
            [45383, 300]
        ]}),
    )
    .unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    // Filter to a single ungrouped day label, then group by months: stale day filter must clear.
    let day = text(&s, "A4");
    s.execute("pivot.filter", json!({"field": "Date", "selected": [day]})).unwrap();
    assert_eq!(pt(&s).filters.len(), 1);
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    assert!(pt(&s).filters.is_empty(), "stale hidden day filter should be dropped");
    assert!(pt(&s).last_range.unwrap().height() > 2, "report should show all months after grouping");

    // Filter to a single month; re-grouping with the same granularity keeps the filter.
    let month = text(&s, "A4");
    s.execute("pivot.filter", json!({"field": "Date", "selected": [month]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "months"})).unwrap();
    assert_eq!(pt(&s).filters.len(), 1, "no-op group preserves active filter");

    // Changing from months to quarters clears the stale month filter.
    s.execute("pivot.group", json!({"field": "Date", "by": "quarters"})).unwrap();
    assert!(pt(&s).filters.is_empty(), "stale month filter should be dropped on quarter grouping");
    assert_eq!(val(&s, "B6"), Value::Number(600.0));
}

#[test]
fn insert_pivot_and_show_details_undo_restores_sheet_selections() {
    let mut s = sales();
    s.execute("home.insertSheet", json!({"name": "Extra"})).unwrap();
    s.execute("selection.set", json!({"range": "D7"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    let before_sels = s.doc().unwrap().sheet_selections.clone();
    assert_eq!(before_sels.len(), s.doc().unwrap().wb.sheets.len());

    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E13", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    assert_eq!(s.doc().unwrap().sheet_selections.len(), s.doc().unwrap().wb.sheets.len());

    // Show Details on East's value cell (B4) inserts another new sheet.
    s.execute("pivot.showDetails", json!({"cell": "B4"})).unwrap();
    assert_eq!(s.doc().unwrap().sheet_selections.len(), s.doc().unwrap().wb.sheets.len());
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 4);

    // Undo Show Details and Undo Insert PivotTable: sheet_selections stays aligned and restored.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 3);
    assert_eq!(s.doc().unwrap().sheet_selections.len(), 3);

    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 2);
    assert_eq!(s.doc().unwrap().sheet_selections.len(), 2);
    assert_eq!(s.doc().unwrap().sheet_selections, before_sels);

    // Redo both keeps sheet_selections aligned.
    s.execute("edit.redo", json!({"steps": 2})).unwrap();
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 4);
    assert_eq!(s.doc().unwrap().sheet_selections.len(), 4);
}

#[test]
fn pivot_rename_validates_updates_links_and_undoes() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"source": "A1:E13", "destination": "F1", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:E13", "destination": "J1", "name": "OtherPT", "rows": ["Product"], "values": ["Sales"]}))
        .unwrap();
    s.execute("selection.set", json!({"range": "F1"})).unwrap();
    s.execute("insert.pivotChart", json!({"type": "column"})).unwrap();
    s.execute("insert.slicer", json!({"field": "Region"})).unwrap();
    let orig_name = s.doc().unwrap().wb.active().unwrap().pivots[0].name.clone();

    // Validation: empty, duplicate (case-insensitive), and no-op rename.
    assert!(s.execute("pivot.rename", json!({"pivot": orig_name, "name": "   "})).is_err());
    assert!(s.execute("pivot.rename", json!({"pivot": orig_name, "name": "otherpt"})).is_err());
    let rev_before = s.doc().unwrap().revision;
    s.execute("pivot.rename", json!({"pivot": orig_name, "name": orig_name})).unwrap();
    assert_eq!(s.doc().unwrap().revision, rev_before, "no-op rename makes no undo step");

    // Rename updates PivotTable, linked PivotChart, and linked slicer, and undoes cleanly.
    let res = s.execute("pivot.rename", json!({"pivot": orig_name, "name": "SalesByRegion"})).unwrap();
    assert_eq!(res["name"], "SalesByRegion");
    let sh = s.doc().unwrap().wb.active().unwrap();
    assert_eq!(sh.pivots[0].name, "SalesByRegion");
    assert!(sh.charts[0].pivot.as_deref().unwrap().contains("SalesByRegion"));
    assert!(matches!(&sh.slicers[0].source, gridcraft_model::SlicerSource::Pivot { pivots, .. } if pivots[0].name == "SalesByRegion"));

    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.doc().unwrap().wb.active().unwrap().pivots[0].name, orig_name);

    // Unrefreshable PivotTable rejects rename.
    std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb).sheet_mut(0).unwrap().pivots[1].import.unrefreshable =
        Some(gridcraft_model::PivotUnrefreshable::CalculatedItems);
    assert!(s.execute("pivot.rename", json!({"pivot": "OtherPT", "name": "Blocked"})).is_err());
}

#[test]
fn pivot_move_updates_links_qualifies_source_and_undoes() {
    let mut s = sales();
    s.execute(
        "insert.pivotTable",
        json!({"source": "A1:E13", "destination": "F1", "name": "SalesByRegion", "rows": ["Region"], "values": ["Sales"]}),
    )
    .unwrap();
    s.execute("insert.pivotChart", json!({"type": "column"})).unwrap();
    s.execute("insert.slicer", json!({"field": "Region"})).unwrap();

    // Same-sheet overlapping shift without replace succeeds (old output cleared before collision check).
    s.execute("pivot.move", json!({"destination": "F2"})).unwrap();
    assert_eq!(pt(&s).anchor, CellRef::new(1, 5));
    assert_eq!(val(&s, "F1"), Value::Empty, "old anchor cell cleared");
    assert_eq!(text(&s, "F2"), "Row Labels");

    // Collision with an occupied cell fails atomically without losing the old report.
    s.execute("cell.set", json!({"cell": "K2", "input": "keep"})).unwrap();
    assert!(s.execute("pivot.move", json!({"pivot": "SalesByRegion", "destination": "K2"})).is_err());
    assert_eq!(pt(&s).anchor, CellRef::new(1, 5));
    assert_eq!(text(&s, "F2"), "Row Labels");
    assert_eq!(text(&s, "K2"), "keep");

    // Move to a new sheet qualifies unqualified source `A1:E13` -> `Sheet1!A1:E13` and retargets chart & slicer.
    let sels_before_move = s.doc().unwrap().sheet_selections.clone();
    let moved = s.execute("pivot.move", json!({"pivot": "SalesByRegion", "destination": "new"})).unwrap();
    assert_eq!(moved["sheet"].as_str(), Some("Sheet2"));
    assert_eq!(s.doc().unwrap().sheet_selections.len(), s.doc().unwrap().wb.sheets.len());
    assert_eq!(pt(&s).anchor, CellRef::new(2, 0));
    assert!(pt(&s).source.contains("Sheet1!"), "unqualified source must be qualified: {}", pt(&s).source);
    assert_eq!(val(&s, "B7"), Value::Number(TOTAL));
    let sheet1 = s.doc().unwrap().wb.sheet(1).unwrap();
    assert!(sheet1.charts[0].pivot.as_deref().unwrap().starts_with("Sheet2!"));
    assert!(matches!(&sheet1.slicers[0].source, gridcraft_model::SlicerSource::Pivot { pivots, .. } if pivots[0].sheet == "Sheet2"));

    // Undo move restores original sheet, cells, links, and sheet_selections.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.doc().unwrap().wb.sheets.len(), 1);
    assert_eq!(s.doc().unwrap().sheet_selections, sels_before_move);
    assert_eq!(pt(&s).anchor, CellRef::new(1, 5));
    assert_eq!(text(&s, "F2"), "Row Labels");
    // Unrefreshable PivotTable rejects move.
    std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb).sheet_mut(0).unwrap().pivots[0].import.unrefreshable =
        Some(gridcraft_model::PivotUnrefreshable::CalculatedItems);
    assert!(s.execute("pivot.move", json!({"destination": "M1"})).is_err());
}

#[test]
fn pivot_move_rejects_destination_sheet_name_collision_and_selects_post_refresh_anchor() {
    let mut s = sales();
    s.execute(
        "insert.pivotTable",
        json!({"source": "A1:E13", "destination": "F1", "name": "DupPT", "rows": ["Region"], "values": ["Sales"], "filters": ["Product"]}),
    )
    .unwrap();
    s.execute("home.insertSheet", json!({"name": "Dest"})).unwrap();
    s.execute(
        "insert.pivotTable",
        json!({"source": "Sheet1!A1:E13", "destination": "Dest!A3", "name": "OtherPT", "rows": ["Product"], "values": ["Sales"]}),
    )
    .unwrap();
    // Simulate an imported Excel workbook where two sheets share a PivotTable name (case-insensitively).
    let dest_si = s.doc().unwrap().wb.sheet_index("Dest").unwrap();
    std::sync::Arc::make_mut(&mut s.doc_mut().unwrap().wb).sheet_mut(dest_si).unwrap().pivots[0].name = "duppt".into();

    // Moving Sheet1's DupPT onto Dest must be rejected without mutating either sheet.
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    let before = s.doc().unwrap().wb.clone();
    let err = s.execute("pivot.move", json!({"pivot": "DupPT", "destination": "Dest!H3"})).unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert!(std::sync::Arc::ptr_eq(&s.doc().unwrap().wb, &before));

    // Moving to a non-colliding sheet succeeds and returns/selects the post-refresh pt.anchor.
    s.execute("home.insertSheet", json!({"name": "Clean"})).unwrap();
    s.execute("sheet.activate", json!({"sheet": "Sheet1"})).unwrap();
    let moved = s.execute("pivot.move", json!({"pivot": "DupPT", "destination": "Clean!B1"})).unwrap();
    let actual_anchor = pt(&s).anchor;
    assert_eq!(moved["anchor"].as_str(), Some(actual_anchor.a1().as_str()));
    assert_eq!(s.doc().unwrap().selection.active, actual_anchor);
    assert_eq!(s.doc().unwrap().selection.anchor, actual_anchor);
}

#[test]
fn per_field_subtotal_top_renders_per_field_and_clears_on_layout() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    // Outer field (Region) uses bottom subtotals while table default is top.
    edit_pt(&mut s, |p| {
        p.subtotals = true;
        p.subtotals_top = true;
        p.rows[0].subtotal_top = Some(false);
    });
    // East row (A4) has no value on the header row; subtotal row sits below its children.
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(val(&s, "B4"), Value::Empty);
    assert_eq!(text(&s, "A8"), "East Total");
    assert_eq!(val(&s, "B8"), Value::Number(415.0));

    // Applying table-level subtotals: "top" clears per-field subtotal_top overrides.
    s.execute("pivot.layout", json!({"subtotals": "top"})).unwrap();
    assert_eq!(pt(&s).rows[0].subtotal_top, None);
    assert_eq!(val(&s, "B4"), Value::Number(415.0));
}

#[test]
fn sort_z_to_a_keeps_blank_last() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Region", "Sales"], ["East", 100], [null, 50], ["West", 200], ["North", 75]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();

    // Ascending: East, North, West, (blank), Grand Total.
    s.execute("pivot.sort", json!({"field": "Region", "order": "asc"})).unwrap();
    assert_eq!(text(&s, "A4"), "East");
    assert_eq!(text(&s, "A5"), "North");
    assert_eq!(text(&s, "A6"), "West");
    assert_eq!(text(&s, "A7"), "(blank)");
    assert_eq!(text(&s, "A8"), "Grand Total");

    // Descending (Z to A): West, North, East, (blank), Grand Total — blank stays at the bottom.
    s.execute("pivot.sort", json!({"field": "Region", "order": "desc"})).unwrap();
    assert_eq!(text(&s, "A4"), "West");
    assert_eq!(text(&s, "A5"), "North");
    assert_eq!(text(&s, "A6"), "East");
    assert_eq!(text(&s, "A7"), "(blank)");
    assert_eq!(text(&s, "A8"), "Grand Total");

    // Slicer tiles descending also keep (blank) last.
    let d = s.doc().unwrap();
    let tiles = crate::pivot::slicer_tiles(&d.wb, &pt(&s), 0, "Region", PivotSort::Desc, gridcraft_model::SlicerCrossFilter::None);
    let labels: Vec<&str> = tiles.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, vec!["West", "North", "East", "(blank)"]);
}

#[test]
fn running_total_grand_total_is_blank_and_respects_base_field() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal"})).unwrap();
    // East = 415, North = 135, West = 285 -> running: 415, 550, 835; Grand Total = blank.
    assert_eq!(val(&s, "B4"), Value::Number(415.0));
    assert_eq!(val(&s, "B5"), Value::Number(550.0));
    assert_eq!(val(&s, "B6"), Value::Number(835.0));
    assert_eq!(text(&s, "A7"), "Grand Total");
    assert_eq!(val(&s, "B7"), Value::Empty);

    // Multi-level rows [Region, Product] with baseField = "Product":
    // East subtotals and Grand Total are blank; inner Product rows accumulate within each Region.
    s.execute("pivot.addField", json!({"field": "Product", "area": "rows"})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal", "baseField": "Product"})).unwrap();
    let r_east = find_row(&s, "East").unwrap();
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_east, 1).a1()), Value::Empty, "outer subtotal above base field is blank");
    assert_eq!(val(&s, &CellRef::new(r_grand, 1).a1()), Value::Empty, "Grand Total is blank");
    // East products in A-Z order: Apples (160), Pears (195), Plums (60) -> running: 160, 355, 415.
    assert_eq!(val(&s, &CellRef::new(r_east + 1, 1).a1()), Value::Number(160.0));
    assert_eq!(val(&s, &CellRef::new(r_east + 2, 1).a1()), Value::Number(355.0));
    assert_eq!(val(&s, &CellRef::new(r_east + 3, 1).a1()), Value::Number(415.0));
    // North resets: Apples (90), Pears (30), Plums (15) -> running: 90, 120, 135.
    let r_north = find_row(&s, "North").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_north, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_north + 1, 1).a1()), Value::Number(90.0));
    assert_eq!(val(&s, &CellRef::new(r_north + 2, 1).a1()), Value::Number(120.0));
    assert_eq!(val(&s, &CellRef::new(r_north + 3, 1).a1()), Value::Number(135.0));
}

#[test]
fn rank_respects_base_field_and_does_not_rank_outer_subtotals() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();

    // Base field = Product: ranks inner Product rows within each Region; Region subtotals and Grand Total are blank.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rank", "baseField": "Product"})).unwrap();
    let r_east = find_row(&s, "East").unwrap();
    let r_north = find_row(&s, "North").unwrap();
    let r_west = find_row(&s, "West").unwrap();
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_east, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_north, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_west, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_grand, 1).a1()), Value::Empty);
    // East: Apples=160 (#2), Pears=195 (#1), Plums=60 (#3).
    assert_eq!(val(&s, &CellRef::new(r_east + 1, 1).a1()), Value::Number(2.0));
    assert_eq!(val(&s, &CellRef::new(r_east + 2, 1).a1()), Value::Number(1.0));
    assert_eq!(val(&s, &CellRef::new(r_east + 3, 1).a1()), Value::Number(3.0));
    // North: Apples=90 (#1), Pears=30 (#2), Plums=15 (#3).
    assert_eq!(val(&s, &CellRef::new(r_north + 1, 1).a1()), Value::Number(1.0));
    assert_eq!(val(&s, &CellRef::new(r_north + 2, 1).a1()), Value::Number(2.0));
    assert_eq!(val(&s, &CellRef::new(r_north + 3, 1).a1()), Value::Number(3.0));

    // Base field = Region (explicit or default): ranks Region subtotals (East=415 #1, West=285 #2, North=135 #3)
    // and ranks each Product across Regions (Apples: West=170 #1, East=160 #2, North=90 #3).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rank", "baseField": "Region"})).unwrap();
    assert_eq!(val(&s, &CellRef::new(r_east, 1).a1()), Value::Number(1.0));
    assert_eq!(val(&s, &CellRef::new(r_west, 1).a1()), Value::Number(2.0));
    assert_eq!(val(&s, &CellRef::new(r_north, 1).a1()), Value::Number(3.0));
    assert_eq!(val(&s, &CellRef::new(r_grand, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_west + 1, 1).a1()), Value::Number(1.0));
    assert_eq!(val(&s, &CellRef::new(r_east + 1, 1).a1()), Value::Number(2.0));
    assert_eq!(val(&s, &CellRef::new(r_north + 1, 1).a1()), Value::Number(3.0));

    // Base field not on any axis produces #N/A.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rank", "baseField": "Date"})).unwrap();
    assert_eq!(val(&s, &CellRef::new(r_east, 1).a1()), Value::Error(CellError::NA));
    assert_eq!(val(&s, &CellRef::new(r_east + 1, 1).a1()), Value::Error(CellError::NA));
}

#[test]
fn date_grouping_days_guards_time_only_and_negative_serials() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([
        ["Date", "Sales"],
        [46037, 100], // 15-Jan-2026
        [46063, 200], // 10-Feb-2026
        [0.5, 30],    // time-only serial (12:00 PM on serial 0)
        [0.0, 20],    // serial 0
        [-5.0, 10]    // negative serial
    ]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": "days"})).unwrap();

    let r = pt(&s).last_range.unwrap();
    let labels: Vec<String> = (r.start.row + 1..r.end.row).map(|row| text(&s, &CellRef::new(row, r.start.col).a1())).collect();
    assert!(!labels.iter().any(|l| l == "0-Jan"), "time-only serials must never format as 0-Jan: {labels:?}");
    // Non-date numbers (-5, 0, 0.5) sort together BEFORE valid date groups (15-Jan, 10-Feb) — never interleaved.
    assert_eq!(labels, vec!["-5", "0", "0.5", "15-Jan", "10-Feb"]);

    // Descending order keeps date groups together (10-Feb, 15-Jan) before non-date numbers (0.5, 0, -5).
    s.execute("pivot.sort", json!({"field": "Date", "order": "desc"})).unwrap();
    let desc_labels: Vec<String> = (r.start.row + 1..r.end.row).map(|row| text(&s, &CellRef::new(row, r.start.col).a1())).collect();
    assert_eq!(desc_labels, vec!["10-Feb", "15-Jan", "0.5", "0", "-5"]);
}

#[test]
fn calculated_field_true_false_literals_with_true_false_columns() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Region", "Sales", "TRUE", "FALSE"], ["East", 150, 10, 20], ["West", 50, 30, 40]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Region"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "IsHigh", "formula": "=IF(Sales>100, TRUE, FALSE)"})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "SumCols", "formula": "='TRUE'+'FALSE'"})).unwrap();
    s.execute("pivot.addField", json!({"field": "IsHigh", "area": "values"})).unwrap();
    s.execute("pivot.addField", json!({"field": "SumCols", "area": "values"})).unwrap();

    let r_east = find_row(&s, "East").unwrap();
    let r_west = find_row(&s, "West").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_east, 1).a1()), Value::Bool(true));
    assert_eq!(val(&s, &CellRef::new(r_west, 1).a1()), Value::Bool(false));
    assert_eq!(val(&s, &CellRef::new(r_east, 2).a1()), Value::Number(30.0));
    assert_eq!(val(&s, &CellRef::new(r_west, 2).a1()), Value::Number(70.0));
}

#[test]
fn calculated_items_create_evaluate_cross_axis_and_delete() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    // Add calculated item on Rows: Coasts = East + West.
    let res = s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "Coasts", "formula": "=East+West"})).unwrap();
    assert_eq!(res["name"], "Coasts");
    assert_eq!(res["calculatedItems"].as_array().unwrap().len(), 1);

    // East: Apples=160, Pears=195, Plums=60, Total=415
    // West: Apples=170, Pears=45,  Plums=70, Total=285
    // North: Apples=90, Pears=30,  Plums=15, Total=135
    // Coasts = East + West: Apples=330, Pears=240, Plums=130, Total=700
    // Grand Total includes Coasts: 835 + 700 = 1535.
    let r_coasts = find_row(&s, "Coasts").unwrap();
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_coasts, 1).a1()), Value::Number(330.0));
    assert_eq!(val(&s, &CellRef::new(r_coasts, 2).a1()), Value::Number(240.0));
    assert_eq!(val(&s, &CellRef::new(r_coasts, 3).a1()), Value::Number(130.0));
    assert_eq!(val(&s, &CellRef::new(r_coasts, 4).a1()), Value::Number(700.0));
    assert_eq!(val(&s, &CellRef::new(r_grand, 4).a1()), Value::Number(TOTAL + 700.0));

    // Add calculated item on Columns too: Pome = Apples + Pears (cross-axis intersection).
    s.execute("pivot.calculatedItem", json!({"field": "Product", "name": "Pome", "formula": "=Apples+Pears"})).unwrap();
    let r_coasts = find_row(&s, "Coasts").unwrap();
    let r_grand = find_row(&s, "Grand Total").unwrap();
    // Columns are A-Z: Apples(1), Pears(2), Plums(3), Pome(4), Grand Total(5).
    // Wait: Pome sorts between Pears and Plums! Let's find its column from header row 4.
    let p = pt(&s);
    let rng = p.last_range.unwrap();
    let pome_col = (rng.start.col..=rng.end.col).find(|&c| text(&s, &CellRef::new(rng.start.row + 1, c).a1()) == "Pome").unwrap();
    let gt_col = rng.end.col;
    // (Coasts, Pome) = 330 + 240 = 570.
    assert_eq!(val(&s, &CellRef::new(r_coasts, pome_col).a1()), Value::Number(570.0));
    // Column total for Pome = East(355) + North(120) + West(215) + Coasts(570) = 1260.
    assert_eq!(val(&s, &CellRef::new(r_grand, pome_col).a1()), Value::Number(1260.0));
    // Grand Total = base(835) + Coasts_base(700) + Pome_base(690) + (Coasts,Pome)(570) = 2795 (no double-counting).
    assert_eq!(val(&s, &CellRef::new(r_grand, gt_col).a1()), Value::Number(835.0 + 700.0 + 690.0 + 570.0));

    // Filtering out East hides East, keeps Coasts evaluating East + West (330), and excludes East from Grand Total.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["North", "West", "Coasts"]})).unwrap();
    assert_eq!(find_row(&s, "East"), None);
    let r_coasts = find_row(&s, "Coasts").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_coasts, 1).a1()), Value::Number(330.0));
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_grand, 1).a1()), Value::Number(90.0 + 170.0 + 330.0));

    // Deleting calculated item removes it cleanly and restores normal totals.
    s.execute("pivot.filter", json!({"field": "Region", "selected": null})).unwrap();
    s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "Coasts", "delete": true})).unwrap();
    s.execute("pivot.calculatedItem", json!({"field": "Product", "name": "Pome", "delete": true})).unwrap();
    assert_eq!(find_row(&s, "Coasts"), None);
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_grand, pt(&s).last_range.unwrap().end.col).a1()), Value::Number(TOTAL));

    // Duplicate name with existing source item is rejected.
    assert!(s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "East", "formula": "=West"})).is_err());
    // Cyclic calculated items are rejected.
    s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "A", "formula": "=East+1"})).unwrap();
    assert!(s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "A", "formula": "=A+1"})).is_err());
}

#[test]
fn calculated_item_unicode_case_collision_does_not_stack_overflow() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["City", "Sales"], ["ÉCOLE", 100], ["Paris", 200]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["City"], "values": ["Sales"]})).unwrap();

    // Command rejects Unicode-case duplicate against source item "ÉCOLE".
    assert!(s.execute("pivot.calculatedItem", json!({"field": "City", "name": "école", "formula": "=ÉCOLE*2"})).is_err());

    // Direct model injection (bypassing command) also refreshes cleanly without stack overflow.
    edit_pt(&mut s, |p| {
        p.calculated_items.push(gridcraft_model::PivotCalcItem { field: "City".into(), name: "école".into(), formula: "=ÉCOLE*2".into() });
    });
    let r_ecole = find_row(&s, "ÉCOLE").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_ecole, 1).a1()), Value::Number(100.0));
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_grand, 1).a1()), Value::Number(300.0));
}

#[test]
fn hidden_top_item_does_not_participate_in_top_n_value_filter_with_calculated_items() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    // East=415 (highest), West=285, North=135.
    s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "Coasts", "formula": "=East+West"})).unwrap();
    // Manually hide East (the top item), then apply Top 1 by Sum of Sales on Region.
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["North", "West", "Coasts"]})).unwrap();
    edit_pt(&mut s, |p| {
        p.value_filters.push(gridcraft_model::PivotValueFilter {
            source_col: "Region".into(),
            value_field: "Sum of Sales".into(),
            op: gridcraft_model::PivotValueOp::Count,
            value: 1.0,
            value2: None,
            bottom: false,
            eval_order: Some(-1),
            id: Some(1),
            ..Default::default()
        });
    });
    // Top 1 among visible source items must keep West (285), NOT let hidden East (415) blank the table.
    assert_eq!(find_row(&s, "East"), None);
    assert_eq!(find_row(&s, "North"), None);
    let r_west = find_row(&s, "West").expect("West should win Top 1 among visible items");
    assert_eq!(val(&s, &CellRef::new(r_west, 1).a1()), Value::Number(285.0));
}

#[test]
fn grand_total_and_subtotals_exclude_nested_calc_items_under_filtered_outer_items() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    // Add calculated item on inner field Product (Pome = Apples + Pears) and on outer field Region (so Region keeps hidden items in aggs).
    s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "AllRegions", "formula": "=East+West+North"})).unwrap();
    s.execute("pivot.calculatedItem", json!({"field": "Product", "name": "Pome", "formula": "=Apples+Pears"})).unwrap();
    // Filter Region to only West (hiding East, North, and AllRegions).
    s.execute("pivot.filter", json!({"field": "Region", "selected": ["West"]})).unwrap();
    assert_eq!(find_row(&s, "East"), None);
    assert_eq!(find_row(&s, "North"), None);
    assert_eq!(find_row(&s, "AllRegions"), None);
    // West: Apples=170, Pears=45, Plums=70 (sum=285), Pome=215 -> West subtotal & Grand Total = 285 + 215 = 500.
    // Must NOT include East's Pome (355) or North's Pome (120)!
    let r_west = find_row(&s, "West").unwrap();
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_west, 1).a1()), Value::Number(500.0));
    assert_eq!(val(&s, &CellRef::new(r_grand, 1).a1()), Value::Number(500.0));
}

#[test]
fn nested_column_calculated_item_scales_linearly_over_many_rows() {
    let mut s = Session::new();
    s.new_workbook();
    let mut rows = vec![json!(["Id", "Grp", "Item", "Sales"])];
    let n = 1000usize;
    for i in 0..n {
        rows.push(json!([format!("R{i:04}"), "G1", "A", 1]));
        rows.push(json!([format!("R{i:04}"), "G1", "B", 2]));
    }
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Id"], "columns": ["Grp", "Item"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedItem", json!({"field": "Item", "name": "AB", "formula": "=A+B"})).unwrap();
    // Each row has A=1, B=2, AB=3 -> row Grand Total = 6; overall Grand Total = 6 * n.
    let p = pt(&s);
    let rng = p.last_range.unwrap();
    let gt_col = rng.end.col;
    let r_first = find_row(&s, "R0000").unwrap();
    let r_grand = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_first, gt_col).a1()), Value::Number(6.0));
    assert_eq!(val(&s, &CellRef::new(r_grand, gt_col).a1()), Value::Number((6 * n) as f64));
}

#[test]
fn multi_level_date_group_base_field_distinguishes_years_and_months() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Date", "Sales"], ["1/15/2025", 10], ["2/15/2025", 30], ["1/15/2026", 50], ["2/15/2026", 20]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    edit_pt(&mut s, |p| {
        let date = p.rows[0].clone();
        p.rows = vec![
            gridcraft_model::PivotField { date_group: gridcraft_model::PivotDateGroup::Years, ..date.clone() },
            gridcraft_model::PivotField { date_group: gridcraft_model::PivotDateGroup::Months, ..date },
        ];
    });
    // Set RunningTotal with baseField = Months (object form).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal", "baseField": {"field": "Date", "dateGroup": "months"}})).unwrap();
    let p = pt(&s);
    assert_eq!(
        p.values[0].base_field,
        Some(gridcraft_model::PivotBaseField { source_col: "Date".into(), date_group: gridcraft_model::PivotDateGroup::Months })
    );
    // Under 2025: Jan=10, Feb=10+30=40; 2025 subtotal (depth 0 < base depth 1) is blank.
    // Under 2026: Jan=50, Feb=50+20=70.
    let r_2025 = find_row(&s, "2025").unwrap();
    let r_2026 = find_row(&s, "2026").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_2025, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_2025 + 1, 1).a1()), Value::Number(10.0));
    assert_eq!(val(&s, &CellRef::new(r_2025 + 2, 1).a1()), Value::Number(40.0));
    assert_eq!(val(&s, &CellRef::new(r_2026, 1).a1()), Value::Empty);
    assert_eq!(val(&s, &CellRef::new(r_2026 + 1, 1).a1()), Value::Number(50.0));
    assert_eq!(val(&s, &CellRef::new(r_2026 + 2, 1).a1()), Value::Number(70.0));

    // Switch RunningTotal baseField to Years: 2025=40, 2026=40+70=110.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal", "baseField": {"field": "Date", "dateGroup": "years"}})).unwrap();
    let r_2025 = find_row(&s, "2025").unwrap();
    let r_2026 = find_row(&s, "2026").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_2025, 1).a1()), Value::Number(40.0));
    assert_eq!(val(&s, &CellRef::new(r_2026, 1).a1()), Value::Number(110.0));
}

#[test]
fn calculated_items_survive_xlsx_save_reload_and_refresh() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedItem", json!({"field": "Region", "name": "Coasts", "formula": "=East+West"})).unwrap();
    let r_coasts_before = find_row(&s, "Coasts").unwrap();
    let r_grand_before = find_row(&s, "Grand Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(r_coasts_before, 1).a1()), Value::Number(700.0));
    assert_eq!(val(&s, &CellRef::new(r_grand_before, 1).a1()), Value::Number(TOTAL + 700.0));

    let (bytes, save_warnings) = crate::io::save_bytes_reported(&s.doc().unwrap().wb, "calc_items.xlsx", crate::io::FileKind::Xlsx).unwrap();
    assert!(save_warnings.is_empty(), "{save_warnings:?}");

    let (wb, open_warnings) = crate::io::open_bytes("calc_items.xlsx", &bytes).unwrap();
    assert!(open_warnings.is_empty(), "{open_warnings:?}");
    let reopened_pt = &wb.sheets[0].pivots[0];
    assert_eq!(reopened_pt.import.unrefreshable, None);
    assert_eq!(reopened_pt.calculated_items.len(), 1);
    assert_eq!(reopened_pt.calculated_items[0].field, "Region");
    assert_eq!(reopened_pt.calculated_items[0].name, "Coasts");
    assert_eq!(reopened_pt.calculated_items[0].formula, "=East+West");

    let mut reopened = Session::new();
    reopen_bytes(&mut reopened, &bytes);
    let r_coasts_after = find_row(&reopened, "Coasts").unwrap();
    let r_grand_after = find_row(&reopened, "Grand Total").unwrap();
    assert_eq!(val(&reopened, &CellRef::new(r_coasts_after, 1).a1()), Value::Number(700.0));
    assert_eq!(val(&reopened, &CellRef::new(r_grand_after, 1).a1()), Value::Number(TOTAL + 700.0));
}

#[test]
fn cross_axis_tier_lookup_prefers_uncaptioned_columns_field_over_captioned_rows_field() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Date", "Sales"], [45658, 100], [45748, 200], [46023, 300]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": ["years", "months"]})).unwrap();
    // Move uncaptioned Date (index 1 in rows) to columns so rows=[Years(Date)] and columns=[Date].
    s.execute("pivot.moveField", json!({"from": "rows", "to": "columns", "index": 1, "position": 0})).unwrap();
    {
        let p = pt(&s);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].caption.as_deref(), Some("Years"));
        assert_eq!(p.columns.len(), 1);
        assert_eq!(p.columns[0].source_col, "Date");
        assert_eq!(p.columns[0].caption, None);
    }

    s.execute("pivot.subtotals", json!({"field": "Date", "subtotal": false})).unwrap();
    s.execute("pivot.layout", json!({"field": "Date", "repeatLabels": true, "blankRows": true})).unwrap();

    let p = pt(&s);
    assert_eq!(p.columns[0].subtotal, Some(false), "uncaptioned Date in columns must receive subtotal=false");
    assert!(p.columns[0].repeat_labels, "uncaptioned Date in columns must receive repeatLabels=true");
    assert!(p.columns[0].insert_blank_row, "uncaptioned Date in columns must receive blankRows=true");
    assert_eq!(p.rows[0].subtotal, None, "captioned Years in rows must remain untouched");
    assert!(!p.rows[0].repeat_labels, "captioned Years in rows must remain untouched");
    assert!(!p.rows[0].insert_blank_row, "captioned Years in rows must remain untouched");
}

#[test]
fn move_and_remove_field_by_name_uses_three_tier_caption_matching() {
    let mut s = Session::new();
    s.new_workbook();
    let rows = json!([["Date", "Sales"], [45658, 100], [45748, 200], [46023, 300]]);
    s.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": ["years", "quarters", "months"]})).unwrap();
    // Rows are now ["Years", "Quarters", "Date"] (all sharing source_col: "Date").
    {
        let p = pt(&s);
        assert_eq!(p.rows.len(), 3);
        assert_eq!(p.rows[0].caption.as_deref(), Some("Years"));
        assert_eq!(p.rows[1].caption.as_deref(), Some("Quarters"));
        assert_eq!(p.rows[2].caption, None);
    }

    // Move by caption ("Quarters") to position 0 -> ["Quarters", "Years", "Date"].
    s.execute("pivot.moveField", json!({"field": "Quarters", "from": "rows", "to": "rows", "position": 0})).unwrap();
    {
        let p = pt(&s);
        assert_eq!(p.rows[0].caption.as_deref(), Some("Quarters"));
        assert_eq!(p.rows[1].caption.as_deref(), Some("Years"));
        assert_eq!(p.rows[2].caption, None);
    }

    // Move by uncaptioned base field name ("Date") to columns -> must move index 2 (caption: None), not "Quarters".
    s.execute("pivot.moveField", json!({"field": "Date", "from": "rows", "to": "columns", "position": 0})).unwrap();
    {
        let p = pt(&s);
        assert_eq!(p.rows.len(), 2);
        assert_eq!(p.rows[0].caption.as_deref(), Some("Quarters"));
        assert_eq!(p.rows[1].caption.as_deref(), Some("Years"));
        assert_eq!(p.columns.len(), 1);
        assert_eq!(p.columns[0].source_col, "Date");
        assert_eq!(p.columns[0].caption, None);
    }

    // Remove by caption ("Years") -> leaves only "Quarters" in rows.
    s.execute("pivot.removeField", json!({"field": "Years", "area": "rows"})).unwrap();
    {
        let p = pt(&s);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].caption.as_deref(), Some("Quarters"));
    }
}

#[test]
fn zero_value_tabular_pivot_preserves_grand_total_row_label() {
    // Mirrors MyGeotab's Risk Management Summary PivotTable: Tabular layout, two row fields,
    // no column fields, no value fields, subtotals off, grand totals on (default).
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Vehicle", "Average Speed"],
            ["Van A", 14.9],
            ["Van B", 20.1],
            ["Van C", 0.0]
        ]}),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "A1:B4",
            "destination": "Sheet1!D2",
            "rows": ["Vehicle", "Average Speed"]
        }),
    )
    .unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular", "subtotals": "none"})).unwrap();
    assert_eq!(text(&s, "D2"), "Vehicle");
    assert_eq!(text(&s, "E2"), "Average Speed");
    assert_eq!(text(&s, "D3"), "Van A");
    assert_eq!(text(&s, "D6"), "Grand Total");
    assert_eq!(val(&s, "E6"), Value::Empty);
    let p = pt(&s);
    assert_eq!(p.last_range, Some(gridcraft_core::RangeRef::parse("D2:E6").unwrap()));
    let sl = p.style_grid.0.as_ref().expect("refresh populates style_grid");
    assert_eq!(sl.row_roles.last(), Some(&gridcraft_model::PivotRowRole::GrandTotal));
    assert_eq!(sl.first_data_col, 2);

    // Custom grand total caption applies on zero-value pivots too.
    {
        let d = s.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().pivots[0].grand_total_caption = Some("Fleet Total".into());
    }
    s.execute("pivot.refresh", json!({})).unwrap();
    assert_eq!(text(&s, "D6"), "Fleet Total");

    // Turning off grand totals for columns removes the Grand Total row.
    s.execute("pivot.grandTotals", json!({"mode": "off"})).unwrap();
    assert_eq!(pt(&s).last_range, Some(gridcraft_core::RangeRef::parse("D2:E5").unwrap()));
    assert_eq!(val(&s, "D6"), Value::Empty);
}
