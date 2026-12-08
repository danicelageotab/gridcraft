//! Chart layout: title, legend, axes and every chart kind, drawn into [`Prim`]s.

use std::borrow::Cow;
use std::f32::consts::{PI, TAU};

use gridcraft_model::{Chart, ChartElement, ChartKind, LineDash, QuartileMethod, ShapeTextAlign, ShapeTextAnchor, Theme, TrendlineKind};

use crate::axis::{Fmt, Scale, clean, nice_scale};
use crate::resolve::{MAX_POINTS, MAX_SERIES, MAX_TRENDLINES, points_per_series, resolve_user_shape, series_color};
use crate::trend::{auto_name, fit_trendline, moving_average};
use crate::{ChartData, ChartRegion, HAlign, Measure, Prim, RenderedChart, Rgba, SeriesData, UserShapeData, VAlign};
mod cartesian;
mod frame;
mod kinds;
mod legend;
mod lines;
mod table;
mod trend;

use cartesian::{cartesian, scatter};
use frame::{Bx, axis_titles, chart_title};
use kinds::{box_whisker, doughnut, funnel, histogram, pareto, pie, radar, stock, treemap, waterfall};
use legend::draw_legend;
pub use legend::{ChartLabels, Swatch, legend_entries, legend_entries_with};
pub use trend::supports_trendline;

pub(crate) const TEXT: Rgba = [0x59, 0x59, 0x59, 0xFF];
const DARK_TEXT: Rgba = [0x26, 0x26, 0x26, 0xFF];
const GRID: Rgba = [0xD9, 0xD9, 0xD9, 0xFF];
const AXIS: Rgba = [0xBF, 0xBF, 0xBF, 0xFF];
const WHITE: Rgba = [0xFF, 0xFF, 0xFF, 0xFF];
const STOCK: Rgba = [0x40, 0x40, 0x40, 0xFF];
pub(crate) const UP: Rgba = [0x3E, 0x9B, 0x5F, 0xFF];
pub(crate) const DOWN: Rgba = [0xD6, 0x4F, 0x45, 0xFF];

const TITLE_SIZE: f32 = 14.0;
const LABEL_SIZE: f32 = 9.0;
const AXIS_TITLE_SIZE: f32 = 10.0;
/// Most categories drawn by category-axis charts.
const MAX_CATS: usize = 20_000;
/// Lines with more points than this are decimated (min/max per pixel column).
pub(crate) const MAX_LINE_PTS: usize = 2000;
/// Most markers per series (after de-duplicating by pixel).
pub(crate) const MAX_MARKERS: usize = 5000;
/// Data labels are skipped when a series has more points than this.
const MAX_LABELS: usize = 200;
/// Columns and bars narrower than this (in pixels) are merged per pixel column into one rectangle.
const MIN_BAR_PX: f32 = 0.25;
/// Most wedges a doughnut draws for the whole chart. The per-series and per-category limits do not
/// bound their product: 255 series of 20,000 categories would be millions of wedges. Every drawable
/// ring shares this budget, so the innermost ring keeps its largest slices and the outer rings are
/// capped instead of the chart dropping rings wholesale.
pub(crate) const MAX_WEDGES: usize = 2_048;

#[derive(Clone, Debug)]
pub(super) struct TextStyle {
    pub(super) font: Option<String>,
    pub(super) size: f32,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) underline: bool,
    pub(super) color: Rgba,
    pub(super) explicit_color: bool,
    pub(super) align: Option<HAlign>,
    pub(super) valign: Option<VAlign>,
}

impl TextStyle {
    pub(super) fn color_or(&self, fallback: Rgba) -> Rgba {
        if self.explicit_color { self.color } else { fallback }
    }
}

#[derive(Clone, Debug)]
pub(super) struct ResolvedStyles {
    pub(super) title: TextStyle,
    pub(super) legend: TextStyle,
    pub(super) x_axis: TextStyle,
    pub(super) y_axis: TextStyle,
    pub(super) y2_axis: TextStyle,
    pub(super) x_axis_title: TextStyle,
    pub(super) y_axis_title: TextStyle,
    pub(super) data_table: TextStyle,
    pub(super) data_labels_default: TextStyle,
    pub(super) series_labels: Vec<TextStyle>,
}

fn map_halign(a: ShapeTextAlign) -> HAlign {
    match a {
        ShapeTextAlign::Left => HAlign::Left,
        ShapeTextAlign::Center => HAlign::Center,
        ShapeTextAlign::Right => HAlign::Right,
    }
}

