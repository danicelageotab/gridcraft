//! Automate › Macros in the window: recording (with "Recording · 7 steps" and Stop in the status
//! bar), running a macro and answering its questions (approve it, make room for its output), the
//! Macros dialog (macros, Automate scripts and a file's VBA macros), the VBA Code viewer, Macro
//! Options, the Record Macro dialog and macro shortcuts (Ctrl+Shift+letter, ⌘⇧letter on a Mac).
//! Everything goes through the `macro.*` and `automate.*` commands.

use std::sync::Arc;

use egui::{Sense, Ui, vec2};
use serde_json::{Value as Json, json};

use crate::SheetApp;
use crate::code_editor::{self, Lang};
use crate::dialogs::Dialog;
use crate::theme::{self, Syntax, Tokens};

/// Shortcut rules live in the engine, so the dialogs and `macro.record` agree.
pub use gridcraft_engine::macros::{RESERVED_SHORTCUTS, parse_shortcut, shortcut_conflict, shortcut_text};

/// How many macros the Run Macro menu keeps as recent.
const RECENT: usize = 8;
/// Byte size above which the VBA Code viewer skips syntax colouring and renders as plain text.
const VBA_HIGHLIGHT_CAP: usize = 256 << 10;
/// Byte size above which the VBA Code viewer truncates displayed text with a read-only banner.
const VBA_DISPLAY_CAP: usize = 1 << 20;

/// Cached `macro.vba` result for one workbook's VBA project so opening Macros and then
/// Edit / View Code decompresses the project only once.
#[derive(Clone, Debug)]
struct VbaCache {
    doc: u64,
    project: Arc<Vec<u8>>,
    result: Json,
}

#[derive(Clone, PartialEq)]
struct VbaGalleyKey {
    doc: u64,
    module: String,
    code_len: usize,
    lang: Lang,
    plain: egui::Color32,
    syntax: Syntax,
    pixels_per_point: u32,
}

#[derive(Clone)]
struct VbaGalleyCache {
    key: VbaGalleyKey,
    galley: Arc<egui::Galley>,
}

impl std::fmt::Debug for VbaGalleyCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VbaGalleyCache")
            .field("doc", &self.key.doc)
            .field("module", &self.key.module)
            .field("code_len", &self.key.code_len)
            .field("lang", &self.key.lang)
            .finish_non_exhaustive()
    }
}

/// Macro state that belongs to the window, not the workbook.
#[derive(Clone, Debug)]
pub struct MacroUi {
    /// Use Relative References: record steps relative to the selection when recording started.
    pub relative: bool,
    /// Macros run from this window, most recent first (Run Macro's menu).
    pub recent: Vec<String>,
    /// A question from a macro command, answered with one of its buttons.
    pub question: Option<Question>,
    /// The step editor, while it is open.
    pub editor: Option<crate::macro_editor::Editor>,
    /// A debugger result from a question's button, for the editor to take in.
    pub debug_result: Option<Json>,
    /// Full `macro.vba` result kept between opening Macros and opening VBA Code.
    vba_cache: Option<VbaCache>,
    /// Shaped galley for the currently shown module in the VBA Code viewer.
    vba_galley: Option<VbaGalleyCache>,
}

impl Default for MacroUi {
    fn default() -> Self {
        MacroUi { relative: true, recent: vec![], question: None, editor: None, debug_result: None, vba_cache: None, vba_galley: None }
    }
}

impl MacroUi {
    fn note_recent(&mut self, name: &str) {
        self.recent.retain(|n| !n.eq_ignore_ascii_case(name));
        self.recent.insert(0, name.to_string());
        self.recent.truncate(RECENT);
    }
}

/// A question from a command (approve this macro? overwrite the data in the way?). Each choice
/// runs the command again with its parameters added; Cancel drops it.
#[derive(Clone, Debug)]
pub struct Question {
    /// The workbook (`DocState::uid`) the question is about: the answer runs only there.
    pub doc: u64,
    pub title: String,
    pub text: String,
    pub command: String,
    pub params: Json,
    pub choices: Vec<(String, Json)>,
}

/// The macros of the active workbook: (name, description, shortcut).
pub fn macro_list(app: &SheetApp) -> Vec<(String, String, Option<String>)> {
    app.session
        .active()
        .map(|d| d.wb.macros.iter().map(|m| (m.name.clone(), m.description.clone(), m.shortcut.clone())).collect())
        .unwrap_or_default()
}

/// How many commands the recorder has captured, while recording.
pub fn recorded_steps(app: &SheetApp) -> Option<usize> {
    app.session.recorder.as_ref().map(|r| r.steps.len().saturating_add(r.dropped))
}

/// Record Macro / Stop Recording: opens the Record Macro dialog, or stops and saves what was
/// recorded as a macro.
pub fn toggle_recording(app: &mut SheetApp) {
    if app.session.is_recording() {
        stop_recording(app);
    } else {
        app.open_dialog("recordMacro", json!({}));
    }
}

/// Stops recording and says what was saved.
pub fn stop_recording(app: &mut SheetApp) {
    match app.run("macro.record", json!({"stop": true})) {
        Ok(v) => match v["saved"].as_str() {
            Some(name) => {
                let steps = v["steps"].as_u64().unwrap_or(0);
                app.macros.note_recent(name);
                let lang = app.ui.language;
                let saved = if steps == 1 { "Saved macro “{name}” ({steps} step)" } else { "Saved macro “{name}” ({steps} steps)" };
                let mut text = lang.tr_fill(saved, &[("name", name), ("steps", &steps.to_string())]);
                if let Some(k) = v["shortcutDropped"].as_str() {
                    text.push(' ');
                    text.push_str(&lang.tr_fill("without {key}: another macro took it while recording", &[("key", k)]));
                }
                app.toast = Some((text, crate::now_ms()));
            }
            None => app.toast = Some((app.ui.language.tr("Recording stopped").into(), crate::now_ms())),
        },
        Err(e) => app.message = Some(("Record Macro".into(), crate::clean_error(&e))),
    }
}

/// Runs macro `name` on the selection; its questions (approve, make room) become a prompt.
pub fn run_macro(app: &mut SheetApp, name: &str) {
    call(app, "Run Macro", "macro.run", json!({"name": name}));
}

/// Runs a macro command. Errors are shown; a question (approve it, overwrite or move the data in
/// the way) becomes a prompt whose buttons run it again. `Some` with the result when it ran.
pub fn call(app: &mut SheetApp, title: &str, id: &str, params: Json) -> Option<Json> {
    match app.run(id, params.clone()) {
        Ok(v) => {
            note_result(app, id, &params, &v);
            Some(v)
        }
        Err(e) => {
            if !ask(app, title, id, &params, &e) {
                app.message = Some((title.into(), crate::clean_error(&e)));
            }
            None
        }
    }
}

