//! Rich text: the formatted runs of a text value (ECMA-376 Part 1, §18.4: `<r>` with `<rPr>`).
//!
//! A cell's value holds its whole text, which formulas, sorting, find and CSV read; the runs only
//! say how the parts of that text look. A cell names its runs with a [`RichId`] into the
//! workbook's [`RichTexts`], so a plain cell costs nothing more (the id fills the cell's padding)
//! and identical rich strings are stored once. Runs apply only while the cell holds a text value
//! with the same text and no formula ([`crate::Workbook::cell_runs`]): an edit that replaces the
//! value leaves them without effect.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::style::{Font, Theme, Underline, VertAlign};

/// A cell's runs in [`RichTexts`]; [`RichId::NONE`] for plain text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RichId(pub u32);

impl RichId {
    pub const NONE: RichId = RichId(0);
    pub fn is_none(&self) -> bool {
        self.0 == 0
    }
}

/// Which theme font a run follows (`<scheme>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FontScheme {
    None,
    Minor,
    Major,
}

/// The source of a rich-text colour as stored in SpreadsheetML.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RunColorSource {
    Auto,
    /// 0xAARRGGBB; worksheet text uses the RGB channels.
    Rgb(u32),
    Theme(u32),
    Indexed(u32),
}

/// A run colour keeps its source and tint even when the grid cannot resolve the source.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RunColor {
    pub source: RunColorSource,
    pub tint: f64,
}

fn float_key(n: f64) -> u64 {
    if n == 0.0 { 0 } else { n.to_bits() }
}

impl PartialEq for RunColor {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && float_key(self.tint) == float_key(other.tint)
    }
}

impl Eq for RunColor {}

impl Hash for RunColor {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.source.hash(h);
        float_key(self.tint).hash(h);
    }
}

impl RunColor {
    /// Resolves worksheet ink, leaving automatic/system colours to the caller.
    pub fn resolve(self, theme: &Theme, palette: &[u32]) -> Option<[u8; 3]> {
        let rgb = match self.source {
            RunColorSource::Auto => return None,
            RunColorSource::Rgb(rgb) => rgb,
            RunColorSource::Theme(i) => *theme.colors.get(i as usize)?,
            RunColorSource::Indexed(i) => *palette.get(i as usize)?,
        };
        let tint = if self.tint.is_finite() { self.tint.clamp(-1.0, 1.0) } else { 0.0 };
        Some(crate::style::apply_tint([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8], tint))
    }
}

/// The font properties a run states (`<rPr>`), as stored. `None` leaves the property to the
/// cell's font.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunFont {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Arc<str>>,
    /// Points; always finite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condense: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extend: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<Underline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vert: Option<VertAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<RunColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charset: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<FontScheme>,
}

impl PartialEq for RunFont {
    fn eq(&self, other: &Self) -> bool {
        self.size.map(float_key) == other.size.map(float_key)
            && self.name == other.name
            && (self.bold, self.italic, self.strike, self.outline, self.shadow, self.condense, self.extend)
                == (other.bold, other.italic, other.strike, other.outline, other.shadow, other.condense, other.extend)
            && (self.underline, self.vert, self.color, self.family, self.charset, self.scheme)
                == (other.underline, other.vert, other.color, other.family, other.charset, other.scheme)
    }
}

impl Eq for RunFont {}

impl Hash for RunFont {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.name.hash(h);
        self.size.map(float_key).hash(h);
        (self.bold, self.italic, self.strike, self.outline, self.shadow, self.condense, self.extend).hash(h);
        (self.underline, self.vert, self.color, self.family, self.charset, self.scheme).hash(h);
    }
}

