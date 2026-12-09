use super::{
    CellRef, Chart, Color, EngineError, Json, LegendPos, RangeRef, Result, Session, Trendline, TrendlineKind, bad, bool_param, cell_param_on, edit,
    f64_param, json, split_sheet, str_param, u32_param,
};

fn find_chart(s: &Session, p: &Json) -> Result<(usize, usize)> {
    let d = s.doc()?;
    let si = d.wb.active_sheet();
    let sh = d.wb.sheet(si).ok_or(EngineError::NoDocument)?;
    let idx = match u32_param(p, "chart") {
        Some(id) => sh.charts.iter().position(|c| c.id == id),
        None => sh.charts.len().checked_sub(1),
    };
    idx.map(|i| (si, i)).ok_or_else(|| bad("chart", "no chart on this sheet"))
}

fn with_chart(s: &mut Session, p: &Json, f: impl FnOnce(&mut Chart) -> Result<()>) -> Result<Json> {
    let (si, ci) = find_chart(s, p)?;
    edit(s, |cx| {
        let c = cx.sheet_mut(si)?.charts.get_mut(ci).ok_or_else(|| bad("chart", "no such chart"))?;
        f(c)?;
        Ok(json!({"chart": c.id}))
    })
}

pub(super) fn add_element(s: &mut Session, p: &Json) -> Result<Json> {
    let el = str_param(p, "element").unwrap_or("title").to_string();
    let on = bool_param(p, "on").unwrap_or(true);
    let pos = str_param(p, "position").map(str::to_string);
    let label_series = if el == "dataLabels" { parse_opt_series(p)? } else { None };
    with_chart(s, p, |c| {
        match el.as_str() {
            "title" => c.title = if on { c.title.clone().filter(|t| !t.is_empty()).or(Some("Chart Title".into())) } else { Some(String::new()) },
            "legend" => {
                c.legend = if !on {
                    LegendPos::None
                } else {
                    match pos.as_deref() {
                        Some("top") => LegendPos::Top,
                        Some("left") => LegendPos::Left,
                        Some("right") => LegendPos::Right,
                        _ => LegendPos::Bottom,
                    }
                }
            }
            "dataLabels" => apply_data_labels_toggle(c, label_series, on)?,
            "dataTable" => crate::cmd::insert::update_data_table(c, p, Some(on))?,
            "gridlines" => c.gridlines = on,
            "axisTitles" => {
                c.x_title = on.then(|| c.x_title.clone().unwrap_or_else(|| "Axis Title".into()));
                c.y_title = on.then(|| c.y_title.clone().unwrap_or_else(|| "Axis Title".into()));
            }
            "xAxisTitle" => c.x_title = on.then(|| c.x_title.clone().unwrap_or_else(|| "Axis Title".into())),
            "yAxisTitle" => c.y_title = on.then(|| c.y_title.clone().unwrap_or_else(|| "Axis Title".into())),
            "smooth" => {
                for s in &mut c.series {
                    s.smooth = on;
                }
            }
            "trendline" => {
                let only = u32_param(p, "series").map(|i| i as usize);
                if only.is_some_and(|i| i >= c.series.len()) {
                    return Err(bad("chart.addElement", "no such series"));
                }
                let targets: Vec<usize> = (0..c.series.len()).filter(|i| only.is_none_or(|o| o == *i)).collect();
                if !on {
                    for i in targets {
                        if let Some(se) = c.series.get_mut(i) {
                            se.trendlines.clear();
                        }
                    }
                    return Ok(());
                }
                let t = trendline_param(p)?;
                // Every series' kind in one pass: a combo series' kind looks back for its group's
                // first series, so asking per series is quadratic in a chart with many.
                let kinds = c.series_kinds();
                let eligible: Vec<usize> =
                    targets.into_iter().filter(|i| kinds.get(*i).is_some_and(|k| gridcraft_chart::supports_trendline(*k))).collect();
                if eligible.is_empty() {
                    return Err(bad("chart.addElement", "trendlines need a 2-D column, bar, line, area, scatter or bubble series"));
                }
                for i in eligible {
                    if let Some(se) = c.series.get_mut(i) {
                        se.trendlines.push(t.clone());
                    }
                }
            }
            other => return Err(bad("chart.addElement", format!("unknown element `{other}`"))),
        }
        Ok(())
    })
}

