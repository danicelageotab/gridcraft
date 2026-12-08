use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet, hash_map::Entry};
use std::fmt::Write as _;

use super::{
    BASE_ITEM_NEXT, BASE_ITEM_NONE, BASE_ITEM_PREVIOUS, CT_PIVOT_CACHE_DEF, CT_PIVOT_CACHE_REC, CT_PIVOT_TABLE, CellRef, DateSystem,
    EXT_GC_DATA_FIELD, EXT_X14_CACHE_ID, EXT_X14_DATA_FIELD, EXT_X14_FIELD, EXT_X14_TABLE, EXT_XPDL_TABLE, HashMap, Key, LABEL_FILTERS, MAX_ITEMS,
    MAX_RECORD_CELLS, MAX_SOURCE_CELLS, MONTHS, NS_GC, NS_MAIN, NS_REL, NS_X14, NS_XPDL, Out, PivotBaseItem, PivotDateGroup, PivotField, PivotFilter,
    PivotFunc, PivotLabelOp, PivotLayout, PivotShowAs, PivotSort, PivotTable, PivotValue, PivotValueOp, RangeRef, Rels, VALUE_FILTERS, VALUES_FIELD,
    Value, Workbook, XML_DECL, datetime_from_serial, esc_attr, func_caption, func_name, group_by_name, group_caption, iso, key, label, mdy,
    number_to_text, same,
};
use gridcraft_model::{
    FoundSource, NumFmt, PivotCacheKind, PivotCachedSource, PivotConsolidation, PivotManualGroup, PivotNumericGroup, PivotSource, SavedSource,
};
use gridcraft_numfmt::{NumberFormat, format_value};

/// Excel compares names case-insensitively. Keep the next suffix so repeated names do not
/// restart the search at 2 for every occurrence.
#[derive(Default)]
struct Names {
    /// True for occupied names; false for explicit names reserved against generated captions.
    used: HashMap<String, bool>,
    next_suffix: HashMap<String, usize>,
}

impl Names {
    fn block(&mut self, name: &str) {
        self.used.insert(name.to_lowercase(), true);
    }

    fn reserve(&mut self, name: &str) {
        if !name.trim().is_empty() {
            self.used.entry(name.to_lowercase()).or_insert(false);
        }
    }

    fn claim<'a>(&mut self, base: Cow<'a, str>, explicit: bool) -> Cow<'a, str> {
        let key = base.to_lowercase();
        if let Some(used) = self.used.get_mut(&key) {
            if explicit && !*used {
                *used = true;
                return base;
            }
        } else {
            self.used.insert(key, true);
            return base;
        }
        let suffix = self.next_suffix.entry(key).or_insert(2);
        loop {
            let name = format!("{base}{suffix}");
            *suffix += 1;
            if let Entry::Vacant(entry) = self.used.entry(name.to_lowercase()) {
                entry.insert(true);
                return Cow::Owned(name);
            }
        }
    }
}

#[derive(Clone, Default)]
struct Stats {
    blank: bool,
    text: bool,
    number: bool,
    non_int: bool,
    boolean: bool,
    error: bool,
    long: bool,
    min: f64,
    max: f64,
}

impl Stats {
    fn add(&mut self, v: &Value) {
        match v {
            Value::Empty => self.blank = true,
            // Written as `#NUM!` (`item_xml`).
            Value::Number(n) if !n.is_finite() => self.error = true,
            Value::Number(n) => {
                if !self.number {
                    self.min = *n;
                    self.max = *n;
                }
                self.number = true;
                self.min = self.min.min(*n);
                self.max = self.max.max(*n);
                if n.fract() != 0.0 {
                    self.non_int = true;
                }
            }
            Value::Text(t) => {
                self.text = true;
                if t.chars().count() > 255 {
                    self.long = true;
                }
            }
            Value::Bool(_) => self.boolean = true,
            Value::Error(_) => self.error = true,
            Value::Array(_) => self.add(&v.scalar()),
        }
    }
    /// Excel counts booleans and errors as strings in the cache field flags.
    fn strings(&self) -> bool {
        self.text || self.boolean || self.error
    }
    /// Kinds for `containsMixedTypes`: strings (text, booleans, errors) and numbers.
    fn kinds(&self) -> usize {
        usize::from(self.strings()) + usize::from(self.number)
    }
}

#[derive(Clone, PartialEq)]
enum GroupKind {
    Date { by: PivotDateGroup, start: f64, end: f64 },
    Numeric(PivotNumericGroup),
    Manual { discrete: Vec<usize> },
}

#[derive(Clone)]
struct Group {
    kind: GroupKind,
    /// The database field the grouping applies to.
    base: usize,
    /// The next (coarser) grouping field of the same base.
    par: Option<usize>,
    /// Group item captions, including the below- and above-range sentinels.
    items: Vec<String>,
}

#[derive(Clone)]
struct CField {
    name: String,
    /// Column offset in the source (database fields only).
    col: Option<u32>,
    stats: Stats,
    /// Shared items (written when `itemized`).
    items: Vec<Value>,
    index: HashMap<Key, u32>,
    itemized: bool,
    group: Option<Group>,
    /// A calculated field's formula (without `=`); such fields aren't database fields.
    formula: Option<String>,
}

impl CField {
    fn is_date_grouped(&self) -> bool {
        self.group.as_ref().is_some_and(|g| matches!(g.kind, GroupKind::Date { .. }))
    }

    fn date_group(&self) -> Option<PivotDateGroup> {
        match self.group.as_ref().map(|g| &g.kind) {
            Some(GroupKind::Date { by, .. }) => Some(*by),
            _ => None,
        }
    }

    /// Item captions the PivotTable's `<item x>` indices refer to.
    fn item_labels(&self) -> Vec<String> {
        match &self.group {
            Some(g) => g.items.clone(),
            None => self.items.iter().map(label).collect(),
        }
    }

    /// Canonical typed item identity keys parallel to [`Self::item_labels`].
    fn item_keys(&self) -> Vec<String> {
        let sys = DateSystem::default();
        match &self.group {
            Some(g) => g
                .items
                .iter()
                .map(|l| match g.kind {
                    GroupKind::Date { by, .. } => gridcraft_model::pivot_date_group_key(by, l)
                        .unwrap_or_else(|| gridcraft_model::pivot_item_key(sys, &Value::text(l.as_str()), PivotDateGroup::None)),
                    GroupKind::Numeric(_) | GroupKind::Manual { .. } => {
                        gridcraft_model::pivot_item_key(sys, &Value::text(l.as_str()), PivotDateGroup::None)
                    }
                })
                .collect(),
            None => self.items.iter().map(|v| gridcraft_model::pivot_item_key(sys, v, PivotDateGroup::None)).collect(),
        }
    }
}

/// A calculated item written to `<calculatedItems>` in `<pivotCacheDefinition>`.
#[derive(Clone, PartialEq, Eq)]
struct CCalcItem {
    field: usize,
    item: u32,
    formula: String,
}

/// A cache built from the source of one or more PivotTables.
#[derive(Clone)]
struct Cache {
    cache_id: Option<u32>,
    /// `cacheSource type`: `worksheet`, `consolidation` or `scenario`.
    source_type: &'static str,
    source_sheet: usize,
    source_range: RangeRef,
    fields: Vec<CField>,
    /// Calculated items written after `<cacheFields>` in `<pivotCacheDefinition>`.
    calculated_items: Vec<CCalcItem>,
    /// The `cacheSource` content.
    source_xml: String,
    records: Option<(u64, String)>,
    /// Fields slicers filter (written with items even off the axes).
    slicer_fields: Vec<usize>,
    /// The cache's id for slicer caches (`x14:pivotCacheDefinition pivotCacheId`).
    slicer_id: Option<u32>,
}

/// A PivotTable's pivot field → cache field map, by the pivot field's position in rows, then
/// columns.
type AxisMap = Vec<Option<usize>>;

/// What a slicer cache needs from a written PivotTable.
pub struct PivotSlicerInfo {
    /// The cache's `pivotCacheId`.
    pub cache_id: u32,
    pub fields: Vec<SlicerField>,
}

/// A cache field that a slicer filters.
pub struct SlicerField {
    pub name: String,
    /// The captions its item indices refer to.
    pub labels: Vec<String>,
    /// Canonical typed item identity keys parallel to `labels`.
    pub keys: Vec<String>,
    /// The items are date groups, in date order.
    pub grouped: bool,
}

/// Whether two PivotTables can share one `<pivotCacheDefinition>` part: same imported cache group,
/// same worksheet source range, and identical cache field definitions/shared items/groupings.
/// `axis_map` is per-PivotTable (`rowFields`/`colFields` indexing) and `records` is deterministic
/// from `(source_sheet, source_range, fields)`, so neither needs to be compared here.
fn cache_compatible(a: &Cache, b: &Cache) -> bool {
    a.cache_id == b.cache_id
        && a.source_type == b.source_type
        && a.slicer_id.is_some() == b.slicer_id.is_some()
        && a.source_sheet == b.source_sheet
        && a.source_range == b.source_range
        && a.source_xml == b.source_xml
        && a.fields.len() == b.fields.len()
        && a.fields.iter().zip(&b.fields).all(|(x, y)| {
            x.name == y.name
                && x.col == y.col
                && x.itemized == y.itemized
                && x.items == y.items
                && x.formula == y.formula
                && match (&x.group, &y.group) {
                    (None, None) => true,
                    (Some(g), Some(h)) => g.kind == h.kind && g.base == h.base && g.par == h.par && g.items == h.items,
                    _ => false,
                }
        })
        && a.calculated_items == b.calculated_items
}
/// PivotTables being written; the tables themselves are finished after the styles part (their
/// value number formats need style number-format ids).
#[derive(Default)]
pub struct PivotWriter {
    /// (cache id, workbook-relative part name).
    caches: Vec<(u32, String)>,
    /// The caches written from model sources as `(part_num, cache_id, refresh_on_load, cache)`, which pending tables refer to.
    built: Vec<(u32, u32, bool, Cache)>,
    /// Original normalized cache part path → `(cache_id, file_num, x14_pivot_cache_id)` for preserved raw pivot caches.
    preserved_caches: HashMap<String, (u32, u32, Option<u32>)>,
    /// PivotTables (sheet, index) whose shared cache an earlier table wrote: `(part_num, cache_id,
    /// index in built, axis map)`.
    shared: HashMap<(usize, usize), (u32, u32, usize, AxisMap)>,
    pending: Vec<Pending>,
    tables: u32,
    /// Slicer data of the caches that slicers filter, and (sheet, pivot index) → its index there
    /// for each PivotTable written with such a cache.
    infos: Vec<PivotSlicerInfo>,
    slicer_info: HashMap<(usize, usize), usize>,
    /// Caches of kept PivotTables written as the file had them: `(cache_id, part_name, x14_pivot_cache_id)`,
    /// and `(the source file's cache definition (normalized name), the source written into it, `None` for
    /// the file's)` → its index there.
    kept: Vec<(u32, String, Option<u32>)>,
    kept_by_source: HashMap<(String, Option<String>), usize>,
    /// Preserved model PivotTables already emitted, by sheet and written name.
    preserved_names: Vec<(usize, String)>,
    /// Cache ids taken by kept pivot caches (PivotTables on another workbook).
    reserved: Vec<u32>,
    /// `<pivotCache>` entries of the kept caches.
    kept_entries: String,
    next_id: u32,
    /// Emitted PivotTable `(sheet, idx)` → actual written `x14:pivotCacheDefinition/@pivotCacheId`
    /// (`None` when the cache has no x14 extension).
    table_x14_cache_ids: HashMap<(usize, usize), Option<u32>>,
}

pub(crate) type PivotRenames = HashMap<(usize, String), String>;

struct Pending {
    part: String,
    sheet: usize,
    idx: usize,
    renamed: Option<String>,
    cache_id: u32,
    /// Index in `PivotWriter::built`.
    cache: usize,
    axis_map: AxisMap,
}

impl PivotWriter {
    /// A writer whose caches don't reuse the kept caches' ids; `kept_entries` (their
    /// `<pivotCache>` elements) are listed with the written ones.
    pub fn new(reserved: Vec<u32>, kept_entries: String) -> Self {
        Self { reserved, kept_entries, ..Self::default() }
    }

