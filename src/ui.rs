//! Drawing: menu bar, toolbar, sidebar, the two panes (tabs, path bar, list / icon / column
//! views) and the activities bar.

use crate::actions::Action;
use crate::app::{App, Dialog, SortKey};
use crate::favorites::Favorite;
use crate::settings::ViewMode;
use crate::vfs::{self, Entry};
use egui::{Align2, Color32, CornerRadius, FontId, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

pub const ROW_H: f32 = 22.0;
const SIDEBAR_W: f32 = 200.0;
const COL_SIZE: f32 = 78.0;
const COL_DATE: f32 = 140.0;
const COL_KIND: f32 = 96.0;
const ICON_CELL: Vec2 = Vec2::new(96.0, 92.0);
const COLUMN_W: f32 = 220.0;

pub const BG: Color32 = Color32::from_rgb(0xEC, 0xEC, 0xEC);
const SIDEBAR_BG: Color32 = Color32::from_rgb(0xE4, 0xE4, 0xE8);
const BAR_BG: Color32 = Color32::from_rgb(0xE8, 0xE8, 0xEB);
const LIST_BG: Color32 = Color32::WHITE;
const ROW_ALT: Color32 = Color32::from_rgb(0xF4, 0xF5, 0xF5);
pub const SEL_ACTIVE: Color32 = Color32::from_rgb(0x0A, 0x64, 0xD6);
const SEL_INACTIVE: Color32 = Color32::from_rgb(0xD4, 0xD4, 0xD8);
pub const TEXT: Color32 = Color32::from_rgb(0x22, 0x22, 0x22);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x80, 0x80, 0x86);
const SECTION: Color32 = Color32::from_rgb(0x8C, 0x8C, 0x92);
pub const LINE: Color32 = Color32::from_rgb(0xD0, 0xD0, 0xD4);
const FOLDER: Color32 = Color32::from_rgb(0x55, 0xA6, 0xE8);
pub const ACCENT: Color32 = Color32::from_rgb(0x0A, 0x64, 0xD6);
const TAB_BAR: Color32 = Color32::from_rgb(0xDE, 0xDE, 0xE3);
const TAB_IDLE: Color32 = Color32::from_rgb(0xEA, 0xEA, 0xEE);

// ------------------------------------------------------------------ helpers

pub fn display_path(p: &str) -> String {
    if let Some(h) = dirs::home_dir() {
        let h = h.to_string_lossy().to_string();
        if p == h {
            return "Home".into();
        }
        if let Some(rest) = p.strip_prefix(&(h + "/")) {
            return format!("~/{rest}");
        }
    }
    p.to_string()
}

pub fn kind_of(e: &Entry) -> String {
    if e.is_dir {
        return if e.name.ends_with(".app") { "Application".into() } else { "Folder".into() };
    }
    let ext = e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
    let k = match ext.as_str() {
        "" => "Document".into(),
        "txt" | "md" => "Plain Text".into(),
        "pdf" => "PDF Document".into(),
        "png" | "jpg" | "jpeg" | "gif" | "heic" | "webp" | "tiff" => format!("{} Image", ext.to_uppercase()),
        "zip" | "gz" | "tar" | "7z" | "rar" | "dmg" => format!("{} Archive", ext.to_uppercase()),
        "mp3" | "wav" | "m4a" | "flac" => "Audio".into(),
        "mp4" | "mov" | "mkv" | "avi" => "Movie".into(),
        "html" | "htm" => "HTML Document".into(),
        "rs" | "js" | "ts" | "py" | "c" | "h" | "swift" | "json" | "toml" | "yml" | "yaml" | "sh" => "Source Code".into(),
        _ => format!("{} File", ext.to_uppercase()),
    };
    if e.link { format!("Alias / {k}") } else { k }
}

/// Decimal units, like Finder.
pub fn human_size(n: u64) -> String {
    if n < 1000 {
        return format!("{n} bytes");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut v = n as f64 / 1000.0;
    let mut u = 0;
    while v >= 1000.0 && u < units.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if v < 10.0 { format!("{v:.1} {}", units[u]) } else { format!("{v:.0} {}", units[u]) }
}

pub fn human_date(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "--".into() };
    let d: chrono::DateTime<chrono::Local> = t.into();
    let today = chrono::Local::now().date_naive();
    if d.date_naive() == today {
        format!("Today at {}", d.format("%H:%M"))
    } else if Some(d.date_naive()) == today.pred_opt() {
        format!("Yesterday at {}", d.format("%H:%M"))
    } else {
        d.format("%-d %b %Y at %H:%M").to_string()
    }
}

pub fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::light();
    v.panel_fill = BG;
    v.window_fill = Color32::from_rgb(0xF6, 0xF6, 0xF6);
    v.extreme_bg_color = Color32::WHITE;
    v.selection.bg_fill = SEL_ACTIVE;
    v.widgets.inactive.corner_radius = CornerRadius::same(5);
    v.widgets.hovered.corner_radius = CornerRadius::same(5);
    v.widgets.active.corner_radius = CornerRadius::same(5);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(0xFB, 0xFB, 0xFB);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0xC8, 0xC8, 0xCC));
    v.window_corner_radius = CornerRadius::same(10);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(8.0, 3.0);
    });
}

fn paint_folder(p: &egui::Painter, c: Pos2, color: Color32) {
    paint_folder_sized(p, c, 1.0, color);
}

fn paint_folder_sized(p: &egui::Painter, c: Pos2, k: f32, color: Color32) {
    let body = Rect::from_center_size(c + Vec2::new(0.0, 1.0 * k), Vec2::new(16.0, 11.0) * k);
    let tab = Rect::from_min_size(body.min - Vec2::new(0.0, 2.5 * k), Vec2::new(7.0, 4.0) * k);
    let r = (k * 1.5).round().clamp(1.0, 6.0) as u8;
    p.rect_filled(tab, CornerRadius::same(r), color.gamma_multiply(0.85));
    p.rect_filled(body, CornerRadius::same(r + 1), color);
}

fn paint_file(p: &egui::Painter, c: Pos2) {
    let r = Rect::from_center_size(c, Vec2::new(12.0, 15.0));
    p.rect(r, CornerRadius::same(1), Color32::WHITE, Stroke::new(1.0, Color32::from_rgb(0xA8, 0xA8, 0xAE)), StrokeKind::Inside);
    for k in 0..3 {
        let y = r.top() + 5.0 + k as f32 * 3.0;
        p.line_segment(
            [Pos2::new(r.left() + 3.0, y), Pos2::new(r.right() - 3.0, y)],
            Stroke::new(1.0, Color32::from_rgb(0xCC, 0xCC, 0xD2)),
        );
    }
}

/// A big document icon with the file's extension on it (icon view).
fn paint_file_big(p: &egui::Painter, c: Pos2, name: &str) {
    let r = Rect::from_center_size(c, Vec2::new(34.0, 44.0));
    let fold = 10.0;
    let pts = vec![
        r.left_top(),
        Pos2::new(r.right() - fold, r.top()),
        Pos2::new(r.right(), r.top() + fold),
        r.right_bottom(),
        r.left_bottom(),
    ];
    p.add(egui::Shape::convex_polygon(pts, Color32::WHITE, Stroke::new(1.0, Color32::from_rgb(0xA8, 0xA8, 0xAE))));
    p.add(egui::Shape::convex_polygon(
        vec![Pos2::new(r.right() - fold, r.top()), Pos2::new(r.right(), r.top() + fold), Pos2::new(r.right() - fold, r.top() + fold)],
        Color32::from_rgb(0xE4, 0xE4, 0xE8),
        Stroke::new(1.0, Color32::from_rgb(0xA8, 0xA8, 0xAE)),
    ));
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).filter(|e| e.len() <= 5).unwrap_or_default();
    if !ext.is_empty() {
        let band = Rect::from_min_size(Pos2::new(r.left() + 3.0, r.bottom() - 15.0), Vec2::new(r.width() - 6.0, 11.0));
        p.rect_filled(band, CornerRadius::same(2), Color32::from_rgb(0x8A, 0x8F, 0x9A));
        p.text(band.center(), Align2::CENTER_CENTER, ext, FontId::proportional(8.0), Color32::WHITE);
    } else {
        for k in 0..4 {
            let y = r.top() + 14.0 + k as f32 * 5.0;
            p.line_segment([Pos2::new(r.left() + 6.0, y), Pos2::new(r.right() - 6.0, y)], Stroke::new(1.0, Color32::from_rgb(0xCC, 0xCC, 0xD2)));
        }
    }
}

fn paint_link_badge(p: &egui::Painter, at: Pos2, k: f32) {
    let r = Rect::from_center_size(at, Vec2::splat(7.0 * k));
    p.rect_filled(r, CornerRadius::same(2), Color32::WHITE);
    p.text(r.center(), Align2::CENTER_CENTER, "↗", FontId::proportional(7.0 * k), TEXT);
}

