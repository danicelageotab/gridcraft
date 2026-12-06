//! PivotTable dialogs: Create PivotTable, Recommended PivotTables, Value Field Settings, and Group.

use gridcraft_engine::core::RangeRef;
use gridcraft_engine::model::{PivotDateGroup, PivotFunc, PivotShowAs, PivotTable};
use serde_json::{Value as Json, json};

use super::ref_edit::{RefLabel, ref_edit};
use super::show::{ok_cancel, ok_cancel_enabled};
use super::{Dialog, SheetApp, vec2};
use crate::i18n;

/// Engine command key, UI label, and default auto-caption prefix for a [`PivotFunc`].
/// Exhaustive match ensures any engine variant added to `PivotFunc` is handled here.
pub(crate) fn value_func_info(f: PivotFunc) -> (&'static str, &'static str, &'static str) {
    match f {
        PivotFunc::Sum => ("sum", "Sum", "Sum"),
        PivotFunc::Count => ("count", "Count", "Count"),
        PivotFunc::Average => ("average", "Average", "Average"),
        PivotFunc::Max => ("max", "Max", "Max"),
        PivotFunc::Min => ("min", "Min", "Min"),
        PivotFunc::Product => ("product", "Product", "Product"),
        PivotFunc::CountNumbers => ("countNumbers", "Count Numbers", "Count"),
        PivotFunc::StdDev => ("stdDev", "StdDev", "StdDev"),
        PivotFunc::StdDevP => ("stdDevP", "StdDevp", "StdDevp"),
        PivotFunc::Var => ("var", "Var", "Var"),
        PivotFunc::VarP => ("varP", "Varp", "Varp"),
        PivotFunc::DistinctCount => ("distinctCount", "Distinct Count", "Distinct Count"),
    }
}

/// Engine command key and UI label for a [`PivotShowAs`] calculation.
/// Exhaustive match ensures any engine variant added to `PivotShowAs` is handled here.
pub(crate) fn show_as_info(s: PivotShowAs) -> (&'static str, &'static str) {
    match s {
        PivotShowAs::Normal => ("normal", "No Calculation"),
        PivotShowAs::PercentOfGrandTotal => ("percentOfGrandTotal", "% of Grand Total"),
        PivotShowAs::PercentOfColumnTotal => ("percentOfColumnTotal", "% of Column Total"),
        PivotShowAs::PercentOfRowTotal => ("percentOfRowTotal", "% of Row Total"),
        PivotShowAs::PercentOfParentRowTotal => ("percentOfParentRowTotal", "% of Parent Row Total"),
        PivotShowAs::PercentOfParentColumnTotal => ("percentOfParentColumnTotal", "% of Parent Column Total"),
        PivotShowAs::PercentOfParentTotal => ("percentOfParentTotal", "% of Parent Total"),
        PivotShowAs::DifferenceFrom => ("differenceFrom", "Difference From"),
        PivotShowAs::PercentDifferenceFrom => ("percentDifferenceFrom", "% Difference From"),
        PivotShowAs::PercentOf => ("percentOf", "% Of"),
        PivotShowAs::RunningTotal => ("runningTotal", "Running Total"),
        PivotShowAs::PercentRunningTotal => ("percentRunningTotal", "% Running Total In"),
        PivotShowAs::RankSmallestToLargest => ("rankSmallestToLargest", "Rank Smallest to Largest"),
        PivotShowAs::Rank => ("rank", "Rank Largest to Smallest"),
        PivotShowAs::Index => ("index", "Index"),
    }
}

/// Engine command key and UI label for a [`PivotDateGroup`] option.
/// Exhaustive match ensures any engine variant added to `PivotDateGroup` is handled here.
pub(crate) fn date_group_info(g: PivotDateGroup) -> (&'static str, &'static str) {
    match g {
        PivotDateGroup::Days => ("days", "Days"),
        PivotDateGroup::Months => ("months", "Months"),
        PivotDateGroup::Quarters => ("quarters", "Quarters"),
        PivotDateGroup::Years => ("years", "Years"),
        PivotDateGroup::None => ("none", "Ungroup"),
    }
}