/// The trendline described by `chart.addElement`'s trendline parameters (Excel's Add Chart
/// Element ▸ Trendline choices, plus the Format Trendline options).
fn trendline_param(p: &Json) -> Result<Trendline> {
    let num = |k: &str| Trendline::clamp_forecast(f64_param(p, k).unwrap_or(0.0));
    let mut t = Trendline {
        forward: num("forward"),
        backward: num("backward"),
        display_equation: bool_param(p, "displayEquation").unwrap_or(false),
        display_r_squared: bool_param(p, "displayRSquared").unwrap_or(false),
        ..Trendline::default()
    };
    t.kind = match str_param(p, "type").unwrap_or("linear") {
        "linear" => TrendlineKind::Linear,
        // Excel's Linear Forecast: a linear trendline projected two periods ahead.
        "linearForecast" => {
            if t.forward == 0.0 {
                t.forward = 2.0;
            }
            TrendlineKind::Linear
        }
        "exponential" => TrendlineKind::Exponential,
        "logarithmic" => TrendlineKind::Logarithmic,
        "power" => TrendlineKind::Power,
        "polynomial" => TrendlineKind::Polynomial(u32_param(p, "order").unwrap_or(2).clamp(2, 6) as u8),
        "movingAverage" => TrendlineKind::MovingAverage(u32_param(p, "period").unwrap_or(2).clamp(2, 255)),
        other => return Err(bad("chart.addElement", format!("unknown trendline type `{other}`"))),
    };
    Ok(t)
}

pub(super) fn quick_layout(s: &mut Session, p: &Json) -> Result<Json> {
    let n = u32_param(p, "layout").unwrap_or(1);
    with_chart(s, p, |c| {
        let (legend, labels, grid, axes) = match n {
            2 => (LegendPos::Top, true, false, false),
            3 => (LegendPos::Bottom, false, true, false),
            4 => (LegendPos::Bottom, true, false, false),
            5 => (LegendPos::None, false, true, true),
            6 => (LegendPos::Right, false, true, true),
            _ => (LegendPos::Right, false, true, false),
        };
        c.legend = legend;
        crate::cmd::insert::set_chart_data_labels(c, labels);
        c.gridlines = grid;
        if axes {
            c.x_title.get_or_insert_with(|| "Axis Title".into());
            c.y_title.get_or_insert_with(|| "Axis Title".into());
        } else {
            c.x_title = None;
            c.y_title = None;
        }
        Ok(())
    })
}

pub(super) fn change_colors(s: &mut Session, p: &Json) -> Result<Json> {
    let explicit: Option<Vec<Color>> =
        p.get("colors").and_then(Json::as_array).map(|a| a.iter().filter_map(|c| c.as_str().and_then(Color::from_hex)).collect());
    let palette = str_param(p, "palette").unwrap_or("colorful").to_string();
    let has_explicit = explicit.as_ref().is_some_and(|cols| !cols.is_empty());
    let use_default_palette = !has_explicit && palette != "monochrome" && !palette.starts_with("accent");
    with_chart(s, p, |c| {
        // Styles 1 and 9 resolve automatic series and point colours to Excel's grayscale palettes,
        // so switching to the colorful palette must also leave those monochrome styles.
        if use_default_palette && matches!(c.style, 1 | 9) {
            c.style = 2;
        }
        for (i, se) in c.series.iter_mut().enumerate() {
            se.color = match &explicit {
                Some(cols) if !cols.is_empty() => cols.get(i % cols.len()).copied(),
                _ => match palette.as_str() {
                    "monochrome" => Some(Color::Theme(4, (-400 + (i as i16 * 200)).clamp(-800, 800))),
                    p if p.starts_with("accent") => {
                        let k: u8 = p.trim_start_matches("accent").parse().unwrap_or(1);
                        Some(Color::Theme(3 + k.clamp(1, 6), (-500 + i as i16 * 250).clamp(-800, 800)))
                    }
                    _ => None,
                },
            };
        }
        Ok(())
    })
}