impl RunFont {
    /// The run's face and metrics over `base`. A run linked to the theme uses its face; a run
    /// naming a face without a scheme leaves the theme. Drawers resolve run colour separately.
    pub fn over(&self, base: &Font, theme: &Theme) -> Font {
        let mut f = base.clone();
        if let Some(name) = &self.name {
            f.name = name.to_string();
            f.stored_name = None;
            f.minor = false;
            f.major = false;
        }
        match self.scheme {
            Some(FontScheme::Minor) => {
                f.minor = true;
                f.major = false;
                if !theme.minor_latin_unset {
                    f.name.clone_from(&theme.minor_font);
                }
            }
            Some(FontScheme::Major) => {
                f.major = true;
                f.minor = false;
                if !theme.major_latin_unset {
                    f.name.clone_from(&theme.major_font);
                }
            }
            Some(FontScheme::None) => {
                f.minor = false;
                f.major = false;
            }
            None => {}
        }
        if let Some(size) = self.size {
            f.size = size.clamp(1.0, 409.0) as f32;
        }
        let flag = |v: Option<bool>, cell: bool| v.unwrap_or(cell);
        f.bold = flag(self.bold, f.bold);
        f.italic = flag(self.italic, f.italic);
        f.strike = flag(self.strike, f.strike);
        f.outline = flag(self.outline, f.outline);
        if let Some(u) = self.underline {
            f.underline = u;
        }
        if let Some(v) = self.vert {
            f.vert = v;
        }
        if let Some(family) = self.family {
            f.family = u8::try_from(family).ok();
        }
        if let Some(charset) = self.charset {
            f.charset = u8::try_from(charset).ok();
        }
        f
    }
}

/// One run: its text and the font properties it states (`None`: a run without `<rPr>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextRun {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<RunFont>,
}

/// The runs of a rich text value, in order; their texts joined are the value's text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RichText {
    pub runs: Vec<TextRun>,
}

impl RichText {
    /// Whether the runs' texts joined are `text`.
    pub fn text_matches(&self, text: &str) -> bool {
        let mut rest = text;
        for r in &self.runs {
            match rest.strip_prefix(r.text.as_str()) {
                Some(next) => rest = next,
                None => return false,
            }
        }
        rest.is_empty()
    }

    /// The runs' texts joined.
    pub fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
}

/// The workbook's rich texts, each stored once. Shared between the workbook's versions: an edit
/// that adds none (all but a paste from another workbook) never copies the table.
#[derive(Clone, Debug, Default)]
pub struct RichTexts(Arc<RichTable>);

#[derive(Clone, Debug, Default)]
struct RichTable {
    items: Vec<Arc<RichText>>,
    index: HashMap<Arc<RichText>, RichId>,
}

impl RichTexts {
    /// The runs `id` names; `None` for [`RichId::NONE`] or an id this table never gave.
    pub fn get(&self, id: RichId) -> Option<&RichText> {
        let i = id.0.checked_sub(1)?;
        self.0.items.get(i as usize).map(Arc::as_ref)
    }

    /// The id of `rich`, added unless the table holds it already. Runs that are no rich text
    /// (none at all), or a table out of ids, give [`RichId::NONE`]: the cell shows plain text.
    pub fn intern(&mut self, rich: RichText) -> RichId {
        if rich.runs.is_empty() {
            return RichId::NONE;
        }
        if let Some(id) = self.0.index.get(&rich) {
            return *id;
        }
        let Some(id) = u32::try_from(self.0.items.len()).ok().and_then(|n| n.checked_add(1)).map(RichId) else { return RichId::NONE };
        let table = Arc::make_mut(&mut self.0);
        let rich = Arc::new(rich);
        table.index.insert(rich.clone(), id);
        table.items.push(rich);
        id
    }

    /// Adopts runs from another workbook. Indexed ink keeps its appearance when the two palettes
    /// differ; it becomes explicit RGB with the original tint only in that case.
    pub fn adopt(&mut self, from: &RichTexts, id: RichId, source_palette: &[u32], dest_palette: &[u32]) -> RichId {
        if Arc::ptr_eq(&self.0, &from.0) && source_palette == dest_palette {
            return id;
        }
        let Some(rich) = from.get(id) else { return RichId::NONE };
        let mut rich = rich.clone();
        if source_palette != dest_palette {
            for color in rich.runs.iter_mut().filter_map(|run| run.font.as_mut()?.color.as_mut()) {
                if let RunColorSource::Indexed(i) = color.source {
                    let source = source_palette.get(i as usize);
                    if source != dest_palette.get(i as usize) {
                        color.source = source.map_or(RunColorSource::Auto, |&rgb| RunColorSource::Rgb(0xFF00_0000 | rgb));
                    }
                }
            }
        }
        self.intern(rich)
    }

