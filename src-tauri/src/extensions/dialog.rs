//! The dialogs an extension builds with `vlc.dialog()`. The script's side
//! of each dialog lives here, on the extension's thread; the UI is sent a
//! [`DialogView`] of it after each hook returns and when the script calls
//! `d:update()`, `d:show()` or `d:hide()`, as VLC does.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use mlua::{Function, Lua, RegistryKey};
use serde::{Deserialize, Serialize};

use super::Host;

/// What a field holds, as the UI reports it when a button is pressed.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum WidgetValue {
    /// A text or password field.
    Text(String),
    /// A check box.
    Checked(bool),
    /// The ids picked in a drop-down or list.
    Selected(Vec<i64>),
}

/// One widget, as the UI draws it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetView {
    pub id: u64,
    /// `label`, `button`, `html`, `text`, `password`, `checkbox`,
    /// `dropdown`, `list`, `image` or `spin`.
    pub kind: &'static str,
    /// The label, the field's text, the HTML or the image's path.
    pub text: String,
    /// The grid cell, counted from 1.
    pub col: i32,
    pub row: i32,
    pub col_span: i32,
    pub row_span: i32,
    pub checked: bool,
    /// A drop-down's or list's entries: id and text.
    pub values: Vec<(i64, String)>,
    pub selected: Vec<i64>,
    /// A spin icon that is turning.
    pub animating: bool,
    /// Changes each time the script changes the widget, and is never
    /// reused, even by another extension or after a restart: the UI shows
    /// the script's value in place of what was typed when this changes.
    pub rev: u64,
}

/// A new widget revision: see [`WidgetView::rev`].
fn revision() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// One dialog, as the UI draws it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DialogView {
    pub id: u64,
    pub title: String,
    pub visible: bool,
    pub widgets: Vec<WidgetView>,
}

struct Widget {
    view: WidgetView,
    /// A button's function, kept in the Lua registry.
    callback: Option<RegistryKey>,
}

struct Dialog {
    title: String,
    visible: bool,
    widgets: Vec<Widget>,
    /// Changed since the UI last saw it.
    dirty: bool,
}

impl Dialog {
    fn view(&self, id: u64) -> DialogView {
        DialogView { id, title: self.title.clone(), visible: self.visible, widgets: self.widgets.iter().map(|w| w.view.clone()).collect() }
    }
}

/// Where a widget goes: VLC's `col, row, col_span, row_span` arguments.
#[derive(Clone, Copy, Default)]
pub(super) struct Cell {
    pub col: Option<i32>,
    pub row: Option<i32>,
    pub col_span: Option<i32>,
    pub row_span: Option<i32>,
}

/// Every dialog of one extension.
#[derive(Default)]
pub(super) struct Dialogs {
    /// The last id given to a dialog or widget.
    last: u64,
    dialogs: BTreeMap<u64, Dialog>,
    /// Deleted since the UI was last told.
    deleted: Vec<u64>,
}

const GONE: &str = "this dialog has been deleted";
const WIDGET_GONE: &str = "this widget has been deleted";