const NUMBER_FORMAT_PRESETS: [(&str, &str); 9] = [
    ("", "Automatic (Default)"),
    ("General", "General"),
    ("0", "Number (0)"),
    ("#,##0", "Number (#,##0)"),
    ("#,##0.00", "Number (#,##0.00)"),
    ("$#,##0.00", "Currency ($#,##0.00)"),
    ("0%", "Percentage (0%)"),
    ("0.00%", "Percentage (0.00%)"),
    ("m/d/yyyy", "Date (m/d/yyyy)"),
];

fn func_key(f: PivotFunc) -> &'static str {
    value_func_info(f).0
}

fn func_caption_for_key(key: &str) -> &'static str {
    PivotFunc::ALL.iter().map(|f| value_func_info(*f)).find(|(k, _, _)| *k == key).map_or("Sum", |(_, _, cap)| cap)
}

fn show_as_key(s: PivotShowAs) -> &'static str {
    show_as_info(s).0
}

fn group_key(g: PivotDateGroup) -> &'static str {
    date_group_info(g).0
}
fn is_auto_caption(current: &str, func_k: &str, source_col: &str) -> bool {
    let base = format!("{} of {source_col}", func_caption_for_key(func_k));
    let matches_base = |b: &str| {
        current.eq_ignore_ascii_case(b) || current.strip_prefix(b).is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
    };
    matches_base(&base) || (func_k == "countNumbers" && matches_base(&format!("Count Numbers of {source_col}")))
}

fn resolve_pivot<'a>(app: &'a SheetApp, params: &Json) -> Option<&'a PivotTable> {
    let doc = app.session.active()?;
    let sh = doc.wb.active()?;
    if let Some(id) = params.get("pivot").and_then(Json::as_u64)
        && let Some(pt) = sh.pivots.iter().find(|p| u64::from(p.id) == id)
    {
        return Some(pt);
    }
    if let Some(name) = params.get("pivot").and_then(Json::as_str)
        && let Some(pt) = sh.pivots.iter().find(|p| p.name.eq_ignore_ascii_case(name))
    {
        return Some(pt);
    }
    crate::ribbon::selected_pivot(app).or_else(|| sh.pivots.last())
}

pub(super) fn open(app: &mut SheetApp, name: &str, params: &Json) -> Option<Dialog> {
    match name {
        "pivotOptions" => Dialog::pivot_form(app, false),
        "pivotChangeSource" => Dialog::pivot_form(app, true),
        "createPivotTable" => open_create_pivot(app, params),
        "recommendedPivotTables" => open_recommended_pivots(app, params),
        "pivotValueSettings" => open_value_settings(app, params),
        "pivotGroup" => open_group(app, params),
        _ => None,
    }
}

// ------------------------------------------------------------------ Create PivotTable

pub(super) fn open_create_pivot(app: &SheetApp, params: &Json) -> Option<Dialog> {
    let source = params
        .get("source")
        .and_then(Json::as_str)
        .map(str::to_string)
        .or_else(|| gridcraft_engine::cmd::pivot::default_source(&app.session).ok())
        .or_else(|| {
            let d = app.session.active()?;
            let sh = d.wb.active()?;
            let sel = d.selection.current();
            (!sel.is_single()).then(|| gridcraft_engine::pivot::range_text(&sh.name, sel))
        })
        .unwrap_or_default();
    let dest = params.get("destination").and_then(Json::as_str).unwrap_or("new");
    let (dest_mode, location) =
        if dest.is_empty() || dest.eq_ignore_ascii_case("new") { ("new", String::new()) } else { ("existing", dest.to_string()) };
    let mut d = Dialog::custom("createPivotTable", "Create PivotTable", json!({"source": source, "destMode": dest_mode, "location": location}));
    d.command = Some("insert.pivotTable");
    Some(d)
}

pub(crate) fn validate_dialog(d: &Dialog) -> Result<(), String> {
    if d.name == "createPivotTable" {
        return validate_create_pivot(d);
    }
    Ok(())
}

