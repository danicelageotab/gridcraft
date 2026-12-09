use gridcraft_core::{Value, number_to_text};

use super::{CellRef, RangeRef};
use crate::sheet::SheetUid;
use crate::style::NumFmt;
use crate::workbook::DefinitionUid;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- pivot tables

/// How a PivotTable lays out its row fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotLayout {
    /// All row fields in one column, inner items indented ("Row Labels" header).
    #[default]
    Compact,
    /// One column per row field; each item on its own row.
    Outline,
    /// One column per row field; inner items start on their parent's row, totals below.
    Tabular,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotSort {
    #[default]
    Asc,
    Desc,
    /// Source order (first appearance).
    None,
}

/// Grouping of a date field (values are date serials).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PivotDateGroup {
    #[default]
    None,
    Years,
    Quarters,
    Months,
    Days,
}

impl PivotDateGroup {
    /// All date-grouping options in Grouping dialog order.
    pub const ALL: &'static [Self] = &[Self::Days, Self::Months, Self::Quarters, Self::Years, Self::None];

    /// Finest first: days, months, quarters, years, then ungrouped.
    pub fn coarseness(self) -> u8 {
        match self {
            PivotDateGroup::Days => 0,
            PivotDateGroup::Months => 1,
            PivotDateGroup::Quarters => 2,
            PivotDateGroup::Years => 3,
            PivotDateGroup::None => 4,
        }
    }

    pub fn is_none(&self) -> bool {
        *self == PivotDateGroup::None
    }
}

/// Which bucket a numeric value falls into under a [`PivotNumericGroup`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PivotNumericBucket {
    Below,
    Bucket(u64),
    Above,
}

/// Maximum number of numeric buckets generated for one field.
pub const MAX_PIVOT_NUMERIC_BUCKETS: u64 = 100_000;

/// Numeric range bucketing for a PivotTable axis field (Starting at / Ending at / By).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PivotNumericGroup {
    pub start: f64,
    pub end: f64,
    pub step: f64,
}

impl PivotNumericGroup {
    /// Whether the range bounds and step are finite and ordered (before bucket-count cap).
    fn has_valid_bounds(&self) -> bool {
        self.start.is_finite()
            && self.end.is_finite()
            && self.step.is_finite()
            && self.step > 0.0
            && self.start <= self.end
            && (self.end - self.start).is_finite()
    }

    /// Whether the range bounds, step, bucket count, and bucket endpoints are finite and usable.
    pub fn is_valid(&self) -> bool {
        self.bucket_count().is_some()
    }

    /// Which bucket `n` falls into (`Below` `< start`, `Above` `> end`, else `[start + k*step, start + (k+1)*step)`).
    /// Returns `None` for non-finite inputs, invalid group bounds, or bucket indices exceeding [`MAX_PIVOT_NUMERIC_BUCKETS`].
    pub fn bucket_of(&self, n: f64) -> Option<PivotNumericBucket> {
        if !n.is_finite() || !self.has_valid_bounds() {
            return None;
        }
        if n < self.start {
            return Some(PivotNumericBucket::Below);
        }
        if n > self.end {
            return Some(PivotNumericBucket::Above);
        }
        let q = (n - self.start) / self.step;
        if !q.is_finite() {
            return None;
        }
        let mut k = q.floor().max(0.0);
        // Compensate for IEEE-754 decimal division drift (e.g. `0.3 / 0.1 == 2.9999999999999996`).
        const BOUNDARY_EPS: f64 = 16.0 * f64::EPSILON;
        let next = k + 1.0;
        if (next - q) <= BOUNDARY_EPS * next.max(1.0) || self.start + next * self.step <= n {
            k = next;
        } else if k > 0.0 && self.start + k * self.step > n && (q - k) > BOUNDARY_EPS * k.max(1.0) {
            k -= 1.0;
        }
        if !k.is_finite() || k < 0.0 || k >= MAX_PIVOT_NUMERIC_BUCKETS as f64 {
            return None;
        }
        Some(PivotNumericBucket::Bucket(k as u64))
    }

    /// Number of in-range buckets covering `[start, end]`, or `None` if invalid, overflowing, or over [`MAX_PIVOT_NUMERIC_BUCKETS`].
    pub fn bucket_count(&self) -> Option<u64> {
        if !self.has_valid_bounds() {
            return None;
        }
        let Some(PivotNumericBucket::Bucket(last)) = self.bucket_of(self.end) else { return None };
        if last >= MAX_PIVOT_NUMERIC_BUCKETS {
            return None;
        }
        // Reject ranges whose bucket endpoints would overflow f64 and render as `#NUM!`.
        let lo = self.start + (last as f64) * self.step;
        let hi = self.start + ((last + 1) as f64) * self.step;
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        Some(last + 1)
    }

    /// Label for values below `start` (e.g. `"<0"`).
    pub fn below_label(&self) -> String {
        format!("<{}", number_to_text(self.start))
    }

    /// Label for values above `end` (e.g. `">100"`).
    pub fn above_label(&self) -> String {
        format!(">{}", number_to_text(self.end))
    }

    /// Label for in-range bucket `k` (e.g. `"0-9"` for whole start/step > 1, else `"0-0.5"`).
    pub fn bucket_label(&self, k: u64) -> String {
        let lo_raw = self.start + (k as f64) * self.step;
        let lo = if lo_raw.is_finite() { lo_raw } else { self.start };
        let hi_raw = self.start + ((k + 1) as f64) * self.step;
        let hi_excl = if hi_raw.is_finite() { hi_raw } else { self.end };
        let hi = if self.start.fract() == 0.0 && self.step.fract() == 0.0 && self.step > 1.0 {
            let adj = hi_excl - 1.0;
            if adj.is_finite() { adj } else { hi_excl }
        } else {
            hi_excl
        };
        format!("{}-{}", number_to_text(lo), number_to_text(hi))
    }

    /// Display label for any [`PivotNumericBucket`].
    pub fn label_of(&self, bucket: PivotNumericBucket) -> String {
        match bucket {
            PivotNumericBucket::Below => self.below_label(),
            PivotNumericBucket::Bucket(k) => self.bucket_label(k),
            PivotNumericBucket::Above => self.above_label(),
        }
    }

    /// All OOXML `<groupItems>` labels in order: below-range sentinel, buckets `0..count`, above-range sentinel.
    /// Returns empty if invalid or if the bucket count exceeds `max_buckets`.
    pub fn all_labels_capped(&self, max_buckets: u64) -> Vec<String> {
        let Some(count) = self.bucket_count().filter(|&c| c <= max_buckets) else { return Vec::new() };
        let mut out = Vec::with_capacity((count as usize).saturating_add(2));
        out.push(self.below_label());
        for k in 0..count {
            out.push(self.bucket_label(k));
        }
        out.push(self.above_label());
        out
    }

    /// All OOXML `<groupItems>` labels in order: below-range sentinel, buckets `0..count`, above-range sentinel.
    pub fn all_labels(&self) -> Vec<String> {
        self.all_labels_capped(MAX_PIVOT_NUMERIC_BUCKETS)
    }
}

/// One named group of items in a manual item grouping (Group Selection).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotManualGroup {
    /// Group label shown in the report (e.g. "Group1", "Coastal").
    pub name: String,
    /// Member item labels (matched case-insensitively against source labels or raw numbers).
    pub items: Vec<String>,
}

