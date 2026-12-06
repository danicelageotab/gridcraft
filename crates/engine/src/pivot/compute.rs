use super::items::{
    Acc, ByValue, FieldItems, FilterSelection, build_tree, collect_siblings, date_flags, distinct_labels, is_collapsed, item_label, label_passes,
    selects,
};
use super::output::{
    AggMap, CellKind, ChartValueSeries, ColKind, ColSpec, Ctx, Grid, LabelScope, Line, LineKind, Output, RowKind, ValSrc, caption,
    data_cols_exceed_sheet, flatten_cols,
};
use gridcraft_model::PivotValueFilter;

use super::{
    CalcItemSet, CalcSet, CellError, CellRef, HashMap, HashSet, MAX_AXIS_FIELDS, MAX_COLS, MAX_INDEXED_CELLS, MAX_VALUE_FIELDS, NumFmt,
    PivotBaseField, PivotDataCell, PivotDateGroup, PivotField, PivotFilter, PivotFunc, PivotItemRef, PivotLayout, PivotShowAs, PivotTable,
    PivotToggle, PivotValue, Source, Value, Workbook, read_pivot_source, value_key,
};

/// Why Show Details turns a cell down when it isn't a value cell of a PivotTable (the front end
/// edits that cell instead).
pub const NOT_A_VALUE_CELL: &str = "select a value cell in a PivotTable";

/// Show Details: the source list and the indices of its records behind the value cell at
/// (`row`, `col`) of the report grid (relative to its top-left), in source order. `None` when
/// that cell holds no value (a label, a header, a blank). An error, for any cell, when the report
/// on the sheet is no longer what the source computes: the cell's records would be another cell's.
pub fn detail_records(wb: &Workbook, pt: &PivotTable, pivot_sheet: usize, row: u32, col: u32) -> Result<Option<(Source, Vec<usize>)>, String> {
    let src = read_pivot_source(wb, pt, pivot_sheet)?;
    let mut probe = Probe { at: Some((row as usize, col as usize)), hit: None, paths: Some(Vec::new()), cells: None };
    let out = compute_from(wb, pt, &src, Some(&mut probe))?;
    // Checked first: in a stale report even a cell that computes as a label may show a value.
    check_current(wb, pt, pivot_sheet, &out)?;
    let Some((rp, cp)) = probe.hit else { return Ok(None) };
    let records =
        probe.paths.unwrap_or_default().into_iter().filter(|(_, r, c)| r.starts_with(&rp) && c.starts_with(&cp)).map(|(i, _, _)| i).collect();
    Ok(Some((src, records)))
}

/// The cells of the report grid (relative to its top-left) where [`detail_records`] finds
/// records: its value, subtotal and grand total cells, from one computation of the report. The
/// same errors as [`detail_records`].
pub fn detail_cells(wb: &Workbook, pt: &PivotTable, pivot_sheet: usize) -> Result<HashSet<(u32, u32)>, String> {
    let src = read_pivot_source(wb, pt, pivot_sheet)?;
    let mut probe = Probe { at: None, hit: None, paths: None, cells: Some(HashSet::new()) };
    let out = compute_from(wb, pt, &src, Some(&mut probe))?;
    check_current(wb, pt, pivot_sheet, &out)?;
    Ok(probe.cells.unwrap_or_default().into_iter().map(|(r, c)| (r as u32, c as u32)).collect())
}

/// An error when the report on the sheet is not what `out` computes. Excel reads its PivotTable
/// cache; without one, the report written by the last refresh must still be what the source gives.
fn check_current(wb: &Workbook, pt: &PivotTable, pivot_sheet: usize, out: &Output) -> Result<(), String> {
    let sh = wb.sheet(pivot_sheet).ok_or("There's no such sheet.")?;
    let current = pt.last_range.is_some_and(|r| {
        r.height() == out.height().max(1)
            && r.width() == out.width.max(1)
            && out.grid.iter().enumerate().all(|(ri, line)| {
                line.iter().enumerate().all(|(ci, oc)| {
                    sh.value_ref(CellRef::new(r.start.row + ri as u32, r.start.col + ci as u32)).unwrap_or(&Value::Empty) == &oc.value
                })
            })
    });
    if !current {
        return Err("The PivotTable report is out of date. Refresh it first.".into());
    }
    Ok(())
}

type ProbePath = (usize, Vec<u32>, Vec<u32>);

/// What [`detail_records`] and [`detail_cells`] ask of a report computation: the row and column
/// item paths of the value cell at `at`, the paths of every record the filters let through (when
/// `paths` is set), and every value cell (when `cells` is set).
pub(super) struct Probe {
    at: Option<(usize, usize)>,
    hit: Option<(Vec<u32>, Vec<u32>)>,
    paths: Option<Vec<ProbePath>>,
    cells: Option<HashSet<(usize, usize)>>,
}

#[derive(Clone, Copy)]
struct AggregateInput<'a> {
    wb: &'a Workbook,
    pt: &'a PivotTable,
    src: &'a Source,
    rows: &'a [(usize, &'a PivotField)],
    cols: &'a [(usize, &'a PivotField)],
    vals: &'a [(ValSrc, &'a PivotValue)],
    extra: &'a [usize],
    filters: &'a [(usize, &'a PivotFilter, PivotDateGroup, bool)],
    filter_fmts: &'a [NumFmt],
    /// Each filter's compiled item selection (typed keys when set, else Unicode-lowercase labels).
    filter_sets: &'a [Option<FilterSelection>],
    /// Label filters, with the source column, date grouping and number format of their field.
    label_filters: &'a [(usize, &'a gridcraft_model::PivotLabelFilter, PivotDateGroup, &'a NumFmt)],
    col_collapsed: &'a [HashSet<String>],
    row_fmts: &'a [NumFmt],
    col_fmts: &'a [NumFmt],
    row_dates: &'a [Vec<bool>],
    col_dates: &'a [Vec<bool>],
    empty: bool,
    /// Only the records set here count (those the value filters let through), when given.
    keep: Option<&'a [bool]>,
    /// Each counted record's row and column item paths are kept ([`AggregateData::paths`]).
    record_paths: bool,
}

#[derive(Default)]
struct AggregateData {
    row_items: Vec<FieldItems>,
    col_items: Vec<FieldItems>,
    aggs: AggMap,
    row_set: HashSet<Vec<u32>>,
    col_set: HashSet<Vec<u32>>,
    col_leaves: HashSet<Vec<u32>>,
    /// (record, row path, column path) of each record counted, when asked for.
    paths: Option<Vec<ProbePath>>,
}

/// Most accumulators (groups times value columns) one report may hold: twice what the 5 million
/// group limit allowed at one value field.
const MAX_ACCUMULATORS: usize = 16_000_000;

fn aggregate_record(
    input: &AggregateInput<'_>,
    data: &mut AggregateData,
    probe: &mut Option<&mut Probe>,
    ri: usize,
    rec: &[Value],
) -> Result<(), String> {
    if input.keep.is_some_and(|keep| !keep.get(ri).copied().unwrap_or(false)) {
        return Ok(());
    }
    let calc_axis_depth = |col: usize| -> Option<(bool, usize)> {
        if input.pt.calculated_items.is_empty() {
            return None;
        }
        if let Some(d) = input.rows.iter().position(|(rc, rf)| {
            *rc == col
                && rf.date_group == PivotDateGroup::None
                && input.pt.calculated_items.iter().any(|ci| ci.field.eq_ignore_ascii_case(&rf.source_col))
        }) {
            return Some((true, d));
        }
        if let Some(d) = input.cols.iter().position(|(cc, cf)| {
            *cc == col
                && cf.date_group == PivotDateGroup::None
                && input.pt.calculated_items.iter().any(|ci| ci.field.eq_ignore_ascii_case(&cf.source_col))
        }) {
            return Some((false, d));
        }
        None
    };
    let mut min_row_depth = 0usize;
    let mut min_col_depth = 0usize;
    for (((c, _, group, _), fmt), selected) in input.filters.iter().zip(input.filter_fmts).zip(input.filter_sets) {
        if let Some(selected) = selected {
            let value = rec.get(*c).unwrap_or(&Value::Empty);
            if !selects(selected, input.wb, value, *group, fmt.display_code(input.wb.region)) {
                match calc_axis_depth(*c) {
                    Some((true, d)) => min_row_depth = min_row_depth.max(d + 1),
                    Some((false, d)) => min_col_depth = min_col_depth.max(d + 1),
                    None => return Ok(()),
                }
            }
        }
    }
    for (c, filter, group, fmt) in input.label_filters {
        if !label_passes(filter, input.wb, rec.get(*c).unwrap_or(&Value::Empty), *group, fmt.display_code(input.wb.region)) {
            match calc_axis_depth(*c) {
                Some((true, d)) => min_row_depth = min_row_depth.max(d + 1),
                Some((false, d)) => min_col_depth = min_col_depth.max(d + 1),
                None => return Ok(()),
            }
        }
    }
    let visible = min_row_depth == 0 && min_col_depth == 0;
    if input.empty {
        return Ok(());
    }
    let mut row_path = Vec::with_capacity(input.rows.len());
    for ((((column, field), items), fmt), dates) in input.rows.iter().zip(data.row_items.iter_mut()).zip(input.row_fmts).zip(input.row_dates) {
        let date = dates.get(ri).copied().unwrap_or(false);
        row_path.push(items.intern(
            input.wb,
            rec.get(*column).unwrap_or(&Value::Empty),
            field.date_group,
            fmt.display_code(input.wb.region),
            date,
            ri,
        ));
    }
    let mut col_path = Vec::with_capacity(input.cols.len());
    for ((((column, field), items), fmt), dates) in input.cols.iter().zip(data.col_items.iter_mut()).zip(input.col_fmts).zip(input.col_dates) {
        let date = dates.get(ri).copied().unwrap_or(false);
        col_path.push(items.intern(
            input.wb,
            rec.get(*column).unwrap_or(&Value::Empty),
            field.date_group,
            fmt.display_code(input.wb.region),
            date,
            ri,
        ));
    }
    for row_depth in min_row_depth..=row_path.len() {
        for col_depth in min_col_depth..=col_path.len() {
            let accs = data.aggs.entry((row_path[..row_depth].to_vec(), col_path[..col_depth].to_vec())).or_insert_with(|| {
                input
                    .vals
                    .iter()
                    .map(|(_, v)| Acc::for_func(v.func))
                    .chain(std::iter::repeat_n(Acc::default(), input.extra.len()))
                    .collect::<Vec<_>>()
            });
            for (acc, (source, _)) in accs.iter_mut().zip(input.vals) {
                if let ValSrc::Col(column) = source {
                    acc.add(rec.get(*column).unwrap_or(&Value::Empty));
                }
            }
            for (acc, column) in accs.iter_mut().skip(input.vals.len()).zip(input.extra) {
                acc.add(rec.get(*column).unwrap_or(&Value::Empty));
            }
        }
    }
    if visible {
        let shown_depth = input
            .col_collapsed
            .iter()
            .zip(&data.col_items)
            .zip(&col_path)
            .position(|((collapsed, items), &item)| !collapsed.is_empty() && items.label_key(item).is_some_and(|key| collapsed.contains(key)))
            .map_or(col_path.len(), |depth| depth + 1);
        data.col_leaves.insert(col_path[..shown_depth].to_vec());
        if let Some(paths) = probe.as_deref_mut().and_then(|value| value.paths.as_mut()) {
            paths.push((ri, row_path.clone(), col_path.clone()));
        }
        if let Some(paths) = data.paths.as_mut() {
            paths.push((ri, row_path.clone(), col_path.clone()));
        }
        data.row_set.insert(row_path);
        data.col_set.insert(col_path);
        let col_vals = if input.pt.values_on_rows && input.vals.len() > 1 { 1 } else { input.vals.len() };
        let grand = input.pt.grand_totals_rows && !input.vals.is_empty();
        if !input.cols.is_empty() && data_cols_exceed_sheet(data.col_leaves.len(), grand, col_vals) {
            return Err("The PivotTable report will not fit on the sheet.".into());
        }
    }
    // Each entry holds one accumulator per value field and calculated-field source column, so the
    // width counts too: a handful of groups over hundreds of fields is large as well.
    if data.aggs.len() > 5_000_000 || data.aggs.len().saturating_mul(input.vals.len() + input.extra.len()) > MAX_ACCUMULATORS {
        return Err("The PivotTable report is too large.".into());
    }
    Ok(())
}