pub(crate) fn is_deferred_pivot_dialog(d: &Dialog) -> bool {
    matches!(d.name.as_str(), "pivotValueSettings" | "pivotGroup") && d.values.get("deferred").and_then(Json::as_bool) == Some(true)
}

fn validate_create_pivot(d: &Dialog) -> Result<(), String> {
    let dest_mode = d.values.get("destMode").and_then(Json::as_str).unwrap_or("new");
    if dest_mode == "existing" {
        let loc = d.values.get("location").and_then(Json::as_str).unwrap_or("").trim();
        if loc.is_empty() {
            return Err("Enter a destination cell reference (e.g. Sheet1!$G$2).".into());
        }
        let cell_part = loc.rsplit_once('!').map_or(loc, |(_, b)| b);
        if RangeRef::parse(cell_part).is_none() {
            return Err("Enter a valid cell reference (e.g. Sheet1!$G$2).".into());
        }
    }
    Ok(())
}

pub(super) fn build_create_pivot_params(d: &Dialog) -> Json {
    let source = d.values.get("source").and_then(Json::as_str).unwrap_or("").trim();
    let dest_mode = d.values.get("destMode").and_then(Json::as_str).unwrap_or("new");
    let destination = if dest_mode == "existing" { d.values.get("location").and_then(Json::as_str).unwrap_or("").trim() } else { "new" };
    json!({"source": source, "destination": destination})
}

pub(super) fn create_pivot(app: &mut SheetApp, ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool, open: &mut bool) {
    let lang = i18n::current(ui.ctx());
    ui.label(egui::RichText::new(lang.tr("Choose the data that you want to analyze")).strong());
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let lbl = ui.label(lang.tr("Table/Range:"));
        ref_edit(app, ui, d, "source", RefLabel::By(lbl.id), 250.0);
    });
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(4.0);
    ui.label(egui::RichText::new(lang.tr("Choose where you want the PivotTable to be placed")).strong());
    ui.add_space(4.0);
    let mut mode = d.values.get("destMode").and_then(Json::as_str).unwrap_or("new").to_string();
    if ui.radio(mode == "new", lang.tr("New Worksheet")).clicked() {
        mode = "new".into();
        d.values.insert("destMode".into(), json!("new"));
    }
    if ui.radio(mode == "existing", lang.tr("Existing Worksheet")).clicked() {
        mode = "existing".into();
        d.values.insert("destMode".into(), json!("existing"));
    }
    ui.add_enabled_ui(mode == "existing", |ui| {
        ui.indent("pivot_dest_loc", |ui| {
            ui.horizontal(|ui| {
                let lbl = ui.label(lang.tr("Location:"));
                ref_edit(app, ui, d, "location", RefLabel::By(lbl.id), 230.0);
            });
        });
    });
    let validation_err = validate_create_pivot(d).err();
    if let Some(msg) = &validation_err {
        ui.label(egui::RichText::new(lang.tr(msg)).small().color(ui.visuals().error_fg_color));
    }
    ok_cancel_enabled(ui, confirm, open, validation_err.is_none());
}

// ------------------------------------------------------------------ Recommended PivotTables

pub(super) fn open_recommended_pivots(app: &mut SheetApp, params: &Json) -> Option<Dialog> {
    let (source, suggestions, error) = match app.session.run("insert.recommendedPivotTables", params.clone()) {
        Ok(res) => (
            res.get("source").and_then(Json::as_str).unwrap_or("").to_string(),
            res.get("suggestions").cloned().unwrap_or_else(|| json!([])),
            String::new(),
        ),
        Err(e) => (String::new(), json!([]), crate::clean_error(&e)),
    };
    let mut d = Dialog::custom("recommendedPivotTables", "Recommended PivotTables", json!({"source": source, "apply": 0, "error": error}));
    d.result = Some(suggestions);
    d.list_index = 0;
    d.command = Some("insert.recommendedPivotTables");
    Some(d)
}

