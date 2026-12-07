//! Legacy Excel 97-2003 (`.xls`, BIFF8) PivotTable import.
//!
//! Clean-room parser from [MS-XLS] (`SXStreamID`, `SXVS`, `DConRef`, `DConName`, `_SX_DB_CUR`
//! cache streams `SXDB`/`SXFDB`/`SXRng`/shared items, and worksheet `SxView`/`SxVd`/
//! `SxVi`/`SxVdEx`/`SxIvd`/`SxPi`/`SxDi`/`SxEx` records).
//!
//! Only worksheet-backed PivotTables (range or defined-name sources in the same workbook) are
//! imported into [`PivotTable`] structs; PivotTables with external, consolidation, scenario, or
//! unreadable caches keep their saved cell values and emit a warning.

use std::collections::{HashMap, HashSet};

use gridcraft_core::date::{days_in_month_in, serial_from_ymd};
use gridcraft_core::{CellRef, DateSystem, RangeRef, Value, number_to_text};
use gridcraft_model::{PivotDateGroup, PivotField, PivotFilter, PivotFunc, PivotLayout, PivotShowAs, PivotSort, PivotTable, PivotValue, Workbook};

use crate::ReadReport;

const REC_BOF: u16 = 0x0809;
const REC_EOF: u16 = 0x000A;
const REC_FILEPASS: u16 = 0x002F;
const REC_CONTINUE: u16 = 0x003C;
const REC_BOUNDSHEET8: u16 = 0x0085;
const REC_DCONREF: u16 = 0x0051;
const REC_DCONNAME: u16 = 0x0052;
const REC_SXSTREAMID: u16 = 0x00D5;
const REC_SXVS: u16 = 0x00E3;

// Cache stream records (_SX_DB_CUR/{idstm:04X}) per [MS-XLS] §2.1.7.12
const REC_SXDB: u16 = 0x00C6;
const REC_SXFDB: u16 = 0x00C7;
const REC_SXDBB: u16 = 0x00C8;
const REC_SXNUM: u16 = 0x00C9;
const REC_SXBOOL: u16 = 0x00CA;
const REC_SXERR: u16 = 0x00CB;
const REC_SXINT: u16 = 0x00CC; // [MS-XLS] §2.4.289
const REC_SXSTRING: u16 = 0x00CD;
const REC_SXDTR: u16 = 0x00CE;
const REC_SXNIL: u16 = 0x00CF; // [MS-XLS] §2.4.295
const REC_SXRNG: u16 = 0x00D8; // [MS-XLS] §2.4.300
const REC_SXISXOPER: u16 = 0x00D9; // [MS-XLS] §2.4.290

// Worksheet PivotTable records
const REC_SXVIEW: u16 = 0x00B0;
const REC_SXVD: u16 = 0x00B1;
const REC_SXVI: u16 = 0x00B2;
const REC_SXIVD: u16 = 0x00B4;
const REC_SXPI: u16 = 0x00B6;
const REC_SXDI: u16 = 0x00C5;
const REC_SXEX: u16 = 0x00F1;
const REC_SXVDEX: u16 = 0x0100;

const MAX_WORKBOOK_STREAM: u64 = 1 << 30;
const MAX_CACHE_TOTAL_BYTES: usize = 64 * 1024 * 1024;
const MAX_PIVOT_TEXT_BYTES: usize = 32 * 1024 * 1024;
const MAX_RECORDS: usize = 2_000_000;
const MAX_CACHES: usize = 256;
const MAX_PIVOTS_PER_SHEET: usize = 256;
const MAX_PIVOTS_TOTAL: usize = 512;
const MAX_FIELDS: usize = 2_048;
const MAX_ITEMS: usize = 100_000;

/// Summary of the `.xls` PivotTable import pass.
#[derive(Default)]
pub(crate) struct XlsPivotSummary {
    pub imported: usize,
    pub skipped: usize,
    pub encrypted: bool,
}

/// Shared CPU and allocation budget for `.xls` PivotTable import, bounded by `craft_xls::Limits`.
struct PivotBudget {
    records_left: usize,
    bytes_left: usize,
    cache_stream_bytes_left: usize,
    exceeded: bool,
}

impl PivotBudget {
    fn new(limits: craft_xls::Limits) -> Self {
        Self {
            records_left: limits.max_records.min(MAX_RECORDS),
            bytes_left: limits.max_text.min(MAX_PIVOT_TEXT_BYTES),
            cache_stream_bytes_left: limits.max_text.saturating_mul(16).clamp(4096, MAX_CACHE_TOTAL_BYTES),
            exceeded: false,
        }
    }

    fn charge_record(&mut self) -> bool {
        if self.records_left == 0 {
            self.exceeded = true;
            return false;
        }
        self.records_left -= 1;
        true
    }

    fn charge_bytes(&mut self, n: usize) -> bool {
        if n > self.bytes_left {
            self.exceeded = true;
            return false;
        }
        self.bytes_left -= n;
        true
    }

    fn clone_str(&mut self, s: &str) -> Option<String> {
        self.charge_bytes(s.len()).then(|| s.to_string())
    }
}

