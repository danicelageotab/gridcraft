//! Neon R7 review regressions (GEOAPP-1893) and GEOAPP-1896 Values-pane parity:
//! - H1: right-click actions target the grouped level under the pointer (multi-level dates by
//!   header and axis index), and numeric/manual groups offer Ungroup.
//! - M1: Show Values As sets a valid base item; Value Field Settings has Base Field / Base Item.
//! - M2: the Grouping dialog folds multi-level fields into one entry, keeps numeric and manual
//!   groupings, and reads a staged `More Date Grouping` (`by: [...]`) back.
//! - Parity: the Values chip menu offers every summary function and Show Values As mode.

use crate::common::os_harness;
use egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use gridcraft_engine::Session;
use gridcraft_engine::core::CellRef;
use gridcraft_engine::model::{PivotBaseField, PivotBaseItem, PivotDateGroup, PivotFunc, PivotNumericGroup, PivotShowAs, PivotTable};
use gridcraft_ui_egui::{SheetApp, grid::Geo};
use serde_json::json;

/// OrderDate (Jan–Apr 2025, a date format), Region, Category, Sales.
fn session() -> Session {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["OrderDate", "Region", "Category", "Sales"],
            [45658, "East", "Bikes", 100],
            [45689, "East", "Gear", 200],
            [45720, "West", "Bikes", 300],
            [45751, "West", "Gear", 400]
        ]}),
    )
    .unwrap();
    s.execute("home.numberFormat", json!({"range": "A2:A5", "code": "yyyy-mm-dd"})).unwrap();
    s
}

fn with_pivot(rows: &[&str], group: Option<serde_json::Value>) -> Harness<'static, SheetApp> {
    let mut s = session();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:D5", "destination": "Sheet1!F2", "rows": rows, "values": ["Sales"]})).unwrap();
    if let Some(g) = group {
        s.execute("pivot.group", g).unwrap();
    }
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);
    h
}

fn pivot(h: &Harness<'_, SheetApp>) -> PivotTable {
    h.state().session.active().unwrap().wb.active().unwrap().pivots[0].clone()
}

fn right_click(h: &mut Harness<'_, SheetApp>, cell: &str) {
    let pos = {
        let app = h.state();
        let sh = app.session.active().unwrap().wb.active().unwrap();
        let geo = Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
        geo.mirror_rect(geo.cell_rect(sh, CellRef::parse(cell).unwrap())).center()
    };
    click_pos(h, pos, PointerButton::Secondary);
}

fn click_pos(h: &mut Harness<'_, SheetApp>, pos: Pos2, button: PointerButton) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SheetApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn hover(h: &mut Harness<'_, SheetApp>, label: &str) {
    h.get_by_label(label).hover();
    h.run_steps(3);
}

fn has(h: &Harness<'_, SheetApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn dialog_values(h: &Harness<'_, SheetApp>) -> serde_json::Map<String, serde_json::Value> {
    h.state().dialog.as_ref().expect("dialog open").values.clone()
}

fn set_dialog(h: &mut Harness<'_, SheetApp>, key: &str, v: serde_json::Value) {
    h.state_mut().dialog.as_mut().unwrap().values.insert(key.into(), v);
}

fn ok(h: &mut Harness<'_, SheetApp>) {
    h.get_by_label_contains("OK").click();
    h.run_steps(3);
    assert!(h.state().dialog.is_none(), "dialog must close on OK: {:?}", h.state().message);
}

#[test]
fn pivot_r7_h1_context_menu_acts_on_the_date_level_under_the_pointer() {
    let mut h = with_pivot(&["OrderDate"], Some(json!({"field": "OrderDate", "by": ["years", "quarters"]})));
    let headers: Vec<String> = pivot(&h).rows.iter().map(|f| f.header().to_string()).collect();
    assert_eq!(headers, ["Years", "OrderDate"]);

    // F3 is the Years item "2025": Collapse Entire Field must collapse Years, not the
    // uncaptioned Quarters level that shares the OrderDate source column.
    right_click(&mut h, "F3");
    assert!(has(&h, "Ungroup"), "a date-grouped level offers Ungroup");
    click(&mut h, "Collapse Entire Field");
    let p = pivot(&h);
    assert_eq!(p.rows[0].collapsed_items, ["2025"], "{:?}", p.rows);
    assert!(p.rows[1].collapsed_items.is_empty(), "{:?}", p.rows);
    assert!(p.toggles.as_slice().iter().all(|t| t.field == "Years"), "toggles name the level: {:?}", p.toggles.as_slice());

    right_click(&mut h, "F3");
    click(&mut h, "Expand Entire Field");
    assert!(pivot(&h).rows[0].collapsed_items.is_empty());

    // Remove "Years" removes that level by index, not every OrderDate level.
    right_click(&mut h, "F3");
    click(&mut h, "Remove \"Years\"");
    let p = pivot(&h);
    assert_eq!(p.rows.len(), 1, "{:?}", p.rows);
    assert_eq!(p.rows[0].date_group, PivotDateGroup::Quarters);
}

