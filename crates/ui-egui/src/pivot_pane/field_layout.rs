use egui::{DragAndDrop, Id, Rect, Sense, Ui, vec2};
use serde_json::{Value as Json, json};

use crate::SheetApp;
use crate::dnd;
use crate::i18n;
use crate::theme::{self, Tokens};

const VALUES_FIELD: &str = "Σ Values";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Area {
    Filters,
    Columns,
    Rows,
    Values,
}

impl Area {
    const WELLS: [(Self, &str); 4] = [(Self::Filters, "Filters"), (Self::Columns, "Columns"), (Self::Rows, "Rows"), (Self::Values, "Values")];
    const ADD: [(Self, &str); 4] = [
        (Self::Filters, "Add to Report Filter"),
        (Self::Rows, "Add to Row Labels"),
        (Self::Columns, "Add to Column Labels"),
        (Self::Values, "Add to Values"),
    ];
    const MOVE: [(Self, &str); 4] = [
        (Self::Rows, "Move to Row Labels"),
        (Self::Columns, "Move to Column Labels"),
        (Self::Filters, "Move to Report Filter"),
        (Self::Values, "Move to Values"),
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Filters => "filters",
            Self::Columns => "columns",
            Self::Rows => "rows",
            Self::Values => "values",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Source {
    List,
    Chip { area: Area, index: usize },
    ValuesAxis(Area),
}

impl Source {
    fn can_place(self, calculated: bool, to: Area) -> bool {
        if matches!(self, Self::ValuesAxis(_)) {
            return matches!(to, Area::Rows | Area::Columns);
        }
        !calculated || to == Area::Values
    }
}

struct Drag {
    pane: Id,
    source: Source,
    field: String,
    caption: Option<String>,
    calculated: bool,
}

#[derive(Clone, Copy)]
struct Chip<'a> {
    source: Source,
    field: &'a str,
    caption: &'a str,
    calculated: bool,
}

pub(super) struct FieldLayout<'a> {
    pivot: &'a str,
    info: &'a Json,
    // Indices are valid only for the sheet, PivotTable, and revision that began the drag.
    pane: Id,
}

impl<'a> FieldLayout<'a> {
    pub(super) fn new(pivot: &'a str, info: &'a Json, pane: Id) -> Self {
        Self { pivot, info, pane }
    }

    pub(super) fn fields(&self) -> &[Json] {
        self.info["fields"].as_array().map_or(&[], Vec::as_slice)
    }

