use super::fields::{AreaPlacement, add_to_area, in_axes};
use super::params::{
    base_field_param, base_item_name, base_item_param, date_group_caption, date_groups_param, func_name, func_param, group_name, layout_name,
    show_as_name, show_as_param, sort_name,
};
use super::{
    Arc, Cell, CellRef, Ctx, EngineError, Json, NumFmt, PivotDateGroup, PivotField, PivotTable, RangeRef, Result, Session, Sheet, StyleId, Workbook,
    bad, bool_param, cell_param, current_region, edit, find_pivot, json, other, pv, str_param, with,
};

// ---------------------------------------------------------------- insert

/// The default source: the table at the selection, else the selected block / current region.
pub fn default_source(s: &Session) -> Result<String> {
    let d = s.doc()?;
    let sh = d.wb.active().ok_or(EngineError::NoDocument)?;
    if let Some(t) = sh.table_at(d.selection.active) {
        return Ok(t.name.clone());
    }
    let sel = d.selection.current();
    let r = if sel.is_single() { current_region(sh, d.selection.active) } else { sel };
    if r.is_single() && sh.value(r.start).is_empty() {
        return Err(other("The reference isn't valid. Select a cell in a range with labeled columns, or pass `source`."));
    }
    Ok(pv::range_text(&sh.name, r))
}

pub(super) fn source_param(s: &Session, p: &Json) -> Result<String> {
    match str_param(p, "source").or_else(|| str_param(p, "range")) {
        Some(t) if !t.trim().is_empty() => {
            // Bare ranges and active-sheet-scoped defined names belong to the active sheet;
            // store them with the sheet name so a PivotTable on a new or different sheet still resolves them.
            let d = s.doc()?;
            let t = t.trim().trim_start_matches('=').trim();
            if !t.contains('!')
                && let Some(sh) = d.wb.active()
            {
                if let Some(r) = RangeRef::parse(t) {
                    return Ok(pv::range_text(&sh.name, r));
                }
                if d.wb.table(t).is_none() && d.wb.name_in_scope(t, Some(d.wb.active_sheet())).is_some() {
                    return Ok(format!("{}!{t}", pv::quote_sheet(&sh.name)));
                }
            }
            Ok(t.to_string())
        }
        _ => default_source(s),
    }
}

fn next_pivot_name(wb: &Workbook) -> String {
    (1..)
        .map(|n| format!("PivotTable{n}"))
        .find(|n| !wb.sheets.iter().any(|s| s.pivots.iter().any(|p| p.name.eq_ignore_ascii_case(n))))
        .unwrap_or_default()
}

fn next_pivot_id(wb: &Workbook) -> u32 {
    let m = wb.sheets.iter().flat_map(|s| s.pivots.iter().map(|p| p.id)).max().unwrap_or(0);
    wb.next_object_id().max(m.saturating_add(1))
}

fn field_list(v: Option<&Json>) -> Vec<Json> {
    match v {
        Some(Json::Array(a)) => a.iter().take(512).cloned().collect(),
        Some(Json::String(s)) => vec![Json::String(s.clone())],
        _ => vec![],
    }
}

