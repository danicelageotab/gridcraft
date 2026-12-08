use gridcraft_core::{CellError, CellRef, Value};
use gridcraft_engine::Session;
use gridcraft_model::{PivotDateGroup, PivotTable};
use serde_json::json;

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
    s.active().unwrap().wb.active().unwrap().value(CellRef::parse(a).unwrap())
}

fn text(s: &Session, a: &str) -> String {
    val(s, a).display()
}

fn pt(s: &Session) -> PivotTable {
    s.active().unwrap().wb.active().unwrap().pivots.last().unwrap().clone()
}

fn find_row(s: &Session, label: &str) -> Option<u32> {
    let p = pt(s);
    let r = p.last_range.unwrap();
    (r.start.row..=r.end.row).find(|row| val(s, &CellRef::new(*row, r.start.col).a1()).display() == label)
}

fn assert_close(actual: &Value, expected: f64, label: &str) {
    match actual {
        Value::Number(n) => assert!((n - expected).abs() < 1e-9, "{label}: expected {expected}, got {n}"),
        other => panic!("{label}: expected Number({expected}), got {other:?}"),
    }
}

#[test]
fn show_as_existing_modes_regression_check() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();

    // % of Grand Total: East=415/835, Grand=1.0
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfGrandTotal"})).unwrap();
    assert_close(&val(&s, "B4"), 415.0 / TOTAL, "East % of grand total");
    assert_close(&val(&s, "B7"), 1.0, "Grand Total % of grand total");

    // Running Total: East=415, North=550, West=835, Grand=blank (matches Excel / integrated #17).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal"})).unwrap();
    assert_close(&val(&s, "B4"), 415.0, "East running total");
    assert_close(&val(&s, "B5"), 550.0, "North running total");
    assert_close(&val(&s, "B6"), TOTAL, "West running total");
    assert_eq!(val(&s, "B7"), Value::Empty, "Grand Total running total is blank");

    // Rank Largest to Smallest: East=1 (415), North=3 (135), West=2 (285)
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rank"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Number(1.0));
    assert_eq!(val(&s, "B5"), Value::Number(3.0));
    assert_eq!(val(&s, "B6"), Value::Number(2.0));
}

#[test]
fn show_as_percent_of_parent_row_column_and_base_field() {
    // 1. % of Parent Row Total: Region (outer) -> Product (inner) on rows.
    // East: Apples=160, Pears=195, Plums=60, Total=415; North=135; West=285; Grand=835.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular", "subtotals": "bottom"})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfParentRowTotal"})).unwrap();
    // Tabular layout: col A = Region, col B = Product, col C = Sum of Sales.
    // Tabular layout anchored at A3 (no col fields): Row 3 = headers (Region | Product | Sum of Sales).
    // Row 4 = East/Apples (160/415), Row 5 = East/Pears (195/415), Row 6 = East/Plums (60/415), Row 7 = East Total (415/835).
    assert_close(&val(&s, "C4"), 160.0 / 415.0, "East/Apples % of parent row");
    assert_close(&val(&s, "C5"), 195.0 / 415.0, "East/Pears % of parent row");
    assert_close(&val(&s, "C6"), 60.0 / 415.0, "East/Plums % of parent row");
    assert_close(&val(&s, "C7"), 415.0 / TOTAL, "East Total % of grand total");
    let gt_row = find_row(&s, "Grand Total").unwrap();
    assert_close(&val(&s, &CellRef::new(gt_row, 2).a1()), 1.0, "Grand Total % of parent row");

    // 2. % of Parent Column Total: Region -> Product on columns.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"columns": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfParentColumnTotal"})).unwrap();
    let p = pt(&s);
    let r = p.last_range.unwrap();
    let data_row = r.end.row;
    assert_close(&val(&s, &CellRef::new(data_row, 0).a1()), 160.0 / 415.0, "East/Apples % of parent col");
    assert_close(&val(&s, &CellRef::new(data_row, 3).a1()), 415.0 / TOTAL, "East Total % of parent col");
    assert_close(&val(&s, &CellRef::new(data_row, r.end.col).a1()), 1.0, "Grand Total % of parent col");

    // 3. % of Parent Total with explicit baseField: Region -> Product on rows.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region", "Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular", "subtotals": "bottom"})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfParentTotal", "baseField": "Region"})).unwrap();
    assert_close(&val(&s, "C4"), 160.0 / 415.0, "East/Apples % of parent(Region) divides by East subtotal");
    assert_close(&val(&s, "C7"), 415.0 / TOTAL, "East Total % of parent(Region) divides by Grand Total");
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfParentTotal", "baseField": "Product"})).unwrap();
    assert_close(&val(&s, "C4"), 160.0 / 415.0, "East/Apples % of parent(Product)");
    assert_close(&val(&s, "C7"), 1.0, "East Total at/above baseField Product = 100%");
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfParentTotal", "baseField": "DoesNotExist"})).unwrap();
    assert_eq!(val(&s, "C4"), Value::Error(CellError::NA));
}