/// Canonical typed identity key for a PivotTable item.
///
/// Prefixed with `\0` so typed keys never collide with plain cell labels (such as `"b"` or
/// `"t100"`) when commands accept either a typed identity or a legacy display label.
pub fn pivot_item_key(date_system: gridcraft_core::DateSystem, v: &Value, group: PivotDateGroup) -> String {
    match v {
        Value::Empty => "\0b".into(),
        Value::Number(n) => {
            let n = if *n == 0.0 { 0.0 } else { *n };
            if group != PivotDateGroup::None
                && let Some(dt) = gridcraft_core::date::datetime_from_serial(date_system, n)
                && dt.day > 0
            {
                let key = match group {
                    PivotDateGroup::Years => dt.year as f64,
                    PivotDateGroup::Quarters => ((dt.month.saturating_sub(1)) / 3 + 1) as f64,
                    PivotDateGroup::Months => dt.month as f64,
                    _ => (dt.month * 100 + dt.day) as f64,
                };
                return format!("\0g:{key}");
            }
            format!("\0n:{}", n.to_bits())
        }
        Value::Text(t) => format!("\0t:{}", t.to_lowercase()),
        Value::Bool(b) => {
            if *b {
                "\0l:TRUE".into()
            } else {
                "\0l:FALSE".into()
            }
        }
        Value::Error(e) => format!("\0e:{}", e.as_str()),
        Value::Array(_) => pivot_item_key(date_system, &v.scalar(), group),
    }
}

/// Canonical typed identity key for a date-group caption (such as `"2026"`, `"Qtr1"`, `"Jan"`,
/// `"15-Jan"`), matching the `"\0g:..."` keys produced by [`pivot_item_key`].
pub fn pivot_date_group_key(group: PivotDateGroup, label: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let l = label.trim().to_ascii_lowercase();
    let key = match group {
        PivotDateGroup::Years => l.parse::<i32>().ok()? as f64,
        PivotDateGroup::Quarters => {
            let q_str = l.strip_prefix("qtr")?;
            if q_str.is_empty() || !q_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let q: u32 = q_str.parse().ok()?;
            if !(1..=4).contains(&q) {
                return None;
            }
            q as f64
        }
        PivotDateGroup::Months => (MONTHS.iter().position(|&m| m == l)? + 1) as f64,
        PivotDateGroup::Days => {
            let (day, mon) = l.split_once('-')?;
            if day.is_empty() || !day.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let d: u32 = day.parse().ok()?;
            if !(1..=31).contains(&d) {
                return None;
            }
            let m = (MONTHS.iter().position(|&x| x == mon)? + 1) as u32;
            (m * 100 + d) as f64
        }
        PivotDateGroup::None => return None,
    };
    Some(format!("\0g:{key}"))
}

/// An item of a field on the other axis that a sort by value takes its values from (e.g. the
/// "Apples" column). The field is named by source column and date grouping, so two levels
/// grouped from one date column (Years and Quarters) stay apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotScopeItem {
    pub source_col: String,
    pub date_group: PivotDateGroup,
    /// The item's label.
    pub item: String,
    /// Exact typed item identity ([`pivot_item_key`]) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_key: Option<String>,
}

impl PivotScopeItem {
    /// Whether this names an item of `f`.
    pub fn is_of(&self, f: &PivotField) -> bool {
        self.date_group == f.date_group && self.source_col.eq_ignore_ascii_case(&f.source_col)
    }
}

/// A field placed in the Rows or Columns area.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotField {
    /// Source column header name.
    pub source_col: String,
    pub sort: PivotSort,
    pub date_group: PivotDateGroup,
    /// Item labels whose detail is hidden (collapsed).
    pub collapsed_items: Vec<String>,
    /// Custom name shown in the field's header (Field Settings > Custom Name); `None` = the
    /// source column name.
    pub caption: Option<String>,
    /// Sort the items by this value field (its caption) instead of by their labels, in the
    /// `sort` direction (Sort > More Sort Options > by value). Ignored when `sort` is `None`.
    pub sort_by: Option<String>,
    /// Where `sort_by` takes its values: an item of each field on the other axis, outer field
    /// first, up to the first field it doesn't name (e.g. sort the rows by the "Apples" column).
    /// Empty, or naming an item that isn't there, = the grand total.
    pub sort_scope: Vec<PivotScopeItem>,
    /// Manual item order (item labels), used when `sort` is `None`; unlisted items follow in
    /// source order (date groups in date order).
    pub item_order: Vec<String>,
    /// Exact typed item identities for `item_order` when disambiguation is needed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_order_keys: Vec<String>,
    /// Renamed items: (item label, caption shown instead).
    pub item_captions: Vec<(String, String)>,
    /// Exact typed item identities for `item_captions`: (typed key, caption shown instead).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_caption_keys: Vec<(String, String)>,
    pub subtotal: Option<bool>,
    /// Report layout of this field (`compact`/`outline` on `<pivotField>`); `None` = the table's `layout`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<PivotLayout>,
    /// Subtotals at the top of each group for this field (`subtotalTop`); `None` = the table's `subtotals_top`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtotal_top: Option<bool>,
    /// Repeat the item labels on every row (Outline/Tabular, Repeat Item Labels).
    pub repeat_labels: bool,
    /// Insert a blank separator row after each item of this row field (OOXML `insertBlankRow`).
    pub insert_blank_row: bool,
    /// Number format of the item labels (Field Settings > Number Format); `None` = the source
    /// column's format.
    pub number_format: Option<NumFmt>,
    /// Numeric range bucketing (start/end/step); mutually exclusive with `date_group` and `manual_groups`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric_group: Option<PivotNumericGroup>,
    /// Manual item groups; source items not listed in any group stay as themselves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_groups: Vec<PivotManualGroup>,
}

impl PivotField {
    /// The header text: the custom name, else the source column name.
    pub fn header(&self) -> &str {
        self.caption.as_deref().unwrap_or(&self.source_col)
    }
    /// Whether this field has any grouping applied (date, numeric range, or manual).
    pub fn is_grouped(&self) -> bool {
        self.date_group != PivotDateGroup::None || self.numeric_group.is_some() || !self.manual_groups.is_empty()
    }
}

/// Summarize-values-by function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotFunc {
    #[default]
    Sum,
    Count,
    Average,
    Max,
    Min,
    Product,
    CountNumbers,
    /// Number of different non-empty values (Excel's Distinct Count, a Data Model summary).
    /// A workbook file has no field for it: it is saved as Count.
    DistinctCount,
    StdDev,
    StdDevP,
    Var,
    VarP,
}

impl PivotFunc {
    /// All summarize-values-by functions in Excel order.
    pub const ALL: &'static [Self] = &[
        Self::Sum,
        Self::Count,
        Self::Average,
        Self::Max,
        Self::Min,
        Self::Product,
        Self::CountNumbers,
        Self::StdDev,
        Self::StdDevP,
        Self::Var,
        Self::VarP,
        Self::DistinctCount,
    ];
}

/// Show-values-as transform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotShowAs {
    #[default]
    Normal,
    PercentOfGrandTotal,
    PercentOfColumnTotal,
    PercentOfRowTotal,
    /// % of parent row total (`x14: percentOfParentRow`).
    PercentOfParentRowTotal,
    /// % of parent column total (`x14: percentOfParentCol`).
    PercentOfParentColumnTotal,
    /// % of parent total with respect to `base_field` (`x14: percentOfParent`).
    PercentOfParentTotal,
    /// Difference from `base_item` in `base_field` (`difference`).
    DifferenceFrom,
    /// % difference from `base_item` in `base_field` (`percentDiff`).
    PercentDifferenceFrom,
    /// % of `base_item` in `base_field` (`percent`).
    PercentOf,
    /// Running total in `base_field` (default: first row field).
    RunningTotal,
    /// % running total in `base_field` (`x14: percentOfRunningTotal`).
    PercentRunningTotal,
    /// Rank smallest to largest in `base_field` (`x14: rankAscending`).
    RankSmallestToLargest,
    /// Rank largest to smallest in `base_field` (`x14: rankDescending`).
    Rank,
    /// Index: `(cell * grand_total) / (row_total * col_total)`.
    Index,
}

