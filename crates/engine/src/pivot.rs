//! PivotTables: reading the source list, grouping and aggregating, laying out the report and
//! writing it onto the sheet as static, styled cells.
//!
//! Behaviour follows Excel's documented PivotTable model (rows/columns/values/filters areas,
//! Compact/Outline/Tabular layouts, subtotals, grand totals, show-values-as); the code and the
//! look (our own palette) are original.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use gridcraft_core::date::datetime_from_serial;
pub use gridcraft_core::quote_sheet;
use gridcraft_core::{CellError, CellRef, MAX_COLS, MAX_ROWS, RangeRef, Value, number_to_text, split_sheet};
use gridcraft_model::{
    Cell, Chart, Color, HAlign, NumFmt, PivotBaseField, PivotBaseItem, PivotColRole, PivotDataCell, PivotDateGroup, PivotField, PivotFilter,
    PivotFunc, PivotIndexError, PivotItemRef, PivotLayout, PivotLookup, PivotManualGroup, PivotNumericBucket, PivotNumericGroup, PivotRowRole,
    PivotShowAs, PivotSort, PivotSource, PivotStyleGrid, PivotStyleLayout, PivotTable, PivotToggle, PivotToggles, PivotValue, Series,
    SlicerCrossFilter, Style, StyleId, Workbook, pivot_item_key, pivot_key,
};

use crate::pivot_calc::{CalcItemSet, CalcSet};

#[cfg(test)]
mod binding_tests;
mod cached;
mod charts;
mod compute;
mod items;
mod output;
mod show_as;
mod style;

#[cfg(test)]
pub use cached::SCENARIO_REFRESH;
pub use charts::{chart_link, chart_series, clear_output, detach_charts, links_to, parse_chart_link};
use compute::compute_from;
pub use compute::{NOT_A_VALUE_CELL, detail_cells, detail_records};
pub use items::{
    DistinctItem, FilterSelection, SlicerTile, distinct_items, distinct_items_for_field, distinct_labels, distinct_labels_for_field, func_caption,
    item_label, slicer_tiles,
};
use output::cell_style;
#[cfg(test)]
use output::data_cols_exceed_sheet;
pub use output::{CellKind, OutCell, Output, RowKind};
pub use style::{BuiltinPivotLook, builtin_look, parse_pivot_style_name, pivot_cell_style};
/// Largest source block read (cells).
pub const MAX_SOURCE_CELLS: u64 = 10_000_000;
/// Largest report written (cells).
pub const MAX_OUTPUT_CELLS: u64 = 2_000_000;
/// Most fields in the Rows plus Columns areas.
pub const MAX_AXIS_FIELDS: usize = 32;
/// Most fields in the Values area.
pub const MAX_VALUE_FIELDS: usize = 256;
/// Most report value cells a report may have (every one is indexed for GETPIVOTDATA; bigger
/// reports are rejected).
pub const MAX_INDEXED_CELLS: usize = 1_000_000;

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

// ---------------------------------------------------------------- source

/// Where a source list's records come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceAt {
    /// The `range` (header row included) of the `sheet`th sheet.
    Sheet { sheet: usize, range: RangeRef },
    /// A consolidation's ranges, read now.
    Ranges,
    /// The PivotTable's cached records (consolidation ranges or scenarios).
    Cache,
}

/// The source list: header names, per-column number formats and the records.
#[derive(Clone, Debug)]
pub struct Source {
    pub at: SourceAt,
    pub headers: Vec<String>,
    pub formats: Vec<NumFmt>,
    /// Every non-blank value in the column is a number.
    pub numeric: Vec<bool>,
    /// Numeric with a date number format.
    pub dates: Vec<bool>,
    pub rows: Vec<Vec<Value>>,
    /// The sheet row of each record (blank rows are skipped); empty for records not on a sheet.
    pub record_rows: Vec<u32>,
}

impl Source {
    pub fn col(&self, name: &str) -> Option<usize> {
        let sought = name.trim();
        self.headers
            .iter()
            .position(|h| h.eq_ignore_ascii_case(sought))
            .or_else(|| self.headers.iter().position(|h| h.trim().eq_ignore_ascii_case(sought)))
    }
    /// Per record: the column's cell is a number whose own format is a date (Excel caches such
    /// a number as `<d>` and sorts it after errors), and no cell of the column holds that number
    /// with a non-date format: a number in any General cell is a number item, whatever the row
    /// order or report filter. Looks up each distinct style once. All false for records that
    /// aren't on a sheet.
    pub fn date_cells(&self, wb: &Workbook, col: usize) -> Vec<bool> {
        let SourceAt::Sheet { sheet, range } = self.at else { return vec![false; self.rows.len()] };
        let (Some(sh), Ok(off)) = (wb.sheet(sheet), u32::try_from(col)) else {
            return vec![false; self.rows.len()];
        };
        let c = range.start.col + off;
        let mut memo: HashMap<StyleId, bool> = HashMap::new();
        let mut dates: Vec<bool> = self
            .rows
            .iter()
            .zip(&self.record_rows)
            .map(|(rec, &row)| {
                rec.get(col).is_some_and(Value::is_number)
                    && *memo
                        .entry(sh.style_id(CellRef::new(row, c)))
                        .or_insert_with_key(|id| crate::display::number_format(wb.styles.get(*id).num_fmt.as_str()).is_date())
            })
            .collect();
        if !dates.contains(&true) {
            return dates;
        }
        let number = |rec: &Vec<Value>| match rec.get(col) {
            Some(Value::Number(n)) => Some((if *n == 0.0 { 0.0 } else { *n }).to_bits()),
            _ => None,
        };
        let general: HashSet<u64> = dates.iter().zip(&self.rows).filter(|(d, _)| !**d).filter_map(|(_, rec)| number(rec)).collect();
        if !general.is_empty() {
            for (d, rec) in dates.iter_mut().zip(&self.rows) {
                if *d && number(rec).is_some_and(|n| general.contains(&n)) {
                    *d = false;
                }
            }
        }
        dates
    }
}

