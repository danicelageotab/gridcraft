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

#[test]
fn clicking_chart_elements_selects_and_formats_them_via_home_ribbon_and_pane() {
    let (mut h, id) = chart_harness();

    // Compute screen position of the rendered Chart Title and Legend using the chart's own regions.
    let (title_pos, legend_pos) = {
        let app = h.state();
        let d = app.session.active().unwrap();
        let si = d.wb.active_sheet();
        let sh = d.wb.active().unwrap();
        let ch = sh.charts.iter().find(|c| c.id == id).unwrap();
        let geo = gridcraft_ui_egui::grid::Geo::new(sh, app.grid.rect.unwrap(), app.view().scroll);
        let obj_rect = gridcraft_ui_egui::chartview::object_rect(&geo, sh, ObjRef::new(ObjKind::Chart, id)).unwrap();
        let data = gridcraft_chart::resolve(&d.wb, si, ch);
        let rendered = gridcraft_chart::render_with_regions(ch, &data, ch.anchor.width, ch.anchor.height, &ApproxMeasure);
        let tb = rendered.element_bounds(ChartElement::ChartTitle).expect("title bounds");
        let lb = rendered.element_bounds(ChartElement::Legend).expect("legend bounds");
        let to_screen =
            |b: gridcraft_chart::ChartRegion| egui::pos2(obj_rect.left() + (b.x + b.w / 2.0) * geo.z, obj_rect.top() + (b.y + b.h / 2.0) * geo.z);
        (to_screen(tb), to_screen(lb))
    };

    // Click directly on the Chart Title -> selects chart and ChartTitle element.
    h.input_mut().events.push(egui::Event::PointerMoved(title_pos));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: title_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: title_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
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
    {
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
        match title_prim {
            Prim::Text { font, size, italic, underline, color, align, .. } => {
                assert_eq!(font.as_deref(), Some("Georgia"));
                assert!((*size - 20.0).abs() < 0.01);
                assert!(*italic && *underline);
                assert_eq!(*color, [0xCC, 0x22, 0x33, 0xFF]);
                assert_eq!(*align, HAlign::Left);
            }
            _ => unreachable!(),
        }
    }

    // Format Chart pane header reflects the selected sub-element.
    h.state_mut().grid.pane = Some("formatChart".into());
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Label, "Format Chart Title").is_some());

    // Clicking the Legend switches selection to Legend and updates pane header.
    h.input_mut().events.push(egui::Event::PointerMoved(legend_pos));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: legend_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(1);
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: legend_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    h.run_steps(2);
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