fn map_valign(a: ShapeTextAnchor) -> VAlign {
    match a {
        ShapeTextAnchor::Top => VAlign::Top,
        ShapeTextAnchor::Middle => VAlign::Middle,
        ShapeTextAnchor::Bottom => VAlign::Bottom,
    }
}

fn resolve_style(chart: &Chart, data: &ChartData, element: ChartElement, default_size: f32, default_color: Rgba) -> TextStyle {
    let eff = chart.effective_text_style(element);
    let c = &data.element_text_colors;
    let resolved_color = match element {
        ChartElement::ChartArea | ChartElement::PlotArea => c.chart_area,
        ChartElement::ChartTitle => c.title.or(c.chart_area),
        ChartElement::Legend => c.legend.or(c.chart_area),
        ChartElement::XAxis => c.x_axis.or(c.chart_area),
        ChartElement::YAxis => c.y_axis.or(c.chart_area),
        ChartElement::Y2Axis => c.y2_axis.or(c.chart_area),
        ChartElement::XAxisTitle => c.x_axis_title.or(c.chart_area),
        ChartElement::YAxisTitle => c.y_axis_title.or(c.chart_area),
        ChartElement::DataTable => c.data_table.or(c.chart_area),
        ChartElement::DataLabels(i) | ChartElement::Series(i) => {
            data.series.get(i).and_then(|s| s.label_text_color).or(c.data_labels).or(c.chart_area)
        }
    }
    .or_else(|| eff.color.as_ref().and_then(|col| col.resolve(&Theme::default())).map(|[r, g, b]| [r, g, b, 0xFF]));
    let size = eff.size.filter(|s| s.is_finite() && *s > 0.0).map(|s| s.clamp(4.0, 200.0)).unwrap_or(default_size);
    TextStyle {
        font: eff.font.filter(|f| !f.trim().is_empty()),
        size,
        bold: eff.bold.unwrap_or(false),
        italic: eff.italic.unwrap_or(false),
        underline: eff.underline.unwrap_or(false),
        color: resolved_color.unwrap_or(default_color),
        explicit_color: resolved_color.is_some(),
        align: eff.align.map(map_halign),
        valign: eff.valign.map(map_valign),
    }
}

impl ResolvedStyles {
    fn new(chart: &Chart, data: &ChartData, h: f32) -> Self {
        let default_title_size = TITLE_SIZE.min(h * 0.12).max(4.0);
        let title = resolve_style(chart, data, ChartElement::ChartTitle, default_title_size, TEXT);
        let legend = resolve_style(chart, data, ChartElement::Legend, LABEL_SIZE, TEXT);
        let x_axis = resolve_style(chart, data, ChartElement::XAxis, LABEL_SIZE, TEXT);
        let y_axis = resolve_style(chart, data, ChartElement::YAxis, LABEL_SIZE, TEXT);
        let y2_axis = resolve_style(chart, data, ChartElement::Y2Axis, LABEL_SIZE, TEXT);
        let x_axis_title = resolve_style(chart, data, ChartElement::XAxisTitle, AXIS_TITLE_SIZE, TEXT);
        let y_axis_title = resolve_style(chart, data, ChartElement::YAxisTitle, AXIS_TITLE_SIZE, TEXT);
        let data_table = resolve_style(chart, data, ChartElement::DataTable, LABEL_SIZE, TEXT);
        let data_labels_default = resolve_style(chart, data, ChartElement::DataLabels(usize::MAX), LABEL_SIZE, TEXT);
        let series_labels = (0..data.series.len()).map(|i| resolve_style(chart, data, ChartElement::DataLabels(i), LABEL_SIZE, TEXT)).collect();
        Self { title, legend, x_axis, y_axis, y2_axis, x_axis_title, y_axis_title, data_table, data_labels_default, series_labels }
    }

    pub(super) fn data_label(&self, series_idx: usize) -> &TextStyle {
        self.series_labels.get(series_idx).unwrap_or(&self.data_labels_default)
    }
}

struct Ctx<'a> {
    out: Vec<Prim>,
    regions: Vec<ChartRegion>,
    m: &'a dyn Measure,
    styles: ResolvedStyles,
    /// Inner plot rectangle from `<c:plotArea><c:layout><c:manualLayout>` with `layoutTarget="inner"`.
    inner_plot: Option<Bx>,
}

