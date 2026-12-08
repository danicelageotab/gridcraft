use gridcraft_model::{AxisLabelAlign, AxisStyle};

use super::{AXIS, AXIS_TITLE_SIZE, Chart, ChartData, Ctx, DARK_TEXT, Fmt, GRID, HAlign, LABEL_SIZE, PI, Prim, Rgba, Scale, TEXT, VAlign, WHITE};

/// Maximum number of tick labels emitted on a single axis, even when `tick_label_skip` is `Some(1)`.
const MAX_AXIS_LABELS: usize = 512;

/// Interactive sub-element bounds in chart coordinates (`[x, y, w, h]`), used for clicking an
/// axis to open its formatting options.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChartRegions {
    /// Primary category / X axis label strip, if drawn (bottom on vertical charts, left on horizontal bar charts).
    pub x_axis: Option<[f32; 4]>,
    /// Primary value / Y axis label strip, if drawn (left on vertical charts, bottom on horizontal bar charts).
    pub y_axis: Option<[f32; 4]>,
}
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
    let lh = AXIS_TITLE_SIZE * 1.4 + 2.0;
    let focus = ctx.inner_plot.unwrap_or(area);
    if let Some(raw) = chart.x_title.as_deref().filter(|t| !t.is_empty()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let t = ctx.fit(trimmed, AXIS_TITLE_SIZE, focus.w);
            ctx.text(focus.cx(), area.bottom(), &t, AXIS_TITLE_SIZE, TEXT, (HAlign::Center, VAlign::Bottom));
        }
        area.h -= lh;
    }
    if let Some(raw) = chart.y_title.as_deref().filter(|t| !t.is_empty()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let t = ctx.fit(trimmed, AXIS_TITLE_SIZE, focus.h);
            if !t.is_empty() {
                ctx.out.push(Prim::Text {
                    x: area.x,
                    y: focus.cy(),
                    text: t,
                    size: AXIS_TITLE_SIZE,
                    color: TEXT,
                    bold: false,
                    align: HAlign::Center,
                    valign: VAlign::Top,
                    rotation: -PI / 2.0,
                });
            }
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

/// Wraps `s` onto at most `max_lines` lines within `maxw`, breaking at spaces, hyphens or
/// underscores and ellipsizing only the last line if it still overflows.
pub(super) fn wrap_label(ctx: &Ctx, s: &str, size: f32, maxw: f32, max_lines: usize) -> Vec<String> {
    if max_lines <= 1 || ctx.tw(s, size) <= maxw {
        let fitted = ctx.fit(s, size, maxw);
        return if fitted.is_empty() { vec![] } else { vec![fitted] };
    }
    let mut out = Vec::with_capacity(max_lines);
    let mut rest = s.trim();
    while !rest.is_empty() && out.len() + 1 < max_lines {
        if ctx.tw(rest, size) <= maxw {
            out.push(rest.to_string());
            return out;
        }
        let mut split_at = None;
        for (idx, ch) in rest.char_indices() {
            let end = idx + ch.len_utf8();
            if ch == ' ' {
                let cand = rest[..idx].trim_end();
                if cand.is_empty() {
                    continue;
                }
                if ctx.tw(cand, size) <= maxw {
                    split_at = Some((idx, end));
                } else {
                    break;
                }
            } else if matches!(ch, '-' | '_' | '/') {
                let cand = &rest[..end];
                if ctx.tw(cand, size) <= maxw {
                    split_at = Some((end, end));
                } else {
                    break;
                }
            }
        }
        if let Some((cut, next)) = split_at {
            let head = rest[..cut].trim_end();
            if !head.is_empty() {
                out.push(head.to_string());
                rest = rest[next..].trim_start();
                continue;
            }
        }
        // No word boundary fit: split at the widest fitting character prefix.
        let mut last_fit = 0usize;
        for (idx, ch) in rest.char_indices() {
            let end = idx + ch.len_utf8();
            if ctx.tw(&rest[..end], size) <= maxw {
                last_fit = end;
            } else {
                break;
            }
        }
        if last_fit == 0 {
            break;
        }
        out.push(rest[..last_fit].to_string());
        rest = rest[last_fit..].trim_start();
    }
    if !rest.is_empty() {
        let tail = ctx.fit(rest, size, maxw);
        if !tail.is_empty() {
            out.push(tail);
        }
    }
    out
}

struct XLabelPlan {
    angle_deg: f32,
    cat_h: f32,
    left: f32,
    right: f32,
    wrapped_lines: usize,
}

struct FrameStyle<'a> {
    grid: bool,
    stub: f32,
    x: &'a AxisStyle,
    y: &'a AxisStyle,
    x_ls: f32,
    x_lh: f32,
    y_ls: f32,
    y_lh: f32,
}