    fn next_cache_id(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.saturating_add(1);
            if !self.reserved.contains(&self.next_id) || self.next_id == u32::MAX {
                return self.next_id;
            }
        }
    }

    /// Writes the caches of a sheet's PivotTables and adds the sheet's relationships to its
    /// PivotTable parts. A PivotTable is written from what its source stands for
    /// ([`Workbook::pivot_source`]), and its source so that reading the file binds it to that
    /// again ([`bound_source`]): one whose bound definition is gone with nothing of the same kind
    /// in its place is not written, nor one that can't be written so that it reads back; one
    /// whose definition was replaced is rebuilt from the replacement; the save says so. A
    /// PivotTable that is as it was read, still bound to the same definition, and whose parts
    /// were kept goes back as the file had it (unless slicers filter it), its source written
    /// anew only when the file's would no longer read back to it. Pivots whose source can't be
    /// resolved are not written. The PivotTables a slicer connects get one cache, written with
    /// the first of them.
    pub fn add_sheet(&mut self, wb: &Workbook, catalog: &Workbook, si: usize, out: &mut Out, rels: &mut Rels) {
        let Some(sheet) = wb.sheet(si) else { return };
        for (idx, pt) in sheet.pivots.iter().enumerate() {
            if let Some(cached) = &pt.cached {
                self.add_cached(wb, si, idx, cached, out, rels);
                continue;
            }
            if has_external_preserved(sheet, pt) && self.write_preserved(sheet, pt, si, idx, out, rels) {
                continue;
            }
            let not_saved =
                |out: &mut Out, why: &str| out.warn(format!("PivotTable \"{}\" on sheet \"{}\" was not saved: {why}.", pt.name, sheet.name));
            let found = match wb.pivot_source(pt, si) {
                Ok(found) => found,
                Err(why) => {
                    not_saved(out, &why);
                    continue;
                }
            };
            let bound = bound_source(wb, catalog, pt, si, &found);
            if let BoundSource::Hidden(why) = bound {
                if let Some((was, now)) = &found.rebound {
                    not_saved(out, &format!("{was} was deleted, and {now}, which took its place, is not a range it can be built from: {why}"));
                } else {
                    not_saved(out, &format!("its source \"{}\" {why}", pt.source));
                }
                continue;
            }
            // Said once the PivotTable is written.
            let written = |out: &mut Out| {
                if let Some((was, now)) = &found.rebound {
                    out.warn(format!(
                        "PivotTable \"{}\" on sheet \"{}\" was rebuilt from a different source: {was} was deleted, and {now} took its place.",
                        pt.name, sheet.name
                    ));
                }
                if let BoundSource::Range { si: at, r, fallback: true } = &bound
                    && let Some(on) = wb.sheet(*at)
                {
                    out.warn(format!(
                        "PivotTable \"{}\" on sheet \"{}\": its source \"{}\" was saved as the range {}!{}, because the saved definitions would change its binding.",
                        pt.name,
                        sheet.name,
                        pt.source,
                        gridcraft_core::quote_sheet(&on.name),
                        r.a1()
                    ));
                }
            };
            // A PivotTable GridCraft can't refresh (calculated items, a filter it can't apply) is
            // never rebuilt, slicers or not: a rebuild would drop what it can't compute. Its kept
            // cache serves its slicers, which connect it alone (`can_share`) on fields that cache
            // lists (`slicer_field_ok`); slicers that can't are saved without it, and the save
            // says so.
            let group = out.slicers.cache_group(si, idx);
            let unrefreshable = pt.import.unrefreshable;
            if found.rebound.is_none()
                && (group.is_none() || unrefreshable.is_some())
                && let Some(pp) = crate::passthrough::kept_pivot(sheet, pt)
            {
                let fields = match &group {
                    Some(g) if g.len() == 1 => kept_slicer_fields(pp, &out.slicers.fields_for(si, idx), wb.date_system),
                    _ => None,
                };
                if let Some((cache_id, x14_id)) = self.add_kept(pp, pt, wb, si, &bound, out, rels) {
                    self.table_x14_cache_ids.insert((si, idx), x14_id);
                    // The fields slicers filter it on that its kept cache can't serve.
                    let mut left = if unrefreshable.is_some() { slicer_fields_on(wb, &sheet.name, &pt.name) } else { vec![] };
                    if let Some(fields) = fields {
                        left.retain(|f| !fields.iter().any(|s| same(&s.name, f)));
                        self.slicer_info.insert((si, idx), self.infos.len());
                        self.infos.push(PivotSlicerInfo { cache_id: x14_id.unwrap_or(cache_id), fields });
                    }
                    if let Some(why) = unrefreshable
                        && !left.is_empty()
                    {
                        let on = left.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
                        out.warn(format!(
                            "PivotTable \"{}\" on sheet \"{}\" was saved as the file had it, without its slicers on {on}: {}, so it keeps its own cache, which they can't filter.",
                            pt.name,
                            sheet.name,
                            why.describe()
                        ));
                    }
                    written(out);
                    continue;
                }
            }
            if let Some(why) = unrefreshable {
                out.warn(format!(
                    "PivotTable \"{}\" on sheet \"{}\" was rebuilt from its data, without what it had that GridCraft can't save that way: {}.",
                    pt.name,
                    sheet.name,
                    why.describe()
                ));
            }
            let (n, cache_id, cache, axis_map) = match self.shared.remove(&(si, idx)) {
                Some(x) => x,
                None => {
                    let Some(x) = self.write_cache(wb, catalog, si, idx, out) else {
                        // Not rebuilt from the model: the raw parts kept for a source that can't be
                        // resolved here go back as the file had them.
                        if found.rebound.is_none() && self.write_preserved(sheet, pt, si, idx, out, rels) {
                            written(out);
                            continue;
                        }
                        match &found.rebound {
                            Some((was, now)) => {
                                not_saved(out, &format!("{was} was deleted, and {now}, which took its place, is not a range it can be built from"))
                            }
                            // A source in another workbook names it (`[Book.xlsx]Sheet!…`): it
                            // isn't taken for a sheet or name of this one.
                            None => not_saved(out, &format!("its source \"{}\" can't be found in the workbook", pt.source)),
                        }
                        continue;
                    };
                    x
                }
            };
            written(out);
            self.table_x14_cache_ids.insert((si, idx), self.built[cache].3.slicer_id);
            if !pt.calculated_items.is_empty() {
                let c = &self.built[cache].3;
                let dropped: Vec<&str> = pt
                    .calculated_items
                    .iter()
                    .filter(|ci| {
                        let name = ci.name.trim().to_lowercase();
                        !c.calculated_items.iter().any(|w| {
                            c.fields.get(w.field).is_some_and(|cf| {
                                same(&cf.name, &ci.field) && cf.items.get(w.item as usize).is_some_and(|v| label(v).trim().to_lowercase() == name)
                            })
                        })
                    })
                    .map(|ci| ci.name.as_str())
                    .collect();
                if !dropped.is_empty() {
                    out.warn(format!(
                        "PivotTable \"{}\" on sheet \"{}\": calculated item(s) {} could not be saved to the pivot cache.",
                        pt.name,
                        sheet.name,
                        dropped.join(", ")
                    ));
                }
            }
            self.tables += 1;
            let t = self.tables;
            rels.add("pivotTable", &format!("../pivotTables/pivotTable{t}.xml"));
            let mut tr = Rels::default();
            tr.add("pivotCacheDefinition", &format!("../pivotCache/pivotCacheDefinition{n}.xml"));
            out.part(&format!("xl/pivotTables/_rels/pivotTable{t}.xml.rels"), None, tr.xml().into_bytes());
            self.pending.push(Pending {
                part: format!("xl/pivotTables/pivotTable{t}.xml"),
                sheet: si,
                idx,
                renamed: None,
                cache_id,
                cache,
                axis_map,
            });
        }
    }

    /// Writes a PivotTable whose source is external or unresolvable from its preserved raw XML
    /// parts, reusing an already-written preserved cache if another table shares it.
    fn write_preserved(&mut self, sheet: &gridcraft_model::Sheet, pt: &PivotTable, si: usize, idx: usize, out: &mut Out, rels: &mut Rels) -> bool {
        let Some(p) = sheet.preserved.as_deref() else { return false };
        let Some(meta) = find_passthrough_meta(p, pt) else { return false };
        let table_key = crate::package::normalize(meta.table_part);
        let cache_key = crate::package::normalize(meta.cache_part);
        let Some(table_part) = p.parts.iter().find(|q| crate::package::normalize(&q.name) == table_key) else {
            return false;
        };
        let Some(cache_part) = p.parts.iter().find(|q| crate::package::normalize(&q.name) == cache_key) else {
            return false;
        };
        let (cache_id, n, x14_id) = if let Some(&existing) = self.preserved_caches.get(&cache_key) {
            existing
        } else {
            self.write_preserved_cache(p, cache_key, cache_part, out)
        };
        self.table_x14_cache_ids.insert((si, idx), x14_id);
        self.tables += 1;
        let t = self.tables;
        rels.add("pivotTable", &format!("../pivotTables/pivotTable{t}.xml"));
        let cache_rel_target = format!("../pivotCache/pivotCacheDefinition{n}.xml");
        let mut tr_xml = format!("{XML_DECL}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
        let mut has_cache_rel = false;
        for r in &table_part.rels {
            let is_cache = !r.external && r.rel_type.rsplit('/').next().is_some_and(|k| k.eq_ignore_ascii_case("pivotCacheDefinition"));
            if is_cache {
                let _ = write!(
                    tr_xml,
                    "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"/>",
                    esc_attr(&r.id),
                    esc_attr(&r.rel_type),
                    esc_attr(&cache_rel_target)
                );
                has_cache_rel = true;
            } else if r.external {
                let _ = write!(
                    tr_xml,
                    "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\" TargetMode=\"External\"/>",
                    esc_attr(&r.id),
                    esc_attr(&r.rel_type),
                    esc_attr(&r.target)
                );
            }
        }
        if !has_cache_rel {
            let mut tr = Rels::default();
            tr.add("pivotCacheDefinition", &cache_rel_target);
            tr_xml = tr.xml();
        } else {
            tr_xml.push_str("</Relationships>");
        }
        out.part(&format!("xl/pivotTables/_rels/pivotTable{t}.xml.rels"), None, tr_xml.into_bytes());
        let table_name = format!("xl/pivotTables/pivotTable{t}.xml");
        let ct = if table_part.content_type.is_empty() { CT_PIVOT_TABLE } else { &table_part.content_type };
        let patched_table = rewrite_preserved_pivot_table(&table_part.data, pt, cache_id);
        if let Some(name) = pivot_part_name(&patched_table) {
            self.preserved_names.push((si, name));
        }
        if !table_part.dxfs.is_empty() || !table_part.num_fmts.is_empty() {
            let patched_arc: std::sync::Arc<[u8]> = std::sync::Arc::from(patched_table);
            out.part(&table_name, Some(ct), patched_arc.to_vec());
            out.kept.queue_style_patch(&mut out.dxfs, table_name, patched_arc, table_part);
        } else {
            out.part(&table_name, Some(ct), patched_table);
        }
        true
    }

    fn write_preserved_cache(
        &mut self,
        p: &gridcraft_model::Preserved,
        cache_key: String,
        cache_part: &gridcraft_model::PreservedPart,
        out: &mut Out,
    ) -> (u32, u32, Option<u32>) {
        let n = self.caches.len() as u32 + 1;
        let cache_id = self.next_cache_id();
        if !cache_part.rels.is_empty() {
            let mut rxml = format!("{XML_DECL}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
            let mut wrote_any_rel = false;
            let mut wrote_records = false;
            let mut written_sub: HashMap<String, String> = HashMap::new();
            for r in &cache_part.rels {
                let target = if r.external {
                    Some(r.target.clone())
                } else {
                    let sub_key = crate::package::normalize(&r.target);
                    if let Some(existing) = written_sub.get(&sub_key) {
                        Some(existing.clone())
                    } else {
                        p.parts.iter().find(|q| crate::package::normalize(&q.name) == sub_key).map(|sub| {
                            let is_rec = r.rel_type.rsplit('/').next().is_some_and(|k| k.eq_ignore_ascii_case("pivotCacheRecords"));
                            let written_target = if is_rec && !wrote_records {
                                wrote_records = true;
                                let rec_file = format!("pivotCacheRecords{n}.xml");
                                let rec_part = format!("xl/pivotCache/{rec_file}");
                                let ct = if sub.content_type.is_empty() { CT_PIVOT_CACHE_REC } else { &sub.content_type };
                                out.part(&rec_part, Some(ct), sub.data.to_vec());
                                rec_file
                            } else {
                                let claimed = out.kept.claim(&sub.name);
                                let ct = if sub.content_type.is_empty() && is_rec { CT_PIVOT_CACHE_REC } else { &sub.content_type };
                                out.part(&claimed, Some(ct), sub.data.to_vec());
                                format!("/{claimed}")
                            };
                            written_sub.insert(sub_key, written_target.clone());
                            written_target
                        })
                    }
                };
                if let Some(target) = target {
                    let _ = write!(
                        rxml,
                        "<Relationship Id=\"{}\" Type=\"{}\" Target=\"{}\"{}/>",
                        esc_attr(&r.id),
                        esc_attr(&r.rel_type),
                        esc_attr(&target),
                        if r.external { " TargetMode=\"External\"" } else { "" }
                    );
                    wrote_any_rel = true;
                }
            }
            if wrote_any_rel {
                rxml.push_str("</Relationships>");
                out.part(&format!("xl/pivotCache/_rels/pivotCacheDefinition{n}.xml.rels"), None, rxml.into_bytes());
            }
        }
        let cache_name = format!("xl/pivotCache/pivotCacheDefinition{n}.xml");
        let ct = if cache_part.content_type.is_empty() { CT_PIVOT_CACHE_DEF } else { &cache_part.content_type };
        out.part(&cache_name, Some(ct), cache_part.data.to_vec());
        out.kept.queue_style_patch(&mut out.dxfs, cache_name, cache_part.data.clone(), cache_part);
        let x14_id = crate::pivot::x14_pivot_cache_id(&cache_part.data);
        if let Some(id) = x14_id
            && !self.reserved.contains(&id)
        {
            self.reserved.push(id);
        }
        self.caches.push((cache_id, format!("pivotCache/pivotCacheDefinition{n}.xml")));
        self.preserved_caches.insert(cache_key, (cache_id, n, x14_id));
        (cache_id, n, x14_id)
    }

    /// Writes a kept PivotTable `pp` (`pt` as it is now) as the file had it, and adds the sheet's
    /// relationship to it. Its cache's source is written as `bound` says when the file's would no
    /// longer read back to what it stands for. A cache written already is shared only while the
    /// source written for this PivotTable is the very same: a PivotTable whose kept cache needs
    /// another source gets a copy of it with that source and its own cache id. Returns the cache's
    /// id; `None`, with a warning, when it can't be kept (nothing is written).
    #[allow(clippy::too_many_arguments)]
    fn add_kept(
        &mut self,
        pp: &gridcraft_model::PreservedPivot,
        pt: &PivotTable,
        wb: &Workbook,
        si: usize,
        bound: &BoundSource,
        out: &mut Out,
        rels: &mut Rels,
    ) -> Option<(u32, Option<u32>)> {
        let sheet_name = wb.sheet(si).map_or("", |s| s.name.as_str());
        // A renamed PivotTable isn't written beside a PivotChart that still names it as it was.
        if !same(&pt.name, &pp.table.name) && pivot_named_elsewhere(wb, sheet_name, &pp.table.name) {
            out.warn(format!(
                "PivotTable \"{}\" on sheet \"{sheet_name}\" can't be saved as the file had it: a PivotChart still names it \"{}\".",
                pt.name, pp.table.name
            ));
            return None;
        }
        let source = match bound {
            BoundSource::Text | BoundSource::Hidden(_) => None,
            // The source as read: the kept cache holds the attributes it was read from.
            BoundSource::Name { original: true, .. } if pt.source.trim() == pp.table.source.trim() => None,
            b => source_attrs(wb, b),
        };
        let key = (pp.cache.clone(), source.clone());
        let written = self.kept_by_source.get(&key).and_then(|&i| self.kept.get(i)).cloned();
        let n = written.as_ref().map_or_else(|| self.next_cache_id(), |(n, _, _)| *n);
        let mut kept = match crate::passthrough::kept_pivot_out(pp, pt, n, written.is_none(), source.as_deref(), out) {
            Ok(k) => k,
            Err(why) => {
                let sheet = wb.sheet(si).map_or("", |s| s.name.as_str());
                out.warn(format!("PivotTable \"{}\" on sheet \"{sheet}\" can't be saved as the file had it: {why}.", pp.table.name));
                return None;
            }
        };
        let (cache_part, x14_id) = match written {
            Some((_, part, x14_id)) => (part, x14_id),
            None => {
                let has_x14 = pp
                    .parts
                    .iter()
                    .find(|p| crate::package::normalize(&p.name) == pp.cache)
                    .and_then(|p| crate::pivot::x14_pivot_cache_id(&p.data))
                    .is_some();
                let x14_id = has_x14.then_some(n);
                let part = crate::passthrough::write_pivot_cache(pp, &mut kept, out)?;
                self.kept_by_source.insert(key, self.kept.len());
                self.kept.push((n, part.clone(), x14_id));
                (part, x14_id)
            }
        };
        self.tables += 1;
        let t = self.tables;
        rels.add("pivotTable", &format!("../pivotTables/pivotTable{t}.xml"));
        if let Some(name) = pivot_part_name(&kept.table_xml) {
            self.preserved_names.push((si, name));
        }
        crate::passthrough::write_pivot_table(pp, &format!("xl/pivotTables/pivotTable{t}.xml"), kept, &cache_part, out);
        Some((n, x14_id))
    }

    /// Writes PivotTable `idx` of sheet `si`, made from consolidation ranges or scenarios, from
    /// its modelled cache. A consolidation range that no longer resolves is refused, as for a worksheet source.
    fn add_cached(&mut self, wb: &Workbook, si: usize, idx: usize, cached: &PivotCachedSource, out: &mut Out, rels: &mut Rels) {
        let Some(sheet) = wb.sheet(si) else { return };
        let Some(pt) = sheet.pivots.get(idx) else { return };
        let (source_type, source_xml) = match &cached.kind {
            PivotCacheKind::Scenario => ("scenario", String::new()),
            PivotCacheKind::Consolidation(c) => match consolidation_xml(wb, si, c) {
                Ok(xml) => ("consolidation", xml),
                Err(text) => {
                    out.warn(format!(
                        "PivotTable \"{}\" on sheet \"{}\" was not saved: its source \"{text}\" can't be found in the workbook.",
                        pt.name, sheet.name
                    ));
                    return;
                }
            },
        };
        if cached.records.as_ref().is_some_and(|rs| {
            (rs.len() as u64).saturating_mul(cached.fields.len() as u64) > MAX_RECORD_CELLS || rs.iter().any(|r| r.len() != cached.fields.len())
        }) {
            out.warn(format!(
                "PivotTable \"{}\" on sheet \"{}\" was not saved: its records exceed the limit or don't match its fields.",
                pt.name, sheet.name
            ));
            return;
        }
        let mut cache = cached_cache(cached, pt, si, source_type, source_xml, wb.date_system);
        let axis_map: AxisMap = pt
            .rows
            .iter()
            .chain(&pt.columns)
            .map(|f| (f.date_group == PivotDateGroup::None).then(|| cache.fields.iter().position(|c| same(&c.name, &f.source_col))).flatten())
            .collect();
        let n = self.caches.len() as u32 + 1;
        let cache_id = self.next_cache_id();
        let rec_rid = cache.records.as_ref().map(|(count, xml)| {
            let mut r = Rels::default();
            let rid = r.add("pivotCacheRecords", &format!("pivotCacheRecords{n}.xml"));
            out.part(&format!("xl/pivotCache/_rels/pivotCacheDefinition{n}.xml.rels"), None, r.xml().into_bytes());
            let s = format!("{XML_DECL}<pivotCacheRecords xmlns=\"{NS_MAIN}\" xmlns:r=\"{NS_REL}\" count=\"{count}\">{xml}</pivotCacheRecords>");
            out.part(&format!("xl/pivotCache/pivotCacheRecords{n}.xml"), Some(CT_PIVOT_CACHE_REC), s.into_bytes());
            rid
        });
        let cache_part = format!("xl/pivotCache/pivotCacheDefinition{n}.xml");
        let xml = cache_xml(&cache, rec_rid.as_deref(), wb.date_system, false, Some((cached, &mut out.num_fmts)));
        out.part(&cache_part, Some(CT_PIVOT_CACHE_DEF), xml.into_bytes());
        cache.records = None;
        self.caches.push((cache_id, format!("pivotCache/pivotCacheDefinition{n}.xml")));
        self.table_x14_cache_ids.insert((si, idx), cache.slicer_id);
        self.tables += 1;
        let t = self.tables;
        rels.add("pivotTable", &format!("../pivotTables/pivotTable{t}.xml"));
        let table_part = format!("xl/pivotTables/pivotTable{t}.xml");
        if let Some(why) = pt.import.unrefreshable {
            // Keep the original report definition but use the regenerated cache, whose
            // consolidation ranges have followed sheet repairs and edits to the workbook.
            if let Some(pp) = sheet.preserved.as_deref().and_then(|p| p.pivots.iter().find(|pp| pp.table.id == pt.id))
                && let Ok(kept) = crate::passthrough::kept_pivot_out(pp, pt, cache_id, false, None, out)
            {
                self.preserved_names.push((si, pt.name.clone()));
                crate::passthrough::write_pivot_table(pp, &table_part, kept, &cache_part, out);
                return;
            }
            out.warn(format!(
                "PivotTable \"{}\" on sheet \"{}\" was saved without what GridCraft couldn't keep: {}.",
                pt.name,
                sheet.name,
                why.describe()
            ));
        }
        let b = self.built.len();
        self.built.push((n, cache_id, false, cache));
        let mut tr = Rels::default();
        tr.add("pivotCacheDefinition", &format!("../pivotCache/pivotCacheDefinition{n}.xml"));
        out.part(&format!("xl/pivotTables/_rels/pivotTable{t}.xml.rels"), None, tr.xml().into_bytes());
        self.pending.push(Pending { part: table_part, sheet: si, idx, renamed: None, cache_id, cache: b, axis_map });
    }

    /// Writes the cache of PivotTable `idx` on sheet `si` (shared with the PivotTables its
    /// slicers connect, which are recorded in `shared`); returns `(part_num, cache_id, index in
    /// built, the table's axis map)`.
    fn write_cache(&mut self, wb: &Workbook, catalog: &Workbook, si: usize, idx: usize, out: &mut Out) -> Option<(u32, u32, usize, AxisMap)> {
        let group = out.slicers.cache_group(si, idx).unwrap_or_else(|| vec![(si, idx)]);
        let members: Vec<((usize, usize), &PivotTable)> =
            group.iter().filter_map(|&(gs, gp)| Some(((gs, gp), wb.sheet(gs)?.pivots.get(gp)?))).collect();
        let slicer_fields = out.slicers.fields_for(si, idx);
        let tables: Vec<(&PivotTable, usize)> = members.iter().map(|((gs, _), pt)| (*pt, *gs)).collect();
        let (mut cache, maps) = build_cache(wb, catalog, &tables, &slicer_fields)?;
        // A refresh on open would recompute a Distinct Count field as Count (the file format has
        // no distinct count), so such a PivotTable opens showing the values on the sheet. So does
        // one read with losses and rebuilt here (edited, so its parts aren't kept): the rebuild
        // lacks what was lost, and a refresh would replace the report Excel saved.
        let refresh_on_load = !members.iter().any(|(_, pt)| pt.import.losses || pt.values.iter().any(|v| v.func == PivotFunc::DistinctCount));
        if cache.slicer_fields.is_empty()
            && members.len() == 1
            && let Some((b, &(n, cache_id, _, _))) = self
                .built
                .iter()
                .enumerate()
                .find(|(_, (_, _, r, existing))| *r == refresh_on_load && existing.slicer_fields.is_empty() && cache_compatible(existing, &cache))
        {
            return Some((n, cache_id, b, maps.into_iter().next()?));
        }
        let n = self.caches.len() as u32 + 1;
        let cache_id = self.next_cache_id();
        if cache.slicer_id.is_some() || !cache.slicer_fields.is_empty() {
            cache.slicer_id = Some(cache_id);
        }
        if !cache.slicer_fields.is_empty() {
            let fields = cache
                .slicer_fields
                .iter()
                .filter_map(|&i| cache.fields.get(i))
                .map(|f| SlicerField { name: f.name.clone(), labels: f.item_labels(), keys: f.item_keys(), grouped: f.group.is_some() })
                .collect();
            for (key, _) in &members {
                self.slicer_info.insert(*key, self.infos.len());
            }
            self.infos.push(PivotSlicerInfo { cache_id, fields });
        }
        let cache_part = format!("xl/pivotCache/pivotCacheDefinition{n}.xml");
        let rec_rid = if let Some((count, xml)) = &cache.records {
            let mut r = Rels::default();
            let rid = r.add("pivotCacheRecords", &format!("pivotCacheRecords{n}.xml"));
            out.part(&format!("xl/pivotCache/_rels/pivotCacheDefinition{n}.xml.rels"), None, r.xml().into_bytes());
            let s = format!("{XML_DECL}<pivotCacheRecords xmlns=\"{NS_MAIN}\" xmlns:r=\"{NS_REL}\" count=\"{count}\">{xml}</pivotCacheRecords>");
            out.part(&format!("xl/pivotCache/pivotCacheRecords{n}.xml"), Some(CT_PIVOT_CACHE_REC), s.into_bytes());
            Some(rid)
        } else {
            None
        };
        out.part(&cache_part, Some(CT_PIVOT_CACHE_DEF), cache_xml(&cache, rec_rid.as_deref(), wb.date_system, refresh_on_load, None).into_bytes());
        cache.records = None;
        self.caches.push((cache_id, format!("pivotCache/pivotCacheDefinition{n}.xml")));
        let b = self.built.len();
        self.built.push((n, cache_id, refresh_on_load, cache));
        let mut mine = None;
        for ((key, _), map) in members.iter().zip(maps) {
            if *key == (si, idx) {
                mine = Some(map);
            } else {
                self.shared.insert(*key, (n, cache_id, b, map));
            }
        }
        Some((n, cache_id, b, mine?))
    }

    /// Slicer data of the PivotTable `idx` on sheet `si`, when it was written for a slicer.
    pub fn slicer_info(&self, si: usize, idx: usize) -> Option<&PivotSlicerInfo> {
        self.slicer_info.get(&(si, idx)).and_then(|&i| self.infos.get(i))
    }

    /// Whether PivotTable `idx` on sheet `si` was emitted, and its written
    /// `x14:pivotCacheDefinition/@pivotCacheId` (when the written cache carries an x14 extension).
    pub fn table_x14_cache_id(&self, si: usize, idx: usize) -> Option<Option<u32>> {
        self.table_x14_cache_ids.get(&(si, idx)).copied()
    }

    /// Adds the workbook relationships to the caches; returns the `<pivotCaches>` element (empty
    /// when there are none).
    pub fn workbook_xml(&self, wb_rels: &mut Rels) -> String {
        if self.caches.is_empty() && self.kept.is_empty() && self.kept_entries.is_empty() {
            return String::new();
        }
        let mut caches: Vec<(u32, String)> =
            self.caches.iter().cloned().chain(self.kept.iter().map(|(id, part, _)| (*id, format!("/{part}")))).collect();
        caches.sort_by_key(|(id, _)| *id);
        let mut s = String::from("<pivotCaches>");
        s.push_str(&self.kept_entries);
        for (id, target) in &caches {
            let rid = wb_rels.add("pivotCacheDefinition", target);
            let _ = write!(s, "<pivotCache cacheId=\"{id}\" r:id=\"{rid}\"/>");
        }
        s.push_str("</pivotCaches>");
        s
    }

    /// Number formats used by value fields (to be registered in the styles part).
    pub fn number_formats(&self, wb: &Workbook) -> Vec<String> {
        let mut v = Vec::new();
        for p in &self.pending {
            if let Some(pt) = wb.sheet(p.sheet).and_then(|s| s.pivots.get(p.idx)) {
                let fields = pt.rows.iter().chain(pt.columns.iter()).filter_map(|f| f.number_format.as_ref());
                for f in pt.values.iter().filter_map(|v| v.number_format.as_ref()).chain(fields) {
                    if f.builtin_id().is_none() && !v.iter().any(|s| s == f.as_str()) {
                        v.push(f.as_str().to_owned());
                    }
                }
            }
        }
        v
    }

    /// Allocate unique workbook names for the modeled tables that will actually be written.
    /// Opaque tables keep their names. Only unambiguous renamed sources can rebind a chart.
    pub fn assign_names(&mut self, wb: &Workbook) -> PivotRenames {
        if self.pending.is_empty() {
            return HashMap::new();
        }
        let mut names = Names::default();
        let mut originals = HashMap::new();
        let mut block = |si, name: &str| {
            names.block(name);
            originals.insert((si, name.to_lowercase()), None);
        };
        for (si, sheet) in wb.sheets.iter().enumerate() {
            let Some(kept) = &sheet.preserved else { continue };
            // Raw snapshots of modeled tables are written only through the pivot writer;
            // the preserved names it emitted are already recorded below.
            let snapshots: HashSet<_> = kept
                .elements
                .iter()
                .filter(|e| e.slot == crate::passthrough::SLOT_PIVOT_PASSTHROUGH)
                .filter_map(|e| parse_passthrough_meta(&e.xml))
                .map(|m| crate::package::normalize(m.table_part))
                .collect();
            for part in kept
                .parts
                .iter()
                .filter(|p| p.content_type == CT_PIVOT_TABLE && (snapshots.is_empty() || !snapshots.contains(&crate::package::normalize(&p.name))))
            {
                if let Some(name) = pivot_part_name(&part.data) {
                    block(si, &name);
                }
            }
        }
        for (si, name) in &self.preserved_names {
            block(*si, name);
        }
        if let Some(kept) = &wb.preserved {
            for part in kept.parts.iter().filter(|p| p.content_type.eq_ignore_ascii_case(CT_PIVOT_TABLE)) {
                if let Some(name) = pivot_part_name(&part.data) {
                    names.block(&name);
                }
            }
        }
        let original = |p: &Pending| &wb.sheets[p.sheet].pivots[p.idx].name;
        for p in &self.pending {
            names.reserve(original(p));
        }
        let mut default_id = 1;
        for p in &mut self.pending {
            let name = original(p);
            if name.trim().is_empty() {
                p.renamed = Some(loop {
                    let name = format!("PivotTable{default_id}");
                    default_id += 1;
                    if let Entry::Vacant(entry) = names.used.entry(name.to_lowercase()) {
                        entry.insert(true);
                        break name;
                    }
                });
            } else {
                if let Cow::Owned(renamed) = names.claim(Cow::Borrowed(name), true) {
                    p.renamed = Some(renamed);
                }
                originals.entry((p.sheet, name.to_lowercase())).and_modify(|name| *name = None).or_insert_with(|| p.renamed.clone());
            }
        }
        originals.into_iter().filter_map(|(key, name)| Some((key, name?))).collect()
    }

    pub fn renamed_table(&self, si: usize, idx: usize) -> Option<&str> {
        self.pending.binary_search_by_key(&(si, idx), |p| (p.sheet, p.idx)).ok().and_then(|i| self.pending[i].renamed.as_deref())
    }

    /// Writes the PivotTable parts. `fmt_id` maps a number format to its styles id.
    pub fn finish(self, wb: &Workbook, out: &mut Out, fmt_id: &dyn Fn(&NumFmt) -> Option<u32>) {
        for p in &self.pending {
            let pt = &wb.sheets[p.sheet].pivots[p.idx];
            let (_, _, _, cache) = &self.built[p.cache];
            let xml = table_xml(pt, p.renamed.as_deref().unwrap_or(&pt.name), p.cache_id, cache, &p.axis_map, fmt_id);
            out.part(&p.part, Some(CT_PIVOT_TABLE), xml.into_bytes());
        }
    }
}

/// Reads only the root of a kept table; its records and item lists can be large.
fn pivot_part_name(xml: &[u8]) -> Option<String> {
    use quick_xml::events::Event;

    let xml = crate::xml::to_utf8(xml);
    let mut reader = quick_xml::Reader::from_reader(xml.as_ref());
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) | Event::Empty(e) => {
                let attr = e.try_get_attribute("name").ok()??;
                return attr.normalized_value(quick_xml::XmlVersion::Explicit1_0).ok().map(|v| crate::xml::decode_xstring(&v));
            }
            Event::Eof => return None,
            _ => {}
        }
    }
}