impl PivotShowAs {
    /// Whether this mode takes a configurable base field.
    pub fn uses_base_field(self) -> bool {
        matches!(
            self,
            Self::PercentOfParentTotal
                | Self::DifferenceFrom
                | Self::PercentDifferenceFrom
                | Self::PercentOf
                | Self::RunningTotal
                | Self::PercentRunningTotal
                | Self::RankSmallestToLargest
                | Self::Rank
        )
    }

    /// Whether this mode takes a configurable base item in addition to a base field.
    pub fn uses_base_item(self) -> bool {
        matches!(self, Self::DifferenceFrom | Self::PercentDifferenceFrom | Self::PercentOf)
    }

    /// Whether this mode formats as a percentage (`0.00%`) by default.
    pub fn is_percent(self) -> bool {
        matches!(
            self,
            Self::PercentOfGrandTotal
                | Self::PercentOfColumnTotal
                | Self::PercentOfRowTotal
                | Self::PercentOfParentRowTotal
                | Self::PercentOfParentColumnTotal
                | Self::PercentOfParentTotal
                | Self::PercentDifferenceFrom
                | Self::PercentOf
                | Self::PercentRunningTotal
        )
    }
}

impl PivotShowAs {
    /// All Show Values As calculations in Excel order.
    pub const ALL: &'static [Self] = &[
        Self::Normal,
        Self::PercentOfGrandTotal,
        Self::PercentOfColumnTotal,
        Self::PercentOfRowTotal,
        Self::PercentOfParentRowTotal,
        Self::PercentOfParentColumnTotal,
        Self::PercentOfParentTotal,
        Self::DifferenceFrom,
        Self::PercentDifferenceFrom,
        Self::PercentOf,
        Self::RunningTotal,
        Self::PercentRunningTotal,
        Self::RankSmallestToLargest,
        Self::Rank,
        Self::Index,
    ];
}

/// Reference field of a Show-Values-As calculation (`<dataField baseField>`).
/// Keeps source column and date grouping together so multi-level date fields stay distinct.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotBaseField {
    pub source_col: String,
    #[serde(skip_serializing_if = "PivotDateGroup::is_none")]
    pub date_group: PivotDateGroup,
}

/// Reference item of a Show-Values-As calculation (`<dataField baseItem>`).
/// ECMA-376 §18.10.1.22: sentinel `1048828` is `(previous)`, `1048829` is `(next)`,
/// and any other index names an item of the base field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotBaseItem {
    /// Previous item in display order (`baseItem="1048828"`).
    Previous,
    /// Next item in display order (`baseItem="1048829"`).
    Next,
    /// A specific item label (or unformatted number text).
    Item(String),
}

/// A field in the Values area.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotValue {
    pub source_col: String,
    pub func: PivotFunc,
    /// Caption, e.g. "Sum of Sales".
    pub name: String,
    pub show_as: PivotShowAs,
    /// Explicit base field for Show-Values-As calculations (`<dataField baseField>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_field: Option<PivotBaseField>,
    /// Explicit base item for Show-Values-As calculations (`<dataField baseItem>`).
    /// `None` emits `1048832` when an explicit `base_field` is set on modes using a base item or non-base-field modes, else `0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_item: Option<PivotBaseItem>,
    pub number_format: Option<NumFmt>,
}

/// A report filter (or, for a field also in Rows/Columns, its hidden-items filter).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotFilter {
    pub source_col: String,
    /// Item labels shown; `None` = all.
    pub selected: Option<Vec<String>>,
    /// Exact typed item identities ([`pivot_item_key`]) when set, disambiguating items whose
    /// display labels collide (number `100` vs text `"100"`, blank vs `"(blank)"`, `1.2` vs `1.4`
    /// formatted as `"0"`). When `None`, `selected` is matched by label for backward compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_keys: Option<Vec<String>>,
    /// For a field outside Rows and Columns: it filters the PivotTable without being a report
    /// filter (no filter cell above the table). Set by a slicer on a field the PivotTable doesn't
    /// show, and read from files as hidden items of such a field.
    pub hidden: bool,
    /// The date grouping `selected` is in, when it isn't the first Rows/Columns field's on the
    /// column (`None`): a field in no area keeps its cache field's grouping here (ECMA-376 puts
    /// `fieldGroup` on the cache field), and on a field grouped at several levels it names the
    /// level filtered. See [`PivotTable::filter_group`].
    pub date_group: PivotDateGroup,
    /// Numeric range grouping of this filter's items (when filtering a numeric-grouped field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric_group: Option<PivotNumericGroup>,
    /// Manual item groups of this filter's items (when filtering a manually grouped field).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_groups: Vec<PivotManualGroup>,
    /// Target axis field header when multiple axis fields share `source_col` with different groupings
    /// (e.g. `keepDetail` manual parent `"Region2"` vs ungrouped detail `"Region"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_caption: Option<String>,
    /// Whether OOXML `multipleItemSelectionAllowed="1"` ("Select Multiple Items") is active on an
    /// unfiltered page field (`selected` is `None`). In this mode Excel displays the field's sole
    /// distinct item instead of `"(All)"` when the source has only one item.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple_item_selection: bool,
}

/// How a label filter compares an item's label with its value(s) (Label Filters).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotLabelOp {
    #[default]
    Equal,
    NotEqual,
    BeginsWith,
    NotBeginsWith,
    EndsWith,
    NotEndsWith,
    Contains,
    NotContains,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
    /// `value` to `value2`, both included.
    Between,
    NotBetween,
}

/// A label filter on a Rows or Columns field: on refresh, only the items whose label passes it
/// are shown, and the records of the others count in no total. Text compares without case, with
/// `*`, `?` and `~` as in criteria; an item and a value that are both numbers compare as numbers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotLabelFilter {
    /// The field's source column.
    pub source_col: String,
    pub op: PivotLabelOp,
    pub value: String,
    /// The second bound of `Between` and `NotBetween`.
    pub value2: Option<String>,
    /// The file's filter id, evaluation order, name and description, written back as they were.
    pub id: Option<u32>,
    pub eval_order: Option<i32>,
    pub name: Option<String>,
    pub description: Option<String>,
}

/// How a value filter tests an item's value (Value Filters and Top 10).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotValueOp {
    #[default]
    Equal,
    NotEqual,
    GreaterThan,
    GreaterThanOrEqual,
    LessThan,
    LessThanOrEqual,
    /// `value` to `value2`, both included.
    Between,
    NotBetween,
    /// Top 10 by items: the `value` largest (smallest when `bottom`) items, ties at the cut kept.
    Count,
    /// Top 10 by percent: the fewest largest (smallest) items whose values add up to `value` % of
    /// their group's total.
    Percent,
    /// Top 10 by sum: the fewest largest (smallest) items whose values add up to `value`.
    Sum,
}

/// A value filter on a Rows or Columns field: on refresh, each item of the field is tested on
/// its total of one value field, within its parent item (across the whole other axis); the
/// records of the items that fail count in no total. An item whose value isn't a number fails.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotValueFilter {
    /// The field's source column.
    pub source_col: String,
    /// The name of the value field whose totals are tested.
    pub value_field: String,
    pub op: PivotValueOp,
    pub value: f64,
    /// The second bound of `Between` and `NotBetween`.
    pub value2: Option<f64>,
    /// Top 10: the smallest items instead of the largest.
    pub bottom: bool,
    /// The file's filter id, evaluation order, name and description, written back as they were.
    pub id: Option<u32>,
    pub eval_order: Option<i32>,
    pub name: Option<String>,
    pub description: Option<String>,
}

