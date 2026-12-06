//! The PivotTable Fields task pane: shown on the right when the active cell is in a pivot
//! report. Fields can be dragged or placed using menus. Everything runs `pivot.*` commands.

use egui::{Ui, vec2};
use serde_json::{Value as Json, json};

use crate::SheetApp;
use crate::i18n;
use crate::theme::{self, Tokens};

mod deferred;
mod field_layout;
pub use deferred::DeferredLayout;
use field_layout::FieldLayout;

/// Whether the active cell is inside a pivot report (so the pane should show).
pub fn active_pivot(app: &SheetApp) -> Option<String> {
    let d = app.session.active()?;
    let sh = d.wb.active()?;
    let a = d.selection.active;
    sh.pivots.iter().find(|p| p.last_range.is_some_and(|r| r.contains(a)) || p.anchor == a).map(|p| p.name.clone())
}

pub(super) fn dispatch_layout(app: &mut SheetApp, base_info: &Json, command: &'static str, params: Json) {
    if app.grid.pivot_defer.enabled {
        app.grid.pivot_defer.queue(base_info, command, params);
    } else {
        app.run_or_alert(command, params);
    }
}

/// Returns the active deferred preview JSON for `pivot_id` when "Defer Layout Update"
/// is enabled and targeting the active document and PivotTable.
pub(crate) fn deferred_info(app: &SheetApp, pivot_id: u32) -> Option<&Json> {
    let doc = app.session.active()?;
    app.grid.pivot_defer.preview_for(doc.uid, pivot_id)
}

/// Stages a layout command into `DeferredLayout` when "Defer Layout Update" is enabled,
/// returning `true` if queued (so the caller skips running it live).
pub(crate) fn queue_deferred_command(app: &mut SheetApp, command: &'static str, params: Json) -> bool {
    if !app.grid.pivot_defer.enabled {
        return false;
    }
    let Some((doc_uid, revision, pivot_id, pivot_name)) = app.session.active().and_then(|doc| {
        let sh = doc.wb.active()?;
        let pt = params
            .get("pivot")
            .and_then(Json::as_u64)
            .and_then(|id| sh.pivots.iter().find(|p| u64::from(p.id) == id))
            .or_else(|| params.get("pivot").and_then(Json::as_str).and_then(|name| sh.pivots.iter().find(|p| p.name.eq_ignore_ascii_case(name))))
            .or_else(|| crate::ribbon::selected_pivot(app))
            .or_else(|| sh.pivots.last())?;
        Some((doc.uid, doc.revision, pt.id, pt.name.clone()))
    }) else {
        return false;
    };
    let key = (doc_uid, revision, pivot_name.clone());
    if app.grid.pivot_fields.as_ref().is_none_or(|(k, _)| *k != key) {
        let Ok(info) = app.session.run("pivot.fields", json!({"pivot": pivot_name})) else {
            return false;
        };
        app.grid.pivot_fields = Some((key, info));
    }
    let Some((_, base_info)) = app.grid.pivot_fields.clone() else {
        return false;
    };
    app.grid.pivot_defer.sync(doc_uid, revision, pivot_id, &base_info);
    app.grid.pivot_defer.queue(&base_info, command, params);
    true
}