pub(super) fn insert_pivot(s: &mut Session, p: &Json) -> Result<Json> {
    let source = source_param(s, p)?;
    let active = s.doc()?.wb.active_sheet();
    // Validate the source now (header names, size).
    let src = pv::read_source(&s.doc()?.wb, &source, active).map_err(other)?;
    let name = match str_param(p, "name") {
        Some(n) if !n.trim().is_empty() => {
            let n = n.trim().to_string();
            if s.doc()?.wb.sheets.iter().any(|sh| sh.pivots.iter().any(|x| x.name.eq_ignore_ascii_case(&n))) {
                return Err(other("A PivotTable with that name already exists."));
            }
            n
        }
        _ => next_pivot_name(&s.doc()?.wb),
    };
    let dest = str_param(p, "destination").or_else(|| str_param(p, "location")).unwrap_or("new").trim().to_string();
    // Existing sheet destination: (sheet index, anchor).
    let target: Option<(usize, CellRef)> = if dest.eq_ignore_ascii_case("new") || dest.is_empty() {
        None
    } else {
        let d = s.doc()?;
        let (sh, body) = super::split_sheet(&dest);
        let si = match sh {
            Some(n) => d.wb.sheet_index(&n).ok_or_else(|| bad("insert.pivotTable", format!("no sheet named `{n}`")))?,
            None => active,
        };
        let at = RangeRef::parse(body).map(|r| r.start).ok_or_else(|| bad("insert.pivotTable", format!("not a cell: `{dest}`")))?;
        Some((si, at))
    };
    // Decided on the resolved destination: `New`, ` new ` and an empty one all make a sheet.
    if target.is_none() && s.doc()?.wb.protected_structure {
        return Err(other("The workbook is protected and cannot be changed."));
    }
    let replace = bool_param(p, "replace").unwrap_or(false);
    let rows = field_list(p.get("rows"));
    let columns = field_list(p.get("columns"));
    let values = field_list(p.get("values"));
    let filters = field_list(p.get("filters"));
    edit(s, |cx| {
        let id = next_pivot_id(&cx.wb);
        let (si, anchor) = match target {
            Some(t) => t,
            None => (insert_sheet_before_active(cx), CellRef::new(2, 0)),
        };
        let binding = cx.wb.bind_pivot_source(&source, si);
        let mut pt = PivotTable { id, name: name.clone(), source: source.clone(), binding, anchor, ..Default::default() };
        let add = |pt: &mut PivotTable, list: &[Json], area: &str| -> Result<()> {
            for f in list {
                match f {
                    Json::String(n) => {
                        add_to_area(pt, &src, AreaPlacement { cmd: "insert.pivotTable", field: n, area, func: None, name: None, position: None })?
                    }
                    Json::Object(_) => {
                        let n = str_param(f, "field").ok_or_else(|| bad("insert.pivotTable", "a field object needs `field`"))?;
                        let func = match str_param(f, "func") {
                            Some(fname) => {
                                Some(func_param(Some(fname)).ok_or_else(|| bad("insert.pivotTable", format!("unknown function `{fname}`")))?)
                            }
                            None => None,
                        };
                        add_to_area(
                            pt,
                            &src,
                            AreaPlacement { cmd: "insert.pivotTable", field: n, area, func, name: str_param(f, "name"), position: None },
                        )?;
                        if matches!(area, "rows" | "columns")
                            && let Some(raw_group) = f.get("group")
                            && !raw_group.is_null()
                        {
                            let levels = date_groups_param(raw_group).ok_or_else(|| {
                                bad("insert.pivotTable", "invalid `group` (expected years, quarters, months, days, none, or an array)")
                            })?;
                            if levels.iter().all(|g| *g != PivotDateGroup::None)
                                && src.col(n).and_then(|c| src.numeric.get(c).copied()).unwrap_or(false)
                            {
                                let extra_fields = levels.len().saturating_sub(1);
                                if pt.rows.len() + pt.columns.len() + extra_fields > pv::MAX_AXIS_FIELDS {
                                    return Err(other(format!("A PivotTable can have at most {} row and column fields.", pv::MAX_AXIS_FIELDS)));
                                }
                                let axis = if area == "rows" { &mut pt.rows } else { &mut pt.columns };
                                if let Some(pos) = axis.iter().position(|x| x.source_col.eq_ignore_ascii_case(n)) {
                                    let multi = levels.len() > 1;
                                    let total = levels.len();
                                    axis[pos].date_group = levels[0];
                                    if multi {
                                        axis[pos].caption = Some(date_group_caption(levels[0]).into());
                                        for (i, level) in levels.into_iter().enumerate().skip(1) {
                                            axis.insert(
                                                pos + i,
                                                PivotField {
                                                    source_col: axis[pos].source_col.clone(),
                                                    caption: if i + 1 < total { Some(date_group_caption(level).into()) } else { None },
                                                    date_group: level,
                                                    ..PivotField::default()
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if area == "values" {
                            let parsed_bf = match f.get("baseField") {
                                Some(bf) => Some(base_field_param("insert.pivotTable", pt, &src.headers, bf)?),
                                None => None,
                            };
                            if let Some(v) = pt.values.last_mut() {
                                if let Some(raw_sa) = str_param(f, "showAs") {
                                    v.show_as =
                                        show_as_param(raw_sa).ok_or_else(|| bad("insert.pivotTable", format!("unknown showAs `{raw_sa}`")))?;
                                }
                                if let Some(bf) = parsed_bf {
                                    v.base_field = bf;
                                }
                                if let Some(bi) = str_param(f, "baseItem").map(str::trim).filter(|s| !s.is_empty()) {
                                    v.base_item = Some(base_item_param(bi));
                                }
                                if !v.show_as.uses_base_field() {
                                    v.base_field = None;
                                }
                                if !v.show_as.uses_base_item() {
                                    v.base_item = None;
                                }
                            }
                        }
                    }
                    _ => return Err(bad("insert.pivotTable", "fields are names or {field, func?, name?}")),
                }
            }
            Ok(())
        };
        add(&mut pt, &rows, "rows")?;
        add(&mut pt, &columns, "columns")?;
        add(&mut pt, &values, "values")?;
        add(&mut pt, &filters, "filters")?;
        let sh = cx.sheet_mut(si)?;
        sh.pivots.push(pt);
        let pi = sh.pivots.len() - 1;
        let area = cx.refresh_pivot_report(si, pi, replace).map_err(other)?;
        let anchor = cx.wb.sheet(si).and_then(|s| s.pivots.get(pi)).map(|p| p.anchor).unwrap_or(anchor);
        cx.wb.set_active_sheet(si);
        *cx.sel = crate::Selection::at(anchor);
        let sheet_name = cx.wb.sheet(si).map(|s| s.name.clone()).unwrap_or_default();
        Ok(json!({
            "id": id,
            "name": name,
            "sheet": sheet_name,
            "anchor": anchor.a1(),
            "range": area.a1(),
            "source": source,
            "fields": src.headers,
        }))
    })
}

/// Inserts a new, empty sheet before the active one (Excel's place for a new PivotTable or a
/// Show Details sheet); returns its index.
pub(super) fn insert_sheet_before_active(cx: &mut Ctx) -> usize {
    let at = cx.wb.active_sheet().min(cx.wb.sheets.len());
    if cx.sheet_selections.len() < cx.wb.sheets.len() {
        cx.sheet_selections.resize(cx.wb.sheets.len(), crate::Selection::default());
    }
    if let Some(slot) = cx.sheet_selections.get_mut(cx.wb.active_sheet()) {
        *slot = cx.sel.clone();
    }
    let nm = cx.wb.next_sheet_name();
    cx.wb.sheets.insert(at, Arc::new(Sheet::new(nm)));
    cx.sheet_selections.insert(at, crate::Selection::default());
    for n in cx.wb.names.iter_mut() {
        if let Some(sc) = n.scope.as_mut()
            && *sc >= at
        {
            *sc += 1;
        }
    }
    at
}

/// Show Details (double-click a value cell): the source records behind it, as values with their
/// column's number format, under the source headers on a new sheet.
pub(super) fn show_details(s: &mut Session, p: &Json) -> Result<Json> {
    let d = s.doc()?;
    let at = cell_param(s, p, "cell")?.unwrap_or(d.selection.active);
    let active = d.wb.active_sheet();
    let sh = d.wb.active().ok_or(EngineError::NoDocument)?;
    let pt = sh
        .pivots
        .iter()
        .find(|pt| pt.last_range.is_some_and(|r| r.contains(at)))
        .ok_or_else(|| EngineError::Disabled("pivot.showDetails".into(), pv::NOT_A_VALUE_CELL.into()))?;
    let origin = pt.last_range.map(|r| r.start).unwrap_or_default();
    let found = pv::detail_records(&d.wb, pt, active, at.row.saturating_sub(origin.row), at.col.saturating_sub(origin.col));
    // With the option off, a report that is out of date or a source that cannot be read is
    // reported as the option; only a cell that is not a value cell keeps its own message.
    if !pt.enable_show_details && !matches!(found, Ok(None)) {
        return Err(other(SHOW_DETAILS_OFF));
    }
    let (src, records) = found.map_err(other)?.ok_or_else(|| EngineError::Disabled("pivot.showDetails".into(), pv::NOT_A_VALUE_CELL.into()))?;
    if d.wb.protected_structure {
        return Err(other("The workbook is protected and cannot be changed."));
    }
    let count = records.len();
    edit(s, |cx| {
        let si = insert_sheet_before_active(cx);
        let base = cx.wb.styles.get(StyleId::default()).clone();
        let fmts: Vec<StyleId> = src
            .formats
            .iter()
            .map(|f| {
                let mut st = base.clone();
                st.num_fmt = f.clone();
                cx.wb.styles.intern(st)
            })
            .collect();
        // Columns wide enough for their text, as the PivotTable report's are (dates would show
        // as ####); the first rows are enough to judge a column.
        let font = base.font.clone();
        let widths: Vec<f32> = src
            .headers
            .iter()
            .enumerate()
            .map(|(c, h)| {
                let fmt = src.formats.get(c).map(|fmt| fmt.display_code(cx.wb.region)).unwrap_or("General");
                let texts = records.iter().take(1_000).filter_map(|i| src.rows.get(*i).and_then(|r| r.get(c)));
                let widest = texts
                    .map(|v| crate::cmd::format::approx_text_width(&crate::display::format(v, fmt, &cx.wb).text, font.size, false))
                    .fold(crate::cmd::format::approx_text_width(h, font.size, false), f32::max);
                (widest + 14.0).min(320.0)
            })
            .collect();
        let sh = cx.sheet_mut(si)?;
        for (c, w) in widths.into_iter().enumerate() {
            if w > sh.col_width(c as u32) {
                sh.cols.entry(c as u32).or_default().size = Some(w);
            }
        }
        for (c, h) in src.headers.iter().enumerate() {
            sh.set_cell(
                CellRef::new(0, c as u32),
                Cell { value: gridcraft_core::Value::text(h.as_str()), formula: None, style: StyleId::default(), rich: Default::default(), py: None },
            );
        }
        for (r, i) in records.iter().enumerate() {
            let Some(rec) = src.rows.get(*i) else { continue };
            for (c, v) in rec.iter().enumerate() {
                let style = fmts.get(c).copied().unwrap_or_default();
                if v.is_empty() && style == StyleId::default() {
                    continue;
                }
                sh.set_cell(
                    CellRef::new(r as u32 + 1, c as u32),
                    Cell { value: v.clone(), formula: None, style, rich: Default::default(), py: None },
                );
            }
        }
        let name = sh.name.clone();
        cx.wb.set_active_sheet(si);
        *cx.sel = crate::Selection::at(CellRef::new(0, 0));
        cx.structural = true;
        Ok(json!({"sheet": name, "records": count}))
    })
}

/// The message Show Details gives while Enable show details is off.
const SHOW_DETAILS_OFF: &str = "Show Details is turned off for this PivotTable.";

/// PivotTable Options: Enable show details, For empty cells show, For error values show,
/// Autofit column widths on update, and Preserve cell formatting on update.
/// Without option params it returns the current settings.
pub(super) fn options(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.options";
    let (si, pi) = find_pivot(s, p)?;
    let check_bool = |key: &str| -> Result<Option<bool>> {
        let v = bool_param(p, key);
        if p.get(key).is_some_and(|x| !x.is_null()) && v.is_none() {
            return Err(bad(C, format!("`{key}` must be true or false")));
        }
        Ok(v)
    };
    let check_opt_str = |key: &str| -> Result<Option<Option<String>>> {
        match p.get(key) {
            None => Ok(None),
            Some(Json::Null) => Ok(Some(None)),
            Some(Json::String(v)) => Ok(Some(Some(v.clone()))),
            _ => Err(bad(C, format!("`{key}` must be a string or null"))),
        }
    };
    let enable = check_bool("enableShowDetails")?;
    let autofit = check_bool("autofitOnUpdate")?;
    let preserve = check_bool("preserveFormatting")?;
    let empty_cap = check_opt_str("forEmptyCellsShow")?.map(|opt| opt.filter(|v| !v.is_empty()));
    let show_error = check_bool("showErrorValues")?;
    let raw_error_cap = check_opt_str("forErrorValuesShow")?;
    let resolve_error_cap = |existing: &Option<String>| -> Option<Option<String>> {
        match (show_error, raw_error_cap.as_ref()) {
            (Some(false), _) => Some(None),
            (Some(true), Some(Some(s))) => Some(Some(s.clone())),
            (Some(true), Some(None)) => Some(Some(String::new())),
            (Some(true), None) => Some(Some(existing.clone().unwrap_or_default())),
            (None, Some(None)) => Some(None),
            (None, Some(Some(s))) if s.is_empty() => Some(None),
            (None, Some(Some(s))) => Some(Some(s.clone())),
            (None, None) => None,
        }
    };
    let snapshot = |pt: &PivotTable| {
        json!({
            "enableShowDetails": pt.enable_show_details,
            "forEmptyCellsShow": pt.empty_caption,
            "showErrorValues": pt.error_caption.is_some(),
            "forErrorValuesShow": pt.error_caption,
            "autofitOnUpdate": pt.autofit_on_update,
            "preserveFormatting": pt.preserve_formatting,
        })
    };
    let current = |s: &Session| -> Result<Json> {
        let pt = s.doc()?.wb.sheet(si).and_then(|sh| sh.pivots.get(pi)).ok_or_else(|| other("There's no such PivotTable."))?;
        Ok(snapshot(pt))
    };
    if enable.is_none() && autofit.is_none() && preserve.is_none() && empty_cap.is_none() && show_error.is_none() && raw_error_cap.is_none() {
        return current(s);
    }
    let (changed, needs_refresh) = {
        let pt = s.doc()?.wb.sheet(si).and_then(|sh| sh.pivots.get(pi)).ok_or_else(|| other("There's no such PivotTable."))?;
        let error_cap = resolve_error_cap(&pt.error_caption);
        let ch_enable = enable.is_some_and(|v| v != pt.enable_show_details);
        let ch_autofit = autofit.is_some_and(|v| v != pt.autofit_on_update);
        let ch_preserve = preserve.is_some_and(|v| v != pt.preserve_formatting);
        let ch_empty = empty_cap.as_ref().is_some_and(|v| *v != pt.empty_caption);
        let ch_error = error_cap.as_ref().is_some_and(|v| *v != pt.error_caption);
        (ch_enable || ch_autofit || ch_preserve || ch_empty || ch_error, ch_autofit || ch_preserve || ch_empty || ch_error)
    };
    if !changed {
        return current(s);
    }
    let replace = bool_param(p, "replace").unwrap_or(false);
    edit(s, |cx| {
        let sheet_name = cx.wb.sheet(si).map(|sh| sh.name.clone()).unwrap_or_default();
        let pt = cx.sheet_mut(si)?.pivots.get_mut(pi).ok_or_else(|| other("There's no such PivotTable."))?;
        // A PivotTable GridCraft can't refresh is saved as the file had it only while unchanged.
        if let Some(why) = pt.import.unrefreshable {
            return Err(other(format!(
                "PivotTable \"{}\" on sheet \"{sheet_name}\" can't be changed here: {}. It keeps the options Excel saved.",
                pt.name,
                why.describe()
            )));
        }
        let is_cached = pt.cached.is_some();
        let error_cap = resolve_error_cap(&pt.error_caption);
        if let Some(v) = enable {
            pt.enable_show_details = v;
        }
        if let Some(v) = autofit {
            pt.autofit_on_update = v;
        }
        if let Some(v) = preserve {
            pt.preserve_formatting = v;
        }
        if let Some(v) = empty_cap {
            pt.empty_caption = v;
        }
        if let Some(v) = error_cap {
            pt.error_caption = v;
        }
        let out = snapshot(pt);
        if needs_refresh {
            // Cached pivots (scenarios, consolidations) re-render from their snapshot without reloading.
            if is_cached {
                let src = {
                    let pt = cx.wb.sheet(si).and_then(|sh| sh.pivots.get(pi)).ok_or_else(|| other("There's no such PivotTable."))?;
                    pv::read_pivot_source(&cx.wb, pt, si).map_err(other)?
                };
                pv::render_report(&mut cx.wb, si, pi, replace, src).map_err(other)?;
                cx.allow_pivot_report_writes();
            } else {
                cx.refresh_pivot_report(si, pi, replace).map_err(other)?;
            }
        }
        Ok(out)
    })
}

pub(super) fn summarize_table(s: &mut Session, p: &Json) -> Result<Json> {
    let d = s.doc()?;
    let name = match str_param(p, "table") {
        Some(n) => d.wb.table(n).and_then(|(si, ti)| d.wb.sheet(si).and_then(|sh| sh.tables.get(ti))).map(|t| t.name.clone()),
        None => d.wb.active().and_then(|sh| sh.table_at(d.selection.active)).map(|t| t.name.clone()),
    }
    .ok_or_else(|| EngineError::Disabled("table.summarizePivot".into(), "select a cell in a table".into()))?;
    let mut q = with(p, "source", json!(name));
    if let Some(m) = q.as_object_mut() {
        m.remove("table");
    }
    insert_pivot(s, &q)
}

// ---------------------------------------------------------------- queries

fn field_json(f: &PivotField) -> Json {
    json!({
        "field": f.source_col,
        "caption": f.caption,
        "sort": sort_name(f.sort),
        "sortBy": f.sort_by,
        "group": group_name(f.date_group),
        "numericGroup": f.numeric_group.map(|g| json!({"start": g.start, "end": g.end, "step": g.step})),
        "manualGroups": f.manual_groups.iter().map(|g| json!({"name": g.name, "items": g.items})).collect::<Vec<_>>(),
        "numberFormat": f.number_format.as_ref().map(NumFmt::as_str),
        "collapsed": f.collapsed_items,
        "subtotal": f.subtotal,
        "repeatLabels": f.repeat_labels,
        "insertBlankRow": f.insert_blank_row,
    })
}

pub(super) fn pivot_json(wb: &Workbook, si: usize, pt: &PivotTable) -> Json {
    let repeat_labels = !pt.rows.is_empty() && pt.rows.iter().all(|f| f.repeat_labels);
    json!({
        "id": pt.id,
        "name": pt.name,
        "sheet": wb.sheet(si).map(|s| s.name.clone()).unwrap_or_default(),
        "anchor": pt.anchor.a1(),
        "range": pt.last_range.map(|r| r.a1()),
        "source": pt.source,
        "rows": pt.rows.iter().map(field_json).collect::<Vec<_>>(),
        "columns": pt.columns.iter().map(field_json).collect::<Vec<_>>(),
        "values": pt.values.iter().map(|v| json!({
            "field": v.source_col,
            "func": func_name(v.func),
            "name": v.name,
            "showAs": show_as_name(v.show_as),
            "baseField": v.base_field,
            "baseItem": v.base_item.as_ref().map(base_item_name),
            "numberFormat": v.number_format.as_ref().map(NumFmt::as_str),
        })).collect::<Vec<_>>(),
        "filters": pt.filters.iter().map(|f| json!({"field": f.source_col, "selected": f.selected, "report": !f.hidden && !in_axes(pt, &f.source_col)})).collect::<Vec<_>>(),
        "layout": layout_name(pt.layout),
        "grandTotalsRows": pt.grand_totals_rows,
        "grandTotalsCols": pt.grand_totals_cols,
        "subtotals": if !pt.subtotals { "none" } else if pt.subtotals_top { "top" } else { "bottom" },
        "blankRows": pt.has_blank_rows(),
        "repeatLabels": repeat_labels,
        "style": pt.style,
        "rowHeaders": pt.style_options.show_row_headers,
        "colHeaders": pt.style_options.show_col_headers,
        "bandedRows": pt.style_options.show_row_stripes,
        "bandedCols": pt.style_options.show_col_stripes,
        "showHeaders": pt.show_headers,
        "calculatedFields": pt.calculated_fields.iter().map(|c| json!({"name": c.name, "formula": c.formula})).collect::<Vec<_>>(),
        "calculatedItems": pt.calculated_items.iter().map(|c| json!({"field": c.field, "name": c.name, "formula": c.formula})).collect::<Vec<_>>(),
        "valuesOnRows": pt.values_on_rows,
        "valuesPosition": pt.values_position,
        "enableShowDetails": pt.enable_show_details,
        "forEmptyCellsShow": pt.empty_caption,
        "showErrorValues": pt.error_caption.is_some(),
        "forErrorValuesShow": pt.error_caption,
        "autofitOnUpdate": pt.autofit_on_update,
        "preserveFormatting": pt.preserve_formatting,
    })
}
