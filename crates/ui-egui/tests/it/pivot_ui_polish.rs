//! Integration tests for PivotTable UI polish (M14, M15, M16):
//! - Insert > PivotChart and Table Design > Summarize with PivotTable ribbon buttons
//! - Calculated Field dialog: field picker, insert field, edit existing, and delete
//! - PivotTable Fields pane: Close button, field Search box, Defer Layout Update + Update,
//!   and outer scroll area on short viewports.

use egui::{Event, Modifiers, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use gridcraft_engine::Session;
use gridcraft_engine::model::PivotTable;
use serde_json::json;

use crate::common::{self, Harness};

fn sales_session() -> Session {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({"range": "A1", "values": [
            ["Region", "Quarter", "Sales", "Units", "Unit Price"],
            ["East", "Q1", 100, 10, 10],
            ["East", "Q2", 200, 20, 10],
            ["West", "Q1", 150, 15, 10]
        ]}),
    )
    .unwrap();
    s
}

fn pivot_session() -> Session {
    let mut s = sales_session();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E4", "destination": "Sheet1!G3", "rows": ["Region"], "values": ["Sales"]})).unwrap();
    s.execute("selection.set", json!({"cell": "G3"})).unwrap();
    s
}

fn harness(s: Session) -> Harness {
    common::os_harness(s, egui::os::OperatingSystem::Windows)
}

fn pivot(h: &Harness) -> &PivotTable {
    &h.state().session.active().unwrap().wb.active().unwrap().pivots[0]
}

fn click(h: &mut Harness, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn click_ribbon_tab(h: &mut Harness, label: &str) {
    let node = h
        .query_all_by_label(label)
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap_or_else(|| panic!("ribbon tab {label:?} not found"));
    node.click();
    h.run_steps(3);
}

fn dialog_delete_disabled(h: &Harness) -> bool {
    h.query_all_by_label("Delete")
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .expect("dialog Delete button not found")
        .accesskit_node()
        .is_disabled()
}

fn click_dialog_delete(h: &mut Harness) {
    let node = h.query_all_by_label("Delete").max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).expect("dialog Delete button not found");
    node.click();
    h.run_steps(3);
}

#[test]
fn insert_ribbon_pivot_chart_button_creates_a_linked_pivot_chart() {
    let mut h = harness(pivot_session());
    click_ribbon_tab(&mut h, "Insert");
    assert!(h.query_by_label("PivotChart").is_some());
    click(&mut h, "PivotChart");
    let charts = &h.state().session.active().unwrap().wb.active().unwrap().charts;
    assert_eq!(charts.len(), 1);
    assert!(charts[0].pivot.is_some(), "Insert > PivotChart must create a PivotChart bound to the selected PivotTable");
}

#[test]
fn insert_ribbon_pivot_chart_without_pivot_surfaces_an_error() {
    let mut h = harness(sales_session());
    click_ribbon_tab(&mut h, "Insert");
    click(&mut h, "PivotChart");
    assert!(h.state().message.is_some() || h.state().toast.is_some(), "clicking PivotChart with no PivotTable must alert the user");
}

#[test]
fn table_design_summarize_with_pivottable_creates_a_pivot_from_the_table() {
    let mut s = sales_session();
    s.execute("selection.set", json!({"range": "A1:E4"})).unwrap();
    s.execute("insert.table", json!({"name": "SalesTbl"})).unwrap();
    s.execute("selection.set", json!({"cell": "B2"})).unwrap();
    let mut h = harness(s);

    click(&mut h, "Table Design");
    assert!(h.query_by_label("Summarize with PivotTable").is_some());
    click(&mut h, "Summarize with PivotTable");

    let doc = h.state().session.active().unwrap();
    let sh = doc.wb.active().unwrap();
    assert_eq!(sh.pivots.len(), 1, "Summarize with PivotTable must create a PivotTable on the active new sheet");
    assert_eq!(sh.pivots[0].source, "SalesTbl");
    assert!(h.query_by_label("PivotTable Fields").is_some(), "new PivotTable opens the Fields pane");
}

