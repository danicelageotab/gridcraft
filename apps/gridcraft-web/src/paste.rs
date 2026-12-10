//! The clipboard's HTML for pastes in the browser (`Services::paste_html`).
//!
//! eframe hands GridCraft a browser `paste` as `egui::Event::Paste` with the text alone. A web
//! page's table whose cells aren't laid out as table cells reaches that text one cell per line;
//! only the HTML keeps its columns (`edit.paste`). Cmd/Ctrl+V's `paste` event carries the HTML,
//! which is kept as the event passes. Cmd/Ctrl+Shift+V asks the browser to paste plain text, and
//! its `paste` event leaves the HTML out: where the page may read the clipboard (Chromium, once
//! the user allows it), that paste waits for the HTML from the asynchronous Clipboard API.
//! Elsewhere, or when the user declines, the text pastes alone.

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use wasm_bindgen_futures::JsFuture;

/// Paste state shared by the document's listeners, `Services::paste_html` and the frame input.
#[derive(Clone, Default)]
pub struct Paste(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    /// The HTML of the latest paste, for the `Event::Paste` it becomes.
    html: Option<String>,
    /// The last key pressed was Cmd/Ctrl+Shift+V, whose `paste` event comes next.
    plain_shortcut: bool,
    /// A Cmd/Ctrl+Shift+V paste whose HTML has been read: its text, for the next frame.
    ready: Option<String>,
}

impl Paste {
    /// Listens to the document's `keydown` and `paste` in the capture phase, ahead of eframe.
    pub fn install(&self, ctx: egui::Context) -> Result<(), JsValue> {
        let document = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
        let state = Rc::clone(&self.0);
        let keydown = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |event: web_sys::KeyboardEvent| {
            state.borrow_mut().plain_shortcut = is_plain_paste_shortcut(&event);
        });
        document.add_event_listener_with_callback_and_bool("keydown", keydown.as_ref().unchecked_ref(), true)?;
        // The listeners live as long as the page.
        keydown.forget();
        let state = Rc::clone(&self.0);
        let paste = Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |event: web_sys::ClipboardEvent| on_paste(&state, &event, &ctx));
        document.add_event_listener_with_callback_and_bool("paste", paste.as_ref().unchecked_ref(), true)?;
        paste.forget();
        Ok(())
    }

    /// The HTML that came with the paste being handled, once.
    pub fn take_html(&self) -> Option<String> {
        self.0.borrow_mut().html.take()
    }

    /// Hands egui a Cmd/Ctrl+Shift+V paste whose HTML has been read, as eframe hands it others.
    pub fn deliver(&self, raw: &mut egui::RawInput) {
        if let Some(text) = self.0.borrow_mut().ready.take() {
            raw.events.push(egui::Event::Paste(text));
        }
    }
}

/// Cmd/Ctrl+Shift+V, which browsers take as paste as plain text.
fn is_plain_paste_shortcut(event: &web_sys::KeyboardEvent) -> bool {
    event.shift_key()
        && (event.meta_key() || event.ctrl_key())
        && !event.alt_key()
        && (event.code() == "KeyV" || event.key().eq_ignore_ascii_case("v"))
}

/// Keeps the paste's HTML for egui's `Event::Paste`. A Cmd/Ctrl+Shift+V paste without HTML is
/// taken from eframe and handed to egui once the clipboard's HTML has been read, or found
/// unreadable.
fn on_paste(state: &Rc<RefCell<State>>, event: &web_sys::ClipboardEvent, ctx: &egui::Context) {
    let Some(data) = event.clipboard_data() else { return };
    let html = data.get_data("text/html").ok().filter(|html| !html.is_empty());
    let plain_shortcut = {
        let mut state = state.borrow_mut();
        state.html = html.clone();
        std::mem::take(&mut state.plain_shortcut)
    };
    if html.is_some() || !plain_shortcut {
        return;
    }
    let Some(text) = data.get_data("text/plain").ok().filter(|text| !text.is_empty()) else { return };
    let Some(clipboard) = readable_clipboard() else { return };
    event.stop_immediate_propagation();
    event.prevent_default();
    let (state, ctx) = (Rc::clone(state), ctx.clone());
    wasm_bindgen_futures::spawn_local(async move {
        let html = clipboard_html(&clipboard).await;
        {
            let mut state = state.borrow_mut();
            state.html = html;
            state.ready = Some(text.replace("\r\n", "\n"));
        }
        ctx.request_repaint();
    });
}

/// The browser's asynchronous clipboard, when it can read (a secure context with `read()`).
fn readable_clipboard() -> Option<web_sys::Clipboard> {
    let clipboard = web_sys::window()?.navigator().clipboard();
    if clipboard.is_undefined() || clipboard.is_null() {
        return None;
    }
    js_sys::Reflect::get(&clipboard, &"read".into()).ok()?.is_function().then_some(clipboard)
}

/// The clipboard's HTML from the asynchronous Clipboard API, asked for only where the browser
/// keeps a clipboard-read permission (Chromium: the user allows the page once). Firefox and
/// Safari don't know that permission and would show their own Paste button on every read.
/// `None` when the permission is denied or unknown, or the clipboard holds no HTML.
async fn clipboard_html(clipboard: &web_sys::Clipboard) -> Option<String> {
    let permissions = web_sys::window()?.navigator().permissions().ok()?;
    let descriptor = js_sys::Object::new();
    js_sys::Reflect::set(&descriptor, &"name".into(), &"clipboard-read".into()).ok()?;
    let status: web_sys::PermissionStatus = JsFuture::from(permissions.query(&descriptor).ok()?).await.ok()?.dyn_into().ok()?;
    if status.state() == web_sys::PermissionState::Denied {
        return None;
    }
    let items: js_sys::Array = JsFuture::from(clipboard.read()).await.ok()?.dyn_into().ok()?;
    for item in items.iter() {
        let item: web_sys::ClipboardItem = item.dyn_into().ok()?;
        if item.types().includes(&"text/html".into(), 0) {
            let blob: web_sys::Blob = JsFuture::from(item.get_type("text/html")).await.ok()?.dyn_into().ok()?;
            return JsFuture::from(blob.text()).await.ok()?.as_string();
        }
    }
    None
}
