//! Clicking X-axis labels on a chart focuses the axis, opens Format Chart Area with Horizontal
//! Axis expanded, and lets the user adjust rotation, alignment, and font size.

use egui::{Event, Modifiers, PointerButton, accesskit::Role, vec2};
use egui_kittest::kittest::Queryable as _;
use gridcraft_engine::Session;
use gridcraft_engine::core::CellRef;
use gridcraft_engine::model::AxisLabelAlign;
use gridcraft_ui_egui::{
    SheetApp,
    grid::{ChartAxisTarget, Geo},
};
use serde_json::json;

type Harness = egui_kittest::Harness<'static, SheetApp>;

fn click_at(h: &mut Harness, pos: egui::Pos2) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.run_steps(2);
    h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

#[test]
fn clicking_x_axis_labels_opens_horizontal_axis_formatting_and_applies_changes() {
    let mut session = Session::new();
    session.new_workbook();
    let mut rows: Vec<Vec<serde_json::Value>> = vec![vec![json!("Asset"), json!("Risk")]];
    for i in 1..=10 {
        rows.push(vec![json!(format!("Asset {i:02} - Fleet")), json!(10 + i * 5)]);
    }
    session.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    session.execute("selection.set", json!({"range": "A1:B11"})).unwrap();
    let chart = session.execute("insert.chart", json!({"type": "column", "at": "D3", "width": 360, "height": 240})).unwrap();
    let id = chart["chart"].as_u64().unwrap() as u32;

    let mut h = crate::common::builder().with_size(vec2(1280.0, 820.0)).build_ui_state(
        |ui, app: &mut SheetApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        crate::common::app(session),
    );
    h.run_steps(4);
    // Click inside the X-axis label strip (just above the bottom legend).
    let (x_axis_click, body_click) = {
        let app = h.state();
        let sh = app.session.doc().unwrap().wb.active().unwrap();
        let geo = Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
        let a = sh.charts.iter().find(|c| c.id == id).unwrap().anchor;
        let min = geo.cell_rect(sh, CellRef::parse("D3").unwrap()).min + vec2(a.dx, a.dy) * geo.z;
        (min + vec2(a.width * 0.5, a.height - 55.0) * geo.z, min + vec2(a.width * 0.5, a.height * 0.3) * geo.z)
    };
    click_at(&mut h, x_axis_click);

    assert_eq!(h.state().selected_chart(), Some(id));
    assert_eq!(h.state().grid.chart_axis_focus, Some((id, ChartAxisTarget::X)));
    assert_eq!(h.state().grid.pane.as_deref(), Some("formatChart"));

    // The Horizontal Axis section expanded automatically: click Vertical (-90°) and Left alignment.
    let header_left = h.get_by_role_and_label(Role::DisclosureTriangle, "Horizontal Axis").rect().min.x;
    h.query_all_by_label("Vertical (-90°)").find(|n| n.rect().min.x >= header_left - 4.0).expect("Vertical (-90°) button in Horizontal Axis").click();
    h.run_steps(3);
    h.query_all_by_label("Left").find(|n| n.rect().min.x >= header_left - 4.0).expect("Left alignment button in Horizontal Axis").click();
    h.run_steps(3);

    {
        let ch = h.state().session.doc().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id).unwrap();
        assert_eq!(ch.x_axis.rotation, Some(-90.0));
        assert_eq!(ch.x_axis.align, Some(AxisLabelAlign::Left));
    }

    // Clicking the chart plot body clears axis focus while keeping the chart selected.
    click_at(&mut h, body_click);
    assert_eq!(h.state().selected_chart(), Some(id));
    assert_eq!(h.state().grid.chart_axis_focus, None);
}

