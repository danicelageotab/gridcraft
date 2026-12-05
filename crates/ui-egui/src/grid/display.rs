//! Read-only access to the same glyph layout the desktop and web grids use.

use egui::{Context, Id, LayerId, Order, Painter, RawInput};
use gridcraft_engine::core::{CellRef, MAX_COLS, MAX_ROWS, Value};
use gridcraft_engine::display::CellLook;
use gridcraft_engine::model::{HAlign, LineIndex, Sheet, Workbook};

use super::cell_paint::painted_halign;
use super::quadrant::{CellTextInput, text_extent, wraps_across_column};
use super::theme;

/// Maps worksheet coordinates to text widths, without a viewport or a surface to paint.
pub struct SheetText<'a> {
    wb: &'a Workbook,
    sheet: &'a Sheet,
    index: usize,
    columns: LineIndex,
    rows: LineIndex,
    z: f32,
}

/// Text submitted to the renderer before viewport/line clipping. Wrapped text retains its source
/// line breaks; the unwrapped path includes the actual overflow hashes and number-format repeats.
pub struct DisplayText {
    pub text: String,
    pub color: [u8; 3],
    pub horizontal: HAlign,
}

impl<'a> SheetText<'a> {
    pub fn new(wb: &'a Workbook, index: usize, sheet: &'a Sheet) -> Self {
        Self {
            wb,
            sheet,
            index,
            columns: LineIndex::new(&sheet.cols, sheet.default_col_width, MAX_COLS),
            rows: LineIndex::new(&sheet.rows, sheet.default_row_height, MAX_ROWS),
            z: super::geo::sheet_scale(sheet),
        }
    }

    pub fn cell(&self, frame: &TextFrame, c: CellRef, value: &Value, lk: &CellLook) -> Option<DisplayText> {
        let sh = self.sheet;
        let merge = sh.merge_at(c);
        if value.is_empty()
            || lk.conditional.as_ref().is_some_and(|cf| cf.hide_value)
            || sh.cell_pictures.contains_key(&c)
            || merge.is_some_and(|m| m.start != c)
            || (merge.is_none() && (sh.col_width(c.col) <= 0.0 || sh.row_height(c.row) <= 0.0))
        {
            return None;
        }
        let width = merge.map_or_else(|| sh.col_width(c.col), |m| (self.columns.start(m.end.col + 1) - self.columns.start(m.start.col)) as f32);
        let filter = sh.filter_button_space(c);
        let icon = if lk.conditional.as_ref().is_some_and(|cf| cf.icon.is_some()) { 15.0 } else { 0.0 };
        let height = merge.map_or_else(|| sh.row_height(c.row), |m| (self.rows.start(m.end.row + 1) - self.rows.start(m.start.row)) as f32);
        let width = text_extent((width - filter).max(0.0) - icon, height, lk.style.align.rotation) * self.z;
        let text = CellTextInput {
            wb: self.wb,
            si: self.index,
            sh,
            c,
            style: &lk.style,
            text_color: theme::color32(lk.text_color),
            value,
            width,
            z: self.z,
        }
        .prepare(&frame.painter)?;
        let [r, g, b, _] = text.color.to_array();
        let horizontal = painted_halign(text.halign, sh.right_to_left);
        let text = if wraps_across_column(lk.style.align) || (lk.style.align.wrap && lk.style.align.rotation.abs() == 90) {
            text.text
        } else {
            let (galley, _) = text.single_line(&frame.painter, lk.style.align, value, width, self.z);
            galley.job.text.clone()
        };
        Some(DisplayText { text, color: [r, g, b], horizontal })
    }
}

/// Headless font context. Start a fresh pass periodically during bulk reads so egui can evict
/// the previous pass's text layouts, just as it does when painting successive UI frames.
pub struct TextContext(Context);

impl TextContext {
    pub fn new(wb: &Workbook) -> Self {
        let mut names: Vec<_> = wb.styles.iter().map(|(_, s)| s.font.name.clone()).collect();
        names.extend([wb.theme.major_font.clone(), wb.theme.minor_font.clone()]);
        let ctx = Context::default();
        ctx.set_fonts(theme::font_definitions_with(crate::i18n::Language::En, &names));
        Self(ctx)
    }

    pub fn frame(&mut self) -> TextFrame<'_> {
        self.0.begin_pass(RawInput::default());
        let painter = self.0.layer_painter(LayerId::new(Order::Background, Id::unique("headless-grid-text")));
        TextFrame { context: self, painter }
    }
}

pub struct TextFrame<'a> {
    context: &'a mut TextContext,
    painter: Painter,
}