/// Imports BIFF8 PivotTables from a `.xls` compound file into `wb`.
pub(crate) fn import_xls_pivots(
    bytes: &[u8],
    limits: craft_xls::Limits,
    wb: &mut Workbook,
    stored: &[(usize, &str)],
    sheet_names: &[String],
    report: &mut ReadReport,
) -> XlsPivotSummary {
    let mut summary = XlsPivotSummary::default();
    let Ok(cf) = craft_cfb::CompoundFile::open_with(bytes, craft_cfb::Limits::default()) else {
        return summary;
    };
    let Some(wb_entry) = cf.child(0, "Workbook") else {
        return summary;
    };
    let Ok(stream) = cf.read_capped(wb_entry, MAX_WORKBOOK_STREAM) else {
        return summary;
    };

    let mut budget = PivotBudget::new(limits);
    let globals = parse_globals(&stream, wb.sheets.len(), &mut budget);
    if globals.encrypted {
        summary.encrypted = true;
        return summary;
    }

    let mut sheet_views: Vec<(usize, Vec<RawView>)> = Vec::new();
    let mut seen_offsets: HashSet<usize> = HashSet::new();
    let mut total_views = 0usize;
    for (ws_idx, &bof_pos) in globals.sheets.iter().enumerate() {
        if ws_idx >= wb.sheets.len() || total_views >= MAX_PIVOTS_TOTAL || budget.exceeded {
            break;
        }
        if !seen_offsets.insert(bof_pos) {
            continue;
        }
        let cap = MAX_PIVOTS_PER_SHEET.min(MAX_PIVOTS_TOTAL - total_views);
        let (views, dropped) = parse_sheet_views(&stream, bof_pos, cap, &mut budget);
        summary.skipped += dropped;
        total_views += views.len();
        if !views.is_empty() {
            sheet_views.push((ws_idx, views));
        }
    }
    if sheet_views.is_empty() {
        if budget.exceeded {
            report.warn("Some PivotTables in this .xls workbook exceeded import limits and were kept as plain cells.");
        }
        return summary;
    }

    let used_caches: HashSet<usize> = sheet_views.iter().flat_map(|(_, vs)| vs.iter().map(|v| v.cache_idx)).collect();
    let caches = load_caches(&cf, &globals.cache_defs, &used_caches, wb.date_system, &mut budget);
    let rename_map: HashMap<String, String> =
        stored.iter().zip(sheet_names.iter()).map(|(&(_, old), new)| (old.to_lowercase(), new.clone())).collect();
    let mut next_id = wb.sheets.iter().flat_map(|s| s.pivots.iter()).map(|p| p.id).max().unwrap_or(0) + 1;

    for (ws_idx, raw_views) in sheet_views {
        let own_sheet = wb.sheets[ws_idx].name.clone();
        let mut built = Vec::new();
        for view in raw_views {
            if budget.exceeded {
                summary.skipped += 1;
                continue;
            }
            let mut ctx = BuildCtx {
                cache_defs: &globals.cache_defs,
                caches: &caches,
                own_sheet: &own_sheet,
                rename_map: &rename_map,
                budget: &mut budget,
                report,
            };
            match build_pivot(&view, next_id, &mut ctx) {
                Some(mut pt) => {
                    pt.binding = wb.bind_pivot_source(&pt.source, ws_idx);
                    next_id += 1;
                    built.push(pt);
                    summary.imported += 1;
                }
                None => summary.skipped += 1,
            }
        }
        if !built.is_empty()
            && let Some(sh) = wb.sheet_mut(ws_idx)
        {
            sh.pivots.extend(built);
        }
    }
    if budget.exceeded {
        report.warn("Some PivotTables in this .xls workbook exceeded import limits and were kept as plain cells.");
    }
    summary
}

// ---------------------------------------------------------------- BIFF8 record & string helpers

