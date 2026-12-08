use super::output::Output;
use super::{CellRef, Chart, HashMap, HashSet, PivotLookup, PivotTable, RangeRef, Series, Workbook, quote_sheet, read_pivot_source, resolve_source};
use gridcraft_model::PivotSeriesStyle;

// ---------------------------------------------------------------- PivotCharts

/// The link a PivotChart stores to its PivotTable: `Sheet2!PivotTable1`.
pub fn chart_link(sheet: &str, pivot: &str) -> String {
    format!("{}!{pivot}", quote_sheet(sheet))
}

/// (sheet, PivotTable name) of a PivotChart link; a leading `[Book.xlsx]` is ignored.
pub fn parse_chart_link(link: &str) -> Option<(String, String)> {
    let t = link.trim();
    let t = match t.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(_, r)| r).unwrap_or(rest),
        None => t,
    };
    let (sheet, name) = t.rsplit_once('!')?;
    let sheet = sheet.trim();
    let sheet = gridcraft_core::unquote_sheet(sheet);
    let name = name.trim();
    if sheet.is_empty() || name.is_empty() {
        return None;
    }
    Some((sheet, name.to_string()))
}

/// Whether a PivotChart link points at `pivot` on `sheet`.
pub fn links_to(link: &str, sheet: &str, pivot: &str) -> bool {
    parse_chart_link(link).is_some_and(|(s, n)| s.eq_ignore_ascii_case(sheet) && n.eq_ignore_ascii_case(pivot))
}

/// Maximum formula length for a PivotChart reference (Excel's 8,192-character formula limit).
const MAX_CHART_FORMULA_BYTES: usize = 8_192;

/// An absolute reference to `col` over grid `rows` (contiguous runs joined into a union),
/// bounded to [`MAX_CHART_FORMULA_BYTES`]. Returns `(formula, emitted_points)`.
fn rows_ref(sheet: &str, origin: CellRef, col: u32, rows: &[u32]) -> Option<(String, usize)> {
    let q = quote_sheet(sheet);
    let c = origin.col.checked_add(col)?;
    let letters = gridcraft_core::col_to_letters(c);
    let mut parts: Vec<String> = Vec::new();
    let mut bytes = 2usize; // enclosing '(' and ')' when joined as a union
    let mut emitted = 0usize;
    let mut i = 0;
    while let Some(&start) = rows.get(i) {
        let mut end = start;
        let mut run = 1usize;
        while rows.get(i + 1).is_some_and(|n| Some(*n) == end.checked_add(1)) {
            end += 1;
            i += 1;
            run += 1;
        }
        i += 1;
        let (a, b) = (origin.row.checked_add(start)? + 1, origin.row.checked_add(end)? + 1);
        let part = if a == b { format!("{q}!${letters}${a}") } else { format!("{q}!${letters}${a}:${letters}${b}") };
        let extra = part.len() + usize::from(!parts.is_empty());
        if !parts.is_empty() && bytes + extra > MAX_CHART_FORMULA_BYTES {
            break;
        }
        bytes += extra;
        emitted += run;
        parts.push(part);
    }
    match parts.len() {
        0 => None,
        1 => Some((parts.pop()?, emitted)),
        _ => Some((format!("({})", parts.join(",")), emitted)),
    }
}

/// An absolute reference to `(row, col)` cells (contiguous same-column runs joined into a union),
/// bounded to [`MAX_CHART_FORMULA_BYTES`]. Returns `(formula, emitted_points)`.
fn cells_ref(sheet: &str, origin: CellRef, cells: &[(u32, u32)]) -> Option<(String, usize)> {
    let q = quote_sheet(sheet);
    let mut parts: Vec<String> = Vec::new();
    let mut bytes = 2usize;
    let mut emitted = 0usize;
    let mut i = 0;
    while let Some(&(start_r, col)) = cells.get(i) {
        let mut end_r = start_r;
        let mut run = 1usize;
        while cells.get(i + 1).is_some_and(|&(nr, nc)| nc == col && Some(nr) == end_r.checked_add(1)) {
            end_r += 1;
            i += 1;
            run += 1;
        }
        i += 1;
        let c = origin.col.checked_add(col)?;
        let letters = gridcraft_core::col_to_letters(c);
        let (a, b) = (origin.row.checked_add(start_r)? + 1, origin.row.checked_add(end_r)? + 1);
        let part = if a == b { format!("{q}!${letters}${a}") } else { format!("{q}!${letters}${a}:${letters}${b}") };
        let extra = part.len() + usize::from(!parts.is_empty());
        if !parts.is_empty() && bytes + extra > MAX_CHART_FORMULA_BYTES {
            break;
        }
        bytes += extra;
        emitted += run;
        parts.push(part);
    }
    match parts.len() {
        0 => None,
        1 => Some((parts.pop()?, emitted)),
        _ => Some((format!("({})", parts.join(",")), emitted)),
    }
}

