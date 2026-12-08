//! Selecting, resizing, deleting and opening floating objects (charts, pictures, shapes,
//! equations and slicers). Painting and hit-testing live in `chartview`.

use egui::{CursorIcon, Pos2, Rect, Vec2};
use gridcraft_engine::model::{
    Chart, ChartElement, ChartKind, Color, DataLabels, HAlign, LegendPos, ObjKind, ObjRef, ShapeKind, ShapeTextAlign, ShapeTextAnchor, Sheet, Style,
    Underline, VAlign,
};
use serde_json::{Map, Value as Json, json};

use crate::SheetApp;

/// One of the eight resize handles on a selected object's frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Handle {
    pub const ALL: [Handle; 8] =
        [Handle::TopLeft, Handle::Top, Handle::TopRight, Handle::Left, Handle::Right, Handle::BottomLeft, Handle::Bottom, Handle::BottomRight];

    /// Which edges the handle moves: -1 the left or top edge, 1 the right or bottom edge, 0 neither.
    pub fn sides(self) -> (i8, i8) {
        match self {
            Handle::TopLeft => (-1, -1),
            Handle::Top => (0, -1),
            Handle::TopRight => (1, -1),
            Handle::Left => (-1, 0),
            Handle::Right => (1, 0),
            Handle::BottomLeft => (-1, 1),
            Handle::Bottom => (0, 1),
            Handle::BottomRight => (1, 1),
        }
    }

    /// Where the handle sits on `r`.
    pub fn pos(self, r: Rect) -> Pos2 {
        let (sx, sy) = self.sides();
        let x = match sx {
            -1 => r.left(),
            1 => r.right(),
            _ => r.center().x,
        };
        let y = match sy {
            -1 => r.top(),
            1 => r.bottom(),
            _ => r.center().y,
        };
        Pos2::new(x, y)
    }

    /// The pointer shape over the handle (on a right-to-left sheet the diagonals swap, as the
    /// frame is mirrored on screen).
    pub fn cursor(self, rtl: bool) -> CursorIcon {
        match self {
            Handle::TopLeft | Handle::BottomRight if !rtl => CursorIcon::ResizeNwSe,
            Handle::TopRight | Handle::BottomLeft if rtl => CursorIcon::ResizeNwSe,
            Handle::TopLeft | Handle::BottomRight | Handle::TopRight | Handle::BottomLeft => CursorIcon::ResizeNeSw,
            Handle::Left | Handle::Right => CursorIcon::ResizeHorizontal,
            Handle::Top | Handle::Bottom => CursorIcon::ResizeVertical,
        }
    }
}

/// The handle of `r` under `p`: the nearest one within reach. Corners reach further than edge
/// midpoints, and the reach shrinks on small objects so that their middle still moves them.
pub fn handle_at(r: Rect, p: Pos2) -> Option<Handle> {
    let small = r.width().min(r.height());
    Handle::ALL
        .into_iter()
        .map(|h| {
            let (sx, sy) = h.sides();
            let reach = if sx != 0 && sy != 0 { 10.0f32 } else { 7.0 }.min((small / 3.0).max(4.0));
            (h, (h.pos(r) - p).length(), reach)
        })
        .filter(|(_, d, reach)| d <= reach)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(h, ..)| h)
}

/// The smallest size (points) a resize leaves: lines and arrows may lie flat, every other object
/// keeps some body.
pub fn min_size(sh: &Sheet, o: ObjRef) -> Vec2 {
    let flat = o.kind == ObjKind::Shape && sh.shapes.iter().any(|s| s.id == o.id && matches!(s.kind, ShapeKind::Line | ShapeKind::Arrow));
    if flat { Vec2::new(1.0, 0.0) } else { Vec2::new(8.0, 8.0) }
}

/// The sheet-point rectangle `[x0, y0, x1, y1]` after dragging `handle` by `d` points. Only the
/// grabbed edges move; they never cross the opposite edge (each keeps `min` from it) or leave
/// the sheet's top-left corner.
pub fn resized(orig: [f32; 4], handle: Handle, d: Vec2, min: Vec2) -> [f32; 4] {
    let [mut x0, mut y0, mut x1, mut y1] = orig;
    let (sx, sy) = handle.sides();
    match sx {
        -1 => x0 = (x0 + d.x).min(x1 - min.x).max(0.0),
        1 => x1 = (x1 + d.x).max(x0 + min.x),
        _ => {}
    }
    match sy {
        -1 => y0 = (y0 + d.y).min(y1 - min.y).max(0.0),
        1 => y1 = (y1 + d.y).max(y0 + min.y),
        _ => {}
    }
    [x0, y0, x1, y1]
}