/// How a save writes a PivotTable's source ([`bound_source`]).
#[derive(Clone, Debug, PartialEq)]
enum BoundSource {
    /// Not bound: from its text.
    Text,
    /// `worksheetSource name` (with `sheet`), which reads back to the definition. `original`: the
    /// source text as it is; `read_attrs`: supported attributes from that same input source.
    Name {
        name: String,
        sheet: Option<String>,
        original: bool,
        read_attrs: Option<gridcraft_model::WorksheetSourceAttrs>,
        data: Option<(usize, RangeRef)>,
    },
    /// The definition's range, `r` on the `si`th sheet: no name form reads back to it (another
    /// definition of the same name hides it).
    Range { si: usize, r: RangeRef, fallback: bool },
    /// No representation preserves the source.
    Hidden(&'static str),
}

/// Checks the source against the emitted catalog, while resolving the intended data in `wb`.
fn bound_source(wb: &Workbook, catalog: &Workbook, pt: &PivotTable, host: usize, found: &FoundSource<'_>) -> BoundSource {
    const CONFLICT: BoundSource = BoundSource::Hidden("cannot be represented by the saved definitions or as an equivalent range");
    let range = |si, r, fallback| {
        let Some(sheet) = catalog.sheet(si) else { return CONFLICT };
        let text = format!("{}!{}", gridcraft_core::quote_sheet(&sheet.name), crate::write::abs_range(&r));
        if catalog.bind_pivot_source(&text, host).0.is_none() && resolve_source(catalog, wb, &text, host, 0) == Some((si, r)) {
            BoundSource::Range { si, r, fallback }
        } else {
            CONFLICT
        }
    };
    let def = match found.source {
        PivotSource::Name { name, .. } => name.uid,
        PivotSource::Table { sheet, table } => wb.sheets[sheet].tables[table].uid,
        PivotSource::Text(text) => {
            if pt.binding.unresolved(text) {
                return if catalog.bind_pivot_source(text, host).0.is_some()
                    || wb.bind_pivot_source(text, host).0.is_some()
                    || resolve_source(wb, wb, text, host, 0).is_some()
                    || resolve_source(catalog, wb, text, host, 0).is_some()
                {
                    BoundSource::Hidden("was unresolved on import but would acquire a definition")
                } else {
                    BoundSource::Text
                };
            }
            // App-created sources use native text semantics, not the import binder.
            let Some((si, r)) = resolve_source(wb, wb, text, host, 0) else { return BoundSource::Text };
            let t = text.trim().trim_start_matches('=').trim();
            if wb.name(t, host).is_some_and(|n| n.scope.is_some()) && wb.table(t).is_none() {
                return range(si, r, false);
            }
            let binding = wb.bind_pivot_source(t, host);
            if binding.0.is_some() {
                let probe = PivotTable { source: t.into(), binding, ..Default::default() };
                if let Ok(named) = wb.pivot_source(&probe, host)
                    && bound_range(wb, wb, &named) == Some((si, r))
                {
                    let chosen = bound_source(wb, catalog, pt, host, &named);
                    if matches!(chosen, BoundSource::Name { .. }) {
                        return chosen;
                    }
                }
            }
            return range(si, r, false);
        }
    };
    let data = bound_range(wb, wb, found);
    // Binding identity alone is insufficient: the emitted name formula may find a different
    // dependency (a sanitized table, an omitted name, or a generated slicer cache name).
    let same_data = |b: &gridcraft_model::Binding| {
        let probe = PivotTable { source: b.text.clone(), binding: gridcraft_model::SourceBinding(Some(b.clone()), None), ..Default::default() };
        let Ok(projected) = catalog.pivot_source(&probe, host) else { return false };
        bound_range(catalog, wb, &projected) == data
            && (data.is_some()
                || match (&found.source, &projected.source) {
                    (PivotSource::Name { name: a, from: x }, PivotSource::Name { name: b, from: y }) => {
                        same_name_dependencies(wb, catalog, (a, *x), (b, *y), 0, &mut std::collections::HashSet::new())
                    }
                    _ => false,
                })
    };
    match catalog.saved_source(&pt.source, host, def, data.map(|(si, _)| si), same_data) {
        SavedSource::Name { name, sheet, original } => {
            let read_as = pt.binding.0.as_ref().and_then(|b| b.read_as.as_ref());
            let read_attrs = read_as.filter(|(text, _)| original && *text == pt.source).map(|(_, attrs)| attrs.clone());
            BoundSource::Name { name, sheet, original, read_attrs, data }
        }
        SavedSource::Range => data.map_or(CONFLICT, |(si, r)| range(si, r, true)),
    }
}

/// A kept cache can reference formulas that native refresh cannot evaluate (for example,
/// OFFSET). Preserve them only if their name and table dependencies survive the projection.
fn same_name_dependencies(
    wb: &Workbook,
    catalog: &Workbook,
    original: (&gridcraft_model::DefinedName, usize),
    projected: (&gridcraft_model::DefinedName, usize),
    depth: usize,
    seen: &mut std::collections::HashSet<(u64, usize)>,
) -> bool {
    use gridcraft_formula::Expr;

    let ((a, x), (b, y)) = (original, projected);
    if a.uid.get() != b.uid.get() || x != y || a.formula.trim_start_matches('=') != b.formula.trim_start_matches('=') {
        return false;
    }
    let key = (a.uid.get(), x);
    if !seen.insert(key) {
        return true;
    }
    if depth == 32 {
        return false;
    }
    let Ok(expr) = gridcraft_formula::parse(&a.formula) else { return false };
    fn lookup<'a>(book: &'a Workbook, text: &str, host: usize) -> Option<&'a gridcraft_model::DefinedName> {
        let (sheet, bare) = gridcraft_core::split_sheet(text);
        match sheet {
            Some(s) => book.sheet_index(&s).and_then(|i| book.name(bare, i)),
            None => book.name(bare, host),
        }
    }
    let table =
        |book: &Workbook, text: &str| book.table(text).map(|(s, t)| (s, book.sheets[s].tables[t].uid.get(), table_range(&book.sheets[s].tables[t])));
    let mut unchanged = true;
    expr.walk(&mut |expr| {
        if !unchanged {
            return;
        }
        let text = match expr {
            Expr::Name(text) | Expr::Call(text, _) => text,
            Expr::Struct(r) => {
                unchanged = table(wb, &r.table) == table(catalog, &r.table);
                return;
            }
            _ => return,
        };
        unchanged = table(wb, text) == table(catalog, text)
            && match (lookup(wb, text, x), lookup(catalog, text, y)) {
                (Some(a), Some(b)) => same_name_dependencies(wb, catalog, (a, a.scope.unwrap_or(x)), (b, b.scope.unwrap_or(y)), depth + 1, seen),
                (None, None) => true,
                _ => false,
            };
    });
    unchanged
}

/// The sheet and range (header row included) of the definition a bound source stands for.
fn bound_range(wb: &Workbook, cells: &Workbook, found: &FoundSource<'_>) -> Option<(usize, RangeRef)> {
    match found.source {
        PivotSource::Text(_) => None,
        PivotSource::Table { sheet, table } => Some((sheet, table_range(wb.sheet(sheet)?.tables.get(table)?)?)),
        PivotSource::Name { name, from } => resolve_source(wb, cells, &name.formula, from, 1),
    }
}

/// The attributes of the `worksheetSource` a bound source is written as; `None` for one written
/// from its text, or that can't be written.
fn source_attrs(wb: &Workbook, bound: &BoundSource) -> Option<String> {
    match bound {
        BoundSource::Name { read_attrs: Some(attrs), .. } => {
            let mut xml = format!("name=\"{}\"", esc_attr(&attrs.name));
            if let Some(sheet) = &attrs.sheet {
                let _ = write!(xml, " sheet=\"{}\"", esc_attr(sheet));
            }
            if let Some(reference) = &attrs.reference {
                let _ = write!(xml, " ref=\"{}\"", esc_attr(reference));
            }
            Some(xml)
        }
        BoundSource::Name { name, sheet: Some(sheet), .. } => {
            Some(format!("name=\"{}\" sheet=\"{}\"", esc_attr(name), esc_attr(&crate::xml::encode_xstring(sheet))))
        }
        BoundSource::Name { name, sheet: None, .. } => Some(format!("name=\"{}\"", esc_attr(name))),
        BoundSource::Range { si, r, .. } => Some(range_source_attrs(&wb.sheet(*si)?.name, *r)),
        BoundSource::Text | BoundSource::Hidden(_) => None,
    }
}

/// Resolves the source of `pt`, a PivotTable on the `host`th sheet, to (sheet, range including
/// the header row, worksheetSource XML): the definition it stands for
/// ([`Workbook::pivot_source`]), written as [`bound_source`] says, or its text when it is bound
/// to none.
fn resolve_pivot(wb: &Workbook, catalog: &Workbook, pt: &PivotTable, host: usize) -> Option<(usize, RangeRef, String)> {
    let found = wb.pivot_source(pt, host).ok()?;
    let bound = bound_source(wb, catalog, pt, host, &found);
    let (si, r) = match &bound {
        BoundSource::Range { si, r, .. } => (*si, *r),
        BoundSource::Name { data, .. } => (*data)?,
        BoundSource::Text | BoundSource::Hidden(_) => return None,
    };
    let attrs = source_attrs(wb, &bound)?;
    Some((si, r, format!("<worksheetSource {attrs}/>")))
}

/// The source range of table `tb` (header row included, totals row not); `None` for a table
/// without a header row.
fn table_range(tb: &gridcraft_model::Table) -> Option<RangeRef> {
    if !tb.header_row {
        return None;
    }
    let end_row = tb.range.end.row.saturating_sub(tb.totals_row as u32).max(tb.range.start.row);
    Some(RangeRef::new(tb.range.start, CellRef::new(end_row, tb.range.end.col)))
}

/// Resolves source text using native refresh's lookup rules, without formatting XML.
pub(crate) fn resolve_source(wb: &Workbook, cells: &Workbook, text: &str, default_sheet: usize, depth: u32) -> Option<(usize, RangeRef)> {
    let t = text.trim().trim_start_matches('=').trim();
    if t.is_empty() || depth > 4 {
        return None;
    }
    if let Some((si, ti)) = wb.table(t) {
        return Some((si, table_range(wb.sheet(si)?.tables.get(ti)?)?));
    }
    let (sheet, body) = gridcraft_core::split_sheet(t);
    if let Some(r) = RangeRef::parse(body) {
        let si = match &sheet {
            Some(n) => wb.sheet_index(n)?,
            None => default_sheet,
        };
        let r = if r.is_full_cols() || r.is_full_rows() { r.intersection(&cells.sheet(si)?.used_range()?)? } else { r };
        return Some((si, r));
    }
    match sheet {
        // `Data!rData`: the name of sheet `Data` only (`worksheetSource name sheet`), never a
        // same-named one of the workbook or of the PivotTable's sheet.
        Some(s) => {
            let scope = wb.sheet_index(&s)?;
            let n = wb.name_in_scope(body, Some(scope))?;
            resolve_source(wb, cells, &n.formula, scope, depth + 1)
        }
        None => {
            let n = wb.name(t, default_sheet)?;
            resolve_source(wb, cells, &n.formula, default_sheet, depth + 1)
        }
    }
}

fn range_source_attrs(sheet: &str, r: RangeRef) -> String {
    format!("ref=\"{}\" sheet=\"{}\"", r.a1(), esc_attr(&crate::xml::encode_xstring(sheet)))
}

struct PassthroughPivotMeta<'a> {
    pivot_id: u32,
    table_part: &'a str,
    cache_part: &'a str,
    external_source: bool,
    orig_source: &'a str,
}

fn parse_passthrough_meta(xml: &str) -> Option<PassthroughPivotMeta<'_>> {
    let mut it = xml.splitn(5, '\t');
    let pivot_id = it.next()?.parse::<u32>().ok()?;
    let table_part = it.next()?;
    let cache_part = it.next()?;
    let external_source = it.next()? == "1";
    let orig_source = it.next()?;
    Some(PassthroughPivotMeta { pivot_id, table_part, cache_part, external_source, orig_source })
}

fn find_passthrough_meta<'a>(p: &'a gridcraft_model::Preserved, pt: &PivotTable) -> Option<PassthroughPivotMeta<'a>> {
    p.elements
        .iter()
        .filter(|e| e.slot == crate::passthrough::SLOT_PIVOT_PASSTHROUGH)
        .filter_map(|e| parse_passthrough_meta(&e.xml))
        .find(|m| m.pivot_id == pt.id && m.orig_source == pt.source)
}