/// Draws the PivotTable Fields pane: add/remove fields, search, move them between areas, sort/group/value settings, refresh, calculated field, report layout, and deferred layout updates.
pub fn show(app: &mut SheetApp, ui: &mut Ui) {
    let Some(name) = active_pivot(app) else { return };
    let t = Tokens::get(ui.ctx());
    let lang = i18n::current(ui.ctx());
    let Some(key) = app.session.active().map(|d| (d.uid, d.revision, name.clone())) else { return };
    if app.grid.pivot_fields.as_ref().is_none_or(|(k, _)| *k != key) {
        let info = match app.session.run("pivot.fields", json!({"pivot": name})) {
            Ok(v) => v,
            Err(_) => return,
        };
        app.grid.pivot_fields = Some((key, info));
    }
    let Some((_, base_info)) = app.grid.pivot_fields.clone() else { return };
    let Some(pivot_id) = base_info["id"].as_u64().and_then(|id| u32::try_from(id).ok()) else { return };
    let Some((doc_uid, revision, active_sheet)) = app.session.active().map(|d| (d.uid, d.revision, d.wb.active_sheet())) else { return };
    if app.grid.pivot_defer.sync(doc_uid, revision, pivot_id, &base_info) {
        app.toast = Some((lang.tr("Staged PivotTable layout changes were discarded because the PivotTable layout changed.").into(), crate::now_ms()));
    }
    let info = app.grid.pivot_defer.active_info(&base_info).clone();
    let staged = app.grid.pivot_defer.staged_count();
    let drag_id = egui::Id::unique(("pivot_fields_drag", doc_uid, revision, active_sheet, pivot_id, staged));
    let search_id = egui::Id::unique(("pivot_pane_search", app.session.active_window(), doc_uid, pivot_id));
    let layout = FieldLayout::new(&name, &info, drag_id);
    egui::Panel::right("pivot_pane")
        .default_size(280.0)
        .resizable(true)
        .frame(egui::Frame::NONE.fill(t.ribbon).inner_margin(egui::Margin::symmetric(10, 6)))
        .show(ui, |ui| {
            pane_header(app, ui, t, lang);
            let fields_max_h = (ui.available_height() * 0.42).clamp(80.0, 210.0);
            egui::ScrollArea::vertical().id_salt("pv_pane_scroll").auto_shrink([false, false]).show(ui, |ui| {
                ui.label(egui::RichText::new(lang.tr("Choose fields to add to report:")).small().color(t.text_dim));
                let query = search_bar(ui, search_id, t, lang);
                field_list(app, ui, &layout, pivot_id, &query, fields_max_h);
                ui.separator();
                ui.label(egui::RichText::new(lang.tr("Drag fields or use their menus to arrange the report:")).small().color(t.text_dim));
                layout.show_wells(app, ui);
                ui.separator();
                footer_actions(app, ui, &name, &info, lang);
                ui.add_space(4.0);
                defer_bar(app, ui, lang);
            });
        });
}

fn pane_header(app: &mut SheetApp, ui: &mut Ui, t: Tokens, lang: i18n::Language) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(lang.tr("PivotTable Fields")).font(theme::ui_bold(15.0)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close = crate::widgets::icon_button(ui, crate::icons::Icon::Close, t.text_dim, "Close", vec2(22.0, 22.0))
                .accessible_name(lang.tr("Close PivotTable Fields"));
            if close.clicked() {
                crate::ribbon::set_field_list_enabled(app, ui.ctx(), false);
            }
        });
    });
}

fn search_bar(ui: &mut Ui, search_id: egui::Id, t: Tokens, lang: i18n::Language) -> String {
    let mut search = ui.data(|data| data.get_temp::<String>(search_id)).unwrap_or_default();
    let before = search.clone();
    ui.horizontal(|ui| {
        let clear_space = if search.is_empty() { 0.0 } else { 24.0 };
        let width = (ui.available_width() - clear_space).max(60.0);
        ui.add(egui::TextEdit::singleline(&mut search).hint_text(lang.tr("Search")).desired_width(width)).accessible_name(lang.tr("Search fields"));
        if !search.is_empty() {
            let clear = crate::widgets::icon_button(ui, crate::icons::Icon::Close, t.text_dim, "Clear search", vec2(20.0, 20.0))
                .accessible_name(lang.tr("Clear search"));
            if clear.clicked() {
                search.clear();
            }
        }
    });
    if search != before {
        ui.data_mut(|data| data.insert_temp(search_id, search.clone()));
    }
    search.trim().to_lowercase()
}

