//! Integration tests for PivotTable UI UX gaps (GEOAPP-1896):
//! - H20: Date field checkbox routes to Rows instead of summing serials in Values.
//! - H22: In-grid `+/-` expand/collapse buttons, PivotTable right-click context menu,
//!   Create PivotTable / Value Field Settings / Group / Recommended PivotTables dialogs,
//!   complete Values/Axis menus, and `Alt+F5` / `Ctrl+Alt+F5` refresh shortcuts.

use crate::common::os_harness;
use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use gridcraft_engine::Session;
use gridcraft_engine::core::CellRef;
use gridcraft_engine::model::{PivotDateGroup, PivotFunc, PivotShowAs, PivotSort};
use gridcraft_ui_egui::{SheetApp, grid::Geo};
use serde_json::json;

fn cell_rect(h: &Harness<'_, SheetApp>, cell: &str) -> egui::Rect {
    let app = h.state();
    let d = app.session.active().unwrap();
    let sh = d.wb.active().unwrap();
    let geo = Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
    geo.mirror_rect(geo.cell_rect(sh, CellRef::parse(cell).unwrap()))
}

fn cell_center(h: &Harness<'_, SheetApp>, cell: &str) -> Pos2 {
    cell_rect(h, cell).center()
}

fn click_pos(h: &mut Harness<'_, SheetApp>, pos: Pos2, button: PointerButton) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.input_mut().events.push(Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    h.run_steps(2);
}

fn click_label(h: &mut Harness<'_, SheetApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn date_sales_session() -> Session {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["OrderDate", "Region", "Category", "Sales"],
                [45658, "East", "Bikes", 100],
                [45689, "East", "Gear", 200],
                [45720, "West", "Bikes", 300],
                [45751, "West", "Gear", 400]
            ]
        }),
    )
    .unwrap();
    s.execute("range.setFormat", json!({"range": "A2:A5", "numberFormat": "yyyy-mm-dd"})).unwrap();
    s
}

#[test]
fn checking_date_field_in_pivot_pane_adds_to_rows_not_values() {
    let mut s = date_sales_session();
    s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:D5", "destination": "Sheet1!F2"})).unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(3);

    click_label(&mut h, "OrderDate");
    click_label(&mut h, "Sales");

    let app = h.state();
    let pt = &app.session.active().unwrap().wb.active().unwrap().pivots[0];
    assert_eq!(pt.rows.iter().map(|f| f.source_col.as_str()).collect::<Vec<_>>(), vec!["OrderDate"]);
    assert_eq!(pt.values.iter().map(|v| v.source_col.as_str()).collect::<Vec<_>>(), vec!["Sales"]);
    assert!(pt.values.iter().all(|v| v.source_col != "OrderDate"), "Date field must never be summed in Values");
}

#[test]
fn in_grid_expand_collapse_buttons_toggle_parent_items() {
    let mut s = date_sales_session();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:D5",
            "destination": "Sheet1!F2",
            "rows": ["Region", "Category"],
            "values": ["Sales"]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // Compact layout: F2 = "Row Labels", F3 = "East" (parent row item with Bikes/Gear children).
    let r = cell_rect(&h, "F3");
    // The `+/-` box sits on the left edge of the parent item cell.
    let click_pt = Pos2::new(r.left() + 6.0, r.center().y);

    // Click `-` to collapse East.
    click_pos(&mut h, click_pt, PointerButton::Primary);
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert!(pt.rows[0].collapsed_items.iter().any(|it| it == "East"), "clicking `-` must collapse East");
    }

    // Click `+` in the same cell to expand East back.
    click_pos(&mut h, click_pt, PointerButton::Primary);
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert!(pt.rows[0].collapsed_items.is_empty(), "clicking `+` must expand East again");
    }
}

#[test]
fn pivot_context_menu_offers_pivot_actions_without_worksheet_corrupting_items() {
    let mut s = date_sales_session();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:D5",
            "destination": "Sheet1!F2",
            "rows": ["Region", "Category"],
            "values": ["Sales"]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // Right-click parent row label cell F3 ("East").
    let pos = cell_center(&h, "F3");
    click_pos(&mut h, pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some());

    // Dedicated PivotTable actions must be present.
    for expected in
        ["Copy", "Refresh", "Sort A to Z", "Sort Z to A", "Value Field Settings…", "Collapse", "Group…", "PivotTable Options…", "Hide Field List"]
    {
        assert!(h.query_by_label(expected).is_some(), "PivotTable context menu missing `{expected}`");
    }
    // Worksheet-corrupting items must be absent.
    for forbidden in ["Cut", "Paste", "Insert…", "Delete…", "Clear Contents", "Filter by Selected Cell's Value"] {
        assert!(h.query_by_label(forbidden).is_none(), "PivotTable context menu must not show `{forbidden}`");
    }

    // Clicking Sort Z to A must sort the PivotTable field (not the worksheet range).
    click_label(&mut h, "Sort Z to A");
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert_eq!(pt.rows[0].sort, PivotSort::Desc);
    }

    // Right-click F3 again (now "West" after Z-to-A sort) and click "Collapse".
    click_pos(&mut h, pos, PointerButton::Secondary);
    click_label(&mut h, "Collapse");
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert!(pt.rows[0].collapsed_items.iter().any(|it| it == "West"), "Collapse on F3 must collapse West");
    }

    // Right-click again and click "Value Field Settings…" to open the dialog.
    click_pos(&mut h, pos, PointerButton::Secondary);
    click_label(&mut h, "Value Field Settings…");
    assert_eq!(h.state().dialog.as_ref().map(|d| d.name.as_str()), Some("pivotValueSettings"));
}

