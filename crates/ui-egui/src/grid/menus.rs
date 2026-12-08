use super::editor::popup_dismissed;
use super::geo::Geo;
use super::tables::filter_table;
use super::{
    CellRef, Drag, FillTag, FilterMenu, FilterMenuOwner, Pos2, RangeRef, Rect, Sense, Sheet, SheetApp, Stroke, Tokens, col_to_letters, json, pos2,
    vec2,
};

/// Drops the popup's pending checkbox edits, search and button ids.
fn forget_filter_menu(app: &mut SheetApp) {
    app.grid.filter_checks = None;
    app.grid.filter_search.clear();
    app.grid.filter_buttons.clear();
}

fn worksheet_filter_at(sh: &Sheet, header: CellRef) -> Option<RangeRef> {
    sh.autofilter.as_ref().map(|af| af.range).filter(|r| r.start.row == header.row && r.contains(header))
}

pub(crate) fn open_filter_menu(app: &mut SheetApp, sh: &Sheet, header: CellRef, at: Pos2) {
    let Some(d) = app.session.active() else { return };
    let owner = match filter_table(sh, header) {
        Some(t) => FilterMenuOwner::Table(t.uid.get()),
        None => {
            let Some(range) = worksheet_filter_at(sh, header) else { return };
            FilterMenuOwner::Worksheet(range)
        }
    };
    let menu = FilterMenu { header, at, home: (d.uid, sh.uid.get()), owner };
    if app.grid.filter_menu != Some(menu) {
        forget_filter_menu(app);
        app.grid.filter_menu = Some(menu);
    }
}

/// Draws the filter-header popup: sort, search/select-all, apply/clear, new-open search focus and dismissal.
/// Every action targets the filter that owned the header when the popup opened: a table's own
/// filter, or the worksheet AutoFilter.
pub(super) fn filter_menu(app: &mut SheetApp, ui: &mut egui::Ui, geo: &Geo, was_open: bool) {
    let Some(FilterMenu { header, at, home, owner }) = app.grid.filter_menu else { return };
    let col = header.col;
    let Some(d) = app.session.active() else { return };
    let wb = d.wb.clone();
    let si = wb.active_sheet();
    let Some(sh) = wb.sheet(si) else { return };
    // The active sheet can change before the first draw, e.g. in a batched keyboard input.
    if home != (d.uid, sh.uid.get()) {
        forget_filter_menu(app);
        app.grid.filter_menu = None;
        return;
    }
    let _ = geo;
    let table = filter_table(sh, header);
    let worksheet = worksheet_filter_at(sh, header);
    // Close before drawing buttons or consuming Enter if the header's owner changed.
    let owned = match table {
        Some(t) => owner == FilterMenuOwner::Table(t.uid.get()),
        None => worksheet.is_some_and(|range| owner == FilterMenuOwner::Worksheet(range)),
    };
    if !owned {
        forget_filter_menu(app);
        app.grid.filter_menu = None;
        return;
    }
    let sort_range = match table {
        Some(t) => t.autofilter_range(),
        None => worksheet,
    };
    let table_name = table.map(|t| t.name.as_str());
    let filter_owner = match table_name {
        Some(name) => gridcraft_engine::cmd::data::FilterOwner::Table(name),
        None => gridcraft_engine::cmd::data::FilterOwner::Worksheet,
    };
    // Enter is the menu's OK, as in Excel: taken before the search box (which would only drop its
    // focus) and the value checkboxes (which would toggle) see it. A focused button keeps it as its click.
    let on_button = ui.ctx().memory(|m| m.focused()).is_some_and(|f| app.grid.filter_buttons.contains(&f));
    let enter = !on_button && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    let mut close = false;
    let area = egui::Area::new(egui::Id::unique("filter_menu")).fixed_pos(at + vec2(-180.0, 10.0)).order(egui::Order::Foreground);
    let response = area.show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(230.0);
            let ascending = ui.button("↑  Sort Ascending");
            let descending = ui.button("↓  Sort Descending");
            if ascending.clicked() || descending.clicked() {
                // A filter with only its header has nothing to sort.
                if let Some(range) = sort_range.filter(|r| r.end.row > r.start.row) {
                    let order = if descending.clicked() { "desc" } else { "asc" };
                    let _ =
                        app.run("data.sort", json!({"range": range.a1(), "header": true, "keys": [{"column": col_to_letters(col), "order": order}]}));
                }
                close = true;
            }
            ui.separator();
            ui.label(egui::RichText::new("Filter").strong());
            let mut checks =
                app.grid.filter_checks.clone().unwrap_or_else(|| gridcraft_engine::cmd::data::filter_choices_for(&wb, si, filter_owner, col));
            // A search narrows the list; Select All and Apply then only cover the matches.
            let mut search = app.grid.filter_search.clone();
            let field = ui.add(egui::TextEdit::singleline(&mut search).hint_text("Search").desired_width(f32::INFINITY));
            if !was_open {
                field.request_focus();
            }
            let needle = search.trim().to_lowercase();
            let matches = |v: &str| needle.is_empty() || v.to_lowercase().contains(&needle);
            let all = checks.iter().filter(|c| matches(&c.label)).all(|c| c.checked);
            let mut all_new = all;
            let label = if needle.is_empty() { "(Select All)" } else { "(Select All Search Results)" };
            if ui.checkbox(&mut all_new, label).changed() {
                for c in checks.iter_mut().filter(|c| matches(&c.label)) {
                    c.checked = all_new;
                }
            }
            // Full width: shrunk to the longest value, the scroll bar sat mid-menu and the wheel only
            // worked over the values themselves (#432).
            egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                for c in checks.iter_mut().filter(|c| matches(&c.label)) {
                    ui.checkbox(&mut c.checked, c.label.as_str());
                }
            });
            app.grid.filter_checks = Some(checks.clone());
            app.grid.filter_search.clone_from(&search);
            let visible_checks: Vec<gridcraft_engine::cmd::data::FilterChoice> = checks
                .iter()
                .cloned()
                .map(|mut c| {
                    c.checked &= matches(&c.label);
                    c
                })
                .collect();
            ui.separator();
            ui.horizontal(|ui| {
                let clear = ui.button("Clear Filter");
                if clear.clicked() {
                    let _ = app.run("data.filterBy", json!({"column": col_to_letters(col), "clear": true, "table": table_name}));
                    close = true;
                }
                // Nothing checked would hide every row, so Enter (unlike a click on Apply) does nothing then.
                let any = visible_checks.iter().any(|c| c.checked);
                let apply = ui.button("Apply");
                app.grid.filter_buttons = vec![ascending.id, descending.id, clear.id, apply.id];
                if apply.clicked() || (enter && any) {
                    let mut merged = gridcraft_engine::cmd::data::filter_choices_selection_for(&wb, si, filter_owner, col, &visible_checks);
                    for c in &mut merged {
                        c.checked &= matches(&c.label);
                    }
                    let active_checks: Vec<_> = merged.iter().map(|c| (c, c.checked)).collect();
                    let mut p = gridcraft_engine::cmd::data::filter_choices_params(&col_to_letters(col), &active_checks);
                    p["table"] = json!(table_name);
                    let _ = app.run("data.filterBy", p);
                    close = true;
                }
            });
        });
    });
    if close || popup_dismissed(&response.response, was_open) {
        forget_filter_menu(app);
        app.grid.filter_menu = None;
    }
}