#[test]
fn show_as_difference_percent_difference_and_percent_of() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();

    // 1. Difference From named baseItem "East": East=blank, North=135-415=-280, West=285-415=-130.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "differenceFrom", "baseField": "Region", "baseItem": "East"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Empty);
    assert_close(&val(&s, "B5"), -280.0, "North diff from East");
    assert_close(&val(&s, "B6"), -130.0, "West diff from East");
    assert_eq!(val(&s, "B7"), Value::Empty, "Grand Total blank for Difference From");

    // 2. Difference From "(previous)": East=blank, North=135-415=-280, West=285-135=+150.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "differenceFrom", "baseField": "Region", "baseItem": "(previous)"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Empty);
    assert_close(&val(&s, "B5"), -280.0, "North diff from (previous)");
    assert_close(&val(&s, "B6"), 150.0, "West diff from (previous)");

    // 3. Difference From "(next)": East=415-135=+280, North=135-285=-150, West=blank.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "differenceFrom", "baseField": "Region", "baseItem": "(next)"})).unwrap();
    assert_close(&val(&s, "B4"), 280.0, "East diff from (next)");
    assert_close(&val(&s, "B5"), -150.0, "North diff from (next)");
    assert_eq!(val(&s, "B6"), Value::Empty);

    // 4. % Difference From "East": East=blank, North=(135-415)/415, West=(285-415)/415.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentDifferenceFrom", "baseField": "Region", "baseItem": "East"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Empty);
    assert_close(&val(&s, "B5"), -280.0 / 415.0, "North % diff from East");
    assert_close(&val(&s, "B6"), -130.0 / 415.0, "West % diff from East");
    let sh = s.active().unwrap().wb.active().unwrap();
    assert_eq!(s.active().unwrap().wb.styles.get(sh.style_id(CellRef::parse("B5").unwrap())).num_fmt.as_str(), "0.00%");

    // 5. % Of "East": East=1.0 (100%), North=135/415, West=285/415.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOf", "baseField": "Region", "baseItem": "East"})).unwrap();
    assert_close(&val(&s, "B4"), 1.0, "East % of East = 100%");
    assert_close(&val(&s, "B5"), 135.0 / 415.0, "North % of East");
    assert_close(&val(&s, "B6"), 285.0 / 415.0, "West % of East");

    // 6. Missing base item -> #N/A.
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOf", "baseField": "Region", "baseItem": "Antarctica"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Error(CellError::NA));
}

#[test]
fn show_as_percent_running_total_rank_ascending_and_index() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentRunningTotal", "baseField": "Region"})).unwrap();
    assert_close(&val(&s, "B4"), 415.0 / TOTAL, "East % running total");
    assert_close(&val(&s, "B5"), 550.0 / TOTAL, "North % running total");
    assert_close(&val(&s, "B6"), 1.0, "West % running total = 100%");
    assert_eq!(val(&s, "B7"), Value::Empty, "Grand Total blank for % running total");

    // Rank Smallest to Largest (North=135 -> 1, West=285 -> 2, East=415 -> 3).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rankSmallestToLargest", "baseField": "Region"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Number(3.0));
    assert_eq!(val(&s, "B5"), Value::Number(1.0));
    assert_eq!(val(&s, "B6"), Value::Number(2.0));
    assert_eq!(val(&s, "B7"), Value::Empty);

    // Rank Smallest to Largest across columns (baseField = "Product").
    // For East: Plums=60 (1), Apples=160 (2), Pears=195 (3).
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rankSmallestToLargest", "baseField": "Product"})).unwrap();
    // % Running Total In across columns (baseField = "Product"):
    // For East (total 415): Apples=160/415, Pears=355/415, Plums=415/415=1.0.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "columns": ["Product"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentRunningTotal", "baseField": "Product"})).unwrap();
    assert_close(&val(&s, "B5"), 160.0 / 415.0, "East/Apples % running col");
    assert_close(&val(&s, "C5"), 355.0 / 415.0, "East/Pears % running col");
    assert_close(&val(&s, "D5"), 1.0, "East/Plums % running col = 100%");

    // Rank Smallest to Largest across columns (baseField = "Product").
    // For East: Plums=60 (1), Apples=160 (2), Pears=195 (3).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "rankSmallestToLargest", "baseField": "Product"})).unwrap();
    assert_eq!(val(&s, "B5"), Value::Number(2.0));
    assert_eq!(val(&s, "C5"), Value::Number(3.0));
    assert_eq!(val(&s, "D5"), Value::Number(1.0));

    // Index: (cell * GrandTotal) / (RowTotal * ColTotal).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "index"})).unwrap();
    assert_close(&val(&s, "B5"), (160.0 * TOTAL) / (415.0 * 420.0), "East/Apples Index");
    assert_close(&val(&s, "C5"), (195.0 * TOTAL) / (415.0 * 270.0), "East/Pears Index");
    assert_close(&val(&s, "E5"), 1.0, "East Row Total Index = 1");
    assert_close(&val(&s, "B8"), 1.0, "Apples Col Total Index = 1");
    assert_close(&val(&s, "E8"), 1.0, "Grand Total Index = 1");
}

