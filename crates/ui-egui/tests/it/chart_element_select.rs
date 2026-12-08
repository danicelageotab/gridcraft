//! Clicking chart elements directly on a chart selects them, exposes their style in the Home
//! ribbon and Format Chart pane, and routes font/size/colour/alignment edits to that element.

use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use gridcraft_chart::{ApproxMeasure, HAlign, Prim};
use gridcraft_engine::Session;
use gridcraft_engine::model::{ChartElement, Color, LegendPos, ObjKind, ObjRef, ShapeTextAlign, ShapeTextAnchor};
use gridcraft_ui_egui::SheetApp;
use serde_json::json;

type Harness = egui_kittest::Harness<'static, SheetApp>;

fn chart_harness() -> (Harness, u32) {
    let mut session = Session::new();
    session.new_workbook();
    session.execute("range.setValues", json!({"range": "A1", "values": [["Quarter", "North", "South"], ["Q1", 10, 30], ["Q2", 30, 15]]})).unwrap();
    session.execute("selection.set", json!({"range": "A1:C3"})).unwrap();
    let res = session.execute("insert.chart", json!({"type": "column", "at": "E2"})).unwrap();
    let id = res["chart"].as_u64().unwrap() as u32;
    session
        .execute(
            "chart.set",
            json!({
                "chart": id,
                "title": "Sales Overview",
                "legend": "bottom",
                "xTitle": "Quarter",
                "yTitle": "Units",
                "dataLabels": true
            }),
        )
        .unwrap();
    let mut h = crate::support::harness(session, 4);
    h.run_steps(2);
    (h, id)
}

fn click_at(h: &mut Harness, pos: egui::Pos2) {
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
}

fn element_screen_center(h: &Harness, id: u32, el: ChartElement) -> egui::Pos2 {
    let app = h.state();
    let d = app.session.active().unwrap();
    let si = d.wb.active_sheet();
    let sh = d.wb.active().unwrap();
    let ch = sh.charts.iter().find(|c| c.id == id).unwrap();
    let geo = gridcraft_ui_egui::grid::Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
    let obj_rect = gridcraft_ui_egui::chartview::object_rect(&geo, sh, ObjRef::new(ObjKind::Chart, id)).unwrap();
    let data = gridcraft_chart::resolve(&d.wb, si, ch);
    let rendered = gridcraft_chart::render_with_regions(ch, &data, ch.anchor.width, ch.anchor.height, &ApproxMeasure);
    let b = rendered.element_bounds(el).expect("element bounds");
    egui::pos2(obj_rect.left() + (b.x + b.w / 2.0) * geo.z, obj_rect.top() + (b.y + b.h / 2.0) * geo.z)
}

#[test]
fn clicking_chart_title_formats_via_home_ribbon_and_pane() {
    let (mut h, id) = chart_harness();
    let title_pos = element_screen_center(&h, id, ChartElement::ChartTitle);

    // Click directly on the Chart Title -> selects chart and ChartTitle element.
    click_at(&mut h, title_pos);
    assert_eq!(h.state().selected_object, Some(ObjRef::new(ObjKind::Chart, id)));
    assert_eq!(h.state().selected_chart_element, Some(ChartElement::ChartTitle));

    // Home ribbon formatting commands route to the selected Chart Title.
    assert!(h.state_mut().try_format_selected_chart("home.fontName", &json!({"name": "Georgia"})));
    assert!(h.state_mut().try_format_selected_chart("home.fontSize", &json!({"size": 20})));
    assert!(h.state_mut().try_format_selected_chart("home.italic", &json!({})));
    assert!(h.state_mut().try_format_selected_chart("home.underline", &json!({})));
    assert!(h.state_mut().try_format_selected_chart("home.fontColor", &json!({"color": "#CC2233"})));
    assert!(h.state_mut().try_format_selected_chart("home.alignLeft", &json!({})));
    assert!(h.state_mut().try_format_selected_chart("home.alignTop", &json!({})));
    h.run_steps(2);

    // Model + Home ribbon active style + rendered Prim::Text all reflect the edits.
    let app = h.state();
    let d = app.session.active().unwrap();
    let si = d.wb.active_sheet();
    let ch = d.wb.active().unwrap().charts.iter().find(|c| c.id == id).unwrap();
    assert_eq!(ch.element_styles.title.font.as_deref(), Some("Georgia"));
    assert_eq!(ch.element_styles.title.size, Some(20.0));
    assert_eq!(ch.element_styles.title.italic, Some(true));
    assert_eq!(ch.element_styles.title.underline, Some(true));
    assert_eq!(ch.element_styles.title.color, Some(Color::Rgb(0xCC2233)));
    assert_eq!(ch.element_styles.title.align, Some(ShapeTextAlign::Left));
    assert_eq!(ch.element_styles.title.valign, Some(ShapeTextAnchor::Top));

    let active = app.chart_element_active_style().unwrap();
    assert_eq!(active.font.name, "Georgia");
    assert!((active.font.size - 20.0).abs() < 0.01);
    assert!(active.font.italic);

    let data = gridcraft_chart::resolve(&d.wb, si, ch);
    let prims = gridcraft_chart::render(ch, &data, ch.anchor.width, ch.anchor.height, &ApproxMeasure);
    let title_prim = prims.iter().find(|p| matches!(p, Prim::Text { text, .. } if text == "Sales Overview")).unwrap();
    let Prim::Text { font, size, italic, underline, color, align, .. } = title_prim else { panic!("title is a text prim") };
    assert_eq!(font.as_deref(), Some("Georgia"));
    assert!((*size - 20.0).abs() < 0.01);
    assert!(*italic && *underline);
    assert_eq!(*color, [0xCC, 0x22, 0x33, 0xFF]);
    assert_eq!(*align, HAlign::Left);

    // Format Chart pane header reflects the selected sub-element.
    h.state_mut().grid.pane = Some("formatChart".into());
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Label, "Format Chart Title").is_some());
}