/// The question in an engine error that asks something: `approve: …` or `confirm: …`.
fn question_text(e: &str, prefix: &str) -> Option<String> {
    let rest = e.split_once(prefix)?.1;
    Some(rest.split_once(" (run again with").map(|(q, _)| q).unwrap_or(rest).to_string())
}

/// Turns a question from command `id` into a prompt whose buttons run it again: Run for a macro
/// that needs approval; Overwrite, Shift Down or Shift Right for a macro whose output would land
/// on data; OK (`overwrite: true`) for anything else. False when `e` is not a question.
pub fn ask(app: &mut SheetApp, title: &str, id: &str, params: &Json, e: &str) -> bool {
    let (text, choices) = if let Some(q) = question_text(e, "approve: ") {
        (q, vec![("Run".to_string(), json!({"approve": true}))])
    } else if let Some(q) = question_text(e, "confirm: ") {
        if id.starts_with("macro.") {
            // The engine's hint for programs ("run again with onConflict …") becomes the buttons.
            let what = q.split_once(" Overwrite them").map(|(a, _)| a).unwrap_or(&q).trim_end_matches(['.', ' ']);
            (
                format!("{what}. Overwrite them, or move the data out of the way?"),
                vec![
                    ("Overwrite".to_string(), json!({"onConflict": "overwrite"})),
                    ("Shift Down".to_string(), json!({"onConflict": "shiftDown"})),
                    ("Shift Right".to_string(), json!({"onConflict": "shiftRight"})),
                ],
            )
        } else {
            (q, vec![("OK".to_string(), json!({"overwrite": true}))])
        }
    } else {
        return false;
    };
    let doc = app.session.active().map_or(0, |d| d.uid);
    app.macros.question = Some(Question { doc, title: title.into(), text, command: id.into(), params: params.clone(), choices });
    true
}

/// After a macro command ran (directly or from a prompt's button): remember the macro and say
/// what it did.
pub fn note_result(app: &mut SheetApp, id: &str, params: &Json, v: &Json) {
    if id == "macro.debug" {
        app.macros.debug_result = Some(v.clone());
        return;
    }
    if id != "macro.run" {
        return;
    }
    let name = v["macro"].as_str().or(params["name"].as_str()).unwrap_or_default().to_string();
    if name.is_empty() {
        return;
    }
    app.macros.note_recent(&name);
    let ran = v["ran"].as_u64().unwrap_or(0);
    let lang = app.ui.language;
    let text = match v["stopped"].as_str() {
        Some(msg) => lang.tr_fill("Macro “{name}” stopped: {message}", &[("name", &name), ("message", msg)]),
        None => {
            let ran_text = if ran == 1 { "Ran macro “{name}” ({steps} step)" } else { "Ran macro “{name}” ({steps} steps)" };
            lang.tr_fill(ran_text, &[("name", &name), ("steps", &ran.to_string())])
        }
    };
    app.toast = Some((text, crate::now_ms()));
}

/// Drops the step editor once its workbook is closed, or once no window shows it (the window it
/// was shown in closed while the workbook stays open in another). The editor's dialog stays with
/// its window, so it may not be drawn again to notice.
pub fn forget_closed_editor(app: &mut SheetApp) {
    if app
        .macros
        .editor
        .as_ref()
        .is_some_and(|ed| !app.session.documents().iter().any(|d| d.uid == ed.doc) || app.window_with_dialog("macroEditor").is_none())
    {
        app.macros.editor = None;
        app.grid.macro_overlay = None;
    }
    if app.window_with_dialog("macros").is_none() && app.window_with_dialog("vbaCode").is_none() {
        app.macros.vba_cache = None;
        app.macros.vba_galley = None;
    }
}

/// The prompt for [`MacroUi::question`]: its text, a button for each choice and Cancel.
pub fn question_box(app: &mut SheetApp, ctx: &egui::Context) {
    if app.message.is_some() {
        return;
    }
    let Some(q) = app.macros.question.clone() else { return };
    let mut answer: Option<Option<Json>> = None;
    egui::Modal::new(egui::Id::unique("gridcraft.macro_question")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.label(egui::RichText::new(&q.title).strong());
        ui.add(egui::Label::new(&q.text).wrap());
        ui.add_space(8.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Cancel").clicked() || crate::framework::escape_pressed(ui.ctx()) {
                answer = Some(None);
            }
            // Right to left: list the choices reversed, so the first one ends up next to Cancel
            // and Enter picks it.
            for (k, (label, extra)) in q.choices.iter().enumerate().rev() {
                if ui.add(egui::Button::new(label.as_str()).min_size(vec2(72.0, 0.0))).clicked()
                    || (k == 0 && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    answer = Some(Some(extra.clone()));
                }
            }
        });
    });
    match answer {
        // Another workbook became active meanwhile (an agent): the answer would run there.
        Some(Some(_)) if app.session.active().is_none_or(|d| d.uid != q.doc) => {
            app.macros.question = None;
            let book = app.session.documents().iter().find(|d| d.uid == q.doc).map(|d| d.display_title()).unwrap_or_default();
            app.message =
                Some((q.title.clone(), format!("The question was about “{book}”, which is no longer the active workbook, so nothing was done.")));
        }
        Some(Some(extra)) => {
            app.macros.question = None;
            let mut params = q.params.clone();
            if let (Some(m), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
                m.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            // A second question (approve, then make room) asks again.
            call(app, &q.title, &q.command, params);
        }
        Some(None) => app.macros.question = None,
        None => {}
    }
}