fn paint_tags(p: &egui::Painter, mut x: f32, y: f32, tags: &[String]) -> f32 {
    for t in tags.iter().take(4) {
        p.circle(Pos2::new(x, y), 4.0, crate::mac::tag_color(t), Stroke::new(1.0, Color32::WHITE));
        x += 6.0;
    }
    x
}

fn paint_badge(p: &egui::Painter, c: Pos2, text: &str, color: Color32) {
    let r = Rect::from_center_size(c, Vec2::new(30.0, 15.0));
    p.rect_filled(r, CornerRadius::same(4), color);
    p.text(c, Align2::CENTER_CENTER, text, FontId::proportional(8.5), Color32::WHITE);
}

fn paint_disk(p: &egui::Painter, c: Pos2) {
    let r = Rect::from_center_size(c, Vec2::new(16.0, 11.0));
    p.rect_filled(r, CornerRadius::same(2), Color32::from_rgb(0x9A, 0x9A, 0xA2));
    p.circle_filled(Pos2::new(r.right() - 4.0, r.bottom() - 3.5), 1.3, Color32::from_rgb(0x6E, 0xE0, 0x7A));
}

fn sidebar_row(ui: &mut egui::Ui, selected: bool, label: &str, hint: &str, icon: impl FnOnce(&egui::Painter, Pos2)) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
    let painter = ui.painter_at(rect);
    let pill = rect.shrink2(Vec2::new(6.0, 1.0));
    if selected {
        painter.rect_filled(pill, CornerRadius::same(5), Color32::from_rgb(0xCF, 0xCF, 0xD6));
    } else if resp.hovered() {
        painter.rect_filled(pill, CornerRadius::same(5), Color32::from_rgb(0xDA, 0xDA, 0xE0));
    }
    icon(&painter, Pos2::new(rect.left() + 28.0, rect.center().y));
    let right = if hint.is_empty() { rect.right() - 4.0 } else { rect.right() - 44.0 };
    painter.with_clip_rect(Rect::from_x_y_ranges(rect.left()..=right, rect.y_range())).text(
        Pos2::new(rect.left() + 50.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        TEXT,
    );
    if !hint.is_empty() {
        painter.text(Pos2::new(rect.right() - 12.0, rect.center().y), Align2::RIGHT_CENTER, hint, FontId::proportional(10.5), TEXT_DIM);
    }
    resp
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.label(egui::RichText::new(text).size(11.0).strong().color(SECTION));
    });
    ui.add_space(2.0);
}

/// Something the user did in this frame, carried out after drawing.
enum Cmd {
    Act(Action),
    OpenWith(PathBuf),
    Tag(String),
    Click(usize, Modifiers, bool),
    RightClick(usize),
    /// A click in a column of the column view: go to `dir`, select `name`; open it on double click.
    ColClick { dir: String, name: String, is_dir: bool, double: bool },
    Nav(String),
    Sort(SortKey),
    BgClick,
    Disconnect,
    SelectTab(usize),
    CloseTab(usize),
    CloseOthers(usize),
    PinTab(usize),
    NewTab,
    NeedApps(String),
}

/// A menu entry for an action: title, shortcut, check mark, greyed out when unavailable.
fn act_button(ui: &mut egui::Ui, app: &App, a: Action, cmds: &mut Vec<Cmd>) {
    let label = match a {
        Action::Undo => app.undo_label(),
        Action::Redo => app.redo_label(),
        Action::PinTab if app.checked(a) == Some(true) => "Unpin Tab".into(),
        _ => a.label().to_string(),
    };
    let label = match app.checked(a) {
        Some(true) if a != Action::PinTab => format!("✔ {label}"),
        Some(false) if a != Action::PinTab => format!("    {label}"),
        _ => label,
    };
    let b = egui::Button::new(label).shortcut_text(a.shortcut());
    if ui.add_enabled(app.enabled(a), b).clicked() {
        cmds.push(Cmd::Act(a));
        ui.close();
    }
}

/// The right-click menu of a file or folder.
fn entry_menu(ui: &mut egui::Ui, app: &App, e: &Entry, local_like: bool, cmds: &mut Vec<Cmd>) {
    ui.set_min_width(230.0);
    use Action::*;
    act_button(ui, app, Open, cmds);
    if !e.is_dir {
        let ext = e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
        ui.menu_button("Open With", |ui| match app.apps_cache.get(&ext) {
            Some(apps) if !apps.is_empty() => {
                for a in apps.iter().take(25) {
                    let label = if a.default { format!("{} (default)", a.name) } else { a.name.clone() };
                    if ui.button(label).clicked() {
                        cmds.push(Cmd::OpenWith(a.path.clone()));
                        ui.close();
                    }
                }
            }
            Some(_) => {
                ui.label(egui::RichText::new("No apps found").color(TEXT_DIM));
            }
            None => {
                cmds.push(Cmd::NeedApps(e.name.clone()));
                ui.label(egui::RichText::new("Looking for apps…").color(TEXT_DIM));
            }
        });
    }
    act_button(ui, app, QuickLook, cmds);
    act_button(ui, app, OpenInOtherPane, cmds);
    ui.separator();
    act_button(ui, app, CopyToOther, cmds);
    act_button(ui, app, MoveToOther, cmds);
    ui.separator();
    act_button(ui, app, GetInfo, cmds);
    act_button(ui, app, Rename, cmds);
    act_button(ui, app, Duplicate, cmds);
    act_button(ui, app, MakeAlias, cmds);
    act_button(ui, app, MakeSymlink, cmds);
    if local_like {
        ui.menu_button("Tags", |ui| {
            for t in crate::mac::TAG_COLORS {
                let has = e.tags.iter().any(|x| x == t);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 5.0, crate::mac::tag_color(t));
                    if ui.selectable_label(has, t).clicked() {
                        cmds.push(Cmd::Tag(t.to_string()));
                        ui.close();
                    }
                });
            }
        });
    }
    if e.is_dir {
        act_button(ui, app, CalcSize, cmds);
    }
    ui.separator();
    act_button(ui, app, CopyPath, cmds);
    act_button(ui, app, RevealInFinder, cmds);
    act_button(ui, app, OpenInTerminal, cmds);
    ui.separator();
    if local_like {
        act_button(ui, app, MoveToTrash, cmds);
    }
    act_button(ui, app, DeleteNow, cmds);
}

fn background_menu(ui: &mut egui::Ui, app: &App, cmds: &mut Vec<Cmd>) {
    ui.set_min_width(220.0);
    use Action::*;
    for a in [NewFolder, NewFile] {
        act_button(ui, app, a, cmds);
    }
    ui.separator();
    for a in [AsList, AsIcons, AsColumns] {
        act_button(ui, app, a, cmds);
    }
    ui.separator();
    for a in [SelectAll, QuickSelect, Refresh, CalcSize, GetInfo, OpenInTerminal, SyncTo] {
        act_button(ui, app, a, cmds);
    }
}

// ------------------------------------------------------------------ menu bar, toolbar, sidebar

