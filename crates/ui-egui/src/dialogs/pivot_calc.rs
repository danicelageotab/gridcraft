//! Insert Calculated Field dialog: create, edit, and delete PivotTable calculated fields
//! with an interactive field list that inserts quoted or bare field references into the formula.

use egui::text::{CCursor, CCursorRange};
use egui::{Id, Stroke};
use serde_json::{Value as Json, json};

use super::show::{ok_cancel_enabled, take_first_focus};
use super::{Dialog, SheetApp};
use crate::theme::Tokens;

#[derive(Clone, Default)]
struct FormulaCaret {
    /// Last observed char range `(start, end)` inside the Formula box.
    selection: Option<(usize, usize)>,
    /// Move focus back to the Formula box at this char offset on the next frame.
    refocus_at: Option<usize>,
}

/// Opens the Insert Calculated Field dialog with cached field metadata for the target PivotTable.
pub(super) fn open(app: &mut SheetApp, params: &Json) -> Dialog {
    let p = |k: &str| params.get(k).cloned().unwrap_or(Json::Null);
    let formula = match params.get("formula") {
        Some(Json::String(s)) => json!(s),
        _ => json!("= 0"),
    };
    let mut d =
        Dialog::custom("pivotCalculatedField", "Insert Calculated Field", json!({"pivot": p("pivot"), "name": p("name"), "formula": formula}));
    d.command = Some("pivot.calculatedField");
    d.focus_first_field = true;
    refresh_cache(app, &mut d);
    d
}

fn pivot_query_params(d: &Dialog) -> Json {
    match d.values.get("pivot") {
        Some(v) if !v.is_null() && v.as_str() != Some("") => json!({"pivot": v}),
        _ => json!({}),
    }
}

fn refresh_cache(app: &mut SheetApp, d: &mut Dialog) {
    let Some((uid, rev)) = app.session.active().map(|doc| (doc.uid, doc.revision)) else {
        d.result = Some(json!({"fields": [], "calculatedFields": [], "cleanAfterDelete": false}));
        return;
    };
    let already_fresh = d.result.as_ref().is_some_and(|r| r["uid"].as_u64() == Some(uid) && r["rev"].as_u64() == Some(rev));
    if already_fresh {
        return;
    }
    let clean = d.result.as_ref().and_then(|r| r["cleanAfterDelete"].as_bool()).unwrap_or(false);
    let (fields, calc_fields) = match app.session.run("pivot.fields", pivot_query_params(d)) {
        Ok(info) => {
            let fields: Vec<Json> = info["fields"].as_array().into_iter().flatten().filter_map(|f| f["name"].as_str().map(|n| json!(n))).collect();
            let calc_fields = info["calculatedFields"].as_array().cloned().unwrap_or_default();
            (fields, calc_fields)
        }
        Err(_) => (vec![], vec![]),
    };
    d.result = Some(json!({
        "uid": uid,
        "rev": rev,
        "fields": fields,
        "calculatedFields": calc_fields,
        "cleanAfterDelete": clean,
    }));
}

