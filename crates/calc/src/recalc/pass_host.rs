use std::collections::{BTreeMap, BTreeSet};

use super::data_table::{Layout, Scenario, TABLE_DEPTH, TableWork, Tables};
use super::graph::{HashMap, HashSet, Key};
use super::{Evaluator, Host, OneCellReading, Workbook, reads_linked, stack_position};
use crate::eval::{PivotIndexState, RangeSum};
use crate::spill_index::{Cover, SpillIndex};
use gridcraft_core::{Array, CellError, CellRef, RangeRef, Value};
use gridcraft_formula::Expr;

/// Formulas a formula may calculate on demand one inside the other (each needing one another's
/// value before it is done). Each level takes stack, so a chain deeper than this is suspended and
/// calculated from the top instead (see [`PassHost::calculate`]): long dependency chains calculate
/// whatever order they come in, with bounded stack.
const MAX_NESTED: usize = 64;

/// Formula evaluations iterative calculation may spend on one recalculation (passes × formulas
/// evaluated again), however high Maximum Iterations is.
const MAX_ITERATION_WORK: usize = 10_000_000;

/// A scenario learns spill layout by retrying reads, like the enclosing recalculation rounds.
const MAX_SCENARIO_PASSES: usize = 8;

/// A block's fold by last row, or `None` when it can't be summed from constants.
type BlockSums = std::collections::BTreeMap<u32, Option<RangeSum>>;
type ScenarioSpillAreas = BTreeMap<Key, Option<RangeRef>>;

/// Maximum cells in a single range array kept in [`PassHost::range_cache`], and total cells cached
/// across all ranges before the cache is evicted to bound pass memory.
const MAX_SINGLE_CACHE_CELLS: usize = 524_288;
const MAX_RANGE_CACHE_CELLS: usize = 4_000_000;
pub(super) struct PassHost<'a> {
    wb: &'a Workbook,
    exprs: &'a HashMap<Key, (std::sync::Arc<Expr>, i32, i32)>,
    pub(super) results: HashMap<Key, Value>,
    pending: HashSet<Key>,
    in_progress: HashSet<Key>,
    /// Values formulas showed before this pass cleared spill layout.
    saved: Option<&'a HashMap<Key, Value>>,
    /// New spills found during the pass: anchor → array.
    pub(super) spills: HashMap<Key, std::sync::Arc<Array>>,
    /// Where the areas in `spills` are, so a read finds the ones it meets without scanning them all.
    spill_index: SpillIndex,
    /// Used range per sheet: the workbook doesn't change during a pass, and working it out walks
    /// every row, so once per sheet rather than once per range read.
    used: HashMap<usize, Option<RangeRef>>,
    /// Evaluated range arrays (`(sheet, range)` → `(Arc<Array>, index_accounted)`) once every cell
    /// in the range has finished evaluating; entries on a sheet are invalidated only when a
    /// multi-cell dynamic-array spill lands on that sheet.
    range_cache: HashMap<(usize, RangeRef), (std::sync::Arc<Array>, bool)>,
    range_cache_cells: usize,
    /// Bounding box of kept spills per sheet, maintained incrementally so `used_range` and
    /// `range_sum` stay O(1) even when hundreds of spills exist on another sheet.
    sheet_spill_bounds: HashMap<usize, RangeRef>,
    rng: &'a mut u64,
    /// Who held a spill before the calculation; unset: every formula did (reading order decides).
    pub(super) standing: Option<&'a super::Standing>,
    now: f64,
    cycle: bool,
    pub(super) cycles: Vec<Key>,
    depth: usize,
    /// A formula needed at [`MAX_NESTED`] levels deep: the evaluations in progress are abandoned
    /// and it is calculated first.
    suspend: Option<Key>,
    /// Formulas whose evaluation was abandoned for another one, to be calculated again after it.
    /// They all need it, so reading one of them while it is calculated is a circular reference,
    /// as reading a formula in progress is.
    waiting: HashSet<Key>,
    /// The formulas abandoned since the last suspension.
    abandoned: Vec<Key>,
    /// Other formulas read at [`MAX_NESTED`] levels deep by the evaluations being abandoned. They
    /// are calculated along with the suspended one, rather than one per restart (a wide range
    /// read at the limit would restart the abandoned evaluations once per cell in it).
    also: Vec<Key>,
    /// Suspensions so far (tests check that a wide read at the limit needs one, not one per cell).
    #[cfg(test)]
    pub(super) suspensions: usize,
    /// Spilled values looked at by range reads (tests check that a read outside a large spill
    /// looks at none of it).
    #[cfg(test)]
    pub(super) spill_visits: usize,
    /// Number of value slots allocated by dense range reads.
    #[cfg(test)]
    pub(super) materialized_range_cells: usize,
    /// The formulas in `cycles`.
    cycle_seen: HashSet<Key>,
    /// Iterative calculation: a circular reference reads the cell's previous value instead of
    /// giving `#CIRC!`.
    pub(super) iterate: bool,
    /// Values from the previous iteration; cells not in it read their stored value.
    prev: HashMap<Key, Value>,
    /// Formulas being evaluated, innermost last (kept only when iterating).
    stack: Vec<Key>,
    /// Formulas found on a circular reference (when iterating).
    pub(super) members: HashSet<Key>,
    /// Results that read a previous value, directly or through other formulas.
    pub(super) tainted: HashSet<Key>,
    /// Whether the formula being evaluated has read a previous value.
    taint: bool,
    /// Whether the formula being evaluated used something in a linked workbook that can't be
    /// calculated from the link's saved values ([`Host::note_unknown_link`]).
    unknown_link: bool,
    /// After an edit, the formulas that read a changed cell, directly or through other formulas
    /// (see [`Calc::readers`]). A formula over something uncalculable in a linked workbook keeps
    /// the value it showed unless it is one of them; then it is calculated, the uncalculable part
    /// being `#REF!`. `None` (loading, F9): every such formula keeps its value.
    pub(super) reached: Option<&'a HashSet<Key>>,
    /// "Set precision as displayed" is on: results are rounded to their cells' formats before
    /// they are stored or read by other formulas.
    precision: Option<crate::DisplayedPrecision>,
    /// `stack_position()` where the outermost formula being calculated started.
    stack_top: usize,
    /// Whether an evaluation ran past the stack budget since the innermost formula started.
    out_of_stack: bool,
    /// Sum and count of blocks that hold only constants, for `range_sum`. Keyed by sheet, first
    /// cell and last column; each value maps a last row to the block's result (`None`: the block
    /// has a formula, a Python cell, an error value or a spilled value, so every longer one has too).
    sums: HashMap<(usize, CellRef, u32), BlockSums>,
    /// The kept results of the Python cells in the pass: a Python cell isn't evaluated, its
    /// result is laid out (an array spills from the cell, as a formula's does). Each one is in
    /// `pending` until it is laid out, so a formula that reads it first gets its new value.
    python: HashMap<Key, Value>,
    /// How SUMPRODUCT reads a reference that holds one cell: the current Excel's, unless
    /// [`evaluate_expr_as`](super::evaluate_expr_as) reads an older Excel's cache again.
    pub(super) reading: OneCellReading,
    /// Memoized lazy pivot-index build outcomes per `(sheet, pivot_idx)` for this pass so
    /// repeated `GETPIVOTDATA` formulas against a stale/unindexable pivot do not rebuild the
    /// pivot index on every call.
    pivot_index_state: HashMap<(usize, usize), PivotIndexState>,
    tables: Option<&'a Tables>,
    table_work: Option<&'a TableWork<'a>>,
    table_anchors: HashSet<Key>,
    active_tables: Vec<Key>,
    scenario: Option<&'a Scenario<'a>>,
    /// Actual spill footprints learned by an earlier attempt at this same scenario.
    scenario_layout: Option<&'a SpillIndex>,
    /// Spill collisions resolved by the preceding attempt, applied before any dependent reads.
    scenario_blocked_spills: Option<&'a HashSet<Key>>,
    /// Spill proposals that pass the sheet's obstruction checks, including last attempt's losers.
    scenario_spill_candidates: Vec<(Key, RangeRef)>,
    /// Bounds of potentially spill-backed reads per sheet, only collected in a scenario.
    scenario_reads: std::collections::BTreeMap<usize, RangeRef>,
    /// Spill anchors whose reevaluation found a cycle through a learned child.
    scenario_cyclic_spills: HashSet<Key>,
    /// Actual scenario ranges (or no spill) for overlapping standing formula spills.
    scenario_spill_areas: Option<&'a ScenarioSpillAreas>,
    scenario_spill_probes: BTreeSet<Key>,
}