/// A PivotTable: its definition plus where its output was last written. The output itself is
/// static cell values and styles on the sheet, rewritten on every refresh.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotTable {
    pub id: u32,
    pub name: String,
    /// Source: range formula text (`Sheet1!$A$1:$E$200`), a table name or a defined name.
    pub source: String,
    /// Top-left of the output body on the pivot's sheet.
    pub anchor: CellRef,
    pub rows: Vec<PivotField>,
    pub columns: Vec<PivotField>,
    pub values: Vec<PivotValue>,
    pub filters: Vec<PivotFilter>,
    pub layout: PivotLayout,
    /// Label filters on Rows and Columns fields.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub label_filters: Vec<PivotLabelFilter>,
    /// Value and Top 10 filters on Rows and Columns fields, applied after the label filters.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub value_filters: Vec<PivotValueFilter>,
    /// A refresh resizes the report's columns to fit its labels (Autofit column widths on update).
    pub autofit_on_update: bool,
    /// Keep explicit cell formatting applied to PivotTable cells across refreshes.
    pub preserve_formatting: bool,
    /// PivotTable Options › Data › Enable show details: Show Details lists a value cell's
    /// source records only while this is on.
    pub enable_show_details: bool,
    /// Grand total for each row (the "Grand Total" column), like Excel's "On for Rows".
    pub grand_totals_rows: bool,
    /// Grand total for each column (the "Grand Total" row), like Excel's "On for Columns".
    pub grand_totals_cols: bool,
    pub subtotals: bool,
    /// Subtotals at the top of each group (Compact/Outline); otherwise below it.
    pub subtotals_top: bool,
    pub style: String,
    /// Style display flags from `<pivotTableStyleInfo>` (ECMA-376 §18.10.1.74).
    #[serde(default)]
    pub style_options: PivotStyleOptions,
    /// Workbook-defined custom `<tableStyle>` elements from `xl/styles.xml`, when `style` names
    /// a custom PivotTable style rather than a built-in `PivotStyleLight/Medium/Dark` name.
    #[serde(default, skip_serializing_if = "PivotCustomStyle::is_none")]
    pub custom_style: PivotCustomStyle,
    /// Imported or refreshed grid layout metadata for non-destructive dynamic style resolution.
    #[serde(default, skip_serializing_if = "PivotStyleGrid::is_none")]
    pub style_grid: PivotStyleGrid,
    /// Rendered expand/collapse `+/-` toggle positions from the last refresh.
    #[serde(default, skip_serializing_if = "PivotToggles::is_none")]
    pub toggles: PivotToggles,
    pub show_headers: bool,
    /// Area written by the last refresh.
    pub last_range: Option<RangeRef>,
    /// Header of the row labels in Compact layout; `None` = "Row Labels".
    pub row_header_caption: Option<String>,
    /// Header of the column labels in Compact layout, or Outline/Tabular with multiple column fields; `None` = "Column Labels".
    pub col_header_caption: Option<String>,
    /// Caption of the Values field; `None` = "Values".
    pub data_caption: Option<String>,
    /// Caption of the grand totals; `None` = "Grand Total".
    pub grand_total_caption: Option<String>,
    /// Shown in value cells that summarize no records (For empty cells show); `None` = blank.
    pub empty_caption: Option<String>,
    /// Shown in value cells that evaluate to an error (For error values show); `None` = show the error.
    pub error_caption: Option<String>,
    /// Show the Values row: a header row with `data_caption` above the value captions
    /// (Outline/Tabular, several values and no column field). Excel's default is on.
    pub show_values_row: bool,
    /// Classic PivotTable layout (fields dragged in the grid): with one value field and no
    /// column field, the value caption sits above the row headers and the column reads "Total".
    pub classic_layout: bool,
    /// Calculated fields, usable in the Values area by name.
    pub calculated_fields: Vec<PivotCalcField>,
    /// Calculated items, evaluated as virtual items of their Rows or Columns field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calculated_items: Vec<PivotCalcItem>,
    /// Where GETPIVOTDATA finds the report's value cells, as of the last refresh. Shared between
    /// workbook clones (so editing the pivot's sheet doesn't copy it), set on refresh and saved
    /// with the report, so a reopened unrefreshed pivot still reads the report it stored. Only a
    /// pivot loaded without one (XLSX) builds it on first use, checked against the stored report.
    pub data_index: PivotLookup,
    /// The Σ Values pseudo-field (it exists with two or more value fields) sits in Rows rather
    /// than Columns (Excel's "values on rows").
    pub values_on_rows: bool,
    /// Position of Σ Values among its axis's fields (Rows when `values_on_rows`, else Columns;
    /// `None` = after the last field).
    pub values_position: Option<usize>,
    /// Imported pivot-cache group id, so PivotTables that intentionally used separate caches for
    /// the same source keep separate caches on save.
    #[serde(default, skip_serializing_if = "PivotCacheId::is_none")]
    pub cache_id: PivotCacheId,
    /// What the source stood for when the file was read: the exact defined name or table it
    /// resolved to ([`crate::Workbook::pivot_source`]). Not in JSON or the file.
    #[serde(skip)]
    pub binding: SourceBinding,
    /// XLSX import provenance, independent of subsequent source edits.
    #[serde(skip)]
    pub had_x14_cache_id: X14CacheId,
    /// How the file the PivotTable was read from left it: whether it asks for a refresh on open
    /// and whether GridCraft could model all of it.
    #[serde(skip)]
    pub import: PivotImport,
    /// A source that is not a worksheet list (consolidation ranges or scenarios), with the cache
    /// the report was last computed from. `source` is empty for such a PivotTable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<PivotCachedSource>,
}

/// Most cells in a native PivotTable records snapshot, on read, refresh and write.
pub const MAX_PIVOT_CACHE_RECORD_CELLS: u64 = 2_000_000;

/// A PivotTable source other than a worksheet list, with its pivot cache: the fields and the
/// records the report was last computed from (ECMA-376 Part 1 §18.10.1.67 `cacheSource`,
/// §18.10.1.68 `pivotCacheRecords`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PivotCachedSource {
    pub kind: PivotCacheKind,
    /// Cache definition options (§18.10.1.67), excluding producer and version stamps.
    #[serde(default)]
    pub options: PivotCacheOptions,
    /// The cache fields, in cache order (records hold one value per field).
    pub fields: Vec<PivotCacheField>,
    /// The records (one value per field), shared between workbook clones; `None` when the file
    /// didn't save them (`saveData="0"`), so the report can't be recomputed.
    pub records: Option<std::sync::Arc<Vec<Vec<Value>>>>,
    /// Original date-time values, keyed by record then field. Unlike worksheet serial numbers,
    /// these are a distinct cache type (§18.10.1 `d`), even when a number has the same value.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub record_dates: std::sync::Arc<std::collections::BTreeMap<usize, std::collections::BTreeMap<usize, std::sync::Arc<str>>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotCacheOptions {
    pub refresh_on_load: Option<bool>,
    pub enable_refresh: Option<bool>,
    pub save_data: Option<bool>,
    pub invalid: Option<bool>,
    pub missing_items_limit: Option<u32>,
    pub upgrade_on_refresh: Option<bool>,
    /// The source's row count when there is no saved records part.
    pub unsaved_record_count: Option<u32>,
}

/// What a cached PivotTable source stands for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PivotCacheKind {
    /// Multiple consolidation ranges (`cacheSource type="consolidation"`).
    Consolidation(PivotConsolidation),
    /// A scenario PivotTable report of the Scenario Manager (`cacheSource type="scenario"`).
    Scenario,
}

