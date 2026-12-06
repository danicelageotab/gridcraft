//! PivotTable "Show Values As" transforms (all 15 Excel modes).

use std::cell::RefCell;

use super::compute::ValueLookup;
use super::items::FieldItems;
use super::{CellError, HashMap, PivotBaseField, PivotBaseItem, PivotDateGroup, PivotField, PivotShowAs, PivotValue, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BaseAxis {
    Row(usize),
    Col(usize),
}

impl BaseAxis {
    fn key(self) -> (bool, usize) {
        match self {
            Self::Row(d) => (true, d),
            Self::Col(d) => (false, d),
        }
    }
}

pub(super) struct ShowContext<'a> {
    pub(super) row_path: &'a [u32],
    pub(super) col_path: &'a [u32],
    pub(super) value_index: usize,
    pub(super) row_fields: &'a [&'a PivotField],
    pub(super) col_fields: &'a [&'a PivotField],
    pub(super) row_items: &'a [FieldItems],
    pub(super) col_items: &'a [FieldItems],
    pub(super) row_siblings: &'a HashMap<Vec<u32>, Vec<u32>>,
    pub(super) col_siblings: &'a HashMap<Vec<u32>, Vec<u32>>,
    pub(super) cache: &'a ShowCache,
}

/// Key for a sibling slice along an axis field: (is_row, depth, prefix, suffix, other_path, value_index).
type SliceKey = (bool, usize, Vec<u32>, Vec<u32>, Vec<u32>, usize);
/// Key inside a per-(is_row, depth) item index: (prefix, suffix, other_path).
type AxisSlice = (Vec<u32>, Vec<u32>, Vec<u32>);
type ItemsBySlice = HashMap<AxisSlice, Vec<u32>>;
type RunningTotals = (Vec<(usize, Value)>, Value);
type SiblingPositions = HashMap<Vec<u32>, HashMap<u32, usize>>;
type SliceIndex = (SiblingPositions, ItemsBySlice);

#[derive(Default)]
pub(super) struct ShowCache {
    /// Sorted unique sibling numbers for rank calculations.
    ranks: RefCell<HashMap<SliceKey, Vec<f64>>>,
    /// Cumulative running totals (by sibling display position) and final accumulated total for each sibling slice.
    running: RefCell<HashMap<SliceKey, RunningTotals>>,
    /// Per-(is_row, depth) index of present items for each (prefix, suffix, other_path),
    /// ordered by sibling display order, alongside sibling display positions per prefix.
    items_by_slice: RefCell<HashMap<(bool, usize), SliceIndex>>,
}

fn number(value: &Option<Value>) -> Option<f64> {
    value.as_ref().and_then(Value::as_f64)
}

fn ratio(a: Value, b: Option<Value>) -> Value {
    match (a, b) {
        (Value::Error(error), _) | (_, Some(Value::Error(error))) => Value::Error(error),
        (Value::Number(_), None | Some(Value::Empty) | Some(Value::Number(0.0))) => Value::Error(CellError::Div0),
        (Value::Number(x), Some(Value::Number(y))) => Value::number(x / y),
        (value, _) => value,
    }
}

