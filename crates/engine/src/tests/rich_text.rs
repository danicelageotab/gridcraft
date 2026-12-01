//! Rich text values: the runs travel with the value through copy and paste, fill, sort, moves and
//! undo, while formulas, sorting and find see the plain text; a taller run raises a row's AutoFit.

use std::sync::Arc;

use gridcraft_core::{CellRef, Value};
use gridcraft_model::{Cell, RichText, RunFont, TextRun};
use serde_json::json;

use super::{s, v};
use crate::Session;

fn at(a1: &str) -> CellRef {
    CellRef::parse(a1).unwrap()
}

/// Puts a rich text at `a1` on the active sheet: runs of `(text, size)`, a sized run bold.
fn seed_rich(s: &mut Session, a1: &str, runs: &[(&str, Option<f64>)]) -> RichText {
    let rich = RichText {
        runs: runs
            .iter()
            .map(|(text, size)| TextRun {
                text: (*text).into(),
                font: size.map(|sz| RunFont { size: Some(sz), bold: Some(true), ..Default::default() }),
            })
            .collect(),
    };
    let wb = Arc::make_mut(&mut s.doc_mut().unwrap().wb);
    let id = wb.rich_texts.intern(rich.clone());
    let sheet = wb.active_sheet();
    wb.sheet_mut(sheet).unwrap().set_cell(at(a1), Cell { value: Value::text(rich.text()), rich: id, ..Cell::default() });
    rich
}

fn runs(s: &Session, a1: &str) -> Option<RichText> {
    let wb = &s.doc().unwrap().wb;
    wb.cell_runs(wb.active()?.cell(at(a1))?).cloned()
}

#[test]
fn formulas_see_the_plain_text_of_a_rich_value() {
    let mut s = s();
    seed_rich(&mut s, "A1", &[("Big", Some(20.0)), (" small", None)]);
    s.execute("cell.set", json!({"cell": "B1", "input": "=LEN(A1)"})).unwrap();
    s.execute("cell.set", json!({"cell": "C1", "input": "=A1&\"!\""})).unwrap();
    s.execute("cell.set", json!({"cell": "D1", "input": "=EXACT(A1,\"Big small\")"})).unwrap();
    assert_eq!(v(&s, "B1"), Value::number(9.0));
    assert_eq!(v(&s, "C1"), Value::text("Big small!"));
    assert_eq!(v(&s, "D1"), Value::Bool(true));
    // A formula's text result has no runs of its own.
    assert!(runs(&s, "C1").is_none());
    // Find matches across the runs' boundary.
    let found = s.execute("edit.find", json!({"what": "g s"})).unwrap();
    assert!(found.to_string().contains("A1"), "{found}");
}

#[test]
fn copy_and_paste_keep_the_runs_and_undo_restores_them() {
    let mut s = s();
    let rich = seed_rich(&mut s, "A1", &[("Big", Some(20.0)), (" small", None)]);
    s.execute("edit.copy", json!({"range": "A1"})).unwrap();
    s.execute("edit.paste", json!({"at": "C1"})).unwrap();
    assert_eq!(v(&s, "C1"), Value::text("Big small"));
    assert_eq!(runs(&s, "C1").as_ref(), Some(&rich));
    // Values only leave the formatting, runs included, behind.
    s.execute("edit.pasteSpecial", json!({"what": "values", "at": "D1"})).unwrap();
    assert_eq!(v(&s, "D1"), Value::text("Big small"));
    assert!(runs(&s, "D1").is_none());
    // A plain paste of the same text over a rich cell leaves it plain.
    s.execute("cell.set", json!({"cell": "E1", "input": "Big small"})).unwrap();
    s.execute("edit.copy", json!({"range": "E1"})).unwrap();
    s.execute("edit.paste", json!({"at": "C1"})).unwrap();
    assert!(runs(&s, "C1").is_none());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(runs(&s, "C1").as_ref(), Some(&rich));
    s.execute("edit.redo", json!({})).unwrap();
    assert!(runs(&s, "C1").is_none());
    // A cut moves them.
    s.execute("edit.cut", json!({"range": "A1"})).unwrap();
    s.execute("edit.paste", json!({"at": "A5"})).unwrap();
    assert_eq!(runs(&s, "A5").as_ref(), Some(&rich));
    assert!(runs(&s, "A1").is_none());
}

#[test]
fn a_paste_into_another_workbook_brings_the_runs() {
    let mut s = s();
    let rich = seed_rich(&mut s, "A1", &[("Big", Some(20.0)), (" small", None)]);
    s.execute("edit.copy", json!({"range": "A1"})).unwrap();
    s.new_workbook();
    seed_rich(&mut s, "B1", &[("other", Some(9.0))]);
    s.execute("edit.paste", json!({"at": "A1"})).unwrap();
    assert_eq!(runs(&s, "A1").as_ref(), Some(&rich));
    assert_eq!(s.doc().unwrap().wb.rich_texts.len(), 2);
}

#[test]
fn fill_and_sort_carry_the_runs_with_the_value() {
    let mut s = s();
    let rich = seed_rich(&mut s, "A1", &[("b", Some(20.0)), ("x", None)]);
    s.execute("cell.set", json!({"cell": "A2", "input": "ax"})).unwrap();
    s.execute("data.sort", json!({"range": "A1:A2", "header": false, "keys": [{"column": "A"}]})).unwrap();
    // The plain text sorts: "ax" before "bx".
    assert_eq!(v(&s, "A1"), Value::text("ax"));
    assert!(runs(&s, "A1").is_none());
    assert_eq!(runs(&s, "A2").as_ref(), Some(&rich));
    s.execute("edit.autoFill", json!({"source": "A2", "target": "A2:A4", "mode": "copy"})).unwrap();
    assert_eq!(runs(&s, "A4").as_ref(), Some(&rich));
    // Fill Without Formatting leaves the runs' fonts behind.
    s.execute("edit.autoFill", json!({"source": "A2", "target": "A2:A6", "mode": "values"})).unwrap();
    assert_eq!(v(&s, "A6"), Value::text("bx"));
    assert!(runs(&s, "A6").is_none());
}

#[test]
fn a_taller_run_raises_the_row_autofit() {
    let mut s = s();
    seed_rich(&mut s, "A1", &[("Big", Some(28.0)), (" small", None)]);
    s.execute("cell.set", json!({"cell": "A2", "input": "Big small"})).unwrap();
    s.execute("home.autofitRowHeight", json!({"rows": "1:2"})).unwrap();
    let sh = s.doc().unwrap().wb.active().unwrap();
    let (rich, plain) = (sh.row_height(0), sh.row_height(1));
    assert!(rich > plain * 1.5, "the 28 pt run fits row 1 ({rich}) taller than the plain row 2 ({plain})");
}