#[cfg(test)]
impl<'a> Ctx<'a> {
    pub(super) fn for_test(m: &'a dyn Measure) -> Self {
        let default_style = |size| TextStyle {
            font: None,
            size,
            bold: false,
            italic: false,
            underline: false,
            color: TEXT,
            explicit_color: false,
            align: None,
            valign: None,
        };
        let styles = ResolvedStyles {
            title: default_style(TITLE_SIZE),
            legend: default_style(LABEL_SIZE),
            x_axis: default_style(LABEL_SIZE),
            y_axis: default_style(LABEL_SIZE),
            y2_axis: default_style(LABEL_SIZE),
            x_axis_title: default_style(AXIS_TITLE_SIZE),
            y_axis_title: default_style(AXIS_TITLE_SIZE),
            data_table: default_style(LABEL_SIZE),
            data_labels_default: default_style(LABEL_SIZE),
            series_labels: Vec::new(),
        };
        Self { out: Vec::new(), regions: Vec::new(), m, styles, inner_plot: None }
    }
}

#[cfg(test)]
#[path = "render_perf_tests.rs"]
mod perf_tests;

impl Ctx<'_> {
    fn tw(&self, s: &str, size: f32) -> f32 {
        let w = self.m.text_width(s, size, false);
        if w.is_finite() { w.max(0.0) } else { 0.0 }
    }
    fn tw_styled(&self, s: &str, st: &TextStyle) -> f32 {
        let w = self.m.text_width_styled(s, st.size, st.bold, st.italic, st.font.as_deref());
        if w.is_finite() { w.max(0.0) } else { 0.0 }
    }
    fn fit(&self, s: &str, size: f32, maxw: f32) -> String {
        self.fit_with(s, maxw, |t| self.tw(t, size))
    }
    fn fit_styled(&self, s: &str, st: &TextStyle, maxw: f32) -> String {
        self.fit_with(s, maxw, |t| self.tw_styled(t, st))
    }
    /// `s` shortened with an ellipsis to fit `maxw`; empty when not even one character fits.
    fn fit_with(&self, s: &str, maxw: f32, measure: impl Fn(&str) -> f32) -> String {
        if measure(s) <= maxw {
            return s.to_string();
        }
        let starts: Vec<usize> = s.char_indices().map(|(i, _)| i).take(400).collect();
        let top = starts.len().saturating_sub(1);
        let fits = |k: usize| -> bool {
            let end = starts.get(k).copied().unwrap_or(s.len());
            let mut t = String::with_capacity(end + 3);
            t.push_str(s.get(..end).unwrap_or(""));
            t.push('…');
            measure(&t) <= maxw
        };
        if s.contains('\n') {
            let k = (1..=top).rev().find(|&k| fits(k));
            return k.map_or_else(String::new, |k| format!("{}…", s.get(..starts.get(k).copied().unwrap_or(s.len())).unwrap_or("")));
        }
        let (mut lo, mut hi) = (0usize, top);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 { String::new() } else { format!("{}…", s.get(..starts.get(lo).copied().unwrap_or(s.len())).unwrap_or("")) }
    }
    fn text(&mut self, x: f32, y: f32, s: &str, size: f32, color: Rgba, (align, valign): (HAlign, VAlign)) {
        if s.is_empty() {
            return;
        }
        self.out.push(Prim::Text {
            x,
            y,
            text: s.to_string(),
            size,
            color,
            bold: false,
            italic: false,
            underline: false,
            font: None,
            align,
            valign,
            rotation: 0.0,
        });
    }
    fn text_styled(&mut self, x: f32, y: f32, s: &str, st: &TextStyle, color: Rgba, (align, valign): (HAlign, VAlign)) {
        if s.is_empty() {
            return;
        }
        self.out.push(Prim::Text {
            x,
            y,
            text: s.to_string(),
            size: st.size,
            color,
            bold: st.bold,
            italic: st.italic,
            underline: st.underline,
            font: st.font.clone(),
            align,
            valign,
            rotation: 0.0,
        });
    }
    fn push_region(&mut self, element: ChartElement, x: f32, y: f32, w: f32, h: f32) {
        if x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
            self.regions.push(ChartRegion { element, x, y, w, h });
        }
    }
    fn push_text_region(&mut self, element: ChartElement, x: f32, y: f32, text: &str, st: &TextStyle, (align, valign): (HAlign, VAlign)) {
        if text.is_empty() {
            return;
        }
        let tw = self.tw_styled(text, st).max(8.0);
        let th = (st.size * 1.25).max(10.0);
        let rx = match align {
            HAlign::Left => x,
            HAlign::Center => x - tw / 2.0,
            HAlign::Right => x - tw,
        };
        let ry = match valign {
            VAlign::Top => y,
            VAlign::Middle => y - th / 2.0,
            VAlign::Bottom => y - th,
        };
        self.push_region(element, rx - 3.0, ry - 2.0, tw + 6.0, th + 4.0);
    }
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Rgba, stroke: Option<(Rgba, f32)>) {
        self.out.push(Prim::Rect { x, y, w, h, fill: Some(fill), stroke, radius: 0.0 });
    }
    fn line(&mut self, pts: Vec<[f32; 2]>, color: Rgba, width: f32) {
        if pts.len() >= 2 {
            self.out.push(Prim::Line { pts, color, width, dash: false });
        }
    }
    fn hline(&mut self, x0: f32, x1: f32, y: f32, color: Rgba, width: f32) {
        self.line(vec![[x0, y], [x1, y]], color, width);
    }
    fn vline(&mut self, x: f32, y0: f32, y1: f32, color: Rgba, width: f32) {
        self.line(vec![[x, y0], [x, y1]], color, width);
    }
}