/// The status bar while a macro is debugged ("Debugging “Name”", with Show when the editor is
/// closed) and while recording (a red dot, "Recording · 7 steps" and Stop).
pub fn status(app: &mut SheetApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    if let Some(name) = app.session.macro_debug.as_ref().map(|d| d.name.clone()) {
        ui.add_space(12.0);
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 4.5, t.breakpoint);
        ui.label(egui::RichText::new(format!("Debugging “{name}”")).font(theme::ui_font(12.5)).color(t.text));
        if app.macros.editor.is_none() {
            let show =
                ui.add(egui::Button::new(egui::RichText::new(app.ui.language.tr("Show")).font(theme::ui_font(12.0))).min_size(vec2(40.0, 18.0)));
            if show.on_hover_text("Open the macro in the step editor").clicked() {
                app.open_dialog("macroEditor", json!({"macro": name}));
            }
        }
    }
    let Some(n) = recorded_steps(app) else { return };
    ui.add_space(12.0);
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.5, t.recording);
    let text = format!("{} · {n} step{}", app.ui.language.tr("Recording"), if n == 1 { "" } else { "s" });
    ui.label(egui::RichText::new(text).font(theme::ui_font(12.5)).color(t.text));
    let stop = ui.add(egui::Button::new(egui::RichText::new(app.ui.language.tr("Stop")).font(theme::ui_font(12.0))).min_size(vec2(40.0, 18.0)));
    if stop.on_hover_text("Stop recording and save the macro").clicked() {
        stop_recording(app);
    }
}

// ---------------------------------------------------------------- shortcuts

/// The macro whose shortcut is Ctrl+Shift+`key` in the active workbook. GridCraft's own
/// shortcuts win over a macro's (a file can carry any letter).
pub fn shortcut_macro(app: &SheetApp, key: egui::Key) -> Option<String> {
    let letter = parse_shortcut(key.name())?;
    if RESERVED_SHORTCUTS.iter().any(|(c, _)| *c == letter) {
        return None;
    }
    let wb = &app.session.active()?.wb;
    wb.macros.iter().find(|m| m.shortcut.as_deref().and_then(parse_shortcut) == Some(letter)).map(|m| m.name.clone())
}

/// Ctrl+Shift+letter on the grid: runs the macro with that shortcut. True when one ran.
pub fn run_shortcut(app: &mut SheetApp, key: egui::Key) -> bool {
    let Some(name) = shortcut_macro(app, key) else { return false };
    run_macro(app, &name);
    true
}

// ---------------------------------------------------------------- Macros dialog

/// What a row of the Macros dialog is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Macro,
    /// An Automate script (`automate.*`).
    Script,
    /// A macro of the file's VBA project: its code can be read (Edit), never run.
    Vba,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Kind::Macro => "macro",
            Kind::Script => "script",
            Kind::Vba => "vba",
        }
    }

    fn from_key(key: Option<&str>) -> Kind {
        match key {
            Some("script") => Kind::Script,
            Some("vba") => Kind::Vba,
            _ => Kind::Macro,
        }
    }
}

/// A row of the Macros dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub description: String,
    pub shortcut: Option<String>,
    pub steps: u64,
    /// A VBA macro's module and the line of the module's code it starts on.
    pub vba: Option<(String, u64)>,
}

/// The Macros dialog's rows: the workbook's macros, then its Automate scripts (from
/// `view.macros`, kept in the dialog's result), then the macros of its VBA project (from
/// `macro.vba`, kept as the dialog's `vba`); and whether the file carries a VBA project.
pub fn entries(app: &SheetApp, d: &Dialog) -> (Vec<Entry>, bool) {
    let mut out: Vec<Entry> = app
        .session
        .active()
        .map(|doc| {
            doc.wb
                .macros
                .iter()
                .map(|m| Entry {
                    name: m.name.clone(),
                    kind: Kind::Macro,
                    description: m.description.clone(),
                    shortcut: m.shortcut.clone(),
                    steps: m.step_count() as u64,
                    vba: None,
                })
                .collect()
        })
        .unwrap_or_default();
    let mut vba = false;
    for it in d.result.as_ref().and_then(Json::as_array).into_iter().flatten() {
        if it.get("kind").and_then(Json::as_str) == Some("vba") {
            vba = true;
            continue;
        }
        let Some(name) = it.get("name").and_then(Json::as_str) else { continue };
        let steps = it.get("steps").and_then(Json::as_u64).unwrap_or(0);
        out.push(Entry { name: name.to_string(), kind: Kind::Script, description: String::new(), shortcut: None, steps, vba: None });
    }
    out.extend(vba_entries(d.values.get("vba")));
    (out, vba)
}

/// The macros of a `macro.vba` result as Macros dialog rows. As in Excel, a macro of a sheet's or
/// the workbook's module goes by `Module.Name`.
fn vba_entries(vba: Option<&Json>) -> Vec<Entry> {
    let mut out = Vec::new();
    for m in vba.and_then(|v| v["modules"].as_array()).into_iter().flatten() {
        let module = m["name"].as_str().unwrap_or_default();
        let document = m["kind"].as_str() == Some("document");
        for x in m["macros"].as_array().into_iter().flatten() {
            let Some(name) = x["name"].as_str() else { continue };
            out.push(Entry {
                name: if document { format!("{module}.{name}") } else { name.to_string() },
                kind: Kind::Vba,
                description: format!("VBA macro in {module}. GridCraft shows its code (Edit) but does not run it."),
                shortcut: None,
                steps: 0,
                vba: Some((module.to_string(), x["line"].as_u64().unwrap_or(0))),
            });
        }
    }
    out
}

/// The `macro.vba` modules without their source text, for the Macros dialog's list (`d.values["vba"]`).
fn vba_summary(vba: &Json) -> Json {
    let modules = vba["modules"]
        .as_array()
        .map(|ms| ms.iter().map(|m| json!({"name": m["name"], "kind": m["kind"], "macros": m["macros"]})).collect::<Vec<_>>())
        .unwrap_or_default();
    json!({"modules": modules})
}

/// Reads the active workbook's VBA project once and caches the result on `app.macros.vba_cache`
/// keyed by `(doc, Arc::ptr_eq(vba_project))` so opening VBA Code right after Macros reuses it.
fn ensure_vba_loaded(app: &mut SheetApp) -> Option<&Json> {
    let (doc, project) = app.session.active().and_then(|d| d.wb.vba_project.as_ref().map(|p| (d.uid, Arc::clone(p))))?;
    let hit = app.macros.vba_cache.as_ref().is_some_and(|c| c.doc == doc && Arc::ptr_eq(&c.project, &project));
    if !hit {
        let result = app.session.run("macro.vba", json!({})).unwrap_or_else(|e| json!({"modules": [], "error": e}));
        app.macros.vba_cache = Some(VbaCache { doc, project, result });
    }
    app.macros.vba_cache.as_ref().map(|c| &c.result)
}

