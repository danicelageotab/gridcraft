//! Legacy Excel 97-2003 (`.xls`, BIFF8) PivotTable import.
//!
//! Clean-room parser from [MS-XLS] (`SXStreamID`, `SXVS`, `DConRef`, `DConName`, `_SX_DB_CUR`
//! cache streams `SXDB`/`SXFDB`/`SXNumGroup`/shared items, and worksheet `SxView`/`SxVd`/
//! `SxVi`/`SxVdEx`/`SxIvd`/`SxPi`/`SxDi`/`SxEx` records).
//!
//! Only worksheet-backed PivotTables (range or defined-name sources in the same workbook) are
//! imported into [`PivotTable`] structs; PivotTables with external, consolidation, scenario, or
//! unreadable caches keep their saved cell values and emit a warning.

use std::collections::{HashMap, HashSet};

use gridcraft_core::{CellRef, RangeRef};
use gridcraft_model::{PivotDateGroup, PivotField, PivotFilter, PivotFunc, PivotLayout, PivotShowAs, PivotSort, PivotTable, PivotValue, Workbook};

use crate::ReadReport;

const REC_BOF: u16 = 0x0809;
const REC_EOF: u16 = 0x000A;
const REC_CONTINUE: u16 = 0x003C;
const REC_BOUNDSHEET8: u16 = 0x0085;
const REC_DCONREF: u16 = 0x0051;
const REC_DCONNAME: u16 = 0x0052;
const REC_SXSTREAMID: u16 = 0x00D5;
const REC_SXVS: u16 = 0x00E3;

// Cache stream records (_SX_DB_CUR/{idstm:04X})
const REC_SXDB: u16 = 0x00C6;
const REC_SXFDB: u16 = 0x00C7;
const REC_SXNUM: u16 = 0x00C9;
const REC_SXBOOL: u16 = 0x00CA;
const REC_SXERR: u16 = 0x00CB;
const REC_SXNIL: u16 = 0x00CC;
const REC_SXSTRING: u16 = 0x00CD;
const REC_SXDTR: u16 = 0x00CE;
const REC_SXINT: u16 = 0x00CF;
const REC_SXNUMGROUP: u16 = 0x00D8;

// Worksheet PivotTable records
const REC_SXVIEW: u16 = 0x00B0;
const REC_SXVD: u16 = 0x00B1;
const REC_SXVI: u16 = 0x00B2;
const REC_SXIVD: u16 = 0x00B4;
const REC_SXPI: u16 = 0x00B6;
const REC_SXDI: u16 = 0x00C5;
const REC_SXEX: u16 = 0x00F1;
const REC_SXVDEX: u16 = 0x0100;

const MAX_RECORDS: usize = 2_000_000;
const MAX_PIVOTS_PER_SHEET: usize = 256;
const MAX_FIELDS: usize = 2_048;
const MAX_ITEMS: usize = 100_000;

/// Summary of the `.xls` PivotTable import pass.
pub(crate) struct XlsPivotSummary {
    pub imported: usize,
    pub skipped: usize,
}