fn aggregate_source(input: AggregateInput<'_>, probe: &mut Option<&mut Probe>) -> Result<AggregateData, String> {
    let mut data = AggregateData {
        row_items: input.rows.iter().map(|_| FieldItems::default()).collect(),
        col_items: input.cols.iter().map(|_| FieldItems::default()).collect(),
        paths: input.record_paths.then(Vec::new),
        ..AggregateData::default()
    };
    for (ri, record) in input.src.rows.iter().enumerate() {
        aggregate_record(&input, &mut data, probe, ri, record)?;
    }
    Ok(data)
}

struct HeaderInput<'a> {
    vals: &'a [(ValSrc, &'a PivotValue)],
    row_fields: &'a [&'a PivotField],
    col_fields: &'a [&'a PivotField],
    col_items: &'a [FieldItems],
    col_fmts: &'a [NumFmt],
    vpos: Option<usize>,
    cvpos: Option<usize>,
    data_cols: &'a [(usize, Option<usize>)],
    specs: &'a [ColSpec],
    row_levels: usize,
    compact: bool,
    on_rows: bool,
    k: usize,
    l: usize,
    headers_on: bool,
    row_caption: Option<&'a str>,
    data_caption: Option<&'a str>,
    col_caption: Option<&'a str>,
    grand_caption: &'a str,
    classic: bool,
    show_values_row: bool,
}

fn push_key_part(out: &mut String, s: &str) {
    let norm = s.trim().to_lowercase();
    out.push_str(&norm.len().to_string());
    out.push(':');
    out.push_str(&norm);
}

fn label_path_key(tag: &str, vi: Option<&str>, fields: &[&PivotField], items: &[FieldItems], path: &[u32]) -> String {
    let mut key = String::new();
    key.push_str(tag);
    key.push('|');
    if let Some(v) = vi {
        push_key_part(&mut key, v);
    }
    key.push('|');
    key.push_str(&path.len().to_string());
    key.push('|');
    for (d, &it) in path.iter().enumerate() {
        if let (Some(f), Some(item)) = (fields.get(d), items.get(d).and_then(|fi| fi.get(it))) {
            push_key_part(&mut key, &f.source_col);
            push_key_part(&mut key, &item.label);
            key.push(if matches!(item.value, Value::Bool(_)) { 'b' } else { 't' });
        }
    }
    key
}

fn header_label_key(role: &str, val: &Value) -> Option<String> {
    value_key(val).map(|vk| format!("hdr:{role}:{vk}"))
}

fn filter_label_key(role: &str, field: &str) -> String {
    let mut key = format!("{role}|");
    push_key_part(&mut key, field);
    key
}

fn row_label_key(
    scope: LabelScope,
    line: &Line,
    vpos: Option<usize>,
    val_names: &[String],
    row_fields: &[&PivotField],
    row_items: &[FieldItems],
) -> String {
    let vi_name = |vi: Option<usize>| vi.and_then(|i| val_names.get(i)).map(String::as_str);
    match scope {
        LabelScope::Item(depth) => {
            let end = (depth + 1).min(line.path.len());
            let vi = line.vi.filter(|_| vpos.is_some_and(|vp| vp <= depth));
            label_path_key("rl", vi_name(vi), row_fields, row_items, &line.path[..end])
        }
        LabelScope::Values(depth) => {
            let end = depth.min(line.path.len());
            label_path_key("rv", vi_name(line.vi), row_fields, row_items, &line.path[..end])
        }
        LabelScope::Subtotal => label_path_key("rs", vi_name(line.vi), row_fields, row_items, &line.path),
        LabelScope::Grand => label_path_key("rg", vi_name(line.vi), row_fields, row_items, &[]),
    }
}