/// Most category rows a PivotChart plots.
const MAX_CHART_ROWS: usize = 10_000;

/// Most series a PivotChart gets: the chart renderer reads at most 255 series, and each one owns
/// reference text bounded to [`MAX_CHART_FORMULA_BYTES`].
const MAX_CHART_SERIES: usize = 255;
/// A PivotChart's series for a report written at `origin`: categories are the innermost row
/// items, one series per item column (column items × value fields); totals are left out.
pub fn chart_series(sheet: &str, origin: CellRef, out: &Output) -> Vec<Series> {
    chart_series_items(sheet, origin, out).into_iter().map(|(s, _)| s).collect()
}

fn chart_series_items(sheet: &str, origin: CellRef, out: &Output) -> Vec<(Series, Vec<String>)> {
    let make_series = |name: String, categories: Option<String>, values: String| Series {
        name: Some(format!("\"{}\"", name.replace('"', "\"\""))),
        categories,
        values,
        bubble_sizes: None,
        color: None,
        secondary: false,
        kind: None,
        quartiles: Default::default(),
        smooth: false,
        trendlines: Vec::new(),
        number_format: None,
        innermost_categories: false,
        label_number_format: None,
        ..Default::default()
    };
    if !out.chart_value_rows.is_empty() {
        let (categories, cat_limit) = match out
            .chart_value_rows
            .first()
            .filter(|s| !s.cats.is_empty())
            .and_then(|s| cells_ref(sheet, origin, &s.cats[..s.cats.len().min(MAX_CHART_ROWS)]))
        {
            Some((f, n)) => (Some(f), n),
            None => (None, MAX_CHART_ROWS),
        };
        let mut out_series = Vec::new();
        for (c, col_items) in &out.chart_cols {
            let has_col_items = !(col_items.len() == 1 && col_items[0] == "Total");
            for vs in &out.chart_value_rows {
                if out_series.len() >= MAX_CHART_SERIES {
                    return out_series;
                }
                let rows = &vs.rows[..vs.rows.len().min(cat_limit)];
                let Some((values, _)) = rows_ref(sheet, origin, *c, rows) else { continue };
                let mut items = if has_col_items { col_items.clone() } else { Vec::new() };
                items.push(vs.name.clone());
                let name = items.join(" - ");
                out_series.push((make_series(name, categories.clone(), values), items));
            }
        }
        return out_series;
    }
    let rows: Vec<u32> = out.chart_rows.iter().copied().take(MAX_CHART_ROWS).collect();
    let (categories, cat_limit) = if !out.chart_row_cats.is_empty() {
        match cells_ref(sheet, origin, &out.chart_row_cats[..out.chart_row_cats.len().min(MAX_CHART_ROWS)]) {
            Some((f, n)) => (Some(f), n),
            None => (None, rows.len()),
        }
    } else {
        match out.label_col.and_then(|c| rows_ref(sheet, origin, c, &rows)) {
            Some((f, n)) => (Some(f), n),
            None => (None, rows.len()),
        }
    };
    let rows = &rows[..rows.len().min(cat_limit)];
    out.chart_cols
        .iter()
        .take(MAX_CHART_SERIES)
        .filter_map(|(c, items)| {
            let (values, _) = rows_ref(sheet, origin, *c, rows)?;
            Some((make_series(items.join(" - "), categories.clone(), values), items.clone()))
        })
        .collect()
}

