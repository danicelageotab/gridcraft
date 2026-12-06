use std::collections::{HashMap, HashSet};

use super::create::{insert_sheet_before_active, source_param};
use super::fields::{canonical, shift_values, update};
use super::params::{group_param, layout_name};
use super::{
    CellRef, Chart, Json, PivotDateGroup, PivotField, PivotFilter, PivotLayout, PivotSort, PivotTable, RangeRef, Result, Session, Workbook, bad,
    bool_param, edit, find_pivot, json, other, pv, split_sheet, str_param,
};

pub(super) fn filter(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.filter";
    let field = str_param(p, "field").ok_or_else(|| bad(C, "missing `field`"))?.to_string();
    let explicit_keys: Option<Vec<String>> = match p.get("keys") {
        None | Some(Json::Null) => None,
        Some(Json::Array(a)) => {
            if a.len() > 100_000 {
                return Err(bad(C, "too many items"));
            }
            let v: Vec<String> = a
                .iter()
                .map(|x| x.as_str().map(str::to_string))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| bad(C, "`keys` is a list of item identity strings or null"))?;
            if v.is_empty() {
                return Err(other("You must select at least one item."));
            }
            Some(v)
        }
        Some(_) => return Err(bad(C, "`keys` is a list of item identity strings or null")),
    };
    enum SelectedEntry {
        Typed { label: String, key: String, is_number: bool },
        Label(String),
    }
    let mut entries: Vec<SelectedEntry> = Vec::new();
    let mut has_typed = false;
    let selected: Option<Vec<String>> = match p.get("selected") {
        None | Some(Json::Null) => None,
        Some(Json::Array(a)) => {
            if a.len() > 100_000 {
                return Err(bad(C, "too many items"));
            }
            let mut labels = Vec::with_capacity(a.len());
            entries.reserve(a.len());
            for x in a {
                match x {
                    Json::String(s) => {
                        labels.push(s.clone());
                        entries.push(SelectedEntry::Label(s.clone()));
                    }
                    Json::Null => {
                        labels.push("(blank)".into());
                        entries.push(SelectedEntry::Typed { label: "(blank)".into(), key: "\0b".into(), is_number: false });
                        has_typed = true;
                    }
                    Json::Bool(b) => {
                        let label = if *b { "TRUE" } else { "FALSE" };
                        let key = if *b { "\0l:TRUE" } else { "\0l:FALSE" };
                        labels.push(label.into());
                        entries.push(SelectedEntry::Typed { label: label.into(), key: key.into(), is_number: false });
                        has_typed = true;
                    }
                    Json::Number(num) => {
                        let label = num.to_string();
                        labels.push(label.clone());
                        if let Some(n) = num.as_f64() {
                            let n = if n == 0.0 { 0.0 } else { n };
                            entries.push(SelectedEntry::Typed { label, key: format!("\0n:{}", n.to_bits()), is_number: true });
                            has_typed = true;
                        } else {
                            entries.push(SelectedEntry::Label(label));
                        }
                    }
                    other => {
                        let label = other.to_string();
                        labels.push(label.clone());
                        entries.push(SelectedEntry::Label(label));
                    }
                }
            }
            if labels.is_empty() {
                return Err(other("You must select at least one item."));
            }
            Some(labels)
        }
        Some(Json::String(s)) => Some(vec![s.clone()]),
        Some(_) => return Err(bad(C, "`selected` is a list of item labels or null")),
    };
    update(s, p, |pt, src, wb| {
        let field = canonical(C, src, &field)?;
        let group =
            pt.filters.iter().find(|f| f.source_col.eq_ignore_ascii_case(&field)).map_or_else(|| pt.implied_group(&field), |f| pt.filter_group(f));
        let inferred_keys = if explicit_keys.is_none() && has_typed {
            let numeric_unsupported = group != PivotDateGroup::None
                && entries.iter().any(|e| {
                    matches!(
                        e,
                        SelectedEntry::Typed { label, is_number: true, .. }
                            if gridcraft_model::pivot_date_group_key(group, label).is_none()
                    )
                });
            if numeric_unsupported {
                None
            } else {
                let has_label = entries.iter().any(|e| matches!(e, SelectedEntry::Label(_)));
                let by_label: HashMap<String, Vec<String>> = if has_label {
                    let items = src.col(&field).map(|c| pv::distinct_items(wb, src, c, group, 100_000)).unwrap_or_default();
                    let mut map: HashMap<String, Vec<String>> = HashMap::with_capacity(items.len());
                    for it in items {
                        map.entry(it.label.to_lowercase()).or_default().push(it.key.clone());
                        if let Some(raw) = it.raw_key() {
                            map.entry(raw.to_string()).or_default().push(it.key);
                        }
                    }
                    map
                } else {
                    HashMap::new()
                };
                let mut resolved = Vec::with_capacity(entries.len());
                let mut seen = HashSet::with_capacity(entries.len());
                for entry in &entries {
                    match entry {
                        SelectedEntry::Typed { label, key, is_number } => {
                            let k = if *is_number && group != PivotDateGroup::None {
                                gridcraft_model::pivot_date_group_key(group, label).unwrap_or_else(|| key.clone())
                            } else {
                                key.clone()
                            };
                            if seen.insert(k.clone()) {
                                resolved.push(k);
                            }
                        }
                        SelectedEntry::Label(label) => {
                            let lower = label.to_lowercase();
                            if let Some(ks) = by_label.get(&lower) {
                                for k in ks {
                                    if seen.insert(k.clone()) {
                                        resolved.push(k.clone());
                                    }
                                }
                            } else {
                                let fallback = gridcraft_model::pivot_date_group_key(group, label).unwrap_or_else(|| format!("\0t:{lower}"));
                                if seen.insert(fallback.clone()) {
                                    resolved.push(fallback);
                                }
                            }
                        }
                    }
                }
                Some(resolved)
            }
        } else {
            None
        };
        let keys = explicit_keys.or(inferred_keys);
        let selected = match (selected, &keys) {
            (Some(sel), _) => Some(sel),
            (None, Some(ks)) => {
                let items = src.col(&field).map(|c| pv::distinct_items(wb, src, c, group, 100_000)).unwrap_or_default();
                let by_key: HashMap<&str, &str> = items.iter().map(|it| (it.key.as_str(), it.label.as_str())).collect();
                Some(ks.iter().map(|k| by_key.get(k.as_str()).copied().unwrap_or(k.as_str()).to_string()).collect())
            }
            (None, None) => None,
        };
        match pt.filters.iter().find(|f| f.source_col.eq_ignore_ascii_case(&field)) {
            Some(_) => {
                pt.set_filter_with_keys(&field, selected, keys, group);
            }
            // A field in no area becomes a report filter.
            None => {
                if let Some(sel) = selected {
                    pt.filters.push(PivotFilter { source_col: field.clone(), selected: Some(sel), selected_keys: keys, ..PivotFilter::default() });
                }
            }
        }
        Ok(json!({"field": field}))
    })
}