/// Takes the cached `macro.vba` result if it matches the active workbook's VBA project, otherwise
/// runs `macro.vba` once.
fn take_vba_result(app: &mut SheetApp) -> Json {
    let Some((doc, project)) = app.session.active().and_then(|d| d.wb.vba_project.as_ref().map(|p| (d.uid, Arc::clone(p)))) else {
        app.macros.vba_cache = None;
        return json!({"modules": []});
    };
    if app.macros.vba_cache.as_ref().is_some_and(|c| c.doc == doc && Arc::ptr_eq(&c.project, &project))
        && let Some(cache) = app.macros.vba_cache.take()
    {
        return cache.result;
    }
    app.macros.vba_cache = None;
    app.session.run("macro.vba", json!({})).unwrap_or_else(|e| json!({"modules": [], "error": e}))
}

/// The Macros dialog (View › Macros, Automate › Macros, Alt+F8). Its result holds `view.macros`
/// (the Automate scripts and a file's VBA project), as before macros existed; with a VBA project,
/// its `vba` value holds only the module/macro metadata (no `code`), while the full `macro.vba`
/// result stays cached in `app.macros.vba_cache` for Edit / View Code.
pub fn open_dialog(app: &mut SheetApp, params: &Json) -> Dialog {
    let names = macro_list(app);
    let first = app.macros.recent.iter().find(|r| names.iter().any(|(n, ..)| n.eq_ignore_ascii_case(r))).cloned();
    let doc = app.session.active().map_or(0, |d| d.uid);
    let scripts = app.session.run("view.macros", json!({})).ok();
    let has_vba = scripts.as_ref().and_then(Json::as_array).is_some_and(|items| items.iter().any(|it| it["kind"].as_str() == Some("vba")));
    let vba_meta = if has_vba { ensure_vba_loaded(app).map(vba_summary) } else { None };
    // A workbook whose only macros are VBA ones opens on the first of them.
    let first_vba = vba_entries(vba_meta.as_ref()).into_iter().next().map(|e| e.name);
    let (name, kind) = match params["name"].as_str().map(str::to_string).or(first).or_else(|| names.first().map(|m| m.0.clone())) {
        Some(name) => (name, Kind::Macro),
        None => first_vba.map_or((String::new(), Kind::Macro), |n| (n, Kind::Vba)),
    };
    let mut d = Dialog::custom("macros", "Macros", json!({"name": name, "kind": kind.key(), "doc": doc}));
    d.result = scripts;
    if let Some(vba) = vba_meta {
        d.values.insert("vba".into(), vba);
    }
    d
}

/// The Macros dialog's body: the name box and the list on the left, the buttons on the right, the
/// description under them; Options… switches to the shortcut and description of one macro.
pub fn macros_dialog(app: &mut SheetApp, ui: &mut Ui, d: &mut Dialog, open: &mut bool) {
    // Its rows and the Options pane are the workbook's it opened on: another workbook becoming
    // active (an agent) closes it rather than run, delete or change a macro of the same name there.
    let active = app.session.active().map(|doc| doc.uid);
    if d.values.get("doc").and_then(Json::as_u64).is_some_and(|doc| Some(doc) != active) {
        *open = false;
        return;
    }
    // Scripts can change while the dialog is open (Delete): read them again when the workbook does.
    let rev = app.session.active().map(|doc| doc.revision).unwrap_or(0);
    if d.values.get("revision").and_then(Json::as_u64) != Some(rev) {
        d.result = app.session.run("view.macros", json!({})).ok();
        d.values.insert("revision".into(), json!(rev));
    }
    if d.values.get("options").and_then(Json::as_bool) == Some(true) {
        options(app, ui, d);
        return;
    }
    // Scripts that came with a file stay disabled until the user trusts the workbook (#2178).
    let untrusted = d
        .result
        .as_ref()
        .and_then(Json::as_array)
        .is_some_and(|items| items.iter().any(|it| it.get("trusted").and_then(Json::as_bool) == Some(false)));
    if untrusted {
        ui.horizontal(|ui| {
            ui.weak("Scripts in this workbook came from a file and are disabled.");
            if ui.button("Trust Scripts").on_hover_text("Let this workbook's scripts run for the rest of this session").clicked() {
                let _ = app.run("automate.trustScripts", json!({"trusted": true}));
                d.result = app.session.run("view.macros", json!({})).ok();
            }
        });
        ui.add_space(6.0);
    }
    let (list, vba) = entries(app, d);
    let mut name = d.values.get("name").and_then(Json::as_str).unwrap_or("").to_string();
    let mut kind = Kind::from_key(d.values.get("kind").and_then(Json::as_str));
    let t = Tokens::get(ui.ctx());
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(330.0);
            let label = ui.label("Macro name:");
            if ui.add(egui::TextEdit::singleline(&mut name).desired_width(330.0).id_salt("macro_name")).labelled_by(label.id).changed() {
                kind = Kind::Macro;
            }
            egui::Frame::NONE.fill(t.input_bg).stroke(egui::Stroke::new(1.0, t.input_border)).inner_margin(2.0).show(ui, |ui| {
                ui.set_min_size(vec2(326.0, 200.0));
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    if list.is_empty() {
                        ui.label(egui::RichText::new("This workbook has no scripts or macros.").italics().color(t.text_dim));
                    }
                    for e in &list {
                        let label = match (e.kind, &e.shortcut) {
                            (Kind::Macro, Some(k)) => format!("{}    {k}", e.name),
                            (Kind::Macro, None) => e.name.clone(),
                            (Kind::Script, _) => format!("{}    (script, {} step{})", e.name, e.steps, if e.steps == 1 { "" } else { "s" }),
                            (Kind::Vba, _) => format!("{}    (VBA)", e.name),
                        };
                        let selected = e.kind == kind && e.name.eq_ignore_ascii_case(name.trim());
                        let r = ui.add(egui::Button::selectable(selected, label).min_size(vec2(322.0, 20.0)));
                        if r.clicked() {
                            name = e.name.clone();
                            kind = e.kind;
                        }
                        if r.double_clicked() {
                            *open = false;
                            run_entry(app, e);
                        }
                    }
                });
            });
        });
        ui.vertical(|ui| {
            ui.add_space(18.0);
            let w = vec2(100.0, 24.0);
            let target = name.trim().to_string();
            let found = list.iter().find(|e| e.kind == kind && e.name.eq_ignore_ascii_case(&target)).cloned();
            let is_macro = found.as_ref().is_some_and(|e| e.kind == Kind::Macro);
            let is_vba = found.as_ref().is_some_and(|e| e.kind == Kind::Vba);
            // GridCraft's own macros and scripts run; a VBA macro's code can only be read.
            let runnable = found.as_ref().filter(|e| e.kind != Kind::Vba);
            if ui
                .add_enabled(runnable.is_some(), egui::Button::new("Run").min_size(w))
                .on_disabled_hover_text(if is_vba { "GridCraft does not run VBA macros. Edit shows the code." } else { "" })
                .clicked()
                && let Some(e) = runnable
            {
                *open = false;
                run_entry(app, e);
            }
            if ui
                .add_enabled(is_macro, egui::Button::new("Step Into").min_size(w))
                .on_hover_text("Open the macro in the step editor and stop before its first step")
                .clicked()
            {
                *open = false;
                app.open_dialog("macroEditor", json!({"macro": target, "debug": true}));
            }
            if ui
                .add_enabled(is_macro || is_vba, egui::Button::new("Edit").min_size(w))
                .on_hover_text(if is_vba { "Show the macro's VBA code (read-only)" } else { "Open the macro in the step editor" })
                .clicked()
            {
                *open = false;
                match &found {
                    Some(e) if e.kind == Kind::Vba => run_entry(app, e),
                    _ => app.open_dialog("macroEditor", json!({"macro": target})),
                }
            }
            let free = !target.is_empty() && !list.iter().any(|e| e.kind == Kind::Macro && e.name.eq_ignore_ascii_case(&target));
            if ui.add_enabled(free, egui::Button::new("Create").min_size(w)).on_hover_text("Write a new macro with this name").clicked() {
                *open = false;
                app.open_dialog("macroEditor", json!({"new": target}));
            }
            if ui.add_enabled(runnable.is_some(), egui::Button::new("Delete").min_size(w)).clicked()
                && let Some(e) = runnable
            {
                let (title, command, what) = if e.kind == Kind::Script {
                    ("Delete Script", "automate.deleteScript", "script")
                } else {
                    ("Delete Macro", "macro.delete", "macro")
                };
                app.macros.question = Some(Question {
                    doc: app.session.active().map_or(0, |d| d.uid),
                    title: title.into(),
                    text: format!("Do you want to delete {what} “{}”?", e.name),
                    command: command.into(),
                    params: json!({"name": e.name}),
                    choices: vec![("Delete".into(), json!({}))],
                });
            }
            if ui.add_enabled(is_macro, egui::Button::new("Options…").min_size(w)).clicked()
                && let Some(e) = &found
            {
                let key = e.shortcut.as_deref().and_then(parse_shortcut).map(String::from).unwrap_or_default();
                d.values.insert("options".into(), json!(true));
                d.values.insert("shortcut".into(), json!(key));
                d.values.insert("description".into(), json!(e.description));
            }
            ui.add_space(12.0);
            if ui.add(egui::Button::new("Cancel").min_size(w)).clicked() {
                *open = false;
            }
        });
    });
    ui.add_space(6.0);
    ui.label("Description");
    let desc = list.iter().find(|e| e.kind == kind && e.name.eq_ignore_ascii_case(name.trim())).map(|e| e.description.clone()).unwrap_or_default();
    ui.label(egui::RichText::new(if desc.is_empty() { " ".to_string() } else { desc }).color(t.text_dim));
    if vba {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(
                    "This workbook also has a VBA project. GridCraft keeps it when you save and shows its code, but does not run it.",
                )
                .color(t.text_dim),
            );
            if ui.link("View Code…").clicked() {
                *open = false;
                app.open_dialog("vbaCode", json!({}));
            }
        });
    }
    d.values.insert("name".into(), json!(name));
    d.values.insert("kind".into(), json!(kind.key()));
}