#[test]
fn show_as_div0_when_base_is_zero() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Cat", "Val"], ["A", 0], ["B", 50]]})).unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Cat"], "values": ["Val"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentDifferenceFrom", "baseField": "Cat", "baseItem": "A"})).unwrap();
    assert_eq!(val(&s, "B4"), Value::Empty);
    assert_eq!(val(&s, "B5"), Value::Error(CellError::Div0));
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOf", "baseField": "Cat", "baseItem": "A"})).unwrap();
    assert_eq!(val(&s, "B5"), Value::Error(CellError::Div0));
}

#[test]
fn multi_level_date_grouping_keeps_years_separate_and_ungroups() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Date", "Sales"],
                ["1/15/2025", 100],
                ["2/10/2025", 50],
                ["4/20/2025", 80],
                ["1/10/2026", 200],
                ["2/12/2026", 70],
                ["7/04/2026", 300]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular", "subtotals": "bottom"})).unwrap();

    // Group into Years + Quarters + Months (order in input normalized to coarsest -> finest).
    s.execute("pivot.group", json!({"field": "Date", "by": ["months", "years", "quarters"]})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows.len(), 3);
    assert_eq!(
        p.rows.iter().map(|f| (f.header(), f.date_group)).collect::<Vec<_>>(),
        vec![("Years", PivotDateGroup::Years), ("Quarters", PivotDateGroup::Quarters), ("Date", PivotDateGroup::Months)]
    );
    // Tabular layout anchored at A3: Row 3 = headers (Years | Quarters | Date | Sum of Sales).
    // Row 4 = 2025 | Qtr1 | Jan | 100; 2025 Qtr1 (150) and 2026 Qtr1 (270) stay separate!
    assert_eq!(text(&s, "A4"), "2025");
    assert_eq!(text(&s, "B4"), "Qtr1");
    assert_eq!(text(&s, "C4"), "Jan");
    assert_eq!(val(&s, "D4"), Value::Number(100.0));
    let y2025_tot = find_row(&s, "2025 Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(y2025_tot, 3).a1()), Value::Number(230.0));
    let y2026_tot = find_row(&s, "2026 Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(y2026_tot, 3).a1()), Value::Number(570.0));

    // Sorting by caption targets only that level ("Years" descending puts 2026 first).
    s.execute("pivot.sort", json!({"field": "Years", "order": "desc"})).unwrap();
    assert_eq!(text(&s, "A4"), "2026");

    // Ungroup collapses all 3 levels back to 1 ungrouped Date field.
    s.execute("pivot.group", json!({"field": "Date", "by": "none"})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.rows[0].date_group, PivotDateGroup::None);

    // Multi-level date grouping directly at insert.pivotTable time.
    let mut s2 = Session::new();
    s2.new_workbook();
    s2.execute("range.setValues", json!({"range": "A1", "values": [["Date", "Sales"], ["1/15/2025", 10], ["1/15/2026", 20]]})).unwrap();
    s2.execute("selection.set", json!({"range": "A1"})).unwrap();
    s2.execute("insert.pivotTable", json!({"rows": [{"field": "Date", "group": ["years", "quarters"]}], "values": ["Sales"]})).unwrap();
    let p2 = pt(&s2);
    assert_eq!(p2.rows.len(), 2);
    assert_eq!(p2.rows[0].date_group, PivotDateGroup::Years);
    assert_eq!(p2.rows[1].date_group, PivotDateGroup::Quarters);
}
#[test]
fn numeric_range_bucketing_with_below_above_and_validation() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Age", "Sales"],
                [15, 10],
                [20, 20],
                [25, 30],
                [30, 40],
                [39, 50],
                [55, 60]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["Age"], "values": ["Sales"]})).unwrap();

    // Group Age: start=20, end=49, step=10 -> <20 (10), 20-29 (50), 30-39 (90), >49 (60).
    s.execute("pivot.group", json!({"field": "Age", "start": 20, "end": 49, "step": 10})).unwrap();
    assert_eq!(text(&s, "A4"), "<20");
    assert_eq!(val(&s, "B4"), Value::Number(10.0));
    assert_eq!(text(&s, "A5"), "20-29");
    assert_eq!(val(&s, "B5"), Value::Number(50.0));
    assert_eq!(text(&s, "A6"), "30-39");
    assert_eq!(val(&s, "B6"), Value::Number(90.0));
    assert_eq!(text(&s, "A7"), ">49");
    assert_eq!(val(&s, "B7"), Value::Number(60.0));
    assert_eq!(val(&s, "B8"), Value::Number(210.0));

    // Invalid step/range rejected cleanly.
    assert!(s.execute("pivot.group", json!({"field": "Age", "start": 0, "end": 100, "step": 0})).is_err());
    assert!(s.execute("pivot.group", json!({"field": "Age", "start": 100, "end": 10, "step": 5})).is_err());

    // Ungroup restores individual numeric ages.
    // Auto-bounds shorthand (`by: 20`).
    s.execute("pivot.group", json!({"field": "Age", "by": 20})).unwrap();
    assert_eq!(text(&s, "A4"), "15-34");
    assert_eq!(val(&s, "B4"), Value::Number(100.0));

    // Ungroup restores individual numeric ages.
    s.execute("pivot.group", json!({"field": "Age", "by": "none"})).unwrap();
    assert_eq!(pt(&s).rows[0].numeric_group, None);
    assert_eq!(val(&s, "A4"), Value::Number(15.0));
}
#[test]
fn manual_item_grouping_flat_and_with_detail_hierarchy() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();

    // 1. Flat manual group: Coastal = East (415) + West (285) = 700; North stays 135.
    s.execute("pivot.group", json!({"field": "Region", "groups": [{"name": "Coastal", "items": ["East", "West"]}]})).unwrap();
    assert_eq!(text(&s, "A4"), "Coastal");
    assert_eq!(val(&s, "B4"), Value::Number(700.0));
    assert_eq!(text(&s, "A5"), "North");
    assert_eq!(val(&s, "B5"), Value::Number(135.0));
    assert_eq!(val(&s, "B6"), Value::Number(TOTAL));

    // 2. Manual group with keepDetail: true -> creates parent Region2 over detail Region.
    s.execute("pivot.group", json!({"field": "Region", "by": "none"})).unwrap();
    s.execute("pivot.layout", json!({"layout": "tabular", "subtotals": "bottom"})).unwrap();
    s.execute("pivot.group", json!({"field": "Region", "items": ["East", "West"], "name": "Coastal", "keepDetail": true})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows.len(), 2);
    assert_eq!(p.rows[0].header(), "Region2");
    assert_eq!(text(&s, "A4"), "Coastal");
    assert_eq!(text(&s, "B4"), "East");
    assert_eq!(val(&s, "C4"), Value::Number(415.0));
    let coastal_tot = find_row(&s, "Coastal Total").unwrap();
    assert_eq!(val(&s, &CellRef::new(coastal_tot, 2).a1()), Value::Number(700.0));

    // Ungroup collapses Region2 + Region back to ungrouped Region.
    s.execute("pivot.group", json!({"field": "Region2", "by": "none"})).unwrap();
    assert_eq!(pt(&s).rows.len(), 1);
    assert!(pt(&s).rows[0].manual_groups.is_empty());

    // Auto-named shorthand (`items` without `name`) creates "Group1".
    s.execute("pivot.group", json!({"field": "Region", "items": ["East", "North"]})).unwrap();
    assert_eq!(text(&s, "A4"), "Group1");
    assert_eq!(val(&s, "B4"), Value::Number(550.0));
}

