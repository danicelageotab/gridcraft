//! The non-gating round-trip categories for what decides which rows show: `filters` (the
//! worksheet AutoFilter and each table's filter criteria), `slicers` (each slicer's binding and
//! selection) and `hiddenLines` (hidden rows and columns with their outline level and collapsed
//! state).

use super::{BTreeMap, Diffs, Sheet};
use gridcraft_engine::core::{CellRef, RangeRef, col_to_letters};
use gridcraft_engine::formula::quote_sheet;
use gridcraft_engine::model::{AutoFilter, FilterCriterion, LineInfo, SlicerSource};
use std::sync::Arc;

/// What the `filters` category keeps of a sheet: its AutoFilter and each table's criteria.
pub(super) struct FilterSnap {
    autofilter: Option<AutoFilter>,
    tables: Vec<TableFilter>,
}

/// A table's filter criteria (column offset within the table → criterion), with the table's name
/// and range.
struct TableFilter {
    name: String,
    range: RangeRef,
    criteria: Vec<(u32, FilterCriterion)>,
}

impl FilterSnap {
    /// Moves the filters out of `sheet`, which is about to be dropped.
    pub(super) fn take(sheet: &mut Sheet) -> Self {
        let tables =
            sheet.tables.iter_mut().map(|t| TableFilter { name: t.name.clone(), range: t.range, criteria: std::mem::take(&mut t.filter) }).collect();
        Self { autofilter: sheet.autofilter.take(), tables }
    }
}

/// A slicer as the `slicers` category compares it.
pub(super) struct SlicerSnap {
    name: String,
    /// What it filters: `Table1[Region]`, or the PivotTables and the field.
    source: String,
    /// What is selected: a table slicer's own selection; for a PivotTable slicer, each of its
    /// PivotTables' filter on the field, where the model keeps that selection.
    selection: String,
}

fn selection_text(selected: Option<&Vec<String>>) -> String {
    selected.map_or_else(|| "all".to_string(), |v| serde_json::to_string(v).unwrap_or_default())
}

/// The slicers of each sheet of `sheets`, in sheet order. PivotTable slicers read their selection
/// from the PivotTables they name, which may be on other sheets.
pub(super) fn slicer_snaps(sheets: &[Arc<Sheet>]) -> Vec<Vec<SlicerSnap>> {
    let pivot_selection = |sheet: &str, pivot: &str, field: &str| -> String {
        let sheet = sheet.to_lowercase();
        let found = sheets.iter().find(|s| s.name.to_lowercase() == sheet).and_then(|s| s.pivots.iter().find(|p| p.name == pivot));
        match found {
            Some(p) => selection_text(p.filters.iter().find(|f| f.source_col == field).and_then(|f| f.selected.as_ref())),
            None => "(no such PivotTable)".to_string(),
        }
    };
    sheets
        .iter()
        .map(|s| {
            s.slicers
                .iter()
                .map(|sl| {
                    let (source, selection) = match &sl.source {
                        SlicerSource::Table { table, column, selected } => (format!("{table}[{column}]"), selection_text(selected.as_ref())),
                        SlicerSource::Pivot { pivots, field, .. } => {
                            let names: Vec<String> = pivots.iter().map(|p| format!("{}!{}", quote_sheet(&p.sheet), p.name)).collect();
                            let chosen: Vec<String> =
                                pivots.iter().zip(&names).map(|(p, n)| format!("{n} {}", pivot_selection(&p.sheet, &p.name, field))).collect();
                            (format!("PivotTables {} field {field}", names.join(", ")), chosen.join("; "))
                        }
                    };
                    SlicerSnap { name: sl.name.clone(), source, selection }
                })
                .collect()
        })
        .collect()
}

fn criterion_text(c: Option<&FilterCriterion>) -> String {
    c.map_or_else(|| "(none)".to_string(), |c| format!("{c:?}"))
}

/// Compares criteria by the sheet column they filter (`start_col` + the offset they are stored
/// under), reporting each at that column's cell in `header_row`.
fn diff_criteria(
    d: &mut Diffs,
    at: &dyn Fn(CellRef) -> String,
    header_row: u32,
    (start_a, ca): (u32, &[(u32, FilterCriterion)]),
    (start_b, cb): (u32, &[(u32, FilterCriterion)]),
) {
    fn by_col(start: u32, cs: &[(u32, FilterCriterion)]) -> BTreeMap<u32, &FilterCriterion> {
        cs.iter().map(|(off, c)| (start.saturating_add(*off), c)).collect()
    }
    let (ma, mb) = (by_col(start_a, ca), by_col(start_b, cb));
    for &col in ma.keys().chain(mb.keys().filter(|k| !ma.contains_key(k))) {
        let (x, y) = (ma.get(&col).copied(), mb.get(&col).copied());
        if x != y {
            d.push(|| format!("{}: {} → {}", at(CellRef::new(header_row, col)), criterion_text(x), criterion_text(y)));
        }
    }
}

fn autofilter_text(af: Option<&AutoFilter>) -> String {
    match af {
        None => "(none)".to_string(),
        Some(af) if af.criteria.is_empty() => format!("AutoFilter {}", af.range.a1()),
        Some(af) => format!("AutoFilter {} with {} criteria", af.range.a1(), af.criteria.len()),
    }
}

