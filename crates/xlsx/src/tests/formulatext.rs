use gridcraft_core::CellRef;

fn formula_at<'a>(book: &'a gridcraft_model::Workbook, at: &str) -> &'a gridcraft_model::Formula {
    book.sheet(0).unwrap().cell(CellRef::parse(at).unwrap()).unwrap().formula.as_deref().unwrap()
}

fn written_formula<'a>(sheet: &'a crate::xml::El, at: &str) -> &'a crate::xml::El {
    sheet.child("sheetData").unwrap().kids("row").flat_map(|r| r.kids("c")).find(|c| c.attr("r") == Some(at)).unwrap().child("f").unwrap()
}

fn save_sheet(book: &gridcraft_model::Workbook) -> (Vec<u8>, crate::xml::El) {
    let bytes = crate::write_xlsx(book).unwrap();
    let sheet = crate::package::Package::open(&bytes).unwrap().read_xml("xl/worksheets/sheet1.xml").unwrap().unwrap();
    (bytes, sheet)
}

fn assert_saved_spelling(file: &str, bar: &str) {
    let body = format!(r#"<sheetData><row r="1"><c r="A1" cm="1"><f>{}</f><v>0</v></c></row></sheetData>"#, crate::xml::esc(file));
    let (book, _) = crate::read_xlsx(&super::minimal(&body, &[], "", "")).unwrap();
    let before = formula_at(&book, "A1");
    assert_eq!(before.display_text(), Some(bar));
    assert_eq!(gridcraft_formula::print(&gridcraft_formula::parse(&before.bar_body()).unwrap()), before.text());
    let (bytes, sheet) = save_sheet(&book);
    assert_eq!(written_formula(&sheet, "A1").text, file);
    let (saved, _) = crate::read_xlsx(&bytes).unwrap();
    let after = formula_at(&saved, "A1");
    assert_eq!(after.text(), before.text());
    assert_eq!(after.display_text(), Some(bar));
}

#[test]
fn save_spelling_keeps_whitespace() {
    assert_saved_spelling("A2  * 2", "A2  * 2");
}

#[test]
fn save_spelling_keeps_number_literal() {
    assert_saved_spelling("0.0000000001", "0.0000000001");
}

#[test]
fn save_spelling_keeps_quoted_external_sheet() {
    assert_saved_spelling("'[2]Data'!V18", "'[2]Data'!V18");
}

#[test]
fn save_spelling_keeps_future_function_prefix_and_layout() {
    assert_saved_spelling("_xlfn._xlws.SORT(A2:A4 + B2:B4)", "SORT(A2:A4 + B2:B4)");
}

#[test]
fn save_spelling_keeps_let_parameter_prefixes() {
    assert_saved_spelling("_xlfn.LET(_xlpm.worker, _xlfn.LAMBDA(_xlpm.x, _xlpm.x + 1), _xlpm.Worker(2))", "LET(worker, LAMBDA(x, x + 1), Worker(2))");
}

#[test]
fn save_spelling_keeps_single_and_spill_wrappers() {
    assert_saved_spelling("_xlfn.SINGLE(A2:A4 * 2) + SUM(_xlfn.ANCHORARRAY(Data!B2), B3)", "@(A2:A4 * 2) + SUM(Data!B2#, B3)");
}

#[test]
fn save_spelling_keeps_non_cell_anchorarray_layout() {
    for operand in ["B2 : B4", "(B2, B4)", "( B2 )", "OFFSET(B2, 0, 0)"] {
        let file = format!("SUM(_xlfn.ANCHORARRAY({operand}))");
        let bar = format!("SUM({operand}#)");
        assert_saved_spelling(&file, &bar);
    }
    // Call form for operands the cached formula text doesn't show with `#`.
    for operand in [" SUM(B2, B4) ", "(OFFSET(B2, 0, 0))"] {
        assert_saved_spelling(&format!("SUM(_xlfn.ANCHORARRAY({operand}))"), &format!("SUM(ANCHORARRAY({operand}))"));
    }
    // The choice is per call: other anchors in the formula keep `#`.
    assert_saved_spelling(
        "_xlfn.ANCHORARRAY((OFFSET(B2, 0, 0))) + _xlfn.ANCHORARRAY(B2:B4) + _xlfn.ANCHORARRAY(B2)",
        "ANCHORARRAY((OFFSET(B2, 0, 0))) + B2:B4# + B2#",
    );
}

#[test]
fn save_adds_anchorarray_prefix_to_unprefixed_cell_anchor() {
    let body = r#"<sheetData><row r="1"><c r="A1" cm="1"><f>ANCHORARRAY(B2)</f><v>0</v></c></row></sheetData>"#;
    let (book, _) = crate::read_xlsx(&super::minimal(body, &[], "", "")).unwrap();
    let (_, sheet) = save_sheet(&book);
    assert_eq!(written_formula(&sheet, "A1").text, "_xlfn.ANCHORARRAY(B2)");
}

#[test]
fn save_prefixes_anchorarray_in_formula_contexts() {
    for operand in ["B2:B4", "(B2,B4)", "(B2)", "OFFSET(B2,0,0)"] {
        // SUM keeps the result scalar while exercising the nested reference call.
        let formula = format!("SUM(ANCHORARRAY({operand}))");
        let expected = format!("SUM(_xlfn.ANCHORARRAY({operand}))");
        let mut body = format!(
            r#"<sheetData><row r="1"><c r="A1"><f>{formula}</f><v>0</v></c>
            <c r="C1"><f t="array" ref="C1:C2">{formula}</f><v>0</v></c>
            <c r="D1"><f t="shared" si="0" ref="D1:D64">SUM(ANCHORARRAY(B2:B4))</f><v>0</v></c></row>"#
        );
        use std::fmt::Write as _;
        for row in 2..=64 {
            write!(body, r#"<row r="{row}"><c r="D{row}"><f t="shared" si="0"/><v>0</v></c></row>"#).unwrap();
        }
        write!(
            body,
            r#"</sheetData><conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>{formula}</formula></cfRule></conditionalFormatting>
            <conditionalFormatting sqref="B1"><cfRule type="colorScale" priority="2"><colorScale><cfvo type="formula" val="{formula}"/><cfvo type="max"/><color rgb="FFFF0000"/><color rgb="FF00FF00"/></colorScale></cfRule></conditionalFormatting>
            <dataValidations count="1"><dataValidation sqref="A1" type="custom"><formula1>{formula}</formula1></dataValidation></dataValidations>"#,
        )
        .unwrap();
        let names = format!(r#"<definedNames><definedName name="AnchorResult">{formula}</definedName></definedNames>"#);
        let (book, _) = crate::read_xlsx(&super::minimal(&body, &[], "", &names)).unwrap();
        let (bytes, sheet) = save_sheet(&book);
        for (cell, kind) in [("A1", None), ("C1", Some("array"))] {
            let f = written_formula(&sheet, cell);
            assert_eq!(f.attr("t"), kind, "{cell}");
            assert_eq!(f.text, expected, "{cell}");
        }
        // The writer doesn't synthesize shared runs for unions, so use a range in the master.
        let master = written_formula(&sheet, "D1");
        assert_eq!(master.attr("t"), Some("shared"));
        assert_eq!(master.text, "SUM(_xlfn.ANCHORARRAY(B2:B4))");
        assert!(written_formula(&sheet, "D2").text.is_empty());
        let workbook = crate::package::Package::open(&bytes).unwrap().read_xml("xl/workbook.xml").unwrap().unwrap();
        assert_eq!(workbook.child("definedNames").unwrap().child("definedName").unwrap().text, expected);
        let mut rules = sheet.kids("conditionalFormatting").map(|cf| cf.child("cfRule").unwrap());
        assert_eq!(rules.next().unwrap().child("formula").unwrap().text, expected);
        let threshold = rules.next().unwrap().child("colorScale").unwrap().child("cfvo").unwrap();
        assert_eq!(threshold.attr("val"), Some(expected.as_str()));
        assert_eq!(sheet.child("dataValidations").unwrap().child("dataValidation").unwrap().child("formula1").unwrap().text, expected);
    }
}

#[test]
fn save_prefixes_anchorarray_in_table_and_chart_formulas() {
    let formula = "ANCHORARRAY(B2:B4)";
    let expected = "_xlfn.ANCHORARRAY(B2:B4)";
    let table = format!(
        r#"<table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Sales" displayName="Sales" ref="A1:A3" totalsRowCount="1">
        <tableColumns count="1"><tableColumn id="1" name="Result" totalsRowFunction="custom">
        <calculatedColumnFormula>{formula}</calculatedColumnFormula><totalsRowFormula>{formula}</totalsRowFormula>
        </tableColumn></tableColumns></table>"#,
    );
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/></Relationships>"#;
    let body = r#"<sheetData/><tableParts count="1"><tablePart r:id="rId1"/></tableParts>"#;
    let (book, _) =
        crate::read_xlsx(&super::minimal(body, &[("xl/tables/table1.xml", &table), ("xl/worksheets/_rels/sheet1.xml.rels", rels)], "", "")).unwrap();
    let bytes = crate::write_xlsx(&book).unwrap();
    let table = crate::package::Package::open(&bytes).unwrap().read_xml("xl/tables/table1.xml").unwrap().unwrap();
    let column = table.child("tableColumns").unwrap().child("tableColumn").unwrap();
    for tag in ["calculatedColumnFormula", "totalsRowFormula"] {
        assert_eq!(column.child(tag).unwrap().text, expected);
    }

    let chart = format!(
        r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:plotArea><c:lineChart>
        <c:ser><c:idx val="0"/><c:order val="0"/><c:val><c:numRef><c:f>{formula}</c:f></c:numRef></c:val></c:ser>
        </c:lineChart></c:plotArea></c:chart></c:chartSpace>"#,
    );
    let chart = crate::chart::read_chart(&crate::xml::parse(chart.as_bytes()).unwrap()).unwrap().0;
    let chart = crate::chart::write_chart(&book, 0, &chart, "Book1");
    assert!(chart.contains(&format!("<c:f>{expected}</c:f>")), "{chart}");
}

#[test]
fn save_spelling_keeps_deleted_sheet_before_ref_error() {
    assert_saved_spelling("'Deleted Sheet'!#REF! + 1", "'Deleted Sheet'!#REF! + 1");
}

#[test]
fn save_spelling_does_not_hide_individual_text_in_a_shared_run() {
    use std::fmt::Write as _;

    let mut body = String::from("<sheetData>");
    for row in 1..=65 {
        let op = if row == 2 { " * " } else { "*" };
        write!(body, r#"<row r="{row}"><c r="A{row}"><f>B{row}{op}3</f><v>0</v></c></row>"#).unwrap();
    }
    body.push_str("</sheetData>");
    let (mut book, _) = crate::read_xlsx(&super::minimal(&body, &[], "", "")).unwrap();
    let cell = book.sheet_mut(0).unwrap().cells.get_mut(CellRef::new(2, 0)).unwrap();
    std::sync::Arc::make_mut(cell.formula.as_mut().unwrap()).set_display_text("B3*3".into());
    assert_eq!(formula_at(&book, "A2").display_text(), Some("B2 * 3"));
    let (_, sheet) = save_sheet(&book);
    let master = written_formula(&sheet, "A2");
    assert_eq!(master.text, "B2 * 3");
    assert_eq!(master.attr("ref"), Some("A2:A65"));
    assert!(written_formula(&sheet, "A3").text.is_empty());
}

#[test]
fn save_spelling_keeps_shared_master_not_followers() {
    use std::fmt::Write as _;

    let mut body = String::from(r#"<sheetData><row r="1"><c r="A1"><f t="shared" si="0" ref="A1:A64">B1 * 3</f><v>0</v></c></row>"#);
    for row in 2..=64 {
        write!(body, r#"<row r="{row}"><c r="A{row}"><f t="shared" si="0"/><v>0</v></c></row>"#).unwrap();
    }
    body.push_str("</sheetData>");
    let (book, _) = crate::read_xlsx(&super::minimal(&body, &[], "", "")).unwrap();
    assert_eq!(formula_at(&book, "A1").display_text(), Some("B1 * 3"));
    assert_eq!(formula_at(&book, "A2").display_text(), None);
    let (bytes, sheet) = save_sheet(&book);
    let master = written_formula(&sheet, "A1");
    let follower = written_formula(&sheet, "A2");
    assert_eq!(master.attr("t"), Some("shared"));
    assert_eq!(master.attr("ref"), Some("A1:A64"));
    assert_eq!(master.text, "B1 * 3");
    assert_eq!(follower.attr("si"), master.attr("si"));
    assert!(follower.text.is_empty());
    let (saved, _) = crate::read_xlsx(&bytes).unwrap();
    assert_eq!(formula_at(&saved, "A1").display_text(), Some("B1 * 3"));
    assert_eq!(formula_at(&saved, "A2").text(), "B2*3");
}

#[test]
fn save_spelling_keeps_array_anchor() {
    let body = r#"<sheetData><row r="1"><c r="A1"><f t="array" ref="A1:A2">B1:B2 * 3</f><v>0</v></c></row></sheetData>"#;
    let (book, _) = crate::read_xlsx(&super::minimal(body, &[], "", "")).unwrap();
    assert_eq!(formula_at(&book, "A1").display_text(), Some("B1:B2 * 3"));
    let (bytes, sheet) = save_sheet(&book);
    let anchor = written_formula(&sheet, "A1");
    assert_eq!(anchor.attr("t"), Some("array"));
    assert_eq!(anchor.attr("ref"), Some("A1:A2"));
    assert_eq!(anchor.text, "B1:B2 * 3");
    let (saved, _) = crate::read_xlsx(&bytes).unwrap();
    assert_eq!(formula_at(&saved, "A1").display_text(), Some("B1:B2 * 3"));
}

#[test]
fn save_spelling_rejects_stale_or_unparseable_text_after_edit() {
    use gridcraft_model::{Cell, Formula, Workbook};

    let mut book = Workbook::new();
    let sheet = book.sheet_mut(0).unwrap();
    for (col, display) in ["A2 + 3", "A2 + 2", "A2 + ("].into_iter().enumerate() {
        // Exercise the writer's guard even if a model caller attaches stale presentation to
        // the edited expression. The ordinary typed-edit command does not do that.
        let mut edited = Formula::new("A2+3");
        edited.set_display_text(display.into());
        sheet.set_cell(CellRef::new(0, col as u32), Cell::formula(edited));
    }
    let (bytes, sheet) = save_sheet(&book);
    assert_eq!(written_formula(&sheet, "B1").text, "A2+3");
    assert_eq!(written_formula(&sheet, "C1").text, "A2+3");
    assert_eq!(written_formula(&sheet, "A1").text, "A2 + 3");
    let (saved, _) = crate::read_xlsx(&bytes).unwrap();
    for at in ["A1", "B1", "C1"] {
        assert_eq!(formula_at(&saved, at).text(), "A2+3");
    }
}

/// Saves `(canonical, presentation)` formulas side by side in row 1 and returns the written text.
fn save_presented(cases: &[(&str, &str)]) -> Vec<String> {
    use gridcraft_model::{Cell, Formula, Workbook};

    let mut book = Workbook::new();
    let sheet = book.sheet_mut(0).unwrap();
    for (col, (canonical, display)) in cases.iter().enumerate() {
        let mut f = Formula::new(canonical);
        f.set_display_text((*display).into());
        sheet.set_cell(CellRef::new(0, col as u32), Cell::formula(f));
    }
    let (_, sheet) = save_sheet(&book);
    (0..cases.len()).map(|col| written_formula(&sheet, &CellRef::new(0, col as u32).a1()).text.clone()).collect()
}

#[test]
fn save_spelling_takes_the_writers_prefixes_not_presented_ones() {
    // The reader strips these prefixes, so they parse to the canonical formula, but Excel reads
    // `_xlpm.foo` outside a LET, or `_xlfn.SUM`, as a different name.
    let written = save_presented(&[
        ("foo+1", "_xlpm.foo + 1"),
        ("SUM(A1)+1", "_xlfn.SUM(A1) + 1"),
        ("SUM(A1)", "_xlws.SUM(A1 )"),
        ("XLOOKUP(1,A:A,B:B)", "_XLFN.xlookup(1, A:A, B:B)"),
    ]);
    assert_eq!(written, ["foo + 1", "SUM(A1) + 1", "SUM(A1 )", "_xlfn.xlookup(1, A:A, B:B)"]);
}

#[test]
fn save_spelling_ignores_prefix_bytes_outside_compatibility_tokens() {
    for text in [r#"A0001 & "_xlpm.foo""#, "A0001 + '_xlfn.Data'!B2", "A0001 + _xlBudget"] {
        assert_saved_spelling(text, text);
    }
}

#[test]
fn save_spelling_writes_this_row_shorthand_in_file_form() {
    let written = save_presented(&[("Sales[@Units]*2", "Sales[@Units] * 2"), ("Sales[@[Unit Price]]*2", "Sales[ @[Unit Price]] * 2")]);
    assert_eq!(written, ["Sales[[#This Row],[Units]] * 2", "Sales[[#This Row],[Unit Price]] * 2"]);
}

#[test]
fn save_spelling_rejected_or_canonical_presentation_keeps_a_shared_run() {
    use std::fmt::Write as _;

    let mut body = String::from("<sheetData>");
    for row in 1..=70 {
        write!(body, r#"<row r="{row}"><c r="A{row}"><f>B{row}*3</f><v>0</v></c></row>"#).unwrap();
    }
    body.push_str("</sheetData>");
    let (mut book, _) = crate::read_xlsx(&super::minimal(&body, &[], "", "")).unwrap();
    // A stale presentation is never saved, and one equal to the canonical text changes nothing.
    for (row, display) in [(9, "B10 * 4"), (19, "B20*3")] {
        let cell = book.sheet_mut(0).unwrap().cells.get_mut(CellRef::new(row, 0)).unwrap();
        std::sync::Arc::make_mut(cell.formula.as_mut().unwrap()).set_display_text(display.into());
    }
    let (_, sheet) = save_sheet(&book);
    let master = written_formula(&sheet, "A1");
    assert_eq!((master.text.as_str(), master.attr("ref")), ("B1*3", Some("A1:A70")));
    for at in ["A10", "A20"] {
        let follower = written_formula(&sheet, at);
        assert_eq!((follower.text.as_str(), follower.attr("si")), ("", master.attr("si")), "{at}");
    }
}

#[test]
fn imported_formulatext_keeps_layout_and_displays_compatibility_operators() {
    let body = r#"<sheetData><row r="1">
        <c r="A1"><f>A2 * 2</f><v>0</v></c>
        <c r="B1" cm="1"><f>_xlfn._xlws.SORT(A2:A4 + B2:B4)</f><v>0</v></c>
        <c r="C1" cm="1"><f>_xlfn.SINGLE(-A2:A4)</f><v>0</v></c>
        <c r="D1"><f>SUM((_xlfn.ANCHORARRAY(A2), B2))</f><v>0</v></c>
        <c r="E1" cm="1"><f>_xlfn.SINGLE(A2:A4 * 2)</f><v>0</v></c>
        <c r="F1"><f>A2*2</f><v>0</v></c>
        <c r="G1"><f>"_xlfn.SINGLE(A2)" &amp; '_xlfn.Simple'!A2</f><v>0</v></c>
        <c r="H1"><f>T[[#This Row],[A]] + 1</f><v>0</v></c>
        <c r="I1" cm="1"><f>F5:_xlfn.ANCHORARRAY(INDEX(F5:F14, 3))</f><v>0</v></c>
        <c r="J1" cm="1"><f>_xlfn.GROUPBY(A2:A4, B2:B4, _xleta.SUM)</f><v>0</v></c>
        <c r="K1"><f>_xludf.MYFN(A2) + 1</f><v>0</v></c>
        <c r="L1" cm="1"><f>_xlfn._TRO_ALL(A1:E10) + 0</f><v>0</v></c>
    </row></sheetData>"#;
    let (wb, _) = crate::read_xlsx(&super::minimal(body, &[], "", "")).unwrap();
    let sheet = wb.sheet(0).unwrap();
    for (cell, display) in [
        ("A1", Some("A2 * 2")),
        ("B1", Some("SORT(A2:A4 + B2:B4)")),
        ("C1", Some("@-A2:A4")),
        ("D1", Some("SUM((A2#, B2))")),
        ("E1", Some("@(A2:A4 * 2)")),
        ("F1", None),
        ("G1", Some(r#""_xlfn.SINGLE(A2)" & '_xlfn.Simple'!A2"#)),
        ("I1", Some("F5:INDEX(F5:F14, 3)#")),
        // A file-only spelling the formula bar shows otherwise keeps canonical text: a
        // structured reference's `[#This Row]`, an eta function, a user-defined function's
        // prefix and a trim reference.
        ("H1", None),
        ("J1", None),
        ("K1", None),
        ("L1", None),
    ] {
        let f = sheet.cell(CellRef::parse(cell).unwrap()).unwrap().formula.as_deref().unwrap();
        assert_eq!(f.display_text(), display, "{cell}");
    }
    assert_eq!(sheet.cell(CellRef::new(0, 0)).unwrap().formula.as_deref().unwrap().text(), "A2*2");
}

#[test]
fn imported_formulatext_distinguishes_file_tokens_from_user_spellings() -> Result<(), Box<dyn std::error::Error>> {
    let body = r#"<sheetData><row r="1">
        <c r="A1" cm="1"><f>_xlBudget + 1</f><v>0</v></c>
        <c r="B1" cm="1"><f>_xlLambda(A2) + 1</f><v>0</v></c>
        <c r="C1" cm="1"><f>_xlfn.SINGLE(+A2:A4)</f><v>0</v></c>
        <c r="D1" cm="1"><f>_xlfn.SINGLE(( - A2))</f><v>0</v></c>
        <c r="E1" cm="1"><f>[#This Row] + 1</f><v>0</v></c>
        <c r="F1" cm="1"><f>T['#This Row] + 1</f><v>0</v></c>
        <c r="G1" cm="1"><f>_xlfn.SINGLE(A2)+</f><v>0</v></c>
        <c r="H1" cm="1"><f>T[@['#This Row]] + 1</f><v>0</v></c>
        <c r="I1" cm="1"><f>_xlfn.LET(_xlpm._TRO_CUSTOM, _xlfn.LAMBDA(_xlpm.x, _xlpm.x), _xlpm._TRO_CUSTOM(A2))</f><v>0</v></c>
        <c r="J1" cm="1"><f>T[Prior '#This Row] + 1</f><v>0</v></c>
        <c r="K1" cm="1"><f>_XLFN._tro_all(A1:E10) + 0</f><v>0</v></c>
        <c r="L1" cm="1"><f>_XLUDF.myfn(A2) + 1</f><v>0</v></c>
        <c r="M1" cm="1"><f>_xlfn.GROUPBY(A2:A4, B2:B4, _XLETA.sum)</f><v>0</v></c>
        <c r="N1" cm="1"><f>T[[ #THIS ROW ],[A]] + 1</f><v>0</v></c>
        <c r="O1" cm="1"><f>_xlBudget + _xlfn._TRO_ALL(A1:E10)</f><v>0</v></c>
        <c r="P1" cm="1"><f>_xlBudget + T[[#This Row],[Prior '#This Row]]</f><v>0</v></c>
        <c r="Q1" cm="1"><f>_xlBudget + T[@['#This Row]] + _xlfn.SINGLE(A2)</f><v>0</v></c>
    </row></sheetData>"#;
    let names = r#"<definedNames><definedName name="_xlBudget">3</definedName><definedName name="_XLLAMBDA">_xlfn.LAMBDA(_xlpm.x,_xlpm.x)</definedName></definedNames>"#;
    let (wb, _) = crate::read_xlsx(&super::minimal(body, &[], "", names))?;
    let sheet = wb.sheet(0).ok_or("missing test sheet")?;
    let mut mismatches = Vec::new();
    for (cell, expected) in [
        ("A1", "_xlBudget + 1"),
        ("B1", "_xlLambda(A2) + 1"),
        ("C1", "@+A2:A4"),
        ("D1", "@( - A2)"),
        ("E1", "[@]+1"),
        ("F1", "T['#This Row] + 1"),
        ("G1", "_xlfn.SINGLE(A2)+"),
        ("H1", "T[@['#This Row]] + 1"),
        ("I1", "LET(_TRO_CUSTOM, LAMBDA(x, x), _TRO_CUSTOM(A2))"),
        ("J1", "T[Prior '#This Row] + 1"),
        // Mixed-case compatibility tokens, alone and beside user spellings, keep canonical text.
        ("K1", "A1.:.E10+0"),
        ("L1", "_xludf.MYFN(A2)+1"),
        ("M1", "GROUPBY(A2:A4,B2:B4,SUM)"),
        ("N1", "T[@A]+1"),
        ("O1", "_xlBudget+A1.:.E10"),
        ("P1", "_xlBudget+T[@[Prior '#This Row]]"),
        ("Q1", "_xlBudget + T[@['#This Row]] + @A2"),
    ] {
        let at = CellRef::parse(cell).ok_or("invalid test address")?;
        let f = sheet.cell(at).and_then(|c| c.formula.as_deref()).ok_or("missing imported formula")?;
        let actual = f.bar_body().into_owned();
        if actual != expected {
            mismatches.push((cell, actual, expected));
        }
        assert_eq!(f.expr().is_none(), cell == "G1", "{cell}");
    }
    assert!(mismatches.is_empty(), "(cell, actual, expected): {mismatches:?}");
    Ok(())
}

#[test]
fn trim_file_tokens_and_defined_name_calls_stay_distinct_on_write() -> Result<(), Box<dyn std::error::Error>> {
    let body = r#"<sheetData>
        <row r="1"><c r="G1" cm="1"><f>_xlfn._TRO_ALL(A1:E10)</f><v>0</v></c></row>
        <row r="2"><c r="G2" cm="1"><f>_XlFn._tro_all(A1:E10)</f><v>0</v></c></row>
        <row r="3"><c r="G3" cm="1"><f>_Tro_All( 41 )</f><v>42</v></c></row>
        <row r="4"><c r="G4" cm="1"><f>_xlfn._xlws._Tro_All( 41 )</f><v>42</v></c></row>
    </sheetData>"#;
    let names = r#"<definedNames><definedName name="_TRO_ALL">_xlfn.LAMBDA(_xlpm.x,_xlpm.x+1)</definedName></definedNames>"#;
    let (wb, _) = crate::read_xlsx(&super::minimal(body, &[], "", names))?;
    fn formula(book: &gridcraft_model::Workbook, row: u32) -> Result<&gridcraft_model::Formula, &'static str> {
        book.sheet(0).and_then(|s| s.cell(CellRef::new(row, 6))).and_then(|c| c.formula.as_deref()).ok_or("missing imported formula")
    }
    let (saved, _) = crate::read_xlsx(&crate::write_xlsx(&wb)?)?;
    for row in [0, 1] {
        let trim = formula(&wb, row)?;
        assert_eq!(trim.text(), "A1.:.E10");
        assert_eq!(trim.display_text(), None);
        assert_eq!(formula(&saved, row)?.text(), "TRIMRANGE(A1:E10,3,3)");
    }
    for row in [2, 3] {
        let user_call = formula(&wb, row)?;
        assert_eq!(user_call.bar_body(), "_Tro_All( 41 )");
        assert_eq!(formula(&saved, row)?.text(), "_TRO_ALL(41)");
    }
    Ok(())
}

#[test]
fn imported_base_column_width_is_distinct_from_geometry() {
    use gridcraft_model::{Font, Geometry};

    for (profile, base_px, explicit_px) in [
        ((|_: &Font| Geometry::Legacy) as fn(&Font) -> Geometry, 80.0, 84.0),
        (|_: &Font| Geometry::Mac { digit_pt: 6 }, (65.0_f64 * (4.0 / 3.0)) as f32, 96.0),
    ] {
        for (attrs, expected, width_px) in [("", Some(10), base_px), (r#" defaultColWidth="12""#, None, explicit_px)] {
            let body = format!(r#"<sheetFormatPr baseColWidth="10"{attrs}/><sheetData/>"#);
            let bytes = super::minimal(&body, &[], "", "");
            let (wb, _) = crate::read::read_xlsx(&bytes, crate::ReadOptions::default(), profile).unwrap();
            let sheet = wb.sheet(0).unwrap();
            assert_eq!(sheet.default_col_width, width_px);
            assert_eq!(sheet.xlsx_base_col_width, expected);
        }
    }
}
