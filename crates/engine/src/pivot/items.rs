use std::collections::HashSet;

use super::{
    CellError, HashMap, MONTHS, Ordering, PivotDateGroup, PivotField, PivotFilter, PivotFunc, PivotManualGroup, PivotNumericBucket,
    PivotNumericGroup, PivotSort, PivotTable, SlicerCrossFilter, Source, Value, Workbook, datetime_from_serial, number_to_text, pivot_item_key,
    read_pivot_source,
};

// ---------------------------------------------------------------- items
/// How a PivotTable axis or filter field groups its source values.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum FieldGrouping<'a> {
    #[default]
    None,
    Date(PivotDateGroup),
    Numeric(PivotNumericGroup),
    Manual(&'a [PivotManualGroup]),
}

impl<'a> FieldGrouping<'a> {
    pub(super) fn from_date(g: PivotDateGroup) -> Self {
        if g == PivotDateGroup::None { Self::None } else { Self::Date(g) }
    }
}

fn same_grouping(a: FieldGrouping<'_>, b: FieldGrouping<'_>) -> bool {
    match (a, b) {
        (FieldGrouping::None | FieldGrouping::Date(PivotDateGroup::None), FieldGrouping::None | FieldGrouping::Date(PivotDateGroup::None)) => true,
        (FieldGrouping::Date(x), FieldGrouping::Date(y)) => x == y,
        (FieldGrouping::Numeric(x), FieldGrouping::Numeric(y)) => {
            x.start.to_bits() == y.start.to_bits() && x.end.to_bits() == y.end.to_bits() && x.step.to_bits() == y.step.to_bits()
        }
        (FieldGrouping::Manual(x), FieldGrouping::Manual(y)) => x == y,
        _ => false,
    }
}

pub(super) fn field_grouping(f: &PivotField) -> FieldGrouping<'_> {
    if f.date_group != PivotDateGroup::None {
        FieldGrouping::Date(f.date_group)
    } else if let Some(ng) = f.numeric_group.filter(PivotNumericGroup::is_valid) {
        FieldGrouping::Numeric(ng)
    } else if !f.manual_groups.is_empty() {
        FieldGrouping::Manual(&f.manual_groups)
    } else {
        FieldGrouping::None
    }
}

/// Resolves the grouping applied to a [`PivotFilter`], respecting explicit date/numeric/manual
/// grouping and `field_caption` disambiguation when multiple axis fields share a source column.
pub(super) fn filter_grouping<'a>(pt: &'a PivotTable, filter: &'a PivotFilter) -> FieldGrouping<'a> {
    if filter.date_group != PivotDateGroup::None {
        return FieldGrouping::Date(filter.date_group);
    }
    if let Some(ng) = filter.numeric_group.filter(PivotNumericGroup::is_valid) {
        return FieldGrouping::Numeric(ng);
    }
    if !filter.manual_groups.is_empty() {
        return FieldGrouping::Manual(&filter.manual_groups);
    }
    if let Some(cap) = filter.field_caption.as_deref()
        && let Some(af) = pt.axis().find(|a| a.source_col.eq_ignore_ascii_case(&filter.source_col) && a.header().eq_ignore_ascii_case(cap))
    {
        return field_grouping(af);
    }
    let Some(first) = pt.axis().find(|a| a.source_col.eq_ignore_ascii_case(&filter.source_col)) else {
        return FieldGrouping::None;
    };
    if !first.manual_groups.is_empty()
        && pt.axis().any(|a| {
            a.source_col.eq_ignore_ascii_case(&filter.source_col)
                && a.date_group == PivotDateGroup::None
                && a.numeric_group.is_none()
                && a.manual_groups.is_empty()
        })
    {
        return FieldGrouping::None;
    }
    field_grouping(first)
}

/// Pre-compiled [`FieldGrouping`] with an O(1) lowercase member map for manual groups.
#[derive(Debug, Default)]
pub(super) enum CompiledGrouping<'a> {
    #[default]
    None,
    Date(PivotDateGroup),
    Numeric(PivotNumericGroup),
    Manual(HashMap<String, &'a str>),
}

impl<'a> CompiledGrouping<'a> {
    pub(super) fn from_date(g: PivotDateGroup) -> Self {
        if g == PivotDateGroup::None { Self::None } else { Self::Date(g) }
    }

    pub(super) fn from_field(f: &'a PivotField) -> Self {
        Self::compile(field_grouping(f))
    }

    pub(super) fn from_filter(pt: &'a PivotTable, filter: &'a PivotFilter) -> Self {
        Self::compile(filter_grouping(pt, filter))
    }

    pub(super) fn compile(g: FieldGrouping<'a>) -> Self {
        match g {
            FieldGrouping::None | FieldGrouping::Date(PivotDateGroup::None) => Self::None,
            FieldGrouping::Date(d) => Self::Date(d),
            FieldGrouping::Numeric(ng) => Self::Numeric(ng),
            FieldGrouping::Manual(groups) => {
                let mut map: HashMap<String, &'a str> = HashMap::new();
                for g in groups {
                    for m in &g.items {
                        map.entry(m.to_lowercase()).or_insert(g.name.as_str());
                    }
                }
                Self::Manual(map)
            }
        }
    }

