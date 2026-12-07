use gridcraft_model::ChartElement;

use super::{AXIS, Chart, ChartData, Ctx, DARK_TEXT, Fmt, GRID, HAlign, PI, Prim, Rgba, Scale, VAlign, WHITE};

#[derive(Clone, Copy, Debug)]
pub(super) struct Bx {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

impl Bx {
    pub(super) fn right(&self) -> f32 {
        self.x + self.w
    }
    pub(super) fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub(super) fn ok(&self) -> bool {
        self.w.is_finite() && self.h.is_finite() && self.w > 4.0 && self.h > 4.0
    }
    pub(super) fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub(super) fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
}

/// Text colour readable on `fill`.
pub(super) fn on(fill: Rgba) -> Rgba {
    let l = 0.299 * fill[0] as f32 + 0.587 * fill[1] as f32 + 0.114 * fill[2] as f32;
    if l < 150.0 { WHITE } else { DARK_TEXT }
}

pub(super) fn chart_title(chart: &Chart, data: &ChartData) -> Option<String> {
    match &chart.title {
        Some(t) => Some(t.trim().to_string()).filter(|t| !t.is_empty()),
        None if data.series.len() == 1 => {
            if chart.series.first().is_some_and(|s| s.name.is_none()) {
                None
            } else {
                data.series.first().map(|s| s.name.clone()).filter(|t| !t.is_empty())
            }
        }
        None => None,
    }
}

pub(super) fn axis_titles(ctx: &mut Ctx, chart: &Chart, mut area: Bx) -> Bx {
    if let Some(t) = chart.x_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let st = ctx.styles.x_axis_title.clone();
        let lh = st.size * 1.4 + 2.0;
        let t = ctx.fit_styled(t, &st, area.w);
        let halign = st.align.unwrap_or(HAlign::Center);
        let valign = st.valign.unwrap_or(VAlign::Bottom);
        let tx = match halign {
            HAlign::Left => area.x,
            HAlign::Center => area.cx(),
            HAlign::Right => area.right(),
        };
        let ty = match valign {
            VAlign::Top => area.bottom() - lh + 2.0,
            VAlign::Middle => area.bottom() - lh / 2.0,
            VAlign::Bottom => area.bottom(),
        };
        ctx.text_styled(tx, ty, &t, &st, st.color, (halign, valign));
        ctx.push_text_region(ChartElement::XAxisTitle, tx, ty, &t, &st, (halign, valign));
        area.h -= lh;
    }
    if let Some(t) = chart.y_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let st = ctx.styles.y_axis_title.clone();
        let lh = st.size * 1.4 + 2.0;
        let t = ctx.fit_styled(t, &st, area.h);
        if !t.is_empty() {
            let halign = st.align.unwrap_or(HAlign::Center);
            let valign = st.valign.unwrap_or(VAlign::Top);
            let ty = match halign {
                HAlign::Left => area.bottom(),
                HAlign::Center => area.cy(),
                HAlign::Right => area.y,
            };
            let tx = match valign {
                VAlign::Top => area.x,
                VAlign::Middle => area.x + lh / 2.0,
                VAlign::Bottom => area.x + lh - 2.0,
            };
            let span = ctx.tw_styled(&t, &st).max(16.0);
            ctx.out.push(Prim::Text {
                x: tx,
                y: ty,
                text: t,
                size: st.size,
                color: st.color,
                bold: st.bold,
                italic: st.italic,
                underline: st.underline,
                font: st.font.clone(),
                align: halign,
                valign,
                rotation: -PI / 2.0,
            });
            let ry = match halign {
                HAlign::Left => ty - span,
                HAlign::Center => ty - span / 2.0,
                HAlign::Right => ty,
            };
            ctx.push_region(ChartElement::YAxisTitle, area.x - 2.0, ry - 3.0, lh + 4.0, span + 6.0);
        }
        area.x += lh;
        area.w -= lh;
    }
    area
}

// ---------------------------------------------------------------- axes frame

pub(super) enum CatAxis<'a> {
    /// Category labels and, for a multi-level axis, the outer levels (nearest the labels first;
    /// one entry per category, non-empty where a group starts).
    Labels(&'a [String], &'a [Vec<String>]),
    /// A data table supplies the labels below a vertical chart. Its stub must clear the plot.
    Table(&'a [String], f32),
    Numeric(Scale, &'a Fmt),
}

/// Groups of an outer category level: `(first, end)` index pairs, a group starting at every
/// non-empty entry (and at the first category).
pub(super) fn level_groups(level: &[String], n: usize) -> Vec<(usize, usize)> {
    let mut starts: Vec<usize> = (0..n).filter(|&j| j == 0 || level.get(j).is_some_and(|t| !t.is_empty())).collect();
    starts.push(n);
    starts.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))).collect()
}