impl<'a> PassHost<'a> {
    pub(super) fn new(
        wb: &'a Workbook,
        exprs: &'a HashMap<Key, (std::sync::Arc<Expr>, i32, i32)>,
        rng: &'a mut u64,
        now: f64,
        saved: Option<&'a HashMap<Key, Value>>,
    ) -> Self {
        PassHost {
            wb,
            exprs,
            results: HashMap::with_capacity_and_hasher(exprs.len(), Default::default()),
            pending: exprs.keys().copied().collect(),
            in_progress: HashSet::default(),
            saved,
            spills: HashMap::default(),
            spill_index: SpillIndex::default(),
            used: HashMap::default(),
            range_cache: HashMap::default(),
            range_cache_cells: 0,
            sheet_spill_bounds: HashMap::default(),
            rng,
            standing: None,
            now,
            cycle: false,
            cycles: vec![],
            depth: 0,
            suspend: None,
            waiting: HashSet::default(),
            abandoned: Vec::new(),
            also: Vec::new(),
            #[cfg(test)]
            suspensions: 0,
            #[cfg(test)]
            spill_visits: 0,
            #[cfg(test)]
            materialized_range_cells: 0,
            cycle_seen: HashSet::default(),
            iterate: false,
            prev: HashMap::default(),
            stack: Vec::new(),
            members: HashSet::default(),
            tainted: HashSet::default(),
            taint: false,
            unknown_link: false,
            reached: None,
            precision: wb.calc.precision_as_displayed.then(crate::DisplayedPrecision::new),
            stack_top: 0,
            out_of_stack: false,
            sums: HashMap::default(),
            python: HashMap::default(),
            reading: OneCellReading::default(),
            pivot_index_state: HashMap::default(),
            tables: None,
            table_work: None,
            table_anchors: HashSet::default(),
            active_tables: Vec::new(),
            scenario: None,
            scenario_layout: None,
            scenario_blocked_spills: None,
            scenario_spill_candidates: Vec::new(),
            scenario_reads: Default::default(),
            scenario_cyclic_spills: HashSet::default(),
            scenario_spill_areas: None,
            scenario_spill_probes: BTreeSet::new(),
        }
    }

    /// Adds the dirty Python cells of the pass and their kept results: like the formulas, they
    /// are pending until laid out, so every read path calculates them before reading them.
    pub(super) fn with_python(mut self, python: HashMap<Key, Value>) -> Self {
        self.pending.extend(python.keys().copied());
        self.python = python;
        self
    }

    pub(super) fn set_data_tables(&mut self, tables: &'a Tables, work: &'a TableWork<'a>, dirty: Option<&[Key]>) {
        self.tables = Some(tables);
        self.table_work = Some(work);
        self.table_anchors.extend(dirty.into_iter().flatten().copied().filter(|k| tables.get(*k).is_some()));
    }

    fn scenario_spills(&self) -> Option<&'a SpillIndex> {
        self.scenario?;
        let work = self.table_work?;
        Some(work.saved_spills.get_or_init(|| {
            let mut index = SpillIndex::default();
            // Full recalculation clears the sheet's old spills before evaluating anything.
            if let Some(standing) = self.standing {
                for (&key, &range) in &standing.areas {
                    if self.wb.sheet(key.0).and_then(|s| s.cell(key.1)).is_some_and(|c| c.formula.is_some()) {
                        index.insert_rect(key, range, false);
                    }
                }
            }
            for (sheet, sh) in self.wb.sheets.iter().enumerate() {
                for (&anchor, &range) in &sh.spill_ranges {
                    if sh.cell(anchor).is_some_and(|c| c.formula.is_some()) {
                        index.insert_rect((sheet, anchor), range, false);
                    }
                }
            }
            index
        }))
    }

    fn note_scenario_read(&mut self, sheet: usize, range: RangeRef) {
        self.scenario_reads.entry(sheet).and_modify(|bounds| *bounds = bounds.union(&range)).or_insert(range);
    }

    fn scenario_spills_meet(&self, sheet: usize, range: RangeRef) -> bool {
        self.scenario_layout.is_some_and(|i| i.intersects(sheet, range)) || self.scenario_spills().is_some_and(|i| i.intersects(sheet, range))
    }

    fn compute_scenario_spill(&mut self, key: Key) -> Value {
        let work = self.table_work;
        let cycles = work.map_or(0, |w| w.cycles.get());
        if self.depth == 0 {
            self.calculate(key);
        }
        let value = self.compute(key);
        if work.is_some_and(|w| w.cycles.get() != cycles) && self.scenario_layout.is_some_and(|i| i.area(key.0, key.1).is_some()) {
            self.scenario_cyclic_spills.insert(key);
        }
        value
    }

    fn scenario_spill_blocked(&mut self, key: Key, range: RangeRef) -> bool {
        let Some(blocked) = self.scenario_blocked_spills else { return false };
        if self.standing_scenario_spill_blocks(key, range) {
            return true;
        }
        self.scenario_spill_candidates.push((key, range));
        // Discover competitors even if the source reads only this anchor: a contested
        // array must either spill in full or return #SPILL!.
        self.note_scenario_read(key.0, range);
        blocked.contains(&key)
    }

    fn standing_scenario_spill_blocks(&mut self, (sheet, anchor): Key, range: RangeRef) -> bool {
        let Some(saved) = self.scenario_spills() else { return false };
        if !saved.intersects(sheet, range) {
            return false;
        }
        let mut hits = Vec::new();
        saved.meeting(sheet, range, &mut hits);
        let mut blocked = false;
        for other in hits.into_iter().filter(|&other| other != anchor) {
            let key = (sheet, other);
            let Some(shared) = saved.area(sheet, other).and_then(|(old, _)| old.intersection(&range)) else { continue };
            // The standing spill has priority on the cells it already holds, but only if
            // recomputing it under these inputs still occupies those cells.
            self.scenario_spill_probes.insert(key);
            blocked |= match self.scenario_spill_areas.and_then(|areas| areas.get(&key)) {
                Some(actual) => actual.is_some_and(|area| area.intersects(&shared)),
                None => true,
            };
        }
        blocked
    }

    fn resolve_scenario_spill_probes(&mut self, areas: &mut ScenarioSpillAreas) {
        while let Some(key) = self.scenario_spill_probes.pop_first() {
            if areas.contains_key(&key) {
                continue;
            }
            self.calculate(key);
            areas.insert(key, self.spill_index.area(key.0, key.1).filter(|(_, empty)| !empty).map(|(range, _)| range));
        }
    }

    /// A spill grows down and right. Check only formula anchors northwest of the reads, and
    /// only scan the new part of that window when probing an anchor leads to further reads.
    fn discover_scenario_spills(&mut self, work: &TableWork<'_>, areas: &mut ScenarioSpillAreas) -> (Vec<(Key, RangeRef)>, HashSet<Key>) {
        let mut reads = BTreeMap::<usize, RangeRef>::new();
        let wb = self.wb;
        while !self.scenario_reads.is_empty() || !self.scenario_spill_probes.is_empty() {
            self.resolve_scenario_spill_probes(areas);
            if self.scenario_reads.is_empty() {
                continue;
            }
            let Some(candidates) = work.spill_candidates() else { return Default::default() };
            for (sheet, range) in std::mem::take(&mut self.scenario_reads) {
                let Some(sh) = wb.sheet(sheet) else { continue };
                let prior = reads.get(&sheet).copied();
                let bounds = prior.map_or(range, |known| known.union(&range));
                reads.insert(sheet, bounds);
                let end = bounds.end;
                let first = CellRef::new(0, 0);
                let windows = match prior {
                    None => [Some(RangeRef::new(first, end)), None],
                    Some(old) => [
                        (end.row > old.end.row).then(|| RangeRef::new(CellRef::new(old.end.row + 1, 0), end)),
                        (end.col > old.end.col).then(|| RangeRef::new(CellRef::new(0, old.end.col + 1), CellRef::new(old.end.row, end.col))),
                    ],
                };
                for window in windows.into_iter().flatten() {
                    let start = candidates.partition_point(|&(s, at)| (s, at.row) < (sheet, window.start.row));
                    for &(s, at) in &candidates[start..] {
                        if s != sheet || at.row > window.end.row {
                            break;
                        }
                        if !work.spend(1) {
                            return Default::default();
                        }
                        let k = (sheet, at);
                        if window.contains(at)
                            && !self.results.contains_key(&k)
                            && sh.cell(at).and_then(|c| c.formula.as_ref()).is_some_and(|f| f.data_table().is_none())
                        {
                            self.calculate(k);
                        }
                    }
                }
            }
        }
        let saved = self.scenario_spills();
        let mut learned = std::mem::take(&mut self.scenario_spill_candidates);
        learned.retain(|(key, _)| !self.scenario_cyclic_spills.contains(key));
        let mut blocked = HashSet::default();
        let mut winners = SpillIndex::default();
        if learned.len() > 1 {
            // The standing-spill probes reserve cells their old owner still needs. On all
            // remaining shared cells, a prior spill outranks a new one, then reading order wins.
            if !work.spend(learned.len() as u64) {
                return Default::default();
            }
            learned.sort_unstable_by_key(|&((sheet, at), _)| (saved.is_none_or(|s| s.area(sheet, at).is_none()), sheet, at.row, at.col));
        }
        let track_winners = learned.len() > 1 || !self.scenario_cyclic_spills.is_empty();
        learned.retain(|&(key, range)| {
            if winners.intersects(key.0, range) {
                blocked.insert(key);
                if let Some(area) = areas.get_mut(&key) {
                    *area = None;
                }
                return false;
            }
            if track_winners {
                winners.insert_rect(key, range, false);
            }
            if let Some(area) = areas.get_mut(&key) {
                *area = Some(range);
            }
            true
        });
        learned.retain(|&((sheet, at), range)| saved.and_then(|s| s.area(sheet, at)).is_none_or(|(old, _)| !old.contains(range.end)));
        if let Some(layout) = self.scenario_layout {
            // Once a discovered child closes a real cycle, the failing anchor may no longer
            // produce an array. Keep its footprint for this attempt rather than alternating
            // between seeing the cycle and treating the same read as blank.
            learned.extend(self.scenario_cyclic_spills.iter().filter_map(|&k| {
                let (range, _) = layout.area(k.0, k.1)?;
                (!winners.intersects(k.0, range)).then_some((k, range))
            }));
        }
        learned.sort_unstable_by_key(|(k, _)| *k);
        (learned, blocked)
    }
}