fn resolve_base_field(base_field: Option<&PivotBaseField>, ctx: &ShowContext<'_>) -> Result<Option<BaseAxis>, CellError> {
    if let Some(bf) = base_field.filter(|bf| !bf.source_col.trim().is_empty()) {
        let name = bf.source_col.trim();
        if bf.date_group != PivotDateGroup::None {
            if let Some(d) = ctx.row_fields.iter().position(|f| f.source_col.eq_ignore_ascii_case(name) && f.date_group == bf.date_group) {
                return Ok(Some(BaseAxis::Row(d)));
            }
            if let Some(d) = ctx.col_fields.iter().position(|f| f.source_col.eq_ignore_ascii_case(name) && f.date_group == bf.date_group) {
                return Ok(Some(BaseAxis::Col(d)));
            }
            return Err(CellError::NA);
        }
        if let Some(d) = ctx.row_fields.iter().position(|f| f.header().eq_ignore_ascii_case(name) && f.date_group == PivotDateGroup::None) {
            return Ok(Some(BaseAxis::Row(d)));
        }
        if let Some(d) = ctx.col_fields.iter().position(|f| f.header().eq_ignore_ascii_case(name) && f.date_group == PivotDateGroup::None) {
            return Ok(Some(BaseAxis::Col(d)));
        }
        if let Some(d) = ctx.row_fields.iter().position(|f| f.header().eq_ignore_ascii_case(name)) {
            return Ok(Some(BaseAxis::Row(d)));
        }
        if let Some(d) = ctx.col_fields.iter().position(|f| f.header().eq_ignore_ascii_case(name)) {
            return Ok(Some(BaseAxis::Col(d)));
        }
        if let Some(d) = ctx.row_fields.iter().position(|f| f.source_col.eq_ignore_ascii_case(name) && f.date_group == PivotDateGroup::None) {
            return Ok(Some(BaseAxis::Row(d)));
        }
        if let Some(d) = ctx.col_fields.iter().position(|f| f.source_col.eq_ignore_ascii_case(name) && f.date_group == PivotDateGroup::None) {
            return Ok(Some(BaseAxis::Col(d)));
        }
        if let Some(d) = ctx.row_fields.iter().position(|f| f.source_col.eq_ignore_ascii_case(name)) {
            return Ok(Some(BaseAxis::Row(d)));
        }
        if let Some(d) = ctx.col_fields.iter().position(|f| f.source_col.eq_ignore_ascii_case(name)) {
            return Ok(Some(BaseAxis::Col(d)));
        }
        return Err(CellError::NA);
    }
    if !ctx.row_fields.is_empty() {
        Ok(Some(BaseAxis::Row(0)))
    } else if !ctx.col_fields.is_empty() {
        Ok(Some(BaseAxis::Col(0)))
    } else {
        Ok(None)
    }
}

struct AxisParts<'a> {
    prefix: &'a [u32],
    cur: u32,
    suffix: &'a [u32],
    other: &'a [u32],
}

fn axis_parts<'a>(axis: BaseAxis, ctx: &'a ShowContext<'a>) -> Option<AxisParts<'a>> {
    let (path, other, d) = match axis {
        BaseAxis::Row(d) => (ctx.row_path, ctx.col_path, d),
        BaseAxis::Col(d) => (ctx.col_path, ctx.row_path, d),
    };
    let &cur = path.get(d)?;
    Some(AxisParts { prefix: &path[..d], cur, suffix: &path[d + 1..], other })
}

fn axis_lookup(lookup: &ValueLookup<'_>, axis: BaseAxis, prefix: &[u32], item: u32, suffix: &[u32], other: &[u32], vi: usize) -> Option<Value> {
    let mut path = Vec::with_capacity(prefix.len() + 1 + suffix.len());
    path.extend_from_slice(prefix);
    path.push(item);
    path.extend_from_slice(suffix);
    match axis {
        BaseAxis::Row(_) => lookup.get(&path, other, vi),
        BaseAxis::Col(_) => lookup.get(other, &path, vi),
    }
}

pub(super) fn has_running_base(def: &PivotValue, ctx: &ShowContext<'_>) -> bool {
    matches!(resolve_base_field(def.base_field.as_ref(), ctx), Ok(Some(_)))
}

fn ensure_items_by_slice(lookup: &ValueLookup<'_>, axis: BaseAxis, ctx: &ShowContext<'_>) {
    let key = axis.key();
    let mut cache = ctx.cache.items_by_slice.borrow_mut();
    if cache.contains_key(&key) {
        return;
    }
    let (is_row, d) = key;
    let siblings = if is_row { ctx.row_siblings } else { ctx.col_siblings };
    let mut positions: HashMap<Vec<u32>, HashMap<u32, usize>> = HashMap::new();
    for (parent, items) in siblings {
        if parent.len() == d {
            let map = items.iter().enumerate().rev().map(|(at, item)| (*item, at)).collect();
            positions.insert(parent.clone(), map);
        }
    }
    let mut map: ItemsBySlice = HashMap::new();
    for (row, col) in lookup.keys() {
        let (path, other) = if is_row { (row, col) } else { (col, row) };
        let Some(&item) = path.get(d) else { continue };
        let prefix = &path[..d];
        if positions.get(prefix).is_some_and(|p| p.contains_key(&item)) {
            map.entry((prefix.to_vec(), path[d + 1..].to_vec(), other.to_vec())).or_default().push(item);
        }
    }
    for ((prefix, _, _), items) in &mut map {
        if let Some(pos) = positions.get(prefix.as_slice()) {
            items.sort_by_key(|item| pos.get(item).copied().unwrap_or(usize::MAX));
            items.dedup();
        }
    }
    cache.insert(key, (positions, map));
}