#[test]
fn review_high_1_2_numeric_group_validation_nan_overflow_and_fp_drift() {
    use gridcraft_model::{PivotNumericBucket, PivotNumericGroup};

    // High #1: is_valid() must reject ranges exceeding MAX_PIVOT_NUMERIC_BUCKETS or overflowing endpoints.
    let huge = PivotNumericGroup { start: 0.0, end: 1e308, step: 1.0 };
    assert!(!huge.is_valid());
    assert_eq!(huge.bucket_count(), None);
    assert_eq!(huge.bucket_of(1e308), None);

    let overflow_end = PivotNumericGroup { start: 1e308, end: 1.7e308, step: 1e308 };
    assert!(!overflow_end.is_valid());
    assert_eq!(overflow_end.bucket_count(), None);

    let too_many = PivotNumericGroup { start: 0.0, end: 200_000.0, step: 1.0 };
    assert!(!too_many.is_valid());
    assert_eq!(too_many.bucket_count(), None);

    // High #2: non-finite inputs return None instead of Bucket(0).
    let g = PivotNumericGroup { start: 0.0, end: 1.0, step: 0.1 };
    assert!(g.is_valid());
    assert_eq!(g.bucket_of(f64::NAN), None);
    assert_eq!(g.bucket_of(f64::INFINITY), None);
    assert_eq!(g.bucket_of(f64::NEG_INFINITY), None);

    // Medium #5: floating-point boundary drift (0.3 / 0.1 == 2.9999999999999996 -> bucket 3, not 2).
    assert_eq!(g.bucket_of(0.0), Some(PivotNumericBucket::Bucket(0)));
    assert_eq!(g.bucket_of(0.3), Some(PivotNumericBucket::Bucket(3)));
    assert_eq!(g.bucket_of(0.6), Some(PivotNumericBucket::Bucket(6)));
    assert_eq!(g.bucket_of(0.7), Some(PivotNumericBucket::Bucket(7)));
    assert_eq!(g.bucket_of(0.299999999), Some(PivotNumericBucket::Bucket(2)));
}