fn u16_le(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn i16_le(b: &[u8], off: usize) -> Option<i16> {
    u16_le(b, off).map(|v| v as i16)
}

fn u32_le(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn f64_le(b: &[u8], off: usize) -> Option<f64> {
    let s = b.get(off..off + 8)?;
    Some(f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

/// Cursor over top-level BIFF8 records starting at `start` until its matching `EOF`
/// (skipping nested BOF..EOF substreams such as embedded charts).
struct Substream<'a> {
    stream: &'a [u8],
    pos: usize,
    depth: usize,
    done: bool,
}

impl<'a> Substream<'a> {
    fn new(stream: &'a [u8], start: usize) -> Self {
        Self { stream, pos: start, depth: 0, done: false }
    }

    fn next_record(&mut self, budget: &mut PivotBudget) -> Option<(u16, &'a [u8])> {
        while !self.done {
            if budget.exceeded || !budget.charge_record() {
                self.done = true;
                return None;
            }
            let id = u16_le(self.stream, self.pos)?;
            let len = u16_le(self.stream, self.pos + 2)? as usize;
            let data_start = self.pos + 4;
            let data_end = data_start.checked_add(len)?;
            let data = self.stream.get(data_start..data_end)?;
            self.pos = data_end;
            if id == REC_BOF {
                self.depth += 1;
                if self.depth == 1 {
                    return Some((id, data));
                }
                continue;
            }
            if id == REC_EOF {
                if self.depth <= 1 {
                    self.done = true;
                    return None;
                }
                self.depth -= 1;
                continue;
            }
            if self.depth <= 1 {
                return Some((id, data));
            }
        }
        None
    }
}

/// Decodes an `XLUnicodeStringNoCch` (`[MS-XLS] §2.5.296`) of `cch` characters starting at `*off`,
/// charging decoded UTF-8 bytes against `budget`. Returns `None` when `cch == 0xFFFF`, truncated,
/// or when `budget` is exhausted.
fn read_xl_string_nocch(b: &[u8], off: &mut usize, cch: u16, budget: &mut PivotBudget) -> Option<String> {
    if cch == 0xFFFF {
        return None;
    }
    if cch == 0 {
        return Some(String::new());
    }
    let flags = *b.get(*off)?;
    *off += 1;
    let high_byte = (flags & 0x01) != 0;
    let ext_st = (flags & 0x04) != 0;
    let rich_st = (flags & 0x08) != 0;
    let c_run = if rich_st {
        let v = u16_le(b, *off)? as usize;
        *off += 2;
        v
    } else {
        0
    };
    let cb_ext = if ext_st {
        let v = u32_le(b, *off)? as usize;
        *off += 4;
        v
    } else {
        0
    };
    let n = cch as usize;
    if n > budget.bytes_left {
        budget.exceeded = true;
        return None;
    }
    let out = if high_byte {
        let byte_len = n.checked_mul(2)?;
        let raw = b.get(*off..(*off).checked_add(byte_len)?)?;
        *off += byte_len;
        let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        let raw = b.get(*off..(*off).checked_add(n)?)?;
        *off += n;
        raw.iter().map(|&c| c as char).collect()
    };
    let extra = c_run.saturating_mul(4).saturating_add(cb_ext);
    *off = (*off).saturating_add(extra).min(b.len());
    if !budget.charge_bytes(out.len()) {
        return None;
    }
    Some(out)
}

/// Decodes an `XLUnicodeString` (`[MS-XLS] §2.5.294`: `cch: u16`, `flags: u8`, chars) at `*off`.
fn read_xl_string(b: &[u8], off: &mut usize, budget: &mut PivotBudget) -> Option<String> {
    let cch = u16_le(b, *off)?;
    *off += 2;
    if cch == 0 {
        if *off < b.len() {
            *off += 1;
        }
        return Some(String::new());
    }
    read_xl_string_nocch(b, off, cch, budget)
}

// ---------------------------------------------------------------- Globals: sheets & cache defs

#[derive(Clone, Debug)]
enum CacheSource {
    Range { sheet: Option<String>, range: RangeRef },
    Name { sheet: Option<String>, name: String },
    Unsupported(&'static str),
}

struct CacheDef {
    idstm: u16,
    source: CacheSource,
}

struct GlobalsInfo {
    sheets: Vec<usize>,
    cache_defs: Vec<CacheDef>,
    encrypted: bool,
}

fn push_cache_def(caches: &mut Vec<CacheDef>, seen: &mut HashSet<u16>, idstm: u16, source: CacheSource) {
    if caches.len() < MAX_CACHES && seen.insert(idstm) {
        caches.push(CacheDef { idstm, source });
    }
}

fn parse_globals(stream: &[u8], max_sheets: usize, budget: &mut PivotBudget) -> GlobalsInfo {
    let mut worksheets = Vec::new();
    let mut caches: Vec<CacheDef> = Vec::new();
    let mut seen_idstm: HashSet<u16> = HashSet::new();
    let mut pending_idstm: Option<u16> = None;
    let mut pending_sxvs: Option<u16> = None;

    let mut sub = Substream::new(stream, 0);
    while let Some((id, data)) = sub.next_record(budget) {
        match id {
            REC_FILEPASS => {
                return GlobalsInfo { sheets: Vec::new(), cache_defs: Vec::new(), encrypted: true };
            }
            REC_BOUNDSHEET8 => {
                if worksheets.len() < max_sheets
                    && let (Some(pos), Some(grbit)) = (u32_le(data, 0), u16_le(data, 4))
                    && ((grbit >> 8) & 0xFF) == 0x00
                {
                    worksheets.push(pos as usize);
                }
            }
            REC_SXSTREAMID => {
                if let Some(prev) = pending_idstm.take() {
                    push_cache_def(&mut caches, &mut seen_idstm, prev, unsupported_sxvs(pending_sxvs.take()));
                }
                pending_sxvs = None;
                pending_idstm = u16_le(data, 0).filter(|idstm| caches.len() < MAX_CACHES && !seen_idstm.contains(idstm));
            }
            REC_SXVS => {
                if pending_idstm.is_some() {
                    let sxvs = u16_le(data, 0).unwrap_or(0);
                    pending_sxvs = Some(sxvs);
                    if sxvs != 0x0001
                        && let Some(idstm) = pending_idstm.take()
                    {
                        push_cache_def(&mut caches, &mut seen_idstm, idstm, unsupported_sxvs(Some(sxvs)));
                        pending_sxvs = None;
                    }
                }
            }
            REC_DCONREF => {
                if let Some(idstm) = pending_idstm.take() {
                    let source = if pending_sxvs == Some(0x0001) { parse_dconref(data, budget) } else { unsupported_sxvs(pending_sxvs) };
                    pending_sxvs = None;
                    push_cache_def(&mut caches, &mut seen_idstm, idstm, source);
                }
            }
            REC_DCONNAME => {
                if let Some(idstm) = pending_idstm.take() {
                    let source = if pending_sxvs == Some(0x0001) { parse_dconname(data, budget) } else { unsupported_sxvs(pending_sxvs) };
                    pending_sxvs = None;
                    push_cache_def(&mut caches, &mut seen_idstm, idstm, source);
                }
            }
            _ => {}
        }
    }
    if let Some(prev) = pending_idstm {
        push_cache_def(&mut caches, &mut seen_idstm, prev, unsupported_sxvs(pending_sxvs));
    }
    GlobalsInfo { sheets: worksheets, cache_defs: caches, encrypted: false }
}

fn unsupported_sxvs(sxvs: Option<u16>) -> CacheSource {
    match sxvs {
        Some(0x0002) => CacheSource::Unsupported("an external data source"),
        Some(0x0004) => CacheSource::Unsupported("multiple consolidation ranges"),
        Some(0x0010) => CacheSource::Unsupported("a scenario"),
        _ => CacheSource::Unsupported("an unsupported data source"),
    }
}

fn parse_dcon_file(b: &[u8], off: &mut usize, budget: &mut PivotBudget) -> Result<Option<String>, &'static str> {
    let Some(cch) = u16_le(b, *off) else {
        return Ok(None);
    };
    *off += 2;
    if cch == 0 {
        return Ok(None);
    }
    let Some(raw) = read_xl_string_nocch(b, off, cch, budget) else {
        return Err("an unreadable data source");
    };
    if let Some(sheet) = raw.strip_prefix('\u{0002}') {
        Ok((!sheet.is_empty()).then(|| sheet.to_string()))
    } else if raw.starts_with('\u{0001}') {
        Err("an external workbook")
    } else {
        Ok((!raw.is_empty()).then_some(raw))
    }
}

fn parse_dconref(data: &[u8], budget: &mut PivotBudget) -> CacheSource {
    let (Some(rw_first), Some(rw_last), Some(&col_first), Some(&col_last)) = (u16_le(data, 0), u16_le(data, 2), data.get(4), data.get(5)) else {
        return CacheSource::Unsupported("an invalid range source");
    };
    let mut off = 6;
    let sheet = match parse_dcon_file(data, &mut off, budget) {
        Ok(s) => s,
        Err(why) => return CacheSource::Unsupported(why),
    };
    let range = RangeRef::new(CellRef::new(u32::from(rw_first), u32::from(col_first)), CellRef::new(u32::from(rw_last), u32::from(col_last)));
    CacheSource::Range { sheet, range }
}

fn parse_dconname(data: &[u8], budget: &mut PivotBudget) -> CacheSource {
    let mut off = 0;
    let Some(name) = read_xl_string(data, &mut off, budget) else {
        return CacheSource::Unsupported("an invalid named source");
    };
    if name.trim().is_empty() {
        return CacheSource::Unsupported("an empty named source");
    }
    let sheet = match parse_dcon_file(data, &mut off, budget) {
        Ok(s) => s,
        Err(why) => return CacheSource::Unsupported(why),
    };
    CacheSource::Name { sheet, name }
}

// ---------------------------------------------------------------- Cache streams (_SX_DB_CUR)

struct CacheField {
    name: String,
    base_idx: Option<usize>,
    date_group: PivotDateGroup,
    items: Vec<String>,
    is_calc: bool,
    grp_expected: usize,
    src_expected: usize,
    saw_range_or_group: bool,
}

struct LoadedCache {
    fields: Vec<CacheField>,
    db_field_count: usize,
}

fn load_caches(
    cf: &craft_cfb::CompoundFile<'_>,
    defs: &[CacheDef],
    used: &HashSet<usize>,
    sys: DateSystem,
    budget: &mut PivotBudget,
) -> HashMap<usize, LoadedCache> {
    let mut out = HashMap::new();
    let Some(storage) = cf.child(0, "_SX_DB_CUR") else {
        return out;
    };
    let mut loaded_idstm: HashSet<u16> = HashSet::new();
    for (idx, def) in defs.iter().enumerate() {
        if budget.exceeded {
            break;
        }
        if !used.contains(&idx) || matches!(def.source, CacheSource::Unsupported(_)) || !loaded_idstm.insert(def.idstm) {
            continue;
        }
        let name = format!("{:04X}", def.idstm);
        let Some(entry) = cf.child(storage, &name) else {
            continue;
        };
        let Ok(data) = cf.read_capped(entry, budget.cache_stream_bytes_left as u64) else {
            budget.exceeded = true;
            break;
        };
        budget.cache_stream_bytes_left = budget.cache_stream_bytes_left.saturating_sub(data.len());
        if let Some(cache) = parse_cache_stream(&data, sys, budget)
            && !cache.fields.is_empty()
        {
            out.insert(idx, cache);
        }
    }
    out
}

enum ItemRead {
    Value(String),
    Malformed,
    BudgetExceeded,
}

fn parse_cache_stream(stream: &[u8], sys: DateSystem, budget: &mut PivotBudget) -> Option<LoadedCache> {
    let mut fields: Vec<CacheField> = Vec::new();
    let mut db_field_count: Option<usize> = None;
    let mut pos = 0;
    let mut skip_range_bounds = 0u8;
    while pos + 4 <= stream.len() {
        if budget.exceeded || !budget.charge_record() {
            return None;
        }
        let Some(id) = u16_le(stream, pos) else { break };
        let Some(len) = u16_le(stream, pos + 2).map(usize::from) else { break };
        let end = match pos + 4 + len {
            e if e <= stream.len() => e,
            _ => break,
        };
        let data = &stream[pos + 4..end];
        pos = end;
        match id {
            REC_EOF | REC_SXDBB => break,
            REC_SXDB => {
                skip_range_bounds = 0;
                // [MS-XLS] §2.4.275: offset 10 is signed i16 cfdbdb (count of source database fields).
                if let Some(n) = i16_le(data, 10).and_then(|v| usize::try_from(v).ok()) {
                    db_field_count = Some(n);
                }
            }
            REC_CONTINUE => {}
            REC_SXFDB => {
                skip_range_bounds = 0;
                if fields.len() < MAX_FIELDS {
                    if let Some(f) = parse_sxfdb(data, fields.len(), db_field_count, budget) {
                        fields.push(f);
                    } else if budget.exceeded {
                        return None;
                    }
                }
            }
            REC_SXRNG => {
                // [MS-XLS] §2.1.7.12: SXRANGE = SXRng (3 SXNum / (2 SXDtr SXInt))
                skip_range_bounds = 3;
                if let Some(last) = fields.last_mut() {
                    last.saw_range_or_group = true;
                    if let Some(grbit) = u16_le(data, 0) {
                        last.date_group = match (grbit >> 2) & 0x07 {
                            4 => PivotDateGroup::Days,
                            5 => PivotDateGroup::Months,
                            6 => PivotDateGroup::Quarters,
                            7 => PivotDateGroup::Years,
                            _ => PivotDateGroup::None,
                        };
                    }
                }
            }
            REC_SXISXOPER => {
                skip_range_bounds = 0;
                if let Some(last) = fields.last_mut() {
                    last.saw_range_or_group = true;
                }
            }
            REC_SXSTRING | REC_SXNUM | REC_SXINT | REC_SXBOOL | REC_SXERR | REC_SXDTR | REC_SXNIL => {
                if skip_range_bounds > 0 {
                    if matches!(id, REC_SXNUM | REC_SXDTR | REC_SXINT) {
                        skip_range_bounds -= 1;
                        continue;
                    }
                    skip_range_bounds = 0;
                }
                if let Some(last) = fields.last_mut()
                    && accepts_cache_item(last)
                {
                    match parse_cache_item(id, data, sys, budget) {
                        ItemRead::Value(label) => last.items.push(label),
                        ItemRead::Malformed => last.items.push(String::new()),
                        ItemRead::BudgetExceeded => return None,
                    }
                }
            }
            _ => {
                skip_range_bounds = 0;
            }
        }
    }
    Some(LoadedCache { db_field_count: db_field_count.unwrap_or(0), fields })
}

fn accepts_cache_item(f: &CacheField) -> bool {
    if f.grp_expected > 0 { !f.saw_range_or_group && f.items.len() < f.grp_expected } else { f.items.len() < f.src_expected }
}

fn parse_sxfdb(data: &[u8], field_idx: usize, db_field_count: Option<usize>, budget: &mut PivotBudget) -> Option<CacheField> {
    let grbit = u16_le(data, 0)?;
    let ifdb_base = u16_le(data, 4)?;
    let csxoper = u16_le(data, 8)?;
    let catm = u16_le(data, 12)?;
    let mut off = 14;
    let name = read_xl_string(data, &mut off, budget)?;
    let f_all_atoms = (grbit & 0x0001) != 0;
    // [MS-XLS] §2.4.283: bit 15 (0x8000) is fCalculatedField; bit 9 (0x0200) is fShortIitms.
    let is_calc = (grbit & 0x8000) != 0;
    // [MS-XLS] §2.4.283 & §2.2.5.3.7: ifdbBase is an unsigned index < cfdbdb and only applies to
    // derived non-database grouping fields (idx >= cfdbdb). Database fields (idx < cfdbdb),
    // including the base field of a date grouping, store 0 here and keep their own column name.
    let base_idx = db_field_count.and_then(|cfdbdb| {
        let base = usize::from(ifdb_base);
        (!is_calc && field_idx >= cfdbdb && base < cfdbdb).then_some(base)
    });
    Some(CacheField {
        name,
        base_idx,
        date_group: PivotDateGroup::None,
        items: Vec::new(),
        is_calc,
        grp_expected: usize::from(csxoper).min(MAX_ITEMS),
        src_expected: if f_all_atoms { usize::from(catm).min(MAX_ITEMS) } else { 0 },
        saw_range_or_group: false,
    })
}

fn parse_cache_item(id: u16, data: &[u8], sys: DateSystem, budget: &mut PivotBudget) -> ItemRead {
    let label = match id {
        REC_SXSTRING => {
            let mut off = 0;
            return match read_xl_string(data, &mut off, budget) {
                Some(s) => ItemRead::Value(s),
                None if budget.exceeded => ItemRead::BudgetExceeded,
                None => ItemRead::Malformed,
            };
        }
        REC_SXNUM => f64_le(data, 0).map(format_sxnum),
        REC_SXINT => i16_le(data, 0).map(|v| v.to_string()),
        REC_SXBOOL => u16_le(data, 0).map(|v| if v == 0 { "FALSE".into() } else { "TRUE".into() }),
        REC_SXERR => u16_le(data, 0).map(format_biff_error),
        REC_SXNIL => Some("(blank)".into()),
        REC_SXDTR => parse_sxdtr(data, sys),
        _ => None,
    };
    let Some(s) = label else {
        return ItemRead::Malformed;
    };
    if !budget.charge_bytes(s.len()) {
        return ItemRead::BudgetExceeded;
    }
    ItemRead::Value(s)
}

fn format_sxnum(n: f64) -> String {
    match Value::number_exact(n) {
        Value::Number(v) => number_to_text(v),
        err => err.display(),
    }
}

/// Decodes `[MS-XLS] §2.4.279` `SXDtr` (`yr: u16`, `mon: u16`, `dom: u8`, `hr: u8`, `min: u8`,
/// `sec: u8`) as Excel serial text (`number_to_text`) for filter parity with `.xlsx`.
fn parse_sxdtr(data: &[u8], sys: DateSystem) -> Option<String> {
    if data.len() < 8 {
        return None;
    }
    let yr = u16_le(data, 0)?;
    let mon = u16_le(data, 2)?;
    let dom = data[4];
    let hr = data[5];
    let min = data[6];
    let sec = data[7];
    if hr > 23 || min > 59 || sec > 59 {
        return None;
    }
    let day = if dom == 0 {
        0.0
    } else {
        if !(1900..=9999).contains(&yr) || !(1..=12).contains(&mon) || u32::from(dom) > days_in_month_in(sys, i32::from(yr), u32::from(mon)) {
            return None;
        }
        serial_from_ymd(sys, i64::from(yr), i64::from(mon), i64::from(dom))?
    };
    let time = f64::from(u32::from(hr) * 3600 + u32::from(min) * 60 + u32::from(sec)) / 86_400.0;
    Some(number_to_text(day + time))
}

fn format_biff_error(code: u16) -> String {
    match code {
        0x00 => "#NULL!",
        0x07 => "#DIV/0!",
        0x0F => "#VALUE!",
        0x17 => "#REF!",
        0x1D => "#NAME?",
        0x24 => "#NUM!",
        0x2A => "#N/A",
        _ => "#VALUE!",
    }
    .into()
}

// ---------------------------------------------------------------- Worksheet PivotTable records

struct RawView {
    range: RangeRef,
    cache_idx: usize,
    values_on_rows: bool,
    values_pos: Option<usize>,
    c_dim_rw: usize,
    c_dim_col: usize,
    grand_rows: bool,
    grand_cols: bool,
    autofit: bool,
    enable_drill: bool,
    crw_page: Option<u16>,
    name: String,
    data_caption: Option<String>,
    vds: Vec<RawVd>,
    row_ivd: Vec<i16>,
    col_ivd: Vec<i16>,
    pages: Vec<(usize, u16)>,
    seen_pages: HashSet<usize>,
    dis: Vec<RawDi>,
}

struct RawVd {
    default_subtotal: bool,
    caption: Option<String>,
    sort: PivotSort,
    sort_by_di: Option<usize>,
    outline: Option<bool>,
    subtotal_top: Option<bool>,
    items: Vec<RawVi>,
}

struct RawVi {
    is_data: bool,
    hidden: bool,
    collapsed: bool,
    cache_idx: Option<usize>,
    caption: Option<String>,
}

struct RawDi {
    field_idx: usize,
    func: PivotFunc,
    show_as: PivotShowAs,
    caption: Option<String>,
}

fn parse_sheet_views(stream: &[u8], bof_pos: usize, max_views: usize, budget: &mut PivotBudget) -> (Vec<RawView>, usize) {
    let mut views: Vec<RawView> = Vec::new();
    let mut dropped = 0usize;
    let mut accepting = false;
    let mut saw_row_ivd = false;

    let mut sub = Substream::new(stream, bof_pos);
    while let Some((id, data)) = sub.next_record(budget) {
        if id == REC_SXVIEW {
            if views.len() >= max_views {
                accepting = false;
                dropped += 1;
                continue;
            }
            if let Some(v) = parse_sxview(data, budget) {
                saw_row_ivd = false;
                accepting = true;
                views.push(v);
            } else {
                accepting = false;
                if budget.exceeded {
                    break;
                }
            }
            continue;
        }
        if !accepting {
            continue;
        }
        if let Some(v) = views.last_mut() {
            apply_sheet_view_record(v, id, data, &mut saw_row_ivd, budget);
        }
        if budget.exceeded {
            break;
        }
    }
    (views, dropped)
}

fn apply_sheet_view_record(v: &mut RawView, id: u16, data: &[u8], saw_row_ivd: &mut bool, budget: &mut PivotBudget) {
    match id {
        REC_SXVD if v.vds.len() < MAX_FIELDS => {
            if let Some(vd) = parse_sxvd(data, budget) {
                v.vds.push(vd);
            }
        }
        REC_SXVI => {
            if let Some(vd) = v.vds.last_mut()
                && vd.items.len() < MAX_ITEMS
                && let Some(vi) = parse_sxvi(data, budget)
            {
                vd.items.push(vi);
            }
        }
        REC_SXVDEX => {
            if let Some(vd) = v.vds.last_mut() {
                apply_sxvdex(vd, data);
            }
        }
        REC_SXIVD => {
            if !*saw_row_ivd && v.c_dim_rw > 0 {
                v.row_ivd = data.as_chunks::<2>().0.iter().take(MAX_FIELDS).map(|&c| i16::from_le_bytes(c)).collect();
                *saw_row_ivd = true;
            } else if v.c_dim_col > 0 && v.col_ivd.is_empty() {
                v.col_ivd = data.as_chunks::<2>().0.iter().take(MAX_FIELDS).map(|&c| i16::from_le_bytes(c)).collect();
            }
        }
        REC_SXPI => {
            for chunk in data.as_chunks::<6>().0 {
                if v.pages.len() >= MAX_FIELDS {
                    break;
                }
                let isxvd = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                let isxvi = u16::from_le_bytes([chunk[2], chunk[3]]);
                if v.seen_pages.insert(isxvd) {
                    v.pages.push((isxvd, isxvi));
                }
            }
        }
        REC_SXDI if v.dis.len() < MAX_FIELDS => {
            if let Some(di) = parse_sxdi(data, budget) {
                v.dis.push(di);
            }
        }
        REC_SXEX => {
            // [MS-XLS] §2.4.282: crwPage at offset 10; fEnableDrilldown is bit 1 at offset 16.
            if let Some(crw) = u16_le(data, 10) {
                v.crw_page = Some(crw);
            }
            if let Some(grbit) = u16_le(data, 16) {
                v.enable_drill = (grbit & 0x0002) != 0;
            }
        }
        _ => {}
    }
}

fn parse_sxview(data: &[u8], budget: &mut PivotBudget) -> Option<RawView> {
    if data.len() < 44 {
        return None;
    }
    let rw_first = u16_le(data, 0)?;
    let rw_last = u16_le(data, 2)?;
    let col_first = u16_le(data, 4)?;
    let col_last = u16_le(data, 6)?;
    let cache_idx = usize::from(u16_le(data, 14)?);
    let sxaxis4data = u16_le(data, 18)?;
    let ipos4data = u16_le(data, 20)?;
    let c_dim_rw = usize::from(u16_le(data, 24)?);
    let c_dim_col = usize::from(u16_le(data, 26)?);
    let grbit = u16_le(data, 36)?;
    let cch_name = u16_le(data, 40)?;
    let cch_data = u16_le(data, 42)?;
    let mut off = 44;
    let name = read_xl_string_nocch(data, &mut off, cch_name, budget).unwrap_or_default();
    if budget.exceeded {
        return None;
    }
    let data_caption = read_xl_string_nocch(data, &mut off, cch_data, budget).filter(|s| !s.is_empty() && s != "Values");
    if budget.exceeded {
        return None;
    }

    Some(RawView {
        range: RangeRef::new(
            CellRef::new(u32::from(rw_first), u32::from(col_first)),
            CellRef::new(u32::from(rw_last.max(rw_first)), u32::from(col_last.max(col_first))),
        ),
        cache_idx,
        values_on_rows: sxaxis4data == 1,
        values_pos: (ipos4data != 0xFFFF).then_some(usize::from(ipos4data)),
        c_dim_rw,
        c_dim_col,
        grand_cols: (grbit & 0x0001) != 0,
        grand_rows: (grbit & 0x0002) != 0,
        autofit: (grbit & 0x0008) != 0,
        enable_drill: true,
        crw_page: None,
        name,
        data_caption,
        vds: Vec::new(),
        row_ivd: Vec::new(),
        col_ivd: Vec::new(),
        pages: Vec::new(),
        seen_pages: HashSet::new(),
        dis: Vec::new(),
    })
}

fn parse_sxvd(data: &[u8], budget: &mut PivotBudget) -> Option<RawVd> {
    if data.len() < 10 {
        return None;
    }
    let grbit_sub = u16_le(data, 4)?;
    let cch_name = u16_le(data, 8)?;
    let mut off = 10;
    let caption = read_xl_string_nocch(data, &mut off, cch_name, budget).filter(|s| !s.is_empty());
    if budget.exceeded {
        return None;
    }
    Some(RawVd {
        default_subtotal: (grbit_sub & 0x0001) != 0,
        caption,
        sort: PivotSort::None,
        sort_by_di: None,
        outline: None,
        subtotal_top: None,
        items: Vec::new(),
    })
}

fn parse_sxvi(data: &[u8], budget: &mut PivotBudget) -> Option<RawVi> {
    if data.len() < 8 {
        return None;
    }
    let itmtype = u16_le(data, 0)?;
    let grbit = u16_le(data, 2)?;
    let icache = i16_le(data, 4)?;
    let cch_name = u16_le(data, 6)?;
    let mut off = 8;
    let caption = read_xl_string_nocch(data, &mut off, cch_name, budget).filter(|s| !s.is_empty());
    if budget.exceeded {
        return None;
    }
    Some(RawVi {
        is_data: itmtype == 0,
        hidden: (grbit & 0x0001) != 0,
        collapsed: (grbit & 0x0002) != 0,
        cache_idx: (icache >= 0).then_some(icache as usize),
        caption,
    })
}

fn apply_sxvdex(vd: &mut RawVd, data: &[u8]) {
    let Some(grbit1) = u32_le(data, 0) else {
        return;
    };
    // [MS-XLS] §2.4.310: bit 9 = fAutoSort, bit 10 = fAscendSort, bit 21 = fOutline,
    // bit 23 = fSubtotalAtTop, offset 4 (i16) = isxdiAutoSort.
    let auto_sort = (grbit1 & 0x0000_0200) != 0;
    let ascend = (grbit1 & 0x0000_0400) != 0;
    if auto_sort {
        vd.sort = if ascend { PivotSort::Asc } else { PivotSort::Desc };
        if let Some(di) = i16_le(data, 4)
            && di >= 0
        {
            vd.sort_by_di = Some(di as usize);
        }
    }
    vd.outline = Some((grbit1 & 0x0020_0000) != 0);
    vd.subtotal_top = Some((grbit1 & 0x0080_0000) != 0);
}

fn parse_sxdi(data: &[u8], budget: &mut PivotBudget) -> Option<RawDi> {
    if data.len() < 14 {
        return None;
    }
    let field_idx = usize::from(u16_le(data, 0)?);
    let func = match u16_le(data, 2)? {
        0 => PivotFunc::Sum,
        1 => PivotFunc::Count,
        2 => PivotFunc::Average,
        3 => PivotFunc::Max,
        4 => PivotFunc::Min,
        5 => PivotFunc::Product,
        6 => PivotFunc::CountNumbers,
        7 => PivotFunc::StdDev,
        8 => PivotFunc::StdDevP,
        9 => PivotFunc::Var,
        10 => PivotFunc::VarP,
        _ => PivotFunc::Sum,
    };
    let show_as = match u16_le(data, 4)? {
        4 => PivotShowAs::RunningTotal,
        5 => PivotShowAs::PercentOfRowTotal,
        6 => PivotShowAs::PercentOfColumnTotal,
        7 => PivotShowAs::PercentOfGrandTotal,
        _ => PivotShowAs::Normal,
    };
    let cch_name = u16_le(data, 12)?;
    let mut off = 14;
    let caption = read_xl_string_nocch(data, &mut off, cch_name, budget).filter(|s| !s.is_empty());
    if budget.exceeded {
        return None;
    }
    Some(RawDi { field_idx, func, show_as, caption })
}

// ---------------------------------------------------------------- Model construction

struct BuildCtx<'a> {
    cache_defs: &'a [CacheDef],
    caches: &'a HashMap<usize, LoadedCache>,
    own_sheet: &'a str,
    rename_map: &'a HashMap<String, String>,
    budget: &'a mut PivotBudget,
    report: &'a mut ReadReport,
}

fn resolve_sheet_name<'a>(raw: &'a str, rename_map: &'a HashMap<String, String>) -> &'a str {
    rename_map.get(&raw.to_lowercase()).map(String::as_str).unwrap_or(raw)
}

fn format_source(source: &CacheSource, own_sheet: &str, rename_map: &HashMap<String, String>) -> Result<String, &'static str> {
    match source {
        CacheSource::Range { sheet, range } => {
            let sh = sheet.as_deref().map_or(own_sheet, |s| resolve_sheet_name(s, rename_map));
            Ok(format!(
                "{}!${}${}:${}${}",
                gridcraft_core::quote_sheet(sh),
                col_letters(range.start.col),
                range.start.row + 1,
                col_letters(range.end.col),
                range.end.row + 1
            ))
        }
        CacheSource::Name { sheet, name } => Ok(match sheet.as_deref() {
            Some(s) => format!("{}!{name}", gridcraft_core::quote_sheet(resolve_sheet_name(s, rename_map))),
            None => name.clone(),
        }),
        CacheSource::Unsupported(why) => Err(why),
    }
}

fn col_letters(mut col: u32) -> String {
    let mut buf = Vec::new();
    loop {
        buf.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    buf.into_iter().rev().collect()
}

fn cache_field_ref(cache: &LoadedCache, idx: usize) -> Option<(&str, PivotDateGroup)> {
    let f = cache.fields.get(idx)?;
    if let Some(base_idx) = f.base_idx
        && idx >= cache.db_field_count
        && base_idx < cache.db_field_count
        && f.date_group != PivotDateGroup::None
        && let Some(base) = cache.fields.get(base_idx)
    {
        return Some((&base.name, f.date_group));
    }
    Some((&f.name, f.date_group))
}

fn func_caption(f: PivotFunc) -> &'static str {
    match f {
        PivotFunc::Sum => "Sum",
        PivotFunc::Count | PivotFunc::CountNumbers => "Count",
        PivotFunc::Average => "Average",
        PivotFunc::Max => "Max",
        PivotFunc::Min => "Min",
        PivotFunc::Product => "Product",
        PivotFunc::DistinctCount => "Distinct Count",
        PivotFunc::StdDev => "StdDev",
        PivotFunc::StdDevP => "StdDevp",
        PivotFunc::Var => "Var",
        PivotFunc::VarP => "Varp",
    }
}

fn build_pivot(view: &RawView, id: u32, ctx: &mut BuildCtx<'_>) -> Option<PivotTable> {
    let name = if view.name.trim().is_empty() { format!("PivotTable{id}") } else { view.name.clone() };
    let Some(def) = ctx.cache_defs.get(view.cache_idx) else {
        ctx.report.warn(format!("PivotTable \"{name}\" in .xls has no readable cache; its values were kept."));
        return None;
    };
    let source = match format_source(&def.source, ctx.own_sheet, ctx.rename_map) {
        Ok(s) => s,
        Err(why) => {
            ctx.report.warn(format!("PivotTable \"{name}\" in .xls uses {why} and was kept as plain cells."));
            return None;
        }
    };
    let Some(cache) = ctx.caches.get(&view.cache_idx) else {
        ctx.report.warn(format!("PivotTable \"{name}\" in .xls has no readable cache; its values were kept."));
        return None;
    };
    if cache.fields.iter().any(|f| f.is_calc) {
        ctx.report.warn(format!("PivotTable \"{name}\" in .xls contains calculated fields that were not imported."));
    }

    let first_axis = view.row_ivd.iter().chain(view.col_ivd.iter()).find(|&&i| i >= 0).and_then(|&i| view.vds.get(i as usize));
    let table_layout = if first_axis.and_then(|vd| vd.outline).unwrap_or(false) { PivotLayout::Outline } else { PivotLayout::Tabular };
    let table_subtotals = first_axis.is_none_or(|vd| vd.default_subtotal);
    let table_subtotals_top = first_axis.and_then(|vd| vd.subtotal_top).unwrap_or(false);

    let mut values = Vec::new();
    for di in &view.dis {
        let Some((col, _)) = cache_field_ref(cache, di.field_idx) else { continue };
        let source_col = ctx.budget.clone_str(col)?;
        let caption = match &di.caption {
            Some(c) => ctx.budget.clone_str(c)?,
            None => {
                let c = format!("{} of {source_col}", func_caption(di.func));
                if !ctx.budget.charge_bytes(c.len()) {
                    return None;
                }
                c
            }
        };
        values.push(PivotValue { source_col, func: di.func, name: caption, show_as: di.show_as, ..PivotValue::default() });
    }

    let mut filters = Vec::new();
    let mut axis_filtered = HashSet::new();
    let mut axis_ctx = AxisCtx {
        view,
        cache,
        values: &values,
        table_layout,
        table_subtotals,
        table_subtotals_top,
        filters: &mut filters,
        axis_filtered: &mut axis_filtered,
        budget: ctx.budget,
    };
    let (rows, rows_val_pos) = build_axis(&view.row_ivd, &mut axis_ctx)?;
    let (columns, cols_val_pos) = build_axis(&view.col_ivd, &mut axis_ctx)?;

    let mut page_count = 0usize;
    for &(vd_idx, vi_idx) in &view.pages {
        let Some((col, group)) = cache_field_ref(cache, vd_idx) else { continue };
        let source_col = ctx.budget.clone_str(col)?;
        let selected = resolve_page_selection(view.vds.get(vd_idx), cache.fields.get(vd_idx), vi_idx, ctx.budget)?;
        filters.push(PivotFilter { source_col, selected, selected_keys: None, hidden: false, date_group: group, ..PivotFilter::default() });
        page_count += 1;
    }

    let values_on_rows = rows_val_pos.is_some() || (cols_val_pos.is_none() && view.values_on_rows);
    let axis_val_pos = if values_on_rows { rows_val_pos } else { cols_val_pos };
    let axis_len = if values_on_rows { rows.len() } else { columns.len() };
    let values_position = axis_val_pos.or(view.values_pos).filter(|&p| p < axis_len);

    // Match `pivot/read.rs`: extend `last_range` upward to cover page filter rows + blank separator.
    let page_rows = if page_count == 0 { 0 } else { view.crw_page.filter(|&r| r > 0).map_or(page_count as u32, u32::from) };
    let above = if page_rows == 0 { 0 } else { page_rows.saturating_add(1) };
    let report_start_row = view.range.start.row.saturating_sub(above);
    let last_range = RangeRef::new(CellRef::new(report_start_row, view.range.start.col), view.range.end);

    let mut pt = PivotTable {
        id,
        name,
        source,
        anchor: view.range.start,
        rows,
        columns,
        values,
        filters,
        layout: table_layout,
        subtotals: table_subtotals,
        subtotals_top: table_subtotals_top,
        grand_totals_rows: view.grand_rows,
        grand_totals_cols: view.grand_cols,
        enable_show_details: view.enable_drill,
        autofit_on_update: view.autofit,
        data_caption: view.data_caption.clone(),
        values_on_rows,
        values_position,
        last_range: Some(last_range),
        ..PivotTable::default()
    };
    pt.normalize_filter_groups();
    Some(pt)
}

struct AxisCtx<'a> {
    view: &'a RawView,
    cache: &'a LoadedCache,
    values: &'a [PivotValue],
    table_layout: PivotLayout,
    table_subtotals: bool,
    table_subtotals_top: bool,
    filters: &'a mut Vec<PivotFilter>,
    axis_filtered: &'a mut HashSet<String>,
    budget: &'a mut PivotBudget,
}