fn max_label_w(ctx: &Ctx, labels: &[(f64, String)], size: f32) -> f32 {
    labels.iter().map(|(_, t)| ctx.tw(t, size)).fold(0.0f32, f32::max)
}

fn plan_x_layout(ctx: &Ctx, area: Bx, cat: &CatAxis, st: &FrameStyle, base_left: f32, base_right: f32, max_cat_h: f32) -> XLabelPlan {
    let mut plan = XLabelPlan {
        angle_deg: 0.0,
        cat_h: if st.x.hide_labels || matches!(cat, CatAxis::Table(..)) { 4.0 } else { st.x_lh + 4.0 },
        left: base_left,
        right: base_right,
        wrapped_lines: 1,
    };
    let CatAxis::Labels(l, _) = cat else { return plan };
    if st.x.hide_labels || l.is_empty() {
        return plan;
    }
    let est_cw = (area.w - base_left - base_right).max(1.0) / l.len() as f32;
    let max_lw = l.iter().take(2000).map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max);
    plan.angle_deg = choose_x_angle(st.x, max_lw, est_cw, st.x_lh);
    if plan.angle_deg.abs() < 0.5 {
        plan.angle_deg = 0.0;
        if st.x.rotation.is_some() && max_lw + 4.0 > est_cw && est_cw >= st.x_ls * 2.5 {
            let max_allowed = ((max_cat_h - 4.0) / st.x_lh).floor().clamp(1.0, 3.0) as usize;
            plan.wrapped_lines =
                l.iter().take(200).map(|t| wrap_label(ctx, t, st.x_ls, (est_cw - 4.0).max(st.x_ls), max_allowed).len().max(1)).max().unwrap_or(1);
            plan.cat_h = (plan.wrapped_lines as f32 * st.x_lh + 4.0).min(max_cat_h);
        }
        return plan;
    }
    let (sin, cos) = (plan.angle_deg.to_radians().sin().abs(), plan.angle_deg.to_radians().cos().abs());
    plan.cat_h = (max_lw * sin + st.x_lh * cos + 6.0).clamp(st.x_lh + 4.0, max_cat_h);
    let max_run = ((plan.cat_h - 6.0 - st.x_lh * cos).max(st.x_ls) / sin.max(0.05)).min(max_lw.max(st.x_ls));
    if plan.angle_deg < 0.0
        && let Some(first) = l.first()
    {
        let w0 = ctx.tw(first, st.x_ls).min(max_run);
        plan.left = base_left.max(w0 * cos + st.x_lh * 0.5 * sin - 0.5 * est_cw + 4.0).min(area.w * 0.4);
    } else if plan.angle_deg > 0.0
        && let Some(last) = l.last()
    {
        let wn = ctx.tw(last, st.x_ls).min(max_run);
        plan.right = base_right.max(wn * cos + st.x_lh * 0.5 * sin - 0.5 * est_cw + 4.0).min(area.w * 0.35);
    }
    plan
}

fn choose_x_angle(x_style: &AxisStyle, max_lw: f32, est_cw: f32, x_lh: f32) -> f32 {
    if let Some(deg) = x_style.rotation.and_then(AxisStyle::clamp_rotation) {
        return deg;
    }
    if max_lw + 6.0 <= est_cw {
        return 0.0;
    }
    let pitch_45 = x_lh / std::f32::consts::FRAC_PI_4.sin() + 2.0;
    if est_cw >= pitch_45 {
        -45.0
    } else if est_cw >= x_lh + 1.0 {
        -90.0
    } else {
        -45.0
    }
}