pub(super) fn select_data(s: &mut Session, p: &Json) -> Result<Json> {
    let d = s.doc()?;
    // A new data range rebuilds the series, as in Excel's Select Data › Chart data range.
    let rebuilt = match str_param(p, "range") {
        Some(range) => {
            let range = range.trim_start_matches('=');
            let (sheet_name, body) = split_sheet(range);
            let src_si = match sheet_name {
                Some(n) => d.wb.sheet_index(&n).ok_or_else(|| bad("chart.selectData", "no such sheet"))?,
                None => d.wb.active_sheet(),
            };
            let r = RangeRef::parse(body).ok_or_else(|| bad("chart.selectData", "not a range"))?;
            if r.count() > 1_000_000 {
                return Err(bad("chart.selectData", "range too large for a chart"));
            }
            let src = d.wb.sheet(src_si).ok_or(EngineError::NoDocument)?;
            let by_rows = bool_param(p, "byRows").unwrap_or(r.width() > r.height() + 1);
            let series = crate::cmd::insert::series_from_range(src, r, by_rows);
            Some((series, format!("{}!{}", gridcraft_formula::quote_sheet(&src.name), r.a1()), by_rows))
        }
        None => None,
    };
    // Horizontal (Category) Axis Labels › Edit: one labels range for every series ("" clears).
    let categories = match str_param(p, "categories") {
        None => None,
        Some(t) if t.trim().trim_start_matches('=').is_empty() => Some(None),
        Some(t) => {
            let t = t.trim().trim_start_matches('=');
            let (sheet_name, body) = split_sheet(t);
            let si = match sheet_name {
                Some(n) => d.wb.sheet_index(&n).ok_or_else(|| bad("chart.selectData", "no such sheet"))?,
                None => d.wb.active_sheet(),
            };
            let r = RangeRef::parse(body).ok_or_else(|| bad("chart.selectData", "`categories` is not a range"))?;
            let name = d.wb.sheet(si).map(|sh| sh.name.clone()).ok_or(EngineError::NoDocument)?;
            let abs = |c: CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row + 1);
            Some(Some(format!("{}!{}:{}", gridcraft_formula::quote_sheet(&name), abs(r.start), abs(r.end))))
        }
    };
    let mut remove: Vec<usize> = p
        .get("removeSeries")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_u64).filter_map(|i| usize::try_from(i).ok()).collect())
        .unwrap_or_default();
    remove.sort_unstable();
    remove.dedup();
    if rebuilt.is_none() && categories.is_none() && remove.is_empty() {
        return Err(bad("chart.selectData", "missing `range`, `categories` or `removeSeries`"));
    }
    with_chart(s, p, move |c| {
        if let Some((series, source, by_rows)) = rebuilt {
            c.series = series;
            crate::cmd::insert::scatter_x_from_first(c.kind, &mut c.series);
            c.source = Some(source);
            c.by_rows = by_rows;
        }
        for i in remove.iter().rev() {
            if *i < c.series.len() && c.series.len() > 1 {
                c.series.remove(*i);
            }
        }
        if let Some(cats) = categories {
            for se in &mut c.series {
                se.categories = cats.clone();
            }
        }
        Ok(())
    })
}

/// Points the chart's series at another block of cells on their sheet, keeping each series'
/// formatting, as dragging a corner of the selected chart's values outline does (#4389).
pub(super) fn set_values_range(s: &mut Session, p: &Json) -> Result<Json> {
    use crate::chart_data::{ValuesError, chart_data, with_values};
    let text = str_param(p, "range").ok_or_else(|| bad("chart.setValuesRange", "missing `range`"))?;
    let (si, ci) = find_chart(s, p)?;
    let d = s.doc()?;
    let chart = d.wb.sheet(si).and_then(|sh| sh.charts.get(ci)).ok_or_else(|| bad("chart", "no such chart"))?;
    let Some(data) = chart_data(&d.wb, si, chart) else {
        return Err(bad("chart.setValuesRange", "the chart's series are not one block of cells"));
    };
    let (sheet_name, body) = split_sheet(text.trim().trim_start_matches('='));
    if let Some(n) = sheet_name
        && d.wb.sheet_index(&n) != Some(data.sheet)
    {
        return Err(bad("chart.setValuesRange", "the range must be on the sheet the chart's data is on"));
    }
    let to = RangeRef::parse(body).ok_or_else(|| bad("chart.setValuesRange", "not a range"))?;
    let new = with_values(&d.wb, si, chart, to).map_err(|e| match e {
        ValuesError::NotABlock => bad("chart.setValuesRange", "the chart's series are not one block of cells"),
        ValuesError::TooLarge => bad("chart.setValuesRange", "range too large for a chart"),
    })?;
    let values = format!("{}!{}", gridcraft_formula::quote_sheet(d.wb.sheet(data.sheet).map_or("", |sh| sh.name.as_str())), to.a1());
    with_chart(s, p, move |c| {
        c.series = new.series;
        c.source = new.source;
        c.by_rows = new.by_rows;
        Ok(())
    })
    .map(|r| json!({"chart": r["chart"], "values": values}))
}