#[test]
fn review_high_2_3_index_overflow_and_percent_running_total_with_average_and_gaps() {
    // High #2: Index with very large numbers must not overflow to #NUM! when (c/r)*(g/k) stays finite.
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["R", "C", "V"],
                ["R1", "C1", 1e200],
                ["R1", "C2", 3e200],
                ["R2", "C1", 2e200],
                ["R2", "C2", 4e200]
            ]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("insert.pivotTable", json!({"rows": ["R"], "columns": ["C"], "values": ["V"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "index"})).unwrap();
    // (1e200 / 4e200) * (10e200 / 3e200) = 10/12 = 5/6
    assert_close(&val(&s, "B5"), 10.0 / 12.0, "Index stays finite for 1e200 inputs");

    // High #3: % Running Total In with Average must divide by final accumulated running total (not parent Average),
    // and carry forward across empty intermediate cells.
    let mut s2 = Session::new();
    s2.new_workbook();
    s2.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["R", "C", "V"],
                ["A", "X", 10],
                ["B", "Y", 99],
                ["C", "X", 30]
            ]
        }),
    )
    .unwrap();
    s2.execute("selection.set", json!({"range": "A1"})).unwrap();
    s2.execute("insert.pivotTable", json!({"rows": ["R"], "columns": ["C"], "values": [{"field": "V", "func": "average"}]})).unwrap();
    s2.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentRunningTotal", "baseField": "R"})).unwrap();
    // Column X: A=10, B=empty (carries forward 10), C=30 -> running totals 10, 10, 40; final=40.
    // Percentages: A=10/40=0.25, B=10/40=0.25, C=40/40=1.0 (NOT divided by parent Average 20!).
    assert_close(&val(&s2, "B5"), 0.25, "A/X % running total under Average");
    assert_close(&val(&s2, "B6"), 0.25, "B/X carries forward across empty gap");
    assert_close(&val(&s2, "B7"), 1.0, "C/X reaches 100%");
}

#[test]
fn review_high_4_5_and_medium_2_3_4_validation_filters_stale_settings_and_slicers() {
    // High #4: insert.pivotTable rejects invalid `group` and invalid `showAs`, and enforces MAX_AXIS_FIELDS.
    let mut s = sales();
    assert!(s.execute("insert.pivotTable", json!({"rows": [{"field": "Date", "group": "bogus"}], "values": ["Sales"]})).is_err());
    assert!(s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": [{"field": "Sales", "showAs": "bogus"}]})).is_err());

    // Medium #2: value_settings clears stale base_field / base_item when switching back to Normal / PercentOfGrandTotal.
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "differenceFrom", "baseField": "Region", "baseItem": "East"})).unwrap();
    assert_eq!(pt(&s).values[0].base_field, Some(gridcraft_model::PivotBaseField { source_col: "Region".into(), date_group: PivotDateGroup::None }));
    assert!(pt(&s).values[0].base_item.is_some());
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentOfGrandTotal"})).unwrap();
    assert_eq!(pt(&s).values[0].base_field, None);
    assert_eq!(pt(&s).values[0].base_item, None);

    // Medium #3: switching from multi-level date grouping to manual grouping clears orphaned date levels.
    let mut s2 = sales();
    s2.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s2.execute("pivot.group", json!({"field": "Date", "by": ["years", "quarters", "months"]})).unwrap();
    assert_eq!(pt(&s2).rows.len(), 3);
    s2.execute("pivot.group", json!({"field": "Date", "groups": [{"name": "G1", "items": ["1/15/2026"]}]})).unwrap();
    assert_eq!(pt(&s2).rows.len(), 1);
    assert_eq!(pt(&s2).rows[0].date_group, PivotDateGroup::None);
    assert_eq!(pt(&s2).rows[0].manual_groups.len(), 1);

    // High #5: filtering ungrouped detail field alongside keepDetail manual group filters by detail values.
    let mut s3 = sales();
    s3.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s3.execute("pivot.group", json!({"field": "Region", "items": ["East", "West"], "name": "Coastal", "keepDetail": true})).unwrap();
    s3.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();
    let gt_row = find_row(&s3, "Grand Total").unwrap();
    assert_eq!(val(&s3, &CellRef::new(gt_row, 1).a1()), Value::Number(415.0));

    // Medium #4: slicer_tiles reflects numeric and manual groupings.
    let mut s4 = sales();
    s4.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s4.execute("pivot.group", json!({"field": "Region", "groups": [{"name": "Coastal", "items": ["East", "West"]}]})).unwrap();
    let doc = s4.active().unwrap();
    let p = doc.wb.active().unwrap().pivots.last().unwrap();
    let tiles = gridcraft_engine::pivot::slicer_tiles(
        &doc.wb,
        p,
        usize::from(doc.wb.active_sheet.clone()),
        "Region",
        gridcraft_model::PivotSort::Asc,
        gridcraft_model::SlicerCrossFilter::None,
    );
    let labels: Vec<&str> = tiles.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, vec!["Coastal", "North"]);
}

#[test]
fn multi_level_date_base_field_object_and_caption_resolution() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": [{"field": "Date", "group": ["years", "months"]}], "values": ["Sales"]})).unwrap();
    // Object form distinguishes Date(Months) from Date(Years).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "percentRunningTotal", "baseField": {"field": "Date", "dateGroup": "months"}}))
        .unwrap();
    assert_eq!(pt(&s).values[0].base_field, Some(gridcraft_model::PivotBaseField { source_col: "Date".into(), date_group: PivotDateGroup::Months }));
    // String caption "Years" resolves to Date(Years).
    s.execute("pivot.valueSettings", json!({"index": 0, "showAs": "runningTotal", "baseField": "Years"})).unwrap();
    assert_eq!(pt(&s).values[0].base_field, Some(gridcraft_model::PivotBaseField { source_col: "Date".into(), date_group: PivotDateGroup::Years }));
}

