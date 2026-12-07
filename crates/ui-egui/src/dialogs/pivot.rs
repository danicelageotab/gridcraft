//! PivotTable dialogs: Create PivotTable, Recommended PivotTables, Value Field Settings, and Group.

use std::borrow::Cow;

use gridcraft_engine::core::RangeRef;
use gridcraft_engine::model::{PivotBaseField, PivotDateGroup, PivotField, PivotFunc, PivotManualGroup, PivotNumericGroup, PivotShowAs, PivotTable};
use gridcraft_engine::pivot::{Source, distinct_labels_for_field, read_pivot_source};
use serde_json::{Map, Value as Json, json};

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

/// The [`PivotShowAs`] for an engine command key (`normal` for an unknown key).
pub(crate) fn show_as_from_key(key: &str) -> PivotShowAs {
    PivotShowAs::ALL.iter().copied().find(|m| show_as_key(*m) == key).unwrap_or(PivotShowAs::Normal)
}

/// A date grouping key as the engine reads it (`years`/`year`, …, `none`/`ungroup`).
pub(crate) fn date_group_from_key(key: &str) -> Option<PivotDateGroup> {
    Some(match key.trim().to_ascii_lowercase().as_str() {
        "years" | "year" => PivotDateGroup::Years,
        "quarters" | "quarter" => PivotDateGroup::Quarters,
        "months" | "month" => PivotDateGroup::Months,
        "days" | "day" => PivotDateGroup::Days,
        "none" | "ungroup" => PivotDateGroup::None,
        _ => return None,
    })
}

/// The date levels of a `pivot.group` `by` (one key or an array of keys), coarsest first and
/// deduplicated as the engine applies them; `"none"` has no levels. `None`: not a date grouping.
pub(crate) fn date_levels(by: &Json) -> Option<Vec<PivotDateGroup>> {
    let mut levels = match by {
        Json::String(s) => match date_group_from_key(s)? {
            PivotDateGroup::None => Vec::new(),
            g => vec![g],
        },
        Json::Array(arr) if !arr.is_empty() => {
            let levels = arr.iter().map(|x| x.as_str().and_then(date_group_from_key)).collect::<Option<Vec<_>>>()?;
            if levels.contains(&PivotDateGroup::None) {
                return None;
            }
            levels
        }
        _ => return None,
    };
    levels.sort_by_key(|g| std::cmp::Reverse(g.coarseness()));
    levels.dedup();
    Some(levels)
}

/// The `by` of `pivot.group` for date `levels`: one key, an array of keys, or `"none"`.
fn date_by(levels: &[PivotDateGroup]) -> Json {
    match levels {
        [] => json!("none"),
        [g] => json!(group_key(*g)),
        _ => Json::Array(levels.iter().map(|g| json!(group_key(*g))).collect()),
    }
}

struct DialogAxisField<'a> {
    field: Cow<'a, PivotField>,
    // Unlike the resolved model group, the staged inputs can leave any number on Auto.
    numeric_preview: Option<&'a Json>,
}

/// A Rows/Columns entry of a `pivot.fields` answer (or its deferred preview) as a field: its
/// source column, caption, and grouping.
fn axis_field_from_entry(e: &Json) -> DialogAxisField<'_> {
    let numeric_preview = e.get("numericGroup").filter(|g| g.is_object());
    let numeric_group =
        numeric_preview.and_then(|g| Some(PivotNumericGroup { start: g["start"].as_f64()?, end: g["end"].as_f64()?, step: g["step"].as_f64()? }));
    let manual_groups = e["manualGroups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| {
            let items = g["items"].as_array()?.iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
            Some(PivotManualGroup { name: g["name"].as_str()?.to_string(), items })
        })
        .collect();
    let field = Cow::Owned(PivotField {
        source_col: e["field"].as_str().unwrap_or_default().to_string(),
        caption: e["caption"].as_str().map(str::to_string),
        date_group: e["group"].as_str().and_then(date_group_from_key).unwrap_or_default(),
        numeric_group,
        manual_groups,
        ..PivotField::default()
    });
    DialogAxisField { field, numeric_preview }
}