pub(super) fn move_chart(s: &mut Session, p: &Json) -> Result<Json> {
    let (si, ci) = find_chart(s, p)?;
    let target = match p.get("sheet").and_then(Json::as_str) {
        Some(n) => Some(s.doc()?.wb.sheet_index(n).ok_or_else(|| bad("chart.move", "no such sheet"))?),
        None => None,
    };
    let at = cell_param_on(s, p, "at", target.unwrap_or(si))?;
    edit(s, |cx| {
        let sh = cx.sheet_mut(si)?;
        let mut chart = sh.charts.remove(ci);
        let dest = target.unwrap_or(si);
        // The chart now stacks above the others. On another sheet its source placement and
        // nonvisual name no longer apply, so the source sheet forgets them.
        let r = gridcraft_model::DrawingRef::Chart(chart.id);
        sh.drawing_order.remove(&r);
        if dest != si {
            sh.invalidate_drawing_file(r);
            sh.drawing_names.remove(&r);
        }
        if let Some(a) = at {
            chart.anchor.cell = a;
        }
        cx.sheet_mut(dest)?.charts.push(chart);
        Ok(Json::Null)
    })
}

fn parse_opt_color(v: &Json) -> Result<Option<Color>> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or_else(|| bad("color", "expected hex colour string or null"))?.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    Color::from_hex(s).map(Some).ok_or_else(|| bad("color", format!("invalid hex colour: {s}")))
}

fn parse_opt_align(v: &Json) -> Result<Option<gridcraft_model::ShapeTextAlign>> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or_else(|| bad("align", "expected left|center|right or null"))?.trim();
    match s.to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(None),
        "left" | "l" => Ok(Some(gridcraft_model::ShapeTextAlign::Left)),
        "center" | "ctr" => Ok(Some(gridcraft_model::ShapeTextAlign::Center)),
        "right" | "r" => Ok(Some(gridcraft_model::ShapeTextAlign::Right)),
        _ => Err(bad("align", format!("unknown horizontal alignment: {s}"))),
    }
}

fn parse_opt_valign(v: &Json) -> Result<Option<gridcraft_model::ShapeTextAnchor>> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or_else(|| bad("valign", "expected top|middle|bottom or null"))?.trim();
    match s.to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(None),
        "top" | "t" => Ok(Some(gridcraft_model::ShapeTextAnchor::Top)),
        "middle" | "center" | "ctr" => Ok(Some(gridcraft_model::ShapeTextAnchor::Middle)),
        "bottom" | "b" => Ok(Some(gridcraft_model::ShapeTextAnchor::Bottom)),
        _ => Err(bad("valign", format!("unknown vertical alignment: {s}"))),
    }
}

fn parse_opt_series(p: &Json) -> Result<Option<usize>> {
    let Some(v) = p.get("series") else { return Ok(None) };
    if v.is_null() {
        return Ok(None);
    }
    let n = v.as_u64().ok_or_else(|| bad("series", "expected non-negative integer series index"))?;
    usize::try_from(n).map(Some).map_err(|_| bad("series", "series index out of range"))
}

fn apply_data_labels_toggle(c: &mut Chart, series: Option<usize>, on: bool) -> Result<()> {
    let Some(si) = series else {
        crate::cmd::insert::set_chart_data_labels(c, on);
        return Ok(());
    };
    let Some(ser) = c.series.get_mut(si) else {
        return Err(bad("chart.addElement", "no such series"));
    };
    if on {
        ser.data_labels = if c.data_labels { None } else { Some(gridcraft_model::DataLabels { show_val: true, ..Default::default() }) };
    } else if c.data_labels {
        ser.data_labels = Some(gridcraft_model::DataLabels { delete: true, ..Default::default() });
        if c.series.iter().all(|s| s.data_labels.as_ref().is_some_and(|d| !d.shows_any())) {
            c.data_labels = false;
            for s in &mut c.series {
                if s.data_labels.as_ref().is_some_and(|d| d.delete) {
                    s.data_labels = None;
                }
            }
        }
    } else {
        ser.data_labels = None;
    }
    Ok(())
}

#[derive(Default)]
struct TextStylePatch {
    reset: bool,
    font: Option<Option<String>>,
    size: Option<Option<f32>>,
    bold: Option<Option<bool>>,
    italic: Option<Option<bool>>,
    underline: Option<Option<bool>>,
    color: Option<Option<Color>>,
    align: Option<Option<gridcraft_model::ShapeTextAlign>>,
    valign: Option<Option<gridcraft_model::ShapeTextAnchor>>,
}