#[test]
fn review_r2_high_2_and_medium_5_reloaded_date_filter_and_running_total_overflow() {
    // High #2: reloaded / slicer-created multi-level date filter (field_caption: None,
    // implied level date_group normalized to None) updates in place and clears cleanly.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": [{"field": "Date", "group": ["years", "months"]}], "values": ["Sales"]})).unwrap();
    {
        let doc = s.active_mut().unwrap();
        let wb = std::sync::Arc::make_mut(&mut doc.wb);
        let si = usize::from(wb.active_sheet.clone());
        let p = wb.sheet_mut(si).unwrap().pivots.last_mut().unwrap();
        p.filters.push(gridcraft_model::PivotFilter {
            source_col: "Date".into(),
            selected: Some(vec!["2025".into()]),
            selected_keys: None,
            hidden: false,
            date_group: PivotDateGroup::None,
            numeric_group: None,
            manual_groups: Vec::new(),
            field_caption: None,
            multiple_item_selection: false,
        });
    }
    s.execute("pivot.refresh", json!({})).unwrap();
    // Updating "Years" replaces the existing filter instead of appending a conflicting duplicate.
    s.execute("pivot.filter", json!({"field": "Years", "selected": ["2026"]})).unwrap();
    assert_eq!(pt(&s).filters.len(), 1);
    assert_eq!(pt(&s).filters[0].selected, Some(vec!["2026".into()]));
    let gt_2026 = find_row(&s, "Grand Total").unwrap();
    assert!(matches!(val(&s, &CellRef::new(gt_2026, 1).a1()), Value::Number(n) if n > 0.0));
    // Clearing "Years" removes the filter cleanly instead of leaving it stuck.
    s.execute("pivot.filter", json!({"field": "Years", "selected": null})).unwrap();
    assert!(pt(&s).filters.is_empty());

    // Medium #5: running_total stops on non-finite overflow so a later #DIV/0! does not overwrite #NUM!.
    let mut ov = Session::new();
    ov.execute("file.new", json!({})).unwrap();
    ov.execute(
        "range.setValues",
        json!({
            "range": "A1:B5",
            "values": [
                ["Item", "Val"],
                ["A", 1e308],
                ["B", 1e308],
                ["C", "=1/0"],
                ["D", 10],
            ]
        }),
    )
    .unwrap();
    ov.execute(
        "insert.pivotTable",
        json!({"source": "Sheet1!A1:B5", "rows": ["Item"], "values": [{"field": "Val", "func": "sum", "showAs": "runningTotal"}]}),
    )
    .unwrap();
    let row_b = find_row(&ov, "B").unwrap();
    let row_c = find_row(&ov, "C").unwrap();
    let row_d = find_row(&ov, "D").unwrap();
    assert_eq!(val(&ov, &CellRef::new(row_b, 1).a1()), Value::Error(CellError::Num));
    assert_eq!(val(&ov, &CellRef::new(row_c, 1).a1()), Value::Error(CellError::Num));
    assert_eq!(val(&ov, &CellRef::new(row_d, 1).a1()), Value::Error(CellError::Num));
}

