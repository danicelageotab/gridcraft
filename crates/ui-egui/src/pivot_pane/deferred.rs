//! Staged layout edits for the PivotTable Fields pane when "Defer Layout Update" is checked.

use gridcraft_engine::model::{PivotBaseField, PivotDateGroup};
use serde_json::{Value as Json, json};

use crate::dialogs::{date_group_from_key, date_group_info, date_levels, show_as_from_key};

use crate::SheetApp;

const VALUES_FIELD: &str = "Σ Values";

#[derive(Clone, Debug, Default)]
pub struct DeferredLayout {
    pub enabled: bool,
    target: Option<(u64, u32)>,
    base_revision: Option<u64>,
    base_signature: Option<Json>,
    queued: Vec<(&'static str, Json)>,
    preview: Option<Json>,
}

impl DeferredLayout {
    /// Synchronizes deferred state with the live PivotTable snapshot.
    ///
    /// Unrelated workbook revisions (cell edits, refreshes with unchanged schema, filter selection
    /// toggles, report layout/style changes) keep staged edits intact and rebuild the preview on
    /// top of the updated snapshot. Returns `true` only when staged edits on the same PivotTable
    /// had to be discarded because its layout or field schema changed externally.
    pub(super) fn sync(&mut self, doc_uid: u64, revision: u64, pivot_id: u32, base: &Json) -> bool {
        let target = Some((doc_uid, pivot_id));
        if self.target != target {
            self.queued.clear();
            self.preview = None;
            self.target = target;
            self.base_revision = Some(revision);
            self.base_signature = Some(layout_signature(base));
            return false;
        }
        if self.base_revision == Some(revision) {
            return false;
        }
        let sig = layout_signature(base);
        self.base_revision = Some(revision);
        if self.queued.is_empty() {
            self.preview = None;
            self.base_signature = Some(sig);
            return false;
        }
        if self.base_signature.as_ref() == Some(&sig) {
            let mut rebuilt = base.clone();
            for (cmd, params) in &self.queued {
                apply_preview(&mut rebuilt, cmd, params);
            }
            self.preview = Some(rebuilt);
            return false;
        }
        self.queued.clear();
        self.preview = None;
        self.base_signature = Some(sig);
        true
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

    pub(crate) fn preview_for(&self, doc_uid: u64, pivot_id: u32) -> Option<&Json> {
        (self.enabled && self.target == Some((doc_uid, pivot_id))).then_some(self.preview.as_ref()).flatten()
    }

    /// Stages a layout command and updates the local pane preview without mutating the workbook.
    pub fn queue(&mut self, base: &Json, cmd: &'static str, params: Json) {
        let preview = self.preview.get_or_insert_with(|| base.clone());
        apply_preview(preview, cmd, &params);
        self.queued.push((cmd, params));
    }

    /// Runs every staged command against the live PivotTable inside one transactional undo group
    /// and refreshes the pane cache. On error, all edits in the batch are rolled back.
    pub(super) fn flush(app: &mut SheetApp) {
        let queued = std::mem::take(&mut app.grid.pivot_defer.queued);
        app.grid.pivot_defer.preview = None;
        app.grid.pivot_defer.base_revision = None;
        app.grid.pivot_defer.base_signature = None;
        app.grid.pivot_fields = None;
        if queued.is_empty() {
            return;
        }
        let res = app.session.grouped("Update PivotTable Layout", |s| {
            for (cmd, params) in &queued {
                s.execute(cmd, params.clone())?;
            }
            Ok(())
        });
        app.after_engine();
        if let Err(e) = res {
            app.message = Some(("PivotTable".into(), crate::clean_error(&e.to_string())));
        }
    }
}

/// Fingerprint of the parts of `pivot.fields` that staged layout commands depend on.
/// Excludes filter item selections (`selected`), sample values, and report range so unrelated
/// cell edits, refreshes, and filter toggles preserve staged layout edits.
fn layout_signature(info: &Json) -> Json {
    let report_filters: Vec<&str> = info["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["report"].as_bool() != Some(false))
        .filter_map(|f| f["field"].as_str())
        .collect();
    let fields: Vec<Json> = info["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            json!({
                "name": f["name"],
                "numeric": f["numeric"],
                "date": f["date"],
                "calculated": f["calculated"],
            })
        })
        .collect();
    json!({
        "name": info["name"],
        "rows": info["rows"],
        "columns": info["columns"],
        "values": info["values"],
        "reportFilters": report_filters,
        "valuesOnRows": info["valuesOnRows"],
        "valuesPosition": info["valuesPosition"],
        "fields": fields,
    })
}

#[derive(Clone, Copy)]
enum PlacementPosition {
    Raw(Option<usize>),
    Pane(usize),
}

impl PlacementPosition {
    fn from_params(p: &Json) -> Self {
        if let Some(i) = p["panePosition"].as_u64() { Self::Pane(i as usize) } else { Self::Raw(p["position"].as_u64().map(|i| i as usize)) }
    }

