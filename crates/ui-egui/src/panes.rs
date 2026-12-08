//! Right-hand task panes: Comments, Watch Window, Selection Pane, Format Chart.

use egui::{Color32, Ui, vec2};
use serde_json::{Value as Json, json};

use gridcraft_engine::model::{ChartElement, ObjKind, ObjRef, ShapeTextAlign, ShapeTextAnchor};

use crate::SheetApp;
use crate::theme::{self, Tokens};

pub fn show(app: &mut SheetApp, ui: &mut Ui) {
    // The Comments pane is engine state (`review.showComments`, so agents can drive it); the other
    // panes are UI state. One pane shows at a time: opening another one closes Comments.
    if app.grid.pane.as_deref() == Some("comments") {
        app.grid.pane = None;
        app.run_or_alert("review.showComments", json!({"on": true}));
    } else if app.grid.pane.is_some() && app.session.comments_pane {
        app.run_or_alert("review.showComments", json!({"on": false}));
    }
    let Some(pane) = app.grid.pane.clone().or_else(|| app.session.comments_pane.then(|| "comments".to_string())) else { return };
    let t = Tokens::get(ui.ctx());
    // Capped at half the window so a pane can never cover the sheet, whatever its content asks for.
    let max = (ui.available_width() / 2.0).max(300.0);
    let panel = egui::Panel::right("task_pane").default_size(300.0).max_size(max).resizable(true);
    panel.frame(egui::Frame::NONE.fill(t.ribbon).inner_margin(10)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let title: String = match pane.as_str() {
                "comments" => "Comments".into(),
                "watch" => "Watch Window".into(),
                "selection" => "Selection".into(),
                "formatChart" => app
                    .selected_chart()
                    .and_then(|id| app.session.active()?.wb.active()?.charts.iter().find(|c| c.id == id))
                    .map(|ch| format!("Format {}", SheetApp::chart_element_label(ch, app.selected_chart_element_or_area())))
                    .unwrap_or_else(|| "Format Chart Area".into()),
                _ => String::new(),
            };
            ui.label(egui::RichText::new(title).font(theme::ui_bold(15.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::widgets::icon_button(ui, crate::icons::Icon::Close, t.text_dim, "Close", vec2(22.0, 22.0)).clicked() {
                    if pane == "comments" {
                        app.run_or_alert("review.showComments", json!({"on": false}));
                    }
                    app.grid.pane = None;
                }
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| match pane.as_str() {
            "comments" => comments(app, ui),
            "watch" => watch(app, ui),
            "selection" => selection(app, ui),
            "formatChart" => format_chart(app, ui),
            _ => {}
        });
    });
}

#[derive(Clone, Default)]
struct CommentDrafts {
    reply: String,
    edit: Option<String>,
}

enum CommentAction {
    Select,
    Edit(String),
    Reply(String),
    Resolve(bool),
    Delete,
}

/// Lists every root and its replies. A selector is positional only when submitting a command;
/// widgets and drafts follow the root itself if a sibling is removed or undone.
fn comments(app: &mut SheetApp, ui: &mut Ui) {
    let Some(d) = app.session.active() else { return };
    let Some(sh) = d.wb.active() else { return };
    let lang = crate::i18n::current(ui.ctx());
    if sh.comments.is_empty() {
        ui.label(egui::RichText::new(lang.tr("No comments on this sheet yet. Select a cell and choose New Comment.")).italics());
        return;
    }
    let t = Tokens::get(ui.ctx());
    let mut action = None;
    for (&cell, cs) in &sh.comments {
        let label = cell.a1();
        for (thread, c) in cs.iter().enumerate() {
            let root = c.thread_entries.first().and_then(Option::as_ref).and_then(|e| e.id.as_deref());
            let key = egui::Id::unique(("comment_card", d.uid, sh.uid.get(), cell, root, c.uid.get()));
            let mut drafts = ui.data_mut(|m| m.remove_temp::<CommentDrafts>(key)).unwrap_or_default();
            let mut submit = |what| action = Some((key, cell, thread, c.threaded, what));
            ui.push_id(key, |ui| {
                egui::Frame::NONE
                    .fill(if c.resolved { t.window } else { t.menu_bg })
                    .corner_radius(6.0)
                    .inner_margin(8.0)
                    .stroke(egui::Stroke::new(1.0, t.separator))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            if ui.link(egui::RichText::new(&label).strong()).clicked() {
                                submit(CommentAction::Select);
                            }
                            ui.label(egui::RichText::new(&c.author).color(t.text_dim));
                            if !c.threaded {
                                ui.label(egui::RichText::new(lang.tr("Note")).small());
                            }
                            if c.resolved {
                                ui.label(egui::RichText::new(lang.tr("Resolved")).small().color(t.accent));
                            }
                        });

                        let mut focus_edit = false;
                        ui.horizontal_wrapped(|ui| {
                            if drafts.edit.is_none() && ui.small_button(lang.tr("Edit")).clicked() {
                                drafts.edit = Some(c.text.clone());
                                focus_edit = true;
                            }
                            if ui.small_button(lang.tr(if c.resolved { "Reopen" } else { "Resolve" })).clicked() {
                                submit(CommentAction::Resolve(!c.resolved));
                            }
                            if ui.small_button(lang.tr("Delete")).clicked() {
                                submit(CommentAction::Delete);
                            }
                        });
                        if let Some(text) = drafts.edit.as_mut() {
                            let label = ui.label(lang.tr("Comment text"));
                            let r = ui
                                .add(egui::TextEdit::multiline(text).id(key.with("edit")).desired_rows(2).desired_width(ui.available_width()))
                                .labelled_by(label.id);
                            if focus_edit {
                                r.request_focus();
                            }
                            if ui
                                .horizontal_wrapped(|ui| {
                                    if ui.small_button(lang.tr("Save")).clicked() {
                                        submit(CommentAction::Edit(text.clone()));
                                    }
                                    ui.small_button(lang.tr("Cancel")).clicked()
                                })
                                .inner
                            {
                                drafts.edit = None;
                            }
                        } else {
                            ui.label(&c.text);
                        }
                        for (a, txt) in &c.replies {
                            ui.label(egui::RichText::new(format!("↳ {a}: {txt}")).color(t.text));
                        }

                        ui.horizontal(|ui| {
                            let label = ui.label(lang.tr("Reply"));
                            // Size the field after the button, so it cannot push the pane wider.
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let send = ui.small_button(lang.tr("Send")).clicked();
                                let r = ui
                                    .add(egui::TextEdit::singleline(&mut drafts.reply).id(key.with("reply")).desired_width(ui.available_width()))
                                    .labelled_by(label.id);
                                if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) || send) && !drafts.reply.is_empty() {
                                    submit(CommentAction::Reply(drafts.reply.clone()));
                                }
                            });
                        });
                    });
            });
            if drafts.edit.is_some() || !drafts.reply.is_empty() {
                ui.data_mut(|m| m.insert_temp(key, drafts));
            }
            ui.add_space(6.0);
        }
    }

    // Dispatch after rendering so comments can be borrowed rather than copied every frame.
    let Some((key, cell, thread, threaded, action)) = action else { return };
    let cell = cell.a1();
    let (command, params) = match &action {
        CommentAction::Select => {
            if app.run("selection.set", json!({"cell": cell})).is_ok() {
                app.grid.ensure_visible = true;
            }
            return;
        }
        CommentAction::Edit(text) => {
            (if threaded { "review.newComment" } else { "review.newNote" }, json!({"cell": cell, "thread": thread, "text": text}))
        }
        CommentAction::Reply(text) => ("review.replyComment", json!({"cell": cell, "thread": thread, "text": text})),
        CommentAction::Resolve(resolved) => ("review.resolveComment", json!({"cell": cell, "thread": thread, "resolved": resolved})),
        CommentAction::Delete => ("review.deleteComment", json!({"cell": cell, "thread": thread})),
    };
    if let Err(error) = app.run(command, params) {
        app.alert(error);
        return;
    }
    ui.data_mut(|m| match action {
        CommentAction::Delete => m.remove::<CommentDrafts>(key),
        CommentAction::Edit(_) | CommentAction::Reply(_) => {
            if let Some(mut drafts) = m.remove_temp::<CommentDrafts>(key) {
                if matches!(action, CommentAction::Edit(_)) {
                    drafts.edit = None;
                } else {
                    drafts.reply.clear();
                }
                if drafts.edit.is_some() || !drafts.reply.is_empty() {
                    m.insert_temp(key, drafts);
                }
            }
        }
        _ => {}
    });
}

