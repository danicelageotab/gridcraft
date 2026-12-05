use std::collections::HashMap;
use std::io::{self, BufWriter, Write};

use gridcraft_engine::cf::{CfCache, CfLook};
use gridcraft_engine::core::{CellRef, MAX_COLS, MAX_ROWS, RangeRef, Value, col_to_letters};
use gridcraft_engine::display::{CellLook, cell_look};
use gridcraft_engine::model::{
    Alignment, Anchor, AnchorMode, BorderLine, BorderStyle, Color, DrawingRef, Font, HAlign, LineIndex, LineInfo, NoteBox, RichText, Sheet, StyleId,
    Theme, Underline, VertAlign, Workbook,
};
use gridcraft_ui_egui::grid::display::{DisplayText, SheetText, TextContext};
use serde::Serialize;
use serde_json::json;

pub(super) fn run(args: &[String]) -> Result<(), String> {
    let a = super::Args::parse(args, &["sheet", "range", "region", "max-cells"], &["json"])?;
    let path = a.pos(0, "<file>")?;
    a.no_extra(1)?;
    let range = a.opt("range").map(|arg| RangeRef::parse(arg).ok_or_else(|| format!("invalid display range: {arg}"))).transpose()?;
    let max_cells = a
        .opt("max-cells")
        .map(|arg| arg.parse::<u64>().ok().filter(|&n| n > 0).ok_or_else(|| format!("invalid --max-cells: {arg} (expected a positive integer)")))
        .transpose()?;
    if !a.has("json") {
        return Err("display requires --json".into());
    }
    let session = super::open(path, a.region()?)?;
    let wb = &session.doc().map_err(|err| err.to_string())?.wb;
    let index =
        a.opt("sheet").map(|name| wb.sheets.iter().position(|sh| sh.name == name).ok_or_else(|| format!("sheet not found: {name}"))).transpose()?;
    let mut out = BufWriter::new(io::stdout().lock());
    dump(&mut out, wb, index, range, max_cells).and_then(|()| out.flush()).map_err(|err| err.to_string())
}

// Merge two already ordered streams, coalescing coordinate collisions (e.g. styled spill cells).
fn union<T: Ord + Copy>(a: impl Iterator<Item = T>, b: impl Iterator<Item = T>) -> impl Iterator<Item = T> {
    let (mut a, mut b) = (a.peekable(), b.peekable());
    std::iter::from_fn(move || match (a.peek(), b.peek()) {
        (Some(x), Some(y)) if x == y => {
            b.next();
            a.next()
        }
        (Some(x), Some(y)) if x > y => b.next(),
        (None, _) => b.next(),
        _ => a.next(),
    })
}

fn coordinates(sh: &Sheet, r: RangeRef, styled_extent: Option<RangeRef>) -> impl Iterator<Item = CellRef> + '_ {
    let stored = sh.cells.iter_range(r).map(|(c, _)| c);
    // Jump over unrelated spills on the same row, rather than scanning the entire span of keys
    // between the range's corners when only a narrow column selection was requested.
    let mut at = r.start;
    let spills = std::iter::from_fn(move || {
        loop {
            let (&c, _) = sh.spill.range(at..).next()?;
            if c.row > r.end.row {
                return None;
            }
            if c.col < r.start.col {
                at = CellRef::new(c.row, r.start.col);
            } else if c.col > r.end.col {
                at = CellRef::new(c.row + 1, r.start.col);
            } else {
                at = CellRef::new(c.row, c.col + 1);
                return Some(c);
            }
        }
    });
    union(union(stored, spills), styled_blanks(sh, styled_extent))
}

/// Positions within the covered extent whose only style is a row style (`customFormat`) or a
/// column style other than the default, in row-major order. Stored positions may repeat;
/// [`union`] coalesces them. Bounded by the extent, even under a whole-width column style.
fn styled_blanks(sh: &Sheet, b: Option<RangeRef>) -> impl Iterator<Item = CellRef> + '_ {
    let styled = |l: &LineInfo| l.style.is_some_and(|s| s != StyleId::DEFAULT);
    let cols: std::rc::Rc<[u32]> = match b {
        Some(b) => sh.cols.range(b.start.col..=b.end.col).filter(|(_, l)| styled(l)).map(|(&c, _)| c).collect(),
        None => std::rc::Rc::new([]),
    };
    // Without styled columns only styled rows can contribute, so skip the others.
    let (every_row, styled_rows) = match b {
        Some(b) if !cols.is_empty() => (Some(b.start.row..=b.end.row), None),
        Some(b) => (None, Some(sh.rows.range(b.start.row..=b.end.row).filter(|(_, l)| l.style.is_some()).map(|(&row, _)| row))),
        None => (None, None),
    };
    every_row.into_iter().flatten().chain(styled_rows.into_iter().flatten()).filter_map(move |row| b.map(|b| (b, row))).flat_map(move |(b, row)| {
        let cols = std::rc::Rc::clone(&cols);
        // A row style replaces the column styles across the row, the default style included.
        let (whole, own) = match sh.rows.get(&row).and_then(|l| l.style) {
            Some(s) if s != StyleId::DEFAULT => (Some(b.start.col..=b.end.col), 0),
            Some(_) => (None, 0),
            None => (None, cols.len()),
        };
        whole.into_iter().flatten().chain((0..own).map(move |i| cols[i])).map(move |col| CellRef::new(row, col))
    })
}

/// The rows `--max-cells` keeps, by the same rule as the Excel comparison dump: when the
/// rectangle the dump covers (`r` within the extent [`styled_blanks`]
/// uses) has more than `max_cells` positions, only its first `max(1, max_cells / columns)` rows.
#[derive(Clone, Copy, Serialize)]
struct RowCut {
    first_row: u32,
    used_rows: u32,
    read_rows: u32,
}

/// The kept portion of the covered rectangle and the cut, or `None` when the rectangle fits.
fn row_cut(b: RangeRef, max_cells: u64) -> Option<(RangeRef, RowCut)> {
    let used_rows = b.end.row - b.start.row + 1;
    let cols = u64::from(b.end.col - b.start.col + 1);
    if u64::from(used_rows) * cols <= max_cells {
        return None;
    }
    // At most `used_rows`, since `used_rows * cols > max_cells` and `used_rows >= 1`.
    let read_rows = (max_cells / cols).max(1) as u32;
    Some((RangeRef::new(b.start, CellRef::new(b.start.row + read_rows - 1, b.end.col)), RowCut { first_row: b.start.row + 1, used_rows, read_rows }))
}

fn dump(out: &mut impl Write, wb: &Workbook, index: Option<usize>, selection: Option<RangeRef>, max_cells: Option<u64>) -> io::Result<()> {
    let mut context = TextContext::new(wb);
    let normal =
        &wb.cell_styles.iter().find(|(name, _)| name.eq_ignore_ascii_case("Normal")).map_or(wb.styles.get(StyleId::DEFAULT), |(_, s)| s).font;
    write!(out, "{{\"version\":1,\"normal_font\":")?;
    serde_json::to_writer(&mut *out, &FontRecord::new(normal, &wb.theme))?;
    write!(out, ",\"sheets\":[")?;
    let mut first = true;
    for (si, sh) in wb.sheets.iter().enumerate().filter(|(si, _)| index.is_none_or(|i| i == *si)) {
        comma(out, &mut first)?;
        dump_sheet(out, wb, si, sh, selection, max_cells, &mut context)?;
    }
    writeln!(out, "]}}")
}