    fn clamped(self, len: usize) -> usize {
        match self {
            Self::Raw(i) => i.unwrap_or(len),
            Self::Pane(i) => i,
        }
        .min(len)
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
    (2..10_000).map(|n| format!("{base}{n}")).find(|cand| !exists(cand)).unwrap_or_else(|| base.to_string())
}

fn field_is_numeric_or_calc(info: &Json, field: &str) -> bool {
    info["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))
        .is_some_and(|f| f["calculated"].as_bool() == Some(true) || f["numeric"].as_bool() == Some(true))
}

fn is_values_field(info: &Json, field: &str) -> bool {
    let f = field.trim();
    if f == VALUES_FIELD {
        return true;
    }
    f.eq_ignore_ascii_case("values")
        && !info["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|src| src["calculated"].as_bool() != Some(true) && src["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(f)))
}

fn shift_values(info: &mut Json, rows: bool, i: usize, inserted: bool) {
    if info["valuesOnRows"].as_bool().unwrap_or(false) != rows {
        return;
    }
    let Some(p) = info["valuesPosition"].as_u64().map(|v| v as usize) else { return };
    let p = match inserted {
        true if i <= p => p + 1,
        false if i < p => p - 1,
        _ => p,
    };
    let n = info[if rows { "rows" } else { "columns" }].as_array().map_or(0, Vec::len);
    info["valuesPosition"] = if p < n { json!(p) } else { Json::Null };
}

fn take_axis_field(info: &mut Json, rows: bool, i: usize) -> Option<Json> {
    let key = if rows { "rows" } else { "columns" };
    let removed = {
        let arr = info[key].as_array_mut()?;
        if i >= arr.len() {
            return None;
        }
        arr.remove(i)
    };
    shift_values(info, rows, i, false);
    Some(removed)
}

fn take_from_axes(info: &mut Json, field: &str) -> Option<Json> {
    let mut first = None;
    for rows in [true, false] {
        let key = if rows { "rows" } else { "columns" };
        loop {
            let pos =
                info[key].as_array().and_then(|arr| arr.iter().position(|f| f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field))));
            let Some(i) = pos else { break };
            if let Some(removed) = take_axis_field(info, rows, i) {
                first.get_or_insert(removed);
            }
        }
    }
    first
}

fn insert_axis_field(info: &mut Json, rows: bool, entry: Json, position: PlacementPosition) {
    let key = if rows { "rows" } else { "columns" };
    let len = info[key].as_array().map_or(0, Vec::len);
    let marker = info["valuesPosition"].as_u64().map_or(len, |p| (p as usize).min(len));
    let values_on_rows = info["valuesOnRows"].as_bool().unwrap_or(false);
    let values_len = info["values"].as_array().map_or(0, Vec::len);
    let after_values = values_on_rows == rows && values_len > 1 && matches!(position, PlacementPosition::Pane(i) if i > marker);
    let at = if after_values { position.clamped(len + 1).saturating_sub(1) } else { position.clamped(len) };
    if let Some(arr) = info[key].as_array_mut() {
        arr.insert(at, entry);
    }
    shift_values(info, rows, at, true);
    if after_values {
        info["valuesPosition"] = json!(marker);
    }
}

fn insert_report_filter(info: &mut Json, entry: Json, position: PlacementPosition) {
    let Some(arr) = info["filters"].as_array_mut() else { return };
    let at = match position {
        PlacementPosition::Pane(i) => {
            arr.iter().enumerate().filter(|(_, f)| f["report"].as_bool() != Some(false)).nth(i).map_or(arr.len(), |(idx, _)| idx)
        }
        PlacementPosition::Raw(_) => position.clamped(arr.len()),
    };
    arr.insert(at, entry);
}

fn clear_field_filter(info: &mut Json, field: &str) {
    if let Some(arr) = info["filters"].as_array_mut() {
        arr.retain(|f| !f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)));
    }
}

fn make_value_entry(info: &Json, field: &str, func_override: Option<&str>, name_override: Option<&str>) -> Json {
    let func = func_override.unwrap_or(if field_is_numeric_or_calc(info, field) { "sum" } else { "count" });
    let base = match name_override {
        Some(n) if !n.trim().is_empty() => n.to_string(),
        _ => format!("{} of {field}", func_caption(func)),
    };
    let values = info["values"].as_array().map_or(&[][..], Vec::as_slice);
    let caption = unique_value_name(values, &base);
    json!({"field": field, "func": func, "name": caption, "showAs": "normal"})
}

fn place_in_area(info: &mut Json, field: &str, area: &str, func: Option<&str>, name: Option<&str>, position: PlacementPosition) {
    let is_calc = info["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|f| f["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))
        .is_some_and(|f| f["calculated"].as_bool() == Some(true));
    if is_calc && area != "values" {
        return;
    }
    match area {
        "rows" | "columns" => {
            let existing = take_from_axes(info, field).unwrap_or_else(|| json!({"field": field}));
            if let Some(filters) = info["filters"].as_array_mut() {
                filters.retain(|f| !(f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)) && f["selected"].is_null()));
                for f in filters.iter_mut() {
                    if f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)) {
                        f["report"] = json!(false);
                    }
                }
            }
            insert_axis_field(info, area == "rows", existing, position);
        }
        "values" => {
            let entry = make_value_entry(info, field, func, name);
            if let Some(arr) = info["values"].as_array_mut() {
                let at = position.clamped(arr.len());
                arr.insert(at, entry);
            }
        }
        _ => {
            take_from_axes(info, field);
            let existing = info["filters"].as_array_mut().and_then(|arr| {
                let pos = arr.iter().position(|f| f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))?;
                let mut entry = arr.remove(pos);
                entry["report"] = json!(true);
                Some(entry)
            });
            let entry = existing.unwrap_or_else(|| json!({"field": field, "selected": Json::Null, "report": true}));
            insert_report_filter(info, entry, position);
        }
    }
}