#[test]
fn clicking_chart_legend_selects_and_deletes_only_legend() {
    let (mut h, id) = chart_harness();
    let legend_pos = element_screen_center(&h, id, ChartElement::Legend);

    // Clicking the Legend switches selection to Legend and updates pane header.
    h.state_mut().grid.pane = Some("formatChart".into());
    h.run_steps(2);
    click_at(&mut h, legend_pos);
    assert_eq!(h.state().selected_object, Some(ObjRef::new(ObjKind::Chart, id)));
    assert_eq!(h.state().selected_chart_element, Some(ChartElement::Legend));
    assert!(h.query_by_role_and_label(Role::Label, "Format Legend").is_some());

    // Delete removes ONLY the Legend while keeping the chart alive.
    assert!(h.state_mut().delete_selected_object());
    h.run_steps(2);
    let ch = h.state().session.active().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id).expect("chart still exists");
    assert_eq!(ch.legend, LegendPos::None);
    assert_eq!(h.state().selected_object, Some(ObjRef::new(ObjKind::Chart, id)));
    assert_eq!(h.state().selected_chart_element, Some(ChartElement::ChartArea));
}

#[test]
fn delete_on_non_removable_sub_element_keeps_chart_and_per_series_data_labels_delete_only_target() {
    let (mut h, id) = chart_harness();
    h.state_mut().select_object_id(Some(id));

    // Pressing Delete/Backspace on non-removable sub-elements must NOT delete the chart.
    for el in [ChartElement::XAxis, ChartElement::YAxis, ChartElement::Series(0), ChartElement::PlotArea] {
        h.state_mut().selected_chart_element = Some(el);
        assert!(h.state_mut().delete_selected_object(), "Delete must stay consumed for {el:?}");
        assert!(
            h.state().session.active().unwrap().wb.active().unwrap().charts.iter().any(|c| c.id == id),
            "chart must survive Delete on non-removable {el:?}"
        );
    }

    // Deleting DataLabels(0) removes only Series 0's labels while Series 1 keeps its labels.
    h.state_mut().selected_chart_element = Some(ChartElement::DataLabels(0));
    assert!(h.state_mut().delete_selected_object());
    let ch = h.state().session.active().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id).expect("chart survives");
    assert!(ch.data_labels);
    assert!(ch.series[0].data_labels.as_ref().is_some_and(|d| d.delete));
    assert!(ch.series[1].data_labels.is_none());

    // Only ChartArea (or None) deletes the whole chart.
    h.state_mut().selected_chart_element = Some(ChartElement::ChartArea);
    assert!(h.state_mut().delete_selected_object());
    assert!(h.state().session.active().unwrap().wb.active().unwrap().charts.is_empty());
}

#[test]
fn unstyled_chart_title_bold_default_matches_renderer() {
    let (mut h, id) = chart_harness();
    h.state_mut().select_object_id(Some(id));
    h.state_mut().selected_chart_element = Some(ChartElement::ChartTitle);
    let active = h.state().chart_element_active_style().unwrap();
    assert!(!active.font.bold, "unstyled ChartTitle UI bold state must match unbold renderer default");
    let d = h.state().session.active().unwrap();
    let si = d.wb.active_sheet();
    let ch = d.wb.active().unwrap().charts.iter().find(|c| c.id == id).unwrap();
    let prims = gridcraft_chart::render(ch, &gridcraft_chart::resolve(&d.wb, si, ch), ch.anchor.width, ch.anchor.height, &ApproxMeasure);
    let title_prim = prims.iter().find(|p| matches!(p, Prim::Text { text, .. } if text == "Sales Overview")).unwrap();
    let Prim::Text { bold, .. } = title_prim else { panic!("title text") };
    assert_eq!(active.font.bold, *bold);
}