/// Runs a row of the Macros dialog: a macro on the selection, or an Automate script. A VBA macro
/// is never run: its code opens in the VBA Code viewer instead.
fn run_entry(app: &mut SheetApp, e: &Entry) {
    match e.kind {
        Kind::Macro => run_macro(app, &e.name),
        Kind::Script => {
            call(app, "Run Script", "automate.runScript", json!({"name": e.name}));
        }
        Kind::Vba => {
            let (module, line) = e.vba.clone().unwrap_or_default();
            app.open_dialog("vbaCode", json!({"module": module, "line": line}));
        }
    }
}

// ---------------------------------------------------------------- VBA Code

/// The VBA Code viewer: a file's VBA project, module by module, read-only (Edit on a VBA macro in
/// the Macros dialog, or its View Code link). `module` is the module shown first (else the first
/// with a macro) and `line` the line of its code scrolled to. Its result holds `macro.vba`.
pub fn open_vba_code(app: &mut SheetApp, params: &Json) -> Dialog {
    let doc = app.session.active().map_or(0, |d| d.uid);
    app.macros.vba_galley = None;
    let result = take_vba_result(app);
    let modules = result["modules"].as_array().map(Vec::as_slice).unwrap_or_default();
    let module = params["module"]
        .as_str()
        .or_else(|| {
            let with_macro = modules.iter().find(|m| m["macros"].as_array().is_some_and(|x| !x.is_empty()));
            with_macro.or(modules.first()).and_then(|m| m["name"].as_str())
        })
        .unwrap_or_default()
        .to_string();
    let line = params["line"].as_u64().unwrap_or(0);
    let mut d = Dialog::custom("vbaCode", "VBA Code", json!({"doc": doc, "module": module, "line": line, "scroll": true}));
    d.result = Some(result);
    d
}

/// What the VBA editor's Project window calls a module of a `macro.vba` result.
fn module_kind_label(kind: Option<&str>) -> &'static str {
    match kind {
        Some("document") => "Microsoft Excel Object",
        Some("class") => "Class Module",
        Some("form") => "Form",
        _ => "Module",
    }
}

/// Prefix of `code` shown in the VBA Code viewer (at most `max_bytes`, on a UTF-8 char boundary,
/// preferring a nearby line break) and whether the rest was omitted.
fn vba_display_slice(code: &str, max_bytes: usize) -> (&str, bool) {
    if code.len() <= max_bytes {
        return (code, false);
    }
    let end = code.floor_char_boundary(max_bytes);
    let cut = code[..end].rfind('\n').filter(|&nl| nl > end / 2).map_or(end, |nl| nl + 1);
    (&code[..cut], true)
}

/// Highlighting language for a displayed VBA slice: plain text above [`VBA_HIGHLIGHT_CAP`].
fn vba_lang(code: &str) -> Lang {
    if code.len() > VBA_HIGHLIGHT_CAP { Lang::Plain } else { Lang::Vba }
}