/// Draws and dispatches the cell context menu (dedicated PivotTable menu inside a PivotTable
/// report, else standard worksheet menu); closes on Esc or an outside press.
pub(super) fn context_menu(app: &mut SheetApp, ui: &mut egui::Ui) {
    let Some(at) = app.grid.context_menu else { return };
    if let Some(pv) = pivot_menu_context(app, ui.ctx()) {
        pivot_context_menu(app, ui, at, pv);
        return;
    }
    let mut close = false;
    let resp = egui::Area::new(egui::Id::unique("cell_context")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(200.0);
            let insert_copied = insert_copied_item(app);
            // On a cell with a link Excel offers to edit, open or remove it (#2120).
            let link =
                app.session.active().and_then(|d| d.wb.active().and_then(|sh| sh.hyperlinks.get(&d.selection.active)).map(|l| l.target.clone()));
            let mut items: Vec<(&str, &str)> = vec![
                ("Cut", "edit.cut"),
                ("Copy", "edit.copy"),
                ("Paste", "edit.paste"),
                ("Paste Special…", "ui:pasteSpecial"),
                ("Paste Data…", "ui:pasteData"),
                ("-", ""),
                ("Insert…", "ui:insertCells"),
                ("Delete…", "ui:deleteCells"),
                ("Clear Contents", "edit.clearContents"),
                ("-", ""),
                ("Filter by Selected Cell's Value", "ui:filterValue"),
                ("Sort A to Z", "data.sortAscending"),
                ("Sort Z to A", "data.sortDescending"),
                ("-", ""),
                ("New Comment", "ui:newComment"),
                ("New Note", "ui:newNote"),
                ("-", ""),
                ("Format Cells…", "ui:formatCells"),
                ("Pick From Drop-down List…", "ui:pickList"),
                ("Define Name…", "ui:defineName"),
                ("Link…", "ui:insertLink"),
            ];
            if let Some(item) = insert_copied
                && let Some(i) = items.iter().position(|(_, id)| *id == "ui:insertCells")
            {
                items.insert(i + 1, item);
            }
            if link.is_some()
                && let Some(i) = items.iter().position(|(_, id)| *id == "ui:insertLink")
            {
                items.splice(
                    i..=i,
                    [("Edit Hyperlink…", "ui:insertLink"), ("Open Hyperlink", "ui:openLink"), ("Remove Hyperlink", "edit.clearHyperlinks")],
                );
            }
            let lang = crate::i18n::current(ui.ctx());
            for (label, id) in items {
                if label == "-" {
                    ui.separator();
                    continue;
                }
                if ui.add(egui::Button::new(lang.tr(label)).frame_when_inactive(false).min_size(vec2(190.0, 20.0))).clicked() {
                    close = true;
                    match id {
                        "ui:pasteSpecial" => app.open_dialog("pasteSpecial", json!({})),
                        "ui:pasteData" => {
                            // Where Paste pastes: the selection's top-left cell.
                            let at = app.session.active().map(|d| d.selection.current().start.a1());
                            app.open_dialog("fromClipboard", json!({"at": at}));
                        }
                        "ui:insertPaste" => app.open_dialog("insertPaste", json!({})),
                        "ui:insertCells" => app.open_dialog("insertCells", json!({})),
                        "ui:deleteCells" => app.open_dialog("deleteCells", json!({})),
                        "ui:formatCells" => app.open_dialog("formatCells", json!({})),
                        "ui:newComment" => app.open_dialog("comment", json!({"threaded": true})),
                        "ui:newNote" => app.open_dialog("comment", json!({"threaded": false})),
                        "ui:defineName" => app.open_dialog("defineName", json!({})),
                        "ui:insertLink" => app.open_dialog("insertLink", json!({})),
                        "ui:openLink" => {
                            if let Some(target) = &link {
                                super::interact::follow_link(app, target);
                            }
                        }
                        "ui:pickList" => app.open_dialog("pickList", json!({})),
                        "ui:filterValue" => {
                            if let Some(d) = app.session.active()
                                && let Some(sh) = d.wb.active()
                            {
                                let a = d.selection.active;
                                let column = col_to_letters(a.col);
                                let params = gridcraft_engine::cmd::data::filter_by_cell_params(&d.wb, sh, a, &column);
                                let for_table = |t: &str| {
                                    let mut p = params.clone();
                                    p["table"] = json!(t);
                                    p
                                };
                                if let Some(t) = sh.table_at(a).filter(|t| t.filter_button && t.header_row) {
                                    app.run_or_alert("data.filterBy", for_table(&t.name));
                                } else if sh.autofilter.is_some() {
                                    app.run_or_alert("data.filterBy", params.clone());
                                } else {
                                    let table = sh.table_at(a).filter(|t| t.header_row).map(|t| for_table(&t.name));
                                    let step = gridcraft_engine::find_command("data.filterBy").map_or(label, |c| c.label);
                                    let result = app.session.grouped(step, |s| {
                                        let _ = s.execute("data.filter", json!({}));
                                        s.execute("data.filterBy", table.unwrap_or(params))
                                    });
                                    app.after_engine();
                                    if let Err(e) = result {
                                        app.alert(e.to_string());
                                    }
                                }
                            }
                        }
                        "edit.copy" | "edit.cut" => {
                            app.copy_to_clipboard(ui.ctx(), id);
                        }
                        "edit.paste" => app.paste_from_clipboard(),
                        other => app.run_or_alert(other, json!({})),
                    }
                }
            }
        });
    });
    dismiss_context_menu(app, ui, &resp.response, close, &[]);
}

fn dismiss_context_menu(app: &mut SheetApp, ui: &egui::Ui, menu_resp: &egui::Response, close: bool, submenu_rects: &[egui::Rect]) {
    // A quick right-click presses and releases in one frame, and the menu's corner snaps to the
    // nearest physical pixel, which can put the pointer just outside it: that press opened the
    // menu, so it doesn't count as a click elsewhere.
    let opened_now = app.grid.context_menu_frame == ui.ctx().cumulative_frame_nr();
    let inside_submenu = |p: Pos2| submenu_rects.iter().any(|r| r.contains(p));
    if close
        || crate::framework::escape_pressed(ui.ctx())
        || (!opened_now
            && ui.input(|i| i.pointer.any_pressed())
            && !menu_resp.contains_pointer()
            && !menu_resp.hovered()
            && !submenu_rects.iter().any(|r| ui.rect_contains_pointer(*r))
            && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !menu_resp.rect.contains(p) && !inside_submenu(p)))
    {
        app.grid.context_menu = None;
    }
}