pub(super) struct ValAxis<'a> {
    pub(super) scale: Scale,
    pub(super) fmt: &'a Fmt,
}

impl ValAxis<'_> {
    fn labels(&self) -> Vec<(f64, String)> {
        self.scale.ticks().into_iter().map(|v| (v, self.fmt.format(v, Some(self.scale.step)))).collect()
    }
}

/// Draws gridlines, axis labels and the category axis line; returns the plot rectangle.
pub(super) fn frame(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, y2: Option<&ValAxis>, horizontal: bool, grid: bool) -> Bx {
    if !horizontal { frame_vertical(ctx, area, cat, y, y2, grid) } else { frame_horizontal(ctx, area, cat, y, grid) }
}

fn max_label_width(ctx: &Ctx, labels: &[(f64, String)], st: &super::TextStyle) -> f32 {
    labels.iter().map(|(_, t)| ctx.tw_styled(t, st)).fold(0.0f32, f32::max)
}

fn frame_vertical(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, y2: Option<&ValAxis>, grid: bool) -> Bx {
    let xst = ctx.styles.x_axis.clone();
    let yst = ctx.styles.y_axis.clone();
    let y2st = ctx.styles.y2_axis.clone();
    let x_lh = xst.size * 1.4;
    let y_lh = yst.size * 1.4;
    let ylabels = y.labels();
    let stub = match &cat {
        CatAxis::Table(_, width) => *width,
        _ => 0.0,
    };
    let left = (max_label_width(ctx, &ylabels, &yst) + 6.0).min(area.w * 0.4).max(stub);
    let y2labels = y2.map(ValAxis::labels);
    let right = match (&y2labels, &cat) {
        (Some(l), _) => (max_label_width(ctx, l, &y2st) + 6.0).min(area.w * 0.3),
        (None, CatAxis::Numeric(s, f)) => (ctx.tw_styled(&f.format(s.max, Some(s.step)), &xst) / 2.0).min(area.w * 0.2),
        _ => 4.0,
    };
    let levels = match &cat {
        CatAxis::Labels(_, o) => o.len() as f32,
        CatAxis::Numeric(..) | CatAxis::Table(..) => 0.0,
    };
    let plot = Bx { x: area.x + left, y: area.y + y_lh * 0.5, w: area.w - left - right, h: area.h - y_lh * 0.5 - x_lh - 4.0 - x_lh * levels };
    if !plot.ok() {
        return plot;
    }
    ctx.push_region(ChartElement::PlotArea, plot.x, plot.y, plot.w, plot.h);
    draw_vertical_value_axes(ctx, area, plot, (y, &ylabels), y2.zip(y2labels.as_deref()), grid);
    let zero = if y.scale.min <= 0.0 && y.scale.max >= 0.0 { 0.0 } else { y.scale.min };
    let y0 = plot.bottom() - y.scale.frac(zero) * plot.h;
    ctx.hline(plot.x, plot.right(), y0, AXIS, 0.75);
    draw_vertical_category_axis(ctx, area, plot, cat, &xst, x_lh);
    plot
}

/// Draws the primary value axis on the left and, when present, the secondary one on the right;
/// each axis comes with its already-computed tick labels.
fn draw_vertical_value_axes(
    ctx: &mut Ctx,
    area: Bx,
    plot: Bx,
    (y, ylabels): (&ValAxis, &[(f64, String)]),
    y2: Option<(&ValAxis, &[(f64, String)])>,
    grid: bool,
) {
    let yst = ctx.styles.y_axis.clone();
    let y_halign = yst.align.unwrap_or(HAlign::Right);
    let y_valign = yst.valign.unwrap_or(VAlign::Middle);
    let y_tx = match y_halign {
        HAlign::Left => area.x + 2.0,
        HAlign::Center => area.x + (plot.x - area.x - 4.0) / 2.0,
        HAlign::Right => plot.x - 4.0,
    };
    for (v, t) in ylabels {
        let yy = plot.bottom() - y.scale.frac(*v) * plot.h;
        if grid {
            ctx.hline(plot.x, plot.right(), yy, GRID, 0.75);
        }
        ctx.text_styled(y_tx, yy, t, &yst, yst.color, (y_halign, y_valign));
    }
    ctx.push_region(ChartElement::YAxis, area.x, plot.y, (plot.x - area.x).max(16.0), plot.h);
    if let Some((a, l)) = y2 {
        let y2st = ctx.styles.y2_axis.clone();
        let y2_halign = y2st.align.unwrap_or(HAlign::Left);
        let y2_valign = y2st.valign.unwrap_or(VAlign::Middle);
        let y2_tx = match y2_halign {
            HAlign::Left => plot.right() + 4.0,
            HAlign::Center => plot.right() + (area.right() - plot.right()) / 2.0,
            HAlign::Right => area.right() - 2.0,
        };
        for (v, t) in l {
            let yy = plot.bottom() - a.scale.frac(*v) * plot.h;
            ctx.text_styled(y2_tx, yy, t, &y2st, y2st.color, (y2_halign, y2_valign));
        }
        ctx.push_region(ChartElement::Y2Axis, plot.right(), plot.y, (area.right() - plot.right()).max(16.0), plot.h);
    }
}