/// Adds the active cell, lists watch values and formulas, and removes watched entries.
fn watch(app: &mut SheetApp, ui: &mut Ui) {
    if ui.button("Add Watch (active cell)").clicked()
        && let Some(d) = app.session.active()
        && let Some(sh) = d.wb.active()
    {
        let r = format!("{}!{}", gridcraft_engine::formula::quote_sheet(&sh.name), d.selection.active.a1());
        let _ = app.session.run("formulas.watchWindow", json!({"add": r}));
    }
    let list = app.session.run("formulas.watchWindow", json!({})).unwrap_or(Json::Null);
    egui::Grid::new("watch_grid").striped(true).num_columns(4).show(ui, |ui| {
        ui.strong("Cell");
        ui.strong("Value");
        ui.strong("Formula");
        ui.label("");
        ui.end_row();
        for w in list.as_array().cloned().unwrap_or_default() {
            let cell = w["cell"].as_str().unwrap_or("").to_string();
            ui.label(&cell);
            ui.label(w["value"].as_str().unwrap_or(""));
            ui.label(w["formula"].as_str().unwrap_or(""));
            if crate::widgets::icon_button(ui, crate::icons::Icon::Close, Tokens::get(ui.ctx()).text_dim, "Delete", vec2(18.0, 18.0)).clicked() {
                let _ = app.session.run("formulas.watchWindow", json!({"remove": cell}));
            }
            ui.end_row();
        }
    });
}

/// Lists the sheet's objects and dispatches select, bring-forward, send-backward and delete.
fn selection(app: &mut SheetApp, ui: &mut Ui) {
    let list = app.session.run("arrange.selectionPane", json!({})).unwrap_or(Json::Null);
    let items = list.as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        ui.label(egui::RichText::new("There are no shapes, pictures or charts on this sheet.").italics());
    }
    for it in items.iter().rev() {
        let kind = it["kind"].as_str().unwrap_or("").to_string();
        let id = it["id"].as_u64().unwrap_or(0) as u32;
        let obj = ObjKind::parse(&kind).map(|k| ObjRef::new(k, id));
        ui.horizontal(|ui| {
            let sel = obj.is_some() && app.selected_object == obj;
            if ui.selectable_label(sel, it["name"].as_str().unwrap_or("")).clicked() {
                app.selected_object = obj;
            }
            if ui.small_button("▲").on_hover_text("Bring Forward").clicked() {
                app.run_or_alert("arrange.bringForward", json!({"kind": kind, "id": id}));
            }
            if ui.small_button("▼").on_hover_text("Send Backward").clicked() {
                app.run_or_alert("arrange.sendBackward", json!({"kind": kind, "id": id}));
            }
            if crate::widgets::icon_button(ui, crate::icons::Icon::Close, Tokens::get(ui.ctx()).text_dim, "Delete", vec2(18.0, 18.0)).clicked() {
                app.run_or_alert("object.delete", json!({"kind": kind, "id": id}));
            }
        });
    }
}