#[test]
fn pivot_r7_h1_numeric_and_manual_groups_offer_ungroup() {
    let mut h = with_pivot(&["Sales"], Some(json!({"field": "Sales", "start": 0, "end": 500, "step": 100})));
    right_click(&mut h, "F3");
    assert!(has(&h, "Ungroup"), "a numeric-grouped field offers Ungroup");
    click(&mut h, "Ungroup");
    assert_eq!(pivot(&h).rows[0].numeric_group, None);

    let mut h = with_pivot(&["Region"], Some(json!({"field": "Region", "groups": [{"name": "Coastal", "items": ["East", "West"]}]})));
    right_click(&mut h, "F3");
    assert!(has(&h, "Ungroup"), "a manually grouped field offers Ungroup");
    click(&mut h, "Ungroup");
    assert!(pivot(&h).rows[0].manual_groups.is_empty());
}

#[test]
fn pivot_r7_m1_show_values_as_sets_a_base_item_and_the_dialog_edits_base_field_and_item() {
    let mut h = with_pivot(&["Region"], None);
    // G3 is East's Sum of Sales.
    right_click(&mut h, "G3");
    click(&mut h, "Show Values As");
    click(&mut h, "Difference From");
    let v = &pivot(&h).values[0];
    assert_eq!(v.show_as, PivotShowAs::DifferenceFrom);
    assert_eq!(v.base_item, Some(PivotBaseItem::Previous), "an unset base item defaults to (previous), never the invalid sentinel");

    h.state_mut().run_or_alert("pivot.valueSettings", json!({}));
    h.run_steps(2);
    let vals = dialog_values(&h);
    assert_eq!(vals["baseField"], json!("Region"), "defaults to the first Rows field");
    assert_eq!(vals["baseItem"], json!("(previous)"));
    h.state_mut().dialog.as_mut().unwrap().tab = "Show Values As".into();
    h.run_steps(2);
    assert!(has(&h, "Base field:") && has(&h, "Base item:"), "Show Values As tab shows Base Field / Base Item");
    set_dialog(&mut h, "baseItem", json!("East"));
    ok(&mut h);
    let v = &pivot(&h).values[0];
    assert_eq!(v.base_field, Some(PivotBaseField { source_col: "Region".into(), date_group: PivotDateGroup::None }));
    assert_eq!(v.base_item, Some(PivotBaseItem::Item("East".into())));

    // Switching to a base-item mode from the dialog with nothing chosen sends (previous).
    h.state_mut().run_or_alert("pivot.valueSettings", json!({}));
    h.run_steps(2);
    set_dialog(&mut h, "showAs", json!("normal"));
    ok(&mut h);
    assert_eq!(pivot(&h).values[0].base_item, None);
    h.state_mut().run_or_alert("pivot.valueSettings", json!({}));
    h.run_steps(2);
    set_dialog(&mut h, "showAs", json!("percentOf"));
    ok(&mut h);
    let v = &pivot(&h).values[0];
    assert_eq!(v.show_as, PivotShowAs::PercentOf);
    assert_eq!(v.base_item, Some(PivotBaseItem::Previous));
    assert!(v.base_field.is_some());
}

#[test]
fn pivot_base_item_uses_the_source_label_even_when_it_matches_a_translation_key() {
    let mut s = session();
    s.execute("cell.set", json!({"cell": "B2", "input": "Save"})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:D5", "destination": "Sheet1!F2", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.valueSettings", json!({"showAs": "differenceFrom", "baseField": "Region", "baseItem": "Save"})).unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.state_mut().run("app.language.set", json!({"language": "es"})).unwrap();
    h.state_mut().run_or_alert("pivot.valueSettings", json!({}));
    h.state_mut().dialog.as_mut().unwrap().tab = "Show Values As".into();
    h.run_steps(2);
    assert!(h.get_all_by_role(egui::accesskit::Role::ComboBox).any(|n| n.value().as_deref() == Some("Save")));
}