struct PivotMenuCtx {
    pivot_id: u32,
    axis_field: Option<String>,
    direct_axis: bool,
    axis_grouped: bool,
    can_expand_field: bool,
    toggle: Option<(String, String, bool)>,
    value_index: Option<usize>,
    value_calculated: bool,
    value_has_base_item: bool,
    remove_target: Option<(String, &'static str, Option<usize>)>,
    show_details: bool,
    field_list_shown: bool,
}
struct PivotMenuLayout {
    area: RangeRef,
    body: u32,
    first_data_row: u32,
    col_first_level: u32,
    compact: bool,
    on_rows: bool,
    label_cols: u32,
    values_at: usize,
    col_values_at: Option<usize>,
    is_grand_row: bool,
    is_subtotal_row: bool,
    is_grand_col: bool,
}

impl PivotMenuLayout {
    fn for_cell(sh: &Sheet, pt: &gridcraft_engine::model::PivotTable, area: RangeRef, at: CellRef) -> Self {
        use gridcraft_engine::model::{PivotColRole, PivotLayout, PivotRowRole};

        let axes = |field: &str| pt.rows.iter().chain(&pt.columns).any(|axis| axis.source_col.eq_ignore_ascii_case(field));
        let filter_rows = pt.filters.iter().filter(|f| !f.hidden && !axes(&f.source_col)).count() as u32;
        let fallback_body = area.start.row + filter_rows + u32::from(filter_rows > 0);
        let sl = pt.style_grid.0.as_deref();
        let body = sl.and_then(|s| s.body_range).map_or(fallback_body, |r| r.start.row);
        let body_col = sl.and_then(|s| s.body_range).map_or(area.start.col, |r| r.start.col);
        let compact = pt.layout == PivotLayout::Compact;
        let on_rows = pt.values_on_rows && pt.values.len() > 1;
        let row_levels = pt.rows.len() as u32 + u32::from(on_rows);
        let label_cols = sl.map_or_else(
            || {
                if row_levels == 0 {
                    0
                } else if compact {
                    1
                } else {
                    row_levels
                }
            },
            |s| s.first_data_col,
        );
        let values_at = pt.values_position.unwrap_or(pt.rows.len()).min(pt.rows.len());
        let col_values_at =
            (!on_rows && pt.values.len() > 1 && !pt.columns.is_empty()).then(|| pt.values_position.unwrap_or(pt.columns.len()).min(pt.columns.len()));
        let col_first_level = body + u32::from(pt.show_headers);
        let first_data_row = sl.map_or_else(
            || {
                if !pt.columns.is_empty() {
                    col_first_level + pt.columns.len() as u32 + u32::from(col_values_at.is_some())
                } else {
                    let extra = u32::from(
                        !compact
                            && pt.show_headers
                            && (pt.values.len() == 1 && pt.classic_layout || pt.values.len() > 1 && !on_rows && pt.show_values_row),
                    );
                    body + extra + u32::from(pt.show_headers || !pt.values.is_empty())
                }
            },
            |s| body + s.first_data_row,
        );

        let grand_cap = pt.grand_total_caption.as_deref().unwrap_or("Grand Total");
        let is_grand_text = |txt: &str, multi_val: bool| {
            txt.eq_ignore_ascii_case(grand_cap) || (multi_val && pt.values.iter().any(|v| txt.eq_ignore_ascii_case(&format!("Total {}", v.name))))
        };
        let (is_grand_row, is_subtotal_row, gc_from_roles) = if let Some(sl) = sl {
            let r_role = at.row.checked_sub(first_data_row).and_then(|dr| sl.row_roles.get(dr as usize)).copied();
            let c_role = at.col.checked_sub(body_col + sl.first_data_col).and_then(|dc| sl.col_roles.get(dc as usize)).copied();
            (
                r_role == Some(PivotRowRole::GrandTotal),
                matches!(r_role, Some(PivotRowRole::Subtotal(_))),
                (!sl.col_roles.is_empty()).then_some(c_role == Some(PivotColRole::GrandTotal)),
            )
        } else {
            let gr = pt.grand_totals_cols
                && at.row >= first_data_row
                && cell_text_at(sh, CellRef::new(at.row, area.start.col)).is_some_and(|t| is_grand_text(t, on_rows));
            (gr, false, None)
        };
        let is_grand_col = gc_from_roles.unwrap_or_else(|| {
            pt.grand_totals_rows
                && !pt.columns.is_empty()
                && at.col >= area.start.col + label_cols
                && cell_text_at(sh, CellRef::new(col_first_level, at.col)).is_some_and(|t| is_grand_text(t, !on_rows && pt.values.len() > 1))
        });
        Self {
            area,
            body,
            first_data_row,
            col_first_level,
            compact,
            on_rows,
            label_cols,
            values_at,
            col_values_at,
            is_grand_row,
            is_subtotal_row,
            is_grand_col,
        }
    }

    fn is_grand_label(&self, at: CellRef) -> bool {
        (self.is_grand_row && at.col < self.area.start.col + self.label_cols) || (self.is_grand_col && at.row < self.first_data_row)
    }
}

fn cell_text_at(sh: &Sheet, cell: CellRef) -> Option<&str> {
    match sh.value_ref(cell) {
        Some(super::Value::Text(s)) => Some(&**s),
        _ => None,
    }
}

/// Matches a cell label to one of `pt.values`, allowing `"Total <v.name>"` or `"<item> <v.name>"`
/// on summary rows (longest name first so prefixes don't shadow longer names).
fn match_pivot_value_text(pt: &gridcraft_engine::model::PivotTable, txt: &str, allow_summary: bool) -> Option<usize> {
    if let Some(i) = pt.values.iter().position(|v| v.name.eq_ignore_ascii_case(txt)) {
        return Some(i);
    }
    if !allow_summary {
        return None;
    }
    let mut best: Option<(usize, usize)> = None;
    for (i, v) in pt.values.iter().enumerate() {
        let total = format!("Total {}", v.name);
        let suffix = format!(" {}", v.name);
        let matches_suffix = txt.len() > suffix.len()
            && txt.is_char_boundary(txt.len() - suffix.len())
            && txt[txt.len() - suffix.len()..].eq_ignore_ascii_case(&suffix);
        if (txt.eq_ignore_ascii_case(&total) || matches_suffix) && best.is_none_or(|(_, len)| v.name.len() > len) {
            best = Some((i, v.name.len()));
        }
    }
    best.map(|(i, _)| i)
}

fn find_axis_field_pos(pt: &gridcraft_engine::model::PivotTable, name: &str) -> Option<(&'static str, usize)> {
    let find_tier = |pred: fn(&gridcraft_engine::model::PivotField, &str) -> bool| {
        pt.rows
            .iter()
            .position(|f| pred(f, name))
            .map(|i| ("rows", i))
            .or_else(|| pt.columns.iter().position(|f| pred(f, name)).map(|i| ("columns", i)))
    };
    find_tier(|f, n| f.caption.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(n)))
        .or_else(|| find_tier(|f, n| f.caption.is_none() && f.source_col.eq_ignore_ascii_case(n)))
        .or_else(|| find_tier(|f, n| f.source_col.eq_ignore_ascii_case(n)))
}