/// Draws the chart format pane: fill, border, title, type, legend, elements/axis titles, series colors, palettes/layouts and size.
fn format_chart(app: &mut SheetApp, ui: &mut Ui) {
    let Some(id) = app.selected_chart() else {
        ui.label(egui::RichText::new("Select a chart to format it.").italics());
        return;
    };
    let Some(chart) = app.session.active().and_then(|d| d.wb.active().and_then(|s| s.charts.iter().find(|c| c.id == id).cloned())) else {
        ui.label("The chart no longer exists.");
        return;
    };
    let theme = app.session.active().map(|d| d.wb.theme.clone()).unwrap_or_default();
    let lang = crate::i18n::current(ui.ctx());
    // Clicking an axis (or Format Axis) expands that axis's section, and the text controls
    // follow it to the same axis.
    let expand_axis = if app.grid.chart_axis_expand {
        app.grid.chart_axis_expand = false;
        app.grid.chart_axis_focus.filter(|(cid, _)| *cid == id).map(|(_, ax)| ax)
    } else {
        None
    };
    if let Some(ax) = expand_axis {
        app.selected_chart_element = Some(crate::chartview::axis_element(&chart, ax));
    }
    let selected_el = app.selected_chart_element_or_area();
    let selected_label = SheetApp::chart_element_label(&chart, selected_el);
    ui.horizontal(|ui| {
        ui.label("Element:");
        egui::ComboBox::from_id_salt(("pane.chart_element", id)).selected_text(&selected_label).width(185.0).show_ui(ui, |ui| {
            for el in SheetApp::chart_selectable_elements(&chart) {
                let lbl = SheetApp::chart_element_label(&chart, el);
                if ui.selectable_label(selected_el == el, lbl).clicked() {
                    app.selected_chart_element = Some(el);
                    let axis = crate::chartview::axis_target_for_chart(&chart, el);
                    app.grid.chart_axis_focus = axis.map(|ax| (id, ax));
                    app.grid.chart_axis_expand = axis.is_some();
                }
            }
        });
    });
    ui.add_space(4.0);
    format_chart_element_style(app, ui, id, &chart, selected_el, &theme);
    ui.add_space(4.0);
    format_chart_fill(app, ui, &chart, &theme, lang);
    format_chart_border(app, ui, &chart, &theme, lang);
    ui.collapsing("Chart Title", |ui| {
        let field = egui::Id::unique(("gridcraft.chart_title", id));
        if let Some(title) = crate::widgets::committed_text(ui, field, chart.title.as_deref().unwrap_or(""), None) {
            app.run_or_alert("chart.set", json!({"chart": id, "title": title}));
        }
    });
    ui.collapsing("Chart Type", |ui| {
        ui.horizontal_wrapped(|ui| {
            for (l, k, s) in [
                ("Column", "column", ""),
                ("Stacked Column", "column", "stacked"),
                ("100% Stacked Column", "column", "stacked100"),
                ("Bar", "bar", ""),
                ("Stacked Bar", "bar", "stacked"),
                ("100% Stacked Bar", "bar", "stacked100"),
                ("Line", "line", "markers"),
                ("Stacked Line", "line", "stacked"),
                ("100% Stacked Line", "line", "stacked100"),
                ("100% Stacked Line with Markers", "line", "stacked100Markers"),
                ("Area", "area", ""),
                ("Stacked Area", "area", "stacked"),
                ("100% Stacked Area", "area", "stacked100"),
                ("Pie", "pie", ""),
                ("Doughnut", "doughnut", ""),
                ("Scatter", "scatter", ""),
                ("Radar", "radar", ""),
                ("Pareto", "pareto", ""),
            ] {
                let cur = chart.kind == gridcraft_engine::cmd::insert::chart_kind(k, s);
                if ui.selectable_label(cur, l).clicked() {
                    app.run_or_alert("chart.set", json!({"chart": id, "type": k, "subtype": s}));
                }
            }
        });
        if matches!(chart.kind, gridcraft_chart::ChartKind::Pie | gridcraft_chart::ChartKind::Doughnut) {
            let draft = egui::Id::unique(("gridcraft.chart_first_slice_draft", id));
            let current = u32::from(chart.first_slice_angle);
            if let Some(angle) = chart_slider(ui, draft, current, 0..=359, lang.tr("First slice angle")) {
                app.run_or_alert("chart.set", json!({"chart": id, "firstSliceAngle": angle}));
            }
        }
        if chart.kind == gridcraft_chart::ChartKind::Doughnut {
            let draft = egui::Id::unique(("gridcraft.chart_hole_size_draft", id));
            let current = u32::from(chart.hole_size);
            if let Some(hole) = chart_slider(ui, draft, current, 10..=90, lang.tr("Doughnut hole size")) {
                app.run_or_alert("chart.set", json!({"chart": id, "holeSize": hole}));
            }
        }
    });
    ui.collapsing("Legend", |ui| {
        ui.horizontal(|ui| {
            for (l, v) in [("None", "none"), ("Bottom", "bottom"), ("Top", "top"), ("Left", "left"), ("Right", "right")] {
                let cur = format!("{:?}", chart.legend).eq_ignore_ascii_case(v);
                if ui.selectable_label(cur, l).clicked() {
                    app.run_or_alert("chart.set", json!({"chart": id, "legend": v}));
                }
            }
        });
    });
    ui.collapsing("Elements", |ui| {
        let mut dl = chart.data_labels;
        if ui.checkbox(&mut dl, "Data Labels").changed() {
            app.run_or_alert("chart.set", json!({"chart": id, "dataLabels": dl}));
        }
        let mut gl = chart.gridlines;
        if ui.checkbox(&mut gl, "Gridlines").changed() {
            app.run_or_alert("chart.set", json!({"chart": id, "gridlines": gl}));
        }
        ui.horizontal(|ui| {
            ui.label("Horizontal axis title:");
            let field = egui::Id::unique(("gridcraft.chart_x_title", id));
            if let Some(xt) = crate::widgets::committed_text(ui, field, chart.x_title.as_deref().unwrap_or(""), None) {
                app.run_or_alert("chart.set", json!({"chart": id, "xTitle": if xt.is_empty() { Json::Null } else { json!(xt) }}));
            }
        });
        ui.horizontal(|ui| {
            ui.label("Vertical axis title:");
            let field = egui::Id::unique(("gridcraft.chart_y_title", id));
            if let Some(yt) = crate::widgets::committed_text(ui, field, chart.y_title.as_deref().unwrap_or(""), None) {
                app.run_or_alert("chart.set", json!({"chart": id, "yTitle": if yt.is_empty() { Json::Null } else { json!(yt) }}));
            }
        });
    });
    let has_axes = !matches!(
        chart.kind,
        gridcraft_chart::ChartKind::Pie
            | gridcraft_chart::ChartKind::Doughnut
            | gridcraft_chart::ChartKind::Sunburst
            | gridcraft_chart::ChartKind::Treemap
            | gridcraft_chart::ChartKind::Funnel
            | gridcraft_chart::ChartKind::Radar
    );
    if has_axes {
        format_chart_axes(app, ui, &chart, id, expand_axis);
    }
    ui.collapsing("Data Table", |ui| {
        let supported = chart.supports_data_table();
        let mut on = chart.data_table.is_some();
        if ui.add_enabled(supported, egui::Checkbox::new(&mut on, "Show Data Table")).changed() {
            app.run_or_alert("chart.set", json!({"chart": id, "dataTable": on}));
        }
        if !supported {
            ui.label("Available for column, bar, line, area and compatible combo charts.");
        }
        if let Some(table) = &chart.data_table {
            for (label, key, mut value) in [
                ("Show Legend Keys", "dataTableKeys", table.show_keys),
                ("Horizontal Borders", "dataTableHorizontalBorder", table.horizontal_border),
                ("Vertical Borders", "dataTableVerticalBorder", table.vertical_border),
                ("Outline", "dataTableOutline", table.outline),
            ] {
                if ui.checkbox(&mut value, label).changed() {
                    app.run_or_alert("chart.set", json!({"chart": id, key: value}));
                }
            }
        }
    });
    ui.collapsing("Series", |ui| {
        let data = app.session.active().map(|d| gridcraft_chart::resolve(&d.wb, d.wb.active_sheet(), &chart));
        for (i, s) in chart.series.iter().enumerate() {
            let name = data.as_ref().and_then(|d| d.series.get(i)).map(|x| x.name.clone()).unwrap_or_else(|| format!("Series {}", i + 1));
            let col =
                data.as_ref().and_then(|d| d.series.get(i)).map(|x| Color32::from_rgb(x.color[0], x.color[1], x.color[2])).unwrap_or(Color32::GRAY);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 2.0, col);
                ui.label(&name);
                ui.label(egui::RichText::new(&s.values).small().color(crate::theme::Tokens::get(ui.ctx()).text_dim));
                ui.menu_button("Fill…", |ui| {
                    if let Some(c) = crate::widgets::color_palette_fixed(ui, &theme.colors, "Automatic") {
                        app.run_or_alert(
                            "chart.formatSelection",
                            json!({"chart": id, "series": i, "color": if c == "none" { Json::Null } else { json!(c) }}),
                        );
                        ui.close();
                    }
                });
            });
        }
    });
    ui.collapsing("Colors & Layout", |ui| {
        ui.horizontal_wrapped(|ui| {
            for p in ["colorful", "monochrome", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6"] {
                if ui.button(p).clicked() {
                    app.run_or_alert("chart.changeColors", json!({"chart": id, "palette": p}));
                }
            }
        });
        ui.horizontal(|ui| {
            for n in 1..=6 {
                if ui.button(format!("Layout {n}")).clicked() {
                    app.run_or_alert("chart.quickLayout", json!({"chart": id, "layout": n}));
                }
            }
        });
    });
    ui.collapsing("Size", |ui| {
        // Keep the value being typed or dragged between frames; reloading it from the chart every frame threw the edit away.
        let draft = egui::Id::unique(("gridcraft.chart_size_draft", id));
        let current = (chart.anchor.width, chart.anchor.height);
        let (mut w, mut h) = ui.data_mut(|d| d.get_temp::<(f32, f32)>(draft)).unwrap_or(current);
        // A file can make a chart larger than the 4,000 points a field otherwise reaches. The
        // range keeps such a size, so the field shows it instead of clamping it to 4,000.
        let range = |v: f32| 40.0..=v.max(4000.0);
        let a = ui.add(egui::DragValue::new(&mut w).prefix("Width ").range(range(current.0)));
        let b = ui.add(egui::DragValue::new(&mut h).prefix("Height ").range(range(current.1)));
        if a.drag_stopped() || a.lost_focus() || b.drag_stopped() || b.lost_focus() {
            ui.data_mut(|d| d.remove::<(f32, f32)>(draft));
            if !crate::framework::escape_pressed(ui.ctx()) {
                // Only an edited dimension is sent: the other keeps what the chart has, however
                // large a file made it.
                let mut params = serde_json::Map::new();
                params.insert("chart".into(), json!(id));
                if w != current.0 {
                    params.insert("width".into(), json!(w));
                }
                if h != current.1 {
                    params.insert("height".into(), json!(h));
                }
                if params.len() > 1 {
                    app.run_or_alert("chart.set", Json::Object(params));
                }
            }
        } else if a.dragged() || a.has_focus() || b.dragged() || b.has_focus() {
            ui.data_mut(|d| d.insert_temp(draft, (w, h)));
        } else {
            ui.data_mut(|d| d.remove::<(f32, f32)>(draft));
        }
    });
}