/// The Rows then Columns fields a dialog works on: the staged preview while layout updates are
/// deferred, else the PivotTable's own.
fn dialog_axis<'a>(app: &'a SheetApp, pt: &'a PivotTable, defer: bool) -> Vec<DialogAxisField<'a>> {
    match defer.then(|| crate::pivot_pane::deferred_info(app, pt.id)).flatten() {
        Some(info) => ["rows", "columns"].into_iter().flat_map(|a| info[a].as_array().into_iter().flatten()).map(axis_field_from_entry).collect(),
        None => pt.rows.iter().chain(&pt.columns).map(|field| DialogAxisField { field: Cow::Borrowed(field), numeric_preview: None }).collect(),
    }
}

fn pivot_source(app: &SheetApp, pt: &PivotTable) -> Option<Source> {
    let d = app.session.active()?;
    read_pivot_source(&d.wb, pt, d.wb.active_sheet()).ok()
}

fn value_str<'a>(values: &'a Map<String, Json>, key: &str) -> &'a str {
    values.get(key).and_then(Json::as_str).unwrap_or("")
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
    match d.name.as_str() {
        "createPivotTable" => validate_create_pivot(d),
        "pivotGroup" => validate_group(d),
        _ => Ok(()),
    }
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

/// Most Base Item choices listed per base field.
const BASE_ITEM_LIMIT: usize = 1_000;

/// Base Field choices for Show Values As: each Rows/Columns field's header, identity
/// (`sourceCol` + `dateGroup`), and item labels for Base Item.
fn base_field_choices(app: &SheetApp, pt: &PivotTable, axis: &[DialogAxisField<'_>]) -> Vec<Json> {
    let src = pivot_source(app, pt);
    let wb = app.session.active().map(|d| &d.wb);
    axis.iter()
        .map(|entry| {
            let f = entry.field.as_ref();
            let items = match (wb, &src) {
                (Some(wb), Some(src)) => {
                    src.col(&f.source_col).map(|c| distinct_labels_for_field(wb, src, c, f, BASE_ITEM_LIMIT)).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            json!({"name": f.header(), "sourceCol": f.source_col, "dateGroup": group_key(f.date_group), "items": items})
        })
        .collect()
}

/// The Base Field choice naming `bf` (a captioned level stores its header as `source_col` when
/// it shares the column and date level with another field), else its source column.
fn base_field_name(choices: &[Json], bf: &PivotBaseField) -> String {
    let dg = group_key(bf.date_group);
    let named = |key: &str| choices.iter().find(|c| c["dateGroup"] == dg && c[key].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&bf.source_col)));
    named("name").or_else(|| named("sourceCol")).and_then(|c| c["name"].as_str()).unwrap_or(&bf.source_col).to_string()
}

/// The Base Field and Base Item that OK sends for the dialog's Show Values As mode: the chosen
/// ones, else Excel's defaults (the first Rows/Columns field and `(previous)`; a file can't
/// store an unset base item). Empty when the mode takes none.
fn effective_base(values: &Map<String, Json>) -> (String, String) {
    let mode = show_as_from_key(values.get("showAs").and_then(Json::as_str).unwrap_or("normal"));
    let field = if mode.uses_base_field() {
        let chosen = value_str(values, "baseField").trim();
        if chosen.is_empty() {
            values.get("baseFields").and_then(|c| c.get(0)).and_then(|c| c["name"].as_str()).unwrap_or("").to_string()
        } else {
            chosen.to_string()
        }
    } else {
        String::new()
    };
    let item = if mode.uses_base_item() {
        let chosen = value_str(values, "baseItem").trim();
        if chosen.is_empty() { "(previous)".to_string() } else { chosen.to_string() }
    } else {
        String::new()
    };
    (field, item)
}

fn fill_base_defaults(values: &mut Map<String, Json>) {
    let (field, item) = effective_base(values);
    if !field.is_empty() {
        values.insert("baseField".into(), json!(field));
    }
    if !item.is_empty() {
        values.insert("baseItem".into(), json!(item));
    }
}

pub(super) fn open_value_settings(app: &mut SheetApp, params: &Json) -> Option<Dialog> {
    let Some(pt_id) = resolve_pivot(app, params).map(|pt| pt.id) else {
        app.message = Some(("Value Field Settings".into(), "Select a cell inside a PivotTable first.".into()));
        return None;
    };
    let defer = app.grid.pivot_defer.enabled && params.get("deferred").and_then(Json::as_bool).unwrap_or(true);
    let (idx, source_col, name, func, show_as, num_fmt, calculated, base_field, base_item) =
        if defer && let Some(info) = crate::pivot_pane::deferred_info(app, pt_id) {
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
            let base_field = serde_json::from_value::<PivotBaseField>(val["baseField"].clone()).ok();
            let base_item = val["baseItem"].as_str().unwrap_or("").to_string();
            (idx, source_col, name, func, show_as, num_fmt, calculated, base_field, base_item)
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
            let base_item = match &val.base_item {
                Some(gridcraft_engine::model::PivotBaseItem::Previous) => "(previous)".to_string(),
                Some(gridcraft_engine::model::PivotBaseItem::Next) => "(next)".to_string(),
                Some(gridcraft_engine::model::PivotBaseItem::Item(label)) => label.clone(),
                None => String::new(),
            };
            (idx, val.source_col.clone(), val.name.clone(), func, show_as, num_fmt, calculated, val.base_field.clone(), base_item)
        };
    let pt = resolve_pivot(app, params)?;
    let choices = base_field_choices(app, pt, &dialog_axis(app, pt, defer));
    let base_field = base_field.as_ref().map(|bf| base_field_name(&choices, bf)).unwrap_or_default();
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
            "baseField": base_field,
            "originalBaseField": base_field,
            "baseItem": base_item,
            "originalBaseItem": base_item,
            "baseFields": choices,
        }),
    );
    fill_base_defaults(&mut d.values);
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
    // Unchanged base settings stay as stored (a base field off the axes keeps its identity).
    let (base_field, base_item) = effective_base(&d.values);
    if !base_field.is_empty() && base_field != value_str(&d.values, "originalBaseField") {
        params["baseField"] = json!(base_field);
    }
    if !base_item.is_empty() && base_item != value_str(&d.values, "originalBaseItem") {
        params["baseItem"] = json!(base_item);
    }
    params
}