pub(super) fn build_recommended_pivots_params(d: &Dialog) -> Json {
    json!({
        "source": d.values.get("source").cloned().unwrap_or(Json::Null),
        "apply": d.values.get("apply").and_then(Json::as_u64).unwrap_or(d.list_index as u64),
    })
}

fn describe_field_entry(v: &Json) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    let field = v.get("field").and_then(Json::as_str).unwrap_or("");
    if let Some(func) = v.get("func").and_then(Json::as_str) {
        return format!("{} of {field}", func_caption_for_key(func));
    }
    if let Some(group) = v.get("group").and_then(Json::as_str) {
        return format!("{field} ({group})");
    }
    field.to_string()
}

pub(super) fn recommended_pivots(app: &mut SheetApp, ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool, open: &mut bool) {
    let lang = i18n::current(ui.ctx());
    let suggestions = d.result.as_ref().and_then(Json::as_array).cloned().unwrap_or_default();
    let source = d.values.get("source").and_then(Json::as_str).unwrap_or("").to_string();
    let error = d.values.get("error").and_then(Json::as_str).unwrap_or("").to_string();
    if suggestions.is_empty() {
        let msg = if error.is_empty() { lang.tr("No recommended PivotTables could be generated for this range.").to_string() } else { error };
        ui.label(msg);
    } else {
        if d.list_index >= suggestions.len() {
            d.list_index = 0;
            d.values.insert("apply".into(), json!(0));
        }
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(220.0);
                egui::ScrollArea::vertical().id_salt("rec_pivots_list").max_height(220.0).show(ui, |ui| {
                    for (i, item) in suggestions.iter().enumerate() {
                        let title = item.get("title").and_then(Json::as_str).unwrap_or("PivotTable");
                        let resp = ui.selectable_label(i == d.list_index, title);
                        if resp.clicked() {
                            d.list_index = i;
                            d.values.insert("apply".into(), json!(i));
                        }
                        if resp.double_clicked() {
                            d.list_index = i;
                            d.values.insert("apply".into(), json!(i));
                            *confirm = true;
                        }
                    }
                });
            });
            ui.add_space(10.0);
            ui.vertical(|ui| {
                let item = &suggestions[d.list_index];
                let title = item.get("title").and_then(Json::as_str).unwrap_or("PivotTable");
                ui.strong(title);
                ui.add_space(4.0);
                ui.label(egui::RichText::new(format!("{}: {source}", lang.tr("Source"))).small());
                ui.add_space(6.0);
                for (label, key) in [("Rows", "rows"), ("Columns", "columns"), ("Values", "values")] {
                    let list: Vec<String> = item.get(key).and_then(Json::as_array).into_iter().flatten().map(describe_field_entry).collect();
                    if !list.is_empty() {
                        ui.label(format!("{}: {}", lang.tr(label), list.join(", ")));
                    }
                }
            });
        });
    }
    ui.add_space(8.0);
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button(lang.tr("Blank PivotTable…")).clicked() {
            *open = false;
            app.open_dialog("createPivotTable", json!({"source": source}));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(lang.tr("Cancel")).clicked() {
                *open = false;
            }
            if ui.add_enabled(!suggestions.is_empty(), egui::Button::new(lang.tr("OK"))).clicked() {
                *confirm = true;
            }
        });
    });
}

// ------------------------------------------------------------------ Value Field Settings