/// Every PivotChart of a PivotTable, in sheet and chart order, with the sheet it sits on.
fn linked_charts<'a>(wb: &'a Workbook, sheet: &'a str, pivot: &'a str) -> impl Iterator<Item = (usize, &'a Chart)> + 'a {
    wb.sheets
        .iter()
        .enumerate()
        .flat_map(move |(i, sh)| sh.charts.iter().filter(move |c| c.pivot.as_deref().is_some_and(|l| links_to(l, sheet, pivot))).map(move |c| (i, c)))
}

/// Most header cells read for one series name.
const MAX_NAME_CELLS: usize = 16;

/// Where a PivotTable's report was last written: its whole `area` and the `top` row of the
/// report proper (below any report filters), which holds the "Column Labels" caption.
#[derive(Clone, Copy)]
pub(super) struct OldReport {
    pub(super) area: RangeRef,
    pub(super) top: u32,
}

/// A PivotChart series' name: a literal, the joined items GridCraft writes (one item), or a
/// reference to the report's header cells (a PivotChart read from a file).
enum SeriesName {
    Literal(Vec<String>),
    Cells(usize, RangeRef),
}

fn parse_series_name(wb: &Workbook, chart_sheet: usize, name: &str) -> SeriesName {
    let literal = || SeriesName::Literal(vec![gridcraft_chart::series_name(wb, chart_sheet, name)].into_iter().filter(|s| !s.is_empty()).collect());
    // Only a sheet reference names header cells; a bare word is a literal name, as charts read it.
    let t = name.trim();
    let t = t.strip_prefix('=').unwrap_or(t);
    if t.starts_with('"') || !t.contains('!') {
        return literal();
    }
    match resolve_source(wb, t, chart_sheet) {
        Ok((si, r)) => SeriesName::Cells(si, r),
        Err(_) => literal(),
    }
}

/// The pivot items header cells `r` on sheet `si` name, each column top to bottom. Inside the old
/// `report` on `pivot_sheet`, Excel's names start at the report's top row, the "Column Labels" (or
/// colHeaderCaption) caption, which is skipped, and a blank cell takes the nearest label to its
/// left: an outer item's label is written only above its first column. That search stops at
/// `first_col` (the report's first data column, so it never reaches the row labels) on the
/// outermost row, and on an inner row at the column of the label found in the row above, so
/// the blank inner rows under a collapsed item stay blank.
fn header_items(wb: &Workbook, si: usize, r: RangeRef, pivot_sheet: usize, report: Option<OldReport>, first_col: u32) -> Vec<String> {
    let Some(sh) = wb.sheet(si) else { return Vec::new() };
    let text = |c: CellRef| {
        let cell = sh.cells.get(c).filter(|cell| !cell.value.is_empty())?;
        Some(crate::display::format(&cell.value, wb.styles.get(cell.style).num_fmt.display_code(wb.region), wb).text)
    };
    let inside = report.filter(|o| si == pivot_sheet && o.area.contains(r.start));
    let top = match inside {
        Some(o) if r.start.row == o.top && r.end.row > r.start.row => r.start.row + 1,
        _ => r.start.row,
    };
    let mut items = Vec::new();
    let cells = (r.start.col..=r.end.col).flat_map(|col| (top..=r.end.row).map(move |row| CellRef::new(row, col))).take(MAX_NAME_CELLS);
    let mut bound = r.start.col;
    for c in cells {
        if c.row == top {
            bound = if inside.is_some() { first_col.min(c.col) } else { c.col };
        }
        if let Some((col, label)) = (bound..=c.col).rev().find_map(|col| text(CellRef::new(c.row, col)).map(|t| (col, t))) {
            bound = col;
            items.push(label);
        }
    }
    items
}

/// Whether a series `key` names the same pivot items as the rebuilt `items`: item by item, as
/// GridCraft's joined name, or, when `value_item` (the last of `items` is a value field's name,
/// which Excel can show above the column items), with that name at another level and the
/// column items in the same order.
pub(super) fn joined_name_match(key: &[String], items: &[String]) -> bool {
    key != items && key.join(" - ") == items.join(" - ")
}

pub(super) fn value_item_match(key: &[String], items: &[String], value_item: bool) -> bool {
    let Some((value, columns)) = items.split_last().filter(|_| value_item && key.len() == items.len()) else { return false };
    key.iter().enumerate().any(|(p, k)| k == value && key.iter().enumerate().filter(|(i, _)| *i != p).map(|(_, x)| x).eq(columns))
}

/// Whether a series `key` names the same pivot items as the rebuilt `items`: item by item, as
/// GridCraft's joined name, or, when `value_item` (the last of `items` is a value field's name,
/// which Excel can show above the column items), with that name at another level and the
/// column items in the same order.
pub(super) fn same_items(key: &[String], items: &[String], value_item: bool) -> bool {
    key == items || value_item_match(key, items, value_item) || joined_name_match(key, items)
}

/// Number of rebuilt item sequences matching a saved key under joined-name matching.
pub(super) fn joined_match_count(key: &[String], rebuilt: &[&[String]]) -> usize {
    rebuilt.iter().filter(|items| joined_name_match(key, items)).count()
}

pub(super) fn rebuilt_item_set<'a>(items: impl IntoIterator<Item = &'a [String]>) -> HashSet<&'a [String]> {
    items.into_iter().collect()
}