fn base_item_label(lang: i18n::Language, item: &str) -> &str {
    match item {
        "(previous)" => lang.tr("(previous)"),
        "(next)" => lang.tr("(next)"),
        _ => item,
    }
}

/// Base Field / Base Item pickers of the Show Values As tab, for modes that take them.
fn base_controls(ui: &mut egui::Ui, d: &mut Dialog, lang: i18n::Language) {
    let mode = show_as_from_key(value_str(&d.values, "showAs"));
    if !mode.uses_base_field() {
        return;
    }
    let choices: Vec<(String, Vec<String>)> = d
        .values
        .get("baseFields")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let items = c["items"].as_array().into_iter().flatten().filter_map(|i| i.as_str().map(str::to_string)).collect();
            Some((c["name"].as_str()?.to_string(), items))
        })
        .collect();
    let cur_field = value_str(&d.values, "baseField").to_string();
    ui.horizontal(|ui| {
        ui.label(lang.tr("Base field:"));
        egui::ComboBox::from_id_salt("pv_base_field").width(170.0).selected_text(&cur_field).show_ui(ui, |ui| {
            for (name, items) in &choices {
                if ui.selectable_label(cur_field.eq_ignore_ascii_case(name), name).clicked() {
                    d.values.insert("baseField".into(), json!(name));
                    let item = value_str(&d.values, "baseItem");
                    if !matches!(item, "(previous)" | "(next)") && !items.iter().any(|i| i == item) {
                        d.values.insert("baseItem".into(), json!("(previous)"));
                    }
                }
            }
        });
    });
    if !mode.uses_base_item() {
        return;
    }
    let cur_field = value_str(&d.values, "baseField").to_string();
    let items = choices.iter().find(|(n, _)| n.eq_ignore_ascii_case(&cur_field)).map_or(&[][..], |(_, items)| items.as_slice());
    let cur_item = value_str(&d.values, "baseItem").to_string();
    ui.horizontal(|ui| {
        ui.label(lang.tr("Base item:"));
        egui::ComboBox::from_id_salt("pv_base_item").width(170.0).selected_text(base_item_label(lang, &cur_item)).show_ui(ui, |ui| {
            for item in ["(previous)", "(next)"].into_iter().chain(items.iter().map(String::as_str)) {
                if ui.selectable_label(cur_item == item, base_item_label(lang, item)).clicked() {
                    d.values.insert("baseItem".into(), json!(item));
                }
            }
        });
    });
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
                    fill_base_defaults(&mut d.values);
                }
            }
        });
        base_controls(ui, d, lang);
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

