//! The Format Chart Area pane's Fill and Border sections control chart area fill, border removal,
//! solid color, and border width through `chart.set`.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2};
use egui_kittest::kittest::Queryable;
use gridcraft_engine::Session;
use gridcraft_engine::model::{ChartAreaStyle, Color, ObjKind, ObjRef};
use serde_json::json;

fn open_format_chart() -> (crate::common::Harness, u32) {
    let mut session = Session::new();
    session.new_workbook();
    session.execute("range.setValues", json!({"range": "A1", "values": [["Quarter", "Sales"], ["Q1", 10], ["Q2", 25]]})).unwrap();
    let id = session.execute("insert.chart", json!({"range": "A1:B3", "type": "column", "at": "D3"})).unwrap()["chart"].as_u64().unwrap() as u32;
    let mut h = crate::support::harness(session, 4);
    h.state_mut().selected_object = Some(ObjRef::new(ObjKind::Chart, id));
    h.state_mut().grid.pane = Some("formatChart".into());
    h.run_steps(2);
    (h, id)
}

fn area_style(h: &crate::common::Harness, id: u32) -> ChartAreaStyle {
    h.state().session.active().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id).unwrap().area_style.clone()
}

fn click_at(h: &mut crate::common::Harness, pos: Pos2) {
    h.input_mut().events.push(Event::PointerMoved(pos));
    h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.input_mut().events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn format_chart_pane_removes_and_customizes_chart_border() {
    let (mut h, id) = open_format_chart();
    assert!(area_style(&h, id).is_default());

    h.get_by_role_and_label(Role::DisclosureTriangle, "Border").click();
    h.run_steps(2);

    // Removing the border sets `no_line` and suppresses the outer stroke when rendered.
    h.get_by_role_and_label(Role::RadioButton, "No line").click();
    h.run_steps(2);
    assert!(area_style(&h, id).no_line);
    assert!(!area_style(&h, id).no_fill);

    // Switching to Solid line enables border color and width controls.
    h.get_by_role_and_label(Role::RadioButton, "Solid line").click();
    h.run_steps(2);
    let st = area_style(&h, id);
    assert!(!st.no_line);
    assert_eq!(st.line_color, Some(Color::Rgb(0xD9D9D9)));

    let width_rect = h.get_all_by_role(Role::SpinButton).next().unwrap().rect();
    click_at(&mut h, width_rect.center());
    for ch in ["2", ".", "5"] {
        h.input_mut().events.push(Event::Text(ch.into()));
        h.run_steps(2);
    }
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(area_style(&h, id).line_width, Some(2.5));

    // Automatic restores the default border.
    h.get_by_role_and_label(Role::RadioButton, "Automatic").click();
    h.run_steps(2);
    assert!(area_style(&h, id).is_default());
}

#[test]
fn format_chart_pane_controls_chart_area_fill() {
    let (mut h, id) = open_format_chart();
    h.get_by_role_and_label(Role::DisclosureTriangle, "Fill").click();
    h.run_steps(2);

    h.get_by_role_and_label(Role::RadioButton, "No fill").click();
    h.run_steps(2);
    assert!(area_style(&h, id).no_fill);
    assert!(!area_style(&h, id).no_line);

    h.get_by_role_and_label(Role::RadioButton, "Solid fill").click();
    h.run_steps(2);
    let st = area_style(&h, id);
    assert!(!st.no_fill);
    assert_eq!(st.fill, Some(Color::Rgb(0xFFFFFF)));

    h.get_by_role_and_label(Role::RadioButton, "Automatic").click();
    h.run_steps(2);
    assert!(area_style(&h, id).is_default());
}
