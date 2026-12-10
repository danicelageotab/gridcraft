use std::collections::{HashMap, HashSet};

use super::create::{insert_sheet_before_active, source_param};
use super::fields::{canonical, shift_values, update};
use super::params::{date_group_caption, date_groups_param, group_param, layout_name};
use super::{
    CellRef, Chart, Json, PivotDateGroup, PivotField, PivotFilter, PivotLayout, PivotManualGroup, PivotNumericGroup, PivotSort, PivotTable, RangeRef,
    Result, Session, Workbook, bad, bool_param, edit, find_pivot, json, other, pv, split_sheet, str_param,
};

enum SelectedEntry {
    Typed { label: String, key: String, is_number: bool },
    Label(String),
}

#[allow(clippy::too_many_arguments)]
fn resolve_filter_selection(
    wb: &Workbook,
    src: &pv::Source,
    source_col: &str,
    group: PivotDateGroup,
    explicit_keys: Option<Vec<String>>,
    selected: Option<Vec<String>>,
    entries: &[SelectedEntry],
    has_typed: bool,
) -> (Option<Vec<String>>, Option<Vec<String>>) {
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
                let items = src.col(source_col).map(|c| pv::distinct_items(wb, src, c, group, 100_000)).unwrap_or_default();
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
            for entry in entries {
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
            let items = src.col(source_col).map(|c| pv::distinct_items(wb, src, c, group, 100_000)).unwrap_or_default();
            let by_key: HashMap<&str, &str> = items.iter().map(|it| (it.key.as_str(), it.label.as_str())).collect();
            Some(ks.iter().map(|k| by_key.get(k.as_str()).copied().unwrap_or(k.as_str()).to_string()).collect())
        }
        (None, None) => None,
    };
    (selected, keys)
}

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
        if let Some((is_row, pos)) = axis_field_pos(pt, &field) {
            let af = (if is_row { &pt.rows } else { &pt.columns })[pos].clone();
            let multi_same = pt.axis().filter(|a| a.source_col.eq_ignore_ascii_case(&af.source_col)).count() > 1;
            if multi_same || af.numeric_group.is_some() || !af.manual_groups.is_empty() {
                let cap = (!af.manual_groups.is_empty()).then(|| af.header().to_string());
                let (sel, keys) = if af.numeric_group.is_none() && af.manual_groups.is_empty() {
                    resolve_filter_selection(wb, src, &af.source_col, af.date_group, explicit_keys, selected, &entries, has_typed)
                } else {
                    let sel = match (selected, explicit_keys) {
                        (Some(sel), _) => Some(sel),
                        (None, Some(ks)) => {
                            let items = src.col(&af.source_col).map(|c| pv::distinct_items_for_field(wb, src, c, &af, 100_000)).unwrap_or_default();
                            let by_key: HashMap<&str, &str> = items.iter().map(|it| (it.key.as_str(), it.label.as_str())).collect();
                            Some(ks.iter().map(|k| by_key.get(k.as_str()).copied().unwrap_or(k.as_str()).to_string()).collect())
                        }
                        (None, None) => None,
                    };
                    (sel, None)
                };
                let matches_af = |pt: &PivotTable, f: &PivotFilter| -> bool {
                    f.source_col.eq_ignore_ascii_case(&af.source_col)
                        && f.numeric_group == af.numeric_group
                        && f.manual_groups == af.manual_groups
                        && pt.filter_group(f) == af.date_group
                        && f.field_caption.as_deref().is_none_or(|fc| fc.eq_ignore_ascii_case(af.header()))
                };
                let target_idx = pt.filters.iter().position(|f| matches_af(pt, f));
                match (target_idx, sel, keys) {
                    (Some(_), None, None) => {
                        let keep: Vec<bool> = pt.filters.iter().map(|f| !matches_af(pt, f)).collect();
                        let mut iter = keep.into_iter();
                        pt.filters.retain(|_| iter.next().unwrap_or(true));
                    }
                    (Some(i), sel, keys) => {
                        pt.filters[i].selected = sel;
                        pt.filters[i].selected_keys = keys;
                        pt.filters[i].date_group = af.date_group;
                        pt.filters[i].field_caption = cap;
                        let keep: Vec<bool> = pt.filters.iter().enumerate().map(|(idx, f)| idx == i || !matches_af(pt, f)).collect();
                        let mut iter = keep.into_iter();
                        pt.filters.retain(|_| iter.next().unwrap_or(true));
                    }
                    (None, sel, keys) if sel.is_some() || keys.is_some() => pt.filters.push(PivotFilter {
                        source_col: af.source_col.clone(),
                        selected: sel,
                        selected_keys: keys,
                        hidden: false,
                        date_group: af.date_group,
                        numeric_group: af.numeric_group,
                        manual_groups: af.manual_groups.clone(),
                        field_caption: cap,
                        multiple_item_selection: false,
                    }),
                    _ => {}
                }
                pt.normalize_filter_groups();
                return Ok(json!({"field": af.header()}));
            }
        }
        let field = canonical(C, src, &field)?;
        let group =
            pt.filters.iter().find(|f| f.source_col.eq_ignore_ascii_case(&field)).map_or_else(|| pt.implied_group(&field), |f| pt.filter_group(f));
        let (selected, keys) = resolve_filter_selection(wb, src, &field, group, explicit_keys, selected, &entries, has_typed);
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

