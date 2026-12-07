//! A number stored as text gets Excel's green corner and a warning button whose menu converts it (#1994).

use egui_kittest::kittest::Queryable as _;
use gridcraft_engine::Session;
use gridcraft_ui_egui::SheetApp;
use serde_json::json;

type Harness = egui_kittest::Harness<'static, SheetApp>;

fn harness(active: &str) -> Harness {
    let mut s = Session::new();
    s.new_workbook();
    s.execute("cell.set", json!({"cell": "B2", "input": "'123"})).unwrap();
    s.execute("cell.set", json!({"cell": "B3", "input": "'abc"})).unwrap();
    s.execute("selection.set", json!({"cell": active})).unwrap();
    let mut h = crate::common::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(
        |ui, app: &mut SheetApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        crate::common::app(s),
    );
    h.run_steps(4);
    h
}

#[test]
fn the_warning_button_converts_a_number_stored_as_text() {
    let mut h = harness("B2");
    h.get_by_label("Error checking options").click();
    h.run_steps(3);
    h.get_by_label("Convert to Number").click();
    h.run_steps(3);
    let v = h.state_mut().session.execute("cell.get", json!({"cell": "B2"})).unwrap()["value"].clone();
    assert_eq!(v, json!(123.0));
    assert!(h.query_by_label("Error checking options").is_none(), "the button goes once the number is a number");
}

#[test]
fn text_that_is_not_a_number_gets_no_button() {
    let h = harness("B3");
    assert!(h.query_by_label("Error checking options").is_none());
}

#[test]
fn pivot_table_percent_text_cell_gets_no_warning_button() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [["Asset", "RawRisk"], ["Truck 1", 0.1772]]})).unwrap();
    s.execute("cell.set", json!({"cell": "C1", "input": "Collision risk"})).unwrap();
    s.execute("cell.set", json!({"cell": "C2", "input": "=TEXT(B2,\"#,##0.00%\")"})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "A1:C2", "destination": "E1", "rows": ["Asset", "Collision risk"], "layout": "tabular"}))
        .unwrap();
    let pct_cell = {
        let d = s.doc().unwrap();
        let sh = d.wb.active().unwrap();
        let report = sh.pivots[0].last_range.expect("pivot rendered");
        sh.cells
            .iter_range(report)
            .find(|(_, cell)| cell.value == gridcraft_engine::core::Value::text("17.72%"))
            .map(|(c, _)| c.a1())
            .expect("pivot percent text cell")
    };
    s.execute("selection.set", json!({"cell": pct_cell})).unwrap();
    let mut h = crate::common::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(
        |ui, app: &mut SheetApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        crate::common::app(s),
    );
    h.run_steps(4);
    assert!(h.query_by_label("Error checking options").is_none(), "PivotTable cells must not show the Number Stored as Text button");
}