impl TextStylePatch {
    fn parse(p: &Json, color_is_text: bool) -> Result<Self> {
        let reset = match p.get("reset") {
            None => false,
            Some(v) => v.as_bool().ok_or_else(|| bad("reset", "expected bool"))?,
        };
        let font = match p.get("font") {
            None => None,
            Some(v) if v.is_null() => Some(None),
            Some(v) => {
                let s = v.as_str().ok_or_else(|| bad("font", "expected font name string or null"))?.trim();
                Some((!s.is_empty()).then(|| s.to_string()))
            }
        };
        let size = match p.get("fontSize") {
            None => None,
            Some(v) if v.is_null() => Some(None),
            Some(v) => {
                let sz = v.as_f64().ok_or_else(|| bad("fontSize", "expected positive number or null"))?;
                if !sz.is_finite() || sz <= 0.0 || !(sz as f32).is_finite() {
                    return Err(bad("fontSize", "font size must be a finite positive number"));
                }
                Some(Some((sz as f32).clamp(1.0, 200.0)))
            }
        };
        let parse_opt_bool = |key: &str| -> Result<Option<Option<bool>>> {
            match p.get(key) {
                None => Ok(None),
                Some(v) if v.is_null() => Ok(Some(None)),
                Some(v) => Ok(Some(Some(v.as_bool().ok_or_else(|| bad(key, "expected bool or null"))?))),
            }
        };
        let bold = parse_opt_bool("bold")?;
        let italic = parse_opt_bool("italic")?;
        let underline = parse_opt_bool("underline")?;
        let color = if let Some(v) = p.get("textColor") {
            Some(parse_opt_color(v)?)
        } else if color_is_text && let Some(v) = p.get("color") {
            Some(parse_opt_color(v)?)
        } else {
            None
        };
        let align = p.get("align").map(parse_opt_align).transpose()?;
        let valign = p.get("valign").map(parse_opt_valign).transpose()?;
        Ok(Self { reset, font, size, bold, italic, underline, color, align, valign })
    }

    fn apply(self, st: &mut gridcraft_model::ChartTextStyle) {
        if self.reset {
            *st = gridcraft_model::ChartTextStyle::default();
        }
        if let Some(v) = self.font {
            st.font = v;
        }
        if let Some(v) = self.size {
            st.size = v;
        }
        if let Some(v) = self.bold {
            st.bold = v;
        }
        if let Some(v) = self.italic {
            st.italic = v;
        }
        if let Some(v) = self.underline {
            st.underline = v;
        }
        if let Some(v) = self.color {
            st.color = v;
        }
        if let Some(v) = self.align {
            st.align = v;
        }
        if let Some(v) = self.valign {
            st.valign = v;
        }
    }
}

fn sync_axis_style(
    c: &mut Chart,
    element: gridcraft_model::ChartElement,
    label_align: bool,
    reset: bool,
    size: Option<Option<f32>>,
    align: Option<Option<gridcraft_model::ShapeTextAlign>>,
) {
    let Some(ax) = c.element_axis_style_mut(element) else { return };
    if reset {
        ax.font_size = None;
        if label_align {
            ax.align = None;
        }
    }
    if let Some(sz) = size {
        ax.font_size = sz.and_then(gridcraft_model::AxisStyle::clamp_font_size);
    }
    if let Some(al) = align {
        ax.align = al.map(gridcraft_model::AxisLabelAlign::from_text_align);
    }
    if let Some(st) = c.element_text_style_mut(element) {
        st.size = None;
        if label_align {
            st.align = None;
        }
    }
}