fn pivot_axis_at_cell(
    sh: &Sheet,
    wb: &gridcraft_engine::model::Workbook,
    pt: &gridcraft_engine::model::PivotTable,
    lay: &PivotMenuLayout,
    at: CellRef,
) -> Option<(String, &'static str, usize)> {
    let row_header_row = (pt.show_headers && lay.first_data_row > lay.body).then(|| lay.first_data_row - 1);
    if !lay.is_grand_row && (at.row >= lay.first_data_row || Some(at.row) == row_header_row) {
        if lay.compact {
            if at.col == lay.area.start.col && !pt.rows.is_empty() {
                if Some(at.row) == row_header_row {
                    return Some((pt.rows[0].header().to_string(), "rows", 0));
                }
                let indent = wb.styles.get(sh.style_id(at)).align.indent as usize;
                let field_idx = if lay.on_rows {
                    let collapsed_val_row = indent < lay.values_at
                        && indent > 0
                        && cell_text_at(sh, at).is_some_and(|t| match_pivot_value_text(pt, t, lay.is_subtotal_row).is_some())
                        && pt.toggles.as_slice().iter().any(|t| t.collapsed && lay.area.start.row + t.row < at.row);
                    if indent == lay.values_at || collapsed_val_row {
                        None
                    } else if indent > lay.values_at {
                        Some(indent - 1)
                    } else {
                        Some(indent)
                    }
                } else {
                    Some(indent)
                };
                if let Some(i) = field_idx
                    && let Some(f) = pt.rows.get(i)
                {
                    return Some((f.header().to_string(), "rows", i));
                }
            }
        } else {
            for (i, f) in pt.rows.iter().enumerate() {
                let col = lay.area.start.col + i as u32 + u32::from(lay.on_rows && i >= lay.values_at);
                if at.col == col {
                    return Some((f.header().to_string(), "rows", i));
                }
            }
        }
    }
    // Column headers: when `show_headers` is true, `write_headers` places the caption row at `body`
    // and column levels (including `Σ Values` at `col_values_at`) starting at `col_first_level`.
    if !lay.is_grand_col && !pt.columns.is_empty() && at.col >= lay.area.start.col + lay.label_cols {
        if pt.show_headers && at.row == lay.body {
            return Some((pt.columns[0].header().to_string(), "columns", 0));
        }
        let col_levels = pt.columns.len() + usize::from(lay.col_values_at.is_some());
        if at.row >= lay.col_first_level && at.row < lay.col_first_level + col_levels as u32 {
            let lv = (at.row - lay.col_first_level) as usize;
            if lay.col_values_at == Some(lv) {
                return None;
            }
            let fi = if lay.col_values_at.is_some_and(|p| lv > p) { lv - 1 } else { lv };
            return pt.columns.get(fi).map(|f| (f.header().to_string(), "columns", fi));
        }
    }
    None
}

fn pivot_value_index_at(
    sh: &Sheet,
    wb: &gridcraft_engine::model::Workbook,
    pt: &gridcraft_engine::model::PivotTable,
    lay: &PivotMenuLayout,
    at: CellRef,
    show_details: bool,
) -> Option<usize> {
    let is_grand_label = lay.is_grand_label(at);
    if pt.values.is_empty() || at.row < lay.body {
        return None;
    }
    if pt.values.len() == 1 {
        return (!is_grand_label).then_some(0);
    }
    let is_col_header = !lay.on_rows && at.col >= lay.area.start.col + lay.label_cols && at.row < lay.first_data_row;
    if !lay.on_rows && at.col >= lay.area.start.col + lay.label_cols && lay.first_data_row > lay.body {
        let start = if pt.columns.is_empty() { lay.first_data_row - 1 } else { lay.col_first_level };
        for r in (start..lay.first_data_row).rev() {
            if let Some(vi) = cell_text_at(sh, CellRef::new(r, at.col)).and_then(|t| match_pivot_value_text(pt, t, true)) {
                return Some(vi);
            }
        }
        if let Some(cp) = lay.col_values_at {
            let val_row = lay.col_first_level + cp as u32;
            let first_col = lay.area.start.col + lay.label_cols;
            if val_row < lay.first_data_row && at.col > first_col {
                for c in (first_col..at.col).rev() {
                    if let Some(t) = cell_text_at(sh, CellRef::new(val_row, c)) {
                        if let Some(vi) = match_pivot_value_text(pt, t, true) {
                            return Some(vi);
                        }
                        break;
                    }
                }
            }
        }
    }
    if let Some(vi) =
        cell_text_at(sh, at).and_then(|t| match_pivot_value_text(pt, t, lay.is_grand_row || lay.is_subtotal_row || lay.is_grand_col || is_col_header))
    {
        return Some(vi);
    }
    if lay.on_rows
        && at.row >= lay.first_data_row
        && let Some(vi) = pivot_row_value_ancestor(sh, wb, pt, lay, at)
    {
        return Some(vi);
    }
    (!is_grand_label && show_details).then_some(0)
}

fn pivot_row_value_ancestor(
    sh: &Sheet,
    wb: &gridcraft_engine::model::Workbook,
    pt: &gridcraft_engine::model::PivotTable,
    lay: &PivotMenuLayout,
    at: CellRef,
) -> Option<usize> {
    let val_col = lay.area.start.col + if lay.compact { 0 } else { lay.values_at as u32 };
    if let Some(vi) =
        cell_text_at(sh, CellRef::new(at.row, val_col)).and_then(|t| match_pivot_value_text(pt, t, lay.is_grand_row || lay.is_subtotal_row))
    {
        return Some(vi);
    }
    if lay.is_grand_row {
        return None;
    }
    // When `Σ Values` is not the innermost row field, child item rows inherit their enclosing
    // `Σ Values` ancestor above within the same outer group.
    for r in (lay.first_data_row..at.row).rev() {
        if lay.compact {
            let c = CellRef::new(r, lay.area.start.col);
            let ind = wb.styles.get(sh.style_id(c)).align.indent as usize;
            if ind == lay.values_at {
                return cell_text_at(sh, c).and_then(|t| match_pivot_value_text(pt, t, false));
            }
            if ind < lay.values_at {
                break;
            }
        } else {
            if let Some(vi) = cell_text_at(sh, CellRef::new(r, val_col)).and_then(|t| match_pivot_value_text(pt, t, false)) {
                return Some(vi);
            }
            let crossed_outer = (0..lay.values_at as u32)
                .any(|off| sh.value_ref(CellRef::new(r, lay.area.start.col + off)).is_some_and(|v| !matches!(v, super::Value::Empty)));
            if crossed_outer {
                break;
            }
        }
    }
    None
}

