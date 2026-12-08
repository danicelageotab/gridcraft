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
            "dataLabels" => {
                c.data_labels = on;
                if !on {
                    for ser in &mut c.series {
                        ser.data_labels = None;
                    }
                }
            }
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
        c.data_labels = labels;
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
    with_chart(s, p, |c| {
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

fn apply_text_style_params(st: &mut gridcraft_model::ChartTextStyle, p: &Json, color_is_text: bool) -> Result<()> {
    if bool_param(p, "reset").unwrap_or(false) {
        *st = gridcraft_model::ChartTextStyle::default();
    }
    if let Some(v) = p.get("font") {
        st.font = if v.is_null() {
            None
        } else {
            let s = v.as_str().ok_or_else(|| bad("font", "expected font name string or null"))?.trim();
            (!s.is_empty()).then(|| s.to_string())
        };
    }
    if let Some(v) = p.get("fontSize") {
        st.size = if v.is_null() {
            None
        } else {
            let sz = v.as_f64().ok_or_else(|| bad("fontSize", "expected number or null"))? as f32;
            if !sz.is_finite() || sz <= 0.0 { None } else { Some(sz.clamp(1.0, 200.0)) }
        };
    }
    if let Some(v) = p.get("bold") {
        st.bold = if v.is_null() { None } else { Some(v.as_bool().ok_or_else(|| bad("bold", "expected bool or null"))?) };
    }
    if let Some(v) = p.get("italic") {
        st.italic = if v.is_null() { None } else { Some(v.as_bool().ok_or_else(|| bad("italic", "expected bool or null"))?) };
    }
    if let Some(v) = p.get("underline") {
        st.underline = if v.is_null() { None } else { Some(v.as_bool().ok_or_else(|| bad("underline", "expected bool or null"))?) };
    }
    if let Some(v) = p.get("textColor") {
        st.color = parse_opt_color(v)?;
    } else if color_is_text && let Some(v) = p.get("color") {
        st.color = parse_opt_color(v)?;
    }
    if let Some(v) = p.get("align") {
        st.align = parse_opt_align(v)?;
    }
    if let Some(v) = p.get("valign") {
        st.valign = parse_opt_valign(v)?;
    }
    Ok(())
}

pub(super) fn format_series(s: &mut Session, p: &Json) -> Result<Json> {
    let el_name = str_param(p, "element");
    let series_opt = u32_param(p, "series").map(|v| v as usize);
    let has_text_params =
        ["font", "fontSize", "bold", "italic", "underline", "textColor", "align", "valign", "reset"].iter().any(|k| p.get(*k).is_some());
    // Legacy call: `{chart?, series?, color?}` with no `element` and no text params.
    if el_name.is_none() && !has_text_params {
        let idx = series_opt.unwrap_or(0);
        let color = str_param(p, "color").and_then(Color::from_hex);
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
    with_chart(s, p, |c| {
        if let gridcraft_model::ChartElement::Series(idx) = element {
            if let Some(v) = p.get("color") {
                let fill = parse_opt_color(v)?;
                if let Some(se) = c.series.get_mut(idx) {
                    se.color = fill;
                }
            }
            if has_text_params && let Some(st) = c.element_text_style_mut(element) {
                apply_text_style_params(st, p, false)?;
            }
            return Ok(());
        }
        if chart_wide_dlbls {
            apply_text_style_params(&mut c.element_styles.data_labels, p, true)?;
            return Ok(());
        }
        let label_align = c.element_has_label_align(element);
        let Some(st) = c.element_text_style_mut(element) else { return Ok(()) };
        apply_text_style_params(st, p, true)?;
        // A primary axis keeps its label size, and the bottom category axis its alignment, on
        // its `AxisStyle`, which the axis format controls and `c:txPr` / `c:lblAlgn` share.
        let size = p.get("fontSize").map(|_| st.size);
        let align = (label_align && p.get("align").is_some()).then_some(st.align);
        let reset = bool_param(p, "reset").unwrap_or(false);
        if let Some(ax) = c.element_axis_style_mut(element) {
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
}
