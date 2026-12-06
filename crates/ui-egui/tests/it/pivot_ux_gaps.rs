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

fn press_escape(h: &mut Harness<'_, SheetApp>) {
    h.input_mut().events.push(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

fn click_label(h: &mut Harness<'_, SheetApp>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(3);
}

fn click_ok(h: &mut Harness<'_, SheetApp>) {
    h.get_by_label_contains("OK").click();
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
    s.execute("home.numberFormat", json!({"range": "A2:A5", "code": "yyyy-mm-dd"})).unwrap();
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
        assert!(h.query_all_by_label(expected).next().is_some(), "PivotTable context menu missing `{expected}`");
    }
    // Worksheet-corrupting items must be absent.
    for forbidden in ["Cut", "Paste Special…", "Insert…", "Delete…", "Clear Contents", "Filter by Selected Cell's Value"] {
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
    click_ok(&mut h);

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
    click_ok(&mut h);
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
    click_ok(&mut h);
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
    click_ok(&mut h);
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

#[test]
fn pivot_context_menu_targets_outline_columns_values_on_rows_grand_total_and_dismisses_submenu() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Category", "Year", "Quarter", "Sales", "Units"],
                ["East", "Bikes", "2025", "Q1", 100, 2],
                ["East", "Gear", "2025", "Q2", 200, 4],
                ["West", "Bikes", "2026", "Q1", 300, 6],
                ["West", "Gear", "2026", "Q2", 400, 8]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:F5",
            "destination": "Sheet1!A8",
            "rows": ["Region"],
            "columns": ["Year", "Quarter"],
            "values": ["Sales"]
        }),
    )
    .unwrap();
    s.execute("pivot.layout", json!({"layout": "outline"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // In Outline at A8 with columns [Year, Quarter]:
    // Row 8 (A8): caption row ("Column Labels" at B8)
    // Row 9 (B9): Year level ("2025")
    // Row 10 (B10): Quarter level ("Q1")
    let year_pos = cell_center(&h, "B9");
    click_pos(&mut h, year_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Year column header");
    assert!(h.query_by_label_contains("Remove \"Year\"").is_some(), "Outline level 0 column cell must target Year");

    // Open a submenu ("Summarize Values By"), then single-click outside on empty cell A1 -> must dismiss on first click.
    click_label(&mut h, "Summarize Values By");
    let outside = cell_center(&h, "A1");
    click_pos(&mut h, outside, PointerButton::Primary);
    assert!(h.state().grid.context_menu.is_none(), "single outside click must dismiss context menu even with submenu open");

    // Level 1 column cell (B10 = "Q1") must target Quarter, not Year.
    let qtr_pos = cell_center(&h, "B10");
    click_pos(&mut h, qtr_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Quarter column header");
    assert!(h.query_by_label_contains("Remove \"Quarter\"").is_some(), "Outline level 1 column cell must target Quarter");
    press_escape(&mut h);
    assert!(h.state().grid.context_menu.is_none(), "Escape must dismiss context menu");

    // Grand Total row label cell ("Grand Total") must NOT offer Sort, Group, or Remove "Region".
    let area = h.state().session.active().unwrap().wb.active().unwrap().pivots[0].last_range.unwrap();
    let grand_row_cell = CellRef::new(area.end.row, area.start.col);
    let grand_pos = {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let geo = h.state().grid.geo.as_ref().unwrap();
        geo.cell_rect(sh, grand_row_cell).center()
    };
    click_pos(&mut h, grand_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Grand Total row label");
    assert!(h.query_by_label_contains("Sort A to Z").is_none(), "Grand Total label must not offer Sort");
    assert!(h.query_by_label_contains("Group…").is_none(), "Grand Total label must not offer Group…");
    assert!(h.query_by_label_contains("Remove \"Region\"").is_none(), "Grand Total label must not offer Remove Region");
    press_escape(&mut h);

    // Grand Total column header (top-right column on Year row) must NOT target Year.
    let grand_col_cell = CellRef::new(area.start.row + 1, area.end.col);
    let grand_col_pos = {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let geo = h.state().grid.geo.as_ref().unwrap();
        geo.cell_rect(sh, grand_col_cell).center()
    };
    click_pos(&mut h, grand_col_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Grand Total column header");
    assert!(h.query_by_label_contains("Remove \"Year\"").is_none(), "Grand Total column header must not target Year");
    assert!(h.query_by_label_contains("Group…").is_none(), "Grand Total column header must not offer Group…");
    press_escape(&mut h);
    // Switch to Compact with values_on_rows = true and 2 values (Sales, Units), rows = [Region, Category].
    h.state_mut().session.execute("pivot.addField", json!({"field": "Category", "area": "rows"})).unwrap();
    h.state_mut().session.execute("pivot.addField", json!({"field": "Units", "area": "values"})).unwrap();
    h.state_mut().session.execute("pivot.layout", json!({"layout": "compact"})).unwrap();
    h.state_mut().session.execute("pivot.moveField", json!({"field": "Values", "from": "columns", "to": "rows"})).unwrap();
    h.state_mut().after_engine();
    h.run_steps(4);

    // Find the first "Sum of Units" label cell in the row-labels column and right-click it:
    // it must target value "Sum of Units" (not a row field).
    let units_cell = {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let area = sh.pivots[0].last_range.unwrap();
        (area.start.row..=area.end.row)
            .map(|r| CellRef::new(r, area.start.col))
            .find(|&c| matches!(sh.value_ref(c), Some(gridcraft_engine::core::Value::Text(t)) if &**t == "Sum of Units"))
            .expect("Sum of Units label cell in values_on_rows report")
    };
    let units_pos = {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let geo = h.state().grid.geo.as_ref().unwrap();
        geo.cell_rect(sh, units_cell).center()
    };
    click_pos(&mut h, units_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Sum of Units row at {units_cell:?} pos={units_pos:?}");
    assert!(h.query_by_label_contains("Remove \"Sum of Units\"").is_some(), "Σ Values row must target Sum of Units, not a row field");
    assert!(h.query_by_label_contains("Group…").is_none(), "Σ Values row must not offer Group…");
    press_escape(&mut h);

    // Move Σ Values to position 0 (`values_position = Some(0)`):
    // - child row "East" under "Sum of Units" (indent 1) must target Region (pt.rows[0]), NOT Category (pt.rows[1])
    // - data cell on that row must resolve `value_index` to "Sum of Units" via ancestor scan!
    h.state_mut().session.execute("pivot.moveField", json!({"field": "Values", "from": "rows", "to": "rows", "position": 0})).unwrap();
    h.state_mut().after_engine();
    h.run_steps(4);
    let (east_under_units_label, east_under_units_data) = {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let area = sh.pivots[0].last_range.unwrap();
        let units_row = (area.start.row..=area.end.row)
            .find(
                |&r| matches!(sh.value_ref(CellRef::new(r, area.start.col)), Some(gridcraft_engine::core::Value::Text(t)) if &**t == "Sum of Units"),
            )
            .expect("Sum of Units outer row");
        let east_row = (units_row + 1..=area.end.row)
            .find(|&r| matches!(sh.value_ref(CellRef::new(r, area.start.col)), Some(gridcraft_engine::core::Value::Text(t)) if &**t == "East"))
            .expect("East row under Sum of Units");
        let geo = h.state().grid.geo.as_ref().unwrap();
        (geo.cell_rect(sh, CellRef::new(east_row, area.start.col)).center(), geo.cell_rect(sh, CellRef::new(east_row, area.start.col + 1)).center())
    };
    click_pos(&mut h, east_under_units_label, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on East row under Sum of Units");
    assert!(h.query_by_label_contains("Remove \"Region\"").is_some(), "indent 1 with values_position=0 must target Region (pt.rows[0])");
    press_escape(&mut h);

    click_pos(&mut h, east_under_units_data, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on data cell under Sum of Units");
    assert!(
        h.query_by_label_contains("Remove \"Sum of Units\"").is_some(),
        "data cell under Sum of Units with values_position=0 must target Sum of Units"
    );
}

#[test]
fn explicit_null_or_ungroup_params_run_directly_without_opening_dialogs() {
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
    s.execute("pivot.valueSettings", json!({"index": 0, "numberFormat": "$#,##0.00"})).unwrap();
    s.execute("pivot.group", json!({"field": "OrderDate", "by": "years"})).unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(3);

    // Clearing numberFormat with explicit null must execute directly, NOT open the dialog.
    h.state_mut().run_or_alert("pivot.valueSettings", json!({"index": 0, "numberFormat": null}));
    h.run_steps(2);
    assert!(h.state().dialog.is_none(), "explicit numberFormat: null must not open dialog");
    assert!(h.state().session.active().unwrap().wb.active().unwrap().pivots[0].values[0].number_format.is_none(), "numberFormat must be cleared");

    // Explicit ungroup flag must execute directly, NOT open the Group dialog.
    h.state_mut().run_or_alert("pivot.group", json!({"field": "OrderDate", "by": "ungroup"}));
    h.run_steps(2);
    assert!(h.state().dialog.is_none(), "explicit by: ungroup must not open dialog");
    assert_eq!(
        h.state().session.active().unwrap().wb.active().unwrap().pivots[0].rows[0].date_group,
        PivotDateGroup::None,
        "OrderDate must be ungrouped"
    );
}

#[test]
fn create_pivot_validates_blank_existing_location_and_group_dialog_tracks_field_grouping() {
    let mut s = date_sales_session();
    s.execute("selection.set", json!({"range": "B2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(2);

    // Create PivotTable with Existing Worksheet + blank Location must validate inline and keep dialog open.
    h.state_mut().run_or_alert("insert.pivotTable", json!({}));
    h.run_steps(2);
    h.state_mut().dialog.as_mut().unwrap().values.insert("destMode".into(), json!("existing"));
    h.state_mut().dialog.as_mut().unwrap().values.insert("location".into(), json!(""));
    h.run_steps(2);
    assert!(
        h.query_by_label_contains("Enter a destination cell reference").is_some(),
        "blank Existing Worksheet location must show inline validation error"
    );
    let ctx = h.ctx.clone();
    let confirm_res = gridcraft_ui_egui::control::handle(h.state_mut(), &ctx, "ui.dialog.confirm", &json!({}));
    assert!(
        matches!(&confirm_res, gridcraft_ui_egui::control::Outcome::Done(v) if v["ok"] == json!(false)),
        "confirming blank Existing Worksheet location must fail validation"
    );
    assert!(h.state().dialog.is_some(), "dialog must stay open on validation failure");
    h.state_mut().dialog = None;

    // Group dialog must load each field's existing grouping when switching the Field combo.
    h.state_mut()
        .session
        .execute(
            "insert.pivotTable",
            json!({
                "source": "Sheet1!A1:D5",
                "destination": "Sheet1!F2",
                "rows": ["Region", "OrderDate"],
                "values": ["Sales"]
            }),
        )
        .unwrap();
    h.state_mut().session.execute("pivot.group", json!({"field": "OrderDate", "by": "years"})).unwrap();
    h.state_mut().session.execute("selection.set", json!({"cell": "F2"})).unwrap();
    h.state_mut().after_engine();
    h.run_steps(3);

    h.state_mut().run_or_alert("pivot.group", json!({"field": "Region"}));
    h.run_steps(2);
    assert_eq!(h.state().dialog.as_ref().unwrap().values["field"].as_str(), Some("Region"));
    assert_eq!(h.state().dialog.as_ref().unwrap().values["by"].as_str(), Some("months"));

    // Switch Field combo to OrderDate -> `by` must update to OrderDate's existing "years" grouping!
    // Open the Group dialog's Field ComboBox (value == "Region", distinct from Field List's "Report Layout" combo).
    h.query_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| n.value().as_deref() == Some("Region"))
        .expect("Group dialog Field ComboBox")
        .click();
    h.run_steps(3);
    // Pick "OrderDate" from the open ComboBox popup (last matching node is in the popup layer).
    h.query_all_by_label("OrderDate").last().expect("OrderDate option in Field combo").click();
    h.run_steps(3);
    assert_eq!(h.state().dialog.as_ref().unwrap().values["field"].as_str(), Some("OrderDate"));
    assert_eq!(
        h.state().dialog.as_ref().unwrap().values["by"].as_str(),
        Some("years"),
        "switching Field combo must reflect the selected field's existing grouping"
    );
}

#[test]
fn pivot_context_menu_targets_column_subtotal_headers_and_data_with_multiple_values() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Year", "Quarter", "Sales", "Units"],
                ["East", "2025", "Q1", 100, 2],
                ["East", "2025", "Q2", 200, 4],
                ["West", "2026", "Q1", 300, 6],
                ["West", "2026", "Q2", 400, 8]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:E5",
            "destination": "Sheet1!A8",
            "rows": ["Region"],
            "columns": ["Year", "Quarter"],
            "values": ["Sales", "Units"]
        }),
    )
    .unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // Locate the "2025 Sum of Units" column subtotal header and the first data cell beneath it.
    let (sub_hdr_cell, sub_data_cell) = {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let area = sh.pivots[0].last_range.unwrap();
        let hdr = (area.start.row..=area.end.row)
            .flat_map(|r| (area.start.col..=area.end.col).map(move |c| CellRef::new(r, c)))
            .find(|&c| matches!(sh.value_ref(c), Some(gridcraft_engine::core::Value::Text(t)) if &**t == "2025 Sum of Units"))
            .expect("2025 Sum of Units column subtotal header");
        let data_row = (area.start.row..=area.end.row)
            .find(|&r| matches!(sh.value_ref(CellRef::new(r, area.start.col)), Some(gridcraft_engine::core::Value::Text(t)) if &**t == "East"))
            .expect("East data row");
        (hdr, CellRef::new(data_row, hdr.col))
    };
    let pos_of = |h: &Harness<'_, SheetApp>, cell: CellRef| {
        let sh = h.state().session.active().unwrap().wb.active().unwrap();
        let geo = h.state().grid.geo.as_ref().unwrap();
        geo.cell_rect(sh, cell).center()
    };

    // Right-clicking the "2025 Sum of Units" subtotal header must resolve value_index = Some(1) (Units).
    let sub_hdr_pos = pos_of(&h, sub_hdr_cell);
    click_pos(&mut h, sub_hdr_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on column subtotal header");
    assert!(h.query_by_label("Value Field Settings…").is_some(), "column subtotal header must offer Value Field Settings…");
    click_label(&mut h, "Value Field Settings…");
    {
        let d = h.state().dialog.as_ref().expect("Value Field Settings dialog must open from column subtotal header");
        assert_eq!(d.values["index"], json!(1), "subtotal header must target Value #1 (Units), not Value #0");
        assert_eq!(d.values["sourceField"], json!("Units"));
    }
    press_escape(&mut h);

    // Right-clicking a data cell under "2025 Sum of Units" must also target Value #1 (Units), not Value #0 (Sales).
    let sub_data_pos = pos_of(&h, sub_data_cell);
    click_pos(&mut h, sub_data_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on column subtotal data cell");
    assert!(h.query_by_label_contains("Remove \"Sum of Units\"").is_some(), "column subtotal data cell must target Sum of Units, not Sum of Sales");
    click_label(&mut h, "Value Field Settings…");
    {
        let d = h.state().dialog.as_ref().expect("Value Field Settings dialog must open from column subtotal data cell");
        assert_eq!(d.values["index"], json!(1), "subtotal data cell must target Value #1 (Units)");
        assert_eq!(d.values["sourceField"], json!("Units"));
    }
}

#[test]
fn pivot_context_menu_handles_hidden_headers_in_outline_and_classic_layouts() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Sales", "Units"],
                ["East", 100, 2],
                ["West", 300, 6]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:C3",
            "destination": "Sheet1!E2",
            "rows": ["Region"],
            "values": ["Sales", "Units"]
        }),
    )
    .unwrap();
    s.execute("pivot.layout", json!({"layout": "outline"})).unwrap();
    s.execute("pivot.options", json!({"showHeaders": false})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // With show_headers == false, no extra "Values" row is rendered: E2 has value headers ("Sum of Sales" at F2,
    // "Sum of Units" at G2), and E3 is the first data row ("East", 100 at F3, 2 at G3).
    let east_pos = cell_center(&h, "E3");
    click_pos(&mut h, east_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on first data row label E3");
    assert!(h.query_by_label("Sort A to Z").is_some(), "first row item must keep Sort actions when show_headers == false");
    assert!(h.query_by_label_contains("Remove \"Region\"").is_some(), "first row item must target Region when show_headers == false");
    press_escape(&mut h);

    // Value #1 data cell (G3) must target Sum of Units, not fall back to Value #0 (Sum of Sales).
    let units_data_pos = cell_center(&h, "G3");
    click_pos(&mut h, units_data_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Value #1 data cell G3");
    assert!(h.query_by_label_contains("Remove \"Sum of Units\"").is_some(), "Value #1 data cell with show_headers == false must target Sum of Units");
    press_escape(&mut h);

    // Classic layout with 1 value and show_headers == false: first row item E3 must still offer axis actions.
    h.state_mut().session.execute("pivot.removeField", json!({"area": "values", "index": 1})).unwrap();
    h.state_mut().session.execute("pivot.layout", json!({"layout": "tabular"})).unwrap();
    h.state_mut().session.execute("pivot.options", json!({"classicLayout": true, "showHeaders": false})).unwrap();
    h.state_mut().after_engine();
    h.run_steps(4);

    let east_classic_pos = cell_center(&h, "E3");
    click_pos(&mut h, east_classic_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on first row item in classic layout");
    assert!(
        h.query_by_label_contains("Remove \"Region\"").is_some(),
        "first row item in classic layout with show_headers == false must target Region"
    );
}

#[test]
fn pivot_pane_value_settings_and_group_dialogs_respect_defer_layout_update() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["OrderDate", "Region", "Sales", "Units"],
                [45658, "East", 100, 10],
                [45689, "East", 200, 20],
                [45720, "West", 300, 30]
            ]
        }),
    )
    .unwrap();
    s.execute("home.numberFormat", json!({"range": "A2:A4", "code": "yyyy-mm-dd"})).unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:D4",
            "destination": "Sheet1!F2",
            "rows": ["Region"],
            "values": ["Sales"]
        }),
    )
    .unwrap();
    s.execute("selection.set", json!({"cell": "F2"})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // Turn on Defer Layout Update and stage adding Units (Values) and OrderDate (Rows).
    click_label(&mut h, "Defer Layout Update");
    click_label(&mut h, "Add to…: Units");
    click_label(&mut h, "Add to Values");
    click_label(&mut h, "Add to…: OrderDate");
    click_label(&mut h, "Add to Row Labels");
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert_eq!(pt.values.len(), 1, "live PivotTable must stay unchanged while deferred");
        assert_eq!(pt.rows.len(), 1, "live PivotTable must stay unchanged while deferred");
    }

    // Open Value Field Settings… from the staged "Sum of Units ▾" chip menu: must read preview, NOT fall back to Sales (#0).
    click_label(&mut h, "Sum of Units ▾");
    click_label(&mut h, "Value Field Settings…");
    {
        let d = h.state().dialog.as_ref().expect("Value Field Settings dialog must open on staged chip");
        assert_eq!(d.name, "pivotValueSettings");
        assert_eq!(d.values["index"], json!(1), "staged value chip must open at index 1, not fall back to 0");
        assert_eq!(d.values["sourceField"], json!("Units"));
        assert_eq!(d.values["name"], json!("Sum of Units"));
    }
    {
        let vals = &mut h.state_mut().dialog.as_mut().unwrap().values;
        vals.insert("func".into(), json!("average"));
        vals.insert("showAs".into(), json!("percentOfGrandTotal"));
        vals.insert("name".into(), json!("Avg Units"));
        vals.insert("numberFormat".into(), json!("0.00"));
    }
    click_ok(&mut h);
    assert!(h.state().dialog.is_none(), "dialog must close on OK");
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert_eq!(pt.values.len(), 1, "confirming deferred Value Field Settings must not mutate live PivotTable");
        assert_eq!(pt.rows.len(), 1, "confirming deferred Value Field Settings must not drop staged row edits");
    }
    assert!(h.query_by_label("Avg Units ▾").is_some(), "deferred preview chip must reflect staged custom caption");
    assert!(h.query_by_label("OrderDate ▾").is_some(), "previously staged row chip must remain intact");

    // Open Group… from the staged "OrderDate ▾" chip menu: must read preview, NOT fall back to Region (axis[0]).
    click_label(&mut h, "OrderDate ▾");
    click_label(&mut h, "Group…");
    {
        let d = h.state().dialog.as_ref().expect("Group dialog must open on staged chip");
        assert_eq!(d.name, "pivotGroup");
        assert_eq!(d.values["field"], json!("OrderDate"), "staged axis chip must target OrderDate, not fall back to Region");
    }
    h.state_mut().dialog.as_mut().unwrap().values.insert("by".into(), json!("quarters"));
    click_ok(&mut h);
    assert!(h.state().dialog.is_none());
    {
        let pt = &h.state().session.active().unwrap().wb.active().unwrap().pivots[0];
        assert_eq!(pt.rows.len(), 1, "confirming deferred Group dialog must not mutate live PivotTable");
    }
    assert!(h.query_by_label("Avg Units ▾").is_some(), "staged value settings must remain intact after Group dialog");

    // Re-opening Group… on OrderDate before Update must show the staged "quarters" grouping from preview.
    click_label(&mut h, "OrderDate ▾");
    click_label(&mut h, "Group…");
    assert_eq!(
        h.state().dialog.as_ref().unwrap().values["by"],
        json!("quarters"),
        "re-opening Group… while deferred must read staged grouping from preview"
    );
    press_escape(&mut h);

    // Click Update: all staged edits flush atomically in one undo step.
    let undo_before = h.state().session.active().unwrap().undo.len();
    click_label(&mut h, "Update");
    {
        let doc = h.state().session.active().unwrap();
        assert_eq!(doc.undo.len(), undo_before + 1, "flushing deferred batch must produce one undo step");
        let pt = &doc.wb.active().unwrap().pivots[0];
        assert_eq!(pt.values.len(), 2);
        assert_eq!(pt.values[1].source_col, "Units");
        assert_eq!(pt.values[1].func, PivotFunc::Average);
        assert_eq!(pt.values[1].show_as, PivotShowAs::PercentOfGrandTotal);
        assert_eq!(pt.values[1].name, "Avg Units");
        assert_eq!(pt.values[1].number_format.as_ref().map(|f| f.as_str()), Some("0.00"));
        assert_eq!(pt.rows.len(), 2);
        assert_eq!(pt.rows[1].source_col, "OrderDate");
        assert_eq!(pt.rows[1].date_group, PivotDateGroup::Quarters);
    }
}