/// Consolidation ranges (ECMA-376 Part 1 §18.10.1.21 `consolidation`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotConsolidation {
    /// `autoPage`: the page field was created from the ranges ("Create a single page field for
    /// me") rather than named by the user.
    pub auto_page: bool,
    /// Item names of each user page field (`pages`), Page1 first.
    pub pages: Vec<Vec<String>>,
    pub ranges: Vec<PivotRangeSet>,
}

/// One consolidation range (§18.10.1.77 `rangeSet`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotRangeSet {
    /// Reference text, like a worksheet source's: `Data!$A$1:$C$9`, or a defined name (`rData`,
    /// `Data!rData`). Structural edits rewrite it ([`crate::Workbook::rewrite_references`]).
    pub source: String,
    /// The item of each page field (`i1`..`i4`) this range belongs to; `None` for none.
    pub items: Vec<Option<u32>>,
}

/// A cache field: its name and shared items, in the file's order (§18.10.1.3, §18.10.1.90).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotCacheField {
    pub name: String,
    pub items: Vec<Value>,
    pub format: Option<NumFmt>,
    /// Sparse original date-time values of the shared items, by index.
    pub item_dates: std::collections::BTreeMap<usize, std::sync::Arc<str>>,
    /// Type flags and bounds from an imported `<sharedItems>` element. Refresh invalidates them.
    pub shared: Option<PivotSharedItems>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotSharedItems {
    pub semi_mixed: Option<bool>,
    pub non_date: Option<bool>,
    pub date: Option<bool>,
    pub string: Option<bool>,
    pub blank: Option<bool>,
    pub mixed: Option<bool>,
    pub number: Option<bool>,
    pub integer: Option<bool>,
    pub long_text: Option<bool>,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub min_date: Option<String>,
    pub max_date: Option<String>,
}

impl PivotTable {
    /// The consolidation ranges of a PivotTable made from them; empty for any other source.
    pub fn consolidation_ranges(&self) -> &[PivotRangeSet] {
        match self.cached.as_ref().map(|c| &c.kind) {
            Some(PivotCacheKind::Consolidation(c)) => &c.ranges,
            _ => &[],
        }
    }
    /// Whether blank separator rows are enabled for the table's outer row fields
    /// (or the sole row field when there is only one).
    pub fn has_blank_rows(&self) -> bool {
        match self.rows.len() {
            0 => false,
            1 => self.rows[0].insert_blank_row,
            n => self.rows[..n - 1].iter().all(|f| f.insert_blank_row),
        }
    }
}

impl PivotCachedSource {
    /// Sets new records, with each field's shared items rebuilt from them: its distinct values
    /// in order of first appearance. The cache is then current, so an imported `invalid` flag
    /// (§18.10.1.67: the cache needs refreshing) no longer applies.
    pub fn set_records(&mut self, records: Vec<Vec<Value>>) {
        #[derive(PartialEq, Eq, Hash)]
        enum Key<'a> {
            Number(u64),
            Text(&'a str),
            Blank,
            Bool(bool),
            Error(gridcraft_core::CellError),
        }
        for (i, f) in self.fields.iter_mut().enumerate() {
            f.item_dates.clear();
            f.shared = None;
            let mut seen = std::collections::HashSet::new();
            f.items = records
                .iter()
                .filter_map(|r| r.get(i))
                .filter(|v| {
                    seen.insert(match v {
                        Value::Number(n) => Key::Number(n.to_bits()),
                        Value::Text(t) => Key::Text(t.as_ref()),
                        Value::Empty => Key::Blank,
                        Value::Bool(b) => Key::Bool(*b),
                        Value::Error(e) => Key::Error(*e),
                        Value::Array(_) => return false,
                    })
                })
                .cloned()
                .collect();
        }
        self.record_dates = Default::default();
        self.options.unsaved_record_count = None;
        self.options.invalid = None;
        self.records = Some(std::sync::Arc::new(records));
    }
}

/// The definition an imported PivotTable's source was bound to, if any (a range, a source in
/// another workbook or one already missing in the file has none, nor does a source typed in the
/// app). Compares equal for any two values, like [`PivotCacheId`]: it is where the source text
/// led, not part of the PivotTable.
#[derive(Clone, Debug, Default)]
pub struct SourceBinding(pub Option<Binding>, pub Option<String>);

impl SourceBinding {
    /// True if this unchanged source was an unresolved local name in the input file.
    pub fn unresolved(&self, source: &str) -> bool {
        self.1.as_deref() == Some(source)
    }
}

impl PartialEq for SourceBinding {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Whether the input cache carried an x14 ID. This does not describe the report itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct X14CacheId(pub bool);

impl PartialEq for X14CacheId {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// How the file a PivotTable was read from left it. Compares equal for any two values, like
/// [`X14CacheId`]: it describes the import, not the PivotTable.
#[derive(Clone, Copy, Debug, Default)]
pub struct PivotImport {
    /// The file asks for the report to be rebuilt from its source when it opens (the cache's
    /// `refreshOnLoad`), as Excel does.
    pub refresh_on_load: bool,
    /// The file has parts of the PivotTable GridCraft can't model (the reader warned about
    /// them), so a refresh would not give the report the file shows.
    pub losses: bool,
    /// The file has a part GridCraft can't compute that a refresh would drop, changing the
    /// report: the PivotTable is not refreshed, and a save keeps it as the file had it.
    pub unrefreshable: Option<PivotUnrefreshable>,
    /// Worksheet cells inside `last_range` still hold Excel's baked-in PivotTable theme
    /// formatting from import; cleared on the first GridCraft render so baked fills/bold/borders
    /// are never snapshotted as user overrides by `preserve_formatting`.
    pub baked_styles: bool,
}

/// What keeps a PivotTable read from a file from being refreshed ([`PivotImport::unrefreshable`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PivotUnrefreshable {
    /// Calculated items (`<calculatedItems>`).
    CalculatedItems,
    /// A filter GridCraft can't apply: a date filter, or a label or value filter on a grouped
    /// field or a field in neither Rows nor Columns.
    Filter,
}

impl PivotUnrefreshable {
    /// Why the PivotTable isn't refreshed, as a clause for a message.
    pub fn describe(self) -> &'static str {
        match self {
            Self::CalculatedItems => "GridCraft can't compute its calculated items",
            Self::Filter => "GridCraft can't apply one of its filters",
        }
    }
}

impl PartialEq for PivotImport {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A PivotTable source bound to one definition.
#[derive(Clone, Debug)]
pub struct Binding {
    /// The source text (`PivotTable::source`) the binding was made for. A source changed since
    /// is not bound; a sheet rename rewrites both.
    pub text: String,
    pub kind: BindingKind,
    /// The identity of the defined name or table.
    pub def: DefinitionUid,
    /// How the definition is described in a save warning once it is gone (`sheet "Data"'s name
    /// "rData"`).
    pub was: String,
    /// Source text and supported attributes as imported. Kept parts retain the original bytes;
    /// rebuilt local sources serialize only these attributes.
    pub read_as: Option<(String, WorksheetSourceAttrs)>,
}

/// Unqualified attributes of an imported local, named worksheet source.
#[derive(Clone, Debug, PartialEq)]
pub struct WorksheetSourceAttrs {
    pub name: String,
    pub sheet: Option<String>,
    pub reference: Option<String>,
}

/// What kind of definition a source is bound to, which decides what may replace it once it is
/// gone: only a definition of the same kind and scope.
#[derive(Clone, Copy, Debug)]
pub enum BindingKind {
    /// A bare name (`worksheetSource name`), looked up as a formula would from the PivotTable's
    /// sheet.
    Name,
    /// A bare table name.
    Table,
    /// `name` with `sheet`: the name of that sheet.
    SheetName(SheetUid),
    /// `name` with `sheet`: a workbook name whose reference is on that sheet.
    WorkbookName(SheetUid),
    /// `name` with `sheet`: a table on that sheet.
    SheetTable(SheetUid),
}

/// Imported pivot-cache group id. Compares equal for any two values in [`PartialEq`] so that
/// workbook round-trip assertions comparing logical [`PivotTable`] models ignore package-level
/// cache numbering while the XLSX writer still preserves intentional cache separation via `self.0`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PivotCacheId(pub Option<u32>);

impl PivotCacheId {
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }
}