fn pivot_menu_context(app: &mut SheetApp, ctx: &egui::Context) -> Option<PivotMenuCtx> {
    use gridcraft_engine::model::PivotField;

    let show_details = show_details_offered(app);
    let field_list_shown = crate::ribbon::field_list_enabled(app, ctx);
    let d = app.session.active()?;
    let sh = d.wb.active()?;
    let at = d.selection.active;
    let pt = sh.pivots.iter().find(|pt| pt.last_range.is_some_and(|r| r.contains(at)))?;
    let area = pt.last_range?;
    let lay = PivotMenuLayout::for_cell(sh, pt, area, at);
    let toggle = super::pivot_buttons::toggle_at(sh, at).filter(|t| t.pivot == pt.id).map(|t| (t.field.to_string(), t.item.to_string(), t.collapsed));

    let cell_axis = pivot_axis_at_cell(sh, &d.wb, pt, &lay, at);
    let (mut axis_field, mut axis_area, mut axis_index) = if let Some((tf, _, _)) = &toggle {
        if let Some((_, a, i)) = cell_axis.as_ref().filter(|(f, _, _)| f.eq_ignore_ascii_case(tf)) {
            (Some(tf.clone()), Some(*a), Some(*i))
        } else if let Some((a, i)) = find_axis_field_pos(pt, tf) {
            (Some(tf.clone()), Some(a), Some(i))
        } else {
            (Some(tf.clone()), None, None)
        }
    } else if let Some((f, a, i)) = cell_axis {
        (Some(f), Some(a), Some(i))
    } else {
        (None, None, None)
    };

    let value_index = pivot_value_index_at(sh, &d.wb, pt, &lay, at, show_details);
    let is_data_cell = at.row >= lay.first_data_row && at.col >= area.start.col + lay.label_cols;
    let is_grand_label = lay.is_grand_label(at);
    let is_grand_row = lay.is_grand_row;
    let is_grand_col = lay.is_grand_col;
    // On a regular non-Grand-Total data cell with no direct axis click, allow sorting the primary
    // axis field while keeping Group/Expand/Remove scoped to direct axis clicks.
    let direct_axis = axis_field.is_some();
    if axis_field.is_none() && is_data_cell && !is_grand_row && !is_grand_col {
        if let Some(f) = pt.rows.first() {
            axis_field = Some(f.header().to_string());
            axis_area = Some("rows");
            axis_index = Some(0);
        } else if let Some(f) = pt.columns.first() {
            axis_field = Some(f.header().to_string());
            axis_area = Some("columns");
            axis_index = Some(0);
        }
    }

    let target_axis_field = match (axis_area, axis_index) {
        (Some("rows"), Some(i)) => pt.rows.get(i),
        (Some("columns"), Some(i)) => pt.columns.get(i),
        _ => None,
    };
    let axis_grouped = direct_axis && target_axis_field.is_some_and(PivotField::is_grouped);
    let can_expand_field = direct_axis
        && match (axis_area, axis_index) {
            (Some("rows"), Some(i)) => i + 1 < pt.rows.len(),
            (Some("columns"), Some(i)) => i + 1 < pt.columns.len(),
            _ => false,
        };
    let value_calculated = value_index.is_some_and(|vi| {
        let src = &pt.values[vi].source_col;
        pt.calculated_fields.iter().any(|c| c.name.eq_ignore_ascii_case(src))
    });
    let value_has_base_item = value_index.is_some_and(|vi| pt.values[vi].base_item.is_some());
    let remove_target = if direct_axis && let (Some(f), Some(area)) = (&axis_field, axis_area) {
        Some((f.clone(), area, axis_index))
    } else if !is_grand_label {
        value_index.map(|vi| (pt.values[vi].name.clone(), "values", Some(vi)))
    } else {
        None
    };

    Some(PivotMenuCtx {
        pivot_id: pt.id,
        axis_field,
        direct_axis,
        axis_grouped,
        can_expand_field,
        toggle,
        value_index,
        value_calculated,
        value_has_base_item,
        remove_target,
        show_details,
        field_list_shown,
    })
}

fn pivot_context_menu(app: &mut SheetApp, ui: &mut egui::Ui, at: Pos2, pv: PivotMenuCtx) {
    let mut close = false;
    let mut submenu_rects: Vec<egui::Rect> = Vec::new();
    let lang = crate::i18n::current(ui.ctx());
    let btn = |ui: &mut egui::Ui, text: &str| ui.add(egui::Button::new(text).frame_when_inactive(false).min_size(vec2(190.0, 20.0))).clicked();
    let resp = egui::Area::new(egui::Id::unique("cell_context")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(210.0);
            if btn(ui, lang.tr("Copy")) {
                app.copy_to_clipboard(ui.ctx(), "edit.copy");
                close = true;
            }
            if btn(ui, lang.tr("Format Cells…")) {
                app.open_dialog("formatCells", json!({}));
                close = true;
            }
            ui.separator();
            if btn(ui, lang.tr("Refresh")) {
                app.run_or_alert("pivot.refresh", json!({"pivot": pv.pivot_id}));
                close = true;
            }
            if let Some(field) = &pv.axis_field {
                if btn(ui, lang.tr("Sort A to Z")) {
                    app.run_or_alert("pivot.sort", json!({"pivot": pv.pivot_id, "field": field, "order": "asc"}));
                    close = true;
                }
                if btn(ui, lang.tr("Sort Z to A")) {
                    app.run_or_alert("pivot.sort", json!({"pivot": pv.pivot_id, "field": field, "order": "desc"}));
                    close = true;
                }
            }
            if let Some(vi) = pv.value_index {
                ui.separator();
                let sub = ui.menu_button(lang.tr("Summarize Values By"), |ui| {
                    for f in gridcraft_engine::model::PivotFunc::ALL {
                        let (func, label, _) = crate::dialogs::value_func_info(*f);
                        if pv.value_calculated && func == "distinctCount" {
                            continue;
                        }
                        if ui.button(lang.tr(label)).clicked() {
                            app.run_or_alert("pivot.valueSettings", json!({"pivot": pv.pivot_id, "index": vi, "func": func}));
                            ui.close();
                            close = true;
                        }
                    }
                    ui.min_rect().expand(8.0)
                });
                if let Some(rect) = sub.inner {
                    submenu_rects.push(rect);
                }
                let sub = ui.menu_button(lang.tr("Show Values As"), |ui| {
                    for mode in gridcraft_engine::model::PivotShowAs::ALL {
                        let (show, label) = crate::dialogs::show_as_info(*mode);
                        if ui.button(lang.tr(label)).clicked() {
                            let mut params = json!({"pivot": pv.pivot_id, "index": vi, "showAs": show});
                            if mode.uses_base_item() && !pv.value_has_base_item {
                                params["baseItem"] = json!("(previous)");
                            }
                            app.run_or_alert("pivot.valueSettings", params);
                            ui.close();
                            close = true;
                        }
                    }
                    ui.min_rect().expand(8.0)
                });
                if let Some(rect) = sub.inner {
                    submenu_rects.push(rect);
                }
                if btn(ui, lang.tr("Value Field Settings…")) {
                    app.open_dialog("pivotValueSettings", json!({"pivot": pv.pivot_id, "index": vi, "deferred": false}));
                    close = true;
                }
            }
            if pv.toggle.is_some() || pv.direct_axis {
                ui.separator();
                if let Some((field, item, collapsed)) = &pv.toggle {
                    let label = if *collapsed { "Expand" } else { "Collapse" };
                    if btn(ui, lang.tr(label)) {
                        app.run_or_alert("pivot.collapse", json!({"pivot": pv.pivot_id, "field": field, "items": [item], "collapse": !*collapsed}));
                        close = true;
                    }
                }
                if pv.can_expand_field
                    && let Some(field) = &pv.axis_field
                {
                    if btn(ui, lang.tr("Expand Entire Field")) {
                        app.run_or_alert("pivot.collapse", json!({"pivot": pv.pivot_id, "field": field, "collapse": false}));
                        close = true;
                    }
                    if btn(ui, lang.tr("Collapse Entire Field")) {
                        app.run_or_alert("pivot.collapse", json!({"pivot": pv.pivot_id, "field": field, "collapse": true}));
                        close = true;
                    }
                }
                if pv.direct_axis
                    && let Some(field) = &pv.axis_field
                {
                    if btn(ui, lang.tr("Group…")) {
                        app.open_dialog("pivotGroup", json!({"pivot": pv.pivot_id, "field": field, "deferred": false}));
                        close = true;
                    }
                    if pv.axis_grouped && btn(ui, lang.tr("Ungroup")) {
                        app.run_or_alert("pivot.group", json!({"pivot": pv.pivot_id, "field": field, "by": "none"}));
                        close = true;
                    }
                }
            }
            if pv.show_details {
                ui.separator();
                if btn(ui, lang.tr("Show Details")) {
                    app.run_or_alert("pivot.showDetails", json!({}));
                    close = true;
                }
            }
            ui.separator();
            if let Some((label, area, idx)) = &pv.remove_target {
                let text = format!("Remove \"{label}\"");
                if btn(ui, &text) {
                    let params = match idx {
                        Some(i) => json!({"pivot": pv.pivot_id, "area": area, "index": i}),
                        None => json!({"pivot": pv.pivot_id, "area": area, "field": label}),
                    };
                    app.run_or_alert("pivot.removeField", params);
                    close = true;
                }
            }
            if btn(ui, lang.tr("PivotTable Options…")) {
                app.open_dialog("pivotOptions", json!({}));
                close = true;
            }
            let fl_label = if pv.field_list_shown { "Hide Field List" } else { "Show Field List" };
            if btn(ui, lang.tr(fl_label)) {
                crate::ribbon::set_field_list_enabled(app, ui.ctx(), !pv.field_list_shown);
                close = true;
            }
        });
    });
    dismiss_context_menu(app, ui, &resp.response, close, &submenu_rects);
}