pub(super) fn format_series(s: &mut Session, p: &Json) -> Result<Json> {
    let el_name = match p.get("element") {
        None => None,
        Some(v) if v.is_null() => None,
        Some(v) => Some(v.as_str().ok_or_else(|| bad("element", "expected chart element name string"))?),
    };
    let series_opt = parse_opt_series(p)?;
    let has_text_params =
        ["font", "fontSize", "bold", "italic", "underline", "textColor", "align", "valign", "reset"].iter().any(|k| p.get(*k).is_some());
    let (si, ci) = find_chart(s, p)?;
    let series_len = s.doc()?.wb.sheet(si).and_then(|sh| sh.charts.get(ci)).ok_or_else(|| bad("chart", "no such chart"))?.series.len();
    // Legacy call: `{chart?, series?, color?}` with no `element` and no text params.
    if el_name.is_none() && !has_text_params {
        let idx = series_opt.unwrap_or(0);
        if idx >= series_len {
            return Err(bad("series", format!("series index {idx} out of range")));
        }
        let color = match p.get("color") {
            Some(v) => parse_opt_color(v)?,
            None => None,
        };
        return with_chart(s, p, |c| {
            if let Some(se) = c.series.get_mut(idx) {
                se.color = color;
            }
            Ok(())
        });
    }
    // Element-targeted formatting (chart area, title, legend, axes, data labels, series, data table).
    let chart_wide_dlbls = el_name.is_some_and(|e| matches!(e, "dataLabels" | "data_labels")) && series_opt.is_none();
    let element = match el_name {
        Some(name) => {
            gridcraft_model::ChartElement::parse(name, series_opt).ok_or_else(|| bad("element", format!("unknown chart element: {name}")))?
        }
        None => match series_opt {
            Some(i) => gridcraft_model::ChartElement::Series(i),
            None => gridcraft_model::ChartElement::ChartArea,
        },
    };
    let checked_series = match element {
        gridcraft_model::ChartElement::Series(idx) => Some(idx),
        gridcraft_model::ChartElement::DataLabels(idx) if !chart_wide_dlbls => Some(idx),
        _ => series_opt,
    };
    if let Some(idx) = checked_series
        && idx >= series_len
    {
        return Err(bad("series", format!("series index {idx} out of range")));
    }
    let is_series = matches!(element, gridcraft_model::ChartElement::Series(_));
    let series_fill = if is_series { p.get("color").map(parse_opt_color).transpose()? } else { None };
    let patch = if !is_series || has_text_params { Some(TextStylePatch::parse(p, !is_series)?) } else { None };
    with_chart(s, p, |c| {
        if let gridcraft_model::ChartElement::Series(idx) = element {
            if let Some(fill) = series_fill
                && let Some(se) = c.series.get_mut(idx)
            {
                se.color = fill;
            }
            if let Some(patch) = patch
                && let Some(st) = c.element_text_style_mut(element)
            {
                patch.apply(st);
            }
            return Ok(());
        }
        let Some(patch) = patch else { return Ok(()) };
        if chart_wide_dlbls {
            patch.apply(&mut c.element_styles.data_labels);
            return Ok(());
        }
        let label_align = c.element_has_label_align(element);
        let size_set = patch.size;
        let align_set = label_align.then_some(patch.align).flatten();
        let reset = patch.reset;
        let Some(st) = c.element_text_style_mut(element) else { return Ok(()) };
        patch.apply(st);
        // A primary axis keeps its label size, and the bottom category axis its alignment, on
        // its `AxisStyle`, which the axis format controls and `c:txPr` / `c:lblAlgn` share.
        sync_axis_style(c, element, label_align, reset, size_set, align_set);
        Ok(())
    })
}

#[cfg(test)]
mod format_selection_tests {
    use crate::Session;
    use gridcraft_model::{Color, ShapeTextAlign, ShapeTextAnchor};
    use serde_json::json;