fn axis_field_pos(pt: &PivotTable, field: &str) -> Option<(bool, usize)> {
    let find_tier = |pred: fn(&PivotField, &str) -> bool| {
        pt.rows.iter().position(|f| pred(f, field)).map(|i| (true, i)).or_else(|| pt.columns.iter().position(|f| pred(f, field)).map(|i| (false, i)))
    };
    find_tier(|f, name| f.caption.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(name)))
        .or_else(|| find_tier(|f, name| f.caption.is_none() && f.source_col.eq_ignore_ascii_case(name)))
        .or_else(|| find_tier(|f, name| f.source_col.eq_ignore_ascii_case(name)))
}

fn axis_field<'a>(cmd: &str, pt: &'a mut PivotTable, field: &str) -> Result<&'a mut PivotField> {
    let (is_row, i) = axis_field_pos(pt, field).ok_or_else(|| bad(cmd, format!("`{field}` isn't in the rows or columns area")))?;
    let axis = if is_row { &mut pt.rows } else { &mut pt.columns };
    axis.get_mut(i).ok_or_else(|| bad(cmd, format!("`{field}` isn't in the rows or columns area")))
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

enum GroupSpec {
    Ungroup,
    Date(Vec<PivotDateGroup>),
    Numeric { start: Option<f64>, end: Option<f64>, step: Option<f64> },
    Manual { groups: Option<Vec<PivotManualGroup>>, items: Option<Vec<String>>, name: Option<String>, keep_detail: bool },
}

fn json_f64(p: &Json, key: &str, cmd: &str) -> Result<Option<f64>> {
    match p.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| bad(cmd, format!("`{key}` must be a finite number"))),
    }
}

fn parse_manual_groups(v: &Json, cmd: &str) -> Result<Vec<PivotManualGroup>> {
    let arr = v.as_array().ok_or_else(|| bad(cmd, "`groups` must be an array of {name, items}"))?;
    if arr.is_empty() {
        return Err(bad(cmd, "`groups` cannot be empty"));
    }
    let mut out = Vec::with_capacity(arr.len());
    for g in arr {
        let name = g
            .get("name")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad(cmd, "each group needs a non-empty `name`"))?;
        let raw_items = g.get("items").and_then(Json::as_array).ok_or_else(|| bad(cmd, "each group needs an `items` array"))?;
        let items: Vec<String> = raw_items
            .iter()
            .filter_map(|x| match x {
                Json::String(s) => Some(s.clone()),
                Json::Null => Some("(blank)".into()),
                Json::Number(n) => Some(n.to_string()),
                Json::Bool(b) => Some(if *b { "TRUE".into() } else { "FALSE".into() }),
                _ => None,
            })
            .collect();
        if items.is_empty() {
            return Err(bad(cmd, format!("group `{name}` needs at least one item")));
        }
        out.push(PivotManualGroup { name: name.to_string(), items });
    }
    Ok(out)
}