fn axis_field<'a>(cmd: &str, pt: &'a mut PivotTable, field: &str) -> Result<&'a mut PivotField> {
    pt.rows
        .iter_mut()
        .chain(pt.columns.iter_mut())
        .find(|f| f.source_col.eq_ignore_ascii_case(field))
        .ok_or_else(|| bad(cmd, format!("`{field}` isn't in the rows or columns area")))
}

pub(super) fn sort(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.sort";
    let field = str_param(p, "field").ok_or_else(|| bad(C, "missing `field`"))?.to_string();
    let order = match str_param(p, "order").unwrap_or("asc").to_ascii_lowercase().as_str() {
        "asc" | "ascending" | "a-z" => PivotSort::Asc,
        "desc" | "descending" | "z-a" => PivotSort::Desc,
        "none" | "manual" | "source" => PivotSort::None,
        o => return Err(bad(C, format!("unknown order `{o}` (asc|desc|none)"))),
    };
    // Sort by a value field (its caption or source field) instead of by the item labels.
    let by = str_param(p, "by").map(str::to_string);
    update(s, p, |pt, _, _| {
        let by = match by {
            Some(b) => Some(
                pt.values
                    .iter()
                    .find(|v| v.name.eq_ignore_ascii_case(&b))
                    .or_else(|| pt.values.iter().find(|v| v.source_col.eq_ignore_ascii_case(&b)))
                    .map(|v| v.name.clone())
                    .ok_or_else(|| bad(C, format!("`{b}` isn't in the values area")))?,
            ),
            None => None,
        };
        let f = axis_field(C, pt, &field)?;
        f.sort = order;
        f.sort_by = by;
        f.sort_scope.clear();
        Ok(json!({}))
    })
}

