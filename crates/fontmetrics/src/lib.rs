//! Windows-1252 advance widths for worksheet text. Liberation Sans, Liberation Serif and Carlito
//! provide substitutes for Arial, Times New Roman and Calibri, respectively. Only numeric data
//! is included; exact OFL-1.1 inputs are recorded in `scripts/fontmetrics/generate.py`.

mod tables;

/// A face with measured advance widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    LiberationSans,
    LiberationSansBold,
    LiberationSerif,
    LiberationSerifBold,
    Carlito,
    CarlitoBold,
}

impl Face {
    /// Substitute used for worksheet text in the supported Office families.
    /// Aptos uses Carlito as an approximation.
    pub fn worksheet_substitute(name: &str, bold: bool) -> Option<Self> {
        const FAMILIES: [(&str, Face, Face); 4] = [
            ("Calibri", Face::Carlito, Face::CarlitoBold),
            ("Aptos", Face::Carlito, Face::CarlitoBold),
            ("Arial", Face::LiberationSans, Face::LiberationSansBold),
            ("Times New Roman", Face::LiberationSerif, Face::LiberationSerifBold),
        ];
        let &(_, regular, heavy) = FAMILIES.iter().find(|(family, ..)| name.eq_ignore_ascii_case(family))?;
        Some(if bold { heavy } else { regular })
    }

    /// Font units per em of [`Face::advance`].
    pub const fn units_per_em(self) -> u16 {
        2048
    }

    /// Advance width of `c` in font units, if `c` is a Windows-1252 character the face has a
    /// glyph for. Control characters have none.
    pub fn advance(self, c: char) -> Option<u16> {
        let table = match self {
            Self::LiberationSans => &tables::LIBERATION_SANS,
            Self::LiberationSansBold => &tables::LIBERATION_SANS_BOLD,
            Self::LiberationSerif => &tables::LIBERATION_SERIF,
            Self::LiberationSerifBold => &tables::LIBERATION_SERIF_BOLD,
            Self::Carlito => &tables::CARLITO,
            Self::CarlitoBold => &tables::CARLITO_BOLD,
        };
        let w = table[usize::from(cp1252(c)?) - 0x20];
        (w != 0).then_some(w)
    }
}

/// The Windows-1252 code of a printable character (0x20..=0xFF).
fn cp1252(c: char) -> Option<u8> {
    let u = c as u32;
    if (0x20..0x7F).contains(&u) || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    Some(match c {
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8A,
        '‹' => 0x8B,
        'Œ' => 0x8C,
        'Ž' => 0x8E,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9A,
        '›' => 0x9B,
        'œ' => 0x9C,
        'ž' => 0x9E,
        'Ÿ' => 0x9F,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advances_come_from_the_source_metrics() {
        assert_eq!(Face::LiberationSans.advance('A'), Some(1366));
        assert_eq!(Face::LiberationSans.advance('ä'), Some(1139));
        assert_eq!(Face::LiberationSans.advance('–'), Some(1139));
        assert_eq!(Face::LiberationSans.advance('’'), Some(455));
        assert_eq!(Face::LiberationSansBold.advance('A'), Some(1479));
        assert_eq!(Face::LiberationSerif.advance('ß'), Some(1024));
        assert_eq!(Face::LiberationSerifBold.advance('W'), Some(2048));
        assert_eq!(Face::LiberationSans.advance('\u{a0}'), Face::LiberationSans.advance(' '));
        // Carlito: the digits share one advance, and the Latin-1 letters are measured.
        let zero = Face::Carlito.advance('0');
        assert!(('1'..='9').all(|d| Face::Carlito.advance(d) == zero));
        assert_eq!(Face::Carlito.advance('å'), Face::Carlito.advance('a'));
        assert!(Face::CarlitoBold.advance('m') > Face::Carlito.advance('m'));
    }

    #[test]
    fn characters_outside_the_tables_have_no_advance() {
        for face in [Face::LiberationSans, Face::Carlito] {
            assert_eq!(face.advance('\t'), None);
            assert_eq!(face.advance('\u{7f}'), None);
            assert_eq!(face.advance('ā'), None);
            assert_eq!(face.advance('中'), None);
        }
    }
}