/// Per-series formatting remembered across a PivotTable refresh.
#[derive(Clone, Default)]
struct SeriesFormat {
    label_number_format: Option<String>,
    style: Option<PivotSeriesStyle>,
}

impl SeriesFormat {
    fn from_series(s: &Series) -> Self {
        Self { label_number_format: s.label_number_format.clone(), style: PivotSeriesStyle::from_series(s) }
    }
}

/// One PivotChart's data label formats and series styles, read before its report is rewritten.
#[derive(Default)]
pub(super) struct ChartFormats {
    /// Every current series' items with its formatting, then the formatting an earlier refresh
    /// remembered for series it dropped.
    keyed: Vec<(Vec<String>, SeriesFormat)>,
    /// How many of `keyed` are the current series'.
    current: usize,
    /// The current series' formatting in order when every series is named by header cells (a
    /// PivotChart read from a file) or for a single-value PivotChart with no column fields; see
    /// [`rebind_charts`] for when they are kept by position.
    by_position: Option<Vec<SeriesFormat>>,
    /// Whether the chart is a single-value PivotChart with no column fields (no column filter can
    /// swap series, so a row item matching a caption like `"Total"` must not block positional
    /// fallback).
    single_value: bool,
}

/// The items of the pivot's row and column fields, counting the ones a filter hides.
fn pivot_items(wb: &Workbook, pt: &PivotTable, pivot_sheet: usize) -> HashSet<String> {
    let mut labels = HashSet::new();
    if let Ok(src) = read_pivot_source(wb, pt, pivot_sheet) {
        for f in pt.rows.iter().chain(&pt.columns) {
            if let Some(c) = src.col(&f.source_col) {
                labels.extend(super::distinct_labels_for_field(wb, &src, c, f, usize::MAX));
            }
        }
    }
    labels
}

/// The data label formats of every PivotChart of a PivotTable by series items (names that are
/// references are read from the old `report`, so call this before the report is rewritten).
/// Excel ties a PivotChart series' formatting to its pivot items, not to its position, so a
/// filter that hides a leading item doesn't pass its format to the next series.
pub(super) fn chart_label_formats(
    wb: &Workbook,
    pt: &PivotTable,
    sheet: &str,
    pivot_sheet: usize,
    report: Option<OldReport>,
    value_item: bool,
) -> Vec<ChartFormats> {
    linked_charts(wb, sheet, &pt.name)
        .map(|(si, ch)| {
            let names: Vec<Option<SeriesName>> = ch.series.iter().map(|s| s.name.as_deref().map(|n| parse_series_name(wb, si, n))).collect();
            // The report's first data column: the leftmost series' header column.
            let first_col = names
                .iter()
                .flatten()
                .filter_map(|n| match n {
                    SeriesName::Cells(s, r) if *s == pivot_sheet && report.is_some_and(|o| o.area.contains(r.start)) => Some(r.start.col),
                    _ => None,
                })
                .min()
                .unwrap_or(0);
            let current: Vec<(Vec<String>, SeriesFormat)> = names
                .iter()
                .zip(&ch.series)
                .filter_map(|(n, s)| {
                    let items = match n.as_ref()? {
                        SeriesName::Literal(items) => items.clone(),
                        SeriesName::Cells(csi, r) => header_items(wb, *csi, *r, pivot_sheet, report, first_col),
                    };
                    (!items.is_empty()).then(|| (items, SeriesFormat::from_series(s)))
                })
                .collect();
            let single_value = pt.columns.is_empty() && pt.values.len() == 1 && ch.series.len() == 1;
            let by_position = (names.iter().all(|n| matches!(n, Some(SeriesName::Cells(..)))) || single_value)
                .then(|| ch.series.iter().map(SeriesFormat::from_series).collect());
            let mut dropped: Vec<(Vec<String>, SeriesFormat)> = ch
                .pivot_label_formats
                .iter()
                .filter(|(k, _)| !current.iter().any(|(c, _)| same_items(c, k, value_item)))
                .map(|(k, f)| (k.clone(), SeriesFormat { label_number_format: Some(f.clone()), style: None }))
                .collect();
            for (k, st) in &ch.pivot_series_styles {
                if current.iter().any(|(c, _)| same_items(c, k, value_item)) {
                    continue;
                }
                if let Some((_, existing)) = dropped.iter_mut().find(|(dk, _)| dk == k) {
                    existing.style = Some(st.clone());
                } else {
                    dropped.push((k.clone(), SeriesFormat { label_number_format: None, style: Some(st.clone()) }));
                }
            }
            let current_len = current.len();
            ChartFormats { keyed: current.into_iter().chain(dropped).collect(), current: current_len, by_position, single_value }
        })
        .collect()
}