pub(super) fn group(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.group";
    let field = str_param(p, "field").ok_or_else(|| bad(C, "missing `field`"))?.to_string();
    let raw = str_param(p, "by").unwrap_or("months");
    let by = group_param(Some(raw)).ok_or_else(|| bad(C, format!("unknown grouping `{raw}` (years|quarters|months|days|none)")))?;
    update(s, p, |pt, src, _| {
        if by != PivotDateGroup::None {
            let c = src.col(&field).ok_or_else(|| bad(C, format!("no field `{field}` in the source data")))?;
            if !src.numeric.get(c).copied().unwrap_or(false) {
                return Err(other("Cannot group that selection."));
            }
            if pt.calculated_items.iter().any(|ci| ci.field.eq_ignore_ascii_case(&field)) {
                return Err(other("Cannot group a field that has calculated items."));
            }
        }
        let (prev, canonical) = {
            let f = axis_field(C, pt, &field)?;
            (f.date_group, f.source_col.clone())
        };
        let prev_filters: Vec<(usize, PivotDateGroup)> = pt
            .filters
            .iter()
            .enumerate()
            .filter(|(_, fl)| fl.source_col.eq_ignore_ascii_case(&canonical))
            .map(|(i, fl)| (i, pt.filter_group(fl)))
            .collect();
        let f = axis_field(C, pt, &field)?;
        f.date_group = by;
        f.collapsed_items.clear();
        if prev != by {
            for (i, fg) in prev_filters {
                if fg == prev
                    && let Some(fl) = pt.filters.get_mut(i)
                {
                    fl.selected = None;
                    fl.selected_keys = None;
                    fl.date_group = by;
                }
            }
            pt.filters.retain(|fl| !(fl.source_col.eq_ignore_ascii_case(&canonical) && fl.selected.is_none() && fl.selected_keys.is_none()));
            pt.normalize_filter_groups();
        }
        Ok(json!({}))
    })
}

pub(super) fn collapse(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.collapse";
    let field = str_param(p, "field").ok_or_else(|| bad(C, "missing `field`"))?.to_string();
    let on = bool_param(p, "collapse").unwrap_or(true);
    let items: Option<Vec<String>> =
        p.get("items").and_then(Json::as_array).map(|a| a.iter().take(100_000).filter_map(|x| x.as_str().map(str::to_string)).collect());
    update(s, p, |pt, src, wb| {
        let f = axis_field(C, pt, &field)?;
        let items = items.or_else(|| on.then(|| src.col(&field).map(|c| pv::distinct_labels(wb, src, c, f.date_group, 100_000)).unwrap_or_default()));
        match items {
            Some(all) if on => {
                let mut keys: HashSet<_> = f.collapsed_items.iter().map(|label| label.to_lowercase()).collect();
                f.collapsed_items.extend(all.into_iter().filter(|label| keys.insert(label.to_lowercase())));
            }
            Some(all) => {
                let keys: HashSet<_> = all.iter().map(|label| label.to_lowercase()).collect();
                f.collapsed_items.retain(|label| !keys.contains(&label.to_lowercase()));
            }
            None => f.collapsed_items.clear(),
        }
        Ok(json!({"collapsed": f.collapsed_items}))
    })
}