/// Absolute reference text for a range on a sheet: `Sheet1!$A$1:$E$20`.
pub fn range_text(sheet_name: &str, r: RangeRef) -> String {
    if r.is_full_cols() && !r.is_full_rows() {
        return format!(
            "{}!${}:${}",
            quote_sheet(sheet_name),
            gridcraft_core::col_to_letters(r.start.col),
            gridcraft_core::col_to_letters(r.end.col),
        );
    }
    if r.is_full_rows() && !r.is_full_cols() {
        return format!("{}!${}:${}", quote_sheet(sheet_name), r.start.row as u64 + 1, r.end.row as u64 + 1);
    }
    let abs = |c: CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row as u64 + 1);
    format!("{}!{}:{}", quote_sheet(sheet_name), abs(r.start), abs(r.end))
}

/// Resolves source text (range, table name or defined name) to (sheet, range including header).
pub fn resolve_source(wb: &Workbook, text: &str, default_sheet: usize) -> Result<(usize, RangeRef), String> {
    resolve_inner(wb, text, default_sheet, 0)
}

/// Resolves the source of `pt`, a PivotTable on the `host`th sheet, to (sheet, range including
/// header): what it stands for ([`Workbook::pivot_source`]: the definition an imported source is
/// bound to, or the one of the same kind that took its place), else its text. The XLSX writer
/// saves the PivotTable from the same definition.
pub fn resolve_pivot(wb: &Workbook, pt: &PivotTable, host: usize) -> Result<(usize, RangeRef), String> {
    match wb.pivot_source(pt, host)?.source {
        PivotSource::Text(text) if pt.binding.unresolved(text) => Err(INVALID.into()),
        PivotSource::Text(text) => resolve_source(wb, text, host),
        PivotSource::Table { sheet, table, .. } => {
            let tb = wb.sheet(sheet).and_then(|s| s.tables.get(table)).ok_or_else(|| INVALID.to_string())?;
            Ok((sheet, table_range(tb)?))
        }
        PivotSource::Name { name, from, .. } => resolve_inner(wb, &name.formula, from, 1),
    }
}

const INVALID: &str = "The reference isn't valid.";

/// A table's source range: its header row and data, not its totals row.
fn table_range(tb: &gridcraft_model::Table) -> Result<RangeRef, String> {
    if !tb.header_row {
        return Err("The table needs a header row to be used as a PivotTable source.".into());
    }
    let end_row = tb.range.end.row.saturating_sub(tb.totals_row as u32).max(tb.range.start.row);
    Ok(RangeRef::new(tb.range.start, CellRef::new(end_row, tb.range.end.col)))
}

fn resolve_inner(wb: &Workbook, text: &str, default_sheet: usize, depth: u32) -> Result<(usize, RangeRef), String> {
    let t = text.trim().trim_start_matches('=').trim();
    if t.is_empty() || depth > 4 {
        return Err(INVALID.into());
    }
    if let Some((si, ti)) = wb.table(t)
        && let Some(tb) = wb.sheet(si).and_then(|s| s.tables.get(ti))
    {
        return Ok((si, table_range(tb)?));
    }
    let (sheet, body) = split_sheet(t);
    if let Some(r) = RangeRef::parse(body) {
        let si = match sheet {
            Some(n) => wb.sheet_index(&n).ok_or_else(|| INVALID.to_string())?,
            None => default_sheet,
        };
        let sh = wb.sheet(si).ok_or_else(|| INVALID.to_string())?;
        let r = if r.is_full_cols() || r.is_full_rows() {
            let used = sh.used_range().ok_or_else(|| INVALID.to_string())?;
            r.intersection(&used).ok_or_else(|| INVALID.to_string())?
        } else {
            r
        };
        return Ok((si, r));
    }
    match sheet {
        // `Data!rData`: the name of sheet `Data` only, never a same-named one of another scope.
        Some(s) => {
            let si = wb.sheet_index(&s).ok_or_else(|| INVALID.to_string())?;
            if let Some(n) = wb.name_in_scope(body, Some(si)) {
                let f = n.formula.clone();
                return resolve_inner(wb, &f, si, depth + 1);
            }
        }
        None => {
            if let Some(n) = wb.name(t, default_sheet) {
                let f = n.formula.clone();
                return resolve_inner(wb, &f, default_sheet, depth + 1);
            }
        }
    }
    Err(INVALID.into())
}

const FIELD_NAME_ERR: &str =
    "The PivotTable field name is not valid. To create a PivotTable, you must use data that is organized as a list with labeled columns.";

/// What a PivotTable source is read for, which decides how a blank header reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Read {
    /// Arranging or querying an existing report. Excel does that from the PivotTable's cache, not
    /// the source, so a column whose header became blank after the last refresh (or that was
    /// inserted into the list without one) doesn't stop it: the column takes the name the saved
    /// cache gives it, `Column` and its position in the list (the XLSX pivot cache writer).
    Layout,
    /// Creating a report, changing its source or refreshing it: Excel refuses a list with a blank
    /// header ([`FIELD_NAME_ERR`]). A consolidation or scenario PivotTable reloads its ranges.
    Refresh,
}