fn draw_vertical_category_axis(ctx: &mut Ctx, area: Bx, plot: Bx, cat: CatAxis, xst: &super::TextStyle, x_lh: f32) {
    let x_halign = xst.align.unwrap_or(HAlign::Center);
    let x_valign = xst.valign.unwrap_or(VAlign::Top);
    match cat {
        CatAxis::Table(..) => {}
        CatAxis::Labels(l, outer) => {
            let n = l.len().max(1);
            let cw = plot.w / n as f32;
            let lw = l.iter().take(2000).map(|t| ctx.tw_styled(t, xst)).fold(0.0f32, f32::max);
            let k = (((lw + 6.0) / cw.max(1e-3)).ceil() as usize).clamp(1, n);
            for (j, t) in l.iter().enumerate().step_by(k) {
                let t = ctx.fit_styled(t, xst, cw * k as f32 - 2.0);
                let slot_x0 = plot.x + j as f32 * cw;
                let tx = match x_halign {
                    HAlign::Left => slot_x0 + 2.0,
                    HAlign::Center => slot_x0 + 0.5 * cw,
                    HAlign::Right => slot_x0 + cw - 2.0,
                };
                ctx.text_styled(tx, plot.bottom() + 3.0, &t, xst, xst.color, (x_halign, x_valign));
            }
            for (i, level) in outer.iter().enumerate() {
                let top = plot.bottom() + 3.0 + x_lh * (i as f32 + 1.0);
                for (first, end) in level_groups(level, n) {
                    let (x0, x1) = (plot.x + first as f32 * cw, plot.x + end as f32 * cw);
                    if let Some(t) = level.get(first).filter(|t| !t.is_empty()) {
                        let t = ctx.fit_styled(t, xst, x1 - x0 - 2.0);
                        let tx = match x_halign {
                            HAlign::Left => x0 + 2.0,
                            HAlign::Center => (x0 + x1) / 2.0,
                            HAlign::Right => x1 - 2.0,
                        };
                        ctx.text_styled(tx, top, &t, xst, xst.color, (x_halign, x_valign));
                    }
                    if first > 0 {
                        ctx.vline(x0, plot.bottom(), top + x_lh - 2.0, AXIS, 0.75);
                    }
                }
                ctx.vline(plot.right(), plot.bottom(), top + x_lh - 2.0, AXIS, 0.75);
            }
            ctx.push_region(ChartElement::XAxis, plot.x, plot.bottom(), plot.w, (area.bottom() - plot.bottom()).max(x_lh + 4.0));
        }
        CatAxis::Numeric(s, f) => {
            let ticks = s.ticks();
            let labels: Vec<String> = ticks.iter().map(|v| f.format(*v, Some(s.step))).collect();
            let lw = labels.iter().map(|t| ctx.tw_styled(t, xst)).fold(0.0f32, f32::max);
            let slot = plot.w / ticks.len().max(1) as f32;
            let k = (((lw + 6.0) / slot.max(1e-3)).ceil() as usize).max(1);
            for (v, t) in ticks.iter().zip(&labels).step_by(k) {
                let xx = plot.x + s.frac(*v) * plot.w;
                ctx.text_styled(xx, plot.bottom() + 3.0, t, xst, xst.color, (x_halign, x_valign));
            }
            if s.min <= 0.0 && s.max >= 0.0 {
                let xx = plot.x + s.frac(0.0) * plot.w;
                ctx.vline(xx, plot.y, plot.bottom(), AXIS, 0.75);
            }
            ctx.push_region(ChartElement::XAxis, plot.x, plot.bottom(), plot.w, (area.bottom() - plot.bottom()).max(x_lh + 4.0));
        }
    }
}