/// What double-clicking an object opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenAction {
    /// Edit a text box's text in place (`text_box.rs`).
    EditText(u32),
    /// The Format Chart pane.
    FormatChart(u32),
    /// A form control's editor: a button's text, else Format Control.
    EditControl(u32),
    /// The equation editor.
    EditEquation(u32),
    /// Nothing beyond selecting it.
    Select,
}

pub fn open_action(sh: &Sheet, o: ObjRef) -> OpenAction {
    match o.kind {
        ObjKind::Chart => OpenAction::FormatChart(o.id),
        ObjKind::Equation => OpenAction::EditEquation(o.id),
        ObjKind::Shape if sh.shapes.iter().any(|s| s.id == o.id && matches!(s.kind, ShapeKind::TextBox | ShapeKind::WordArt)) => {
            OpenAction::EditText(o.id)
        }
        ObjKind::Control => OpenAction::EditControl(o.id),
        ObjKind::Shape | ObjKind::Image | ObjKind::Slicer | ObjKind::Group => OpenAction::Select,
    }
}

impl SheetApp {
    /// Double-click on an object: selects it and opens what edits it (a text box in place, the
    /// Format Chart pane, the equation editor).
    pub fn open_object(&mut self, o: ObjRef) -> OpenAction {
        if self.selected_object != Some(o) {
            self.selected_chart_element = None;
            self.grid.chart_axis_focus = None;
            self.grid.chart_axis_expand = false;
        }
        self.selected_object = Some(o);
        let action = self.session.active().and_then(|d| d.wb.active()).map_or(OpenAction::Select, |sh| open_action(sh, o));
        match action {
            OpenAction::EditText(id) => {
                self.begin_text_box_edit(id);
            }
            OpenAction::FormatChart(_) => self.grid.pane = Some("formatChart".into()),
            OpenAction::EditControl(id) => crate::control_ui::edit(self, id),
            OpenAction::EditEquation(id) => self.open_dialog("equation", json!({"id": id})),
            OpenAction::Select => {}
        }
        action
    }

    /// The selected object's id when it is a chart (the Chart Design tab and Format Chart pane).
    pub fn selected_chart(&self) -> Option<u32> {
        self.selected_object.filter(|o| o.kind == ObjKind::Chart).map(|o| o.id)
    }

    /// The selected chart sub-element, defaulting to `ChartArea` when a chart is selected.
    pub fn selected_chart_element_or_area(&self) -> ChartElement {
        self.selected_chart_element.unwrap_or(ChartElement::ChartArea)
    }

    /// Selects sub-element `el` on chart `ch` and keeps `chart_axis_focus`/`chart_axis_expand` in sync.
    pub fn select_chart_element(&mut self, ch: &Chart, el: ChartElement) {
        self.selected_chart_element = Some(el);
        let axis = crate::chartview::axis_target_for_chart(ch, el);
        self.grid.chart_axis_focus = axis.map(|ax| (ch.id, ax));
        self.grid.chart_axis_expand = axis.is_some();
    }

    /// Display label for a chart element (used in the Format pane header, selector and menus).
    pub fn chart_element_label(ch: &Chart, el: ChartElement) -> String {
        match el {
            ChartElement::ChartArea => "Chart Area".to_string(),
            ChartElement::PlotArea => "Plot Area".to_string(),
            ChartElement::ChartTitle => "Chart Title".to_string(),
            ChartElement::Legend => "Legend".to_string(),
            ChartElement::XAxis => "Horizontal Axis".to_string(),
            ChartElement::YAxis => "Vertical Axis".to_string(),
            ChartElement::Y2Axis => "Secondary Vertical Axis".to_string(),
            ChartElement::XAxisTitle => "Horizontal Axis Title".to_string(),
            ChartElement::YAxisTitle => "Vertical Axis Title".to_string(),
            ChartElement::DataLabels(i) => {
                if ch.series.len() <= 1 {
                    "Data Labels".to_string()
                } else {
                    format!("Series {} Data Labels", i + 1)
                }
            }
            ChartElement::Series(i) => {
                let name = ch.series.get(i).and_then(|s| s.name.as_deref()).filter(|n| !n.is_empty());
                match name {
                    Some(n) => format!("Series {} ({n})", i + 1),
                    None => format!("Series {}", i + 1),
                }
            }
            ChartElement::DataTable => "Data Table".to_string(),
        }
    }

