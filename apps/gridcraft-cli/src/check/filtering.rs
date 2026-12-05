//! The non-gating round-trip categories for what decides which rows show: `filters` (the
//! worksheet AutoFilter and each table's filter criteria), `slicers` (each slicer's binding and
//! selection) and `hiddenLines` (hidden rows and columns with their outline level and collapsed
//! state).

use super::{Diffs, Sheet, Workbook};
use gridcraft_engine::core::{CellRef, RangeRef, col_to_letters, number_to_text};
use gridcraft_engine::formula::quote_sheet;
use gridcraft_engine::model::{AutoFilter, Color, FilterCriterion, LineInfo, PivotDateGroup, PivotSort, SlicerCrossFilter, SlicerSource};
use gridcraft_engine::pivot::slicer_tiles;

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

/// Binding and selection stay structured: report formatting is not an equality key.
pub(super) struct SlicerSnap {
    name: String,
    anchor: CellRef,
    binding: SlicerBinding,
}

enum SlicerBinding {
    Table { table: String, column: String, selected: Option<Vec<TableItem>> },
    Pivot { field: String, targets: Vec<PivotTarget> },
}

struct PivotTarget {
    sheet: String,
    name: String,
    selection: PivotSelection,
}

enum PivotSelection {
    Missing,
    All,
    Items { group: PivotDateGroup, labels: Vec<String>, numeric_keys: Vec<String> },
}

impl PivotSelection {
    fn same_selection(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Missing, Self::Missing) | (Self::All, Self::All) => true,
            (Self::Items { group: g, labels: a, numeric_keys: ka }, Self::Items { group: h, labels: b, numeric_keys: kb }) => {
                g == h
                    && a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|(x, y)| x == y || (x.eq_ignore_ascii_case(y) && ka.binary_search(x).is_err() && kb.binary_search(y).is_err()))
            }
            _ => false,
        }
    }
}

/// Sort by the tile's folded label, with stored spelling as the tiebreaker. For a numeric
/// fallback key the canonical uppercase `E` sorts before a stale lowercase `e` variant.
fn pivot_items(items: &[String]) -> Vec<String> {
    let mut items = items.to_vec();
    items.sort_unstable_by(|a, b| a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase())).then_with(|| a.cmp(b)));
    items.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    items
}

/// A selected table item: the key table tiles match it by (surrounding whitespace trimmed,
/// Unicode case folded) and the label as stored, for diagnostics.
type TableItem = (String, String);

/// One item per tile key, so two selections that light the same tiles compare equal.
fn table_items(items: &[String]) -> Vec<TableItem> {
    let mut items: Vec<_> = items.iter().map(|s| (s.trim().to_lowercase(), s.clone())).collect();
    items.sort_unstable();
    items.dedup_by(|a, b| a.0 == b.0);
    items
}

fn same_table_selection(a: Option<&[TableItem]>, b: Option<&[TableItem]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.0 == y.0),
        _ => false,
    }
}