fn draw_vertical_x_labels(ctx: &mut Ctx, area: Bx, plot: Bx, l: &[String], outer: &[Vec<String>], st: &FrameStyle, plan: &XLabelPlan) {
    let n = l.len().max(1);
    let cw = plot.w / n as f32;
    if plan.angle_deg == 0.0 {
        draw_horizontal_cat_labels(ctx, area, plot, l, cw, st, plan.wrapped_lines);
    } else {
        draw_rotated_cat_labels(ctx, area, plot, l, cw, st, plan);
    }
    for (i, level) in outer.iter().enumerate() {
        let top = plot.bottom() + plan.cat_h + st.x_lh * i as f32 - 1.0;
        for (first, end) in level_groups(level, n) {
            let (x0, x1) = (plot.x + first as f32 * cw, plot.x + end as f32 * cw);
            if let Some(t) = level.get(first).filter(|t| !t.is_empty()) {
                let t = ctx.fit(t, st.x_ls, x1 - x0 - 2.0);
                ctx.text((x0 + x1) / 2.0, top, &t, st.x_ls, TEXT, (HAlign::Center, VAlign::Top));
            }
            if first > 0 {
                ctx.vline(x0, plot.bottom(), top + st.x_lh - 2.0, AXIS, 0.75);
            }
        }
        ctx.vline(plot.right(), plot.bottom(), top + st.x_lh - 2.0, AXIS, 0.75);
    }
}

fn draw_horizontal_cat_labels(ctx: &mut Ctx, area: Bx, plot: Bx, l: &[String], cw: f32, st: &FrameStyle, wrapped_lines: usize) {
    let n = l.len().max(1);
    let max_lw = l.iter().take(2000).map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max);
    let align = st.x.align.unwrap_or(AxisLabelAlign::Center);
    let wrapped = wrapped_lines > 1 && cw >= st.x_ls * 2.5;
    let min_k = n.div_ceil(MAX_AXIS_LABELS).max(1);
    let k =
        st.x.tick_label_skip
            .map(|s| (s as usize).clamp(min_k, n))
            .unwrap_or_else(|| if wrapped { min_k } else { (((max_lw + 6.0) / cw.max(1e-3)).ceil() as usize).clamp(min_k, n) });
    let slot_w = (cw * k as f32 - 2.0).max(1.0);
    let right_left_bound = if st.y.hide_labels { area.x } else { plot.x };
    for (j, t) in l.iter().enumerate().step_by(k) {
        let (tx, ha, avail_w) = match align {
            AxisLabelAlign::Left => {
                let tx = plot.x + j as f32 * cw + 2.0;
                (tx, HAlign::Left, (area.right() - tx).max(0.0))
            }
            AxisLabelAlign::Right => {
                let tx = plot.x + (j as f32 + 1.0) * cw - 2.0;
                (tx, HAlign::Right, (tx - right_left_bound).max(0.0))
            }
            AxisLabelAlign::Center => {
                let tx = plot.x + (j as f32 + 0.5) * cw;
                let half = (tx - area.x).min(area.right() - tx).max(0.0);
                (tx, HAlign::Center, 2.0 * half)
            }
        };
        let label_w = slot_w.min(avail_w);
        if label_w < 1.0 {
            continue;
        }
        if wrapped {
            let lines = wrap_label(ctx, t, st.x_ls, (label_w - 2.0).max(1.0).min(label_w), wrapped_lines);
            for (li, line) in lines.iter().enumerate() {
                ctx.text(tx, plot.bottom() + 3.0 + li as f32 * st.x_lh, line, st.x_ls, TEXT, (ha, VAlign::Top));
            }
        } else {
            let fitted = ctx.fit(t, st.x_ls, label_w);
            ctx.text(tx, plot.bottom() + 3.0, &fitted, st.x_ls, TEXT, (ha, VAlign::Top));
        }
    }
}

fn draw_rotated_cat_labels(ctx: &mut Ctx, area: Bx, plot: Bx, l: &[String], cw: f32, st: &FrameStyle, plan: &XLabelPlan) {
    let n = l.len().max(1);
    let rad = plan.angle_deg.to_radians();
    let (sin, cos) = (rad.sin().abs(), rad.cos().abs());
    let pitch_x = st.x_lh / sin.max(0.05) + 2.0;
    let min_k = n.div_ceil(MAX_AXIS_LABELS).max(1);
    let k =
        st.x.tick_label_skip
            .map(|s| (s as usize).clamp(min_k, n))
            .unwrap_or_else(|| ((pitch_x / cw.max(1e-3)).ceil().max(1.0) as usize).clamp(min_k, n));
    let max_len_h = (plan.cat_h - 6.0 - st.x_lh * cos).max(st.x_ls) / sin.max(0.05);
    let anchor_y = plot.bottom() + 4.0 + st.x_lh * 0.5 * cos;
    let ha = if plan.angle_deg < 0.0 { HAlign::Right } else { HAlign::Left };
    for (j, t) in l.iter().enumerate().step_by(k) {
        let cx = plot.x + (j as f32 + 0.5) * cw;
        let avail_x = if plan.angle_deg < 0.0 {
            (cx - area.x - st.x_lh * 0.5 * sin).max(st.x_ls)
        } else {
            (area.right() - cx - st.x_lh * 0.5 * sin).max(st.x_ls)
        };
        let max_len_x = if cos > 0.05 { avail_x / cos } else { f32::INFINITY };
        let fitted = ctx.fit(t, st.x_ls, max_len_h.min(max_len_x));
        if !fitted.is_empty() {
            ctx.out.push(Prim::Text {
                x: cx,
                y: anchor_y,
                text: fitted,
                size: st.x_ls,
                color: TEXT,
                bold: false,
                align: ha,
                valign: VAlign::Middle,
                rotation: rad,
            });
        }
    }
}