fn has_external_preserved(sheet: &gridcraft_model::Sheet, pt: &PivotTable) -> bool {
    sheet.preserved.as_deref().and_then(|p| find_passthrough_meta(p, pt)).is_some_and(|m| m.external_source)
}

/// Whether [`PivotWriter::add_sheet`] will emit a PivotTable part for `wb.sheets[si].pivots[idx]`.
pub(crate) fn will_write_pivot(wb: &Workbook, catalog: Option<&Workbook>, si: usize, idx: usize) -> bool {
    let Some(sheet) = wb.sheet(si) else { return false };
    let Some(pt) = sheet.pivots.get(idx) else { return false };
    if let Some(cached) = &pt.cached {
        if let PivotCacheKind::Consolidation(c) = &cached.kind
            && consolidation_xml(wb, si, c).is_err()
        {
            return false;
        }
        if cached.records.as_ref().is_some_and(|rs| {
            (rs.len() as u64).saturating_mul(cached.fields.len() as u64) > MAX_RECORD_CELLS || rs.iter().any(|r| r.len() != cached.fields.len())
        }) {
            return false;
        }
        return true;
    }
    let has_preserved_parts = || {
        let Some(p) = sheet.preserved.as_deref() else { return false };
        let Some(meta) = find_passthrough_meta(p, pt) else { return false };
        let tk = crate::package::normalize(meta.table_part);
        let ck = crate::package::normalize(meta.cache_part);
        p.parts.iter().any(|q| crate::package::normalize(&q.name) == tk) && p.parts.iter().any(|q| crate::package::normalize(&q.name) == ck)
    };
    if has_external_preserved(sheet, pt) && has_preserved_parts() {
        return true;
    }
    let Some(catalog) = catalog else { return false };
    let Ok(found) = wb.pivot_source(pt, si) else { return false };
    let bound = bound_source(wb, catalog, pt, si, &found);
    if matches!(bound, BoundSource::Hidden(_)) {
        return false;
    }
    if found.rebound.is_none() && crate::passthrough::kept_pivot(sheet, pt).is_some() {
        return true;
    }
    if let Some((src_si, r, _)) = resolve_pivot(wb, catalog, pt, si)
        && r.count() <= MAX_SOURCE_CELLS
        && wb.sheet(src_si).is_some()
    {
        return true;
    }
    found.rebound.is_none() && has_preserved_parts()
}

/// Whether a PivotChart names the PivotTable `name` of sheet `sheet_name`: a chart of the model (a
/// kept chart part goes back only while its chart is as read) or a chart part kept as the file
/// had it (a kept chart sheet's).
fn pivot_named_elsewhere(wb: &Workbook, sheet_name: &str, name: &str) -> bool {
    let names_it = |link: &str| {
        let link = link.trim();
        let link = link.strip_prefix('[').and_then(|r| r.split_once(']')).map_or(link, |(_, rest)| rest);
        let (sheet, table) = gridcraft_core::split_sheet(link);
        same(table, name) && sheet.is_none_or(|s| same(&s, sheet_name))
    };
    let kept_link = |data: &[u8]| -> Option<String> {
        if !data.windows(b"pivotSource".len()).any(|w| w == b"pivotSource") {
            return None;
        }
        let root = crate::xml::parse(data).ok()?;
        Some(root.child("pivotSource")?.child("name")?.text.clone())
    };
    wb.sheets.iter().flat_map(|s| s.charts.iter()).filter_map(|c| c.pivot.as_deref()).any(names_it)
        || wb
            .sheets
            .iter()
            .filter_map(|s| s.preserved.as_deref())
            .chain(wb.preserved.as_deref())
            .flat_map(|p| p.parts.iter())
            .filter_map(|part| kept_link(&part.data))
            .any(|link| names_it(&link))
}

/// Rewrites a preserved `<pivotTableDefinition>` XML part via `craft_xml` so its `cacheId`,
/// `name`, and `<location ref="..."/>` stay in sync with the workbook model (e.g. after row
/// insertions, moves, or renames).
pub(crate) fn rewrite_preserved_pivot_table(data: &[u8], pt: &PivotTable, new_id: u32) -> Vec<u8> {
    let Ok(mut root) = craft_xml::parse(data) else {
        return data.to_vec();
    };
    if !root.is(craft_xml::Local("pivotTableDefinition")) {
        return data.to_vec();
    }
    root.set_attr("cacheId", new_id);
    if !pt.name.is_empty() {
        root.set_attr("name", crate::xml::encode_xstring(&pt.name));
    }
    if let Some(loc_el) = root.child_mut(craft_xml::Local("location")) {
        let orig_loc = loc_el.attr("ref").and_then(|r| RangeRef::parse(&r.replace('$', "")));
        let new_loc = match (pt.last_range, orig_loc) {
            (Some(lr), Some(orig)) if lr.end.row < pt.anchor.row || lr.end.col < pt.anchor.col => {
                let dr = orig.end.row.saturating_sub(orig.start.row);
                let dc = orig.end.col.saturating_sub(orig.start.col);
                RangeRef::new(pt.anchor, CellRef::new(pt.anchor.row.saturating_add(dr), pt.anchor.col.saturating_add(dc)))
            }
            (Some(lr), _) => RangeRef::new(pt.anchor, CellRef::new(lr.end.row.max(pt.anchor.row), lr.end.col.max(pt.anchor.col))),
            (None, Some(orig)) => {
                let dr = orig.end.row.saturating_sub(orig.start.row);
                let dc = orig.end.col.saturating_sub(orig.start.col);
                RangeRef::new(pt.anchor, CellRef::new(pt.anchor.row.saturating_add(dr), pt.anchor.col.saturating_add(dc)))
            }
            (None, None) => RangeRef::new(pt.anchor, pt.anchor),
        };
        loc_el.set_attr("ref", new_loc.a1());
    }
    let mut out = String::with_capacity(data.len() + 32);
    out.push_str(XML_DECL);
    root.write_xml(&mut out);
    out.into_bytes()
}

fn header_text(v: &Value) -> String {
    match v {
        Value::Empty => String::new(),
        v => label(v).trim().to_string(),
    }
}

/// Whether a slicer on `field` of `pt` can be written: the PivotTable's cache can be built and its
/// source has the field. A PivotTable GridCraft can't refresh is saved with its kept cache
/// ([`PivotWriter::add_sheet`]), which must list the field's items for the slicer; one that isn't
/// saved (its source is gone or can't be written) has no cache for a slicer at all.
pub(crate) fn slicer_field_ok(wb: &Workbook, catalog: &Workbook, pt: &PivotTable, pivot_sheet: usize, field: &str) -> bool {
    if pt.import.unrefreshable.is_some()
        && let Some(sheet) = wb.sheet(pivot_sheet)
        && let Some(pp) = crate::passthrough::kept_pivot(sheet, pt)
    {
        let Ok(found) = wb.pivot_source(pt, pivot_sheet) else { return false };
        if matches!(bound_source(wb, catalog, pt, pivot_sheet, &found), BoundSource::Hidden(_)) {
            return false;
        }
        if found.rebound.is_none() {
            return kept_slicer_fields(pp, std::slice::from_ref(&field.to_string()), wb.date_system).is_some();
        }
    }
    let Some((si, r, _)) = resolve_pivot(wb, catalog, pt, pivot_sheet) else { return false };
    let Some(sh) = wb.sheet(si) else { return false };
    r.count() <= MAX_SOURCE_CELLS && (r.start.col..=r.end.col).any(|c| same(&header_text(&sh.value(CellRef::new(r.start.row, c)).scalar()), field))
}

/// The slicer fields `fields` as the kept cache of `pp` lists them: each a source field with its
/// shared items, or the groups of its date grouping (what a slicer cache's `<i x>` indices refer
/// to, and the labels the reader took the slicer's selection in). `None` when the cache has no
/// slicer id (`x14:pivotCacheDefinition pivotCacheId`) or one of them isn't such a field (it has
/// another grouping, no items, or is not in the cache).
fn kept_slicer_fields(pp: &gridcraft_model::PreservedPivot, fields: &[String], sys: DateSystem) -> Option<Vec<SlicerField>> {
    let part = pp.parts.iter().find(|p| crate::package::normalize(&p.name) == pp.cache)?;
    let x = crate::xml::parse(&part.data).ok()?;
    x.child("extLst")?.kids("ext").flat_map(|e| e.kids("x14:pivotCacheDefinition")).find_map(|d| d.attr_u32("pivotCacheId"))?;
    let cache_fields = x.child("cacheFields")?;
    let label_keys = |items: &crate::xml::El, group: Option<PivotDateGroup>| -> (Vec<String>, Vec<String>) {
        items
            .children
            .iter()
            .map(|e| {
                let (l, v) = super::read::item_label_val_el(e, sys);
                let k = match group {
                    Some(g) => {
                        gridcraft_model::pivot_date_group_key(g, &l).unwrap_or_else(|| gridcraft_model::pivot_item_key(sys, &v, PivotDateGroup::None))
                    }
                    None => gridcraft_model::pivot_item_key(sys, &v, PivotDateGroup::None),
                };
                (l, k)
            })
            .unzip()
    };
    fields
        .iter()
        .map(|name| {
            let f = cache_fields.kids("cacheField").find(|f| f.attr("name").is_some_and(|n| same(n, name)))?;
            if !f.flag("databaseField", true) {
                return None;
            }
            let (labels, keys, grouped) = match f.child("fieldGroup") {
                None => {
                    let (labels, keys) = label_keys(f.child("sharedItems")?, None);
                    (labels, keys, false)
                }
                // The date groupings the reader takes a slicer's selection in (`slicer_labels`).
                Some(g) => {
                    let by = match g.child("rangePr")?.attr("groupBy")? {
                        "years" => PivotDateGroup::Years,
                        "quarters" => PivotDateGroup::Quarters,
                        "months" => PivotDateGroup::Months,
                        "days" => PivotDateGroup::Days,
                        _ => return None,
                    };
                    let (labels, keys) = label_keys(g.child("groupItems")?, Some(by));
                    (labels, keys, true)
                }
            };
            (!labels.is_empty()).then(|| SlicerField { name: name.clone(), labels, keys, grouped })
        })
        .collect()
}

/// The fields the PivotTable slicers of the workbook that name the PivotTable `name` on sheet
/// `sheet` filter, each once.
fn slicer_fields_on<'a>(wb: &'a Workbook, sheet: &str, name: &str) -> Vec<&'a str> {
    let mut fields: Vec<&str> = Vec::new();
    for sl in wb.sheets.iter().flat_map(|s| &s.slicers) {
        if let gridcraft_model::SlicerSource::Pivot { pivots, field, .. } = &sl.source
            && pivots.iter().any(|p| same(&p.sheet, sheet) && same(&p.name, name))
            && !fields.iter().any(|f| same(f, field))
        {
            fields.push(field);
        }
    }
    fields
}

/// Whether the PivotTables `members` (sheet, index) can be written with one pivot cache, as the
/// PivotTables a slicer connects must be: they have the same source (written the same way) and
/// the same calculated fields (a cache's calculated fields are read back into each of its
/// tables), and a date-grouped field (which a cache groups for all its tables) has the same base
/// grouping (the finest level, on the axes or by the filters) in every table that uses it,
/// `slicer_fields` counting as used by all.
pub(crate) fn can_share(wb: &Workbook, catalog: &Workbook, members: &[(usize, usize)], slicer_fields: &[String]) -> bool {
    let pts: Vec<(&PivotTable, usize)> = members.iter().filter_map(|&(si, pi)| Some((wb.sheet(si)?.pivots.get(pi)?, si))).collect();
    // A PivotTable GridCraft can't refresh keeps its own cache: it shares none.
    let has_custom_group = |pt: &PivotTable| pt.rows.iter().chain(&pt.columns).any(|f| f.numeric_group.is_some() || !f.manual_groups.is_empty());
    if pts.len() != members.len() || (pts.len() > 1 && pts.iter().any(|(pt, _)| pt.import.unrefreshable.is_some() || has_custom_group(pt))) {
        return false;
    }
    let mut source: Option<(usize, RangeRef, String)> = None;
    for (pt, si) in &pts {
        let Some(here) = resolve_pivot(wb, catalog, pt, *si) else { return false };
        if source.as_ref().is_some_and(|x| *x != here) {
            return false;
        }
        source = Some(here);
    }
    // The base grouping a table gives a column: `None` if any usage requires the base column to
    // stay non-date-grouped (ungrouped/numeric/manual/calculated-item, or a slicer without any
    // axis/filter date grouping), else the finest date grouping across axes, filters, and
    // `values[*].base_field`; for a slicer column, across the axes and filters only (finer
    // `base_field` levels are derived fields, as [`build_cache`] writes them).
    let base = |pt: &PivotTable, col: &str| -> Option<PivotDateGroup> {
        let finer = |g: PivotDateGroup, cur: Option<PivotDateGroup>| Some(cur.map_or(g, |c| if g.coarseness() < c.coarseness() { g } else { c }));
        let mut has_none = false;
        let mut finest: Option<PivotDateGroup> = None;
        let mut finest_axis_or_filter: Option<PivotDateGroup> = None;
        let mut push = |g: PivotDateGroup, from_axis_or_filter: bool| {
            if g == PivotDateGroup::None {
                has_none = true;
            } else {
                if from_axis_or_filter {
                    finest_axis_or_filter = finer(g, finest_axis_or_filter);
                }
                finest = finer(g, finest);
            }
        };
        for f in pt.rows.iter().chain(pt.columns.iter()).filter(|f| same(&f.source_col, col)) {
            push(f.date_group, true);
        }
        for f in pt.filters.iter().filter(|f| same(&f.source_col, col)) {
            push(pt.filter_group(f), true);
        }
        for bf in pt.values.iter().filter_map(|v| v.base_field.as_ref()).filter(|bf| same(&bf.source_col, col)) {
            push(bf.date_group, false);
        }
        if pt.calculated_items.iter().any(|ci| same(&ci.field, col)) {
            has_none = true;
        }
        if slicer_fields.iter().any(|f| same(f, col)) {
            if finest_axis_or_filter.is_none() {
                has_none = true;
            }
            finest = finest_axis_or_filter;
        }
        if has_none { Some(PivotDateGroup::None) } else { finest }
    };
    let uses = |pt: &PivotTable, col: &str| base(pt, col).is_some() || slicer_fields.iter().any(|f| same(f, col));
    for (pt, _) in &pts {
        let cols = pt
            .rows
            .iter()
            .chain(pt.columns.iter())
            .map(|f| &f.source_col)
            .chain(pt.filters.iter().map(|f| &f.source_col))
            .chain(pt.values.iter().filter_map(|v| v.base_field.as_ref().map(|bf| &bf.source_col)));
        for col in cols {
            let want = base(pt, col);
            if want.is_some_and(|g| g != PivotDateGroup::None) && pts.iter().any(|(o, _)| uses(o, col) && base(o, col) != want) {
                return false;
            }
        }
    }
    let num_groups = |pt: &PivotTable| -> Vec<(String, (u64, u64, u64))> {
        let mut v: Vec<(String, (u64, u64, u64))> =
            pt.rows
                .iter()
                .chain(pt.columns.iter())
                .filter_map(|f| f.numeric_group.map(|ng| (f.source_col.to_lowercase(), (ng.start.to_bits(), ng.end.to_bits(), ng.step.to_bits()))))
                .chain(pt.filters.iter().filter_map(|f| {
                    f.numeric_group.map(|ng| (f.source_col.to_lowercase(), (ng.start.to_bits(), ng.end.to_bits(), ng.step.to_bits())))
                }))
                .collect();
        v.sort();
        v.dedup();
        v
    };
    let first_num = pts.first().map(|(pt, _)| num_groups(pt)).unwrap_or_default();
    if !pts.iter().all(|(pt, _)| num_groups(pt) == first_num) {
        return false;
    }
    type ManualGroupSig = (String, String, Vec<(String, Vec<String>)>);
    let manual_sig = |col: &str, cap: Option<&str>, groups: &[PivotManualGroup]| -> ManualGroupSig {
        let mut gs: Vec<(String, Vec<String>)> = groups
            .iter()
            .map(|g| {
                let mut items: Vec<String> = g.items.iter().map(|i| i.to_lowercase()).collect();
                items.sort();
                (g.name.to_lowercase(), items)
            })
            .collect();
        gs.sort();
        (col.to_lowercase(), cap.unwrap_or("").to_lowercase(), gs)
    };
    let manual_groups = |pt: &PivotTable| -> Vec<ManualGroupSig> {
        let mut v: Vec<ManualGroupSig> = pt
            .rows
            .iter()
            .chain(pt.columns.iter())
            .filter(|f| !f.manual_groups.is_empty())
            .map(|f| manual_sig(&f.source_col, f.caption.as_deref(), &f.manual_groups))
            .chain(
                pt.filters
                    .iter()
                    .filter(|f| !f.manual_groups.is_empty())
                    .map(|f| manual_sig(&f.source_col, f.field_caption.as_deref(), &f.manual_groups)),
            )
            .collect();
        v.sort();
        v.dedup();
        v
    };
    let first_manual = pts.first().map(|(pt, _)| manual_groups(pt)).unwrap_or_default();
    if !pts.iter().all(|(pt, _)| manual_groups(pt) == first_manual) {
        return false;
    }
    let formula = |f: &str| f.trim().trim_start_matches('=').trim().to_lowercase();
    let calc = |pt: &PivotTable| -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = pt.calculated_fields.iter().map(|cf| (cf.name.trim().to_lowercase(), formula(&cf.formula))).collect();
        v.sort();
        v.dedup_by(|a, b| a.0 == b.0);
        v
    };
    let calc_items = |pt: &PivotTable| -> Vec<(String, String, String)> {
        let mut v: Vec<(String, String, String)> =
            pt.calculated_items.iter().map(|ci| (ci.field.trim().to_lowercase(), ci.name.trim().to_lowercase(), formula(&ci.formula))).collect();
        v.sort();
        v.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        v
    };
    let first = pts.first().map(|(pt, _)| calc(pt)).unwrap_or_default();
    let first_items = pts.first().map(|(pt, _)| calc_items(pt)).unwrap_or_default();
    pts.iter().all(|(pt, _)| calc(pt) == first && calc_items(pt) == first_items)
}