fn parse_group_spec(p: &Json, cmd: &str) -> Result<GroupSpec> {
    if p.get("groups").is_some() || p.get("items").is_some() {
        let groups = match p.get("groups") {
            Some(v) => Some(parse_manual_groups(v, cmd)?),
            None => None,
        };
        let items = match p.get("items") {
            Some(Json::Array(arr)) => {
                let v: Vec<String> = arr
                    .iter()
                    .filter_map(|x| match x {
                        Json::String(s) => Some(s.clone()),
                        Json::Null => Some("(blank)".into()),
                        Json::Number(n) => Some(n.to_string()),
                        Json::Bool(b) => Some(if *b { "TRUE".into() } else { "FALSE".into() }),
                        _ => None,
                    })
                    .collect();
                if v.is_empty() {
                    return Err(bad(cmd, "`items` cannot be empty"));
                }
                Some(v)
            }
            Some(_) => return Err(bad(cmd, "`items` must be an array of item labels")),
            None => None,
        };
        let name = str_param(p, "name").map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let keep_detail = bool_param(p, "keepDetail").unwrap_or(false);
        return Ok(GroupSpec::Manual { groups, items, name, keep_detail });
    }
    let has_numeric = p.get("step").is_some() || p.get("start").is_some() || p.get("end").is_some() || p.get("by").is_some_and(Json::is_number);
    if has_numeric {
        let start = json_f64(p, "start", cmd)?;
        let end = json_f64(p, "end", cmd)?;
        let step = match p.get("step") {
            Some(_) => json_f64(p, "step", cmd)?,
            None => json_f64(p, "by", cmd)?,
        };
        return Ok(GroupSpec::Numeric { start, end, step });
    }
    let Some(raw_by) = p.get("by") else {
        return Ok(GroupSpec::Date(vec![PivotDateGroup::Months]));
    };
    if let Some(s) = raw_by.as_str()
        && matches!(group_param(Some(s)), Some(PivotDateGroup::None))
    {
        return Ok(GroupSpec::Ungroup);
    }
    let levels = date_groups_param(raw_by)
        .ok_or_else(|| bad(cmd, "unknown grouping (years|quarters|months|days|none, an array of date levels, numeric step, or groups)"))?;
    Ok(GroupSpec::Date(levels))
}

fn numeric_bounds(src: &pv::Source, col: usize) -> Option<(f64, f64)> {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for rec in &src.rows {
        if let Some(gridcraft_core::Value::Number(n)) = rec.get(col).map(gridcraft_core::Value::scalar)
            && n.is_finite()
        {
            min = min.min(n);
            max = max.max(n);
        }
    }
    (min.is_finite() && max.is_finite()).then_some((min, max))
}

fn replace_axis_group(pt: &mut PivotTable, is_row: bool, source_col: &str, replacement: Vec<PivotField>) -> Result<()> {
    let other_len = if is_row { pt.columns.len() } else { pt.rows.len() };
    let old_axis = if is_row { &pt.rows } else { &pt.columns };
    let kept_count = old_axis.iter().filter(|f| !f.source_col.eq_ignore_ascii_case(source_col)).count();
    if kept_count + replacement.len() + other_len > pv::MAX_AXIS_FIELDS {
        return Err(other(format!("A PivotTable can have at most {} row and column fields.", pv::MAX_AXIS_FIELDS)));
    }
    let first_old_idx = old_axis.iter().position(|f| f.source_col.eq_ignore_ascii_case(source_col)).unwrap_or(old_axis.len());
    let rep_len = replacement.len();
    let new_values_pos = if pt.values_on_rows == is_row {
        pt.values_position.and_then(|vp| {
            let kept_before_vp = old_axis.iter().take(vp).filter(|f| !f.source_col.eq_ignore_ascii_case(source_col)).count();
            let new_vp = if vp <= first_old_idx { kept_before_vp } else { kept_before_vp + rep_len };
            (new_vp < kept_count + rep_len).then_some(new_vp)
        })
    } else {
        pt.values_position
    };
    let old_axis = if is_row { std::mem::take(&mut pt.rows) } else { std::mem::take(&mut pt.columns) };
    let mut kept = Vec::with_capacity(kept_count + rep_len);
    let mut replacement = Some(replacement);
    for f in old_axis {
        if f.source_col.eq_ignore_ascii_case(source_col) {
            if let Some(rep) = replacement.take() {
                kept.extend(rep);
            }
        } else {
            kept.push(f);
        }
    }
    if let Some(rep) = replacement {
        kept.extend(rep);
    }
    if is_row {
        pt.rows = kept;
    } else {
        pt.columns = kept;
    }
    pt.values_position = new_values_pos;
    Ok(())
}

fn unique_manual_caption(pt: &PivotTable, source_col: &str) -> String {
    for n in 2..=1000 {
        let candidate = format!("{source_col}{n}");
        let used = pt.rows.iter().chain(&pt.columns).any(|f| f.header().eq_ignore_ascii_case(&candidate));
        if !used {
            return candidate;
        }
    }
    format!("{source_col}_Group")
}

fn next_manual_group_name(existing: &[PivotManualGroup]) -> String {
    for n in 1..=100_000 {
        let candidate = format!("Group{n}");
        if !existing.iter().any(|g| g.name.eq_ignore_ascii_case(&candidate)) {
            return candidate;
        }
    }
    "Group".to_string()
}