#[test]
fn calculated_field_dialog_inserts_fields_edits_existing_and_deletes() {
    let mut h = harness(pivot_session());
    click(&mut h, "Calculated Field…");
    assert!(h.state().dialog.as_ref().is_some_and(|d| d.name == "pivotCalculatedField"));
    h.check_accessibility();

    // Initially Delete is disabled for a new field name.
    assert!(dialog_delete_disabled(&h));

    // Select a field with a space and click Insert Field: replaces default `= 0` with `'Unit Price'`.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Unit Price").click();
    h.run_steps(2);
    click(&mut h, "Insert Field");
    assert_eq!(h.state().dialog.as_ref().unwrap().values["formula"], json!("='Unit Price'"));

    // Create a calculated field via Add (dialog stays open).
    {
        let d = h.state_mut().dialog.as_mut().unwrap();
        d.values.insert("name".into(), json!("Margin"));
        d.values.insert("formula".into(), json!("=Sales - Units"));
    }
    h.run_steps(2);
    click(&mut h, "Add");
    assert!(h.state().dialog.is_some(), "Add keeps the Calculated Field dialog open");
    assert_eq!(pivot(&h).calculated_fields.len(), 1);
    assert_eq!(pivot(&h).calculated_fields[0].name, "Margin");
    assert_eq!(pivot(&h).calculated_fields[0].formula, "=Sales - Units");

    // Existing field is now recognized: Modify and Delete are active.
    assert!(h.query_by_label("Modify").is_some());
    assert!(!dialog_delete_disabled(&h));

    // Modify the existing calculated field formula.
    {
        let d = h.state_mut().dialog.as_mut().unwrap();
        d.values.insert("formula".into(), json!("=(Sales - Units) / Units"));
    }
    h.run_steps(2);
    click(&mut h, "Modify");
    assert_eq!(pivot(&h).calculated_fields.len(), 1);
    assert_eq!(pivot(&h).calculated_fields[0].formula, "=(Sales - Units) / Units");

    // Pick another field via dropdown: switch to (New field), then pick Margin back from Existing calculated fields.
    click(&mut h, "Existing calculated fields");
    click(&mut h, "(New field)");
    assert!(h.query_by_label("Add").is_some());
    click(&mut h, "Existing calculated fields");
    let margin_item = h
        .query_all_by_role_and_label(egui::accesskit::Role::Button, "Margin")
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .expect("Margin entry in Existing calculated fields menu");
    margin_item.click();
    h.run_steps(3);
    assert_eq!(h.state().dialog.as_ref().unwrap().values["name"], json!("Margin"));
    assert_eq!(h.state().dialog.as_ref().unwrap().values["formula"], json!("=(Sales - Units) / Units"));

    // Delete the calculated field and close via OK without creating a spurious Field1.
    click_dialog_delete(&mut h);
    assert!(pivot(&h).calculated_fields.is_empty());
    assert!(dialog_delete_disabled(&h));
    click(&mut h, "   OK   ");
    assert!(h.state().dialog.is_none());
    assert!(pivot(&h).calculated_fields.is_empty(), "OK after Delete must not create an untouched default field");
}

#[test]
fn pivot_pane_close_button_hides_pane_and_syncs_with_field_list_toggle() {
    let mut h = harness(pivot_session());
    assert!(h.query_by_label("PivotTable Fields").is_some());
    click(&mut h, "Close PivotTable Fields");
    assert!(h.query_by_label("PivotTable Fields").is_none(), "Close button hides the PivotTable Fields pane");

    click(&mut h, "PivotTable Analyze");
    click(&mut h, "Field List");
    assert!(h.query_by_label("PivotTable Fields").is_some(), "Field List ribbon button reopens the pane");
}

#[test]
fn pivot_pane_search_box_filters_and_clears_fields() {
    let mut h = harness(pivot_session());
    assert!(h.query_by_label("Region").is_some());
    assert!(h.query_by_label("Sales").is_some());

    h.get_by_label("Search fields").click();
    h.run_steps(2);
    h.input_mut().events.push(Event::Text("sal".into()));
    h.run_steps(3);
    assert!(h.query_by_label("Sales").is_some());
    assert!(h.query_by_label("Region").is_none());
    assert!(h.query_by_label("Quarter").is_none());

    h.input_mut().events.push(Event::Text("zzz".into()));
    h.run_steps(3);
    assert!(h.query_by_label("Sales").is_none());
    assert!(h.query_by_label("No matching fields").is_some());

    click(&mut h, "Clear search");
    assert!(h.query_by_label("Region").is_some());
    assert!(h.query_by_label("Sales").is_some());
    assert!(h.query_by_label("Quarter").is_some());
}