fn vertical_plot_layout(
    ctx: &Ctx,
    area: Bx,
    cat: &CatAxis,
    ylabels: &[(f64, String)],
    y2labels: Option<&[(f64, String)]>,
    st: &FrameStyle,
) -> (XLabelPlan, Bx) {
    let levels = match cat {
        CatAxis::Labels(_, o) if !st.x.hide_labels => o.len() as f32,
        CatAxis::Labels(..) | CatAxis::Numeric(..) | CatAxis::Table(..) => 0.0,
    };
    if let Some(inner) = ctx.inner_plot {
        let base_left = (inner.x - area.x).max(0.0);
        let base_right = (area.right() - inner.right()).max(0.0);
        let max_cat_h = (area.bottom() - inner.bottom() - st.x_lh * levels).max(st.x_lh + 4.0);
        let plan = plan_x_layout(ctx, area, cat, st, base_left, base_right, max_cat_h);
        return (plan, inner);
    }
    let base_left = if st.y.hide_labels { 4.0f32.max(st.stub) } else { (max_label_w(ctx, ylabels, st.y_ls) + 6.0).min(area.w * 0.4).max(st.stub) };
    let base_right = match (y2labels, cat) {
        (Some(l), _) => (max_label_w(ctx, l, st.y_ls) + 6.0).min(area.w * 0.3),
        (None, CatAxis::Numeric(s, f)) if !st.x.hide_labels => (ctx.tw(&f.format(s.max, Some(s.step)), st.x_ls) / 2.0).min(area.w * 0.2),
        _ => 4.0,
    };
    let top_pad = st.y_lh * 0.5;
    let max_cat_h = ((area.h - top_pad - st.x_lh * levels) * 0.45).max(st.x_lh + 4.0);
    let plan = plan_x_layout(ctx, area, cat, st, base_left, base_right, max_cat_h);
    let plot =
        Bx { x: area.x + plan.left, y: area.y + top_pad, w: area.w - plan.left - plan.right, h: area.h - top_pad - plan.cat_h - st.x_lh * levels };
    (plan, plot)
}

fn draw_vertical_frame(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, y2: Option<&ValAxis>, ylabels: &[(f64, String)], st: &FrameStyle) -> Bx {
    let y2labels = y2.map(ValAxis::labels);
    let (plan, plot) = vertical_plot_layout(ctx, area, &cat, ylabels, y2labels.as_deref(), st);
    if !plot.ok() {
        return plot;
    }
    let x_h = (area.bottom() - plot.bottom()).max(0.0);
    if !matches!(cat, CatAxis::Table(..)) && x_h > 0.0 {
        ctx.regions.x_axis = Some([area.x, plot.bottom(), area.w, x_h]);
    }
    let y_w = (plot.x - area.x).max(0.0);
    if y_w > 0.0 {
        ctx.regions.y_axis = Some([area.x, plot.y, y_w, plot.h]);
    }
    for (v, t) in ylabels {
        let yy = plot.bottom() - y.scale.frac(*v) * plot.h;
        if st.grid {
            ctx.hline(plot.x, plot.right(), yy, GRID, 0.75);
        }
        if !st.y.hide_labels {
            ctx.text(plot.x - 4.0, yy, t, st.y_ls, TEXT, (HAlign::Right, VAlign::Middle));
        }
    }
    if let (Some(a), Some(l)) = (y2, &y2labels) {
        for (v, t) in l {
            let yy = plot.bottom() - a.scale.frac(*v) * plot.h;
            ctx.text(plot.right() + 4.0, yy, t, st.y_ls, TEXT, (HAlign::Left, VAlign::Middle));
        }
    }
    let zero = if y.scale.min <= 0.0 && y.scale.max >= 0.0 { 0.0 } else { y.scale.min };
    let y0 = plot.bottom() - y.scale.frac(zero) * plot.h;
    ctx.hline(plot.x, plot.right(), y0, AXIS, 0.75);
    match cat {
        CatAxis::Table(..) => {}
        CatAxis::Labels(l, outer) if !st.x.hide_labels => draw_vertical_x_labels(ctx, area, plot, l, outer, st, &plan),
        CatAxis::Labels(..) => {}
        CatAxis::Numeric(s, f) => draw_numeric_x_axis(ctx, plot, s, f, st),
    }
    plot
}

