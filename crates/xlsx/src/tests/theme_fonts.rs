//! Fonts linked to the theme (`<scheme val="minor"/>` or `"major"`) show the theme's `<a:latin>`
//! typeface, and differential fonts keep a stated colour (Excel for Mac 16.115.2, object-model
//! measurement).

use gridcraft_model::{Color, Geometry, StyleId, Workbook};

use crate::package::Package;
use crate::write_xlsx;

const RELS: &str = r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>"#;

fn theme(major: &str, minor: &str) -> String {
    format!(
        r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="t"><a:themeElements><a:clrScheme name="c"/><a:fontScheme name="f"><a:majorFont><a:latin typeface="{major}"/><a:ea typeface=""/><a:font script="Hans" typeface="宋体"/></a:majorFont><a:minorFont><a:latin typeface="{minor}"/><a:ea typeface=""/><a:font script="Hans" typeface="等线"/></a:minorFont></a:fontScheme></a:themeElements></a:theme>"#
    )
}

/// A workbook whose cell format `i` uses font `i`, with cell `A{i+1}` in it; `before` and `after`
/// go around the sheet data.
fn book(fonts: &[&str], dxfs: &str, before: &str, after: &str, theme_xml: &str) -> Vec<u8> {
    let font_xml: String = fonts.iter().map(|f| format!("<font>{f}</font>")).collect();
    let xfs: String = (0..fonts.len()).map(|i| format!(r#"<xf numFmtId="0" fontId="{i}" fillId="0" borderId="0" xfId="0"/>"#)).collect();
    let styles = format!(
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="{n}">{font_xml}</fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="{n}">{xfs}</cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles><dxfs>{dxfs}</dxfs></styleSheet>"#,
        n = fonts.len()
    );
    let rows: String = (0..fonts.len()).map(|i| format!(r#"<row r="{r}"><c r="A{r}" s="{i}"><v>1</v></c></row>"#, r = i + 1)).collect();
    let body = format!("{before}<sheetData>{rows}</sheetData>{after}");
    if theme_xml.is_empty() {
        let (styles_rel, _) = RELS.split_once(r#"<Relationship Id="rId3""#).unwrap();
        super::minimal(&body, &[("xl/styles.xml", &styles)], styles_rel, "")
    } else {
        super::minimal(&body, &[("xl/styles.xml", &styles), ("xl/theme/theme1.xml", theme_xml)], RELS, "")
    }
}

fn read(bytes: &[u8]) -> Workbook {
    crate::read::read_xlsx(bytes, crate::ReadOptions::default(), Geometry::mac).unwrap().0
}

fn cell_font(wb: &Workbook, row: u32) -> &gridcraft_model::Font {
    let sh = &wb.sheets[0];
    &wb.styles.get(sh.cell(gridcraft_core::CellRef::new(row, 0)).map_or(StyleId::DEFAULT, |c| c.style)).font
}

/// (name, scheme) of every font in the saved styles part.
fn saved_fonts(bytes: &[u8]) -> Vec<(String, Option<String>)> {
    let st = Package::open(bytes).unwrap().read_xml("xl/styles.xml").unwrap().unwrap();
    let val = |f: &crate::xml::El, n: &str| f.child(n).and_then(|e| e.attr("val")).map(str::to_string);
    st.child("fonts").unwrap().kids("font").map(|f| (val(f, "name").unwrap_or_default(), val(f, "scheme"))).collect()
}

const EAST_ASIAN: [&str; 3] = [
    r#"<sz val="11"/><color theme="1"/><name val="等线"/><charset val="134"/><scheme val="minor"/>"#,
    r#"<b/><sz val="12"/><name val="宋体"/><charset val="134"/><scheme val="major"/>"#,
    r#"<sz val="11"/><name val="Gill Sans MT"/>"#,
];

#[test]
fn scheme_fonts_show_the_theme_latin_typeface() {
    let wb = read(&book(&EAST_ASIAN, "", "", "", &theme("Cambria", "Calibri")));
    assert_eq!(wb.styles.get(StyleId::DEFAULT).font.name, "Calibri", "the Normal font");
    assert_eq!(cell_font(&wb, 0).name, "Calibri");
    assert_eq!(cell_font(&wb, 1).name, "Cambria", "a heading-font link");
    assert_eq!(cell_font(&wb, 2).name, "Gill Sans MT", "a font without a scheme keeps its name");

    // The scheme wins in the other direction too: a Calibri body font under an Aptos Narrow theme.
    let wb = read(&book(&[r#"<sz val="11"/><name val="Calibri"/><scheme val="minor"/>"#], "", "", "", &theme("Aptos Display", "Aptos Narrow")));
    assert_eq!(cell_font(&wb, 0).name, "Aptos Narrow");
}

#[test]
fn an_unedited_save_keeps_scheme_font_names_and_schemes() {
    let wb = read(&book(&EAST_ASIAN, "", "", "", &theme("Cambria", "Calibri")));
    let saved = write_xlsx(&wb).unwrap();
    let fonts = saved_fonts(&saved);
    for want in [("等线", Some("minor")), ("宋体", Some("major")), ("Gill Sans MT", None)] {
        assert!(fonts.iter().any(|(n, s)| n == want.0 && s.as_deref() == want.1), "{want:?} in {fonts:?}");
    }
    assert!(!fonts.iter().any(|(n, _)| n == "Calibri" || n == "Cambria"), "{fonts:?}");
    let back = read(&saved);
    assert_eq!((cell_font(&back, 0).name.as_str(), cell_font(&back, 1).name.as_str()), ("Calibri", "Cambria"));
    let again = write_xlsx(&back).unwrap();
    assert_eq!(saved_fonts(&again), fonts, "a second save writes the same fonts");
    for part in ["xl/styles.xml", "xl/theme/theme1.xml"] {
        let bytes = |b: &[u8]| Package::open(b).unwrap().read(part).unwrap().unwrap();
        assert_eq!(bytes(&again), bytes(&saved), "{part} is byte-identical on an unedited second save");
    }
}

#[test]
fn missing_latin_slots_keep_the_stored_name_and_exact_scheme() {
    let fonts = [
        r#"<name val="Calibri"/><scheme val="major"/>"#,
        r#"<name val="Arial"/><scheme val="major"/>"#,
        r#"<name val="Courier New"/><scheme val="minor"/>"#,
    ];
    for theme in [String::new(), theme("", "")] {
        let saved = write_xlsx(&read(&book(&fonts, "", "", "", &theme))).unwrap();
        let expected = [("Calibri", "major"), ("Arial", "major"), ("Courier New", "minor")];
        let back = read(&saved);
        let entries = saved_fonts(&saved);
        for (row, (name, scheme)) in expected.into_iter().enumerate() {
            assert!(entries.iter().any(|(n, s)| n == name && s.as_deref() == Some(scheme)), "{entries:?}");
            assert_eq!(cell_font(&back, row as u32).name, name);
        }
    }
}

/// The Normal font's theme typeface sets the column geometry: Calibri 16 with a default width
/// of 9 characters is 72 pt, Calibri 12 with 11 characters 66 pt.
#[test]
fn the_normal_scheme_font_sets_the_standard_width() {
    for (font, chars, pt) in [
        (r#"<sz val="16"/><color theme="1"/><name val="宋体"/><charset val="134"/><scheme val="minor"/>"#, 9, 72.0),
        (r#"<sz val="12"/><color theme="1"/><name val="等线"/><charset val="134"/><scheme val="minor"/>"#, 11, 66.0),
    ] {
        let before = format!(r#"<sheetFormatPr defaultColWidth="{chars}" defaultRowHeight="15"/>"#);
        let wb = read(&book(&[font], "", &before, "", &theme("Cambria", "Calibri")));
        assert_eq!(f64::from(wb.sheets[0].default_col_width) * 0.75, pt, "{font}");
    }
}

/// A differential font's stated Text 1 colour stays explicit (it overrides a white cell font),
/// survives a save, and a differential font's scheme name is written back as it was read.
#[test]
fn differential_fonts_keep_text_1_and_their_scheme_name() {
    let dxfs = r#"<dxf><font><b val="1"/><color theme="1"/></font></dxf><dxf><font><name val="等线"/><scheme val="minor"/></font></dxf>"#;
    let cf = r#"<conditionalFormatting sqref="A1"><cfRule type="expression" dxfId="0" priority="1"><formula>TRUE</formula></cfRule><cfRule type="expression" dxfId="1" priority="2"><formula>TRUE</formula></cfRule></conditionalFormatting>"#;
    let white = r#"<sz val="11"/><color theme="0"/><name val="Arial"/>"#;
    let wb = read(&book(&[white], dxfs, "", cf, &theme("Cambria", "Calibri")));
    let rule_font = |wb: &Workbook, i: usize| match &wb.sheets[0].cond_formats[i].rule {
        gridcraft_model::CfRule::Expression { style, .. } => style.font.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(rule_font(&wb, 0).color, Color::Theme(1, 0));
    assert_eq!(cell_font(&wb, 0).color, Color::Theme(0, 0));
    assert_eq!(rule_font(&wb, 1).name, "Calibri");
    let saved = write_xlsx(&wb).unwrap();
    let st = String::from_utf8(Package::open(&saved).unwrap().read("xl/styles.xml").unwrap().unwrap()).unwrap();
    let dx = &st[st.find("<dxfs").unwrap()..];
    assert!(dx.contains(r#"<color theme="1"/>"#), "{dx}");
    assert!(dx.contains(r#"<name val="等线"/><scheme val="minor"/>"#), "{dx}");
    let back = read(&saved);
    assert_eq!(rule_font(&back, 0).color, Color::Theme(1, 0));
}

/// A differential font that states the defaults (automatic colour, no underline, bold, italic and
/// strike off) keeps each as stated through a save; a dxf that states none of them gains none.
#[test]
fn differential_font_resets_are_kept_as_stated() {
    let resets = r#"<b val="0"/><i val="0"/><strike val="0"/><u val="none"/><color auto="1"/>"#;
    let dxfs = format!(r#"<dxf><font>{resets}</font></dxf><dxf><font><b/></font></dxf>"#);
    let cf = r#"<conditionalFormatting sqref="A1"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>1</formula></cfRule><cfRule type="cellIs" dxfId="1" priority="2" operator="greaterThan"><formula>1</formula></cfRule></conditionalFormatting>"#;
    let own = r#"<b/><i/><strike/><u/><sz val="11"/><color rgb="FFC81E28"/><name val="Arial"/>"#;
    let wb = read(&book(&[own], &dxfs, "", cf, &theme("Cambria", "Calibri")));
    let rule_style = |wb: &Workbook, i: usize| match &wb.sheets[0].cond_formats[i].rule {
        gridcraft_model::CfRule::CellIs { style, .. } => (**style).clone(),
        other => panic!("{other:?}"),
    };
    let stated = rule_style(&wb, 0).dxf_stated;
    assert!(stated.color && stated.underline && stated.bold && stated.italic && stated.strike, "{stated:?}");
    assert!(!rule_style(&wb, 1).dxf_stated.color, "a dxf without a colour states none");

    let saved = write_xlsx(&wb).unwrap();
    let mut pkg = Package::open(&saved).unwrap();
    let styles = pkg.read_xml("xl/styles.xml").unwrap().unwrap();
    let fonts: Vec<_> = styles.child("dxfs").unwrap().kids("dxf").map(|d| d.child("font").unwrap()).collect();
    assert_eq!(fonts.len(), 2);
    let reset = fonts[0];
    assert_eq!(reset.child("color").and_then(|c| c.attr("auto")), Some("1"));
    assert_eq!(reset.child_val("u"), Some("none"));
    for tag in ["b", "i", "strike"] {
        assert_eq!(reset.child_val(tag), Some("0"), "{tag}");
    }
    assert!(fonts[1].child("color").is_none() && fonts[1].child("u").is_none());
    let back = read(&saved);
    assert_eq!(rule_style(&back, 0), rule_style(&wb, 0));
    assert_eq!(rule_style(&back, 1), rule_style(&wb, 1));
}

#[test]
fn stale_differential_scheme_saves_the_displayed_default_face() {
    let dxfs = r#"<dxf><font><name val="Old face"/><scheme val="minor"/></font></dxf>"#;
    let cf = r#"<conditionalFormatting sqref="A1"><cfRule type="expression" dxfId="0" priority="1"><formula>TRUE</formula></cfRule></conditionalFormatting>"#;
    for cross_sheet in [false, true] {
        let mut wb = read(&book(&[r#"<name val="Arial"/>"#], dxfs, "", cf, &theme("Cambria", "Calibri")));
        wb.theme.minor_font = "Arial".into();
        if cross_sheet {
            let gridcraft_model::CfRule::Expression { formula, .. } = &mut wb.sheet_mut(0).unwrap().cond_formats[0].rule else {
                panic!("expected expression")
            };
            *formula = "Other!A1=1".into();
        }
        let saved = write_xlsx(&wb).unwrap();
        let mut pkg = Package::open(&saved).unwrap();
        let path = if cross_sheet { "xl/worksheets/sheet1.xml" } else { "xl/styles.xml" };
        let xml = String::from_utf8(pkg.read(path).unwrap().unwrap()).unwrap();
        let tag = if cross_sheet { "x14:dxf" } else { "dxf" };
        let (_, dx) = xml.split_once(&format!("<{tag}>")).unwrap();
        let (dx, _) = dx.split_once(&format!("</{tag}>")).unwrap();
        assert!(dx.contains(r#"<name val="Calibri"/>"#), "{dx}");
        assert!(!dx.contains("<scheme"), "{dx}");
        let back = read(&saved);
        let gridcraft_model::CfRule::Expression { style, .. } = &back.sheets[0].cond_formats[0].rule else { panic!("expected expression") };
        assert_eq!(style.font.name, "Calibri");
        assert!(style.dxf_stated.name);
    }
}

#[test]
fn automatic_font_filter_saves_an_explicit_text_1_criterion() {
    let filter = r#"<autoFilter ref="A1:A2"><filterColumn colId="0"><colorFilter dxfId="0" cellColor="0"/></filterColumn></autoFilter>"#;
    let bytes = book(
        &[r#"<name val="Calibri"/><color theme="1"/>"#, r#"<name val="Arial"/><color theme="1"/>"#],
        r#"<dxf><font><color theme="1"/></font></dxf>"#,
        "",
        filter,
        &theme("Cambria", "Calibri"),
    );
    let saved = write_xlsx(&read(&bytes)).unwrap();
    let mut pkg = Package::open(&saved).unwrap();
    let sheet = pkg.read_xml("xl/worksheets/sheet1.xml").unwrap().unwrap();
    let filter = sheet.path(&["autoFilter", "filterColumn", "colorFilter"]).unwrap();
    let styles = pkg.read_xml("xl/styles.xml").unwrap().unwrap();
    let dxf = styles.child("dxfs").unwrap().kids("dxf").nth(filter.attr_u32("dxfId").unwrap() as usize).unwrap();
    assert_eq!(dxf.path(&["font", "color"]).and_then(|c| c.attr("theme")), Some("1"));
    let back = read(&saved);
    assert_eq!(back.sheets[0].autofilter.as_ref().unwrap().criteria, [(0, gridcraft_model::FilterCriterion::FontColor(Color::Auto))]);
    assert_eq!(cell_font(&back, 1).color, Color::Auto);
}

#[test]
fn explicit_auto_roundtrips_in_cell_fonts_and_font_filter_dxfs() {
    let input = book(
        &[r#"<name val="Arial"/><color theme="1"/>"#, r#"<name val="Arial"/><color auto="1"/>"#],
        r#"<dxf><font><color auto="1"/></font></dxf>"#,
        "",
        r#"<autoFilter ref="A1:A2"><filterColumn colId="0"><colorFilter dxfId="0" cellColor="0"/></filterColumn></autoFilter>"#,
        "",
    );
    let saved = write_xlsx(&read(&input)).unwrap();
    let mut pkg = Package::open(&saved).unwrap();
    let styles = pkg.read_xml("xl/styles.xml").unwrap().unwrap();
    let sheet = pkg.read_xml("xl/worksheets/sheet1.xml").unwrap().unwrap();
    let filter = sheet.path(&["autoFilter", "filterColumn", "colorFilter"]).unwrap();
    let dxf = styles.child("dxfs").unwrap().kids("dxf").nth(filter.attr_u32("dxfId").unwrap() as usize).unwrap();
    assert_eq!(dxf.path(&["font", "color"]).and_then(|c| c.attr("auto")), Some("1"));
    let back = read(&saved);
    for row in [0, 1] {
        assert_eq!(cell_font(&back, row).color, Color::Auto);
        assert_eq!(cell_font(&back, row).auto_color, row == 1);
    }
    assert_eq!(back.sheets[0].autofilter.as_ref().unwrap().criteria, [(0, gridcraft_model::FilterCriterion::AutomaticFontColor)]);
}