/// Imports BIFF8 PivotTables from a `.xls` compound file into `wb`.
pub(crate) fn import_xls_pivots(
    bytes: &[u8],
    wb: &mut Workbook,
    stored: &[(usize, &str)],
    sheet_names: &[String],
    report: &mut ReadReport,
) -> XlsPivotSummary {
    let mut summary = XlsPivotSummary { imported: 0, skipped: 0 };
    let Ok(cf) = craft_cfb::CompoundFile::open(bytes) else {
        return summary;
    };
    let Some(wb_entry) = cf.child(0, "Workbook") else {
        return summary;
    };
    let Ok(stream) = cf.read(wb_entry) else {
        return summary;
    };
    let (sheets, cache_defs) = parse_globals(&stream);
    if cache_defs.is_empty() && !has_any_sxview(&stream, &sheets) {
        return summary;
    }

    let rename_map: HashMap<String, String> =
        stored.iter().zip(sheet_names.iter()).map(|(&(_, old), new)| (old.to_lowercase(), new.clone())).collect();
    let caches = load_caches(&cf, &cache_defs);
    let mut next_id = wb.sheets.iter().flat_map(|s| s.pivots.iter()).map(|p| p.id).max().unwrap_or(0) + 1;

    for (ws_idx, &bof_pos) in sheets.iter().enumerate() {
        if ws_idx >= wb.sheets.len() {
            break;
        }
        let raw_views = parse_sheet_views(&stream, bof_pos);
        if raw_views.is_empty() {
            continue;
        }
        let own_sheet = wb.sheets[ws_idx].name.clone();
        let mut built = Vec::new();
        for view in raw_views.into_iter().take(MAX_PIVOTS_PER_SHEET) {
            match build_pivot(&view, &caches, &own_sheet, &rename_map, next_id, report) {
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
    summary
}

fn has_any_sxview(stream: &[u8], sheets: &[usize]) -> bool {
    sheets.iter().any(|&pos| iter_substream(stream, pos).any(|(id, _)| id == REC_SXVIEW))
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

/// Iterates raw `(record_id, payload)` pairs starting at `start` in a BIFF8 stream until its
/// matching top-level `EOF` (skipping nested BOF..EOF substreams such as embedded charts).
fn iter_substream(stream: &[u8], start: usize) -> impl Iterator<Item = (u16, &[u8])> {
    struct Iter<'a> {
        stream: &'a [u8],
        pos: usize,
        depth: usize,
        count: usize,
        done: bool,
    }
    impl<'a> Iterator for Iter<'a> {
        type Item = (u16, &'a [u8]);
        fn next(&mut self) -> Option<Self::Item> {
            while !self.done && self.count < MAX_RECORDS {
                let id = u16_le(self.stream, self.pos)?;
                let len = u16_le(self.stream, self.pos + 2)? as usize;
                let data_start = self.pos + 4;
                let data_end = data_start.checked_add(len)?;
                let data = self.stream.get(data_start..data_end)?;
                self.pos = data_end;
                self.count += 1;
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
    Iter { stream, pos: start, depth: 0, count: 0, done: false }
}

/// Decodes an `XLUnicodeStringNoCch` (`[MS-XLS] §2.5.296`) of `cch` characters starting at `*off`.
/// Returns `None` when `cch == 0xFFFF` (absent) or truncated.
fn read_xl_string_nocch(b: &[u8], off: &mut usize, cch: u16) -> Option<String> {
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
    Some(out)
}

/// Decodes an `XLUnicodeString` (`[MS-XLS] §2.5.294`: `cch: u16`, `flags: u8`, chars) at `*off`.
fn read_xl_string(b: &[u8], off: &mut usize) -> Option<String> {
    let cch = u16_le(b, *off)?;
    *off += 2;
    if cch == 0 {
        if *off < b.len() {
            *off += 1;
        }
        return Some(String::new());
    }
    read_xl_string_nocch(b, off, cch)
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

fn parse_globals(stream: &[u8]) -> (Vec<usize>, Vec<CacheDef>) {
    let mut worksheets = Vec::new();
    let mut caches: Vec<CacheDef> = Vec::new();
    let mut pending_idstm: Option<u16> = None;
    let mut pending_sxvs: Option<u16> = None;

    for (id, data) in iter_substream(stream, 0) {
        match id {
            REC_BOUNDSHEET8 => {
                if let (Some(pos), Some(grbit)) = (u32_le(data, 0), u16_le(data, 4)) {
                    let dt = (grbit >> 8) & 0xFF;
                    if dt == 0x00 {
                        worksheets.push(pos as usize);
                    }
                }
            }
            REC_SXSTREAMID => {
                if let Some(prev) = pending_idstm.take() {
                    caches.push(CacheDef { idstm: prev, source: unsupported_sxvs(pending_sxvs.take()) });
                }
                pending_idstm = u16_le(data, 0);
                pending_sxvs = None;
            }
            REC_SXVS => {
                if pending_idstm.is_some() {
                    let sxvs = u16_le(data, 0).unwrap_or(0);
                    pending_sxvs = Some(sxvs);
                    if sxvs != 0x0001
                        && let Some(idstm) = pending_idstm.take()
                    {
                        caches.push(CacheDef { idstm, source: unsupported_sxvs(Some(sxvs)) });
                        pending_sxvs = None;
                    }
                }
            }
            REC_DCONREF => {
                if let Some(idstm) = pending_idstm.take() {
                    let source = if pending_sxvs == Some(0x0001) { parse_dconref(data) } else { unsupported_sxvs(pending_sxvs) };
                    pending_sxvs = None;
                    caches.push(CacheDef { idstm, source });
                }
            }
            REC_DCONNAME => {
                if let Some(idstm) = pending_idstm.take() {
                    let source = if pending_sxvs == Some(0x0001) { parse_dconname(data) } else { unsupported_sxvs(pending_sxvs) };
                    pending_sxvs = None;
                    caches.push(CacheDef { idstm, source });
                }
            }
            _ => {}
        }
    }
    if let Some(prev) = pending_idstm {
        caches.push(CacheDef { idstm: prev, source: unsupported_sxvs(pending_sxvs) });
    }
    (worksheets, caches)
}

fn unsupported_sxvs(sxvs: Option<u16>) -> CacheSource {
    match sxvs {
        Some(0x0002) => CacheSource::Unsupported("an external data source"),
        Some(0x0004) => CacheSource::Unsupported("multiple consolidation ranges"),
        Some(0x0010) => CacheSource::Unsupported("a scenario"),
        _ => CacheSource::Unsupported("an unsupported data source"),
    }
}

fn parse_dcon_file(b: &[u8], off: &mut usize) -> Result<Option<String>, &'static str> {
    let Some(cch) = u16_le(b, *off) else {
        return Ok(None);
    };
    *off += 2;
    if cch == 0 {
        return Ok(None);
    }
    let Some(raw) = read_xl_string_nocch(b, off, cch) else {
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

fn parse_dconref(data: &[u8]) -> CacheSource {
    let (Some(rw_first), Some(rw_last), Some(&col_first), Some(&col_last)) = (u16_le(data, 0), u16_le(data, 2), data.get(4), data.get(5)) else {
        return CacheSource::Unsupported("an invalid range source");
    };
    let mut off = 6;
    let sheet = match parse_dcon_file(data, &mut off) {
        Ok(s) => s,
        Err(why) => return CacheSource::Unsupported(why),
    };
    let range = RangeRef::new(CellRef::new(u32::from(rw_first), u32::from(col_first)), CellRef::new(u32::from(rw_last), u32::from(col_last)));
    CacheSource::Range { sheet, range }
}

fn parse_dconname(data: &[u8]) -> CacheSource {
    let mut off = 0;
    let Some(name) = read_xl_string(data, &mut off) else {
        return CacheSource::Unsupported("an invalid named source");
    };
    if name.trim().is_empty() {
        return CacheSource::Unsupported("an empty named source");
    }
    let sheet = match parse_dcon_file(data, &mut off) {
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
}

struct LoadedCache {
    source: CacheSource,
    fields: Vec<CacheField>,
}

fn load_caches(cf: &craft_cfb::CompoundFile<'_>, defs: &[CacheDef]) -> Vec<Option<LoadedCache>> {
    let storage = cf.child(0, "_SX_DB_CUR");
    defs.iter()
        .map(|def| {
            let st = storage?;
            let name = format!("{:04X}", def.idstm);
            let entry = cf.child(st, &name)?;
            let data = cf.read(entry).ok()?;
            let fields = parse_cache_stream(&data);
            (!fields.is_empty()).then(|| LoadedCache { source: def.source.clone(), fields })
        })
        .collect()
}

fn parse_cache_stream(stream: &[u8]) -> Vec<CacheField> {
    let mut fields: Vec<CacheField> = Vec::new();
    let mut pos = 0;
    let mut count = 0;
    while pos + 4 <= stream.len() && count < MAX_RECORDS {
        let Some(id) = u16_le(stream, pos) else { break };
        let Some(len) = u16_le(stream, pos + 2).map(usize::from) else { break };
        let end = match pos + 4 + len {
            e if e <= stream.len() => e,
            _ => break,
        };
        let data = &stream[pos + 4..end];
        pos = end;
        count += 1;
        match id {
            REC_EOF => break,
            REC_SXDB | REC_CONTINUE => {}
            REC_SXFDB if fields.len() < MAX_FIELDS => {
                if let Some(f) = parse_sxfdb(data) {
                    fields.push(f);
                }
            }
            REC_SXNUMGROUP => {
                if let Some(last) = fields.last_mut()
                    && let Some(grbit) = u16_le(data, 0)
                {
                    last.date_group = match (grbit >> 2) & 0x0F {
                        4 => PivotDateGroup::Days,
                        5 => PivotDateGroup::Months,
                        6 => PivotDateGroup::Quarters,
                        7 => PivotDateGroup::Years,
                        _ => PivotDateGroup::None,
                    };
                }
            }
            REC_SXSTRING | REC_SXNUM | REC_SXINT | REC_SXBOOL | REC_SXERR | REC_SXDTR | REC_SXNIL => {
                if let Some(last) = fields.last_mut()
                    && last.items.len() < MAX_ITEMS
                    && let Some(label) = parse_cache_item(id, data)
                {
                    last.items.push(label);
                }
            }
            _ => {}
        }
    }
    fields
}

fn parse_sxfdb(data: &[u8]) -> Option<CacheField> {
    let grbit = u16_le(data, 0)?;
    let ifdb_base = u16_le(data, 4)?;
    let mut off = 14;
    let name = read_xl_string(data, &mut off)?;
    let base_idx = (ifdb_base != 0xFFFF).then_some(usize::from(ifdb_base));
    let is_calc = (grbit & 0x0200) != 0;
    Some(CacheField { name, base_idx, date_group: PivotDateGroup::None, items: Vec::new(), is_calc })
}

fn parse_cache_item(id: u16, data: &[u8]) -> Option<String> {
    match id {
        REC_SXSTRING => {
            let mut off = 0;
            read_xl_string(data, &mut off)
        }
        REC_SXNUM => f64_le(data, 0).map(format_number_label),
        REC_SXINT => i16_le(data, 0).map(|v| v.to_string()),
        REC_SXBOOL => u16_le(data, 0).map(|v| if v == 0 { "FALSE".into() } else { "TRUE".into() }),
        REC_SXERR => u16_le(data, 0).map(format_biff_error),
        REC_SXNIL => Some("(blank)".into()),
        REC_SXDTR => {
            let y = u16_le(data, 0)?;
            let m = u16_le(data, 2)?;
            let d = u16_le(data, 4)?;
            Some(format!("{y:04}-{m:02}-{d:02}"))
        }
        _ => None,
    }
}

fn format_number_label(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { format!("{n}") }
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
    name: String,
    data_caption: Option<String>,
    vds: Vec<RawVd>,
    row_ivd: Vec<i16>,
    col_ivd: Vec<i16>,
    pages: Vec<(usize, u16)>,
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

fn parse_sheet_views(stream: &[u8], bof_pos: usize) -> Vec<RawView> {
    let mut views: Vec<RawView> = Vec::new();
    let mut saw_row_ivd = false;

    for (id, data) in iter_substream(stream, bof_pos) {
        match id {
            REC_SXVIEW => {
                if let Some(v) = parse_sxview(data) {
                    saw_row_ivd = false;
                    views.push(v);
                }
            }
            REC_SXVD => {
                if let Some(v) = views.last_mut()
                    && v.vds.len() < MAX_FIELDS
                    && let Some(vd) = parse_sxvd(data)
                {
                    v.vds.push(vd);
                }
            }
            REC_SXVI => {
                if let Some(vd) = views.last_mut().and_then(|v| v.vds.last_mut())
                    && vd.items.len() < MAX_ITEMS
                    && let Some(vi) = parse_sxvi(data)
                {
                    vd.items.push(vi);
                }
            }
            REC_SXVDEX => {
                if let Some(vd) = views.last_mut().and_then(|v| v.vds.last_mut()) {
                    apply_sxvdex(vd, data);
                }
            }
            REC_SXIVD => {
                if let Some(v) = views.last_mut() {
                    let indices: Vec<i16> = data.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c)).collect();
                    if !saw_row_ivd && v.c_dim_rw > 0 {
                        v.row_ivd = indices;
                        saw_row_ivd = true;
                    } else if v.c_dim_col > 0 && v.col_ivd.is_empty() {
                        v.col_ivd = indices;
                    }
                }
            }
            REC_SXPI => {
                if let Some(v) = views.last_mut() {
                    for chunk in data.as_chunks::<6>().0 {
                        let isxvd = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                        let isxvi = u16::from_le_bytes([chunk[2], chunk[3]]);
                        v.pages.push((isxvd, isxvi));
                    }
                }
            }
            REC_SXDI => {
                if let Some(v) = views.last_mut()
                    && v.dis.len() < MAX_FIELDS
                    && let Some(di) = parse_sxdi(data)
                {
                    v.dis.push(di);
                }
            }
            REC_SXEX => {
                if let Some(v) = views.last_mut()
                    && let Some(grbit1) = u16_le(data, 14)
                {
                    v.enable_drill = (grbit1 & 0x0002) != 0;
                }
            }
            _ => {}
        }
    }
    views
}

fn parse_sxview(data: &[u8]) -> Option<RawView> {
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
    let name = read_xl_string_nocch(data, &mut off, cch_name).unwrap_or_default();
    let data_caption = read_xl_string_nocch(data, &mut off, cch_data).filter(|s| !s.is_empty() && s != "Values");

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
        name,
        data_caption,
        vds: Vec::new(),
        row_ivd: Vec::new(),
        col_ivd: Vec::new(),
        pages: Vec::new(),
        dis: Vec::new(),
    })
}

fn parse_sxvd(data: &[u8]) -> Option<RawVd> {
    if data.len() < 10 {
        return None;
    }
    let grbit_sub = u16_le(data, 4)?;
    let cch_name = u16_le(data, 8)?;
    let mut off = 10;
    let caption = read_xl_string_nocch(data, &mut off, cch_name).filter(|s| !s.is_empty());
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

fn parse_sxvi(data: &[u8]) -> Option<RawVi> {
    if data.len() < 8 {
        return None;
    }
    let itmtype = u16_le(data, 0)?;
    let grbit = u16_le(data, 2)?;
    let icache = i16_le(data, 4)?;
    let cch_name = u16_le(data, 6)?;
    let mut off = 8;
    let caption = read_xl_string_nocch(data, &mut off, cch_name).filter(|s| !s.is_empty());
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
    let auto_sort = (grbit1 & 0x0000_0400) != 0;
    let ascend = (grbit1 & 0x0000_0200) != 0;
    if auto_sort {
        vd.sort = if ascend { PivotSort::Asc } else { PivotSort::Desc };
        if let Some(di) = u16_le(data, 10)
            && di != 0xFFFF
        {
            vd.sort_by_di = Some(usize::from(di));
        }
    }
    vd.outline = Some((grbit1 & 0x0020_0000) != 0);
    vd.subtotal_top = Some((grbit1 & 0x0040_0000) != 0);
}

fn parse_sxdi(data: &[u8]) -> Option<RawDi> {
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
    let caption = read_xl_string_nocch(data, &mut off, cch_name).filter(|s| !s.is_empty());
    Some(RawDi { field_idx, func, show_as, caption })
}

// ---------------------------------------------------------------- Model construction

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

fn cache_field_ref(cache: &LoadedCache, idx: usize) -> Option<(String, PivotDateGroup)> {
    let f = cache.fields.get(idx)?;
    if let Some(base) = f.base_idx.and_then(|b| cache.fields.get(b))
        && f.date_group != PivotDateGroup::None
    {
        return Some((base.name.clone(), f.date_group));
    }
    Some((f.name.clone(), f.date_group))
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

fn build_pivot(
    view: &RawView,
    caches: &[Option<LoadedCache>],
    own_sheet: &str,
    rename_map: &HashMap<String, String>,
    id: u32,
    report: &mut ReadReport,
) -> Option<PivotTable> {
    let name = if view.name.trim().is_empty() { format!("PivotTable{id}") } else { view.name.clone() };
    let Some(Some(cache)) = caches.get(view.cache_idx) else {
        report.warn(format!("PivotTable \"{name}\" in .xls has no readable cache; its values were kept."));
        return None;
    };
    let source = match format_source(&cache.source, own_sheet, rename_map) {
        Ok(s) => s,
        Err(why) => {
            report.warn(format!("PivotTable \"{name}\" in .xls uses {why} and was kept as plain cells."));
            return None;
        }
    };
    if cache.fields.iter().any(|f| f.is_calc) {
        report.warn(format!("PivotTable \"{name}\" in .xls contains calculated fields that were not imported."));
    }

    let first_axis = view.row_ivd.iter().chain(view.col_ivd.iter()).find(|&&i| i >= 0).and_then(|&i| view.vds.get(i as usize));
    let table_layout = if first_axis.and_then(|vd| vd.outline).unwrap_or(false) { PivotLayout::Outline } else { PivotLayout::Tabular };
    let table_subtotals = first_axis.is_none_or(|vd| vd.default_subtotal);
    let table_subtotals_top = first_axis.and_then(|vd| vd.subtotal_top).unwrap_or(false);

    let values: Vec<PivotValue> = view
        .dis
        .iter()
        .filter_map(|di| {
            let (col, _) = cache_field_ref(cache, di.field_idx)?;
            let caption = di.caption.clone().unwrap_or_else(|| format!("{} of {col}", func_caption(di.func)));
            Some(PivotValue { source_col: col, func: di.func, name: caption, show_as: di.show_as, number_format: None })
        })
        .collect();

    let mut filters = Vec::new();
    let mut axis_filtered = HashSet::new();
    let (rows, rows_val_pos) =
        build_axis(&view.row_ivd, view, cache, &values, (table_layout, table_subtotals, table_subtotals_top), &mut filters, &mut axis_filtered);
    let (columns, cols_val_pos) =
        build_axis(&view.col_ivd, view, cache, &values, (table_layout, table_subtotals, table_subtotals_top), &mut filters, &mut axis_filtered);

    for &(vd_idx, vi_idx) in &view.pages {
        let Some((col, group)) = cache_field_ref(cache, vd_idx) else { continue };
        let selected = resolve_page_selection(view.vds.get(vd_idx), cache.fields.get(vd_idx), vi_idx);
        filters.push(PivotFilter { source_col: col, selected, hidden: false, date_group: group });
    }

    let values_on_rows = rows_val_pos.is_some() || (cols_val_pos.is_none() && view.values_on_rows);
    let axis_val_pos = if values_on_rows { rows_val_pos } else { cols_val_pos };
    let axis_len = if values_on_rows { rows.len() } else { columns.len() };
    let values_position = axis_val_pos.or(view.values_pos).filter(|&p| p < axis_len);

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
        last_range: Some(view.range),
        ..PivotTable::default()
    };
    pt.normalize_filter_groups();
    Some(pt)
}

fn build_axis(
    ivd: &[i16],
    view: &RawView,
    cache: &LoadedCache,
    values: &[PivotValue],
    table_defaults: (PivotLayout, bool, bool),
    filters: &mut Vec<PivotFilter>,
    axis_filtered: &mut HashSet<String>,
) -> (Vec<PivotField>, Option<usize>) {
    let (table_layout, table_subtotals, table_subtotals_top) = table_defaults;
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
        let Some((col, group)) = cache_field_ref(cache, idx) else { continue };
        let labels = cache.fields.get(idx).map(|f| f.items.as_slice()).unwrap_or(&[]);
        let mut pf = PivotField { source_col: col.clone(), date_group: group, sort: PivotSort::None, ..PivotField::default() };
        if let Some(vd) = view.vds.get(idx) {
            pf.caption = vd.caption.clone();
            pf.sort = vd.sort;
            pf.sort_by = vd.sort_by_di.and_then(|di| values.get(di)).map(|v| v.name.clone());
            pf.subtotal = (vd.default_subtotal != table_subtotals).then_some(vd.default_subtotal);
            let own_layout = if vd.outline.unwrap_or(false) { PivotLayout::Outline } else { PivotLayout::Tabular };
            pf.layout = (own_layout != table_layout).then_some(own_layout);
            if let Some(own_top) = vd.subtotal_top {
                pf.subtotal_top = (own_top != table_subtotals_top).then_some(own_top);
            }
            populate_field_items(vd, labels, &col, group, &mut pf, filters, axis_filtered);
        }
        fields.push(pf);
    }
    (fields, values_at)
}

fn populate_field_items(
    vd: &RawVd,
    labels: &[String],
    col: &str,
    group: PivotDateGroup,
    pf: &mut PivotField,
    filters: &mut Vec<PivotFilter>,
    axis_filtered: &mut HashSet<String>,
) {
    let data_items: Vec<&RawVi> = vd.items.iter().filter(|it| it.is_data).collect();
    let label_of = |it: &RawVi| it.cache_idx.and_then(|k| labels.get(k)).cloned();
    pf.collapsed_items = data_items.iter().filter(|it| it.collapsed).filter_map(|it| label_of(it)).collect();
    pf.item_captions = data_items.iter().filter_map(|it| Some((label_of(it)?, it.caption.as_ref()?.clone()))).collect();
    if data_items.iter().any(|it| it.hidden) && axis_filtered.insert(col.to_lowercase()) {
        let shown: Vec<String> = data_items.iter().filter(|it| !it.hidden).filter_map(|it| label_of(it)).collect();
        filters.push(PivotFilter { source_col: col.to_string(), selected: Some(shown), hidden: false, date_group: group });
    }
}

fn resolve_page_selection(vd: Option<&RawVd>, cf: Option<&CacheField>, vi_idx: u16) -> Option<Vec<String>> {
    let labels = cf.map(|f| f.items.as_slice()).unwrap_or(&[]);
    if vi_idx != 0x7FFD {
        let item = vd?.items.get(usize::from(vi_idx))?;
        let label = item.cache_idx.and_then(|k| labels.get(k))?.clone();
        return Some(vec![label]);
    }
    let vd = vd?;
    let data_items: Vec<&RawVi> = vd.items.iter().filter(|it| it.is_data).collect();
    if data_items.iter().any(|it| it.hidden) {
        let shown: Vec<String> =
            data_items.iter().filter(|it| !it.hidden).filter_map(|it| it.cache_idx.and_then(|k| labels.get(k)).cloned()).collect();
        return Some(shown);
    }
    None
}