/// Most spill areas a range read meets before they are checked for overlapping one another by
/// walking all of the pass's spills instead of comparing pairs.
const MAX_UNORDERED_HITS: usize = 16;

/// Whether an array at `anchor` covers `c`.
fn spill_covers(anchor: CellRef, arr: &Array, c: CellRef) -> bool {
    c.row >= anchor.row && c.col >= anchor.col && ((c.row - anchor.row) as usize) < arr.rows && ((c.col - anchor.col) as usize) < arr.cols
}

/// Whether two of the spill areas anchored at `hits` share a cell inside `range`.
fn spill_hits_overlap(index: &SpillIndex, sheet: usize, hits: &[CellRef], range: RangeRef) -> bool {
    let rects: Vec<RangeRef> = hits.iter().filter_map(|a| index.area(sheet, *a)).filter(|(_, empty)| !empty).map(|(r, _)| r).collect();
    rects.iter().enumerate().any(|(i, a)| {
        rects.iter().skip(i + 1).any(|b| {
            a.intersects(b)
                && RangeRef::new(
                    CellRef::new(a.start.row.max(b.start.row), a.start.col.max(b.start.col)),
                    CellRef::new(a.end.row.min(b.end.row), a.end.col.min(b.end.col)),
                )
                .intersects(&range)
        })
    })
}

/// A scenario substitution can fill a blank cell or clear a stored one.
fn spill_hits_cells(sh: &gridcraft_model::Sheet, scenario: Option<&Scenario<'_>>, (sheet, anchor): Key, range: RangeRef) -> bool {
    if let Some(scope) = scenario {
        let mut filled = false;
        scope.visit_inputs(&mut |k, _| {
            if !filled && k.0 == sheet && k.1 != anchor && range.contains(k.1) {
                // An inner input can shadow the same cell in an enclosing scenario.
                filled = scope.overridden(k).is_some_and(|v| !v.is_empty());
            }
        });
        if filled {
            return true;
        }
    }
    sh.cells.iter_range(range).any(|(c, cell)| {
        c != anchor && (!cell.value.is_empty() || cell.formula.is_some()) && scenario.is_none_or(|s| s.overridden((sheet, c)).is_none())
    })
}

/// Whether an array result at `k` can't spill: it is in a table (a one-value result is shown
/// there, as in Excel), or its area runs off the sheet,
/// overlaps merged cells, holds other cells, or the spill of another formula that outranks it on
/// a cell they share (see `Standing`; unless that formula is recalculated in this pass, and so
/// may spill elsewhere now). A spill it outranks gives way to it when written back.
fn spill_blocked(host: &mut PassHost<'_>, (sheet, anchor): Key, a: &Array) -> bool {
    let wb = host.wb;
    let Some(sh) = wb.sheet(sheet) else { return false };
    let end =
        CellRef::new(anchor.row.saturating_add((a.rows as u32).saturating_sub(1)), anchor.col.saturating_add((a.cols as u32).saturating_sub(1)));
    let range = RangeRef::new(anchor, end);
    let own = sh.spill_ranges.get(&anchor);
    let default = super::Standing::default();
    let standing = host.standing.unwrap_or(&default);
    let spilled_over = |c: CellRef| {
        !own.is_some_and(|o| o.contains(c))
            && sh.spill_ranges.iter().any(|(o, r)| {
                // A formula or Python cell recalculated in this pass lays its array out again.
                *o != anchor
                    && r.contains(c)
                    && !host.exprs.contains_key(&(sheet, *o))
                    && !host.python.contains_key(&(sheet, *o))
                    && (host.scenario.is_none() || sh.cell(*o).is_none_or(|cell| cell.formula.is_none()))
                    && standing.outranks_at(((sheet, *o), Some(*r)), ((sheet, anchor), own.copied()), c)
            })
    };
    end.row >= gridcraft_core::MAX_ROWS
        || end.col >= gridcraft_core::MAX_COLS
        || sh.merges.iter().any(|m| m.intersects(&range))
        || host.tables_intersect(sheet, range)
        || sh.pivots.iter().filter_map(|pt| pt.last_range).any(|report| report.intersects(&range))
        || (a.data.len() > 1 && sh.tables.iter().any(|t| t.range.contains(anchor)))
        || spill_hits_cells(sh, host.scenario, (sheet, anchor), range)
        || sh.spill.range(range.start..=range.end).any(|(c, _)| range.contains(*c) && spilled_over(*c))
        || (a.data.len() > 1 && host.scenario_spill_blocked((sheet, anchor), range))
}

/// Whether `arr`, anchored at `anchor`, would spill exactly what the sheet already holds over
/// `range`: the same area, nothing new in the way, and the same values.
pub(super) fn spills_as_before(sheet: &gridcraft_model::Sheet, anchor: CellRef, range: RangeRef, arr: &Array) -> bool {
    let end =
        CellRef::new(anchor.row.saturating_add((arr.rows as u32).saturating_sub(1)), anchor.col.saturating_add((arr.cols as u32).saturating_sub(1)));
    RangeRef::new(anchor, end) == range
        && !sheet.merges.iter().any(|m| m.intersects(&range))
        && (arr.data.len() <= 1 || !sheet.tables.iter().any(|t| t.range.contains(anchor)))
        && range
            .iter()
            .enumerate()
            .all(|(i, c)| c == anchor || (!sheet.cells.has(c) && sheet.spill.get(&c) == Some(arr.data.get(i).unwrap_or(&Value::Empty))))
}

/// The spilled values `sheet` stores inside `range`, passed to `f` until it returns false. Values
/// outside the range are not walked: with fewer rows in the range than spilled values, each row
/// is looked up on its own; otherwise one ordered scan visits each spilled value at most once.
/// Returns how many values were looked at.
fn stored_spill_in<'s>(sheet: &'s gridcraft_model::Sheet, range: RangeRef, f: &mut dyn FnMut(CellRef, &'s Value) -> bool) -> usize {
    let mut seen = 0usize;
    if sheet.spill.is_empty() {
        return 0;
    }
    if (range.height() as usize) < sheet.spill.len() {
        for row in range.start.row..=range.end.row {
            for (c, v) in sheet.spill.range(CellRef::new(row, range.start.col)..=CellRef::new(row, range.end.col)) {
                seen += 1;
                if !f(*c, v) {
                    return seen;
                }
            }
        }
    } else {
        for (c, v) in sheet.spill.range(range.start..=range.end) {
            seen += 1;
            if range.contains(*c) && !f(*c, v) {
                return seen;
            }
        }
    }
    seen
}