fn sanitize_vals(v: &[Option<f64>]) -> Vec<Option<f64>> {
    v.iter().take(MAX_POINTS).map(|x| x.filter(|n| n.is_finite()).map(clean)).collect()
}

/// The data labels' format: typed for the labels, else the source values' format.
fn label_fmt(s: &SeriesData) -> Fmt {
    Fmt::new(s.label_number_format.as_deref().unwrap_or(&s.number_format))
}

/// A value axis' format: typed on the axis, else the first series' source format.
fn axis_fmt(typed: Option<&str>, data: &ChartData) -> Fmt {
    Fmt::new(typed.or_else(|| data.series.first().map(|s| s.number_format.as_str())).unwrap_or("General"))
}

const MAX_POINT_STYLES: usize = 4096;
const MAX_USER_SHAPES: usize = 256;

/// Caps, sorts, and deduplicates `points` by `idx` (last entry wins) for O(log N) lookup.
fn normalize_points(pts: &[crate::PointStyleData]) -> Vec<crate::PointStyleData> {
    let mut out: Vec<crate::PointStyleData> = pts.iter().take(MAX_POINT_STYLES).cloned().collect();
    out.sort_by_key(|p| p.idx);
    let mut deduped: Vec<crate::PointStyleData> = Vec::with_capacity(out.len());
    for p in out {
        if let Some(last) = deduped.last_mut().filter(|l| l.idx == p.idx) {
            *last = p;
        } else {
            deduped.push(p);
        }
    }
    deduped
}

fn points_normalized(pts: &[crate::PointStyleData]) -> bool {
    pts.len() <= MAX_POINT_STYLES && pts.windows(2).all(|w| w[0].idx < w[1].idx)
}

fn normalize_dlbls(dl: &gridcraft_model::DataLabels) -> gridcraft_model::DataLabels {
    let mut out = dl.clone();
    out.points.truncate(MAX_POINT_STYLES);
    out.points.sort_by_key(|p| p.idx);
    let mut deduped: Vec<gridcraft_model::DataLabelOverride> = Vec::with_capacity(out.points.len());
    for p in out.points {
        if let Some(last) = deduped.last_mut().filter(|l| l.idx == p.idx) {
            *last = p;
        } else {
            deduped.push(p);
        }
    }
    out.points = deduped;
    out
}

fn dlbl_points_normalized(pts: &[gridcraft_model::DataLabelOverride]) -> bool {
    pts.len() <= MAX_POINT_STYLES && pts.windows(2).all(|w| w[0].idx < w[1].idx)
}

pub(crate) fn sanitize(d: &ChartData) -> ChartData {
    ChartData {
        palette: d.palette.iter().take(MAX_POINTS).copied().collect(),
        categories: d.categories.iter().take(MAX_POINTS).cloned().collect(),
        category_levels: d.category_levels.iter().take(3).map(|l| l.iter().take(MAX_POINTS).cloned().collect()).collect(),
        area_fill: d.area_fill,
        area_stroke: d.area_stroke,
        user_shapes: d.user_shapes.iter().take(MAX_USER_SHAPES).cloned().collect(),
        element_text_colors: d.element_text_colors.clone(),
        series: d
            .series
            .iter()
            .take(MAX_SERIES)
            .enumerate()
            .map(|(i, s)| SeriesData {
                name: s.name.clone(),
                values: sanitize_vals(&s.values),
                x: s.x.as_deref().map(sanitize_vals),
                sizes: s.sizes.as_deref().map(sanitize_vals),
                color: s.color,
                // `resolve` gives each series the kind it is drawn as (`Chart::series_kind`); a
                // caller's combo kind is drawn as a combo's defaults: a column first, then lines.
                kind: match s.kind {
                    ChartKind::Combo if i == 0 => ChartKind::ColumnClustered,
                    ChartKind::Combo => ChartKind::Line,
                    k => k,
                },
                secondary: s.secondary,
                smooth: s.smooth,
                trendlines: s.trendlines.iter().take(MAX_TRENDLINES).cloned().collect(),
                number_format: s.number_format.clone(),
                label_number_format: s.label_number_format.clone(),
                line: s.line,
                no_line: s.no_line,
                points: normalize_points(&s.points),
                data_labels: s.data_labels.as_ref().map(normalize_dlbls),
                label_text_color: s.label_text_color,
            })
            .collect(),
    }
}
/// Whether `v` survives `sanitize_vals` unchanged.
fn is_clean(v: &Option<f64>) -> bool {
    v.is_none_or(|n| n.is_finite() && clean(n) == n)
}