impl App {
    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let mut cmds = Vec::new();
        let mut open_ws: Option<usize> = None;
        let mut delete_ws: Option<usize> = None;
        let mut connect_fav: Option<Favorite> = None;
        egui::MenuBar::new().ui(ui, |ui| {
            use Action::*;
            let app: &App = self;
            ui.menu_button("File", |ui| {
                for a in [NewTab, CloseTab, PinTab] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [NewFolder, NewFile, Open, QuickLook, GetInfo] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [Duplicate, MakeAlias, MakeSymlink, Rename, MultiRename] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [MoveToTrash, DeleteNow, EmptyTrash] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [Connect, Disconnect, Settings] {
                    act_button(ui, app, a, &mut cmds);
                }
            });
            ui.menu_button("Edit", |ui| {
                for a in [Undo, Redo] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [SelectAll, InvertSelection, QuickSelect, CopyPath] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [CopyToOther, MoveToOther, SyncTo] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                act_button(ui, app, Find, &mut cmds);
            });
            ui.menu_button("View", |ui| {
                for a in [AsList, AsIcons, AsColumns] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [ShowHidden, CalcSize, AutoSizes, SyncBrowsing, Refresh] {
                    act_button(ui, app, a, &mut cmds);
                }
            });
            ui.menu_button("Go", |ui| {
                for a in [Back, Forward, Up, Home] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [GoToFolder, QuickOpen] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [SwitchPane, OpenInOtherPane, SwapPanes, ClonePane, NextTab, PrevTab] {
                    act_button(ui, app, a, &mut cmds);
                }
                ui.separator();
                for a in [OpenInTerminal, RevealInFinder] {
                    act_button(ui, app, a, &mut cmds);
                }
            });
            ui.menu_button("Favorites", |ui| {
                ui.set_min_width(220.0);
                act_button(ui, app, Connect, &mut cmds);
                if !app.favorites.is_empty() {
                    ui.separator();
                }
                let mut groups: Vec<String> = app.favorites.iter().map(|f| f.group.clone()).collect();
                groups.sort();
                groups.dedup();
                for g in groups {
                    let favs: Vec<&Favorite> = app.favorites.iter().filter(|f| f.group == g).collect();
                    let mut show = |ui: &mut egui::Ui| {
                        for f in &favs {
                            let hint = if f.shortcut > 0 { format!("⌃⌘{}", f.shortcut) } else { String::new() };
                            if ui.add(egui::Button::new(f.display_name()).shortcut_text(hint)).clicked() {
                                connect_fav = Some((*f).clone());
                                ui.close();
                            }
                        }
                    };
                    if g.is_empty() {
                        show(ui);
                    } else {
                        ui.menu_button(g.as_str(), show);
                    }
                }
            });
            ui.menu_button("Workspaces", |ui| {
                ui.set_min_width(220.0);
                act_button(ui, app, SaveWorkspace, &mut cmds);
                if !app.workspaces.is_empty() {
                    ui.separator();
                    for (i, w) in app.workspaces.iter().enumerate() {
                        if ui.button(&w.name).clicked() {
                            open_ws = Some(i);
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.menu_button("Delete Workspace", |ui| {
                        for (i, w) in app.workspaces.iter().enumerate() {
                            if ui.button(&w.name).clicked() {
                                delete_ws = Some(i);
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
        if let Some(i) = open_ws {
            if let Some(w) = self.workspaces.get(i).cloned() {
                self.open_workspace(&w);
            }
        }
        if let Some(i) = delete_ws {
            self.workspaces.remove(i);
            crate::settings::save_workspaces(&self.workspaces);
        }
        if let Some(f) = connect_fav {
            let a = self.active;
            self.connect_favorite(a, f);
        }
        self.apply(cmds, self.active);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let a = self.active;
        let cmds = std::cell::RefCell::new(Vec::new());
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);
            let app: &App = self;
            let tool = |ui: &mut egui::Ui, text: &str, act: Action, tip: &str| {
                let hint = if act.shortcut().is_empty() { tip.to_string() } else { format!("{tip}  {}", act.shortcut()) };
                if ui.add_enabled(app.enabled(act), egui::Button::new(text)).on_hover_text(hint).clicked() {
                    cmds.borrow_mut().push(Cmd::Act(act));
                }
            };
            tool(ui, "⏴", Action::Back, "Back");
            tool(ui, "⏵", Action::Forward, "Forward");
            tool(ui, "⏶", Action::Up, "Enclosing folder");
            tool(ui, "⟳", Action::Refresh, "Refresh");
            ui.separator();
            let connect = egui::Button::new(egui::RichText::new("🔗 Connect").color(Color32::WHITE)).fill(ACCENT);
            if ui.add(connect).on_hover_text("Connect to an FTP, SFTP, WebDAV or SMB server  ⌘K").clicked() {
                cmds.borrow_mut().push(Cmd::Act(Action::Connect));
            }
            ui.separator();
            let arrow = if a == 0 { "➡" } else { "⬅" };
            tool(ui, "＋ Folder", Action::NewFolder, "New folder");
            tool(ui, &format!("{arrow} Copy"), Action::CopyToOther, "Copy to the other pane");
            tool(ui, &format!("{arrow} Move"), Action::MoveToOther, "Move to the other pane");
            tool(ui, "✏ Rename", Action::Rename, "Rename (several items: multi-rename)");
            let trash = if app.panes[a].local_like() { Action::MoveToTrash } else { Action::DeleteNow };
            tool(ui, "🗑", trash, if trash == Action::MoveToTrash { "Move to Trash" } else { "Delete" });
            ui.separator();
            // view mode, like a segmented control
            let view = app.panes[a].view;
            for (label, act, v, tip) in [
                ("☰", Action::AsList, ViewMode::List, "as List"),
                ("⊞", Action::AsIcons, ViewMode::Icons, "as Icons"),
                ("▥", Action::AsColumns, ViewMode::Columns, "as Columns"),
            ] {
                if ui.selectable_label(view == v, label).on_hover_text(format!("{tip}  {}", act.shortcut())).clicked() {
                    cmds.borrow_mut().push(Cmd::Act(act));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("🔍 Filter").desired_width(150.0));
                if ui.selectable_label(self.settings.show_hidden, "👁").on_hover_text("Show hidden files  ⇧⌘.").clicked() {
                    cmds.borrow_mut().push(Cmd::Act(Action::ShowHidden));
                }
                if ui
                    .selectable_label(self.sync_browsing, "⇆ Sync")
                    .on_hover_text("Sync Browsing: the other pane follows into matching folders  ⇧⌘B")
                    .clicked()
                {
                    cmds.borrow_mut().push(Cmd::Act(Action::SyncBrowsing));
                }
            });
        });
        self.apply(cmds.into_inner(), a);
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let a = self.active;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            section_title(ui, "FAVORITES");
            if self.favorites.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(16.0);
                    ui.label(egui::RichText::new("No saved servers yet.\nClick Connect to add one.").size(11.5).color(TEXT_DIM));
                });
                ui.add_space(4.0);
            }
            let mut groups: Vec<String> = self.favorites.iter().map(|f| f.group.clone()).filter(|g| !g.is_empty()).collect();
            groups.sort_by_key(|g| g.to_lowercase());
            groups.dedup();
            let mut action: Option<(u8, Favorite, String)> = None;
            let mut toggle_group: Option<String> = None;
            let order: Vec<String> = std::iter::once(String::new()).chain(groups.iter().cloned()).collect();
            for g in &order {
                if !g.is_empty() {
                    let collapsed = self.settings.collapsed_groups.contains(g);
                    let resp = sidebar_row(ui, false, g, "", |p, c| {
                        p.text(c + Vec2::new(-8.0, 0.0), Align2::CENTER_CENTER, if collapsed { "▸" } else { "▾" }, FontId::proportional(12.0), TEXT_DIM);
                        paint_folder(p, c + Vec2::new(6.0, 0.0), Color32::from_rgb(0x9A, 0x9A, 0xA6));
                    });
                    if resp.clicked() {
                        toggle_group = Some(g.clone());
                    }
                    if collapsed {
                        continue;
                    }
                }
                for f in self.favorites.iter().filter(|f| &f.group == g) {
                    let current = self.panes[a].is_remote() && self.panes[a].title == f.display_name();
                    let hint = if f.shortcut > 0 { format!("⌃⌘{}", f.shortcut) } else { String::new() };
                    let indent = if g.is_empty() { 0.0 } else { 12.0 };
                    let resp = sidebar_row(ui, current, &f.display_name(), &hint, |p, c| {
                        paint_badge(p, c + Vec2::new(-3.0 + indent, 0.0), f.protocol.badge(), f.protocol.color())
                    });
                    let resp = resp.on_hover_text(format!("{} · {}@{}:{}", f.protocol.title(), f.username, f.host, f.port));
                    if resp.clicked() {
                        action = Some((0, f.clone(), String::new()));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Connect in Left Pane").clicked() {
                            action = Some((1, f.clone(), String::new()));
                            ui.close();
                        }
                        if ui.button("Connect in Right Pane").clicked() {
                            action = Some((2, f.clone(), String::new()));
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Edit…").clicked() {
                            action = Some((3, f.clone(), String::new()));
                            ui.close();
                        }
                        ui.menu_button("Move to Group", |ui| {
                            if ui.selectable_label(f.group.is_empty(), "No Group").clicked() {
                                action = Some((5, f.clone(), String::new()));
                                ui.close();
                            }
                            for other in &groups {
                                if ui.selectable_label(&f.group == other, other.as_str()).clicked() {
                                    action = Some((5, f.clone(), other.clone()));
                                    ui.close();
                                }
                            }
                            ui.separator();
                            ui.label(egui::RichText::new("New groups are made in Edit…").size(11.0).color(TEXT_DIM));
                        });
                        ui.separator();
                        if ui.button("Remove from Favorites").clicked() {
                            action = Some((4, f.clone(), String::new()));
                            ui.close();
                        }
                    });
                }
            }
            if let Some(g) = toggle_group {
                let c = &mut self.settings.collapsed_groups;
                if let Some(i) = c.iter().position(|x| x == &g) {
                    c.remove(i);
                } else {
                    c.push(g);
                }
                self.settings_changed();
            }
            if let Some((what, f, group)) = action {
                match what {
                    0..=2 => {
                        let pane = match what {
                            1 => 0,
                            2 => 1,
                            _ => a,
                        };
                        self.connect_favorite(pane, f);
                    }
                    3 => self.open_connect(a, Some(&f)),
                    5 => {
                        if let Some(x) = self.favorites.iter_mut().find(|x| x.id == f.id) {
                            x.group = group;
                        }
                        crate::favorites::save(&self.favorites);
                    }
                    _ => {
                        crate::favorites::forget_password(&f);
                        self.favorites.retain(|x| x.id != f.id);
                        crate::favorites::save(&self.favorites);
                    }
                }
            }

            section_title(ui, "PLACES");
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
            let places: Vec<(&str, PathBuf)> = vec![
                ("Home", home.clone()),
                ("Desktop", home.join("Desktop")),
                ("Documents", home.join("Documents")),
                ("Downloads", home.join("Downloads")),
                ("Applications", PathBuf::from("/Applications")),
            ];
            for (name, path) in places {
                let ps = path.to_string_lossy().to_string();
                let current = !self.panes[a].is_remote() && self.panes[a].path == ps;
                if sidebar_row(ui, current, name, "", |p, c| paint_folder(p, c, FOLDER)).clicked() {
                    self.go_local(a, ps);
                }
            }

            section_title(ui, "DEVICES");
            self.refresh_devices();
            for (name, path) in self.devices.clone() {
                let current = !self.panes[a].is_remote() && self.panes[a].path == path;
                if sidebar_row(ui, current, &name, "", paint_disk).clicked() {
                    self.go_local(a, path);
                }
            }
        });
    }

    /// Carries out what happened in a pane (or a menu) this frame.
    fn apply(&mut self, cmds: Vec<Cmd>, idx: usize) {
        for c in cmds {
            match c {
                Cmd::Act(a) => self.run_action(a),
                Cmd::OpenWith(app) => {
                    let a = self.active;
                    let files: Vec<String> = self.panes[a].target_items().into_iter().filter(|i| !i.is_dir).map(|i| i.path).collect();
                    if !files.is_empty() {
                        self.open_files(a, files, Some(app));
                    }
                }
                Cmd::Tag(t) => {
                    let a = self.active;
                    self.toggle_tag(a, &t);
                }
                Cmd::NeedApps(name) => {
                    let _ = self.apps_for(idx, &name);
                }
                Cmd::RightClick(i) => {
                    self.active = idx;
                    let p = &mut self.panes[idx];
                    if let Some(name) = p.entries.get(i).map(|e| e.name.clone()) {
                        if !p.selected.contains(&name) {
                            p.selected = [name].into_iter().collect();
                            p.cursor = Some(i);
                            p.anchor = Some(i);
                        }
                    }
                }
                Cmd::Click(i, mods, double) => {
                    self.active = idx;
                    let shown = self.panes[idx].visible(self.show_hidden(), &self.filter);
                    let p = &mut self.panes[idx];
                    let Some(name) = p.entries.get(i).map(|e| e.name.clone()) else { continue };
                    if double {
                        self.open_entry(idx, &name);
                        continue;
                    }
                    if mods.command {
                        if !p.selected.remove(&name) {
                            p.selected.insert(name);
                        }
                        p.anchor = Some(i);
                    } else if mods.shift {
                        let a = p.anchor.unwrap_or(i);
                        let pa = shown.iter().position(|&x| x == a).unwrap_or(0);
                        let pb = shown.iter().position(|&x| x == i).unwrap_or(0);
                        let (lo, hi) = (pa.min(pb), pa.max(pb));
                        p.selected = shown[lo..=hi].iter().map(|&x| p.entries[x].name.clone()).collect();
                    } else {
                        p.selected = [name].into_iter().collect();
                        p.anchor = Some(i);
                    }
                    p.cursor = Some(i);
                }
                Cmd::ColClick { dir, name, is_dir, double } => {
                    self.active = idx;
                    if double && is_dir {
                        self.navigate(idx, vfs::join(&dir, &name), true, None);
                    } else if self.panes[idx].path == dir {
                        self.panes[idx].select_only(&name);
                        if double {
                            self.open_entry(idx, &name);
                        }
                    } else {
                        self.navigate(idx, dir, true, Some(name));
                    }
                }
                Cmd::Nav(path) => {
                    self.active = idx;
                    self.navigate(idx, path, true, None);
                }
                Cmd::Sort(key) => {
                    let p = &mut self.panes[idx];
                    if p.sort == key {
                        p.asc = !p.asc;
                    } else {
                        p.sort = key;
                        p.asc = true;
                    }
                    p.sort_entries();
                }
                Cmd::BgClick => {
                    self.active = idx;
                    self.panes[idx].selected.clear();
                }
                Cmd::Disconnect => self.disconnect(idx),
                Cmd::SelectTab(i) => self.select_tab(idx, i),
                Cmd::CloseTab(i) => self.close_tab(idx, i),
                Cmd::CloseOthers(i) => self.close_other_tabs(idx, i),
                Cmd::PinTab(i) => self.toggle_pin(idx, i),
                Cmd::NewTab => {
                    self.active = idx;
                    self.new_tab(idx);
                }
            }
        }
    }
}