impl PassHost<'_> {
    fn table_for(&self, (sheet, at): Key) -> Option<(Key, Layout)> {
        let tables = self.tables?;
        if self.scenario.is_none() && self.table_anchors.is_empty() {
            return None;
        }
        let key = (sheet, tables.anchor(sheet, at)?);
        if self.scenario.is_none() && !self.table_anchors.contains(&key) {
            return None;
        }
        let layout = tables.get(key)?;
        let needs_calculation =
            layout.enumerable() || (at == key.1 && self.wb.sheet(sheet).and_then(|sh| sh.value_ref(at)).is_none_or(Value::is_empty));
        needs_calculation.then_some((key, layout))
    }

    fn tables_intersect(&self, sheet: usize, range: RangeRef) -> bool {
        self.tables.is_some_and(|tables| tables.intersects(sheet, range))
    }

    fn table_range_in(&self, sheet: usize, anchor: CellRef, range: RangeRef) -> Option<RangeRef> {
        let key = (sheet, anchor);
        if self.scenario.is_none() && !self.table_anchors.contains(&key) {
            return None;
        }
        let table = self.tables?.get(key)?;
        let area = if table.enumerable() { table.range } else { RangeRef::cell(anchor) };
        area.intersection(&range)
    }

    fn overrides_intersect(&self, sheet: usize, range: RangeRef) -> bool {
        self.scenario.is_some_and(|s| s.intersects(sheet, range))
    }

    fn table_active(&self, key: Key) -> bool {
        self.active_tables.contains(&key) || self.scenario.is_some_and(|s| s.active(key))
    }

    fn table_cycle(&mut self, anchor: Key) -> Value {
        if let Some(work) = self.table_work {
            work.note_cycle();
        }
        if self.cycle_seen.insert(anchor) {
            self.cycles.push(anchor);
        }
        Value::Error(CellError::Circ)
    }

    fn data_table_result(&mut self, owner: Key, at: Key, table: Layout) -> Value {
        if !table.enumerable() {
            // Existing oversized caches bypass calculation entirely.
            return Value::Error(CellError::Calc);
        }
        let (source, inputs) = match table.scenario(at) {
            Ok(scenario) => scenario,
            Err(error) => return Value::Error(error),
        };
        let depth = self.active_tables.len() + self.scenario.map_or(0, |s| s.depth);
        let Some(work) = self.table_work else { return Value::Error(CellError::Calc) };
        if depth > TABLE_DEPTH || !work.spend(1) {
            return Value::Error(CellError::Calc);
        }
        // Headers are read before this scenario starts: a formula header using the input cell
        // must see its actual value (or the enclosing table's substitution for a nested table).
        let cycles = work.cycles.get();
        let inputs = inputs.map(|pair| pair.map(|(input, (sheet, header))| (input, self.cell_value(sheet, header))));
        if self.suspend.is_some() {
            return Value::Error(CellError::Calc);
        }
        let stack_top = self.scenario.map_or(self.stack_top, |s| s.stack_top);
        let scope = Scenario { parent: self.scenario, active_tables: &self.active_tables, stack_top, depth, inputs };
        let mut learned = Vec::new();
        let mut layout = SpillIndex::default();
        let mut spill_areas = ScenarioSpillAreas::new();
        let mut blocked_spills = HashSet::default();
        let initial_rng = *self.rng;
        let header_cycles = work.cycles.get();
        let mut value = Value::Error(CellError::Calc);
        for _ in 0..MAX_SCENARIO_PASSES {
            let mut rng = initial_rng;
            let expressions = HashMap::default();
            let mut child = PassHost::new(self.wb, &expressions, &mut rng, self.now, None);
            child.standing = self.standing;
            child.tables = self.tables;
            child.table_work = Some(work);
            child.scenario = Some(&scope);
            child.scenario_layout = Some(&layout);
            child.scenario_blocked_spills = Some(&blocked_spills);
            child.scenario_spill_areas = Some(&spill_areas);
            child.calculate(source);
            let result = child.cell_value(source.0, source.1);
            let result_rng = *child.rng;
            let result_cycles = work.cycles.get();
            // Probe only after the source finishes. A possible anchor is not a dependency; its
            // errors and volatility must not leak unless a subsequent read uses its actual spill.
            let mut actual_areas = ScenarioSpillAreas::new();
            let (discovered, blocked) = child.discover_scenario_spills(work, &mut actual_areas);
            if discovered == learned && blocked == blocked_spills && actual_areas == spill_areas && work.remaining.get() != 0 {
                work.cycles.set(result_cycles);
                *self.rng = result_rng;
                value = result;
                break;
            }
            // A provisional read of a blank can choose a different branch than a spill child.
            // Neither the results nor the cycles of that discarded attempt are authoritative.
            work.cycles.set(header_cycles);
            if work.remaining.get() == 0 {
                break;
            }
            layout = SpillIndex::default();
            for &(k, range) in &discovered {
                layout.insert_rect(k, range, false);
            }
            learned = discovered;
            blocked_spills = blocked;
            spill_areas = actual_areas;
        }
        if cycles != work.cycles.get() {
            self.table_cycle(owner)
        } else if work.remaining.get() == 0 {
            Value::Error(CellError::Calc)
        } else {
            value
        }
    }

    fn expr_for(&self, k: Key) -> Option<(std::sync::Arc<Expr>, i32, i32)> {
        if self.scenario.is_some() {
            let f = self.wb.sheet(k.0)?.cell(k.1)?.formula.as_ref()?;
            if let Some((expr, dr, dc)) = f.expr_shifted() {
                return Some((std::sync::Arc::clone(expr), dr, dc));
            }
            f.expr_arc().map(|expr| (expr, 0, 0))
        } else {
            self.exprs.get(&k).cloned()
        }
    }

    /// The scheduler tracks one anchor, while each output is also independently readable on demand.
    pub(super) fn calculate_group(&mut self, key: Key) {
        if let Some(tables) = self.tables
            && let Some(table) = tables.get(key)
        {
            if self.table_anchors.contains(&key) {
                if table.enumerable() {
                    for at in table.range.iter() {
                        if tables.anchor(key.0, at) == Some(key.1) {
                            self.calculate((key.0, at));
                        }
                    }
                } else {
                    self.calculate(key);
                }
            }
        } else {
            self.calculate(key);
        }
    }

    fn clear_range_cache(&mut self) {
        self.range_cache.clear();
        self.range_cache_cells = 0;
    }

    /// Invalidates cached range arrays on `sheet` only, preserving cached ranges and lookup
    /// indexes on all other sheets.
    fn invalidate_sheet_range_cache(&mut self, sheet: usize) {
        let mut freed = 0usize;
        self.range_cache.retain(|&(s, _), (arr, accounted)| {
            if s == sheet {
                let cost = if *accounted { arr.data.len().saturating_mul(2) } else { arr.data.len() };
                freed = freed.saturating_add(cost);
                false
            } else {
                true
            }
        });
        self.range_cache_cells = self.range_cache_cells.saturating_sub(freed);
    }

    /// Records a surviving spill in per-sheet bounds and invalidates `range_cache` on `sheet`
    /// only when the spill writes off-anchor cells (`rows > 1 || cols > 1`).
    fn record_kept_spill(&mut self, (sheet, anchor): Key, a: &Array) {
        if a.rows >= 1 && a.cols >= 1 {
            let end = CellRef::new(
                anchor.row.saturating_add((a.rows as u32).saturating_sub(1)),
                anchor.col.saturating_add((a.cols as u32).saturating_sub(1)),
            );
            let r = RangeRef::new(anchor, end);
            self.sheet_spill_bounds.entry(sheet).and_modify(|prev| *prev = prev.union(&r)).or_insert(r);
            if a.rows > 1 || a.cols > 1 {
                self.invalidate_sheet_range_cache(sheet);
            }
        }
    }

    fn rebuild_spill_bounds(&mut self) {
        self.sheet_spill_bounds.clear();
        for (&(sheet, anchor), a) in &self.spills {
            if a.rows >= 1 && a.cols >= 1 {
                let end = CellRef::new(
                    anchor.row.saturating_add((a.rows as u32).saturating_sub(1)),
                    anchor.col.saturating_add((a.cols as u32).saturating_sub(1)),
                );
                let r = RangeRef::new(anchor, end);
                self.sheet_spill_bounds.entry(sheet).and_modify(|prev| *prev = prev.union(&r)).or_insert(r);
            }
        }
    }

    fn range_has_spill(&mut self, sheet: usize, range: RangeRef) -> bool {
        if self.spill_index.intersects(sheet, range) {
            return true;
        }
        let Some(sh) = self.wb.sheet(sheet) else { return false };
        let mut stored = false;
        let _seen = stored_spill_in(sh, range, &mut |_, _| {
            stored = true;
            false
        });
        #[cfg(test)]
        {
            self.spill_visits += _seen;
        }
        stored
    }

    /// Calculates `k` (and the formulas it reads) with bounded stack: when [`Self::compute`] would
    /// go deeper than [`MAX_NESTED`], it suspends what is in progress, the formula it needed is
    /// calculated from here, then the suspended ones again (reading the results kept so far).
    pub(super) fn calculate(&mut self, k: Key) {
        self.compute(k);
        if self.suspend.is_none() {
            return;
        }
        // Formulas to calculate, innermost last, each with the ones abandoned to calculate the
        // next.
        let mut work: Vec<(Key, Vec<Key>)> = vec![(k, Vec::new())];
        while !work.is_empty() {
            match self.suspend.take() {
                Some(next) => {
                    #[cfg(test)]
                    {
                        self.suspensions += 1;
                    }
                    let held = std::mem::take(&mut self.abandoned);
                    self.waiting.extend(held.iter().copied());
                    if let Some(entry) = work.last_mut() {
                        entry.1 = held;
                    }
                    // The other formulas read at the limit are calculated after `next`, before the
                    // held evaluations restart. Each has nothing held of its own, so the held ones
                    // are released only when the last of them is done.
                    let mut seen: HashSet<Key> = HashSet::default();
                    seen.insert(next);
                    for s in std::mem::take(&mut self.also) {
                        if seen.insert(s) {
                            work.push((s, Vec::new()));
                        }
                    }
                    work.push((next, Vec::new()));
                }
                None => {
                    work.pop();
                    if let Some(entry) = work.last_mut() {
                        for a in entry.1.drain(..) {
                            self.waiting.remove(&a);
                        }
                    }
                }
            }
            if let Some(&(top, _)) = work.last() {
                self.compute(top);
            }
        }
    }

    fn compute(&mut self, k: Key) -> Value {
        if let Some(v) = self.scenario.and_then(|s| s.overridden(k)) {
            return v.clone();
        }
        let table = self.table_for(k);
        if let Some((owner, _)) = table
            && self.table_active(owner)
        {
            return self.table_cycle(owner);
        }
        if let Some(v) = self.results.get(&k) {
            let v = v.clone();
            if self.iterate && self.tainted.contains(&k) {
                self.taint = true;
            }
            return v;
        }
        if let Some(result) = self.python.get(&k).cloned() {
            return self.python_result(k, result);
        }
        let expr = if table.is_none() { self.expr_for(k) } else { None };
        if table.is_none() && expr.is_none() {
            return self.wb.sheet(k.0).map(|s| s.value(k.1)).unwrap_or_default();
        }
        if self.suspend.is_some() {
            // Unwinding to `calculate`: the value is thrown away. A formula read at the limit is
            // calculated with the suspended one, so the evaluations are not restarted for each.
            if self.depth >= MAX_NESTED && !self.in_progress.contains(&k) && !self.waiting.contains(&k) {
                self.also.push(k);
            }
            return Value::Error(CellError::Calc);
        }
        if self.in_progress.contains(&k) || self.waiting.contains(&k) {
            self.cycle = true;
            if (self.scenario.is_some() || !self.active_tables.is_empty())
                && let Some(work) = self.table_work
            {
                work.note_cycle();
            }
            if self.iterate {
                return self.circular_read(k);
            }
            // Once each, though a suspended evaluation meets it again.
            if self.cycle_seen.insert(k) {
                self.cycles.push(k);
            }
            return Value::Error(CellError::Circ);
        }
        if self.depth >= MAX_NESTED {
            self.suspend = Some(k);
            return Value::Error(CellError::Calc);
        }
        if self.depth == 0 && self.scenario.is_none() {
            self.stack_top = stack_position();
        }
        self.in_progress.insert(k);
        self.depth += 1;
        let outer_taint = std::mem::replace(&mut self.taint, false);
        if self.iterate {
            self.stack.push(k);
        }
        let outer_unknown = std::mem::replace(&mut self.unknown_link, false);
        let outer_out_of_stack = std::mem::replace(&mut self.out_of_stack, false);
        let legacy = self.wb.sheet(k.0).and_then(|s| s.cell(k.1)).and_then(|c| c.formula.as_ref()).and_then(|f| f.array);
        let v = if let Some((owner, table)) = table {
            self.active_tables.push(owner);
            let v = self.data_table_result(owner, k, table);
            self.active_tables.pop();
            v
        } else if let Some((expr, dr, dc)) = &expr {
            let work = self.table_work.filter(|_| self.scenario.is_some());
            let mut ev = Evaluator::with_shift(self, k.0, k.1, (*dr, *dc)).with_legacy_array(legacy.is_some());
            if let Some(work) = work {
                ev = ev.with_shared_work(&work.remaining);
            }
            ev.value_root(expr)
        } else {
            Value::Error(CellError::Calc)
        };
        let out_of_stack = std::mem::replace(&mut self.out_of_stack, outer_out_of_stack);
        let unknown = std::mem::replace(&mut self.unknown_link, outer_unknown);
        if out_of_stack && self.depth > 1 && self.suspend.is_none() {
            // It ran out of the stack left below the formulas that read it: it is calculated
            // from the top instead, as a formula needed at `MAX_NESTED` levels deep is.
            self.suspend = Some(k);
            self.depth -= 1;
            self.in_progress.remove(&k);
            if self.iterate {
                self.stack.pop();
            }
            self.taint = outer_taint;
            return Value::Error(CellError::Calc);
        }
        if self.suspend.is_some() {
            // Abandoned: `calculate` evaluates this formula again once the one it needs is done.
            self.depth -= 1;
            self.in_progress.remove(&k);
            self.abandoned.push(k);
            if self.iterate {
                self.stack.pop();
            }
            self.taint = outer_taint;
            return Value::Error(CellError::Calc);
        }
        // Excel keeps showing what it saved for a formula over a linked value it can't calculate,
        // until the formula has to be calculated again.
        let v =
            if self.scenario.is_none() && unknown && !self.reached.is_some_and(|r| r.contains(&k)) { self.saved_value(k).unwrap_or(v) } else { v };
        // A legacy array formula fills the range it was entered in.
        let v = match legacy {
            Some(range) => fit_to_range(v, range),
            None => v,
        };
        self.depth -= 1;
        self.in_progress.remove(&k);
        self.pending.remove(&k);
        if self.iterate {
            self.stack.pop();
            if self.taint {
                self.tainted.insert(k);
            } else {
                self.tainted.remove(&k);
            }
        }
        self.taint |= outer_taint;
        // A blank cell shows as 0 in a formula's result, inside an array as well (`=A1:A3`,
        // FILTER or SORT of a range with blanks). GROUPBY and PIVOTBY lay out blank cells
        // of their own, which stay blank.
        let keep_blanks = matches!(expr.as_ref().map(|(e, _, _)| e.as_ref()), Some(Expr::Call(n, _)) if n.eq_ignore_ascii_case("GROUPBY") || n.eq_ignore_ascii_case("PIVOTBY"));
        let v = match v {
            Value::Array(a) => {
                let a = if keep_blanks || !a.data.iter().any(|x| matches!(x, Value::Empty)) {
                    a
                } else {
                    let data = a.data.iter().map(|x| if matches!(x, Value::Empty) { Value::Number(0.0) } else { x.clone() }).collect();
                    Array::new(a.rows, a.cols, data).map(std::sync::Arc::new).unwrap_or(a)
                };
                // Precision as displayed: each element takes the format of the cell it lands in.
                let a = match self.precision.as_mut() {
                    Some(p) if a.data.iter().any(|x| matches!(x, Value::Number(_))) => {
                        let cols = a.cols.max(1);
                        let data = a
                            .data
                            .iter()
                            .enumerate()
                            .map(|(i, x)| {
                                let at = CellRef::new(k.1.row.saturating_add((i / cols) as u32), k.1.col.saturating_add((i % cols) as u32));
                                p.round_value(self.wb, k.0, at, x.clone())
                            })
                            .collect();
                        Array::new(a.rows, a.cols, data).map(std::sync::Arc::new).unwrap_or(a)
                    }
                    _ => a,
                };
                Value::Array(a)
            }
            Value::Empty => Value::Number(0.0),
            v @ Value::Number(_) => match self.precision.as_mut() {
                Some(p) => p.round_value(self.wb, k.0, k.1, v),
                None => v,
            },
            v => v,
        };
        self.publish_result(k, v)
    }

    fn publish_result(&mut self, k: Key, mut v: Value) -> Value {
        // Both the cache and the spill must see the normalized result, as must formulas that
        // read either one before this pass writes back to the workbook.
        v.make_finite();
        let v = match v {
            Value::Array(a) => {
                // A dynamic-array result keeps a spill range even when it is just one cell.
                self.spill_index.insert(k, a.rows, a.cols);
                self.spills.insert(k, a.clone());
                a.data.first().cloned().unwrap_or_default()
            }
            v => v,
        };
        // An array that can't spill is #SPILL! for the formulas evaluated after it in this pass too.
        let v = match self.spills.get(&k).cloned() {
            Some(a) if spill_blocked(self, k, &a) => {
                self.spills.remove(&k);
                self.spill_index.remove(k);
                Value::Error(CellError::Spill)
            }
            Some(a) => {
                self.record_kept_spill(k, &a);
                v
            }
            None => v,
        };
        self.results.insert(k, v.clone());
        v
    }

    /// The value a formula showed before this pass, if any: what it was saved with, or last
    /// calculated to. A spilled array, or a legacy array formula's range, comes back whole. A
    /// blank formula cell has none (a typed formula, or one a structural edit made read other
    /// cells): formulas show 0 for blank.
    fn saved_value(&self, k @ (sheet, at): Key) -> Option<Value> {
        if let Some(v) = self.saved.and_then(|saved| saved.get(&k)) {
            return Some(v.clone());
        }
        let sh = self.wb.sheet(sheet)?;
        if sh.value(at).is_empty() {
            return None;
        }
        let block = sh.spill_ranges.get(&at).copied().or_else(|| sh.cell(at)?.formula.as_ref()?.array);
        if let Some(range) = block.filter(|r| !r.is_single()) {
            let data = range.iter().map(|c| sh.value(c)).collect();
            return Array::new(range.height() as usize, range.width() as usize, data).map(|a| Value::Array(std::sync::Arc::new(a)));
        }
        Some(sh.value(at))
    }

    /// A Python cell's kept result as its value: an array spills from the cell unless it is
    /// blocked, malformed or larger than [`gridcraft_model::python::MAX_RESULT_CELLS`] (only a
    /// crafted file holds one), which shows `#SPILL!`.
    fn python_result(&mut self, k: Key, result: Value) -> Value {
        self.pending.remove(&k);
        if let Value::Array(a) = &result
            && (a.rows == 0
                || a.cols == 0
                || !a.rows.checked_mul(a.cols).is_some_and(|n| n == a.data.len() && n <= gridcraft_model::python::MAX_RESULT_CELLS))
        {
            return self.publish_result(k, Value::Error(CellError::Spill));
        }
        self.publish_result(k, result)
    }

    /// A formula's previous value for iterative calculation: from the last iteration, else the
    /// value it shows. Blank, and the `#CIRC!` of a loop calculated with iteration off, are 0.
    fn previous(&self, k: Key) -> Value {
        let v = match self.prev.get(&k) {
            Some(v) => v.clone(),
            None => self.wb.sheet(k.0).map(|s| s.value(k.1)).unwrap_or_default(),
        };
        if matches!(v, Value::Empty | Value::Error(CellError::Circ)) { Value::Number(0.0) } else { v }
    }

    /// Reading `k` while it is being evaluated, with iterative calculation on: its previous value.
    /// The formulas around the loop are the ones whose changes decide when iteration stops.
    fn circular_read(&mut self, k: Key) -> Value {
        self.taint = true;
        match self.stack.iter().rposition(|s| *s == k) {
            Some(i) => self.members.extend(self.stack.get(i..).unwrap_or_default().iter().copied()),
            // Too deep to follow: the formula itself is watched.
            None => {
                self.members.insert(k);
            }
        }
        self.previous(k)
    }

    /// Iterative calculation, after a first pass over `order` that met circular references. The
    /// formulas that read a previous value (the loops and what depends on them) are evaluated
    /// again in the same order, each pass starting from the last one's values and reading what it
    /// has already produced (Gauss-Seidel), until no formula on a loop changes by `max_change` or
    /// more, or after `max_iterations` passes in all. Returns the number of passes.
    pub(super) fn iterate_loops(&mut self, order: &[Key], max_iterations: u32, max_change: f64) -> u32 {
        let affected_tables: HashSet<Key> = self.tainted.iter().filter_map(|k| self.table_for(*k).map(|(owner, _)| owner)).collect();
        let again: Vec<Key> = order.iter().copied().filter(|k| self.tainted.contains(k) || affected_tables.contains(k)).collect();
        let set: HashSet<Key> = again.iter().copied().collect();
        // Bounds the work whatever Maximum Iterations says.
        let max_passes = u32::try_from(MAX_ITERATION_WORK / again.len().max(1)).unwrap_or(u32::MAX).max(1);
        let mut passes = 1u32;
        while passes < max_iterations.min(max_passes) && !self.converged(max_change) {
            self.prev = again.iter().filter_map(|k| self.results.remove(k).map(|v| (*k, v))).collect();
            if let Some(tables) = self.tables.filter(|_| !affected_tables.is_empty()) {
                self.results.retain(|&(sheet, at), _| !tables.anchor(sheet, at).is_some_and(|a| affected_tables.contains(&(sheet, a))));
            }
            self.pending = set.clone();
            let gone: Vec<Key> = self.spills.keys().filter(|a| set.contains(a)).copied().collect();
            for a in gone {
                self.spills.remove(&a);
                self.spill_index.remove(a);
            }
            self.rebuild_spill_bounds();
            self.clear_range_cache();
            for k in &again {
                self.calculate_group(*k);
            }
            passes += 1;
        }
        passes
    }

    /// Whether every formula on a loop changed by less than `max_change` in the last pass (text,
    /// logical and error values: not at all).
    fn converged(&self, max_change: f64) -> bool {
        self.members.iter().all(|k| {
            let Some(new) = self.results.get(k) else { return true };
            match (new, &self.previous(*k)) {
                (Value::Number(a), Value::Number(b)) => {
                    let d = (a - b).abs();
                    d < max_change || d == 0.0
                }
                (new, old) => new == old,
            }
        })
    }
}