fn write_headers(
    g: &mut Grid,
    input: HeaderInput<'_>,
    toggles: &mut Vec<PivotToggle>,
    label_keys: &mut HashMap<(u32, u32), String>,
) -> Result<(), String> {
    let HeaderInput {
        vals,
        row_fields,
        col_fields,
        col_items,
        col_fmts,
        vpos,
        cvpos,
        data_cols,
        specs,
        row_levels,
        compact,
        on_rows,
        k,
        l,
        headers_on,
        row_caption,
        data_caption,
        col_caption,
        grand_caption,
        classic,
        show_values_row,
    } = input;
    let val_name = |vi: usize| vals.get(vi).map(|(_, v)| v.name.clone()).unwrap_or_default();
    let set_hdr = |g: &mut Grid, keys: &mut HashMap<(u32, u32), String>, r: usize, c: usize, role: &str, v: Value| {
        if let Some(key) = header_label_key(role, &v) {
            keys.insert((r as u32, c as u32), key);
        }
        g.set(r, c, v, CellKind::Header, 0, None);
    };
    let row_header = |g: &mut Grid, keys: &mut HashMap<(u32, u32), String>, r: usize| {
        if row_levels == 0 || !headers_on {
            return;
        }
        if compact {
            set_hdr(g, keys, r, 0, "r", Value::text(row_caption.unwrap_or("Row Labels")));
        } else {
            // One column per row field, Σ Values (its caption, "Values" by default) at its place.
            let mut names: Vec<&str> = row_fields.iter().map(|f| f.header()).collect();
            if let Some(p) = vpos {
                names.insert(p.min(names.len()), data_caption.unwrap_or("Values"));
            }
            for (i, name) in names.into_iter().enumerate() {
                set_hdr(g, keys, r, i, "r", Value::text(name));
            }
        }
    };

    // ---- header rows
    if col_fields.is_empty() {
        let classic = classic && !compact && k == 1 && headers_on;
        if classic {
            let r = g.push_row(RowKind::Header)?;
            set_hdr(g, label_keys, r, 0, "v", Value::text(val_name(0)));
        }
        if !compact && k > 1 && !on_rows && show_values_row && headers_on {
            let r = g.push_row(RowKind::Header)?;
            set_hdr(g, label_keys, r, l, "v", Value::text(data_caption.unwrap_or("Values")));
        }
        if headers_on || k > 0 {
            let r = g.push_row(RowKind::Header)?;
            row_header(g, label_keys, r);
            for (j, (_, vi)) in data_cols.iter().enumerate() {
                match vi {
                    Some(vi) => {
                        let caption = if classic { "Total".to_string() } else { val_name(*vi) };
                        set_hdr(g, label_keys, r, l + j, "v", Value::text(caption));
                    }
                    None if on_rows => set_hdr(g, label_keys, r, l + j, "v", Value::text("Total")),
                    None => {}
                }
            }
        }
    } else {
        if headers_on {
            let cap = g.push_row(RowKind::Header)?;
            if l > 0 && k == 1 {
                set_hdr(g, label_keys, cap, 0, "v", Value::text(val_name(0)));
            }
            let caption = if compact || col_fields.len() > 1 {
                col_caption.unwrap_or("Column Labels").to_string()
            } else {
                col_fields.first().map(|f| f.header().to_string()).unwrap_or_default()
            };
            set_hdr(g, label_keys, cap, l, "c", Value::text(caption));
        }
        let levels = col_fields.len() + usize::from(cvpos.is_some());
        let first_level = g.rows.len();
        for _ in 0..levels {
            g.push_row(RowKind::Header)?;
        }
        let mut prev: Option<(&ColSpec, Option<usize>)> = None;
        for (j, (si, vi)) in data_cols.iter().enumerate() {
            let Some(spec) = specs.get(*si) else { continue };
            let c = l + j;
            match spec.kind {
                ColKind::Leaf => {
                    for lv in 0..levels {
                        if cvpos == Some(lv) {
                            let Some(vi) = vi else { continue };
                            let same = prev.is_some_and(|(p, pvi)| {
                                p.kind != ColKind::Grand && pvi == Some(*vi) && p.path.get(..lv) == spec.path.get(..lv) && lv + 1 < levels
                            });
                            if !same {
                                let name = val_name(*vi);
                                let end = lv.min(spec.path.len());
                                label_keys.insert(
                                    ((first_level + lv) as u32, c as u32),
                                    label_path_key("cv", Some(&name), col_fields, col_items, &spec.path[..end]),
                                );
                                g.set(first_level + lv, c, Value::text(name), CellKind::ColLabel, 0, None);
                            }
                        } else {
                            let fi = if cvpos.is_some_and(|p| lv > p) { lv - 1 } else { lv };
                            let Some(&it) = spec.path.get(fi) else { continue };
                            let same = prev.is_some_and(|(p, pvi)| {
                                p.kind != ColKind::Grand
                                    && p.path.get(..=fi) == spec.path.get(..=fi)
                                    && (!cvpos.is_some_and(|cp| lv > cp) || pvi == *vi)
                            });
                            if !same {
                                let Some(item) = col_items.get(fi).and_then(|f| f.get(it)) else { continue };
                                let fmt = if item.formatted && item.caption.is_none() { col_fmts.get(fi).cloned() } else { None };
                                let v_name = cvpos.is_some_and(|cp| lv > cp).then(|| vi.map(val_name)).flatten();
                                label_keys.insert(
                                    ((first_level + lv) as u32, c as u32),
                                    label_path_key("cl", v_name.as_deref(), col_fields, col_items, &spec.path[..=fi]),
                                );
                                g.set(first_level + lv, c, item.shown_value(), CellKind::ColLabel, 0, fmt);
                                if fi + 1 < col_fields.len() {
                                    let field = col_fields[fi];
                                    let collapsed = is_collapsed(field, &item.label);
                                    if collapsed || spec.path.len() > fi + 1 {
                                        toggles.push(PivotToggle {
                                            row: (first_level + lv) as u32,
                                            col: c as u32,
                                            field: field.source_col.clone(),
                                            item: item.label.clone(),
                                            collapsed,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                ColKind::Subtotal => {
                    let fi = spec.path.len().saturating_sub(1);
                    let values_above = cvpos.is_some_and(|p| p <= fi);
                    let lv = fi + usize::from(values_above);
                    let label = spec.path.last().and_then(|it| col_items.get(fi).map(|f| f.shown_label(*it))).unwrap_or_default();
                    let text = match vi {
                        Some(vi) if k > 1 && !values_above => caption(&label, &val_name(*vi)),
                        _ => caption(&label, "Total"),
                    };
                    let v_name = vi.filter(|_| k > 1).map(val_name);
                    label_keys
                        .insert(((first_level + lv) as u32, c as u32), label_path_key("cs", v_name.as_deref(), col_fields, col_items, &spec.path));
                    g.set(first_level + lv, c, Value::text(text), CellKind::ColLabel, 0, None);
                }
                ColKind::Grand => {
                    let text = match vi {
                        Some(vi) if k > 1 => format!("Total {}", val_name(*vi)),
                        _ => grand_caption.to_string(),
                    };
                    let v_name = vi.filter(|_| k > 1).map(val_name);
                    label_keys.insert((first_level as u32, c as u32), label_path_key("cg", v_name.as_deref(), col_fields, col_items, &[]));
                    g.set(first_level, c, Value::text(text), CellKind::ColLabel, 0, None);
                }
            }
            prev = Some((spec, *vi));
        }
        let last = g.rows.len() - 1;
        row_header(g, label_keys, last);
    }

    Ok(())
}
struct AxisCalcItems {
    set: CalcItemSet,
    /// Visible (non-filtered) calculated items: `(interned item id, index in set)`.
    visible: Vec<(u32, usize)>,
    /// Fast lookup from interned item id to index in `set`.
    by_id: HashMap<u32, usize>,
}

fn build_axis_calc_items(input: &AggregateInput<'_>, axis: &[(usize, &PivotField)], axis_items: &mut [FieldItems]) -> Vec<Option<AxisCalcItems>> {
    if input.pt.calculated_items.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(axis.len());
    for ((col, field), fi) in axis.iter().zip(axis_items.iter_mut()) {
        if field.date_group != PivotDateGroup::None || !input.pt.calculated_items.iter().any(|c| c.field.eq_ignore_ascii_case(&field.source_col)) {
            out.push(None);
            continue;
        }
        let source_labels = distinct_labels(input.wb, input.src, *col, PivotDateGroup::None, 100_000);
        let set = CalcItemSet::new(input.pt, &field.source_col, &source_labels);
        if set.is_empty() {
            out.push(None);
            continue;
        }
        let source_lower: HashSet<String> = source_labels.iter().map(|s| s.trim().to_lowercase()).collect();
        let mut visible = Vec::new();
        let mut by_id = HashMap::new();
        for (ci_idx, name) in set.names().iter().enumerate() {
            if source_lower.contains(&name.trim().to_lowercase()) {
                continue;
            }
            let v = Value::text(name.as_str());
            let passes_filter = input.filters.iter().zip(input.filter_fmts).zip(input.filter_sets).all(|(((fc, _, group, _), fmt), selected)| {
                if *fc != *col || *group != PivotDateGroup::None {
                    return true;
                }
                let Some(selected) = selected else { return true };
                selects(selected, input.wb, &v, PivotDateGroup::None, fmt.display_code(input.wb.region))
            });
            let passes_label = input.label_filters.iter().all(|(lc, lf, group, fmt)| {
                if *lc != *col || *group != PivotDateGroup::None {
                    return true;
                }
                label_passes(lf, input.wb, &v, PivotDateGroup::None, fmt.display_code(input.wb.region))
            });
            if passes_filter
                && passes_label
                && let Some(id) = fi.intern_calc_item(name, input.src.rows.len().saturating_add(ci_idx))
            {
                visible.push((id, ci_idx));
                by_id.insert(id, ci_idx);
            }
        }
        out.push(Some(AxisCalcItems { set, visible, by_id }));
    }
    out
}

fn expand_calc_paths(axis_set: &mut HashSet<Vec<u32>>, calc: &[Option<AxisCalcItems>]) -> Result<(), String> {
    for (d, aci) in calc.iter().enumerate() {
        let Some(aci) = aci else { continue };
        if aci.visible.is_empty() {
            continue;
        }
        let existing: Vec<Vec<u32>> = axis_set.iter().cloned().collect();
        let mut added: Vec<Vec<u32>> = Vec::new();
        if existing.is_empty() && calc.len() == 1 {
            for &(cid, _) in &aci.visible {
                added.push(vec![cid]);
            }
        }
        for path in &existing {
            if path.len() <= d {
                continue;
            }
            for &(cid, _) in &aci.visible {
                let mut next = path.clone();
                next[d] = cid;
                added.push(next);
            }
            if axis_set.len().saturating_add(added.len()) > MAX_ACCUMULATORS {
                return Err("The PivotTable report is too large.".into());
            }
        }
        axis_set.extend(added);
    }
    Ok(())
}

fn has_visible_calc_from(calc: &[Option<AxisCalcItems>], from_depth: usize) -> bool {
    calc.get(from_depth..).is_some_and(|s| s.iter().any(|c| c.as_ref().is_some_and(|a| !a.visible.is_empty())))
}

/// Maps each visible source prefix on an axis to its sorted, deduplicated visible source child item ids.
fn build_source_children(axis_set: &HashSet<Vec<u32>>) -> HashMap<Vec<u32>, Vec<u32>> {
    let mut by_prefix: HashMap<Vec<u32>, Vec<u32>> = HashMap::new();
    for path in axis_set {
        for d in 0..path.len() {
            by_prefix.entry(path[..d].to_vec()).or_default().push(path[d]);
        }
    }
    for children in by_prefix.values_mut() {
        children.sort_unstable();
        children.dedup();
    }
    by_prefix
}

fn combine_total(func: PivotFunc, base: Option<Value>, extras: Vec<Value>) -> Option<Value> {
    if extras.is_empty() {
        return base;
    }
    match func {
        PivotFunc::Sum => {
            let mut acc = match base {
                Some(Value::Error(e)) => return Some(Value::Error(e)),
                Some(Value::Number(n)) => Some(n),
                _ => None,
            };
            for v in extras {
                match v {
                    Value::Error(e) => return Some(Value::Error(e)),
                    Value::Number(n) => acc = Some(acc.unwrap_or(0.0) + n),
                    _ => {}
                }
            }
            acc.map(Value::number).or(base)
        }
        PivotFunc::Max => {
            let mut acc = match base {
                Some(Value::Error(e)) => return Some(Value::Error(e)),
                Some(Value::Number(n)) => Some(n),
                _ => None,
            };
            for v in extras {
                match v {
                    Value::Error(e) => return Some(Value::Error(e)),
                    Value::Number(n) => acc = Some(acc.map_or(n, |cur| cur.max(n))),
                    _ => {}
                }
            }
            acc.map(Value::number).or(base)
        }
        PivotFunc::Min => {
            let mut acc = match base {
                Some(Value::Error(e)) => return Some(Value::Error(e)),
                Some(Value::Number(n)) => Some(n),
                _ => None,
            };
            for v in extras {
                match v {
                    Value::Error(e) => return Some(Value::Error(e)),
                    Value::Number(n) => acc = Some(acc.map_or(n, |cur| cur.min(n))),
                    _ => {}
                }
            }
            acc.map(Value::number).or(base)
        }
        PivotFunc::Product => {
            let mut acc = match base {
                Some(Value::Error(e)) => return Some(Value::Error(e)),
                Some(Value::Number(n)) => Some(n),
                _ => None,
            };
            for v in extras {
                match v {
                    Value::Error(e) => return Some(Value::Error(e)),
                    Value::Number(n) => acc = Some(acc.map_or(n, |cur| cur * n)),
                    _ => {}
                }
            }
            acc.map(Value::number).or(base)
        }
        _ => base,
    }
}

type CalcMemoKey = (Vec<u32>, Vec<u32>, usize, bool);

/// Maximum recursive depth of `ValueLookup::get_inner` across calculated items and nested totals.
const MAX_CALC_DEPTH: usize = 128;

struct ValueLookup<'a> {
    wb: &'a Workbook,
    source: &'a Source,
    calc: &'a CalcSet,
    vals: &'a [(ValSrc, &'a PivotValue)],
    extra: &'a [usize],
    aggs: &'a AggMap,
    value_count: usize,
    row_items: &'a [FieldItems],
    col_items: &'a [FieldItems],
    row_calc: &'a [Option<AxisCalcItems>],
    col_calc: &'a [Option<AxisCalcItems>],
    row_children: &'a HashMap<Vec<u32>, Vec<u32>>,
    col_children: &'a HashMap<Vec<u32>, Vec<u32>>,
    has_calc_items: bool,
    calc_memo: std::cell::RefCell<HashMap<CalcMemoKey, Option<Value>>>,
    calc_active: std::cell::RefCell<HashSet<CalcMemoKey>>,
}

impl ValueLookup<'_> {
    fn raw_agg(&self, row_path: &[u32], col_path: &[u32], value_index: usize) -> Option<Value> {
        let (source, definition) = self.vals.get(value_index)?;
        let accumulators = self.aggs.get(&(row_path.to_vec(), col_path.to_vec()))?;
        match source {
            ValSrc::Col(_) => accumulators.get(value_index).map(|acc| acc.result(definition.func)),
            ValSrc::Calc(index) => {
                let sum = |name: &str| -> Value {
                    self.source
                        .col(name)
                        .and_then(|column| self.extra.iter().position(|extra_column| *extra_column == column))
                        .and_then(|index| accumulators.get(self.value_count + index))
                        .map(|acc| match acc.result(PivotFunc::Sum) {
                            Value::Empty => Value::Number(0.0),
                            v => v,
                        })
                        .unwrap_or(Value::Number(0.0))
                };
                Some(self.calc.value(self.wb, *index, &sum))
            }
        }
    }

    fn get(&self, row_path: &[u32], col_path: &[u32], value_index: usize) -> Option<Value> {
        if !self.has_calc_items {
            return self.raw_agg(row_path, col_path, value_index);
        }
        self.get_inner(row_path, col_path, value_index, true)
    }

    fn get_inner(&self, row_path: &[u32], col_path: &[u32], value_index: usize, include_row_totals: bool) -> Option<Value> {
        let key = (row_path.to_vec(), col_path.to_vec(), value_index, include_row_totals);
        if let Some(cached) = self.calc_memo.borrow().get(&key) {
            return cached.clone();
        }
        {
            let mut active = self.calc_active.borrow_mut();
            if active.len() >= MAX_CALC_DEPTH || !active.insert(key.clone()) {
                return Some(Value::Error(CellError::Ref));
            }
        }
        let result = self.eval_inner(row_path, col_path, value_index, include_row_totals);
        self.calc_active.borrow_mut().remove(&key);
        self.calc_memo.borrow_mut().insert(key, result.clone());
        result
    }

    fn eval_inner(&self, row_path: &[u32], col_path: &[u32], value_index: usize, include_row_totals: bool) -> Option<Value> {
        // 1. Row calculated item on `row_path`.
        for (d, &item) in row_path.iter().enumerate() {
            if let Some(Some(aci)) = self.row_calc.get(d)
                && let Some(&ci_idx) = aci.by_id.get(&item)
            {
                let fi = self.row_items.get(d)?;
                let val = aci.set.value(self.wb, ci_idx, &|ref_name| {
                    let Some(ref_id) = fi.find(ref_name, None) else { return Value::Empty };
                    let mut sub = row_path.to_vec();
                    sub[d] = ref_id;
                    self.get_inner(&sub, col_path, value_index, true).unwrap_or(Value::Empty)
                });
                return Some(val);
            }
        }
        // 2. Column calculated item on `col_path`.
        for (d, &item) in col_path.iter().enumerate() {
            if let Some(Some(aci)) = self.col_calc.get(d)
                && let Some(&ci_idx) = aci.by_id.get(&item)
            {
                let fi = self.col_items.get(d)?;
                let val = aci.set.value(self.wb, ci_idx, &|ref_name| {
                    let Some(ref_id) = fi.find(ref_name, None) else { return Value::Empty };
                    let mut sub = col_path.to_vec();
                    sub[d] = ref_id;
                    self.get_inner(row_path, &sub, value_index, include_row_totals).unwrap_or(Value::Empty)
                });
                return Some(val);
            }
        }
        let (source, definition) = self.vals.get(value_index)?;
        let total_func = match source {
            ValSrc::Col(_) => definition.func,
            ValSrc::Calc(_) => PivotFunc::Sum,
        };
        // 3. Subtotal / Grand Total over row levels containing calculated items.
        if include_row_totals && has_visible_calc_from(self.row_calc, row_path.len()) {
            let base = self.get_inner(row_path, col_path, value_index, false);
            let mut extras = Vec::new();
            self.collect_axis_calc_extras(true, row_path, col_path, value_index, &mut extras);
            return combine_total(total_func, base, extras);
        }
        // 4. Subtotal / Grand Total over column levels containing calculated items.
        if has_visible_calc_from(self.col_calc, col_path.len()) {
            let base = self.raw_agg(row_path, col_path, value_index);
            let mut extras = Vec::new();
            self.collect_axis_calc_extras(false, row_path, col_path, value_index, &mut extras);
            return combine_total(total_func, base, extras);
        }
        self.raw_agg(row_path, col_path, value_index)
    }

    /// Collects the evaluated values of visible calculated items nested beneath a subtotal/Grand
    /// Total prefix on rows (`on_rows == true`) or columns (`on_rows == false`).
    fn collect_axis_calc_extras(&self, on_rows: bool, row_path: &[u32], col_path: &[u32], value_index: usize, out: &mut Vec<Value>) {
        let (prefix, calc, children) =
            if on_rows { (row_path, self.row_calc, self.row_children) } else { (col_path, self.col_calc, self.col_children) };
        let d = prefix.len();
        if let Some(Some(aci)) = calc.get(d) {
            for &(cid, _) in &aci.visible {
                let mut p = prefix.to_vec();
                p.push(cid);
                let v = if on_rows { self.get_inner(&p, col_path, value_index, true) } else { self.get_inner(row_path, &p, value_index, false) };
                if let Some(v) = v {
                    out.push(v);
                }
            }
        }
        if has_visible_calc_from(calc, d + 1)
            && let Some(items) = children.get(prefix)
        {
            for &item in items {
                let mut p = prefix.to_vec();
                p.push(item);
                if on_rows {
                    self.collect_axis_calc_extras(true, &p, col_path, value_index, out);
                } else {
                    self.collect_axis_calc_extras(false, row_path, &p, value_index, out);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BaseAxis {
    Row(usize),
    Col(usize),
}

fn resolve_base_axis(
    base_field: Option<&PivotBaseField>,
    row_fields: &[&PivotField],
    col_fields: &[&PivotField],
) -> Result<Option<BaseAxis>, CellError> {
    let Some(bf) = base_field.filter(|bf| !bf.source_col.trim().is_empty()) else {
        if !row_fields.is_empty() {
            return Ok(Some(BaseAxis::Row(0)));
        }
        if !col_fields.is_empty() {
            return Ok(Some(BaseAxis::Col(0)));
        }
        return Ok(None);
    };
    let name = bf.source_col.trim();
    let matches = |f: &&PivotField| f.source_col.eq_ignore_ascii_case(name) && f.date_group == bf.date_group;
    if let Some(d) = row_fields.iter().position(matches) {
        return Ok(Some(BaseAxis::Row(d)));
    }
    if let Some(d) = col_fields.iter().position(matches) {
        return Ok(Some(BaseAxis::Col(d)));
    }
    Err(CellError::NA)
}

struct ShowContext<'a> {
    row_path: &'a [u32],
    col_path: &'a [u32],
    value_index: usize,
    row_fields: &'a [&'a PivotField],
    col_fields: &'a [&'a PivotField],
    row_siblings: &'a HashMap<Vec<u32>, Vec<u32>>,
    col_siblings: &'a HashMap<Vec<u32>, Vec<u32>>,
    cache: &'a ShowCache,
}

fn number(value: &Option<Value>) -> Option<f64> {
    value.as_ref().and_then(Value::as_f64)
}

fn ratio(a: Value, b: Option<Value>) -> Value {
    match (a, b) {
        (Value::Error(error), _) => Value::Error(error),
        (_, Some(Value::Error(error))) => Value::Error(error),
        (Value::Number(_), Some(Value::Number(0.0))) => Value::Error(CellError::Div0),
        (Value::Number(x), Some(Value::Number(y))) => Value::number(x / y),
        (value, _) => value,
    }
}

/// What Running Total and Rank need from other cells, computed once per sibling slice instead of
/// once per displayed value (which rescanned the whole set every time).
/// `(base axis, prefix before base field, suffix after base field, other-axis path, value index)`.
type ShowKey = (BaseAxis, Vec<u32>, Vec<u32>, Vec<u32>, usize);
/// Cumulative values sorted by base-field item position.
type RunningTotals = Vec<(usize, Value)>;
/// Items at `base_axis` depth that have an aggregate for `(prefix, suffix, other_path)`.
type ItemsBySlice = HashMap<(Vec<u32>, Vec<u32>, Vec<u32>), Vec<u32>>;
/// Sibling display positions indexed by `(prefix, item)` for one `BaseAxis`.
type AxisPositions = HashMap<Vec<u32>, HashMap<u32, usize>>;

#[derive(Default)]
struct ShowCache {
    /// Ranked values' peer numbers, sorted ascending without repeats.
    ranks: std::cell::RefCell<HashMap<ShowKey, Vec<f64>>>,
    /// Cumulative running totals sorted by base-field item position.
    running: std::cell::RefCell<HashMap<ShowKey, RunningTotals>>,
    /// Per base axis: sibling display positions by prefix.
    positions: std::cell::RefCell<HashMap<BaseAxis, AxisPositions>>,
    /// Per base axis: items present for `(prefix, suffix, other_path)` in display order, built
    /// once from the report's aggregates so nested running totals and ranks visit only present
    /// intersections.
    items_by_slice: std::cell::RefCell<HashMap<BaseAxis, ItemsBySlice>>,
}

fn build_positions(d: usize, siblings: &HashMap<Vec<u32>, Vec<u32>>) -> AxisPositions {
    siblings
        .iter()
        .filter(|(p, _)| p.len() == d)
        .map(|(p, items)| (p.clone(), items.iter().enumerate().rev().map(|(at, item)| (*item, at)).collect()))
        .collect()
}

fn build_slice_index(axis: BaseAxis, lookup: &ValueLookup<'_>, positions: &AxisPositions) -> ItemsBySlice {
    let (on_rows, d) = match axis {
        BaseAxis::Row(d) => (true, d),
        BaseAxis::Col(d) => (false, d),
    };
    let mut map = ItemsBySlice::new();
    for (row, col) in lookup.aggs.keys() {
        let (this, other) = if on_rows { (row, col) } else { (col, row) };
        if this.len() <= d {
            continue;
        }
        let prefix = &this[..d];
        let item = this[d];
        let suffix = &this[d + 1..];
        if positions.get(prefix).is_some_and(|pos| pos.contains_key(&item)) {
            map.entry((prefix.to_vec(), suffix.to_vec(), other.clone())).or_default().push(item);
        }
    }
    for ((prefix, _, _), items) in &mut map {
        if let Some(pos) = positions.get(prefix.as_slice()) {
            items.sort_by_key(|item| pos.get(item).copied().unwrap_or(usize::MAX));
        }
    }
    map
}

fn peer_raw(axis: BaseAxis, prefix: &[u32], item: u32, suffix: &[u32], other: &[u32], value_index: usize, lookup: &ValueLookup<'_>) -> Option<Value> {
    let mut path = Vec::with_capacity(prefix.len() + 1 + suffix.len());
    path.extend_from_slice(prefix);
    path.push(item);
    path.extend_from_slice(suffix);
    match axis {
        BaseAxis::Row(_) => lookup.get(&path, other, value_index),
        BaseAxis::Col(_) => lookup.get(other, &path, value_index),
    }
}

fn peer_value(axis: BaseAxis, prefix: &[u32], item: u32, suffix: &[u32], other: &[u32], value_index: usize, lookup: &ValueLookup<'_>) -> Option<f64> {
    number(&peer_raw(axis, prefix, item, suffix, other, value_index, lookup))
}

fn running_total(definition: &PivotValue, _raw: Value, lookup: &ValueLookup<'_>, context: &ShowContext<'_>) -> Value {
    let axis = match resolve_base_axis(definition.base_field.as_ref(), context.row_fields, context.col_fields) {
        Ok(Some(axis)) => axis,
        Ok(None) => return Value::Empty,
        Err(err) => return Value::Error(err),
    };
    let (this_path, other_path, d, siblings) = match axis {
        BaseAxis::Row(d) => (context.row_path, context.col_path, d, context.row_siblings),
        BaseAxis::Col(d) => (context.col_path, context.row_path, d, context.col_siblings),
    };
    if this_path.len() <= d {
        return Value::Empty;
    }
    let prefix = &this_path[..d];
    let me = this_path[d];
    let suffix = &this_path[d + 1..];
    let mut pos_cache = context.cache.positions.borrow_mut();
    let positions = pos_cache.entry(axis).or_insert_with(|| build_positions(d, siblings));
    let Some(&me_pos) = positions.get(prefix).and_then(|m| m.get(&me)) else {
        return Value::Empty;
    };
    let mut cache = context.cache.running.borrow_mut();
    let entries = cache.entry((axis, prefix.to_vec(), suffix.to_vec(), other_path.to_vec(), context.value_index)).or_insert_with(|| {
        let mut total = 0.0;
        let mut entries = Vec::new();
        let mut step = |item_pos: usize, item: u32| -> bool {
            match peer_raw(axis, prefix, item, suffix, other_path, context.value_index, lookup) {
                Some(Value::Number(value)) => {
                    total += value;
                    entries.push((item_pos, Value::number(total)));
                    true
                }
                Some(Value::Error(e)) => {
                    entries.push((item_pos, Value::Error(e)));
                    false
                }
                _ => true,
            }
        };
        if suffix.is_empty() || lookup.has_calc_items {
            for (item_pos, &item) in siblings.get(prefix).into_iter().flatten().enumerate() {
                if !step(item_pos, item) {
                    break;
                }
            }
        } else {
            let mut index = context.cache.items_by_slice.borrow_mut();
            let by_slice = index.entry(axis).or_insert_with(|| build_slice_index(axis, lookup, positions));
            let pref_pos = positions.get(prefix);
            for &item in by_slice.get(&(prefix.to_vec(), suffix.to_vec(), other_path.to_vec())).into_iter().flatten() {
                let Some(&item_pos) = pref_pos.and_then(|m| m.get(&item)) else { continue };
                if !step(item_pos, item) {
                    break;
                }
            }
        }
        entries
    });
    let idx = entries.partition_point(|(p, _)| *p <= me_pos);
    if idx == 0 { Value::Empty } else { entries[idx - 1].1.clone() }
}

fn ranked_value(definition: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, context: &ShowContext<'_>) -> Value {
    let axis = match resolve_base_axis(definition.base_field.as_ref(), context.row_fields, context.col_fields) {
        Ok(Some(axis)) => axis,
        Ok(None) => return Value::Empty,
        Err(err) => return Value::Error(err),
    };
    let (this_path, other_path, d, siblings) = match axis {
        BaseAxis::Row(d) => (context.row_path, context.col_path, d, context.row_siblings),
        BaseAxis::Col(d) => (context.col_path, context.row_path, d, context.col_siblings),
    };
    if this_path.len() <= d {
        return Value::Empty;
    }
    let Some(me) = raw.as_f64() else { return raw };
    let prefix = &this_path[..d];
    let suffix = &this_path[d + 1..];
    let mut cache = context.cache.ranks.borrow_mut();
    let sorted = cache.entry((axis, prefix.to_vec(), suffix.to_vec(), other_path.to_vec(), context.value_index)).or_insert_with(|| {
        let mut all: Vec<f64> = if suffix.is_empty() || lookup.has_calc_items {
            siblings
                .get(prefix)
                .into_iter()
                .flatten()
                .filter_map(|&item| peer_value(axis, prefix, item, suffix, other_path, context.value_index, lookup))
                .collect()
        } else {
            let mut pos_cache = context.cache.positions.borrow_mut();
            let positions = pos_cache.entry(axis).or_insert_with(|| build_positions(d, siblings));
            let mut index = context.cache.items_by_slice.borrow_mut();
            let by_slice = index.entry(axis).or_insert_with(|| build_slice_index(axis, lookup, positions));
            by_slice
                .get(&(prefix.to_vec(), suffix.to_vec(), other_path.to_vec()))
                .into_iter()
                .flatten()
                .filter_map(|&item| peer_value(axis, prefix, item, suffix, other_path, context.value_index, lookup))
                .collect()
        };
        all.sort_by(f64::total_cmp);
        all.dedup();
        all
    });
    // Excel's ranks are dense: ties share a rank and the next value takes the next one
    // (5, 4, 3, 3, 4 rank 1, 2, 3, 3, 2), so count the distinct larger values.
    let larger = sorted.len() - sorted.partition_point(|value| *value <= me);
    Value::number(larger as f64 + 1.0)
}

fn show_value(definition: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, context: &ShowContext<'_>) -> Value {
    match definition.show_as {
        PivotShowAs::Normal => raw,
        PivotShowAs::PercentOfGrandTotal => ratio(raw, lookup.get(&[], &[], context.value_index)),
        PivotShowAs::PercentOfColumnTotal => ratio(raw, lookup.get(&[], context.col_path, context.value_index)),
        PivotShowAs::PercentOfRowTotal => ratio(raw, lookup.get(context.row_path, &[], context.value_index)),
        PivotShowAs::RunningTotal => running_total(definition, raw, lookup, context),
        PivotShowAs::Rank => ranked_value(definition, raw, lookup, context),
    }
}

type ReportFilter<'a> = (usize, &'a PivotFilter, PivotDateGroup, bool);

fn report_filters<'a>(pt: &'a PivotTable, src: &Source) -> Vec<ReportFilter<'a>> {
    let on_axis = |name: &str| pt.rows.iter().chain(pt.columns.iter()).any(|f| f.source_col.eq_ignore_ascii_case(name));
    pt.filters
        .iter()
        .filter_map(|filter| {
            let column = src.col(&filter.source_col)?;
            let group = pt.filter_group(filter);
            Some((column, filter, group, !on_axis(&filter.source_col) && !filter.hidden))
        })
        .collect()
}

fn report_filter_caption(
    wb: &Workbook,
    src: &Source,
    (col, filter, group, _): ReportFilter<'_>,
    fmt: &NumFmt,
    sel: Option<&FilterSelection>,
) -> String {
    let Some(s) = sel else {
        return "(All)".to_string();
    };
    if s.is_empty() {
        return "(None)".to_string();
    }
    if s.len() == 1 {
        if let Some(label) = filter.selected.as_deref().and_then(|v| v.first()) {
            return label.clone();
        }
        let code = fmt.display_code(wb.region);
        if let Some(label) = src.rows.iter().find_map(|rec| {
            let v = rec.get(col).unwrap_or(&Value::Empty);
            selects(s, wb, v, group, code).then(|| item_label(wb, v, group, code))
        }) {
            return label;
        }
    }
    if !src.rows.is_empty() {
        let code = fmt.display_code(wb.region);
        if src.rows.iter().all(|rec| selects(s, wb, rec.get(col).unwrap_or(&Value::Empty), group, code)) {
            return "(All)".to_string();
        }
    }
    "(Multiple Items)".to_string()
}

fn values_position(pt: &PivotTable, src: &Source, value_count: usize) -> Option<usize> {
    if !pt.values_on_rows || value_count <= 1 {
        return None;
    }
    let position = pt.values_position.unwrap_or(pt.rows.len());
    Some(pt.rows.iter().take(position).filter(|field| src.col(&field.source_col).is_some()).count())
}

fn col_values_position(pt: &PivotTable, src: &Source, value_count: usize) -> Option<usize> {
    if pt.values_on_rows || value_count <= 1 {
        return None;
    }
    let position = pt.values_position.unwrap_or(pt.columns.len());
    Some(pt.columns.iter().take(position).filter(|field| src.col(&field.source_col).is_some()).count())
}

fn calculated_source_columns(vals: &[(ValSrc, &PivotValue)], calc: &CalcSet, src: &Source) -> Vec<usize> {
    let mut columns = Vec::new();
    for (source, _) in vals {
        let ValSrc::Calc(index) = source else { continue };
        for name in calc.source_refs(*index) {
            if let Some(column) = src.col(&name)
                && !columns.contains(&column)
            {
                columns.push(column);
            }
        }
    }
    columns
}

fn data_columns(specs: &[ColSpec], has_column_fields: bool, on_rows: bool, value_count: usize) -> Result<Vec<(usize, Option<usize>)>, String> {
    let mut columns = Vec::new();
    for (spec_index, spec) in specs.iter().enumerate() {
        if on_rows {
            columns.push((spec_index, None));
        } else if value_count == 0 {
            if has_column_fields {
                columns.push((spec_index, None));
            }
        } else if let Some(vi) = spec.vi {
            columns.push((spec_index, Some(vi)));
        } else {
            columns.extend((0..value_count).map(|value_index| (spec_index, Some(value_index))));
        }
        if columns.len() > MAX_COLS as usize {
            return Err("The PivotTable report will not fit on the sheet.".into());
        }
    }
    Ok(columns)
}

/// The value of the `vi`th value field from one group's accumulators (`accs`): its summary, or a
/// calculated field evaluated on the group's sums.
fn acc_value(input: &AggregateInput<'_>, calc: &CalcSet, accs: &[Acc], vi: usize) -> Option<Value> {
    let (vs, v) = input.vals.get(vi)?;
    match vs {
        ValSrc::Col(_) => accs.get(vi).map(|a| a.result(v.func)),
        ValSrc::Calc(i) => {
            let k = input.vals.len();
            let sum = |name: &str| -> Value {
                input
                    .src
                    .col(name)
                    .and_then(|c| input.extra.iter().position(|x| *x == c))
                    .and_then(|j| accs.get(k + j))
                    .map(|a| match a.result(PivotFunc::Sum) {
                        Value::Empty => Value::Number(0.0),
                        v => v,
                    })
                    .unwrap_or(Value::Number(0.0))
            };
            Some(calc.value(input.wb, *i, &sum))
        }
    }
}

/// The items, of one group of an axis field's items, that pass the value filter `f`, given each
/// item's value (`None` when it isn't a number, which fails every test). Top 10 ranks by value,
/// then in item order, and keeps every item tied with the last one it needs, as Excel does.
fn value_filter_items(f: &PivotValueFilter, items: Vec<(u32, Option<f64>)>) -> Vec<u32> {
    use gridcraft_model::PivotValueOp as Op;
    // Between takes its bounds in either order.
    let (lo, hi) = {
        let v2 = f.value2.unwrap_or(f.value);
        (f.value.min(v2), f.value.max(v2))
    };
    let between = |v: f64| v >= lo && v <= hi;
    let test = |v: f64| match f.op {
        Op::Equal => v == f.value,
        Op::NotEqual => v != f.value,
        Op::GreaterThan => v > f.value,
        Op::GreaterThanOrEqual => v >= f.value,
        Op::LessThan => v < f.value,
        Op::LessThanOrEqual => v <= f.value,
        Op::Between => between(v),
        Op::NotBetween => !between(v),
        Op::Count | Op::Percent | Op::Sum => true,
    };
    if !matches!(f.op, Op::Count | Op::Percent | Op::Sum) {
        return items.into_iter().filter(|(_, v)| v.is_some_and(test)).map(|(i, _)| i).collect();
    }
    if !f.value.is_finite() || f.value <= 0.0 {
        return Vec::new();
    }
    let mut ranked: Vec<(u32, f64)> = items.into_iter().filter_map(|(i, v)| Some((i, v?))).collect();
    ranked.sort_by(|a, b| {
        let by_value = a.1.total_cmp(&b.1);
        (if f.bottom { by_value } else { by_value.reverse() }).then(a.0.cmp(&b.0))
    });
    // How many first items the filter needs…
    let needed = if f.op == Op::Count {
        // The `value` first items, or all of them when there are fewer. (A float saturates.)
        (f.value.floor() as usize).min(ranked.len())
    } else {
        // The fewest first items whose values add up to the target: `value` itself, or `value` %
        // of the group's total. A relative tolerance keeps 10 % of 30 from wanting more than 3.
        let target = if f.op == Op::Percent { ranked.iter().map(|(_, v)| v).sum::<f64>() * (f.value / 100.0) } else { f.value };
        if !target.is_finite() {
            return Vec::new();
        }
        let reached = |sum: f64| sum >= target - 1e-9 * target.abs().max(1.0);
        let mut sum = 0.0;
        ranked
            .iter()
            .position(|(_, v)| {
                sum += v;
                reached(sum)
            })
            .map_or(ranked.len(), |last| last + 1)
    };
    // …and every item tied with the last of them.
    let Some(&(_, cut)) = needed.checked_sub(1).and_then(|last| ranked.get(last)) else { return Vec::new() };
    ranked.into_iter().enumerate().take_while(|(k, (_, v))| *k < needed || *v == cut).map(|(_, (i, _))| i).collect()
}

/// The records a PivotTable's value filters let through (`None` when it has none that apply): the
/// filters run in turn, Rows fields outer to inner, then Columns fields, and on one field in
/// their evaluation order. Each tests the items of its field within each item of the fields
/// outside it on the same axis, on their totals across the other axis, counting only the records
/// the filters before it let through; the records of the items that fail count in no total.
fn value_filter_keep(input: AggregateInput<'_>, calc: &CalcSet) -> Result<Option<Vec<bool>>, String> {
    // (on Rows, depth on its axis, value field, filter). A filter whose field left Rows and
    // Columns, or whose value field left Values, filters nothing.
    let mut filters: Vec<(bool, usize, usize, &PivotValueFilter)> = input
        .pt
        .value_filters
        .iter()
        .filter_map(|f| {
            let c = input.src.col(&f.source_col)?;
            let on = |axis: &[(usize, &PivotField)]| axis.iter().position(|(ac, af)| *ac == c && af.date_group == PivotDateGroup::None);
            let (on_rows, depth) = match on(input.rows) {
                Some(d) => (true, d),
                None => (false, on(input.cols)?),
            };
            let vi = input.vals.iter().position(|(_, v)| v.name.eq_ignore_ascii_case(&f.value_field))?;
            Some((on_rows, depth, vi, f))
        })
        .collect();
    if filters.is_empty() || input.empty {
        return Ok(None);
    }
    filters.sort_by_key(|(on_rows, depth, _, f)| (!on_rows, *depth, f.eval_order.unwrap_or(-1)));
    let mut keep: Option<Vec<bool>> = None;
    for (on_rows, depth, vi, f) in filters {
        let data = aggregate_source(AggregateInput { keep: keep.as_deref(), record_paths: true, ..input }, &mut None)?;
        // Only visible items (not manually/label-hidden items retained in `aggs` for calculated
        // items) participate in value / Top-N / Top-% / Top-Sum ranking.
        let visible_axis = if on_rows { &data.row_set } else { &data.col_set };
        let visible_prefixes: HashSet<&[u32]> = visible_axis.iter().filter_map(|p| p.get(..=depth)).collect();
        // Each item's value at the filter's depth, by the items outside it (its parent path).
        let mut groups: HashMap<&[u32], Vec<(u32, Option<f64>)>> = HashMap::new();
        for ((rp, cp), accs) in &data.aggs {
            let (path, other) = if on_rows { (rp, cp) } else { (cp, rp) };
            let (Some(&item), true) = (path.get(depth), other.is_empty() && path.len() == depth + 1) else { continue };
            if !visible_prefixes.contains(path.as_slice()) {
                continue;
            }
            let value = acc_value(&input, calc, accs, vi).as_ref().and_then(Value::as_f64);
            groups.entry(&path[..depth]).or_default().push((item, value));
        }
        let mut passed: HashSet<Vec<u32>> = HashSet::new();
        for (parent, items) in groups {
            for item in value_filter_items(f, items) {
                let mut p = parent.to_vec();
                p.push(item);
                passed.insert(p);
            }
        }
        let mut next = vec![false; input.src.rows.len()];
        for (ri, rp, cp) in data.paths.iter().flatten() {
            let path = if on_rows { rp } else { cp };
            if let (Some(slot), Some(prefix)) = (next.get_mut(*ri), path.get(..=depth)) {
                *slot = passed.contains(prefix);
            }
        }
        keep = Some(next);
    }
    Ok(keep)
}

pub(super) fn compute_from(wb: &Workbook, pt: &PivotTable, src: &Source, mut probe: Option<&mut Probe>) -> Result<Output, String> {
    let fmt_of = |c: usize| src.formats.get(c).cloned().unwrap_or_default();
    let rows: Vec<(usize, &PivotField)> = pt.rows.iter().filter_map(|f| src.col(&f.source_col).map(|c| (c, f))).collect();
    let cols: Vec<(usize, &PivotField)> = pt.columns.iter().filter_map(|f| src.col(&f.source_col).map(|c| (c, f))).collect();
    // Value fields: a source column, or a calculated field evaluated on sums (see `pivot_calc`).
    let calc = CalcSet::new(pt, &src.headers);
    let vals: Vec<(ValSrc, &PivotValue)> = pt
        .values
        .iter()
        .filter_map(|v| match src.col(&v.source_col) {
            Some(c) => Some((ValSrc::Col(c), v)),
            None => calc.index(&v.source_col).map(|i| (ValSrc::Calc(i), v)),
        })
        .collect();
    // Source columns summed for the calculated fields, accumulated after the value fields.
    let extra = calculated_source_columns(&vals, &calc, src);
    if rows.len() + cols.len() > MAX_AXIS_FIELDS {
        return Err(format!("A PivotTable can have at most {MAX_AXIS_FIELDS} row and column fields."));
    }
    if vals.len() > MAX_VALUE_FIELDS {
        return Err(format!("A PivotTable can have at most {MAX_VALUE_FIELDS} value fields."));
    }
    let filters = report_filters(pt, src);
    let has_shown_filters = filters.iter().any(|f| f.3);

    let k = vals.len();
    let empty = rows.is_empty() && cols.is_empty() && vals.is_empty();
    // Σ Values in Rows (it exists with two or more value fields): its depth among the row fields
    // found in the source.
    let vpos = values_position(pt, src, k);
    let cvpos = col_values_position(pt, src, k);
    let on_rows = vpos.is_some();
    let row_levels = rows.len() + usize::from(on_rows);
    // ---- aggregate
    let filter_fmts: Vec<_> = filters.iter().map(|f| fmt_of(f.0)).collect();
    let filter_sets: Vec<Option<FilterSelection>> = filters.iter().map(|(_, field, _, _)| FilterSelection::from_filter(field)).collect();
    let col_collapsed: Vec<HashSet<String>> = cols.iter().map(|(_, f)| f.collapsed_items.iter().map(|v| v.to_lowercase()).collect()).collect();
    let field_fmt = |c: usize, f: &PivotField| f.number_format.clone().unwrap_or_else(|| fmt_of(c));
    let row_fmts: Vec<_> = rows.iter().map(|(c, f)| field_fmt(*c, f)).collect();
    let col_fmts: Vec<_> = cols.iter().map(|(c, f)| field_fmt(*c, f)).collect();
    let row_dates: Vec<Vec<bool>> = rows.iter().map(|(c, f)| date_flags(wb, src, *c, f.date_group)).collect();
    let col_dates: Vec<Vec<bool>> = cols.iter().map(|(c, f)| date_flags(wb, src, *c, f.date_group)).collect();
    // A label filter on a field no longer in Rows or Columns filters nothing.
    let label_filters: Vec<_> = pt
        .label_filters
        .iter()
        .filter_map(|lf| {
            let c = src.col(&lf.source_col)?;
            let ((_, f), fmt) = rows.iter().zip(&row_fmts).chain(cols.iter().zip(&col_fmts)).find(|((fc, _), _)| *fc == c)?;
            Some((c, lf, f.date_group, fmt))
        })
        .collect();
    let base = AggregateInput {
        wb,
        pt,
        src,
        rows: &rows,
        cols: &cols,
        vals: &vals,
        extra: &extra,
        filters: &filters,
        filter_fmts: &filter_fmts,
        filter_sets: &filter_sets,
        label_filters: &label_filters,
        col_collapsed: &col_collapsed,
        row_fmts: &row_fmts,
        col_fmts: &col_fmts,
        row_dates: &row_dates,
        col_dates: &col_dates,
        empty,
        keep: None,
        record_paths: false,
    };
    let keep = value_filter_keep(base, &calc)?;
    let aggregate = aggregate_source(AggregateInput { keep: keep.as_deref(), ..base }, &mut probe)?;
    let AggregateData { mut row_items, mut col_items, aggs, mut row_set, mut col_set, col_leaves: _, paths: _ } = aggregate;
    let row_calc = build_axis_calc_items(&base, &rows, &mut row_items);
    let col_calc = build_axis_calc_items(&base, &cols, &mut col_items);
    let has_calc_items = has_visible_calc_from(&row_calc, 0) || has_visible_calc_from(&col_calc, 0);
    let (row_source_children, col_source_children) = if has_calc_items {
        let rc = build_source_children(&row_set);
        let cc = build_source_children(&col_set);
        expand_calc_paths(&mut row_set, &row_calc)?;
        expand_calc_paths(&mut col_set, &col_calc)?;
        (rc, cc)
    } else {
        (HashMap::new(), HashMap::new())
    };

    for (fi, (_, f)) in row_items.iter_mut().zip(rows.iter()) {
        fi.apply(f);
    }
    for (fi, (_, f)) in col_items.iter_mut().zip(cols.iter()) {
        fi.apply(f);
    }

    let lookup = ValueLookup {
        wb,
        source: src,
        calc: &calc,
        vals: &vals,
        extra: &extra,
        aggs: &aggs,
        value_count: k,
        row_items: &row_items,
        col_items: &col_items,
        row_calc: &row_calc,
        col_calc: &col_calc,
        row_children: &row_source_children,
        col_children: &col_source_children,
        has_calc_items,
        calc_memo: std::cell::RefCell::new(HashMap::new()),
        calc_active: std::cell::RefCell::new(HashSet::new()),
    };

    // ---- axes
    let row_fields: Vec<&PivotField> = rows.iter().map(|(_, f)| *f).collect();
    let col_fields: Vec<&PivotField> = cols.iter().map(|(_, f)| *f).collect();
    let row_paths: Vec<&[u32]> = row_set.iter().map(Vec::as_slice).collect();
    let col_paths: Vec<&[u32]> = col_set.iter().map(Vec::as_slice).collect();
    // The other-axis path a sort scope names: its items of the other axis's fields, outer first,
    // up to the first field it doesn't name. A scope naming an item that isn't there sorts by the
    // grand total, as the writer then drops it.
    let scope_path = |f: &PivotField, others: &[(usize, &PivotField)], other_items: &[FieldItems]| -> Vec<u32> {
        let mut path = Vec::new();
        for ((_, o), oi) in others.iter().zip(other_items) {
            let Some(e) = f.sort_scope.iter().find(|e| e.is_of(o)) else { break };
            match oi.find(&e.item, e.item_key.as_deref()) {
                Some(i) => path.push(i),
                None => return Vec::new(),
            }
        }
        path
    };
    let sorting = |f: &PivotField, others: &[(usize, &PivotField)], other_items: &[FieldItems]| {
        let vi = f.sort_by.as_deref().and_then(|n| vals.iter().position(|(_, v)| v.name.eq_ignore_ascii_case(n)))?;
        Some((vi, scope_path(f, others, other_items)))
    };
    let row_value = |p: &[u32], other: &[u32], vi: usize| lookup.get(p, other, vi).as_ref().and_then(Value::as_f64);
    let col_value = |p: &[u32], other: &[u32], vi: usize| lookup.get(other, p, vi).as_ref().and_then(Value::as_f64);
    let row_by = ByValue { fields: row_fields.iter().map(|f| sorting(f, &cols, &col_items)).collect(), value: &row_value };
    let col_by = ByValue { fields: col_fields.iter().map(|f| sorting(f, &rows, &row_items)).collect(), value: &col_value };
    let row_tree = build_tree(&row_paths, 0, &row_fields, &row_items, &row_by);
    let col_tree = build_tree(&col_paths, 0, &col_fields, &col_items, &col_by);
    let mut row_siblings: HashMap<Vec<u32>, Vec<u32>> = HashMap::new();
    collect_siblings(&row_tree, &mut Vec::new(), &mut row_siblings);
    let mut col_siblings: HashMap<Vec<u32>, Vec<u32>> = HashMap::new();
    collect_siblings(&col_tree, &mut Vec::new(), &mut col_siblings);
    let val_names: Vec<String> = vals.iter().map(|(_, v)| v.name.clone()).collect();
    let grand_caption = pt.grand_total_caption.as_deref().unwrap_or("Grand Total");
    let ctx = Ctx { pt, rows: row_fields.clone(), row_items: &row_items, row_fmts: row_fmts.clone(), vpos, val_names: val_names.clone() };
    let mut lines: Vec<Line> = Vec::new();
    if row_levels == 0 {
        if k > 0 {
            lines.push(Line {
                kind: LineKind::Item(false),
                leaf: true,
                path: vec![],
                values: true,
                labels: vec![],
                vi: None,
                toggles: Vec::new(),
                cat_col: None,
            });
        }
    } else {
        if pt.layout == PivotLayout::Tabular {
            ctx.flatten_tabular(&row_tree, 0, None, &mut Vec::new(), &[], &[], &mut Vec::new(), &mut lines);
        } else {
            ctx.flatten(&row_tree, 0, None, &mut Vec::new(), &mut Vec::new(), &mut lines);
        }
        // With only Σ Values in Rows its items are the totals already; zero-value pivots have no totals.
        if pt.grand_totals_cols && !rows.is_empty() && k > 0 {
            let grand = |text: String, vi: Option<usize>| Line {
                kind: LineKind::Grand,
                leaf: false,
                path: vec![],
                values: true,
                labels: vec![(0, Value::text(text), 0, None, LabelScope::Grand)],
                vi,
                toggles: Vec::new(),
                cat_col: None,
            };
            if on_rows {
                lines.extend(val_names.iter().enumerate().map(|(vi, name)| grand(format!("Total {name}"), Some(vi))));
            } else {
                lines.push(grand(grand_caption.into(), None));
            }
        }
    }
    let mut specs: Vec<ColSpec> = Vec::new();
    if cols.is_empty() {
        specs.push(ColSpec { kind: ColKind::Leaf, path: vec![], vi: None });
    } else {
        flatten_cols(&col_tree, 0, None, cvpos, k, &col_fields, &col_items, pt, &mut Vec::new(), &mut specs);
        if pt.grand_totals_rows && k > 0 {
            if cvpos.is_some() {
                for v_idx in 0..k {
                    specs.push(ColSpec { kind: ColKind::Grand, path: vec![], vi: Some(v_idx) });
                }
            } else {
                specs.push(ColSpec { kind: ColKind::Grand, path: vec![], vi: None });
            }
        }
    }
    let data_cols = data_columns(&specs, !cols.is_empty(), on_rows, k)?;
    let col_roles: Vec<gridcraft_model::PivotColRole> = data_cols
        .iter()
        .map(|(si, _)| match specs.get(*si).map(|s| (s.kind, s.path.len())) {
            Some((ColKind::Grand, _)) => gridcraft_model::PivotColRole::GrandTotal,
            Some((ColKind::Subtotal, len)) => gridcraft_model::PivotColRole::Subtotal(len.saturating_sub(1) as u8),
            _ => gridcraft_model::PivotColRole::Data,
        })
        .collect();

    let compact = pt.layout == PivotLayout::Compact;
    let l = if row_levels == 0 {
        0
    } else if compact {
        1
    } else {
        row_levels
    };
    let mut width = l + data_cols.len();
    if has_shown_filters {
        width = width.max(2);
    }
    if empty {
        width = width.max(1);
    }
    let width = width.max(1);
    let mut g = Grid { rows: vec![], kinds: vec![], width };
    let mut label_keys: HashMap<(u32, u32), String> = HashMap::new();

    // ---- report filters
    for ((&rf, fmt), sel) in filters.iter().zip(&filter_fmts).zip(&filter_sets) {
        if !rf.3 {
            continue;
        }
        let r = g.push_row(RowKind::Filter)?;
        let name = src.headers.get(rf.0).cloned().unwrap_or_default();
        let shown = report_filter_caption(wb, src, rf, fmt, sel.as_ref());
        label_keys.insert((r as u32, 0), filter_label_key("ff", &name));
        label_keys.insert((r as u32, 1), filter_label_key("fv", &name));
        g.set(r, 0, Value::text(name), CellKind::Filter, 0, None);
        g.set(r, 1, Value::text(shown), CellKind::Filter, 0, None);
    }
    if has_shown_filters {
        g.push_row(RowKind::Blank)?;
    }
    let body_offset = g.rows.len() as u32;

    if empty {
        let r = g.push_row(RowKind::Placeholder)?;
        g.set(r, 0, Value::text(format!("{} — choose fields", pt.name)), CellKind::Placeholder, 0, None);
        return Ok(Output {
            width: g.width as u32,
            grid: g.rows,
            row_kinds: g.kinds,
            body_offset,
            chart_rows: vec![],
            chart_row_cats: vec![],
            chart_value_rows: vec![],
            chart_cols: vec![],
            chart_value_item: false,
            label_col: None,
            row_label_cols: 1,
            col_roles: vec![],
            data: vec![],
            toggles: vec![],
            label_keys,
        });
    }

    let mut toggles: Vec<PivotToggle> = Vec::new();
    write_headers(
        &mut g,
        HeaderInput {
            vals: &vals,
            row_fields: &row_fields,
            col_fields: &col_fields,
            col_items: &col_items,
            col_fmts: &col_fmts,
            vpos,
            cvpos,
            data_cols: &data_cols,
            specs: &specs,
            row_levels,
            compact,
            on_rows,
            k,
            l,
            headers_on: pt.show_headers,
            row_caption: pt.row_header_caption.as_deref(),
            data_caption: pt.data_caption.as_deref(),
            col_caption: pt.col_header_caption.as_deref(),
            grand_caption: pt.grand_total_caption.as_deref().unwrap_or("Grand Total"),
            classic: pt.classic_layout,
            show_values_row: pt.show_values_row,
        },
        &mut toggles,
        &mut label_keys,
    )?;
    let val_name = |vi: usize| vals.get(vi).map(|(_, value)| value.name.clone()).unwrap_or_default();

    // ---- body
    let data_fmt: Vec<_> = vals
        .iter()
        .map(|(vs, v)| match v.show_as {
            PivotShowAs::PercentOfGrandTotal | PivotShowAs::PercentOfColumnTotal | PivotShowAs::PercentOfRowTotal => {
                Some(v.number_format.clone().unwrap_or_else(|| "0.00%".into()))
            }
            PivotShowAs::Rank => v.number_format.clone(),
            _ => v.number_format.clone().or_else(|| match v.func {
                PivotFunc::Count | PivotFunc::CountNumbers | PivotFunc::DistinctCount => None,
                _ => {
                    let f = match vs {
                        ValSrc::Col(c) => fmt_of(*c),
                        ValSrc::Calc(_) => NumFmt::default(),
                    };
                    (f.as_str() != "General").then_some(f)
                }
            }),
        })
        .collect();
    let show_cache = ShowCache::default();
    let mut chart_rows: Vec<u32> = Vec::new();
    let mut chart_row_cats: Vec<(u32, u32)> = Vec::new();
    let mut chart_value_rows: Vec<ChartValueSeries> = if on_rows && k > 0 {
        val_names.iter().map(|n| ChartValueSeries { name: n.clone(), rows: Vec::new(), cats: Vec::new() }).collect()
    } else {
        Vec::new()
    };
    let chart_cols: Vec<(u32, Vec<String>)> = data_cols
        .iter()
        .enumerate()
        .filter_map(|(j, (si, vi))| {
            let spec = specs.get(*si)?;
            if spec.kind != ColKind::Leaf {
                return None;
            }
            let mut parts: Vec<String> =
                spec.path.iter().enumerate().map(|(lv, it)| col_items.get(lv).map(|fi| fi.shown_label(*it)).unwrap_or_default()).collect();
            if let Some(vi) = vi
                && (k > 1 || parts.is_empty())
            {
                parts.push(val_name(*vi));
            } else if parts.is_empty() {
                parts.push("Total".into());
            }
            Some(((l + j) as u32, parts))
        })
        .filter(|_| k > 0)
        .collect();
    let label_col = if row_levels == 0 {
        None
    } else if compact {
        Some(0)
    } else {
        Some(row_levels.saturating_sub(1) as u32)
    };
    let mut data: Vec<PivotDataCell> = Vec::new();
    let mut last_row_label: Option<(u32, u32)> = None;
    for line in &lines {
        let rk = match line.kind {
            LineKind::Item(b) => RowKind::Item(b),
            LineKind::Subtotal => RowKind::Subtotal,
            LineKind::Grand => RowKind::Grand,
            LineKind::Blank => RowKind::Blank,
        };
        let ck = match line.kind {
            LineKind::Item(_) => (CellKind::RowLabel, CellKind::Data),
            LineKind::Subtotal => (CellKind::Subtotal, CellKind::Subtotal),
            LineKind::Grand => (CellKind::GrandTotal, CellKind::GrandTotal),
            LineKind::Blank => (CellKind::Empty, CellKind::Empty),
        };
        let r = g.push_row(rk)?;
        if let Some(cc) = line.cat_col {
            last_row_label = Some((r as u32, cc));
        }
        if line.leaf && k > 0 {
            record_chart_row(r as u32, line, on_rows, !rows.is_empty(), last_row_label, &mut chart_rows, &mut chart_row_cats, &mut chart_value_rows);
        }
        for (c, v, indent, fmt, scope) in &line.labels {
            label_keys.insert((r as u32, *c as u32), row_label_key(*scope, line, vpos, &val_names, &row_fields, &row_items));
            g.set(r, *c, v.clone(), ck.0, *indent, fmt.clone());
        }
        toggles.extend(line.toggles.iter().map(|(c, field, item, collapsed)| PivotToggle {
            row: r as u32,
            col: *c as u32,
            field: field.clone(),
            item: item.clone(),
            collapsed: *collapsed,
        }));
        if !line.values {
            continue;
        }
        fill_line_values(
            &mut g,
            r,
            line,
            &data_cols,
            &specs,
            &vals,
            &data_fmt,
            l,
            ck.1,
            pt,
            &ctx,
            &col_fields,
            &col_items,
            &lookup,
            &row_fields,
            &row_siblings,
            &col_siblings,
            &show_cache,
            &mut probe,
            &mut data,
        )?;
    }
    let chart_value_item = k > 1;
    Ok(Output {
        width: g.width as u32,
        grid: g.rows,
        row_kinds: g.kinds,
        body_offset,
        chart_rows,
        chart_row_cats,
        chart_value_rows,
        chart_cols,
        chart_value_item,
        label_col,
        row_label_cols: l as u32,
        col_roles,
        data,
        toggles,
        label_keys,
    })
}

fn write_empty_caption(g: &mut Grid, r: usize, col: usize, ck: CellKind, pt: &PivotTable, data_fmt: &[Option<NumFmt>], vi: usize) {
    if let Some(c) = &pt.empty_caption {
        let v = c.trim().parse::<f64>().ok().filter(|x| x.is_finite()).map(Value::number).unwrap_or_else(|| Value::text(c.as_str()));
        let fmt = if matches!(v, Value::Number(_)) { data_fmt.get(vi).cloned().flatten() } else { None };
        g.set(r, col, v, ck, 0, fmt);
    }
}

#[allow(clippy::too_many_arguments)]
fn record_chart_row(
    r: u32,
    line: &Line,
    on_rows: bool,
    has_rows: bool,
    last_row_label: Option<(u32, u32)>,
    chart_rows: &mut Vec<u32>,
    chart_row_cats: &mut Vec<(u32, u32)>,
    chart_value_rows: &mut [ChartValueSeries],
) {
    chart_rows.push(r);
    if on_rows {
        if let Some(vi) = line.vi
            && let Some(vs) = chart_value_rows.get_mut(vi)
        {
            vs.rows.push(r);
            if has_rows && let Some(cat) = line.cat_col.map(|cc| (r, cc)).or(last_row_label) {
                vs.cats.push(cat);
            }
        }
    } else if let Some(cc) = line.cat_col {
        chart_row_cats.push((r, cc));
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_line_values(
    g: &mut Grid,
    r: usize,
    line: &Line,
    data_cols: &[(usize, Option<usize>)],
    specs: &[ColSpec],
    vals: &[(ValSrc, &PivotValue)],
    data_fmt: &[Option<NumFmt>],
    l: usize,
    ck: CellKind,
    pt: &PivotTable,
    ctx: &Ctx<'_>,
    col_fields: &[&PivotField],
    col_items: &[FieldItems],
    lookup: &ValueLookup<'_>,
    row_fields: &[&PivotField],
    row_siblings: &HashMap<Vec<u32>, Vec<u32>>,
    col_siblings: &HashMap<Vec<u32>, Vec<u32>>,
    show_cache: &ShowCache,
    probe: &mut Option<&mut Probe>,
    data: &mut Vec<PivotDataCell>,
) -> Result<(), String> {
    let rp = line.path.as_slice();
    for (j, (si, col_vi)) in data_cols.iter().enumerate() {
        let line_vi = col_vi.or(line.vi);
        let (Some(spec), Some(vi)) = (specs.get(*si), &line_vi) else { continue };
        let Some((_, vdef)) = vals.get(*vi) else { continue };
        let cp = spec.path.as_slice();
        let raw = lookup.get(rp, cp, *vi);
        let has_records = raw.is_some();
        let context =
            ShowContext { row_path: rp, col_path: cp, value_index: *vi, row_fields, col_fields, row_siblings, col_siblings, cache: show_cache };
        let shown = match raw {
            Some(raw) => show_value(vdef, raw, lookup, &context),
            None if vdef.show_as == PivotShowAs::RunningTotal && (!rp.is_empty() || !cp.is_empty()) => {
                match resolve_base_axis(vdef.base_field.as_ref(), row_fields, col_fields) {
                    Ok(Some(_)) => running_total(vdef, Value::Empty, lookup, &context),
                    _ => Value::Empty,
                }
            }
            None => Value::Empty,
        };
        if !has_records && matches!(shown, Value::Empty) {
            // No records and no carried-forward value: blank, or the "For empty cells show" caption
            // (a number when it reads as one, as Excel stores `missingCaption="0"`).
            write_empty_caption(g, r, l + j, ck, pt, data_fmt, *vi);
            continue;
        }
        if data.len() >= MAX_INDEXED_CELLS {
            return Err(format!("A PivotTable report can have at most {MAX_INDEXED_CELLS} value cells."));
        }
        let mut items = item_refs(&ctx.rows, ctx.row_items, rp);
        items.extend(item_refs(col_fields, col_items, cp));
        data.push(PivotDataCell {
            data_field: vdef.name.clone(),
            source_col: vdef.source_col.clone(),
            items,
            row: u32::try_from(r).unwrap_or(u32::MAX),
            col: u32::try_from(l + j).unwrap_or(u32::MAX),
        });
        if has_records && let Some(pr) = probe.as_deref_mut() {
            if pr.at == Some((r, l + j)) {
                pr.hit = Some((rp.to_vec(), cp.to_vec()));
            }
            if let Some(cells) = pr.cells.as_mut() {
                cells.insert((r, l + j));
            }
        }
        if matches!(shown, Value::Error(_))
            && let Some(c) = &pt.error_caption
        {
            if c.is_empty() {
                g.set(r, l + j, Value::Empty, ck, 0, None);
            } else {
                let v = c.trim().parse::<f64>().ok().filter(|x| x.is_finite()).map(Value::number).unwrap_or_else(|| Value::text(c.as_str()));
                let fmt = if matches!(v, Value::Number(_)) { data_fmt.get(*vi).cloned().flatten() } else { None };
                g.set(r, l + j, v, ck, 0, fmt);
            }
        } else if matches!(shown, Value::Empty) && pt.empty_caption.is_some() {
            write_empty_caption(g, r, l + j, ck, pt, data_fmt, *vi);
        } else {
            g.set(r, l + j, shown, ck, 0, data_fmt.get(*vi).cloned().flatten());
        }
    }
    Ok(())
}

fn item_refs(fields: &[&PivotField], items: &[FieldItems], path: &[u32]) -> Vec<PivotItemRef> {
    path.iter()
        .enumerate()
        .filter_map(|(d, it)| {
            let (f, item) = (fields.get(d)?, items.get(d)?.get(*it)?);
            Some(PivotItemRef { field: f.source_col.clone(), label: item.label.clone(), value: item.value.clone() })
        })
        .collect()
}

#[cfg(test)]
mod value_filter_tests {
    use gridcraft_model::{PivotValueFilter, PivotValueOp as Op};

    use super::value_filter_items;

    /// The items (by position in `values`) the filter keeps, in order.
    fn kept(op: Op, value: f64, value2: Option<f64>, bottom: bool, values: &[f64]) -> Vec<u32> {
        let f = PivotValueFilter { op, value, value2, bottom, ..Default::default() };
        let mut kept = value_filter_items(&f, values.iter().zip(0..).map(|(v, i)| (i, Some(*v))).collect());
        kept.sort_unstable();
        kept
    }

    #[test]
    fn top_n_keeps_every_item_when_there_are_fewer_than_n() {
        // Excel's default Top 10 over three items, and a bottom 3 over one.
        assert_eq!(kept(Op::Count, 10.0, None, false, &[50.0, 25.0, 30.0]), [0, 1, 2]);
        assert_eq!(kept(Op::Count, 3.0, None, true, &[5.0]), [0]);
        assert_eq!(kept(Op::Count, 0.0, None, false, &[5.0]), [0; 0]);
    }

    #[test]
    fn top_percent_and_sum_keep_the_items_tied_at_the_cut() {
        // 60 % of 100, or a sum of 60, is reached with B (75); C ties B, so it stays too.
        assert_eq!(kept(Op::Percent, 60.0, None, false, &[50.0, 25.0, 25.0]), [0, 1, 2]);
        assert_eq!(kept(Op::Sum, 60.0, None, false, &[50.0, 25.0, 25.0]), [0, 1, 2]);
        assert_eq!(kept(Op::Percent, 60.0, None, false, &[50.0, 25.0, 20.0]), [0, 1]);
    }

    #[test]
    fn top_percent_does_not_select_all_items_from_an_overflowed_target() {
        assert!(kept(Op::Percent, 50.0, None, false, &[f64::MAX; 2]).is_empty());
        assert_eq!(kept(Op::Percent, 50.0, None, false, &[f64::MAX / 2.0, 1.0]), [0]);
    }

    #[test]
    fn top_percent_of_negative_values_keeps_the_items_reaching_it() {
        // 50 % of -60 is -30, which the largest item (-10) reaches on its own.
        assert_eq!(kept(Op::Percent, 50.0, None, false, &[-10.0, -20.0, -30.0]), [0]);
    }

    #[test]
    fn between_takes_its_bounds_in_either_order() {
        let values = [10.0, 20.0, 50.0, 80.0, 90.0];
        assert_eq!(kept(Op::Between, 80.0, Some(20.0), false, &values), [1, 2, 3]);
        assert_eq!(kept(Op::NotBetween, 80.0, Some(20.0), false, &values), [0, 4]);
    }
}