#[test]
fn pivot_context_menu_handles_columns_with_hidden_headers() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Year", "Sales", "Units"],
                ["East", "2024", 100, 2],
                ["East", "2025", 150, 3],
                ["West", "2024", 200, 4]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:D4",
            "destination": "Sheet1!F2",
            "rows": ["Region"],
            "columns": ["Year"],
            "values": ["Sales", "Units"]
        }),
    )
    .unwrap();
    s.execute("pivot.options", json!({"showHeaders": false})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // With show_headers == false and columns = ["Year"], values = ["Sales", "Units"]:
    // F2 is empty (no caption row), G2 = "2024", I2 = "2025";
    // G3 = "Sum of Sales", H3 = "Sum of Units";
    // F4 = "East" (first data row), G4 = 100, H4 = 2.
    let col_hdr_pos = cell_center(&h, "G2");
    click_pos(&mut h, col_hdr_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on column level-0 cell G2 when show_headers == false");
    assert!(h.query_by_label_contains("Remove \"Year\"").is_some(), "G2 at body row with show_headers == false must target column field Year");
    press_escape(&mut h);

    let first_row_pos = cell_center(&h, "F4");
    click_pos(&mut h, first_row_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on first data row F4");
    assert!(h.query_by_label_contains("Remove \"Region\"").is_some(), "F4 first data row with columns + show_headers == false must target Region");
    press_escape(&mut h);

    let units_cell_pos = cell_center(&h, "H4");
    click_pos(&mut h, units_cell_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Value #1 data cell H4");
    assert!(
        h.query_by_label_contains("Remove \"Sum of Units\"").is_some(),
        "H4 Value #1 data cell with columns + show_headers == false must target Sum of Units"
    );
    press_escape(&mut h);

    // When columns and values are both empty and show_headers == false, write_headers pushes 0 header
    // rows, so the first data row sits at body (F2).
    h.state_mut().session.execute("pivot.removeField", json!({"area": "columns", "index": 0})).unwrap();
    h.state_mut().session.execute("pivot.removeField", json!({"area": "values", "index": 1})).unwrap();
    h.state_mut().session.execute("pivot.removeField", json!({"area": "values", "index": 0})).unwrap();
    h.state_mut().after_engine();
    h.run_steps(4);

    let body_row_pos = cell_center(&h, "F2");
    click_pos(&mut h, body_row_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on body row F2 when columns & values are empty and show_headers == false");
    assert!(h.query_by_label_contains("Remove \"Region\"").is_some(), "F2 at body with 0 header rows must target Region");
}

#[test]
fn pivot_context_menu_handles_zero_row_pivot_col_zero() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Year", "Sales", "Units"],
                ["2024", 100, 2],
                ["2025", 150, 3]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:C3",
            "destination": "Sheet1!E2",
            "columns": ["Year"],
            "values": ["Sales", "Units"]
        }),
    )
    .unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // Zero-row PivotTable has label_cols == 0: column E (col 0 of pivot) is the first column-header/data column.
    // E2 = caption ("Year"), E3 = "2024", E4 = "Sum of Sales", F4 = "Sum of Units", E5 = 100, F5 = 2.
    let col0_hdr_pos = cell_center(&h, "E3");
    click_pos(&mut h, col0_hdr_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on zero-row col-0 column header E3");
    assert!(h.query_by_label_contains("Remove \"Year\"").is_some(), "zero-row col-0 header E3 must target Year");
    press_escape(&mut h);

    let col0_data_pos = cell_center(&h, "E5");
    click_pos(&mut h, col0_data_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on zero-row col-0 data cell E5");
    assert!(h.query_by_label_contains("Remove \"Sum of Sales\"").is_some(), "zero-row col-0 data cell E5 must target Sum of Sales");
    press_escape(&mut h);

    let col1_data_pos = cell_center(&h, "F5");
    click_pos(&mut h, col1_data_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on zero-row col-1 data cell F5");
    assert!(h.query_by_label_contains("Remove \"Sum of Units\"").is_some(), "zero-row col-1 data cell F5 must target Sum of Units");
}

#[test]
fn pivot_context_menu_handles_columns_values_position_zero() {
    let mut s = Session::new();
    s.new_workbook();
    s.execute(
        "range.setValues",
        json!({
            "range": "A1",
            "values": [
                ["Region", "Year", "Sales", "Units"],
                ["East", "2024", 100, 2],
                ["East", "2025", 150, 3],
                ["West", "2024", 200, 4],
                ["West", "2025", 250, 5]
            ]
        }),
    )
    .unwrap();
    s.execute(
        "insert.pivotTable",
        json!({
            "source": "Sheet1!A1:D5",
            "destination": "Sheet1!F2",
            "rows": ["Region"],
            "columns": ["Year"],
            "values": ["Sales", "Units"]
        }),
    )
    .unwrap();
    s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "columns", "position": 0})).unwrap();
    let mut h = os_harness(s, egui::os::OperatingSystem::Windows);
    h.run_steps(4);

    // Layout at F2 with valuesPosition = 0 on columns:
    // Row 2: caption ("Column Labels" at G2)
    // Row 3 (col_first_level + 0 = Σ Values): G3 = "Sum of Sales", H3 = "", I3 = "Sum of Units", J3 = ""
    // Row 4 (col_first_level + 1 = Year):     G4 = "2024", H4 = "2025", I4 = "2024", J4 = "2025"
    // Row 5 (first_data_row):                 F5 = "East", G5 = 100, H5 = 150, I5 = 2, J5 = 3

    // Σ Values header row (G3) must NOT target column field Year, and must target Sum of Sales.
    let val_hdr_pos = cell_center(&h, "G3");
    click_pos(&mut h, val_hdr_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Σ Values column header G3");
    assert!(h.query_by_label_contains("Remove \"Year\"").is_none(), "Σ Values header row G3 must not target Year");
    assert!(h.query_by_label_contains("Remove \"Sum of Sales\"").is_some(), "Σ Values header row G3 must target Sum of Sales");
    press_escape(&mut h);

    // Second column under Sum of Sales (H4 = "2025", where H3 is empty): must target Year and expose value actions via leftward scan.
    let second_year_hdr_pos = cell_center(&h, "H4");
    click_pos(&mut h, second_year_hdr_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on Year header H4 under Sum of Sales");
    assert!(h.query_by_label_contains("Remove \"Year\"").is_some(), "H4 must target column field Year when valuesPosition == 0");
    assert!(h.query_by_label("Value Field Settings…").is_some(), "H4 must resolve enclosing Sum of Sales via leftward scan on col_first_level + 0");
    press_escape(&mut h);

    // Second column data cell under Sum of Sales (H5, where H3 is empty): must target Sum of Sales via leftward scan to G3.
    let sales_second_col_pos = cell_center(&h, "H5");
    click_pos(&mut h, sales_second_col_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on data cell H5 under Sum of Sales / 2025");
    assert!(
        h.query_by_label_contains("Remove \"Sum of Sales\"").is_some(),
        "H5 data cell must resolve Sum of Sales via leftward scan on col_first_level + 0"
    );
    press_escape(&mut h);

    // Second column data cell under Sum of Units (J5, where J3 is empty): must target Sum of Units via leftward scan to I3.
    let units_second_col_pos = cell_center(&h, "J5");
    click_pos(&mut h, units_second_col_pos, PointerButton::Secondary);
    assert!(h.state().grid.context_menu.is_some(), "context menu must open on data cell J5 under Sum of Units / 2025");
    assert!(
        h.query_by_label_contains("Remove \"Sum of Units\"").is_some(),
        "J5 data cell must resolve Sum of Units via leftward scan on col_first_level + 0"
    );
}