fn find_axis_entry(arr: &[Json], field: &str) -> Option<usize> {
    arr.iter()
        .position(|e| e["caption"].as_str().is_some_and(|c| c.eq_ignore_ascii_case(field)))
        .or_else(|| arr.iter().position(|e| e["caption"].as_str().is_none() && e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field))))
        .or_else(|| arr.iter().position(|e| e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field))))
}

/// The `(area, index)` of the Rows/Columns entry `field` names, resolved like the engine: a
/// caption first, then an uncaptioned source column, then any source column.
fn axis_entry_pos(info: &Json, field: &str) -> Option<(&'static str, usize)> {
    let find_tier = |pred: fn(&Json, &str) -> bool| -> Option<(&'static str, usize)> {
        ["rows", "columns"].into_iter().find_map(|area| info[area].as_array()?.iter().position(|e| pred(e, field)).map(|i| (area, i)))
    };
    find_tier(|e, name| e["caption"].as_str().is_some_and(|c| c.eq_ignore_ascii_case(name)))
        .or_else(|| find_tier(|e, name| e["caption"].as_str().is_none() && e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(name))))
        .or_else(|| find_tier(|e, name| e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(name))))
}

fn axis_entry_mut<'a>(info: &'a mut Json, field: &str) -> Option<&'a mut Json> {
    let (area, i) = axis_entry_pos(info, field)?;
    info[area].as_array_mut()?.get_mut(i)
}