fn draw_numeric_x_axis(ctx: &mut Ctx, plot: Bx, s: Scale, f: &Fmt, st: &FrameStyle) {
    if !st.x.hide_labels {
        let ticks = s.ticks();
        let labels: Vec<String> = ticks.iter().map(|v| f.format(*v, Some(s.step))).collect();
        let lw = labels.iter().map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max);
        let slot = plot.w / ticks.len().max(1) as f32;
        let min_k = ticks.len().max(1).div_ceil(MAX_AXIS_LABELS).max(1);
        let k = st.x.tick_label_skip.map(|n| (n as usize).max(min_k)).unwrap_or_else(|| (((lw + 6.0) / slot.max(1e-3)).ceil() as usize).max(min_k));
        for (v, t) in ticks.iter().zip(&labels).step_by(k) {
            let xx = plot.x + s.frac(*v) * plot.w;
            ctx.text(xx, plot.bottom() + 3.0, t, st.x_ls, TEXT, (HAlign::Center, VAlign::Top));
        }
    }
    if s.min <= 0.0 && s.max >= 0.0 {
        let xx = plot.x + s.frac(0.0) * plot.w;
        ctx.vline(xx, plot.y, plot.bottom(), AXIS, 0.75);
    }
}

fn horizontal_plot_layout(
    ctx: &Ctx,
    area: Bx,
    labels: &[String],
    outer: &[Vec<String>],
    ylabels: &[(f64, String)],
    st: &FrameStyle,
) -> (f32, Vec<f32>, Bx) {
    if let Some(inner) = ctx.inner_plot {
        let avail_left = (inner.x - area.x).max(0.0);
        let level_w: Vec<f32> = if st.x.hide_labels {
            vec![]
        } else {
            outer.iter().map(|l| (l.iter().take(2000).map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max) + 6.0).min(avail_left * 0.35)).collect()
        };
        let levels_w: f32 = level_w.iter().sum();
        let lw = if st.x.hide_labels {
            4.0
        } else {
            (labels.iter().take(2000).map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max) + 6.0).min((avail_left - levels_w).max(4.0))
        };
        return (lw, level_w, inner);
    }
    let lw =
        if st.x.hide_labels { 4.0 } else { (labels.iter().take(2000).map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max) + 6.0).min(area.w * 0.35) };
    let level_w: Vec<f32> = if st.x.hide_labels {
        vec![]
    } else {
        outer.iter().map(|l| (l.iter().take(2000).map(|t| ctx.tw(t, st.x_ls)).fold(0.0f32, f32::max) + 6.0).min(area.w * 0.15)).collect()
    };
    let levels_w: f32 = level_w.iter().sum();
    let right = if st.y.hide_labels { 4.0 } else { ylabels.last().map(|(_, t)| ctx.tw(t, st.y_ls) / 2.0).unwrap_or(0.0).min(area.w * 0.2) + 2.0 };
    let left = (lw + levels_w).max(st.stub);
    let bot = if st.y.hide_labels { 6.0 } else { st.y_lh + 6.0 };
    let plot = Bx { x: area.x + left, y: area.y + 2.0, w: area.w - left - right, h: area.h - bot };
    (lw, level_w, plot)
}