/// `filters` for one pair of sheets; `name` is the quoted sheet name. Tables pair by name, as
/// the `tables` category identifies them (table names ignore case, as in Excel); a table on one
/// side only is the `tables` category's difference.
pub(super) fn diff_filters(d: &mut Diffs, name: &str, a: &FilterSnap, sb: &Sheet) {
    let at = |c: CellRef| format!("{name}!{}", c.a1());
    match (&a.autofilter, &sb.autofilter) {
        (None, None) => {}
        (Some(x), Some(y)) => {
            if x.range != y.range {
                d.push(|| format!("{name}: AutoFilter {} → {}", x.range.a1(), y.range.a1()));
            }
            diff_criteria(d, &at, x.range.start.row, (x.range.start.col, &x.criteria), (y.range.start.col, &y.criteria));
        }
        (x, y) => d.push(|| format!("{name}: {} → {}", autofilter_text(x.as_ref()), autofilter_text(y.as_ref()))),
    }
    for TableFilter { name: table, range, criteria } in &a.tables {
        let lower = table.to_lowercase();
        let Some(tb) = sb.tables.iter().find(|t| t.name.to_lowercase() == lower) else { continue };
        let at = |c: CellRef| format!("{name}!{} ({table})", c.a1());
        diff_criteria(d, &at, range.start.row, (range.start.col, criteria), (tb.range.start.col, &tb.filter));
    }
}

/// `slicers` for one pair of sheets: slicers pair by name.
pub(super) fn diff_slicers(d: &mut Diffs, name: &str, a: &[SlicerSnap], b: &[SlicerSnap]) {
    let find = |list: &'_ [SlicerSnap], n: &str| list.iter().position(|s| s.name == n);
    for x in a {
        match find(b, &x.name) {
            None => d.push(|| format!("{name}: lost slicer {} ({}, selected {})", x.name, x.source, x.selection)),
            Some(j) => {
                let y = &b[j];
                if x.source != y.source {
                    d.push(|| format!("{name}: slicer {} source: {} → {}", x.name, x.source, y.source));
                }
                if x.selection != y.selection {
                    d.push(|| format!("{name}: slicer {} selection: {} → {}", x.name, x.selection, y.selection));
                }
            }
        }
    }
    for y in b.iter().filter(|y| find(a, &y.name).is_none()) {
        d.push(|| format!("{name}: gained slicer {} ({}, selected {})", y.name, y.source, y.selection));
    }
}

/// What `hiddenLines` compares of a row or column: hidden, outline level, collapsed.
type LineState = (bool, u8, bool);

fn line_state(l: Option<&LineInfo>) -> LineState {
    l.map_or((false, 0, false), |l| (l.hidden, l.outline, l.collapsed))
}

fn line_state_text((hidden, outline, collapsed): LineState) -> String {
    let mut s = if hidden { "hidden" } else { "visible" }.to_string();
    if outline > 0 {
        s.push_str(&format!(", outline {outline}"));
    }
    if collapsed {
        s.push_str(", collapsed");
    }
    s
}

/// `hiddenLines` for one pair of sheets. Only lines stored on either side are visited (an
/// unstored line is visible, at outline level 0, not collapsed), and consecutive lines with the
/// same change are reported as one range, so the grid is never expanded and unhiding every row
/// of a sheet is one report line.
pub(super) fn diff_hidden_lines(d: &mut Diffs, name: &str, sa: &Sheet, sb: &Sheet) {
    for (la, lb, rows) in [(&sa.rows, &sb.rows, true), (&sa.cols, &sb.cols, false)] {
        let mut report = |(first, last, x, y): (u32, u32, LineState, LineState)| {
            d.push(|| {
                // Written out rather than through `RangeRef::a1`, which can't tell every row from
                // every column.
                let lines = if rows { format!("{}:{}", first + 1, last + 1) } else { format!("{}:{}", col_to_letters(first), col_to_letters(last)) };
                format!("{name}!{lines}: {} → {}", line_state_text(x), line_state_text(y))
            });
        };
        let (mut ia, mut ib) = (la.iter().peekable(), lb.iter().peekable());
        let mut run: Option<(u32, u32, LineState, LineState)> = None;
        loop {
            let (i, x, y) = match (ia.peek().map(|e| *e.0), ib.peek().map(|e| *e.0)) {
                (None, None) => break,
                (Some(i), Some(j)) if i == j => (i, ia.next().map(|e| e.1), ib.next().map(|e| e.1)),
                (Some(i), Some(j)) if j < i => (j, None, ib.next().map(|e| e.1)),
                (None, Some(j)) => (j, None, ib.next().map(|e| e.1)),
                (Some(i), _) => (i, ia.next().map(|e| e.1), None),
            };
            let (x, y) = (line_state(x), line_state(y));
            if x == y {
                continue;
            }
            match &mut run {
                Some((_, last, rx, ry)) if last.checked_add(1) == Some(i) && (*rx, *ry) == (x, y) => *last = i,
                _ => {
                    if let Some(done) = run.replace((i, i, x, y)) {
                        report(done);
                    }
                }
            }
        }
        if let Some(done) = run {
            report(done);
        }
    }
}
