//! Integration tests for PivotTable `report_toggles` across Compact, Outline, and Tabular layouts.

use gridcraft_engine::Session;
use gridcraft_engine::pivot::report_toggles;
use serde_json::json;

#[test]
fn report_toggles_locate_row_and_column_parents_across_layouts() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Category", "Year", "Quarter", "Sales"],
                ["East", "Bikes", "2025", "Q1", 100],
                ["East", "Gear", "2025", "Q2", 200],
                ["West", "Bikes", "2026", "Q1", 300],
                ["West", "Gear", "2026", "Q2", 400]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:E5",
            "destination": "Sheet1!G2",
            "rows": ["Region", "Category"],
            "columns": ["Year", "Quarter"],
            "values": ["Sales"]
        }),
    )
    .unwrap();

    for layout in ["compact", "outline", "tabular"] {
        s.execute("pivot.layout", json!({"layout": layout})).unwrap();
        let d = s.active().unwrap();
        let si = d.wb.active_sheet();
        let pt = &d.wb.active().unwrap().pivots[0];
        let toggles = report_toggles(&d.wb, pt, si).unwrap();
        assert!(toggles.iter().any(|t| t.field == "Region" && t.item == "East" && !t.collapsed), "{layout}: missing East toggle");
        assert!(toggles.iter().any(|t| t.field == "Region" && t.item == "West" && !t.collapsed), "{layout}: missing West toggle");
        assert!(toggles.iter().any(|t| t.field == "Year" && t.item == "2025" && !t.collapsed), "{layout}: missing 2025 toggle");
        assert!(toggles.iter().any(|t| t.field == "Year" && t.item == "2026" && !t.collapsed), "{layout}: missing 2026 toggle");
        // Leaf fields (Category, Quarter) must not get +/- toggles.
        assert!(toggles.iter().all(|t| t.field != "Category" && t.field != "Quarter"), "{layout}: leaf field got toggle");
    }

    // Collapse East and verify its toggle flips to collapsed = true, then expand it back.
    s.execute("pivot.layout", json!({"layout": "compact"})).unwrap();
    s.execute("pivot.collapse", json!({"field": "Region", "items": ["East"], "collapse": true})).unwrap();
    let d = s.active().unwrap();
    let si = d.wb.active_sheet();
    let pt = &d.wb.active().unwrap().pivots[0];
    let toggles = report_toggles(&d.wb, pt, si).unwrap();
    let east = toggles.iter().find(|t| t.field == "Region" && t.item == "East").unwrap();
    assert!(east.collapsed, "collapsed parent must keep its + toggle");
    s.execute("pivot.collapse", json!({"field": "Region", "items": ["East"], "collapse": false})).unwrap();
    let d = s.active().unwrap();
    let si = d.wb.active_sheet();
    let pt = &d.wb.active().unwrap().pivots[0];
    let toggles = report_toggles(&d.wb, pt, si).unwrap();
    let east = toggles.iter().find(|t| t.field == "Region" && t.item == "East").unwrap();
    assert!(!east.collapsed, "re-expanded parent must flip back to - toggle");
}