// ------------------------------------------------------------------ one pane

#[derive(Clone, Copy)]
struct Cols {
    name: Rect,
    size: Rect,
    date: Option<Rect>,
    kind: Option<Rect>,
}

fn columns(r: Rect, show_date: bool, show_kind: bool) -> Cols {
    let mut right = r.right() - 10.0;
    let kind = show_kind.then(|| {
        let c = Rect::from_x_y_ranges(right - COL_KIND..=right, r.y_range());
        right -= COL_KIND + 10.0;
        c
    });
    let date = show_date.then(|| {
        let c = Rect::from_x_y_ranges(right - COL_DATE..=right, r.y_range());
        right -= COL_DATE + 10.0;
        c
    });
    let size = Rect::from_x_y_ranges(right - COL_SIZE..=right, r.y_range());
    right -= COL_SIZE + 10.0;
    let name = Rect::from_x_y_ranges(r.left() + 32.0..=right.max(r.left() + 40.0), r.y_range());
    Cols { name, size, date, kind }
}

impl App {
    fn tab_strip(&mut self, ui: &mut egui::Ui, idx: usize, bar: Rect, cmds: &mut Vec<Cmd>) {
        let is_active = self.active == idx;
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, CornerRadius::ZERO, TAB_BAR);
        let side = &self.panes.sides[idx];
        let n = side.tabs.len();
        let pinned_w = 42.0;
        let plus_w = 26.0;
        let pinned = side.tabs.iter().filter(|t| t.pinned).count();
        let free = n - pinned;
        let avail = bar.width() - 12.0 - plus_w - pinned as f32 * (pinned_w + 2.0);
        let w = if free > 0 { (avail / free as f32 - 2.0).clamp(60.0, 240.0) } else { 0.0 };
        let mut x = bar.left() + 6.0;
        for (i, t) in side.tabs.iter().enumerate() {
            let tw = if t.pinned { pinned_w } else { w };
            let tab = Rect::from_min_size(Pos2::new(x, bar.top() + 5.0), Vec2::new(tw, 27.0));
            x += tw + 2.0;
            if tab.left() > bar.right() - plus_w {
                break;
            }
            let current = i == side.cur;
            let resp = ui.interact(tab, ui.scope_id().with(("tab", idx, t.uid)), Sense::click());
            let fill = if current { LIST_BG } else if resp.hovered() { Color32::from_rgb(0xF2, 0xF2, 0xF5) } else { TAB_IDLE };
            painter.rect_filled(tab, CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 }, fill);
            if current && is_active {
                painter.line_segment([tab.left_top() + Vec2::new(8.0, 1.0), tab.right_top() + Vec2::new(-8.0, 1.0)], Stroke::new(2.0, ACCENT));
            }
            let ic = Pos2::new(tab.left() + if t.pinned { tab.width() / 2.0 } else { 20.0 }, tab.center().y);
            match t.protocol {
                Some(pr) => paint_badge(&painter, ic + Vec2::new(2.0, 0.0), pr.badge(), pr.color()),
                None => paint_folder(&painter, ic, FOLDER),
            }
            if t.pinned {
                painter.circle_filled(Pos2::new(tab.right() - 6.0, tab.top() + 6.0), 2.5, ACCENT);
            } else {
                let mut right = tab.right() - 6.0;
                let show_close = n > 1 && (resp.hovered() || current);
                let close_rect = Rect::from_center_size(Pos2::new(tab.right() - 14.0, tab.center().y), Vec2::splat(16.0));
                if show_close {
                    let cr = ui.interact(close_rect, ui.scope_id().with(("tab-close", idx, t.uid)), Sense::click()).on_hover_text("Close Tab  ⌘W");
                    if cr.hovered() {
                        painter.rect_filled(close_rect, CornerRadius::same(4), Color32::from_rgb(0xE0, 0xE0, 0xE6));
                    }
                    painter.text(close_rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), TEXT_DIM);
                    if cr.clicked() {
                        cmds.push(Cmd::CloseTab(i));
                    }
                    right = close_rect.left() - 2.0;
                }
                if t.is_remote() && current {
                    let b = Rect::from_center_size(Pos2::new(right - 9.0, tab.center().y), Vec2::splat(18.0));
                    let r = ui.interact(b, ui.scope_id().with(("eject", idx, t.uid)), Sense::click()).on_hover_text("Disconnect  ⌘E");
                    if r.hovered() {
                        painter.rect_filled(b, CornerRadius::same(4), Color32::from_rgb(0xE4, 0xE4, 0xE8));
                    }
                    painter.text(b.center(), Align2::CENTER_CENTER, "⏏", FontId::proportional(13.0), TEXT_DIM);
                    if r.clicked() {
                        cmds.push(Cmd::Disconnect);
                    }
                    right = b.left() - 2.0;
                }
                let text_rect = Rect::from_x_y_ranges(tab.left() + 38.0..=right.max(tab.left() + 40.0), tab.y_range());
                painter.with_clip_rect(text_rect).text(
                    Pos2::new(text_rect.left(), tab.center().y),
                    Align2::LEFT_CENTER,
                    t.tab_name(),
                    FontId::proportional(12.5),
                    if current { TEXT } else { TEXT_DIM },
                );
            }
            let resp = resp.on_hover_text(format!("{}{}", if t.pinned { "📌 " } else { "" }, if t.is_remote() { format!("{} · {}", t.title, t.path) } else { display_path(&t.path) }));
            if resp.clicked() {
                cmds.push(Cmd::SelectTab(i));
            }
            if resp.middle_clicked() {
                cmds.push(Cmd::CloseTab(i));
            }
            resp.context_menu(|ui| {
                if ui.button("New Tab").clicked() {
                    cmds.push(Cmd::NewTab);
                    ui.close();
                }
                if ui.button(if t.pinned { "Unpin Tab" } else { "Pin Tab" }).clicked() {
                    cmds.push(Cmd::PinTab(i));
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(n > 1 && !t.pinned, egui::Button::new("Close Tab")).clicked() {
                    cmds.push(Cmd::CloseTab(i));
                    ui.close();
                }
                if ui.add_enabled(n > 1, egui::Button::new("Close Other Tabs")).clicked() {
                    cmds.push(Cmd::CloseOthers(i));
                    ui.close();
                }
            });
        }
        let plus = Rect::from_center_size(Pos2::new((x + plus_w / 2.0).min(bar.right() - plus_w / 2.0), bar.center().y + 2.0), Vec2::splat(22.0));
        let pr = ui.interact(plus, ui.scope_id().with(("tab-plus", idx)), Sense::click()).on_hover_text("New Tab  ⌘T");
        if pr.hovered() {
            painter.rect_filled(plus, CornerRadius::same(5), Color32::from_rgb(0xEE, 0xEE, 0xF2));
        }
        painter.text(plus.center(), Align2::CENTER_CENTER, "+", FontId::proportional(16.0), TEXT_DIM);
        if pr.clicked() {
            cmds.push(Cmd::NewTab);
        }
    }

    fn path_bar(&self, ui: &mut egui::Ui, idx: usize, path_rect: Rect, cmds: &mut Vec<Cmd>) {
        let p = &self.panes[idx];
        let painter = ui.painter_at(path_rect);
        painter.rect_filled(path_rect, CornerRadius::ZERO, LIST_BG);
        painter.line_segment([path_rect.left_bottom(), path_rect.right_bottom()], Stroke::new(1.0, LINE));
        let mut crumbs: Vec<(String, String)> = Vec::new();
        let root_label = if p.is_remote() { p.title.clone() } else { "Macintosh HD".into() };
        crumbs.push((root_label, "/".into()));
        let mut acc = String::new();
        for seg in p.path.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(seg);
            crumbs.push((seg.to_string(), acc.clone()));
        }
        let font = FontId::proportional(12.0);
        let widths: Vec<f32> = crumbs
            .iter()
            .map(|(s, _)| ui.fonts_mut(|f| f.layout_no_wrap(s.clone(), font.clone(), TEXT).size().x) + 20.0)
            .collect();
        // keep the end visible when the path is long
        let mut start = 0;
        let avail = path_rect.width() - 40.0;
        while start + 1 < crumbs.len() && widths[start..].iter().sum::<f32>() > avail {
            start += 1;
        }
        let mut x = path_rect.left() + 10.0;
        if start > 0 {
            painter.text(Pos2::new(x, path_rect.center().y), Align2::LEFT_CENTER, "… ›", font.clone(), TEXT_DIM);
            x += 24.0;
        }
        for (i, (label, path)) in crumbs.iter().enumerate().skip(start) {
            let w = widths[i] - 20.0;
            let r = Rect::from_min_size(Pos2::new(x - 4.0, path_rect.top() + 3.0), Vec2::new(w + 8.0, 20.0));
            let resp = ui.interact(r, ui.scope_id().with(("crumb", idx, i)), Sense::click());
            if resp.hovered() {
                painter.rect_filled(r, CornerRadius::same(4), Color32::from_rgb(0xEC, 0xEC, 0xF0));
            }
            let last = i == crumbs.len() - 1;
            painter.text(Pos2::new(x, path_rect.center().y), Align2::LEFT_CENTER, label, font.clone(), if last { TEXT } else { TEXT_DIM });
            if resp.clicked() {
                cmds.push(Cmd::Nav(path.clone()));
            }
            x += w;
            if !last {
                painter.text(Pos2::new(x + 10.0, path_rect.center().y), Align2::CENTER_CENTER, "›", font.clone(), TEXT_DIM);
            }
            x += 20.0;
        }
    }

    /// Spinner, error or "empty" text in place of the list. True when shown.
    fn pane_placeholder(&self, child: &mut egui::Ui, idx: usize, shown_empty: bool) -> bool {
        let p = &self.panes[idx];
        let busy_empty = p.loading.is_some() && (p.entries.is_empty() || p.error.is_some());
        if busy_empty {
            child.add_space(40.0);
            child.vertical_centered(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new(p.loading.clone().unwrap_or_default()).color(TEXT_DIM));
            });
            true
        } else if let Some(err) = &p.error {
            child.add_space(40.0);
            child.vertical_centered(|ui| {
                ui.label(egui::RichText::new("⚠").size(26.0).color(Color32::from_rgb(0xD9, 0x7A, 0x1A)));
                ui.add(egui::Label::new(egui::RichText::new(err).color(TEXT)).wrap());
            });
            true
        } else if shown_empty && p.loading.is_none() {
            child.add_space(40.0);
            child.vertical_centered(|ui| {
                let msg = if self.filter.trim().is_empty() { "This folder is empty" } else { "Nothing matches the filter" };
                ui.label(egui::RichText::new(msg).color(TEXT_DIM));
            });
            true
        } else {
            false
        }
    }

    fn size_text(&self, idx: usize, e: &Entry) -> String {
        let p = &self.panes[idx];
        if e.is_dir {
            if let Some(n) = p.sizes.get(&e.name) {
                return human_size(*n);
            }
            if p.sizing.contains(&e.name) {
                return "…".into();
            }
            return "--".into();
        }
        e.size.map(human_size).unwrap_or("--".into())
    }

    fn pane(&mut self, ui: &mut egui::Ui, idx: usize) {
        let full = ui.max_rect();
        let mut cmds: Vec<Cmd> = Vec::new();

        let tab_rect = Rect::from_min_size(full.min, Vec2::new(full.width(), 32.0));
        self.tab_strip(ui, idx, tab_rect, &mut cmds);
        let path_rect = Rect::from_min_size(Pos2::new(full.left(), tab_rect.bottom()), Vec2::new(full.width(), 26.0));
        self.path_bar(ui, idx, path_rect, &mut cmds);

        let view = self.panes[idx].view;
        let body_top = path_rect.bottom();
        let body = Rect::from_min_max(Pos2::new(full.left(), body_top), full.max);
        match view {
            ViewMode::List => self.list_view(ui, idx, body, &mut cmds),
            ViewMode::Icons => self.icon_view(ui, idx, body, &mut cmds),
            ViewMode::Columns => self.column_view(ui, idx, body, &mut cmds),
        }
        if ui.rect_contains_pointer(full) && ui.input(|i| i.pointer.any_pressed()) {
            self.active = idx;
        }
        self.apply(cmds, idx);
    }

    fn list_view(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let is_active = self.active == idx;
        let full = body;
        let head = Rect::from_min_size(body.min, Vec2::new(full.width(), 22.0));
        let show_kind = full.width() > 500.0;
        let show_date = full.width() > 360.0;
        {
            let p = &self.panes[idx];
            let painter = ui.painter_at(head);
            painter.rect_filled(head, CornerRadius::ZERO, Color32::from_rgb(0xF8, 0xF8, 0xF9));
            painter.line_segment([head.left_bottom(), head.right_bottom()], Stroke::new(1.0, LINE));
            let c = columns(head, show_date, show_kind);
            let headers = [
                (Some(c.name), "Name", SortKey::Name, false),
                (Some(c.size), "Size", SortKey::Size, true),
                (c.date, "Date Modified", SortKey::Date, false),
                (c.kind, "Kind", SortKey::Kind, false),
            ];
            for (r, label, key, right_align) in headers {
                let Some(r) = r else { continue };
                let resp = ui.interact(r.expand2(Vec2::new(4.0, 0.0)), ui.scope_id().with(("head", idx, label)), Sense::click());
                let on = p.sort == key;
                let txt = if on { format!("{label} {}", if p.asc { "⏶" } else { "⏷" }) } else { label.to_string() };
                let (pos, al) = if right_align {
                    (Pos2::new(r.right(), r.center().y), Align2::RIGHT_CENTER)
                } else {
                    (Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER)
                };
                painter.text(pos, al, txt, FontId::proportional(11.5), if on { TEXT } else { TEXT_DIM });
                if key != SortKey::Name {
                    painter.line_segment(
                        [Pos2::new(r.left() - 5.0, r.top() + 5.0), Pos2::new(r.left() - 5.0, r.bottom() - 5.0)],
                        Stroke::new(1.0, LINE),
                    );
                }
                if resp.clicked() {
                    cmds.push(Cmd::Sort(key));
                }
            }
        }

        let list_rect = Rect::from_min_max(Pos2::new(full.left(), head.bottom()), full.max);
        ui.painter().rect_filled(list_rect, CornerRadius::ZERO, LIST_BG);
        // clicking empty space makes the pane active (rows are drawn on top and win)
        let bg = ui.interact(list_rect, ui.scope_id().with(("pane-bg", idx)), Sense::click());
        let shown = self.panes[idx].visible(self.show_hidden(), &self.filter);
        let mut child = ui.new_child(
            egui::UiBuilder::new().id_salt(("list-ui", idx)).max_rect(list_rect).layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(list_rect);
        let placeholder = self.pane_placeholder(&mut child, idx, shown.is_empty());
        if !placeholder && !shown.is_empty() {
            let off_id = ui.scope_id().with(("list-offset", idx));
            let scroll_to = if self.panes[idx].scroll_to_cursor { self.panes[idx].cursor.and_then(|c| shown.iter().position(|&i| i == c)) } else { None };
            self.panes[idx].scroll_to_cursor = false;
            let mut sa = egui::ScrollArea::vertical().id_salt(("list", idx)).auto_shrink([false, false]);
            if let Some(pos) = scroll_to {
                let off = child.ctx().data(|d| d.get_temp::<f32>(off_id)).unwrap_or(0.0);
                let y = pos as f32 * ROW_H;
                let h = list_rect.height() - ROW_H;
                if y < off {
                    sa = sa.vertical_scroll_offset(y);
                } else if y > off + h {
                    sa = sa.vertical_scroll_offset(y - h);
                }
            }
            let app: &App = self;
            let p = &app.panes[idx];
            let local_like = p.local_like();
            let sel_color = if is_active { SEL_ACTIVE } else { SEL_INACTIVE };
            let out = sa.show_rows(&mut child, ROW_H, shown.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for vis in range {
                    let i = shown[vis];
                    let e = &p.entries[i];
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                    let painter = ui.painter();
                    let selected = p.selected.contains(&e.name);
                    let fill = if selected { sel_color } else if vis % 2 == 1 { ROW_ALT } else { LIST_BG };
                    painter.rect_filled(rect, CornerRadius::ZERO, fill);
                    if is_active && p.cursor == Some(i) && !selected {
                        painter.rect_stroke(rect.shrink(0.5), CornerRadius::ZERO, Stroke::new(1.0, Color32::from_rgb(0xA8, 0xC4, 0xEE)), StrokeKind::Inside);
                    }
                    let strong = selected && is_active;
                    let txt = if strong { Color32::WHITE } else { TEXT };
                    let dim = if strong { Color32::from_rgb(0xE4, 0xEC, 0xFA) } else { TEXT_DIM };
                    let ic = Pos2::new(rect.left() + 17.0, rect.center().y);
                    if e.is_dir {
                        paint_folder(painter, ic, if strong { Color32::from_rgb(0xB8, 0xDA, 0xFA) } else { FOLDER });
                    } else {
                        paint_file(painter, ic);
                    }
                    if e.link {
                        paint_link_badge(painter, ic + Vec2::new(-5.0, 5.0), 1.0);
                    }
                    let c = columns(rect, show_date, show_kind);
                    let f = FontId::proportional(13.0);
                    let name_color = if e.hidden() { txt.gamma_multiply(0.55) } else { txt };
                    let name_w = ui.fonts_mut(|fo| fo.layout_no_wrap(e.name.clone(), f.clone(), name_color).size().x);
                    let name_clip = if e.tags.is_empty() { c.name } else { c.name.with_max_x(c.name.right() - 6.0 * e.tags.len().min(4) as f32 - 6.0) };
                    painter.with_clip_rect(name_clip).text(Pos2::new(c.name.left(), c.name.center().y), Align2::LEFT_CENTER, &e.name, f.clone(), name_color);
                    if !e.tags.is_empty() {
                        let tx = (c.name.left() + name_w + 8.0).min(name_clip.right() + 6.0);
                        paint_tags(painter, tx, c.name.center().y, &e.tags);
                    }
                    painter.with_clip_rect(c.size).text(Pos2::new(c.size.right(), c.size.center().y), Align2::RIGHT_CENTER, app.size_text(idx, e), f.clone(), dim);
                    if let Some(d) = c.date {
                        painter.with_clip_rect(d).text(Pos2::new(d.left(), d.center().y), Align2::LEFT_CENTER, human_date(e.modified), f.clone(), dim);
                    }
                    if let Some(k) = c.kind {
                        painter.with_clip_rect(k).text(Pos2::new(k.left(), k.center().y), Align2::LEFT_CENTER, kind_of(e), f.clone(), dim);
                    }
                    if resp.double_clicked() {
                        cmds.push(Cmd::Click(i, Modifiers::NONE, true));
                    } else if resp.clicked() {
                        cmds.push(Cmd::Click(i, ui.input(|inp| inp.modifiers), false));
                    } else if resp.secondary_clicked() {
                        cmds.push(Cmd::RightClick(i));
                    }
                    resp.context_menu(|ui| entry_menu(ui, app, e, local_like, cmds));
                }
            });
            child.ctx().data_mut(|d| d.insert_temp(off_id, out.state.unclamped_offset().y));
        }
        if bg.clicked() {
            cmds.push(Cmd::BgClick);
        }
        let app: &App = self;
        bg.context_menu(|ui| background_menu(ui, app, cmds));
    }

    fn icon_view(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let is_active = self.active == idx;
        ui.painter().rect_filled(body, CornerRadius::ZERO, LIST_BG);
        let bg = ui.interact(body, ui.scope_id().with(("pane-bg", idx)), Sense::click());
        let shown = self.panes[idx].visible(self.show_hidden(), &self.filter);
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("icons-ui", idx)).max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        child.set_clip_rect(body);
        let cols = (((body.width() - 16.0) / ICON_CELL.x).floor() as usize).max(1);
        self.panes[idx].grid_cols = cols;
        let placeholder = self.pane_placeholder(&mut child, idx, shown.is_empty());
        if !placeholder && !shown.is_empty() {
            let rows = shown.len().div_ceil(cols);
            let row_h = ICON_CELL.y;
            let off_id = ui.scope_id().with(("icon-offset", idx));
            let mut sa = egui::ScrollArea::vertical().id_salt(("icons", idx)).auto_shrink([false, false]);
            if self.panes[idx].scroll_to_cursor {
                if let Some(pos) = self.panes[idx].cursor.and_then(|c| shown.iter().position(|&i| i == c)) {
                    let off = child.ctx().data(|d| d.get_temp::<f32>(off_id)).unwrap_or(0.0);
                    let y = (pos / cols) as f32 * row_h;
                    let h = body.height() - row_h;
                    if y < off {
                        sa = sa.vertical_scroll_offset(y);
                    } else if y > off + h {
                        sa = sa.vertical_scroll_offset(y - h);
                    }
                }
            }
            self.panes[idx].scroll_to_cursor = false;
            let app: &App = self;
            let p = &app.panes[idx];
            let local_like = p.local_like();
            let out = sa.show_rows(&mut child, row_h, rows, |ui, range| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for row in range {
                    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                    for col in 0..cols {
                        let Some(&i) = shown.get(row * cols + col) else { break };
                        let e = &p.entries[i];
                        let cell = Rect::from_min_size(Pos2::new(row_rect.left() + 8.0 + col as f32 * ICON_CELL.x, row_rect.top()), ICON_CELL);
                        let resp = ui.interact(cell.shrink(2.0), ui.scope_id().with(("icon", i)), Sense::click());
                        let painter = ui.painter();
                        let selected = p.selected.contains(&e.name);
                        let icon_c = Pos2::new(cell.center().x, cell.top() + 30.0);
                        if selected {
                            let bg = Rect::from_center_size(icon_c, Vec2::splat(54.0));
                            painter.rect_filled(bg, CornerRadius::same(6), Color32::from_rgb(0xE2, 0xE2, 0xE6));
                        } else if resp.hovered() {
                            let bg = Rect::from_center_size(icon_c, Vec2::splat(54.0));
                            painter.rect_filled(bg, CornerRadius::same(6), Color32::from_rgb(0xF0, 0xF0, 0xF3));
                        }
                        if e.is_dir {
                            paint_folder_sized(painter, icon_c, 2.8, FOLDER);
                        } else {
                            paint_file_big(painter, icon_c, &e.name);
                        }
                        if e.link {
                            paint_link_badge(painter, icon_c + Vec2::new(-14.0, 15.0), 1.6);
                        }
                        // name: two lines at most, with a pill when selected
                        let mut job = egui::text::LayoutJob::simple(
                            e.name.clone(),
                            FontId::proportional(12.0),
                            if selected && is_active { Color32::WHITE } else { TEXT },
                            ICON_CELL.x - 8.0,
                        );
                        job.wrap.max_rows = 2;
                        job.wrap.break_anywhere = true;
                        job.halign = egui::Align::Center;
                        let galley = painter.layout_job(job);
                        let gsize = galley.size();
                        let top = cell.top() + 60.0;
                        let text_rect = Rect::from_min_size(Pos2::new(cell.center().x - gsize.x / 2.0, top), gsize);
                        if selected {
                            painter.rect_filled(text_rect.expand2(Vec2::new(4.0, 1.0)), CornerRadius::same(4), if is_active { SEL_ACTIVE } else { SEL_INACTIVE });
                        }
                        painter.galley(Pos2::new(cell.center().x, top), galley, TEXT);
                        if !e.tags.is_empty() {
                            let n = e.tags.len().min(4) as f32;
                            paint_tags(painter, cell.center().x - (n - 1.0) * 3.0, text_rect.bottom() + 6.0, &e.tags);
                        }
                        if resp.double_clicked() {
                            cmds.push(Cmd::Click(i, Modifiers::NONE, true));
                        } else if resp.clicked() {
                            cmds.push(Cmd::Click(i, ui.input(|inp| inp.modifiers), false));
                        } else if resp.secondary_clicked() {
                            cmds.push(Cmd::RightClick(i));
                        }
                        let resp = resp.on_hover_text(format!("{}\n{}", e.name, if e.is_dir { app.size_text(idx, e) } else { format!("{} · {}", app.size_text(idx, e), human_date(e.modified)) }));
                        resp.context_menu(|ui| entry_menu(ui, app, e, local_like, cmds));
                    }
                }
            });
            child.ctx().data_mut(|d| d.insert_temp(off_id, out.state.unclamped_offset().y));
        }
        if bg.clicked() {
            cmds.push(Cmd::BgClick);
        }
        let app: &App = self;
        bg.context_menu(|ui| background_menu(ui, app, cmds));
    }

    fn column_view(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let is_active = self.active == idx;
        ui.painter().rect_filled(body, CornerRadius::ZERO, LIST_BG);
        let show_hidden = self.show_hidden();
        // the folders from the top down to here, then a preview of the selected folder
        let path = self.panes[idx].path.clone();
        let mut chain = vec!["/".to_string()];
        let mut acc = String::new();
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(seg);
            chain.push(acc.clone());
        }
        let preview: Option<String> = {
            let p = &self.panes[idx];
            let sel: Vec<&Entry> = p.entries.iter().filter(|e| p.selected.contains(&e.name)).collect();
            (sel.len() == 1 && sel[0].is_dir).then(|| vfs::join(&p.path, &sel[0].name))
        };
        let mut all: Vec<(String, bool)> = chain.iter().map(|c| (c.clone(), false)).collect();
        if let Some(pv) = &preview {
            all.push((pv.clone(), true));
        }
        let fit = ((body.width() / COLUMN_W).floor() as usize).max(1);
        let start = all.len().saturating_sub(fit);
        let visible = all[start..].to_vec();
        for (dir, _) in &visible {
            if *dir != path {
                self.want_column(idx, dir);
            }
        }
        if visible.len() == 1 || self.panes[idx].error.is_some() {
            // nothing around: the same placeholders as the list view
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("cols-ph", idx)).max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
            let shown = self.panes[idx].visible(show_hidden, &self.filter);
            if self.pane_placeholder(&mut child, idx, shown.is_empty()) {
                return;
            }
        }
        let current_shown = self.panes[idx].visible(show_hidden, &self.filter);
        let app: &App = self;
        let p = &app.panes[idx];
        let local_like = p.local_like();
        for (k, (dir, is_preview)) in visible.iter().enumerate() {
            let col = Rect::from_min_size(Pos2::new(body.left() + k as f32 * COLUMN_W, body.top()), Vec2::new(COLUMN_W, body.height()));
            let col = if k == visible.len() - 1 { col.with_max_x(body.right()) } else { col };
            ui.painter().line_segment([col.right_top(), col.right_bottom()], Stroke::new(1.0, LINE));
            let is_current = *dir == path && !is_preview;
            let next_on_path = chain.iter().position(|c| c == dir).and_then(|j| chain.get(j + 1)).map(|c| vfs::file_name(c));
            let cached = p.cols.get(dir);
            let rows: Vec<(usize, Entry)> = if is_current {
                current_shown.iter().map(|&i| (i, p.entries[i].clone())).collect()
            } else {
                match cached {
                    Some(list) => {
                        let mut l: Vec<Entry> = list.iter().filter(|e| show_hidden || !e.hidden()).cloned().collect();
                        l.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                        l.into_iter().map(|e| (usize::MAX, e)).collect()
                    }
                    None => Vec::new(),
                }
            };
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("col", idx, dir.as_str())).max_rect(col.shrink2(Vec2::new(0.0, 1.0))).layout(egui::Layout::top_down(egui::Align::Min)));
            child.set_clip_rect(col);
            if !is_current && cached.is_none() {
                child.add_space(12.0);
                child.vertical_centered(|ui| {
                    ui.spinner();
                });
                continue;
            }
            if rows.is_empty() {
                child.add_space(12.0);
                child.vertical_centered(|ui| {
                    ui.label(egui::RichText::new(if is_current && p.loading.is_some() { "Loading…" } else { "Empty" }).color(TEXT_DIM));
                });
            }
            let col_bg = ui.interact(col, ui.scope_id().with(("col-bg", idx, dir.as_str())), Sense::click());
            if col_bg.clicked() {
                if is_current {
                    cmds.push(Cmd::BgClick);
                } else if !is_preview {
                    cmds.push(Cmd::Nav(dir.clone()));
                }
            }
            let mut sa = egui::ScrollArea::vertical().id_salt(("colsa", idx, dir.as_str())).auto_shrink([false, false]);
            if is_current && p.scroll_to_cursor {
                if let Some(pos) = p.cursor.and_then(|c| current_shown.iter().position(|&i| i == c)) {
                    sa = sa.vertical_scroll_offset((pos as f32 * ROW_H - col.height() / 2.0).max(0.0));
                }
            }
            if !is_current {
                if let Some(pos) = next_on_path.as_ref().and_then(|n| rows.iter().position(|(_, e)| &e.name == n)) {
                    // keep the highlighted folder in sight the first time
                    let key = ui.scope_id().with(("col-scrolled", idx, dir.as_str()));
                    if !ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false) {
                        sa = sa.vertical_scroll_offset((pos as f32 * ROW_H - col.height() / 3.0).max(0.0));
                        ui.ctx().data_mut(|d| d.insert_temp(key, true));
                    }
                }
            }
            sa.show_rows(&mut child, ROW_H, rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for r in range {
                    let (i, e) = &rows[r];
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                    let painter = ui.painter();
                    let selected = if is_current { p.selected.contains(&e.name) } else { next_on_path.as_deref() == Some(e.name.as_str()) };
                    let strong = selected && is_current && is_active;
                    if selected {
                        painter.rect_filled(rect.shrink2(Vec2::new(4.0, 0.5)), CornerRadius::same(4), if strong { SEL_ACTIVE } else { SEL_INACTIVE });
                    }
                    let txt = if strong { Color32::WHITE } else { TEXT };
                    let ic = Pos2::new(rect.left() + 18.0, rect.center().y);
                    if e.is_dir {
                        paint_folder(painter, ic, if strong { Color32::from_rgb(0xB8, 0xDA, 0xFA) } else { FOLDER });
                    } else {
                        paint_file(painter, ic);
                    }
                    let name_rect = Rect::from_x_y_ranges(rect.left() + 34.0..=rect.right() - 22.0, rect.y_range());
                    let color = if e.hidden() { txt.gamma_multiply(0.55) } else { txt };
                    painter.with_clip_rect(name_rect).text(Pos2::new(name_rect.left(), rect.center().y), Align2::LEFT_CENTER, &e.name, FontId::proportional(13.0), color);
                    if e.is_dir {
                        painter.text(Pos2::new(rect.right() - 10.0, rect.center().y), Align2::CENTER_CENTER, "›", FontId::proportional(14.0), if strong { Color32::WHITE } else { TEXT_DIM });
                    } else if !e.tags.is_empty() {
                        paint_tags(painter, rect.right() - 14.0 - 6.0 * (e.tags.len().min(4) as f32 - 1.0), rect.center().y, &e.tags);
                    }
                    if is_current {
                        if resp.double_clicked() {
                            cmds.push(Cmd::Click(*i, Modifiers::NONE, true));
                        } else if resp.clicked() {
                            cmds.push(Cmd::Click(*i, ui.input(|inp| inp.modifiers), false));
                        } else if resp.secondary_clicked() {
                            cmds.push(Cmd::RightClick(*i));
                        }
                        resp.context_menu(|ui| entry_menu(ui, app, e, local_like, cmds));
                    } else if resp.clicked() || resp.double_clicked() {
                        cmds.push(Cmd::ColClick { dir: dir.clone(), name: e.name.clone(), is_dir: e.is_dir, double: resp.double_clicked() });
                    }
                }
            });
        }
        let _ = &mut self.panes[idx];
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        let mut stop: Option<u64> = None;
        for j in &self.jobs {
            if j.quiet && j.finished.is_none() && j.started.elapsed() < std::time::Duration::from_millis(700) {
                continue;
            }
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                let frac = if j.total > 0 {
                    j.done as f32 / j.total as f32
                } else if j.finished.is_some() {
                    1.0
                } else {
                    0.0
                };
                let status = match &j.finished {
                    Some(Ok(())) => "Done".to_string(),
                    Some(Err(_)) => "Stopped".to_string(),
                    None if j.total > 0 => format!("{} of {} — {}", human_size(j.done), human_size(j.total), j.current),
                    None => j.current.clone(),
                };
                ui.label(egui::RichText::new(&j.title).size(12.0).color(TEXT));
                ui.add(egui::ProgressBar::new(frac).desired_width(180.0).desired_height(8.0));
                if j.finished.is_none() && ui.small_button("✕").on_hover_text("Stop").clicked() {
                    stop = Some(j.id);
                }
                ui.add(egui::Label::new(egui::RichText::new(status).size(11.5).color(TEXT_DIM)).truncate());
                if j.files > 1 && j.finished.is_none() {
                    ui.label(egui::RichText::new(format!("({} files)", j.files)).size(11.5).color(TEXT_DIM));
                }
            });
        }
        if let Some(id) = stop {
            if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        let p = &self.panes[self.active];
        let shown = p.visible(self.show_hidden(), &self.filter).len();
        let sel = p.selected.len();
        let sel_size: u64 = p.entries.iter().filter(|e| p.selected.contains(&e.name)).filter_map(|e| p.entry_size(e)).sum();
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let side = if self.active == 0 { "Left" } else { "Right" };
            let mut text = format!("{side} pane · {shown} items");
            if sel > 0 {
                text += &format!(" · {sel} selected");
                if sel_size > 0 {
                    text += &format!(" ({})", human_size(sel_size));
                }
            }
            if let Some(f) = &p.server {
                text += &format!(" · {} · {}", f.protocol.title(), if f.username.is_empty() { f.host.clone() } else { format!("{}@{}", f.username, f.host) });
                if !f.encoding.is_empty() {
                    text += &format!(" · {}", crate::favorites::encoding_title(&f.encoding));
                }
            }
            if self.sync_browsing {
                text += " · ⇆ Sync Browsing on";
            }
            ui.label(egui::RichText::new(text).size(11.5).color(TEXT_DIM));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Tab switch pane · ⌘T tab · Space Quick Look · ⌘P Quick Open · F5 copy · F6 move").size(11.0).color(TEXT_DIM));
            });
        });
    }

    fn screenshot_tick(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        self.frames += 1;
        ctx.request_repaint();
        if self.shot_done.load(Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // FLYEXPLORER_SHOT="side1,go:/tmp/x#a.txt,AsIcons,NewTab" sets the scene first, one step
        // every 20 frames so folders have time to load
        let steps: Vec<String> = std::env::var("FLYEXPLORER_SHOT").unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let shot_at = 120.max(40 + 20 * steps.len() as u64 + 40);
        if self.frames >= 40 && (self.frames - 40) % 20 == 0 && ((self.frames - 40) / 20) < steps.len() as u64 {
            let step = steps[((self.frames - 40) / 20) as usize].as_str();
            {
                if let Some(side) = step.strip_prefix("side") {
                    self.active = side.parse().unwrap_or(0).min(1);
                } else if let Some(dir) = step.strip_prefix("go:") {
                    // go:/some/dir#name selects `name` once the folder is listed
                    let (dir, sel) = match dir.split_once('#') {
                        Some((d, n)) => (d, Some(n.to_string())),
                        None => (dir, None),
                    };
                    self.navigate(self.active, dir.to_string(), true, sel);
                } else if let Some(name) = step.strip_prefix("sel:") {
                    let a = self.active;
                    self.panes[a].select_only(name);
                } else if let Some(act) = Action::ALL.iter().find(|x| format!("{x:?}") == step) {
                    self.run_action(*act);
                } else {
                    eprintln!("screenshot: unknown step {step}");
                }
            }
        }
        if self.frames >= shot_at && !self.shot_sent {
            self.shot_sent = true;
            let done = self.shot_done.clone();
            let c2 = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let [w, h] = img.resolution();
                let mut bytes = Vec::with_capacity(w * h * 4);
                for px in img.pixels() {
                    let [r, g, b, _] = px.to_array();
                    bytes.extend_from_slice(&[r, g, b, 255]);
                }
                if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    if let Err(e) = buf.save(&path) {
                        eprintln!("screenshot: {e}");
                    }
                }
                done.store(true, Ordering::SeqCst);
                c2.request_repaint();
            })));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.keys(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            self.upload_dropped(dropped);
        }
        if !self.jobs.is_empty() || self.panes.all().any(|p| p.loading.is_some() || !p.sizing.is_empty() || !p.cols_pending.is_empty()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if matches!(self.dialog, Some(Dialog::Find { running: true, .. }) | Some(Dialog::Sync { comparing: true, .. }) | Some(Dialog::Info { result: None, .. })) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        egui::Panel::top("menubar")
            .frame(egui::Frame::new().fill(BAR_BG).inner_margin(egui::Margin::symmetric(6, 2)))
            .show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar")
            .exact_size(40.0)
            .frame(egui::Frame::new().fill(BAR_BG).stroke(Stroke::new(1.0, LINE)))
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(BAR_BG).stroke(Stroke::new(1.0, LINE)).inner_margin(egui::Margin::symmetric(0, 5)))
            .show(ui, |ui| self.bottom_bar(ui));
        egui::Panel::left("sidebar")
            .exact_size(SIDEBAR_W)
            .resizable(false)
            .frame(egui::Frame::new().fill(SIDEBAR_BG).stroke(Stroke::new(1.0, LINE)))
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
            let r = ui.max_rect();
            let half = ((r.width() - 1.0) / 2.0).floor();
            let left = Rect::from_min_size(r.min, Vec2::new(half, r.height()));
            let right = Rect::from_min_max(Pos2::new(left.right() + 1.0, r.top()), r.max);
            ui.painter().line_segment(
                [Pos2::new(left.right() + 0.5, r.top()), Pos2::new(left.right() + 0.5, r.bottom())],
                Stroke::new(1.0, LINE),
            );
            for (i, rect) in [(0usize, left), (1usize, right)] {
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", i)).max_rect(rect));
                child.set_clip_rect(rect);
                self.pane(&mut child, i);
            }
        });
        crate::dialogs::show(self, &ctx);
        self.screenshot_tick(&ctx);
    }
}