fn collect_axis_maps(fields: &mut [CField], tables: &[(&PivotTable, usize)]) -> (Vec<AxisMap>, Vec<PendingManual>) {
    let find = |fields: &[CField], name: &str| fields.iter().position(|f| f.col.is_some() && same(&f.name, name));
    let mut axis_maps: Vec<AxisMap> = Vec::with_capacity(tables.len());
    let mut pending_manual: Vec<PendingManual> = Vec::new();
    for (ti, (pt, _)) in tables.iter().enumerate() {
        let mut axis_map: AxisMap = Vec::with_capacity(pt.rows.len() + pt.columns.len());
        let mut on_axis = HashSet::new();
        for (pos, pf) in pt.rows.iter().chain(pt.columns.iter()).enumerate() {
            let Some(b) = find(fields, &pf.source_col) else {
                axis_map.push(None);
                continue;
            };
            if !pf.manual_groups.is_empty() {
                fields[b].itemized = true;
                let name = pf.caption.clone().unwrap_or_else(|| format!("{}2", pf.source_col));
                pending_manual.push(PendingManual {
                    axis_slot: Some((ti, pos)),
                    base: b,
                    name,
                    groups: pf.manual_groups.clone(),
                    fmt: pf.number_format.clone(),
                });
                axis_map.push(None);
                continue;
            }
            let grouped = if pf.date_group != PivotDateGroup::None {
                fields.iter().position(|f| {
                    f.group.as_ref().is_some_and(|g| g.base == b && matches!(g.kind, GroupKind::Date { by, .. } if by == pf.date_group))
                })
            } else if let Some(ng) = pf.numeric_group {
                fields.iter().position(|f| f.group.as_ref().is_some_and(|g| g.base == b && matches!(g.kind, GroupKind::Numeric(x) if x == ng)))
            } else {
                None
            };
            let i = grouped.unwrap_or(b);
            let first = on_axis.insert(i);
            if first && fields[i].group.is_none() {
                fields[i].itemized = true;
            }
            axis_map.push(first.then_some(i));
        }
        axis_maps.push(axis_map);
        for f in &pt.filters {
            let on_axis = pt.rows.iter().chain(pt.columns.iter()).any(|a| same(&a.source_col, &f.source_col));
            if !f.manual_groups.is_empty()
                && let Some(b) = find(fields, &f.source_col)
                && !pending_manual.iter().any(|pm| pm.base == b && pm.groups == f.manual_groups)
            {
                fields[b].itemized = true;
                let name = f.field_caption.clone().unwrap_or_else(|| format!("{}2", f.source_col));
                pending_manual.push(PendingManual { axis_slot: None, base: b, name, groups: f.manual_groups.clone(), fmt: None });
            }
            if !on_axis
                && let Some(i) = find(fields, &f.source_col)
                && let Some(cf) = fields.get_mut(i)
            {
                cf.itemized = true;
            }
        }
        for v in &pt.values {
            if matches!(v.base_item, Some(PivotBaseItem::Item(_)))
                && let Some(bf) = &v.base_field
                && bf.date_group == PivotDateGroup::None
                && let Some(i) = find(fields, &bf.source_col)
                && let Some(cf) = fields.get_mut(i)
                && cf.group.is_none()
            {
                cf.itemized = true;
            }
        }
        for ci in &pt.calculated_items {
            if let Some(i) = find(fields, &ci.field)
                && let Some(cf) = fields.get_mut(i)
                && cf.group.is_none()
            {
                cf.itemized = true;
            }
        }
    }
    (axis_maps, pending_manual)
}

/// The cache of `tables` (PivotTable, its sheet), which [`can_share`] one, and each table's axis
/// map. `slicer_fields`: fields slicers filter, which need shared items.
fn build_cache(wb: &Workbook, catalog: &Workbook, tables: &[(&PivotTable, usize)], slicer_fields: &[String]) -> Option<(Cache, Vec<AxisMap>)> {
    let (first, pivot_sheet) = tables.first()?;
    let (si, r, source_xml) = resolve_pivot(wb, catalog, first, *pivot_sheet)?;
    if r.count() > MAX_SOURCE_CELLS {
        return None;
    }
    let sh = wb.sheet(si)?;
    let (mut fields, rows) = source_fields_and_rows(sh, r);
    let find = |fields: &[CField], name: &str| fields.iter().position(|f| f.col.is_some() && same(&f.name, name));

    // How dates are grouped, by the axis fields, filters (a filtered field in no area keeps its
    // grouping), and value `base_field` references: per base column, the base field takes the
    // finest grouping and coarser ones become extra (non-database) fields chained through `par`,
    // unless the base column must remain non-date-grouped (ungrouped/numeric/manual/calc-item, or
    // a slicer-filtered column with no axis/filter date grouping), in which case all date levels
    // are emitted as derived `databaseField="0"` cacheFields referencing the base column. A slicer
    // filters the base field's own items, so a slicer column the axes or filters date-group keeps
    // their finest level; a finer level only a `base_field` names is derived instead.
    let mut used: Vec<(&str, PivotDateGroup)> = Vec::new();
    let mut derived: Vec<(&str, PivotDateGroup)> = Vec::new();
    for (pt, _) in tables {
        used.extend(pt.rows.iter().chain(pt.columns.iter()).map(|f| (f.source_col.as_str(), f.date_group)));
        used.extend(pt.filters.iter().map(|f| (f.source_col.as_str(), pt.filter_group(f))));
        for bf in pt.values.iter().filter_map(|v| v.base_field.as_ref()) {
            let below_slicer_level = bf.date_group != PivotDateGroup::None
                && slicer_date_level(tables, slicer_fields, &bf.source_col).is_some_and(|lvl| bf.date_group.coarseness() < lvl.coarseness());
            if below_slicer_level {
                derived.push((bf.source_col.as_str(), bf.date_group));
            } else {
                used.push((bf.source_col.as_str(), bf.date_group));
            }
        }
    }
    let has_axis_or_filter_date = |col: &str| {
        tables.iter().any(|(pt, _)| {
            pt.rows.iter().chain(pt.columns.iter()).any(|f| same(&f.source_col, col) && f.date_group != PivotDateGroup::None)
                || pt.filters.iter().any(|f| same(&f.source_col, col) && pt.filter_group(f) != PivotDateGroup::None)
        })
    };
    let keep_base_ungrouped: Vec<&str> = tables
        .iter()
        .flat_map(|(pt, _)| pt.calculated_items.iter().map(|ci| ci.field.as_str()))
        .chain(slicer_fields.iter().map(String::as_str).filter(|col| !has_axis_or_filter_date(col)))
        .collect();
    apply_date_groupings(&mut fields, &used, &keep_base_ungrouped, &derived, wb.date_system);
    apply_numeric_groupings(&mut fields, tables);
    let (mut axis_maps, pending_manual) = collect_axis_maps(&mut fields, tables);
    let slicer_idx: Vec<usize> = slicer_fields.iter().filter_map(|n| find(&fields, n)).collect();
    for &i in &slicer_idx {
        if let Some(f) = fields.get_mut(i) {
            f.itemized = true;
        }
    }
    for f in fields.iter_mut() {
        if f.col.is_some() && (f.group.is_some() || f.stats.strings()) {
            f.itemized = true;
        }
    }
    // Shared items, in order of first appearance.
    for &row in &rows {
        for f in fields.iter_mut().filter(|f| f.itemized) {
            let c = r.start.col + f.col.unwrap_or(0);
            let v = sh.value(CellRef::new(row, c)).scalar();
            let k = key(&v);
            if !f.index.contains_key(&k) && f.items.len() < MAX_ITEMS {
                f.index.insert(k, f.items.len() as u32);
                f.items.push(v);
            }
        }
    }
    populate_numeric_group_items(&mut fields);
    materialize_manual_groups(wb, sh, r, &mut fields, &mut axis_maps, pending_manual);
    // Records snapshot.
    let db_fields = fields.iter().filter(|f| f.col.is_some()).count() as u64;
    let records = if (rows.len() as u64).saturating_mul(db_fields) <= MAX_RECORD_CELLS {
        let mut s = String::new();
        for &row in &rows {
            s.push_str("<r>");
            for f in fields.iter().filter(|f| f.col.is_some()) {
                let c = r.start.col + f.col.unwrap_or(0);
                let v = sh.value(CellRef::new(row, c)).scalar();
                if f.itemized
                    && let Some(i) = f.index.get(&key(&v))
                {
                    let _ = write!(s, "<x v=\"{i}\"/>");
                    continue;
                }
                s.push_str(&item_xml(&v, wb.date_system, f.is_date_grouped()));
            }
            s.push_str("</r>");
        }
        Some((rows.len() as u64, s))
    } else {
        None
    };
    // Calculated fields come after the database and grouping fields.
    for cf in tables.iter().flat_map(|(pt, _)| pt.calculated_fields.iter()) {
        let f = cf.formula.trim();
        let f = f.strip_prefix('=').unwrap_or(f).trim();
        if cf.name.trim().is_empty() || f.is_empty() || fields.iter().any(|x| same(&x.name, &cf.name)) {
            continue;
        }
        fields.push(CField {
            name: cf.name.clone(),
            col: None,
            stats: Stats::default(),
            items: vec![],
            index: HashMap::new(),
            itemized: false,
            group: None,
            formula: Some(f.to_string()),
        });
    }
    // Calculated items: appended to their database field's shared items after records are encoded
    // (so source records never index into calculated items).
    let mut calculated_items: Vec<CCalcItem> = Vec::new();
    let mut seen_calc_items: HashSet<(usize, String)> = HashSet::new();
    for ci in tables.iter().flat_map(|(pt, _)| pt.calculated_items.iter()) {
        let name = ci.name.trim();
        let f = ci.formula.trim();
        let f = f.strip_prefix('=').unwrap_or(f).trim();
        if name.is_empty() || f.is_empty() {
            continue;
        }
        let Some(fi) = find(&fields, &ci.field) else { continue };
        if fields[fi].group.is_some() {
            continue;
        }
        let lower = name.to_lowercase();
        if !seen_calc_items.insert((fi, lower.clone())) {
            continue;
        }
        if fields[fi].items.iter().any(|v| label(v).trim().to_lowercase() == lower) || fields[fi].items.len() >= MAX_ITEMS {
            continue;
        }
        let item_idx = fields[fi].items.len() as u32;
        let val = Value::text(name);
        fields[fi].stats.add(&val);
        fields[fi].items.push(val);
        calculated_items.push(CCalcItem { field: fi, item: item_idx, formula: f.to_string() });
    }
    Some((
        Cache {
            cache_id: first.cache_id.0,
            source_type: "worksheet",
            source_sheet: si,
            source_range: r,
            fields,
            calculated_items,
            source_xml,
            records,
            slicer_fields: slicer_idx,
            slicer_id: tables.iter().any(|(pt, _)| pt.had_x14_cache_id.0).then_some(0),
        },
        axis_maps,
    ))
}

/// The `consolidation` element of `c`, the consolidation of a PivotTable on the `host`th sheet
/// (ECMA-376 Part 1 §18.10.1.21): each range as `ref` and `sheet`, or a defined name as `name`
/// (with `sheet` for a sheet's name). Err(the range's text) for a range that doesn't resolve.
fn consolidation_xml(wb: &Workbook, host: usize, c: &PivotConsolidation) -> Result<String, String> {
    let mut s = String::from("<consolidation");
    if !c.auto_page {
        s.push_str(" autoPage=\"0\"");
    }
    s.push('>');
    if !c.pages.is_empty() {
        let _ = write!(s, "<pages count=\"{}\">", c.pages.len());
        for page in &c.pages {
            let _ = write!(s, "<page count=\"{}\">", page.len());
            for item in page {
                let _ = write!(s, "<pageItem name=\"{}\"/>", cached_attr(item));
            }
            s.push_str("</page>");
        }
        s.push_str("</pages>");
    }
    let _ = write!(s, "<rangeSets count=\"{}\">", c.ranges.len());
    for r in &c.ranges {
        let text = r.source.trim().trim_start_matches('=').trim();
        if resolve_source(wb, wb, text, host, 0).is_none() {
            return Err(r.source.clone());
        }
        s.push_str("<rangeSet");
        for (k, item) in r.items.iter().enumerate() {
            if let Some(i) = item {
                let _ = write!(s, " i{}=\"{i}\"", k + 1);
            }
        }
        let (sheet, body) = gridcraft_core::split_sheet(text);
        match RangeRef::parse(&body.replace('$', "")) {
            Some(range) => {
                let sheet = sheet.map_or_else(|| wb.sheet(host).map_or(String::new(), |s| s.name.clone()), |s| s.to_string());
                let _ = write!(s, " ref=\"{}\" sheet=\"{}\"", range.a1(), cached_attr(&sheet));
            }
            None => {
                let _ = write!(s, " name=\"{}\"", cached_attr(body));
                if let Some(sheet) = sheet {
                    let _ = write!(s, " sheet=\"{}\"", cached_attr(&sheet));
                }
            }
        }
        s.push_str("/>");
    }
    s.push_str("</rangeSets></consolidation>");
    Ok(s)
}

/// The cache of a PivotTable `pt` on the `si`th sheet made from consolidation ranges or scenarios,
/// written from the model's cache `cached`: every field with its shared items in the model's
/// order, and the records (an `<x>` for a value that is one of its field's shared items).
fn cached_cache(cached: &PivotCachedSource, pt: &PivotTable, si: usize, source_type: &'static str, source_xml: String, sys: DateSystem) -> Cache {
    let mut fields: Vec<CField> = cached
        .fields
        .iter()
        .enumerate()
        .map(|(k, f)| {
            let mut stats = Stats::default();
            for v in &f.items {
                stats.add(v);
            }
            CField {
                name: f.name.clone(),
                col: Some(k as u32),
                stats,
                items: f.items.clone(),
                index: HashMap::new(),
                itemized: !f.items.is_empty(),
                group: None,
                formula: None,
            }
        })
        .collect();
    let records = cached.records.as_ref().filter(|_| cached.options.save_data != Some(false)).map(|records| {
        let index: Vec<_> = cached
            .fields
            .iter()
            .map(|f| {
                let mut idx = HashMap::new();
                for (i, v) in f.items.iter().enumerate() {
                    idx.entry(cached_key(v, f.item_dates.get(&i).map(AsRef::as_ref))).or_insert(i);
                }
                idx
            })
            .collect();
        let mut s = String::new();
        for (row, rec) in records.iter().enumerate() {
            let dates = cached.record_dates.get(&row);
            s.push_str("<r>");
            for (col, (v, f)) in rec.iter().zip(&mut fields).enumerate() {
                f.stats.add(v);
                let date = dates.and_then(|d| d.get(&col)).map(AsRef::as_ref);
                match index[col].get(&cached_key(v, date)) {
                    Some(i) => {
                        let _ = write!(s, "<x v=\"{i}\"/>");
                    }
                    None => write_cached_item(&mut s, v, date, sys),
                }
            }
            s.push_str("</r>");
        }
        (records.len() as u64, s)
    });
    Cache {
        cache_id: pt.cache_id.0,
        source_type,
        source_sheet: si,
        source_range: RangeRef::default(),
        fields,
        calculated_items: vec![],
        source_xml,
        records,
        slicer_fields: vec![],
        slicer_id: None,
    }
}