    /// Default font size (pt) shown for an unstyled chart element.
    pub fn chart_element_default_size(el: ChartElement) -> f32 {
        match el {
            ChartElement::ChartTitle => 14.0,
            ChartElement::XAxisTitle | ChartElement::YAxisTitle => 10.0,
            _ => 9.0,
        }
    }

    /// Whether `kind` renders coordinate axes (cartesian, statistical, or radar).
    fn chart_has_axes(kind: ChartKind) -> bool {
        !matches!(kind, ChartKind::Pie | ChartKind::Doughnut | ChartKind::Sunburst | ChartKind::Treemap | ChartKind::Funnel)
    }

    /// Whether `ch` renders a visible chart title (explicit non-empty title, or single-series auto-title).
    fn chart_has_title(ch: &Chart) -> bool {
        match &ch.title {
            Some(t) => !t.trim().is_empty(),
            None => ch.series.len() == 1 && ch.series[0].name.is_some(),
        }
    }

    /// All selectable elements currently present on `ch`, in logical order.
    pub fn chart_selectable_elements(ch: &Chart) -> Vec<ChartElement> {
        let mut out = vec![ChartElement::ChartArea];
        if Self::chart_has_title(ch) {
            out.push(ChartElement::ChartTitle);
        }
        if ch.legend != LegendPos::None {
            out.push(ChartElement::Legend);
        }
        if Self::chart_has_axes(ch.kind) {
            out.push(ChartElement::XAxis);
            out.push(ChartElement::YAxis);
            if ch.kind != ChartKind::Radar {
                if ch.series.iter().any(|s| s.secondary) {
                    out.push(ChartElement::Y2Axis);
                }
                if ch.x_title.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                    out.push(ChartElement::XAxisTitle);
                }
                if ch.y_title.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                    out.push(ChartElement::YAxisTitle);
                }
            }
        } else if ch.kind == ChartKind::Funnel {
            out.push(ChartElement::YAxis);
        }
        let series_has_labels = |i: usize| ch.series.get(i).is_some_and(|s| s.data_labels.as_ref().map_or(ch.data_labels, DataLabels::shows_any));
        if ch.series.len() <= 1 {
            if ch.data_labels || series_has_labels(0) {
                out.push(ChartElement::DataLabels(0));
            }
        } else {
            for i in 0..ch.series.len() {
                if series_has_labels(i) {
                    out.push(ChartElement::DataLabels(i));
                }
            }
        }
        if ch.data_table.is_some() {
            out.push(ChartElement::DataTable);
        }
        for i in 0..ch.series.len() {
            out.push(ChartElement::Series(i));
        }
        out
    }

    /// Builds the `chart.formatSelection` JSON payload identifying `chart_id` and `el`.
    pub fn chart_element_params(chart_id: u32, el: ChartElement) -> Map<String, Json> {
        let mut m = Map::new();
        m.insert("chart".into(), json!(chart_id));
        let key = match el {
            ChartElement::ChartArea => "chartArea",
            ChartElement::PlotArea => "plotArea",
            ChartElement::ChartTitle => "title",
            ChartElement::Legend => "legend",
            ChartElement::XAxis => "xAxis",
            ChartElement::YAxis => "yAxis",
            ChartElement::Y2Axis => "y2Axis",
            ChartElement::XAxisTitle => "xAxisTitle",
            ChartElement::YAxisTitle => "yAxisTitle",
            ChartElement::DataLabels(i) => {
                m.insert("series".into(), json!(i));
                "dataLabels"
            }
            ChartElement::Series(i) => {
                m.insert("series".into(), json!(i));
                "series"
            }
            ChartElement::DataTable => "dataTable",
        };
        m.insert("element".into(), json!(key));
        m
    }

    /// Active style reflected in the Home ribbon when a chart (or chart element) is selected.
    pub fn chart_element_active_style(&self) -> Option<Style> {
        if self.editor.is_some() {
            return None;
        }
        let id = self.selected_chart()?;
        let ch = self.session.active()?.wb.active()?.charts.iter().find(|c| c.id == id)?;
        let el = self.selected_chart_element_or_area();
        let eff = ch.effective_text_style(el);
        let mut st = Style::default();
        st.font.name = eff.font.unwrap_or_else(|| "Calibri".to_string());
        st.font.size = eff.size.unwrap_or_else(|| Self::chart_element_default_size(el));
        st.font.bold = eff.bold.unwrap_or(false);
        st.font.italic = eff.italic.unwrap_or(false);
        st.font.underline = if eff.underline.unwrap_or(false) { Underline::Single } else { Underline::None };
        st.font.color = eff.color.unwrap_or(Color::Auto);
        st.align.h = match eff.align {
            Some(ShapeTextAlign::Left) => HAlign::Left,
            Some(ShapeTextAlign::Center) => HAlign::Center,
            Some(ShapeTextAlign::Right) => HAlign::Right,
            None if matches!(el, ChartElement::ChartTitle | ChartElement::XAxisTitle | ChartElement::YAxisTitle) => HAlign::Center,
            None => HAlign::Left,
        };
        st.align.v = match eff.valign {
            Some(ShapeTextAnchor::Top) => VAlign::Top,
            Some(ShapeTextAnchor::Middle) => VAlign::Center,
            Some(ShapeTextAnchor::Bottom) => VAlign::Bottom,
            None => VAlign::Center,
        };
        Some(st)
    }

    /// Routes Home tab Font/Alignment commands and keyboard shortcuts (`Ctrl+B/I/U`) to the
    /// selected chart element when a chart is selected and no cell editor is open.
    pub fn try_format_selected_chart(&mut self, id: &str, params: &Json) -> bool {
        if self.editor.is_some() {
            return false;
        }
        let Some(chart_id) = self.selected_chart() else { return false };
        let Some(st) = self.chart_element_active_style() else { return false };
        let raw_el = self.selected_chart_element_or_area();
        let el = if raw_el == ChartElement::PlotArea { ChartElement::ChartArea } else { raw_el };
        let mut m = Self::chart_element_params(chart_id, el);
        const SIZES: &[f32] = &[6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 22.0, 24.0, 26.0, 28.0, 36.0, 48.0, 72.0];
        match id {
            "home.fontName" => {
                let Some(name) = params.get("name").and_then(Json::as_str) else { return false };
                m.insert("font".into(), json!(name));
            }
            "home.fontSize" => {
                let Some(sz) = params.get("size").and_then(Json::as_f64) else { return false };
                m.insert("fontSize".into(), json!(sz));
            }
            "home.increaseFontSize" => {
                let cur = st.font.size;
                let next = SIZES.iter().copied().find(|&s| s > cur + 0.01).unwrap_or((cur + 2.0).min(200.0));
                m.insert("fontSize".into(), json!(next));
            }
            "home.decreaseFontSize" => {
                let cur = st.font.size;
                let prev = SIZES.iter().copied().rev().find(|&s| s < cur - 0.01).unwrap_or((cur - 1.0).max(4.0));
                m.insert("fontSize".into(), json!(prev));
            }
            "home.bold" => {
                m.insert("bold".into(), json!(!st.font.bold));
            }
            "home.italic" => {
                m.insert("italic".into(), json!(!st.font.italic));
            }
            "home.underline" => {
                let cur = st.font.underline != Underline::None;
                m.insert("underline".into(), json!(!cur));
            }
            "home.fontColor" => {
                let Some(c) = params.get("color").and_then(Json::as_str) else { return false };
                if c.eq_ignore_ascii_case("auto") || c.eq_ignore_ascii_case("none") || c.is_empty() {
                    m.insert("textColor".into(), Json::Null);
                } else {
                    m.insert("textColor".into(), json!(c));
                }
            }
            "home.alignLeft" => {
                m.insert("align".into(), json!("left"));
            }
            "home.alignCenter" => {
                m.insert("align".into(), json!("center"));
            }
            "home.alignRight" => {
                m.insert("align".into(), json!("right"));
            }
            "home.alignTop" => {
                m.insert("valign".into(), json!("top"));
            }
            "home.alignMiddle" => {
                m.insert("valign".into(), json!("middle"));
            }
            "home.alignBottom" => {
                m.insert("valign".into(), json!("bottom"));
            }
            "home.fillColor" if matches!(el, ChartElement::Series(_)) => {
                let Some(c) = params.get("color").and_then(Json::as_str) else { return false };
                if c.eq_ignore_ascii_case("auto") || c.eq_ignore_ascii_case("none") || c.is_empty() {
                    m.insert("color".into(), Json::Null);
                } else {
                    m.insert("color".into(), json!(c));
                }
            }
            _ => return false,
        }
        self.run_or_alert("chart.formatSelection", Json::Object(m));
        true
    }

    /// Removes a deletable chart sub-element (title, legend, axis title, data labels, data table).
    /// Returns false when `el` is not individually removable (e.g. `ChartArea`, axes, series).
    pub fn delete_selected_chart_element(&mut self, chart_id: u32, el: ChartElement) -> bool {
        let params = match el {
            ChartElement::ChartTitle => json!({"chart": chart_id, "element": "title", "on": false}),
            ChartElement::Legend => json!({"chart": chart_id, "element": "legend", "on": false}),
            ChartElement::XAxisTitle => json!({"chart": chart_id, "element": "xAxisTitle", "on": false}),
            ChartElement::YAxisTitle => json!({"chart": chart_id, "element": "yAxisTitle", "on": false}),
            ChartElement::DataLabels(i) => {
                let has_series = self
                    .session
                    .active()
                    .and_then(|d| d.wb.active())
                    .and_then(|sh| sh.charts.iter().find(|c| c.id == chart_id))
                    .is_some_and(|ch| i < ch.series.len());
                if has_series {
                    json!({"chart": chart_id, "element": "dataLabels", "series": i, "on": false})
                } else {
                    json!({"chart": chart_id, "element": "dataLabels", "on": false})
                }
            }
            ChartElement::DataTable => json!({"chart": chart_id, "element": "dataTable", "on": false}),
            _ => return false,
        };
        self.run_or_alert("chart.addElement", params);
        self.selected_chart_element = Some(ChartElement::ChartArea);
        self.grid.chart_axis_focus = None;
        self.grid.chart_axis_expand = false;
        true
    }

    /// Selects the object with id `id` on the active sheet, whatever its kind; `None` (or an id
    /// that is not there) clears the selection.
    pub fn select_object_id(&mut self, id: Option<u32>) {
        let prev = self.selected_object;
        self.selected_object = id.and_then(|id| self.session.active().and_then(|d| d.wb.active()).and_then(|sh| sh.object_ref(id)));
        if self.selected_object != prev {
            self.selected_chart_element = None;
            self.grid.chart_axis_focus = None;
            self.grid.chart_axis_expand = false;
        }
    }

    /// Deletes the selected object (Delete and Backspace). When a chart sub-element is selected,
    /// removes only that element when removable (like Excel) and never falls through to delete the
    /// whole chart. Only `None` or `Some(ChartArea)` deletes the chart. False when nothing on the
    /// active sheet is selected, so the key clears cells instead.
    pub fn delete_selected_object(&mut self) -> bool {
        let Some(o) = self.selected_object else { return false };
        if !self.session.active().and_then(|d| d.wb.active()).is_some_and(|sh| sh.has_object(o)) {
            self.selected_object = None;
            self.selected_chart_element = None;
            self.grid.chart_axis_focus = None;
            self.grid.chart_axis_expand = false;
            return false;
        }
        if o.kind == ObjKind::Chart
            && let Some(el) = self.selected_chart_element
            && el != ChartElement::ChartArea
        {
            let _ = self.delete_selected_chart_element(o.id, el);
            return true;
        }
        self.selected_object = None;
        self.selected_chart_element = None;
        self.grid.chart_axis_focus = None;
        self.grid.chart_axis_expand = false;
        self.run_or_alert("object.delete", json!({"kind": o.kind.name(), "id": o.id}));
        true
    }

    /// Drops the selection when its object is gone from the active sheet (deleted, undone, or
    /// another sheet or workbook became active).
    pub fn prune_selected_object(&mut self) {
        if let Some(o) = self.selected_object {
            let chart_opt = self.session.active().and_then(|d| d.wb.active()).and_then(|sh| {
                if !sh.has_object(o) {
                    return None;
                }
                Some(if o.kind == ObjKind::Chart { sh.charts.iter().find(|c| c.id == o.id).cloned() } else { None })
            });
            let Some(chart) = chart_opt else {
                self.selected_object = None;
                self.selected_chart_element = None;
                self.grid.chart_axis_focus = None;
                self.grid.chart_axis_expand = false;
                return;
            };
            if o.kind != ObjKind::Chart {
                self.selected_chart_element = None;
                self.grid.chart_axis_focus = None;
                self.grid.chart_axis_expand = false;
            } else if let Some(ch) = chart {
                let valid = Self::chart_selectable_elements(&ch);
                if let Some(el) = self.selected_chart_element
                    && el != ChartElement::PlotArea
                    && !valid.contains(&el)
                {
                    self.selected_chart_element = Some(ChartElement::ChartArea);
                }
                if self.grid.chart_axis_focus.is_some_and(|(cid, _)| cid != ch.id || !Self::chart_has_axes(ch.kind)) {
                    self.grid.chart_axis_focus = None;
                    self.grid.chart_axis_expand = false;
                }
            }
        } else {
            self.selected_chart_element = None;
            self.grid.chart_axis_focus = None;
            self.grid.chart_axis_expand = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn handles_sit_on_the_frame_and_corners_win() {
        let r = Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 100.0));
        for h in Handle::ALL {
            assert_eq!(handle_at(r, h.pos(r)), Some(h));
        }
        assert_eq!(handle_at(r, r.center()), None);
        assert_eq!(handle_at(r, pos2(106.0, 106.0)), Some(Handle::TopLeft));
        // A tiny object keeps its middle for moving.
        let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(12.0, 12.0));
        assert_eq!(handle_at(tiny, tiny.center()), None);
    }

    #[test]
    fn resizing_moves_only_the_grabbed_edges_and_never_inverts() {
        let o = [10.0, 20.0, 110.0, 70.0];
        let m = vec2(8.0, 8.0);
        assert_eq!(resized(o, Handle::BottomRight, vec2(5.0, 6.0), m), [10.0, 20.0, 115.0, 76.0]);
        assert_eq!(resized(o, Handle::TopLeft, vec2(5.0, 6.0), m), [15.0, 26.0, 110.0, 70.0]);
        assert_eq!(resized(o, Handle::Top, vec2(50.0, 6.0), m), [10.0, 26.0, 110.0, 70.0]);
        assert_eq!(resized(o, Handle::Right, vec2(-500.0, 6.0), m), [10.0, 20.0, 18.0, 70.0]);
        assert_eq!(resized(o, Handle::Left, vec2(-500.0, 0.0), m), [0.0, 20.0, 110.0, 70.0]);
        assert_eq!(resized(o, Handle::BottomLeft, vec2(500.0, 500.0), m), [102.0, 20.0, 110.0, 570.0]);
    }

    #[test]
    fn diagonal_cursors_swap_on_a_mirrored_sheet() {
        assert_eq!(Handle::BottomRight.cursor(false), CursorIcon::ResizeNwSe);
        assert_eq!(Handle::BottomRight.cursor(true), CursorIcon::ResizeNeSw);
        assert_eq!(Handle::TopRight.cursor(false), CursorIcon::ResizeNeSw);
        assert_eq!(Handle::TopRight.cursor(true), CursorIcon::ResizeNwSe);
        assert_eq!(Handle::Left.cursor(true), CursorIcon::ResizeHorizontal);
    }

    #[test]
    fn selectable_elements_filter_axisless_charts_and_prune_stale_selections() {
        let mut session = gridcraft_engine::Session::new();
        session.new_workbook();
        session.execute("range.setValues", json!({"range": "A1", "values": [["Q", "Sales"], ["Q1", 10], ["Q2", 20]]})).unwrap();
        session.execute("selection.set", json!({"range": "A1:B3"})).unwrap();
        let id = session.execute("insert.chart", json!({"type": "pie"})).unwrap()["chart"].as_u64().unwrap() as u32;
        session.execute("chart.set", json!({"chart": id, "title": "", "legend": "bottom"})).unwrap();

        let mut app = SheetApp::new(session, Default::default());
        let ch = app.session.active().unwrap().wb.active().unwrap().charts.iter().find(|c| c.id == id).unwrap().clone();
        let els = SheetApp::chart_selectable_elements(&ch);
        assert!(!els.contains(&ChartElement::ChartTitle));
        assert!(!els.contains(&ChartElement::XAxis));
        assert!(!els.contains(&ChartElement::YAxis));
        assert!(els.contains(&ChartElement::Legend));

        // Removing the legend prunes a stale Legend selection back to ChartArea.
        app.selected_object = Some(ObjRef::new(ObjKind::Chart, id));
        app.selected_chart_element = Some(ChartElement::Legend);
        app.session.execute("chart.set", json!({"chart": id, "legend": "none"})).unwrap();
        app.prune_selected_object();
        assert_eq!(app.selected_chart_element, Some(ChartElement::ChartArea));
    }
}