/// Rebuilds the series of every PivotChart of a PivotTable after its report was written; each
/// series takes the label format `label_formats` (from [`chart_label_formats`]) has for its
/// items. An item-by-item match comes first; a looser [`same_items`] match only uses a key that
/// no rebuilt series has item by item, so two series with the same labels in another order keep
/// their own formats. Series named by header cells keep their formats by position when no name
/// matches, the series count is unchanged, and no name shows any item of the pivot's row or
/// column fields (hidden ones included) or is only value field names: captions that aren't
/// GridCraft's item labels. Names that show the pivot's items are matched by item only, since a
/// filter can swap the shown items and keep their count.
pub(super) fn rebind_charts(
    wb: &mut Workbook,
    pt: &PivotTable,
    sheet: &str,
    pivot_sheet: usize,
    origin: CellRef,
    out: &Output,
    label_formats: Vec<ChartFormats>,
) {
    let linked = |ch: &Chart| ch.pivot.as_deref().is_some_and(|l| links_to(l, sheet, &pt.name));
    let hits: Vec<usize> = (0..wb.sheets.len()).filter(|i| wb.sheet(*i).is_some_and(|sh| sh.charts.iter().any(linked))).collect();
    if hits.is_empty() {
        return;
    }
    let value_item = out.chart_value_item;
    let (series, owned_items): (Vec<Series>, Vec<Vec<String>>) = chart_series_items(sheet, origin, out).into_iter().unzip();
    let items: Vec<&[String]> = owned_items.iter().map(Vec::as_slice).collect();
    let rebuilt_set = rebuilt_item_set(items.iter().copied());
    let rebuilt = |k: &[String]| rebuilt_set.contains(k);
    let mut joined_counts: HashMap<Vec<String>, usize> = HashMap::new();
    for fmts in &label_formats {
        for (key, _) in &fmts.keyed {
            joined_counts.entry(key.clone()).or_insert_with(|| joined_match_count(key, &items));
        }
    }
    let mut pivot_labels: Option<HashSet<String>> = None;
    // Each chart's formats for the rebuilt series, and whether they go by position.
    let plans: Vec<(ChartFormats, Vec<SeriesFormat>, bool)> = label_formats
        .into_iter()
        .map(|fmts| {
            let matched: Vec<Option<&SeriesFormat>> = items
                .iter()
                .map(|it| {
                    let exact = fmts.keyed.iter().find(|(k, _)| k.as_slice() == *it);
                    exact
                        .or_else(|| {
                            fmts.keyed.iter().find(|(k, _)| {
                                !rebuilt(k)
                                    && (value_item_match(k, it, value_item) || joined_name_match(k, it) && joined_counts.get(k).copied() == Some(1))
                            })
                        })
                        .map(|(_, f)| f)
                })
                .collect();
            let by_position = fmts.by_position.as_ref().is_some_and(|p| p.len() == items.len() && matched.iter().all(Option::is_none))
                && (fmts.single_value || {
                    let labels = pivot_labels.get_or_insert_with(|| pivot_items(wb, pt, pivot_sheet));
                    let value_name = |x: &String| pt.values.iter().any(|v| v.name == *x);
                    !fmts.keyed.iter().take(fmts.current).any(|(k, _)| k.iter().any(|x| labels.contains(x)) || k.iter().all(value_name))
                });
            let f = match (by_position, &fmts.by_position) {
                (true, Some(p)) => p.clone(),
                _ => matched.into_iter().map(|f| f.cloned().unwrap_or_default()).collect(),
            };
            (fmts, f, by_position)
        })
        .collect();
    let mut plans = plans.into_iter();
    for i in hits {
        let Some(sh) = wb.sheet_mut(i) else { continue };
        for ch in sh.charts.iter_mut().filter(|c| linked(c)) {
            let (fmts, f, by_position) = plans.next().unwrap_or_default();
            ch.series = series.clone();
            for (new, fmt) in ch.series.iter_mut().zip(f) {
                new.label_number_format = fmt.label_number_format;
                if let Some(st) = fmt.style {
                    st.apply_to(new);
                }
            }
            // Remembered under the rebuilt items, so the next refresh matches item by item, with
            // the formats of series that are gone; after a fallback by position, not under the
            // captions the formats were found by.
            let mut kept_labels: Vec<(Vec<String>, String)> =
                items.iter().zip(&ch.series).filter_map(|(k, s)| Some((k.to_vec(), s.label_number_format.clone()?))).collect();
            let mut kept_styles: Vec<(Vec<String>, PivotSeriesStyle)> =
                items.iter().zip(&ch.series).filter_map(|(k, s)| Some((k.to_vec(), PivotSeriesStyle::from_series(s)?))).collect();
            let skip = if by_position { fmts.current } else { 0 };
            for (k, fmt) in fmts.keyed.into_iter().skip(skip) {
                if items.iter().any(|i| same_items(&k, i, value_item)) {
                    continue;
                }
                if let Some(f) = fmt.label_number_format {
                    kept_labels.push((k.clone(), f));
                }
                if let Some(st) = fmt.style {
                    kept_styles.push((k, st));
                }
            }
            ch.pivot_label_formats = kept_labels;
            ch.pivot_series_styles = kept_styles;
        }
    }
}

