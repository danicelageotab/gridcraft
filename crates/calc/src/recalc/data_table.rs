//! What-If Data Tables are scalar result blocks, not spill or legacy array formulas.

use super::graph::{Graph, Key, Node};
use crate::eval::Area;
use crate::spill_index::{Cover, SpillIndex};
use gridcraft_core::{CellError, CellRef, RangeRef, Value};
use gridcraft_model::DataTable;
use std::cell::{Cell, OnceCell};
use std::collections::BTreeMap;

/// The largest result block evaluated as a What-If Data Table.
pub const MAX_DATA_TABLE_CELLS: u64 = 100_000;
/// Shared per recalc round, so nested tables and many scenarios cannot multiply the formula budget.
pub(super) const TABLE_WORK: u64 = 16_000_000;
/// Even different tables can nest only so far before one source would run out of stack.
pub(super) const TABLE_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug)]
enum Inputs {
    Row(CellRef),
    Column(CellRef),
    Both(CellRef, CellRef),
}

type InputHeaders = [Option<(Key, Key)>; 2];

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub range: RangeRef,
    corner: Option<CellRef>,
    inputs: Result<Inputs, CellError>,
}

impl Layout {
    fn new(anchor: CellRef, table: &DataTable) -> Self {
        // The office format's ref is the result block, with the headers immediately outside it.
        // A malformed anchor/range pair must not claim a rectangle of unrelated cells.
        let valid = anchor == table.range.start && table.range.end.is_valid() && table.range.contains(anchor);
        let range = if valid { table.range } else { RangeRef::cell(anchor) };
        let corner = valid.then(|| anchor.offset(-1, -1)).flatten();
        let inputs = (|| {
            if table.del1 == Some(true) || table.del2 == Some(true) {
                return Err(CellError::Ref);
            }
            let c = corner.ok_or(CellError::Ref)?;
            let two = table.is_two_dimensional();
            let input = |r: Option<&str>| {
                let at = r.and_then(CellRef::parse).ok_or(CellError::Ref)?;
                if range.contains(at)
                    || (at.row == c.row && (anchor.col..=range.end.col).contains(&at.col))
                    || (at.col == c.col && (anchor.row..=range.end.row).contains(&at.row))
                    || (two && at == c)
                {
                    return Err(CellError::Ref);
                }
                Ok(at)
            };
            let first = input(table.r1.as_deref())?;
            if two {
                let second = input(table.r2.as_deref())?;
                if first == second {
                    return Err(CellError::Ref);
                }
                Ok(Inputs::Both(first, second))
            } else if table.is_row() {
                Ok(Inputs::Row(first))
            } else {
                Ok(Inputs::Column(first))
            }
        })();
        Self { range, corner, inputs }
    }

    pub fn enumerable(self) -> bool {
        self.range.count() <= MAX_DATA_TABLE_CELLS
    }

    fn node(self, sheet: usize) -> Node {
        let mut areas = Vec::new();
        if let (Some(c), Ok(inputs)) = (self.corner, self.inputs) {
            let mut add = |range| areas.push(Area { sheet, range });
            let a = self.range.start;
            let z = self.range.end;
            add(RangeRef::new(CellRef::new(c.row, a.col), CellRef::new(c.row, z.col)));
            add(RangeRef::new(CellRef::new(a.row, c.col), CellRef::new(z.row, c.col)));
            match inputs {
                Inputs::Row(at) | Inputs::Column(at) => add(RangeRef::cell(at)),
                Inputs::Both(row, col) => {
                    add(RangeRef::cell(c));
                    add(RangeRef::cell(row));
                    add(RangeRef::cell(col));
                }
            }
        }
        Node { areas, dynamic: false }
    }