pub(super) fn layout(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.layout";
    let lay = match str_param(p, "layout").map(|x| x.to_ascii_lowercase()) {
        Some(l) if l == "compact" => Some(PivotLayout::Compact),
        Some(l) if l == "outline" => Some(PivotLayout::Outline),
        Some(l) if l == "tabular" => Some(PivotLayout::Tabular),
        Some(l) => return Err(bad(C, format!("unknown layout `{l}` (compact|outline|tabular)"))),
        None => None,
    };
    let subtotals: Option<(bool, Option<bool>)> = match p.get("subtotals") {
        Some(Json::Bool(b)) => Some((*b, None)),
        Some(Json::String(m)) => match m.to_ascii_lowercase().as_str() {
            "top" => Some((true, Some(true))),
            "bottom" => Some((true, Some(false))),
            "none" | "off" => Some((false, None)),
            o => return Err(bad(C, format!("unknown subtotals `{o}` (top|bottom|none)"))),
        },
        _ => None,
    };
    let style = str_param(p, "style").map(str::to_string);
    if style.as_ref().is_some_and(|s| s.len() > 64) {
        return Err(bad(C, "style name too long"));
    }
    let gr = bool_param(p, "grandTotalsRows");
    let gc = bool_param(p, "grandTotalsCols");
    let hd = bool_param(p, "showHeaders");
    let repeat = bool_param(p, "repeatLabels");
    let blank = bool_param(p, "blankRows");
    let row_hdrs = bool_param(p, "rowHeaders");
    let col_hdrs = bool_param(p, "colHeaders");
    let banded_r = bool_param(p, "bandedRows");
    let banded_c = bool_param(p, "bandedCols");
    let target_field = str_param(p, "field").map(str::to_string);
    update(s, p, |pt, _, _| {
        if let Some(l) = lay {
            pt.layout = l;
            for f in pt.rows.iter_mut().chain(pt.columns.iter_mut()) {
                f.layout = None;
                if l == PivotLayout::Tabular {
                    f.subtotal_top = None;
                }
            }
            if l == PivotLayout::Tabular {
                pt.subtotals_top = false;
            }
        }
        if let Some((on, top)) = subtotals {
            // Design › Subtotals applies to every field, replacing per-field settings.
            pt.subtotals = on;
            for f in pt.rows.iter_mut().chain(pt.columns.iter_mut()) {
                f.subtotal = None;
                if top.is_some() {
                    f.subtotal_top = None;
                }
            }
            if let Some(t) = top {
                pt.subtotals_top = t;
            }
        }
        // Tabular form always renders subtotals at the bottom of each group (matching Excel).
        if pt.layout == PivotLayout::Tabular {
            pt.subtotals_top = false;
        }
        if let Some(v) = repeat {
            if let Some(name) = &target_field {
                let f = pt
                    .rows
                    .iter_mut()
                    .chain(pt.columns.iter_mut())
                    .find(|f| f.source_col.eq_ignore_ascii_case(name))
                    .ok_or_else(|| bad(C, format!("`{name}` is not in Rows or Columns")))?;
                f.repeat_labels = v;
            } else {
                for f in &mut pt.rows {
                    f.repeat_labels = v;
                }
            }
        }
        if let Some(v) = blank {
            if let Some(name) = &target_field {
                let f = pt
                    .rows
                    .iter_mut()
                    .chain(pt.columns.iter_mut())
                    .find(|f| f.source_col.eq_ignore_ascii_case(name))
                    .ok_or_else(|| bad(C, format!("`{name}` is not in Rows or Columns")))?;
                f.insert_blank_row = v;
            } else {
                for f in &mut pt.rows {
                    f.insert_blank_row = v;
                }
            }
        }
        if let Some(st) = &style
            && *st != pt.style
        {
            pt.style = st.clone();
            pt.custom_style = gridcraft_model::PivotCustomStyle(None);
        }
        if let Some(v) = row_hdrs {
            pt.style_options.show_row_headers = v;
        }
        if let Some(v) = col_hdrs {
            pt.style_options.show_col_headers = v;
        }
        if let Some(v) = banded_r {
            pt.style_options.show_row_stripes = v;
        }
        if let Some(v) = banded_c {
            pt.style_options.show_col_stripes = v;
        }
        if let Some(v) = gr {
            pt.grand_totals_rows = v;
        }
        if let Some(v) = gc {
            pt.grand_totals_cols = v;
        }
        if let Some(v) = hd {
            pt.show_headers = v;
        }
        let sub_mode = if !pt.subtotals {
            "none"
        } else if pt.subtotals_top {
            "top"
        } else {
            "bottom"
        };
        Ok(json!({"layout": layout_name(pt.layout), "subtotals": sub_mode}))
    })
}