fn cached_lists(d: &Dialog) -> (Vec<String>, Vec<(String, String)>) {
    let Some(res) = d.result.as_ref() else {
        return (vec![], vec![]);
    };
    let fields = res["fields"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_owned).collect();
    let calc = res["calculatedFields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["name"].as_str()?.to_owned(), c["formula"].as_str()?.to_owned())))
        .collect();
    (fields, calc)
}

fn set_clean_after_delete(d: &mut Dialog, clean: bool) {
    if let Some(obj) = d.result.as_mut().and_then(Json::as_object_mut) {
        obj.insert("cleanAfterDelete".into(), json!(clean));
    }
}

fn next_default_name(fields: &[String], calc_fields: &[(String, String)]) -> String {
    (1..)
        .map(|k| format!("Field{k}"))
        .find(|n| !calc_fields.iter().any(|(c, _)| c.eq_ignore_ascii_case(n)) && !fields.iter().any(|f| f.eq_ignore_ascii_case(n)))
        .unwrap_or_else(|| "Field1".into())
}

fn normalize_formula(formula: &str) -> String {
    let f = formula.trim();
    if f.starts_with('=') { f.to_string() } else { format!("={f}") }
}

/// Formats a field name for use inside a calculated-field formula: bare for simple unambiguous
/// identifiers, single-quoted (with `'` doubled) for spaces, punctuation, cell/R1C1 references,
/// booleans, or Excel built-in function names.
pub(crate) fn format_field_ref(name: &str) -> String {
    let simple = !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !name.eq_ignore_ascii_case("true")
        && !name.eq_ignore_ascii_case("false")
        && gridcraft_engine::core::CellRef::parse(name).is_none()
        && !gridcraft_engine::core::is_r1c1_name(name)
        && !gridcraft_engine::functions::is_known_function(name);
    if simple { name.to_string() } else { format!("'{}'", name.replace('\'', "''")) }
}

/// Inserts a field reference at `selection` (char indices), replacing the default `= 0` placeholder.
pub(crate) fn insert_field_token(formula: &str, field_name: &str, selection: Option<(usize, usize)>) -> (String, usize) {
    let token = format_field_ref(field_name);
    let trimmed = formula.trim();
    if trimmed.is_empty() || trimmed == "= 0" || trimmed == "=0" || trimmed == "=" {
        let out = format!("={token}");
        let caret = out.chars().count();
        return (out, caret);
    }
    let chars: Vec<char> = formula.chars().collect();
    let len = chars.len();
    let (start, end) = match selection {
        Some((a, b)) => (a.min(b).min(len), a.max(b).min(len)),
        None => (len, len),
    };
    let mut out = String::with_capacity(formula.len() + token.len());
    for &c in &chars[..start] {
        out.push(c);
    }
    out.push_str(&token);
    let caret = start + token.chars().count();
    for &c in &chars[end..] {
        out.push(c);
    }
    (out, caret)
}

fn run_save(app: &mut SheetApp, d: &mut Dialog, name: &str, formula: &str) {
    let mut params = pivot_query_params(d);
    params["name"] = json!(name);
    params["formula"] = json!(formula);
    match app.run("pivot.calculatedField", params) {
        Ok(_) => {
            set_clean_after_delete(d, false);
            refresh_cache(app, d);
        }
        Err(e) => app.message = Some((d.title.clone(), crate::clean_error(&e))),
    }
}

fn run_delete(app: &mut SheetApp, d: &mut Dialog, existing_name: &str) {
    let mut params = pivot_query_params(d);
    params["name"] = json!(existing_name);
    params["delete"] = json!(true);
    match app.run("pivot.calculatedField", params) {
        Ok(_) => {
            refresh_cache(app, d);
            let (fields, calc) = cached_lists(d);
            let next = next_default_name(&fields, &calc);
            d.values.insert("name".into(), json!(next));
            d.values.insert("formula".into(), json!("= 0"));
            set_clean_after_delete(d, true);
        }
        Err(e) => app.message = Some((d.title.clone(), crate::clean_error(&e))),
    }
}

fn name_row(
    ui: &mut egui::Ui,
    d: &mut Dialog,
    fields: &[String],
    calc_fields: &[(String, String)],
    existing: Option<&(String, String)>,
) -> (String, bool) {
    let lang = crate::i18n::current(ui.ctx());
    let mut name = d.values.get("name").and_then(Json::as_str).unwrap_or_default().to_string();
    let mut save_clicked = false;
    let label = ui.label(lang.tr("Name:"));
    ui.horizontal(|ui| {
        let edit = ui.add(egui::TextEdit::singleline(&mut name).desired_width(200.0)).labelled_by(label.id);
        take_first_focus(d, &edit);
        if edit.changed() {
            d.values.insert("name".into(), json!(name));
            set_clean_after_delete(d, false);
        }
        let selected_label = existing.map_or_else(|| lang.tr("New"), |(n, _)| n.as_str());
        egui::ComboBox::from_id_salt("pivot_calc_existing")
            .width(108.0)
            .selected_text(selected_label)
            .show_ui(ui, |ui| {
                if ui.selectable_label(existing.is_none(), lang.tr("(New field)")).clicked() {
                    let next = next_default_name(fields, calc_fields);
                    name = next.clone();
                    d.values.insert("name".into(), json!(next));
                    d.values.insert("formula".into(), json!("= 0"));
                    set_clean_after_delete(d, false);
                }
                if !calc_fields.is_empty() {
                    ui.separator();
                    for (cname, cformula) in calc_fields {
                        let current = existing.is_some_and(|(e, _)| e.eq_ignore_ascii_case(cname));
                        if ui.selectable_label(current, cname).clicked() {
                            name = cname.clone();
                            d.values.insert("name".into(), json!(cname));
                            d.values.insert("formula".into(), json!(cformula));
                            set_clean_after_delete(d, false);
                        }
                    }
                }
            })
            .response
            .accessible_name(lang.tr("Existing calculated fields"));
        let action = if existing.is_some() { lang.tr("Modify") } else { lang.tr("Add") };
        if ui.add_enabled(!name.trim().is_empty(), egui::Button::new(action)).clicked() {
            save_clicked = true;
        }
    });
    (name, save_clicked)
}

fn formula_row(ui: &mut egui::Ui, d: &mut Dialog, formula_id: Id, caret: &mut FormulaCaret, has_existing: bool) -> (String, bool) {
    let lang = crate::i18n::current(ui.ctx());
    let mut formula = d.values.get("formula").and_then(Json::as_str).unwrap_or_default().to_string();
    let mut delete_clicked = false;
    let label = ui.label(lang.tr("Formula:"));
    ui.horizontal(|ui| {
        let edit = ui.add(egui::TextEdit::singleline(&mut formula).id(formula_id).desired_width(316.0)).labelled_by(label.id);
        if edit.changed() {
            d.values.insert("formula".into(), json!(formula));
            set_clean_after_delete(d, false);
        }
        if let Some(pos) = caret.refocus_at.take() {
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), formula_id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(pos))));
            state.store(ui.ctx(), formula_id);
            edit.request_focus();
            caret.selection = Some((pos, pos));
        } else if edit.has_focus()
            && let Some(range) = egui::text_edit::TextEditState::load(ui.ctx(), formula_id).and_then(|s| s.cursor.char_range())
        {
            let a: usize = range.primary.index.into();
            let b: usize = range.secondary.index.into();
            caret.selection = Some((a.min(b), a.max(b)));
        }
        if ui.add_enabled(has_existing, egui::Button::new(lang.tr("Delete"))).clicked() {
            delete_clicked = true;
        }
    });
    (formula, delete_clicked)
}