#[derive(PartialEq, Eq, Hash)]
enum CachedKey<'a> {
    Date(&'a str),
    Text(&'a str),
    Other(Key),
}

fn cached_key<'a>(v: &'a Value, date: Option<&'a str>) -> CachedKey<'a> {
    match (v, date) {
        (_, Some(date)) => CachedKey::Date(date),
        (Value::Text(t), _) => CachedKey::Text(t),
        _ => CachedKey::Other(key(v)),
    }
}

fn cached_attr(text: &str) -> String {
    esc_attr(&crate::xml::encode_xstring(text))
}

fn write_cached_item(s: &mut String, v: &Value, date: Option<&str>, sys: DateSystem) {
    if let Some(date) = date {
        let _ = write!(s, "<d v=\"{}\"/>", esc_attr(date));
    } else if let Value::Text(t) = v {
        let _ = write!(s, "<s v=\"{}\"/>", cached_attr(t));
    } else if let Value::Number(n) = v
        && n.is_finite()
    {
        let _ = write!(s, "<n v=\"{n}\"/>");
    } else {
        s.push_str(&item_xml(v, sys, false));
    }
}

fn group_items(sys: DateSystem, by: PivotDateGroup, start: f64, end: f64) -> Vec<String> {
    let mut v = vec![format!("<{}", mdy(sys, start))];
    match by {
        PivotDateGroup::Years => {
            let y0 = datetime_from_serial(sys, start).map(|d| d.year).unwrap_or(1900);
            let y1 = datetime_from_serial(sys, end - 1.0).map(|d| d.year).unwrap_or(y0).max(y0);
            for y in y0..=y1.min(y0 + 10_000) {
                v.push(y.to_string());
            }
        }
        PivotDateGroup::Quarters => v.extend((1..=4).map(|q| format!("Qtr{q}"))),
        PivotDateGroup::Months => v.extend(MONTHS.iter().map(ToString::to_string)),
        PivotDateGroup::Days | PivotDateGroup::None => {
            const DAYS: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            for (m, n) in MONTHS.iter().zip(DAYS) {
                for d in 1..=n {
                    v.push(format!("{d}-{m}"));
                }
            }
        }
    }
    v.push(format!(">{}", mdy(sys, end)));
    v
}

/// A cache value element (`<n>`, `<s>`, `<m>`…); `date` writes numbers as `<d>`.
fn item_xml(v: &Value, sys: DateSystem, date: bool) -> String {
    match v {
        Value::Empty => "<m/>".into(),
        Value::Number(n) if !n.is_finite() => item_xml(&Value::Error(gridcraft_core::CellError::Num), sys, date),
        Value::Number(n) => {
            if date && let Some(d) = iso(sys, *n) {
                return format!("<d v=\"{d}\"/>");
            }
            format!("<n v=\"{}\"/>", crate::xml::num(*n))
        }
        Value::Text(t) => format!("<s v=\"{}\"/>", esc_attr(t)),
        Value::Bool(b) => format!("<b v=\"{}\"/>", u8::from(*b)),
        Value::Error(e) => format!("<e v=\"{}\"/>", esc_attr(e.as_str())),
        Value::Array(_) => item_xml(&v.scalar(), sys, date),
    }
}

fn optional_bool(s: &mut String, name: &str, value: Option<bool>) {
    if let Some(v) = value {
        let _ = write!(s, " {name}=\"{}\"", u8::from(v));
    }
}

fn write_imported_shared_attrs(s: &mut String, st: &gridcraft_model::PivotSharedItems) {
    for (name, value) in [
        ("containsSemiMixedTypes", st.semi_mixed),
        ("containsNonDate", st.non_date),
        ("containsDate", st.date),
        ("containsString", st.string),
        ("containsBlank", st.blank),
        ("containsMixedTypes", st.mixed),
        ("containsNumber", st.number),
        ("containsInteger", st.integer),
        ("longText", st.long_text),
    ] {
        optional_bool(s, name, value);
    }
    for (name, value) in [("minValue", st.min_value), ("maxValue", st.max_value)] {
        if let Some(v) = value {
            let _ = write!(s, " {name}=\"{v}\"");
        }
    }
    for (name, value) in [("minDate", &st.min_date), ("maxDate", &st.max_date)] {
        if let Some(v) = value {
            let _ = write!(s, " {name}=\"{}\"", esc_attr(v));
        }
    }
}

fn write_cached_options(s: &mut String, cached: &PivotCachedSource, has_records: bool) {
    let o = &cached.options;
    optional_bool(s, "refreshOnLoad", o.refresh_on_load);
    optional_bool(s, "enableRefresh", o.enable_refresh);
    optional_bool(s, "invalid", o.invalid);
    optional_bool(s, "upgradeOnRefresh", o.upgrade_on_refresh);
    if let Some(limit) = o.missing_items_limit {
        let _ = write!(s, " missingItemsLimit=\"{limit}\"");
    }
    if has_records {
        optional_bool(s, "saveData", o.save_data);
    } else if let Some(count) = o.unsaved_record_count {
        let _ = write!(s, " recordCount=\"{count}\"");
    }
}

fn write_field_group(s: &mut String, g: &Group, sys: DateSystem) {
    s.push_str("<fieldGroup");
    if let Some(p) = g.par {
        let _ = write!(s, " par=\"{p}\"");
    }
    let _ = write!(s, " base=\"{}\">", g.base);
    match &g.kind {
        GroupKind::Date { by, start, end } => {
            let _ = write!(s, "<rangePr groupBy=\"{}\"", group_by_name(*by));
            if let (Some(a), Some(b)) = (iso(sys, *start), iso(sys, *end)) {
                let _ = write!(s, " startDate=\"{a}\" endDate=\"{b}\"");
            }
            s.push_str("/>");
        }
        GroupKind::Numeric(ng) => {
            let _ = write!(
                s,
                "<rangePr autoStart=\"0\" autoEnd=\"0\" startNum=\"{}\" endNum=\"{}\" groupInterval=\"{}\"/>",
                crate::xml::num(ng.start),
                crate::xml::num(ng.end),
                crate::xml::num(ng.step)
            );
        }
        GroupKind::Manual { discrete } => {
            let _ = write!(s, "<discretePr count=\"{}\">", discrete.len());
            for &v in discrete {
                let _ = write!(s, "<x v=\"{v}\"/>");
            }
            s.push_str("</discretePr>");
        }
    }
    let _ = write!(s, "<groupItems count=\"{}\">", g.items.len());
    for it in &g.items {
        let _ = write!(s, "<s v=\"{}\"/>", esc_attr(it));
    }
    s.push_str("</groupItems></fieldGroup>");
}

fn cache_xml(
    c: &Cache,
    records_rid: Option<&str>,
    sys: DateSystem,
    refresh_on_load: bool,
    mut cached: Option<(&PivotCachedSource, &mut crate::styles::NumFmts)>,
) -> String {
    let mut s = format!("{XML_DECL}<pivotCacheDefinition xmlns=\"{NS_MAIN}\" xmlns:r=\"{NS_REL}\"");
    match (records_rid, &c.records) {
        (Some(rid), Some((count, _))) => {
            let _ = write!(s, " r:id=\"{rid}\" recordCount=\"{count}\"");
        }
        _ => s.push_str(" saveData=\"0\""),
    }
    if refresh_on_load {
        s.push_str(" refreshOnLoad=\"1\"");
    }
    if let Some((cached, _)) = &cached {
        write_cached_options(&mut s, cached, records_rid.is_some());
    }
    s.push_str(" refreshedBy=\"GridCraft\" createdVersion=\"6\" refreshedVersion=\"6\" minRefreshableVersion=\"3\">");
    if c.source_xml.is_empty() {
        let _ = write!(s, "<cacheSource type=\"{}\"/>", c.source_type);
    } else {
        let _ = write!(s, "<cacheSource type=\"{}\">{}</cacheSource>", c.source_type, c.source_xml);
    }
    let _ = write!(s, "<cacheFields count=\"{}\">", c.fields.len());
    for (i, f) in c.fields.iter().enumerate() {
        let mut cached_field = None;
        if let Some((cached, fmts)) = &mut cached
            && let Some(field) = cached.fields.get(i)
        {
            cached_field = Some(field);
            let _ = write!(s, "<cacheField name=\"{}\"", cached_attr(&f.name));
            if let Some(fmt) = &field.format {
                let id = fmt.builtin_id().unwrap_or_else(|| fmts.id(fmt.as_str()));
                let _ = write!(s, " numFmtId=\"{id}\"");
            }
            if field.shared.is_none() && field.items.is_empty() {
                s.push_str("/>");
                continue;
            }
        } else {
            let fmt = if f.is_date_grouped() { 14 } else { 0 };
            let _ = write!(s, "<cacheField name=\"{}\" numFmtId=\"{fmt}\"", esc_attr(&f.name));
        }
        if let Some(formula) = &f.formula {
            let _ = write!(s, " formula=\"{}\"", esc_attr(formula));
        }
        if f.col.is_none() {
            s.push_str(" databaseField=\"0\"");
        }
        s.push('>');
        let st = &f.stats;
        if f.col.is_some() {
            s.push_str("<sharedItems");
            if let Some(st) = cached_field.and_then(|f| f.shared.as_ref()) {
                write_imported_shared_attrs(&mut s, st);
            } else if f.is_date_grouped() {
                s.push_str(" containsSemiMixedTypes=\"0\" containsNonDate=\"0\" containsDate=\"1\" containsString=\"0\"");
                if let (Some(a), Some(b)) = (iso(sys, st.min), iso(sys, st.max)) {
                    let _ = write!(s, " minDate=\"{a}\" maxDate=\"{b}\"");
                }
            } else {
                if !st.strings() && !st.blank {
                    s.push_str(" containsSemiMixedTypes=\"0\"");
                }
                if !st.strings() {
                    s.push_str(" containsString=\"0\"");
                }
                if st.blank {
                    s.push_str(" containsBlank=\"1\"");
                }
                if st.kinds() > 1 {
                    s.push_str(" containsMixedTypes=\"1\"");
                }
                if st.number {
                    s.push_str(" containsNumber=\"1\"");
                    if !st.non_int {
                        s.push_str(" containsInteger=\"1\"");
                    }
                    let _ = write!(s, " minValue=\"{}\" maxValue=\"{}\"", crate::xml::num(st.min), crate::xml::num(st.max));
                }
                if st.long {
                    s.push_str(" longText=\"1\"");
                }
            }
            if f.itemized {
                let _ = write!(s, " count=\"{}\">", f.items.len());
                for (i, v) in f.items.iter().enumerate() {
                    if let Some(field) = cached_field {
                        write_cached_item(&mut s, v, field.item_dates.get(&i).map(AsRef::as_ref), sys);
                    } else {
                        s.push_str(&item_xml(v, sys, f.is_date_grouped()));
                    }
                }
                s.push_str("</sharedItems>");
            } else {
                s.push_str("/>");
            }
        }
        if let Some(g) = &f.group {
            write_field_group(&mut s, g, sys);
        }
        s.push_str("</cacheField>");
    }
    s.push_str("</cacheFields>");
    if !c.calculated_items.is_empty() {
        let _ = write!(s, "<calculatedItems count=\"{}\">", c.calculated_items.len());
        for ci in &c.calculated_items {
            let _ = write!(
                s,
                "<calculatedItem formula=\"{}\"><pivotArea cacheIndex=\"1\" outline=\"0\" fieldPosition=\"0\"><references count=\"1\"><reference field=\"{}\" count=\"1\"><x v=\"{}\"/></reference></references></pivotArea></calculatedItem>",
                esc_attr(&ci.formula),
                ci.field,
                ci.item
            );
        }
        s.push_str("</calculatedItems>");
    }
    if let Some(id) = c.slicer_id {
        let _ = write!(
            s,
            "<extLst><ext uri=\"{EXT_X14_CACHE_ID}\" xmlns:x14=\"{NS_X14}\"><x14:pivotCacheDefinition pivotCacheId=\"{id}\"/></ext></extLst>"
        );
    }
    s.push_str("</pivotCacheDefinition>");
    s
}

/// A field's `<items>` order (cache item indexes): its manual order when it isn't auto-sorted
/// (unlisted items after), else cache order.
fn written_order(labels: &[String], keys: &[String], af: Option<&PivotField>) -> Vec<usize> {
    let mut order: Vec<usize> = (0..labels.len()).collect();
    if let Some(af) = af.filter(|f| f.sort == PivotSort::None) {
        if !af.item_order_keys.is_empty() {
            let mut rank: HashMap<&str, usize> = HashMap::with_capacity(af.item_order_keys.len());
            for (r, o) in af.item_order_keys.iter().enumerate() {
                rank.entry(o.as_str()).or_insert(r);
            }
            order.sort_by_cached_key(|x| keys.get(*x).and_then(|k| rank.get(k.as_str()).copied()).unwrap_or(usize::MAX));
        } else if !af.item_order.is_empty() {
            let mut rank: HashMap<String, usize> = HashMap::with_capacity(af.item_order.len());
            for (r, o) in af.item_order.iter().enumerate() {
                rank.entry(o.to_lowercase()).or_insert(r);
            }
            order.sort_by_cached_key(|x| labels.get(*x).and_then(|l| rank.get(&l.to_lowercase()).copied()).unwrap_or(usize::MAX));
        }
    }
    order
}

fn table_xml(pt: &PivotTable, name: &str, cache_id: u32, c: &Cache, axis_map: &[Option<usize>], fmt_id: &dyn Fn(&NumFmt) -> Option<u32>) -> String {
    let find_db = |name: &str| c.fields.iter().position(|f| f.col.is_some() && same(&f.name, name));
    let row_idx: Vec<usize> = axis_map.iter().take(pt.rows.len()).filter_map(|x| *x).collect();
    let col_idx: Vec<usize> = axis_map.iter().skip(pt.rows.len()).filter_map(|x| *x).collect();
    // Filters go on the cache field holding their items: the axis field at the filter's date
    // level, else the field grouped at that level, else the base field. On a field in Rows or
    // Columns, or a hidden filter (a slicer's), they're hidden items; otherwise a page field.
    let mut hidden: HashMap<usize, &PivotFilter> = HashMap::new();
    let mut pages: Vec<(usize, &PivotFilter)> = Vec::new();
    for f in &pt.filters {
        let g = pt.filter_group(f);
        let axis_iter = pt.rows.iter().chain(pt.columns.iter());
        let level = axis_iter
            .enumerate()
            .find(|(_, a)| {
                if !same(&a.source_col, &f.source_col) {
                    return false;
                }
                if let Some(cap) = f.field_caption.as_deref() {
                    return same(a.header(), cap);
                }
                if f.numeric_group.is_some() {
                    return a.numeric_group == f.numeric_group;
                }
                if !f.manual_groups.is_empty() {
                    return a.manual_groups == f.manual_groups;
                }
                a.date_group == g && a.numeric_group.is_none() && a.manual_groups.is_empty()
            })
            .and_then(|(p, _)| axis_map.get(p).copied().flatten());
        let on_axis = level.is_some();
        let grouped = || {
            let b = find_db(&f.source_col)?;
            if let Some(ng) = f.numeric_group {
                return c
                    .fields
                    .iter()
                    .position(|cf| cf.group.as_ref().is_some_and(|gr| gr.base == b && matches!(gr.kind, GroupKind::Numeric(x) if x == ng)));
            }
            if !f.manual_groups.is_empty() {
                return c.fields.iter().position(|cf| {
                    cf.group.as_ref().is_some_and(|gr| {
                        gr.base == b
                            && matches!(gr.kind, GroupKind::Manual { .. })
                            && f.field_caption.as_deref().is_none_or(|cap| same(&cf.name, cap))
                            && f.manual_groups.iter().all(|mg| gr.items.iter().any(|it| same(it, &mg.name)))
                    })
                });
            }
            c.fields.iter().position(|cf| cf.group.as_ref().is_some_and(|gr| gr.base == b) && cf.date_group() == Some(g))
        };
        let Some(i) = level.or_else(grouped).or_else(|| find_db(&f.source_col)) else { continue };
        if on_axis || f.hidden {
            hidden.insert(i, f);
        } else if !pages.iter().any(|(j, _)| *j == i) {
            pages.push((i, f));
            hidden.insert(i, f);
        }
    }
    let find_calc = |name: &str| c.fields.iter().position(|f| f.formula.is_some() && same(&f.name, name));
    let vals: Vec<(usize, &PivotValue)> =
        pt.values.iter().filter_map(|v| find_db(&v.source_col).or_else(|| find_calc(&v.source_col)).map(|i| (i, v))).collect();

    let compact = pt.layout == PivotLayout::Compact;
    let mut s = format!(
        "{XML_DECL}<pivotTableDefinition xmlns=\"{NS_MAIN}\" name=\"{}\" cacheId=\"{cache_id}\" applyNumberFormats=\"0\" applyBorderFormats=\"0\" applyFontFormats=\"0\" applyPatternFormats=\"0\" applyAlignmentFormats=\"0\" applyWidthHeightFormats=\"1\" dataCaption=\"{}\"",
        esc_attr(&crate::xml::encode_xstring(name)),
        esc_attr(pt.data_caption.as_deref().unwrap_or("Values"))
    );
    if let Some(c) = &pt.grand_total_caption {
        let _ = write!(s, " grandTotalCaption=\"{}\"", esc_attr(c));
    }
    if let Some(c) = &pt.empty_caption {
        let _ = write!(s, " missingCaption=\"{}\"", esc_attr(c));
    }
    if let Some(c) = &pt.error_caption {
        s.push_str(" showError=\"1\"");
        if !c.is_empty() {
            let _ = write!(s, " errorCaption=\"{}\"", esc_attr(c));
        }
    }
    if !pt.preserve_formatting {
        s.push_str(" preserveFormatting=\"0\"");
    }
    s.push_str(" updatedVersion=\"6\" minRefreshableVersion=\"3\"");
    if pt.autofit_on_update {
        s.push_str(" useAutoFormatting=\"1\"");
    }
    s.push_str(" itemPrintTitles=\"1\" createdVersion=\"6\" indent=\"0\"");
    match pt.layout {
        PivotLayout::Compact => s.push_str(" outline=\"1\" outlineData=\"1\""),
        PivotLayout::Outline => s.push_str(" compact=\"0\" compactData=\"0\" outline=\"1\" outlineData=\"1\""),
        PivotLayout::Tabular => s.push_str(" compact=\"0\" compactData=\"0\""),
    }
    if pt.values_on_rows {
        s.push_str(" dataOnRows=\"1\"");
    }
    if !pt.show_headers {
        s.push_str(" showHeaders=\"0\"");
    }
    if !pt.enable_show_details {
        s.push_str(" enableDrill=\"0\"");
    }
    // `rowGrandTotals` is the grand total row below the report (Excel's "On for Columns"),
    // `colGrandTotals` the grand total column at its right ("On for Rows").
    if !pt.grand_totals_cols {
        s.push_str(" rowGrandTotals=\"0\"");
    }
    if !pt.grand_totals_rows {
        s.push_str(" colGrandTotals=\"0\"");
    }
    // A field with two or more filters needs the table to allow that, or the file asks for less.
    s.push_str(if several_filters_on_a_field(pt) { " multipleFieldFilters=\"1\"" } else { " multipleFieldFilters=\"0\"" });
    if pt.classic_layout {
        s.push_str(" gridDropZones=\"1\"");
    }
    if let Some(c) = &pt.row_header_caption {
        let _ = write!(s, " rowHeaderCaption=\"{}\"", esc_attr(c));
    }
    if let Some(c) = &pt.col_header_caption {
        let _ = write!(s, " colHeaderCaption=\"{}\"", esc_attr(c));
    }
    s.push('>');

    // Location: the body (report filters sit above it).
    let a = pt.anchor;
    let end = pt.last_range.map(|r| r.end).unwrap_or(a);
    let loc = RangeRef::new(a, CellRef::new(end.row.max(a.row), end.col.max(a.col)));
    let k = vals.len();
    // Σ Values (two or more value fields): its index among the written fields of its axis.
    let (row_map, col_map) = axis_map.split_at(pt.rows.len().min(axis_map.len()));
    let values_at = |map: &[Option<usize>], n: usize| pt.values_position.map_or(n, |p| map.iter().take(p).filter(|x| x.is_some()).count());
    let row_values = (k > 1 && pt.values_on_rows).then(|| values_at(row_map, row_idx.len()));
    let col_values = (k > 1 && !pt.values_on_rows).then(|| values_at(col_map, col_idx.len()));
    // The engine shows the Values row and the classic caption row only with field headers on.
    let values_row =
        col_idx.is_empty() && !compact && pt.show_headers && ((col_values.is_some() && pt.show_values_row) || (k == 1 && pt.classic_layout));
    let first_data_row = if col_idx.is_empty() {
        usize::from(pt.show_headers || k > 0) + usize::from(values_row)
    } else {
        usize::from(pt.show_headers) + col_idx.len() + usize::from(col_values.is_some())
    };
    let row_levels = row_idx.len() + usize::from(row_values.is_some());
    let first_data_col = if row_levels == 0 {
        0
    } else if compact {
        1
    } else {
        row_levels
    };
    // Two or more value fields in Columns alone: Excel 365 adds a `Values` caption row
    // when field headers are shown. Page-filter layouts retain their classic header row
    // unless the table explicitly hides the Values row.
    let hide_values_row = col_values.is_some() && col_idx.is_empty() && (pages.is_empty() || !pt.show_values_row) && pt.show_headers;
    let first_header_row = if !pt.show_headers && !col_idx.is_empty() { 0 } else { usize::from(!hide_values_row).min(first_data_row) };
    let _ = write!(
        s,
        "<location ref=\"{}\" firstHeaderRow=\"{first_header_row}\" firstDataRow=\"{first_data_row}\" firstDataCol=\"{first_data_col}\"",
        loc.a1()
    );
    if !pages.is_empty() {
        let _ = write!(s, " rowPageCount=\"{}\" colPageCount=\"1\"", pages.len());
    }
    s.push_str("/>");

    write_pivot_fields(&mut s, pt, c, axis_map, &row_idx, &col_idx, &pages, &vals, &hidden, fmt_id);
    axis_fields_xml(&mut s, "rowFields", &row_idx, row_values);
    axis_fields_xml(&mut s, "colFields", &col_idx, col_values);
    write_page_fields(&mut s, c, &pages);
    write_data_fields(&mut s, pt, c, &vals, (axis_map, &row_idx, &col_idx), fmt_id);
    s.push_str("<pivotTableStyleInfo");
    if !pt.style.is_empty() {
        let _ = write!(s, " name=\"{}\"", esc_attr(&pt.style));
    }
    let o = pt.style_options;
    let _ = write!(
        s,
        " showRowHeaders=\"{}\" showColHeaders=\"{}\" showRowStripes=\"{}\" showColStripes=\"{}\" showLastColumn=\"{}\"/>",
        u8::from(o.show_row_headers),
        u8::from(o.show_col_headers),
        u8::from(o.show_row_stripes),
        u8::from(o.show_col_stripes),
        u8::from(o.show_last_column),
    );
    write_filters(&mut s, pt, axis_map, &vals);
    let overridden = pt.rows.iter().chain(&pt.columns).zip(axis_map).any(|(f, i)| i.is_some() && f.subtotal.is_some_and(|own| own != pt.subtotals));
    if !pt.show_values_row || overridden {
        s.push_str("<extLst>");
        if !pt.show_values_row {
            let _ = write!(s, "<ext uri=\"{EXT_X14_TABLE}\" xmlns:x14=\"{NS_X14}\"><x14:pivotTableDefinition hideValuesRow=\"1\"/></ext>");
        }
        if overridden {
            let _ = write!(
                s,
                "<ext uri=\"{EXT_XPDL_TABLE}\" xmlns:xpdl=\"{NS_XPDL}\"><xpdl:pivotTableDefinition16 EnabledSubtotalsDefault=\"{}\"/></ext>",
                u8::from(pt.subtotals)
            );
        }
        s.push_str("</extLst>");
    }
    s.push_str("</pivotTableDefinition>");
    s
}

/// Whether a field of the PivotTable has more than one filter (`multipleFieldFilters`).
fn several_filters_on_a_field(pt: &PivotTable) -> bool {
    let fields: Vec<&str> =
        pt.label_filters.iter().map(|f| f.source_col.as_str()).chain(pt.value_filters.iter().map(|f| f.source_col.as_str())).collect();
    fields.iter().enumerate().any(|(i, a)| fields.iter().skip(i + 1).any(|b| same(a, b)))
}

/// The PivotTable's label, value and Top 10 filters (`<filters>`, ECMA-376 §18.10.1.33), each with
/// the AutoFilter form of its condition that the schema asks for; a value filter's `iMeasureFld`
/// is its value field's place among `vals`, the written data fields. A filter on a field no longer
/// in Rows or Columns, or testing a value field no longer there, isn't written: it filters nothing.
fn write_filters(s: &mut String, pt: &PivotTable, axis_map: &[Option<usize>], vals: &[(usize, &PivotValue)]) {
    let mut used: HashSet<u32> = pt.label_filters.iter().filter_map(|f| f.id).chain(pt.value_filters.iter().filter_map(|f| f.id)).collect();
    let mut high = used.iter().copied().max().unwrap_or(0);
    let mut low = 1..=u32::MAX;
    let mut id_of = |id: Option<u32>| {
        if id.is_some() {
            return id;
        }
        if let Some(next) = high.checked_add(1) {
            high = next;
            used.insert(next);
            Some(next)
        } else {
            low.find(|id| used.insert(*id))
        }
    };
    let fld_of = |col: &str| {
        let at = pt.rows.iter().chain(&pt.columns).position(|a| a.date_group == PivotDateGroup::None && same(&a.source_col, col));
        at.and_then(|p| axis_map.get(p).copied().flatten())
    };
    let before = s.len();
    let mut count = 0;
    let mut head = |s: &mut String, fld: usize, ty: &str, eval_order: Option<i32>, id: u32, name: &Option<String>, description: &Option<String>| {
        count += 1;
        if s.len() == before {
            s.push_str("<filters>");
        }
        let _ = write!(s, "<filter fld=\"{fld}\" type=\"{ty}\" evalOrder=\"{}\" id=\"{id}\"", eval_order.unwrap_or(-1));
        if let Some(n) = name {
            let _ = write!(s, " name=\"{}\"", esc_attr(n));
        }
        if let Some(d) = description {
            let _ = write!(s, " description=\"{}\"", esc_attr(d));
        }
    };
    let custom = |op: &str, val: &str| {
        if op.is_empty() { format!("<customFilter val=\"{val}\"/>") } else { format!("<customFilter operator=\"{op}\" val=\"{val}\"/>") }
    };
    let condition = |s: &mut String, and: bool, conditions: &str| {
        let and = if and { " and=\"1\"" } else { "" };
        let _ = write!(
            s,
            "><autoFilter ref=\"A1\"><filterColumn colId=\"0\"><customFilters{and}>{conditions}</customFilters></filterColumn></autoFilter></filter>"
        );
    };
    for f in &pt.label_filters {
        let Some(fld) = fld_of(&f.source_col) else { continue };
        let Some((ty, _)) = LABEL_FILTERS.iter().find(|(_, op)| *op == f.op) else { continue };
        let Some(id) = id_of(f.id) else { continue };
        head(s, fld, ty, f.eval_order, id, &f.name, &f.description);
        let v1 = esc_attr(&f.value);
        let v2 = esc_attr(f.value2.as_deref().unwrap_or_default());
        let _ = write!(s, " stringValue1=\"{v1}\"");
        if f.value2.is_some() {
            let _ = write!(s, " stringValue2=\"{v2}\"");
        }
        let (and, conditions) = match f.op {
            PivotLabelOp::Equal => (false, custom("", &v1)),
            PivotLabelOp::NotEqual => (false, custom("notEqual", &v1)),
            PivotLabelOp::BeginsWith => (false, custom("", &format!("{v1}*"))),
            PivotLabelOp::NotBeginsWith => (false, custom("notEqual", &format!("{v1}*"))),
            PivotLabelOp::EndsWith => (false, custom("", &format!("*{v1}"))),
            PivotLabelOp::NotEndsWith => (false, custom("notEqual", &format!("*{v1}"))),
            PivotLabelOp::Contains => (false, custom("", &format!("*{v1}*"))),
            PivotLabelOp::NotContains => (false, custom("notEqual", &format!("*{v1}*"))),
            PivotLabelOp::GreaterThan => (false, custom("greaterThan", &v1)),
            PivotLabelOp::GreaterThanOrEqual => (false, custom("greaterThanOrEqual", &v1)),
            PivotLabelOp::LessThan => (false, custom("lessThan", &v1)),
            PivotLabelOp::LessThanOrEqual => (false, custom("lessThanOrEqual", &v1)),
            PivotLabelOp::Between => (true, custom("greaterThanOrEqual", &v1) + &custom("lessThanOrEqual", &v2)),
            PivotLabelOp::NotBetween => (false, custom("lessThan", &v1) + &custom("greaterThan", &v2)),
        };
        condition(s, and, &conditions);
    }
    for f in &pt.value_filters {
        let Some(fld) = fld_of(&f.source_col) else { continue };
        let Some(measure) = vals.iter().position(|(_, v)| same(&v.name, &f.value_field)) else { continue };
        let Some((ty, _)) = VALUE_FILTERS.iter().find(|(_, op)| *op == f.op) else { continue };
        let Some(id) = id_of(f.id) else { continue };
        head(s, fld, ty, f.eval_order, id, &f.name, &f.description);
        let _ = write!(s, " iMeasureFld=\"{measure}\"");
        let v1 = number_to_text(f.value);
        let v2 = number_to_text(f.value2.unwrap_or_default());
        let top10 = |s: &mut String, percent: bool| {
            let top = if f.bottom { " top=\"0\"" } else { "" };
            let percent = if percent { " percent=\"1\"" } else { "" };
            let _ = write!(
                s,
                "><autoFilter ref=\"A1\"><filterColumn colId=\"0\"><top10{top}{percent} val=\"{v1}\"/></filterColumn></autoFilter></filter>"
            );
        };
        let (and, conditions) = match f.op {
            PivotValueOp::Count | PivotValueOp::Sum => {
                top10(s, false);
                continue;
            }
            PivotValueOp::Percent => {
                top10(s, true);
                continue;
            }
            PivotValueOp::Equal => (false, custom("", &v1)),
            PivotValueOp::NotEqual => (false, custom("notEqual", &v1)),
            PivotValueOp::GreaterThan => (false, custom("greaterThan", &v1)),
            PivotValueOp::GreaterThanOrEqual => (false, custom("greaterThanOrEqual", &v1)),
            PivotValueOp::LessThan => (false, custom("lessThan", &v1)),
            PivotValueOp::LessThanOrEqual => (false, custom("lessThanOrEqual", &v1)),
            PivotValueOp::Between => (true, custom("greaterThanOrEqual", &v1) + &custom("lessThanOrEqual", &v2)),
            PivotValueOp::NotBetween => (false, custom("lessThan", &v1) + &custom("greaterThan", &v2)),
        };
        condition(s, and, &conditions);
    }
    if s.len() > before {
        s.insert_str(before + "<filters".len(), &format!(" count=\"{count}\""));
        s.push_str("</filters>");
    }
}

/// The finest date level the axes or filters of `tables` group slicer column `col` by; `None`
/// when `col` isn't in `slicer_fields` or isn't date-grouped there.
fn slicer_date_level(tables: &[(&PivotTable, usize)], slicer_fields: &[String], col: &str) -> Option<PivotDateGroup> {
    if !slicer_fields.iter().any(|s| same(s, col)) {
        return None;
    }
    let mut finest: Option<PivotDateGroup> = None;
    for (pt, _) in tables {
        let axis = pt.rows.iter().chain(pt.columns.iter()).filter(|f| same(&f.source_col, col)).map(|f| f.date_group);
        let filters = pt.filters.iter().filter(|f| same(&f.source_col, col)).map(|f| pt.filter_group(f));
        for g in axis.chain(filters).filter(|g| *g != PivotDateGroup::None) {
            if finest.is_none_or(|cur| g.coarseness() < cur.coarseness()) {
                finest = Some(g);
            }
        }
    }
    finest
}

/// Appends a derived (`databaseField="0"`) date level of base column `b`, uniquely named after
/// its grouping; returns its index.
fn push_derived_date_field(fields: &mut Vec<CField>, b: usize, by: PivotDateGroup, date_system: DateSystem) -> usize {
    let st = &fields[b].stats;
    let (start, end) = (st.min.floor(), st.max.floor() + 1.0);
    let caption = group_caption(by);
    let mut name = caption.to_string();
    let mut i = 2;
    while fields.iter().any(|f| same(&f.name, &name)) {
        name = format!("{caption}{i}");
        i += 1;
    }
    fields.push(CField {
        name,
        col: None,
        stats: Stats::default(),
        items: vec![],
        index: HashMap::new(),
        itemized: false,
        group: Some(Group { kind: GroupKind::Date { by, start, end }, base: b, par: None, items: group_items(date_system, by, start, end) }),
        formula: None,
    });
    fields.len() - 1
}

/// Date-groups the cache fields: `used` levels chain from the base column (see [`build_cache`]),
/// `derived` levels are standalone derived fields off it.
fn apply_date_groupings(
    fields: &mut Vec<CField>,
    used: &[(&str, PivotDateGroup)],
    keep_base_ungrouped: &[&str],
    derived: &[(&str, PivotDateGroup)],
    date_system: DateSystem,
) {
    let find = |fields: &[CField], name: &str| fields.iter().position(|f| f.col.is_some() && same(&f.name, name));
    let groupable = |f: &CField| {
        let s = &f.stats;
        // Excel can't range-group a database field with blanks (MS-OI29500 §18.10.1.78).
        s.number
            && !s.blank
            && !s.strings()
            && datetime_from_serial(date_system, s.min).is_some()
            && datetime_from_serial(date_system, s.max).is_some()
    };
    // Base columns that must remain non-date-grouped (ungrouped/numeric/manual/calc-item/slicer).
    let mut keep_ungrouped: HashSet<usize> = HashSet::new();
    // (base column field, groupings fine → coarse)
    let mut groupings: Vec<(usize, Vec<PivotDateGroup>)> = Vec::new();
    for &(col, by) in used {
        let Some(b) = find(fields, col) else { continue };
        if by == PivotDateGroup::None {
            keep_ungrouped.insert(b);
            continue;
        }
        if !fields.get(b).is_some_and(groupable) {
            continue;
        }
        match groupings.iter_mut().find(|(x, _)| *x == b) {
            Some((_, v)) => {
                if !v.contains(&by) {
                    v.push(by);
                }
            }
            None => groupings.push((b, vec![by])),
        }
    }
    for &col in keep_base_ungrouped {
        if let Some(b) = find(fields, col) {
            keep_ungrouped.insert(b);
        }
    }
    for (b, list) in groupings.iter_mut() {
        list.sort_by_key(|g| g.coarseness());
        let keep_base = keep_ungrouped.contains(b);
        let mut prev: Option<usize> = None;
        for (k, by) in list.iter().enumerate() {
            if k == 0 && !keep_base {
                let st = &fields[*b].stats;
                let (start, end) = (st.min.floor(), st.max.floor() + 1.0);
                let group =
                    Group { kind: GroupKind::Date { by: *by, start, end }, base: *b, par: None, items: group_items(date_system, *by, start, end) };
                fields[*b].group = Some(group);
                prev = Some(*b);
                continue;
            }
            let new = push_derived_date_field(fields, *b, *by, date_system);
            if let Some(p) = prev
                && let Some(g) = fields.get_mut(p).and_then(|f| f.group.as_mut())
            {
                g.par = Some(new);
            }
            prev = Some(new);
        }
    }
    for &(col, by) in derived {
        let Some(b) = find(fields, col) else { continue };
        let present = fields.iter().any(|f| f.group.as_ref().is_some_and(|g| g.base == b) && f.date_group() == Some(by));
        if !present && fields.get(b).is_some_and(groupable) {
            push_derived_date_field(fields, b, by, date_system);
        }
    }
}

fn apply_numeric_groupings(fields: &mut [CField], tables: &[(&PivotTable, usize)]) {
    for (pt, _) in tables {
        let axis_ngs = pt.rows.iter().chain(&pt.columns).filter_map(|pf| Some((pf.source_col.as_str(), pf.numeric_group?)));
        let filter_ngs = pt.filters.iter().filter_map(|f| Some((f.source_col.as_str(), f.numeric_group?)));
        for (source_col, ng) in axis_ngs.chain(filter_ngs) {
            if !ng.is_valid() {
                continue;
            }
            let Some(b) = fields.iter().position(|f| f.col.is_some() && same(&f.name, source_col)) else { continue };
            if fields[b].group.is_none() {
                fields[b].group = Some(Group { kind: GroupKind::Numeric(ng), base: b, par: None, items: Vec::new() });
            }
        }
    }
}

struct PendingManual {
    axis_slot: Option<(usize, usize)>,
    base: usize,
    name: String,
    groups: Vec<PivotManualGroup>,
    fmt: Option<NumFmt>,
}

/// Populates numeric `<groupItems>` after scanning source items, capping full enumeration
/// to small ranges and falling back to observed buckets to prevent XML/memory blowups.
fn populate_numeric_group_items(fields: &mut [CField]) {
    const MAX_FULL_NUMERIC_GROUP_ITEMS: u64 = 256;
    const MAX_OBSERVED_NUMERIC_GROUP_ITEMS: usize = 4096;
    for f in fields {
        let Some(GroupKind::Numeric(ng)) = f.group.as_ref().map(|g| g.kind.clone()) else { continue };
        let items = if ng.bucket_count().is_some_and(|c| c <= MAX_FULL_NUMERIC_GROUP_ITEMS) {
            ng.all_labels_capped(MAX_FULL_NUMERIC_GROUP_ITEMS)
        } else {
            let mut seen = BTreeSet::new();
            for v in &f.items {
                if let Value::Number(n) = v
                    && let Some(bucket) = ng.bucket_of(*n)
                    && (seen.len() < MAX_OBSERVED_NUMERIC_GROUP_ITEMS || seen.contains(&bucket))
                {
                    seen.insert(bucket);
                }
            }
            seen.into_iter().map(|b| ng.label_of(b)).collect()
        };
        if let Some(g) = f.group.as_mut() {
            g.items = items;
        }
    }
}

/// Materializes manual item group cache fields referencing their base field's shared items via `<discretePr>`.
fn materialize_manual_groups(
    wb: &Workbook,
    sh: &gridcraft_model::Sheet,
    r: RangeRef,
    fields: &mut Vec<CField>,
    axis_maps: &mut [AxisMap],
    pending_manual: Vec<PendingManual>,
) {
    for pm in pending_manual {
        let mut name = pm.name;
        let mut suffix = 2usize;
        while fields.iter().any(|f| same(&f.name, &name)) {
            name = format!("{}{suffix}", fields[pm.base].name);
            suffix += 1;
        }
        let col_fmt = pm.fmt.unwrap_or_else(|| {
            if r.end.row > r.start.row {
                let c = r.start.col + fields[pm.base].col.unwrap_or(0);
                wb.styles.get(sh.style_id(CellRef::new(r.start.row + 1, c))).num_fmt.clone()
            } else {
                NumFmt::default()
            }
        });
        let (group_items, discrete) = build_manual_discrete(&fields[pm.base].items, &pm.groups, col_fmt.display_code(wb.region), wb.date_system);
        let idx = fields.len();
        fields.push(CField {
            name,
            col: None,
            stats: Stats::default(),
            items: vec![],
            index: HashMap::new(),
            itemized: false,
            group: Some(Group { kind: GroupKind::Manual { discrete }, base: pm.base, par: None, items: group_items }),
            formula: None,
        });
        if let Some((ti, pos)) = pm.axis_slot
            && let Some(am) = axis_maps.get_mut(ti)
            && let Some(slot) = am.get_mut(pos)
        {
            *slot = Some(idx);
        }
    }
}

fn build_manual_discrete(base_items: &[Value], groups: &[PivotManualGroup], fmt_code: &str, date_system: DateSystem) -> (Vec<String>, Vec<usize>) {
    let mut member_map: HashMap<String, &str> = HashMap::new();
    for g in groups {
        for m in &g.items {
            member_map.entry(m.to_lowercase()).or_insert(g.name.as_str());
        }
    }
    let parsed_fmt = (!fmt_code.eq_ignore_ascii_case("General")).then(|| NumberFormat::parse(fmt_code));
    let mut group_items: Vec<String> = Vec::new();
    let mut group_idx: HashMap<String, usize> = HashMap::new();
    let mut discrete: Vec<usize> = Vec::with_capacity(base_items.len());
    for v in base_items {
        let lbl = label(v);
        let matched = member_map.get(&lbl.to_lowercase()).copied().or_else(|| {
            let fmt = parsed_fmt.as_ref()?;
            matches!(v, Value::Number(_)).then(|| format_value(v, fmt, date_system).text.to_lowercase()).and_then(|s| member_map.get(&s).copied())
        });
        let target = matched.map(str::to_string).unwrap_or(lbl);
        let key = target.to_lowercase();
        let gi = match group_idx.entry(key) {
            Entry::Occupied(e) => *e.get(),
            Entry::Vacant(e) => {
                let idx = group_items.len();
                group_items.push(target);
                e.insert(idx);
                idx
            }
        };
        discrete.push(gi);
    }
    (group_items, discrete)
}

#[allow(clippy::too_many_arguments)]
fn write_pivot_fields(
    s: &mut String,
    pt: &PivotTable,
    c: &Cache,
    axis_map: &[Option<usize>],
    row_idx: &[usize],
    col_idx: &[usize],
    pages: &[(usize, &PivotFilter)],
    vals: &[(usize, &PivotValue)],
    hidden: &HashMap<usize, &PivotFilter>,
    fmt_id: &dyn Fn(&NumFmt) -> Option<u32>,
) {
    let field_at = |i| axis_field(pt, axis_map, i);
    let _ = write!(s, "<pivotFields count=\"{}\">", c.fields.len());
    for (i, f) in c.fields.iter().enumerate() {
        s.push_str("<pivotField");
        let axis = if row_idx.contains(&i) {
            Some("axisRow")
        } else if col_idx.contains(&i) {
            Some("axisCol")
        } else if pages.iter().any(|(j, _)| *j == i) {
            Some("axisPage")
        } else {
            None
        };
        if let Some(ax) = axis {
            let _ = write!(s, " axis=\"{ax}\"");
        }
        if vals.iter().any(|(j, _)| *j == i) {
            s.push_str(" dataField=\"1\"");
        }
        if f.formula.is_some() {
            s.push_str(" dragToRow=\"0\" dragToCol=\"0\" dragToPage=\"0\"");
        }
        let af = field_at(i);
        let layout = af.and_then(|f| f.layout).unwrap_or(pt.layout);
        match layout {
            PivotLayout::Compact => {}
            PivotLayout::Outline => s.push_str(" compact=\"0\""),
            PivotLayout::Tabular => s.push_str(" compact=\"0\" outline=\"0\""),
        }
        if f.is_date_grouped() {
            s.push_str(" numFmtId=\"14\"");
        } else if let Some(id) = af.and_then(|f| f.number_format.as_ref()).and_then(fmt_id) {
            let _ = write!(s, " numFmtId=\"{id}\"");
        }
        let filter = hidden.get(&i).copied();
        let labels = f.item_labels();
        let keys = f.item_keys();
        let is_page = axis == Some("axisPage");
        // Hidden items; never hide every item (a field needs one visible item).
        let mut hide: Vec<bool> = match filter {
            Some(fl) if fl.selected_keys.is_some() => {
                let ks = fl.selected_keys.as_deref().unwrap_or(&[]);
                if is_page && ks.len() == 1 {
                    vec![false; keys.len()]
                } else {
                    let keep: HashSet<&str> = ks.iter().map(String::as_str).collect();
                    keys.iter().map(|k| !keep.contains(k.as_str())).collect()
                }
            }
            Some(fl) if fl.selected.is_some() => {
                let sel = fl.selected.as_deref().unwrap_or(&[]);
                if is_page && sel.len() == 1 {
                    vec![false; labels.len()]
                } else {
                    let keep: HashSet<String> = sel.iter().map(|x| x.to_lowercase()).collect();
                    labels.iter().map(|l| !keep.contains(&l.to_lowercase())).collect()
                }
            }
            _ => vec![false; labels.len()],
        };
        if !hide.is_empty() && hide.iter().all(|h| *h) {
            hide.iter_mut().for_each(|h| *h = false);
        }
        let page_filter = is_page.then(|| pages.iter().find(|(j, _)| *j == i).map(|(_, fl)| *fl)).flatten();
        if is_page && (hide.iter().any(|h| *h) || page_filter.is_some_and(|fl| fl.multiple_item_selection && page_single_item_index(f, fl).is_none()))
        {
            s.push_str(" multipleItemSelectionAllowed=\"1\"");
        }
        s.push_str(" showAll=\"0\"");
        if let Some(af) = af {
            match af.sort {
                PivotSort::Asc => s.push_str(" sortType=\"ascending\""),
                PivotSort::Desc => s.push_str(" sortType=\"descending\""),
                PivotSort::None => {}
            }
            if let Some(c) = &af.caption {
                let _ = write!(s, " name=\"{}\"", esc_attr(c));
            } else if !af.manual_groups.is_empty() && !same(&f.name, &af.source_col) {
                // Flat manual groups use a disambiguated cache field name (e.g. `Region2`); preserve the
                // un-captioned header (`Region`) on round-trip via `<pivotField name="...">`.
                let _ = write!(s, " name=\"{}\"", esc_attr(&af.source_col));
            }
        }
        let subtotals = af.and_then(|f| f.subtotal).unwrap_or(pt.subtotals);
        if !subtotals {
            s.push_str(" defaultSubtotal=\"0\"");
        }
        let subtotals_top = af.and_then(|f| f.subtotal_top).unwrap_or(pt.subtotals_top);
        if !subtotals_top {
            s.push_str(" subtotalTop=\"0\"");
        }
        if af.is_some_and(|f| f.insert_blank_row) {
            s.push_str(" insertBlankRow=\"1\"");
        }
        if axis.is_some() || ((f.itemized || f.group.is_some()) && (hidden.contains_key(&i) || c.slicer_fields.contains(&i))) {
            s.push('>');
            write_field_items(s, af, &labels, &keys, &hide, subtotals);
            // Sort by a value field: the scope references the Values field's data item, then
            // the other axis's items it takes the values from (index into their `<items>`), as
            // the engine resolves them: outer field first, up to the first field it doesn't
            // name; none when it names an item that isn't there (the grand total).
            write_auto_sort_scope(s, pt, c, axis_map, vals, af);
            if af.is_some_and(|f| f.repeat_labels) {
                let _ =
                    write!(s, "<extLst><ext uri=\"{EXT_X14_FIELD}\" xmlns:x14=\"{NS_X14}\"><x14:pivotField fillDownLabels=\"1\"/></ext></extLst>");
            }
            s.push_str("</pivotField>");
        } else {
            s.push_str("/>");
        }
    }
    s.push_str("</pivotFields>");
}

fn axis_field<'a>(pt: &'a PivotTable, axis_map: &[Option<usize>], i: usize) -> Option<&'a PivotField> {
    let p = axis_map.iter().position(|x| *x == Some(i))?;
    pt.rows.iter().chain(&pt.columns).nth(p)
}