/// A source field of the Grouping dialog. Every Rows/Columns level sharing its source column
/// (multi-level date groups, `keepDetail` manual groups) folds into one entry.
struct GroupEntry {
    field: String,
    headers: Vec<String>,
    levels: Vec<PivotDateGroup>,
    numeric: Option<Json>,
    /// The manually grouped level's header and its groups.
    manual: Option<(String, Vec<PivotManualGroup>)>,
    date: bool,
    number: bool,
}

impl GroupEntry {
    fn to_json(&self) -> Json {
        json!({
            "field": self.field,
            "headers": self.headers,
            "by": if self.levels.is_empty() { Json::Null } else { date_by(&self.levels) },
            "numeric": self.numeric,
            "groupField": self.manual.as_ref().map(|(h, _)| h),
            "groups": self.manual.as_ref().map_or_else(Vec::new, |(_, gs)| gs.iter().map(|g| json!({"name": g.name, "items": g.items})).collect()),
            "date": self.date,
            "number": self.number,
        })
    }
}

fn group_entries(axis: &[DialogAxisField<'_>], src: Option<&Source>) -> Vec<GroupEntry> {
    let mut out: Vec<GroupEntry> = Vec::new();
    for entry in axis {
        let f = entry.field.as_ref();
        let i = match out.iter().position(|e| e.field.eq_ignore_ascii_case(&f.source_col)) {
            Some(i) => i,
            None => {
                let col = src.and_then(|s| s.col(&f.source_col).map(|c| (s, c)));
                let flag = |pick: fn(&Source) -> &[bool]| col.is_some_and(|(s, c)| pick(s).get(c).copied().unwrap_or(false));
                out.push(GroupEntry {
                    field: f.source_col.clone(),
                    headers: Vec::new(),
                    levels: Vec::new(),
                    numeric: None,
                    manual: None,
                    date: flag(|s| &s.dates),
                    number: flag(|s| &s.numeric),
                });
                out.len() - 1
            }
        };
        let e = &mut out[i];
        e.headers.push(f.header().to_string());
        if f.date_group != PivotDateGroup::None && !e.levels.contains(&f.date_group) {
            e.levels.push(f.date_group);
        }
        if let Some(preview) = entry.numeric_preview {
            e.numeric = Some(preview.clone());
        } else if let Some(g) = f.numeric_group {
            e.numeric = Some(json!({"start": g.start, "end": g.end, "step": g.step}));
        }
        if !f.manual_groups.is_empty() {
            e.manual = Some((f.header().to_string(), f.manual_groups.clone()));
        }
    }
    for e in &mut out {
        e.levels.sort_by_key(|g| std::cmp::Reverse(g.coarseness()));
    }
    out
}

/// The grouping an entry opens with: what it has (manual, numeric, date levels), else what its
/// source column takes (dates by months, numbers by range), else none.
fn entry_mode(e: &Json) -> &'static str {
    if e["groups"].as_array().is_some_and(|g| !g.is_empty()) {
        "manual"
    } else if !e["numeric"].is_null() {
        "numeric"
    } else if !e["by"].is_null() || e["date"].as_bool() == Some(true) {
        "date"
    } else if e["number"].as_bool() == Some(true) {
        "numeric"
    } else {
        "ungroup"
    }
}