pub(super) fn subtotals(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.subtotals";
    if let Some(field) = str_param(p, "field").map(str::to_string) {
        let setting: Option<bool> = match p.get("subtotal") {
            Some(Json::Bool(b)) => Some(*b),
            Some(Json::Null) => None,
            Some(_) => return Err(bad(C, "`subtotal` must be true, false, or null")),
            None => match str_param(p, "mode").map(|m| m.to_ascii_lowercase()).as_deref() {
                Some("none" | "off") => Some(false),
                Some("auto" | "on" | "top" | "bottom") => Some(true),
                Some("default") | None => None,
                Some(o) => return Err(bad(C, format!("unknown mode `{o}` (none|auto|default)"))),
            },
        };
        return update(s, p, |pt, _, _| {
            let f = pt
                .rows
                .iter_mut()
                .chain(pt.columns.iter_mut())
                .find(|f| f.source_col.eq_ignore_ascii_case(&field))
                .ok_or_else(|| bad(C, format!("`{field}` is not in Rows or Columns")))?;
            f.subtotal = setting;
            Ok(json!({"field": f.source_col, "subtotal": f.subtotal}))
        });
    }
    let mode = str_param(p, "mode").unwrap_or("top");
    layout(s, &super::with(p, "subtotals", json!(mode)))
}

pub(super) fn grand_totals(s: &mut Session, p: &Json) -> Result<Json> {
    let (r, c) = match str_param(p, "mode").map(|m| m.to_ascii_lowercase()) {
        Some(m) if m == "off" => (Some(false), Some(false)),
        Some(m) if m == "on" => (Some(true), Some(true)),
        Some(m) if m == "rows" => (Some(true), Some(false)),
        Some(m) if m == "columns" || m == "cols" => (Some(false), Some(true)),
        Some(m) => return Err(bad("pivot.grandTotals", format!("unknown mode `{m}` (off|on|rows|columns)"))),
        None => (bool_param(p, "rows"), bool_param(p, "cols")),
    };
    let mut q = p.as_object().cloned().unwrap_or_default();
    if let Some(v) = r {
        q.insert("grandTotalsRows".into(), json!(v));
    }
    if let Some(v) = c {
        q.insert("grandTotalsCols".into(), json!(v));
    }
    layout(s, &Json::Object(q))
}

pub(super) fn refresh(s: &mut Session, p: &Json) -> Result<Json> {
    let (si, pi) = find_pivot(s, p)?;
    let replace = bool_param(p, "replace").unwrap_or(false);
    edit(s, |cx| {
        let records = cx.reload_pivot_report(si, pi, replace).map_err(other)?;
        Ok(json!({"records": records}))
    })
}

