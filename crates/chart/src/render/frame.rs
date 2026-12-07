use gridcraft_model::{AxisLabelAlign, AxisStyle};

use super::{AXIS, AXIS_TITLE_SIZE, Chart, ChartData, Ctx, DARK_TEXT, Fmt, GRID, HAlign, LABEL_SIZE, PI, Prim, Rgba, Scale, TEXT, VAlign, WHITE};

/// Interactive sub-element bounds in chart coordinates (`[x, y, w, h]`), used for clicking an
/// axis to open its formatting options.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChartRegions {
    /// Horizontal (category / X) axis label strip, if drawn.
    pub x_axis: Option<[f32; 4]>,
    /// Vertical (value / Y) axis label strip, if drawn.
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
    if let Some(t) = chart.x_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let t = ctx.fit(t, AXIS_TITLE_SIZE, area.w);
        ctx.text(area.cx(), area.bottom(), &t, AXIS_TITLE_SIZE, TEXT, (HAlign::Center, VAlign::Bottom));
        area.h -= lh;
    }
    if let Some(t) = chart.y_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let t = ctx.fit(t, AXIS_TITLE_SIZE, area.h);
        if !t.is_empty() {
            ctx.out.push(Prim::Text {
                x: area.x,
                y: area.cy(),
                text: t,
                size: AXIS_TITLE_SIZE,
                color: TEXT,
                bold: false,
                align: HAlign::Center,
                valign: VAlign::Top,
                rotation: -PI / 2.0,
            });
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
fn wrap_label(ctx: &Ctx, s: &str, size: f32, maxw: f32, max_lines: usize) -> Vec<String> {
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
                if !cand.is_empty() && ctx.tw(cand, size) <= maxw {
                    split_at = Some((idx, end));
                } else if split_at.is_some() {
                    break;
                }
            } else if matches!(ch, '-' | '_' | '/') {
                let cand = &rest[..end];
                if ctx.tw(cand, size) <= maxw {
                    split_at = Some((end, end));
                } else if split_at.is_some() {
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

/// Draws gridlines, axis labels and the category axis line; returns the plot rectangle.
pub(super) fn frame(ctx: &mut Ctx, area: Bx, cat: CatAxis, y: &ValAxis, y2: Option<&ValAxis>, horizontal: bool, chart: &Chart) -> Bx {
    let grid = chart.gridlines;
    let x_style = &chart.x_axis;
    let y_style = &chart.y_axis;
    let x_ls = x_style.font_size.and_then(AxisStyle::clamp_font_size).unwrap_or(LABEL_SIZE);
    let x_lh = x_ls * 1.4;
    let y_ls = y_style.font_size.and_then(AxisStyle::clamp_font_size).unwrap_or(LABEL_SIZE);
    let y_lh = y_ls * 1.4;
    let ylabels = y.labels();
    let stub = match &cat {
        CatAxis::Table(_, width) => *width,
        _ => 0.0,
    };
    let maxw = |ctx: &Ctx, l: &[(f64, String)], size: f32| l.iter().map(|(_, t)| ctx.tw(t, size)).fold(0.0f32, f32::max);
    if !horizontal {
        let base_left = if y_style.hide_labels { 4.0f32.max(stub) } else { (maxw(ctx, &ylabels, y_ls) + 6.0).min(area.w * 0.4).max(stub) };
        let y2labels = y2.map(ValAxis::labels);
        let base_right = match (&y2labels, &cat) {
            (Some(l), _) => (maxw(ctx, l, y_ls) + 6.0).min(area.w * 0.3),
            (None, CatAxis::Numeric(s, f)) if !x_style.hide_labels => (ctx.tw(&f.format(s.max, Some(s.step)), x_ls) / 2.0).min(area.w * 0.2),
            _ => 4.0,
        };
        let levels = match &cat {
            CatAxis::Labels(_, o) if !x_style.hide_labels => o.len() as f32,
            CatAxis::Labels(..) | CatAxis::Numeric(..) | CatAxis::Table(..) => 0.0,
        };
        let top_pad = y_lh * 0.5;
        let max_cat_h = ((area.h - top_pad - x_lh * levels) * 0.45).max(x_lh + 4.0);

        // Decide category-axis angle, height, and edge overhangs before fixing the plot box.
        let mut angle_deg = 0.0f32;
        let mut cat_h = if x_style.hide_labels || matches!(cat, CatAxis::Table(..)) { 4.0 } else { x_lh + 4.0 };
        let mut left = base_left;
        let mut right = base_right;
        let mut wrapped_lines: usize = 1;

        if let CatAxis::Labels(l, _) = &cat
            && !x_style.hide_labels
            && !l.is_empty()
        {
            let n = l.len();
            let est_w = (area.w - base_left - base_right).max(1.0);
            let est_cw = est_w / n as f32;
            let max_lw = l.iter().take(2000).map(|t| ctx.tw(t, x_ls)).fold(0.0f32, f32::max);
            angle_deg = if let Some(deg) = x_style.rotation.and_then(AxisStyle::clamp_rotation) {
                deg
            } else if max_lw + 6.0 <= est_cw {
                0.0
            } else {
                let pitch_45 = x_lh / std::f32::consts::FRAC_PI_4.sin() + 2.0;
                if est_cw >= pitch_45 {
                    -45.0
                } else if est_cw >= x_lh + 1.0 {
                    -90.0
                } else {
                    -45.0
                }
            };
            if angle_deg.abs() < 0.5 {
                angle_deg = 0.0;
                // When horizontal (0°) is explicitly requested and labels are wider than a slot,
                // wrap onto up to 3 lines inside each slot rather than hiding most labels.
                if x_style.rotation.is_some() && max_lw + 4.0 > est_cw && est_cw >= x_ls * 2.5 {
                    let max_allowed = ((max_cat_h - 4.0) / x_lh).floor().clamp(1.0, 3.0) as usize;
                    wrapped_lines = l
                        .iter()
                        .take(200)
                        .map(|t| wrap_label(ctx, t, x_ls, (est_cw - 4.0).max(x_ls), max_allowed).len().max(1))
                        .max()
                        .unwrap_or(1);
                    cat_h = (wrapped_lines as f32 * x_lh + 4.0).min(max_cat_h);
                }
            } else {
                let rad = angle_deg.to_radians();
                let (sin, cos) = (rad.sin().abs(), rad.cos().abs());
                let needed_h = max_lw * sin + x_lh * cos + 6.0;
                cat_h = needed_h.clamp(x_lh + 4.0, max_cat_h);
                let max_run = ((cat_h - 6.0 - x_lh * cos).max(x_ls) / sin.max(0.05)).min(max_lw.max(x_ls));
                if angle_deg < 0.0
                    && let Some(first) = l.first()
                {
                    let w0 = ctx.tw(first, x_ls).min(max_run);
                    let need_left = w0 * cos + x_lh * 0.5 * sin - 0.5 * est_cw + 4.0;
                    left = base_left.max(need_left).min(area.w * 0.4);
                } else if angle_deg > 0.0
                    && let Some(last) = l.last()
                {
                    let wn = ctx.tw(last, x_ls).min(max_run);
                    let need_right = wn * cos + x_lh * 0.5 * sin - 0.5 * est_cw + 4.0;
                    right = base_right.max(need_right).min(area.w * 0.35);
                }
            }
        }

        let plot = Bx { x: area.x + left, y: area.y + top_pad, w: area.w - left - right, h: area.h - top_pad - cat_h - x_lh * levels };
        if !plot.ok() {
            return plot;
        }
        if !matches!(cat, CatAxis::Table(..)) {
            ctx.regions.x_axis = Some([area.x, plot.bottom(), area.w, (area.bottom() - plot.bottom()).max(12.0)]);
        }
        ctx.regions.y_axis = Some([area.x, plot.y, (plot.x - area.x).max(12.0), plot.h]);

        for (v, t) in &ylabels {
            let yy = plot.bottom() - y.scale.frac(*v) * plot.h;
            if grid {
                ctx.hline(plot.x, plot.right(), yy, GRID, 0.75);
            }
            if !y_style.hide_labels {
                ctx.text(plot.x - 4.0, yy, t, y_ls, TEXT, (HAlign::Right, VAlign::Middle));
            }
        }
        if let (Some(a), Some(l)) = (y2, &y2labels) {
            for (v, t) in l {
                let yy = plot.bottom() - a.scale.frac(*v) * plot.h;
                ctx.text(plot.right() + 4.0, yy, t, y_ls, TEXT, (HAlign::Left, VAlign::Middle));
            }
        }
        let zero = if y.scale.min <= 0.0 && y.scale.max >= 0.0 { 0.0 } else { y.scale.min };
        let y0 = plot.bottom() - y.scale.frac(zero) * plot.h;
        ctx.hline(plot.x, plot.right(), y0, AXIS, 0.75);
        match cat {
            CatAxis::Table(..) => {}
            CatAxis::Labels(l, outer) if !x_style.hide_labels => {
                let n = l.len().max(1);
                let cw = plot.w / n as f32;
                let max_lw = l.iter().take(2000).map(|t| ctx.tw(t, x_ls)).fold(0.0f32, f32::max);
                let align = x_style.align.unwrap_or(AxisLabelAlign::Center);
                if angle_deg == 0.0 {
                    let wrapped = wrapped_lines > 1 && cw >= x_ls * 2.5;
                    let k = x_style
                        .tick_label_skip
                        .map(|s| (s as usize).clamp(1, n))
                        .unwrap_or_else(|| if wrapped { 1 } else { (((max_lw + 6.0) / cw.max(1e-3)).ceil() as usize).clamp(1, n) });
                    let slot_w = (cw * k as f32 - 2.0).max(1.0);
                    for (j, t) in l.iter().enumerate().step_by(k) {
                        let (tx, ha) = match align {
                            AxisLabelAlign::Left => (plot.x + j as f32 * cw + 2.0, HAlign::Left),
                            AxisLabelAlign::Right => (plot.x + (j as f32 + 1.0) * cw - 2.0, HAlign::Right),
                            AxisLabelAlign::Center => (plot.x + (j as f32 + 0.5) * cw, HAlign::Center),
                        };
                        if wrapped {
                            let lines = wrap_label(ctx, t, x_ls, (slot_w - 2.0).max(x_ls), wrapped_lines);
                            for (li, line) in lines.iter().enumerate() {
                                ctx.text(tx, plot.bottom() + 3.0 + li as f32 * x_lh, line, x_ls, TEXT, (ha, VAlign::Top));
                            }
                        } else {
                            let fitted = ctx.fit(t, x_ls, slot_w);
                            ctx.text(tx, plot.bottom() + 3.0, &fitted, x_ls, TEXT, (ha, VAlign::Top));
                        }
                    }
                } else {
                    let rad = angle_deg.to_radians();
                    let (sin, cos) = (rad.sin().abs(), rad.cos().abs());
                    let pitch_x = x_lh / sin.max(0.05) + 2.0;
                    let k = x_style
                        .tick_label_skip
                        .map(|s| (s as usize).clamp(1, n))
                        .unwrap_or_else(|| (pitch_x / cw.max(1e-3)).ceil().max(1.0) as usize)
                        .clamp(1, n);
                    let max_len_h = (cat_h - 6.0 - x_lh * cos).max(x_ls) / sin.max(0.05);
                    let anchor_y = plot.bottom() + 4.0 + x_lh * 0.5 * cos;
                    let ha = if angle_deg < 0.0 { HAlign::Right } else { HAlign::Left };
                    for (j, t) in l.iter().enumerate().step_by(k) {
                        let cx = plot.x + (j as f32 + 0.5) * cw;
                        let avail_x = if angle_deg < 0.0 {
                            (cx - area.x - x_lh * 0.5 * sin).max(x_ls)
                        } else {
                            (area.right() - cx - x_lh * 0.5 * sin).max(x_ls)
                        };
                        let max_len_x = if cos > 0.05 { avail_x / cos } else { f32::INFINITY };
                        let fitted = ctx.fit(t, x_ls, max_len_h.min(max_len_x));
                        if !fitted.is_empty() {
                            ctx.out.push(Prim::Text {
                                x: cx,
                                y: anchor_y,
                                text: fitted,
                                size: x_ls,
                                color: TEXT,
                                bold: false,
                                align: ha,
                                valign: VAlign::Middle,
                                rotation: rad,
                            });
                        }
                    }
                }
                // Outer levels, one row each below the labels: a group's name centred under its
                // categories, and a separator at each group boundary down through the rows.
                for (i, level) in outer.iter().enumerate() {
                    let top = plot.bottom() + cat_h + x_lh * i as f32 - 1.0;
                    for (first, end) in level_groups(level, n) {
                        let (x0, x1) = (plot.x + first as f32 * cw, plot.x + end as f32 * cw);
                        if let Some(t) = level.get(first).filter(|t| !t.is_empty()) {
                            let t = ctx.fit(t, x_ls, x1 - x0 - 2.0);
                            ctx.text((x0 + x1) / 2.0, top, &t, x_ls, TEXT, (HAlign::Center, VAlign::Top));
                        }
                        if first > 0 {
                            ctx.vline(x0, plot.bottom(), top + x_lh - 2.0, AXIS, 0.75);
                        }
                    }
                    ctx.vline(plot.right(), plot.bottom(), top + x_lh - 2.0, AXIS, 0.75);
                }
            }
            CatAxis::Labels(..) => {}
            CatAxis::Numeric(s, f) => {
                if !x_style.hide_labels {
                    let ticks = s.ticks();
                    let labels: Vec<String> = ticks.iter().map(|v| f.format(*v, Some(s.step))).collect();
                    let lw = labels.iter().map(|t| ctx.tw(t, x_ls)).fold(0.0f32, f32::max);
                    let slot = plot.w / ticks.len().max(1) as f32;
                    let k = x_style
                        .tick_label_skip
                        .map(|n| (n as usize).max(1))
                        .unwrap_or_else(|| (((lw + 6.0) / slot.max(1e-3)).ceil() as usize).max(1));
                    for (v, t) in ticks.iter().zip(&labels).step_by(k) {
                        let xx = plot.x + s.frac(*v) * plot.w;
                        ctx.text(xx, plot.bottom() + 3.0, t, x_ls, TEXT, (HAlign::Center, VAlign::Top));
                    }
                }
                if s.min <= 0.0 && s.max >= 0.0 {
                    let xx = plot.x + s.frac(0.0) * plot.w;
                    ctx.vline(xx, plot.y, plot.bottom(), AXIS, 0.75);
                }
            }
        }
        plot
    } else {
        let (labels, outer): (Vec<String>, &[Vec<String>]) = match cat {
            CatAxis::Labels(l, o) => (l.to_vec(), o),
            CatAxis::Table(l, _) => (l.to_vec(), &[]),
            CatAxis::Numeric(..) => (vec![], &[]),
        };
        let lw = if x_style.hide_labels {
            4.0
        } else {
            (labels.iter().take(2000).map(|t| ctx.tw(t, x_ls)).fold(0.0f32, f32::max) + 6.0).min(area.w * 0.35)
        };
        // Outer levels stand in columns left of the labels, each as wide as its longest name.
        let level_w: Vec<f32> = if x_style.hide_labels {
            vec![]
        } else {
            outer
                .iter()
                .map(|l| (l.iter().take(2000).map(|t| ctx.tw(t, x_ls)).fold(0.0f32, f32::max) + 6.0).min(area.w * 0.15))
                .collect()
        };
        let levels_w: f32 = level_w.iter().sum();
        let right = if y_style.hide_labels {
            4.0
        } else {
            ylabels.last().map(|(_, t)| ctx.tw(t, y_ls) / 2.0).unwrap_or(0.0).min(area.w * 0.2) + 2.0
        };
        let left = (lw + levels_w).max(stub);
        let bot = if y_style.hide_labels { 6.0 } else { y_lh + 6.0 };
        let plot = Bx { x: area.x + left, y: area.y + 2.0, w: area.w - left - right, h: area.h - bot };
        if !plot.ok() {
            return plot;
        }
        ctx.regions.x_axis = Some([area.x, plot.y, (plot.x - area.x).max(12.0), plot.h]);
        ctx.regions.y_axis = Some([plot.x, plot.bottom(), plot.w, (area.bottom() - plot.bottom()).max(12.0)]);
        let vw = maxw(ctx, &ylabels, y_ls);
        let slot = plot.w / ylabels.len().max(1) as f32;
        let k = (((vw + 6.0) / slot.max(1e-3)).ceil() as usize).max(1);
        for (i, (v, t)) in ylabels.iter().enumerate() {
            let xx = plot.x + y.scale.frac(*v) * plot.w;
            if grid {
                ctx.vline(xx, plot.y, plot.bottom(), GRID, 0.75);
            }
            if !y_style.hide_labels && i % k == 0 {
                ctx.text(xx, plot.bottom() + 3.0, t, y_ls, TEXT, (HAlign::Center, VAlign::Top));
            }
        }
        let zero = if y.scale.min <= 0.0 && y.scale.max >= 0.0 { 0.0 } else { y.scale.min };
        let x0 = plot.x + y.scale.frac(zero) * plot.w;
        ctx.vline(x0, plot.y, plot.bottom(), AXIS, 0.75);
        if !x_style.hide_labels {
            let n = labels.len().max(1);
            let ch = plot.h / n as f32;
            let k = x_style
                .tick_label_skip
                .map(|s| (s as usize).clamp(1, n))
                .unwrap_or_else(|| ((x_lh / ch.max(1e-3)).ceil() as usize).clamp(1, n));
            for (j, t) in labels.iter().enumerate().step_by(k) {
                let t = ctx.fit(t, x_ls, lw - 6.0);
                ctx.text(plot.x - 4.0, plot.bottom() - (j as f32 + 0.5) * ch, &t, x_ls, TEXT, (HAlign::Right, VAlign::Middle));
            }
            // Outer levels: a group's name centred beside its categories, separators at the
            // boundaries running right to the axis.
            let mut x1 = plot.x - lw;
            for (level, w) in outer.iter().zip(&level_w) {
                let x0 = x1 - w;
                for (first, end) in level_groups(level, n) {
                    let (y0, y1) = (plot.bottom() - end as f32 * ch, plot.bottom() - first as f32 * ch);
                    if let Some(t) = level.get(first).filter(|t| !t.is_empty()) {
                        let t = ctx.fit(t, x_ls, w - 4.0);
                        ctx.text((x0 + x1) / 2.0, (y0 + y1) / 2.0, &t, x_ls, TEXT, (HAlign::Center, VAlign::Middle));
                    }
                    if first > 0 {
                        ctx.hline(x0, plot.x, y1, AXIS, 0.75);
                    }
                }
                ctx.hline(x0, plot.x, plot.y, AXIS, 0.75);
                x1 = x0;
            }
        }
        plot
    }
}

pub(super) fn value_range(it: impl Iterator<Item = f64>) -> Option<(f64, f64)> {
    it.fold(None, |acc, v| match acc {
        None => Some((v, v)),
        Some((a, b)) => Some((a.min(v), b.max(v))),
    })
}