    pub(super) fn is_none(&self) -> bool {
        matches!(self, Self::None | Self::Date(PivotDateGroup::None))
    }
}
#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) key: String,
    pub(super) value: Value,
    pub(super) label: String,
    class: u8,
    num: f64,
    text: String,
    first: usize,
    /// The value is a number shown with the source format.
    pub(super) formatted: bool,
    /// The item's custom name (a renamed item).
    pub(super) caption: Option<String>,
    /// Position in the field's manual item order.
    rank: Option<usize>,
}

impl Item {
    /// The value shown: the custom name, `"(blank)"` for empty items, else the item's value.
    pub(super) fn shown_value(&self) -> Value {
        if let Some(c) = self.caption.as_deref() {
            Value::text(c)
        } else if matches!(self.value, Value::Empty) {
            Value::text("(blank)")
        } else {
            self.value.clone()
        }
    }
    pub(super) fn shown_label(&self) -> &str {
        self.caption.as_deref().unwrap_or(&self.label)
    }
}

#[derive(Default)]
pub(super) struct FieldItems {
    items: Vec<Item>,
    index: HashMap<String, u32>,
}

/// Sort classes: numbers (0), text (1), logicals (2), errors (3), dates (4 — a number whose own
/// cell has a date format, which Excel caches as `<d>` and sorts after errors, or a date group),
/// blanks (5).
const DATE_CLASS: u8 = 4;
const BLANK_CLASS: u8 = 5;

fn cmp_items(a: &Item, b: &Item) -> Ordering {
    a.class.cmp(&b.class).then(a.num.total_cmp(&b.num)).then_with(|| gridcraft_core::compare_text(&a.text, &b.text))
}

/// Descending item order: reverses non-blank items while keeping `(blank)` last, as Excel does.
fn cmp_items_desc(a: &Item, b: &Item) -> Ordering {
    match (a.class == BLANK_CLASS, b.class == BLANK_CLASS) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => cmp_items(b, a),
    }
}

/// (identity key, item) for a source value under a field's grouping; `date` marks a number
/// whose cell has a date format.
fn make_item(wb: &Workbook, v: &Value, group: &CompiledGrouping<'_>, fmt: &str, date: bool, first: usize) -> (String, Item) {
    let it = |key: String, value: Value, label: String, class: u8, num: f64, formatted: bool| Item {
        key,
        text: label.to_lowercase(),
        value,
        label,
        class,
        num,
        first,
        formatted,
        caption: None,
        rank: None,
    };
    if let CompiledGrouping::Manual(members) = group {
        let (orig_key, orig_item) = make_item(wb, v, &CompiledGrouping::None, fmt, date, first);
        let matched = members
            .get(&orig_item.text)
            .copied()
            .or_else(|| orig_item.formatted.then(|| number_to_text(orig_item.num).to_lowercase()).and_then(|r| members.get(&r).copied()));
        if let Some(group_name) = matched {
            let label = group_name.to_string();
            let key = format!("\0m:{}", label.to_lowercase());
            return (key.clone(), it(key, Value::text(group_name), label, 1, 0.0, false));
        }
        return (orig_key, orig_item);
    }
    let date_group = match group {
        CompiledGrouping::Date(dg) => *dg,
        _ => PivotDateGroup::None,
    };
    let key = pivot_item_key(wb.date_system, v, date_group);
    match v {
        Value::Empty => (key.clone(), it(key, Value::Empty, "(blank)".into(), BLANK_CLASS, 0.0, false)),
        Value::Number(n) => {
            let n = if *n == 0.0 { 0.0 } else { *n };
            if let CompiledGrouping::Date(dg) = group
                && *dg != PivotDateGroup::None
                && let Some(dt) = datetime_from_serial(wb.date_system, n)
                && dt.day > 0
            {
                let mon = MONTHS.get(dt.month.saturating_sub(1) as usize).copied().unwrap_or("Jan");
                let (label, gkey) = match dg {
                    PivotDateGroup::Years => (dt.year.to_string(), dt.year as f64),
                    PivotDateGroup::Quarters => {
                        let q = (dt.month.saturating_sub(1)) / 3 + 1;
                        (format!("Qtr{q}"), q as f64)
                    }
                    PivotDateGroup::Months => (mon.to_string(), dt.month as f64),
                    _ => (format!("{}-{mon}", dt.day), (dt.month * 100 + dt.day) as f64),
                };
                return (key.clone(), it(key, Value::text(label.as_str()), label, DATE_CLASS, gkey, false));
            }
            if let CompiledGrouping::Numeric(ng) = group
                && let Some(bucket) = ng.bucket_of(n)
            {
                let label = ng.label_of(bucket);
                let (nkey, sort_num) = match bucket {
                    PivotNumericBucket::Below => ("\0nb:<".to_string(), -1.0),
                    PivotNumericBucket::Bucket(k) => (format!("\0nb:{k}"), k as f64),
                    PivotNumericBucket::Above => ("\0nb:>".to_string(), f64::MAX),
                };
                return (nkey.clone(), it(nkey, Value::text(label.as_str()), label, 0, sort_num, false));
            }
            let v_norm = Value::Number(n);
            let shown = crate::display::format(&v_norm, fmt, wb);
            let class = if date { DATE_CLASS } else { 0 };
            (key.clone(), it(key, v_norm, shown.text, class, n, true))
        }
        Value::Text(t) => (key.clone(), it(key, v.clone(), t.to_string(), 1, 0.0, false)),
        Value::Bool(b) => {
            let l = if *b { "TRUE" } else { "FALSE" };
            (key.clone(), it(key, Value::Bool(*b), l.into(), 2, *b as u8 as f64, false))
        }
        Value::Error(e) => (key.clone(), it(key, v.clone(), e.as_str().into(), 3, 0.0, false)),
        Value::Array(_) => make_item(wb, &v.scalar(), group, fmt, date, first),
    }
}