/// Follow the same field and grouping as the XLSX cache writer and slicer tiles.
pub(super) fn slicer_snaps(wb: &Workbook) -> Vec<Vec<SlicerSnap>> {
    let pivot_selection = |sheet: &str, pivot: &str, field: &str| {
        let Some((si, pt)) =
            wb.sheet_index(sheet).and_then(|si| wb.sheet(si)?.pivots.iter().find(|p| p.name.eq_ignore_ascii_case(pivot)).map(|p| (si, p)))
        else {
            return PivotSelection::Missing;
        };
        let group = pt.field_group(field);
        pt.filters
            .iter()
            .find(|f| f.source_col.eq_ignore_ascii_case(field) && pt.filter_group(f) == group)
            .and_then(|f| f.selected.as_deref())
            .map_or(PivotSelection::All, |items| {
                let labels = pivot_items(items);
                // The plain number fallback uses exact text. Only a canonical scientific key
                // can have an ASCII case variant; skip reading the pivot source in other cases.
                let candidates: Vec<_> = if group == PivotDateGroup::None {
                    labels
                        .iter()
                        .filter_map(|s| {
                            if !s.contains(['e', 'E']) {
                                return None;
                            }
                            let n = s.parse::<f64>().ok().filter(|n| n.is_finite())?;
                            let key = number_to_text(n);
                            key.eq_ignore_ascii_case(s).then_some(key)
                        })
                        .collect()
                } else {
                    vec![]
                };
                let mut numeric_keys = Vec::new();
                if !candidates.is_empty() {
                    for tile in slicer_tiles(wb, pt, si, field, PivotSort::None, SlicerCrossFilter::None) {
                        // For text tiles the key and label are identical. A numeric fallback
                        // matters only if no stored label already selects the tile by display.
                        if tile.key != tile.label && candidates.contains(&tile.key) && !labels.iter().any(|s| s.eq_ignore_ascii_case(&tile.label)) {
                            numeric_keys.push(tile.key);
                        }
                    }
                    numeric_keys.sort_unstable();
                    numeric_keys.dedup();
                }
                PivotSelection::Items { group, labels, numeric_keys }
            })
    };
    wb.sheets
        .iter()
        .map(|s| {
            s.slicers
                .iter()
                .map(|sl| {
                    let binding = match &sl.source {
                        SlicerSource::Table { table, column, selected } => {
                            SlicerBinding::Table { table: table.clone(), column: column.clone(), selected: selected.as_deref().map(table_items) }
                        }
                        SlicerSource::Pivot { pivots, field, .. } => SlicerBinding::Pivot {
                            field: field.clone(),
                            targets: pivots
                                .iter()
                                .map(|p| PivotTarget {
                                    sheet: p.sheet.clone(),
                                    name: p.name.clone(),
                                    selection: pivot_selection(&p.sheet, &p.name, field),
                                })
                                .collect(),
                        },
                    };
                    SlicerSnap { name: sl.name.clone(), anchor: sl.anchor.cell, binding }
                })
                .collect()
        })
        .collect()
}

fn json<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn table_selection_text(selected: Option<&[TableItem]>) -> String {
    selected.map_or_else(|| "all".into(), |items| json(&items.iter().map(|(_, label)| label).collect::<Vec<_>>()))
}

fn color_text(color: Color) -> String {
    match color {
        Color::Auto => "automatic".into(),
        Color::Rgb(rgb) => format!("#{rgb:06X}"),
        Color::Theme(slot, tint) => format!("theme slot {slot}, tint {tint}‰"),
    }
}

fn criterion_text(c: &FilterCriterion) -> String {
    match c {
        FilterCriterion::Values { values, blanks, identities } => {
            let mut text = format!("values {}", json(values));
            if *blanks {
                text.push_str(" including blanks");
            }
            if !identities.is_empty() {
                text.push_str("; exact items ");
                text.push_str(&json(identities));
            }
            text
        }
        FilterCriterion::Custom { a: (op, value), b, and } => {
            let mut text = format!("custom {op} {}", json(value));
            if let Some((op, value)) = b {
                text.push_str(&format!(" {} {op} {}", if *and { "and" } else { "or" }, json(value)));
            }
            text
        }
        FilterCriterion::Top10 { bottom, percent, count } => {
            format!("{} {count}{}", if *bottom { "bottom" } else { "top" }, if *percent { "%" } else { " items" })
        }
        FilterCriterion::AboveAverage(above) => if *above { "above average" } else { "below average" }.into(),
        FilterCriterion::FillColor(color) => format!("fill color {}", color_text(*color)),
        FilterCriterion::FontColor(color) => format!("font color {}", color_text(*color)),
        FilterCriterion::AutomaticFontColor => "font color explicitly automatic".into(),
        FilterCriterion::Icon { set, id } => match id {
            Some(id) => format!("icon {id} in {}", json(set)),
            None => format!("no icon in {}", json(set)),
        },
    }
}

fn criteria_text(cs: &[(u64, &FilterCriterion)]) -> String {
    if cs.is_empty() { "(none)".into() } else { cs.iter().map(|(_, c)| criterion_text(c)).collect::<Vec<_>>().join("; ") }
}