#[test]
fn pivot_r7_m2_grouping_dialog_folds_levels_and_keeps_numeric_and_manual_groups() {
    // Multi-level dates: one OrderDate entry with both levels, opened from either level.
    let mut h = with_pivot(&["OrderDate", "Region"], Some(json!({"field": "OrderDate", "by": ["years", "quarters"]})));
    h.state_mut().run_or_alert("pivot.group", json!({"field": "Years"}));
    h.run_steps(2);
    let fields: Vec<String> =
        h.state().dialog.as_ref().unwrap().result.as_ref().unwrap().as_array().unwrap().iter().map(|e| e["field"].to_string()).collect();
    assert_eq!(fields, ["\"OrderDate\"", "\"Region\""], "multi-level date levels fold into one entry");
    let vals = dialog_values(&h);
    assert_eq!(vals["field"], json!("OrderDate"));
    assert_eq!(vals["mode"], json!("date"));
    assert_eq!(vals["by"], json!(["years", "quarters"]));
    ok(&mut h);
    let p = pivot(&h);
    assert_eq!(p.rows.iter().map(|f| f.date_group).collect::<Vec<_>>(), [PivotDateGroup::Years, PivotDateGroup::Quarters, PivotDateGroup::None]);

    // Numeric groups open with their range and OK keeps it.
    let ng = PivotNumericGroup { start: 0.0, end: 500.0, step: 100.0 };
    let mut h = with_pivot(&["Sales"], Some(json!({"field": "Sales", "start": 0, "end": 500, "step": 100})));
    h.state_mut().run_or_alert("pivot.group", json!({}));
    h.run_steps(2);
    let vals = dialog_values(&h);
    assert_eq!(
        (vals["mode"].clone(), vals["start"].clone(), vals["end"].clone(), vals["step"].clone()),
        (json!("numeric"), json!("0"), json!("500"), json!("100"))
    );
    ok(&mut h);
    assert_eq!(pivot(&h).rows[0].numeric_group, Some(ng), "numeric grouping must not turn into months");

    // keepDetail manual groups: one Region entry; OK keeps both levels and the collapse.
    let mut h =
        with_pivot(&["Region"], Some(json!({"field": "Region", "groups": [{"name": "Coastal", "items": ["East", "West"]}], "keepDetail": true})));
    h.state_mut().run_or_alert("pivot.collapse", json!({"field": "Region2", "items": ["Coastal"], "collapse": true}));
    h.run_steps(2);
    h.state_mut().run_or_alert("pivot.group", json!({"field": "Region2"}));
    h.run_steps(2);
    assert_eq!(h.state().dialog.as_ref().unwrap().result.as_ref().unwrap().as_array().unwrap().len(), 1);
    assert_eq!(dialog_values(&h)["mode"], json!("manual"));
    ok(&mut h);
    let p = pivot(&h);
    assert_eq!(p.rows.iter().map(|f| f.header().to_string()).collect::<Vec<_>>(), ["Region2", "Region"]);
    assert_eq!(p.rows[0].manual_groups.len(), 1);
    assert_eq!(p.rows[0].collapsed_items, ["Coastal"]);
}

#[test]
fn pivot_r7_m2_grouping_dialog_reads_a_staged_more_date_grouping() {
    let mut h = with_pivot(&["OrderDate"], None);
    click(&mut h, "Defer Layout Update");
    click(&mut h, "OrderDate ▾");
    hover(&mut h, "More Date Grouping");
    click(&mut h, "Years + Quarters + Months");
    assert_eq!(pivot(&h).rows.len(), 1, "staged, not applied");
    assert!(has(&h, "Years ▾") && has(&h, "Quarters ▾"), "the preview shows the staged levels");

    click(&mut h, "OrderDate ▾");
    click(&mut h, "Group…");
    let d = h.state().dialog.as_ref().unwrap();
    assert_eq!(d.result.as_ref().unwrap().as_array().unwrap().len(), 1, "staged levels fold into one entry");
    assert_eq!(d.values["by"], json!(["years", "quarters", "months"]));
    assert_eq!(d.values["mode"], json!("date"));
    ok(&mut h);
    click(&mut h, "Update");
    let p = pivot(&h);
    assert_eq!(p.rows.iter().map(|f| f.date_group).collect::<Vec<_>>(), [PivotDateGroup::Years, PivotDateGroup::Quarters, PivotDateGroup::Months]);
}