/// Whether the cell menu offers Show Details (Excel's right-click › Show Details): the active cell
/// is a value, subtotal or grand total cell of a PivotTable, or a cell of a report that is out of
/// date, where running the command says so. Labels and headers of a current report don't offer it,
/// and no cell does while the PivotTable's Enable show details option is off.
fn show_details_offered(app: &mut SheetApp) -> bool {
    let Some(d) = app.session.active() else { return false };
    let (si, at) = (d.wb.active_sheet(), d.selection.active);
    let Some((pi, pt)) = d.wb.active().and_then(|sh| sh.pivots.iter().enumerate().find(|(_, pt)| pt.last_range.is_some_and(|r| r.contains(at))))
    else {
        return false;
    };
    if !pt.enable_show_details {
        return false;
    }
    let origin = pt.last_range.map(|r| r.start).unwrap_or_default();
    let cell = (at.row.saturating_sub(origin.row), at.col.saturating_sub(origin.col));
    let key = (d.uid, d.revision, si, pi);
    if let Some((k, cells)) = &app.grid.show_details_cells
        && *k == key
    {
        return cells.as_ref().is_none_or(|c| c.contains(&cell));
    }
    let cells = gridcraft_engine::pivot::detail_cells(&d.wb, pt, si).ok();
    let on = cells.as_ref().is_none_or(|c| c.contains(&cell));
    app.grid.show_details_cells = Some((key, cells));
    on
}

/// The ways to fill a dragged range, as the fill menu and the Auto Fill Options button list them.
const FILL_MODES: [(&str, &str); 4] =
    [("Copy Cells", "copy"), ("Fill Series", "extend"), ("Fill Formatting Only", "formats"), ("Fill Without Formatting", "values")];

/// The ways to fill from a date, which both menus add after [`FILL_MODES`] when the source starts
/// with one.
const DATE_FILL_MODES: [(&str, &str); 4] = [("Fill Days", "days"), ("Fill Weekdays", "weekdays"), ("Fill Months", "months"), ("Fill Years", "years")];

/// The fill modes the menus list for a fill from `src` on the active sheet.
fn fill_modes(app: &SheetApp, src: RangeRef) -> Vec<(&'static str, &'static str)> {
    let dates = app.session.active().is_some_and(|d| gridcraft_engine::fill::starts_with_date(&d.wb, d.wb.active_sheet(), src));
    FILL_MODES.into_iter().chain(DATE_FILL_MODES.into_iter().filter(|_| dates)).collect()
}

/// Linear Trend and Growth Trend, which the right-drag fill menu adds after the other fill modes
/// when they apply to a fill from `src` to `target` on the active sheet.
fn trend_fill_modes(app: &mut SheetApp, src: RangeRef, target: RangeRef) -> Vec<(&'static str, &'static str)> {
    let Some(d) = app.session.active() else { return Vec::new() };
    let key = (d.uid, d.revision, d.wb.active_sheet(), src, target);
    if let Some((k, modes)) = &app.grid.fill_menu_trends
        && *k == key
    {
        return modes.clone();
    }
    let (linear, growth) = gridcraft_engine::fill::trends_that_apply(&d.wb, d.wb.active_sheet(), src, target);
    let modes: Vec<(&'static str, &'static str)> = [("Linear Trend", "linearTrend", linear), ("Growth Trend", "growthTrend", growth)]
        .into_iter()
        .filter(|(_, _, applies)| *applies)
        .map(|(label, mode, _)| (label, mode))
        .collect();
    app.grid.fill_menu_trends = Some((key, modes.clone()));
    modes
}

/// Remembers the fill just made so the Auto Fill Options button can offer the other ways.
pub(super) fn set_fill_tag(app: &mut SheetApp, src: RangeRef, target: RangeRef) {
    app.grid.fill_tag =
        app.session.active().map(|d| FillTag { src, target, uid: d.uid, sheet: d.wb.active_sheet(), revision: d.revision, undo_len: d.undo.len() });
}