/// Reads the source list to create a PivotTable from it.
pub fn read_source(wb: &Workbook, text: &str, default_sheet: usize) -> Result<Source, String> {
    read_range(wb, resolve_source(wb, text, default_sheet)?, Read::Refresh)
}

/// Reads the source list of `pt`, a PivotTable on the `host`th sheet ([`resolve_pivot`]), or, for
/// one made from consolidation ranges or scenarios, its records ([`cached`]), to arrange or query
/// its report: a blank header takes the name the saved cache gives it (`Read::Layout`).
pub fn read_pivot_source(wb: &Workbook, pt: &PivotTable, host: usize) -> Result<Source, String> {
    pivot_source(wb, pt, host, Read::Layout)
}

/// Reads the source list of `pt` as Refresh does, refusing a blank header ([`Read::Refresh`]).
pub(crate) fn reread_pivot_source(wb: &Workbook, pt: &PivotTable, host: usize) -> Result<Source, String> {
    pivot_source(wb, pt, host, Read::Refresh)
}

fn pivot_source(wb: &Workbook, pt: &PivotTable, host: usize, read: Read) -> Result<Source, String> {
    if let Some(c) = &pt.cached {
        return cached::cached_source(wb, host, c, read == Read::Refresh);
    }
    read_range(wb, resolve_pivot(wb, pt, host)?, read)
}

/// Reads the source list in range `r` of the `si`th sheet.
fn read_range(wb: &Workbook, (si, r): (usize, RangeRef), read: Read) -> Result<Source, String> {
    let sh = wb.sheet(si).ok_or("The reference isn't valid.")?;
    if r.end.row <= r.start.row {
        return Err(INVALID.into());
    }
    if r.count() > MAX_SOURCE_CELLS {
        return Err("The source range is too large for a PivotTable.".into());
    }
    let mut headers: Vec<String> = Vec::new();
    // Names taken so far (lower-case), and the next suffix to try for each repeated header, so
    // that thousands of equal headers don't take cubic time.
    let mut taken: HashSet<String> = HashSet::new();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    let mut first_row_formats = Vec::new();
    let mut cf = crate::cf::CfCache::new();
    for (i, c) in (r.start.col..=r.end.col).enumerate() {
        let mut h = crate::display::cell_text_with_cf(wb, si, sh, CellRef::new(r.start.row, c), &mut cf).trim().to_string();
        if h.is_empty() {
            if read == Read::Refresh {
                return Err(FIELD_NAME_ERR.into());
            }
            h = format!("Column{}", i + 1);
        }
        let key = h.to_ascii_lowercase();
        let mut n = h.clone();
        let mut k = next_suffix.get(&key).copied().unwrap_or(2);
        while taken.contains(&n.to_ascii_lowercase()) {
            n = format!("{h}{k}");
            k += 1;
        }
        next_suffix.insert(key, k);
        taken.insert(n.to_ascii_lowercase());
        headers.push(n);
        let fmt = wb.styles.get(sh.style_id(CellRef::new(r.start.row + 1, c))).num_fmt.clone();
        first_row_formats.push(fmt);
    }
    let w = headers.len();
    let mut rows = Vec::new();
    let mut record_rows = Vec::new();
    let mut numeric = vec![true; w];
    let mut any = vec![false; w];
    let mut num_formats: Vec<Option<NumFmt>> = vec![None; w];
    let mut any_formats: Vec<Option<NumFmt>> = vec![None; w];
    let is_general = |f: &NumFmt| f.as_str().is_empty() || f.as_str().eq_ignore_ascii_case("General");
    for row in r.start.row + 1..=r.end.row {
        let rec: Vec<Value> = (r.start.col..=r.end.col).map(|c| sh.value(CellRef::new(row, c)).scalar()).collect();
        if rec.iter().all(Value::is_empty) {
            continue;
        }
        for (i, v) in rec.iter().enumerate() {
            if !v.is_empty() {
                if let Some(a) = any.get_mut(i) {
                    *a = true;
                }
                let is_num = v.is_number();
                if !is_num && let Some(n) = numeric.get_mut(i) {
                    *n = false;
                }
                let need_fmt =
                    (is_num && num_formats.get(i).is_some_and(Option::is_none)) || (!is_num && any_formats.get(i).is_some_and(Option::is_none));
                if need_fmt && let Ok(off) = u32::try_from(i) {
                    let fmt = &wb.styles.get(sh.style_id(CellRef::new(row, r.start.col + off))).num_fmt;
                    if !is_general(fmt) {
                        if is_num && let Some(slot) = num_formats.get_mut(i) {
                            *slot = Some(fmt.clone());
                        }
                        if let Some(slot) = any_formats.get_mut(i)
                            && slot.is_none()
                        {
                            *slot = Some(fmt.clone());
                        }
                    }
                }
            }
        }
        record_rows.push(row);
        rows.push(rec);
    }
    let formats: Vec<NumFmt> =
        num_formats.into_iter().zip(any_formats).zip(first_row_formats).map(|((nf, af), ff)| nf.or(af).unwrap_or(ff)).collect();
    for (n, a) in numeric.iter_mut().zip(any.iter()) {
        *n = *n && *a;
    }
    let dates = numeric.iter().zip(formats.iter()).map(|(n, f)| *n && crate::display::parsed(f.as_str()).is_date()).collect();
    Ok(Source { at: SourceAt::Sheet { sheet: si, range: r }, headers, formats, numeric, dates, rows, record_rows })
}