fn resolve_area_index(info: &Json, area: &str, params: &Json) -> Option<usize> {
    let arr = info[area].as_array()?;
    if let Some(index) = params["index"].as_u64().map(|i| i as usize) {
        return if area == "filters" {
            arr.iter().enumerate().filter(|(_, f)| f["report"].as_bool() != Some(false)).nth(index).map(|(i, _)| i)
        } else if index < arr.len() {
            Some(index)
        } else {
            None
        };
    }
    let field = params["field"].as_str()?;
    match area {
        "values" => arr
            .iter()
            .position(|v| v["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))
            .or_else(|| arr.iter().position(|v| v["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field)))),
        "filters" => arr
            .iter()
            .enumerate()
            .filter(|(_, f)| f["report"].as_bool() != Some(false))
            .find_map(|(i, f)| f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)).then_some(i)),
        _ => find_axis_entry(arr, field),
    }
}

fn preview_add_field(info: &mut Json, params: &Json) {
    let Some(field) = params["field"].as_str() else { return };
    let Some(area) = params["area"].as_str() else { return };
    let pos = PlacementPosition::from_params(params);
    place_in_area(info, field, area, params["func"].as_str(), params["name"].as_str(), pos);
}

fn preview_remove_field(info: &mut Json, params: &Json) {
    if let Some(area) = params["area"].as_str() {
        let Some(i) = resolve_area_index(info, area, params) else { return };
        match area {
            "rows" | "columns" => {
                let field = info[area].as_array().and_then(|a| a.get(i)).and_then(|e| e["field"].as_str()).map(str::to_owned);
                if let Some(field) = field {
                    clear_field_filter(info, &field);
                }
                let _ = take_axis_field(info, area == "rows", i);
            }
            "values" => {
                if let Some(arr) = info["values"].as_array_mut()
                    && i < arr.len()
                {
                    arr.remove(i);
                }
            }
            _ => {
                let field = info["filters"].as_array().and_then(|a| a.get(i)).and_then(|e| e["field"].as_str()).map(str::to_owned);
                if let Some(field) = field {
                    clear_field_filter(info, &field);
                }
            }
        }
        return;
    }
    let Some(field) = params["field"].as_str() else { return };
    let had_filter = info["filters"].as_array().is_some_and(|arr| {
        arr.iter().any(|f| f["report"].as_bool() != Some(false) && f["field"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))
    });
    let prev_values = info["values"].as_array().map_or(0, Vec::len);
    if let Some(arr) = info["values"].as_array_mut() {
        arr.retain(|v| !v["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(field)));
    }
    let removed_value = info["values"].as_array().map_or(0, Vec::len) != prev_values;
    clear_field_filter(info, field);
    let had_axis = take_from_axes(info, field).is_some();
    if !had_axis
        && !had_filter
        && !removed_value
        && let Some(arr) = info["values"].as_array_mut()
        && let Some(pos) = arr.iter().position(|v| v["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)))
    {
        arr.remove(pos);
    }
}

fn preview_move_field(info: &mut Json, params: &Json) {
    let Some(from) = params["from"].as_str() else { return };
    let Some(to) = params["to"].as_str() else { return };
    let pos = PlacementPosition::from_params(params);
    if params["index"].is_null() && params["field"].as_str().is_some_and(|f| is_values_field(info, f)) {
        let current = if info["valuesOnRows"].as_bool().unwrap_or(false) { "rows" } else { "columns" };
        if from != current || !matches!(to, "rows" | "columns") {
            return;
        }
        let target_len = info[to].as_array().map_or(0, Vec::len);
        let at = pos.clamped(target_len);
        info["valuesOnRows"] = json!(to == "rows");
        info["valuesPosition"] = if at < target_len { json!(at) } else { Json::Null };
        return;
    }
    let Some(i) = resolve_area_index(info, from, params) else { return };
    let to_axis = matches!(to, "rows" | "columns");
    let src_field = match from {
        "rows" | "columns" => {
            if to_axis {
                let Some(entry) = take_axis_field(info, from == "rows", i) else { return };
                insert_axis_field(info, to == "rows", entry, pos);
                return;
            }
            let Some(field) = info[from].as_array().and_then(|a| a.get(i)).and_then(|e| e["field"].as_str()).map(str::to_owned) else {
                return;
            };
            if to == "values" {
                clear_field_filter(info, &field);
                let _ = take_axis_field(info, from == "rows", i);
            }
            field
        }
        "values" => {
            let Some(arr) = info["values"].as_array_mut() else { return };
            if i >= arr.len() {
                return;
            }
            let removed = arr.remove(i);
            if from == to {
                let at = pos.clamped(arr.len());
                arr.insert(at, removed);
                return;
            }
            let Some(field) = removed["field"].as_str().map(str::to_owned) else { return };
            field
        }
        _ if to_axis => {
            let Some(field) = info["filters"].as_array().and_then(|a| a.get(i)).and_then(|e| e["field"].as_str()).map(str::to_owned) else {
                return;
            };
            field
        }
        _ => {
            if from == to {
                let Some(removed) = info["filters"].as_array_mut().and_then(|a| (i < a.len()).then(|| a.remove(i))) else { return };
                insert_report_filter(info, removed, pos);
                return;
            }
            let Some(field) = info["filters"].as_array().and_then(|a| a.get(i)).and_then(|e| e["field"].as_str()).map(str::to_owned) else {
                return;
            };
            clear_field_filter(info, &field);
            field
        }
    };
    place_in_area(info, &src_field, to, None, None, pos);
}

fn is_auto_value_name(current: &str, cur_func: &str, field: &str) -> bool {
    let matches_base =
        |base: &str| current.eq_ignore_ascii_case(base) || current.strip_prefix(base).is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()));
    let cap = if cur_func == "countNumbers" { "Count" } else { func_caption(cur_func) };
    matches_base(&format!("{cap} of {field}")) || (cur_func == "countNumbers" && matches_base(&format!("Count Numbers of {field}")))
}

/// The stored `baseField` (a serialized [`PivotBaseField`]) for a `pivot.valueSettings`
/// `baseField` param, resolved against the previewed axes as the engine resolves it.
fn preview_base_field(info: &Json, v: &Json) -> Json {
    let axis: Vec<&Json> = ["rows", "columns"].into_iter().flat_map(|a| info[a].as_array().into_iter().flatten()).collect();
    let group = |e: &Json| e["group"].as_str().and_then(date_group_from_key).unwrap_or_default();
    let header = |e: &Json| e["caption"].as_str().or_else(|| e["field"].as_str()).unwrap_or_default().to_string();
    let source = |e: &Json| e["field"].as_str().unwrap_or_default().to_string();
    let canonical = |name: &str| {
        info["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f["name"].as_str())
            .find(|n| n.eq_ignore_ascii_case(name))
            .unwrap_or(name)
            .to_string()
    };
    let bf = match v {
        Json::String(s) if !s.trim().is_empty() => {
            let name = s.trim();
            let is = |e: &Json, by_header: bool| if by_header { header(e) } else { source(e) }.eq_ignore_ascii_case(name);
            let hit = axis
                .iter()
                .find(|e| is(e, true) && group(e) == PivotDateGroup::None)
                .or_else(|| axis.iter().find(|e| is(e, true)))
                .or_else(|| axis.iter().find(|e| is(e, false) && group(e) == PivotDateGroup::None))
                .or_else(|| axis.iter().find(|e| is(e, false)));
            match hit {
                Some(e) => {
                    let dg = group(e);
                    let shared = axis.iter().filter(|o| source(o).eq_ignore_ascii_case(&source(e)) && group(o) == dg).count() > 1;
                    let source_col = if dg == PivotDateGroup::None && shared && e["caption"].is_string() { header(e) } else { source(e) };
                    PivotBaseField { source_col, date_group: dg }
                }
                None => PivotBaseField { source_col: canonical(name), date_group: PivotDateGroup::None },
            }
        }
        Json::Object(o) => {
            let Some(raw) = o.get("field").or_else(|| o.get("source_col")).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
                return Json::Null;
            };
            let date_group = o
                .get("dateGroup")
                .or_else(|| o.get("date_group"))
                .or_else(|| o.get("group"))
                .and_then(Json::as_str)
                .and_then(date_group_from_key)
                .unwrap_or_default();
            let source_col = axis.iter().find(|e| source(e).eq_ignore_ascii_case(raw)).map_or_else(|| canonical(raw), |e| source(e));
            PivotBaseField { source_col, date_group }
        }
        _ => return Json::Null,
    };
    serde_json::to_value(bf).unwrap_or(Json::Null)
}

/// The stored `baseItem` for a `pivot.valueSettings` `baseItem` param.
fn preview_base_item(v: &Json) -> Json {
    match v.as_str() {
        Some(s) if !s.trim().is_empty() => match s.trim().to_ascii_lowercase().as_str() {
            "(previous)" => json!("(previous)"),
            "(next)" => json!("(next)"),
            _ => json!(s),
        },
        _ => Json::Null,
    }
}

fn preview_value_settings(info: &mut Json, params: &Json) {
    let Some(index) = params["index"].as_u64().map(|i| i as usize) else { return };
    let base_field = params.get("baseField").map(|v| preview_base_field(info, v));
    let Some(values) = info["values"].as_array_mut() else { return };
    let Some(entry) = values.get(index).cloned() else { return };
    let field = entry["field"].as_str().unwrap_or_default().to_string();
    let cur_func = entry["func"].as_str().unwrap_or("sum");
    let cur_name = entry["name"].as_str().unwrap_or("");
    let new_func = params["func"].as_str().map(str::to_owned);
    let new_show = params["showAs"].as_str().map(str::to_owned);
    let explicit_name = params["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
    let next_name = if let Some(n) = explicit_name {
        Some(n)
    } else if let Some(func) = new_func.as_deref()
        && is_auto_value_name(cur_name, cur_func, &field)
    {
        let cap = if func == "countNumbers" { "Count" } else { func_caption(func) };
        let base = format!("{cap} of {field}");
        let others: Vec<Json> = values.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, v)| v.clone()).collect();
        Some(unique_value_name(&others, &base))
    } else {
        None
    };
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
        if let Some(bf) = base_field {
            slot["baseField"] = bf;
        }
        if let Some(bi) = params.get("baseItem") {
            slot["baseItem"] = preview_base_item(bi);
        }
        // Modes without a base field or item drop them, as the engine does.
        let mode = show_as_from_key(slot["showAs"].as_str().unwrap_or("normal"));
        if !mode.uses_base_field() {
            slot["baseField"] = Json::Null;
        }
        if !mode.uses_base_item() {
            slot["baseItem"] = Json::Null;
        }
        if let Some(fmt) = params.get("numberFormat") {
            slot["numberFormat"] = match fmt.as_str().map(str::trim) {
                Some(s) if !s.is_empty() => json!(s),
                _ => Json::Null,
            };
        }
    }
}

/// Previews `pivot.group` as the engine applies it: the levels sharing the field's source column
/// are replaced, where the first of them stood, by one numeric-range level, one ungrouped level,
/// or one level per date grouping (`by` a key or an array of keys). Manual groups name item
/// labels the preview can't resolve and are left for the engine.
fn preview_group(info: &mut Json, params: &Json) {
    let Some(field) = params["field"].as_str() else { return };
    if params.get("groups").is_some() || params.get("items").is_some() {
        return;
    }
    let Some((area, pos)) = axis_entry_pos(info, field) else { return };
    let values_here = info["valuesOnRows"].as_bool().unwrap_or(false) == (area == "rows");
    let values_position = info["valuesPosition"].as_u64().map(|p| p as usize);
    let Some(arr) = info[area].as_array_mut() else { return };
    let template = arr[pos].clone();
    let source = template["field"].as_str().unwrap_or_default().to_string();
    let same = |e: &Json| e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(&source));
    let fresh = |caption: Json, group: &str, numeric: Json| {
        json!({
            "field": source, "caption": caption, "sort": template["sort"], "sortBy": null, "group": group,
            "numericGroup": numeric, "manualGroups": [], "numberFormat": null, "collapsed": [], "subtotal": null,
            "repeatLabels": false, "insertBlankRow": false,
        })
    };
    let numeric = ["start", "end", "step"].iter().any(|k| params.get(*k).is_some()) || params["by"].is_number();
    let ungroup = params["by"].as_str().and_then(date_group_from_key) == Some(PivotDateGroup::None);
    let replacement: Vec<Json> = if numeric {
        let step = params.get("step").unwrap_or(&params["by"]);
        vec![fresh(template["caption"].clone(), "none", json!({"start": params["start"], "end": params["end"], "step": step}))]
    } else if ungroup {
        let single = arr.iter().filter(|e| same(e)).count() == 1;
        let caption = if single && template["manualGroups"].as_array().is_none_or(Vec::is_empty) { template["caption"].clone() } else { Json::Null };
        vec![fresh(caption, "none", Json::Null)]
    } else {
        let by = params.get("by").cloned().unwrap_or_else(|| json!("months"));
        let Some(levels) = date_levels(&by).filter(|l| !l.is_empty()) else { return };
        let last = levels.len() - 1;
        levels
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let (key, label) = date_group_info(*g);
                fresh(if i < last { json!(label) } else { Json::Null }, key, Json::Null)
            })
            .collect()
    };
    let first = arr.iter().position(same).unwrap_or(pos);
    let kept = arr.iter().filter(|e| !same(e)).count();
    let new_values_position = values_position.and_then(|vp| {
        let kept_before = arr.iter().take(vp).filter(|e| !same(e)).count();
        let at = if vp <= first { kept_before } else { kept_before + replacement.len() };
        (at < kept + replacement.len()).then_some(at)
    });
    arr.retain(|e| !same(e));
    arr.splice(first..first, replacement);
    if values_here && values_position.is_some() {
        info["valuesPosition"] = new_values_position.map_or(Json::Null, |p| json!(p));
    }
}