/// A legacy (Ctrl+Shift+Enter) array formula's result fitted to the range it was entered in, as
/// Excel does: a single row or column repeats across the range, a single value fills it, cells
/// past the result show `#N/A`, and a result larger than the range is cut off.
fn fit_to_range(v: Value, range: RangeRef) -> Value {
    if range.count() > crate::eval::MAX_CELLS {
        return Value::Error(CellError::Num);
    }
    let (h, w) = (range.height() as usize, range.width() as usize);
    let Value::Array(a) = v else {
        return if h * w == 1 { v } else { Array::new(h, w, vec![v; h * w]).map(Value::from).unwrap_or(Value::Error(CellError::Value)) };
    };
    if h * w == 1 {
        return a.data.first().cloned().unwrap_or_default();
    }
    let mut data = Vec::with_capacity(h * w);
    for r in 0..h {
        for c in 0..w {
            let (r, c) = (if a.rows == 1 { 0 } else { r }, if a.cols == 1 { 0 } else { c });
            data.push(a.get(r, c).cloned().unwrap_or(Value::Error(CellError::NA)));
        }
    }
    Array::new(h, w, data).map(Value::from).unwrap_or(Value::Error(CellError::Value))
}

impl Host for PassHost<'_> {
    fn workbook(&self) -> &Workbook {
        self.wb
    }
    fn note_unknown_link(&mut self) {
        self.unknown_link = true;
    }
    fn stack_top(&self) -> Option<usize> {
        self.scenario.map(|s| s.stack_top).or_else(|| (self.depth > 1).then_some(self.stack_top))
    }
    fn stack_exhausted(&mut self) {
        self.out_of_stack = true;
    }
    fn is_cell_active(&self, sheet: usize, c: CellRef) -> bool {
        let k = (sheet, c);
        self.in_progress.contains(&k) || self.waiting.contains(&k) || self.table_for(k).is_some_and(|(owner, _)| self.table_active(owner))
    }
    fn is_cell_occupied(&self, sheet: usize, c: CellRef) -> bool {
        let k = (sheet, c);
        if let Some(v) = self.scenario.and_then(|s| s.overridden(k)) {
            return !v.is_empty();
        }
        if self.tables.is_some_and(|tables| tables.anchor(sheet, c).is_some()) {
            return true;
        }
        if let Some(v) = self.results.get(&k) {
            return !v.is_empty();
        }
        let covering = match self.spill_index.covering(sheet, c) {
            Cover::None => None,
            Cover::One(a) => self.spills.get_key_value(&(sheet, a)),
            Cover::Many => self.spills.iter().find(|(a, arr)| a.0 == sheet && spill_covers(a.1, arr, c)),
        };
        if let Some((anchor, arr)) = covering {
            let (dr, dc) = ((c.row - anchor.1.row) as usize, (c.col - anchor.1.col) as usize);
            return !arr.get(dr, dc).is_none_or(Value::is_empty);
        }
        self.wb.sheet(sheet).is_some_and(|s| s.cell(c).is_some_and(|cell| cell.formula.is_some() || cell.py.is_some()) || !s.value(c).is_empty())
    }
    fn one_cell_reading(&self) -> OneCellReading {
        self.reading
    }
    fn spill_range(&mut self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
        let k = (sheet, anchor);
        if self.scenario.is_some_and(|s| s.overridden(k).is_some()) {
            return None;
        }
        if !(self.pending.contains(&k) || self.results.contains_key(&k) || (self.scenario.is_some() && self.expr_for(k).is_some())) {
            return self.wb.sheet(sheet)?.spill_ranges.get(&anchor).copied();
        }
        // Recalculated in this pass: its new array, unless something blocks it (#SPILL!).
        self.compute(k);
        let arr = self.spills.get(&k)?;
        let end = CellRef::new(
            anchor.row.saturating_add((arr.rows as u32).saturating_sub(1)),
            anchor.col.saturating_add((arr.cols as u32).saturating_sub(1)),
        );
        let range = RangeRef::new(anchor, end);
        let sh = self.wb.sheet(sheet)?;
        let blocked = end.row >= gridcraft_core::MAX_ROWS
            || end.col >= gridcraft_core::MAX_COLS
            || spill_hits_cells(sh, self.scenario, k, range)
            || sh.merges.iter().any(|m| m.intersects(&range));
        (!blocked).then_some(range)
    }
    fn cell_value(&mut self, sheet: usize, c: CellRef) -> Value {
        let k = (sheet, c);
        if let Some(v) = self.scenario.and_then(|s| s.overridden(k)) {
            return v.clone();
        }
        if self.pending.contains(&k) || self.results.contains_key(&k) || self.table_for(k).is_some() {
            return self.compute(k);
        }
        if self.scenario.is_some() && self.wb.sheet(sheet).and_then(|s| s.cell(c)).is_some_and(|cell| cell.formula.is_some()) {
            return self.compute(k);
        }
        let mut old_spill = None;
        if self.scenario.is_some() {
            let sh = self.wb.sheet(sheet);
            if let Some(cell) = sh.and_then(|s| s.cell(c)).filter(|cell| !cell.value.is_empty() || cell.py.is_some()) {
                return cell.value.clone();
            }
            self.note_scenario_read(sheet, RangeRef::cell(c));
            let owner = |index: &SpillIndex| match index.covering(sheet, c) {
                Cover::One(a) if a != c => Some(a),
                _ => None,
            };
            // Layout only tells us which anchor to recalculate. Neither a live spill child nor
            // a value computed by a probe is a scenario value.
            old_spill = self.scenario_layout.and_then(owner).or_else(|| self.scenario_spills().and_then(owner));
        }
        if let Some(a) = old_spill {
            let value = self.compute_scenario_spill((sheet, a));
            if value == Value::Error(CellError::Circ) {
                return value;
            }
        }
        // A cell covered by a spill computed in this pass. Where several overlap, the first in
        // `spills`' iteration order counts, as it always has.
        let covering = match self.spill_index.covering(sheet, c) {
            Cover::None => None,
            Cover::One(a) => self.spills.get_key_value(&(sheet, a)),
            Cover::Many => self.spills.iter().find(|(a, arr)| a.0 == sheet && spill_covers(a.1, arr, c)),
        };
        if let Some((anchor, arr)) = covering {
            let (dr, dc) = ((c.row - anchor.1.row) as usize, (c.col - anchor.1.col) as usize);
            if self.iterate && self.tainted.contains(anchor) {
                self.taint = true;
            }
            return arr.get(dr, dc).cloned().unwrap_or_default();
        }
        if old_spill.is_some() {
            return Value::Empty;
        }
        self.wb.sheet(sheet).map(|s| s.value(c)).unwrap_or_default()
    }
    fn range_values(&mut self, sheet: usize, range: RangeRef) -> Vec<Value> {
        let (h, w) = (range.height() as usize, range.width() as usize);
        #[cfg(test)]
        {
            self.materialized_range_cells += h * w;
        }
        let mut out = vec![Value::Empty; h * w];
        if self.scenario.is_some() {
            self.note_scenario_read(sheet, range);
        }
        // Known spill areas must recalculate their owners rather than copying saved children.
        if self.scenario_spills_meet(sheet, range) {
            out.iter_mut().zip(range.iter()).for_each(|(slot, c)| *slot = self.cell_value(sheet, c));
            return out;
        }
        let Some(sh) = self.wb.sheet(sheet) else { return out };
        // Sparse walk: only stored cells; formula and Python cells that are (or were) dirty go
        // through `compute`, constants are copied straight from the store.
        let mut formulas: Vec<(usize, CellRef)> = Vec::new();
        for (c, cell) in sh.cells.iter_range(range) {
            let i = (c.row - range.start.row) as usize * w + (c.col - range.start.col) as usize;
            if cell.formula.is_some() || cell.py.is_some() {
                formulas.push((i, c));
            } else if let Some(slot) = out.get_mut(i) {
                *slot = cell.value.clone();
            }
        }
        let _seen = stored_spill_in(sh, range, &mut |c, v| {
            let i = (c.row - range.start.row) as usize * w + (c.col - range.start.col) as usize;
            if let Some(slot) = out.get_mut(i)
                && slot.is_empty()
            {
                *slot = v.clone();
            }
            true
        });
        #[cfg(test)]
        {
            self.spill_visits += _seen;
        }
        for (i, c) in formulas {
            let v = self.cell_value(sheet, c);
            if let Some(slot) = out.get_mut(i) {
                *slot = v;
            }
        }
        if !self.spills.is_empty() {
            let mut hits = Vec::new();
            self.spill_index.meeting(sheet, range, &mut hits);
            // Iterating: an array spilled by a formula that read a previous value.
            if self.iterate && hits.iter().any(|a| self.tainted.contains(&(sheet, *a))) {
                self.taint = true;
            }
            // Where areas overlap inside the range, the last in `spills`' iteration order wins,
            // as it always has; otherwise the order doesn't matter.
            let ordered = hits.len() > MAX_UNORDERED_HITS || spill_hits_overlap(&self.spill_index, sheet, &hits, range);
            let mut put = |anchor: CellRef, arr: &Array| {
                if arr.rows == 0 || arr.cols == 0 {
                    return;
                }
                let (r0, c0) = (range.start.row.max(anchor.row), range.start.col.max(anchor.col));
                let r1 = range.end.row.min(anchor.row.saturating_add((arr.rows as u32).saturating_sub(1)));
                let c1 = range.end.col.min(anchor.col.saturating_add((arr.cols as u32).saturating_sub(1)));
                for r in r0..=r1 {
                    for cc in c0..=c1 {
                        if (r, cc) != (anchor.row, anchor.col)
                            && let Some(slot) = out.get_mut((r - range.start.row) as usize * w + (cc - range.start.col) as usize)
                        {
                            *slot = arr.get((r - anchor.row) as usize, (cc - anchor.col) as usize).cloned().unwrap_or_default();
                        }
                    }
                }
            };
            if ordered {
                let wanted: HashSet<Key> = hits.iter().map(|a| (sheet, *a)).collect();
                for (a, arr) in &self.spills {
                    if wanted.contains(a) {
                        put(a.1, arr);
                    }
                }
            } else {
                for a in &hits {
                    if let Some(arr) = self.spills.get(&(sheet, *a)) {
                        put(*a, arr);
                    }
                }
            }
        }
        if let Some(tables) = self.tables.filter(|_| self.scenario.is_some() || !self.table_anchors.is_empty()) {
            let mut hits = Vec::new();
            tables.meeting(sheet, range, &mut hits);
            for anchor in hits {
                if let Some(covered) = self.table_range_in(sheet, anchor, range) {
                    for c in covered.iter() {
                        if let Some(slot) = out.get_mut((c.row - range.start.row) as usize * w + (c.col - range.start.col) as usize) {
                            *slot = self.cell_value(sheet, c);
                        }
                    }
                }
            }
        }
        if let Some(scope) = self.scenario {
            scope.visit_inputs(&mut |(s, c), v| {
                if s == sheet
                    && range.contains(c)
                    && let Some(slot) = out.get_mut((c.row - range.start.row) as usize * w + (c.col - range.start.col) as usize)
                {
                    *slot = v.clone();
                }
            });
        }
        out
    }
    /// Evaluates `range` into a shared [`Array`], caching ranges up to [`MAX_SINGLE_CACHE_CELLS`]
    /// while no cell inside `range` is in progress or waiting and dynamic-array spills are unchanged.
    fn range_array(&mut self, sheet: usize, range: RangeRef) -> Option<std::sync::Arc<Array>> {
        let cache = !self.iterate && !self.tables_intersect(sheet, range);
        if cache && let Some((arr, accounted)) = self.range_cache.get_mut(&(sheet, range)) {
            let arr = std::sync::Arc::clone(arr);
            if !*accounted && arr.has_lookup_index() {
                *accounted = true;
                self.range_cache_cells = self.range_cache_cells.saturating_add(arr.data.len());
                if self.range_cache_cells > MAX_RANGE_CACHE_CELLS {
                    // Keep the entry we just hit so an indexed range never evicts itself.
                    self.range_cache.clear();
                    let cost = arr.data.len().saturating_mul(2);
                    self.range_cache.insert((sheet, range), (std::sync::Arc::clone(&arr), true));
                    self.range_cache_cells = cost;
                }
            }
            return Some(arr);
        }
        let (h, w) = (range.height() as usize, range.width() as usize);
        let cells = h.saturating_mul(w);
        let data = self.range_values(sheet, range);
        let arr = std::sync::Arc::new(Array::new(h, w, data)?);
        if cache
            && cells <= MAX_SINGLE_CACHE_CELLS
            && self.suspend.is_none()
            && !self.in_progress.iter().any(|&(s, c)| s == sheet && range.contains(c))
            && !self.waiting.iter().any(|&(s, c)| s == sheet && range.contains(c))
        {
            if self.range_cache_cells.saturating_add(cells) > MAX_RANGE_CACHE_CELLS {
                self.range_cache.clear();
                self.range_cache_cells = 0;
            }
            self.range_cache_cells = self.range_cache_cells.saturating_add(cells);
            self.range_cache.insert((sheet, range), (std::sync::Arc::clone(&arr), false));
        }
        Some(arr)
    }
    fn visit_range(&mut self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(&Value) -> bool) -> bool {
        if self.scenario.is_some() {
            self.note_scenario_read(sheet, range);
            if self.scenario_spills_meet(sheet, range) {
                return false;
            }
        }
        let wb = self.wb;
        let Some(sh) = wb.sheet(sheet) else { return false };
        // Formula and Python cells first, in row-major order like `range_values`: reading one
        // calculates it (a Python cell lays out its result) and the pass remembers the value, so
        // the walk below gets the same value again without this method holding any.
        for (c, cell) in sh.cells.iter_range(range) {
            if cell.formula.is_some() || cell.py.is_some() {
                let _ = self.cell_value(sheet, c);
            }
        }
        // Spilled values sit between the stored cells (and the formulas just calculated may have
        // produced some): leave such blocks to `range_values`.
        if self.range_has_spill(sheet, range) {
            return false;
        }
        // Merge non-stored table outputs or substituted inputs with the sparse store, so an
        // aggregate over a full column doesn't expand the grid just to see a small table.
        let mut virtual_cells = Vec::new();
        if let Some(tables) = self.tables.filter(|_| self.scenario.is_some() || !self.table_anchors.is_empty()) {
            let mut hits = Vec::new();
            tables.meeting(sheet, range, &mut hits);
            for anchor in hits {
                if let Some(covered) = self.table_range_in(sheet, anchor, range) {
                    virtual_cells.extend(covered.iter());
                }
            }
        }
        if let Some(scope) = self.scenario {
            scope.visit_inputs(&mut |(s, c), _| {
                if s == sheet && range.contains(c) {
                    virtual_cells.push(c);
                }
            });
        }
        virtual_cells.sort_unstable();
        virtual_cells.dedup();
        let mut virtual_cells = virtual_cells.into_iter().peekable();
        for (c, cell) in sh.cells.iter_range(range) {
            while let Some(&at) = virtual_cells.peek().filter(|at| **at < c) {
                virtual_cells.next();
                if !f(&self.cell_value(sheet, at)) {
                    return true;
                }
            }
            let virtual_here = virtual_cells.next_if_eq(&c).is_some();
            let go = if virtual_here || cell.formula.is_some() || cell.py.is_some() { f(&self.cell_value(sheet, c)) } else { f(&cell.value) };
            if !go {
                return true;
            }
        }
        for at in virtual_cells {
            if !f(&self.cell_value(sheet, at)) {
                break;
            }
        }
        true
    }
    fn range_nonempty_bounds(&mut self, sheet: usize, range: RangeRef) -> Option<Option<RangeRef>> {
        if self.scenario.is_some() {
            self.note_scenario_read(sheet, range);
        }
        if self.iterate
            || self.tables_intersect(sheet, range)
            || self.overrides_intersect(sheet, range)
            || self.range_has_spill(sheet, range)
            || self.scenario_spills_meet(sheet, range)
        {
            return None;
        }
        let sh = self.wb.sheet(sheet)?;
        // When fewer calculations are in play than cells to inspect, check their coordinates
        // first. A formula near the bottom of a dense range would otherwise cost two walks.
        let pass_cells = self.pending.len() + self.results.len();
        let checked_pass = self.scenario.is_none() && (pass_cells as u64) < range.count() && pass_cells < sh.cells.len();
        if checked_pass && self.pending.iter().chain(self.results.keys()).any(|&(s, c)| s == sheet && range.contains(c)) {
            return None;
        }
        let mut bounds: Option<RangeRef> = None;
        for (c, cell) in sh.cells.iter_range(range) {
            // With no pending or computed results in the block, formula and Python readers
            // see the stored values as well. Otherwise leave their evaluation to range_values.
            if !checked_pass && (cell.formula.is_some() || cell.py.is_some()) {
                return None;
            }
            if !cell.value.is_empty() {
                let cell_range = RangeRef::cell(c);
                bounds = Some(bounds.map_or(cell_range, |b| b.union(&cell_range)));
            }
        }
        Some(bounds)
    }
    fn range_sum(&mut self, sheet: usize, range: RangeRef) -> Option<RangeSum> {
        if self.scenario.is_some() {
            self.note_scenario_read(sheet, range);
        }
        // Constants can't change during a pass, so a block's result stays valid for it. Spills
        // found in this pass (and iteration, which tracks what a read depends on) go the long way.
        if self.iterate
            || self.tables_intersect(sheet, range)
            || self.overrides_intersect(sheet, range)
            || self.sheet_spill_bounds.contains_key(&sheet)
            || self.scenario_spills_meet(sheet, range)
        {
            return None;
        }
        let sh = self.wb.sheet(sheet)?;
        let (key, last) = ((sheet, range.start, range.end.col), range.end.row);
        let known = self.sums.entry(key).or_default();
        if let Some(r) = known.get(&last) {
            return *r;
        }
        // Start from the longest shorter block of the same rows from the top: summing row-major
        // from there on is the same additions in the same order as one walk from the start.
        let (from, mut sum) = match known.range(..last).next_back() {
            Some((_, None)) => {
                known.insert(last, None);
                return None;
            }
            Some((&row, &Some(sum))) => (row + 1, sum),
            None => (range.start.row, RangeSum::default()),
        };
        let rest = RangeRef::new(CellRef::new(from, range.start.col), range.end);
        let mut plain = sh.spill.range(rest.start..=rest.end).all(|(c, _)| !rest.contains(*c));
        if plain {
            for (_, cell) in sh.cells.iter_range(rest) {
                match &cell.value {
                    _ if cell.formula.is_some() || cell.py.is_some() => plain = false,
                    Value::Error(_) => plain = false,
                    Value::Number(n) => sum.push(*n),
                    _ => {}
                }
                if !plain {
                    break;
                }
            }
        }
        let result = plain.then_some(sum);
        known.insert(last, result);
        result
    }
    fn used_range_for(&mut self, sheet: usize, range: RangeRef) -> Option<RangeRef> {
        if self.scenario.is_some() {
            self.note_scenario_read(sheet, range);
            // The final spill can extend beyond the sheet's live used range. Resolve known
            // owners before clipping the reference, including an off-range anchor.
            let mut hits = Vec::new();
            for index in [self.scenario_layout, self.scenario_spills()].into_iter().flatten() {
                index.meeting(sheet, range, &mut hits);
                for &anchor in &hits {
                    let Some(overlap) = index.area(sheet, anchor).and_then(|(r, _)| r.intersection(&range)) else { continue };
                    if !overlap.is_single() || !self.overrides_intersect(sheet, overlap) {
                        self.compute_scenario_spill((sheet, anchor));
                    }
                }
            }
        }
        self.used_range(sheet)
    }
    fn used_range(&mut self, sheet: usize) -> Option<RangeRef> {
        let wb = self.wb;
        let tables = self.tables;
        let scope = self.scenario;
        let base = *self.used.entry(sheet).or_insert_with(|| {
            let mut bounds = crate::eval::used_range_of(wb, sheet);
            if let Some(r) = tables.and_then(|t| t.bounds(sheet)) {
                bounds = Some(bounds.map_or(r, |base| base.union(&r)));
            }
            if let Some(scope) = scope {
                scope.visit_inputs(&mut |(s, c), _| {
                    if s == sheet {
                        let r = RangeRef::cell(c);
                        bounds = Some(bounds.map_or(r, |base| base.union(&r)));
                    }
                });
            }
            bounds
        });
        match self.sheet_spill_bounds.get(&sheet) {
            Some(sb) => Some(base.map_or(*sb, |prev| prev.union(sb))),
            None => base,
        }
    }
    fn now_serial(&self) -> f64 {
        self.now
    }
    fn random(&mut self) -> f64 {
        // xorshift64*
        let mut x = *self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *self.rng = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn ensure_pivot_index(&mut self, sheet: usize, pivot_idx: usize) -> PivotIndexState {
        if let Some(&state) = self.pivot_index_state.get(&(sheet, pivot_idx)) {
            return state;
        }
        let state = crate::pivotdata::build_pivot_index(self.wb, sheet, pivot_idx);
        self.pivot_index_state.insert((sheet, pivot_idx), state);
        state
    }
}