fn dump_sheet(
    out: &mut impl Write,
    wb: &Workbook,
    si: usize,
    sh: &Sheet,
    selection: Option<RangeRef>,
    max_cells: Option<u64>,
    context: &mut TextContext,
) -> io::Result<()> {
    let selected = selection.unwrap_or_else(|| RangeRef::new(CellRef::new(0, 0), CellRef::new(MAX_ROWS - 1, MAX_COLS - 1)));
    // Cells, styled blanks, spills, merges and rows below the cut are omitted; columns and drawings
    // aren't cut, as in the Excel dump, which reads every column of its used range and the whole shape
    // collection. Metadata above the cut stays exactly as without it. Discover the full extent once.
    let covered = sh.used_range().and_then(|u| u.intersection(&selected));
    let cut = covered.zip(max_cells).and_then(|(b, n)| row_cut(b, n));
    let styled_extent = cut.map(|(r, _)| r).or(covered);
    // Positions are enumerated only inside the kept rectangle; row and merge metadata over the
    // selection down to the last kept row.
    let r = cut.map_or(selected, |(r, _)| r);
    let kept = cut.map_or(selected, |(r, _)| RangeRef::new(selected.start, CellRef::new(r.end.row, selected.end.col)));
    let (fr, fc) = sh.freeze.unwrap_or_default();
    write!(out, "{{\"name\":")?;
    serde_json::to_writer(&mut *out, &sh.name)?;
    write!(out, ",\"view\":")?;
    serde_json::to_writer(
        &mut *out,
        &json!({
            "index": si, "visibility": sh.visibility, "mode": sh.view, "zoom_percent": sh.zoom, "gridlines": sh.show_gridlines,
            "right_to_left": sh.right_to_left, "show_zeros": sh.show_zeros, "show_formulas": sh.show_formulas,
            "tab_color": sh.tab_color.and_then(|c| c.resolve(&wb.theme)), "freeze": {"rows": fr, "columns": fc},
            "range": selection.map(|r| r.a1())
        }),
    )?;
    write!(out, ",\"standard_dimensions\":")?;
    let (digit_px, padding_px) = sh.geometry.digit_and_padding_px();
    serde_json::to_writer(
        &mut *out,
        &json!({
            "width_pt": dimension(f64::from(sh.default_col_width), PT), "width_px": dimension(f64::from(sh.default_col_width), 1.0),
            "height_pt": dimension(f64::from(sh.default_row_height), PT), "height_px": dimension(f64::from(sh.default_row_height), 1.0),
            "width_chars": sh.geometry.width_chars(f64::from(sh.default_col_width)),
            "digit_width_px": digit_px, "padding_px": padding_px,
            "geometry_profile": if sh.geometry == gridcraft_engine::model::Geometry::Legacy { "legacy" } else { "excel-mac" },
        }),
    )?;
    let merges = sh.merges.iter().filter(|m| m.intersects(&kept));
    write!(out, ",\"merges\":")?;
    array(out, merges.map(RangeRef::a1))?;
    write!(out, ",\"drawings\":")?;
    drawings(out, sh, selection)?;
    write!(out, ",\"cells\":[")?;
    let mut cells = coordinates(sh, r, styled_extent).peekable();
    let layout = SheetText::new(wb, si, sh);
    let mut cf = CfCache::new();
    let mut first = true;
    let mut used_cols = vec![false; (selected.end.col - selected.start.col + 1) as usize];
    while cells.peek().is_some() {
        let frame = context.frame();
        for c in cells.by_ref().take(512) {
            used_cols[(c.col - selected.start.col) as usize] = true;
            let raw = sh.value_ref(c).unwrap_or(&Value::Empty);
            let look = cell_look(wb, si, sh, c, &mut cf);
            let text = layout.cell(&frame, c, raw, &look);
            let direct = &wb.styles.get(sh.style_id(c)).borders;
            comma(out, &mut first)?;
            let mut record = CellRecord::new(c, raw, &look, direct, text, &wb.theme);
            if let Some(rich) = sh.cell(c).and_then(|cell| wb.cell_runs(cell)) {
                record.runs = Some(RunRecord::list(rich, &look.style.font, &record.font, wb));
            }
            serde_json::to_writer(&mut *out, &record)?;
        }
    }
    write!(out, "],\"columns\":")?;
    for (&col, _) in sh.cols.range(selected.start.col..=selected.end.col) {
        used_cols[(col - selected.start.col) as usize] = true;
    }
    array(
        out,
        used_cols.into_iter().enumerate().filter(|(_, used)| *used).map(|(i, _)| {
            let col = selected.start.col + i as u32;
            let line = sh.cols.get(&col);
            let size = line.and_then(|l| l.size);
            let px = f64::from(sh.col_width(col));
            let configured_px = f64::from(size.unwrap_or(sh.default_col_width));
            Column {
                column: col_to_letters(col),
                width_pt: dimension(px, PT),
                width_px: dimension(px, 1.0),
                width_chars: sh.geometry.width_chars(px),
                hidden: sh.is_col_hidden(col),
                custom: size.is_some(),
                configured_width_pt: dimension(configured_px, PT),
                configured_width_px: dimension(configured_px, 1.0),
            }
        }),
    )?;
    write!(out, ",\"rows\":")?;
    let mut previous_row = None;
    let used_rows = coordinates(sh, r, styled_extent).filter_map(|c| (previous_row.replace(c.row) != Some(c.row)).then_some(c.row));
    let rows = union(used_rows, sh.rows.range(kept.start.row..=kept.end.row).map(|(&row, _)| row));
    array(
        out,
        rows.map(|row| {
            let line = sh.rows.get(&row);
            let px = f64::from(sh.row_height(row));
            let configured_px = f64::from(line.and_then(|l| l.size).unwrap_or(sh.default_row_height));
            Row {
                row: row + 1,
                height_pt: dimension(px, PT),
                height_px: dimension(px, 1.0),
                hidden: line.is_some_and(|l| l.hidden),
                custom: line.is_some_and(|l| l.custom),
                configured_height_pt: dimension(configured_px, PT),
                configured_height_px: dimension(configured_px, 1.0),
            }
        }),
    )?;
    if let Some((_, cut)) = cut {
        write!(out, ",\"limits\":")?;
        serde_json::to_writer(&mut *out, &json!({ "max_cells": cut }))?;
    }
    write!(out, "}}")
}

const PT: f64 = 72.0 / 96.0;

// Round only serialized geometry, after unit conversion; layout and hit-testing use model precision.
fn dimension(model_px: f64, scale: f64) -> f64 {
    (model_px * scale * 100.0).round() / 100.0 + 0.0
}

fn comma(out: &mut impl Write, first: &mut bool) -> io::Result<()> {
    if !std::mem::replace(first, false) {
        write!(out, ",")?;
    }
    Ok(())
}

fn array(out: &mut impl Write, items: impl IntoIterator<Item = impl Serialize>) -> io::Result<()> {
    write!(out, "[")?;
    let mut first = true;
    for item in items {
        comma(out, &mut first)?;
        serde_json::to_writer(&mut *out, &item)?;
    }
    write!(out, "]")
}

#[derive(Serialize)]
struct Column {
    column: String,
    width_pt: f64,
    width_px: f64,
    width_chars: f64,
    hidden: bool,
    custom: bool,
    configured_width_pt: f64,
    configured_width_px: f64,
}

#[derive(Serialize)]
struct Row {
    row: u32,
    height_pt: f64,
    height_px: f64,
    hidden: bool,
    custom: bool,
    configured_height_pt: f64,
    configured_height_px: f64,
}

#[derive(Serialize)]
struct CellRecord<'a> {
    a1: String,
    text: String,
    raw: &'a Value,
    number_format: &'a str,
    font: FontRecord<'a>,
    fill: Option<[u8; 3]>,
    /// `"gradient"` for a gradient fill (`fill` is its first stop's colour); absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    fill_pattern: Option<&'static str>,
    conditional: Option<Conditional<'a>>,
    borders: Borders,
    /// The cell's own borders, where a table, PivotTable or conditional format changes a side.
    #[serde(skip_serializing_if = "Option::is_none")]
    direct_borders: Option<Borders>,
    alignment: Alignment,
    painted_horizontal: Option<HAlign>,
    /// The formatted runs of a rich text value, each with the font it shows; absent for plain text.
    #[serde(skip_serializing_if = "Option::is_none")]
    runs: Option<Vec<RunRecord<'a>>>,
}

#[derive(Serialize)]
struct RunRecord<'a> {
    text: &'a str,
    font: RunFontRecord<'a>,
}

/// A run's font: [`FontRecord`]'s fields, with the vertical alignment runs often state.
#[derive(Serialize)]
struct RunFontRecord<'a> {
    name: std::borrow::Cow<'a, str>,
    size_pt: f32,
    bold: bool,
    italic: bool,
    underline: Underline,
    strike: bool,
    color: [u8; 3],
    vert_align: VertAlign,
}

impl<'a> RunRecord<'a> {
    /// The runs over the cell's effective font `base`. A run that states no colour shows the
    /// cell's displayed colour (`shown`, which a number format can set).
    fn list(rich: &'a RichText, base: &'a Font, shown: &FontRecord<'_>, wb: &Workbook) -> Vec<Self> {
        rich.runs
            .iter()
            .map(|r| {
                let f = r.font.as_ref().map_or(std::borrow::Cow::Borrowed(base), |rf| std::borrow::Cow::Owned(rf.over(base, &wb.theme)));
                let color =
                    r.font.as_ref().and_then(|rf| rf.color).map_or(shown.color, |ink| ink.resolve(&wb.theme, wb.run_palette()).unwrap_or([0, 0, 0]));
                RunRecord {
                    text: &r.text,
                    font: RunFontRecord {
                        size_pt: f.size,
                        bold: f.bold,
                        italic: f.italic,
                        underline: f.underline,
                        strike: f.strike,
                        color,
                        vert_align: f.vert,
                        name: match f {
                            std::borrow::Cow::Borrowed(f) => std::borrow::Cow::Borrowed(&f.name),
                            std::borrow::Cow::Owned(f) => std::borrow::Cow::Owned(f.name),
                        },
                    },
                }
            })
            .collect()
    }
}