#[test]
fn horizontal_bar_labels_axes_by_orientation_and_hides_unsupported_controls() {
    let mut session = Session::new();
    session.new_workbook();
    session.execute("range.setValues", json!({"range": "A1", "values": [["Asset", "Risk"], ["A1", 10], ["A2", 20], ["A3", 30]]})).unwrap();
    session.execute("selection.set", json!({"range": "A1:B4"})).unwrap();
    let chart = session.execute("insert.chart", json!({"type": "bar", "at": "D3", "width": 360, "height": 240})).unwrap();
    let id = chart["chart"].as_u64().unwrap() as u32;

    let mut h = crate::common::builder().with_size(vec2(1280.0, 820.0)).build_ui_state(
        |ui, app: &mut SheetApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        crate::common::app(session),
    );
    h.run_steps(4);
    // Click inside the vertical category axis on the left edge of the horizontal bar chart.
    let cat_axis_click = {
        let app = h.state();
        let sh = app.session.doc().unwrap().wb.active().unwrap();
        let geo = Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
        let a = sh.charts.iter().find(|c| c.id == id).unwrap().anchor;
        let min = geo.cell_rect(sh, CellRef::parse("D3").unwrap()).min + vec2(a.dx, a.dy) * geo.z;
        min + vec2(12.0, a.height * 0.45) * geo.z
    };
    click_at(&mut h, cat_axis_click);

    assert_eq!(h.state().grid.chart_axis_focus, Some((id, ChartAxisTarget::X)));
    assert_eq!(h.state().grid.pane.as_deref(), Some("formatChart"));
    let header_left = h.get_by_role_and_label(Role::DisclosureTriangle, "Vertical Axis").rect().min.x;
    // Rotation and Alignment controls must be hidden on horizontal bar charts.
    assert!(
        h.query_all_by_label("Vertical (-90°)").find(|n| n.rect().min.x >= header_left - 4.0).is_none(),
        "Horizontal bar chart must not expose dead rotation controls"
    );
    assert!(
        h.query_all_by_label("Left").find(|n| n.rect().min.x >= header_left - 4.0).is_none(),
        "Horizontal bar chart must not expose dead alignment controls"
    );
    // Interval control remains wired for horizontal bar category axes.
    assert!(
        h.query_all_by_label("All").find(|n| n.rect().min.x >= header_left - 4.0).is_some(),
        "Horizontal bar chart should keep Interval controls on its category axis"
    );

    // Switching to Scatter (numeric X-axis) labels it Horizontal Axis and still hides Rotation/Alignment.
    h.state_mut().session.execute("chart.set", json!({"chart": id, "type": "scatter", "subtype": ""})).unwrap();
    h.state_mut().grid.chart_axis_focus = Some((id, ChartAxisTarget::X));
    h.state_mut().grid.chart_axis_expand = true;
    h.run_steps(4);
    let scatter_left = h.get_by_role_and_label(Role::DisclosureTriangle, "Horizontal Axis").rect().min.x;
    assert!(
        h.query_all_by_label("Vertical (-90°)").find(|n| n.rect().min.x >= scatter_left - 4.0).is_none(),
        "Scatter chart must not expose dead rotation controls on numeric X-axis"
    );
    assert!(
        h.query_all_by_label("Left").find(|n| n.rect().min.x >= scatter_left - 4.0).is_none(),
        "Scatter chart must not expose dead alignment controls on numeric X-axis"
    );
}

#[test]
fn angle_slider_focus_loss_without_edit_keeps_auto_rotation() {
    let mut session = Session::new();
    session.new_workbook();
    let mut rows: Vec<Vec<serde_json::Value>> = vec![vec![json!("Asset"), json!("Risk")]];
    for i in 1..=10 {
        rows.push(vec![json!(format!("Asset {i:02} - Fleet")), json!(10 + i * 5)]);
    }
    session.execute("range.setValues", json!({"range": "A1", "values": rows})).unwrap();
    session.execute("selection.set", json!({"range": "A1:B11"})).unwrap();
    let chart = session.execute("insert.chart", json!({"type": "column", "at": "D3", "width": 360, "height": 240})).unwrap();
    let id = chart["chart"].as_u64().unwrap() as u32;

    let mut h = crate::common::builder().with_size(vec2(1280.0, 820.0)).build_ui_state(
        |ui, app: &mut SheetApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        crate::common::app(session),
    );
    h.run_steps(4);
    // Click inside the X-axis label strip to select the chart and expand Horizontal Axis.
    let x_axis_click = {
        let app = h.state();
        let sh = app.session.doc().unwrap().wb.active().unwrap();
        let geo = Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
        let a = sh.charts.iter().find(|c| c.id == id).unwrap().anchor;
        let min = geo.cell_rect(sh, CellRef::parse("D3").unwrap()).min + vec2(a.dx, a.dy) * geo.z;
        min + vec2(a.width * 0.5, a.height - 55.0) * geo.z
    };
    click_at(&mut h, x_axis_click);
    assert_eq!(h.state().selected_chart(), Some(id));
    assert_eq!(h.state().grid.chart_axis_focus, Some((id, ChartAxisTarget::X)));
    // Focus the Angle slider then blur it by clicking elsewhere without editing.
    let slider = h.get_by_role_and_label(Role::Slider, "Angle");
    slider.focus();
    h.run_steps(2);
    click_at(&mut h, egui::pos2(10.0, 10.0));
    let ch = h.state().session.doc().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id).unwrap();
    assert_eq!(ch.x_axis.rotation, None, "Losing focus on Angle slider without edits must not commit xAxisRotation=0");
}