impl Drop for TextFrame<'_> {
    fn drop(&mut self) {
        self.context.0.end_pass().textures_delta.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_engine::model::{NumFmt, Style};

    fn text(frame: &TextFrame, wb: &Workbook, style: Style, n: f64, width: f32, height: f32) -> String {
        let mut sh = Sheet::new("Sheet1");
        sh.default_col_width = width;
        sh.default_row_height = height;
        let lk = CellLook { style, fill: None, text_color: [0, 0, 0], conditional: None };
        SheetText::new(wb, 0, &sh).cell(frame, CellRef::new(0, 0), &Value::Number(n), &lk).unwrap().text
    }

    fn width(frame: &TextFrame, style: &Style, s: &str) -> f32 {
        let z = super::super::geo::sheet_scale(&Sheet::new("Sheet1"));
        let font = egui::FontId::new(style.font.size * 96.0 / 72.0 * z, theme::cell_family(&style.font.name, false, false));
        frame.painter.layout_no_wrap(s.into(), font, egui::Color32::BLACK).size().x / z + 5.1
    }

    #[test]
    fn date_overflow_measures_the_localized_glyphs() {
        let mut wb = Workbook::new();
        let mut context = TextContext::new(&wb);
        let frame = context.frame();
        let style = Style { num_fmt: NumFmt::from_builtin_id(14).unwrap(), ..Style::default() };
        let us = text(&frame, &wb, style.clone(), 44256.0, 180.0, 20.0);
        wb.region = gridcraft_engine::core::region::lookup("en-CA");
        let ca = text(&frame, &wb, style.clone(), 44256.0, 180.0, 20.0);
        let (us_width, ca_width) = (width(&frame, &style, &us), width(&frame, &style, &ca));
        assert!(ca_width > us_width);
        let narrow = (us_width + ca_width) / 2.0;
        let hashes = text(&frame, &wb, style.clone(), 44256.0, narrow, 20.0);
        assert!(!hashes.is_empty() && hashes.chars().all(|c| c == '#'));
        wb.region = gridcraft_engine::core::region::default_region();
        assert_eq!(text(&frame, &wb, style, 44256.0, narrow, 20.0), us);
    }

    #[test]
    fn number_format_reserve_fits_by_the_unpainted_glyph() {
        let wb = Workbook::new();
        let mut context = TextContext::new(&wb);
        let frame = context.frame();
        // Excel for Mac 16.115.2, object-model measurement: positive/zero reserve
        // a closing parenthesis; negative values already have a painted one.
        let mut style = Style { num_fmt: NumFmt::new("#,##0.00_);[Red](#,##0.00)"), ..Style::default() };
        for (n, want) in [(43.5, "43.50 "), (0.0, "0.00 "), (-43.5, "(43.50)")] {
            assert_eq!(text(&frame, &wb, style.clone(), n, 140.0, 20.0), want);
            assert!(text(&frame, &wb, style.clone(), n, 12.0, 20.0).chars().all(|c| c == '#'));
        }
        // A custom reserve must not have the width of a literal space.
        style.num_fmt = NumFmt::new("0_W");
        let mut literal = style.clone();
        literal.num_fmt = NumFmt::new("0\" \"");
        let narrow = width(&frame, &style, "1 ");
        assert_eq!(text(&frame, &wb, literal, 1.0, narrow, 20.0), "1 ");
        assert_ne!(text(&frame, &wb, style, 1.0, narrow, 20.0), "1 ");
    }

    #[test]
    fn general_fit_keeps_a_narrow_minus_and_decimal_point() {
        let wb = Workbook::new();
        let mut context = TextContext::new(&wb);
        let frame = context.frame();
        let mut style = Style::default();
        style.font.name = "Unlisted Sans".into();
        for (n, expected) in [(-1e10, "-10000000000"), (3.421666666666667, "3.4216667")] {
            let room = width(&frame, &style, expected);
            assert_eq!(text(&frame, &wb, style.clone(), n, room, 20.0), expected);
        }
    }

    #[test]
    fn general_fit_uses_table_even_when_the_painted_font_is_wider() {
        use gridcraft_fontmetrics::Face;

        let wb = Workbook::new();
        let style = Style::default();
        let family = theme::cell_family(&style.font.name, false, false);
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("test-monospace".into(), egui::FontData::from_static(epaint_default_fonts::HACK_REGULAR).into());
        fonts.families.insert(family, vec!["test-monospace".into()]);
        let ctx = Context::default();
        ctx.set_fonts(fonts);
        let mut context = TextContext(ctx);
        let frame = context.frame();
        let face = Face::Carlito;
        let digits = "10000000000";
        let advance: u32 = digits.chars().map(|ch| u32::from(face.advance(ch).unwrap())).sum();
        let col_width = advance as f32 / f32::from(face.units_per_em()) * style.font.size * 96.0 / 72.0 + 5.1;
        assert!(width(&frame, &style, digits) > col_width);
        assert_eq!(text(&frame, &wb, style, 1e10, col_width, 20.0), digits);
    }

    #[test]
    fn rotated_number_overflow_uses_the_rows_height() {
        let wb = Workbook::new();
        let mut context = TextContext::new(&wb);
        let frame = context.frame();
        // Excel for Mac 16.115.2, object-model measurement.
        let mut style = Style { num_fmt: NumFmt::new("dd-mmm-yy"), ..Style::default() };
        style.align.rotation = 90;
        assert_eq!(text(&frame, &wb, style.clone(), 44445.0, 22.0, 81.6), "06-Sep-21");
        style.align.rotation = -90;
        assert!(text(&frame, &wb, style, 44445.0, 100.0, 20.0).chars().all(|c| c == '#'));
    }

    #[test]
    fn other_rotations_keep_the_horizontal_span() {
        let wb = Workbook::new();
        let mut context = TextContext::new(&wb);
        let frame = context.frame();
        // A 45° number in a short, wide cell shows as it did before rotated overflow was measured.
        for rotation in [45, -45, 255] {
            let mut style = Style::default();
            style.align.rotation = rotation;
            assert_eq!(text(&frame, &wb, style, 1234.0, 100.0, 20.0), "1234", "rotation {rotation}");
        }
        assert_eq!(text_extent(100.0, 20.0, i16::MIN), 100.0);
    }
}