#[test]
fn review_r3_m2_and_m3_values_position_and_stale_filter_cleanup() {
    // M2: replace_axis_group preserves pt.values_position across grouping/ungrouping.
    let mut s = sales();
    s.execute(
        "insert.pivotTable",
        json!({
            "rows": ["Date", "Region"],
            "values": [
                {"field": "Sales", "func": "sum"},
                {"field": "Units", "func": "sum"}
            ]
        }),
    )
    .unwrap();
    // Place Σ Values between Date (0) and Region (1): [Date, Σ Values, Region].
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows", "position": 1})).unwrap();
    assert_eq!(pt(&s).values_position, Some(1));
    // Expanding Date -> [Years, Months] shifts Σ Values past both levels: [Years, Months, Σ Values, Region].
    s.execute("pivot.group", json!({"field": "Date", "by": ["years", "months"]})).unwrap();
    assert_eq!(pt(&s).values_position, Some(2));
    // Ungrouping Date -> [Date] shifts Σ Values back ahead of Region: [Date, Σ Values, Region].
    s.execute("pivot.group", json!({"field": "Date", "by": "none"})).unwrap();
    assert_eq!(pt(&s).values_position, Some(1));

    // Place Σ Values at index 0: [Σ Values, Date, Region]; grouping Date keeps Σ Values at 0.
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "rows", "to": "rows", "position": 0})).unwrap();
    assert_eq!(pt(&s).values_position, Some(0));
    s.execute("pivot.group", json!({"field": "Date", "by": ["years", "months"]})).unwrap();
    assert_eq!(pt(&s).values_position, Some(0));

    // Place Σ Values immediately before the grouped field ([Region, Σ Values, Date]):
    // grouping Date keeps Σ Values ahead of Years/Months at index 1.
    let mut s2 = sales();
    s2.execute(
        "insert.pivotTable",
        json!({
            "rows": ["Region", "Date"],
            "values": [
                {"field": "Sales", "func": "sum"},
                {"field": "Units", "func": "sum"}
            ]
        }),
    )
    .unwrap();
    s2.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows", "position": 1})).unwrap();
    assert_eq!(pt(&s2).values_position, Some(1));
    s2.execute("pivot.group", json!({"field": "Date", "by": ["years", "months"]})).unwrap();
    assert_eq!(pt(&s2).values_position, Some(1));

    // M3: re-grouping [Months] (with Months filter) -> [Years, Months] preserves the filter on Months,
    // while switching to [Years] drops the stale Months filter; ungrouping numeric drops stale numeric filter.
    let mut s3 = sales();
    s3.execute("insert.pivotTable", json!({"rows": [{"field": "Date", "group": "months"}], "values": ["Sales"]})).unwrap();
    s3.execute("pivot.filter", json!({"field": "Date", "selected": ["Jan"]})).unwrap();
    assert_eq!(pt(&s3).filters.len(), 1);
    s3.execute("pivot.group", json!({"field": "Date", "by": ["years", "months"]})).unwrap();
    assert_eq!(pt(&s3).filters.len(), 1);
    assert_eq!(pt(&s3).filter_group(&pt(&s3).filters[0]), PivotDateGroup::Months);
    s3.execute("pivot.group", json!({"field": "Date", "by": "years"})).unwrap();
    assert!(pt(&s3).filters.is_empty(), "stale Months filter must be dropped when switching to Years");

    let mut s4 = sales();
    s4.execute("insert.pivotTable", json!({"rows": ["Sales"], "values": ["Units"]})).unwrap();
    s4.execute("pivot.group", json!({"field": "Sales", "start": 0.0, "end": 500.0, "step": 100.0})).unwrap();
    s4.execute("pivot.filter", json!({"field": "Sales", "selected": ["0-100"]})).unwrap();
    assert_eq!(pt(&s4).filters.len(), 1);
    s4.execute("pivot.group", json!({"field": "Sales", "by": "none"})).unwrap();
    assert!(pt(&s4).filters.is_empty(), "stale numeric filter must be dropped on ungroup");
}

#[test]
fn review_r4_m1_and_m2_captioned_layout_props_and_multi_same_typed_filter() {
    // M1: pivot.subtotals, pivot.reportLayout (repeatLabels), and pivot.blankRows target
    // captioned & multi-level grouped axis chips via axis_field instead of only source_col.
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date", "Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": ["years", "quarters", "months"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Region", "items": ["East"], "name": "Coastal", "keepDetail": true})).unwrap();
    // rows = [Years (Date), Quarters (Date), Date (Months), Region2 (Region manual), Region].
    let res = s.execute("pivot.subtotals", json!({"field": "Quarters", "subtotal": false})).unwrap();
    assert_eq!(res["field"], json!("Quarters"));
    assert_eq!(pt(&s).rows[0].subtotal, None);
    assert_eq!(pt(&s).rows[1].subtotal, Some(false));
    assert_eq!(pt(&s).rows[2].subtotal, None);
    assert_eq!(pt(&s).rows[3].subtotal, None);
    assert_eq!(pt(&s).rows[4].subtotal, None);

    // Targeting uncaptioned leaf "Date" hits index 2 (not index 0 "Years").
    s.execute("pivot.reportLayout", json!({"field": "Date", "repeatLabels": true})).unwrap();
    assert!(!pt(&s).rows[0].repeat_labels);
    assert!(!pt(&s).rows[1].repeat_labels);
    assert!(pt(&s).rows[2].repeat_labels);

    // Targeting captioned manual group "Region2" hits index 3 (not index 4 "Region").
    s.execute("pivot.blankRows", json!({"field": "Region2", "blankRows": true})).unwrap();
    assert!(!pt(&s).rows[0].insert_blank_row);
    assert!(!pt(&s).rows[1].insert_blank_row);
    assert!(!pt(&s).rows[2].insert_blank_row);
    assert!(pt(&s).rows[3].insert_blank_row);
    assert!(!pt(&s).rows[4].insert_blank_row);

    // M2: pivot.filter on multi_same fields runs typed inferred_keys AND hydrates selected on keys-only calls.
    let mut m = Session::new();
    m.new_workbook();
    m.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Code", "Sales"],
            [100, 10],
            ["100", 20],
            [null, 30],
            ["(blank)", 40],
            ["Other", 50],
        ]}),
    )
    .unwrap();
    // Ensure A3 is stored as text "100" rather than coerced to number 100.
    m.execute("cell.set", json!({"cell": "A3", "input": "'100"})).unwrap();
    m.execute("insert.pivotTable", json!({"source": "Sheet1!A1:B6", "rows": ["Code"], "values": ["Sales"]})).unwrap();
    // Manual group with keepDetail: true -> multi_same = true (Code2 + ungrouped detail Code).
    m.execute("pivot.group", json!({"field": "Code", "items": ["Other"], "name": "Misc", "keepDetail": true})).unwrap();
    assert_eq!(pt(&m).rows.len(), 2);

    // Typed numeric filter [100] must match only numeric 100 (Sales = 10), not text "100" (Sales = 20).
    m.execute("pivot.filter", json!({"field": "Code", "selected": [100]})).unwrap();
    let fl = &pt(&m).filters[0];
    assert!(fl.selected_keys.is_some(), "multi_same typed numeric filter must populate selected_keys");
    let gt_row = find_row(&m, "Grand Total").unwrap();
    assert_eq!(val(&m, &CellRef::new(gt_row, 1).a1()), Value::Number(10.0));

    // Typed null filter [null] must match only actual blank (Sales = 30), not literal "(blank)" (Sales = 40).
    m.execute("pivot.filter", json!({"field": "Code", "selected": [null]})).unwrap();
    assert_eq!(pt(&m).filters[0].selected_keys.as_deref(), Some(&["\0b".to_string()][..]));
    let gt_row = find_row(&m, "Grand Total").unwrap();
    assert_eq!(val(&m, &CellRef::new(gt_row, 1).a1()), Value::Number(30.0));

    // Keys-only filter (selected omitted) must hydrate selected labels so Clear Filter / moves keep it.
    m.execute("pivot.filter", json!({"field": "Code", "selected": null})).unwrap();
    m.execute("pivot.filter", json!({"field": "Code", "keys": ["\0b"]})).unwrap();
    assert_eq!(pt(&m).filters[0].selected.as_deref(), Some(&["(blank)".to_string()][..]));
    assert_eq!(pt(&m).filters[0].selected_keys.as_deref(), Some(&["\0b".to_string()][..]));
    let gt_row = find_row(&m, "Grand Total").unwrap();
    assert_eq!(val(&m, &CellRef::new(gt_row, 1).a1()), Value::Number(30.0));
}