#[test]
fn pivot_pane_defer_layout_update_stages_edits_until_update_or_uncheck() {
    let mut h = harness(pivot_session());
    assert!(h.get_by_label("Update").accesskit_node().is_disabled());

    // Turn on Defer Layout Update.
    click(&mut h, "Defer Layout Update");
    assert!(h.get_by_label("Update").accesskit_node().is_disabled(), "Update stays disabled until a layout edit is staged");

    // Stage adding Quarter to Columns via its Add to… menu.
    click(&mut h, "Add to…: Quarter");
    click(&mut h, "Add to Column Labels");
    assert!(pivot(&h).columns.is_empty(), "engine PivotTable must stay unchanged while Defer Layout Update is active");
    assert!(h.query_by_label("Quarter ▾").is_some(), "pane well preview immediately shows the staged chip");
    assert!(!h.get_by_label("Update").accesskit_node().is_disabled(), "Update enables once edits are pending");

    // Unrelated cell edits must not wipe staged layout edits.
    h.state_mut().session.execute("cell.set", json!({"cell": "Z10", "input": "42"})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Quarter ▾").is_some(), "unrelated cell edit must preserve staged preview");
    assert!(!h.get_by_label("Update").accesskit_node().is_disabled(), "Update stays enabled after unrelated cell edit");

    // Stage a second edit, then click Update: both apply as one undo step.
    click(&mut h, "Add to…: Units");
    click(&mut h, "Add to Values");
    let undo_before = h.state().session.active().unwrap().undo.len();
    click(&mut h, "Update");
    assert_eq!(pivot(&h).columns.len(), 1);
    assert_eq!(pivot(&h).columns[0].source_col, "Quarter");
    assert_eq!(pivot(&h).values.len(), 2);
    assert_eq!(h.state().session.active().unwrap().undo.len(), undo_before + 1, "flushing multiple staged edits must create one single undo step");
    assert!(h.get_by_label("Update").accesskit_node().is_disabled(), "Update disables after flushing");

    // One Undo reverts all flushed edits together.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(pivot(&h).columns.is_empty());
    assert_eq!(pivot(&h).values.len(), 1);

    // Stage an edit and uncheck Defer Layout Update: pending edits flush automatically.
    click(&mut h, "Add to…: Units");
    click(&mut h, "Add to Values");
    assert_eq!(pivot(&h).values.len(), 1, "still deferred before unchecking");
    click(&mut h, "Defer Layout Update");
    assert_eq!(pivot(&h).values.len(), 2, "unchecking Defer Layout Update flushes staged edits");
}

#[test]
fn defer_layout_update_stages_per_field_subtotals_until_flush() {
    let mut s = sales_session();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:E4", "destination": "Sheet1!G3", "rows": ["Region", "Quarter"], "values": ["Sales"]}))
        .unwrap();
    s.execute("selection.set", json!({"cell": "G3"})).unwrap();
    let mut h = harness(s);

    click(&mut h, "Defer Layout Update");
    click(&mut h, "Region ▾");
    click(&mut h, "Subtotals");
    assert_eq!(pivot(&h).rows[0].subtotal, None, "per-field subtotal toggle must be staged, not applied immediately");
    assert!(!h.get_by_label("Update").accesskit_node().is_disabled(), "Update must enable after staging pivot.subtotals");

    // Reopening the chip menu reflects the staged preview state (unchecked), then Update applies it.
    let undo_before = h.state().session.active().unwrap().undo.len();
    click(&mut h, "Update");
    assert_eq!(pivot(&h).rows[0].subtotal, Some(false), "Update must apply staged per-field subtotal toggle");
    assert_eq!(h.state().session.active().unwrap().undo.len(), undo_before + 1);
}

#[test]
fn defer_layout_flush_rolls_back_atomically_on_mid_queue_error() {
    let mut h = harness(pivot_session());
    click(&mut h, "Defer Layout Update");
    click(&mut h, "Add to…: Quarter");
    click(&mut h, "Add to Column Labels");
    // Queue an invalid command after a valid one to verify transactional rollback.
    let base = h.state_mut().session.run("pivot.fields", json!({})).unwrap();
    h.state_mut().grid.pivot_defer.queue(&base, "pivot.addField", json!({"field": "NoSuchField", "area": "rows"}));
    let undo_before = h.state().session.active().unwrap().undo.len();
    click(&mut h, "Update");

    assert!(h.state().message.is_some(), "mid-queue error must alert the user");
    assert!(pivot(&h).columns.is_empty(), "earlier valid edit must roll back when a later edit fails");
    assert_eq!(h.state().session.active().unwrap().undo.len(), undo_before, "rolled-back flush must not add an undo step");
}

#[test]
fn table_design_jtv_keytip_respects_contextual_gating() {
    let send_seq = |h: &mut Harness, seq: &str| {
        let tap = |h: &mut Harness, events: Vec<Event>| {
            h.input_mut().events.extend(events);
            h.run_steps(2);
        };
        tap(
            h,
            vec![
                Event::Key { key: egui::Key::F10, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
                Event::Key { key: egui::Key::F10, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
            ],
        );
        for ch in seq.chars() {
            let key = egui::Key::from_name(&ch.to_string()).expect("sequence letter maps to key");
            tap(
                h,
                vec![
                    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
                    Event::Text(key.name().to_ascii_lowercase()),
                    Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
                ],
            );
        }
        h.run_steps(4);
    };

    // F10, J, T, V outside a table: must not run table.summarizePivot or show an error.
    let mut h = harness(sales_session());
    send_seq(&mut h, "JTV");
    assert!(h.state().message.is_none() && h.state().toast.is_none(), "JTV outside a table must be gated without error");
    assert!(h.state().session.active().unwrap().wb.active().unwrap().pivots.is_empty());

    // Inside a table: F10, J, T, V activates Table Design > Summarize with PivotTable.
    let mut s = sales_session();
    s.execute("selection.set", json!({"range": "A1:E4"})).unwrap();
    s.execute("insert.table", json!({"name": "SalesTbl"})).unwrap();
    s.execute("selection.set", json!({"cell": "B2"})).unwrap();
    let mut h = harness(s);
    send_seq(&mut h, "JTV");
    let sh = h.state().session.active().unwrap().wb.active().unwrap();
    assert_eq!(sh.pivots.len(), 1, "JTV inside a table must create a PivotTable");
    assert_eq!(sh.pivots[0].source, "SalesTbl");
}

#[test]
fn pivot_pane_scrolls_to_bottom_controls_on_a_short_viewport() {
    let names: Vec<String> = (1..=14).map(|i| format!("Field{i}")).collect();
    let mut s = Session::new();
    s.new_workbook();
    s.execute("range.setValues", json!({"range": "A1", "values": [names, (1..=14).collect::<Vec<i32>>()]})).unwrap();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:N2", "destination": "Sheet1!A5", "rows": ["Field1"], "values": ["Field2"]})).unwrap();
    s.execute("selection.set", json!({"cell": "A5"})).unwrap();

    let mut h = common::harness_with(common::builder().with_os(egui::os::OperatingSystem::Windows).with_size(vec2(1200.0, 460.0)), common::app(s), 4);

    // Header and Close button remain pinned and visible at the top.
    assert!(h.get_by_label("Close PivotTable Fields").rect().bottom() < 460.0);

    // Before scrolling, the bottom bar sits below the 460px viewport height.
    let defer_before = h.get_by_label("Defer Layout Update").rect();
    assert!(defer_before.bottom() > 460.0, "expected Defer Layout Update ({defer_before:?}) to start below 460px");

    // Scroll the outer PivotTable Fields panel down from a visible point inside pv_pane_scroll
    // (above the bottom sheet_tabs/status_bar panels).
    let pane_pos = h.get_by_label("Choose fields to add to report:").rect().center();
    assert!(pane_pos.y < 380.0, "scroll target ({pane_pos:?}) must lie inside the visible PivotTable Fields panel");
    h.input_mut().events.push(Event::PointerMoved(pane_pos));
    h.run_steps(2);
    for _ in 0..4 {
        h.input_mut().events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Unknown,
            delta: vec2(0.0, -200.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(20);
    }

    let defer_rect = h.get_by_label("Defer Layout Update").rect();
    assert!(
        defer_rect.bottom() <= 415.0,
        "Defer Layout Update (before={defer_before:?}, after={defer_rect:?}, pane_pos={pane_pos:?}) must scroll into view above the bottom panels"
    );
    let refresh_rect = h.get_by_label("Refresh").rect();
    assert!(refresh_rect.bottom() <= 415.0, "Refresh ({refresh_rect:?}) must scroll into view above the bottom panels");
}