/// Compare by worksheet column, retaining every stored criterion even for repeated offsets.
fn diff_criteria(
    d: &mut Diffs,
    at: &dyn Fn(CellRef) -> String,
    (a, ca): (CellRef, &[(u32, FilterCriterion)]),
    (b, cb): (CellRef, &[(u32, FilterCriterion)]),
) {
    if a.col == b.col && ca == cb {
        return;
    }
    fn by_col(start: u32, cs: &[(u32, FilterCriterion)]) -> Vec<(u64, &FilterCriterion)> {
        let mut out: Vec<_> = cs.iter().map(|(off, c)| (u64::from(start) + u64::from(*off), c)).collect();
        out.sort_by_key(|(col, _)| *col);
        out
    }
    let (ma, mb) = (by_col(a.col, ca), by_col(b.col, cb));
    let (mut ia, mut ib) = (ma.chunk_by(|x, y| x.0 == y.0).peekable(), mb.chunk_by(|x, y| x.0 == y.0).peekable());
    loop {
        let col = match (ia.peek(), ib.peek()) {
            (None, None) => break,
            (Some(x), Some(y)) => x[0].0.min(y[0].0),
            (Some(x), None) | (None, Some(x)) => x[0].0,
        };
        let x = ia.next_if(|x| x[0].0 == col).unwrap_or_default();
        let y = ib.next_if(|y| y[0].0 == col).unwrap_or_default();
        if x != y {
            let header = if x.is_empty() { b } else { a };
            d.push(|| {
                let at = u32::try_from(col).map_or_else(|_| format!("{} (column {})", at(header), col + 1), |c| at(CellRef::new(header.row, c)));
                format!("{at}: {} → {}", criteria_text(x), criteria_text(y))
            });
        }
    }
}

fn autofilter_text(af: &AutoFilter) -> String {
    match af.criteria.len() {
        0 => format!("AutoFilter {}", af.range.a1()),
        1 => format!("AutoFilter {} (1 filter entry)", af.range.a1()),
        n => format!("AutoFilter {} ({n} filter entries)", af.range.a1()),
    }
}

/// `filters` for one pair of sheets. The gating `tables` category compares the table inventory
/// (including stored name spelling); here we pair by case-insensitive table name.
pub(super) fn diff_filters(d: &mut Diffs, name: &str, a: &FilterSnap, sb: &Sheet) {
    let at = |c: CellRef| format!("{name}!{}", c.a1());
    match (&a.autofilter, &sb.autofilter) {
        (None, None) => {}
        (Some(x), Some(y)) => {
            if x.range != y.range {
                d.push(|| format!("{name}!{}: AutoFilter {} → AutoFilter {}", x.range.start.a1(), x.range.a1(), y.range.a1()));
            }
            diff_criteria(d, &at, (x.range.start, &x.criteria), (y.range.start, &y.criteria));
        }
        (Some(x), None) => d.push(|| format!("{name}!{}: {} → (none)", x.range.start.a1(), autofilter_text(x))),
        (None, Some(y)) => d.push(|| format!("{name}!{}: (none) → {}", y.range.start.a1(), autofilter_text(y))),
    }
    for TableFilter { name: table, range, criteria } in &a.tables {
        let lower = table.to_lowercase();
        let Some(tb) = sb.tables.iter().find(|t| t.name.to_lowercase() == lower) else { continue };
        let at = |c: CellRef| format!("{name}!{} ({table})", c.a1());
        diff_criteria(d, &at, (range.start, criteria), (tb.range.start, &tb.filter));
    }
}

impl SlicerBinding {
    fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            // Tiles and the writer find the table and column ignoring case, and the read-back
            // spells them as the table does; a case-only difference changes nothing shown.
            (Self::Table { table: a, column: x, .. }, Self::Table { table: b, column: y, .. }) => {
                a.eq_ignore_ascii_case(b) && x.eq_ignore_ascii_case(y)
            }
            (Self::Pivot { field: x, targets: a }, Self::Pivot { field: y, targets: b }) => {
                x.eq_ignore_ascii_case(y)
                    && a.len() == b.len()
                    && a.iter().all(|p| p.partner(b).is_some())
                    && b.iter().all(|p| p.partner(a).is_some())
            }
            _ => false,
        }
    }

    fn description(&self) -> String {
        match self {
            Self::Table { table, column, .. } => format!("{table}[{column}]"),
            Self::Pivot { field, targets } => {
                let names = targets.iter().map(PivotTarget::reference).collect::<Vec<_>>().join(", ");
                format!("PivotTables {names} field {field}")
            }
        }
    }
}