/// The arrays formulas into linked workbooks showed before a full recalculation clears spill
/// layout, by anchor: what `PassHost::saved_value` hands back for them. Empty without links.
pub(super) fn saved_arrays(wb: &Workbook) -> HashMap<Key, Value> {
    if wb.external_books.is_empty() {
        return HashMap::default();
    }
    let linked_arrays: HashSet<Key> = wb
        .sheets
        .iter()
        .enumerate()
        .flat_map(|(sheet, sh)| {
            sh.cells.iter().filter_map(move |(at, cell)| {
                let formula = cell.formula.as_ref()?;
                let block = sh.spill_ranges.get(&at).copied().or(formula.array);
                (block.is_some_and(|range| !range.is_single()) && reads_linked(wb, sheet, formula)).then_some((sheet, at))
            })
        })
        .collect();
    let mut saved = HashMap::with_capacity_and_hasher(linked_arrays.len(), Default::default());
    for &(sheet, at) in &linked_arrays {
        let Some(sh) = wb.sheet(sheet) else { continue };
        let block = sh.spill_ranges.get(&at).copied().or_else(|| sh.cell(at).and_then(|c| c.formula.as_ref()?.array));
        let Some(range) = block.filter(|r| !r.is_single()) else { continue };
        let data = range.iter().map(|c| sh.value(c)).collect();
        if let Some(array) = Array::new(range.height() as usize, range.width() as usize, data) {
            saved.insert((sheet, at), Value::Array(std::sync::Arc::new(array)));
        }
    }
    saved
}