pub(super) fn refresh_all(s: &mut Session, p: &Json) -> Result<Json> {
    let replace = bool_param(p, "replace").unwrap_or(false);
    // When no PivotTable refreshes, nothing changed: the result is given without an edit, so the
    // document stays clean and Undo has nothing to undo.
    let mut unchanged = None;
    let r = edit(s, |cx| {
        let mut n = 0;
        let mut errors = vec![];
        for si in 0..cx.wb.sheets.len() {
            let count = cx.wb.sheet(si).map(|sh| sh.pivots.len()).unwrap_or(0);
            for pi in 0..count {
                let name = cx.wb.sheet(si).and_then(|sh| sh.pivots.get(pi)).map(|p| p.name.clone()).unwrap_or_default();
                match cx.reload_pivot_report(si, pi, replace) {
                    Ok(_) => n += 1,
                    Err(e) => errors.push(json!({"pivot": name, "error": e})),
                }
            }
        }
        let result = json!({"refreshed": n, "errors": errors});
        if n == 0 {
            unchanged = Some(result);
            return Err(other("nothing was refreshed"));
        }
        Ok(result)
    });
    unchanged.map_or(r, Ok)
}

pub(super) fn change_source(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.changeSource";
    if str_param(p, "source").or_else(|| str_param(p, "range")).is_none() {
        return Err(bad(C, "missing `source`"));
    }
    let source = source_param(s, p)?;
    let (si, pi) = find_pivot(s, p)?;
    let replace = bool_param(p, "replace").unwrap_or(false);
    edit(s, |cx| {
        if cx.wb.sheet(si).and_then(|sh| sh.pivots.get(pi)).is_some_and(|pt| pt.cached.is_some()) {
            return Err(other("The data source of a PivotTable made from consolidation ranges or scenarios can't be changed here."));
        }
        // Bind and read only the replacement: the old source may be missing or invalid.
        let binding = cx.wb.bind_pivot_source(&source, si);
        let probe = gridcraft_model::PivotTable { source: source.clone(), binding: binding.clone(), ..Default::default() };
        let src = pv::read_pivot_source(&cx.wb, &probe, si).map_err(other)?;
        let pt = cx.sheet_mut(si)?.pivots.get_mut(pi).ok_or_else(|| other("There's no such PivotTable."))?;
        pt.binding = binding;
        pt.source = source.clone();
        let mut dropped: Vec<String> = vec![];
        let keep = |name: &str, dropped: &mut Vec<String>| {
            let ok = src.col(name).is_some();
            if !ok {
                dropped.push(name.to_string());
            }
            ok
        };
        // Axis fields leave one by one so Σ Values keeps its place among the rest.
        for rows in [true, false] {
            let mut i = 0;
            loop {
                let list = if rows { &mut pt.rows } else { &mut pt.columns };
                let Some(f) = list.get(i) else { break };
                if keep(&f.source_col, &mut dropped) {
                    i += 1;
                } else {
                    list.remove(i);
                    shift_values(pt, rows, i, false);
                }
            }
        }
        let calculated = &pt.calculated_fields;
        pt.values.retain(|f| calculated.iter().any(|c| c.name.eq_ignore_ascii_case(f.source_col.trim())) || keep(&f.source_col, &mut dropped));
        pt.filters.retain(|f| keep(&f.source_col, &mut dropped));
        pt.calculated_items.retain(|ci| src.col(&ci.field).is_some());
        drop(src);
        let area = cx.refresh_pivot_report(si, pi, replace).map_err(other)?;
        Ok(json!({"source": source, "dropped": dropped, "range": area.a1()}))
    })
}

pub(super) fn delete(s: &mut Session, p: &Json) -> Result<Json> {
    let (si, pi) = find_pivot(s, p)?;
    edit(s, |cx| {
        // Its PivotCharts become ordinary charts, and its slicers lose it.
        let link = cx.wb.sheet(si).and_then(|sh| sh.pivots.get(pi).map(|pt| (sh.name.clone(), pt.name.clone())));
        if let Some((sheet, name)) = link {
            pv::detach_charts(&mut cx.wb, &sheet, Some(&name), None);
            crate::cmd::slicer::drop_pivot(&mut cx.wb, &sheet, &name);
        }
        pv::clear_output(&mut cx.wb, si, pi);
        cx.pivot_write_allowed = true;
        let sh = cx.sheet_mut(si)?;
        if pi < sh.pivots.len() {
            sh.pivots.remove(pi);
        }
        cx.structural = true;
        Ok(json!({}))
    })
}