impl FieldItems {
    pub(super) fn intern(&mut self, wb: &Workbook, v: &Value, group: &CompiledGrouping<'_>, fmt: &str, date: bool, first: usize) -> u32 {
        let (key, item) = make_item(wb, v, group, fmt, date, first);
        if let Some(i) = self.index.get(&key) {
            return *i;
        }
        let i = self.items.len() as u32;
        self.items.push(item);
        self.index.insert(key, i);
        i
    }
    /// Interns a calculated item label (text item) if not already present, returning its item id.
    /// Refuses any name that already exists (by Unicode case-insensitive match or intern key).
    pub(super) fn intern_calc_item(&mut self, name: &str, first: usize) -> Option<u32> {
        let lower = name.to_lowercase();
        let key = format!("\0t:{lower}");
        if self.index.contains_key(&key) || self.find(name, None).is_some() {
            return None;
        }
        let i = self.items.len() as u32;
        self.items.push(Item {
            key: key.clone(),
            value: Value::text(name),
            label: name.to_string(),
            class: 1,
            num: 0.0,
            text: lower,
            first,
            formatted: false,
            caption: None,
            rank: None,
        });
        self.index.insert(key, i);
        Some(i)
    }
    pub(super) fn get(&self, i: u32) -> Option<&Item> {
        self.items.get(i as usize)
    }
    pub(super) fn label(&self, i: u32) -> String {
        self.get(i).map(|x| x.label.clone()).unwrap_or_default()
    }
    pub(super) fn label_key(&self, i: u32) -> Option<&str> {
        self.get(i).map(|item| item.text.as_str())
    }
    pub(super) fn shown_label(&self, i: u32) -> String {
        self.get(i).map(|x| x.shown_label().to_string()).unwrap_or_default()
    }
    /// The item a setting names by exact typed key (when present), else by label (preferring exact
    /// raw-number / unformatted matches before formatted display text).
    pub(super) fn find(&self, label: &str, key: Option<&str>) -> Option<u32> {
        if let Some(k) = key {
            return self.index.get(k).copied();
        }
        let l = label.to_lowercase();
        let i = self
            .items
            .iter()
            .position(|it| (!it.formatted && it.text == l) || (it.formatted && number_to_text(it.num).to_lowercase() == l))
            .or_else(|| self.items.iter().position(|it| it.formatted && it.text == l))?;
        u32::try_from(i).ok()
    }
    /// Applies a field's renamed items and manual item order. Uses exact typed keys when present,
    /// falling back to labels (preferring unformatted number text before formatted display text).
    pub(super) fn apply(&mut self, f: &PivotField) {
        if f.item_captions.is_empty() && f.item_caption_keys.is_empty() && f.item_order.is_empty() && f.item_order_keys.is_empty() {
            return;
        }
        let mut order_keys: HashMap<&str, usize> = HashMap::new();
        for (i, k) in f.item_order_keys.iter().enumerate() {
            order_keys.entry(k.as_str()).or_insert(i);
        }
        let mut order: HashMap<String, usize> = HashMap::new();
        if order_keys.is_empty() {
            for (i, l) in f.item_order.iter().enumerate() {
                order.entry(l.to_lowercase()).or_insert(i);
            }
        }
        let mut caption_keys: HashMap<&str, &str> = HashMap::new();
        for (k, c) in &f.item_caption_keys {
            caption_keys.entry(k.as_str()).or_insert(c.as_str());
        }
        let mut captions: HashMap<String, &str> = HashMap::new();
        if caption_keys.is_empty() {
            for (l, c) in &f.item_captions {
                captions.entry(l.to_lowercase()).or_insert(c.as_str());
            }
        }
        for it in &mut self.items {
            let raw = if it.formatted { Some(number_to_text(it.num).to_lowercase()) } else { None };
            it.rank = if !order_keys.is_empty() {
                order_keys.get(it.key.as_str()).copied()
            } else {
                raw.as_ref().and_then(|r| order.get(r)).or_else(|| order.get(&it.text)).copied()
            };
            it.caption = if !caption_keys.is_empty() {
                caption_keys.get(it.key.as_str()).map(|c| (*c).to_string())
            } else {
                raw.as_ref().and_then(|r| captions.get(r)).or_else(|| captions.get(&it.text)).map(|c| (*c).to_string())
            };
        }
    }
}

