//! The formatted runs of shared and inline strings (ECMA-376 Part 1, §18.4.4 `r`, §18.4.7 `rPr`):
//! reading them into the model's [`RichText`] and writing them back. The `rPr` element itself is
//! read and written by the shared SpreadsheetML font (`craft-xlsx`); this module maps it.

use std::sync::Arc;

use craft_xlsx::{ColorSource, Script};
use gridcraft_model::{FontScheme, RichText, RunColor, RunColorSource, RunFont, TextRun, Underline, VertAlign};

use crate::xml::{self, El};

/// The runs of a string item (`<si>`); `None` for a plain string. `_xHHHH_` escapes belong to a
/// `<t>` element: joining raw XML text before decoding could turn literal run text into an escape.
pub fn read_runs(item: &El) -> Option<RichText> {
    item.child("r")?;
    let mut runs = Vec::new();
    for c in &item.children {
        match c.name.as_str() {
            // Text before the runs is a run of the cell's own font.
            "t" if !c.text.is_empty() => runs.push(TextRun { text: xml::decode_xstring(&c.text), font: None }),
            "r" => {
                let text = c.kids("t").map(|t| xml::decode_xstring(&t.text)).collect();
                runs.push(TextRun { text, font: c.child("rPr").map(run_font) });
            }
            _ => {}
        }
    }
    Some(RichText { runs })
}

/// A run's `<rPr>` as the model keeps it.
pub fn run_font(rpr: &El) -> RunFont {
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
        color: f.color.map(|c| RunColor {
            source: match c.source {
                ColorSource::Auto => RunColorSource::Auto,
                ColorSource::Rgb(v) => RunColorSource::Rgb(v),
                ColorSource::Theme(i) => RunColorSource::Theme(i),
                ColorSource::Indexed(i) => RunColorSource::Indexed(i),
            },
            tint: if c.tint.is_finite() { c.tint } else { 0.0 },
        }),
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
        color: f.color.map(|c| craft_xlsx::Color {
            source: match c.source {
                RunColorSource::Auto => ColorSource::Auto,
                RunColorSource::Rgb(v) => ColorSource::Rgb(v),
                RunColorSource::Theme(i) => ColorSource::Theme(i),
                RunColorSource::Indexed(i) => ColorSource::Indexed(i),
            },
            tint: c.tint,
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
        let rich = read_runs(&si).ok_or("no runs")?;
        let mut body = String::new();
        push_runs(&mut body, &rich);
        let again = read_runs(&xml::parse(format!("<si>{body}</si>").as_bytes())?).ok_or("no runs")?;
        assert_eq!(again, rich);
        assert!(rich.runs.first().and_then(|r| r.font.as_ref()).is_some_and(|f| f.bold == Some(true) && f.italic == Some(false)));
        assert!(rich.runs.get(1).is_some_and(|r| r.font.is_none()), "a run without rPr stays without one");
        Ok(())
    }

    #[test]
    fn xstring_escapes_do_not_cross_run_boundaries() -> Result<(), Box<dyn std::error::Error>> {
        let si = xml::parse(br#"<si><r><t>_x00</t></r><r><t>41_</t></r></si>"#)?;
        assert_eq!(read_runs(&si).ok_or("no runs")?.text(), "_x0041_");
        assert!(read_runs(&xml::parse(b"<si><t>ab</t></si>")?).is_none(), "plain text has no runs");
        Ok(())
    }
}