/// Right-hand code pane of the VBA Code viewer: caches the shaped `Arc<egui::Galley>` across
/// frames, falls back to `Lang::Plain` for large modules, and truncates above [`VBA_DISPLAY_CAP`].
fn vba_code_pane(galley_cache: &mut Option<VbaGalleyCache>, ui: &mut Ui, t: &Tokens, doc: u64, current: &str, m: &Json, scroll: Option<u64>) {
    ui.label(egui::RichText::new(format!("{current} ({})", module_kind_label(m["kind"].as_str()))).strong());
    if let Some(e) = m["error"].as_str() {
        ui.colored_label(t.danger, format!("This module's code can't be read: {e}"));
        return;
    }
    let full_code = m["code"].as_str().unwrap_or("");
    let (mut code, truncated) = vba_display_slice(full_code, VBA_DISPLAY_CAP);
    if truncated {
        ui.label(
            egui::RichText::new(format!(
                "Showing the first {} KB of {} KB (read-only). Open the workbook in Excel to see the rest.",
                code.len().div_ceil(1024),
                full_code.len().div_ceil(1024),
            ))
            .color(t.text_dim),
        );
    }
    let font = code_editor::font();
    let row_h = ui.ctx().fonts_mut(|f| f.row_height(&font));
    let lang = vba_lang(code);
    let (plain, syntax) = (t.text, t.syntax);
    let key = VbaGalleyKey {
        doc,
        module: current.to_string(),
        code_len: code.len(),
        lang,
        plain,
        syntax,
        pixels_per_point: ui.ctx().pixels_per_point().to_bits(),
    };
    let cached = galley_cache.as_ref().filter(|c| c.key == key).map(|c| Arc::clone(&c.galley));
    let mut built: Option<Arc<egui::Galley>> = None;
    // Code lines don't wrap: the area scrolls sideways instead, as in the VBA editor.
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
        if let Some(g) = &cached {
            return Arc::clone(g);
        }
        if let Some(g) = &built {
            return Arc::clone(g);
        }
        let job = code_editor::layout_job(buf.as_str(), lang, &code_editor::font(), plain, &syntax, f32::INFINITY);
        let g = ui.fonts_mut(|f| f.layout_job(job));
        built = Some(Arc::clone(&g));
        g
    };
    egui::Frame::NONE.fill(t.input_bg).stroke(egui::Stroke::new(1.0, t.input_border)).inner_margin(4.0).show(ui, |ui| {
        let mut area = egui::ScrollArea::both().id_salt(("vba_code", current)).max_height(372.0).auto_shrink([false, false]);
        if let Some(line) = scroll {
            area = area.vertical_scroll_offset(line as f32 * row_h);
        }
        area.show(ui, |ui| {
            // A `&str` buffer: the text can be selected and copied, never changed.
            ui.add(
                egui::TextEdit::multiline(&mut code)
                    .id_salt("vba_code_text")
                    .font(font.clone())
                    .code_editor()
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY)
                    .layouter(&mut layouter),
            )
            .accessible_name("VBA code");
        });
    });
    if let Some(galley) = built {
        *galley_cache = Some(VbaGalleyCache { key, galley });
    }
}

/// The VBA Code viewer's body: the modules on the left, the chosen one's code on the right
/// (selectable and copyable, not editable), and Close.
pub fn vba_code_dialog(app: &mut SheetApp, ui: &mut Ui, d: &mut Dialog, open: &mut bool) {
    // Like the Macros dialog, it shows the workbook it opened on, and closes when another one
    // becomes active.
    let active = app.session.active().map(|doc| doc.uid);
    if d.values.get("doc").and_then(Json::as_u64).is_some_and(|doc| Some(doc) != active) {
        app.macros.vba_galley = None;
        *open = false;
        return;
    }
    let t = Tokens::get(ui.ctx());
    let modules: &[Json] = d.result.as_ref().and_then(|r| r["modules"].as_array()).map_or(&[], Vec::as_slice);
    let mut current = d.values.get("module").and_then(Json::as_str).unwrap_or("").to_string();
    let mut line = d.values.get("line").and_then(Json::as_u64).unwrap_or(0);
    let mut scroll = d.values.get("scroll").and_then(Json::as_bool) == Some(true);
    ui.label(
        egui::RichText::new("Read-only. GridCraft keeps this VBA project when you save but does not run it; to change the code, use Excel.")
            .color(t.text_dim),
    );
    ui.add_space(6.0);
    if let Some(e) = d.result.as_ref().and_then(|r| r["error"].as_str()) {
        ui.colored_label(t.danger, format!("The VBA project can't be read: {e}"));
    }
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(190.0);
            ui.label("Modules");
            egui::Frame::NONE.fill(t.input_bg).stroke(egui::Stroke::new(1.0, t.input_border)).inner_margin(2.0).show(ui, |ui| {
                ui.set_min_size(vec2(186.0, 380.0));
                egui::ScrollArea::vertical().id_salt("vba_modules").max_height(380.0).show(ui, |ui| {
                    for m in modules {
                        let name = m["name"].as_str().unwrap_or("");
                        let label = format!("{name}\n{}", module_kind_label(m["kind"].as_str()));
                        if ui.add(egui::Button::selectable(name == current, label).min_size(vec2(182.0, 20.0))).clicked() && name != current {
                            current = name.to_string();
                            line = 0;
                            scroll = true;
                        }
                    }
                });
            });
        });
        ui.vertical(|ui| {
            ui.set_min_width(520.0);
            let Some(m) = modules.iter().find(|m| m["name"].as_str() == Some(current.as_str())) else {
                ui.label(egui::RichText::new("This VBA project has no modules to show.").italics().color(t.text_dim));
                return;
            };
            vba_code_pane(&mut app.macros.vba_galley, ui, &t, active.unwrap_or(0), &current, m, scroll.then_some(line));
            scroll = false;
        });
    });
    ui.add_space(6.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button("Close").clicked() {
            app.macros.vba_galley = None;
            *open = false;
        }
    });
    d.values.insert("module".into(), json!(current));
    d.values.insert("line".into(), json!(line));
    d.values.insert("scroll".into(), json!(scroll));
}