impl PartialEq for PivotCacheId {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for PivotCacheId {}

/// Style display flags from `<pivotTableStyleInfo>` (ECMA-376 §18.10.1.74).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotStyleOptions {
    pub show_row_headers: bool,
    pub show_col_headers: bool,
    pub show_row_stripes: bool,
    pub show_col_stripes: bool,
    pub show_last_column: bool,
}

impl Default for PivotStyleOptions {
    fn default() -> Self {
        Self { show_row_headers: true, show_col_headers: true, show_row_stripes: false, show_col_stripes: false, show_last_column: true }
    }
}

fn one_u32() -> u32 {
    1
}

/// One `<tableStyleElement>` resolved from `xl/styles.xml` (`<tableStyles>` + `<dxfs>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PivotStyleElement {
    /// OOXML `ST_TableStyleType` (e.g. `"headerRow"`, `"firstRowStripe"`, `"firstSubtotalRow"`,
    /// `"totalRow"`).
    pub kind: String,
    /// Band width in rows/columns for stripe elements (default 1).
    #[serde(default = "one_u32")]
    pub size: u32,
    /// Differential format resolved from `<dxfs>`.
    pub style: crate::style::Style,
}

/// Workbook-defined custom `<tableStyle>` attached to a [`PivotTable`]. Shared via [`std::sync::Arc`]
/// so workbook clones stay cheap, and compares equal in [`PartialEq`] like [`PivotCacheId`] so
/// logical model equality focuses on the PivotTable definition.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PivotCustomStyle(pub Option<std::sync::Arc<Vec<PivotStyleElement>>>);

impl PivotCustomStyle {
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }
}

impl PartialEq for PivotCustomStyle {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for PivotCustomStyle {}

/// Role of one body row starting at `body_range.start.row + first_data_row`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotRowRole {
    Data,
    /// Subtotal row at nesting depth `0` (firstSubtotalRow), `1` (secondSubtotalRow), or `2+`.
    Subtotal(u8),
    GrandTotal,
    Blank,
}

/// Role of one data column starting at `body_range.start.col + first_data_col`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotColRole {
    Data,
    /// Subtotal column at nesting depth `0`, `1`, or `2+`.
    Subtotal(u8),
    GrandTotal,
    Blank,
}

/// Layout metadata of the PivotTable's rendered cells for dynamic style resolution without
/// mutating underlying cell styles.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotStyleLayout {
    /// Body range (`<location ref="..."/>`), excluding report filter rows above `anchor`.
    pub body_range: Option<RangeRef>,
    /// 0-based row offset from `body_range.start.row` where column headers start (`firstHeaderRow`).
    pub first_header_row: u32,
    /// 0-based row offset from `body_range.start.row` where data rows begin (`firstDataRow`).
    pub first_data_row: u32,
    /// 0-based column offset from `body_range.start.col` where data columns begin (`firstDataCol`).
    pub first_data_col: u32,
    /// Number of report filter rows above `body_range` (`rowPageCount`).
    pub page_rows: u32,
    /// Number of report filter column pairs (`colPageCount`).
    pub page_cols: u32,
    /// Role of each row starting at `body_range.start.row + first_data_row`.
    pub row_roles: Vec<PivotRowRole>,
    /// Subheading depth (`0`..=`2`) for parent-level group rows, used when `show_row_headers` is on.
    pub row_subheading: Vec<Option<u8>>,
    /// Role of each column starting at `body_range.start.col + first_data_col`.
    pub col_roles: Vec<PivotColRole>,
    /// Subheading depth (`0`..=`2`) for parent-level column groups, used when `show_col_headers` is on.
    pub col_subheading: Vec<Option<u8>>,
}

/// Shared layout cache for PivotTable dynamic style resolution. Compares equal in [`PartialEq`]
/// like [`PivotLookup`] and [`PivotCacheId`] so logical round-trip tests compare definitions.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PivotStyleGrid(pub Option<std::sync::Arc<PivotStyleLayout>>);

impl PivotStyleGrid {
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }
}

impl PartialEq for PivotStyleGrid {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for PivotStyleGrid {}

/// An expandable/collapsible parent item cell in a rendered PivotTable report (offsets relative
/// to `PivotTable::last_range.start`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PivotToggle {
    pub row: u32,
    pub col: u32,
    /// The axis field's header (caption, else source column) so multi-level date and manual
    /// group levels sharing one source column resolve to the toggled level.
    pub field: String,
    pub item: String,
    pub collapsed: bool,
}

/// Shared cache of rendered expand/collapse toggle cells. Compares equal in [`PartialEq`] like
/// [`PivotStyleGrid`], [`PivotLookup`], and [`PivotCacheId`] so logical round-trip tests compare
/// definitions rather than render caches.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PivotToggles(pub Option<std::sync::Arc<Vec<PivotToggle>>>);

impl PivotToggles {
    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    pub fn as_slice(&self) -> &[PivotToggle] {
        self.0.as_deref().map_or(&[], Vec::as_slice)
    }
}

impl PartialEq for PivotToggles {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for PivotToggles {}

/// A calculated field: a formula over other fields (`=Sales*0.1`, `='Unit Price'*Units`). As in
/// Excel, it is evaluated on the sums of the fields it names for each report cell, not per record.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotCalcField {
    pub name: String,
    /// Formula text, starting with `=`.
    pub formula: String,
}

/// A calculated item: a virtual item of a Rows or Columns field whose value in each report cell
/// is evaluated from a formula over other items of that field (`=East+West`,
/// `='North America'-'South America'`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotCalcItem {
    /// Source column header name of the field this calculated item belongs to.
    pub field: String,
    /// Item label shown in the report.
    pub name: String,
    /// Formula text, starting with `=`.
    pub formula: String,
}

impl PivotTable {
    /// Iterator over all row and column axis fields.
    pub fn axis(&self) -> impl Iterator<Item = &PivotField> {
        self.rows.iter().chain(self.columns.iter())
    }

    /// The grouping a filter on `col` gets when it names none: the first Rows/Columns field's.
    pub fn implied_group(&self, col: &str) -> PivotDateGroup {
        self.axis().find(|f| f.source_col.eq_ignore_ascii_case(col)).map(|f| f.date_group).unwrap_or_default()
    }

    /// The date grouping a filter's labels are in.
    pub fn filter_group(&self, f: &PivotFilter) -> PivotDateGroup {
        if f.numeric_group.is_some() || !f.manual_groups.is_empty() {
            return PivotDateGroup::None;
        }
        if f.date_group != PivotDateGroup::None {
            return f.date_group;
        }
        if let Some(cap) = f.field_caption.as_deref() {
            return self
                .axis()
                .find(|a| a.source_col.eq_ignore_ascii_case(&f.source_col) && a.header().eq_ignore_ascii_case(cap))
                .map(|a| a.date_group)
                .unwrap_or_default();
        }
        self.implied_group(&f.source_col)
    }

    /// Clears each filter's `date_group` where the first Rows/Columns field implies it, so one
    /// filter has one representation.
    pub fn normalize_filter_groups(&mut self) {
        let implied: Vec<PivotDateGroup> = self.filters.iter().map(|f| self.implied_group(&f.source_col)).collect();
        for (f, g) in self.filters.iter_mut().zip(implied) {
            if f.numeric_group.is_none() && f.manual_groups.is_empty() && f.field_caption.is_none() && f.date_group == g {
                f.date_group = PivotDateGroup::None;
            }
        }
    }