fn write_field_items(s: &mut String, af: Option<&PivotField>, labels: &[String], keys: &[String], hide: &[bool], subtotals: bool) {
    let count = labels.len() + usize::from(subtotals);
    // CT_PivotField makes items optional; CT_Items requires at least one child.
    if count == 0 {
        return;
    }
    let collapsed: HashSet<String> = af.map(|f| f.collapsed_items.iter().map(|cl| cl.to_lowercase()).collect()).unwrap_or_default();
    let caption_keys: HashMap<&str, &str> = af
        .map(|f| {
            let mut m = HashMap::with_capacity(f.item_caption_keys.len());
            for (ik, n) in &f.item_caption_keys {
                m.entry(ik.as_str()).or_insert(n.as_str());
            }
            m
        })
        .unwrap_or_default();
    let captions: HashMap<String, &str> = if caption_keys.is_empty() {
        af.map(|f| {
            let mut m = HashMap::with_capacity(f.item_captions.len());
            for (il, n) in &f.item_captions {
                m.entry(il.to_lowercase()).or_insert(n.as_str());
            }
            m
        })
        .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let _ = write!(s, "<items count=\"{count}\">");
    for x in written_order(labels, keys, af) {
        let l = &labels[x];
        let k = keys.get(x).map(String::as_str).unwrap_or("");
        s.push_str("<item");
        let cap = if !caption_keys.is_empty() {
            caption_keys.get(k).copied()
        } else if !captions.is_empty() {
            captions.get(&l.to_lowercase()).copied()
        } else {
            None
        };
        if let Some(n) = cap {
            let _ = write!(s, " n=\"{}\"", esc_attr(n));
        }
        let _ = write!(s, " x=\"{x}\"");
        if hide[x] {
            s.push_str(" h=\"1\"");
        }
        if !collapsed.is_empty() && collapsed.contains(&l.to_lowercase()) {
            s.push_str(" sd=\"0\"");
        }
        s.push_str("/>");
    }
    if subtotals {
        s.push_str("<item t=\"default\"/>");
    }
    s.push_str("</items>");
}

fn write_auto_sort_scope(
    s: &mut String,
    pt: &PivotTable,
    c: &Cache,
    axis_map: &[Option<usize>],
    vals: &[(usize, &PivotValue)],
    af: Option<&PivotField>,
) {
    let Some(d) =
        af.filter(|f| f.sort != PivotSort::None).and_then(|f| f.sort_by.as_deref()).and_then(|n| vals.iter().position(|(_, v)| same(&v.name, n)))
    else {
        return;
    };
    let mut refs = vec![(VALUES_FIELD.to_string(), d)];
    if let Some(af) = af {
        let on_rows = pt.rows.iter().any(|r| std::ptr::eq(r, af));
        let (others, base) = if on_rows { (&pt.columns, pt.rows.len()) } else { (&pt.rows, 0) };
        for (q, o) in others.iter().enumerate() {
            // Missing and duplicate fields were removed from the written axes.
            let Some(j) = axis_map.get(base + q).copied().flatten() else { continue };
            let Some(e) = af.sort_scope.iter().find(|e| e.is_of(o)) else { break };
            let labels = c.fields.get(j).map(CField::item_labels).unwrap_or_default();
            let keys = c.fields.get(j).map(CField::item_keys).unwrap_or_default();
            let matched = written_order(&labels, &keys, Some(o)).iter().position(|x| {
                if let Some(ek) = e.item_key.as_deref() {
                    keys.get(*x).is_some_and(|k| k == ek)
                } else {
                    labels.get(*x).is_some_and(|l| same(l, &e.item))
                }
            });
            match matched {
                Some(pos) => refs.push((j.to_string(), pos)),
                None => {
                    refs.truncate(1);
                    break;
                }
            }
        }
    }
    let _ = write!(s, "<autoSortScope><pivotArea dataOnly=\"0\" outline=\"0\" fieldPosition=\"0\"><references count=\"{}\">", refs.len());
    for (field, x) in &refs {
        let _ = write!(s, "<reference field=\"{field}\" count=\"1\" selected=\"0\"><x v=\"{x}\"/></reference>");
    }
    s.push_str("</references></pivotArea></autoSortScope>");
}

fn page_single_item_index(cf: &CField, f: &PivotFilter) -> Option<usize> {
    if let Some(ks) = &f.selected_keys
        && ks.len() == 1
        && let Some(one) = ks.first()
    {
        return cf.item_keys().iter().position(|k| k == one);
    }
    if f.selected_keys.is_none()
        && let Some(sel) = &f.selected
        && sel.len() == 1
        && let Some(one) = sel.first()
    {
        return cf.item_labels().iter().position(|l| same(l, one));
    }
    None
}

fn write_page_fields(s: &mut String, c: &Cache, pages: &[(usize, &PivotFilter)]) {
    if pages.is_empty() {
        return;
    }
    let _ = write!(s, "<pageFields count=\"{}\">", pages.len());
    for (i, f) in pages {
        let _ = write!(s, "<pageField fld=\"{i}\"");
        if let Some(x) = c.fields.get(*i).and_then(|cf| page_single_item_index(cf, f)) {
            let _ = write!(s, " item=\"{x}\"");
        }
        s.push_str(" hier=\"-1\"/>");
    }
    s.push_str("</pageFields>");
}

fn write_data_fields(
    s: &mut String,
    pt: &PivotTable,
    c: &Cache,
    vals: &[(usize, &PivotValue)],
    (axis_map, row_idx, col_idx): (&[Option<usize>], &[usize], &[usize]),
    fmt_id: &dyn Fn(&NumFmt) -> Option<u32>,
) {
    if vals.is_empty() {
        return;
    }
    let _ = write!(s, "<dataFields count=\"{}\">", vals.len());
    let mut names = Names::default();
    // A Scenario Manager report can use the source field's own caption for its value.
    // Don't rename that caption when writing its saved cache back out.
    if pt.cached.is_none() {
        for f in &c.fields {
            names.block(&f.name);
        }
    }
    for caption in row_idx.iter().chain(col_idx).filter_map(|&i| axis_field(pt, axis_map, i)?.caption.as_deref()) {
        names.block(caption);
    }
    names.block(pt.data_caption.as_deref().unwrap_or("Values"));
    for (_, v) in vals {
        names.reserve(&v.name);
    }
    let default_base = row_idx.first().or(col_idx.first()).copied();
    for (i, v) in vals {
        let explicit = !v.name.trim().is_empty();
        let base = if explicit { Cow::Borrowed(v.name.as_str()) } else { Cow::Owned(format!("{} of {}", func_caption(v.func), c.fields[*i].name)) };
        let name = names.claim(base, explicit);
        let _ = write!(s, "<dataField name=\"{}\" fld=\"{i}\"", esc_attr(&name));
        if v.func != PivotFunc::Sum {
            let _ = write!(s, " subtotal=\"{}\"", func_name(v.func));
        }
        let default_bf = v.show_as.uses_base_field().then_some(default_base).flatten();
        let bf_opt = resolve_base_field_idx(pt, axis_map, c, v, default_bf);
        let bf_attr: i64 = bf_opt.and_then(|x| i64::try_from(x).ok()).unwrap_or(-1);
        let bi_attr: u32 = match (bf_opt, v.base_item.as_ref()) {
            (bfi, Some(bi)) if bfi.is_some() || v.show_as.uses_base_item() => resolve_base_item_idx(pt, axis_map, c, bfi, Some(bi)),
            (Some(_), None) if !v.show_as.uses_base_field() => BASE_ITEM_NONE,
            (_, None) if v.show_as.uses_base_item() => BASE_ITEM_NONE,
            _ => 0,
        };
        let (show_attr, x14_show_as): (&str, Option<&str>) = match v.show_as {
            PivotShowAs::Normal => ("", None),
            PivotShowAs::PercentOfGrandTotal => (" showDataAs=\"percentOfTotal\"", None),
            PivotShowAs::PercentOfColumnTotal => (" showDataAs=\"percentOfCol\"", None),
            PivotShowAs::PercentOfRowTotal => (" showDataAs=\"percentOfRow\"", None),
            PivotShowAs::PercentOfParentRowTotal => ("", Some("percentOfParentRow")),
            PivotShowAs::PercentOfParentColumnTotal => ("", Some("percentOfParentCol")),
            PivotShowAs::PercentOfParentTotal => ("", Some("percentOfParent")),
            PivotShowAs::DifferenceFrom => (" showDataAs=\"difference\"", None),
            PivotShowAs::PercentDifferenceFrom => (" showDataAs=\"percentDiff\"", None),
            PivotShowAs::PercentOf => (" showDataAs=\"percent\"", None),
            PivotShowAs::RunningTotal => (" showDataAs=\"runTotal\"", None),
            PivotShowAs::PercentRunningTotal => ("", Some("percentOfRunningTotal")),
            PivotShowAs::RankSmallestToLargest => ("", Some("rankAscending")),
            PivotShowAs::Rank => ("", Some("rankDescending")),
            PivotShowAs::Index => (" showDataAs=\"index\"", None),
        };
        let _ = write!(s, "{show_attr} baseField=\"{bf_attr}\" baseItem=\"{bi_attr}\"");
        if let Some(id) = v.number_format.as_ref().and_then(fmt_id) {
            let _ = write!(s, " numFmtId=\"{id}\"");
        }
        let mut ext = String::new();
        if let Some(x14_mode) = x14_show_as {
            let _ = write!(ext, "<ext uri=\"{EXT_X14_DATA_FIELD}\" xmlns:x14=\"{NS_X14}\"><x14:dataField pivotShowAs=\"{x14_mode}\"/></ext>");
        }
        if v.func == PivotFunc::DistinctCount {
            let _ = write!(ext, "<ext uri=\"{EXT_GC_DATA_FIELD}\" xmlns:gc=\"{NS_GC}\"><gc:summary func=\"distinctCount\"/></ext>");
        }
        if ext.is_empty() {
            s.push_str("/>");
        } else {
            let _ = write!(s, "><extLst>{ext}</extLst></dataField>");
        }
    }
    s.push_str("</dataFields>");
}

fn resolve_base_field_idx(pt: &PivotTable, axis_map: &[Option<usize>], c: &Cache, v: &PivotValue, default_base: Option<usize>) -> Option<usize> {
    let Some(bf) = v.base_field.as_ref().filter(|bf| !bf.source_col.trim().is_empty()) else {
        return default_base;
    };
    let name = bf.source_col.trim();
    if bf.date_group != PivotDateGroup::None {
        if let Some(idx) = pt
            .rows
            .iter()
            .chain(&pt.columns)
            .enumerate()
            .find(|(_, f)| same(&f.source_col, name) && f.date_group == bf.date_group)
            .and_then(|(pos, _)| axis_map.get(pos).copied().flatten())
        {
            return Some(idx);
        }
        return c.fields.iter().position(|cf| {
            cf.group.as_ref().is_some_and(|gr| {
                matches!(gr.kind, GroupKind::Date { by, .. } if by == bf.date_group)
                    && c.fields.get(gr.base).is_some_and(|base| same(&base.name, name))
            })
        });
    }
    let match_axis = |pred: &dyn Fn(&PivotField) -> bool| -> Option<usize> {
        pt.rows.iter().chain(&pt.columns).enumerate().find(|(_, f)| pred(f)).and_then(|(pos, _)| axis_map.get(pos).copied().flatten())
    };
    if let Some(idx) = match_axis(&|f| same(f.header(), name) && f.date_group == PivotDateGroup::None)
        .or_else(|| match_axis(&|f| same(f.header(), name)))
        .or_else(|| match_axis(&|f| same(&f.source_col, name) && f.date_group == PivotDateGroup::None))
        .or_else(|| match_axis(&|f| same(&f.source_col, name)))
    {
        return Some(idx);
    }
    c.fields.iter().position(|cf| same(&cf.name, name))
}

fn resolve_base_item_idx(
    pt: &PivotTable,
    axis_map: &[Option<usize>],
    c: &Cache,
    base_field_idx: Option<usize>,
    base_item: Option<&PivotBaseItem>,
) -> u32 {
    match base_item {
        Some(PivotBaseItem::Previous) => BASE_ITEM_PREVIOUS,
        Some(PivotBaseItem::Next) => BASE_ITEM_NEXT,
        Some(PivotBaseItem::Item(lbl)) => {
            let Some(bfi) = base_field_idx else { return BASE_ITEM_NONE };
            let Some(cf) = c.fields.get(bfi) else { return BASE_ITEM_NONE };
            let labels = cf.item_labels();
            let keys = cf.item_keys();
            let af = axis_field(pt, axis_map, bfi);
            written_order(&labels, &keys, af)
                .iter()
                .position(|&x| labels.get(x).is_some_and(|it| same(it, lbl)))
                .or_else(|| labels.iter().position(|it| same(it, lbl)))
                .and_then(|i| u32::try_from(i).ok())
                .unwrap_or(BASE_ITEM_NONE)
        }
        None => BASE_ITEM_NONE,
    }
}

fn source_fields_and_rows(sh: &gridcraft_model::Sheet, r: RangeRef) -> (Vec<CField>, Vec<u32>) {
    let mut fields: Vec<CField> = Vec::new();
    let mut names = Names::default();
    for (k, c) in (r.start.col..=r.end.col).enumerate() {
        let mut h = header_text(&sh.value(CellRef::new(r.start.row, c)).scalar());
        if h.is_empty() {
            h = format!("Column{}", k + 1);
        }
        let name = names.claim(Cow::Owned(h), false).into_owned();
        fields.push(CField {
            name,
            col: Some(k as u32),
            stats: Stats::default(),
            items: vec![],
            index: HashMap::new(),
            itemized: false,
            group: None,
            formula: None,
        });
    }

    // Records (rows that aren't entirely blank), read once.
    let mut rows: Vec<u32> = Vec::new();
    if r.end.row > r.start.row {
        for row in r.start.row + 1..=r.end.row {
            let blank = (r.start.col..=r.end.col).all(|c| sh.value(CellRef::new(row, c)).scalar().is_empty());
            if !blank {
                rows.push(row);
            }
        }
    }
    for &row in &rows {
        for f in fields.iter_mut() {
            let c = r.start.col + f.col.unwrap_or(0);
            f.stats.add(&sh.value(CellRef::new(row, c)).scalar());
        }
    }
    (fields, rows)
}

/// `<rowFields>`/`<colFields>`: the axis's cache field indices, with Σ Values (`-2`) at `values_at`.
fn axis_fields_xml(s: &mut String, tag: &str, idx: &[usize], values_at: Option<usize>) {
    let n = idx.len() + usize::from(values_at.is_some());
    if n == 0 {
        return;
    }
    let _ = write!(s, "<{tag} count=\"{n}\">");
    for (j, i) in idx.iter().enumerate() {
        if values_at == Some(j) {
            s.push_str("<field x=\"-2\"/>");
        }
        let _ = write!(s, "<field x=\"{i}\"/>");
    }
    if values_at.is_some_and(|p| p >= idx.len()) {
        s.push_str("<field x=\"-2\"/>");
    }
    let _ = write!(s, "</{tag}>");
}

// ================================================================ reading