/// Macro Options: the shortcut letter and the description of the selected macro.
fn options(app: &mut SheetApp, ui: &mut Ui, d: &mut Dialog) {
    let name = d.values.get("name").and_then(Json::as_str).unwrap_or("").trim().to_string();
    ui.label(egui::RichText::new(format!("Macro name: {name}")).strong());
    ui.add_space(4.0);
    ui.label("Shortcut key:");
    let mut key = d.values.get("shortcut").and_then(Json::as_str).unwrap_or("").to_string();
    shortcut_field(ui, &mut key, "macro_shortcut");
    let letter = parse_shortcut(&key);
    let conflict = match (key.trim().is_empty(), letter, app.session.active()) {
        (true, ..) => None,
        (false, None, _) => Some("Use a letter from A to Z.".to_string()),
        (false, Some(c), Some(doc)) => shortcut_conflict(&doc.wb, &name, c),
        (false, Some(_), None) => None,
    };
    if let Some(c) = &conflict {
        ui.label(egui::RichText::new(c).color(Tokens::get(ui.ctx()).danger));
    }
    ui.add_space(4.0);
    let label = ui.label("Description:");
    let mut desc = d.values.get("description").and_then(Json::as_str).unwrap_or("").to_string();
    ui.add(egui::TextEdit::multiline(&mut desc).desired_rows(3).desired_width(f32::INFINITY).id_salt("macro_description")).labelled_by(label.id);
    ui.add_space(6.0);
    let mut done = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button("Cancel").clicked() {
            done = true;
        }
        if ui.add_enabled(conflict.is_none(), egui::Button::new("OK")).clicked() {
            done = save_options(app, &name, letter, &desc);
        }
    });
    d.values.insert("shortcut".into(), json!(key));
    d.values.insert("description".into(), json!(desc));
    if done {
        d.values.remove("options");
    }
}

/// The shortcut letter box, after "Ctrl+Shift+" (or "⌘⇧" on a Mac). Keeps one capital letter.
fn shortcut_field(ui: &mut Ui, key: &mut String, id: &str) {
    ui.horizontal(|ui| {
        let label = ui.label(if ui.ctx().os() == egui::os::OperatingSystem::Mac { "⌘ ⇧ +" } else { "Ctrl+Shift+" });
        ui.add(egui::TextEdit::singleline(key).char_limit(1).desired_width(24.0).id_salt(id)).labelled_by(label.id);
    });
    *key = key.to_ascii_uppercase();
}

/// Saves a macro's shortcut and description. True when saved (otherwise the error is shown).
pub fn save_options(app: &mut SheetApp, name: &str, letter: Option<char>, description: &str) -> bool {
    let mut m = match app.run("macro.get", json!({"name": name})) {
        Ok(m) if m.is_object() => m,
        Ok(_) => return false,
        Err(e) => {
            app.message = Some(("Macro Options".into(), crate::clean_error(&e)));
            return false;
        }
    };
    if let Some(o) = m.as_object_mut() {
        match letter {
            Some(c) => o.insert("shortcut".into(), json!(shortcut_text(c))),
            None => o.remove("shortcut"),
        };
        o.insert("description".into(), json!(description));
    }
    // Macro Options changes a macro that exists, so the save replaces it.
    match app.run("macro.save", json!({"macro": m, "replace": true})) {
        Ok(_) => true,
        Err(e) => {
            app.message = Some(("Macro Options".into(), crate::clean_error(&e)));
            false
        }
    }
}

// ---------------------------------------------------------------- Record Macro dialog

/// Record Macro: the macro's name, shortcut and description before recording starts. While
/// recording, it stops instead (View › Macros › Record Macro toggles, as in Excel).
pub fn open_record(app: &mut SheetApp, params: &Json) -> Option<Dialog> {
    if app.session.is_recording() {
        stop_recording(app);
        return None;
    }
    let suggested = app.session.active().map(|d| gridcraft_engine::macros::next_name(&d.wb)).unwrap_or_else(|| "Macro1".into());
    let name = params["name"].as_str().map(str::to_string).filter(|n| !n.trim().is_empty()).unwrap_or(suggested);
    Some(Dialog::custom("recordMacro", "Record Macro", json!({"name": name, "shortcut": "", "description": ""})))
}

/// What is wrong with the Record Macro dialog's name or shortcut, if anything.
pub fn record_problem(app: &SheetApp, name: &str, key: &str) -> Option<String> {
    let doc = app.session.active()?;
    if let Err(e) = gridcraft_engine::macros::check_new_name(&doc.wb, name) {
        return Some(e);
    }
    if key.trim().is_empty() {
        return None;
    }
    match parse_shortcut(key) {
        None => Some("Use a letter from A to Z for the shortcut.".into()),
        Some(c) => shortcut_conflict(&doc.wb, name, c),
    }
}