fn build_axis(ivd: &[i16], ctx: &mut AxisCtx<'_>) -> Option<(Vec<PivotField>, Option<usize>)> {
    let mut fields = Vec::new();
    let mut values_at = None;
    let mut used = HashSet::new();

    for &raw_idx in ivd {
        if raw_idx == -2 {
            values_at = Some(fields.len());
            continue;
        }
        if raw_idx < 0 || !used.insert(raw_idx) {
            continue;
        }
        let idx = raw_idx as usize;
        let Some((col, group)) = cache_field_ref(ctx.cache, idx) else { continue };
        let source_col = ctx.budget.clone_str(col)?;
        let labels = ctx.cache.fields.get(idx).map(|f| f.items.as_slice()).unwrap_or(&[]);
        let mut pf = PivotField { source_col: source_col.clone(), date_group: group, sort: PivotSort::None, ..PivotField::default() };
        if let Some(vd) = ctx.view.vds.get(idx) {
            pf.caption = match &vd.caption {
                Some(c) => Some(ctx.budget.clone_str(c)?),
                None => None,
            };
            pf.sort = vd.sort;
            pf.sort_by = match vd.sort_by_di.and_then(|di| ctx.values.get(di)) {
                Some(v) => Some(ctx.budget.clone_str(&v.name)?),
                None => None,
            };
            pf.subtotal = (vd.default_subtotal != ctx.table_subtotals).then_some(vd.default_subtotal);
            let own_layout = if vd.outline.unwrap_or(false) { PivotLayout::Outline } else { PivotLayout::Tabular };
            pf.layout = (own_layout != ctx.table_layout).then_some(own_layout);
            if let Some(own_top) = vd.subtotal_top {
                pf.subtotal_top = (own_top != ctx.table_subtotals_top).then_some(own_top);
            }
            populate_field_items(vd, labels, &source_col, group, &mut pf, ctx)?;
        }
        fields.push(pf);
    }
    Some((fields, values_at))
}