pub(super) fn open_value_settings(app: &mut SheetApp, params: &Json) -> Option<Dialog> {
    let Some(pt_id) = resolve_pivot(app, params).map(|pt| pt.id) else {
        app.message = Some(("Value Field Settings".into(), "Select a cell inside a PivotTable first.".into()));
        return None;
    };
    let defer = app.grid.pivot_defer.enabled && params.get("deferred").and_then(Json::as_bool).unwrap_or(true);
    let (idx, source_col, name, func, show_as, num_fmt, calculated) = if defer && let Some(info) = crate::pivot_pane::deferred_info(app, pt_id) {
        let values = info["values"].as_array().map_or(&[][..], Vec::as_slice);
        if values.is_empty() {
            app.message = Some(("Value Field Settings".into(), "Add a field to the Values area first.".into()));
            return None;
        }
        let idx = params
            .get("index")
            .and_then(Json::as_u64)
            .and_then(|i| usize::try_from(i).ok())
            .filter(|&i| i < values.len())
            .or_else(|| {
                params.get("field").and_then(Json::as_str).and_then(|name| {
                    values
                        .iter()
                        .position(|v| v["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))
                        .or_else(|| values.iter().position(|v| v["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(name))))
                })
            })
            .unwrap_or(0);
        let val = &values[idx];
        let source_col = val["field"].as_str().unwrap_or("").to_string();
        let name = val["name"].as_str().unwrap_or(&source_col).to_string();
        let func = val["func"].as_str().unwrap_or("sum").to_string();
        let show_as = val["showAs"].as_str().unwrap_or("normal").to_string();
        let num_fmt = val["numberFormat"].as_str().unwrap_or("").to_string();
        let calculated = info["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|f| f["calculated"].as_bool() == Some(true) && f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&source_col)));
        (idx, source_col, name, func, show_as, num_fmt, calculated)
    } else {
        let pt = resolve_pivot(app, params)?;
        if pt.values.is_empty() {
            app.message = Some(("Value Field Settings".into(), "Add a field to the Values area first.".into()));
            return None;
        }
        let idx = params
            .get("index")
            .and_then(Json::as_u64)
            .and_then(|i| usize::try_from(i).ok())
            .filter(|&i| i < pt.values.len())
            .or_else(|| {
                params.get("field").and_then(Json::as_str).and_then(|name| {
                    pt.values
                        .iter()
                        .position(|v| v.name.eq_ignore_ascii_case(name))
                        .or_else(|| pt.values.iter().position(|v| v.source_col.eq_ignore_ascii_case(name)))
                })
            })
            .unwrap_or(0);
        let val = &pt.values[idx];
        let calculated = pt.calculated_fields.iter().any(|c| c.name.eq_ignore_ascii_case(&val.source_col));
        let func = func_key(val.func).to_string();
        let show_as = show_as_key(val.show_as).to_string();
        let num_fmt = val.number_format.as_ref().map(|f| f.as_str()).unwrap_or("").to_string();
        (idx, val.source_col.clone(), val.name.clone(), func, show_as, num_fmt, calculated)
    };
    let mut d = Dialog::custom(
        "pivotValueSettings",
        "Value Field Settings",
        json!({
            "pivot": pt_id,
            "index": idx,
            "sourceField": source_col,
            "name": name,
            "originalName": name,
            "originalFunc": func,
            "func": func,
            "showAs": show_as,
            "numberFormat": num_fmt,
            "calculated": calculated,
        }),
    );
    if defer {
        d.values.insert("deferred".into(), json!(true));
    }
    d.tab = "Summarize Values By".into();
    d.command = Some("pivot.valueSettings");
    Some(d)
}

pub(super) fn build_value_settings_params(d: &Dialog) -> Json {
    let func = d.values.get("func").and_then(Json::as_str).unwrap_or("sum");
    let show_as = d.values.get("showAs").and_then(Json::as_str).unwrap_or("normal");
    let source = d.values.get("sourceField").and_then(Json::as_str).unwrap_or("");
    let orig_name = d.values.get("originalName").and_then(Json::as_str).unwrap_or("");
    let orig_func = d.values.get("originalFunc").and_then(Json::as_str).unwrap_or(func);
    let name = d.values.get("name").and_then(Json::as_str).unwrap_or("").trim();
    let num_fmt = d.values.get("numberFormat").and_then(Json::as_str).unwrap_or("").trim();
    let mut params = json!({
        "pivot": d.values.get("pivot").cloned().unwrap_or(Json::Null),
        "index": d.values.get("index").cloned().unwrap_or(json!(0)),
        "func": func,
        "showAs": show_as,
        "numberFormat": if num_fmt.is_empty() { Json::Null } else { json!(num_fmt) },
    });
    // Send `name` only when the user actually changed it to a custom caption; if the caption
    // stayed automatic while the function changed, omit `name` so the engine generates a unique
    // automatic caption.
    let kept_auto = func != orig_func && is_auto_caption(orig_name, orig_func, source) && is_auto_caption(name, func, source);
    if !name.is_empty() && name != orig_name && !kept_auto {
        params["name"] = json!(name);
    }
    params
}

pub(super) fn value_settings(ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool, open: &mut bool) {
    let lang = i18n::current(ui.ctx());
    let source = d.values.get("sourceField").and_then(Json::as_str).unwrap_or("").to_string();
    let calculated = d.values.get("calculated").and_then(Json::as_bool) == Some(true);

    ui.horizontal(|ui| {
        ui.label(lang.tr("Source Name:"));
        ui.strong(&source);
    });
    ui.horizontal(|ui| {
        ui.label(lang.tr("Custom Name:"));
        let mut name = d.values.get("name").and_then(Json::as_str).unwrap_or("").to_string();
        if ui.add_sized(vec2(240.0, 22.0), egui::TextEdit::singleline(&mut name)).changed() {
            d.values.insert("name".into(), json!(name));
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for tab in ["Summarize Values By", "Show Values As"] {
            if ui.selectable_label(d.tab == tab, lang.tr(tab)).clicked() {
                d.tab = tab.to_string();
            }
        }
    });
    ui.separator();

    if d.tab == "Show Values As" {
        ui.label(lang.tr("Show values as:"));
        let cur = d.values.get("showAs").and_then(Json::as_str).unwrap_or("normal").to_string();
        egui::ScrollArea::vertical().id_salt("pv_show_as_list").max_height(180.0).show(ui, |ui| {
            for mode in PivotShowAs::ALL {
                let (key, label) = show_as_info(*mode);
                if ui.selectable_label(cur == key, lang.tr(label)).clicked() {
                    d.values.insert("showAs".into(), json!(key));
                }
            }
        });
    } else {
        ui.label(lang.tr("Summarize value field by:"));
        let cur = d.values.get("func").and_then(Json::as_str).unwrap_or("sum").to_string();
        egui::ScrollArea::vertical().id_salt("pv_func_list").max_height(180.0).show(ui, |ui| {
            for f in PivotFunc::ALL {
                let (key, label, cap) = value_func_info(*f);
                if calculated && key == "distinctCount" {
                    continue;
                }
                if ui.selectable_label(cur == key, lang.tr(label)).clicked() {
                    let prev_name = d.values.get("name").and_then(Json::as_str).unwrap_or("").to_string();
                    if is_auto_caption(&prev_name, &cur, &source) {
                        d.values.insert("name".into(), json!(format!("{cap} of {source}")));
                    }
                    d.values.insert("func".into(), json!(key));
                }
            }
        });
    }

    ui.add_space(6.0);
    ui.separator();
    ui.label(lang.tr("Number Format:"));
    let mut fmt = d.values.get("numberFormat").and_then(Json::as_str).unwrap_or("").to_string();
    ui.horizontal(|ui| {
        let selected_label = NUMBER_FORMAT_PRESETS.iter().find(|(code, _)| *code == fmt.as_str()).map_or("Custom", |(_, lbl)| *lbl);
        egui::ComboBox::from_id_salt("pv_numfmt_preset").width(170.0).selected_text(lang.tr(selected_label)).show_ui(ui, |ui| {
            for (code, label) in NUMBER_FORMAT_PRESETS {
                if ui.selectable_label(fmt == code, lang.tr(label)).clicked() {
                    fmt = code.to_string();
                    d.values.insert("numberFormat".into(), json!(fmt));
                }
            }
        });
        if ui.add_sized(vec2(140.0, 22.0), egui::TextEdit::singleline(&mut fmt).hint_text(lang.tr("Automatic"))).changed() {
            d.values.insert("numberFormat".into(), json!(fmt));
        }
    });
    ok_cancel(ui, confirm, open);
}

// ------------------------------------------------------------------ Group Field

pub(super) fn open_group(app: &mut SheetApp, params: &Json) -> Option<Dialog> {
    let Some(pt_id) = resolve_pivot(app, params).map(|pt| pt.id) else {
        app.message = Some(("Grouping".into(), "Select a cell inside a PivotTable first.".into()));
        return None;
    };
    let defer = app.grid.pivot_defer.enabled && params.get("deferred").and_then(Json::as_bool).unwrap_or(true);
    let axis: Vec<(String, String)> = if defer && let Some(info) = crate::pivot_pane::deferred_info(app, pt_id) {
        ["rows", "columns"]
            .into_iter()
            .flat_map(|area| info[area].as_array().into_iter().flatten())
            .filter_map(|f| {
                let name = f["field"].as_str()?;
                let group = f["group"].as_str().unwrap_or("none");
                Some((name.to_string(), group.to_string()))
            })
            .collect()
    } else {
        let pt = resolve_pivot(app, params)?;
        pt.rows.iter().chain(&pt.columns).map(|f| (f.source_col.clone(), group_key(f.date_group).to_string())).collect()
    };
    if axis.is_empty() {
        app.message = Some(("Grouping".into(), "Add a field to Rows or Columns first.".into()));
        return None;
    }
    let requested = params.get("field").and_then(Json::as_str);
    let (field, cur_group) = requested.and_then(|name| axis.iter().find(|(f, _)| f.eq_ignore_ascii_case(name))).unwrap_or(&axis[0]);
    let default_by = if cur_group == "none" { "months" } else { cur_group.as_str() };
    let field_entries: Vec<Json> = axis.iter().map(|(f, g)| json!({"field": f, "by": g})).collect();
    let mut d = Dialog::custom("pivotGroup", "Grouping", json!({"pivot": pt_id, "field": field, "by": default_by}));
    if defer {
        d.values.insert("deferred".into(), json!(true));
    }
    d.result = Some(json!(field_entries));
    d.command = Some("pivot.group");
    Some(d)
}

pub(super) fn build_group_params(d: &Dialog) -> Json {
    json!({
        "pivot": d.values.get("pivot").cloned().unwrap_or(Json::Null),
        "field": d.values.get("field").cloned().unwrap_or(Json::Null),
        "by": d.values.get("by").cloned().unwrap_or(json!("months")),
    })
}

pub(super) fn group(ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool, open: &mut bool) {
    let lang = i18n::current(ui.ctx());
    let fields: Vec<(String, String)> = d
        .result
        .as_ref()
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let f = v.get("field").and_then(Json::as_str)?;
            let by = v.get("by").and_then(Json::as_str).unwrap_or("none");
            Some((f.to_string(), by.to_string()))
        })
        .collect();
    let cur_field = d.values.get("field").and_then(Json::as_str).unwrap_or("").to_string();
    ui.horizontal(|ui| {
        ui.label(lang.tr("Field:"));
        if fields.len() > 1 {
            egui::ComboBox::from_id_salt("pv_group_field").selected_text(&cur_field).show_ui(ui, |ui| {
                for (f, existing_by) in &fields {
                    if ui.selectable_label(cur_field == *f, f).clicked() {
                        d.values.insert("field".into(), json!(f));
                        let next_by = if existing_by == "none" { "months" } else { existing_by.as_str() };
                        d.values.insert("by".into(), json!(next_by));
                    }
                }
            });
        } else {
            ui.strong(&cur_field);
        }
    });
    ui.add_space(6.0);
    ui.label(lang.tr("By:"));
    let cur_by = d.values.get("by").and_then(Json::as_str).unwrap_or("months").to_string();
    for g in PivotDateGroup::ALL {
        let (key, label) = date_group_info(*g);
        if ui.radio(cur_by == key, lang.tr(label)).clicked() {
            d.values.insert("by".into(), json!(key));
        }
    }
    ok_cancel(ui, confirm, open);
}