    #[test]
    fn format_selection_updates_and_resets_chart_element_text_styles_with_undo() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Q", "Sales"], ["Q1", 10], ["Q2", 20]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1:B3"})).unwrap();
        let id = s.execute("insert.chart", json!({"type": "column"})).unwrap()["chart"].as_u64().unwrap() as u32;

        s.execute(
            "chart.formatSelection",
            json!({
                "chart": id,
                "element": "title",
                "font": "Georgia",
                "fontSize": 20,
                "bold": true,
                "italic": true,
                "underline": true,
                "textColor": "#CC2233",
                "align": "left",
                "valign": "bottom"
            }),
        )
        .unwrap();

        let st = &s.doc().unwrap().wb.active().unwrap().charts[0].element_styles.title;
        assert_eq!(st.font.as_deref(), Some("Georgia"));
        assert_eq!(st.size, Some(20.0));
        assert_eq!(st.bold, Some(true));
        assert_eq!(st.italic, Some(true));
        assert_eq!(st.underline, Some(true));
        assert_eq!(st.color, Some(Color::Rgb(0xCC2233)));
        assert_eq!(st.align, Some(ShapeTextAlign::Left));
        assert_eq!(st.valign, Some(ShapeTextAnchor::Bottom));

        // Reset clears overrides back to default and undo restores them.
        s.execute("chart.formatSelection", json!({"chart": id, "element": "title", "reset": true})).unwrap();
        assert!(s.doc().unwrap().wb.active().unwrap().charts[0].element_styles.title.is_default());
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.doc().unwrap().wb.active().unwrap().charts[0].element_styles.title.font.as_deref(), Some("Georgia"));
    }

    #[test]
    fn add_element_can_individually_remove_axis_titles() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Q", "Sales"], ["Q1", 10], ["Q2", 20]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1:B3"})).unwrap();
        let id = s.execute("insert.chart", json!({"type": "column"})).unwrap()["chart"].as_u64().unwrap() as u32;
        s.execute("chart.set", json!({"chart": id, "xTitle": "Quarter", "yTitle": "Revenue"})).unwrap();
        s.execute("chart.addElement", json!({"chart": id, "element": "xAxisTitle", "on": false})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert_eq!(ch.x_title, None);
        assert_eq!(ch.y_title.as_deref(), Some("Revenue"));
    }

    /// An axis element's size and (bottom category axis) alignment edit the same `AxisStyle`
    /// values the axis controls of `chart.set` edit, so the two never disagree.
    #[test]
    fn axis_element_size_and_alignment_share_the_axis_style() {
        use gridcraft_model::{AxisLabelAlign, ChartElement};
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Q", "Sales"], ["Q1", 10], ["Q2", 20]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1:B3"})).unwrap();
        let id = s.execute("insert.chart", json!({"type": "column"})).unwrap()["chart"].as_u64().unwrap() as u32;
        s.execute("chart.formatSelection", json!({"chart": id, "element": "xAxis", "fontSize": 14, "align": "left", "bold": true})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert_eq!(ch.x_axis.font_size, Some(14.0));
        assert_eq!(ch.x_axis.align, Some(AxisLabelAlign::Left));
        assert_eq!((ch.element_styles.x_axis.size, ch.element_styles.x_axis.align, ch.element_styles.x_axis.bold), (None, None, Some(true)));
        s.execute("chart.set", json!({"chart": id, "xAxisFontSize": 10})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert_eq!(ch.effective_text_style(ChartElement::XAxis).size, Some(10.0));

        // On a horizontal bar chart the vertical axis element is the category axis.
        s.execute("chart.set", json!({"chart": id, "type": "bar"})).unwrap();
        s.execute("chart.formatSelection", json!({"chart": id, "element": "yAxis", "fontSize": 20})).unwrap();
        s.execute("chart.formatSelection", json!({"chart": id, "element": "xAxis", "fontSize": 8})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert_eq!((ch.x_axis.font_size, ch.y_axis.font_size), (Some(20.0), Some(8.0)));

        s.execute("chart.formatSelection", json!({"chart": id, "element": "yAxis", "reset": true})).unwrap();
        assert_eq!(s.doc().unwrap().wb.active().unwrap().charts[0].x_axis.font_size, None);
    }

    #[test]
    fn format_selection_rejects_invalid_params_atomically() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Q", "North", "South"], ["Q1", 10, 20], ["Q2", 30, 40]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1:C3"})).unwrap();
        let id = s.execute("insert.chart", json!({"type": "column"})).unwrap()["chart"].as_u64().unwrap() as u32;
        s.execute("chart.formatSelection", json!({"chart": id, "element": "title", "fontSize": 16, "bold": false})).unwrap();
        s.execute("chart.formatSelection", json!({"chart": id, "series": 0, "color": "#112233"})).unwrap();

        // Non-positive or invalid fontSize must fail without resetting existing size.
        for bad_sz in [json!(0), json!(-4), json!(0.0), json!("12")] {
            assert!(s.execute("chart.formatSelection", json!({"chart": id, "element": "title", "fontSize": bad_sz})).is_err());
        }
        assert_eq!(s.doc().unwrap().wb.active().unwrap().charts[0].element_styles.title.size, Some(16.0));

        // Negative, non-integer, and OOB series indices must fail in both legacy and element modes.
        for bad_series in [json!(-1), json!(1.5), json!(2), json!("0")] {
            assert!(s.execute("chart.formatSelection", json!({"chart": id, "series": bad_series, "color": "#FF0000"})).is_err());
            assert!(s.execute("chart.formatSelection", json!({"chart": id, "element": "series", "series": bad_series, "bold": true})).is_err());
        }

        // Malformed inline element indices must be rejected instead of falling back to series 0.
        for bad_el in ["series:abc", "series:-1", "dataLabels:bad", "title:0", "series:99", "dataLabels:99"] {
            assert!(s.execute("chart.formatSelection", json!({"chart": id, "element": bad_el, "bold": true})).is_err(), "{bad_el} must fail");
        }

        // Invalid hex colour in legacy branch must fail without clearing the existing series fill.
        assert!(s.execute("chart.formatSelection", json!({"chart": id, "series": 0, "color": "not-a-hex"})).is_err());
        assert_eq!(s.doc().unwrap().wb.active().unwrap().charts[0].series[0].color, Some(Color::Rgb(0x112233)));

        // Atomicity: valid bold + invalid valign must leave bold untouched.
        assert!(s.execute("chart.formatSelection", json!({"chart": id, "element": "title", "bold": true, "valign": "diagonal"})).is_err());
        assert_eq!(s.doc().unwrap().wb.active().unwrap().charts[0].element_styles.title.bold, Some(false));
    }

    #[test]
    fn add_element_removes_single_series_data_labels_without_wiping_siblings() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Q", "North", "South"], ["Q1", 10, 20], ["Q2", 30, 40]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1:C3"})).unwrap();
        let id = s.execute("insert.chart", json!({"type": "column"})).unwrap()["chart"].as_u64().unwrap() as u32;
        s.execute("chart.set", json!({"chart": id, "dataLabels": true})).unwrap();

        // Deleting series 0's data labels keeps chart-wide flag on and leaves series 1 visible.
        s.execute("chart.addElement", json!({"chart": id, "element": "dataLabels", "series": 0, "on": false})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert!(ch.data_labels);
        assert!(ch.series[0].data_labels.as_ref().is_some_and(|d| d.delete && !d.shows_any()));
        assert!(ch.series[1].data_labels.is_none());

        // Deleting the last remaining series clears the chart-wide flag cleanly.
        s.execute("chart.addElement", json!({"chart": id, "element": "dataLabels", "series": 1, "on": false})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert!(!ch.data_labels);
        assert!(ch.series.iter().all(|ser| ser.data_labels.is_none()));
    }

    #[test]
    fn chart_set_data_labels_restores_deleted_series_and_clears_overrides() {
        use gridcraft_model::{DataLabelPos, DataLabels};
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Q", "North", "South"], ["Q1", 10, 20], ["Q2", 30, 40]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1:C3"})).unwrap();
        let id = s.execute("insert.chart", json!({"type": "column"})).unwrap()["chart"].as_u64().unwrap() as u32;
        s.execute("chart.set", json!({"chart": id, "dataLabels": true})).unwrap();
        s.execute("chart.addElement", json!({"chart": id, "element": "dataLabels", "series": 0, "on": false})).unwrap();
        // Give series 1 an explicit non-delete override to confirm `dataLabels: true` keeps it.
        {
            let d = s.doc_mut().unwrap();
            let si = d.wb.active_sheet();
            std::sync::Arc::make_mut(&mut d.wb).sheet_mut(si).unwrap().charts[0].series[1].data_labels =
                Some(DataLabels { show_val: true, pos: DataLabelPos::InsideEnd, ..Default::default() });
        }
        // `chart.set {"dataLabels": true}` clears series 0's `delete: true` override so labels
        // return while preserving series 1's explicit non-delete formatting override.
        s.execute("chart.set", json!({"chart": id, "dataLabels": true})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert!(ch.data_labels);
        assert!(ch.series[0].data_labels.is_none());
        assert_eq!(ch.series[1].data_labels.as_ref().map(|d| d.pos), Some(DataLabelPos::InsideEnd));

        // `chart.set {"dataLabels": false}` turns labels off and clears all per-series overrides.
        s.execute("chart.addElement", json!({"chart": id, "element": "dataLabels", "series": 0, "on": false})).unwrap();
        s.execute("chart.set", json!({"chart": id, "dataLabels": false})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert!(!ch.data_labels);
        assert!(ch.series.iter().all(|ser| ser.data_labels.is_none()));

        // `chart.quickLayout` shares the same reconciliation when toggling labels on/off.
        s.execute("chart.set", json!({"chart": id, "dataLabels": true})).unwrap();
        s.execute("chart.addElement", json!({"chart": id, "element": "dataLabels", "series": 0, "on": false})).unwrap();
        s.execute("chart.quickLayout", json!({"chart": id, "layout": 2})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert!(ch.data_labels);
        assert!(ch.series[0].data_labels.is_none());
        s.execute("chart.quickLayout", json!({"chart": id, "layout": 1})).unwrap();
        let ch = &s.doc().unwrap().wb.active().unwrap().charts[0];
        assert!(!ch.data_labels);
        assert!(ch.series.iter().all(|ser| ser.data_labels.is_none()));
    }
}