fn populate_field_items(vd: &RawVd, labels: &[String], col: &str, group: PivotDateGroup, pf: &mut PivotField, ctx: &mut AxisCtx<'_>) -> Option<()> {
    let data_items: Vec<&RawVi> = vd.items.iter().filter(|it| it.is_data).collect();
    for it in &data_items {
        if it.collapsed
            && let Some(lbl) = it.cache_idx.and_then(|k| labels.get(k))
        {
            pf.collapsed_items.push(ctx.budget.clone_str(lbl)?);
        }
        if let Some(cap) = &it.caption
            && let Some(lbl) = it.cache_idx.and_then(|k| labels.get(k))
        {
            let k = ctx.budget.clone_str(lbl)?;
            let v = ctx.budget.clone_str(cap)?;
            pf.item_captions.push((k, v));
        }
    }
    if data_items.iter().any(|it| it.hidden) && ctx.axis_filtered.insert(col.to_lowercase()) {
        let mut shown = Vec::new();
        for it in data_items.iter().filter(|it| !it.hidden) {
            if let Some(lbl) = it.cache_idx.and_then(|k| labels.get(k)) {
                shown.push(ctx.budget.clone_str(lbl)?);
            }
        }
        let source_col = ctx.budget.clone_str(col)?;
        ctx.filters.push(PivotFilter {
            source_col,
            selected: Some(shown),
            selected_keys: None,
            hidden: false,
            date_group: group,
            ..PivotFilter::default()
        });
    }
    Some(())
}

/// Resolves a page field's selected items; returns `None` only when `budget` is exhausted.
fn resolve_page_selection(vd: Option<&RawVd>, cf: Option<&CacheField>, vi_idx: u16, budget: &mut PivotBudget) -> Option<Option<Vec<String>>> {
    let labels = cf.map(|f| f.items.as_slice()).unwrap_or(&[]);
    if vi_idx != 0x7FFD {
        let Some(lbl) = vd.and_then(|v| v.items.get(usize::from(vi_idx))).and_then(|it| it.cache_idx).and_then(|k| labels.get(k)) else {
            return Some(None);
        };
        return Some(Some(vec![budget.clone_str(lbl)?]));
    }
    let Some(vd) = vd else {
        return Some(None);
    };
    let data_items: Vec<&RawVi> = vd.items.iter().filter(|it| it.is_data).collect();
    if data_items.iter().any(|it| it.hidden) {
        let mut shown = Vec::new();
        for it in data_items.iter().filter(|it| !it.hidden) {
            if let Some(lbl) = it.cache_idx.and_then(|k| labels.get(k)) {
                shown.push(budget.clone_str(lbl)?);
            }
        }
        return Some(Some(shown));
    }
    Some(None)
}