/// The Auto Fill Options button below the bottom-right corner of cells a left-drag of the fill
/// handle just filled. Its menu redoes that fill as Copy Cells, Fill Series, Fill Formatting Only
/// or Fill Without Formatting, and from a date also as Fill Days, Fill Weekdays, Fill Months or
/// Fill Years: it undoes the drag's fill, then runs `edit.autoFill` in that mode.
/// The button goes away as soon as anything else changes the workbook or the selection moves.
pub(super) fn fill_options_tag(app: &mut SheetApp, ui: &mut egui::Ui, geo: &Geo, sh: &Sheet) {
    let Some(tag) = app.grid.fill_tag.clone() else { return };
    let current = app.session.active().is_some_and(|d| {
        d.uid == tag.uid
            && d.wb.active_sheet() == tag.sheet
            && d.revision == tag.revision
            && d.undo.len() == tag.undo_len
            && d.selection.ranges.len() == 1
            && d.selection.ranges.first().is_some_and(|r| *r == tag.target)
    });
    if !current {
        app.grid.fill_tag = None;
        return;
    }
    if app.editor.is_some() || app.dialog.is_some() || app.grid.drag != Drag::None {
        return;
    }
    let size = vec2(18.0, 18.0);
    let corner = geo.range_rect(sh, tag.target).right_bottom();
    let button = geo.mirror_rect(Rect::from_min_size(corner + vec2(2.0, 2.0), size));
    // `button` is in screen space, so compare it with the mirrored cells area.
    if !geo.mirror_rect(geo.cells).contains_rect(button) {
        return;
    }
    let lang = crate::i18n::current(ui.ctx());
    let resp = ui.interact(button, egui::Id::unique("gridcraft.fill_options_tag"), Sense::click()).on_hover_text(lang.tr("Auto Fill Options"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, lang.tr("Auto Fill Options")));
    let t = Tokens::get(ui.ctx());
    let p = ui.painter();
    p.rect_filled(button, 3.0, if resp.hovered() { t.hover } else { t.window });
    p.rect_stroke(button, 3.0, Stroke::new(1.0, t.separator), egui::StrokeKind::Inside);
    // Two small cells and a drop-down arrow.
    let c = button.center();
    p.rect_stroke(Rect::from_min_size(pos2(c.x - 6.0, c.y - 6.0), vec2(6.0, 6.0)), 0.0, Stroke::new(1.0, t.text), egui::StrokeKind::Inside);
    p.rect_stroke(Rect::from_min_size(pos2(c.x - 3.0, c.y - 3.0), vec2(6.0, 6.0)), 0.0, Stroke::new(1.0, t.text), egui::StrokeKind::Inside);
    p.add(egui::Shape::convex_polygon(
        vec![pos2(c.x + 1.0, c.y + 5.0), pos2(c.x + 7.0, c.y + 5.0), pos2(c.x + 4.0, c.y + 8.0)],
        t.text,
        Stroke::NONE,
    ));
    let mut chosen = None;
    let modes = fill_modes(app, tag.src);
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(190.0);
        for (label, mode) in modes {
            if ui.add(egui::Button::new(lang.tr(label)).frame(false).min_size(vec2(180.0, 20.0))).clicked() {
                chosen = Some(mode);
                ui.close();
            }
        }
    });
    if let Some(mode) = chosen {
        if let Err(e) = app.run("edit.undo", json!({})) {
            app.grid.fill_tag = None;
            app.message = Some(("GridCraft".into(), crate::clean_error(&e)));
            return;
        }
        match app.run("edit.autoFill", json!({"source": tag.src.a1(), "target": tag.target.a1(), "mode": mode})) {
            Ok(_) => set_fill_tag(app, tag.src, tag.target),
            Err(e) => {
                app.grid.fill_tag = None;
                app.message = Some(("GridCraft".into(), crate::clean_error(&e)));
            }
        }
    }
}

/// The menu a right-drag of the fill handle opens on release, as in Excel.
pub(super) fn fill_menu(app: &mut SheetApp, ui: &mut egui::Ui, was_open: bool) {
    let Some((src, target, at)) = app.grid.fill_menu else { return };
    let mut close = false;
    let mut items = fill_modes(app, src);
    items.extend(trend_fill_modes(app, src, target));
    items.extend([("-", ""), ("Series…", "ui:series")]);
    let response = egui::Area::new(egui::Id::unique("fill_menu")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(190.0);
            let lang = crate::i18n::current(ui.ctx());
            for (label, mode) in items {
                if label == "-" {
                    ui.separator();
                    continue;
                }
                if ui.add(egui::Button::new(lang.tr(label)).frame(false).min_size(vec2(180.0, 20.0))).clicked() {
                    close = true;
                    if mode == "ui:series" {
                        let _ = app.session.run("selection.set", json!({"range": target.union(&src).a1(), "active": src.start.a1()}));
                        let direction = if target.width() != src.width() { "rows" } else { "columns" };
                        app.open_dialog("series", json!({"direction": direction}));
                    } else if let Err(e) = app.run("edit.autoFill", json!({"source": src.a1(), "target": target.a1(), "mode": mode})) {
                        app.message = Some(("GridCraft".into(), crate::clean_error(&e)));
                    }
                }
            }
        });
    });
    if close || popup_dismissed(&response.response, was_open) {
        app.grid.fill_menu = None;
    }
}

/// The right-click menu of a chart, picture, shape, slicer or form control (Edit Text and Assign
/// Action for a button, and Format Control, before Delete).
pub(super) fn object_menu(app: &mut SheetApp, ui: &mut egui::Ui) {
    let Some((at, kind, id)) = app.grid.object_menu else { return };
    let mut close = false;
    let resp = egui::Area::new(egui::Id::unique("object_context")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(200.0);
            let mut items: Vec<(String, &'static str)> = vec![];
            if kind == "control" {
                if crate::control_ui::is_button(app, id) {
                    items.extend([("Edit Text".into(), "ui:editText"), ("Assign Action…".into(), "ui:assignAction")]);
                }
                items.extend([("Format Control…".into(), "ui:formatControl"), ("-".into(), "")]);
            }
            let chart_sub_el =
                if kind == "chart" { app.selected_chart_element.filter(|&e| e != gridcraft_engine::model::ChartElement::ChartArea) } else { None };
            let chart_sub_label = chart_sub_el.and_then(|el| {
                let ch = app.session.active()?.wb.active()?.charts.iter().find(|c| c.id == id)?;
                Some(SheetApp::chart_element_label(ch, el))
            });
            if let Some(lbl) = &chart_sub_label {
                items.push((format!("Format {lbl}…"), "ui:formatChart"));
                if matches!(
                    chart_sub_el,
                    Some(
                        gridcraft_engine::model::ChartElement::ChartTitle
                            | gridcraft_engine::model::ChartElement::Legend
                            | gridcraft_engine::model::ChartElement::XAxisTitle
                            | gridcraft_engine::model::ChartElement::YAxisTitle
                            | gridcraft_engine::model::ChartElement::DataLabels(_)
                            | gridcraft_engine::model::ChartElement::DataTable
                    )
                ) {
                    items.push((format!("Delete {lbl}"), "ui:deleteChartElement"));
                }
                items.push(("-".into(), ""));
            }
            items.push(("Delete".into(), "object.delete"));
            if kind == "chart" {
                items.extend([("-".into(), ""), ("Select Data…".into(), "ui:selectData"), ("Format Chart Area…".into(), "ui:formatChartArea")]);
            }
            let lang = crate::i18n::current(ui.ctx());
            for (label, action) in items {
                if label == "-" {
                    ui.separator();
                    continue;
                }
                if ui.add(egui::Button::new(lang.tr(&label)).frame(false).min_size(vec2(190.0, 20.0))).clicked() {
                    close = true;
                    match action {
                        "ui:selectData" => app.open_dialog("selectData", json!({"chart": id})),
                        "ui:formatChart" => {
                            // "Format Horizontal Axis…" opens that axis's section, as a click on the axis does.
                            app.grid.chart_axis_expand = app.grid.chart_axis_focus.is_some_and(|(cid, _)| cid == id);
                            app.grid.pane = Some("formatChart".into());
                        }
                        "ui:formatChartArea" => {
                            app.selected_chart_element = Some(gridcraft_engine::model::ChartElement::ChartArea);
                            app.grid.chart_axis_focus = None;
                            app.grid.chart_axis_expand = false;
                            app.grid.pane = Some("formatChart".into());
                        }
                        "ui:deleteChartElement" => {
                            if let Some(el) = chart_sub_el {
                                app.delete_selected_chart_element(id, el);
                            }
                        }
                        "ui:editText" => app.open_dialog("formatControl", json!({"id": id, "textOnly": true})),
                        "ui:assignAction" => app.open_dialog("assignAction", json!({"id": id})),
                        "ui:formatControl" => app.open_dialog("formatControl", json!({"id": id})),
                        _ => {
                            app.run_or_alert("object.delete", json!({"kind": kind, "id": id}));
                            app.selected_object = None;
                            app.selected_chart_element = None;
                            app.grid.chart_axis_focus = None;
                            app.grid.chart_axis_expand = false;
                        }
                    }
                }
            }
        });
    });
    if close
        || crate::framework::escape_pressed(ui.ctx())
        || (ui.input(|i| i.pointer.any_pressed())
            && !resp.response.contains_pointer()
            && !resp.response.hovered()
            && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| !resp.response.rect.contains(p)))
    {
        app.grid.object_menu = None;
    }
}