fn preview_axis_prop(info: &mut Json, params: &Json, prop: &str, param_key: &str) {
    let Some(field) = params["field"].as_str() else { return };
    let Some(val) = params.get(param_key).cloned() else { return };
    if let Some(entry) = axis_entry_mut(info, field) {
        entry[prop] = val;
    }
}

fn preview_subtotals(info: &mut Json, params: &Json) {
    if let Some(field) = params["field"].as_str() {
        let setting = match params.get("subtotal") {
            Some(Json::Bool(b)) => Json::Bool(*b),
            Some(Json::Null) => Json::Null,
            Some(_) => return,
            None => match params["mode"].as_str().map(str::to_ascii_lowercase).as_deref() {
                Some("none" | "off") => Json::Bool(false),
                Some("auto" | "on" | "top" | "bottom") => Json::Bool(true),
                Some("default") | None => Json::Null,
                Some(_) => return,
            },
        };
        if let Some(entry) = axis_entry_mut(info, field) {
            entry["subtotal"] = setting;
        }
        return;
    }
    let sub_mode = match params["mode"].as_str().map(str::to_ascii_lowercase).as_deref() {
        Some("none" | "off") => "none",
        Some("bottom") => "bottom",
        Some("top") | None => {
            if info["layout"].as_str() == Some("tabular") {
                "bottom"
            } else {
                "top"
            }
        }
        Some(_) => return,
    };
    info["subtotals"] = json!(sub_mode);
    for area in ["rows", "columns"] {
        if let Some(arr) = info[area].as_array_mut() {
            for entry in arr.iter_mut() {
                entry["subtotal"] = Json::Null;
            }
        }
    }
}