fn draw_horizontal_frame(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, ylabels: &[(f64, String)], st: &FrameStyle) -> Bx {
    let (labels, outer): (Vec<String>, &[Vec<String>]) = match cat {
        CatAxis::Labels(l, o) => (l.to_vec(), o),
        CatAxis::Table(l, _) => (l.to_vec(), &[]),
        CatAxis::Numeric(..) => (vec![], &[]),
    };
    let (lw, level_w, plot) = horizontal_plot_layout(ctx, area, &labels, outer, ylabels, st);
    if !plot.ok() {
        return plot;
    }
    let x_w = (plot.x - area.x).max(0.0);
    if x_w > 0.0 {
        ctx.regions.x_axis = Some([area.x, plot.y, x_w, plot.h]);
    }
    let y_h = (area.bottom() - plot.bottom()).max(0.0);
    if y_h > 0.0 {
        ctx.regions.y_axis = Some([plot.x, plot.bottom(), plot.w, y_h]);
    }
    let vw = max_label_w(ctx, ylabels, st.y_ls);
    let slot = plot.w / ylabels.len().max(1) as f32;
    let k = (((vw + 6.0) / slot.max(1e-3)).ceil() as usize).max(1);
    for (i, (v, t)) in ylabels.iter().enumerate() {
        let xx = plot.x + y.scale.frac(*v) * plot.w;
        if st.grid {
            ctx.vline(xx, plot.y, plot.bottom(), GRID, 0.75);
        }
        if !st.y.hide_labels && i % k == 0 {
            ctx.text(xx, plot.bottom() + 3.0, t, st.y_ls, TEXT, (HAlign::Center, VAlign::Top));
        }
    }
    let zero = if y.scale.min <= 0.0 && y.scale.max >= 0.0 { 0.0 } else { y.scale.min };
    let x0 = plot.x + y.scale.frac(zero) * plot.w;
    ctx.vline(x0, plot.y, plot.bottom(), AXIS, 0.75);
    if !st.x.hide_labels {
        draw_horizontal_bar_categories(ctx, plot, &labels, outer, &level_w, lw, st);
    }
    plot
}

fn draw_horizontal_bar_categories(ctx: &mut Ctx, plot: Bx, labels: &[String], outer: &[Vec<String>], level_w: &[f32], lw: f32, st: &FrameStyle) {
    let n = labels.len().max(1);
    let ch = plot.h / n as f32;
    let min_k = n.div_ceil(MAX_AXIS_LABELS).max(1);
    let k = st.x.tick_label_skip.map(|s| (s as usize).clamp(min_k, n)).unwrap_or_else(|| ((st.x_lh / ch.max(1e-3)).ceil() as usize).clamp(min_k, n));
    for (j, t) in labels.iter().enumerate().step_by(k) {
        let t = ctx.fit(t, st.x_ls, lw - 6.0);
        ctx.text(plot.x - 4.0, plot.bottom() - (j as f32 + 0.5) * ch, &t, st.x_ls, TEXT, (HAlign::Right, VAlign::Middle));
    }
    let mut x1 = plot.x - lw;
    for (level, w) in outer.iter().zip(level_w) {
        let x0 = x1 - w;
        for (first, end) in level_groups(level, n) {
            let (y0, y1) = (plot.bottom() - end as f32 * ch, plot.bottom() - first as f32 * ch);
            if let Some(t) = level.get(first).filter(|t| !t.is_empty()) {
                let t = ctx.fit(t, st.x_ls, w - 4.0);
                ctx.text((x0 + x1) / 2.0, (y0 + y1) / 2.0, &t, st.x_ls, TEXT, (HAlign::Center, VAlign::Middle));
            }
            if first > 0 {
                ctx.hline(x0, plot.x, y1, AXIS, 0.75);
            }
        }
        ctx.hline(x0, plot.x, plot.y, AXIS, 0.75);
        x1 = x0;
    }
}

/// Draws gridlines, axis labels and the category axis line; returns the plot rectangle.
pub(super) fn frame(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, y2: Option<&ValAxis>, horizontal: bool, chart: &Chart) -> Bx {
    let x_ls = chart.x_axis.font_size.and_then(AxisStyle::clamp_font_size).unwrap_or(LABEL_SIZE);
    let y_ls = chart.y_axis.font_size.and_then(AxisStyle::clamp_font_size).unwrap_or(LABEL_SIZE);
    let stub = match &cat {
        CatAxis::Table(_, width) => *width,
        _ => 0.0,
    };
    let st = FrameStyle { grid: chart.gridlines, stub, x: &chart.x_axis, y: &chart.y_axis, x_ls, x_lh: x_ls * 1.4, y_ls, y_lh: y_ls * 1.4 };
    let ylabels = y.labels();
    if horizontal { draw_horizontal_frame(ctx, area, cat, y, &ylabels, &st) } else { draw_vertical_frame(ctx, area, cat, y, y2, &ylabels, &st) }
}

pub(super) fn value_range(it: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    it.fold(None, |acc, v| match acc {
        None => Some((v, v)),
        Some((a, b)) => Some((a.min(v), b.max(v))),
    })
}