/// Clears a pivot's last output area.
pub fn clear_output(wb: &mut Workbook, sheet: usize, idx: usize) {
    let Some(shm) = wb.sheet_mut(sheet) else { return };
    let Some(r) = shm.pivots.get(idx).and_then(|p| p.last_range) else { return };
    shm.take_cells(r);
    shm.merges.retain(|m| !r.contains_range(m));
    if let Some(p) = shm.pivots.get_mut(idx) {
        p.last_range = None;
        p.data_index = PivotLookup::default();
    }
}

/// Formats resolved numeric series points as an Excel array constant (`{1,2,#N/A}`).
fn num_array_literal(vals: &[Option<f64>]) -> String {
    if vals.is_empty() {
        return String::new();
    }
    let items: Vec<String> = vals.iter().map(|v| v.filter(|n| n.is_finite()).map(super::number_to_text).unwrap_or_else(|| "#N/A".into())).collect();
    format!("{{{}}}", items.join(","))
}

/// Formats resolved category labels as an Excel string array constant (`{"East","West"}`).
fn str_array_literal(cats: &[String]) -> String {
    let items: Vec<String> = cats.iter().map(|s| format!("\"{}\"", s.replace('"', "\"\""))).collect();
    format!("{{{}}}", items.join(","))
}

/// Freezes a PivotChart's series data into literal array constants so detaching it from a deleted
/// PivotTable or deleted sheet leaves a working ordinary chart instead of blanking it.
fn freeze_chart_series(ch: &Chart, resolved: &gridcraft_chart::ChartData) -> Vec<Series> {
    let mut shared_cats: Option<String> = None;
    ch.series
        .iter()
        .enumerate()
        .map(|(i, se)| {
            let mut frozen = se.clone();
            if let Some(rs) = resolved.series.get(i) {
                frozen.values = num_array_literal(&rs.values);
                if frozen.categories.is_some() {
                    frozen.categories = if let Some(xs) = rs.x.as_deref() {
                        (!xs.is_empty()).then(|| num_array_literal(xs))
                    } else if !resolved.categories.is_empty() {
                        Some(shared_cats.get_or_insert_with(|| str_array_literal(&resolved.categories)).clone())
                    } else {
                        None
                    };
                }
                if frozen.bubble_sizes.is_some() {
                    frozen.bubble_sizes = rs.sizes.as_deref().filter(|s| !s.is_empty()).map(num_array_literal);
                }
                if let Some(raw_name) = frozen.name.as_deref()
                    && !raw_name.trim().starts_with('"')
                    && !rs.name.is_empty()
                {
                    frozen.name = Some(format!("\"{}\"", rs.name.replace('"', "\"\"")));
                }
                if frozen.number_format.is_none() && rs.number_format != "General" {
                    frozen.number_format = Some(rs.number_format.clone());
                }
            }
            frozen
        })
        .collect()
}

