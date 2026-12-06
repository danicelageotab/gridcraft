//! Staged layout edits for the PivotTable Fields pane when "Defer Layout Update" is checked.

use serde_json::{Value as Json, json};

use crate::SheetApp;

const VALUES_FIELD: &str = "Σ Values";

#[derive(Clone, Debug, Default)]
pub struct DeferredLayout {
    pub enabled: bool,
    target: Option<(u64, u64, u32)>,
    queued: Vec<(&'static str, Json)>,
    preview: Option<Json>,
}

impl DeferredLayout {
    /// Resets any staged edits when the active document, workbook revision, or PivotTable changes.
    pub(super) fn sync(&mut self, doc_uid: u64, revision: u64, pivot_id: u32) {
        let key = Some((doc_uid, revision, pivot_id));
        if self.target != key {
            self.queued.clear();
            self.preview = None;
            self.target = key;
        }
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.queued.is_empty()
    }

    pub(super) fn staged_count(&self) -> usize {
        self.queued.len()
    }

    pub(super) fn active_info<'a>(&'a self, base: &'a Json) -> &'a Json {
        self.preview.as_ref().unwrap_or(base)
    }

    /// Stages a layout command and updates the local pane preview without mutating the workbook.
    pub(super) fn queue(&mut self, base: &Json, cmd: &'static str, params: Json) {
        let preview = self.preview.get_or_insert_with(|| base.clone());
        apply_preview(preview, cmd, &params);
        self.queued.push((cmd, params));
    }

    /// Runs every staged command against the live PivotTable and refreshes the pane cache.
    pub(super) fn flush(app: &mut SheetApp) {
        let queued = std::mem::take(&mut app.grid.pivot_defer.queued);
        app.grid.pivot_defer.preview = None;
        for (cmd, params) in queued {
            if let Err(e) = app.run(cmd, params) {
                app.message = Some(("PivotTable".into(), crate::clean_error(&e)));
                break;
            }
        }
        app.grid.pivot_fields = None;
    }
}

fn func_caption(func: &str) -> &'static str {
    match func {
        "count" => "Count",
        "distinctCount" => "Distinct Count",
        "average" => "Average",
        "max" => "Max",
        "min" => "Min",
        "product" => "Product",
        "countNumbers" => "Count Numbers",
        "stdDev" => "StdDev",
        "stdDevP" => "StdDevp",
        "var" => "Var",
        "varP" => "Varp",
        _ => "Sum",
    }
}