impl Dialogs {
    fn next_id(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    pub fn create(&mut self, title: String) -> u64 {
        let id = self.next_id();
        // Shown once the hook that made it returns, unless it hides it.
        self.dialogs.insert(id, Dialog { title, visible: true, widgets: Vec::new(), dirty: true });
        id
    }

    fn dialog(&mut self, id: u64) -> Result<&mut Dialog, String> {
        self.dialogs.get_mut(&id).ok_or_else(|| GONE.to_string())
    }

    /// Adds a widget and returns its id. A widget without a row goes on a
    /// new row at the bottom; one without a column goes in the first.
    pub fn add(&mut self, dialog: u64, kind: &'static str, text: String, cell: Cell, callback: Option<RegistryKey>) -> Result<u64, String> {
        let id = self.next_id();
        let dialog = self.dialog(dialog)?;
        let next_row = dialog.widgets.iter().map(|w| w.view.row + w.view.row_span).max().unwrap_or(1);
        let view = WidgetView {
            id,
            kind,
            text,
            col: cell.col.filter(|c| *c > 0).unwrap_or(1),
            row: cell.row.filter(|r| *r > 0).unwrap_or(next_row),
            col_span: cell.col_span.filter(|s| *s > 0).unwrap_or(1),
            row_span: cell.row_span.filter(|s| *s > 0).unwrap_or(1),
            checked: false,
            values: Vec::new(),
            selected: Vec::new(),
            animating: false,
            rev: revision(),
        };
        dialog.widgets.push(Widget { view, callback });
        dialog.dirty = true;
        Ok(id)
    }

    /// Changes a widget, and marks its dialog to be sent again.
    pub fn change<R>(&mut self, dialog: u64, widget: u64, change: impl FnOnce(&mut WidgetView) -> R) -> Result<R, String> {
        let dialog = self.dialog(dialog)?;
        let widget = dialog.widgets.iter_mut().find(|w| w.view.id == widget).ok_or_else(|| WIDGET_GONE.to_string())?;
        let result = change(&mut widget.view);
        widget.view.rev = revision();
        dialog.dirty = true;
        Ok(result)
    }

    /// Reads a widget.
    pub fn read<R>(&mut self, dialog: u64, widget: u64, read: impl FnOnce(&WidgetView) -> R) -> Result<R, String> {
        let dialog = self.dialog(dialog)?;
        let widget = dialog.widgets.iter().find(|w| w.view.id == widget).ok_or_else(|| WIDGET_GONE.to_string())?;
        Ok(read(&widget.view))
    }

    /// Removes a widget. Its function, if any, is handed back to be
    /// dropped from the Lua registry.
    pub fn remove(&mut self, dialog: u64, widget: u64) -> Result<Option<RegistryKey>, String> {
        let dialog = self.dialog(dialog)?;
        let at = dialog.widgets.iter().position(|w| w.view.id == widget).ok_or_else(|| WIDGET_GONE.to_string())?;
        dialog.dirty = true;
        Ok(dialog.widgets.remove(at).callback)
    }

    pub fn set_title(&mut self, dialog: u64, title: String) -> Result<(), String> {
        let dialog = self.dialog(dialog)?;
        dialog.title = title;
        dialog.dirty = true;
        Ok(())
    }

    pub fn set_visible(&mut self, dialog: u64, visible: bool) -> Result<(), String> {
        let dialog = self.dialog(dialog)?;
        dialog.visible = visible;
        dialog.dirty = true;
        Ok(())
    }

    /// Deletes a dialog. The functions of its buttons are handed back.
    pub fn delete(&mut self, dialog: u64) -> Vec<RegistryKey> {
        match self.dialogs.remove(&dialog) {
            Some(d) => {
                self.deleted.push(dialog);
                d.widgets.into_iter().filter_map(|w| w.callback).collect()
            }
            None => Vec::new(),
        }
    }

    /// Takes in what the user typed and picked, which the UI has already.
    pub fn apply(&mut self, dialog: u64, values: &[(u64, super::WidgetValue)]) {
        let Some(dialog) = self.dialogs.get_mut(&dialog) else { return };
        for (id, value) in values {
            let Some(widget) = dialog.widgets.iter_mut().find(|w| w.view.id == *id) else { continue };
            let view = &mut widget.view;
            match (view.kind, value) {
                ("text" | "password", WidgetValue::Text(text)) => view.text = text.clone(),
                ("checkbox", WidgetValue::Checked(checked)) => view.checked = *checked,
                ("dropdown", WidgetValue::Selected(ids)) => {
                    view.selected = ids.iter().copied().filter(|id| view.values.iter().any(|(v, _)| v == id)).take(1).collect();
                }
                ("list", WidgetValue::Selected(ids)) => {
                    view.selected = ids.iter().copied().filter(|id| view.values.iter().any(|(v, _)| v == id)).collect();
                }
                _ => {}
            }
        }
    }

    /// The function of button `widget`, if it is one and still there.
    pub fn callback(&self, lua: &Lua, widget: u64) -> Option<Function> {
        let key = self.dialogs.values().flat_map(|d| &d.widgets).find(|w| w.view.id == widget)?.callback.as_ref()?;
        lua.registry_value::<Function>(key).ok()
    }

    /// The user closed `dialog`. False if there is no such dialog.
    pub fn closed(&mut self, dialog: u64) -> bool {
        match self.dialogs.get_mut(&dialog) {
            // The UI has closed it already; the dialogs a window is sent
            // when it loads must leave it out too.
            Some(d) => {
                d.visible = false;
                d.dirty = true;
                true
            }
            None => false,
        }
    }

    /// Sends the UI what changed since it last heard.
    pub fn flush(&mut self, extension: &str, host: &dyn Host) {
        for id in self.deleted.drain(..) {
            host.dialog_deleted(extension, id);
        }
        for (id, dialog) in &mut self.dialogs {
            if dialog.dirty {
                dialog.dirty = false;
                host.dialog(extension, &dialog.view(*id));
            }
        }
    }

    /// Removes every dialog, when the extension ends.
    pub fn delete_all(&mut self, extension: &str, host: &dyn Host) {
        let ids: Vec<u64> = self.dialogs.keys().copied().collect();
        for id in ids {
            // The Lua state is about to go, and its registry with it.
            drop(self.delete(id));
        }
        self.flush(extension, host);
    }
}