fn frame_horizontal(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, grid: bool) -> Bx {
    let xst = ctx.styles.x_axis.clone();
    let yst = ctx.styles.y_axis.clone();
    let x_lh = xst.size * 1.4;
    let y_lh = yst.size * 1.4;
    let ylabels = y.labels();
    let stub = match &cat {
        CatAxis::Table(_, width) => *width,
        _ => 0.0,
    };
    let (labels, outer): (Vec<String>, &[Vec<String>]) = match cat {
        CatAxis::Labels(l, o) => (l.to_vec(), o),
        CatAxis::Table(l, _) => (l.to_vec(), &[]),
        CatAxis::Numeric(..) => (vec![], &[]),
    };
    let lw = (labels.iter().take(2000).map(|t| ctx.tw_styled(t, &yst)).fold(0.0f32, f32::max) + 6.0).min(area.w * 0.35);
    let level_w: Vec<f32> =
        outer.iter().map(|l| (l.iter().take(2000).map(|t| ctx.tw_styled(t, &yst)).fold(0.0f32, f32::max) + 6.0).min(area.w * 0.15)).collect();
    let levels_w: f32 = level_w.iter().sum();
    let right = ylabels.last().map(|(_, t)| ctx.tw_styled(t, &xst) / 2.0).unwrap_or(0.0).min(area.w * 0.2) + 2.0;
    let left = (lw + levels_w).max(stub);
    let plot = Bx { x: area.x + left, y: area.y + 2.0, w: area.w - left - right, h: area.h - x_lh - 6.0 };
    if !plot.ok() {
        return plot;
    }
    ctx.push_region(ChartElement::PlotArea, plot.x, plot.y, plot.w, plot.h);
    let vw = max_label_width(ctx, &ylabels, &xst);
    let slot = plot.w / ylabels.len().max(1) as f32;
    let k = (((vw + 6.0) / slot.max(1e-3)).ceil() as usize).max(1);
    let x_halign = xst.align.unwrap_or(HAlign::Center);
    let x_valign = xst.valign.unwrap_or(VAlign::Top);
    for (i, (v, t)) in ylabels.iter().enumerate() {
        let xx = plot.x + y.scale.frac(*v) * plot.w;
        if grid {
            ctx.vline(xx, plot.y, plot.bottom(), GRID, 0.75);
        }
        if i % k == 0 {
            ctx.text_styled(xx, plot.bottom() + 3.0, t, &xst, xst.color, (x_halign, x_valign));
        }
    }
    ctx.push_region(ChartElement::XAxis, plot.x, plot.bottom(), plot.w, (area.bottom() - plot.bottom()).max(x_lh + 4.0));
    let zero = if y.scale.min <= 0.0 && y.scale.max >= 0.0 { 0.0 } else { y.scale.min };
    let x0 = plot.x + y.scale.frac(zero) * plot.w;
    ctx.vline(x0, plot.y, plot.bottom(), AXIS, 0.75);
    let n = labels.len().max(1);
    let ch = plot.h / n as f32;
    let k = ((y_lh / ch.max(1e-3)).ceil() as usize).clamp(1, n);
    let y_halign = yst.align.unwrap_or(HAlign::Right);
    let y_valign = yst.valign.unwrap_or(VAlign::Middle);
    let y_tx = match y_halign {
        HAlign::Left => plot.x - lw + 2.0,
        HAlign::Center => plot.x - lw / 2.0,
        HAlign::Right => plot.x - 4.0,
    };
    for (j, t) in labels.iter().enumerate().step_by(k) {
        let t = ctx.fit_styled(t, &yst, lw - 6.0);
        ctx.text_styled(y_tx, plot.bottom() - (j as f32 + 0.5) * ch, &t, &yst, yst.color, (y_halign, y_valign));
    }
    let mut x1 = plot.x - lw;
    for (level, w) in outer.iter().zip(&level_w) {
        let x0 = x1 - w;
        for (first, end) in level_groups(level, n) {
            let (y0, y1) = (plot.bottom() - end as f32 * ch, plot.bottom() - first as f32 * ch);
            if let Some(t) = level.get(first).filter(|t| !t.is_empty()) {
                let t = ctx.fit_styled(t, &yst, w - 4.0);
                ctx.text_styled((x0 + x1) / 2.0, (y0 + y1) / 2.0, &t, &yst, yst.color, (HAlign::Center, VAlign::Middle));
            }
            if first > 0 {
                ctx.hline(x0, plot.x, y1, AXIS, 0.75);
            }
        }
        ctx.hline(x0, plot.x, plot.y, AXIS, 0.75);
        x1 = x0;
    }
    ctx.push_region(ChartElement::YAxis, area.x, plot.y, (plot.x - area.x).max(16.0), plot.h);
    plot
}

pub(super) fn value_range(it: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    it.fold(None, |acc, v| match acc {
        None => Some((v, v)),
        Some((a, b)) => Some((a.min(v), b.max(v))),
    })
}