fn unique_value_name(values: &[Json], base: &str) -> String {
    let exists = |cand: &str| values.iter().any(|v| v["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(cand)));
    if !exists(base) {
        return base.to_string();
    }
    (2..).map(|n| format!("{base}{n}")).find(|cand| !exists(cand)).unwrap_or_else(|| base.to_string())
}

fn field_is_numeric_or_calc(info: &Json, field: &str) -> bool {
    info["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))
        .is_some_and(|f| f["calculated"].as_bool() == Some(true) || f["numeric"].as_bool() == Some(true))
}

fn remove_from_non_values(info: &mut Json, field: &str) {
    for area in ["rows", "columns", "filters"] {
        if let Some(arr) = info[area].as_array_mut() {
            arr.retain(|entry| !entry["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field)));
        }
    }
}

fn insert_at(arr: &mut Vec<Json>, entry: Json, pos: Option<usize>) {
    let at = pos.map_or(arr.len(), |p| p.min(arr.len()));
    arr.insert(at, entry);
}

fn make_area_entry(info: &Json, area: &str, field: &str) -> Json {
    match area {
        "values" => {
            let func = if field_is_numeric_or_calc(info, field) { "sum" } else { "count" };
            let base = format!("{} of {field}", func_caption(func));
            let values = info["values"].as_array().map_or(&[][..], Vec::as_slice);
            let caption = unique_value_name(values, &base);
            json!({"field": field, "func": func, "name": caption, "showAs": "normal"})
        }
        "filters" => json!({"field": field, "selected": Json::Null, "report": true}),
        _ => json!({"field": field}),
    }
}

fn preview_add_field(info: &mut Json, params: &Json) {
    let Some(field) = params["field"].as_str() else { return };
    let Some(area) = params["area"].as_str() else { return };
    let pos = params["panePosition"].as_u64().map(|p| p as usize);
    let entry = make_area_entry(info, area, field);
    if area != "values" {
        remove_from_non_values(info, field);
    }
    if let Some(arr) = info[area].as_array_mut() {
        insert_at(arr, entry, pos);
    }
}

fn remove_report_filter_at(arr: &mut Vec<Json>, visible_index: usize) -> Option<Json> {
    let pos = arr.iter().enumerate().filter(|(_, f)| f["report"].as_bool() != Some(false)).nth(visible_index).map(|(i, _)| i)?;
    Some(arr.remove(pos))
}

fn preview_remove_field(info: &mut Json, params: &Json) {
    if let (Some(area), Some(index)) = (params["area"].as_str(), params["index"].as_u64().map(|i| i as usize)) {
        if let Some(arr) = info[area].as_array_mut() {
            if area == "filters" {
                let _ = remove_report_filter_at(arr, index);
            } else if index < arr.len() {
                arr.remove(index);
            }
        }
        return;
    }
    let Some(field) = params["field"].as_str() else { return };
    for area in ["rows", "columns", "values", "filters"] {
        if let Some(arr) = info[area].as_array_mut() {
            arr.retain(|entry| !entry["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field)));
        }
    }
}

fn take_move_source(info: &mut Json, from: &str, params: &Json) -> Option<Json> {
    let arr = info[from].as_array_mut()?;
    if let Some(index) = params["index"].as_u64().map(|i| i as usize) {
        return if from == "filters" {
            remove_report_filter_at(arr, index)
        } else if index < arr.len() {
            Some(arr.remove(index))
        } else {
            None
        };
    }
    let field = params["field"].as_str()?;
    let pos = arr.iter().position(|e| e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field)))?;
    Some(arr.remove(pos))
}

fn preview_move_field(info: &mut Json, params: &Json) {
    let Some(from) = params["from"].as_str() else { return };
    let Some(to) = params["to"].as_str() else { return };
    let pos = params["panePosition"].as_u64().map(|p| p as usize);
    if params["field"].as_str() == Some(VALUES_FIELD) {
        info["valuesOnRows"] = json!(to == "rows");
        info["valuesPosition"] = if to == "rows" { pos.map_or(Json::Null, |p| json!(p)) } else { Json::Null };
        return;
    }
    let Some(removed) = take_move_source(info, from, params) else { return };
    let Some(field) = removed["field"].as_str().map(str::to_owned) else { return };
    let entry = if from == "values" && to == "values" {
        removed
    } else {
        if to != "values" {
            remove_from_non_values(info, &field);
        }
        make_area_entry(info, to, &field)
    };
    if let Some(arr) = info[to].as_array_mut() {
        insert_at(arr, entry, pos);
    }
}

fn preview_value_settings(info: &mut Json, params: &Json) {
    let Some(index) = params["index"].as_u64().map(|i| i as usize) else { return };
    let Some(values) = info["values"].as_array_mut() else { return };
    let Some(entry) = values.get(index).cloned() else { return };
    let field = entry["field"].as_str().unwrap_or_default().to_string();
    let new_func = params["func"].as_str().map(str::to_owned);
    let new_show = params["showAs"].as_str().map(str::to_owned);
    let next_name = new_func.as_deref().map(|func| {
        let base = format!("{} of {field}", func_caption(func));
        let others: Vec<Json> = values.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, v)| v.clone()).collect();
        unique_value_name(&others, &base)
    });
    if let Some(slot) = values.get_mut(index) {
        if let Some(func) = new_func {
            slot["func"] = json!(func);
        }
        if let Some(name) = next_name {
            slot["name"] = json!(name);
        }
        if let Some(show) = new_show {
            slot["showAs"] = json!(show);
        }
    }
}

fn preview_axis_prop(info: &mut Json, params: &Json, prop: &str, param_key: &str) {
    let Some(field) = params["field"].as_str() else { return };
    let Some(val) = params.get(param_key).cloned() else { return };
    for area in ["rows", "columns"] {
        if let Some(arr) = info[area].as_array_mut() {
            for entry in arr.iter_mut() {
                if entry["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field)) {
                    entry[prop] = val.clone();
                }
            }
        }
    }
}

fn recompute_field_areas(info: &mut Json) {
    let has = |area: &str, name: &str| {
        info[area].as_array().is_some_and(|arr| {
            arr.iter().any(|entry| {
                (area != "filters" || entry["report"].as_bool() != Some(false))
                    && entry["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(name))
            })
        })
    };
    let updates: Vec<Vec<&'static str>> = info["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let Some(name) = f["name"].as_str() else { return vec![] };
            let mut areas = Vec::new();
            for area in ["rows", "columns", "values", "filters"] {
                if has(area, name) {
                    areas.push(area);
                }
            }
            areas
        })
        .collect();
    if let Some(fields) = info["fields"].as_array_mut() {
        for (f, areas) in fields.iter_mut().zip(updates) {
            f["areas"] = json!(areas);
        }
    }
}

fn apply_preview(info: &mut Json, cmd: &str, params: &Json) {
    match cmd {
        "pivot.addField" => preview_add_field(info, params),
        "pivot.removeField" => preview_remove_field(info, params),
        "pivot.moveField" => preview_move_field(info, params),
        "pivot.valueSettings" => preview_value_settings(info, params),
        "pivot.sort" => preview_axis_prop(info, params, "sort", "order"),
        "pivot.group" => preview_axis_prop(info, params, "group", "by"),
        _ => return,
    }
    recompute_field_areas(info);
}

#[cfg(test)]
mod tests {
    use super::{DeferredLayout, json};

    fn sample_info() -> serde_json::Value {
        json!({
            "id": 1,
            "fields": [
                {"name": "Region", "numeric": false, "areas": ["rows"]},
                {"name": "Quarter", "numeric": false, "areas": []},
                {"name": "Sales", "numeric": true, "areas": ["values"]},
            ],
            "rows": [{"field": "Region"}],
            "columns": [],
            "filters": [],
            "values": [{"field": "Sales", "func": "sum", "name": "Sum of Sales", "showAs": "normal"}],
            "valuesOnRows": false,
            "valuesPosition": null,
        })
    }

    #[test]
    fn preview_tracks_staged_add_move_and_remove_before_flush() {
        let base = sample_info();
        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        defer.sync(1, 5, 1);
        defer.queue(&base, "pivot.addField", json!({"pivot": "P", "field": "Quarter", "area": "columns"}));
        defer.queue(&base, "pivot.removeField", json!({"pivot": "P", "field": "Region"}));

        let shown = defer.active_info(&base);
        assert_eq!(shown["rows"].as_array().unwrap().len(), 0);
        assert_eq!(shown["columns"][0]["field"], "Quarter");
        assert_eq!(shown["fields"][0]["areas"], json!([]));
        assert_eq!(shown["fields"][1]["areas"], json!(["columns"]));
        assert!(defer.has_pending());
        assert_eq!(defer.staged_count(), 2);
    }
}