/// Whether [`sanitize`] and [`apply_budget`] would change `d`.
fn needs_sanitizing(d: &ChartData) -> bool {
    let cap = points_per_series(d.series.len());
    let long = |n: usize| n > cap;
    let mut trendlines = 0usize;
    d.palette.len() > MAX_POINTS
        || long(d.categories.len())
        || d.category_levels.len() > 3
        || d.category_levels.iter().any(|l| l.len() > MAX_POINTS)
        || d.user_shapes.len() > MAX_USER_SHAPES
        || d.series.len() > MAX_SERIES
        || d.series.iter().any(|s| {
            trendlines += s.trendlines.len();
            s.kind == ChartKind::Combo
                || long(s.values.len())
                || !s.values.iter().all(is_clean)
                || s.x.as_ref().is_some_and(|x| long(x.len()) || !x.iter().all(is_clean))
                || s.sizes.as_ref().is_some_and(|x| long(x.len()) || !x.iter().all(is_clean))
                || s.trendlines.len() > MAX_TRENDLINES
                || !points_normalized(&s.points)
                || s.data_labels.as_ref().is_some_and(|dl| !dlbl_points_normalized(&dl.points))
        })
        || trendlines > MAX_TRENDLINES
}

/// Enforces the chart's budget of points (`MAX_TOTAL_POINTS` = series x points: every series and
/// the category list keep their first `MAX_TOTAL_POINTS / series` points) and of trendlines
/// (`MAX_TRENDLINES` per chart, in series order).
fn apply_budget(mut d: ChartData) -> ChartData {
    let cap = points_per_series(d.series.len());
    d.categories.truncate(cap);
    let mut trendlines = MAX_TRENDLINES;
    for s in &mut d.series {
        s.values.truncate(cap);
        for v in [&mut s.x, &mut s.sizes].into_iter().flatten() {
            v.truncate(cap);
        }
        s.trendlines.truncate(trendlines);
        trendlines = trendlines.saturating_sub(s.trendlines.len());
    }
    d
}

/// The data `render` draws: `d` itself when it is already clean and within budget (the usual
/// case: no copy), else a cleaned, truncated copy.
pub(crate) fn sanitized(d: &ChartData) -> Cow<'_, ChartData> {
    if needs_sanitizing(d) { Cow::Owned(apply_budget(sanitize(d))) } else { Cow::Borrowed(d) }
}

fn draw_area_frame(ctx: &mut Ctx, chart: &Chart, data: &ChartData, w: f32, h: f32) {
    let st = &chart.area_style;
    let bg = if st.no_fill {
        None
    } else {
        data.area_fill.or_else(|| st.fill.as_ref().and_then(|c| c.resolve(&Theme::default())).map(|[r, g, b]| [r, g, b, 0xFF])).or(Some(WHITE))
    };
    let border = if st.no_line {
        None
    } else {
        data.area_stroke
            .or_else(|| {
                st.line_color
                    .as_ref()
                    .and_then(|c| c.resolve(&Theme::default()))
                    .map(|[r, g, b]| ([r, g, b, 0xFF], st.line_width.filter(|w| w.is_finite() && *w > 0.0).unwrap_or(0.75)))
            })
            .or_else(|| Some((GRID, st.line_width.filter(|w| w.is_finite() && *w > 0.0).unwrap_or(1.0))))
    };
    if bg.is_some() || border.is_some() {
        ctx.out.push(Prim::Rect { x: 0.0, y: 0.0, w, h, fill: bg, stroke: border, radius: 0.0 });
    }
}