    /// The grouping of `col`'s base cache field: the finest of its Rows/Columns fields' and its
    /// filter's, as a cache groups the base field by the finest level. A slicer on `col` lists
    /// these items.
    pub fn field_group(&self, col: &str) -> PivotDateGroup {
        let filter = self.filters.iter().filter(|f| f.source_col.eq_ignore_ascii_case(col)).map(|f| self.filter_group(f));
        let axis = self.axis().filter(|f| f.source_col.eq_ignore_ascii_case(col)).map(|f| f.date_group);
        axis.chain(filter).min_by_key(|g| g.coarseness()).unwrap_or_default()
    }

    /// Sets the filter on `col` to `selected` (`None`: everything) with its labels in `group`,
    /// adding a hidden filter for a field in no area. Clearing a filter removes it, except a
    /// report filter and a filter that holds the field's grouping (none of its Rows/Columns
    /// fields has it), which keep `selected: None`.
    pub fn set_filter(&mut self, col: &str, selected: Option<Vec<String>>, group: PivotDateGroup) {
        self.set_filter_with_keys(col, selected, None, group);
    }

    /// Like [`PivotTable::set_filter`], also storing exact typed item identities (`selected_keys`).
    pub fn set_filter_with_keys(&mut self, col: &str, selected: Option<Vec<String>>, selected_keys: Option<Vec<String>>, group: PivotDateGroup) {
        let on_axis = self.axis().any(|f| f.source_col.eq_ignore_ascii_case(col));
        let date_group = if group == self.implied_group(col) { PivotDateGroup::None } else { group };
        let i = self.filters.iter().position(|f| {
            f.source_col.eq_ignore_ascii_case(col)
                && f.numeric_group.is_none()
                && f.manual_groups.is_empty()
                && f.field_caption.is_none()
                && self.filter_group(f) == group
        });
        match (i, selected) {
            (Some(i), None) => {
                let Some(f) = self.filters.get(i) else { return };
                let grouping = f.date_group != PivotDateGroup::None
                    && !self.axis().any(|a| a.source_col.eq_ignore_ascii_case(col) && a.date_group == f.date_group);
                if grouping || !(on_axis || f.hidden) {
                    if let Some(f) = self.filters.get_mut(i) {
                        f.selected = None;
                        f.selected_keys = None;
                    }
                } else {
                    self.filters.remove(i);
                }
            }
            (Some(i), Some(sel)) => {
                if let Some(f) = self.filters.get_mut(i) {
                    f.selected = Some(sel);
                    f.selected_keys = selected_keys;
                    f.date_group = date_group;
                }
            }
            (None, Some(sel)) => self.filters.push(PivotFilter {
                source_col: col.to_string(),
                selected: Some(sel),
                selected_keys,
                hidden: !on_axis,
                date_group,
                ..PivotFilter::default()
            }),
            (None, None) => {}
        }
    }
}

/// One value cell of a computed PivotTable report: the value field, the row and column items
/// that locate it (fewer for subtotals, none for the grand total) and where the report shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotDataCell {
    /// The value field's caption ("Sum of Sales").
    pub data_field: String,
    /// The value field's source column ("Sales").
    pub source_col: String,
    pub items: Vec<PivotItemRef>,
    /// Row and column of the cell, counted from the report's top-left cell.
    pub row: u32,
    pub col: u32,
}

/// Failure building a PivotTable's GETPIVOTDATA index from its source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PivotIndexError {
    /// The stored report no longer matches the source; lookup must return `#REF!` until refresh.
    Stale,
    /// The source could not be resolved or computed (e.g. external workbook or missing report).
    Other(String),
}

/// Builds a PivotTable's value cells from its source (`sheet` is the pivot's sheet). The engine
/// sets it; the model can't compute reports.
pub type PivotIndexer = fn(&crate::Workbook, usize, &PivotTable) -> Result<Vec<PivotDataCell>, PivotIndexError>;
pub static PIVOT_INDEXER: std::sync::OnceLock<PivotIndexer> = std::sync::OnceLock::new();

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// One part of a lookup key: length-prefixed, so no label text can imitate a separator.
fn key_part(out: &mut String, s: &str) {
    out.push_str(&s.len().to_string());
    out.push(':');
    out.push_str(s);
}

/// The lookup key of a value field with field/item labels (names ignore case and outer blanks).
/// Each item is `(field, label, is_bool)`: a Boolean item and a text item with the same label
/// are different items.
pub fn pivot_key(data_field: &str, items: &[(&str, &str, bool)]) -> String {
    let mut parts: Vec<String> = items
        .iter()
        .map(|(f, l, b)| {
            let mut p = String::new();
            key_part(&mut p, &norm(f));
            key_part(&mut p, &norm(l));
            p.push(if *b { 'b' } else { 't' });
            p
        })
        .collect();
    parts.sort_unstable();
    let mut key = String::new();
    key_part(&mut key, &norm(data_field));
    key.push_str(&parts.len().to_string());
    key.push('|');
    for p in parts {
        key.push_str(&p);
    }
    key
}

#[derive(Default)]
struct LookupInner {
    cells: std::sync::OnceLock<Vec<PivotDataCell>>,
    keys: std::sync::OnceLock<std::collections::HashMap<String, usize>>,
    label_keys: std::sync::OnceLock<std::collections::HashMap<(u32, u32), String>>,
}

/// A PivotTable's GETPIVOTDATA index. Clones share it, so `Workbook` clones per command stay
/// cheap however large the report is. The cells are set on refresh or on first use; the hash of
/// them is built on the first lookup.
#[derive(Clone, Default)]
pub struct PivotLookup(std::sync::Arc<LookupInner>);

impl PivotLookup {
    /// The value cells, if they were set.
    pub fn cells(&self) -> Option<&[PivotDataCell]> {
        self.0.cells.get().map(Vec::as_slice)
    }

    /// Sets the value cells (the first set wins) and returns them.
    pub fn set_cells(&self, cells: Vec<PivotDataCell>) -> &[PivotDataCell] {
        self.0.cells.get_or_init(|| cells)
    }

    /// The semantic label/header/filter keys by report-relative `(row, col)`, if set.
    pub fn label_keys(&self) -> Option<&std::collections::HashMap<(u32, u32), String>> {
        self.0.label_keys.get()
    }

    /// Sets the semantic label/header/filter keys (the first set wins).
    pub fn set_label_keys(&self, keys: std::collections::HashMap<(u32, u32), String>) {
        let _ = self.0.label_keys.set(keys);
    }

    /// The cell with this value field and exactly these items, by hash.
    pub fn find(&self, data_field: &str, items: &[(&str, &str, bool)]) -> Option<&PivotDataCell> {
        let cells = self.0.cells.get()?;
        let keys = self.0.keys.get_or_init(|| {
            let mut m = std::collections::HashMap::with_capacity(cells.len());
            for (i, c) in cells.iter().enumerate() {
                let items: Vec<(&str, &str, bool)> =
                    c.items.iter().map(|it| (it.field.as_str(), it.label.as_str(), matches!(it.value, Value::Bool(_)))).collect();
                m.entry(pivot_key(&c.data_field, &items)).or_insert(i);
                m.entry(pivot_key(&c.source_col, &items)).or_insert(i);
            }
            m
        });
        keys.get(&pivot_key(data_field, items)).and_then(|i| cells.get(*i))
    }
}

impl std::fmt::Debug for PivotLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PivotLookup({} cells)", self.cells().map_or(0, <[PivotDataCell]>::len))
    }
}