#[test]
fn rtl_hit_chart_element_maps_screen_x_without_reversing_chart() {
    let (mut h, id) = chart_harness();
    h.state_mut().session.execute("chart.set", json!({"chart": id, "legend": "right"})).unwrap();
    {
        let d = h.state_mut().session.doc_mut().unwrap();
        let si = d.wb.active_sheet();
        std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().right_to_left = true;
    }
    h.run_steps(2);

    let app = h.state();
    let d = app.session.active().unwrap();
    let si = d.wb.active_sheet();
    let sh = d.wb.active().unwrap();
    let ch = sh.charts.iter().find(|c| c.id == id).unwrap();
    let geo = gridcraft_ui_egui::grid::Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
    assert!(geo.rtl);
    let logical_rect = gridcraft_ui_egui::chartview::object_rect(&geo, sh, ObjRef::new(ObjKind::Chart, id)).unwrap();
    let screen_rect = geo.mirror_rect(logical_rect);
    let data = gridcraft_chart::resolve(&d.wb, si, ch);
    let rendered = gridcraft_chart::render_with_regions(ch, &data, ch.anchor.width, ch.anchor.height, &ApproxMeasure);

    // Legend sits on the right side of the chart visually; its mirrored logical x must hit Legend.
    let leg = rendered.element_bounds(ChartElement::Legend).expect("legend bounds");
    let screen_pt = egui::pos2(screen_rect.left() + (leg.x + leg.w / 2.0) * geo.z, screen_rect.top() + (leg.y + leg.h / 2.0) * geo.z);
    let logical_pt = geo.mirror_pos(screen_pt);
    assert_eq!(gridcraft_ui_egui::chartview::hit_chart_element(app, &geo, sh, id, logical_pt), Some(ChartElement::Legend));

    // YAxis sits on the left side of the chart visually; its mirrored logical x must hit YAxis.
    let yax = rendered.element_bounds(ChartElement::YAxis).expect("yaxis bounds");
    let y_screen = egui::pos2(screen_rect.left() + (yax.x + yax.w / 2.0) * geo.z, screen_rect.top() + (yax.y + yax.h / 2.0) * geo.z);
    assert_eq!(gridcraft_ui_egui::chartview::hit_chart_element(app, &geo, sh, id, geo.mirror_pos(y_screen)), Some(ChartElement::YAxis));
}

#[test]
fn funnel_y_axis_survives_prune_and_chart_switch_escape_sync_axis_focus() {
    let (mut h, id_a) = chart_harness();
    let id_b = h.state_mut().session.execute("insert.chart", json!({"type": "funnel", "at": "K2"})).unwrap()["chart"].as_u64().unwrap() as u32;
    h.run_steps(2);

    // Selecting XAxis on chart A sets chart_axis_focus and chart_axis_expand.
    h.state_mut().select_object_id(Some(id_a));
    let ch_a = h.state().session.active().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id_a).unwrap().clone();
    h.state_mut().select_chart_element(&ch_a, ChartElement::XAxis);
    assert_eq!(h.state().selected_chart_element, Some(ChartElement::XAxis));
    assert_eq!(h.state().grid.chart_axis_focus, Some((id_a, gridcraft_ui_egui::grid::ChartAxisTarget::X)));
    assert!(h.state().grid.chart_axis_expand);

    // Switching chart A -> chart B resets selected_chart_element and chart_axis_focus.
    h.state_mut().select_object_id(Some(id_b));
    assert_eq!(h.state().selected_chart(), Some(id_b));
    assert_eq!(h.state().selected_chart_element, None);
    assert_eq!(h.state().grid.chart_axis_focus, None);
    assert!(!h.state().grid.chart_axis_expand);

    // Funnel YAxis stays selected across prune_selected_object() (not pruned back to ChartArea).
    let ch_b = h.state().session.active().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id_b).unwrap().clone();
    h.state_mut().select_chart_element(&ch_b, ChartElement::YAxis);
    h.state_mut().prune_selected_object();
    assert_eq!(h.state().selected_chart_element, Some(ChartElement::YAxis));
    assert_eq!(h.state().grid.chart_axis_focus, None);

    // Back on chart A, Escape clears both sub-element selection and chart_axis_focus.
    h.state_mut().select_object_id(Some(id_a));
    h.state_mut().select_chart_element(&ch_a, ChartElement::XAxis);
    h.input_mut().events.push(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
    assert_eq!(h.state().selected_chart_element, Some(ChartElement::ChartArea));
    assert_eq!(h.state().grid.chart_axis_focus, None);
    assert!(!h.state().grid.chart_axis_expand);
}