/// Detaches PivotCharts linked to `sheet` (all PivotTables on `sheet` when `pivot` is `None`, or
/// only `pivot` when `Some`), freezing their resolved series data before the report cells go away.
pub fn detach_charts(wb: &mut Workbook, sheet: &str, pivot: Option<&str>, skip_sheet: Option<usize>) {
    let matches_link = |c: &Chart| {
        c.pivot
            .as_deref()
            .and_then(parse_chart_link)
            .is_some_and(|(s, p)| s.eq_ignore_ascii_case(sheet) && pivot.is_none_or(|name| p.eq_ignore_ascii_case(name)))
    };
    let mut updates: Vec<(usize, usize, Vec<Series>)> = Vec::new();
    for (si, sh) in wb.sheets.iter().enumerate() {
        if skip_sheet == Some(si) {
            continue;
        }
        for (ci, c) in sh.charts.iter().enumerate() {
            if matches_link(c) {
                let resolved = gridcraft_chart::resolve(wb, si, c);
                updates.push((si, ci, freeze_chart_series(c, &resolved)));
            }
        }
    }
    for (si, ci, series) in updates {
        if let Some(ch) = wb.sheet_mut(si).and_then(|sh| sh.charts.get_mut(ci)) {
            ch.series = series;
            ch.source = None;
            ch.pivot = None;
            ch.pivot_label_formats.clear();
            ch.pivot_series_styles.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pivot_chart_gets_at_most_the_series_the_renderer_reads() {
        let out = Output {
            grid: vec![],
            row_kinds: vec![],
            body_offset: 0,
            width: 1000,
            chart_rows: vec![1, 2, 3],
            chart_row_cats: vec![],
            chart_value_rows: vec![],
            chart_cols: (1..1000).map(|c| (c, vec![format!("S{c}")])).collect(),
            chart_value_item: false,
            label_col: Some(0),
            row_label_cols: 1,
            col_roles: vec![],
            data: vec![],
            toggles: vec![],
            label_keys: HashMap::new(),
        };
        assert_eq!(chart_series("Sheet1", CellRef::new(0, 0), &out).len(), MAX_CHART_SERIES);
    }

    #[test]
    fn values_on_rows_union_formulas_stay_within_excel_formula_limit() {
        let cats: Vec<(u32, u32)> = (0..2_000u32).map(|i| (i * 3, 0)).collect();
        let rows_a: Vec<u32> = (0..2_000u32).map(|i| i * 3 + 1).collect();
        let rows_b: Vec<u32> = (0..2_000u32).map(|i| i * 3 + 2).collect();
        let out = Output {
            grid: vec![],
            row_kinds: vec![],
            body_offset: 0,
            width: 3,
            chart_rows: vec![],
            chart_row_cats: vec![],
            chart_value_rows: vec![
                super::super::output::ChartValueSeries { name: "Sum of Sales".into(), rows: rows_a, cats: cats.clone() },
                super::super::output::ChartValueSeries { name: "Sum of Units".into(), rows: rows_b, cats },
            ],
            chart_cols: vec![(1, vec!["Total".into()])],
            chart_value_item: true,
            label_col: Some(0),
            row_label_cols: 1,
            col_roles: vec![],
            data: vec![],
            label_keys: HashMap::new(),
            toggles: vec![],
        };
        let series = chart_series("Sheet1", CellRef::new(0, 0), &out);
        assert_eq!(series.len(), 2);
        for s in &series {
            let cat = s.categories.as_deref().unwrap();
            assert!(cat.len() <= MAX_CHART_FORMULA_BYTES, "categories len {} > {}", cat.len(), MAX_CHART_FORMULA_BYTES);
            assert!(s.values.len() <= MAX_CHART_FORMULA_BYTES, "values len {} > {}", s.values.len(), MAX_CHART_FORMULA_BYTES);
            assert!(cat.starts_with('(') && cat.ends_with(')'));
            assert!(s.values.starts_with('(') && s.values.ends_with(')'));
        }
    }
}
