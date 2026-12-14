//! The macOS menu bar (File, Edit, View, Go, Favorites, Workspaces, Window), built with
//! muda. Every item runs an `Action`; titles, check marks, greyed-out states and shortcuts
//! follow the app each frame. While a dialog or a text field has the keyboard, the menu's
//! shortcuts are taken off so typing (⌘A, ⌘C, ⌘V, ⌘Z, ⌘⌫ …) goes to the text.

use crate::actions::{Action, Chord};
use crate::app::{App, SortKey};
use crate::settings::{GroupBy, ListColumn};
use egui::Key;
use muda::accelerator::{Accelerator, Code, Modifiers as MM};
use muda::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use std::sync::mpsc::{channel, Receiver};

/// What a menu click asks for.
pub enum MenuCmd {
    Act(Action),
    /// A sidebar entry: group, position.
    Sidebar(usize, usize),
    Workspace(usize),
    WorkspaceInNewWindow(usize),
    DeleteWorkspace(usize),
    /// New File from this template file.
    Template(std::path::PathBuf),
    Sort(SortKey),
    Group(GroupBy),
    ToggleColumn(ListColumn),
    Quit,
}

enum Entry {
    Plain(MenuItem),
    Check(CheckMenuItem),
}

struct Tracked {
    action: Action,
    entry: Entry,
    label: String,
    enabled: bool,
    checked: bool,
    accel: String,
}

pub struct NativeMenu {
    _menu: Menu,
    items: Vec<Tracked>,
    sort_items: Vec<(SortKey, CheckMenuItem)>,
    group_items: Vec<(GroupBy, CheckMenuItem)>,
    col_items: Vec<(ListColumn, CheckMenuItem)>,
    favorites: Submenu,
    workspaces: Submenu,
    /// File ▸ New Document: the Templates folder's files, then Open Templates Folder.
    new_doc: Submenu,
    doc_fixed: Vec<MenuItem>,
    /// The template behind each "t:i" item, as the menu was last built.
    doc_paths: Vec<std::path::PathBuf>,
    /// Fixed items at the top of Favorites and Workspaces (kept when the lists are rebuilt).
    fav_fixed: Vec<MenuItem>,
    ws_fixed: Vec<MenuItem>,
    dyn_sig: String,
    events: Receiver<String>,
}

const CHECKABLE: [Action; 10] = [
    Action::AsList,
    Action::AsIcons,
    Action::AsColumns,
    Action::ShowHidden,
    Action::KeepFoldersFirst,
    Action::AutoSizes,
    Action::SyncBrowsing,
    Action::SideBySide,
    Action::TopBottom,
    Action::SinglePane,
];

fn code(k: Key) -> Option<Code> {
    use Code as C;
    use Key as K;
    Some(match k {
        K::A => C::KeyA, K::B => C::KeyB, K::C => C::KeyC, K::D => C::KeyD, K::E => C::KeyE, K::F => C::KeyF,
        K::G => C::KeyG, K::H => C::KeyH, K::I => C::KeyI, K::J => C::KeyJ, K::K => C::KeyK, K::L => C::KeyL,
        K::M => C::KeyM, K::N => C::KeyN, K::O => C::KeyO, K::P => C::KeyP, K::Q => C::KeyQ, K::R => C::KeyR,
        K::S => C::KeyS, K::T => C::KeyT, K::U => C::KeyU, K::V => C::KeyV, K::W => C::KeyW, K::X => C::KeyX,
        K::Y => C::KeyY, K::Z => C::KeyZ,
        K::Num0 => C::Digit0, K::Num1 => C::Digit1, K::Num2 => C::Digit2, K::Num3 => C::Digit3, K::Num4 => C::Digit4,
        K::Num5 => C::Digit5, K::Num6 => C::Digit6, K::Num7 => C::Digit7, K::Num8 => C::Digit8, K::Num9 => C::Digit9,
        K::F1 => C::F1, K::F2 => C::F2, K::F3 => C::F3, K::F4 => C::F4, K::F5 => C::F5, K::F6 => C::F6,
        K::F7 => C::F7, K::F8 => C::F8, K::F9 => C::F9, K::F10 => C::F10, K::F11 => C::F11, K::F12 => C::F12,
        K::ArrowUp => C::ArrowUp, K::ArrowDown => C::ArrowDown, K::ArrowLeft => C::ArrowLeft, K::ArrowRight => C::ArrowRight,
        K::Backspace => C::Backspace, K::Delete => C::Delete, K::Enter => C::Enter, K::Tab => C::Tab, K::Space => C::Space,
        K::Escape => C::Escape, K::Period => C::Period, K::Comma => C::Comma, K::OpenBracket => C::BracketLeft,
        K::CloseBracket => C::BracketRight, K::Minus => C::Minus, K::Equals => C::Equal, K::Slash => C::Slash,
        K::Backslash => C::Backslash, K::Semicolon => C::Semicolon, K::Quote => C::Quote, K::Backtick => C::Backquote,
        _ => return None,
    })
}