/// Text formatting (font, size, bold/italic/underline, colour, alignment) and series fill for the
/// currently selected chart element.
fn format_chart_element_style(
    app: &mut SheetApp,
    ui: &mut Ui,
    chart_id: u32,
    chart: &gridcraft_engine::model::Chart,
    el: ChartElement,
    theme: &gridcraft_engine::model::Theme,
) {
    if chart.element_text_style(el).is_none() {
        ui.label(egui::RichText::new("This element has no text to format.").italics());
        return;
    }
    let eff = chart.effective_text_style(el);
    let (h_align, v_align) = chart_element_alignments(chart, el);
    let default_size = SheetApp::chart_element_default_size(el);
    let cur_font = eff.font.as_deref().unwrap_or("Calibri");
    let cur_size = eff.size.unwrap_or(default_size);
    let cur_bold = eff.bold.unwrap_or(matches!(el, ChartElement::ChartTitle));
    let cur_italic = eff.italic.unwrap_or(false);
    let cur_underline = eff.underline.unwrap_or(false);
    let cur_align = eff.align;
    let cur_valign = eff.valign;
    let apply = |app: &mut SheetApp, key: &str, value: Json| {
        let mut m = SheetApp::chart_element_params(chart_id, el);
        m.insert(key.into(), value);
        app.run_or_alert("chart.formatSelection", Json::Object(m));
    };
    egui::CollapsingHeader::new("Text & Alignment")
        .id_salt(("pane.chart_text_align", chart_id, el))
        .default_open(el != ChartElement::ChartArea)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Font:");
                egui::ComboBox::from_id_salt(("pane.chart_font", chart_id, el)).selected_text(cur_font).width(140.0).show_ui(ui, |ui| {
                    if ui.selectable_label(eff.font.is_none(), "Default (Calibri)").clicked() {
                        apply(app, "font", Json::Null);
                    }
                    for f in crate::ribbon::FONTS {
                        if ui.selectable_label(eff.font.as_deref() == Some(*f), *f).clicked() {
                            apply(app, "font", json!(f));
                        }
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label("Size:");
                let size_label = if cur_size.fract() == 0.0 { format!("{} pt", cur_size as i32) } else { format!("{cur_size:.1} pt") };
                egui::ComboBox::from_id_salt(("pane.chart_size", chart_id, el)).selected_text(size_label).width(72.0).show_ui(ui, |ui| {
                    for sz in [6, 7, 8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 28, 36, 48, 72] {
                        if ui.selectable_label((cur_size - sz as f32).abs() < 0.05, format!("{sz} pt")).clicked() {
                            apply(app, "fontSize", json!(sz));
                        }
                    }
                });
                if ui.selectable_label(cur_bold, egui::RichText::new("B").strong()).on_hover_text("Bold").clicked() {
                    apply(app, "bold", json!(!cur_bold));
                }
                if ui.selectable_label(cur_italic, egui::RichText::new("I").italics()).on_hover_text("Italic").clicked() {
                    apply(app, "italic", json!(!cur_italic));
                }
                if ui.selectable_label(cur_underline, egui::RichText::new("U").underline()).on_hover_text("Underline").clicked() {
                    apply(app, "underline", json!(!cur_underline));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Font color:");
                let swatch = eff.color.and_then(|c| c.resolve(theme)).map(theme::color32).unwrap_or(Color32::from_gray(50));
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 2.0, swatch);
                ui.menu_button("Color…", |ui| {
                    if let Some(c) = crate::widgets::color_palette_fixed(ui, &theme.colors, "Automatic") {
                        apply(app, "textColor", if c == "none" { Json::Null } else { json!(c) });
                        ui.close();
                    }
                });
            });
            if h_align {
                ui.horizontal(|ui| {
                    ui.label("Align:");
                    for (lbl, val, match_v) in [
                        ("Left", "left", ShapeTextAlign::Left),
                        ("Center", "center", ShapeTextAlign::Center),
                        ("Right", "right", ShapeTextAlign::Right),
                    ] {
                        if ui.selectable_label(cur_align == Some(match_v), lbl).clicked() {
                            apply(app, "align", json!(val));
                        }
                    }
                });
            }
            if v_align {
                ui.horizontal(|ui| {
                    ui.label("Vertical:");
                    for (lbl, val, match_v) in [
                        ("Top", "top", ShapeTextAnchor::Top),
                        ("Middle", "middle", ShapeTextAnchor::Middle),
                        ("Bottom", "bottom", ShapeTextAnchor::Bottom),
                    ] {
                        if ui.selectable_label(cur_valign == Some(match_v), lbl).clicked() {
                            apply(app, "valign", json!(val));
                        }
                    }
                });
            }
            if let ChartElement::Series(i) = el {
                ui.horizontal(|ui| {
                    ui.label("Series fill:");
                    let fill_col =
                        chart.series.get(i).and_then(|s| s.color).and_then(|c| c.resolve(theme)).map(theme::color32).unwrap_or(Color32::GRAY);
                    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, 2.0, fill_col);
                    ui.menu_button("Fill…", |ui| {
                        if let Some(c) = crate::widgets::color_palette_fixed(ui, &theme.colors, "Automatic") {
                            apply(app, "color", if c == "none" { Json::Null } else { json!(c) });
                            ui.close();
                        }
                    });
                });
            }
            if ui.button("Reset Element Style").clicked() {
                let mut m = SheetApp::chart_element_params(chart_id, el);
                m.insert("reset".into(), json!(true));
                app.run_or_alert("chart.formatSelection", Json::Object(m));
            }
        });
}