fn recompute_field_areas(info: &mut Json) {
    let in_axis = |name: &str| {
        ["rows", "columns"].iter().any(|area| {
            info[*area].as_array().is_some_and(|arr| arr.iter().any(|e| e["field"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(name))))
        })
    };
    let has = |area: &str, name: &str| {
        info[area].as_array().is_some_and(|arr| {
            arr.iter().any(|entry| {
                (area != "filters" || (entry["report"].as_bool() != Some(false) && !in_axis(name)))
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
        "pivot.group" => preview_group(info, params),
        "pivot.subtotals" => preview_subtotals(info, params),
        _ => return,
    }
    recompute_field_areas(info);
}

#[cfg(test)]
mod tests {
    use super::{DeferredLayout, json};
    use gridcraft_engine::Session;

    fn sample_info() -> serde_json::Value {
        json!({
            "id": 1,
            "name": "P",
            "fields": [
                {"name": "Region", "numeric": false, "date": false, "areas": ["rows"]},
                {"name": "Quarter", "numeric": false, "date": false, "areas": []},
                {"name": "Sales", "numeric": true, "date": false, "areas": ["values"]},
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
        assert!(!defer.sync(1, 5, 1, &base));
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

    #[test]
    fn preview_matches_engine_for_values_chip_offset_and_filters() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute(
            "range.setValues",
            json!({"range": "A1", "values": [
                ["Region", "Quarter", "Store", "Sales", "Units"],
                ["East", "Q1", "A", 100, 10],
                ["West", "Q2", "B", 200, 20],
            ]}),
        )
        .unwrap();
        s.execute(
            "insert.pivotTable",
            json!({"source": "Sheet1!A1:E3", "destination": "Sheet1!G3", "rows": ["Region", "Store"], "values": ["Sales", "Units"]}),
        )
        .unwrap();
        s.execute("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "rows", "panePosition": 1})).unwrap();
        s.execute("pivot.filter", json!({"field": "Region", "selected": ["East"]})).unwrap();

        let base = s.run("pivot.fields", json!({})).unwrap();
        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        assert!(!defer.sync(1, 1, 1, &base));

        let ops: Vec<(&'static str, serde_json::Value)> = vec![
            // Insert after Σ Values (marker=1, panePosition=2 -> storage index 1, marker stays 1).
            ("pivot.addField", json!({"field": "Quarter", "area": "rows", "panePosition": 2})),
            // Add a field that is already in Rows into Values: must stay in Rows too.
            ("pivot.addField", json!({"field": "Region", "area": "values"})),
            // Move Region from Rows to Columns: must keep its selected item filter intact.
            ("pivot.moveField", json!({"index": 0, "from": "rows", "to": "columns", "panePosition": 0})),
            // Insert before Σ Values (after Region left rows, marker shifted to 0, rows=[Quarter, Store]).
            ("pivot.moveField", json!({"index": 1, "from": "rows", "to": "rows", "panePosition": 0})),
        ];
        for (cmd, params) in &ops {
            defer.queue(&base, cmd, params.clone());
            s.execute(cmd, params.clone()).unwrap();
        }

        let expected = s.run("pivot.fields", json!({})).unwrap();
        let preview = defer.active_info(&base);
        let field_names = |v: &serde_json::Value, key: &str| -> Vec<String> {
            v[key].as_array().unwrap().iter().map(|e| e["field"].as_str().unwrap().to_string()).collect()
        };
        assert_eq!(field_names(preview, "rows"), field_names(&expected, "rows"));
        assert_eq!(field_names(preview, "columns"), field_names(&expected, "columns"));
        assert_eq!(field_names(preview, "values"), field_names(&expected, "values"));
        assert_eq!(preview["valuesOnRows"], expected["valuesOnRows"]);
        assert_eq!(preview["valuesPosition"], expected["valuesPosition"]);
        assert_eq!(preview["filters"], expected["filters"]);
        let areas = |v: &serde_json::Value| -> Vec<(String, serde_json::Value)> {
            v["fields"].as_array().unwrap().iter().map(|f| (f["name"].as_str().unwrap().into(), f["areas"].clone())).collect()
        };
        assert_eq!(areas(preview), areas(&expected));
    }

    #[test]
    fn sync_preserves_staged_edits_on_unrelated_revisions_and_warns_on_layout_change() {
        let mut base = sample_info();
        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        assert!(!defer.sync(1, 5, 1, &base));
        defer.queue(&base, "pivot.addField", json!({"pivot": "P", "field": "Quarter", "area": "columns"}));

        // Unrelated revision (e.g. cell edit or filter selection toggle): layout signature unchanged.
        base["filters"] = json!([{"field": "Region", "selected": ["East"], "report": false}]);
        assert!(!defer.sync(1, 6, 1, &base), "unrelated revision must not discard staged edits");
        assert_eq!(defer.staged_count(), 1);
        assert_eq!(defer.active_info(&base)["columns"][0]["field"], "Quarter");
        assert_eq!(defer.active_info(&base)["filters"][0]["selected"], json!(["East"]));

        // External layout change: must clear staged edits and return true so UI warns the user.
        base["rows"] = json!([]);
        assert!(defer.sync(1, 7, 1, &base), "external layout change must report discard");
        assert!(!defer.has_pending());
    }

    #[test]
    fn preview_value_settings_tracks_custom_name_and_number_format() {
        let base = sample_info();
        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        assert!(!defer.sync(1, 5, 1, &base));
        defer.queue(
            &base,
            "pivot.valueSettings",
            json!({"pivot": 1, "index": 0, "func": "average", "showAs": "percentOfGrandTotal", "name": "My Avg", "numberFormat": "0.0%"}),
        );
        let shown = &defer.active_info(&base)["values"][0];
        assert_eq!(shown["func"], "average");
        assert_eq!(shown["showAs"], "percentOfGrandTotal");
        assert_eq!(shown["name"], "My Avg");
        assert_eq!(shown["numberFormat"], "0.0%");

        // Re-confirming with the same custom caption (name omitted) must preserve "My Avg" and clear numberFormat on null.
        defer.queue(&base, "pivot.valueSettings", json!({"pivot": 1, "index": 0, "func": "max", "showAs": "normal", "numberFormat": null}));
        let shown = &defer.active_info(&base)["values"][0];
        assert_eq!(shown["func"], "max");
        assert_eq!(shown["name"], "My Avg", "custom caption must not be overwritten by auto-caption");
        assert!(shown["numberFormat"].is_null());
    }

    #[test]
    fn preview_matches_engine_for_columns_values_position_and_per_field_subtotals() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute(
            "range.setValues",
            json!({"range": "A1", "values": [
                ["Region", "Quarter", "Store", "Sales", "Units"],
                ["East", "Q1", "A", 100, 10],
                ["West", "Q2", "B", 200, 20],
            ]}),
        )
        .unwrap();
        s.execute(
            "insert.pivotTable",
            json!({"source": "Sheet1!A1:E3", "destination": "Sheet1!G3", "rows": ["Store"], "columns": ["Region"], "values": ["Sales", "Units"]}),
        )
        .unwrap();

        let base = s.run("pivot.fields", json!({})).unwrap();
        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        assert!(!defer.sync(1, 1, 1, &base));

        let ops: Vec<(&'static str, serde_json::Value)> = vec![
            // Move Σ Values to position 0 in Columns ([Σ Values, Region]).
            ("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "columns", "panePosition": 0})),
            // Insert Quarter after Σ Values in Columns (marker=0, panePosition=2 -> storage index 1, marker stays 0).
            ("pivot.addField", json!({"field": "Quarter", "area": "columns", "panePosition": 2})),
            // Move Σ Values between Region and Quarter (panePosition=1 -> [Region, Σ Values, Quarter]).
            ("pivot.moveField", json!({"field": "Σ Values", "from": "columns", "to": "columns", "panePosition": 1})),
            // Toggle per-field subtotal on Region.
            ("pivot.subtotals", json!({"field": "Region", "subtotal": false})),
        ];
        for (cmd, params) in &ops {
            defer.queue(&base, cmd, params.clone());
            s.execute(cmd, params.clone()).unwrap();
        }

        let expected = s.run("pivot.fields", json!({})).unwrap();
        let preview = defer.active_info(&base);
        let field_names = |v: &serde_json::Value, key: &str| -> Vec<String> {
            v[key].as_array().unwrap().iter().map(|e| e["field"].as_str().unwrap().to_string()).collect()
        };
        assert_eq!(field_names(preview, "columns"), field_names(&expected, "columns"));
        assert_eq!(preview["valuesOnRows"], expected["valuesOnRows"]);
        assert_eq!(preview["valuesPosition"], expected["valuesPosition"]);
        assert_eq!(preview["columns"][0]["subtotal"], expected["columns"][0]["subtotal"]);
        assert_eq!(preview["columns"][0]["subtotal"], json!(false));
    }

    #[test]
    fn preview_matches_engine_for_captioned_and_multi_level_grouped_axis_chips() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute(
            "range.setValues",
            json!({"range": "A1", "values": [
                ["Date", "Region", "Sales"],
                [45658, "East", 100],
                [45748, "West", 200],
            ]}),
        )
        .unwrap();
        s.execute(
            "insert.pivotTable",
            json!({"source": "Sheet1!A1:C3", "destination": "Sheet1!E3", "rows": ["Date", "Region"], "values": ["Sales"]}),
        )
        .unwrap();
        s.execute("pivot.group", json!({"field": "Date", "by": ["years", "quarters", "months"]})).unwrap();
        s.execute("pivot.group", json!({"field": "Region", "items": ["East"], "name": "Coastal", "keepDetail": true})).unwrap();

        let base = s.run("pivot.fields", json!({})).unwrap();
        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        assert!(!defer.sync(1, 1, 1, &base));

        let ops: Vec<(&'static str, serde_json::Value)> = vec![
            ("pivot.subtotals", json!({"field": "Years", "subtotal": false})),
            ("pivot.sort", json!({"field": "Quarters", "order": "desc"})),
            ("pivot.subtotals", json!({"field": "Date", "subtotal": false})),
            ("pivot.subtotals", json!({"field": "Region2", "subtotal": false})),
        ];
        for (cmd, params) in &ops {
            defer.queue(&base, cmd, params.clone());
            s.execute(cmd, params.clone()).unwrap();
        }

        let expected = s.run("pivot.fields", json!({})).unwrap();
        let preview = defer.active_info(&base);
        for i in 0..5 {
            assert_eq!(preview["rows"][i]["subtotal"], expected["rows"][i]["subtotal"], "row {i} subtotal mismatch");
            assert_eq!(preview["rows"][i]["sort"], expected["rows"][i]["sort"], "row {i} sort mismatch");
        }
        assert_eq!(preview["rows"][0]["subtotal"], json!(false));
        assert_eq!(preview["rows"][1]["subtotal"], json!(null));
        assert_eq!(preview["rows"][1]["sort"], json!("desc"));
        assert_eq!(preview["rows"][2]["subtotal"], json!(false));
        assert_eq!(preview["rows"][3]["subtotal"], json!(false));
        assert_eq!(preview["rows"][4]["subtotal"], json!(null));
    }

    #[test]
    fn preview_cross_axis_tier_lookup_prefers_uncaptioned_columns_field() {
        let mut s = Session::new();
        s.new_workbook();
        s.execute(
            "range.setValues",
            json!({"range": "A1", "values": [
                ["Date", "Sales"],
                [45658, 100],
                [45748, 200],
            ]}),
        )
        .unwrap();
        s.execute("insert.pivotTable", json!({"source": "Sheet1!A1:B3", "destination": "Sheet1!D3", "rows": ["Date"], "values": ["Sales"]})).unwrap();
        s.execute("pivot.group", json!({"field": "Date", "by": ["years", "months"]})).unwrap();
        // Move uncaptioned Date (Months) to Columns so Rows has captioned "Years" (source_col: "Date")
        // and Columns has uncaptioned "Date" (caption: None, source_col: "Date").
        s.execute("pivot.moveField", json!({"from": "rows", "to": "columns", "index": 1, "position": 0})).unwrap();

        let base = s.run("pivot.fields", json!({})).unwrap();
        assert_eq!(base["rows"][0]["caption"], json!("Years"));
        assert_eq!(base["columns"][0]["field"], json!("Date"));
        assert_eq!(base["columns"][0]["caption"], json!(null));

        let mut defer = DeferredLayout { enabled: true, ..Default::default() };
        assert!(!defer.sync(1, 1, 1, &base));

        let ops: Vec<(&'static str, serde_json::Value)> =
            vec![("pivot.subtotals", json!({"field": "Date", "subtotal": false})), ("pivot.sort", json!({"field": "Date", "order": "desc"}))];
        for (cmd, params) in &ops {
            defer.queue(&base, cmd, params.clone());
            s.execute(cmd, params.clone()).unwrap();
        }

        let expected = s.run("pivot.fields", json!({})).unwrap();
        let preview = defer.active_info(&base);
        // Columns uncaptioned Date must be mutated; Rows captioned Years must remain untouched.
        assert_eq!(preview["columns"][0]["subtotal"], expected["columns"][0]["subtotal"]);
        assert_eq!(preview["columns"][0]["subtotal"], json!(false));
        assert_eq!(preview["columns"][0]["sort"], expected["columns"][0]["sort"]);
        assert_eq!(preview["columns"][0]["sort"], json!("desc"));
        assert_eq!(preview["rows"][0]["subtotal"], expected["rows"][0]["subtotal"]);
        assert_eq!(preview["rows"][0]["subtotal"], json!(null));
        assert_eq!(preview["rows"][0]["sort"], expected["rows"][0]["sort"]);
        assert_ne!(preview["rows"][0]["sort"], json!("desc"));
    }
}