    /// Source and `(input cell, header cell)` pairs for one output position.
    pub fn scenario(self, (sheet, output): Key) -> Result<(Key, InputHeaders), CellError> {
        let corner = self.corner.ok_or(CellError::Ref)?;
        let row = (sheet, CellRef::new(corner.row, output.col));
        let col = (sheet, CellRef::new(output.row, corner.col));
        Ok(match self.inputs? {
            Inputs::Row(input) => (col, [Some(((sheet, input), row)), None]),
            Inputs::Column(input) => (row, [Some(((sheet, input), col)), None]),
            Inputs::Both(r, c) => ((sheet, corner), [Some(((sheet, r), row)), Some(((sheet, c), col))]),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Tables {
    layouts: BTreeMap<Key, Layout>,
    index: SpillIndex,
}

impl Tables {
    pub fn is_empty(&self) -> bool {
        self.layouts.is_empty()
    }

    pub fn insert(&mut self, anchor: Key, definition: &DataTable) -> Node {
        let layout = Layout::new(anchor.1, definition);
        self.layouts.insert(anchor, layout);
        self.index.insert_rect(anchor, layout.range, false);
        layout.node(anchor.0)
    }

    pub fn remove(&mut self, anchor: Key) -> Option<RangeRef> {
        let old = self.layouts.remove(&anchor)?;
        self.index.remove(anchor);
        Some(old.range)
    }

    pub fn get(&self, k: Key) -> Option<Layout> {
        self.layouts.get(&k).copied()
    }

    pub fn anchor(&self, sheet: usize, at: CellRef) -> Option<CellRef> {
        match self.index.covering(sheet, at) {
            Cover::None => None,
            Cover::One(anchor) => Some(anchor),
            Cover::Many => {
                // Overlapping tables cannot be created in Excel. Prefer the cell's own anchor if
                // a malformed file has one, otherwise the first anchor in reading order.
                let mut hits = Vec::new();
                self.index.meeting(sheet, RangeRef::cell(at), &mut hits);
                if hits.binary_search(&at).is_ok() { Some(at) } else { hits.first().copied() }
            }
        }
    }

    pub fn intersects(&self, sheet: usize, range: RangeRef) -> bool {
        self.index.intersects(sheet, range)
    }

    pub fn meeting(&self, sheet: usize, range: RangeRef, hits: &mut Vec<CellRef>) {
        self.index.meeting(sheet, range, hits);
    }

    pub fn on_sheet(&self, sheet: usize) -> impl Iterator<Item = (CellRef, Layout)> + '_ {
        self.layouts.range((sheet, CellRef::default())..=(sheet, CellRef::new(u32::MAX, u32::MAX))).map(|(&(_, anchor), &layout)| (anchor, layout))
    }

    pub fn bounds(&self, sheet: usize) -> Option<RangeRef> {
        self.on_sheet(sheet).filter(|(_, layout)| layout.enumerable()).map(|(_, layout)| layout.range).reduce(|a, b| a.union(&b))
    }

    pub fn automatic_anchors(&self) -> impl Iterator<Item = Key> + '_ {
        self.layouts.iter().filter(|(_, layout)| layout.enumerable() && layout.inputs.is_ok()).map(|(&key, _)| key)
    }
}

/// Read-only input substitutions inherited from the outer scenarios of a nested table.
pub(super) struct Scenario<'a> {
    pub parent: Option<&'a Scenario<'a>>,
    pub active_tables: &'a [Key],
    pub depth: usize,
    pub stack_top: usize,
    pub inputs: [Option<(Key, Value)>; 2],
}

impl Scenario<'_> {
    pub fn active(&self, table: Key) -> bool {
        self.active_tables.contains(&table) || self.parent.is_some_and(|p| p.active(table))
    }

    pub fn overridden(&self, k: Key) -> Option<&Value> {
        self.inputs.iter().flatten().find_map(|(at, v)| (*at == k).then_some(v)).or_else(|| self.parent?.overridden(k))
    }

    pub fn visit_inputs(&self, f: &mut impl FnMut(Key, &Value)) {
        if let Some(p) = self.parent {
            p.visit_inputs(f);
        }
        for (at, value) in self.inputs.iter().flatten() {
            f(*at, value);
        }
    }

    pub fn intersects(&self, sheet: usize, range: RangeRef) -> bool {
        self.inputs.iter().flatten().any(|((s, c), _)| *s == sheet && range.contains(*c)) || self.parent.is_some_and(|p| p.intersects(sheet, range))
    }
}

pub(super) struct TableWork<'a> {
    pub remaining: Cell<u64>,
    /// Also detects circular reads hidden by a formula's IFERROR or another error handler.
    pub cycles: Cell<u64>,
    pub saved_spills: OnceCell<SpillIndex>,
    graph: &'a Graph,
    /// Sorted formula anchors, built only when a scenario needs to discover spill layout.
    spill_candidates: OnceCell<Option<Vec<Key>>>,
}

impl<'a> TableWork<'a> {
    pub fn new(graph: &'a Graph) -> Self {
        Self { remaining: Cell::new(TABLE_WORK), cycles: Cell::new(0), saved_spills: OnceCell::new(), graph, spill_candidates: OnceCell::new() }
    }

    pub fn spend(&self, work: u64) -> bool {
        let Some(left) = self.remaining.get().checked_sub(work) else {
            self.remaining.set(0);
            return false;
        };
        self.remaining.set(left);
        true
    }

    pub fn spill_candidates(&self) -> Option<&[Key]> {
        self.spill_candidates
            .get_or_init(|| {
                if !self.spend(self.graph.nodes.len() as u64) {
                    return None;
                }
                let mut anchors: Vec<_> = self.graph.nodes.keys().copied().collect();
                anchors.sort_unstable_by_key(|&(sheet, at)| (sheet, at.row, at.col));
                Some(anchors)
            })
            .as_deref()
    }

    pub fn note_cycle(&self) {
        self.cycles.set(self.cycles.get().saturating_add(1));
    }
}