/// Which text alignments the chart renderer honours for `el`: `(horizontal, vertical)`. Axis
/// labels along the bottom are placed by the axis layout (only the category axis takes
/// `lblAlgn`), and the labels of a vertical value axis align within their strip.
fn chart_element_alignments(chart: &gridcraft_engine::model::Chart, el: ChartElement) -> (bool, bool) {
    match el {
        ChartElement::XAxis | ChartElement::YAxis if chart.element_has_label_align(el) => (true, false),
        ChartElement::YAxis if !chart.is_horizontal_bar() => (true, true),
        ChartElement::XAxis | ChartElement::YAxis | ChartElement::PlotArea => (false, false),
        ChartElement::DataTable => (true, false),
        _ => (true, true),
    }
}

/// A chart slider that keeps the value being dragged in a per-chart draft and submits it once
/// through `chart.set` when the interaction ends, like the Size controls. Escape cancels, and a
/// value the chart already has is not sent again.
fn chart_slider(ui: &mut Ui, draft: egui::Id, value: u32, range: std::ops::RangeInclusive<u32>, label: &str) -> Option<u32> {
    let mut current = ui.data_mut(|d| d.get_temp::<u32>(draft)).unwrap_or(value);
    let r = ui.add(egui::Slider::new(&mut current, range).text(label));
    if r.drag_stopped() || r.clicked() || r.lost_focus() {
        ui.data_mut(|d| d.remove::<u32>(draft));
        if crate::framework::escape_pressed(ui.ctx()) || current == value { None } else { Some(current) }
    } else if r.dragged() || r.has_focus() {
        ui.data_mut(|d| d.insert_temp(draft, current));
        None
    } else {
        ui.data_mut(|d| d.remove::<u32>(draft));
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AreaStyleMode {
    Auto,
    None,
    Solid,
}

/// Draws a small color preview swatch with a theme-token border.
fn paint_color_swatch(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
    ui.painter().rect(r, 2.0, color, egui::Stroke::new(1.0, Tokens::get(ui.ctx()).separator), egui::StrokeKind::Inside);
}

/// Draws the Fill section of Format Chart Area (Automatic, No fill, Solid fill + Color).
fn format_chart_fill(
    app: &mut SheetApp,
    ui: &mut Ui,
    chart: &gridcraft_engine::model::Chart,
    theme: &gridcraft_engine::model::Theme,
    lang: crate::i18n::Language,
) {
    let id = chart.id;
    let st = &chart.area_style;
    ui.collapsing(lang.tr("Fill"), |ui| {
        let mut mode = if st.no_fill {
            AreaStyleMode::None
        } else if st.fill.is_some() {
            AreaStyleMode::Solid
        } else {
            AreaStyleMode::Auto
        };
        let before = mode;
        ui.radio_value(&mut mode, AreaStyleMode::Auto, lang.tr("Automatic"));
        ui.radio_value(&mut mode, AreaStyleMode::None, lang.tr("No fill"));
        ui.radio_value(&mut mode, AreaStyleMode::Solid, lang.tr("Solid fill"));
        if mode != before {
            let fill = match mode {
                AreaStyleMode::Auto => "auto",
                AreaStyleMode::None => "none",
                AreaStyleMode::Solid => "#FFFFFF",
            };
            app.run_or_alert("chart.set", json!({"chart": id, "fill": fill}));
        }
        if mode == AreaStyleMode::Solid {
            let current = st.fill.as_ref().and_then(|c| c.resolve(theme)).map(theme::color32).unwrap_or(Color32::WHITE);
            ui.horizontal(|ui| {
                ui.label(lang.tr("Color"));
                paint_color_swatch(ui, current);
                ui.menu_button(lang.tr("Color…"), |ui| {
                    if let Some(c) = crate::widgets::color_palette_fixed(ui, &theme.colors, lang.tr("Automatic")) {
                        app.run_or_alert("chart.set", json!({"chart": id, "fill": if c == "none" { "auto" } else { c.as_str() }}));
                        ui.close();
                    }
                });
            });
        }
    });
}

/// Draws the Border section of Format Chart Area (Automatic, No line, Solid line + Color & Width).
fn format_chart_border(
    app: &mut SheetApp,
    ui: &mut Ui,
    chart: &gridcraft_engine::model::Chart,
    theme: &gridcraft_engine::model::Theme,
    lang: crate::i18n::Language,
) {
    let id = chart.id;
    let st = &chart.area_style;
    ui.collapsing(lang.tr("Border"), |ui| {
        let mut mode = if st.no_line {
            AreaStyleMode::None
        } else if st.line_color.is_some() || st.line_width.is_some() {
            AreaStyleMode::Solid
        } else {
            AreaStyleMode::Auto
        };
        let before = mode;
        ui.radio_value(&mut mode, AreaStyleMode::Auto, lang.tr("Automatic"));
        ui.radio_value(&mut mode, AreaStyleMode::None, lang.tr("No line"));
        ui.radio_value(&mut mode, AreaStyleMode::Solid, lang.tr("Solid line"));
        if mode != before {
            let border = match mode {
                AreaStyleMode::Auto => "auto",
                AreaStyleMode::None => "none",
                AreaStyleMode::Solid => "#D9D9D9",
            };
            app.run_or_alert("chart.set", json!({"chart": id, "border": border}));
        }
        if mode == AreaStyleMode::Solid {
            let current = st.line_color.as_ref().and_then(|c| c.resolve(theme)).map(theme::color32).unwrap_or(Color32::from_rgb(0xD9, 0xD9, 0xD9));
            ui.horizontal(|ui| {
                ui.label(lang.tr("Color"));
                paint_color_swatch(ui, current);
                ui.menu_button(lang.tr("Color…"), |ui| {
                    if let Some(c) = crate::widgets::color_palette_fixed(ui, &theme.colors, lang.tr("Automatic")) {
                        app.run_or_alert("chart.set", json!({"chart": id, "border": if c == "none" { "auto" } else { c.as_str() }}));
                        ui.close();
                    }
                });
            });
            ui.horizontal(|ui| {
                let label = ui.label(lang.tr("Width"));
                let draft = egui::Id::unique(("gridcraft.chart_border_width_draft", id));
                let current_w = st.line_width.unwrap_or(0.75);
                let mut w = ui.data_mut(|d| d.get_temp::<f32>(draft)).unwrap_or(current_w);
                let r = ui.add(egui::DragValue::new(&mut w).speed(0.25).range(0.25..=20.0).suffix(" pt")).labelled_by(label.id);
                if r.drag_stopped() || r.lost_focus() {
                    ui.data_mut(|d| d.remove::<f32>(draft));
                    if !crate::framework::escape_pressed(ui.ctx()) && (w - current_w).abs() > 1e-4 {
                        app.run_or_alert("chart.set", json!({"chart": id, "borderWidth": w}));
                    }
                } else if r.dragged() || r.has_focus() {
                    ui.data_mut(|d| d.insert_temp(draft, w));
                } else {
                    ui.data_mut(|d| d.remove::<f32>(draft));
                }
            });
        }
    });
}

/// Renders the X/Y axis formatting sections for cartesian/statistical charts, labelling axes by
/// visual orientation and hiding rotation/alignment controls where the chart renderer ignores them.
fn format_chart_axes(app: &mut SheetApp, ui: &mut Ui, chart: &gridcraft_chart::Chart, id: u32, expand_axis: Option<crate::grid::ChartAxisTarget>) {
    let lang = crate::i18n::current(ui.ctx());
    let horizontal_bars = matches!(
        chart.kind,
        gridcraft_chart::ChartKind::BarClustered | gridcraft_chart::ChartKind::BarStacked | gridcraft_chart::ChartKind::BarStacked100
    );
    let numeric_x =
        matches!(chart.kind, gridcraft_chart::ChartKind::Scatter | gridcraft_chart::ChartKind::ScatterLines | gridcraft_chart::ChartKind::Bubble);
    let supports_x_rot_align = !horizontal_bars && !numeric_x;
    let (x_title, y_title) = if horizontal_bars { ("Vertical Axis", "Horizontal Axis") } else { ("Horizontal Axis", "Vertical Axis") };

    let x_header = egui::CollapsingHeader::new(lang.tr(x_title))
        .id_salt(("gridcraft.chart_x_axis", id))
        .open(if expand_axis == Some(crate::grid::ChartAxisTarget::X) { Some(true) } else { None });
    x_header.show(ui, |ui| {
        let mut show = !chart.x_axis.hide_labels;
        if ui.checkbox(&mut show, lang.tr("Show labels")).changed() {
            app.run_or_alert("chart.set", json!({"chart": id, "xAxisHideLabels": !show}));
        }
        ui.horizontal(|ui| {
            let lbl = ui.label(lang.tr("Font size:"));
            let draft = egui::Id::unique(("gridcraft.chart_x_font_size_draft", id));
            let cur_sz = chart.x_axis.font_size.unwrap_or(9.0);
            if let Some(sz) = chart_drag_f32(ui, draft, cur_sz, 4.0..=72.0, 0.5, " pt", lbl.id) {
                app.run_or_alert("chart.set", json!({"chart": id, "xAxisFontSize": sz}));
            }
            if ui.selectable_label(chart.x_axis.font_size.is_none(), lang.tr("Auto")).clicked() && chart.x_axis.font_size.is_some() {
                ui.data_mut(|d| d.remove::<f32>(draft));
                app.run_or_alert("chart.set", json!({"chart": id, "xAxisFontSize": Json::Null}));
            }
        });
        if supports_x_rot_align {
            let deg_draft = egui::Id::unique(("gridcraft.chart_x_rot_draft", id));
            ui.label(lang.tr("Text direction:"));
            ui.horizontal_wrapped(|ui| {
                let rot = chart.x_axis.rotation;
                if ui.selectable_label(rot.is_none(), lang.tr("Auto")).clicked() && rot.is_some() {
                    ui.data_mut(|d| d.remove::<(i32, bool)>(deg_draft));
                    app.run_or_alert("chart.set", json!({"chart": id, "xAxisRotation": Json::Null}));
                }
                for (label, deg) in [("Horizontal (0°)", 0.0f32), ("Angled (-45°)", -45.0), ("Vertical (-90°)", -90.0), ("Rotated (90°)", 90.0)] {
                    let active = rot.is_some_and(|r| (r - deg).abs() < 0.5);
                    if ui.selectable_label(active, lang.tr(label)).clicked() && !active {
                        ui.data_mut(|d| d.remove::<(i32, bool)>(deg_draft));
                        app.run_or_alert("chart.set", json!({"chart": id, "xAxisRotation": deg}));
                    }
                }
            });
            let base_deg = chart.x_axis.rotation.unwrap_or(0.0).round() as i32;
            let (mut deg, mut dirty) = ui.data_mut(|d| d.get_temp::<(i32, bool)>(deg_draft)).unwrap_or((base_deg, false));
            let prev_deg = deg;
            let sl = ui.add(egui::Slider::new(&mut deg, -90..=90).suffix("°").text(lang.tr("Angle")));
            if sl.changed() || deg != prev_deg {
                dirty = true;
            }
            if sl.drag_stopped() || sl.clicked() || sl.lost_focus() {
                ui.data_mut(|d| d.remove::<(i32, bool)>(deg_draft));
                if dirty && !crate::framework::escape_pressed(ui.ctx()) && chart.x_axis.rotation.is_none_or(|r| (r - deg as f32).abs() >= 0.5) {
                    app.run_or_alert("chart.set", json!({"chart": id, "xAxisRotation": deg}));
                }
            } else if sl.dragged() || sl.has_focus() {
                ui.data_mut(|d| d.insert_temp(deg_draft, (deg, dirty)));
            } else {
                ui.data_mut(|d| d.remove::<(i32, bool)>(deg_draft));
            }
            ui.horizontal(|ui| {
                ui.label(lang.tr("Alignment:"));
                let cur = chart.x_axis.align.unwrap_or(gridcraft_chart::AxisLabelAlign::Center);
                for (label, val, variant) in [
                    ("Left", "left", gridcraft_chart::AxisLabelAlign::Left),
                    ("Center", "center", gridcraft_chart::AxisLabelAlign::Center),
                    ("Right", "right", gridcraft_chart::AxisLabelAlign::Right),
                ] {
                    if ui.selectable_label(cur == variant, lang.tr(label)).clicked() && cur != variant {
                        app.run_or_alert("chart.set", json!({"chart": id, "xAxisAlign": val}));
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            let lbl = ui.label(lang.tr("Interval:"));
            let draft = egui::Id::unique(("gridcraft.chart_x_skip_draft", id));
            if ui.selectable_label(chart.x_axis.tick_label_skip.is_none(), lang.tr("Auto")).clicked() && chart.x_axis.tick_label_skip.is_some() {
                ui.data_mut(|d| d.remove::<u32>(draft));
                app.run_or_alert("chart.set", json!({"chart": id, "xAxisLabelSkip": Json::Null}));
            }
            if ui.selectable_label(chart.x_axis.tick_label_skip == Some(1), lang.tr("All")).clicked() && chart.x_axis.tick_label_skip != Some(1) {
                ui.data_mut(|d| d.remove::<u32>(draft));
                app.run_or_alert("chart.set", json!({"chart": id, "xAxisLabelSkip": 1}));
            }
            let cur_skip = chart.x_axis.tick_label_skip.unwrap_or(1);
            if let Some(skip) = chart_drag_u32(ui, draft, cur_skip, 1..=100, "Every ", lbl.id) {
                app.run_or_alert("chart.set", json!({"chart": id, "xAxisLabelSkip": skip}));
            }
        });
    });

    let y_header = egui::CollapsingHeader::new(lang.tr(y_title))
        .id_salt(("gridcraft.chart_y_axis", id))
        .open(if expand_axis == Some(crate::grid::ChartAxisTarget::Y) { Some(true) } else { None });
    y_header.show(ui, |ui| {
        let mut show = !chart.y_axis.hide_labels;
        if ui.checkbox(&mut show, lang.tr("Show labels")).changed() {
            app.run_or_alert("chart.set", json!({"chart": id, "yAxisHideLabels": !show}));
        }
        ui.horizontal(|ui| {
            let lbl = ui.label(lang.tr("Font size:"));
            let draft = egui::Id::unique(("gridcraft.chart_y_font_size_draft", id));
            let cur_sz = chart.y_axis.font_size.unwrap_or(9.0);
            if let Some(sz) = chart_drag_f32(ui, draft, cur_sz, 4.0..=72.0, 0.5, " pt", lbl.id) {
                app.run_or_alert("chart.set", json!({"chart": id, "yAxisFontSize": sz}));
            }
            if ui.selectable_label(chart.y_axis.font_size.is_none(), lang.tr("Auto")).clicked() && chart.y_axis.font_size.is_some() {
                ui.data_mut(|d| d.remove::<f32>(draft));
                app.run_or_alert("chart.set", json!({"chart": id, "yAxisFontSize": Json::Null}));
            }
        });
    });
}

/// A chart floating-point `DragValue` buffered in per-chart draft state and committed once when the
/// drag ends or focus leaves, matching the Size controls so dragging never floods undo history.
fn chart_drag_f32(
    ui: &mut Ui,
    draft: egui::Id,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    speed: f64,
    suffix: &str,
    labelled_by: egui::Id,
) -> Option<f32> {
    let mut current = ui.data_mut(|d| d.get_temp::<f32>(draft)).unwrap_or(value);
    let r = ui.add(egui::DragValue::new(&mut current).speed(speed).range(range).suffix(suffix)).labelled_by(labelled_by);
    if r.drag_stopped() || r.lost_focus() {
        ui.data_mut(|d| d.remove::<f32>(draft));
        if crate::framework::escape_pressed(ui.ctx()) || (current - value).abs() <= 0.01 { None } else { Some(current) }
    } else if r.dragged() || r.has_focus() {
        ui.data_mut(|d| d.insert_temp(draft, current));
        None
    } else {
        ui.data_mut(|d| d.remove::<f32>(draft));
        None
    }
}

/// A chart integer `DragValue` buffered in per-chart draft state and committed once when the drag
/// ends or focus leaves.
fn chart_drag_u32(
    ui: &mut Ui,
    draft: egui::Id,
    value: u32,
    range: std::ops::RangeInclusive<u32>,
    prefix: &str,
    labelled_by: egui::Id,
) -> Option<u32> {
    let mut current = ui.data_mut(|d| d.get_temp::<u32>(draft)).unwrap_or(value);
    let r = ui.add(egui::DragValue::new(&mut current).range(range).prefix(prefix)).labelled_by(labelled_by);
    if r.drag_stopped() || r.lost_focus() {
        ui.data_mut(|d| d.remove::<u32>(draft));
        if crate::framework::escape_pressed(ui.ctx()) || current == value { None } else { Some(current) }
    } else if r.dragged() || r.has_focus() {
        ui.data_mut(|d| d.insert_temp(draft, current));
        None
    } else {
        ui.data_mut(|d| d.remove::<u32>(draft));
        None
    }
}