fn apply_date_grouping(
    pt: &mut PivotTable,
    src: &pv::Source,
    is_row: bool,
    template: &PivotField,
    levels: Vec<PivotDateGroup>,
    cmd: &str,
) -> Result<()> {
    let c = src.col(&template.source_col).ok_or_else(|| bad(cmd, format!("no field `{}` in the source data", template.source_col)))?;
    if !src.numeric.get(c).copied().unwrap_or(false) {
        return Err(other("Cannot group that selection."));
    }
    let levels_len = levels.len();
    let multi = levels_len > 1;
    let replacement: Vec<PivotField> = levels
        .into_iter()
        .enumerate()
        .map(|(i, level)| PivotField {
            source_col: template.source_col.clone(),
            caption: if multi && i + 1 < levels_len { Some(date_group_caption(level).into()) } else { None },
            sort: template.sort,
            date_group: level,
            ..PivotField::default()
        })
        .collect();
    replace_axis_group(pt, is_row, &template.source_col, replacement)?;
    pt.normalize_filter_groups();
    Ok(())
}

struct NumericGroupInput {
    start: Option<f64>,
    end: Option<f64>,
    step: Option<f64>,
}

fn apply_numeric_grouping(
    pt: &mut PivotTable,
    src: &pv::Source,
    is_row: bool,
    template: &PivotField,
    input: NumericGroupInput,
    cmd: &str,
) -> Result<()> {
    let c = src.col(&template.source_col).ok_or_else(|| bad(cmd, format!("no field `{}` in the source data", template.source_col)))?;
    if !src.numeric.get(c).copied().unwrap_or(false) {
        return Err(other("Cannot group that selection."));
    }
    let (min, max) = numeric_bounds(src, c).ok_or_else(|| other("Cannot group that selection."))?;
    let start = input.start.unwrap_or(min);
    let end = input.end.unwrap_or(max);
    let step = input.step.unwrap_or_else(|| {
        let span = (end - start).abs();
        if span <= 0.0 { 1.0 } else { (span / 10.0).max(1.0) }
    });
    let ng = PivotNumericGroup { start, end, step };
    if ng.bucket_count().is_none() {
        return Err(bad(cmd, "invalid numeric grouping range (require start <= end, step > 0, and <= 100,000 buckets)"));
    }
    let replacement = vec![PivotField {
        source_col: template.source_col.clone(),
        caption: template.caption.clone(),
        sort: template.sort,
        numeric_group: Some(ng),
        ..PivotField::default()
    }];
    replace_axis_group(pt, is_row, &template.source_col, replacement)?;
    pt.normalize_filter_groups();
    Ok(())
}

fn apply_manual_grouping(
    pt: &mut PivotTable,
    is_row: bool,
    pos: usize,
    groups: Option<Vec<PivotManualGroup>>,
    items: Option<Vec<String>>,
    name: Option<String>,
    keep_detail: bool,
) -> Result<()> {
    let source_col = {
        let axis = if is_row { &pt.rows } else { &pt.columns };
        axis[pos].source_col.clone()
    };
    let resolved_groups = if let Some(gs) = groups {
        gs
    } else if let Some(new_items) = items {
        let axis = if is_row { &pt.rows } else { &pt.columns };
        let mut existing = axis[pos].manual_groups.clone();
        let lower_new: HashSet<String> = new_items.iter().map(|s| s.to_lowercase()).collect();
        for g in &mut existing {
            g.items.retain(|it| !lower_new.contains(&it.to_lowercase()));
        }
        existing.retain(|g| !g.items.is_empty());
        let gname = name.unwrap_or_else(|| next_manual_group_name(&existing));
        existing.push(PivotManualGroup { name: gname, items: new_items });
        existing
    } else {
        return Ok(());
    };
    if keep_detail {
        let cap = unique_manual_caption(pt, &source_col);
        let parent = PivotField { source_col: source_col.clone(), caption: Some(cap), manual_groups: resolved_groups, ..PivotField::default() };
        let detail = PivotField { source_col: source_col.clone(), ..PivotField::default() };
        replace_axis_group(pt, is_row, &source_col, vec![parent, detail])?;
    } else {
        let has_date_siblings = (if is_row { &pt.rows } else { &pt.columns })
            .iter()
            .any(|f| f.source_col.eq_ignore_ascii_case(&source_col) && f.date_group != PivotDateGroup::None);
        if has_date_siblings {
            let replacement = PivotField { source_col: source_col.clone(), manual_groups: resolved_groups, ..PivotField::default() };
            replace_axis_group(pt, is_row, &source_col, vec![replacement])?;
        } else {
            let axis = if is_row { &mut pt.rows } else { &mut pt.columns };
            let f = &mut axis[pos];
            // Re-applying the same groups (Grouping dialog OK) keeps the collapsed groups.
            if f.date_group != PivotDateGroup::None || f.numeric_group.is_some() || f.manual_groups != resolved_groups {
                f.collapsed_items.clear();
            }
            f.date_group = PivotDateGroup::None;
            f.numeric_group = None;
            f.manual_groups = resolved_groups;
        }
    }
    pt.normalize_filter_groups();
    Ok(())
}

