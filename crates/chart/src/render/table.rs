//! The chart data table uses the same primitives as the plot, including in print/PDF output.

use super::frame::{Bx, CatAxis, level_groups};
use super::legend::{Swatch, cat_label, draw_swatch};
use super::{AXIS, Chart, ChartData, ChartKind, Ctx, Fmt, HAlign, VAlign};

pub(super) struct Layout {
    top: f32,
    row_height: f32,
    headers: usize,
    stub: f32,
    columns: usize,
}

pub(super) fn category_axis<'a>(layout: &Option<Layout>, labels: &'a [String], outer: &'a [Vec<String>]) -> CatAxis<'a> {
    match layout {
        Some(t) => CatAxis::Table(labels, t.stub),
        None => CatAxis::Labels(labels, outer),
    }
}

/// Reserve at most half the available height. A table that cannot fit is explicitly labelled
/// instead of dropping rows or allocating a series × point-sized matrix.
pub(super) fn reserve(ctx: &mut Ctx, chart: &Chart, data: &ChartData, mut area: Bx, columns: usize) -> (Bx, Option<Layout>) {
    if chart.data_table.is_none() || !chart.supports_data_table() {
        return (area, None);
    }
    let st = ctx.styles.data_table.clone();
    let headers = data.category_levels.len() + 1;
    let rows = headers + data.series.len();
    let row_height = st.size * 1.4 + 4.0;
    let height = row_height * rows as f32;
    let key_width = if chart.data_table.as_ref().is_some_and(|t| t.show_keys) { 22.0 } else { 0.0 };
    let names = data.series.iter().take(32).map(|s| ctx.tw_styled(&s.name, &st)).fold(0.0f32, f32::max);
    let stub = (names + key_width + 10.0).clamp(24.0, (area.w * 0.3).max(24.0));
    if columns == 0 || columns > 128 || data.series.len() > 32 || height > area.h * 0.5 || (area.w * 0.6) / (columns as f32) < 18.0 {
        let message = ctx.fit_styled("Data table needs more space", &st, area.w);
        ctx.text_styled(area.cx(), area.bottom(), &message, &st, st.color, (HAlign::Center, VAlign::Bottom));
        area.h -= row_height;
        return (area, None);
    }
    area.h -= height;
    (area, Some(Layout { top: area.bottom(), row_height, headers, stub, columns }))
}

pub(super) fn draw(ctx: &mut Ctx, chart: &Chart, data: &ChartData, plot: Bx, layout: Option<&Layout>) {
    let Some(layout) = layout else { return };
    let Some(settings) = &chart.data_table else { return };
    let st = ctx.styles.data_table.clone();
    let x0 = plot.x - layout.stub;
    let top = layout.top;
    let rows = layout.headers + data.series.len();
    let bottom = top + layout.row_height * rows as f32;
    let cw = plot.w / layout.columns as f32;
    let val_align = st.align.unwrap_or(HAlign::Center);
    let cell_x = |col_left: f32, col_w: f32| match val_align {
        HAlign::Left => col_left + 3.0,
        HAlign::Center => col_left + col_w / 2.0,
        HAlign::Right => col_left + col_w - 3.0,
    };
    // Outermost category level first, then the individual categories.
    for (i, level) in data.category_levels.iter().rev().enumerate() {
        for (first, end) in level_groups(level, layout.columns) {
            let text = level.get(first).map(String::as_str).unwrap_or("");
            let w = (end - first) as f32 * cw;
            let text = ctx.fit_styled(text, &st, w - 4.0);
            let x = cell_x(plot.x + first as f32 * cw, w);
            ctx.text_styled(x, top + (i as f32 + 0.5) * layout.row_height, &text, &st, st.color, (val_align, VAlign::Middle));
        }
    }
    let header_y = top + (layout.headers as f32 - 0.5) * layout.row_height;
    let n = data.categories.len().max(data.series.iter().map(|s| s.values.len()).max().unwrap_or(0));
    for j in 0..layout.columns {
        let text = if j < n { cat_label(data, j) } else { String::new() };
        let text = ctx.fit_styled(&text, &st, cw - 4.0);
        ctx.text_styled(cell_x(plot.x + j as f32 * cw, cw), header_y, &text, &st, st.color, (val_align, VAlign::Middle));
    }
    for (i, series) in data.series.iter().enumerate() {
        let y = top + (layout.headers as f32 + i as f32 + 0.5) * layout.row_height;
        let name_x = if settings.show_keys { x0 + 25.0 } else { x0 + 4.0 };
        if settings.show_keys {
            let swatch = match series.kind {
                ChartKind::Line | ChartKind::LineStacked | ChartKind::LineStacked100 => Swatch::Line,
                ChartKind::LineMarkers | ChartKind::LineStacked100Markers => Swatch::LineMarker,
                _ => Swatch::Box,
            };
            let outline = if !series.no_line { series.line.map(|(c, _)| c) } else { None };
            draw_swatch(ctx, swatch, x0 + 4.0, y, 7.0, series.color, outline);
        }
        let name = ctx.fit_styled(&series.name, &st, plot.x - name_x - 4.0);
        ctx.text_styled(name_x, y, &name, &st, st.color, (HAlign::Left, VAlign::Middle));
        let fmt = Fmt::new(&series.number_format);
        for j in 0..layout.columns {
            let value = series.values.get(j).copied().flatten().map(|v| fmt.format(v, None)).unwrap_or_default();
            let text = ctx.fit_styled(&value, &st, cw - 4.0);
            ctx.text_styled(cell_x(plot.x + j as f32 * cw, cw), y, &text, &st, st.color, (val_align, VAlign::Middle));
        }
    }
    if settings.horizontal_border {
        for row in 1..rows {
            ctx.hline(x0, plot.right(), top + row as f32 * layout.row_height, AXIS, 0.75);
        }
    }
    if settings.vertical_border {
        ctx.vline(plot.x, top, bottom, AXIS, 0.75);
        // The outer headers span groups; category dividers begin at the innermost header.
        for j in 1..layout.columns {
            ctx.vline(plot.x + j as f32 * cw, top + (layout.headers - 1) as f32 * layout.row_height, bottom, AXIS, 0.75);
        }
    }
    if settings.outline {
        ctx.hline(x0, plot.right(), top, AXIS, 0.75);
        ctx.hline(x0, plot.right(), bottom, AXIS, 0.75);
        ctx.vline(x0, top, bottom, AXIS, 0.75);
        ctx.vline(plot.right(), top, bottom, AXIS, 0.75);
    }
    ctx.push_region(gridcraft_model::ChartElement::DataTable, x0, top, plot.right() - x0, bottom - top);
}