fn field_list(app: &mut SheetApp, ui: &mut Ui, layout: &FieldLayout<'_>, pivot_id: u32, query: &str, max_height: f32) {
    let lang = i18n::current(ui.ctx());
    let name = layout.pivot();
    let info = layout.info();
    egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, true]).id_salt("pv_fields").show(ui, |ui| {
        let mut shown = 0usize;
        for f in layout.fields() {
            let Some(fname) = f["name"].as_str() else { continue };
            if !query.is_empty() && !fname.to_lowercase().contains(query) {
                continue;
            }
            shown += 1;
            let mut on = f["areas"].as_array().is_some_and(|a| !a.is_empty());
            let numeric = f["numeric"].as_bool().unwrap_or(false);
            let date = f["date"].as_bool().unwrap_or(false);
            let calculated = f["calculated"].as_bool() == Some(true);
            let r = ui
                .horizontal(|ui| {
                    if !calculated {
                        field_filter_button(app, ui, pivot_id, fname, &info["filters"]);
                    }
                    layout.add_menu(app, ui, fname, calculated);
                    ui.checkbox(&mut on, egui::RichText::new(fname).font(theme::ui_font(13.0)))
                })
                .inner;
            layout.drag_list_field(ui, &r, fname, calculated);
            if r.changed() {
                if on {
                    let area = if numeric && !date { "values" } else { "rows" };
                    dispatch_layout(app, info, "pivot.addField", json!({"pivot": name, "field": fname, "area": area}));
                } else {
                    dispatch_layout(app, info, "pivot.removeField", json!({"pivot": name, "field": fname}));
                }
            }
            let samples: Vec<&str> = f["samples"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            r.on_hover_text(samples.join(", "));
        }
        if !query.is_empty() && shown == 0 {
            ui.label(egui::RichText::new(lang.tr("No matching fields")).italics());
        }
    });
}

fn footer_actions(app: &mut SheetApp, ui: &mut Ui, name: &str, info: &Json, lang: i18n::Language) {
    ui.horizontal_wrapped(|ui| {
        if ui.button(lang.tr("Refresh")).clicked() {
            app.run_or_alert("pivot.refresh", json!({"pivot": name}));
        }
        if ui.button(lang.tr("Calculated Field…")).clicked() {
            app.run_or_alert("pivot.calculatedField", json!({"pivot": name}));
        }
        let current_layout = info["layout"].as_str().unwrap_or("compact");
        let layout_label = match current_layout {
            "outline" => "Outline",
            "tabular" => "Tabular",
            _ => "Compact",
        };
        egui::ComboBox::from_id_salt("pv_layout")
            .selected_text(lang.tr(layout_label))
            .show_ui(ui, |ui| {
                for (l, v) in [("Compact", "compact"), ("Outline", "outline"), ("Tabular", "tabular")] {
                    if ui.selectable_label(current_layout == v, lang.tr(l)).clicked() && current_layout != v {
                        app.run_or_alert("pivot.layout", json!({"pivot": name, "layout": v}));
                    }
                }
            })
            .response
            .on_hover_text(lang.tr("Report Layout"))
            .accessible_name(lang.tr("Report Layout"));
    });
}

fn defer_bar(app: &mut SheetApp, ui: &mut Ui, lang: i18n::Language) {
    ui.horizontal(|ui| {
        let mut defer = app.grid.pivot_defer.enabled;
        if ui.checkbox(&mut defer, lang.tr("Defer Layout Update")).changed() {
            app.grid.pivot_defer.enabled = defer;
            if !defer && app.grid.pivot_defer.has_pending() {
                DeferredLayout::flush(app);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can_update = app.grid.pivot_defer.enabled && app.grid.pivot_defer.has_pending();
            if ui.add_enabled(can_update, egui::Button::new(lang.tr("Update"))).clicked() {
                DeferredLayout::flush(app);
            }
        });
    });
}

fn field_filter_button(app: &mut SheetApp, ui: &mut Ui, pivot: u32, field: &str, filters: &Json) {
    let lang = i18n::current(ui.ctx());
    let active = filters.as_array().is_some_and(|filters| {
        filters.iter().any(|f| f["field"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(field)) && f["selected"].is_array())
    });
    let label = format!("{}: {field}", lang.tr(if active { "Filtered" } else { "Filter" }));
    let button = ui.add_sized(vec2(20.0, 20.0), egui::Button::new(()).selected(active));
    let icon = if active { crate::icons::Icon::Filter } else { crate::icons::Icon::Chevron };
    crate::icons::paint(ui.painter(), button.rect.shrink(3.0), icon, ui.visuals().text_color());
    let button = button.on_hover_text(&label).accessible_name(label);
    if button.clicked() {
        crate::pivot_filter::open(app, pivot, vec![field.to_owned()], button.rect);
    }
}