fn draw_user_shape(ctx: &mut Ctx, u: &UserShapeData, w: f32, h: f32) {
    let rx = (u.x.clamp(0.0, 1.0)) * w;
    let ry = (u.y.clamp(0.0, 1.0)) * h;
    let rw = u.abs_width.unwrap_or(u.w.clamp(0.0, 1.0) * w).max(0.0).min(w - rx);
    let rh = u.abs_height.unwrap_or(u.h.clamp(0.0, 1.0) * h).max(0.0).min(h - ry);
    if rw < 1.0 || rh < 1.0 {
        return;
    }
    if u.fill.is_some() || u.stroke.is_some() {
        ctx.out.push(Prim::Rect { x: rx, y: ry, w: rw, h: rh, fill: u.fill, stroke: u.stroke, radius: 0.0 });
    }
    if u.text.is_empty() {
        return;
    }
    let size = u.font_size.clamp(4.0, (rh * 0.9).max(4.0));
    let lh = size * 1.25;
    let lines: Vec<&str> = u.text.lines().take(64).collect();
    if lines.is_empty() {
        return;
    }
    let total_h = lines.len() as f32 * lh;
    let y0 = match u.valign {
        VAlign::Top => ry + 2.0,
        VAlign::Middle => ry + (rh - total_h) / 2.0,
        VAlign::Bottom => ry + rh - 2.0 - total_h,
    };
    let tx = match u.align {
        HAlign::Left => rx + 2.0,
        HAlign::Center => rx + rw / 2.0,
        HAlign::Right => rx + rw - 2.0,
    };
    for (i, line) in lines.iter().enumerate() {
        let fitted = ctx.fit(line, size, (rw - 4.0).max(size));
        if !fitted.is_empty() {
            ctx.out.push(Prim::Text {
                x: tx,
                y: y0 + i as f32 * lh + lh / 2.0,
                text: fitted,
                size,
                color: u.text_color,
                bold: u.bold,
                italic: false,
                underline: false,
                font: None,
                align: u.align,
                valign: VAlign::Middle,
                rotation: 0.0,
            });
        }
    }
}

fn draw_user_shapes(ctx: &mut Ctx, chart: &Chart, data: &ChartData, w: f32, h: f32) {
    if !data.user_shapes.is_empty() {
        for u in &data.user_shapes {
            draw_user_shape(ctx, u, w, h);
        }
    } else if !chart.user_shapes.is_empty() {
        let theme = Theme::default();
        for u in chart.user_shapes.iter().take(256) {
            let resolved = resolve_user_shape(None, &theme, u);
            draw_user_shape(ctx, &resolved, w, h);
        }
    }
}

/// Lays out and draws a chart into a `w`×`h` box at the origin. Empty for a degenerate box.
pub fn render(chart: &Chart, data: &ChartData, w: f32, h: f32, m: &dyn Measure) -> Vec<Prim> {
    render_with_regions_and_labels(chart, data, w, h, m, &ChartLabels::default()).prims
}

/// [`render`] with interface strings supplied by the UI.
pub fn render_with_labels(chart: &Chart, data: &ChartData, w: f32, h: f32, m: &dyn Measure, labels: &ChartLabels<'_>) -> Vec<Prim> {
    render_with_regions_and_labels(chart, data, w, h, m, labels).prims
}

/// Lays out and draws a chart, returning both primitives and selectable element hit regions.
pub fn render_with_regions(chart: &Chart, data: &ChartData, w: f32, h: f32, m: &dyn Measure) -> RenderedChart {
    render_with_regions_and_labels(chart, data, w, h, m, &ChartLabels::default())
}