fn retarget_pivot_charts(wb: &mut Workbook, old_sheet: &str, old_name: &str, new_sheet: &str, new_name: &str) {
    let new_link = pv::chart_link(new_sheet, new_name);
    for i in 0..wb.sheets.len() {
        let linked = |c: &Chart| c.pivot.as_deref().is_some_and(|l| pv::links_to(l, old_sheet, old_name));
        if wb.sheet(i).is_some_and(|sh| sh.charts.iter().any(linked))
            && let Some(sh) = wb.sheet_mut(i)
        {
            for c in sh.charts.iter_mut().filter(|c| linked(c)) {
                c.pivot = Some(new_link.clone());
            }
        }
    }
}

pub(super) fn rename(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.rename";
    let (si, pi) = find_pivot(s, p)?;
    let name = str_param(p, "name").ok_or_else(|| bad(C, "missing `name`"))?.trim().to_string();
    if name.is_empty() || name.chars().count() > 255 {
        return Err(other("The PivotTable name is not valid."));
    }
    let (sheet_name, old_name) = {
        let d = s.doc()?;
        let sh = d.wb.sheet(si).ok_or_else(|| other("There's no such PivotTable."))?;
        let pt = sh.pivots.get(pi).ok_or_else(|| other("There's no such PivotTable."))?;
        if let Some(why) = pt.import.unrefreshable {
            return Err(other(format!(
                "PivotTable \"{}\" on sheet \"{}\" can't be renamed here: {}. It keeps the layout Excel saved.",
                pt.name,
                sh.name,
                why.describe()
            )));
        }
        if pt.name == name {
            return Ok(json!({"name": name, "sheet": sh.name}));
        }
        let duplicate =
            d.wb.sheets
                .iter()
                .enumerate()
                .any(|(i, s)| s.pivots.iter().enumerate().any(|(j, x)| (i, j) != (si, pi) && x.name.eq_ignore_ascii_case(&name)));
        if duplicate {
            return Err(other("A PivotTable with that name already exists."));
        }
        (sh.name.clone(), pt.name.clone())
    };
    edit(s, |cx| {
        let pt = cx.sheet_mut(si)?.pivots.get_mut(pi).ok_or_else(|| other("There's no such PivotTable."))?;
        pt.name = name.clone();
        retarget_pivot_charts(&mut cx.wb, &sheet_name, &old_name, &sheet_name, &name);
        crate::cmd::slicer::retarget_pivot(&mut cx.wb, &sheet_name, &old_name, &sheet_name, &name);
        cx.structural = true;
        Ok(json!({"name": name, "sheet": sheet_name}))
    })
}

fn qualify_moved_source(wb: &Workbook, src_si: usize, old_sheet: &str, pt: &mut PivotTable, dest_si: usize) {
    if pt.cached.is_some() || gridcraft_core::split_sheet(&pt.source).0.is_some() {
        return;
    }
    let raw = pt.source.trim();
    let is_local_name = wb.names.iter().any(|n| n.scope == Some(src_si) && n.name.eq_ignore_ascii_case(raw));
    if RangeRef::parse(raw).is_some() || is_local_name {
        pt.source = format!("{}!{raw}", gridcraft_core::quote_sheet(old_sheet));
        pt.binding = wb.bind_pivot_source(&pt.source, dest_si);
    }
}

fn parse_move_target(wb: &Workbook, si: usize, dest: &str) -> Result<Option<(usize, CellRef)>> {
    const C: &str = "pivot.move";
    if dest.eq_ignore_ascii_case("new") || dest.is_empty() {
        if wb.protected_structure {
            return Err(other("The workbook is protected and cannot be changed."));
        }
        return Ok(None);
    }
    let (sh, body) = split_sheet(dest);
    let target_si = match sh {
        Some(n) => wb.sheet_index(&n).ok_or_else(|| bad(C, format!("no sheet named `{n}`")))?,
        None => si,
    };
    let at = RangeRef::parse(body).map(|r| r.start).ok_or_else(|| bad(C, format!("not a cell: `{dest}`")))?;
    Ok(Some((target_si, at)))
}