fn percent_of_parent_total(def: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>) -> Value {
    let axis = match resolve_base_field(def.base_field.as_ref(), ctx) {
        Ok(Some(axis)) => axis,
        Ok(None) => return Value::Empty,
        Err(err) => return Value::Error(err),
    };
    let parent = match axis {
        BaseAxis::Row(d) if ctx.row_path.len() > d + 1 => lookup.get(&ctx.row_path[..=d], ctx.col_path, ctx.value_index),
        BaseAxis::Row(d) if ctx.row_path.len() == d + 1 => lookup.get(&ctx.row_path[..d], ctx.col_path, ctx.value_index),
        BaseAxis::Col(d) if ctx.col_path.len() > d + 1 => lookup.get(ctx.row_path, &ctx.col_path[..=d], ctx.value_index),
        BaseAxis::Col(d) if ctx.col_path.len() == d + 1 => lookup.get(ctx.row_path, &ctx.col_path[..d], ctx.value_index),
        _ => Some(raw.clone()),
    };
    ratio(raw, parent)
}

fn index_value(raw: Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>) -> Value {
    let grand = lookup.get(&[], &[], ctx.value_index);
    let row_total = lookup.get(ctx.row_path, &[], ctx.value_index);
    let col_total = lookup.get(&[], ctx.col_path, ctx.value_index);
    for v in [&raw].into_iter().chain([&grand, &row_total, &col_total].into_iter().flatten()) {
        if let Value::Error(e) = v {
            return Value::Error(*e);
        }
    }
    match (raw, grand, row_total, col_total) {
        (Value::Number(c), Some(Value::Number(g)), Some(Value::Number(r)), Some(Value::Number(k))) => {
            if r == 0.0 || k == 0.0 {
                Value::Error(CellError::Div0)
            } else {
                let res = (c / r) * (g / k);
                let val = if res.is_finite() { res } else { (c / k) * (g / r) };
                Value::number(val)
            }
        }
        (Value::Number(_), _, _, _) => Value::Error(CellError::Div0),
        (v, _, _, _) => v,
    }
}

enum BaseLookup {
    Blank,
    NotFound,
    SameItem(Value),
    Base(Option<Value>),
}

fn resolve_relative_base(def: &PivotValue, raw: &Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>) -> BaseLookup {
    let axis = match resolve_base_field(def.base_field.as_ref(), ctx) {
        Ok(Some(axis)) => axis,
        Ok(None) => return BaseLookup::Blank,
        Err(_) => return BaseLookup::NotFound,
    };
    let Some(AxisParts { prefix, cur, suffix, other }) = axis_parts(axis, ctx) else {
        return BaseLookup::Blank;
    };
    let (siblings, items_list, d) = match axis {
        BaseAxis::Row(d) => (ctx.row_siblings, ctx.row_items, d),
        BaseAxis::Col(d) => (ctx.col_siblings, ctx.col_items, d),
    };
    let base_item = def.base_item.as_ref().unwrap_or(&PivotBaseItem::Previous);
    let target = match base_item {
        PivotBaseItem::Previous => {
            let Some(sibs) = siblings.get(prefix) else { return BaseLookup::Blank };
            let Some(pos) = sibs.iter().position(|&x| x == cur) else { return BaseLookup::Blank };
            let Some(prev) = pos.checked_sub(1).and_then(|p| sibs.get(p)).copied() else { return BaseLookup::Blank };
            prev
        }
        PivotBaseItem::Next => {
            let Some(sibs) = siblings.get(prefix) else { return BaseLookup::Blank };
            let Some(pos) = sibs.iter().position(|&x| x == cur) else { return BaseLookup::Blank };
            let Some(next) = sibs.get(pos + 1).copied() else { return BaseLookup::Blank };
            next
        }
        PivotBaseItem::Item(label) => {
            let Some(item_id) = items_list.get(d).and_then(|fi| fi.find(label, None)) else { return BaseLookup::NotFound };
            if item_id == cur {
                return BaseLookup::SameItem(raw.clone());
            }
            item_id
        }
    };
    BaseLookup::Base(axis_lookup(lookup, axis, prefix, target, suffix, other, ctx.value_index))
}