impl<'a> CellRecord<'a> {
    fn new(
        c: CellRef,
        raw: &'a Value,
        look: &'a CellLook,
        direct: &gridcraft_engine::model::Borders,
        text: Option<DisplayText>,
        theme: &Theme,
    ) -> Self {
        let s = &look.style;
        let mut font = FontRecord::new(&s.font, theme);
        let (text, painted_horizontal) = match text {
            Some(t) => {
                font.color = t.color;
                (t.text, Some(t.horizontal))
            }
            None => (String::new(), None),
        };
        // A colour scale replaces the fill, gradient or not.
        let gradient = s.fill.gradient && look.conditional.as_ref().is_none_or(|cf| cf.scale_fill.is_none());
        let (borders, direct) = (sides(&s.borders, theme), sides(direct, theme));
        Self {
            a1: c.a1(),
            text,
            raw,
            number_format: s.num_fmt.as_str(),
            font,
            fill: look.fill,
            fill_pattern: gradient.then_some("gradient"),
            conditional: look.conditional.as_ref().map(Conditional::from),
            // Only table, PivotTable and conditional styles make the effective borders differ from the cell's own.
            direct_borders: (direct != borders).then_some(direct),
            borders,
            alignment: s.align,
            painted_horizontal,
            runs: None,
        }
    }
}

fn sides(b: &gridcraft_engine::model::Borders, theme: &Theme) -> Borders {
    Borders {
        left: border(b.left, theme),
        right: border(b.right, theme),
        top: border(b.top, theme),
        bottom: border(b.bottom, theme),
        diagonal_up: border(b.diag_up, theme),
        diagonal_down: border(b.diag_down, theme),
    }
}

#[derive(Serialize)]
struct FontRecord<'a> {
    name: &'a str,
    size_pt: f32,
    bold: bool,
    italic: bool,
    underline: Underline,
    strike: bool,
    color: [u8; 3],
}

impl<'a> FontRecord<'a> {
    fn new(f: &'a Font, theme: &Theme) -> Self {
        Self { name: &f.name, size_pt: f.size, bold: f.bold, italic: f.italic, underline: f.underline, strike: f.strike, color: rgb(f.color, theme) }
    }
}

fn rgb(color: Color, theme: &Theme) -> [u8; 3] {
    color.resolve(theme).unwrap_or([0, 0, 0])
}

#[derive(PartialEq, Serialize)]
struct Borders {
    left: Option<Border>,
    right: Option<Border>,
    top: Option<Border>,
    bottom: Option<Border>,
    diagonal_up: Option<Border>,
    diagonal_down: Option<Border>,
}

#[derive(PartialEq, Serialize)]
struct Border {
    style: BorderStyle,
    color: [u8; 3],
}

fn border(line: BorderLine, theme: &Theme) -> Option<Border> {
    (!line.is_none()).then(|| Border { style: line.style, color: rgb(line.color, theme) })
}

#[derive(Serialize)]
struct Conditional<'a> {
    differential_style: bool,
    scale_fill: Option<[u8; 3]>,
    bar: Option<Bar>,
    icon: Option<Icon<'a>>,
    hide_value: bool,
}

impl<'a> From<&'a CfLook> for Conditional<'a> {
    fn from(cf: &'a CfLook) -> Self {
        Self {
            differential_style: cf.style.is_some(),
            scale_fill: cf.scale_fill,
            bar: cf.bar.map(|(fraction, color, gradient)| Bar { fraction, color, gradient }),
            icon: cf.icon.as_ref().map(|(set, index)| Icon { set, index: *index }),
            hide_value: cf.hide_value,
        }
    }
}

#[derive(Serialize)]
struct Bar {
    fraction: f32,
    color: [u8; 3],
    gradient: bool,
}

#[derive(Serialize)]
struct Icon<'a> {
    set: &'a str,
    index: usize,
}

#[derive(Serialize)]
struct Drawing<'a> {
    kind: &'static str,
    id: Option<u32>,
    title: Option<&'a str>,
    anchor: AnchorRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<DrawingParent>,
}

#[derive(Clone, Copy, Serialize)]
struct DrawingParent {
    kind: &'static str,
    id: u32,
}

#[derive(Serialize)]
struct AnchorRecord {
    cell: String,
    dx_pt: f64,
    dy_pt: f64,
    width_pt: f64,
    height_pt: f64,
    mode: AnchorMode,
}