    pub fn len(&self) -> usize {
        self.0.items.len()
    }

    /// Typeface names stated by the interned runs, including fallbacks for missing theme faces.
    pub fn font_names(&self) -> impl Iterator<Item = &str> {
        self.0.items.iter().flat_map(|rich| &rich.runs).filter_map(|run| run.font.as_ref()?.name.as_deref())
    }

    pub fn is_empty(&self) -> bool {
        self.0.items.is_empty()
    }
}

impl PartialEq for RichTexts {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.items == other.0.items
    }
}

impl Serialize for RichTexts {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.0.items.iter().map(Arc::as_ref))
    }
}

impl<'de> Deserialize<'de> for RichTexts {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let items: Vec<RichText> = Vec::deserialize(d)?;
        // Ids are positions: keep every entry where it was, duplicates included, so the cells'
        // ids still name theirs.
        let items: Vec<Arc<RichText>> = items.into_iter().map(Arc::new).collect();
        let mut index = HashMap::with_capacity(items.len());
        for (i, rich) in items.iter().enumerate() {
            let id = u32::try_from(i + 1).map(RichId).map_err(serde::de::Error::custom)?;
            index.entry(rich.clone()).or_insert(id);
        }
        Ok(RichTexts(Arc::new(RichTable { items, index })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rich(parts: &[(&str, Option<bool>)]) -> RichText {
        RichText {
            runs: parts
                .iter()
                .map(|(t, bold)| TextRun { text: (*t).into(), font: bold.map(|b| RunFont { bold: Some(b), ..RunFont::default() }) })
                .collect(),
        }
    }

    #[test]
    fn identical_rich_texts_share_one_entry() {
        let mut t = RichTexts::default();
        let a = t.intern(rich(&[("ab", Some(true)), ("c", None)]));
        let b = t.intern(rich(&[("ab", Some(true)), ("c", None)]));
        let other = t.intern(rich(&[("ab", Some(false)), ("c", None)]));
        assert_eq!(a, b);
        assert_ne!(a, other);
        assert_eq!(t.len(), 2);
        assert!(t.intern(RichText::default()).is_none());
    }

    #[test]
    fn runs_match_only_their_own_text() {
        let r = rich(&[("Total ", Some(true)), ("due", None)]);
        assert!(r.text_matches("Total due"));
        assert!(!r.text_matches("Total du"));
        assert!(!r.text_matches("Total due!"));
        assert!(!r.text_matches("total due"));
    }

    #[test]
    fn a_run_overrides_only_what_it_states() {
        let base = Font { size: 11.0, ..Font::default() };
        let run = RunFont { size: Some(18.0), bold: Some(true), ..RunFont::default() };
        let shown = run.over(&base, &Theme::default());
        assert!(shown.size > base.size);
        assert!(shown.bold);
        assert_eq!(shown.name, base.name);
        assert_eq!(shown.italic, base.italic);
    }

    #[test]
    fn the_table_survives_json_with_its_ids() -> Result<(), Box<dyn std::error::Error>> {
        let mut t = RichTexts::default();
        let a = t.intern(rich(&[("x", Some(true))]));
        let b = t.intern(rich(&[("y", None), ("z", Some(false))]));
        let back: RichTexts = serde_json::from_str(&serde_json::to_string(&t)?)?;
        assert_eq!(back.get(a), t.get(a));
        assert_eq!(back.get(b), t.get(b));
        assert_eq!(back, t);
        Ok(())
    }
}