fn difference_from(def: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>, as_percent: bool) -> Value {
    match resolve_relative_base(def, &raw, lookup, ctx) {
        BaseLookup::Blank | BaseLookup::SameItem(_) => Value::Empty,
        BaseLookup::NotFound => Value::Error(CellError::NA),
        BaseLookup::Base(base) => match (raw, base) {
            (Value::Error(e), _) | (_, Some(Value::Error(e))) => Value::Error(e),
            (Value::Number(x), Some(Value::Number(y))) => {
                if as_percent {
                    if y == 0.0 { Value::Error(CellError::Div0) } else { Value::number((x - y) / y) }
                } else {
                    Value::number(x - y)
                }
            }
            (Value::Number(x), None | Some(Value::Empty)) => {
                if as_percent {
                    Value::Error(CellError::Div0)
                } else {
                    Value::number(x)
                }
            }
            (v, _) => v,
        },
    }
}

fn percent_of_item(def: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>) -> Value {
    match resolve_relative_base(def, &raw, lookup, ctx) {
        BaseLookup::Blank => Value::Empty,
        BaseLookup::NotFound => Value::Error(CellError::NA),
        BaseLookup::SameItem(v) => ratio(v.clone(), Some(v)),
        BaseLookup::Base(base) => match (raw, base) {
            (Value::Error(e), _) | (_, Some(Value::Error(e))) => Value::Error(e),
            (Value::Number(_), None | Some(Value::Empty) | Some(Value::Number(0.0))) => Value::Error(CellError::Div0),
            (Value::Number(x), Some(Value::Number(y))) => Value::number(x / y),
            (v, _) => v,
        },
    }
}

fn running_total(def: &PivotValue, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>, as_percent: bool) -> Value {
    let axis = match resolve_base_field(def.base_field.as_ref(), ctx) {
        Ok(Some(axis)) => axis,
        Ok(None) => return Value::Empty,
        Err(err) => return Value::Error(err),
    };
    let Some(AxisParts { prefix, cur, suffix, other }) = axis_parts(axis, ctx) else {
        return Value::Empty;
    };
    ensure_items_by_slice(lookup, axis, ctx);
    let (is_row, d) = axis.key();
    let cur_pos = {
        let index = ctx.cache.items_by_slice.borrow();
        let Some((positions, _)) = index.get(&(is_row, d)) else { return Value::Empty };
        let Some(&pos) = positions.get(prefix).and_then(|p| p.get(&cur)) else { return Value::Empty };
        pos
    };
    let slice_key = (is_row, d, prefix.to_vec(), suffix.to_vec(), other.to_vec(), ctx.value_index);
    let mut cache = ctx.cache.running.borrow_mut();
    let (entries, final_total) = cache.entry(slice_key).or_insert_with(|| {
        let siblings = match axis {
            BaseAxis::Row(_) => ctx.row_siblings,
            BaseAxis::Col(_) => ctx.col_siblings,
        };
        let index = ctx.cache.items_by_slice.borrow();
        let Some((positions, by_slice)) = index.get(&(is_row, d)) else {
            return (Vec::new(), Value::Empty);
        };
        let pos_map = positions.get(prefix);
        let items: &[u32] = if suffix.is_empty() || lookup.has_calc_items() {
            siblings.get(prefix).map(Vec::as_slice).unwrap_or(&[])
        } else {
            by_slice.get(&(prefix.to_vec(), suffix.to_vec(), other.to_vec())).map(Vec::as_slice).unwrap_or(&[])
        };
        let mut total = 0.0;
        let mut has_num = false;
        let mut err: Option<CellError> = None;
        let mut entries = Vec::new();
        for &item in items {
            let Some(&item_pos) = pos_map.and_then(|p| p.get(&item)) else { continue };
            match axis_lookup(lookup, axis, prefix, item, suffix, other, ctx.value_index) {
                Some(Value::Error(e)) => {
                    err = Some(e);
                    entries.push((item_pos, Value::Error(e)));
                    break;
                }
                Some(Value::Number(v)) => {
                    has_num = true;
                    total += v;
                    if !total.is_finite() {
                        err = Some(CellError::Num);
                        entries.push((item_pos, Value::Error(CellError::Num)));
                        break;
                    }
                    entries.push((item_pos, Value::number(total)));
                }
                _ => {}
            }
        }
        let final_total = match err {
            Some(e) => Value::Error(e),
            None if has_num => Value::number(total),
            None => Value::Empty,
        };
        (entries, final_total)
    });
    let idx = entries.partition_point(|(p, _)| *p <= cur_pos);
    let cum = if idx == 0 { Value::Empty } else { entries[idx - 1].1.clone() };
    if !as_percent {
        return cum;
    }
    if matches!(cum, Value::Empty) {
        return Value::Empty;
    }
    ratio(cum, Some(final_total.clone()))
}