fn drawings(out: &mut impl Write, sh: &Sheet, selection: Option<RangeRef>) -> io::Result<()> {
    let cols = LineIndex::new(&sh.cols, sh.default_col_width, MAX_COLS);
    let rows = LineIndex::new(&sh.rows, sh.default_row_height, MAX_ROWS);
    let box_of = |c: CellRef| (cols.start(c.col), rows.start(c.row));
    let bounds = selection.map(|r| (box_of(r.start), box_of(CellRef::new(r.end.row + 1, r.end.col + 1))));
    let mut parents = HashMap::new();
    for (member, id) in gridcraft_xlsx::chart_drawing_parents(sh) {
        parents.insert(member, DrawingParent { kind: "chart", id });
    }
    // Keep the first group for a member, consistent with Sheet::parent_group. Explicit group
    // membership wins over imported chart mirror metadata if both describe the same object.
    for group in sh.groups.iter().rev() {
        for &member in &group.members {
            parents.insert(member, DrawingParent { kind: "group", id: group.id });
        }
    }
    write!(out, "[")?;
    let mut first = true;
    let mut emit = |kind, id, title, a: Anchor, member: Option<DrawingRef>| {
        let (x, y) = box_of(a.cell);
        let x = x + f64::from(a.dx);
        let y = y + f64::from(a.dy);
        if bounds.is_some_and(|((l, t), (r, b))| x >= r || y >= b || x + f64::from(a.width) <= l || y + f64::from(a.height) <= t) {
            return Ok(());
        }
        let anchor = AnchorRecord {
            cell: a.cell.a1(),
            dx_pt: dimension(f64::from(a.dx), PT),
            dy_pt: dimension(f64::from(a.dy), PT),
            width_pt: dimension(f64::from(a.width), PT),
            height_pt: dimension(f64::from(a.height), PT),
            mode: a.mode,
        };
        comma(out, &mut first)?;
        let parent = member.and_then(|m| parents.get(&m).copied());
        serde_json::to_writer(&mut *out, &Drawing { kind, id, title, anchor, parent }).map_err(io::Error::from)
    };
    for obj in &sh.charts {
        emit("chart", Some(obj.id), obj.title.as_deref(), obj.anchor, Some(DrawingRef::Chart(obj.id)))?;
    }
    for obj in &sh.images {
        emit("image", Some(obj.id), Some(obj.alt.as_str()), obj.anchor, Some(DrawingRef::Image(obj.id)))?;
    }
    for obj in &sh.shapes {
        emit("shape", Some(obj.id), Some(obj.text.as_str()), obj.anchor, Some(DrawingRef::Shape(obj.id)))?;
    }
    for obj in &sh.slicers {
        emit("slicer", Some(obj.id), Some(obj.caption.as_str()), obj.anchor, Some(DrawingRef::Slicer(obj.id)))?;
    }
    for obj in &sh.controls {
        emit("control", Some(obj.id), None, obj.anchor, None)?;
    }
    for obj in &sh.groups {
        if let Some(a) = sh.group_anchor(obj.id) {
            emit("group", Some(obj.id), None, a, Some(DrawingRef::Group(obj.id)))?;
        }
    }
    // Visible notes, as Excel lists them among the sheet's shapes; hidden notes aren't listed.
    for (&cell, cm) in sh.comments.iter().filter(|(_, cm)| cm.visible && !cm.threaded) {
        let [(from, dx, dy), (to, tx, ty)] = cm.note_box.as_ref().unwrap_or(&NoteBox::DEFAULT).corners(cell);
        // Excel for Mac measures legacy note offsets as points. A default box is written with the
        // same `<x:Anchor>` numbers as an imported one, so both use that unit; the model and the
        // workbook writer keep their original units, and only this projection uses the profile.
        let unit = if matches!(sh.geometry, gridcraft_engine::model::Geometry::Mac { .. }) { 1.0 / PT } else { 1.0 };
        let (x1, y1) = (cols.start(from.col) + f64::from(dx) * unit, rows.start(from.row) + f64::from(dy) * unit);
        let (x2, y2) = (cols.start(to.col) + f64::from(tx) * unit, rows.start(to.row) + f64::from(ty) * unit);
        // Offsets can run past a line (or across hidden lines); report the actual corner cell.
        let corner = CellRef::new(rows.at(y1), cols.at(x1));
        let anchor = Anchor {
            cell: corner,
            dx: (x1 - cols.start(corner.col)) as f32,
            dy: (y1 - rows.start(corner.row)) as f32,
            width: (x2 - x1).max(0.0) as f32,
            height: (y2 - y1).max(0.0) as f32,
            // Notes are saved with `<x:MoveWithCells/>` and `<x:SizeWithCells/>`, which Excel
            // reads reversed (MS-OI29500): neither moved nor sized with cells.
            mode: AnchorMode::Absolute,
        };
        emit("note", None, None, anchor, None)?;
    }
    write!(out, "]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_engine::Session;
    use gridcraft_engine::model::{
        Cell, CfOperator, CfRule, CfValueKind, Comment, CondFormat, Fill, FormControl, NoteCorner, NumFmt, PatternType, Style,
    };
    use serde_json::Value as Json;
    use std::sync::Arc;

    fn address(s: &str) -> CellRef {
        CellRef::parse(s).unwrap()
    }
    fn range(s: &str) -> RangeRef {
        RangeRef::parse(s).unwrap()
    }

    fn render(wb: &Workbook, selection: Option<&str>) -> Json {
        render_bounded(wb, selection, None)
    }

    fn render_bounded(wb: &Workbook, selection: Option<&str>, max_cells: Option<u64>) -> Json {
        let mut out = Vec::new();
        dump(&mut out, wb, None, selection.map(range), max_cells).unwrap();
        serde_json::from_slice(&out).unwrap()
    }

    // Original synthetic DrawingML: a nested group and a separate chart with its own text box.
    fn drawing_package() -> Vec<u8> {
        const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        const SHEET: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        const MAIN: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
        const CHART: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
        let rel = |kind: &str, target: &str| {
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/{kind}" Target="{target}"/></Relationships>"#
            )
        };
        let frame = |id, name: &str, x| {
            format!(
                r#"<xdr:graphicFrame><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="{name}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="{x}" y="0"/><a:ext cx="500000" cy="500000"/></xdr:xfrm><a:graphic><a:graphicData uri="{CHART}"><c:chart r:id="rId1"/></a:graphicData></a:graphic></xdr:graphicFrame>"#
            )
        };
        let shape = |id, x| {
            format!(
                r#"<xdr:sp><xdr:nvSpPr><xdr:cNvPr id="{id}" name="Box {id}"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:xfrm><a:off x="{x}" y="600000"/><a:ext cx="250000" cy="200000"/></a:xfrm><a:prstGeom prst="rect"/></xdr:spPr><xdr:txBody><a:p><a:r><a:t>Box {id}</a:t></a:r></a:p></xdr:txBody></xdr:sp>"#
            )
        };
        let group = |id, children: String| {
            format!(
                r#"<xdr:grpSp><xdr:nvGrpSpPr><xdr:cNvPr id="{id}" name="Group {id}"/><xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1500000" cy="900000"/><a:chOff x="0" y="0"/><a:chExt cx="1500000" cy="900000"/></a:xfrm></xdr:grpSpPr>{children}</xdr:grpSp>"#
            )
        };
        let anchor = |x, child: String| {
            format!(r#"<xdr:absoluteAnchor><xdr:pos x="{x}" y="0"/><xdr:ext cx="1500000" cy="900000"/>{child}<xdr:clientData/></xdr:absoluteAnchor>"#)
        };
        let inner = group(2, frame(3, "Inner chart", 600_000) + &shape(4, 300_000) + &shape(5, 600_000));
        let outer = group(1, frame(6, "Outer chart", 0) + &inner + &shape(7, 0) + &shape(8, 900_000));
        let drawing = format!(
            r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="{MAIN}" xmlns:c="{CHART}" xmlns:r="{REL}">{}{}</xdr:wsDr>"#,
            anchor(0, outer),
            anchor(3_000_000, frame(9, "Annotated chart", 0).replace("rId1", "rId2"))
        );
        let drawing_rels = rel("chart", "../charts/chart1.xml")
            .replace("</Relationships>", &format!(r#"<Relationship Id="rId2" Type="{REL}/chart" Target="../charts/chart2.xml"/></Relationships>"#));
        let chart = |title: &str, children: &str| {
            format!(
                r#"<c:chartSpace xmlns:c="{CHART}" xmlns:a="{MAIN}" xmlns:r="{REL}"><c:chart><c:title><c:tx><c:rich><a:p><a:r><a:t>{title}</a:t></a:r></a:p></c:rich></c:tx></c:title><c:plotArea><c:lineChart><c:grouping val="standard"/><c:ser><c:idx val="0"/><c:val><c:numRef><c:f>Data!$A$1:$A$1</c:f></c:numRef></c:val></c:ser></c:lineChart></c:plotArea></c:chart>{children}</c:chartSpace>"#
            )
        };
        let text_box = format!(
            r#"<c:userShapes xmlns:c="{CHART}" xmlns:cdr="http://schemas.openxmlformats.org/drawingml/2006/chartDrawing" xmlns:a="{MAIN}"><cdr:relSizeAnchor><cdr:from><cdr:x>0.2</cdr:x><cdr:y>0.2</cdr:y></cdr:from><cdr:to><cdr:x>0.8</cdr:x><cdr:y>0.8</cdr:y></cdr:to><cdr:sp><cdr:nvSpPr><cdr:cNvPr id="1" name="Inside"/><cdr:cNvSpPr txBox="1"/></cdr:nvSpPr><cdr:spPr><a:prstGeom prst="rect"/></cdr:spPr><cdr:txBody><a:p><a:r><a:t>Inside chart</a:t></a:r></a:p></cdr:txBody></cdr:sp></cdr:relSizeAnchor></c:userShapes>"#
        );
        let content_types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/charts/chart1.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/><Override PartName="/xl/charts/chart2.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+xml"/><Override PartName="/xl/drawings/annotations.xml" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chartshapes+xml"/></Types>"#;
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (path, xml) in [
            ("[Content_Types].xml", content_types.to_owned()),
            ("_rels/.rels", rel("officeDocument", "xl/workbook.xml")),
            ("xl/_rels/workbook.xml.rels", rel("worksheet", "worksheets/sheet1.xml")),
            (
                "xl/workbook.xml",
                format!(r#"<workbook xmlns="{SHEET}" xmlns:r="{REL}"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#),
            ),
            ("xl/worksheets/sheet1.xml", format!(r#"<worksheet xmlns="{SHEET}" xmlns:r="{REL}"><sheetData/><drawing r:id="rId1"/></worksheet>"#)),
            ("xl/worksheets/_rels/sheet1.xml.rels", rel("drawing", "../drawings/drawing1.xml")),
            ("xl/drawings/drawing1.xml", drawing),
            ("xl/drawings/_rels/drawing1.xml.rels", drawing_rels),
            ("xl/charts/chart1.xml", chart("Grouped", "")),
            ("xl/charts/chart2.xml", chart("Annotated", r#"<c:userShapes r:id="rId1"/>"#)),
            ("xl/charts/_rels/chart2.xml.rels", rel("chartUserShapes", "../drawings/annotations.xml")),
            ("xl/drawings/annotations.xml", text_box),
        ] {
            zip.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn drawing_workbook() -> Workbook {
        gridcraft_xlsx::read_xlsx(&drawing_package()).unwrap().0
    }

    #[test]
    fn display_names_immediate_drawing_parents() {
        let wb = drawing_workbook();
        let sh = wb.sheet(0).unwrap();
        let result = render(&wb, None);
        let drawings = result["sheets"][0]["drawings"].as_array().unwrap();
        let by = |kind, id| drawings.iter().find(|d| d["kind"] == kind && d["id"] == id).unwrap();
        assert_eq!((sh.charts.len(), sh.shapes.len(), sh.groups.len()), (3, 5, 2));
        assert_eq!(drawings.len(), 10);
        let outer = sh.groups.iter().find(|g| g.name == "Group 1").unwrap();
        let inner = sh.groups.iter().find(|g| g.name == "Group 2").unwrap();
        assert!(by("group", outer.id).get("parent").is_none());
        assert_eq!(by("group", inner.id)["parent"], json!({"kind": "group", "id": outer.id}));
        for group in [outer, inner] {
            for member in &group.members {
                let drawing = match *member {
                    DrawingRef::Chart(id) => Some(("chart", id)),
                    DrawingRef::Shape(id) => Some(("shape", id)),
                    DrawingRef::Group(id) => Some(("group", id)),
                    _ => None,
                };
                let (kind, id) = drawing.unwrap();
                assert_eq!(by(kind, id)["parent"], json!({"kind": "group", "id": group.id}));
            }
        }
    }

    #[test]
    fn opaque_members_do_not_affect_display() {
        use gridcraft_engine::model::{OpaqueDrawing, OpaqueDrawingParts};

        let mut wb = drawing_workbook();
        let expected = render(&wb, None);
        let id = wb.next_object_id();
        let sh = wb.sheet_mut(0).unwrap();
        let anchor = Anchor { cell: address("X20"), ..sh.shapes[0].anchor };
        let fragment = r#"<xdr:pic xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing"/>"#;
        sh.opaque_drawings.push(OpaqueDrawing {
            id,
            anchor,
            xml: Arc::from(fragment),
            package: Arc::new(OpaqueDrawingParts { roots: vec![], parts: vec![] }),
        });
        sh.groups[0].members.push(DrawingRef::Opaque(id));
        assert_eq!(render(&wb, None), expected);
    }

    #[test]
    fn display_names_immediate_drawing_parents_for_chart_shapes() {
        let wb = drawing_workbook();
        let sh = wb.sheet(0).unwrap();
        let result = render(&wb, None);
        let drawings = result["sheets"][0]["drawings"].as_array().unwrap();
        let by = |kind, id| drawings.iter().find(|d| d["kind"] == kind && d["id"] == id).unwrap();
        let chart = sh.charts.iter().find(|c| c.title.as_deref() == Some("Annotated")).unwrap();
        let text_box = sh.shapes.iter().find(|s| s.text == "Inside chart").unwrap();
        assert!(by("chart", chart.id).get("parent").is_none());
        assert_eq!(by("shape", text_box.id)["parent"], json!({"kind": "chart", "id": chart.id}));
    }

    #[test]
    fn display_drops_chart_parent_once_the_chart_is_gone() {
        let mut wb = drawing_workbook();
        let sh = wb.sheet_mut(0).unwrap();
        let text_box = sh.shapes.iter().find(|s| s.text == "Inside chart").unwrap().id;
        sh.charts.retain(|c| c.title.as_deref() != Some("Annotated"));
        let result = render(&wb, None);
        let drawings = result["sheets"][0]["drawings"].as_array().unwrap();
        let shape = drawings.iter().find(|d| d["kind"] == "shape" && d["id"] == text_box).unwrap();
        assert!(shape.get("parent").is_none());
    }

    #[test]
    fn display_text_and_effective_styles() {
        let mut wb = Workbook::new();
        let mut values = Vec::new();
        for (col, code, value) in [
            ("A1", "yyyy-mm-dd", 45_293.0),
            ("B1", "$#,##0.00", 1234.5),
            ("C1", "[Red]0.00\" km\"", 2.5),
            ("D1", "0*.\"x\"", 2.0),
            ("E1", "yyyy-mm-dd", 45_293.0),
            ("F1", "General", 8.0),
            ("G1", "General", 4.0),
            ("G2", "General", 8.0),
            ("H1", "General", 4.0),
            ("H2", "General", 8.0),
            ("I1", "General", 7.0),
        ] {
            let style = wb.styles.derive(StyleId::DEFAULT, |s| s.num_fmt = NumFmt::new(code));
            let style = if col == "F1" {
                wb.styles.derive(style, |s| s.borders.bottom = BorderLine { style: BorderStyle::Double, color: Color::Auto })
            } else {
                style
            };
            values.push((address(col), Cell::styled(Value::Number(value), style)));
        }
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        sh.default_col_width = 140.0;
        sh.cols.insert(4, LineInfo { size: Some(24.0), ..LineInfo::default() });
        for (c, v) in values {
            sh.set_cell(c, v);
        }
        let mut style = Style::default();
        style.font.bold = true;
        style.font.italic = true;
        style.font.underline = Underline::Single;
        style.font.color = Color::rgb(15, 16, 17);
        style.borders.bottom = BorderLine::thin();
        style.num_fmt = NumFmt::new("0.0");
        for (r, rule) in [
            ("F1", CfRule::CellIs { op: CfOperator::Greater, a: "5".into(), b: None, style: Box::new(style) }),
            ("G1:G2", CfRule::ColorScale { stops: vec![(CfValueKind::Min, Color::rgb(255, 0, 0)), (CfValueKind::Max, Color::rgb(0, 255, 0))] }),
            (
                "H1:H2",
                CfRule::DataBar {
                    min: CfValueKind::Number(0.0),
                    max: CfValueKind::Max,
                    color: Color::rgb(0, 0, 255),
                    gradient: true,
                    show_value: false,
                },
            ),
            (
                "I1",
                CfRule::IconSet {
                    set: "3Arrows".into(),
                    thresholds: vec![CfValueKind::Number(0.0), CfValueKind::Number(3.0), CfValueKind::Number(6.0)],
                    reverse: false,
                    show_value: false,
                },
            ),
        ] {
            sh.cond_formats.push(CondFormat { ranges: vec![range(r)], rule, priority: 1, stop_if_true: false });
        }
        let result = render(&wb, Some("A1:I1"));
        let cells = result["sheets"][0]["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 9);
        assert_eq!(cells[0]["text"], "2024-01-02");
        assert!(cells[0].get("direct_borders").is_none(), "{}", cells[0]);
        assert_eq!(cells[1]["text"], "$1,234.50");
        assert_eq!(cells[2]["text"], "2.50 km");
        assert_eq!(cells[2]["font"]["color"], json!([255, 0, 0]));
        let fill = cells[3]["text"].as_str().unwrap();
        assert!(fill.starts_with("2..") && fill.ends_with('x'), "{fill:?}");
        let hash = cells[4]["text"].as_str().unwrap();
        assert!(hash.len() > 1 && hash.bytes().all(|b| b == b'#'), "{hash:?}");
        assert_eq!(cells[5]["text"], "8.0");
        assert_eq!(cells[5]["font"]["bold"], true);
        assert_eq!(cells[5]["font"]["italic"], true);
        assert_eq!(cells[5]["font"]["underline"], "Single");
        assert_eq!(cells[5]["font"]["color"], json!([15, 16, 17]));
        assert_eq!(cells[5]["borders"]["bottom"]["style"], "Thin");
        assert_eq!(cells[5]["direct_borders"]["bottom"]["style"], "Double", "the conditional format did not change the direct border");
        assert_eq!(cells[6]["fill"], json!([255, 0, 0]));
        assert_eq!(cells[7]["conditional"]["bar"], json!({"fraction": 0.55, "color": [0, 0, 255], "gradient": true}));
        assert_eq!(cells[7]["text"], "");
        assert_eq!(cells[7]["raw"], json!({"t": "Number", "v": 4.0}));
        assert_eq!(cells[8]["conditional"]["icon"], json!({"set": "3Arrows", "index": 2}));
    }

    /// A conditional format whose font states an automatic colour, no underline and bold,
    /// italic and strike off reports the effective font: the cell's own parts are cleared.
    #[test]
    fn display_reports_conditional_font_resets() {
        let mut wb = Workbook::new();
        let own = wb.styles.derive(StyleId::DEFAULT, |s| {
            s.font.color = Color::rgb(200, 30, 40);
            s.font.underline = Underline::Single;
            (s.font.bold, s.font.italic, s.font.strike) = (true, true, true);
        });
        let mut dxf = Style::default();
        let st = &mut dxf.dxf_stated;
        (st.color, st.underline, st.bold, st.italic, st.strike) = (true, true, true, true, true);
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        for a1 in ["A1", "B1"] {
            sh.set_cell(address(a1), Cell::styled(Value::Number(5.0), own));
        }
        let rule = CfRule::CellIs { op: CfOperator::Greater, a: "1".into(), b: None, style: Box::new(dxf) };
        sh.cond_formats.push(CondFormat { ranges: vec![range("A1")], rule, priority: 1, stop_if_true: false });
        let result = render(&wb, Some("A1:B1"));
        let cells = result["sheets"][0]["cells"].as_array().unwrap();
        let (shown, plain) = (&cells[0]["font"], &cells[1]["font"]);
        for field in ["color", "underline", "bold", "italic", "strike"] {
            assert_ne!(shown[field], plain[field], "{field}");
        }
        assert_eq!(shown["color"], json!([0, 0, 0]));
        assert_eq!(shown["underline"], "None");
        assert_eq!([&shown["bold"], &shown["italic"], &shown["strike"]], [&json!(false); 3]);
    }

    #[test]
    fn display_sparse_cells_geometry_and_drawing_intersection() {
        let mut wb = Workbook::new();
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        sh.default_col_width = 75.0;
        sh.default_row_height = 24.0;
        sh.cols.insert(1, LineInfo { size: Some(128.0), hidden: true, ..LineInfo::default() });
        sh.rows.insert(1, LineInfo { size: Some(32.0), custom: true, hidden: true, ..LineInfo::default() });
        sh.rows.insert(2, LineInfo { size: Some(40.0 / PT as f32), custom: true, ..LineInfo::default() });
        sh.freeze = Some((2, 1));
        sh.zoom = 125;
        sh.show_gridlines = false;
        sh.tab_color = Some(Color::rgb(40, 80, 160));
        sh.merges.push(range("A1:C1"));
        sh.set_cell(address("A1"), Cell::value(Value::text("anchor")));
        sh.set_cell(address("B1"), Cell::value(Value::text("covered")));
        sh.set_cell(address("C2"), Cell::value(Value::text("hidden")));
        sh.set_cell(address("XFD1048576"), Cell::value(Value::Bool(true)));
        sh.spill.insert(address("C3"), Value::Bool(false));
        sh.controls.push(FormControl {
            id: 7,
            anchor: Anchor { cell: address("A1"), dx: 10.0, dy: 4.0, width: 100.0, height: 20.0, mode: AnchorMode::default() },
            ..FormControl::default()
        });

        let all = render(&wb, None);
        assert_eq!(all["sheets"][0]["cells"].as_array().unwrap().len(), 5);
        let result = render(&wb, Some("B1:C3"));
        let sh = &result["sheets"][0];
        assert_eq!(sh["merges"], json!(["A1:C1"]));
        let cells = sh["cells"].as_array().unwrap();
        assert_eq!(cells.iter().map(|c| c["a1"].as_str().unwrap()).collect::<Vec<_>>(), ["B1", "C2", "C3"]);
        assert_eq!(cells[0]["text"], "");
        assert_eq!(cells[1]["text"], "");
        assert_eq!(cells[2]["text"], "FALSE");
        assert_eq!(sh["view"]["freeze"], json!({"columns": 1, "rows": 2}));
        assert_eq!(sh["view"]["zoom_percent"], 125);
        assert_eq!(sh["view"]["gridlines"], false);
        assert_eq!(sh["view"]["tab_color"], json!([40, 80, 160]));
        assert_eq!(
            sh["columns"][0],
            json!({"column":"B", "width_pt":0.0, "width_px":0.0, "width_chars":0.0, "configured_width_pt":96.0,
                "configured_width_px":128.0, "hidden":true, "custom":true})
        );
        assert_eq!(
            sh["rows"][1],
            json!({"row":2,"height_pt":0.0,"height_px":0.0,"configured_height_pt":24.0,"configured_height_px":32.0,"hidden":true,"custom":true})
        );
        assert_eq!(sh["rows"][2]["height_pt"], 40.0);
        assert_eq!(sh["rows"][2]["height_px"], 53.33);
        assert_eq!(sh["standard_dimensions"]["height_pt"], 18.0);
        assert_eq!(sh["standard_dimensions"]["height_px"], 24.0);
        assert_eq!(sh["standard_dimensions"]["width_px"], 75.0);
        assert_eq!(sh["standard_dimensions"]["width_chars"], 10.0);
        assert_eq!(sh["drawings"][0]["anchor"]["cell"], "A1");
        assert_eq!(sh["drawings"][0]["anchor"]["width_pt"], 75.0);
    }

    #[test]
    fn display_v1_cell_schema() {
        let mut wb = Workbook::new();
        let style = wb.styles.derive(StyleId::DEFAULT, |s| {
            s.font.name = "Example Font".into();
            s.font.size = 9.0;
        });
        Arc::make_mut(&mut wb.sheets[0]).set_cell(address("A1"), Cell::styled(Value::text(" example "), style));
        let result = render(&wb, None);
        assert_eq!(result["version"], 1);
        assert_eq!(
            result["sheets"][0]["cells"][0],
            json!({
                "a1": "A1", "raw": {"t":"Text", "v":" example "}, "text": " example ", "number_format": "General",
                "font": {"name":"Example Font", "size_pt":9.0, "bold":false, "italic":false, "underline":"None", "strike":false, "color":[0,0,0]},
                "fill": null, "conditional": null,
                "borders": {"left":null,"right":null,"top":null,"bottom":null,"diagonal_up":null,"diagonal_down":null},
                "alignment": {"h":"General", "v":"Bottom", "wrap":false, "shrink":false, "indent":0, "rotation":0, "reading_order":null},
                "painted_horizontal": "Left"
            })
        );
    }

    #[test]
    fn display_formats_raw_non_finite_cells_as_num_errors() {
        let mut wb = Workbook::new();
        let at = address("A1");
        let sh = wb.sheet_mut(0).unwrap();
        sh.set_value(at, Value::Number(1.0));
        sh.cells.get_mut(at).unwrap().value = Value::Number(f64::INFINITY);
        let sh = wb.sheet(0).unwrap();
        assert_eq!(gridcraft_engine::display::format(&sh.value(at), "General", &wb).text, "#NUM!");
        assert_eq!(render(&wb, None)["sheets"][0]["cells"][0]["text"], "#NUM!");
    }

    #[test]
    fn display_lists_the_runs_of_a_rich_text_value() {
        use gridcraft_engine::model::{RichText, RunColor, RunColorSource, RunFont, TextRun};
        let mut wb = Workbook::new();
        let style = wb.styles.derive(StyleId::DEFAULT, |s| {
            s.font.name = "Example Font".into();
            s.font.size = 9.0;
        });
        let rich = RichText {
            runs: vec![
                TextRun { text: "x".into(), font: None },
                TextRun {
                    text: "2".into(),
                    font: Some(RunFont {
                        size: Some(14.0),
                        bold: Some(true),
                        color: Some(RunColor { source: RunColorSource::Rgb(0xFFFF0000), tint: 0.0 }),
                        vert: Some(VertAlign::Superscript),
                        ..Default::default()
                    }),
                },
            ],
        };
        let id = wb.rich_texts.intern(rich);
        let sheet = Arc::make_mut(&mut wb.sheets[0]);
        sheet.set_cell(address("A1"), Cell { value: Value::text("x2"), rich: id, ..Cell::styled(Value::Empty, style) });
        sheet.set_cell(address("A2"), Cell::styled(Value::text("x2"), style));
        let cells = render(&wb, None)["sheets"][0]["cells"].clone();
        assert_eq!(
            cells[0]["runs"],
            json!([
                {"text": "x", "font": {"name":"Example Font", "size_pt":9.0, "bold":false, "italic":false, "underline":"None", "strike":false, "color":[0,0,0], "vert_align":"Baseline"}},
                {"text": "2", "font": {"name":"Example Font", "size_pt":14.0, "bold":true, "italic":false, "underline":"None", "strike":false, "color":[255,0,0], "vert_align":"Superscript"}}
            ])
        );
        assert_eq!(cells[0]["text"], "x2");
        assert!(cells[1].get("runs").is_none(), "plain text has no runs field");
    }

    /// A run that states no font part shows the cell's font after a conditional format, so a
    /// format that states an automatic colour, no underline and bold, italic and strike off
    /// clears them on that run as on the cell.
    #[test]
    fn display_runs_without_a_font_follow_conditional_font_resets() {
        use gridcraft_engine::model::{RichText, RunColor, RunColorSource, RunFont, TextRun};
        let mut wb = Workbook::new();
        let own = wb.styles.derive(StyleId::DEFAULT, |s| {
            s.font.color = Color::rgb(200, 30, 40);
            s.font.underline = Underline::Single;
            (s.font.bold, s.font.italic, s.font.strike) = (true, true, true);
        });
        let ink = RunColor { source: RunColorSource::Rgb(0xFF00AA00), tint: 0.0 };
        let rich = wb.rich_texts.intern(RichText {
            runs: vec![
                TextRun { text: "plain".into(), font: None },
                TextRun { text: "own".into(), font: Some(RunFont { color: Some(ink), ..Default::default() }) },
            ],
        });
        let mut dxf = Style::default();
        let st = &mut dxf.dxf_stated;
        (st.color, st.underline, st.bold, st.italic, st.strike) = (true, true, true, true, true);
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        for a1 in ["A1", "B1"] {
            sh.set_cell(address(a1), Cell { value: Value::text("plainown"), rich, ..Cell::styled(Value::Empty, own) });
        }
        let rule = CfRule::Expression { formula: "TRUE".into(), style: Box::new(dxf) };
        sh.cond_formats.push(CondFormat { ranges: vec![range("A1")], rule, priority: 1, stop_if_true: false });
        let cells = render(&wb, Some("A1:B1"))["sheets"][0]["cells"].clone();
        let (shown, plain) = (&cells[0]["runs"], &cells[1]["runs"]);
        for field in ["color", "underline", "bold", "italic", "strike"] {
            assert_eq!(shown[0]["font"][field], cells[0]["font"][field], "{field}: the unstated run shows the cell's font");
            assert_ne!(shown[0]["font"][field], plain[0]["font"][field], "{field}: the conditional format reset it");
        }
        assert_eq!(shown[0]["font"]["color"], json!([0, 0, 0]));
        assert_eq!(shown[0]["font"]["underline"], "None");
        assert_eq!([&shown[0]["font"]["bold"], &shown[0]["font"]["italic"], &shown[0]["font"]["strike"]], [&json!(false); 3]);
        for field in ["underline", "bold", "italic", "strike"] {
            assert_eq!(shown[1]["font"][field], shown[0]["font"][field], "{field}: the run states no {field}");
        }
    }

    fn cells_of(s: &Session, sheet: usize) -> Vec<Json> {
        let wb = &s.doc().unwrap().wb;
        let mut out = Vec::new();
        dump(&mut out, wb, Some(sheet), None, None).unwrap();
        let result: Json = serde_json::from_slice(&out).unwrap();
        result["sheets"][0]["cells"].as_array().unwrap().clone()
    }

    /// Cells with a direct-borders record: each has every own side empty and an effective side drawn.
    fn style_bordered(cells: &[Json]) -> Vec<&str> {
        let sides = ["left", "right", "top", "bottom", "diagonal_up", "diagonal_down"];
        let styled: Vec<_> = cells.iter().filter(|c| c.get("direct_borders").is_some()).collect();
        for c in &styled {
            assert!(sides.iter().all(|k| c["direct_borders"][k].is_null()), "{c}");
            assert!(sides.iter().any(|k| !c["borders"][k].is_null()), "{c}");
        }
        styled.iter().map(|c| c["a1"].as_str().unwrap()).collect()
    }

    #[test]
    fn display_direct_borders_where_a_table_style_draws_a_side() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 1], ["West", 2]]})).unwrap();
        s.execute("insert.table", json!({"range": "A1:B3", "header": true, "style": "TableStyleLight9"})).unwrap();
        let wb = Arc::make_mut(&mut s.doc_mut().unwrap().wb);
        let own = wb.styles.derive(StyleId::DEFAULT, |s| s.borders.bottom = BorderLine::thin());
        Arc::make_mut(&mut wb.sheets[0]).set_cell(address("D1"), Cell::styled(Value::text("own"), own));
        let cells = cells_of(&s, 0);
        let styled = style_bordered(&cells);
        assert!(!styled.is_empty() && styled.iter().all(|a1| range("A1:B3").contains(address(a1))), "{styled:?}");
        let d1 = cells.iter().find(|c| c["a1"] == "D1").unwrap();
        assert_eq!(d1["borders"]["bottom"]["style"], "Thin");
        assert!(d1.get("direct_borders").is_none(), "{d1}");
    }

    #[test]
    fn display_direct_borders_where_a_pivot_style_draws_a_side() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Region", "Sales"], ["East", 1], ["West", 2], ["East", 3]]})).unwrap();
        s.execute("selection.set", json!({"range": "A1"})).unwrap();
        s.execute("insert.pivotTable", json!({})).unwrap();
        s.execute("pivot.addField", json!({"field": "Region", "area": "rows"})).unwrap();
        s.execute("pivot.addField", json!({"field": "Sales", "area": "values"})).unwrap();
        let at = s.doc().unwrap().wb.active_sheet();
        let range = s.doc().unwrap().wb.sheets[at].pivots[0].last_range.unwrap();
        let cells = cells_of(&s, at);
        let styled = style_bordered(&cells);
        assert!(!styled.is_empty() && styled.iter().all(|a1| range.contains(address(a1))), "{styled:?} outside {}", range.a1());
    }

    #[test]
    fn display_gradient_fills_report_their_pattern() {
        let mut wb = Workbook::new();
        let gradient = wb.styles.derive(StyleId::DEFAULT, |s| s.fill = Fill { gradient: true, ..Fill::solid(Color::rgb(10, 20, 30)) });
        let solid = wb.styles.derive(StyleId::DEFAULT, |s| s.fill = Fill::solid(Color::rgb(10, 20, 30)));
        let pattern = wb.styles.derive(StyleId::DEFAULT, |s| {
            s.fill = Fill { pattern: PatternType::Gray125, fg: Color::rgb(0, 0, 0), bg: Color::rgb(255, 255, 255), gradient: false }
        });
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        for (a1, style) in [("A1", gradient), ("A2", solid), ("A3", pattern), ("B1", gradient), ("B2", gradient)] {
            sh.set_cell(address(a1), Cell::styled(Value::Number(1.0), style));
        }
        // A colour scale paints over the gradient.
        let rule = CfRule::ColorScale { stops: vec![(CfValueKind::Min, Color::rgb(255, 0, 0)), (CfValueKind::Max, Color::rgb(0, 255, 0))] };
        sh.cond_formats.push(CondFormat { ranges: vec![range("B1:B2")], rule, priority: 1, stop_if_true: false });
        let result = render(&wb, None);
        let cells = result["sheets"][0]["cells"].as_array().unwrap();
        let by = |a1: &str| cells.iter().find(|c| c["a1"] == a1).unwrap();
        assert_eq!(by("A1")["fill_pattern"], "gradient");
        assert_eq!(by("A1")["fill"], json!([10, 20, 30]), "the first stop's colour");
        for a1 in ["A2", "A3", "B1", "B2"] {
            assert!(by(a1).get("fill_pattern").is_none(), "{}", by(a1));
        }
    }

    /// Excel for Mac 16.115.2, object-model measurement: a note whose VML has `<x:Visible/>` is a
    /// shape anchored at its box's top-left cell, sized by the box corners; hidden notes aren't listed.
    #[test]
    fn display_lists_visible_notes_as_drawings() {
        let mut wb = Workbook::new();
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        sh.geometry = gridcraft_engine::model::Geometry::Mac { digit_pt: 6 };
        sh.default_col_width = 72.0;
        sh.default_row_height = 20.0;
        let note = |visible, note_box| Comment {
            author: "A".into(),
            text: "note".into(),
            replies: vec![],
            threaded: false,
            resolved: false,
            visible,
            dates: vec![],
            note_box,
        };
        // Synthetic VML corners; deliberately give the CSS size different dimensions.
        let imported = NoteBox {
            from: NoteCorner { col: 0, col_px: 18, row: 2, row_px: 7 },
            to: NoteCorner { col: 2, col_px: 21, row: 6, row_px: 11 },
            size_pt: Some((95.0, 61.0)),
        };
        sh.comments.insert(address("A1"), note(true, Some(imported)));
        sh.comments.insert(address("E1"), note(false, Some(imported)));
        sh.comments.insert(address("H10"), note(true, None));
        sh.comments.insert(address("K1"), Comment { threaded: true, ..note(true, None) });
        // An imported top offset can extend beyond the marker row.
        sh.comments.insert(address("K2"), note(true, Some(NoteBox { from: NoteCorner { row_px: 17, ..imported.from }, ..imported })));
        let result = render(&wb, None);
        assert_eq!(
            result["sheets"][0]["drawings"],
            json!([
                {"kind": "note", "id": null, "title": null,
                    "anchor": {"cell": "A3", "dx_pt": 18.0, "dy_pt": 7.0, "width_pt": 111.0, "height_pt": 64.0, "mode": "Absolute"}},
                {"kind": "note", "id": null, "title": null,
                    "anchor": {"cell": "K5", "dx_pt": 18.0, "dy_pt": 2.0, "width_pt": 111.0, "height_pt": 54.0, "mode": "Absolute"}},
                {"kind": "note", "id": null, "title": null,
                    "anchor": {"cell": "I10", "dx_pt": 15.0, "dy_pt": 2.0, "width_pt": 108.0, "height_pt": 74.0, "mode": "Absolute"}}
            ])
        );
        // A selection keeps the notes whose box it meets.
        assert_eq!(render(&wb, Some("A3"))["sheets"][0]["drawings"].as_array().unwrap().len(), 1);
        assert_eq!(render(&wb, Some("K4"))["sheets"][0]["drawings"], json!([]));
        assert_eq!(render(&wb, Some("K5"))["sheets"][0]["drawings"].as_array().unwrap().len(), 1);
        assert_eq!(render(&wb, Some("A1:A2"))["sheets"][0]["drawings"], json!([]));
    }

    // A formatted row lists cells without a stored cell record; a side does not propagate to its neighbour.
    #[test]
    fn display_emits_positions_styled_by_a_row_or_column_style() {
        let mut wb = Workbook::new();
        let bottom = wb.styles.derive(StyleId::DEFAULT, |s| s.borders.bottom = BorderLine { style: BorderStyle::Double, color: Color::Auto });
        let bold = wb.styles.derive(StyleId::DEFAULT, |s| s.font.bold = true);
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        sh.set_cell(address("A39"), Cell::value(Value::Number(1.0)));
        sh.set_cell(address("H42"), Cell::value(Value::Number(2.0)));
        sh.rows.insert(39, LineInfo { style: Some(bottom), ..LineInfo::default() });
        sh.rows.insert(40, LineInfo { style: Some(bold), ..LineInfo::default() });
        // A row whose style is the default one shows nothing, even over a styled column.
        sh.rows.insert(41, LineInfo { style: Some(StyleId::DEFAULT), ..LineInfo::default() });
        sh.cols.insert(2, LineInfo { style: Some(bottom), ..LineInfo::default() });
        let result = render(&wb, Some("F38:F42"));
        let cells = result["sheets"][0]["cells"].as_array().unwrap();
        assert_eq!(cells.iter().map(|c| c["a1"].as_str().unwrap()).collect::<Vec<_>>(), ["F40", "F41"]);
        assert_eq!(cells[0]["borders"]["bottom"]["style"], "Double");
        assert_eq!(cells[1]["borders"]["top"], Json::Null, "F40's bottom does not become F41's top");
        assert_eq!(cells[1]["font"]["bold"], true);
        assert_eq!(cells[0]["raw"], json!({"t": "Empty"}));
        let rows = result["sheets"][0]["rows"].as_array().unwrap();
        assert_eq!(rows.iter().map(|r| r["row"].as_u64().unwrap()).collect::<Vec<_>>(), [40, 41, 42]);
        // Only inside the stored extent A39:H42: the styled column adds C39 but nothing below row 42.
        let all = render(&wb, None);
        let a1s: Vec<_> = all["sheets"][0]["cells"].as_array().unwrap().iter().map(|c| c["a1"].as_str().unwrap().to_string()).collect();
        assert_eq!(a1s.iter().filter(|a| a.starts_with('C')).collect::<Vec<_>>(), ["C39", "C40", "C41"]);
        assert_eq!(a1s.len(), 2 + 8 + 8 + 1, "{a1s:?}");
    }

    #[test]
    fn display_bounds_a_whole_width_column_style_by_the_stored_extent() {
        let mut wb = Workbook::new();
        let bold = wb.styles.derive(StyleId::DEFAULT, |s| s.font.bold = true);
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        for col in 0..MAX_COLS {
            sh.cols.insert(col, LineInfo { style: Some(bold), ..LineInfo::default() });
        }
        sh.set_cell(address("B2"), Cell::value(Value::Number(1.0)));
        sh.set_cell(address("C4"), Cell::value(Value::Number(2.0)));
        let result = render(&wb, None);
        let cells = result["sheets"][0]["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 6, "B2:C4 only");
        let blanks: Vec<_> = cells.iter().filter(|c| c["raw"]["t"] == "Empty").collect();
        assert!(blanks.len() == 4 && blanks.iter().all(|c| c["font"]["bold"] == true), "{blanks:?}");
    }

    // A far stored cell under a whole-width column style spans a vast rectangle: the cut keeps its
    // top rows without enumerating the rest.
    #[test]
    fn display_max_cells_keeps_the_top_rows_of_a_vast_rectangle() {
        let mut wb = Workbook::new();
        let bold = wb.styles.derive(StyleId::DEFAULT, |s| s.font.bold = true);
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        for col in 0..MAX_COLS {
            sh.cols.insert(col, LineInfo { style: Some(bold), ..LineInfo::default() });
        }
        sh.set_cell(address("A1"), Cell::value(Value::Number(1.0)));
        sh.set_cell(address("SE1000000"), Cell::value(Value::Number(2.0)));
        sh.rows.insert(1, LineInfo { size: Some(30.0), custom: true, ..LineInfo::default() });
        sh.rows.insert(40, LineInfo { size: Some(30.0), custom: true, ..LineInfo::default() });
        sh.merges.push(range("B2:C3"));
        sh.merges.push(range("D5:E6"));
        let result = render_bounded(&wb, None, Some(1000));
        let sheet = &result["sheets"][0];
        let cells = sheet["cells"].as_array().unwrap();
        assert!(!cells.is_empty() && cells.len() <= 1000, "{}", cells.len());
        let limits = &sheet["limits"]["max_cells"];
        let read_rows = limits["read_rows"].as_u64().unwrap();
        assert_eq!(limits, &json!({"first_row": 1, "used_rows": 1_000_000, "read_rows": 2}));
        let cell_rows = cells.iter().map(|c| u64::from(address(c["a1"].as_str().unwrap()).row) + 1);
        let axis_rows = sheet["rows"].as_array().unwrap().iter().map(|r| r["row"].as_u64().unwrap());
        assert!(cell_rows.chain(axis_rows).all(|row| row <= read_rows));
        assert_eq!(sheet["merges"], json!(["B2:C3"]), "a merge starting below the cut is dropped, one crossing it is kept");
        assert_eq!(sheet["columns"].as_array().unwrap().len(), MAX_COLS as usize, "column entries are not cut");

        // A rectangle within the bound, or no bound at all, has no `limits`.
        let mut wb = Workbook::new();
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        sh.set_cell(address("B2"), Cell::value(Value::Number(1.0)));
        sh.set_cell(address("C4"), Cell::value(Value::Number(2.0)));
        assert!(render_bounded(&wb, None, Some(6))["sheets"][0].get("limits").is_none());
        assert!(render(&wb, None)["sheets"][0].get("limits").is_none());
        assert_eq!(render_bounded(&wb, None, Some(5))["sheets"][0]["limits"], json!({"max_cells": {"first_row": 2, "used_rows": 3, "read_rows": 2}}));
    }

    // The first row of the selection's stored extent has no selected cell; metadata above the cut
    // stays as without the bound, and nothing below it is emitted.
    #[test]
    fn display_max_cells_uses_the_rectangle_start_even_without_a_cell_on_that_row() {
        let mut wb = Workbook::new();
        let sh = Arc::make_mut(&mut wb.sheets[0]);
        sh.set_cell(address("A3"), Cell::value(Value::Number(1.0)));
        sh.set_cell(address("D8"), Cell::value(Value::Number(2.0)));
        sh.rows.insert(0, LineInfo { hidden: true, ..LineInfo::default() });
        sh.rows.insert(2, LineInfo { size: Some(30.0), custom: true, ..LineInfo::default() });
        sh.rows.insert(4, LineInfo { size: Some(30.0), custom: true, ..LineInfo::default() });
        for m in ["B1:C2", "B3:C4", "B5:C6"] {
            sh.merges.push(range(m));
        }
        let full = render(&wb, Some("B1:D8"));
        let result = render_bounded(&wb, Some("B1:D8"), Some(2));
        let sheet = &result["sheets"][0];
        assert_eq!(sheet["limits"], json!({"max_cells": {"first_row": 3, "used_rows": 6, "read_rows": 1}}));
        assert_eq!(sheet["cells"], json!([]));
        assert_eq!(sheet["merges"], json!(["B1:C2", "B3:C4"]), "a merge starting below the cut row is dropped");
        let rows = |s: &Json| s["rows"].as_array().unwrap().iter().map(|r| r["row"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(rows(sheet), [1, 3]);
        assert_eq!(rows(&full["sheets"][0]), [1, 3, 5, 8], "rows above and at the cut match the unbounded dump");
    }

    #[test]
    fn display_rejects_a_max_cells_that_is_not_a_positive_integer() {
        for value in ["0", "-3", "ten", "1.5"] {
            let args = ["missing.xlsx", "--json", "--max-cells", value].map(String::from);
            let err = run(&args).unwrap_err();
            assert!(err.contains("--max-cells"), "{value}: {err}");
        }
    }
}