/// The label of a source value under a date grouping (for filters and field lists).
pub fn item_label(wb: &Workbook, v: &Value, group: PivotDateGroup, fmt: &str) -> String {
    item_label_grouped(wb, v, &CompiledGrouping::from_date(group), fmt)
}

/// The label of a source value under any compiled field grouping (date, numeric, or manual).
pub(super) fn item_label_grouped(wb: &Workbook, v: &Value, group: &CompiledGrouping<'_>, fmt: &str) -> String {
    make_item(wb, v, group, fmt, false, 0).1.label
}

/// Returns the sole distinct item's display label when every source row maps to the same item key,
/// or `None` when the source is empty or has two or more distinct items.
pub(super) fn single_distinct_item_label(wb: &Workbook, src: &Source, col: usize, group: &CompiledGrouping<'_>, fmt: &str) -> Option<String> {
    let mut only_key: Option<String> = None;
    let mut only_val: Option<&Value> = None;
    for rec in &src.rows {
        let v = rec.get(col).unwrap_or(&Value::Empty);
        let key = match group {
            CompiledGrouping::None => pivot_item_key(wb.date_system, v, PivotDateGroup::None),
            CompiledGrouping::Date(dg) => pivot_item_key(wb.date_system, v, *dg),
            CompiledGrouping::Numeric(_) | CompiledGrouping::Manual(_) => make_item(wb, v, group, fmt, false, 0).0,
        };
        match &only_key {
            None => {
                only_key = Some(key);
                only_val = Some(v);
            }
            Some(first) if *first == key => {}
            Some(_) => return None,
        }
    }
    only_val.map(|v| item_label_grouped(wb, v, group, fmt))
}

/// The Unicode lowercase label used for matching a record against a filter's selection.
pub(super) fn item_label_key(wb: &Workbook, v: &Value, group: &CompiledGrouping<'_>, fmt: &str) -> String {
    match (v, group) {
        (Value::Text(t), CompiledGrouping::None | CompiledGrouping::Date(PivotDateGroup::None)) => t.to_lowercase(),
        _ => make_item(wb, v, group, fmt, false, 0).1.text,
    }
}

/// A distinct PivotTable item with its exact typed identity key and formatted display label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DistinctItem {
    /// Canonical typed item identity ([`pivot_item_key`]).
    pub key: String,
    /// Display label as shown in the report and checklists.
    pub label: String,
    /// Unformatted lowercase number text when this item is a formatted number.
    raw_key: Option<String>,
}

impl DistinctItem {
    /// Unformatted lowercase number text when this item is a formatted number.
    pub fn raw_key(&self) -> Option<&str> {
        self.raw_key.as_deref()
    }
}

/// Distinct typed items of a source column, sorted like the field list shows them.
pub fn distinct_items(wb: &Workbook, src: &Source, col: usize, group: PivotDateGroup, limit: usize) -> Vec<DistinctItem> {
    distinct_items_grouped(wb, src, col, &CompiledGrouping::from_date(group), limit)
}

fn distinct_items_grouped(wb: &Workbook, src: &Source, col: usize, group: &CompiledGrouping<'_>, limit: usize) -> Vec<DistinctItem> {
    let mut fi = FieldItems::default();
    let fmt = src.formats.get(col).map(|fmt| fmt.display_code(wb.region)).unwrap_or("General");
    let dates = date_flags(wb, src, col, group);
    for (i, r) in src.rows.iter().enumerate() {
        if let Some(v) = r.get(col) {
            fi.intern(wb, v, group, fmt, dates.get(i).copied().unwrap_or(false), i);
        }
        if fi.items.len() > 100_000 {
            break;
        }
    }
    let mut items = fi.items;
    items.sort_by(cmp_items);
    items
        .into_iter()
        .take(limit)
        .map(|i| DistinctItem { key: i.key, label: i.label, raw_key: i.formatted.then(|| number_to_text(i.num).to_lowercase()) })
        .collect()
}

/// Distinct item labels of a source column, sorted like the field list shows them.
pub fn distinct_labels(wb: &Workbook, src: &Source, col: usize, group: PivotDateGroup, limit: usize) -> Vec<String> {
    distinct_items(wb, src, col, group, limit).into_iter().map(|i| i.label).collect()
}

/// Distinct typed items of a source column under any axis field grouping (date, numeric, or manual).
pub fn distinct_items_for_field(wb: &Workbook, src: &Source, col: usize, field: &PivotField, limit: usize) -> Vec<DistinctItem> {
    distinct_items_grouped(wb, src, col, &CompiledGrouping::from_field(field), limit)
}

/// Distinct item labels of a source column under any axis field grouping (date, numeric, or manual).
pub fn distinct_labels_for_field(wb: &Workbook, src: &Source, col: usize, field: &PivotField, limit: usize) -> Vec<String> {
    distinct_items_for_field(wb, src, col, field, limit).into_iter().map(|i| i.label).collect()
}

/// Compiled item selection for a [`PivotFilter`]: exact typed item keys when set, else legacy
/// Unicode-lowercase labels.
pub enum FilterSelection {
    Keys(HashSet<String>),
    Labels(HashSet<String>),
}