/// The warning button beside an active cell holding a number stored as text, as in Excel: its
/// menu names the problem and offers Convert to Number for the selection (#1994).
pub(super) fn error_check_tag(app: &mut SheetApp, ui: &mut egui::Ui, geo: &Geo, sh: &Sheet) {
    if app.editor.is_some() || app.dialog.is_some() || sh.show_formulas || app.grid.drag != Drag::None {
        return;
    }
    let Some(active) = app.session.active().map(|d| d.selection.active) else { return };
    if gridcraft_engine::cmd::formulas::number_stored_as_text(sh, active).is_none() {
        return;
    }
    let cell = geo.cell_rect(sh, active);
    let size = vec2(18.0, 18.0);
    // Left of the cell, or right of it when that would cover the row headings.
    let left = if cell.left() - size.x - 2.0 >= geo.cells.left() { cell.left() - size.x - 2.0 } else { cell.right() + 2.0 };
    let tag = geo.mirror_rect(Rect::from_min_size(pos2(left, cell.top()), size));
    if !geo.cells.intersects(tag) {
        return;
    }
    let lang = crate::i18n::current(ui.ctx());
    let resp = ui.interact(tag, egui::Id::unique("gridcraft.error_check_tag"), Sense::click()).on_hover_text(lang.tr("Number Stored as Text"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, lang.tr("Error checking options")));
    let t = Tokens::get(ui.ctx());
    let p = ui.painter();
    p.rect_filled(tag, 3.0, if resp.hovered() { t.hover } else { t.window });
    p.rect_stroke(tag, 3.0, Stroke::new(1.0, t.separator), egui::StrokeKind::Inside);
    // A warning sign: an amber diamond with an exclamation mark.
    let c = tag.center();
    let r = 6.0;
    p.add(egui::Shape::convex_polygon(
        vec![pos2(c.x, c.y - r), pos2(c.x + r, c.y), pos2(c.x, c.y + r), pos2(c.x - r, c.y)],
        t.warning_fill,
        Stroke::NONE,
    ));
    p.text(c, egui::Align2::CENTER_CENTER, "!", egui::FontId::proportional(10.0), t.warning_ink);
    egui::Popup::menu(&resp).show(|ui| {
        ui.label(egui::RichText::new(lang.tr("Number Stored as Text")).strong());
        ui.separator();
        if ui.button(lang.tr("Convert to Number")).clicked() {
            app.run_or_alert("formulas.convertToNumber", json!({}));
            ui.close();
        }
    });
}

/// Draws row/column header context menus with insert/delete, format, size, hide/unhide and group actions, plus Insert Copied Cells when available.
pub(super) fn header_menu(app: &mut SheetApp, ui: &mut egui::Ui, was_open: bool) {
    let Some((at, rows)) = app.grid.header_menu else { return };
    let mut close = false;
    let response = egui::Area::new(egui::Id::unique("header_menu")).fixed_pos(at).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(190.0);
            let insert_copied = insert_copied_item(app);
            let mut items: Vec<(&str, &str)> = if rows {
                vec![
                    ("Cut", "edit.cut"),
                    ("Copy", "edit.copy"),
                    ("Paste", "edit.paste"),
                    ("-", ""),
                    ("Header Menu|Insert", "home.insertRows"),
                    ("Delete", "home.deleteRows"),
                    ("Clear Contents", "edit.clearContents"),
                    ("-", ""),
                    ("Format Cells…", "ui:formatCells"),
                    ("Row Height…", "ui:rowHeight"),
                    ("AutoFit Row Height", "home.autofitRowHeight"),
                    ("Hide", "home.hideRows"),
                    ("Unhide", "home.unhideRows"),
                    ("Group", "data.group"),
                ]
            } else {
                vec![
                    ("Cut", "edit.cut"),
                    ("Copy", "edit.copy"),
                    ("Paste", "edit.paste"),
                    ("-", ""),
                    ("Header Menu|Insert", "home.insertColumns"),
                    ("Delete", "home.deleteColumns"),
                    ("Clear Contents", "edit.clearContents"),
                    ("-", ""),
                    ("Format Cells…", "ui:formatCells"),
                    ("Column Width…", "ui:columnWidth"),
                    ("AutoFit Column Width", "home.autofitColumnWidth"),
                    ("Hide", "home.hideColumns"),
                    ("Unhide", "home.unhideColumns"),
                    ("Sort A to Z", "data.sortAscending"),
                    ("Group", "data.group"),
                ]
            };
            if let Some(item) = insert_copied {
                items.insert(5, item);
            }
            let lang = crate::i18n::current(ui.ctx());
            for (label, id) in items {
                if label == "-" {
                    ui.separator();
                    continue;
                }
                if ui.add(egui::Button::new(lang.tr(label)).frame_when_inactive(false).min_size(vec2(180.0, 20.0))).clicked() {
                    close = true;
                    match id {
                        "ui:insertPaste" => app.open_dialog("insertPaste", json!({})),
                        "ui:rowHeight" => app.open_dialog("rowHeight", json!({})),
                        "ui:formatCells" => app.open_dialog("formatCells", json!({})),
                        "ui:columnWidth" => app.open_dialog("columnWidth", json!({})),
                        "edit.copy" | "edit.cut" => {
                            app.copy_to_clipboard(ui.ctx(), id);
                        }
                        "edit.paste" => app.paste_from_clipboard(),
                        other => app.run_or_alert(other, json!({})),
                    }
                }
            }
        });
    });
    if close || popup_dismissed(&response.response, was_open) {
        app.grid.header_menu = None;
    }
}

/// The context-menu entry for Insert Copied Cells / Insert Cut Cells, when the clipboard holds a
/// copy or cut of this app: whole rows or columns insert at once, a block asks which way to shift
/// (Insert Paste). A cut block can only be pasted, so it gets no entry.
fn insert_copied_item(app: &SheetApp) -> Option<(&'static str, &'static str)> {
    let clip = app.session.clipboard.as_ref()?;
    let lines = clip.selected.is_full_rows() != clip.selected.is_full_cols();
    let cut = clip.cut && app.session.active().is_some_and(|d| d.uid == clip.doc_uid);
    match (cut, lines) {
        (true, true) => Some(("Insert Cut Cells", "home.insertCopiedCells")),
        (true, false) => None,
        (false, true) => Some(("Insert Copied Cells", "home.insertCopiedCells")),
        (false, false) => Some(("Insert Copied Cells…", "ui:insertPaste")),
    }
}

pub(super) fn is_checkbox(sh: &Sheet, app: &SheetApp) -> bool {
    let Some(d) = app.session.active() else { return false };
    d.wb.styles.get(sh.style_id(d.selection.active)).num_fmt.as_str() == "checkbox"
}