/// [`render_with_regions`] with interface strings supplied by the UI.
pub fn render_with_regions_and_labels(chart: &Chart, data: &ChartData, w: f32, h: f32, m: &dyn Measure, labels: &ChartLabels<'_>) -> RenderedChart {
    if !(w.is_finite() && h.is_finite()) || w < 1.0 || h < 1.0 || w > 1e7 || h > 1e7 {
        return RenderedChart::default();
    }
    let data = sanitized(data);
    let styles = ResolvedStyles::new(chart, &data, h);
    let mut ctx = Ctx { out: Vec::new(), regions: Vec::new(), m, styles, inner_plot: None };
    ctx.push_region(ChartElement::ChartArea, 0.0, 0.0, w, h);
    draw_area_frame(&mut ctx, chart, &data, w, h);
    let pad = (w.min(h) * 0.04).clamp(2.0, 10.0);
    let mut area = Bx { x: pad, y: pad, w: w - 2.0 * pad, h: h - 2.0 * pad };
    if let Some(t) = chart_title(chart, &data) {
        let st = ctx.styles.title.clone();
        let t = ctx.fit_styled(&t, &st, area.w);
        let used = (st.size * 1.3 + 4.0).min(h * 0.45);
        let halign = st.align.unwrap_or(HAlign::Center);
        let valign = st.valign.unwrap_or(VAlign::Top);
        let tx = match halign {
            HAlign::Left => area.x,
            HAlign::Center => w / 2.0,
            HAlign::Right => area.right(),
        };
        let ty = match valign {
            VAlign::Top => area.y,
            VAlign::Middle => area.y + used / 2.0,
            VAlign::Bottom => area.y + used - 2.0,
        };
        ctx.text_styled(tx, ty, &t, &st, st.color, (halign, valign));
        ctx.push_text_region(ChartElement::ChartTitle, tx, ty, &t, &st, (halign, valign));
        area.y += used;
        area.h -= used;
    } else if chart.title.as_deref().is_some_and(|t| !t.is_empty()) {
        // An explicit whitespace-only chart title (`<c:title><a:t> </a:t></c:title>`) still
        // reserves title height in Excel (commonly paired with an overlaid text box title).
        let size = TITLE_SIZE.min(h * 0.12).max(4.0);
        let used = size * 1.3 + 4.0;
        area.y += used;
        area.h -= used;
    }
    let entries = legend::legend_entries_styled(chart, &data, labels);
    if !entries.is_empty() && area.ok() {
        area = draw_legend(&mut ctx, &entries, chart.legend, area);
    }
    if let Some(ml) = &chart.plot_layout
        && let Some(bx) = apply_plot_layout(ml, w, h, area)
    {
        if ml.inner {
            ctx.inner_plot = Some(bx);
            let x0 = area.x.min(bx.x);
            let y0 = area.y.min(bx.y);
            let x1 = area.right().max(bx.right());
            let y1 = area.bottom().max(bx.bottom());
            area = Bx { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
        } else {
            area = bx;
        }
    }
    if area.ok() && !data.series.is_empty() {
        draw_kind(&mut ctx, chart, &data, area);
    }
    draw_user_shapes(&mut ctx, chart, &data, w, h);
    let regions = ctx
        .regions
        .into_iter()
        .map(|r| {
            let rx = r.x.clamp(0.0, w);
            let ry = r.y.clamp(0.0, h);
            ChartRegion { element: r.element, x: rx, y: ry, w: r.w.clamp(0.0, w - rx), h: r.h.clamp(0.0, h - ry) }
        })
        .filter(|r| r.w > 0.0 && r.h > 0.0)
        .collect();
    RenderedChart { prims: finalize(ctx.out, w, h), regions }
}

/// Applies `<c:plotArea><c:layout><c:manualLayout>` fractions (ECMA-376: `x,y ∈ [-1, 1]`,
/// `w,h ∈ (0, 1]`) to the chart canvas `(w, h)`.
fn apply_plot_layout(ml: &gridcraft_model::PlotAreaLayout, w: f32, h: f32, auto: Bx) -> Option<Bx> {
    let coord = |opt: Option<f64>| opt.filter(|v| v.is_finite() && (-1.0..=1.0).contains(v)).map(|v| v as f32);
    let extent = |opt: Option<f64>| opt.filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0).map(|v| v as f32);
    let (mx, my, mw, mh) = (coord(ml.x), coord(ml.y), extent(ml.w), extent(ml.h));
    if mx.is_none() && my.is_none() && mw.is_none() && mh.is_none() {
        return None;
    }
    let x = match mx {
        Some(v) => {
            if ml.x_edge {
                v * w
            } else {
                auto.x + v * w
            }
        }
        None => auto.x,
    };
    let y = match my {
        Some(v) => {
            if ml.y_edge {
                v * h
            } else {
                auto.y + v * h
            }
        }
        None => auto.y,
    };
    let pw = match mw {
        Some(v) => {
            if ml.w_edge {
                v * w - x
            } else {
                v * w
            }
        }
        None => auto.w,
    };
    let ph = match mh {
        Some(v) => {
            if ml.h_edge {
                v * h - y
            } else {
                v * h
            }
        }
        None => auto.h,
    };
    if !(x.is_finite() && y.is_finite() && pw.is_finite() && ph.is_finite()) {
        return None;
    }
    let x0 = x.clamp(0.0, w);
    let y0 = y.clamp(0.0, h);
    let x1 = (x + pw).clamp(x0, w);
    let y1 = (y + ph).clamp(y0, h);
    let bx = Bx { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
    bx.ok().then_some(bx)
}

fn draw_kind(ctx: &mut Ctx, chart: &Chart, data: &ChartData, area: Bx) {
    use ChartKind::*;
    let non_cart = ctx.inner_plot.unwrap_or(area);
    match chart.kind {
        Pie => pie(ctx, chart, data, non_cart, 0.0, false),
        Doughnut => doughnut(ctx, chart, data, non_cart),
        Sunburst => pie(ctx, chart, data, non_cart, 0.2, true),
        Treemap => treemap(ctx, chart, data, non_cart),
        Funnel => funnel(ctx, chart, data, non_cart),
        Radar => radar(ctx, chart, data, non_cart),
        _ => {
            let area = axis_titles(ctx, chart, area);
            if !area.ok() {
                return;
            }
            match chart.kind {
                BarClustered | BarStacked | BarStacked100 => cartesian(ctx, chart, data, area, true),
                Scatter | ScatterLines | Bubble => scatter(ctx, chart, data, area),
                Histogram => histogram(ctx, chart, data, area),
                Pareto => pareto(ctx, chart, data, area),
                Waterfall => waterfall(ctx, chart, data, area),
                BoxWhisker => box_whisker(ctx, chart, data, area),
                Stock => stock(ctx, chart, data, area),
                _ => cartesian(ctx, chart, data, area, false),
            }
        }
    }
}

// ---------------------------------------------------------------- final safety pass

fn fin(v: f32) -> bool {
    v.is_finite()
}

fn clamp_stroke(s: Option<(Rgba, f32)>) -> Option<(Rgba, f32)> {
    s.filter(|(_, w)| fin(*w) && *w > 0.0).map(|(c, w)| (c, w.min(50.0)))
}

/// Drops non-finite primitives and clamps every coordinate into the `w`×`h` box.
pub(crate) fn finalize(prims: Vec<Prim>, w: f32, h: f32) -> Vec<Prim> {
    let cx = |v: f32| v.clamp(0.0, w);
    let cy = |v: f32| v.clamp(0.0, h);
    let pts_ok = |pts: &[[f32; 2]]| pts.iter().all(|p| fin(p[0]) && fin(p[1]));
    prims
        .into_iter()
        .filter_map(|p| match p {
            Prim::Rect { x, y, w: rw, h: rh, fill, stroke, radius } => {
                if !(fin(x) && fin(y) && fin(rw) && fin(rh)) {
                    return None;
                }
                let (x0, x1) = (cx(x.min(x + rw)), cx(x.max(x + rw)));
                let (y0, y1) = (cy(y.min(y + rh)), cy(y.max(y + rh)));
                if x1 - x0 <= 0.0 || y1 - y0 <= 0.0 {
                    return None;
                }
                let radius = if fin(radius) { radius.clamp(0.0, (x1 - x0).min(y1 - y0) / 2.0) } else { 0.0 };
                Some(Prim::Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0, fill, stroke: clamp_stroke(stroke), radius })
            }
            Prim::Line { pts, color, width, dash } => {
                if !pts_ok(&pts) || pts.len() < 2 || !fin(width) {
                    return None;
                }
                let pts = pts.into_iter().map(|p| [cx(p[0]), cy(p[1])]).collect();
                Some(Prim::Line { pts, color, width: width.clamp(0.1, 50.0), dash })
            }
            Prim::Polygon { pts, fill, stroke } => {
                if !pts_ok(&pts) || pts.len() < 3 {
                    return None;
                }
                let pts = pts.into_iter().map(|p| [cx(p[0]), cy(p[1])]).collect();
                Some(Prim::Polygon { pts, fill, stroke: clamp_stroke(stroke) })
            }
            Prim::Wedge { cx: x, cy: y, r_outer, r_inner, a0, a1, fill, stroke } => {
                if ![x, y, r_outer, r_inner, a0, a1].iter().all(|v| fin(*v)) {
                    return None;
                }
                let (x, y) = (cx(x), cy(y));
                let maxr = x.min(w - x).min(y).min(h - y);
                let ro = r_outer.min(maxr);
                if ro <= 0.0 {
                    return None;
                }
                Some(Prim::Wedge { cx: x, cy: y, r_outer: ro, r_inner: r_inner.clamp(0.0, ro), a0, a1, fill, stroke: clamp_stroke(stroke) })
            }
            Prim::Circle { cx: x, cy: y, r, fill, stroke } => {
                if !(fin(x) && fin(y) && fin(r)) {
                    return None;
                }
                let (x, y) = (cx(x), cy(y));
                let r = r.min(x.min(w - x).min(y).min(h - y));
                if r <= 0.0 {
                    return None;
                }
                Some(Prim::Circle { cx: x, cy: y, r, fill, stroke: clamp_stroke(stroke) })
            }
            Prim::Text { x, y, text, size, color, bold, italic, underline, font, align, valign, rotation } => {
                if !(fin(x) && fin(y) && fin(size) && fin(rotation)) || text.is_empty() {
                    return None;
                }
                Some(Prim::Text {
                    x: cx(x),
                    y: cy(y),
                    text,
                    size: size.clamp(1.0, 200.0),
                    color,
                    bold,
                    italic,
                    underline,
                    font,
                    align,
                    valign,
                    rotation,
                })
            }
        })
        .collect()
}
