//! A font a formatting command derives from the theme's body font keeps following it (#2517).

use std::io::Read;

use gridcraft_engine::Session;
use serde_json::json;

fn styles_xml(session: &Session) -> String {
    let bytes = gridcraft_xlsx::write_xlsx(&session.doc().unwrap().wb).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/styles.xml").unwrap().read_to_string(&mut xml).unwrap();
    xml
}

#[test]
fn derived_body_font_keeps_minor_scheme() {
    let mut session = Session::new();
    session.new_workbook();
    session.execute("home.bold", json!({"range": "A1"})).unwrap();
    session.execute("home.fontSize", json!({"range": "B1", "size": 14})).unwrap();
    let xml = styles_xml(&session);
    let fonts = xml.split("<fonts").nth(1).unwrap().split("</fonts>").next().unwrap();
    let fonts: Vec<&str> = fonts.split("<font>").skip(1).collect();
    assert!(fonts.len() >= 3, "{xml}");
    for f in &fonts {
        assert!(f.contains("<scheme val=\"minor\"/>"), "every body-font font follows the theme: {f}");
    }
}

fn themed_session(scheme: &str) -> Session {
    use gridcraft_engine::{DocState, Trust};
    use gridcraft_model::{Style, Workbook};
    let mut wb = Workbook::new();
    wb.theme.major_font = "Cambria".into();
    let mut style = Style::default();
    style.font.major = scheme == "major";
    style.font.minor = scheme == "minor";
    if style.font.major {
        style.font.name = "Cambria".into();
    }
    style.font.stored_name = Some("Old face".into());
    let style = wb.styles.intern(style);
    let sh = wb.sheet_mut(0).unwrap();
    let a1 = gridcraft_core::CellRef::new(0, 0);
    sh.set_value(a1, gridcraft_core::Value::text("Example"));
    sh.set_style(a1, style);
    let mut session = Session::new();
    session.add_document(DocState::new(wb, None, "Example".into(), Trust::Local));
    session
}

fn reopen(session: &mut Session) {
    let bytes = gridcraft_xlsx::write_xlsx(&session.doc().unwrap().wb).unwrap();
    let (wb, _) = gridcraft_xlsx::read_xlsx(&bytes).unwrap();
    session.add_document(gridcraft_engine::DocState::new(wb, None, "Imported".into(), gridcraft_engine::Trust::Local));
}

fn assert_saved_cell_font(session: &Session, cell: &str, name: &str, scheme: Option<&str>) {
    use gridcraft_core::CellRef;
    let bytes = gridcraft_xlsx::write_xlsx(&session.doc().unwrap().wb).unwrap();
    let (reopened, _) = gridcraft_xlsx::read_xlsx(&bytes).unwrap();
    let font = &reopened.styles.get(reopened.sheets[0].style_id(CellRef::parse(cell).unwrap())).font;
    assert_eq!(font.name, name);
    assert_eq!(font.major, scheme == Some("major"));
    assert_eq!(font.minor, scheme == Some("minor"));
    assert_eq!(font.stored_name.as_deref(), scheme.map(|_| "Old face"));
}

#[test]
fn naming_the_shown_theme_face_detaches_the_font() {
    for (scheme, name) in [("major", "Cambria"), ("minor", "Calibri")] {
        let mut session = themed_session(scheme);
        session.execute("home.bold", json!({"range": "A1"})).unwrap();
        session.execute("home.fontSize", json!({"range": "A1", "size": 14})).unwrap();
        assert_saved_cell_font(&session, "A1", name, Some(scheme));
        session.execute("home.fontName", json!({"range": "A1", "name": name})).unwrap();
        assert_saved_cell_font(&session, "A1", name, None);
    }
}

#[test]
fn theme_change_does_not_attach_a_font_to_the_other_slot() {
    let mut session = themed_session("major");
    reopen(&mut session);
    session.execute("pageLayout.theme", json!({"name": "Craft", "majorFont": "Arial", "minorFont": "Cambria"})).unwrap();
    assert_saved_cell_font(&session, "A1", "Cambria", None);
}

#[test]
fn cross_workbook_paste_keeps_the_face_without_rebinding() {
    let mut session = themed_session("major");
    reopen(&mut session);
    session.execute("edit.copy", json!({"range": "A1"})).unwrap();
    session.new_workbook();
    session.execute("pageLayout.theme", json!({"name": "Craft", "majorFont": "Arial", "minorFont": "Cambria"})).unwrap();
    session.execute("edit.paste", json!({"at": "B2"})).unwrap();
    assert_saved_cell_font(&session, "B2", "Cambria", None);
}

#[test]
fn changing_the_face_in_format_cells_detaches_the_font() {
    let mut session = themed_session("major");
    session.execute("home.formatCells", json!({"range": "A1", "style": {"font": {"name": "Arial"}}})).unwrap();
    session.execute("pageLayout.theme", json!({"majorFont": "Arial"})).unwrap();
    assert_saved_cell_font(&session, "A1", "Arial", None);
}