/// The Record Macro dialog's body. OK starts recording; it stays off while the name or the
/// shortcut is not usable, and the reason shows under the fields.
pub fn record_dialog(app: &mut SheetApp, ui: &mut Ui, d: &mut Dialog, open: &mut bool) {
    let get = |d: &Dialog, k: &str| d.values.get(k).and_then(Json::as_str).unwrap_or("").to_string();
    let mut name = get(d, "name");
    let mut key = get(d, "shortcut");
    let mut desc = get(d, "description");
    let label = ui.label("Macro name:");
    ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY).id_salt("record_name")).labelled_by(label.id);
    ui.add_space(4.0);
    ui.label("Shortcut key:");
    shortcut_field(ui, &mut key, "record_shortcut");
    ui.add_space(4.0);
    let label = ui.label("Description:");
    ui.add(egui::TextEdit::multiline(&mut desc).desired_rows(3).desired_width(f32::INFINITY).id_salt("record_description")).labelled_by(label.id);
    ui.checkbox(&mut app.macros.relative, "Use Relative References");
    let problem = record_problem(app, &name, &key);
    if let Some(p) = &problem {
        ui.label(egui::RichText::new(p).color(Tokens::get(ui.ctx()).danger));
    }
    ui.add_space(6.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button("Cancel").clicked() {
            *open = false;
        }
        if ui.add_enabled(problem.is_none(), egui::Button::new("OK")).clicked() {
            let mut p = json!({"name": name.trim(), "description": desc, "relative": app.macros.relative});
            if !key.trim().is_empty() {
                p["shortcut"] = json!(key.trim());
            }
            match app.run("macro.record", p) {
                Ok(_) => *open = false,
                Err(e) => app.message = Some(("Record Macro".into(), crate::clean_error(&e))),
            }
        }
    });
    d.values.insert("name".into(), json!(name));
    d.values.insert("shortcut".into(), json!(key));
    d.values.insert("description".into(), json!(desc));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_toasts_follow_the_interface_language() {
        use crate::i18n::Language;
        use gridcraft_engine::Session;
        let mut session = Session::new();
        session.new_workbook();
        let mut app = SheetApp::new(session, Default::default());
        let ran = |app: &mut SheetApp, v: Json| {
            note_result(app, "macro.run", &json!({}), &v);
            app.toast.take().map(|t| t.0).unwrap_or_default()
        };
        assert_eq!(ran(&mut app, json!({"macro": "M", "ran": 1})), "Ran macro “M” (1 step)");
        assert_eq!(ran(&mut app, json!({"macro": "M", "ran": 2})), "Ran macro “M” (2 steps)");
        assert_eq!(ran(&mut app, json!({"macro": "M", "stopped": "Oops"})), "Macro “M” stopped: Oops");
        let it = Language::It;
        app.ui.language = it;
        // A name holding a placeholder is shown as it is.
        let want = it.tr("Ran macro “{name}” ({steps} steps)").replace("{steps}", "2").replace("{name}", "{steps}");
        assert_eq!(ran(&mut app, json!({"macro": "{steps}", "ran": 2})), want);
        assert_ne!(want, "Ran macro “{steps}” (2 steps)");
        let want = it.tr("Ran macro “{name}” ({steps} step)").replace("{name}", "M").replace("{steps}", "1");
        assert_eq!(ran(&mut app, json!({"macro": "M", "ran": 1})), want);
        let want = it.tr("Macro “{name}” stopped: {message}").replace("{name}", "M").replace("{message}", "Oops");
        assert_eq!(ran(&mut app, json!({"macro": "M", "stopped": "Oops"})), want);
    }

    #[test]
    fn recording_toasts_follow_the_interface_language() {
        use crate::i18n::Language;
        use gridcraft_engine::Session;
        let mut session = Session::new();
        session.new_workbook();
        let mut app = SheetApp::new(session, Default::default());
        app.run("macro.record", json!({"name": "Two"})).unwrap();
        app.run("cell.set", json!({"cell": "A1", "input": "1"})).unwrap();
        app.run("cell.set", json!({"cell": "A2", "input": "2"})).unwrap();
        stop_recording(&mut app);
        assert_eq!(app.toast.take().map(|t| t.0).as_deref(), Some("Saved macro “Two” (2 steps)"));
        let it = Language::It;
        app.ui.language = it;
        app.run("macro.record", json!({"name": "Rec"})).unwrap();
        app.run("cell.set", json!({"cell": "A1", "input": "1"})).unwrap();
        stop_recording(&mut app);
        let want = it.tr("Saved macro “{name}” ({steps} step)").replace("{name}", "Rec").replace("{steps}", "1");
        assert_eq!(app.toast.take().map(|t| t.0).as_deref(), Some(want.as_str()));
        assert!(!want.starts_with("Saved macro"));
    }

    #[test]
    fn questions_are_read_from_the_error() {
        let e = "approve: Run macro 'M'? It came with a workbook you opened. (run again with `approve: true`)";
        assert_eq!(question_text(e, "approve: ").as_deref(), Some("Run macro 'M'? It came with a workbook you opened."));
        assert_eq!(question_text("confirm: Replace it? (run again with `overwrite: true`)", "approve: "), None);
        assert_eq!(question_text("confirm: Replace it?", "confirm: ").as_deref(), Some("Replace it?"));
    }

    #[test]
    fn vba_summary_drops_code_and_display_slice_caps_large_modules() {
        let full = json!({
            "modules": [{
                "name": "Module1",
                "kind": "standard",
                "code": "Sub A()\nEnd Sub\n",
                "macros": [{"name": "A", "line": 0}],
            }]
        });
        let meta = vba_summary(&full);
        assert!(meta["modules"][0].get("code").is_none(), "Macros dialog metadata must not retain VBA source");
        assert_eq!(meta["modules"][0]["macros"][0]["name"], json!("A"));

        assert_eq!(vba_lang(&"x".repeat(VBA_HIGHLIGHT_CAP)), Lang::Vba);
        assert_eq!(vba_lang(&"x".repeat(VBA_HIGHLIGHT_CAP + 1)), Lang::Plain);

        let small = "Sub A()\nEnd Sub\n";
        assert_eq!(vba_display_slice(small, 64), (small, false));

        // Multi-line truncation prefers a newline near the cap.
        let multi = format!("{}Sub Tail()\n", "a = 1\n".repeat(20));
        let (shown, truncated) = vba_display_slice(&multi, 50);
        assert!(truncated);
        assert!(shown.len() <= 50 && shown.ends_with('\n'), "shown={shown:?}");

        // Multi-byte UTF-8 without newlines still cuts cleanly on a char boundary.
        let utf8 = "é".repeat(40);
        let (shown, truncated) = vba_display_slice(&utf8, 25);
        assert!(truncated);
        assert_eq!(shown.len(), 24);
    }

    #[test]
    fn vba_code_caches_galley_and_reuses_loaded_project() {
        use gridcraft_engine::Session;
        let mut s = Session::new();
        s.new_workbook();
        let mut wb = gridcraft_engine::model::Workbook::new();
        let bin = Arc::new(gridcraft_xlsx::testing::vba_project(1252, &[("Module1", "Module", b"Sub A()\r\nEnd Sub\r\n")]));
        wb.vba_project = Some(bin);
        s.active_mut().unwrap().wb = Arc::new(wb);
        let app = SheetApp::new(s, Default::default());
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1280.0, 800.0))
            .build_ui_state(
                |ui, app: &mut SheetApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(2);
        // Opening Macros caches the parsed project and strips `code` from d.values["vba"].
        h.state_mut().open_dialog("macros", json!({}));
        assert!(h.state().macros.vba_cache.is_some());
        let vba_val = &h.state().dialog.as_ref().unwrap().values["vba"];
        assert!(vba_val["modules"][0].get("code").is_none());

        // Opening VBA Code consumes the cached result without decompressing again.
        h.state_mut().open_dialog("vbaCode", json!({"module": "Module1", "line": 0}));
        assert!(h.state().macros.vba_cache.is_none());
        h.run_steps(2);
        let first_galley = Arc::clone(&h.state().macros.vba_galley.as_ref().expect("galley cached").galley);
        // Another frame reuses the exact same Arc<Galley> without re-shaping.
        h.run_steps(2);
        let second_galley = Arc::clone(&h.state().macros.vba_galley.as_ref().expect("galley still cached").galley);
        assert!(Arc::ptr_eq(&first_galley, &second_galley), "galley should be reused across frames");

        // Changing theme invalidates and rebuilds the galley cache.
        h.state_mut().ui.system_theme = false;
        h.state_mut().ui.dark = true;
        h.run_steps(2);
        let dark_galley = Arc::clone(&h.state().macros.vba_galley.as_ref().expect("dark galley cached").galley);
        assert!(!Arc::ptr_eq(&first_galley, &dark_galley), "theme change must rebuild cached galley");
    }
}