/// Computes a PivotTable report from the workbook.
pub fn compute(wb: &Workbook, pt: &PivotTable, pivot_sheet: usize) -> Result<Output, String> {
    let src = read_pivot_source(wb, pt, pivot_sheet)?;
    compute_from(wb, pt, &src, pivot_sheet, None)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ConflictPolicy {
    /// Interactive default: refuse overwriting cells with content or non-inherited formatting.
    AnyCell,
    /// Automatic refresh on open: refuse overwriting cells with content, but allow format-only
    /// empty cells (e.g. Google Sheets exports or pre-styled templates).
    ContentOnly,
    /// Explicit `replace: true`: overwrite any cells (still refusing external merged cells).
    ReplaceAll,
}

/// Recomputes a pivot and writes its report. With `replace` false, refuses when the target area
/// holds other data. Returns the written area.
pub fn refresh(wb: &mut Workbook, sheet: usize, idx: usize, replace: bool) -> Result<RangeRef, String> {
    let pt = wb.sheet(sheet).and_then(|s| s.pivots.get(idx)).ok_or("There's no such PivotTable.")?;
    let src = read_pivot_source(wb, pt, sheet)?;
    let policy = if replace { ConflictPolicy::ReplaceAll } else { ConflictPolicy::AnyCell };
    render_report_with(wb, sheet, idx, policy, src)
}

/// Automatic refresh when opening a workbook: preserves cells with content while allowing
/// format-only empty cells so styled templates and empty-location exports still refresh.
pub(crate) fn refresh_on_open(wb: &mut Workbook, sheet: usize, idx: usize) -> Result<RangeRef, String> {
    let pt = wb.sheet(sheet).and_then(|s| s.pivots.get(idx)).ok_or("There's no such PivotTable.")?;
    let src = reread_pivot_source(wb, pt, sheet)?;
    render_report_with(wb, sheet, idx, ConflictPolicy::ContentOnly, src)
}

/// Explicit Refresh (as opposed to re-rendering after a layout edit).
pub(crate) fn reload(wb: &mut Workbook, sheet: usize, idx: usize, replace: bool) -> Result<usize, String> {
    let pt = wb.sheet(sheet).and_then(|s| s.pivots.get(idx)).ok_or("There's no such PivotTable.")?;
    let src = reread_pivot_source(wb, pt, sheet)?;
    let count = src.rows.len();
    let policy = if replace { ConflictPolicy::ReplaceAll } else { ConflictPolicy::AnyCell };
    render_report_with(wb, sheet, idx, policy, src)?;
    Ok(count)
}

pub(crate) fn render_report(wb: &mut Workbook, sheet: usize, idx: usize, replace: bool, src: Source) -> Result<RangeRef, String> {
    let policy = if replace { ConflictPolicy::ReplaceAll } else { ConflictPolicy::AnyCell };
    render_report_with(wb, sheet, idx, policy, src)
}

fn render_report_with(wb: &mut Workbook, sheet: usize, idx: usize, policy: ConflictPolicy, src: Source) -> Result<RangeRef, String> {
    let pt = wb.sheet(sheet).and_then(|s| s.pivots.get(idx)).cloned().ok_or("There's no such PivotTable.")?;
    // A refresh would drop what GridCraft can't compute and change the report: it keeps Excel's.
    if let Some(why) = pt.import.unrefreshable {
        let sheet_name = wb.sheet(sheet).map(|s| s.name.as_str()).unwrap_or_default();
        return Err(format!(
            "PivotTable \"{}\" on sheet \"{sheet_name}\" can't be refreshed here: {}, so a refresh would change its report. It keeps the values Excel saved.",
            pt.name,
            why.describe()
        ));
    }
    let out = compute_from(wb, &pt, &src, sheet, None)?;
    let h = out.height().max(1);
    let w = out.width.max(1);
    let k = out.body_offset;
    let origin_row = pt.anchor.row.saturating_sub(k);
    let body_row = origin_row.saturating_add(k);
    let origin = CellRef::new(origin_row, pt.anchor.col);
    let end_row = origin.row as u64 + h as u64 - 1;
    let end_col = origin.col as u64 + w as u64 - 1;
    if end_row >= MAX_ROWS as u64 || end_col >= MAX_COLS as u64 {
        return Err("The PivotTable report will not fit on the sheet. Choose a different location.".into());
    }
    let area = RangeRef::new(origin, CellRef::new(end_row as u32, end_col as u32));
    let sh = wb.sheet(sheet).ok_or("There's no such sheet.")?;
    for (j, other) in sh.pivots.iter().enumerate() {
        if j != idx && other.last_range.is_some_and(|r| r.intersects(&area)) {
            return Err("A PivotTable report cannot overlap another PivotTable report.".into());
        }
    }
    if sh.is_protected() {
        return Err("The cell or chart you're trying to change is on a protected sheet.".into());
    }
    // The source (a consolidation's ranges) may not be under the report.
    let overlaps = |(ssi, sr): (usize, RangeRef)| ssi == sheet && sr.intersects(&area);
    if match &pt.cached {
        None => resolve_pivot(wb, &pt, sheet).is_ok_and(overlaps),
        Some(_) => pt.consolidation_ranges().iter().any(|r| resolve_source(wb, &r.source, sheet).is_ok_and(overlaps)),
    } {
        return Err("The PivotTable report can't overlap its source data. Choose a different location.".into());
    }
    if sh.tables.iter().any(|t| t.range.intersects(&area)) {
        return Err("A PivotTable report cannot overlap a table.".into());
    }
    let end = pt.last_range.map_or(area.end, |old| area.union(&old).end);
    // An uncached What-If Data Table still owns its whole body, not just its anchor.
    if sh
        .cells
        .iter_range(RangeRef::new(CellRef::default(), end))
        .filter_map(|(_, cell)| cell.formula.as_ref()?.data_table())
        .any(|table| table.range.intersects(&area) || pt.last_range.is_some_and(|old| table.range.intersects(&old)))
    {
        return Err("A PivotTable report cannot overlap a What-If Data Table.".into());
    }
    if sh.merges.iter().any(|m| !m.is_single() && m.intersects(&area) && !pt.last_range.is_some_and(|r| r.contains_range(m))) {
        return Err("A PivotTable report cannot overlap merged cells.".into());
    }
    if policy != ConflictPolicy::ReplaceAll {
        for (c, cell) in sh.cells.iter_range(area) {
            let blocked = match policy {
                ConflictPolicy::AnyCell => !cell.is_redundant(sh.inherited_style_id(c)),
                ConflictPolicy::ContentOnly => cell.has_content(),
                ConflictPolicy::ReplaceAll => false,
            };
            if blocked && !pt.last_range.is_some_and(|r| r.contains(c)) {
                return Err(format!(
                    "There's already data in {}!{}. Do you want to replace it? (Run again with replace: true to overwrite.)",
                    quote_sheet(&sh.name),
                    c.a1()
                ));
            }
        }
        if let Some(c) = sh.spill.keys().find(|c| area.contains(**c) && !pt.last_range.is_some_and(|r| r.contains(**c))) {
            return Err(format!(
                "There's already data in {}!{}. Do you want to replace it? (Run again with replace: true to overwrite.)",
                quote_sheet(&sh.name),
                c.a1()
            ));
        }
    }
    let preserved =
        if pt.preserve_formatting && !pt.import.baked_styles { capture_preserved_styles(wb, sh, &pt) } else { PreservedStyles::default() };
    let new_data_keys: HashMap<(u32, u32), String> =
        if preserved.data.is_empty() { HashMap::new() } else { out.data.iter().map(|dc| ((dc.row, dc.col), data_cell_key(dc))).collect() };
    // Styles first (the style table is workbook-wide).
    let mut cache: HashMap<Style, StyleId> = HashMap::new();
    let mut cells: Vec<(CellRef, Cell)> = Vec::new();
    for (ri, row) in out.grid.iter().enumerate() {
        let rk = out.row_kinds.get(ri).copied().unwrap_or(RowKind::Blank);
        if rk == RowKind::Blank {
            continue;
        }
        for (ci, oc) in row.iter().enumerate() {
            if matches!(rk, RowKind::Filter | RowKind::Placeholder) && oc.value.is_empty() {
                continue;
            }
            if oc.kind == CellKind::Empty && oc.value.is_empty() {
                continue;
            }
            let pos = CellRef::new(origin.row + ri as u32, origin.col + ci as u32);
            let mut st = cell_style(rk, oc);
            if rk != RowKind::Placeholder && !oc.value.is_empty() {
                let prev = if let Some(k) = new_data_keys.get(&(ri as u32, ci as u32)) {
                    preserved.data.get(k)
                } else if let Some(k) = out.label_keys.get(&(ri as u32, ci as u32)) {
                    preserved.labels.get(k)
                } else {
                    None
                };
                if let Some(prev) = prev {
                    apply_preserved_style(&mut st, prev);
                }
            }
            let id = match cache.get(&st) {
                Some(id) => *id,
                None => {
                    let id = wb.styles.intern(st.clone());
                    cache.insert(st, id);
                    id
                }
            };
            if oc.value.is_empty() && id == StyleId::default() {
                continue;
            }
            cells.push((pos, Cell { value: oc.value.clone(), formula: None, style: id, rich: Default::default(), py: None }));
        }
    }
    // Column widths that fit the report's labels (growing and shrinking), unless autofit is off.
    let widths = if pt.autofit_on_update { compute_autofit_widths(wb, &cells) } else { HashMap::new() };
    // The charts' label formats by series items, read while their names still point at the old
    // report.
    let sheet_name = wb.sheet(sheet).ok_or("There's no such sheet.")?.name.clone();
    let report = pt.last_range.map(|area| charts::OldReport { area, top: pt.anchor.row });
    let label_formats = charts::chart_label_formats(wb, &pt, &sheet_name, sheet, report, out.chart_value_item);
    let shm = wb.sheet_mut(sheet).ok_or("There's no such sheet.")?;
    if let Some(old) = pt.last_range {
        shm.take_cells(old);
    }
    shm.take_cells(area);
    shm.merges.retain(|m| !m.intersects(&area) && !pt.last_range.is_some_and(|o| o.contains_range(m)));
    for (c, cell) in cells {
        shm.set_cell(c, cell);
    }
    if pt.autofit_on_update {
        apply_autofit_widths(shm, pt.last_range, &widths);
    }
    let style_layout = style_layout_from_output(origin, area, k, &out);
    if let Some(p) = shm.pivots.get_mut(idx) {
        p.anchor.row = body_row;
        p.last_range = Some(area);
        p.style_grid = PivotStyleGrid(Some(std::sync::Arc::new(style_layout)));
        p.import.baked_styles = false;
        if src.at == SourceAt::Ranges
            && let Some(c) = p.cached.as_mut()
        {
            c.set_records(src.rows);
        }
    }
    charts::rebind_charts(wb, &pt, &sheet_name, sheet, origin, &out, label_formats);
    // The index of the new report; its lookup hash is built on the first GETPIVOTDATA.
    if let Some(p) = wb.sheet_mut(sheet).and_then(|s| s.pivots.get_mut(idx)) {
        let index = PivotLookup::default();
        index.set_cells(out.data);
        index.set_label_keys(out.label_keys);
        p.data_index = index;
        p.toggles = if out.toggles.is_empty() { PivotToggles::default() } else { PivotToggles(Some(std::sync::Arc::new(out.toggles))) };
    }
    Ok(area)
}

#[derive(Default)]
struct PreservedStyles {
    data: HashMap<String, Style>,
    labels: HashMap<String, Style>,
}

fn data_cell_key(c: &PivotDataCell) -> String {
    let items: Vec<(&str, &str, bool)> =
        c.items.iter().map(|it| (it.field.as_str(), it.label.as_str(), matches!(it.value, Value::Bool(_)))).collect();
    pivot_key(&c.data_field, &items)
}

pub(super) fn value_key(v: &Value) -> Option<String> {
    match v {
        Value::Empty | Value::Array(_) => None,
        Value::Number(n) => Some(format!("n:{}", n.to_bits())),
        Value::Text(s) => Some(format!("t:{}", s.trim().to_lowercase())),
        Value::Bool(b) => Some(format!("b:{b}")),
        Value::Error(e) => Some(format!("e:{e:?}")),
    }
}

fn capture_preserved_styles(wb: &Workbook, sh: &gridcraft_model::Sheet, pt: &PivotTable) -> PreservedStyles {
    let mut preserved = PreservedStyles::default();
    let Some(old) = pt.last_range else { return preserved };
    let default_st = Style::default();
    let mut old_data_pos: HashMap<CellRef, String> = HashMap::new();
    if let Some(indexed) = pt.data_index.cells() {
        for dc in indexed {
            let pos = CellRef::new(old.start.row.saturating_add(dc.row), old.start.col.saturating_add(dc.col));
            old_data_pos.insert(pos, data_cell_key(dc));
        }
    }
    let old_label_keys = pt.data_index.label_keys();
    for (c, cell) in sh.cells.iter_range(old) {
        if cell.style == StyleId::DEFAULT || cell.value.is_empty() {
            continue;
        }
        let st = wb.styles.get(cell.style);
        let is_placeholder_hint = st.font.italic
            && st.font.color == Color::Theme(1, 500)
            && st.fill == default_st.fill
            && st.borders == default_st.borders
            && !st.font.bold;
        if !is_placeholder_hint && (st.fill != default_st.fill || st.borders != default_st.borders || st.font != default_st.font) {
            if let Some(key) = old_data_pos.get(&c) {
                preserved.data.insert(key.clone(), st.clone());
            } else if let Some(key) = old_label_keys.and_then(|m| m.get(&(c.row - old.start.row, c.col - old.start.col))) {
                preserved.labels.insert(key.clone(), st.clone());
            }
        }
    }
    preserved
}

fn apply_preserved_style(st: &mut Style, prev: &Style) {
    let def = Style::default();
    if prev.fill != def.fill {
        st.fill = prev.fill;
    }
    if prev.borders != def.borders {
        st.borders = prev.borders;
    }
    if prev.font != def.font {
        st.font = prev.font.clone();
    }
}

fn compute_autofit_widths(wb: &Workbook, cells: &[(CellRef, Cell)]) -> HashMap<u32, f32> {
    let mut widths: HashMap<u32, f32> = HashMap::new();
    for (c, cell) in cells {
        if cell.value.is_empty() {
            continue;
        }
        let st = wb.styles.get(cell.style);
        let text = crate::display::format(&cell.value, st.num_fmt.display_code(wb.region), wb).text;
        let wpt = crate::cmd::format::approx_text_width(&text, st.font.size, st.font.bold) + st.align.indent as f32 * 9.0 + 14.0;
        let e = widths.entry(c.col).or_insert(0.0);
        *e = e.max(wpt.min(320.0));
    }
    widths
}

fn apply_autofit_widths(shm: &mut gridcraft_model::Sheet, old: Option<RangeRef>, widths: &HashMap<u32, f32>) {
    let default_w = shm.default_col_width;
    for (col, wpt) in widths {
        if !shm.is_col_hidden(*col) {
            let entry = shm.cols.entry(*col).or_default();
            entry.size = Some(wpt.max(default_w));
            entry.custom = false;
        }
    }
    if let Some(old) = old {
        for col in old.start.col..=old.end.col {
            if !widths.contains_key(&col)
                && !shm.is_col_hidden(col)
                && let Some(entry) = shm.cols.get_mut(&col)
                && !entry.custom
            {
                entry.size = None;
            }
        }
    }
}

fn style_layout_from_output(origin: CellRef, area: RangeRef, body_offset: u32, out: &Output) -> PivotStyleLayout {
    let body_start_row = origin.row.saturating_add(body_offset).min(area.end.row);
    let body_range = RangeRef::new(CellRef::new(body_start_row, area.start.col), area.end);
    let body_kinds = out.row_kinds.get(body_offset as usize..).unwrap_or(&[]);
    let first_data_row = body_kinds.iter().take_while(|k| **k == RowKind::Header).count() as u32;
    let mut row_roles = Vec::new();
    let mut row_subheading = Vec::new();
    for rk in body_kinds.get(first_data_row as usize..).unwrap_or(&[]) {
        match *rk {
            RowKind::Subtotal => {
                row_roles.push(PivotRowRole::Subtotal(0));
                row_subheading.push(None);
            }
            RowKind::Grand => {
                row_roles.push(PivotRowRole::GrandTotal);
                row_subheading.push(None);
            }
            RowKind::Blank => {
                row_roles.push(PivotRowRole::Blank);
                row_subheading.push(None);
            }
            RowKind::Item(parent) => {
                row_roles.push(PivotRowRole::Data);
                row_subheading.push(parent.then_some(0));
            }
            _ => {
                row_roles.push(PivotRowRole::Data);
                row_subheading.push(None);
            }
        }
    }
    let page_rows = body_offset.saturating_sub(1);
    PivotStyleLayout {
        body_range: Some(body_range),
        first_header_row: 0,
        first_data_row,
        first_data_col: out.row_label_cols,
        page_rows,
        page_cols: 1,
        row_roles,
        row_subheading,
        col_roles: out.col_roles.clone(),
        col_subheading: vec![],
    }
}

/// The value cells of a PivotTable's report, for GETPIVOTDATA when a refresh did not set the
/// index (a workbook just opened from XLSX). The positions must describe the report as it is
/// stored on the sheet, not as the current source would render it: the source is recomputed only
/// to learn the layout, and the result is accepted when every label and header cell of that
/// layout equals the stored cell at the same place. A source changed since the last refresh gives
/// a different layout, so there is no trustworthy index and the lookup fails until a refresh.
pub fn index_cells(wb: &Workbook, sheet: usize, pt: &PivotTable) -> Result<Vec<PivotDataCell>, PivotIndexError> {
    let report = pt.last_range.ok_or_else(|| PivotIndexError::Other("The PivotTable has no report.".into()))?;
    let out = compute(wb, pt, sheet).map_err(PivotIndexError::Other)?;
    let sh = wb.sheet(sheet).ok_or_else(|| PivotIndexError::Other("There's no such sheet.".into()))?;
    let rows = u64::from(report.end.row) - u64::from(report.start.row) + 1;
    let cols = u64::from(report.end.col) - u64::from(report.start.col) + 1;
    if rows != u64::from(out.height().max(1)) || cols != u64::from(out.width.max(1)) {
        return Err(PivotIndexError::Stale);
    }
    let labels = [CellKind::Header, CellKind::RowLabel, CellKind::ColLabel, CellKind::Filter];
    for (r, row) in out.grid.iter().enumerate() {
        for (c, oc) in row.iter().enumerate() {
            if labels.contains(&oc.kind) && sh.value(CellRef::new(report.start.row + r as u32, report.start.col + c as u32)) != oc.value {
                return Err(PivotIndexError::Stale);
            }
        }
    }
    Ok(out.data)
}

#[cfg(test)]
mod fit_tests {
    use super::charts::{joined_match_count, joined_name_match, rebuilt_item_set, same_items, value_item_match};
    use super::data_cols_exceed_sheet;

    #[test]
    fn column_budget_counts_value_fields_and_grand_total() {
        assert!(!data_cols_exceed_sheet(64, true, 128));
        assert!(data_cols_exceed_sheet(64, true, 256));
        assert!(!data_cols_exceed_sheet(64, false, 256));
        assert!(!data_cols_exceed_sheet(16_384, false, 0));
        assert!(data_cols_exceed_sheet(16_385, false, 0));
    }
    #[test]
    fn joined_item_names_with_separator_are_rejected_when_ambiguous() {
        let saved = ["A - B - C"].map(String::from);
        let rebuilt = [["A", "B - C"].map(String::from), ["A - B", "C"].map(String::from)];
        let candidates: Vec<&[String]> = rebuilt.iter().map(|items| &items[..]).collect();
        assert_eq!(joined_match_count(&saved, &candidates), 2);
        assert!(same_items(&saved, &saved, false));
    }
    #[test]
    fn joined_match_count_precomputes_key_matches() {
        let unique = [String::from("A - B - C")];
        let ambiguous = [String::from("A - B"), String::from("C")];
        let candidates = [unique.as_slice(), ambiguous.as_slice()];
        assert_eq!(joined_match_count(&[String::from("A - B - C")], &candidates), 1);
    }
    #[test]
    fn unique_joined_item_name_matches_single_rebuilt_sequence() {
        let saved = [String::from("A - B - C")];
        let first = [String::from("A - B"), String::from("C")];
        let second = [String::from("X"), String::from("Y")];
        let candidates = [first.as_slice(), second.as_slice()];
        assert!(same_items(&saved, &first, false));
        assert_eq!(joined_match_count(&saved, &candidates), 1);
    }
    #[test]
    fn value_item_match_is_not_gated_by_joined_match() {
        let saved = [String::from("Sales"), String::from("A")];
        let value_items = [String::from("A"), String::from("Sales")];
        let joined_items = [String::from("Sales - A")];
        let candidates = [value_items.as_slice(), joined_items.as_slice()];
        assert!(value_item_match(&saved, &value_items, true));
        assert!(joined_name_match(&saved, &joined_items));
        assert_eq!(joined_match_count(&saved, &candidates), 1);
        assert!(same_items(&saved, &value_items, true));
    }
    #[test]
    fn rebuilt_item_set_matches_content() {
        let first = [String::from("A")];
        let second = [String::from("B")];
        let items = [first.as_slice(), second.as_slice()];
        let set = rebuilt_item_set(items);
        assert!(set.contains(first.as_slice()));
        assert!(!set.contains([String::from("C")].as_slice()));
    }
    #[test]
    fn style_layout_carries_tabular_and_outline_row_label_cols_with_zero_data_fields() {
        use super::*;

        for layout_mode in [PivotLayout::Tabular, PivotLayout::Outline] {
            let mut wb = Workbook::new();
            let sh = wb.sheet_mut(0).unwrap();
            for (r, row) in [
                [Value::text("Region"), Value::text("Item")],
                [Value::text("North"), Value::text("Widget")],
                [Value::text("South"), Value::text("Gadget")],
            ]
            .into_iter()
            .enumerate()
            {
                for (c, v) in row.into_iter().enumerate() {
                    sh.set_value(CellRef::new(r as u32, c as u32), v);
                }
            }
            let pt = PivotTable {
                id: 1,
                name: "Pivot1".into(),
                source: "Sheet1!$A$1:$B$3".into(),
                anchor: CellRef::new(0, 3),
                layout: layout_mode,
                rows: vec![
                    PivotField { source_col: "Region".into(), ..Default::default() },
                    PivotField { source_col: "Item".into(), ..Default::default() },
                ],
                ..Default::default()
            };
            sh.pivots.push(pt);

            let area = refresh(&mut wb, 0, 0, true).unwrap();
            let sh = wb.sheet(0).unwrap();
            let pt = &sh.pivots[0];
            let sl = pt.style_grid.0.as_ref().expect("refresh populates style_grid");
            let body = sl.body_range.unwrap();
            let body_cols = body.end.col - body.start.col + 1;
            assert_eq!(body_cols, 2, "{layout_mode:?}: 2 row fields and 0 data fields => 2 body cols (area={area})");
            assert_eq!(sl.first_data_col, 2, "{layout_mode:?}: first_data_col must equal row-label column count (2)");
            assert!(!(sl.first_data_col < body_cols), "{layout_mode:?}: has_data_cols must be false");
        }
    }
}

#[cfg(test)]
mod source_tests {
    use std::sync::Arc;

    use gridcraft_core::{RangeRef, quote_sheet};
    use gridcraft_model::{DefinedName, PivotTable, Sheet, Workbook};
    use serde_json::json;

    use super::resolve_source;

    fn name(name: &str, scope: Option<usize>, formula: &str) -> DefinedName {
        DefinedName {
            name: name.into(),
            scope,
            formula: formula.into(),
            comment: String::new(),
            hidden: false,
            uid: Default::default(),
            legacy_grid: false,
        }
    }

    /// Sheets `Report` and `data`; `rData` of sheet `data` is its A1:B3, the workbook's `rData`
    /// is Report!D1:E3.
    fn book(data: &str) -> Workbook {
        let mut wb = Workbook::new();
        Arc::make_mut(&mut wb.sheets[0]).name = "Report".into();
        wb.sheets.push(Arc::new(Sheet::new(data.to_string())));
        wb.names.push(name("rData", Some(1), &format!("{}!$A$1:$B$3", quote_sheet(data))));
        wb.names.push(name("rData", None, "Report!$D$1:$E$3"));
        wb
    }

    fn range(a: &str) -> RangeRef {
        RangeRef::parse(a).unwrap()
    }

    #[test]
    fn a_qualified_source_is_that_sheets_name_only() {
        let mut wb = book("Data");
        assert_eq!(resolve_source(&wb, "Data!rData", 0), Ok((1, range("A1:B3"))), "the local name, not the workbook's");
        // A bare name is looked up from the PivotTable's sheet, as before.
        assert_eq!(resolve_source(&wb, "rData", 0), Ok((0, range("D1:E3"))));
        assert_eq!(resolve_source(&wb, "rData", 1), Ok((1, range("A1:B3"))));
        // The local name deleted: the workbook's same-named one is not taken for it.
        wb.names.retain(|n| n.scope.is_none());
        assert!(resolve_source(&wb, "Data!rData", 0).is_err());
        assert!(resolve_source(&wb, "Nowhere!rData", 0).is_err());
    }

    #[test]
    fn a_qualified_source_on_a_sheet_that_needs_quotes() {
        let sheet = "My 'Data'";
        let wb = book(sheet);
        let source = format!("{}!rData", quote_sheet(sheet));
        assert_eq!(source, "'My ''Data'''!rData");
        assert_eq!(resolve_source(&wb, &source, 0), Ok((1, range("A1:B3"))));
    }

    #[test]
    fn renaming_the_source_sheet_renames_the_source_and_undo_reverts_it() {
        let mut s = crate::Session::new();
        s.new_workbook();
        {
            let d = s.doc_mut().unwrap();
            let wb = Arc::make_mut(&mut d.wb);
            *wb = book("Data");
            Arc::make_mut(&mut wb.sheets[0]).pivots.push(PivotTable { name: "P".into(), source: "Data!rData".into(), ..PivotTable::default() });
        }
        let source = |s: &crate::Session| s.doc().unwrap().wb.sheet(0).unwrap().pivots[0].source.clone();
        s.execute("sheet.rename", json!({"sheet": 1, "name": "O'Brien Data"})).unwrap();
        assert_eq!(source(&s), "'O''Brien Data'!rData");
        let wb = &s.doc().unwrap().wb;
        assert_eq!(resolve_source(wb, &source(&s), 0), Ok((1, range("A1:B3"))));
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(source(&s), "Data!rData");
        // Deleted, the sheet takes its name with it: the source no longer resolves.
        s.execute("home.deleteSheet", json!({"sheet": 1})).unwrap();
        assert!(resolve_source(&s.doc().unwrap().wb, &source(&s), 0).is_err());
    }
}