fn apply_group_entry(values: &mut Map<String, Json>, e: &Json) {
    let num = |k: &str| e["numeric"][k].as_f64().map_or_else(String::new, |x| x.to_string());
    values.insert("field".into(), e["field"].clone());
    values.insert("mode".into(), json!(entry_mode(e)));
    values.insert("by".into(), if e["by"].is_null() { json!("months") } else { e["by"].clone() });
    values.insert("start".into(), json!(num("start")));
    values.insert("end".into(), json!(num("end")));
    values.insert("step".into(), json!(num("step")));
    values.insert("groupField".into(), e["groupField"].clone());
    values.insert("groups".into(), e["groups"].clone());
}

pub(super) fn open_group(app: &mut SheetApp, params: &Json) -> Option<Dialog> {
    let Some(pt) = resolve_pivot(app, params) else {
        app.message = Some(("Grouping".into(), "Select a cell inside a PivotTable first.".into()));
        return None;
    };
    let pt_id = pt.id;
    let defer = app.grid.pivot_defer.enabled && params.get("deferred").and_then(Json::as_bool).unwrap_or(true);
    let axis = dialog_axis(app, pt, defer);
    if axis.is_empty() {
        app.message = Some(("Grouping".into(), "Add a field to Rows or Columns first.".into()));
        return None;
    }
    let entries: Vec<Json> = group_entries(&axis, pivot_source(app, pt).as_ref()).iter().map(GroupEntry::to_json).collect();
    let requested = params.get("field").and_then(Json::as_str);
    let matches = |e: &&Json, name: &str| {
        e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(name))
            || e["headers"].as_array().into_iter().flatten().any(|h| h.as_str().is_some_and(|h| h.eq_ignore_ascii_case(name)))
    };
    let entry = requested.and_then(|name| entries.iter().find(|e| matches(e, name))).unwrap_or(&entries[0]);
    let mut d = Dialog::custom("pivotGroup", "Grouping", json!({"pivot": pt_id}));
    apply_group_entry(&mut d.values, entry);
    if defer {
        d.values.insert("deferred".into(), json!(true));
    }
    d.result = Some(Json::Array(entries));
    d.command = Some("pivot.group");
    Some(d)
}

/// A Starting at / Ending at / By box: blank = automatic (`null`), else a finite number.
fn group_number(values: &Map<String, Json>, key: &str) -> Result<Json, String> {
    match values.get(key) {
        Some(Json::Number(n)) => Ok(Json::Number(n.clone())),
        Some(Json::String(s)) if !s.trim().is_empty() => {
            s.trim().parse::<f64>().ok().filter(|x| x.is_finite()).map(|x| json!(x)).ok_or_else(|| "Enter a number.".to_string())
        }
        _ => Ok(Json::Null),
    }
}

fn validate_group(d: &Dialog) -> Result<(), String> {
    match value_str(&d.values, "mode") {
        "numeric" => ["start", "end", "step"].iter().try_for_each(|k| group_number(&d.values, k).map(drop)),
        "date" if date_levels(d.values.get("by").unwrap_or(&Json::Null)).is_some_and(|l| l.is_empty()) => {
            Err("Select at least one grouping level.".into())
        }
        _ => Ok(()),
    }
}

pub(super) fn build_group_params(d: &Dialog) -> Json {
    let mut params = json!({
        "pivot": d.values.get("pivot").cloned().unwrap_or(Json::Null),
        "field": d.values.get("field").cloned().unwrap_or(Json::Null),
    });
    match d.values.get("mode").and_then(Json::as_str).unwrap_or("date") {
        // Keeping the groups re-applies them to the grouped level itself, unchanged.
        "manual" => {
            params["field"] = d.values.get("groupField").cloned().unwrap_or(Json::Null);
            params["groups"] = d.values.get("groups").cloned().unwrap_or_else(|| json!([]));
        }
        "numeric" => {
            for k in ["start", "end", "step"] {
                params[k] = group_number(&d.values, k).unwrap_or(Json::Null);
            }
        }
        "date" => {
            let by = d.values.get("by").cloned().unwrap_or_else(|| json!("months"));
            params["by"] = date_levels(&by).map_or(by, |levels| date_by(&levels));
        }
        _ => params["by"] = json!("none"),
    }
    params
}