impl FilterSelection {
    pub fn from_filter(f: &PivotFilter) -> Option<Self> {
        if let Some(keys) = &f.selected_keys {
            return Some(Self::Keys(keys.iter().cloned().collect()));
        }
        f.selected.as_ref().map(|s| Self::Labels(s.iter().map(|v| v.to_lowercase()).collect()))
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Keys(keys) => keys.len(),
            Self::Labels(labels) => labels.len(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether this compiled selection includes `item` (O(1) average lookup).
    pub fn matches_distinct_item(&self, item: &DistinctItem) -> bool {
        match self {
            Self::Keys(keys) => keys.contains(&item.key),
            Self::Labels(labels) => {
                if item.raw_key.as_deref().is_some_and(|raw| labels.contains(raw)) {
                    return true;
                }
                labels.contains(&item.label.to_lowercase())
            }
        }
    }

    pub(super) fn matches_item(&self, it: &Item) -> bool {
        match self {
            Self::Keys(keys) => keys.contains(&it.key),
            Self::Labels(labels) => {
                if it.formatted {
                    let mut raw = number_to_text(it.num);
                    raw.make_ascii_lowercase();
                    if labels.contains(&raw) {
                        return true;
                    }
                }
                labels.contains(&it.text)
            }
        }
    }
}

/// Whether the filter selection includes the source value (by typed identity when keys are set,
/// else by display label or raw number text).
pub(super) fn selects(sel: &FilterSelection, wb: &Workbook, v: &Value, group: &CompiledGrouping<'_>, fmt: &str) -> bool {
    match sel {
        FilterSelection::Keys(keys) => {
            let key = match group {
                CompiledGrouping::None => pivot_item_key(wb.date_system, v, PivotDateGroup::None),
                CompiledGrouping::Date(dg) => pivot_item_key(wb.date_system, v, *dg),
                CompiledGrouping::Numeric(_) | CompiledGrouping::Manual(_) => make_item(wb, v, group, fmt, false, 0).0,
            };
            keys.contains(&key)
        }
        FilterSelection::Labels(labels) => {
            if group.is_none()
                && let Value::Number(n) = v.scalar()
            {
                let n = if n == 0.0 { 0.0 } else { n };
                let mut key = number_to_text(n);
                key.make_ascii_lowercase();
                if labels.contains(&key) {
                    return true;
                }
            }
            labels.contains(&item_label_key(wb, v, group, fmt))
        }
    }
}
/// Whether a source value's item passes a label filter. The item's label is what the report
/// shows (numbers in the field's format); text compares without case, with `*`, `?` and `~` for
/// the equal, begins, ends and contains tests, and in Excel's text order for the others. An item
/// that is a number compares as a number with a value that reads as one.
pub(super) fn label_passes(f: &gridcraft_model::PivotLabelFilter, wb: &Workbook, v: &Value, group: &CompiledGrouping<'_>, fmt: &str) -> bool {
    use gridcraft_model::PivotLabelOp as Op;
    let label = make_item(wb, v, group, fmt, false, 0).1.label;
    let num = match v.scalar() {
        Value::Number(n) if group.is_none() => Some(n),
        _ => None,
    };
    let operand_num = |o: &str| num.zip(o.trim().parse::<f64>().ok());
    let cmp = |o: &str| match operand_num(o) {
        Some((n, o)) => n.total_cmp(&o),
        None => gridcraft_core::compare_text(&label, o),
    };
    let lower = label.to_lowercase();
    let like = |pat: &str| crate::cmd::edit::wildcard(&lower, &pat.to_lowercase());
    let v1 = f.value.as_str();
    let between = || f.value2.as_deref().is_some_and(|v2| cmp(v1).is_ge() && cmp(v2).is_le());
    let equal = || operand_num(v1).is_some_and(|(n, o)| n == o) || like(v1);
    match f.op {
        Op::Equal => equal(),
        Op::NotEqual => !equal(),
        Op::BeginsWith => like(&format!("{v1}*")),
        Op::NotBeginsWith => !like(&format!("{v1}*")),
        Op::EndsWith => like(&format!("*{v1}")),
        Op::NotEndsWith => !like(&format!("*{v1}")),
        Op::Contains => like(&format!("*{v1}*")),
        Op::NotContains => !like(&format!("*{v1}*")),
        Op::GreaterThan => cmp(v1) == Ordering::Greater,
        Op::GreaterThanOrEqual => cmp(v1) != Ordering::Less,
        Op::LessThan => cmp(v1) == Ordering::Less,
        Op::LessThanOrEqual => cmp(v1) != Ordering::Greater,
        Op::Between => between(),
        Op::NotBetween => !between(),
    }
}

/// A slicer tile: one item of a PivotTable field.
#[derive(Clone, Debug, PartialEq)]
pub struct SlicerTile {
    /// The item as shown (numbers and dates in the source format).
    pub label: String,
    /// The label a [`PivotFilter`] selects the item by: the plain number text for numbers (as
    /// files store them), else the label.
    pub key: String,
    /// Exact typed item identity ([`pivot_item_key`]) for PivotTable tiles, or `key` for table tiles.
    pub identity: String,
    pub selected: bool,
    /// Some source row with this item passes the PivotTable's other filters.
    pub has_data: bool,
}

/// The items of `field` in `pt`'s source as slicer tiles: selection from the PivotTable's filter
/// on the field, in `sort` order (`None`: source order), and with `cross` the items without data
/// last or marked as Excel does. A date-grouped field's tiles are the groups of its base cache
/// field (`Jan`…, the finest level), which is what Excel's slicer lists. A filter on another
/// level of the field filters like another field's.
pub fn slicer_tiles(wb: &Workbook, pt: &PivotTable, sheet: usize, field: &str, sort: PivotSort, cross: SlicerCrossFilter) -> Vec<SlicerTile> {
    let Ok(src) = read_pivot_source(wb, pt, sheet) else { return vec![] };
    let axis_by_cap = pt.axis().find(|a| a.header().eq_ignore_ascii_case(field));
    let source_col = axis_by_cap.map(|a| a.source_col.as_str()).unwrap_or(field);
    let Some(col) = src.col(source_col) else { return vec![] };
    let fmt_of = |c: usize| src.formats.get(c).map(|fmt| fmt.display_code(wb.region)).unwrap_or("General");
    let target_raw = if let Some(af) = axis_by_cap
        && let Some(ng) = af.numeric_group.filter(PivotNumericGroup::is_valid)
    {
        FieldGrouping::Numeric(ng)
    } else if let Some(af) = axis_by_cap
        && !af.manual_groups.is_empty()
    {
        FieldGrouping::Manual(&af.manual_groups)
    } else if let Some(af) = axis_by_cap
        && af.date_group != PivotDateGroup::None
        && !af.source_col.eq_ignore_ascii_case(field)
    {
        FieldGrouping::Date(af.date_group)
    } else if let Some(ng) =
        pt.axis().filter(|a| a.source_col.eq_ignore_ascii_case(source_col)).find_map(|a| a.numeric_group.filter(PivotNumericGroup::is_valid)).or_else(
            || {
                pt.filters
                    .iter()
                    .filter(|f| f.source_col.eq_ignore_ascii_case(source_col))
                    .find_map(|f| f.numeric_group.filter(PivotNumericGroup::is_valid))
            },
        )
    {
        FieldGrouping::Numeric(ng)
    } else if let Some(mg) = pt
        .axis()
        .filter(|a| a.source_col.eq_ignore_ascii_case(source_col))
        .find(|a| !a.manual_groups.is_empty())
        .map(|a| a.manual_groups.as_slice())
        .or_else(|| {
            pt.filters
                .iter()
                .filter(|f| f.source_col.eq_ignore_ascii_case(source_col))
                .find(|f| !f.manual_groups.is_empty())
                .map(|f| f.manual_groups.as_slice())
        })
    {
        FieldGrouping::Manual(mg)
    } else {
        FieldGrouping::from_date(pt.field_group(source_col))
    };
    let target_group = CompiledGrouping::compile(target_raw);
    let own_level = |f: &PivotFilter| f.source_col.eq_ignore_ascii_case(source_col) && same_grouping(filter_grouping(pt, f), target_raw);
    let own = pt.filters.iter().find(|f| own_level(f)).and_then(FilterSelection::from_filter);
    let others: Vec<(usize, FilterSelection, CompiledGrouping<'_>)> = pt
        .filters
        .iter()
        .filter(|f| !own_level(f))
        .filter_map(|f| Some((src.col(&f.source_col)?, FilterSelection::from_filter(f)?, CompiledGrouping::from_filter(pt, f))))
        .collect();
    let dates = date_flags(wb, &src, col, &target_group);
    let mut fi = FieldItems::default();
    let mut data: Vec<bool> = Vec::new();
    for (i, r) in src.rows.iter().enumerate() {
        let k = fi.intern(wb, r.get(col).unwrap_or(&Value::Empty), &target_group, fmt_of(col), dates.get(i).copied().unwrap_or(false), i) as usize;
        if data.len() <= k {
            data.resize(k + 1, false);
        }
        if !data[k]
            && others.iter().all(|(c, sel, g)| {
                let v = r.get(*c).unwrap_or(&Value::Empty);
                selects(sel, wb, v, g, fmt_of(*c))
            })
        {
            data[k] = true;
        }
        if fi.items.len() > 100_000 {
            break;
        }
    }
    let mut items: Vec<(Item, bool)> = fi.items.into_iter().zip(data).collect();
    match sort {
        PivotSort::Asc => items.sort_by(|a, b| cmp_items(&a.0, &b.0)),
        PivotSort::Desc => items.sort_by(|a, b| cmp_items_desc(&a.0, &b.0)),
        PivotSort::None => {}
    }
    if cross == SlicerCrossFilter::ShowItemsWithDataAtTop {
        items.sort_by_key(|(_, d)| !*d);
    }
    items
        .into_iter()
        .map(|(it, has_data)| {
            let key = match &it.value {
                Value::Number(n) => gridcraft_core::number_to_text(*n),
                _ => it.label.clone(),
            };
            let selected = own.as_ref().is_none_or(|sel| sel.matches_item(&it));
            SlicerTile { label: it.label, key, identity: it.key, selected, has_data: has_data || cross == SlicerCrossFilter::None }
        })
        .collect()
}

/// [`Source::date_cells`] for an ungrouped or manually grouped field; date/numeric range grouping doesn't use them.
pub(super) fn date_flags(wb: &Workbook, src: &Source, col: usize, group: &CompiledGrouping<'_>) -> Vec<bool> {
    if matches!(group, CompiledGrouping::None | CompiledGrouping::Date(PivotDateGroup::None) | CompiledGrouping::Manual(_)) {
        src.date_cells(wb, col)
    } else {
        Vec::new()
    }
}
// ---------------------------------------------------------------- aggregation

#[derive(Clone, Debug, Default)]
pub(super) struct Acc {
    count: u64,
    nums: u64,
    sum: f64,
    prod: f64,
    min: f64,
    max: f64,
    mean: f64,
    m2: f64,
    err: Option<CellError>,
    /// The values seen so far, kept only for a Distinct Count accumulator.
    distinct: Option<HashSet<String>>,
}

/// What makes two values the same for a Distinct Count: text ignores case, like item labels do.
fn distinct_key(v: &Value) -> Option<String> {
    Some(match v {
        Value::Empty => return None,
        Value::Number(n) => format!("n{}", if *n == 0.0 { 0.0 } else { *n }.to_bits()),
        Value::Text(t) if t.is_empty() => return None,
        Value::Text(t) => format!("t{}", t.to_lowercase()),
        Value::Bool(b) => format!("b{b}"),
        Value::Error(e) => format!("e{}", e.as_str()),
        Value::Array(_) => return distinct_key(&v.scalar()),
    })
}

impl Acc {
    /// An accumulator for value field function `f`: a Distinct Count also remembers each value it saw.
    pub(super) fn for_func(f: PivotFunc) -> Self {
        Self { distinct: (f == PivotFunc::DistinctCount).then(HashSet::new), ..Self::default() }
    }

    pub(super) fn add(&mut self, v: &Value) {
        if let Some(seen) = &mut self.distinct
            && let Some(key) = distinct_key(v)
        {
            seen.insert(key);
        }
        match v {
            Value::Empty => {}
            Value::Number(n) => {
                let n = *n;
                self.count += 1;
                self.nums += 1;
                self.sum += n;
                if self.nums == 1 {
                    self.prod = n;
                    self.min = n;
                    self.max = n;
                } else {
                    self.prod *= n;
                    self.min = self.min.min(n);
                    self.max = self.max.max(n);
                }
                let d = n - self.mean;
                self.mean += d / self.nums as f64;
                self.m2 += d * (n - self.mean);
            }
            Value::Error(e) => {
                self.count += 1;
                if self.err.is_none() {
                    self.err = Some(*e);
                }
            }
            _ => self.count += 1,
        }
    }
    pub(super) fn result(&self, f: PivotFunc) -> Value {
        let n = self.nums as f64;
        match f {
            PivotFunc::Count => return if self.count == 0 { Value::Empty } else { Value::number(self.count as f64) },
            PivotFunc::CountNumbers => return if self.nums == 0 { Value::Empty } else { Value::number(n) },
            PivotFunc::DistinctCount => {
                let count = self.distinct.as_ref().map_or(0, HashSet::len);
                return if count == 0 { Value::Empty } else { Value::number(count as f64) };
            }
            _ => {}
        }
        if let Some(e) = self.err {
            return Value::Error(e);
        }
        let div0 = Value::Error(CellError::Div0);
        match f {
            PivotFunc::Sum => {
                if self.nums == 0 {
                    Value::Empty
                } else {
                    Value::number(self.sum)
                }
            }
            PivotFunc::Average => {
                if self.nums == 0 {
                    div0
                } else {
                    Value::number(self.sum / n)
                }
            }
            PivotFunc::Max => {
                if self.nums == 0 {
                    Value::Empty
                } else {
                    Value::number(self.max)
                }
            }
            PivotFunc::Min => {
                if self.nums == 0 {
                    Value::Empty
                } else {
                    Value::number(self.min)
                }
            }
            PivotFunc::Product => {
                if self.nums == 0 {
                    Value::Empty
                } else {
                    Value::number(self.prod)
                }
            }
            PivotFunc::StdDev | PivotFunc::Var => {
                if self.nums < 2 {
                    div0
                } else {
                    let var = (self.m2 / (n - 1.0)).max(0.0);
                    Value::number(if f == PivotFunc::Var { var } else { var.sqrt() })
                }
            }
            PivotFunc::StdDevP | PivotFunc::VarP => {
                if self.nums < 1 {
                    div0
                } else {
                    let var = (self.m2 / n).max(0.0);
                    Value::number(if f == PivotFunc::VarP { var } else { var.sqrt() })
                }
            }
            PivotFunc::Count | PivotFunc::CountNumbers | PivotFunc::DistinctCount => Value::Empty,
        }
    }
}

/// Excel's caption verb for a function ("Sum of Sales"). Count Numbers is captioned "Count of
/// Sales", as Excel names it and as the XLSX reader names a value field saved without a name.
pub fn func_caption(f: PivotFunc) -> &'static str {
    match f {
        PivotFunc::Sum => "Sum",
        PivotFunc::Count => "Count",
        PivotFunc::Average => "Average",
        PivotFunc::Max => "Max",
        PivotFunc::Min => "Min",
        PivotFunc::Product => "Product",
        PivotFunc::CountNumbers => "Count",
        PivotFunc::DistinctCount => "Distinct Count",
        PivotFunc::StdDev => "StdDev",
        PivotFunc::StdDevP => "StdDevp",
        PivotFunc::Var => "Var",
        PivotFunc::VarP => "Varp",
    }
}

// ---------------------------------------------------------------- trees

#[derive(Clone, Debug)]
pub(super) struct Node {
    pub(super) item: u32,
    pub(super) children: Vec<Node>,
}

/// Sorting of an axis by value fields: per axis field, the value field it sorts by and the path
/// on the other axis whose values it uses (empty = the total); and the value of an axis path at
/// an other-axis path.
pub(super) type ValueLookup<'a> = &'a dyn Fn(&[u32], &[u32], usize) -> Option<f64>;

/// Where the report as last laid out on the sheet shows the item at a path among its siblings.
pub(super) type ShownRank<'a> = &'a dyn Fn(&[u32]) -> Option<u32>;

pub(super) struct ByValue<'a> {
    pub(super) fields: Vec<Option<(usize, Vec<u32>)>>,
    pub(super) value: ValueLookup<'a>,
    /// Items with the same value keep the order the report on the sheet shows them in, as in
    /// Excel, whose order for ties can't be told from the file otherwise.
    pub(super) shown: Option<ShownRank<'a>>,
}

pub(super) fn build_tree(paths: &[&[u32]], depth: usize, fields: &[&PivotField], items: &[FieldItems], by_value: &ByValue) -> Vec<Node> {
    let (Some(field), Some(fi)) = (fields.get(depth), items.get(depth)) else { return vec![] };
    let mut order: Vec<u32> = Vec::new();
    let mut groups: HashMap<u32, Vec<&[u32]>> = HashMap::new();
    for p in paths {
        if let Some(&it) = p.get(depth) {
            let g = groups.entry(it).or_default();
            if g.is_empty() {
                order.push(it);
            }
            g.push(p);
        }
    }
    let vi = by_value.fields.get(depth).and_then(Option::as_ref).filter(|_| field.sort != PivotSort::None);
    let mut nodes: Vec<(Option<f64>, Option<u32>, Node)> = order
        .into_iter()
        .map(|it| {
            let ps = groups.remove(&it).unwrap_or_default();
            let path = ps.first().and_then(|p| p.get(..=depth));
            let key = vi.and_then(|(vi, other)| path.and_then(|p| (by_value.value)(p, other, *vi)));
            let shown = by_value.shown.filter(|_| vi.is_some()).and_then(|f| path.and_then(f));
            (key, shown, Node { item: it, children: build_tree(&ps, depth + 1, fields, items, by_value) })
        })
        .collect();
    let by_label = |a: &Node, b: &Node| match (fi.get(a.item), fi.get(b.item)) {
        (Some(x), Some(y)) => match field.sort {
            PivotSort::Asc => cmp_items(x, y),
            PivotSort::Desc => cmp_items_desc(x, y),
            PivotSort::None => x.rank.unwrap_or(usize::MAX).cmp(&y.rank.unwrap_or(usize::MAX)).then_with(|| {
                // Date and numeric range groups are in logical order, like the groups Excel's cache lists.
                if field.date_group == PivotDateGroup::None && !field.numeric_group.is_some_and(|ng| ng.is_valid()) {
                    x.first.cmp(&y.first)
                } else {
                    cmp_items(x, y)
                }
            }),
        },
        _ => Ordering::Equal,
    };
    // By value: numbers in the sort direction, then items without a number; ties as the sheet
    // shows them, items it doesn't show after those, then by label.
    let by_key = |a: &Option<f64>, b: &Option<f64>| match (a, b) {
        (Some(x), Some(y)) if field.sort == PivotSort::Desc => y.total_cmp(x),
        (Some(x), Some(y)) => x.total_cmp(y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    let by_shown = |a: &Option<u32>, b: &Option<u32>| match (a, b) {
        (Some(x), Some(y)) => x.cmp(y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    nodes.sort_by(|(ka, ra, a), (kb, rb, b)| by_key(ka, kb).then_with(|| by_shown(ra, rb)).then_with(|| by_label(a, b)));
    nodes.into_iter().map(|(_, _, n)| n).collect()
}

pub(super) fn is_collapsed(field: &PivotField, label: &str) -> bool {
    let mut key = None;
    field.collapsed_items.iter().any(|c| {
        c.eq_ignore_ascii_case(label) || (!(c.is_ascii() && label.is_ascii()) && c.to_lowercase() == *key.get_or_insert_with(|| label.to_lowercase()))
    })
}

pub(super) fn collect_siblings(nodes: &[Node], prefix: &mut Vec<u32>, out: &mut HashMap<Vec<u32>, Vec<u32>>) {
    out.insert(prefix.clone(), nodes.iter().map(|n| n.item).collect());
    for n in nodes {
        prefix.push(n.item);
        collect_siblings(&n.children, prefix, out);
        prefix.pop();
    }
}