impl PivotTarget {
    fn same_target(&self, other: &Self) -> bool {
        self.sheet.eq_ignore_ascii_case(&other.sheet) && self.name.eq_ignore_ascii_case(&other.name)
    }

    fn partner<'a>(&self, targets: &'a [Self]) -> Option<&'a Self> {
        targets.iter().find(|p| self.same_target(p))
    }

    fn reference(&self) -> String {
        format!("{}!{}", quote_sheet(&self.sheet), self.name)
    }

    fn selection_text(&self) -> String {
        let selected = match &self.selection {
            PivotSelection::Missing => "(missing PivotTable)".into(),
            PivotSelection::All => "all".into(),
            PivotSelection::Items { group, labels, .. } => {
                let level = match group {
                    PivotDateGroup::None => "",
                    PivotDateGroup::Years => "years ",
                    PivotDateGroup::Quarters => "quarters ",
                    PivotDateGroup::Months => "months ",
                    PivotDateGroup::Days => "days ",
                };
                format!("{level}{}", json(labels))
            }
        };
        format!("{} {selected}", self.reference())
    }
}

/// `slicers` for one pair of sheets: slicers pair by name.
pub(super) fn diff_slicers(d: &mut Diffs, name: &str, a: &[SlicerSnap], b: &[SlicerSnap]) {
    let find = |list: &[SlicerSnap], n: &str| list.iter().position(|s| s.name == n);
    let at = |s: &SlicerSnap, suffix: &str| format!("{name}!{} (slicer {}{suffix})", s.anchor.a1(), s.name);
    for x in a {
        let Some(j) = find(b, &x.name) else {
            d.push(|| format!("{}: {} → (none)", at(x, ""), x.binding.description()));
            continue;
        };
        let y = &b[j];
        if !x.binding.same_source(&y.binding) {
            d.push(|| format!("{}: {} → {}", at(x, " source"), x.binding.description(), y.binding.description()));
        }
        match (&x.binding, &y.binding) {
            (SlicerBinding::Table { selected: a, .. }, SlicerBinding::Table { selected: b, .. })
                if !same_table_selection(a.as_deref(), b.as_deref()) =>
            {
                d.push(|| format!("{}: {} → {}", at(x, " selection"), table_selection_text(a.as_deref()), table_selection_text(b.as_deref())));
            }
            (SlicerBinding::Pivot { targets: a, .. }, SlicerBinding::Pivot { targets: b, .. }) => {
                for pa in a {
                    if let Some(pb) = pa.partner(b)
                        && !pa.selection.same_selection(&pb.selection)
                    {
                        d.push(|| format!("{}: {} → {}", at(x, " selection"), pa.selection_text(), pb.selection_text()));
                    }
                }
                // The slicer's tiles use the first connected PivotTable that exists. Reordering
                // otherwise identical bindings matters when that changes the displayed selection.
                fn primary(targets: &[PivotTarget]) -> Option<&PivotTarget> {
                    targets.iter().find(|p| !matches!(p.selection, PivotSelection::Missing))
                }
                if let (Some(pa), Some(pb)) = (primary(a), primary(b))
                    && !pa.same_target(pb)
                    && !pa.selection.same_selection(&pb.selection)
                {
                    d.push(|| format!("{}: {} → {}", at(x, " primary selection"), pa.selection_text(), pb.selection_text()));
                }
            }
            _ => {}
        }
    }
    for y in b.iter().filter(|y| find(a, &y.name).is_none()) {
        d.push(|| format!("{}: (none) → {}", at(y, ""), y.binding.description()));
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
                let lines = if rows {
                    format!("{}:{}", u64::from(first) + 1, u64::from(last) + 1)
                } else {
                    format!("{}:{}", col_to_letters(first), col_to_letters(last))
                };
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