pub(super) fn group(ui: &mut egui::Ui, d: &mut Dialog, confirm: &mut bool, open: &mut bool) {
    let lang = i18n::current(ui.ctx());
    let entries: Vec<Json> = d.result.as_ref().and_then(Json::as_array).cloned().unwrap_or_default();
    let cur_field = value_str(&d.values, "field").to_string();
    let entry = entries.iter().find(|e| e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(&cur_field))).cloned().unwrap_or(Json::Null);
    ui.horizontal(|ui| {
        ui.label(lang.tr("Field:"));
        if entries.len() > 1 {
            egui::ComboBox::from_id_salt("pv_group_field").selected_text(&cur_field).show_ui(ui, |ui| {
                for e in &entries {
                    let f = e["field"].as_str().unwrap_or_default();
                    if ui.selectable_label(cur_field.eq_ignore_ascii_case(f), f).clicked() {
                        apply_group_entry(&mut d.values, e);
                    }
                }
            });
        } else {
            ui.strong(&cur_field);
        }
    });
    ui.add_space(6.0);
    let manual = entry["groups"].as_array().is_some_and(|g| !g.is_empty());
    let date = entry["date"].as_bool() == Some(true) || !entry["by"].is_null();
    let number = (entry["number"].as_bool() == Some(true) && !date) || !entry["numeric"].is_null();
    let modes = [
        (manual, "manual", "Keep manual groups"),
        (date, "date", "Group by date"),
        (number, "numeric", "Group numbers"),
        (true, "ungroup", "Ungroup"),
    ];
    let cur_mode = value_str(&d.values, "mode").to_string();
    for (offered, key, label) in modes {
        if offered && ui.radio(cur_mode == key, lang.tr(label)).clicked() {
            d.values.insert("mode".into(), json!(key));
            if key == "date" && date_levels(d.values.get("by").unwrap_or(&Json::Null)).is_none_or(|l| l.is_empty()) {
                d.values.insert("by".into(), json!("months"));
            }
        }
    }
    ui.add_space(6.0);
    match value_str(&d.values, "mode") {
        "manual" => {
            for g in entry["groups"].as_array().into_iter().flatten() {
                let items: Vec<&str> = g["items"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
                ui.label(format!("{}: {}", g["name"].as_str().unwrap_or_default(), items.join(", ")));
            }
        }
        "date" => {
            ui.label(lang.tr("By:"));
            let mut levels = date_levels(d.values.get("by").unwrap_or(&Json::Null)).unwrap_or_default();
            for g in PivotDateGroup::ALL.iter().copied().filter(|g| *g != PivotDateGroup::None) {
                let mut on = levels.contains(&g);
                if ui.checkbox(&mut on, lang.tr(date_group_info(g).1)).changed() {
                    if on {
                        levels.push(g);
                        levels.sort_by_key(|g| std::cmp::Reverse(g.coarseness()));
                    } else {
                        levels.retain(|x| *x != g);
                    }
                    d.values.insert("by".into(), date_by(&levels));
                }
            }
        }
        "numeric" => {
            for (key, label) in [("start", "Starting at:"), ("end", "Ending at:"), ("step", "By:")] {
                ui.horizontal(|ui| {
                    ui.label(lang.tr(label));
                    let mut text = match d.values.get(key) {
                        Some(Json::Number(n)) => n.to_string(),
                        Some(Json::String(s)) => s.clone(),
                        _ => String::new(),
                    };
                    if ui.add_sized(vec2(140.0, 22.0), egui::TextEdit::singleline(&mut text).hint_text(lang.tr("Auto"))).changed() {
                        d.values.insert(key.into(), json!(text));
                    }
                });
            }
        }
        _ => {}
    }
    let validation_err = validate_group(d).err();
    if let Some(msg) = &validation_err {
        ui.label(egui::RichText::new(lang.tr(msg)).small().color(ui.visuals().error_fg_color));
    }
    ok_cancel_enabled(ui, confirm, open, validation_err.is_none());
}