fn ranked_value(def: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>, ascending: bool) -> Value {
    let axis = match resolve_base_field(def.base_field.as_ref(), ctx) {
        Ok(Some(axis)) => axis,
        Ok(None) => return Value::Empty,
        Err(err) => return Value::Error(err),
    };
    let Some(AxisParts { prefix, suffix, other, .. }) = axis_parts(axis, ctx) else {
        return Value::Empty;
    };
    let Some(me) = raw.as_f64() else { return raw };
    let (is_row, d) = axis.key();
    let siblings = match axis {
        BaseAxis::Row(_) => ctx.row_siblings,
        BaseAxis::Col(_) => ctx.col_siblings,
    };
    let slice_key = (is_row, d, prefix.to_vec(), suffix.to_vec(), other.to_vec(), ctx.value_index);
    let mut cache = ctx.cache.ranks.borrow_mut();
    let sorted = cache.entry(slice_key).or_insert_with(|| {
        let mut all: Vec<f64> = if suffix.is_empty() || lookup.has_calc_items() {
            siblings
                .get(prefix)
                .into_iter()
                .flatten()
                .filter_map(|&item| number(&axis_lookup(lookup, axis, prefix, item, suffix, other, ctx.value_index)))
                .collect()
        } else {
            ensure_items_by_slice(lookup, axis, ctx);
            let index = ctx.cache.items_by_slice.borrow();
            let items = index
                .get(&(is_row, d))
                .and_then(|(_, m)| m.get(&(prefix.to_vec(), suffix.to_vec(), other.to_vec())))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            items.iter().filter_map(|&item| number(&axis_lookup(lookup, axis, prefix, item, suffix, other, ctx.value_index))).collect()
        };
        all.sort_by(f64::total_cmp);
        all.dedup();
        all
    });
    // next integer (e.g. 5, 4, 3, 3, 4 rank 1, 2, 3, 3, 2 descending; 3, 2, 1, 1, 2 ascending).
    let rank = if ascending { sorted.partition_point(|v| *v < me) + 1 } else { sorted.len() - sorted.partition_point(|v| *v <= me) + 1 };
    Value::number(rank as f64)
}

pub(super) fn show_value(def: &PivotValue, raw: Value, lookup: &ValueLookup<'_>, ctx: &ShowContext<'_>) -> Value {
    match def.show_as {
        PivotShowAs::Normal => raw,
        PivotShowAs::PercentOfGrandTotal => ratio(raw, lookup.get(&[], &[], ctx.value_index)),
        PivotShowAs::PercentOfColumnTotal => ratio(raw, lookup.get(&[], ctx.col_path, ctx.value_index)),
        PivotShowAs::PercentOfRowTotal => ratio(raw, lookup.get(ctx.row_path, &[], ctx.value_index)),
        PivotShowAs::PercentOfParentRowTotal => {
            let parent = &ctx.row_path[..ctx.row_path.len().saturating_sub(1)];
            ratio(raw, lookup.get(parent, ctx.col_path, ctx.value_index))
        }
        PivotShowAs::PercentOfParentColumnTotal => {
            let parent = &ctx.col_path[..ctx.col_path.len().saturating_sub(1)];
            ratio(raw, lookup.get(ctx.row_path, parent, ctx.value_index))
        }
        PivotShowAs::PercentOfParentTotal => percent_of_parent_total(def, raw, lookup, ctx),
        PivotShowAs::DifferenceFrom => difference_from(def, raw, lookup, ctx, false),
        PivotShowAs::PercentDifferenceFrom => difference_from(def, raw, lookup, ctx, true),
        PivotShowAs::PercentOf => percent_of_item(def, raw, lookup, ctx),
        PivotShowAs::RunningTotal => running_total(def, lookup, ctx, false),
        PivotShowAs::PercentRunningTotal => running_total(def, lookup, ctx, true),
        PivotShowAs::RankSmallestToLargest => ranked_value(def, raw, lookup, ctx, true),
        PivotShowAs::Rank => ranked_value(def, raw, lookup, ctx, false),
        PivotShowAs::Index => index_value(raw, lookup, ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_empty_or_missing_denominator_returns_div0() {
        assert_eq!(ratio(Value::number(10.0), Some(Value::Empty)), Value::Error(CellError::Div0));
        assert_eq!(ratio(Value::number(10.0), None), Value::Error(CellError::Div0));
        assert_eq!(ratio(Value::Empty, Some(Value::Empty)), Value::Empty);
    }
}