pub(super) fn group(s: &mut Session, p: &Json) -> Result<Json> {
    const C: &str = "pivot.group";
    let field = str_param(p, "field").ok_or_else(|| bad(C, "missing `field`"))?.to_string();
    let spec = parse_group_spec(p, C)?;
    update(s, p, |pt, src, _| {
        let (is_row, pos) = axis_field_pos(pt, &field).ok_or_else(|| bad(C, format!("`{field}` isn't in the rows or columns area")))?;
        let template = if is_row { pt.rows[pos].clone() } else { pt.columns[pos].clone() };
        if !matches!(spec, GroupSpec::Ungroup) && pt.calculated_items.iter().any(|ci| ci.field.eq_ignore_ascii_case(&template.source_col)) {
            return Err(other("Cannot group a field that has calculated items."));
        }
        let canonical = template.source_col.clone();
        let prev_filters: Vec<(usize, PivotDateGroup, Option<PivotNumericGroup>, Vec<PivotManualGroup>)> = pt
            .filters
            .iter()
            .enumerate()
            .filter(|(_, fl)| fl.source_col.eq_ignore_ascii_case(&canonical))
            .map(|(i, fl)| (i, pt.filter_group(fl), fl.numeric_group, fl.manual_groups.clone()))
            .collect();
        match spec {
            GroupSpec::Ungroup => {
                let count =
                    (if is_row { &pt.rows } else { &pt.columns }).iter().filter(|f| f.source_col.eq_ignore_ascii_case(&template.source_col)).count();
                let caption = if count == 1 && template.manual_groups.is_empty() { template.caption.clone() } else { None };
                let ungrouped = PivotField { source_col: template.source_col.clone(), caption, sort: template.sort, ..PivotField::default() };
                replace_axis_group(pt, is_row, &template.source_col, vec![ungrouped])?;
            }
            GroupSpec::Date(levels) => apply_date_grouping(pt, src, is_row, &template, levels, C)?,
            GroupSpec::Numeric { start, end, step } => apply_numeric_grouping(pt, src, is_row, &template, NumericGroupInput { start, end, step }, C)?,
            GroupSpec::Manual { groups, items, name, keep_detail } => {
                apply_manual_grouping(pt, is_row, pos, groups, items, name, keep_detail)?;
            }
        }
        let mut dropped_any = false;
        for (i, dg, ng, mg) in prev_filters {
            let still_on_axis = pt
                .axis()
                .any(|a| a.source_col.eq_ignore_ascii_case(&canonical) && a.date_group == dg && a.numeric_group == ng && a.manual_groups == mg);
            if let Some(fl) = pt.filters.get_mut(i) {
                if !still_on_axis {
                    fl.selected = None;
                    fl.selected_keys = None;
                    dropped_any = true;
                } else if dg != PivotDateGroup::None && ng.is_none() && mg.is_empty() {
                    fl.date_group = dg;
                }
            }
        }
        if dropped_any {
            pt.filters.retain(|fl| !(fl.source_col.eq_ignore_ascii_case(&canonical) && fl.selected.is_none() && fl.selected_keys.is_none()));
        }
        pt.normalize_filter_groups();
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
        let items =
            items.or_else(|| on.then(|| src.col(&f.source_col).map(|c| pv::distinct_labels_for_field(wb, src, c, f, 100_000)).unwrap_or_default()));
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
                let f = axis_field(C, pt, name)?;
                f.repeat_labels = v;
            } else {
                for f in &mut pt.rows {
                    f.repeat_labels = v;
                }
            }
        }
        if let Some(v) = blank {
            if let Some(name) = &target_field {
                let f = axis_field(C, pt, name)?;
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
            let f = axis_field(C, pt, &field)?;
            f.subtotal = setting;
            Ok(json!({"field": f.header(), "subtotal": f.subtotal}))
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
        let src = pv::reread_pivot_source(&cx.wb, &probe, si).map_err(other)?;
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