fn is_fkey(k: Key) -> bool {
    matches!(k, Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12)
}

/// A menu shortcut for a chord. Plain keys (Space, Return, Delete…) stay out of the menu,
/// so they keep working in lists and text fields.
fn accelerator(c: &Chord) -> Option<Accelerator> {
    let (m, k) = *c;
    if !(m.command || m.ctrl || is_fkey(k)) {
        return None;
    }
    let mut mm = MM::empty();
    if m.command {
        mm |= MM::META;
    }
    if m.ctrl {
        mm |= MM::CONTROL;
    }
    if m.alt {
        mm |= MM::ALT;
    }
    if m.shift {
        mm |= MM::SHIFT;
    }
    Some(Accelerator::new(mm, code(k)?))
}

impl NativeMenu {
    pub fn new(app: &App) -> Option<Self> {
        if app.screenshot.is_some() {
            return None;
        }
        let (tx, rx) = channel::<String>();
        let ctx = app.ctx.clone();
        let tx = std::sync::Mutex::new(tx);
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            if let Ok(t) = tx.lock() {
                let _ = t.send(e.id().0.clone());
            }
            ctx.request_repaint();
        })));
        let menu = Menu::new();
        let items: std::cell::RefCell<Vec<Tracked>> = std::cell::RefCell::new(Vec::new());
        let add = |sub: &Submenu, a: Action| {
            let label = app.menu_label(a);
            let id = format!("a:{}", a.name());
            let entry = if CHECKABLE.contains(&a) {
                let it = CheckMenuItem::with_id(id, amp(&label), true, app.checked(a).unwrap_or(false), None);
                let _ = sub.append(&it);
                Entry::Check(it)
            } else {
                let it = MenuItem::with_id(id, amp(&label), true, None);
                let _ = sub.append(&it);
                Entry::Plain(it)
            };
            items.borrow_mut().push(Tracked { action: a, entry, label, enabled: true, checked: false, accel: String::new() });
        };
        let sep = |sub: &Submenu| {
            let _ = sub.append(&PredefinedMenuItem::separator());
        };
        use Action::*;

        let app_menu = Submenu::new("FlyExplorer", true);
        let _ = app_menu.append(&PredefinedMenuItem::about(Some("About FlyExplorer"), None));
        add(&app_menu, CheckForUpdates);
        sep(&app_menu);
        add(&app_menu, Settings);
        sep(&app_menu);
        let _ = app_menu.append(&PredefinedMenuItem::services(None));
        sep(&app_menu);
        let _ = app_menu.append(&PredefinedMenuItem::hide(Some("Hide FlyExplorer")));
        let _ = app_menu.append(&PredefinedMenuItem::hide_others(None));
        let _ = app_menu.append(&PredefinedMenuItem::show_all(None));
        sep(&app_menu);
        let quit = MenuItem::with_id("quit", "Quit FlyExplorer", true, Some(Accelerator::new(MM::META, Code::KeyQ)));
        let _ = app_menu.append(&quit);

        let file = Submenu::new("File", true);
        for a in [NewWindow, CloseWindow] {
            add(&file, a);
        }
        sep(&file);
        for a in [NewTab, ReopenTab, CloseTab, CloseAllTabs, PinTab] {
            add(&file, a);
        }
        sep(&file);
        for a in [NewFolder, NewFile] {
            add(&file, a);
        }
        let new_doc = Submenu::new("New Document", true);
        let n0 = items.borrow().len();
        add(&new_doc, OpenTemplatesFolder);
        let doc_fixed: Vec<MenuItem> = items.borrow()[n0..].iter().filter_map(|t| if let Entry::Plain(m) = &t.entry { Some(m.clone()) } else { None }).collect();
        let _ = file.append(&new_doc);
        add(&file, SaveAsTemplate);
        for a in [Open, OpenInNewTab, OpenInNewWindow, QuickLook, GetInfo, Permissions] {
            add(&file, a);
        }
        sep(&file);
        for a in [Duplicate, MakeAlias, MakeSymlink, Rename, MultiRename] {
            add(&file, a);
        }
        sep(&file);
        for a in [MoveToTrash, DeleteNow, EmptyTrash] {
            add(&file, a);
        }
        sep(&file);
        for a in [Connect, Disconnect, DisconnectAll] {
            add(&file, a);
        }

        let edit = Submenu::new("Edit", true);
        for a in [Undo, Redo] {
            add(&edit, a);
        }
        sep(&edit);
        for a in [Cut, Copy, Paste] {
            add(&edit, a);
        }
        sep(&edit);
        for a in [SelectAll, InvertSelection, QuickSelect, CopyPath] {
            add(&edit, a);
        }
        sep(&edit);
        for a in [CopyToOther, MoveToOther, SyncTo] {
            add(&edit, a);
        }
        sep(&edit);
        add(&edit, Find);

        let view = Submenu::new("View", true);
        for a in [AsList, AsIcons, AsColumns] {
            add(&view, a);
        }
        sep(&view);
        let sort_sub = Submenu::new("Sort By", true);
        let mut sort_items = Vec::new();
        for (i, key) in SortKey::ALL.iter().enumerate() {
            let it = CheckMenuItem::with_id(format!("sort:{i}"), key.title(), true, app.panes[app.active].sort == *key, None);
            let _ = sort_sub.append(&it);
            sort_items.push((*key, it));
        }
        let _ = view.append(&sort_sub);
        let group_sub = Submenu::new("Group By", true);
        let mut group_items = Vec::new();
        for (i, grp) in GroupBy::ALL.iter().enumerate() {
            let it = CheckMenuItem::with_id(format!("grp:{i}"), grp.title(), true, app.panes[app.active].group_by == *grp, None);
            let _ = group_sub.append(&it);
            group_items.push((*grp, it));
        }
        let _ = view.append(&group_sub);
        let col_sub = Submenu::new("Columns", true);
        let mut col_items = Vec::new();
        for (i, col) in ListColumn::ALL.iter().enumerate() {
            let it = CheckMenuItem::with_id(format!("col:{i}"), col.title(), true, app.settings.visible_columns.contains(col), None);
            let _ = col_sub.append(&it);
            col_items.push((*col, it));
        }
        let _ = view.append(&col_sub);
        add(&view, KeepFoldersFirst);
        sep(&view);
        for a in [SideBySide, TopBottom, SinglePane, SwapPanes] {
            add(&view, a);
        }
        sep(&view);
        add(&view, ToggleSidebar);
        add(&view, CustomizeToolbar);
        sep(&view);
        for a in [ShowHidden, CalcSize, AutoSizes, SyncBrowsing, Refresh] {
            add(&view, a);
        }

        let go = Submenu::new("Go", true);
        for a in [Back, Forward, Up, Home] {
            add(&go, a);
        }
        sep(&go);
        for a in [GoToFolder, QuickOpen] {
            add(&go, a);
        }
        sep(&go);
        for a in [SwitchPane, OpenInOtherPane, ClonePane, NextTab, PrevTab] {
            add(&go, a);
        }
        sep(&go);
        for a in [OpenInTerminal, RevealInFinder] {
            add(&go, a);
        }

        let favorites = Submenu::new("Favorites", true);
        let n0 = items.borrow().len();
        add(&favorites, Connect);
        add(&favorites, AddToFavorites);
        let fav_fixed: Vec<MenuItem> = items.borrow()[n0..].iter().filter_map(|t| if let Entry::Plain(m) = &t.entry { Some(m.clone()) } else { None }).collect();

        let workspaces = Submenu::new("Workspaces", true);
        let n0 = items.borrow().len();
        add(&workspaces, SaveWorkspace);
        let ws_fixed: Vec<MenuItem> = items.borrow()[n0..].iter().filter_map(|t| if let Entry::Plain(m) = &t.entry { Some(m.clone()) } else { None }).collect();

        let window = Submenu::new("Window", true);
        let _ = window.append(&PredefinedMenuItem::minimize(None));
        let _ = window.append(&PredefinedMenuItem::maximize(Some("Zoom")));
        let _ = window.append(&PredefinedMenuItem::fullscreen(None));

        let _ = menu.append_items(&[&app_menu, &file, &edit, &view, &go, &favorites, &workspaces, &window]);
        menu.init_for_nsapp();
        window.set_as_windows_menu_for_nsapp();
        let items = items.into_inner();
        let mut m = NativeMenu { _menu: menu, items, sort_items, group_items, col_items, favorites, workspaces, new_doc, doc_fixed, doc_paths: Vec::new(), fav_fixed, ws_fixed, dyn_sig: String::new(), events: rx };
        m.sync(app, true);
        Some(m)
    }

    /// Menu clicks (and menu shortcuts) since the last frame.
    pub fn poll(&self) -> Vec<MenuCmd> {
        let mut out = Vec::new();
        while let Ok(id) = self.events.try_recv() {
            let parts: Vec<&str> = id.split(':').collect();
            let cmd = match parts.as_slice() {
                ["quit"] => Some(MenuCmd::Quit),
                ["a", name] => Action::from_name(name).map(MenuCmd::Act),
                ["s", g, i] => g.parse().ok().zip(i.parse().ok()).map(|(g, i)| MenuCmd::Sidebar(g, i)),
                ["w", i] => i.parse().ok().map(MenuCmd::Workspace),
                ["wn", i] => i.parse().ok().map(MenuCmd::WorkspaceInNewWindow),
                ["wd", i] => i.parse().ok().map(MenuCmd::DeleteWorkspace),
                ["t", i] => i.parse::<usize>().ok().and_then(|i| self.doc_paths.get(i).cloned()).map(MenuCmd::Template),
                ["sort", i] => i.parse::<usize>().ok().and_then(|k| SortKey::ALL.get(k).copied()).map(MenuCmd::Sort),
                ["grp", i] => i.parse::<usize>().ok().and_then(|k| GroupBy::ALL.get(k).copied()).map(MenuCmd::Group),
                ["col", i] => i.parse::<usize>().ok().and_then(|k| ListColumn::ALL.get(k).copied()).map(MenuCmd::ToggleColumn),
                _ => None,
            };
            out.extend(cmd);
        }
        out
    }

    /// Brings titles, check marks, enabled states and shortcuts up to date.
    /// `keys_on`: whether menu shortcuts may take keys (no dialog or text field has them).
    pub fn sync(&mut self, app: &App, keys_on: bool) {
        // muda can't take a shortcut off an item: these get theirs cleared by hand below
        let mut cleared: Vec<String> = Vec::new();
        for t in &mut self.items {
            let label = app.menu_label(t.action);
            let enabled = app.enabled(t.action);
            let checked = app.checked(t.action).unwrap_or(false);
            let chord = if keys_on { app.keymap.keys(t.action).iter().find(|c| accelerator(c).is_some()).copied() } else { None };
            let accel = chord.map(|(m, k)| crate::actions::chord_to_string(m, k)).unwrap_or_default();
            match &t.entry {
                Entry::Plain(it) => {
                    if label != t.label {
                        it.set_text(amp(&label));
                    }
                    if enabled != t.enabled {
                        it.set_enabled(enabled);
                    }
                    if accel != t.accel {
                        let _ = it.set_accelerator(chord.as_ref().and_then(accelerator));
                    }
                }
                Entry::Check(it) => {
                    if label != t.label {
                        it.set_text(amp(&label));
                    }
                    if enabled != t.enabled {
                        it.set_enabled(enabled);
                    }
                    // a click toggles the item by itself: always put back the app's state
                    if checked != it.is_checked() {
                        it.set_checked(checked);
                    }
                    if accel != t.accel {
                        let _ = it.set_accelerator(chord.as_ref().and_then(accelerator));
                    }
                }
            }
            if accel != t.accel && chord.is_none() {
                cleared.push(label.clone());
            }
            t.label = label;
            t.enabled = enabled;
            t.checked = checked;
            t.accel = accel;
        }
        crate::mac::clear_key_equivalents(&cleared);
        let p = &app.panes[app.active];
        for (key, it) in &self.sort_items {
            let on = !p.blank && p.sort == *key;
            if it.is_checked() != on {
                it.set_checked(on);
            }
            it.set_enabled(!p.blank);
        }
        for (grp, it) in &self.group_items {
            let on = !p.blank && p.group_by == *grp;
            if it.is_checked() != on {
                it.set_checked(on);
            }
            it.set_enabled(!p.blank);
        }
        for (col, it) in &self.col_items {
            let on = app.settings.visible_columns.contains(col);
            if it.is_checked() != on {
                it.set_checked(on);
            }
        }
        self.sync_lists(app, keys_on);
    }

    /// Updates the menu bar when every window has been closed (app stays alive in Dock).
    pub fn sync_no_windows(&mut self, app: &App) {
        let mut cleared: Vec<String> = Vec::new();
        for t in &mut self.items {
            let enabled = match t.action {
                Action::NewWindow | Action::Settings | Action::Connect | Action::CheckForUpdates => true,
                Action::DisconnectAll => crate::connections::any_open(),
                _ => false,
            };
            // "Checking for Updates…" doesn't stay behind
            let label = app.menu_label(t.action);
            let chord = app.keymap.keys(t.action).iter().find(|c| accelerator(c).is_some()).copied();
            let accel = chord.map(|(m, k)| crate::actions::chord_to_string(m, k)).unwrap_or_default();
            match &t.entry {
                Entry::Plain(it) => {
                    if label != t.label {
                        it.set_text(amp(&label));
                    }
                    if enabled != t.enabled {
                        it.set_enabled(enabled);
                    }
                    if accel != t.accel {
                        let _ = it.set_accelerator(chord.as_ref().and_then(accelerator));
                    }
                }
                Entry::Check(it) => {
                    if label != t.label {
                        it.set_text(amp(&label));
                    }
                    if enabled != t.enabled {
                        it.set_enabled(enabled);
                    }
                }
            }
            if accel != t.accel && chord.is_none() {
                cleared.push(label.clone());
            }
            t.label = label;
            t.enabled = enabled;
            t.accel = accel;
        }
        for (_, it) in &self.sort_items {
            it.set_enabled(false);
        }
        for (_, it) in &self.group_items {
            it.set_enabled(false);
        }
        crate::mac::clear_key_equivalents(&cleared);
        self.sync_lists(app, true);
    }

    /// Rebuilds the Favorites and Workspaces lists when they changed.
    fn sync_lists(&mut self, app: &App, keys_on: bool) {
        use crate::sidebar::Item;
        let mut sig = format!("{keys_on}|");
        for g in &app.sidebar.groups {
            sig += &format!("{}:{:?}:", g.name, g.kind);
            for it in &g.items {
                sig += &format!("{}/", it.title(&app.favorites));
                if let Some(f) = it.fav().and_then(|id| app.favorites.iter().find(|f| f.id == id)) {
                    sig += &format!("{}", f.shortcut);
                }
            }
        }
        for w in &app.workspaces {
            sig += &format!("w{}|", w.name);
        }
        let can_make = app.enabled(Action::NewFile);
        sig += &format!("new{can_make}|");
        for t in &app.templates.list {
            sig += &format!("t{}|", t.label);
        }
        if sig == self.dyn_sig {
            return;
        }
        self.dyn_sig = sig;
        for it in self.new_doc.items() {
            remove(&self.new_doc, &it);
        }
        if app.templates.list.is_empty() {
            let _ = self.new_doc.append(&MenuItem::new("No Templates", false, None));
        }
        self.doc_paths = app.templates.list.iter().map(|t| t.path.clone()).collect();
        for (i, t) in app.templates.list.iter().enumerate() {
            let _ = self.new_doc.append(&MenuItem::with_id(format!("t:{i}"), amp(&t.label), can_make, None));
        }
        let _ = self.new_doc.append(&PredefinedMenuItem::separator());
        for it in &self.doc_fixed {
            let _ = self.new_doc.append(it);
        }
        for it in self.favorites.items() {
            remove(&self.favorites, &it);
        }
        for it in &self.fav_fixed {
            let _ = self.favorites.append(it);
        }
        for (gi, g) in app.sidebar.groups.iter().enumerate() {
            if !g.kind.holds_items() || g.items.is_empty() {
                continue;
            }
            let _ = self.favorites.append(&PredefinedMenuItem::separator());
            let header = MenuItem::new(amp(&g.name), false, None);
            let _ = self.favorites.append(&header);
            for (ii, it) in g.items.iter().enumerate() {
                let mut accel = None;
                let mut title = it.title(&app.favorites);
                if let Item::Server { fav } = it {
                    if let Some(f) = app.favorites.iter().find(|f| f.id == *fav) {
                        if f.shortcut > 0 && keys_on {
                            let d = [Code::Digit1, Code::Digit2, Code::Digit3, Code::Digit4, Code::Digit5, Code::Digit6, Code::Digit7, Code::Digit8, Code::Digit9];
                            accel = Some(Accelerator::new(MM::META | MM::CONTROL, d[(f.shortcut as usize - 1).min(8)]));
                        }
                        title = format!("{title} ({})", f.protocol.title());
                    }
                }
                let item = MenuItem::with_id(format!("s:{gi}:{ii}"), format!("    {}", amp(&title)), true, accel);
                let _ = self.favorites.append(&item);
            }
        }
        for it in self.workspaces.items() {
            remove(&self.workspaces, &it);
        }
        for it in &self.ws_fixed {
            let _ = self.workspaces.append(it);
        }
        if !app.workspaces.is_empty() {
            let _ = self.workspaces.append(&PredefinedMenuItem::separator());
            for (i, w) in app.workspaces.iter().enumerate() {
                let _ = self.workspaces.append(&MenuItem::with_id(format!("w:{i}"), amp(&w.name), true, None));
            }
            let _ = self.workspaces.append(&PredefinedMenuItem::separator());
            let new_window = Submenu::new("Open in New Window", true);
            for (i, w) in app.workspaces.iter().enumerate() {
                let _ = new_window.append(&MenuItem::with_id(format!("wn:{i}"), amp(&w.name), true, None));
            }
            let _ = self.workspaces.append(&new_window);
            let del = Submenu::new("Delete Workspace", true);
            for (i, w) in app.workspaces.iter().enumerate() {
                let _ = del.append(&MenuItem::with_id(format!("wd:{i}"), amp(&w.name), true, None));
            }
            let _ = self.workspaces.append(&del);
        }
    }
}

/// muda reads a single `&` as a mnemonic marker and drops it: doubled, it shows as itself
/// (so "R&D.txt" stays "R&D.txt", and the menu item's title equals the label).
fn amp(s: &str) -> String {
    s.replace('&', "&&")
}

fn remove(sub: &Submenu, it: &muda::MenuItemKind) {
    use muda::MenuItemKind as K;
    let item: &dyn IsMenuItem = match it {
        K::MenuItem(x) => x,
        K::Submenu(x) => x,
        K::Predefined(x) => x,
        K::Check(x) => x,
        K::Icon(x) => x,
    };
    let _ = sub.remove(item);
}