/// Neon R7 H1: stored `+/-` toggles name the axis level by its header, so toggling a multi-level
/// date level (`Years`/`Quarters`/`Date`) or a `keepDetail` manual group (`Region2`/`Region`)
/// collapses that level and not the first field sharing its source column. R7 M2: re-applying a
/// manual grouping unchanged (Grouping dialog OK) keeps its collapsed groups.
#[test]
fn review_r7_h1_toggles_name_grouped_levels_and_m2_reapplied_groups_keep_collapse() {
    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Date"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Date", "by": ["years", "quarters", "months"]})).unwrap();
    let p = pt(&s);
    let headers: Vec<&str> = p.rows.iter().map(|f| f.header()).collect();
    assert_eq!(headers, ["Years", "Quarters", "Date"]);
    let toggles = p.toggles.as_slice().to_vec();
    assert!(toggles.iter().any(|t| t.field == "Years"), "{toggles:?}");
    assert!(toggles.iter().any(|t| t.field == "Quarters"), "{toggles:?}");
    assert!(toggles.iter().all(|t| t.field != "Date"), "the innermost level has no toggle and no toggle names the source column: {toggles:?}");
    let q = toggles.iter().find(|t| t.field == "Quarters").unwrap().clone();
    s.execute("pivot.collapse", json!({"field": q.field, "items": [q.item], "collapse": true})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows[1].collapsed_items, vec![q.item.clone()], "the Quarters toggle collapses the Quarters level");
    assert!(p.rows[0].collapsed_items.is_empty() && p.rows[2].collapsed_items.is_empty(), "other levels untouched: {:?}", p.rows);

    let mut s = sales();
    s.execute("insert.pivotTable", json!({"rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.group", json!({"field": "Region", "groups": [{"name": "Coastal", "items": ["East", "West"]}], "keepDetail": true})).unwrap();
    let p = pt(&s);
    let headers: Vec<&str> = p.rows.iter().map(|f| f.header()).collect();
    assert_eq!(headers, ["Region2", "Region"]);
    let coastal = p.toggles.as_slice().iter().find(|t| t.item == "Coastal").unwrap().clone();
    assert_eq!(coastal.field, "Region2", "the manual group level's toggle names its caption");
    s.execute("pivot.collapse", json!({"field": coastal.field, "items": [coastal.item], "collapse": true})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows[0].collapsed_items, ["Coastal"]);
    assert!(p.rows[1].collapsed_items.is_empty(), "the detail level must not take the group's collapse");

    s.execute("pivot.group", json!({"field": "Region2", "groups": [{"name": "Coastal", "items": ["East", "West"]}]})).unwrap();
    let p = pt(&s);
    assert_eq!(p.rows.len(), 2, "re-applying the groups keeps the detail level");
    assert_eq!(p.rows[0].caption.as_deref(), Some("Region2"));
    assert_eq!(p.rows[0].collapsed_items, ["Coastal"], "unchanged groups keep their collapse");
    s.execute("pivot.group", json!({"field": "Region2", "groups": [{"name": "Coastal", "items": ["East"]}]})).unwrap();
    assert!(pt(&s).rows[0].collapsed_items.is_empty(), "changed groups drop stale collapse");
}