fn fields_picker(ui: &mut egui::Ui, d: &mut Dialog, fields: &[String]) -> Option<String> {
    let lang = crate::i18n::current(ui.ctx());
    let t = Tokens::get(ui.ctx());
    if !fields.is_empty() {
        d.list_index = d.list_index.min(fields.len() - 1);
    } else {
        d.list_index = 0;
    }
    let mut insert = None;
    ui.label(lang.tr("Fields:"));
    egui::Frame::NONE.fill(t.input_bg).stroke(Stroke::new(1.0, t.separator)).corner_radius(4.0).inner_margin(4.0).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt("pivot_calc_fields").max_height(150.0).auto_shrink([false, false]).show(ui, |ui| {
            if fields.is_empty() {
                ui.label(egui::RichText::new(lang.tr("No fields available")).italics());
            } else {
                for (i, fname) in fields.iter().enumerate() {
                    let row = ui.selectable_label(i == d.list_index, fname);
                    if row.clicked() {
                        d.list_index = i;
                    }
                    if row.double_clicked() {
                        d.list_index = i;
                        insert = Some(fname.clone());
                    }
                }
            }
        });
    });
    ui.add_space(4.0);
    let selected = fields.get(d.list_index);
    if ui.add_enabled(selected.is_some(), egui::Button::new(lang.tr("Insert Field"))).clicked()
        && let Some(fname) = selected
    {
        insert = Some(fname.clone());
    }
    insert
}

