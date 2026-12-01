//! The formatted runs of shared and inline strings (ECMA-376 Part 1, §18.4.4 `r`, §18.4.7 `rPr`):
//! reading them into the model's [`RichText`] and writing them back. The `rPr` element itself is
//! read and written by the shared SpreadsheetML font (`craft-xlsx`); this module maps it.

use std::sync::Arc;

use craft_xlsx::{ColorSource, Script};
use gridcraft_model::{Color, FontScheme, RichText, RunFont, TextRun, Underline, VertAlign};

use crate::xml::{self, El};

/// The runs of a string item (`<si>` or `<is>`) whose text is `text`; `None` for a plain string,
/// or runs that don't spell `text` (the item is then read as plain text, as before).
pub fn read_runs(item: &El, text: &str, palette: &[u32]) -> Option<RichText> {
    item.child("r")?;
    let mut runs = Vec::new();
    for c in &item.children {
        match c.name.as_str() {
            // Text before the runs is a run of the cell's own font.
            "t" if !c.text.is_empty() => runs.push(TextRun { text: xml::decode_xstring(&c.text), font: None }),
            "r" => {
                let raw: String = c.kids("t").map(|t| t.text.as_str()).collect();
                runs.push(TextRun { text: xml::decode_xstring(&raw), font: c.child("rPr").map(|p| run_font(p, palette)) });
            }
            _ => {}
        }
    }
    let rich = RichText { runs };
    rich.text_matches(text).then_some(rich)
}

/// A run's `<rPr>` as the model keeps it. Indexed colours resolve through `palette`, as cell
/// fonts' do.
pub fn run_font(rpr: &El, palette: &[u32]) -> RunFont {
    let f = craft_xlsx::Font::read(&crate::chart::to_craft_el(rpr));
    RunFont {
        name: f.name.map(Arc::from),
        size: f.size.filter(|s| s.is_finite()),
        bold: f.bold,
        italic: f.italic,
        strike: f.strike,
        outline: f.outline,
        shadow: f.shadow,
        condense: f.condense,
        extend: f.extend,
        underline: f.underline.map(|u| match u {
            craft_xlsx::Underline::None => Underline::None,
            craft_xlsx::Underline::Single => Underline::Single,
            craft_xlsx::Underline::Double => Underline::Double,
            craft_xlsx::Underline::SingleAccounting => Underline::SingleAccounting,
            craft_xlsx::Underline::DoubleAccounting => Underline::DoubleAccounting,
        }),
        vert: f.vert_align.map(|v| match v {
            Script::Baseline => VertAlign::Baseline,
            Script::Superscript => VertAlign::Superscript,
            Script::Subscript => VertAlign::Subscript,
        }),
        // Read as cell fonts' colours are: indexed colours through the palette, unknown theme
        // slots as automatic.
        color: rpr.child("color").map(|c| crate::styles::read_color(c, palette)),
        family: f.family,
        charset: f.charset,
        scheme: f.scheme.map(|s| match s {
            craft_xlsx::FontScheme::None => FontScheme::None,
            craft_xlsx::FontScheme::Minor => FontScheme::Minor,
            craft_xlsx::FontScheme::Major => FontScheme::Major,
        }),
    }
}

fn craft_font(f: &RunFont) -> craft_xlsx::Font {
    craft_xlsx::Font {
        name: f.name.as_deref().map(str::to_string),
        size: f.size,
        bold: f.bold,
        italic: f.italic,
        strike: f.strike,
        outline: f.outline,
        shadow: f.shadow,
        condense: f.condense,
        extend: f.extend,
        underline: f.underline.map(|u| match u {
            Underline::None => craft_xlsx::Underline::None,
            Underline::Single => craft_xlsx::Underline::Single,
            Underline::Double => craft_xlsx::Underline::Double,
            Underline::SingleAccounting => craft_xlsx::Underline::SingleAccounting,
            Underline::DoubleAccounting => craft_xlsx::Underline::DoubleAccounting,
        }),
        vert_align: f.vert.map(|v| match v {
            VertAlign::Baseline => Script::Baseline,
            VertAlign::Superscript => Script::Superscript,
            VertAlign::Subscript => Script::Subscript,
        }),
        color: f.color.map(|c| match c {
            Color::Auto => craft_xlsx::Color { source: ColorSource::Auto, tint: 0.0 },
            Color::Rgb(v) => craft_xlsx::Color { source: ColorSource::Rgb(0xFF00_0000 | (v & 0xFF_FFFF)), tint: 0.0 },
            Color::Theme(i, tint) => craft_xlsx::Color { source: ColorSource::Theme(u32::from(i)), tint: f64::from(tint) / 1000.0 },
        }),
        family: f.family,
        charset: f.charset,
        scheme: f.scheme.map(|s| match s {
            FontScheme::None => craft_xlsx::FontScheme::None,
            FontScheme::Minor => craft_xlsx::FontScheme::Minor,
            FontScheme::Major => craft_xlsx::FontScheme::Major,
        }),
    }
}

/// The runs as the body of a string item: `<r>`, each with its `<rPr>` when it has one.
pub fn push_runs(out: &mut String, rich: &RichText) {
    for r in &rich.runs {
        out.push_str("<r>");
        if let Some(f) = &r.font {
            craft_font(f).to_el("rPr", true).write_xml(out);
        }
        out.push_str(&xml::t_el(&r.text));
        out.push_str("</r>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_font_survives_reading_and_writing() -> Result<(), Box<dyn std::error::Error>> {
        let si = xml::parse(
            br#"<si><r><rPr><b/><i val="0"/><u val="double"/><vertAlign val="superscript"/><sz val="18"/><color theme="4" tint="-0.25"/><rFont val="Arial"/><family val="2"/><charset val="1"/><scheme val="none"/></rPr><t xml:space="preserve">Big </t></r><r><t>plain</t></r></si>"#,
        )?;
        let rich = read_runs(&si, "Big plain", &[]).ok_or("no runs")?;
        let mut body = String::new();
        push_runs(&mut body, &rich);
        let again = read_runs(&xml::parse(format!("<si>{body}</si>").as_bytes())?, "Big plain", &[]).ok_or("no runs")?;
        assert_eq!(again, rich);
        assert!(rich.runs.first().and_then(|r| r.font.as_ref()).is_some_and(|f| f.bold == Some(true) && f.italic == Some(false)));
        assert!(rich.runs.get(1).is_some_and(|r| r.font.is_none()), "a run without rPr stays without one");
        Ok(())
    }

    #[test]
    fn runs_that_do_not_spell_the_text_are_not_kept() -> Result<(), Box<dyn std::error::Error>> {
        let si = xml::parse(br#"<si><r><t>a</t></r><r><t>b</t></r></si>"#)?;
        assert!(read_runs(&si, "ab", &[]).is_some());
        assert!(read_runs(&si, "abc", &[]).is_none());
        assert!(read_runs(&xml::parse(b"<si><t>ab</t></si>")?, "ab", &[]).is_none(), "plain text has no runs");
        Ok(())
    }
}