/// Saved as the list of value cells (or nothing before the first refresh); the hash is rebuilt.
/// An empty list is never saved: it is no index, and restoring one would lock the shared lookup
/// against the lazy rebuild that a reopened workbook needs.
impl Serialize for PivotLookup {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.cells().filter(|cells| !cells.is_empty()).serialize(s)
    }
}

impl<'de> Deserialize<'de> for PivotLookup {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let l = PivotLookup::default();
        if let Some(cells) = Option::<Vec<PivotDataCell>>::deserialize(d)?
            && !cells.is_empty()
        {
            l.set_cells(cells);
        }
        Ok(l)
    }
}

/// The index is a cache, not part of a PivotTable's identity.
impl PartialEq for PivotLookup {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A row or column field item: the field's source column, the item's label and its value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotItemRef {
    pub field: String,
    pub label: String,
    pub value: Value,
}

impl Default for PivotTable {
    fn default() -> Self {
        PivotTable {
            id: 0,
            name: "PivotTable1".into(),
            source: String::new(),
            anchor: CellRef::default(),
            rows: vec![],
            columns: vec![],
            values: vec![],
            filters: vec![],
            label_filters: vec![],
            value_filters: vec![],
            autofit_on_update: true,
            preserve_formatting: true,
            layout: PivotLayout::Compact,
            enable_show_details: true,
            grand_totals_rows: true,
            grand_totals_cols: true,
            subtotals: true,
            subtotals_top: true,
            style: "PivotStyleLight16".into(),
            style_options: PivotStyleOptions::default(),
            custom_style: PivotCustomStyle::default(),
            style_grid: PivotStyleGrid::default(),
            toggles: PivotToggles::default(),
            show_headers: true,
            last_range: None,
            row_header_caption: None,
            col_header_caption: None,
            data_caption: None,
            grand_total_caption: None,
            empty_caption: None,
            error_caption: None,
            show_values_row: true,
            classic_layout: false,
            calculated_fields: vec![],
            calculated_items: vec![],
            data_index: PivotLookup::default(),
            values_on_rows: false,
            values_position: None,
            cache_id: PivotCacheId::default(),
            binding: SourceBinding::default(),
            had_x14_cache_id: X14CacheId::default(),
            cached: None,
            import: PivotImport::default(),
        }
    }
}

#[cfg(test)]
mod pivot_lookup_tests {
    use super::*;

    fn cell(field: &str, label: &str, value: Value, row: u32) -> PivotDataCell {
        PivotDataCell {
            data_field: "Sum of Sales".into(),
            source_col: "Sales".into(),
            items: vec![PivotItemRef { field: field.into(), label: label.into(), value }],
            row,
            col: 1,
        }
    }

    #[test]
    fn labels_with_separator_characters_do_not_collide() {
        let l = PivotLookup::default();
        // Two different (field, label) pairs that a separator-joined key would make identical.
        l.set_cells(vec![cell("A\u{2}B", "C", Value::Text("C".into()), 1), cell("A", "B\u{2}C", Value::Text("B\u{2}C".into()), 2)]);
        assert_eq!(l.find("Sales", &[("A\u{2}B", "C", false)]).unwrap().row, 1);
        assert_eq!(l.find("Sales", &[("A", "B\u{2}C", false)]).unwrap().row, 2);
        // A label carrying the old pair separator cannot stand for two items.
        assert!(l.find("Sales", &[("A", "B", false), ("C", "D", false)]).is_none());
    }

    #[test]
    fn boolean_and_text_items_with_one_label_are_different_items() {
        let l = PivotLookup::default();
        l.set_cells(vec![cell("Flag", "TRUE", Value::Text("TRUE".into()), 1), cell("Flag", "TRUE", Value::Bool(true), 2)]);
        assert_eq!(l.find("Sales", &[("Flag", "TRUE", true)]).unwrap().row, 2);
        assert_eq!(l.find("Sales", &[("Flag", "TRUE", false)]).unwrap().row, 1);
    }

    #[test]
    fn index_round_trips_through_serde() {
        let l = PivotLookup::default();
        l.set_cells(vec![cell("Region", "East", Value::Text("East".into()), 1)]);
        let back: PivotLookup = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back.find("Sales", &[("Region", "East", false)]).unwrap().row, 1);
        let none: PivotLookup = serde_json::from_str(&serde_json::to_string(&PivotLookup::default()).unwrap()).unwrap();
        assert!(none.cells().is_none());
    }

    #[test]
    fn an_empty_lookup_is_saved_as_no_index() {
        // An empty cell list is no index, so it must not be saved as an empty one: restoring an
        // empty index counts as an initialized lookup, which blocks the lazy rebuild.
        let l = PivotLookup::default();
        l.set_cells(vec![]);
        let saved = serde_json::to_string(&l).unwrap();
        assert_eq!(saved, "null", "an empty lookup saves no index: {saved}");
        let back: PivotLookup = serde_json::from_str("[]").unwrap();
        assert!(back.cells().is_none(), "an empty saved list restores no index");
    }
}

#[cfg(test)]
mod pivot_style_model_tests {
    use std::sync::Arc;

    use super::*;
    use crate::sheet::Sheet;
    use crate::style::{Color, Fill, Style};

    #[test]
    fn style_options_defaults_and_serde_roundtrip() {
        let opts = PivotStyleOptions::default();
        assert!(opts.show_row_headers);
        assert!(opts.show_col_headers);
        assert!(!opts.show_row_stripes);
        assert!(!opts.show_col_stripes);
        assert!(opts.show_last_column);

        let custom = PivotStyleOptions {
            show_row_headers: false,
            show_col_headers: true,
            show_row_stripes: true,
            show_col_stripes: true,
            show_last_column: false,
        };
        let json = serde_json::to_string(&custom).unwrap();
        let back: PivotStyleOptions = serde_json::from_str(&json).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn custom_style_and_style_grid_do_not_break_logical_equality() {
        let mut a = PivotTable::default();
        let mut b = PivotTable::default();
        let hdr = Style { fill: Fill::solid(Color::Rgb(0x1F4E79)), ..Style::default() };
        a.custom_style = PivotCustomStyle(Some(Arc::new(vec![PivotStyleElement { kind: "headerRow".into(), size: 1, style: hdr }])));
        a.style_grid = PivotStyleGrid(Some(Arc::new(PivotStyleLayout {
            body_range: Some(RangeRef::new(CellRef::new(1, 0), CellRef::new(5, 2))),
            first_header_row: 0,
            first_data_row: 1,
            first_data_col: 1,
            page_rows: 0,
            page_cols: 1,
            row_roles: vec![PivotRowRole::Data, PivotRowRole::Subtotal(0), PivotRowRole::Data, PivotRowRole::GrandTotal],
            row_subheading: vec![None; 4],
            col_roles: vec![PivotColRole::Data, PivotColRole::GrandTotal],
            col_subheading: vec![None; 2],
        })));
        assert_eq!(a, b);
        // Changing style_options DOES affect equality.
        b.style_options.show_row_stripes = true;
        assert_ne!(a, b);
    }

    #[test]
    fn sheet_pivot_at_matches_last_range() {
        let mut sh = Sheet::new("Summary");
        let pt = PivotTable {
            id: 1,
            name: "PT1".into(),
            anchor: CellRef::new(3, 1),
            last_range: Some(RangeRef::new(CellRef::new(1, 1), CellRef::new(8, 4))),
            ..PivotTable::default()
        };
        sh.pivots.push(pt);
        assert!(sh.pivot_at(CellRef::new(1, 1)).is_some());
        assert!(sh.pivot_at(CellRef::new(5, 3)).is_some());
        assert!(sh.pivot_at(CellRef::new(0, 1)).is_none());
        assert!(sh.pivot_at(CellRef::new(9, 1)).is_none());
    }
}