#[test]
fn create_pivot_table_dialog_supports_new_and_existing_destinations() {
    let mut s = date_sales_session();
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(2);

    // Ribbon/menu empty-params invocation opens Create PivotTable dialog with prefilled source.
    h.state_mut().run_or_alert("insert.pivotTable", json!({}));
    h.run_steps(2);
    let d = h.state().dialog.as_ref().expect("Create PivotTable dialog must open");
    assert_eq!(d.name, "createPivotTable");
    assert_eq!(d.values["source"].as_str().unwrap(), "Sheet1!$A$1:$D$5");
    assert_eq!(d.values["destMode"].as_str().unwrap(), "new");

    // Switch to Existing Worksheet at Sheet1!F2 and confirm.
    h.state_mut().dialog.as_mut().unwrap().values.insert("destMode".into(), json!("existing"));
    h.state_mut().dialog.as_mut().unwrap().values.insert("location".into(), json!("Sheet1!$F$2"));
    click_label(&mut h, "OK");

    let app = h.state();
    assert!(app.dialog.is_none(), "dialog should close on OK");
    let sh = app.session.active().unwrap().wb.active().unwrap();
    assert_eq!(sh.pivots.len(), 1);
    assert_eq!(sh.pivots[0].anchor, CellRef::parse("F2").unwrap());
}

#[test]
fn value_field_settings_and_group_dialogs_apply_all_options() {
    let mut s = date_sales_session();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:D5",
            "destination": "Sheet1!F2",
            "rows": ["OrderDate"],
            "values": ["Sales"]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(3);

    // Open Value Field Settings via empty-params command (Command Search path).
    h.state_mut().run_or_alert("pivot.valueSettings", json!({}));
    h.run_steps(2);
    assert_eq!(h.state().dialog.as_ref().map(|d| d.name.as_str()), Some("pivotValueSettings"));
    {
        let vals = &mut h.state_mut().dialog.as_mut().unwrap().values;
        vals.insert("func".into(), json!("stdDev"));
        vals.insert("showAs".into(), json!("percentOfColumnTotal"));
        vals.insert("name".into(), json!("Sales % Col"));
        vals.insert("numberFormat".into(), json!("0.00%"));
    }
    click_label(&mut h, "OK");
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        let v = &pt.values[0];
        assert_eq!(v.func, PivotFunc::StdDev);
        assert_eq!(v.show_as, PivotShowAs::PercentOfColumnTotal);
        assert_eq!(v.name, "Sales % Col");
        assert_eq!(v.number_format.as_ref().map(|f| f.as_str()), Some("0.00%"));
    }

    // Open Group dialog via empty-params command and group OrderDate by quarters.
    h.state_mut().run_or_alert("pivot.group", json!({}));
    h.run_steps(2);
    assert_eq!(h.state().dialog.as_ref().map(|d| d.name.as_str()), Some("pivotGroup"));
    h.state_mut().dialog.as_mut().unwrap().values.insert("by".into(), json!("quarters"));
    click_label(&mut h, "OK");
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert_eq!(pt.rows[0].date_group, PivotDateGroup::Quarters);
    }
}

#[test]
fn recommended_pivots_dialog_and_refresh_shortcuts_work() {
    let mut s = date_sales_session();
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(2);

    // Recommended PivotTables opens with suggestions and creates a PivotTable on OK.
    h.state_mut().run_or_alert("insert.recommendedPivotTables", json!({}));
    h.run_steps(2);
    {
        let d = h.state().dialog.as_ref().expect("Recommended PivotTables dialog must open");
        assert_eq!(d.name, "recommendedPivotTables");
        let list = d.result.as_ref().and_then(|v| v.as_array()).unwrap();
        assert!(!list.is_empty(), "should offer recommended PivotTables for sales data");
    }
    click_label(&mut h, "OK");
    assert_eq!(h.state().session.active().unwrap().wb.sheets.len(), 2, "OK must create a new PivotTable sheet");

    // Edit source data, then test Alt+F5 (pivot.refresh) and Ctrl+Alt+F5 (data.refreshAll) shortcuts.
    h.state_mut().session.execute("range.setValues", json!({"range": "Sheet1!D2", "values": [[999]]})).unwrap();
    h.state_mut().after_engine();
    h.run_steps(2);

    let before_journal = h.state().session.journal.len();
    h.input_mut().events.push(Event::Key {
        key: Key::F5,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers { alt: true, ..Modifiers::NONE },
    });
    h.run_steps(2);
    assert!(h.state().session.journal[before_journal..].iter().any(|(id, _)| id == "pivot.refresh"), "Alt+F5 must invoke pivot.refresh");

    let before_all = h.state().session.journal.len();
    h.input_mut().events.push(Event::Key {
        key: Key::F5,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers { ctrl: true, alt: true, ..Modifiers::NONE },
    });
    h.run_steps(2);
    assert!(h.state().session.journal[before_all..].iter().any(|(id, _)| id == "data.refreshAll"), "Ctrl+Alt+F5 must invoke data.refreshAll");
}