pub(super) fn move_pivot(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.move";
    let (si, pi) = find_pivot(s, p)?;
    let dest = str_param(p, "destination").or_else(|| str_param(p, "location")).ok_or_else(|| bad(C, "missing `destination`"))?.trim().to_string();
    let replace = bool_param(p, "replace").unwrap_or(false);
    let (old_sheet, pt_name, target) = {
        let d = s.doc()?;
        let sh = d.wb.sheet(si).ok_or_else(|| other("There's no such PivotTable."))?;
        let pt = sh.pivots.get(pi).ok_or_else(|| other("There's no such PivotTable."))?;
        if let Some(why) = pt.import.unrefreshable {
            return Err(other(format!(
                "PivotTable \"{}\" on sheet \"{}\" can't be moved here: {}. It keeps the layout Excel saved.",
                pt.name,
                sh.name,
                why.describe()
            )));
        }
        let target = parse_move_target(&d.wb, si, &dest)?;
        if target == Some((si, pt.anchor)) {
            let area = pt.last_range.unwrap_or_else(|| RangeRef::new(pt.anchor, pt.anchor));
            return Ok(json!({"name": pt.name, "sheet": sh.name, "anchor": pt.anchor.a1(), "range": area.a1()}));
        }
        if let Some((t_si, _)) = target
            && t_si != si
            && d.wb.sheet(t_si).is_some_and(|dest_sh| dest_sh.pivots.iter().any(|x| x.name.eq_ignore_ascii_case(&pt.name)))
        {
            return Err(other("A PivotTable with that name already exists."));
        }
        (sh.name.clone(), pt.name.clone(), target)
    };
    edit(s, |cx| {
        let (src_si, dest_si, anchor) = match target {
            Some((t_si, at)) => (si, t_si, at),
            None => {
                let new_si = insert_sheet_before_active(cx);
                let shifted_si = if si >= new_si { si + 1 } else { si };
                (shifted_si, new_si, CellRef::new(2, 0))
            }
        };
        pv::clear_output(&mut cx.wb, src_si, pi);
        cx.pivot_write_allowed = true;
        let mut pt = {
            let sh = cx.sheet_mut(src_si)?;
            if pi >= sh.pivots.len() {
                return Err(other("There's no such PivotTable."));
            }
            sh.pivots.remove(pi)
        };
        if dest_si != src_si {
            qualify_moved_source(&cx.wb, src_si, &old_sheet, &mut pt, dest_si);
        }
        pt.anchor = anchor;
        pt.last_range = None;
        let dest_sh = cx.sheet_mut(dest_si)?;
        dest_sh.pivots.push(pt);
        let dest_pi = dest_sh.pivots.len() - 1;
        let dest_sheet = dest_sh.name.clone();
        if dest_si != src_si {
            retarget_pivot_charts(&mut cx.wb, &old_sheet, &pt_name, &dest_sheet, &pt_name);
            crate::cmd::slicer::retarget_pivot(&mut cx.wb, &old_sheet, &pt_name, &dest_sheet, &pt_name);
        }
        let area = cx.refresh_pivot_report(dest_si, dest_pi, replace).map_err(other)?;
        let final_anchor = cx.wb.sheet(dest_si).and_then(|sh| sh.pivots.get(dest_pi)).map_or(anchor, |pt| pt.anchor);
        cx.wb.set_active_sheet(dest_si);
        *cx.sel = crate::Selection::at(final_anchor);
        cx.structural = true;
        Ok(json!({"name": pt_name, "sheet": dest_sheet, "anchor": final_anchor.a1(), "range": area.a1()}))
    })
}