/// Draws the Insert Calculated Field dialog body.
pub(super) fn show(app: &mut SheetApp, ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool, open: &mut bool) {
    refresh_cache(app, d);
    let (fields, calc_fields) = cached_lists(d);
    let current_name = d.values.get("name").and_then(Json::as_str).unwrap_or_default().trim().to_string();
    let existing = calc_fields.iter().find(|(n, _)| n.eq_ignore_ascii_case(&current_name)).cloned();

    let (name, save_clicked) = name_row(ui, d, &fields, &calc_fields, existing.as_ref());
    ui.add_space(4.0);

    let formula_id = ui.scope_id().with("pivot_calc_formula");
    let caret_id = formula_id.with("caret");
    let mut caret = ui.data(|data| data.get_temp::<FormulaCaret>(caret_id)).unwrap_or_default();
    let (formula, delete_clicked) = formula_row(ui, d, formula_id, &mut caret, existing.is_some());

    if save_clicked {
        run_save(app, d, &name, &formula);
    } else if delete_clicked && let Some((existing_name, _)) = &existing {
        run_delete(app, d, existing_name);
    }

    ui.add_space(6.0);
    if let Some(field_name) = fields_picker(ui, d, &fields) {
        let current_formula = d.values.get("formula").and_then(Json::as_str).unwrap_or_default();
        let (updated, new_caret) = insert_field_token(current_formula, &field_name, caret.selection);
        d.values.insert("formula".into(), json!(updated));
        set_clean_after_delete(d, false);
        caret.refocus_at = Some(new_caret);
    }
    ui.data_mut(|data| data.insert_temp(caret_id, caret));

    let clean_after_delete = d.result.as_ref().and_then(|r| r["cleanAfterDelete"].as_bool()).unwrap_or(false);
    let final_name = d.values.get("name").and_then(Json::as_str).unwrap_or_default();
    let final_formula = d.values.get("formula").and_then(Json::as_str).unwrap_or_default();
    let mut ok_clicked = false;
    ok_cancel_enabled(ui, &mut ok_clicked, open, !final_name.trim().is_empty() || clean_after_delete);
    if ok_clicked {
        let (_, latest_calc) = cached_lists(d);
        let already_saved = latest_calc
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(final_name.trim()))
            .is_some_and(|(_, saved)| normalize_formula(final_formula) == normalize_formula(saved));
        if clean_after_delete || already_saved {
            *open = false;
        } else {
            *confirm = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{format_field_ref, insert_field_token};

    #[test]
    fn format_field_ref_quotes_spaces_apostrophes_cell_refs_and_keywords() {
        assert_eq!(format_field_ref("Sales"), "Sales");
        assert_eq!(format_field_ref("Revenue"), "Revenue");
        assert_eq!(format_field_ref("Unit_Price"), "Unit_Price");
        assert_eq!(format_field_ref("Unit Price"), "'Unit Price'");
        assert_eq!(format_field_ref("O'Brien"), "'O''Brien'");
        assert_eq!(format_field_ref("TRUE"), "'TRUE'");
        assert_eq!(format_field_ref("FALSE"), "'FALSE'");
        assert_eq!(format_field_ref("2025Sales"), "'2025Sales'");
        assert_eq!(format_field_ref("Q1"), "'Q1'");
        assert_eq!(format_field_ref("A1"), "'A1'");
        assert_eq!(format_field_ref("XFD1048576"), "'XFD1048576'");
        assert_eq!(format_field_ref("R1C1"), "'R1C1'");
        assert_eq!(format_field_ref("R"), "'R'");
        assert_eq!(format_field_ref("C"), "'C'");
        assert_eq!(format_field_ref("RC"), "'RC'");
        assert_eq!(format_field_ref("SUM"), "'SUM'");
        assert_eq!(format_field_ref("sum"), "'sum'");
        assert_eq!(format_field_ref("Rate"), "'Rate'");
        assert_eq!(format_field_ref("IF"), "'IF'");
        assert_eq!(format_field_ref("AVERAGE"), "'AVERAGE'");
    }

    #[test]
    fn insert_field_token_replaces_default_placeholder_and_inserts_at_caret() {
        assert_eq!(insert_field_token("= 0", "Sales", None), ("=Sales".into(), 6));
        assert_eq!(insert_field_token("=0", "Unit Price", Some((0, 0))), ("='Unit Price'".into(), 13));
        assert_eq!(insert_field_token("=Sales / ", "Units", Some((9, 9))), ("=Sales / Units".into(), 14));
        assert_eq!(insert_field_token("=Sales*2", "Units", Some((1, 6))), ("=Units*2".into(), 6));
    }
}