#[test]
fn pivot_grouping_dialog_keeps_auto_bounds_and_explicit_values_when_reopened() {
    let mut h = with_pivot(&["Sales"], None);
    click(&mut h, "Defer Layout Update");
    click(&mut h, "Sales ▾");
    click(&mut h, "Group…");
    set_dialog(&mut h, "end", json!("500"));
    set_dialog(&mut h, "step", json!("100"));
    ok(&mut h);
    assert_eq!(pivot(&h).rows[0].numeric_group, None, "the grouping is staged, not applied");

    click(&mut h, "Sales ▾");
    click(&mut h, "Group…");
    let vals = dialog_values(&h);
    assert_eq!((&vals["mode"], &vals["start"], &vals["end"], &vals["step"]), (&json!("numeric"), &json!(""), &json!("500"), &json!("100")));
    ok(&mut h);
    click(&mut h, "Update");
    assert_eq!(pivot(&h).rows[0].numeric_group, Some(PivotNumericGroup { start: 100.0, end: 500.0, step: 100.0 }));
}

const TOP_FUNCS: [&str; 6] =
    ["Summarize by Sum", "Summarize by Count", "Summarize by Distinct Count", "Summarize by Average", "Summarize by Max", "Summarize by Min"];
const MORE_FUNCS: [&str; 6] = ["Product", "Count Numbers", "StdDev", "StdDevp", "Var", "Varp"];
const TOP_SHOW_AS: [&str; 4] = ["Show as No Calculation", "Show as % of Grand Total", "Show as Running Total", "Show as Rank"];
const MORE_SHOW_AS: [&str; 11] = [
    "% of Column Total",
    "% of Row Total",
    "% of Parent Row Total",
    "% of Parent Column Total",
    "% of Parent Total",
    "Difference From (Previous)",
    "% Difference From (Previous)",
    "% Of (Previous)",
    "% Running Total In",
    "Rank Smallest to Largest",
    "Index",
];

#[test]
fn pivot_values_chip_menu_offers_every_summary_function_and_show_values_as_mode() {
    let mut h = with_pivot(&["Region"], None);
    click(&mut h, "Sum of Sales ▾");
    for label in TOP_FUNCS.iter().chain(&TOP_SHOW_AS) {
        assert!(has(&h, label), "Values menu missing `{label}`");
    }
    hover(&mut h, "More Summarize By");
    for label in MORE_FUNCS {
        assert!(has(&h, label), "More Summarize By missing `{label}`");
    }
    click(&mut h, "StdDevp");
    assert_eq!(pivot(&h).values[0].func, PivotFunc::StdDevP);

    click(&mut h, "StdDevp of Sales ▾");
    hover(&mut h, "More Show Values As");
    for label in MORE_SHOW_AS {
        assert!(has(&h, label), "More Show Values As missing `{label}`");
    }
    assert_eq!(TOP_FUNCS.len() + MORE_FUNCS.len(), PivotFunc::ALL.len(), "every summary function is offered");
    assert_eq!(TOP_SHOW_AS.len() + MORE_SHOW_AS.len(), PivotShowAs::ALL.len(), "every Show Values As mode is offered");
}

#[test]
fn pivot_calculated_values_chip_menu_offers_every_function_but_distinct_count() {
    let mut s = session();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:D5", "destination": "Sheet1!F2", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("pivot.calculatedField", json!({"name": "Double", "formula": "=Sales*2"})).unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);
    click(&mut h, "Sum of Double ▾");
    let top = TOP_FUNCS.iter().filter(|l| has(&h, l)).count();
    assert!(!has(&h, "Summarize by Distinct Count"));
    hover(&mut h, "More Summarize By");
    let more = MORE_FUNCS.iter().filter(|l| has(&h, l)).count();
    assert_eq!(top + more, PivotFunc::ALL.len() - 1, "calculated fields get every function except Distinct Count");
}