    pub(super) fn pivot(&self) -> &'a str {
        self.pivot
    }

    pub(super) fn info(&self) -> &'a Json {
        self.info
    }

    pub(super) fn add_menu(&self, app: &mut SheetApp, ui: &mut Ui, field: &str, calculated: bool) {
        let lang = i18n::current(ui.ctx());
        let label = lang.tr("Add to…");
        let button = ui.button(label).accessible_name(format!("{label}: {field}"));
        egui::Popup::menu(&button).show(|ui| {
            for (to, label) in Area::ADD {
                if ui.add_enabled(Source::List.can_place(calculated, to), egui::Button::new(lang.tr(label))).clicked() {
                    self.place(app, Source::List, field, to, None);
                    ui.close();
                }
            }
        });
    }

    pub(super) fn drag_list_field(&self, ui: &Ui, checkbox: &egui::Response, field: &str, calculated: bool) {
        // Extend the checkbox's own hit target so the gesture resolves to either a click or a drag.
        dnd::drag_source_with(ui, &checkbox.interact(Sense::DRAG), || Drag {
            pane: self.pane,
            source: Source::List,
            field: field.into(),
            caption: None,
            calculated,
        });
    }

    fn chips(&self, area: Area) -> Vec<Chip<'a>> {
        let mut chips: Vec<_> = self.info[area.key()]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| area != Area::Filters || f["report"].as_bool() != Some(false))
            .enumerate()
            .filter_map(|(index, f)| {
                let field = f["field"].as_str()?;
                let calculated = area == Area::Values
                    && self
                        .fields()
                        .iter()
                        .any(|src| src["calculated"].as_bool() == Some(true) && src["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(field)));
                Some(Chip {
                    source: Source::Chip { area, index },
                    field,
                    caption: f["name"].as_str().or_else(|| f["caption"].as_str()).unwrap_or(field),
                    calculated,
                })
            })
            .collect();
        let values_area = if self.info["valuesOnRows"].as_bool() == Some(true) { Area::Rows } else { Area::Columns };
        if area == values_area && self.info["values"].as_array().is_some_and(|v| v.len() > 1) {
            let at = self.info["valuesPosition"].as_u64().map_or(chips.len(), |p| (p as usize).min(chips.len()));
            chips.insert(at, Chip { source: Source::ValuesAxis(area), field: VALUES_FIELD, caption: VALUES_FIELD, calculated: false });
        }
        chips
    }

    pub(super) fn show_wells(&self, app: &mut SheetApp, ui: &mut Ui) {
        let lang = i18n::current(ui.ctx());
        let t = Tokens::get(ui.ctx());
        ui.columns(2, |cols| {
            for (i, (area, label)) in Area::WELLS.into_iter().enumerate() {
                let ui = &mut cols[i % 2];
                ui.push_id(area, |ui| {
                    ui.label(egui::RichText::new(lang.tr(label)).strong());
                    let chips = self.chips(area);
                    let frame = egui::Frame::NONE.fill(t.window).corner_radius(4.0).inner_margin(4.0).show(ui, |ui| {
                        ui.set_min_size(vec2(ui.available_width(), 60.0));
                        chips.iter().enumerate().map(|(i, chip)| self.chip(app, ui, area, *chip, i, &chips)).collect::<Vec<_>>()
                    });
                    self.drop_in_well(app, ui, area, &chips, &frame.inner, frame.response.rect.intersect(ui.clip_rect()));
                });
            }
        });
        if let Some(drag) = DragAndDrop::payload::<Drag>(ui.ctx()).filter(|d| d.pane == self.pane)
            && let Some(pointer) = ui.input(|i| i.pointer.interact_pos())
        {
            dnd::ghost(ui, drag.caption.as_deref().unwrap_or(&drag.field), pointer);
        }
    }

    fn chip(&self, app: &mut SheetApp, ui: &mut Ui, area: Area, chip: Chip<'a>, i: usize, chips: &[Chip<'_>]) -> Rect {
        let t = Tokens::get(ui.ctx());
        let button = ui
            .push_id(chip.source, |ui| {
                ui.add(
                    egui::Button::new(egui::RichText::new(format!("{} ▾", chip.caption)).font(theme::ui_font(12.0)))
                        .fill(t.ribbon)
                        .sense(Sense::click_and_drag())
                        .min_size(vec2(ui.available_width(), 20.0)),
                )
            })
            .inner;
        dnd::drag_source_with(ui, &button, || Drag {
            pane: self.pane,
            source: chip.source,
            field: chip.field.into(),
            caption: (chip.field != chip.caption).then(|| chip.caption.into()),
            calculated: chip.calculated,
        });
        egui::Popup::menu(&button).show(|ui| self.chip_menu(app, ui, area, chip, i, chips));
        button.rect
    }

    fn chip_menu(&self, app: &mut SheetApp, ui: &mut Ui, area: Area, chip: Chip<'_>, i: usize, chips: &[Chip<'_>]) {
        let lang = i18n::current(ui.ctx());
        let last = chips.len() - 1;
        for (target, label) in [(i.saturating_sub(1), "Move Up"), ((i + 1).min(last), "Move Down"), (0, "Move to Beginning"), (last, "Move to End")] {
            if ui.add_enabled(i != target, egui::Button::new(lang.tr(label))).clicked() {
                self.place(app, chip.source, chip.field, area, Some(target));
                ui.close();
            }
        }
        ui.separator();
        for (to, label) in Area::MOVE {
            if to != area && ui.add_enabled(chip.source.can_place(chip.calculated, to), egui::Button::new(lang.tr(label))).clicked() {
                self.place(app, chip.source, chip.field, to, None);
                ui.close();
            }
        }
        let Source::Chip { index, .. } = chip.source else { return };
        ui.separator();
        if area == Area::Values {
            self.value_menu(app, ui, index, chip.calculated);
        } else if matches!(area, Area::Rows | Area::Columns) {
            self.axis_menu(app, ui, area, index, chip.caption);
        }
        if ui.button(lang.tr("Remove Field")).clicked() {
            self.dispatch(app, "pivot.removeField", json!({"pivot": self.pivot, "index": index, "area": area.key()}));
            ui.close();
        }
    }

    fn value_menu(&self, app: &mut SheetApp, ui: &mut Ui, index: usize, calculated: bool) {
        const TOP_FUNCS: [(&str, &str); 6] = [
            ("sum", "Summarize by Sum"),
            ("count", "Summarize by Count"),
            ("distinctCount", "Summarize by Distinct Count"),
            ("average", "Summarize by Average"),
            ("max", "Summarize by Max"),
            ("min", "Summarize by Min"),
        ];
        let lang = i18n::current(ui.ctx());
        for (func, label) in TOP_FUNCS {
            if calculated && func == "distinctCount" {
                continue;
            }
            if ui.button(lang.tr(label)).clicked() {
                self.dispatch(app, "pivot.valueSettings", json!({"pivot": self.pivot, "index": index, "func": func}));
                ui.close();
            }
        }
        // Every other summary function, as Value Field Settings lists them.
        ui.menu_button(lang.tr("More Summarize By"), |ui| {
            for f in gridcraft_engine::model::PivotFunc::ALL {
                let (func, label, _) = crate::dialogs::value_func_info(*f);
                if TOP_FUNCS.iter().any(|(top, _)| *top == func) {
                    continue;
                }
                if ui.button(lang.tr(label)).clicked() {
                    self.dispatch(app, "pivot.valueSettings", json!({"pivot": self.pivot, "index": index, "func": func}));
                    ui.close();
                }
            }
        });
        for (show, label) in [
            ("normal", "Show as No Calculation"),
            ("percentOfGrandTotal", "Show as % of Grand Total"),
            ("runningTotal", "Show as Running Total"),
            ("rank", "Show as Rank"),
        ] {
            if ui.button(lang.tr(label)).clicked() {
                self.dispatch(app, "pivot.valueSettings", json!({"pivot": self.pivot, "index": index, "showAs": show}));
                ui.close();
            }
        }
        ui.menu_button(lang.tr("More Show Values As"), |ui| {
            for (show, label, base_item) in [
                ("percentOfColumnTotal", "% of Column Total", None),
                ("percentOfRowTotal", "% of Row Total", None),
                ("percentOfParentRowTotal", "% of Parent Row Total", None),
                ("percentOfParentColumnTotal", "% of Parent Column Total", None),
                ("percentOfParentTotal", "% of Parent Total", None),
                ("differenceFrom", "Difference From (Previous)", Some("(previous)")),
                ("percentDifferenceFrom", "% Difference From (Previous)", Some("(previous)")),
                ("percentOf", "% Of (Previous)", Some("(previous)")),
                ("percentRunningTotal", "% Running Total In", None),
                ("rankSmallestToLargest", "Rank Smallest to Largest", None),
                ("index", "Index", None),
            ] {
                if ui.button(lang.tr(label)).clicked() {
                    let mut params = json!({"pivot": self.pivot, "index": index, "showAs": show});
                    if let Some(bi) = base_item {
                        params["baseItem"] = json!(bi);
                    }
                    self.dispatch(app, "pivot.valueSettings", params);
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.button(lang.tr("Value Field Settings…")).clicked() {
            app.open_dialog("pivotValueSettings", json!({"pivot": self.pivot, "index": index, "deferred": app.grid.pivot_defer.enabled}));
            ui.close();
        }
        ui.separator();
    }

    fn axis_menu(&self, app: &mut SheetApp, ui: &mut Ui, area: Area, index: usize, field: &str) {
        let lang = i18n::current(ui.ctx());
        let table_sub = self.info["subtotals"].as_str() != Some("none");
        let mut field_sub = self.info[area.key()].get(index).and_then(|f| f["subtotal"].as_bool()).unwrap_or(table_sub);
        if ui.checkbox(&mut field_sub, lang.tr("Subtotals")).changed() {
            self.dispatch(app, "pivot.subtotals", json!({"pivot": self.pivot, "field": field, "subtotal": field_sub}));
            ui.close();
        }
        ui.separator();
        for (order, label) in [("asc", "Sort A to Z"), ("desc", "Sort Z to A")] {
            if ui.button(lang.tr(label)).clicked() {
                self.dispatch(app, "pivot.sort", json!({"pivot": self.pivot, "field": field, "order": order}));
                ui.close();
            }
        }
        ui.separator();
        for (by, label) in [
            ("years", "Group by Years"),
            ("quarters", "Group by Quarters"),
            ("months", "Group by Months"),
            ("days", "Group by Days"),
            ("none", "Ungroup"),
        ] {
            if ui.button(lang.tr(label)).clicked() {
                self.dispatch(app, "pivot.group", json!({"pivot": self.pivot, "field": field, "by": by}));
                ui.close();
            }
        }
        ui.menu_button(lang.tr("More Date Grouping"), |ui| {
            for (levels, label) in [
                (json!(["years", "quarters", "months"]), "Years + Quarters + Months"),
                (json!(["years", "quarters"]), "Years + Quarters"),
                (json!(["years", "months"]), "Years + Months"),
            ] {
                if ui.button(lang.tr(label)).clicked() {
                    self.dispatch(app, "pivot.group", json!({"pivot": self.pivot, "field": field, "by": levels}));
                    ui.close();
                }
            }
        });
        if ui.button(lang.tr("Group…")).clicked() {
            app.open_dialog("pivotGroup", json!({"pivot": self.pivot, "field": field, "deferred": app.grid.pivot_defer.enabled}));
            ui.close();
        }
        ui.separator();
    }

    fn place(&self, app: &mut SheetApp, source: Source, field: &str, to: Area, pos: Option<usize>) {
        let (command, mut params) = match source {
            Source::List => ("pivot.addField", json!({"pivot": self.pivot, "field": field, "area": to.key()})),
            Source::Chip { area, index } => ("pivot.moveField", json!({"pivot": self.pivot, "index": index, "from": area.key(), "to": to.key()})),
            Source::ValuesAxis(area) => ("pivot.moveField", json!({"pivot": self.pivot, "field": VALUES_FIELD, "from": area.key(), "to": to.key()})),
        };
        if let Some(pos) = pos {
            params["panePosition"] = json!(pos);
        }
        self.dispatch(app, command, params);
    }

    fn dispatch(&self, app: &mut SheetApp, command: &'static str, params: Json) {
        super::dispatch_layout(app, self.info, command, params);
    }

    fn drop_in_well(&self, app: &mut SheetApp, ui: &Ui, area: Area, chips: &[Chip<'_>], rects: &[Rect], zone: Rect) {
        let Some(drag) = DragAndDrop::payload::<Drag>(ui.ctx()).filter(|d| d.pane == self.pane && d.source.can_place(d.calculated, area)) else {
            return;
        };
        let Some(pointer) = ui.input(|i| i.pointer.interact_pos()).filter(|p| zone.contains(*p)) else { return };
        let slot = dnd::insert_index(rects, pointer.y);
        dnd::drop_marker_at(ui, zone, rects, slot);
        if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
            DragAndDrop::take_payload::<Drag>(ui.ctx());
            // A move removes its source before inserting. A dimension can also already be
            // present in the destination; only Values can hold repeated source fields.
            let same = chips.iter().position(|c| c.source == drag.source);
            let existing = same.or_else(|| {
                if area == Area::Values {
                    return None;
                }
                chips.iter().position(|c| matches!(c.source, Source::Chip { .. }) && c.field.eq_ignore_ascii_case(&drag.field))
            });
            // Moving one of the last two Values removes the synthetic axis chip too.
            let values_area = if self.info["valuesOnRows"].as_bool() == Some(true) { Area::Rows } else { Area::Columns };
            let values_axis_removed_before_slot = area == values_area
                && matches!(drag.source, Source::Chip { area: Area::Values, .. })
                && self.info["values"].as_array().is_some_and(|v| v.len() == 2)
                && chips.iter().take(slot).any(|c| c.source == Source::ValuesAxis(values_area));
            let index = slot - usize::from(existing.is_some_and(|i| i < slot)) - usize::from(values_axis_removed_before_slot);
            let original_slot = if drag.source == Source::List { existing } else { same };
            if original_slot != Some(index) {
                self.place(app, drag.source, &drag.field, area, Some(index));
            }
        }
    }
}
