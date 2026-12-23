//! Drawing, in the style of macOS Finder: the toolbar (in the title bar), the sidebar, the two
//! panes (tabs, list / icon / column views, path bar) and the status bar. The menu bar is
//! the native one (menu.rs).

use crate::actions::Action;
use crate::app::{group_label, App, Dialog, DropTarget, InlineEdit, InlineKind, Marquee, SideDrag, SortKey, WindowRequest};
use crate::settings::{GroupBy, ListColumn, Settings, Split, ViewMode};
use crate::sidebar::{GroupKind, Item as SItem};
use crate::vfs::{self, Entry};
use egui::{Align2, Color32, CornerRadius, FontId, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

pub const ROW_H: f32 = 24.0;
const ICON_CELL: Vec2 = Vec2::new(100.0, 96.0);
const COLUMN_W: f32 = 230.0;
const TOOLBAR_H: f32 = 52.0;
const TAB_H: f32 = 28.0;
const HEAD_H: f32 = 26.0;
const PATHBAR_H: f32 = 26.0;
/// The strip under a list that goes on further down.
const MORE_H: f32 = 20.0;
/// Room for the window's traffic lights when the sidebar is hidden.
const TRAFFIC_W: f32 = 78.0;

fn blend_color(base: Color32, tint: Color32, t: f32) -> Color32 {
    let k = t.clamp(0.0, 1.0);
    let r = (base.r() as f32 * (1.0 - k) + tint.r() as f32 * k).round() as u8;
    let g = (base.g() as f32 * (1.0 - k) + tint.g() as f32 * k).round() as u8;
    let b = (base.b() as f32 * (1.0 - k) + tint.b() as f32 * k).round() as u8;
    Color32::from_rgba_unmultiplied(r, g, b, base.a())
}

fn format_mode(mode: Option<u32>, is_dir: bool) -> String {
    let Some(m) = mode else { return "--".into() };
    let mut s = String::with_capacity(10);
    s.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let bits = (m >> shift) & 0o7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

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
    let ext = e.leaf().rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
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
    if v < 10.0 { format!("{v:.1} {}", units[u]) } else if v < 100.0 { format!("{v:.1} {}", units[u]) } else { format!("{v:.0} {}", units[u]) }
}

/// Finder's way: "Today at 4:04 PM", "Mar 7, 2023 at 2:59 PM".
pub fn human_date(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "--".into() };
    let d: chrono::DateTime<chrono::Local> = t.into();
    let today = chrono::Local::now().date_naive();
    if d.date_naive() == today {
        format!("Today at {}", d.format("%-I:%M %p"))
    } else if Some(d.date_naive()) == today.pred_opt() {
        format!("Yesterday at {}", d.format("%-I:%M %p"))
    } else {
        d.format("%b %-d, %Y at %-I:%M %p").to_string()
    }
}

fn load_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |key: &str, path: &str, index: u32, first: bool| {
        if let Ok(bytes) = std::fs::read(path) {
            let blob: egui::epaint::text::Blob = std::sync::Arc::new(bytes);
            fonts.font_data.insert(key.into(), std::sync::Arc::new(egui::FontData::from_blob(blob, index)));
            let fam = fonts.families.entry(egui::FontFamily::Proportional).or_default();
            if first { fam.insert(0, key.into()) } else { fam.push(key.into()) }
        }
    };
    // San Francisco, like the rest of macOS; a Chinese/Japanese font for names in those scripts
    add("sf", "/System/Library/Fonts/SFNS.ttf", 0, true);
    add("cjk", "/System/Library/Fonts/Hiragino Sans GB.ttc", 0, false);
    ctx.set_fonts(fonts);
}

pub fn style(ctx: &egui::Context) {
    load_fonts(ctx);
    apply_visuals(ctx, crate::theme::active());
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(6.0, 4.0);
        s.spacing.button_padding = Vec2::new(9.0, 3.0);
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(13.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(13.0));
    });
}

pub fn apply_visuals(ctx: &egui::Context, id: crate::theme::ThemeId) {
    let pal = id.palette();
    let mut v = if pal.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = pal.bg;
    v.window_fill = pal.window_fill;
    v.extreme_bg_color = pal.input_bg;
    v.faint_bg_color = pal.row_alt;
    v.selection.bg_fill = pal.sel_active;
    v.selection.stroke = Stroke::new(1.0, pal.accent);
    v.override_text_color = Some(pal.text);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.corner_radius = CornerRadius::same(6);
    }
    v.widgets.noninteractive.bg_fill = pal.window_fill;
    v.widgets.noninteractive.weak_bg_fill = pal.surface;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.line);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
    v.widgets.inactive.bg_fill = pal.surface;
    v.widgets.inactive.weak_bg_fill = pal.surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.input_stroke);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text);
    v.widgets.hovered.bg_fill = pal.surface_hover;
    v.widgets.hovered.weak_bg_fill = pal.surface_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.accent);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, pal.text);
    v.widgets.active.bg_fill = pal.surface_active;
    v.widgets.active.weak_bg_fill = pal.surface_active;
    v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, pal.text);
    v.window_stroke = Stroke::new(1.0, pal.line);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    ctx.set_visuals(v);
}

// ------------------------------------------------------------------ icons, drawn

#[derive(Clone, Copy, PartialEq)]
pub enum Ic {
    Back,
    Forward,
    List,
    Grid,
    Columns,
    Sort,
    SplitV,
    SplitH,
    Single,
    Sidebar,
    FolderPlus,
    Info,
    Trash,
    Terminal,
    Globe,
    Eye,
    Mirror,
    Home,
    Desktop,
    Doc,
    Download,
    Apps,
    Folder,
    Disk,
    NetDisk,
    Computer,
    Eject,
    Sync,
    Refresh,
    Find,
    QuickLook,
    CopyOther,
    MoveOther,
    Swap,
    Up,
    NewTab,
    Workspace,
    Pin,
}

fn poly(p: &egui::Painter, c: Pos2, pts: &[(f32, f32)], closed: bool, s: Stroke) {
    let v: Vec<Pos2> = pts.iter().map(|(x, y)| c + Vec2::new(*x, *y)).collect();
    if closed {
        p.add(egui::Shape::closed_line(v, s));
    } else {
        p.add(egui::Shape::line(v, s));
    }
}

fn ellipse(c: Pos2, rx: f32, ry: f32) -> Vec<Pos2> {
    (0..32).map(|i| {
        let a = i as f32 / 32.0 * std::f32::consts::TAU;
        c + Vec2::new(rx * a.cos(), ry * a.sin())
    }).collect()
}

pub fn paint_ic(p: &egui::Painter, c: Pos2, ic: Ic, col: Color32) {
    icon(p, c, ic, col);
}

fn icon(p: &egui::Painter, c: Pos2, ic: Ic, col: Color32) {
    let s = Stroke::new(1.5, col);
    let thin = Stroke::new(1.2, col);
    let r = |w: f32, h: f32| Rect::from_center_size(c, Vec2::new(w, h));
    match ic {
        Ic::Back => poly(p, c, &[(3.0, -6.5), (-3.0, 0.0), (3.0, 6.5)], false, Stroke::new(2.0, col)),
        Ic::Forward => poly(p, c, &[(-3.0, -6.5), (3.0, 0.0), (-3.0, 6.5)], false, Stroke::new(2.0, col)),
        Ic::List => {
            for y in [-4.5f32, 0.0, 4.5] {
                p.circle_filled(c + Vec2::new(-6.5, y), 1.2, col);
                p.line_segment([c + Vec2::new(-3.5, y), c + Vec2::new(7.5, y)], s);
            }
        }
        Ic::Grid => {
            for (x, y) in [(-3.5f32, -3.5f32), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                p.rect_stroke(Rect::from_center_size(c + Vec2::new(x, y), Vec2::splat(5.0)), CornerRadius::same(1), thin, StrokeKind::Middle);
            }
        }
        Ic::Columns => {
            p.rect_stroke(r(16.0, 12.0), CornerRadius::same(2), thin, StrokeKind::Middle);
            for x in [-2.7f32, 2.7] {
                p.line_segment([c + Vec2::new(x, -6.0), c + Vec2::new(x, 6.0)], thin);
            }
        }
        Ic::Sort => {
            p.line_segment([c + Vec2::new(-4.0, 5.5), c + Vec2::new(-4.0, -5.5)], thin);
            poly(p, c, &[(-6.8, -2.5), (-4.0, -5.5), (-1.2, -2.5)], false, thin);
            p.line_segment([c + Vec2::new(4.0, -5.5), c + Vec2::new(4.0, 5.5)], thin);
            poly(p, c, &[(1.2, 2.5), (4.0, 5.5), (6.8, 2.5)], false, thin);
        }
        Ic::SplitV | Ic::SplitH | Ic::Single | Ic::Sidebar => {
            p.rect_stroke(r(17.0, 13.0), CornerRadius::same(2), thin, StrokeKind::Middle);
            match ic {
                Ic::SplitV => {
                    p.line_segment([c + Vec2::new(0.0, -6.5), c + Vec2::new(0.0, 6.5)], thin);
                }
                Ic::SplitH => {
                    p.line_segment([c + Vec2::new(-8.5, 0.0), c + Vec2::new(8.5, 0.0)], thin);
                }
                Ic::Sidebar => {
                    p.rect_filled(Rect::from_min_max(c + Vec2::new(-8.5, -6.5), c + Vec2::new(-3.0, 6.5)), CornerRadius::same(1), col.gamma_multiply(0.35));
                    p.line_segment([c + Vec2::new(-3.0, -6.5), c + Vec2::new(-3.0, 6.5)], thin);
                }
                _ => {}
            }
        }
        Ic::FolderPlus | Ic::Folder => {
            poly(p, c, &[(-7.5, -5.0), (-2.5, -5.0), (-0.5, -3.0), (7.5, -3.0), (7.5, 5.5), (-7.5, 5.5)], true, thin);
            p.line_segment([c + Vec2::new(-7.5, -1.0), c + Vec2::new(7.5, -1.0)], Stroke::new(1.0, col.gamma_multiply(0.6)));
            if ic == Ic::FolderPlus {
                p.line_segment([c + Vec2::new(0.0, 0.5), c + Vec2::new(0.0, 4.5)], thin);
                p.line_segment([c + Vec2::new(-2.0, 2.5), c + Vec2::new(2.0, 2.5)], thin);
            }
        }
        Ic::Info => {
            p.circle_stroke(c, 7.5, thin);
            p.circle_filled(c + Vec2::new(0.0, -3.2), 1.0, col);
            p.line_segment([c + Vec2::new(0.0, -0.8), c + Vec2::new(0.0, 4.2)], Stroke::new(1.6, col));
        }
        Ic::Trash => {
            p.line_segment([c + Vec2::new(-7.0, -4.5), c + Vec2::new(7.0, -4.5)], thin);
            poly(p, c, &[(-2.5, -4.5), (-2.0, -7.0), (2.0, -7.0), (2.5, -4.5)], false, thin);
            poly(p, c, &[(-5.5, -4.5), (-4.5, 7.0), (4.5, 7.0), (5.5, -4.5)], false, thin);
            for x in [-2.0f32, 0.0, 2.0] {
                p.line_segment([c + Vec2::new(x, -1.5), c + Vec2::new(x, 4.5)], Stroke::new(1.0, col));
            }
        }
        Ic::Terminal => {
            p.rect_stroke(r(17.0, 13.0), CornerRadius::same(2.5 as u8), thin, StrokeKind::Middle);
            poly(p, c, &[(-5.0, -3.0), (-2.0, 0.0), (-5.0, 3.0)], false, thin);
            p.line_segment([c + Vec2::new(0.0, 3.0), c + Vec2::new(4.5, 3.0)], thin);
        }
        Ic::Globe => {
            p.circle_stroke(c, 7.5, thin);
            p.add(egui::Shape::closed_line(ellipse(c, 3.2, 7.5), Stroke::new(1.0, col)));
            p.line_segment([c + Vec2::new(-7.5, 0.0), c + Vec2::new(7.5, 0.0)], Stroke::new(1.0, col));
        }
        Ic::Eye => {
            let mut pts = Vec::new();
            for i in 0..=16 {
                let t = i as f32 / 16.0 * std::f32::consts::PI;
                pts.push(c + Vec2::new(-8.0 * t.cos(), -5.0 * t.sin()));
            }
            for i in 0..=16 {
                let t = i as f32 / 16.0 * std::f32::consts::PI;
                pts.push(c + Vec2::new(8.0 * t.cos(), 5.0 * t.sin()));
            }
            p.add(egui::Shape::closed_line(pts, thin));
            p.circle_stroke(c, 2.6, thin);
        }
        Ic::Mirror => {
            // a shape and its reflection across a dashed line
            poly(p, c, &[(-2.5, -6.0), (-2.5, 6.0), (-8.5, 6.0)], true, thin);
            p.add(egui::Shape::convex_polygon(
                vec![c + Vec2::new(2.5, -6.0), c + Vec2::new(8.5, 6.0), c + Vec2::new(2.5, 6.0)],
                col,
                Stroke::NONE,
            ));
            for i in 0..4 {
                let y = -7.5 + i as f32 * 4.0;
                p.line_segment([c + Vec2::new(0.0, y), c + Vec2::new(0.0, y + 2.2)], Stroke::new(1.2, col));
            }
        }
        Ic::Sync => {
            p.line_segment([c + Vec2::new(-7.0, -3.0), c + Vec2::new(7.0, -3.0)], thin);
            poly(p, c, &[(4.0, -6.0), (7.0, -3.0), (4.0, 0.0)], false, thin);
            p.line_segment([c + Vec2::new(-7.0, 3.5), c + Vec2::new(7.0, 3.5)], thin);
            poly(p, c, &[(-4.0, 0.5), (-7.0, 3.5), (-4.0, 6.5)], false, thin);
        }
        Ic::Refresh => {
            let mut pts = Vec::new();
            for i in 0..=20 {
                let t = -0.35 + i as f32 / 20.0 * 5.2;
                pts.push(c + Vec2::new(6.5 * t.cos(), 6.5 * t.sin()));
            }
            let end = *pts.last().unwrap();
            p.add(egui::Shape::line(pts, thin));
            let t = -0.35 + 5.2f32;
            let tangent = Vec2::new(-t.sin(), t.cos());
            let normal = Vec2::new(t.cos(), t.sin());
            p.line_segment([end, end - tangent * 3.5 + normal * 2.5], thin);
            p.line_segment([end, end - tangent * 3.5 - normal * 2.5], thin);
        }
        Ic::Find => {
            p.circle_stroke(c + Vec2::new(-1.5, -1.5), 5.0, thin);
            p.line_segment([c + Vec2::new(2.2, 2.2), c + Vec2::new(7.0, 7.0)], Stroke::new(1.8, col));
        }
        Ic::QuickLook => {
            poly(p, c, &[(-5.5, -7.5), (2.0, -7.5), (5.5, -4.0), (5.5, 7.5), (-5.5, 7.5)], true, thin);
            p.circle_stroke(c + Vec2::new(-0.5, 0.5), 2.8, Stroke::new(1.1, col));
            p.line_segment([c + Vec2::new(1.5, 2.5), c + Vec2::new(3.5, 4.5)], Stroke::new(1.3, col));
        }
        Ic::CopyOther => {
            p.rect_stroke(Rect::from_center_size(c + Vec2::new(-2.0, -2.0), Vec2::new(10.0, 10.0)), CornerRadius::same(2), thin, StrokeKind::Middle);
            p.rect_filled(Rect::from_center_size(c + Vec2::new(2.5, 2.5), Vec2::new(10.0, 10.0)), CornerRadius::same(2), crate::theme::palette().toolbar_bg);
            p.rect_stroke(Rect::from_center_size(c + Vec2::new(2.5, 2.5), Vec2::new(10.0, 10.0)), CornerRadius::same(2), thin, StrokeKind::Middle);
        }
        Ic::MoveOther => {
            p.line_segment([c + Vec2::new(-7.0, 0.0), c + Vec2::new(4.0, 0.0)], thin);
            poly(p, c, &[(0.5, -3.5), (4.0, 0.0), (0.5, 3.5)], false, thin);
            p.line_segment([c + Vec2::new(7.0, -6.0), c + Vec2::new(7.0, 6.0)], thin);
        }
        Ic::Swap => {
            p.line_segment([c + Vec2::new(-3.0, 6.5), c + Vec2::new(-3.0, -6.0)], thin);
            poly(p, c, &[(-6.0, -3.0), (-3.0, -6.5), (0.0, -3.0)], false, thin);
            p.line_segment([c + Vec2::new(3.0, -6.5), c + Vec2::new(3.0, 6.0)], thin);
            poly(p, c, &[(0.0, 3.0), (3.0, 6.5), (6.0, 3.0)], false, thin);
        }
        Ic::Up => poly(p, c, &[(-6.5, 3.0), (0.0, -3.0), (6.5, 3.0)], false, Stroke::new(2.0, col)),
        Ic::NewTab => {
            p.rect_stroke(r(16.0, 13.0), CornerRadius::same(2), thin, StrokeKind::Middle);
            p.line_segment([c + Vec2::new(0.0, -3.5), c + Vec2::new(0.0, 3.5)], thin);
            p.line_segment([c + Vec2::new(-3.5, 0.0), c + Vec2::new(3.5, 0.0)], thin);
        }
        Ic::Workspace => {
            // a window with a title strip and two panes
            p.rect_stroke(r(16.0, 15.0), CornerRadius::same(3), thin, StrokeKind::Middle);
            p.line_segment([c + Vec2::new(-8.0, -3.0), c + Vec2::new(8.0, -3.0)], thin);
            p.line_segment([c + Vec2::new(0.0, -3.0), c + Vec2::new(0.0, 7.5)], thin);
        }
        Ic::Home => {
            poly(p, c, &[(-8.0, -0.5), (0.0, -7.5), (8.0, -0.5)], false, thin);
            poly(p, c, &[(-5.5, -2.5), (-5.5, 6.5), (5.5, 6.5), (5.5, -2.5)], false, thin);
            p.rect_stroke(Rect::from_min_max(c + Vec2::new(-1.8, 1.5), c + Vec2::new(1.8, 6.5)), CornerRadius::ZERO, Stroke::new(1.0, col), StrokeKind::Middle);
        }
        Ic::Desktop => {
            p.rect_stroke(Rect::from_center_size(c + Vec2::new(0.0, -1.5), Vec2::new(16.0, 10.5)), CornerRadius::same(2), thin, StrokeKind::Middle);
            p.line_segment([c + Vec2::new(-3.5, 6.8), c + Vec2::new(3.5, 6.8)], thin);
            p.line_segment([c + Vec2::new(0.0, 3.8), c + Vec2::new(0.0, 6.8)], thin);
        }
        Ic::Doc => {
            poly(p, c, &[(-5.5, -7.5), (2.0, -7.5), (5.5, -4.0), (5.5, 7.5), (-5.5, 7.5)], true, thin);
            poly(p, c, &[(2.0, -7.5), (2.0, -4.0), (5.5, -4.0)], false, Stroke::new(1.0, col));
            for y in [-0.5f32, 2.5] {
                p.line_segment([c + Vec2::new(-3.0, y), c + Vec2::new(3.0, y)], Stroke::new(1.0, col));
            }
        }
        Ic::Download => {
            p.circle_stroke(c, 7.5, thin);
            p.line_segment([c + Vec2::new(0.0, -4.0), c + Vec2::new(0.0, 3.5)], thin);
            poly(p, c, &[(-3.2, 0.8), (0.0, 4.0), (3.2, 0.8)], false, thin);
        }
        Ic::Apps => {
            p.rect_stroke(r(15.0, 15.0), CornerRadius::same(4), thin, StrokeKind::Middle);
            poly(p, c, &[(-3.5, 4.0), (0.0, -4.0), (3.5, 4.0)], false, Stroke::new(1.3, col));
            p.line_segment([c + Vec2::new(-4.8, 1.5), c + Vec2::new(4.8, 1.5)], Stroke::new(1.1, col));
        }
        Ic::Disk => {
            p.rect_stroke(r(16.0, 10.0), CornerRadius::same(2), thin, StrokeKind::Middle);
            p.circle_filled(c + Vec2::new(5.0, 2.0), 1.1, col);
            p.line_segment([c + Vec2::new(-8.0, -1.0), c + Vec2::new(8.0, -1.0)], Stroke::new(1.0, col.gamma_multiply(0.5)));
        }
        Ic::NetDisk => {
            // a disk on a network cable
            p.rect_stroke(Rect::from_center_size(c + Vec2::new(0.0, -2.5), Vec2::new(16.0, 8.5)), CornerRadius::same(2), thin, StrokeKind::Middle);
            p.circle_filled(c + Vec2::new(5.0, -0.8), 1.1, col);
            p.line_segment([c + Vec2::new(0.0, 1.75), c + Vec2::new(0.0, 6.0)], thin);
            p.line_segment([c + Vec2::new(-7.0, 6.0), c + Vec2::new(7.0, 6.0)], thin);
            p.circle_filled(c + Vec2::new(0.0, 6.0), 1.8, col);
        }
        Ic::Computer => {
            p.rect_stroke(Rect::from_center_size(c + Vec2::new(0.0, -1.5), Vec2::new(15.0, 10.0)), CornerRadius::same(2), thin, StrokeKind::Middle);
            p.line_segment([c + Vec2::new(0.0, 3.5), c + Vec2::new(0.0, 6.5)], thin);
            p.line_segment([c + Vec2::new(-3.5, 6.5), c + Vec2::new(3.5, 6.5)], thin);
        }
        Ic::Eject => {
            p.add(egui::Shape::convex_polygon(vec![c + Vec2::new(0.0, -4.5), c + Vec2::new(4.5, 1.0), c + Vec2::new(-4.5, 1.0)], col, Stroke::NONE));
            p.line_segment([c + Vec2::new(-4.5, 3.6), c + Vec2::new(4.5, 3.6)], Stroke::new(1.6, col));
        }
        Ic::Pin => {
            p.line_segment([c + Vec2::new(-3.2, -4.8), c + Vec2::new(3.2, -4.8)], thin);
            poly(p, c, &[(-2.2, -4.8), (-2.8, 0.2), (2.8, 0.2), (2.2, -4.8)], false, thin);
            p.line_segment([c + Vec2::new(-4.5, 0.2), c + Vec2::new(4.5, 0.2)], thin);
            p.line_segment([c + Vec2::new(0.0, 0.2), c + Vec2::new(0.0, 5.5)], thin);
        }
    }
}

fn paint_folder(p: &egui::Painter, c: Pos2, light: bool) {
    paint_folder_sized(p, c, 1.0, light);
}

/// Finder's blue folder.
fn paint_folder_sized(p: &egui::Painter, c: Pos2, k: f32, light: bool) {
    let pal = crate::theme::palette();
    let (back, front) = if light {
        (blend_color(pal.folder_back, Color32::WHITE, 0.55), blend_color(pal.folder_front, Color32::WHITE, 0.65))
    } else {
        (pal.folder_back, pal.folder_front)
    };
    let body = Rect::from_center_size(c + Vec2::new(0.0, 0.5 * k), Vec2::new(17.0, 12.5) * k);
    let tab = Rect::from_min_size(body.min - Vec2::new(0.0, 2.0 * k), Vec2::new(7.5, 4.0) * k);
    let r = (k * 1.5).round().clamp(1.0, 6.0) as u8;
    p.rect_filled(tab, CornerRadius::same(r), back);
    p.rect_filled(body, CornerRadius::same(r + 1), back);
    let front_r = Rect::from_min_max(Pos2::new(body.left(), body.top() + 2.2 * k), body.max);
    p.rect_filled(front_r, CornerRadius::same(r + 1), front);
}

fn paint_file(p: &egui::Painter, c: Pos2) {
    let pal = crate::theme::palette();
    let r = Rect::from_center_size(c, Vec2::new(13.0, 16.0));
    let fold = 4.0;
    let pts = vec![r.left_top(), Pos2::new(r.right() - fold, r.top()), Pos2::new(r.right(), r.top() + fold), r.right_bottom(), r.left_bottom()];
    p.add(egui::Shape::convex_polygon(pts, pal.surface, Stroke::new(1.0, pal.input_stroke)));
    p.line_segment([Pos2::new(r.right() - fold, r.top()), Pos2::new(r.right() - fold, r.top() + fold)], Stroke::new(1.0, pal.input_stroke));
    p.line_segment([Pos2::new(r.right() - fold, r.top() + fold), Pos2::new(r.right(), r.top() + fold)], Stroke::new(1.0, pal.input_stroke));
}

/// A big document icon with the file's extension on it (icon view).
fn paint_file_big(p: &egui::Painter, c: Pos2, name: &str) {
    let pal = crate::theme::palette();
    let r = Rect::from_center_size(c, Vec2::new(36.0, 46.0));
    let fold = 10.0;
    let pts = vec![r.left_top(), Pos2::new(r.right() - fold, r.top()), Pos2::new(r.right(), r.top() + fold), r.right_bottom(), r.left_bottom()];
    p.add(egui::Shape::convex_polygon(pts, pal.surface, Stroke::new(1.0, pal.input_stroke)));
    p.add(egui::Shape::convex_polygon(
        vec![Pos2::new(r.right() - fold, r.top()), Pos2::new(r.right(), r.top() + fold), Pos2::new(r.right() - fold, r.top() + fold)],
        pal.tab_hover,
        Stroke::new(1.0, pal.input_stroke),
    ));
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).filter(|e| e.len() <= 5).unwrap_or_default();
    if !ext.is_empty() {
        p.text(Pos2::new(r.center().x, r.bottom() - 10.0), Align2::CENTER_CENTER, ext, FontId::proportional(9.0), pal.text_dim);
    }
}

fn paint_link_badge(p: &egui::Painter, at: Pos2, k: f32) {
    let pal = crate::theme::palette();
    let r = Rect::from_center_size(at, Vec2::splat(7.0 * k));
    p.rect_filled(r, CornerRadius::same(2), pal.surface);
    p.text(r.center(), Align2::CENTER_CENTER, "↗", FontId::proportional(7.0 * k), pal.text);
}

/// Finder's cloud with a down arrow, for an item only in the cloud (13 × 8 points at k = 1).
fn paint_cloud(p: &egui::Painter, c: Pos2, k: f32, col: Color32) {
    const OUTLINE: [(f32, f32); 29] = [
        (6.5, 1.4), (6.4, 2.4), (5.8, 3.3), (4.9, 4.0), (3.6, 4.1), (-3.9, 4.1), (-5.2, 4.0), (-6.1, 3.3), (-6.5, 2.4), (-6.5, 1.4),
        (-5.9, 0.5), (-5.0, -0.2), (-4.7, -0.9), (-4.1, -1.5), (-3.4, -1.8), (-3.0, -2.5), (-2.5, -3.1), (-1.8, -3.6), (-1.0, -3.9),
        (-0.2, -4.1), (0.7, -4.1), (1.5, -3.8), (2.3, -3.4), (3.0, -2.9), (3.5, -2.2), (3.8, -1.5), (4.3, -0.9), (5.5, -0.4), (6.2, 0.4),
    ];
    let at = |(x, y): (f32, f32)| c + Vec2::new(x, y) * k;
    let s = Stroke::new(1.1 * k, col);
    p.add(egui::Shape::closed_line(OUTLINE.into_iter().map(at).collect(), s));
    p.line_segment([at((0.1, -1.8)), at((0.1, 2.4))], s);
    p.add(egui::Shape::line([(-1.7, 0.8), (0.1, 2.6), (1.9, 0.8)].into_iter().map(at).collect(), s));
}

fn paint_tags(p: &egui::Painter, mut x: f32, y: f32, tags: &[String]) -> f32 {
    for t in tags.iter().take(4) {
        p.circle(Pos2::new(x, y), 4.0, crate::mac::tag_color(t), Stroke::new(1.0, Color32::WHITE));
        x += 6.0;
    }
    x
}

fn paint_badge(p: &egui::Painter, c: Pos2, text: &str, color: Color32) {
    let r = Rect::from_center_size(c, Vec2::new(30.0, 14.0));
    p.rect_filled(r, CornerRadius::same(4), color);
    p.text(c, Align2::CENTER_CENTER, text, FontId::proportional(8.5), Color32::WHITE);
}

fn sort_arrow(p: &egui::Painter, c: Pos2, asc: bool, col: Color32) {
    let pts = if asc { [(-3.5, 1.5), (0.0, -2.0), (3.5, 1.5)] } else { [(-3.5, -1.5), (0.0, 2.0), (3.5, -1.5)] };
    poly(p, c, &pts, false, Stroke::new(1.3, col));
}

fn chevron(p: &egui::Painter, c: Pos2, open: bool, col: Color32) {
    let pts = if open { [(-3.0, -1.5), (0.0, 1.5), (3.0, -1.5)] } else { [(-1.5, -3.0), (1.5, 0.0), (-1.5, 3.0)] };
    poly(p, c, &pts, false, Stroke::new(1.4, col));
}

/// Splits a list's area when its rows don't all fit: the rows keep the top, and a strip under
/// them (`more_strip`) tells how many items are further down. An area too short for a whole row
/// beside the strip goes without one.
fn split_more(area: Rect, rows: usize, row_h: f32) -> (Rect, Option<Rect>) {
    if rows as f32 * row_h <= area.height() || area.height() < row_h + MORE_H {
        return (area, None);
    }
    let y = area.bottom() - MORE_H;
    (area.with_max_y(y), Some(area.with_min_y(y)))
}

/// How many of a list's rows end above the bottom of a view `height` high at `offset`: the
/// rows after them are the ones "N more below" counts.
fn rows_seen(offset: f32, height: f32, row_h: f32) -> usize {
    ((offset + height + 1.0) / row_h).floor().max(0.0) as usize
}

/// The strip under a list whose rows don't all fit: "37 more below", or that this is the end.
fn more_strip(ui: &egui::Ui, strip: Rect, below: usize) {
    let pal = crate::theme::palette();
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Vec<(Rect, usize)>>(egui::Id::unique("test-more")).push((strip, below)));
    let painter = ui.painter_at(strip);
    painter.line_segment([strip.left_top(), strip.right_top()], Stroke::new(1.0, pal.line));
    let font = FontId::proportional(11.5);
    if below == 0 {
        painter.text(strip.center(), Align2::CENTER_CENTER, "End of list", font, pal.text_dim);
    } else {
        let text = painter.text(strip.center() + Vec2::new(7.0, 0.0), Align2::CENTER_CENTER, format!("{below} more below"), font, pal.text);
        chevron(&painter, Pos2::new(text.left() - 9.0, strip.center().y), true, pal.text);
    }
}

/// A folder's row takes drops only where it shows, not past the end of its list.
fn add_target(targets: &mut Vec<(Rect, DropTarget)>, list: Rect, row: Rect, target: DropTarget) {
    let seen = row.intersect(list);
    if seen.is_positive() {
        targets.push((seen, target));
    }
}

/// Something the user did in this frame, carried out after drawing.
enum Cmd {
    Act(Action),
    OpenWith(PathBuf),
    Tag(String),
    /// New File from this template file.
    Template(PathBuf),
    Click(usize, Modifiers, bool),
    RightClick(usize),
    /// A click in a column of the column view: go to `dir`, select `name`; open it on double click.
    ColClick { dir: String, name: String, is_dir: bool, double: bool },
    Nav(String),
    Sort(SortKey),
    Group(GroupBy),
    ToggleGroup(String),
    /// List view: unfold or fold the folder with this (relative) name.
    Fold(String),
    ToggleColumn(ListColumn),
    ResetColumns,
    BgClick,
    Disconnect,
    SelectTab(usize),
    CloseTab(usize),
    CloseOthers(usize),
    PinTab(usize),
    ReopenClosed(usize),
    NewTab,
    NeedApps(String),
    StartDrag(String),
    StartMarquee(Pos2),
    /// Moves the border on the left of column `right` by `dx`.
    ResizeDynamicCol { left: Option<ListColumn>, right: ListColumn, dx: f32, name_room: f32 },
    PathNewTab(String, bool),
    PathFavorite(String),
    CopyText(String),
    PathTerminal(String),
    OpenFolderTab(String, bool),
    PathNewWindow(String),
    Back,
    Forward,
    TabDrag(u64),
    PendingRename(String),
    CommitInline,
    CancelInline,
}

/// A menu entry for an action: title, shortcut, check mark, greyed out when unavailable.
fn act_button(ui: &mut egui::Ui, app: &App, a: Action, cmds: &mut Vec<Cmd>) {
    let label = app.menu_label(a);
    let label = match app.checked(a) {
        Some(true) if a != Action::PinTab => format!("✔ {label}"),
        Some(false) if a != Action::PinTab => format!("    {label}"),
        _ => label,
    };
    let b = egui::Button::new(label).shortcut_text(app.shortcut(a));
    if ui.add_enabled(app.enabled(a), b).clicked() {
        cmds.push(Cmd::Act(a));
        ui.close();
    }
}

/// The right-click menu of a file or folder.
fn entry_menu(ui: &mut egui::Ui, app: &App, e: &Entry, local_like: bool, cmds: &mut Vec<Cmd>) {
    ui.set_min_width(240.0);
    use Action::*;
    act_button(ui, app, Open, cmds);
    if !e.is_dir {
        let ext = e.leaf().rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
        ui.menu_button("Open With", |ui| match app.apps_cache.get(&ext) {
            Some(apps) if !apps.is_empty() => {
                for a in apps.iter().take(25) {
                    let label = if a.default { format!("{} (default)", a.name) } else { a.name.clone() };
                    let icon = app.app_icons.get(&a.path).and_then(Option::as_ref).map(|t| egui::Image::new(t).fit_to_exact_size(egui::vec2(16.0, 16.0)));
                    if ui.add(egui::Button::opt_image_and_text(icon, Some(label.into()))).clicked() {
                        cmds.push(Cmd::OpenWith(a.path.clone()));
                        ui.close();
                    }
                }
            }
            Some(_) => {
                ui.label(egui::RichText::new("No apps found").color(crate::theme::palette().text_dim));
            }
            None => {
                cmds.push(Cmd::NeedApps(e.name.clone()));
                ui.label(egui::RichText::new("Looking for apps…").color(crate::theme::palette().text_dim));
            }
        });
    } else {
        act_button(ui, app, OpenInNewTab, cmds);
        act_button(ui, app, OpenInNewWindow, cmds);
    }
    act_button(ui, app, OpenInOtherPane, cmds);
    ui.separator();
    act_button(ui, app, QuickLook, cmds);
    act_button(ui, app, GetInfo, cmds);
    act_button(ui, app, Rename, cmds);
    act_button(ui, app, Duplicate, cmds);
    if local_like {
        act_button(ui, app, MakeAlias, cmds);
    }
    act_button(ui, app, MakeSymlink, cmds);
    if !e.is_dir {
        act_button(ui, app, SaveAsTemplate, cmds);
    }
    ui.separator();
    act_button(ui, app, Cut, cmds);
    act_button(ui, app, Copy, cmds);
    act_button(ui, app, Paste, cmds);
    ui.separator();
    act_button(ui, app, CopyToOther, cmds);
    act_button(ui, app, MoveToOther, cmds);
    ui.separator();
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
        act_button(ui, app, AddToFavorites, cmds);
    }
    act_button(ui, app, CopyPath, cmds);
    act_button(ui, app, RevealInFinder, cmds);
    act_button(ui, app, OpenInTerminal, cmds);
    ui.separator();
    if local_like {
        act_button(ui, app, MoveToTrash, cmds);
    }
    act_button(ui, app, DeleteNow, cmds);
}

/// New Document ▸ one entry per file in the Templates folder, then Open Templates Folder.
fn new_document_menu(ui: &mut egui::Ui, app: &App, cmds: &mut Vec<Cmd>) {
    ui.menu_button("New Document", |ui| {
        ui.set_min_width(200.0);
        if app.templates.list.is_empty() {
            ui.label(egui::RichText::new("No Templates").color(crate::theme::palette().text_dim));
        }
        for t in &app.templates.list {
            if ui.button(&t.label).clicked() {
                cmds.push(Cmd::Template(t.path.clone()));
                ui.close();
            }
        }
        ui.separator();
        act_button(ui, app, Action::OpenTemplatesFolder, cmds);
    });
}

fn background_menu(ui: &mut egui::Ui, app: &App, idx: usize, cmds: &mut Vec<Cmd>) {
    ui.set_min_width(220.0);
    use Action::*;
    for a in [NewFolder, NewFile] {
        act_button(ui, app, a, cmds);
    }
    new_document_menu(ui, app, cmds);
    ui.separator();
    act_button(ui, app, Paste, cmds);
    ui.separator();
    for a in [AsList, AsIcons, AsColumns] {
        act_button(ui, app, a, cmds);
    }
    ui.separator();
    let pane = &app.panes[idx];
    ui.menu_button("Sort By", |ui| {
        for key in SortKey::ALL {
            let on = pane.sort == key;
            let arrow = if on { if pane.asc { " ↑" } else { " ↓" } } else { "" };
            if ui.selectable_label(on, format!("{}{arrow}", key.title())).clicked() {
                cmds.push(Cmd::Sort(key));
                ui.close();
            }
        }
        ui.separator();
        act_button(ui, app, KeepFoldersFirst, cmds);
    });
    ui.menu_button("Group By", |ui| {
        for grp in GroupBy::ALL {
            if ui.selectable_label(pane.group_by == grp, grp.title()).clicked() {
                cmds.push(Cmd::Group(grp));
                ui.close();
            }
        }
    });
    ui.separator();
    for a in [SelectAll, QuickSelect, Refresh, CalcSize, GetInfo, AddToFavorites, OpenInTerminal, SyncTo] {
        act_button(ui, app, a, cmds);
    }
}

// ------------------------------------------------------------------ toolbar

/// What the toolbar can show (Customize Toolbar…): id, title.
pub const TOOL_ITEMS: [(&str, &str); 22] = [
    ("view", "View: List, Icons, Columns"),
    ("sort", "Sort & Group"),
    ("layout", "Pane Layout"),
    ("newfolder", "New Folder"),
    ("info", "Get Info"),
    ("trash", "Move to Trash"),
    ("terminal", "Open in Terminal"),
    ("connect", "Connect to Server"),
    ("hidden", "Show Hidden Files"),
    ("mirror", "Mirror"),
    ("sync", "Sync to…"),
    ("refresh", "Refresh"),
    ("find", "Find"),
    ("quicklook", "Quick Look"),
    ("copy", "Copy to Other Pane"),
    ("move", "Move to Other Pane"),
    ("swap", "Swap Panes"),
    ("home", "Home"),
    ("newtab", "New Tab"),
    ("sidebar", "Show or Hide Sidebar"),
    ("workspace", "Save Workspace"),
    ("space", "Space (new group)"),
];

pub fn tool_title(id: &str) -> String {
    TOOL_ITEMS.iter().find(|(x, _)| *x == id).map(|(_, t)| t.to_string()).unwrap_or_else(|| id.to_string())
}

/// Icons shown inside the Customize Toolbar preview for an item id.
pub fn tool_preview_icons(id: &str) -> Vec<Ic> {
    match id {
        "view" => vec![Ic::List, Ic::Grid, Ic::Columns],
        "sort" => vec![Ic::Sort],
        "layout" => vec![Ic::SplitV, Ic::SplitH, Ic::Single],
        "newfolder" => vec![Ic::FolderPlus],
        "info" => vec![Ic::Info],
        "trash" => vec![Ic::Trash],
        "terminal" => vec![Ic::Terminal],
        "connect" => vec![Ic::Globe],
        "hidden" => vec![Ic::Eye],
        "mirror" => vec![Ic::Mirror],
        "sync" => vec![Ic::Sync],
        "refresh" => vec![Ic::Refresh],
        "find" => vec![Ic::Find],
        "quicklook" => vec![Ic::QuickLook],
        "copy" => vec![Ic::CopyOther],
        "move" => vec![Ic::MoveOther],
        "swap" => vec![Ic::Swap],
        "home" => vec![Ic::Home],
        "newtab" => vec![Ic::NewTab],
        "sidebar" => vec![Ic::Sidebar],
        "workspace" => vec![Ic::Workspace],
        _ => vec![],
    }
}

/// Draws one toolbar item (one button, or three for "view" and "layout").
fn tool_item(ui: &mut egui::Ui, app: &App, id: &str, tip: &dyn Fn(Action, &str) -> String, cmds: &mut Vec<Cmd>) {
    let a = app.active;
    let s = &app.settings;
    let mut one = |ui: &mut egui::Ui, ic: Ic, act: Action, on: bool, t: &str| {
        if tool_button(ui, ic, app.enabled(act), on, &tip(act, t), 34.0).clicked() {
            cmds.push(Cmd::Act(act));
        }
    };
    match id {
        "view" => {
            let view = app.panes[a].view;
            one(ui, Ic::List, Action::AsList, view == ViewMode::List, "as List");
            one(ui, Ic::Grid, Action::AsIcons, view == ViewMode::Icons, "as Icons");
            one(ui, Ic::Columns, Action::AsColumns, view == ViewMode::Columns, "as Columns");
        }
        "sort" => {
            let p = &app.panes[a];
            let on = p.group_by != GroupBy::None || p.sort != SortKey::Name || !p.asc;
            let resp = tool_button(ui, Ic::Sort, !p.blank, on, "Sort & Group", 34.0);
            if !p.blank {
                let text_dim = crate::theme::palette().text_dim;
                egui::Popup::menu(&resp).show(|ui| {
                    ui.set_min_width(180.0);
                    ui.label(egui::RichText::new("Sort By").size(11.0).color(text_dim));
                    for key in SortKey::ALL {
                        let active = p.sort == key;
                        let arrow = if active { if p.asc { " ↑" } else { " ↓" } } else { "" };
                        if ui.selectable_label(active, format!("{}{arrow}", key.title())).clicked() {
                            cmds.push(Cmd::Sort(key));
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Group By").size(11.0).color(text_dim));
                    for grp in GroupBy::ALL {
                        if ui.selectable_label(p.group_by == grp, grp.title()).clicked() {
                            cmds.push(Cmd::Group(grp));
                            ui.close();
                        }
                    }
                    ui.separator();
                    let mut ff = app.settings.folders_first;
                    if ui.checkbox(&mut ff, "Keep Folders on Top").clicked() {
                        cmds.push(Cmd::Act(Action::KeepFoldersFirst));
                        ui.close();
                    }
                });
            }
        }
        "layout" => {
            one(ui, Ic::SplitV, Action::SideBySide, !s.single_pane && s.split == Split::Vertical, "Panes Side by Side");
            one(ui, Ic::SplitH, Action::TopBottom, !s.single_pane && s.split == Split::Horizontal, "Panes Top and Bottom");
            one(ui, Ic::Single, Action::SinglePane, s.single_pane, "Single Pane");
        }
        "newfolder" => one(ui, Ic::FolderPlus, Action::NewFolder, false, "New Folder"),
        "info" => one(ui, Ic::Info, Action::GetInfo, false, "Get Info"),
        "trash" => {
            if app.panes[a].local_like() {
                one(ui, Ic::Trash, Action::MoveToTrash, false, "Move to Trash");
            } else {
                one(ui, Ic::Trash, Action::DeleteNow, false, "Delete");
            }
        }
        "terminal" => {
            let term = format!("Open in {}", if s.terminal.trim().is_empty() { "Terminal" } else { s.terminal.trim() });
            one(ui, Ic::Terminal, Action::OpenInTerminal, false, &term);
        }
        "connect" => one(ui, Ic::Globe, Action::Connect, false, "Connect to Server"),
        "hidden" => one(ui, Ic::Eye, Action::ShowHidden, s.show_hidden, "Show Hidden Files"),
        "mirror" => one(ui, Ic::Mirror, Action::SyncBrowsing, app.sync_browsing, "Mirror: the other pane follows into the matching folders"),
        "sync" => one(ui, Ic::Sync, Action::SyncTo, false, "Sync to… the other pane"),
        "refresh" => one(ui, Ic::Refresh, Action::Refresh, false, "Refresh"),
        "find" => one(ui, Ic::Find, Action::Find, false, "Find"),
        "quicklook" => one(ui, Ic::QuickLook, Action::QuickLook, false, "Quick Look"),
        "copy" => one(ui, Ic::CopyOther, Action::CopyToOther, false, "Copy to Other Pane"),
        "move" => one(ui, Ic::MoveOther, Action::MoveToOther, false, "Move to Other Pane"),
        "swap" => one(ui, Ic::Swap, Action::SwapPanes, false, "Swap Panes"),
        "home" => one(ui, Ic::Home, Action::Home, false, "Home"),
        "newtab" => one(ui, Ic::NewTab, Action::NewTab, false, "New Tab"),
        "sidebar" => one(ui, Ic::Sidebar, Action::ToggleSidebar, !s.sidebar_hidden, "Show or Hide Sidebar"),
        "workspace" => one(ui, Ic::Workspace, Action::SaveWorkspace, false, "Save Workspace"),
        _ => {}
    }
}

/// A toolbar button: an icon in a capsule. Returns the click.
fn tool_button(ui: &mut egui::Ui, ic: Ic, enabled: bool, on: bool, tip: &str, w: f32) -> egui::Response {
    let pal = crate::theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), if enabled { Sense::click() } else { Sense::hover() });
    let p = ui.painter();
    if on {
        p.rect_filled(rect.shrink(2.0), CornerRadius::same(7), pal.surface_active.gamma_multiply(0.9));
    } else if enabled && resp.hovered() {
        p.rect_filled(rect.shrink(2.0), CornerRadius::same(7), pal.surface_hover.gamma_multiply(0.85));
    }
    let col = if !enabled { pal.tool_disabled } else if on { pal.text } else { pal.tool_icon };
    icon(p, rect.center(), ic, col);
    resp.on_hover_text(tip)
}

/// A rounded group behind several toolbar buttons.
pub fn capsule_glass(ui: &mut egui::Ui, n: usize, w: f32, glass: bool, add: impl FnOnce(&mut egui::Ui)) {
    let pal = crate::theme::palette();
    let size = Vec2::new(n as f32 * w + 8.0, 34.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    if glass {
        p.rect_filled(rect.translate(Vec2::new(0.0, 1.0)), CornerRadius::same(17), Color32::from_rgba_unmultiplied(0, 0, 0, if pal.dark { 36 } else { 14 }));
        let bg = if pal.dark {
            Color32::from_rgba_unmultiplied(pal.surface.r(), pal.surface.g(), pal.surface.b(), 196)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 208)
        };
        let border = if pal.dark { Color32::from_rgba_unmultiplied(255, 255, 255, 34) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 24) };
        let sheen = if pal.dark { Color32::from_rgba_unmultiplied(255, 255, 255, 28) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 230) };
        p.rect(rect, CornerRadius::same(17), bg, Stroke::new(1.0, border), StrokeKind::Inside);
        p.line_segment([Pos2::new(rect.left() + 14.0, rect.top() + 1.0), Pos2::new(rect.right() - 14.0, rect.top() + 1.0)], Stroke::new(1.0, sheen));
    } else {
        p.rect(rect, CornerRadius::same(17), pal.surface, Stroke::new(1.0, pal.line), StrokeKind::Inside);
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(Vec2::new(4.0, 2.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    child.spacing_mut().item_spacing.x = 0.0;
    add(&mut child);
}

impl App {
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let a = self.active;
        let full = ui.max_rect();
        // the empty parts of the toolbar move the window, like a title bar
        let drag = ui.interact(full, ui.scope_id().with("titlebar"), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        let mut cmds: Vec<Cmd> = Vec::new();
        drag.context_menu(|ui| {
            if ui.button("Customize Toolbar…").clicked() {
                cmds.push(Cmd::Act(Action::CustomizeToolbar));
                ui.close();
            }
        });
        let left_pad = if self.settings.sidebar_hidden { TRAFFIC_W } else { 10.0 };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(full.shrink2(Vec2::new(0.0, 9.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let ui = &mut child;
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(left_pad);
        // the box shows the other pane's filter now: typing and undo don't carry over to it
        let filter_id = ui.scope_id().with("filter-box");
        if ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(filter_id, a), a)) != a {
            egui::text_edit::TextEditState::default().store(ui.ctx(), filter_id);
            ui.memory_mut(|m| m.surrender_focus(filter_id));
        }
        let mut filter = std::mem::take(&mut self.filters[a]);
        let app: &App = self;
        let tip = |act: Action, t: &str| {
            let k = app.shortcut(act);
            if k.is_empty() { t.to_string() } else { format!("{t}  {k}") }
        };
        let glass = app.glass_active();
        if app.settings.sidebar_hidden && tool_button(ui, Ic::Sidebar, true, false, &tip(Action::ToggleSidebar, "Show Sidebar"), 34.0).clicked() {
            cmds.push(Cmd::Act(Action::ToggleSidebar));
        }
        capsule_glass(ui, 3, 32.0, glass, |ui| {
            if tool_button(ui, Ic::Back, app.enabled(Action::Back), false, &tip(Action::Back, "Back"), 32.0).clicked() {
                cmds.push(Cmd::Act(Action::Back));
            }
            if tool_button(ui, Ic::Forward, app.enabled(Action::Forward), false, &tip(Action::Forward, "Forward"), 32.0).clicked() {
                cmds.push(Cmd::Act(Action::Forward));
            }
            // one folder up (the enclosing folder), not back through history
            if tool_button(ui, Ic::Up, app.enabled(Action::Up), false, &tip(Action::Up, "Enclosing Folder"), 32.0).clicked() {
                cmds.push(Cmd::Act(Action::Up));
            }
        });
        ui.add_space(4.0);
        // the person's choice of buttons, in groups split by "space"
        let mut groups: Vec<Vec<&str>> = vec![Vec::new()];
        for id in &app.settings.toolbar {
            if id == "space" {
                groups.push(Vec::new());
            } else if TOOL_ITEMS.iter().any(|(x, _)| x == id) {
                groups.last_mut().unwrap().push(id.as_str());
            }
        }
        groups.retain(|g| !g.is_empty());
        let group_w = |g: &Vec<&str>| g.iter().map(|id| if matches!(*id, "view" | "layout") { 3.0 } else { 1.0 }).sum::<f32>() * 34.0 + 8.0;
        // a narrow window leaves out the first groups, then narrows the filter: the title and
        // the back/forward/up buttons keep their room
        let room = ui.available_width() - 90.0;
        let fixed = 12.0 + 20.0 + 8.0;
        let mut first = 0;
        let buttons_w = |from: usize| groups[from..].iter().map(|g| group_w(g) + 8.0).sum::<f32>();
        while first < groups.len() && fixed + 100.0 + buttons_w(first) > room {
            first += 1;
        }
        let search_w = (room - fixed - buttons_w(first)).clamp(100.0, 150.0);
        let right_w = fixed + search_w + buttons_w(first);
        let title = app.panes[a].tab_name();
        let title_w = (ui.available_width() - right_w).max(0.0);
        let title_col = crate::theme::palette().text;
        ui.allocate_ui_with_layout(Vec2::new(title_w, 34.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_max_width(title_w);
            ui.add(egui::Label::new(egui::RichText::new(title).size(15.0).color(title_col)).truncate().selectable(false));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(12.0);
            let search = egui::TextEdit::singleline(&mut filter).id(filter_id).hint_text("🔍 Filter").desired_width(search_w).margin(Vec2::new(10.0, 5.0));
            ui.add(search);
            for g in groups[first..].iter().rev() {
                let n: usize = g.iter().map(|id| if matches!(*id, "view" | "layout") { 3 } else { 1 }).sum();
                capsule_glass(ui, n, 34.0, glass, |ui| {
                    for id in g {
                        tool_item(ui, app, id, &tip, &mut cmds);
                    }
                });
            }
        });
        self.filters[a] = filter;
        self.apply(cmds, a);
    }

    // -------------------------------------------------------------- sidebar

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let a = self.active;
        let full = ui.max_rect();
        // the strip under the traffic lights moves the window
        let top = Rect::from_min_size(full.min, Vec2::new(full.width(), TOOLBAR_H - 8.0));
        let drag = ui.interact(top, ui.scope_id().with("side-title"), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        // the panel keeps its width only if something fills it
        ui.expand_to_include_rect(full);
        let list_rect = Rect::from_min_max(Pos2::new(full.left(), full.top() + TOOLBAR_H - 6.0), full.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list_rect).layout(egui::Layout::top_down(egui::Align::Min)));
        let ui = &mut child;
        self.refresh_devices();
        // rows drawn this frame, for reordering: (rect, group, item or None for the header)
        let mut rows: Vec<(Rect, usize, Option<usize>)> = Vec::new();
        // rows of the automatic lists (Workspaces, Locations): not places for items, but part
        // of their group's height when groups are dragged around
        let mut list_rows: Vec<(Rect, usize)> = Vec::new();
        // rows that dragged files can be dropped into
        let mut places: Vec<(Rect, SItem)> = Vec::new();
        enum Do {
            Open(usize, usize, Option<usize>),
            OpenDevice(String, Option<usize>),
            Eject(crate::volumes::Volume),
            ToggleNetwork,
            OpenComputer(crate::network::Computer, crate::favorites::Protocol),
            Toggle(usize),
            Remove(usize, usize),
            Rename(usize, usize),
            RenameGroup(usize),
            NewGroup,
            DeleteGroup(usize),
            EditServer(u64),
            CopyText(String),
            Reveal(String),
            MoveTo(usize, usize, usize),
            OpenWorkspace(usize),
            OpenWorkspaceInWindow(usize),
            DisconnectServer(u64),
            OpenInWindow(SItem),
            UpdateWorkspace(usize),
            RenameWorkspace(usize),
            DeleteWorkspace(usize),
            SaveWorkspace,
            ServerColor(u64, Option<String>),
            ResetSidebarOrder,
        }
        let mut todo: Vec<Do> = Vec::new();
        let hover = self.drop_hover.clone();
        let side_drag = self.side_drag;
        // the background goes first, so the rows on top of it get the clicks
        let rest = ui.interact(list_rect, ui.scope_id().with("side-bg"), Sense::click());
        let pal = crate::theme::palette();
        egui::ScrollArea::vertical().id_salt("sidebar-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let app: &App = self;
            let groups = &app.sidebar.groups;
            for (gi, g) in groups.iter().enumerate() {
                // header: the group's name; a chevron to fold it shows on hover
                ui.add_space(if gi == 0 { 2.0 } else { 10.0 });
                let (hr, hresp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::click_and_drag());
                rows.push((hr, gi, None));
                let p = ui.painter();
                p.text(Pos2::new(hr.left() + 18.0, hr.center().y), Align2::LEFT_CENTER, &g.name, FontId::proportional(11.5), pal.section);
                if hresp.hovered() || g.collapsed {
                    chevron(p, Pos2::new(hr.right() - 18.0, hr.center().y), !g.collapsed, pal.section);
                }
                if hresp.clicked() {
                    todo.push(Do::Toggle(gi));
                }
                if hresp.drag_started() {
                    todo.push(Do::MoveTo(usize::MAX, gi, 0));
                }
                hresp.context_menu(|ui| {
                    if ui.button(if g.collapsed { "Expand" } else { "Collapse" }).clicked() {
                        todo.push(Do::Toggle(gi));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("New Group…").clicked() {
                        todo.push(Do::NewGroup);
                        ui.close();
                    }
                    if ui.button("Rename Group…").clicked() {
                        todo.push(Do::RenameGroup(gi));
                        ui.close();
                    }
                    if g.kind == GroupKind::Custom && ui.button("Remove Group").clicked() {
                        todo.push(Do::DeleteGroup(gi));
                        ui.close();
                    }
                });
                if g.collapsed {
                    continue;
                }
                if g.kind == GroupKind::Workspaces {
                    for (wi, w) in app.workspaces.iter().enumerate() {
                        let resp = side_row(ui, false, &w.name, "", |p, c| icon(p, c, Ic::Workspace, pal.workspace_icon));
                        list_rows.push((resp.rect, gi));
                        let tabs: usize = w.sides.iter().map(|s| s.len()).sum();
                        let resp = resp.on_hover_text(format!("{tabs} tab{} · click to open", if tabs == 1 { "" } else { "s" }));
                        if resp.clicked() {
                            todo.push(Do::OpenWorkspace(wi));
                        }
                        resp.context_menu(|ui| {
                            ui.set_min_width(200.0);
                            if ui.button("Open").clicked() {
                                todo.push(Do::OpenWorkspace(wi));
                                ui.close();
                            }
                            if ui.button("Open in New Window").clicked() {
                                todo.push(Do::OpenWorkspaceInWindow(wi));
                                ui.close();
                            }
                            if ui.add_enabled(!app.no_tabs_open(), egui::Button::new("Update with Current Tabs")).clicked() {
                                todo.push(Do::UpdateWorkspace(wi));
                                ui.close();
                            }
                            if ui.button("Rename…").clicked() {
                                todo.push(Do::RenameWorkspace(wi));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button("Delete…").clicked() {
                                todo.push(Do::DeleteWorkspace(wi));
                                ui.close();
                            }
                        });
                    }
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
                    list_rows.push((r, gi));
                    let hint = "Save Current Tabs…";
                    let col = if resp.hovered() { pal.accent } else { pal.text_dim };
                    ui.painter().text(Pos2::new(r.left() + 48.0, r.center().y), Align2::LEFT_CENTER, hint, FontId::proportional(11.5), col);
                    if resp.clicked() {
                        todo.push(Do::SaveWorkspace);
                    }
                    continue;
                }
                if g.kind == GroupKind::Devices {
                    for v in &app.devices {
                        let path = &v.path;
                        let current = !app.panes[a].is_remote() && !app.panes[a].blank && app.panes[a].path == *path;
                        let host = v.server.as_ref().map(|s| s.host.as_str()).unwrap_or("");
                        let look = RowLook { note: host, room: if v.ejectable() { 22.0 } else { 0.0 }, ..Default::default() };
                        let resp = side_row_with(ui, current, &v.name, look, |p, c| icon(p, c, if v.network { Ic::NetDisk } else { Ic::Disk }, pal.side_icon));
                        list_rows.push((resp.rect, gi));
                        let busy = app.ejecting.contains_key(path);
                        if !busy {
                            places.push((resp.rect, SItem::Folder { name: String::new(), path: path.clone() }));
                        }
                        let mut eject_clicked = false;
                        if v.ejectable() {
                            let b = Rect::from_center_size(Pos2::new(resp.rect.right() - 24.0, resp.rect.center().y), Vec2::splat(20.0));
                            #[cfg(test)]
                            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("test-eject").with(path), b));
                            let r = ui.interact(b, ui.scope_id().with(("eject-volume", path)), Sense::click());
                            if r.hovered() && !busy {
                                ui.painter().rect_filled(b, CornerRadius::same(5), pal.surface_active);
                            }
                            icon(ui.painter(), b.center(), Ic::Eject, if busy { pal.tool_disabled } else { pal.text_dim });
                            let r = r.on_hover_text(if busy { format!("Ejecting “{}”…", v.name) } else { format!("Eject “{}”", v.name) });
                            if r.clicked() {
                                eject_clicked = true;
                                todo.push(Do::Eject(v.clone()));
                            }
                        }
                        let resp = resp.on_hover_text(match &v.server {
                            Some(s) => format!("{}\n{path}", s.address),
                            None => path.clone(),
                        });
                        if resp.clicked() && !eject_clicked {
                            let mods = ui.input(|i| i.modifiers);
                            todo.push(Do::OpenDevice(path.clone(), mods.command.then_some(a)));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("Open in New Tab").clicked() {
                                todo.push(Do::OpenDevice(path.clone(), Some(a)));
                                ui.close();
                            }
                            if ui.button("Open in New Window").clicked() {
                                todo.push(Do::OpenInWindow(SItem::Folder { name: String::new(), path: path.clone() }));
                                ui.close();
                            }
                            if ui.button("Open in Other Pane").clicked() {
                                todo.push(Do::OpenDevice(path.clone(), Some(1 - a)));
                                ui.close();
                            }
                            if ui.button("Show in Finder").clicked() {
                                todo.push(Do::Reveal(path.clone()));
                                ui.close();
                            }
                            if let Some(s) = &v.server {
                                if ui.button("Copy Server Address").clicked() {
                                    todo.push(Do::CopyText(s.address.clone()));
                                    ui.close();
                                }
                            }
                            if v.ejectable() {
                                ui.separator();
                                if ui.add_enabled(!busy, egui::Button::new(format!("Eject “{}”", v.name))).clicked() {
                                    todo.push(Do::Eject(v.clone()));
                                    ui.close();
                                }
                            }
                        });
                    }
                    // computers nearby; looking for them starts when this is first unfolded
                    let open = app.sidebar.network_open;
                    let resp = side_row_with(ui, false, "Network", RowLook { room: 22.0, ..Default::default() }, |p, c| icon(p, c, Ic::Globe, pal.side_icon));
                    chevron(ui.painter(), Pos2::new(resp.rect.right() - 24.0, resp.rect.center().y), open, pal.text_dim);
                    list_rows.push((resp.rect, gi));
                    #[cfg(test)]
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("test-network-row"), resp.rect));
                    if resp.on_hover_text("Computers sharing files on your local network").clicked() {
                        todo.push(Do::ToggleNetwork);
                    }
                    if open {
                        let mut line = |ui: &mut egui::Ui, text: &str| {
                            let left = 66.0;
                            let label = egui::Label::new(egui::RichText::new(text).size(11.5).color(pal.text_dim)).wrap().selectable(false);
                            let r = ui.horizontal(|ui| {
                                ui.add_space(left);
                                ui.allocate_ui(Vec2::new((ui.available_width() - 12.0).max(40.0), 0.0), |ui| ui.add(label));
                            });
                            list_rows.push((r.response.rect, gi));
                        };
                        match crate::network::nearby(ui.ctx()) {
                            crate::network::Nearby::Looking => line(ui, "Looking…"),
                            crate::network::Nearby::Problem(text) => line(ui, &text),
                            crate::network::Nearby::Found(list) if list.is_empty() => line(ui, "No computers found"),
                            crate::network::Nearby::Found(list) => {
                                for c in list {
                                    let looking_up = app.resolving.contains(&c.name);
                                    let look = RowLook { indent: 18.0, note: if looking_up { "…" } else { "" }, ..Default::default() };
                                    let resp = side_row_with(ui, false, &c.name, look, |p, at| icon(p, at, Ic::Computer, pal.side_icon));
                                    list_rows.push((resp.rect, gi));
                                    #[cfg(test)]
                                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("test-computer").with(&c.name), resp.rect));
                                    let ways: Vec<&str> = c.protocols.iter().map(|p| p.title()).collect();
                                    let resp = resp.on_hover_text(format!("{} · {}", c.name, ways.join(", ")));
                                    if resp.clicked() {
                                        todo.push(Do::OpenComputer(c.clone(), c.protocols[0]));
                                    }
                                    resp.context_menu(|ui| {
                                        for p in &c.protocols {
                                            if ui.button(format!("Connect with {}", p.title())).clicked() {
                                                todo.push(Do::OpenComputer(c.clone(), *p));
                                                ui.close();
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    }
                    continue;
                }
                if g.items.is_empty() {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
                    ui.painter().text(Pos2::new(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, "Drag folders here", FontId::proportional(11.5), pal.text_dim);
                    rows.push((r, gi, Some(0)));
                }
                for (ii, it) in g.items.iter().enumerate() {
                    let pane = &app.panes[a];
                    let fav_accent = it.fav().and_then(|id| app.favorites.iter().find(|f| f.id == id)).and_then(|f| f.accent_color());
                    let (current, hint, ic) = match it {
                        SItem::Folder { path, .. } => (!pane.is_remote() && !pane.blank && pane.path == *path, String::new(), folder_icon(path)),
                        SItem::Server { fav } => {
                            let f = app.favorites.iter().find(|f| f.id == *fav);
                            let hint = f.filter(|f| f.shortcut > 0).map(|f| format!("⌃⌘{}", f.shortcut)).unwrap_or_default();
                            (pane.server.as_ref().map(|s| s.id == *fav && pane.path == pane.home).unwrap_or(false), hint, Ic::Globe)
                        }
                        SItem::Remote { fav, path, .. } => (pane.server.as_ref().map(|s| s.id == *fav).unwrap_or(false) && pane.path == *path, String::new(), Ic::Folder),
                    };
                    let title = it.title(&app.favorites);
                    // a server stays connected when its tabs close: the button disconnects it
                    let connected = match it {
                        SItem::Server { fav } => app.favorites.iter().find(|f| f.id == *fav).is_some_and(crate::connections::is_open),
                        _ => false,
                    };
                    let look = RowLook { hint: &hint, room: if connected { 22.0 } else { 0.0 }, ..Default::default() };
                    let resp = side_row_with(ui, current, &title, look, |p, c| {
                        icon(p, c, ic, fav_accent.unwrap_or(pal.side_icon));
                        if let SItem::Remote { .. } = it {
                            p.circle_filled(c + Vec2::new(6.0, 5.0), 3.0, fav_accent.unwrap_or(pal.success));
                        }
                    });
                    rows.push((resp.rect, gi, Some(ii)));
                    places.push((resp.rect, it.clone()));
                    let mut disconnect_clicked = false;
                    if let (true, SItem::Server { fav }) = (connected, it) {
                        let x = resp.rect.right() - if hint.is_empty() { 24.0 } else { 62.0 };
                        let b = Rect::from_center_size(Pos2::new(x, resp.rect.center().y), Vec2::splat(20.0));
                        #[cfg(test)]
                        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("test-disconnect").with(fav), b));
                        let r = ui.interact(b, ui.scope_id().with(("disconnect-server", gi, ii)), Sense::click());
                        if r.hovered() {
                            ui.painter().rect_filled(b, CornerRadius::same(5), pal.surface_active);
                        }
                        icon(ui.painter(), b.center(), Ic::Eject, pal.text_dim);
                        if r.on_hover_text(format!("Disconnect “{title}”")).clicked() {
                            disconnect_clicked = true;
                            todo.push(Do::DisconnectServer(*fav));
                        }
                    }
                    let tipt = match it {
                        SItem::Folder { path, .. } => display_path(path),
                        SItem::Server { fav } | SItem::Remote { fav, .. } => app
                            .favorites
                            .iter()
                            .find(|f| f.id == *fav)
                            .map(|f| {
                                let user = if f.username.is_empty() { String::new() } else { format!("{}@", f.username) };
                                let path = if let SItem::Remote { path, .. } = it { path.clone() } else { String::new() };
                                format!("{} · {user}{}:{}{path}", f.protocol.title(), f.host, f.port)
                            })
                            .unwrap_or_default(),
                    };
                    let resp = resp.on_hover_text(tipt);
                    if resp.clicked() && !disconnect_clicked {
                        let mods = ui.input(|i| i.modifiers);
                        todo.push(Do::Open(gi, ii, mods.command.then_some(a)));
                    }
                    if resp.drag_started() {
                        todo.push(Do::MoveTo(gi, ii, usize::MAX));
                    }
                    resp.context_menu(|ui| {
                        ui.set_min_width(200.0);
                        let is_server = matches!(it, SItem::Server { .. });
                        if ui.button(if is_server { "Connect" } else { "Open" }).clicked() {
                            todo.push(Do::Open(gi, ii, None));
                            ui.close();
                        }
                        if !is_server && ui.button("Open in New Tab").clicked() {
                            todo.push(Do::Open(gi, ii, Some(a)));
                            ui.close();
                        }
                        if !is_server && ui.button("Open in New Window").clicked() {
                            todo.push(Do::OpenInWindow(it.clone()));
                            ui.close();
                        }
                        if ui.button(if is_server { "Connect in Other Pane" } else { "Open in Other Pane" }).clicked() {
                            todo.push(Do::Open(gi, ii, Some(1 - a)));
                            ui.close();
                        }
                        ui.separator();
                        match it {
                            SItem::Server { fav } => {
                                if ui.add_enabled(connected, egui::Button::new("Disconnect")).clicked() {
                                    todo.push(Do::DisconnectServer(*fav));
                                    ui.close();
                                }
                                if ui.button("Edit Server…").clicked() {
                                    todo.push(Do::EditServer(*fav));
                                    ui.close();
                                }
                                let cur_color = app.favorites.iter().find(|f| f.id == *fav).and_then(|f| f.color.clone());
                                ui.menu_button("Color", |ui| {
                                    if ui.selectable_label(cur_color.is_none(), "None").clicked() {
                                        todo.push(Do::ServerColor(*fav, None));
                                        ui.close();
                                    }
                                    for (name, col) in crate::favorites::SERVER_COLORS {
                                        let on = cur_color.as_deref().map(|c| c.eq_ignore_ascii_case(name)).unwrap_or(false);
                                        ui.horizontal(|ui| {
                                            let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                            ui.painter().circle_filled(r.center(), 5.0, col);
                                            if ui.selectable_label(on, name).clicked() {
                                                todo.push(Do::ServerColor(*fav, Some(name.to_string())));
                                                ui.close();
                                            }
                                        });
                                    }
                                });
                            }
                            SItem::Folder { path, .. } => {
                                if ui.button("Rename…").clicked() {
                                    todo.push(Do::Rename(gi, ii));
                                    ui.close();
                                }
                                if ui.button("Copy Path").clicked() {
                                    todo.push(Do::CopyText(path.clone()));
                                    ui.close();
                                }
                                if ui.button("Show in Finder").clicked() {
                                    todo.push(Do::Reveal(path.clone()));
                                    ui.close();
                                }
                            }
                            SItem::Remote { path, .. } => {
                                if ui.button("Rename…").clicked() {
                                    todo.push(Do::Rename(gi, ii));
                                    ui.close();
                                }
                                if ui.button("Copy Path").clicked() {
                                    todo.push(Do::CopyText(path.clone()));
                                    ui.close();
                                }
                            }
                        }
                        ui.menu_button("Move to Group", |ui| {
                            for (oi, og) in groups.iter().enumerate() {
                                if !og.kind.holds_items() {
                                    continue;
                                }
                                if ui.add_enabled(oi != gi, egui::Button::new(&og.name)).clicked() {
                                    todo.push(Do::MoveTo(gi, ii, oi));
                                    ui.close();
                                }
                            }
                        });
                        ui.separator();
                        let rm = if is_server { "Remove Server…" } else { "Remove from Sidebar" };
                        if ui.button(rm).clicked() {
                            todo.push(Do::Remove(gi, ii));
                            ui.close();
                        }
                    });
                }
            }
            ui.add_space(12.0);
        });
        // empty space: right-click for a new group or resetting order
        rest.context_menu(|ui| {
            if ui.button("New Group…").clicked() {
                todo.push(Do::NewGroup);
                ui.close();
            }
            if ui.button("Reset Sidebar Order").clicked() {
                todo.push(Do::ResetSidebarOrder);
                ui.close();
            }
        });

        // ---- reordering by dragging, and dropping folders from the panes
        let pointer = ui.ctx().pointer_latest_pos();
        let groups_len = self.sidebar.groups.len();
        let slot_for_item = |pos: Pos2, sb: &crate::sidebar::Sidebar| -> Option<(usize, usize, f32)> {
            for (r, g, i) in &rows {
                if pos.y < r.top() || pos.y > r.bottom() {
                    continue;
                }
                if !sb.groups[*g].kind.holds_items() {
                    return None;
                }
                return Some(match i {
                    None => (*g, 0, r.bottom()),
                    Some(i) if sb.groups[*g].items.is_empty() => (*g, *i, r.center().y),
                    Some(i) if pos.y < r.center().y => (*g, *i, r.top()),
                    Some(i) => (*g, i + 1, r.bottom()),
                });
            }
            None
        };
        let group_span = |g: usize| -> Option<(f32, f32)> {
            let ys = rows.iter().filter(|(_, gg, _)| *gg == g).map(|(r, _, _)| r).chain(list_rows.iter().filter(|(_, gg)| *gg == g).map(|(r, _)| r));
            ys.fold(None, |acc: Option<(f32, f32)>, r| Some(acc.map_or((r.top(), r.bottom()), |(t, b)| (t.min(r.top()), b.max(r.bottom())))))
        };
        if let (Some(SideDrag::Item { group, index }), Some(pos)) = (side_drag, pointer) {
            if let Some((g, i, y)) = slot_for_item(pos, &self.sidebar) {
                ui.painter().line_segment([Pos2::new(list_rect.left() + 14.0, y), Pos2::new(list_rect.right() - 10.0, y)], Stroke::new(2.0, pal.accent));
                if ui.input(|inp| inp.pointer.any_released()) {
                    self.sidebar.move_item((group, index), g, i);
                    self.save_sidebar();
                }
            }
        }
        if let (Some(SideDrag::Group(from)), Some(pos)) = (side_drag, pointer.filter(|p| list_rect.contains(*p))) {
            for g in 0..groups_len {
                if let Some((t, b)) = group_span(g) {
                    if pos.y >= t - 6.0 && pos.y <= b + 6.0 {
                        let (to, y) = if pos.y < (t + b) / 2.0 { (g, t - 3.0) } else { (g + 1, b + 3.0) };
                        ui.painter().line_segment([Pos2::new(list_rect.left() + 10.0, y), Pos2::new(list_rect.right() - 10.0, y)], Stroke::new(2.0, pal.accent));
                        if ui.input(|inp| inp.pointer.any_released()) {
                            self.sidebar.move_group(from, to);
                            self.save_sidebar();
                        }
                        break;
                    }
                }
            }
        }
        if let Some(d) = &self.drag {
            if let Some(pos) = pointer.filter(|p| list_rect.contains(*p)) {
                // into the row under the pointer; near its top or bottom edge folders are
                // added to the sidebar there instead
                let only_folders = d.items.iter().all(|i| i.is_dir);
                let place = places.iter().find(|(r, _)| {
                    let edge = if only_folders && slot_for_item(pos, &self.sidebar).is_some() { r.height() * 0.25 } else { 0.0 };
                    pos.y >= r.top() + edge && pos.y < r.bottom() - edge
                });
                let itself = |it: &SItem| matches!(it, SItem::Folder { path, .. } if d.local && d.items.iter().any(|i| i.path == *path));
                let slot = slot_for_item(pos, &self.sidebar).filter(|_| d.items.iter().any(|i| i.is_dir));
                if place.is_some_and(|(_, it)| itself(it)) {
                    // a folder doesn't go into itself
                } else if let Some((r, it)) = place {
                    let target = DropTarget::SidebarItem(it.clone());
                    if hover.as_ref() == Some(&target) {
                        let pill = r.shrink2(Vec2::new(10.0, 1.0));
                        ui.painter_at(list_rect).rect_stroke(pill, CornerRadius::same(7), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
                    }
                    self.drop_targets.push((list_rect, target));
                } else if let Some((g, i, y)) = slot {
                    self.drop_targets.push((list_rect, DropTarget::Sidebar { group: g, index: i }));
                    if matches!(hover, Some(DropTarget::Sidebar { .. })) {
                        ui.painter().line_segment([Pos2::new(list_rect.left() + 14.0, y), Pos2::new(list_rect.right() - 10.0, y)], Stroke::new(2.0, pal.accent));
                    }
                }
            }
        }
        #[cfg(test)]
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("test-sidebar-rows"), rows.clone()));
        if self.side_drag.is_some() && !ui.input(|i| i.pointer.primary_down()) {
            self.side_drag = None;
        }

        for d in todo {
            match d {
                Do::Open(g, i, pane) => {
                    if let Some(it) = self.sidebar.groups.get(g).and_then(|x| x.items.get(i)).cloned() {
                        match pane {
                            Some(p) => self.open_sidebar_item(p, &it, true),
                            None => self.open_sidebar_item(a, &it, false),
                        }
                    }
                }
                Do::OpenDevice(path, pane) => match pane {
                    Some(p) => self.open_local_tab(p, path),
                    None => self.go_local(a, path),
                },
                Do::Eject(volume) => self.eject(volume, &[], crate::volumes::Extent::Ask),
                Do::ToggleNetwork => {
                    self.sidebar.network_open = !self.sidebar.network_open;
                    self.save_sidebar();
                }
                Do::OpenComputer(computer, protocol) => self.open_computer(a, computer, protocol),
                Do::Toggle(g) => {
                    if let Some(x) = self.sidebar.groups.get_mut(g) {
                        x.collapsed = !x.collapsed;
                    }
                    self.save_sidebar();
                }
                Do::Remove(g, i) => {
                    let it = self.sidebar.groups.get(g).and_then(|x| x.items.get(i)).cloned();
                    if let Some(SItem::Server { fav }) = it {
                        if let Some(f) = self.favorites.iter().find(|f| f.id == fav).cloned() {
                            self.dialog = Some(Dialog::ConfirmRemoveServer { fav: f });
                        }
                    } else if let Some(x) = self.sidebar.groups.get_mut(g) {
                        if i < x.items.len() {
                            x.items.remove(i);
                        }
                        self.save_sidebar();
                    }
                }
                Do::Rename(g, i) => {
                    let text = self.sidebar.groups.get(g).and_then(|x| x.items.get(i)).map(|it| it.title(&self.favorites)).unwrap_or_default();
                    self.dialog = Some(Dialog::Prompt { title: "Rename".into(), text, purpose: crate::app::Prompt::RenameItem(g, i) });
                }
                Do::RenameGroup(g) => {
                    let text = self.sidebar.groups.get(g).map(|x| x.name.clone()).unwrap_or_default();
                    self.dialog = Some(Dialog::Prompt { title: "Rename Group".into(), text, purpose: crate::app::Prompt::RenameGroup(g) });
                }
                Do::NewGroup => self.dialog = Some(Dialog::Prompt { title: "New Group".into(), text: "New Group".into(), purpose: crate::app::Prompt::NewGroup }),
                Do::DeleteGroup(g) => {
                    if g < self.sidebar.groups.len() && self.sidebar.groups[g].kind == GroupKind::Custom {
                        let grp = self.sidebar.groups.remove(g);
                        // servers stay listed: they go back to Servers
                        let servers: Vec<SItem> = grp.items.into_iter().filter(|i| matches!(i, SItem::Server { .. })).collect();
                        if let Some(s) = self.sidebar.groups.iter_mut().find(|x| x.kind == GroupKind::Servers) {
                            s.items.extend(servers);
                        }
                        self.save_sidebar();
                    }
                }
                Do::EditServer(id) => {
                    if let Some(f) = self.favorites.iter().find(|f| f.id == id).cloned() {
                        self.open_connect(a, Some(&f));
                    }
                }
                Do::CopyText(t) => self.ctx.copy_text(t),
                Do::Reveal(p) => {
                    let _ = crate::mac::reveal_in_finder(std::path::Path::new(&p));
                }
                Do::OpenWorkspace(i) => {
                    if let Some(w) = self.workspaces.get(i).cloned() {
                        self.open_workspace(&w);
                    }
                }
                Do::OpenWorkspaceInWindow(i) => {
                    if let Some(w) = self.workspaces.get(i).cloned() {
                        self.want_new_window = Some(WindowRequest::Workspace(w));
                    }
                }
                Do::DisconnectServer(id) => self.want_disconnect = self.favorites.iter().find(|f| f.id == id).cloned().map(Some),
                Do::OpenInWindow(it) => self.open_sidebar_item_in_window(&it),
                Do::UpdateWorkspace(i) => {
                    if self.no_tabs_open() {
                        continue;
                    }
                    if let Some(name) = self.workspaces.get(i).map(|w| w.name.clone()) {
                        let ws = self.current_workspace(name.clone());
                        self.workspaces[i] = ws;
                        self.workspace = Some(name);
                        self.session_changed();
                        self.shared_rev += 1;
                        crate::settings::save_workspaces(&self.workspaces);
                    }
                }
                Do::RenameWorkspace(i) => {
                    let text = self.workspaces.get(i).map(|w| w.name.clone()).unwrap_or_default();
                    self.dialog = Some(Dialog::Prompt { title: "Rename Workspace".into(), text, purpose: crate::app::Prompt::RenameWorkspace(i) });
                }
                Do::DeleteWorkspace(i) => self.dialog = Some(Dialog::ConfirmDeleteWorkspace { index: i }),
                Do::SaveWorkspace => self.run_action(Action::SaveWorkspace),
                Do::ServerColor(id, color) => {
                    if let Some(f) = self.favorites.iter_mut().find(|f| f.id == id) {
                        f.color = color.clone();
                        crate::favorites::save(&self.favorites);
                    }
                    for side in &mut self.panes.sides {
                        for t in &mut side.tabs {
                            if let Some(s) = &mut t.server {
                                if s.id == id {
                                    s.color = color.clone();
                                }
                            }
                        }
                    }
                    self.session_changed();
                }
                Do::ResetSidebarOrder => {
                    self.sidebar.reset_order();
                    self.save_sidebar();
                }
                Do::MoveTo(g, i, to) => {
                    if g == usize::MAX {
                        self.side_drag = Some(SideDrag::Group(i));
                    } else if to == usize::MAX {
                        self.side_drag = Some(SideDrag::Item { group: g, index: i });
                    } else {
                        let n = self.sidebar.groups.get(to).map(|x| x.items.len()).unwrap_or(0);
                        self.sidebar.move_item((g, i), to, n);
                        self.save_sidebar();
                    }
                }
            }
        }
        // keep each server's group name in step with where it sits (for the Connect dialog)
        let mut changed = false;
        for g in &self.sidebar.groups {
            let name = if g.kind == GroupKind::Custom { g.name.clone() } else { String::new() };
            for it in &g.items {
                if let SItem::Server { fav } = it {
                    if let Some(f) = self.favorites.iter_mut().find(|f| f.id == *fav) {
                        if f.group != name {
                            f.group = name.clone();
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            crate::favorites::save(&self.favorites);
        }
    }

    /// Carries out what happened in a pane (or the toolbar) this frame.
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
                Cmd::Template(path) => self.start_inline_template(idx, path),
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
                    self.pending_rename = None;
                    self.panes[idx].pending_select = None;
                    let shown = self.panes[idx].visible(self.show_hidden(), &self.filters[idx]);
                    let p = &mut self.panes[idx];
                    let Some(name) = p.entries.get(i).map(|e| e.name.clone()) else { continue };
                    if double {
                        if mods.command && p.entries[i].is_dir {
                            let path = vfs::join(&p.path, &name);
                            self.open_path_in_tab(idx, idx, path, None);
                        } else {
                            self.open_entry(idx, &name);
                        }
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
                    self.pending_rename = None;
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
                    let ff = self.settings.folders_first;
                    let p = &mut self.panes[idx];
                    if p.sort == key {
                        p.asc = !p.asc;
                    } else {
                        p.sort = key;
                        p.asc = true;
                    }
                    p.sort_entries(ff);
                }
                Cmd::Group(by) => {
                    let p = &mut self.panes[idx];
                    if p.group_by != by {
                        p.group_by = by;
                        p.collapsed_groups.clear();
                    }
                }
                Cmd::Fold(rel) => {
                    self.active = idx;
                    self.pending_rename = None;
                    self.toggle_fold(idx, &rel);
                }
                Cmd::ToggleGroup(key) => {
                    let p = &mut self.panes[idx];
                    if !p.collapsed_groups.remove(&key) {
                        p.collapsed_groups.insert(key);
                    }
                }
                Cmd::ToggleColumn(col) => {
                    let cols = &mut self.settings.visible_columns;
                    if let Some(pos) = cols.iter().position(|c| *c == col) {
                        if cols.len() > 1 {
                            cols.remove(pos);
                        }
                    } else {
                        cols.push(col);
                        // keep columns in canonical ListColumn::ALL order
                        cols.sort_by_key(|c| ListColumn::ALL.iter().position(|x| x == c).unwrap_or(99));
                    }
                    self.settings_changed();
                }
                Cmd::ResetColumns => {
                    self.settings.visible_columns = ListColumn::default_visible();
                    self.settings.col_widths = [170.0, 80.0, 120.0];
                    self.settings.extra_col_widths.clear();
                    self.settings_changed();
                }
                Cmd::BgClick => {
                    self.active = idx;
                    self.pending_rename = None;
                    self.panes[idx].pending_select = None;
                    self.panes[idx].selected.clear();
                }
                Cmd::Disconnect => self.disconnect(idx),
                Cmd::SelectTab(i) => self.select_tab(idx, i),
                Cmd::CloseTab(i) => self.close_tab(idx, i),
                Cmd::CloseOthers(i) => self.close_other_tabs(idx, i),
                Cmd::PinTab(i) => self.toggle_pin(idx, i),
                Cmd::ReopenClosed(i) => self.reopen_closed_at(i),
                Cmd::NewTab => {
                    self.active = idx;
                    self.new_tab(idx);
                }
                Cmd::StartDrag(name) => {
                    self.pending_rename = None;
                    self.start_drag(idx, &name);
                }
                Cmd::StartMarquee(start) => {
                    self.active = idx;
                    self.pending_rename = None;
                    let keep = self.ctx.input(|i| i.modifiers.command || i.modifiers.shift);
                    let base = if keep { self.panes[idx].selected.clone() } else { BTreeSet::new() };
                    if !keep {
                        self.panes[idx].selected.clear();
                    }
                    self.marquee = Some(Marquee { side: idx, start, base });
                }
                Cmd::ResizeDynamicCol { left, right, dx, name_room } => {
                    let within = |x: f32, lo: f32, hi: f32| x.clamp(lo.min(hi), hi.max(lo));
                    let wr = self.settings.col_width(right);
                    match left {
                        Some(l) => {
                            let wl = self.settings.col_width(l);
                            let dx = within(dx, MIN_COL_W - wl, wr - MIN_COL_W);
                            self.settings.set_col_width(l, wl + dx);
                            self.settings.set_col_width(right, wr - dx);
                        }
                        None => {
                            let dx = within(dx, -(name_room - 0.5).max(0.0), wr - MIN_COL_W);
                            self.settings.set_col_width(right, wr - dx);
                        }
                    }
                    self.settings_changed();
                }
                Cmd::PathNewTab(path, other) => {
                    let to = if other { 1 - idx } else { idx };
                    self.open_path_in_tab(idx, to, path, None);
                }
                Cmd::PathFavorite(path) => self.add_to_favorites(idx, Some(vec![path])),
                Cmd::CopyText(t) => self.ctx.copy_text(t),
                // the terminal opens in the clicked folder
                Cmd::PathTerminal(path) => self.open_terminal(idx, path),
                Cmd::OpenFolderTab(path, other) => {
                    let to = if other { 1 - idx } else { idx };
                    self.open_path_in_tab(idx, to, path, None);
                }
                Cmd::PathNewWindow(path) => self.open_path_in_window(idx, path, None),
                Cmd::TabDrag(uid) => self.tab_drag = Some((idx, uid)),
                Cmd::Back => self.go_back(idx),
                Cmd::Forward => self.go_forward(idx),
                Cmd::PendingRename(name) => {
                    self.active = idx;
                    self.pending_rename = Some((idx, name, std::time::Instant::now()));
                }
                Cmd::CommitInline => self.commit_inline_edit(),
                Cmd::CancelInline => self.cancel_inline_edit(),
            }
        }
    }
}

fn folder_icon(path: &str) -> Ic {
    let home = dirs::home_dir().map(|h| h.to_string_lossy().to_string()).unwrap_or_default();
    match path {
        "/Applications" => Ic::Apps,
        "/" => Ic::Disk,
        p if p == home => Ic::Home,
        p if p == format!("{home}/Desktop") => Ic::Desktop,
        p if p == format!("{home}/Documents") => Ic::Doc,
        p if p == format!("{home}/Downloads") => Ic::Download,
        _ => Ic::Folder,
    }
}

/// One sidebar row: icon, name, an optional hint at the right.
fn side_row(ui: &mut egui::Ui, selected: bool, label: &str, hint: &str, paint_icon: impl FnOnce(&egui::Painter, Pos2)) -> egui::Response {
    side_row_with(ui, selected, label, RowLook { hint, ..Default::default() }, paint_icon)
}

/// The optional parts of a sidebar row.
#[derive(Default)]
struct RowLook<'a> {
    /// Small text at the right end.
    hint: &'a str,
    /// Dimmed text after the name.
    note: &'a str,
    /// How far the row is pushed in.
    indent: f32,
    /// Width kept free at the right end for a button.
    room: f32,
}

fn side_row_with(ui: &mut egui::Ui, selected: bool, label: &str, look: RowLook, paint_icon: impl FnOnce(&egui::Painter, Pos2)) -> egui::Response {
    let RowLook { hint, note, indent, room } = look;
    let pal = crate::theme::palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let pill = rect.shrink2(Vec2::new(10.0, 1.0));
    if selected {
        painter.rect_filled(pill, CornerRadius::same(7), pal.surface_active);
    } else if resp.hovered() || (room > 0.0 && resp.contains_pointer()) {
        painter.rect_filled(pill, CornerRadius::same(7), pal.surface_hover);
    }
    paint_icon(&painter, Pos2::new(rect.left() + indent + 30.0, rect.center().y));
    let right = if hint.is_empty() { rect.right() - 12.0 - room } else { rect.right() - 52.0 - room };
    let clipped = painter.with_clip_rect(Rect::from_x_y_ranges(rect.left()..=right, rect.y_range()));
    let name = clipped.text(
        Pos2::new(rect.left() + indent + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        pal.text,
    );
    if !note.is_empty() {
        let left = name.right() + 6.0;
        let mut job = egui::text::LayoutJob::simple_singleline(note.to_string(), FontId::proportional(10.5), pal.text_dim);
        job.wrap = egui::text::TextWrapping::truncate_at_width((right - left).max(0.0));
        let galley = clipped.layout_job(job);
        // too little room for more than the "…"
        if right - left > 16.0 {
            clipped.galley(Pos2::new(left, rect.center().y + 0.5 - galley.size().y / 2.0), galley, pal.text_dim);
        }
    }
    if !hint.is_empty() {
        painter.text(Pos2::new(rect.right() - 18.0, rect.center().y), Align2::RIGHT_CENTER, hint, FontId::proportional(10.5), pal.text_dim);
    }
    resp
}

// ------------------------------------------------------------------ one pane

#[cfg(test)]
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct Cols {
    name: Rect,
    date: Option<Rect>,
    size: Option<Rect>,
    kind: Option<Rect>,
}

struct ColLayout {
    name: Rect,
    cols: Vec<(ListColumn, Rect)>,
}

const MIN_NAME_W: f32 = 140.0;
const MIN_COL_W: f32 = 50.0;

/// Column widths no narrower than the minimum (and the usual ones in place of nonsense).
#[cfg(test)]
fn col_widths(w: [f32; 3]) -> [f32; 3] {
    let start = [170.0, 80.0, 120.0];
    let mut out = w;
    for i in 0..3 {
        out[i] = if w[i].is_finite() { w[i].max(MIN_COL_W) } else { start[i] };
    }
    out
}

#[cfg(test)]
fn columns(r: Rect, w: [f32; 3]) -> Cols {
    let mut s = Settings::default();
    s.col_widths = col_widths(w);
    let layout = columns_for(r, &[ListColumn::DateModified, ListColumn::Size, ListColumn::Kind], &s);
    let find = |c: ListColumn| layout.cols.iter().find(|(k, _)| *k == c).map(|(_, rect)| *rect);
    Cols { name: layout.name, date: find(ListColumn::DateModified), size: find(ListColumn::Size), kind: find(ListColumn::Kind) }
}

/// Dynamic column rects: Name takes the left, enabled columns pack right-to-left while keeping `MIN_NAME_W`.
fn columns_for(r: Rect, visible: &[ListColumn], settings: &Settings) -> ColLayout {
    let gap = 10.0;
    let name_left = r.left() + 44.0;
    let room = r.right() - 14.0 - name_left;
    let list: Vec<ListColumn> = if visible.is_empty() { ListColumn::default_visible() } else { visible.to_vec() };
    let mut widths: Vec<(ListColumn, f32)> = list.iter().map(|&c| (c, settings.col_width(c))).collect();
    // Always keep Size if present; drop trailing (rightmost) columns first when narrow, then leading ones except Size.
    let total_need = |ws: &[(ListColumn, f32)]| ws.iter().map(|(_, w)| *w + gap).sum::<f32>() + MIN_NAME_W;
    while widths.len() > 1 && total_need(&widths) > room {
        if let Some(pos) = widths.iter().rposition(|(c, _)| *c != ListColumn::Size) {
            widths.remove(pos);
        } else {
            break;
        }
    }
    if widths.len() == 1 && total_need(&widths) > room {
        widths.clear();
    }
    let mut right = r.right() - 14.0;
    let mut cols: Vec<(ListColumn, Rect)> = Vec::with_capacity(widths.len());
    for (col, w) in widths.into_iter().rev() {
        let c = Rect::from_x_y_ranges(right - w..=right, r.y_range());
        right -= w + gap;
        cols.push((col, c));
    }
    cols.reverse();
    let name = Rect::from_x_y_ranges(name_left..=right.max(name_left + 40.0), r.y_range());
    ColLayout { name, cols }
}

fn col_sort_key(col: ListColumn) -> Option<SortKey> {
    match col {
        ListColumn::DateModified => Some(SortKey::Date),
        ListColumn::DateCreated => Some(SortKey::Created),
        ListColumn::Size => Some(SortKey::Size),
        ListColumn::Kind => Some(SortKey::Kind),
        ListColumn::Tags => Some(SortKey::Tags),
        ListColumn::Permissions | ListColumn::Extension => None,
    }
}

fn build_groups(pane: &crate::app::Pane, shown: &[usize], folders_first: bool) -> Vec<(String, usize, Vec<usize>)> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<(u8, String), Vec<usize>> = BTreeMap::new();
    for &i in shown {
        let e = &pane.entries[i];
        let (mut rank, title) = group_label(e, pane.group_by, pane);
        if folders_first && title == "Folders" {
            rank = 0;
        }
        map.entry((rank, title)).or_default().push(i);
    }
    map.into_iter()
        .map(|((_, title), items)| {
            let n = items.len();
            (title, n, items)
        })
        .collect()
}

/// Draws a thumbnail fitted into a `box_size` square around `center`, with a thin frame.
fn paint_thumbnail(painter: &egui::Painter, tex: &egui::TextureHandle, center: Pos2, box_size: f32) {
    let [w, h] = tex.resolution();
    let scale = box_size / (w.max(h).max(1) as f32);
    let r = Rect::from_center_size(center, Vec2::new(w as f32 * scale, h as f32 * scale));
    painter.rect_filled(r.translate(Vec2::new(0.0, 1.0)).expand(0.5), CornerRadius::same(2), Color32::from_black_alpha(28));
    painter.image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0, Color32::from_black_alpha(36)), StrokeKind::Inside);
}

/// Where the files of a pane come from, for thumbnails.
pub(crate) enum ThumbPlace<'a> {
    /// Files on this Mac, or on a mounted share whose folder is at this path on this Mac.
    Local(Option<PathBuf>),
    Server { pane: &'a crate::app::Pane, key: String, max_size: u64 },
}

impl ThumbPlace<'_> {
    /// The thumbnail of a file in pane `p`, when ready; asks for it otherwise.
    fn thumbnail(&self, ctx: &egui::Context, p: &crate::app::Pane, e: &Entry) -> Option<egui::TextureHandle> {
        if !crate::thumbs::wants(&e.name) {
            return None;
        }
        match self {
            ThumbPlace::Local(dir) => {
                let path = match dir {
                    Some(d) => d.join(&e.name),
                    None => PathBuf::from(vfs::join(&p.path, &e.name)),
                };
                let key = crate::thumbs::key("local", &path.to_string_lossy(), e.size, e.modified);
                crate::thumbs::get(ctx, &key, || Some(crate::thumbs::Source::Local(path)))
            }
            ThumbPlace::Server { pane, key: server_key, max_size } => {
                // a link's listed size is the link's, not the file's
                if e.link || e.size.is_none_or(|s| s > *max_size) {
                    return None;
                }
                let path = vfs::join(&p.path, &e.name);
                let key = crate::thumbs::key(server_key, &path, e.size, e.modified);
                crate::thumbs::get(ctx, &key, || {
                    let mut server = pane.server.clone()?;
                    server.password = pane.secret.clone();
                    Some(crate::thumbs::Source::Remote { server: Box::new(server), server_key: server_key.clone(), path, max_size: *max_size })
                })
            }
        }
    }
}

impl App {
    /// How pane `idx` gets thumbnails, or None when it shows none (now).
    pub(crate) fn thumb_place(&self, idx: usize, ctx: &egui::Context) -> Option<ThumbPlace<'_>> {
        if !self.settings.thumbnails {
            return None;
        }
        let p = &self.panes[idx];
        match p.protocol {
            None => Some(ThumbPlace::Local(None)),
            Some(crate::favorites::Protocol::Smb) => {
                // where the share's folder is mounted, worked out once per folder; never wait
                // on a connection a transfer is using (the next frame asks again)
                // (a miss is asked again after a while: the share may come back)
                let id = egui::Id::unique(("thumb-mount", p.uid, p.path.as_str()));
                let now = ctx.input(|i| i.time);
                let dir = match ctx.data(|d| d.get_temp::<(Option<PathBuf>, f64)>(id)) {
                    Some((Some(dir), _)) => Some(dir),
                    Some((None, at)) if now - at < 10.0 => None,
                    _ => {
                        let dir = p.conn.try_lock().ok()?.local_path(&p.path);
                        ctx.data_mut(|d| d.insert_temp(id, (dir.clone(), now)));
                        dir
                    }
                };
                dir.map(|d| ThumbPlace::Local(Some(d)))
            }
            Some(proto) => {
                if !self.settings.remote_thumbnails {
                    return None;
                }
                let s = p.server.as_ref()?;
                let port = if s.port == 0 { proto.default_port() } else { s.port };
                let key = format!("{proto:?}://{}@{}:{port}/{}", s.username, s.host.trim().to_ascii_lowercase(), s.path.trim());
                Some(ThumbPlace::Server { pane: p, key, max_size: self.settings.remote_thumb_max_mb as u64 * 1024 * 1024 })
            }
        }
    }
}

fn paint_entry_file_icon(painter: &egui::Painter, tex: Option<&egui::TextureHandle>, center: Pos2, size: f32, name: &str) {
    if let Some(t) = tex {
        crate::file_icons::paint(painter, t, center, size, name);
    } else if size > 24.0 {
        paint_file_big(painter, center, name);
    } else {
        paint_file(painter, center);
    }
}

fn paint_inline_edit(ui: &mut egui::Ui, rect: Rect, edit: &mut InlineEdit, cmds: &mut Vec<Cmd>) {
    let pal = crate::theme::palette();
    let box_rect = rect.shrink2(Vec2::new(0.0, 1.0));
    ui.painter().rect(
        box_rect,
        CornerRadius::same(4),
        pal.input_bg,
        Stroke::new(1.5, pal.accent),
        StrokeKind::Inside,
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("inline-edit", edit.side, edit.dir.as_str()))
            .max_rect(box_rect.shrink2(Vec2::new(4.0, 1.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let mut out = egui::TextEdit::singleline(&mut edit.text)
        .frame(egui::Frame::NONE)
        .font(FontId::proportional(13.0))
        .text_color(pal.text)
        .desired_width((box_rect.width() - 8.0).max(40.0))
        .show(&mut child);
    if edit.init {
        edit.init = false;
        out.response.request_focus();
        let stem_len = match &edit.kind {
            InlineKind::Rename { is_dir: false, .. } | InlineKind::NewFile => {
                if let Some((stem, _)) = edit.text.rsplit_once('.') {
                    if !stem.is_empty() { stem.chars().count() } else { edit.text.chars().count() }
                } else {
                    edit.text.chars().count()
                }
            }
            _ => edit.text.chars().count(),
        };
        out.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(stem_len),
        )));
        out.state.store(ui.ctx(), out.response.id);
    } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        cmds.push(Cmd::CancelInline);
    } else if ui.input(|i| i.key_pressed(egui::Key::Enter)) || out.response.lost_focus() {
        cmds.push(Cmd::CommitInline);
    }
}

fn columns_menu(ui: &mut egui::Ui, visible_cols: &[ListColumn], cmds: &mut Vec<Cmd>) {
    let pal = crate::theme::palette();
    ui.set_min_width(170.0);
    ui.label(egui::RichText::new("Columns").size(11.0).color(pal.text_dim));
    for col in ListColumn::ALL {
        let mut on = visible_cols.contains(&col);
        if ui.checkbox(&mut on, col.title()).clicked() {
            cmds.push(Cmd::ToggleColumn(col));
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Reset Default Columns").clicked() {
        cmds.push(Cmd::ResetColumns);
        ui.close();
    }
}

impl App {
    fn tab_strip(&mut self, ui: &mut egui::Ui, idx: usize, bar: Rect, cmds: &mut Vec<Cmd>) {
        let pal = crate::theme::palette();
        let is_active = self.active == idx;
        let painter = ui.painter_at(bar);
        let strip_bg = if !self.settings.single_pane && !is_active { pal.tab_bar_inactive } else { pal.tab_bar };
        painter.rect_filled(bar, CornerRadius::ZERO, strip_bg);
        painter.line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, pal.line));
        let side = &self.panes.sides[idx];
        let blank = side.tabs.len() == 1 && side.tabs[0].blank;
        let n = if blank { 0 } else { side.tabs.len() };
        let plus_w = 30.0;
        let pinned_count = side.tabs.iter().take(n).filter(|t| t.pinned).count();
        let avail = bar.width() - plus_w;
        // Pinned tabs keep full width alongside normal tabs so titles stay legible
        let w = if n > 0 { (avail / n as f32).clamp(70.0, 10_000.0) } else { 0.0 };
        let mut x = bar.left();
        let mut slots: Vec<(usize, usize, Rect)> = Vec::new();
        for (i, t) in side.tabs.iter().enumerate().take(n) {
            let tab = Rect::from_min_size(Pos2::new(x, bar.top()), Vec2::new(w, bar.height() - 1.0));
            x += w;
            if tab.left() > bar.right() - plus_w {
                break;
            }
            let current = i == side.cur;
            let tab_hovered = ui.rect_contains_pointer(tab);
            let resp = ui.interact(tab, ui.scope_id().with(("tab", idx, t.uid)), Sense::click_and_drag());
            slots.push((idx, i, tab));
            if resp.drag_started() {
                cmds.push(Cmd::TabDrag(t.uid));
            }
            let dragged = self.tab_drag.map(|(_, u)| u == t.uid).unwrap_or(false);
            let server_col = t.server.as_ref().and_then(|s| s.accent_color());
            let base_fill = if dragged {
                pal.surface_active
            } else if current {
                if !self.settings.single_pane && !is_active { pal.tab_cur_inactive } else { pal.tab_cur }
            } else if tab_hovered {
                pal.tab_hover
            } else {
                strip_bg
            };
            let fill = match server_col {
                Some(sc) if !dragged => blend_color(base_fill, sc, if current { 0.16 } else { 0.09 }),
                _ => base_fill,
            };
            painter.rect_filled(tab, CornerRadius::ZERO, fill);
            if let Some(sc) = server_col {
                painter.rect_filled(Rect::from_min_size(tab.min, Vec2::new(tab.width(), 2.5)), CornerRadius::ZERO, sc);
            }
            if i + 1 < n {
                let pin_boundary = pinned_count > 0 && i + 1 == pinned_count;
                if pin_boundary {
                    painter.line_segment([tab.right_top() + Vec2::new(0.0, 4.0), tab.right_bottom() - Vec2::new(0.0, 4.0)], Stroke::new(1.5, pal.divider));
                } else if !current && i + 1 != side.cur {
                    painter.line_segment([tab.right_top() + Vec2::new(0.0, 6.0), tab.right_bottom() - Vec2::new(0.0, 6.0)], Stroke::new(1.0, pal.line));
                }
            }
            if current && is_active {
                let line_col = server_col.unwrap_or(pal.accent);
                painter.line_segment([tab.left_bottom() + Vec2::new(0.0, -1.0), tab.right_bottom() + Vec2::new(0.0, -1.0)], Stroke::new(2.0, line_col));
            }
            // Title centred with its icon; pinned tabs show a pin badge on the left, unpinned show close button
            let name = t.tab_name();
            let font = FontId::proportional(12.0);
            let tw_text = ui.fonts_mut(|f| f.layout_no_wrap(name.clone(), font.clone(), pal.text).size().x);
            let max_text = (tab.width() - 64.0).max(20.0);
            let shown_w = tw_text.min(max_text);
            let start = tab.center().x - (shown_w + 22.0) / 2.0;
            let ic = Pos2::new(start + 8.0, tab.center().y);
            match t.protocol {
                Some(pr) => paint_badge(&painter, ic + Vec2::new(4.0, 0.0), pr.badge(), server_col.unwrap_or_else(|| pr.color())),
                None => paint_folder(&painter, ic, false),
            }
            let text_left = start + if t.protocol.is_some() { 30.0 } else { 22.0 };
            let tr = Rect::from_x_y_ranges(text_left..=(text_left + max_text), tab.y_range());
            painter.with_clip_rect(tr).text(Pos2::new(text_left, tab.center().y), Align2::LEFT_CENTER, &name, font, if current { pal.text } else { pal.text_dim });
            let mut close_clicked = false;
            let mut eject_clicked = false;
            if t.pinned {
                let pin_c = Pos2::new(tab.left() + 14.0, tab.center().y);
                icon(&painter, pin_c, Ic::Pin, if current { server_col.unwrap_or(pal.accent) } else { pal.text_dim });
            } else if tab_hovered || current {
                let close_rect = Rect::from_center_size(Pos2::new(tab.left() + 14.0, tab.center().y), Vec2::splat(16.0));
                let cr = ui.interact(close_rect, ui.scope_id().with(("tab-close", idx, t.uid)), Sense::click()).on_hover_text(format!("Close Tab  {}", self.shortcut(Action::CloseTab)));
                if cr.hovered() {
                    painter.rect_filled(close_rect, CornerRadius::same(4), pal.surface_active);
                }
                painter.text(close_rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), pal.text_dim);
                if cr.clicked() {
                    close_clicked = true;
                    cmds.push(Cmd::CloseTab(i));
                }
            }
            if t.is_remote() && current {
                let b = Rect::from_center_size(Pos2::new(tab.right() - 14.0, tab.center().y), Vec2::splat(18.0));
                let r = ui.interact(b, ui.scope_id().with(("eject", idx, t.uid)), Sense::click()).on_hover_text(format!("Disconnect  {}", self.shortcut(Action::Disconnect)));
                if r.hovered() {
                    painter.rect_filled(b, CornerRadius::same(4), pal.surface_hover);
                }
                painter.text(b.center(), Align2::CENTER_CENTER, "⏏", FontId::proportional(12.0), pal.text_dim);
                if r.clicked() {
                    eject_clicked = true;
                    cmds.push(Cmd::Disconnect);
                }
            }
            let resp = resp.on_hover_text(format!("{}{}", if t.pinned { "📌 " } else { "" }, if t.is_remote() { format!("{} · {}", t.title, t.path) } else { display_path(&t.path) }));
            if resp.clicked() && !close_clicked && !eject_clicked {
                cmds.push(Cmd::SelectTab(i));
            }
            if resp.middle_clicked() && !t.pinned {
                cmds.push(Cmd::CloseTab(i));
            }
            resp.context_menu(|ui| {
                if ui.button("New Tab").clicked() {
                    cmds.push(Cmd::NewTab);
                    ui.close();
                }
                if ui.add_enabled(!self.closed.is_empty(), egui::Button::new("Reopen Closed Tab").shortcut_text(self.shortcut(Action::ReopenTab))).clicked() {
                    cmds.push(Cmd::Act(Action::ReopenTab));
                    ui.close();
                }
                if !self.closed.is_empty() {
                    ui.menu_button("Recently Closed", |ui| {
                        for (ci, ct) in self.closed.iter().enumerate().rev().take(10) {
                            let label = match &ct.server {
                                Some(s) => format!("{} — {}", s.display_name(), ct.path),
                                None => display_path(&ct.path),
                            };
                            if ui.button(label).clicked() {
                                cmds.push(Cmd::ReopenClosed(ci));
                                ui.close();
                            }
                        }
                    });
                }
                ui.separator();
                if ui.button(if t.pinned { "Unpin Tab" } else { "Pin Tab" }).clicked() {
                    cmds.push(Cmd::PinTab(i));
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(!t.pinned, egui::Button::new("Close Tab")).clicked() {
                    cmds.push(Cmd::CloseTab(i));
                    ui.close();
                }
                if ui.add_enabled(n > 1, egui::Button::new("Close Other Tabs")).clicked() {
                    cmds.push(Cmd::CloseOthers(i));
                    ui.close();
                }
                if ui.button("Close All Tabs").clicked() {
                    cmds.push(Cmd::Act(Action::CloseAllTabs));
                    ui.close();
                }
            });
        }
        let plus = Rect::from_center_size(Pos2::new(bar.right() - plus_w / 2.0, bar.center().y), Vec2::splat(22.0));
        let pr = ui.interact(plus, ui.scope_id().with(("tab-plus", idx)), Sense::click()).on_hover_text(format!("New Tab  {}", self.shortcut(Action::NewTab)));
        if pr.hovered() {
            painter.rect_filled(plus, CornerRadius::same(5), pal.surface_active);
        }
        painter.text(plus.center(), Align2::CENTER_CENTER, "+", FontId::proportional(17.0), pal.text_dim);
        if pr.clicked() {
            cmds.push(Cmd::NewTab);
        }
        self.tab_slots.extend(slots);
        self.tab_bars.push((idx, bar));
    }

    /// The path bar, at the top of the pane. Right-click a folder for more; drop items on a
    /// folder to move them there.
    fn path_bar(&self, ui: &mut egui::Ui, idx: usize, path_rect: Rect, cmds: &mut Vec<Cmd>, targets: &mut Vec<(Rect, DropTarget)>) {
        let pal = crate::theme::palette();
        let p = &self.panes[idx];
        let is_active = self.active == idx;
        let path_bg = if !self.settings.single_pane && !is_active { pal.path_bg_inactive } else { pal.path_bg };
        let painter = ui.painter_at(path_rect);
        painter.rect_filled(path_rect, CornerRadius::ZERO, path_bg);
        painter.line_segment([path_rect.left_bottom(), path_rect.right_bottom()], Stroke::new(1.0, pal.line));
        if p.blank {
            return;
        }
        let mut crumbs: Vec<(String, String)> = Vec::new();
        let root_label = if p.is_remote() { p.title.clone() } else { "Macintosh HD".into() };
        crumbs.push((root_label, "/".into()));
        let mut acc = String::new();
        for seg in p.path.split('/').filter(|s| !s.is_empty()) {
            acc.push('/');
            acc.push_str(seg);
            crumbs.push((seg.to_string(), acc.clone()));
        }
        let font = FontId::proportional(11.5);
        let widths: Vec<f32> = crumbs.iter().map(|(s, _)| ui.fonts_mut(|f| f.layout_no_wrap(s.clone(), font.clone(), pal.text).size().x) + 38.0).collect();
        // the filter box shows the active pane's filter: the other pane tells of its own here
        let filter = self.filters[idx].trim();
        let mut filter_w = 0.0;
        if !is_active && !filter.is_empty() {
            let mut job = egui::text::LayoutJob::simple_singleline(format!("Filter: {filter}"), font.clone(), pal.text);
            job.wrap = egui::text::TextWrapping::truncate_at_width((path_rect.width() * 0.35).max(40.0));
            let text = ui.fonts_mut(|f| f.layout_job(job));
            let chip = Rect::from_min_max(Pos2::new(path_rect.right() - text.size().x - 22.0, path_rect.top() + 4.0), path_rect.right_bottom() - Vec2::new(6.0, 4.0));
            #[cfg(test)]
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("test-filter-tag").with(idx), chip));
            painter.rect_filled(chip, CornerRadius::same(5), pal.accent.gamma_multiply(0.18));
            painter.galley(chip.center() - text.size() / 2.0, text, pal.text);
            filter_w = chip.width() + 6.0;
        }
        // keep the end visible when the path is long
        let mut start = 0;
        let avail = path_rect.width() - 30.0 - filter_w;
        while start + 1 < crumbs.len() && widths[start..].iter().sum::<f32>() > avail {
            start += 1;
        }
        let path_end = path_rect.right() - filter_w;
        let painter = painter.with_clip_rect(path_rect.with_max_x(path_end));
        let mut x = path_rect.left() + 10.0;
        if start > 0 {
            painter.text(Pos2::new(x, path_rect.center().y), Align2::LEFT_CENTER, "…  ›", font.clone(), pal.text_dim);
            x += 26.0;
        }
        let remote = p.is_remote();
        for (i, (label, path)) in crumbs.iter().enumerate().skip(start) {
            let w = widths[i] - 38.0;
            let r = Rect::from_min_size(Pos2::new(x - 4.0, path_rect.top() + 3.0), Vec2::new(w + 26.0, path_rect.height() - 6.0));
            let r = r.with_max_x(r.right().min(path_end));
            let resp = ui.interact(r, ui.scope_id().with(("crumb", idx, i)), Sense::click());
            let target = DropTarget::Folder { side: idx, path: path.clone() };
            let over = self.drag.is_some() && self.drop_hover.as_ref() == Some(&target);
            if over {
                painter.rect_filled(r, CornerRadius::same(5), pal.accent.gamma_multiply(0.18));
                painter.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
            } else if resp.hovered() {
                painter.rect_filled(r, CornerRadius::same(5), pal.surface_hover);
            }
            targets.push((r, target));
            let c = Pos2::new(x + 7.0, path_rect.center().y);
            if i == 0 && !remote {
                icon(&painter, c, Ic::Disk, pal.text_dim);
            } else if i == 0 {
                let server_col = p.server.as_ref().and_then(|s| s.accent_color());
                icon(&painter, c, Ic::Globe, server_col.unwrap_or(pal.text_dim));
            } else {
                let k = 0.75;
                paint_folder_sized(&painter, c, k, false);
            }
            let last = i == crumbs.len() - 1;
            painter.text(Pos2::new(x + 18.0, path_rect.center().y), Align2::LEFT_CENTER, label, font.clone(), if last { pal.text } else { pal.head_text });
            if resp.clicked() {
                cmds.push(Cmd::Nav(path.clone()));
            }
            resp.context_menu(|ui| {
                ui.set_min_width(200.0);
                if ui.button("Open in New Tab").clicked() {
                    cmds.push(Cmd::PathNewTab(path.clone(), false));
                    ui.close();
                }
                if ui.add_enabled(!p.connecting(), egui::Button::new("Open in New Window")).clicked() {
                    cmds.push(Cmd::PathNewWindow(path.clone()));
                    ui.close();
                }
                if ui.button("Open in Other Pane").clicked() {
                    cmds.push(Cmd::PathNewTab(path.clone(), true));
                    ui.close();
                }
                ui.separator();
                if ui.button("Add to Favorites").clicked() {
                    cmds.push(Cmd::PathFavorite(path.clone()));
                    ui.close();
                }
                if ui.button("Copy Path").clicked() {
                    cmds.push(Cmd::CopyText(path.clone()));
                    ui.close();
                }
                if (!remote || p.protocol == Some(crate::favorites::Protocol::Sftp)) && ui.button("Open in Terminal").clicked() {
                    cmds.push(Cmd::PathTerminal(path.clone()));
                    ui.close();
                }
            });
            x += w + 20.0;
            if !last {
                painter.text(Pos2::new(x + 4.0, path_rect.center().y), Align2::CENTER_CENTER, "›", font.clone(), pal.text_dim);
            }
            x += 14.0;
        }
    }

    /// Spinner, error or "empty" text in place of the list. True when shown.
    fn pane_placeholder(&self, child: &mut egui::Ui, idx: usize, shown_empty: bool) -> bool {
        let pal = crate::theme::palette();
        let p = &self.panes[idx];
        let has_draft = self
            .inline_edit
            .as_ref()
            .map(|e| e.side == idx && e.dir == p.path && matches!(e.kind, InlineKind::NewFolder | InlineKind::NewFile))
            .unwrap_or(false);
        let busy_empty = p.loading.is_some() && (p.entries.is_empty() || p.error.is_some());
        if busy_empty {
            child.add_space(40.0);
            child.vertical_centered(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new(p.loading.clone().unwrap_or_default()).color(pal.text_dim));
            });
            true
        } else if let Some(err) = &p.error {
            child.add_space(40.0);
            child.vertical_centered(|ui| {
                ui.label(egui::RichText::new("⚠").size(26.0).color(pal.warning));
                ui.add(egui::Label::new(egui::RichText::new(err).color(pal.text)).wrap());
            });
            true
        } else if shown_empty && !has_draft && p.loading.is_none() {
            child.add_space(40.0);
            child.vertical_centered(|ui| {
                let msg = if self.filters[idx].trim().is_empty() { "This folder is empty" } else { "Nothing matches the filter" };
                ui.label(egui::RichText::new(msg).color(pal.text_dim));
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
        let pal = crate::theme::palette();
        let full = ui.max_rect();
        let mut cmds: Vec<Cmd> = Vec::new();
        let pane_bg = if !self.settings.single_pane && self.active != idx { pal.list_bg_inactive } else { pal.list_bg };
        ui.painter().rect_filled(full, CornerRadius::ZERO, pane_bg);
        let tab_rect = Rect::from_min_size(full.min, Vec2::new(full.width(), TAB_H));
        self.tab_strip(ui, idx, tab_rect, &mut cmds);
        let path_rect = Rect::from_min_size(Pos2::new(full.left(), tab_rect.bottom()), Vec2::new(full.width(), PATHBAR_H));
        let mut crumb_targets = Vec::new();
        self.path_bar(ui, idx, path_rect, &mut cmds, &mut crumb_targets);
        let body = Rect::from_min_max(Pos2::new(full.left(), path_rect.bottom()), full.max);
        if self.panes[idx].blank {
            self.empty_panel(ui, idx, body, &mut cmds);
        } else {
            self.drop_targets.push((full, DropTarget::Pane(idx)));
            self.drop_targets.extend(crumb_targets);
            // folders unfold only in an ungrouped List view, with the setting on
            if !self.folding(idx) {
                self.panes[idx].fold_all();
            }
            // a rename of a row that was folded away ends
            if let Some(InlineEdit { side, kind: InlineKind::Rename { old, .. }, .. }) = &self.inline_edit {
                if *side == idx && !self.panes[idx].entries.iter().any(|e| &e.name == old) {
                    self.inline_edit = None;
                }
            }
            match self.panes[idx].view {
                ViewMode::List => self.list_view(ui, idx, body, &mut cmds),
                ViewMode::Icons => self.icon_view(ui, idx, body, &mut cmds),
                ViewMode::Columns => self.column_view(ui, idx, body, &mut cmds),
            }
            // dragged items are over this pane: outline it
            if self.drag.is_some() && self.drop_hover == Some(DropTarget::Pane(idx)) && self.drag.as_ref().map(|d| d.side != idx || d.dir != self.panes[idx].path).unwrap_or(false) {
                ui.painter().rect_stroke(body.shrink(2.0), CornerRadius::same(6), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
            }
        }
        if ui.rect_contains_pointer(full) {
            if ui.input(|i| i.pointer.any_pressed()) {
                self.active = idx;
            }
            self.hover_pane = Some(idx);
            // two fingers swiped sideways on the trackpad: right goes back, left goes forward
            let events: Vec<(egui::TouchPhase, Vec2)> = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::MouseWheel { delta, phase, source: egui::MouseWheelSource::Trackpad, .. } => Some((*phase, *delta)),
                        _ => None,
                    })
                    .collect()
            });
            for (phase, d) in events {
                let s = &mut self.swipe[idx];
                match phase {
                    egui::TouchPhase::Start => *s = (0.0, false),
                    egui::TouchPhase::End | egui::TouchPhase::Cancel => *s = (0.0, false),
                    egui::TouchPhase::Move => {
                        if d.x.abs() > d.y.abs() * 1.5 {
                            s.0 += d.x;
                        } else if d.y.abs() > 2.0 {
                            s.0 = 0.0;
                        }
                        if !s.1 && s.0.abs() > 110.0 {
                            s.1 = true;
                            cmds.push(if s.0 > 0.0 { Cmd::Back } else { Cmd::Forward });
                        }
                    }
                }
            }
        }
        self.apply(cmds, idx);
    }

    /// A pane with every tab closed.
    fn empty_panel(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let pal = crate::theme::palette();
        ui.painter().rect_filled(body, CornerRadius::ZERO, pal.list_bg_inactive);
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("empty", idx)).max_rect(body).layout(egui::Layout::top_down(egui::Align::Center)));
        child.add_space((body.height() / 2.0 - 70.0).max(20.0));
        icon(child.painter(), Pos2::new(body.center().x, child.cursor().top() + 14.0), Ic::Folder, pal.text_dim);
        child.add_space(34.0);
        child.label(egui::RichText::new("No Tabs Open").size(15.0).color(pal.text));
        child.label(egui::RichText::new("Choose a place in the sidebar, or:").size(12.0).color(pal.text_dim));
        child.add_space(8.0);
        child.horizontal(|ui| {
            let w = 260.0;
            ui.add_space(((body.width() - w) / 2.0).max(0.0));
            if ui.button(format!("New Tab  {}", self.shortcut(Action::NewTab))).clicked() {
                cmds.push(Cmd::NewTab);
            }
            if ui.button("Connect to Server…").clicked() {
                self.active = idx;
                cmds.push(Cmd::Act(Action::Connect));
            }
        });
        if !self.closed.is_empty() {
            child.add_space(4.0);
            if child.button(format!("Reopen Closed Tab  {}", self.shortcut(Action::ReopenTab))).clicked() {
                cmds.push(Cmd::Act(Action::ReopenTab));
            }
        }
    }

    fn list_view(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let pal = crate::theme::palette();
        let is_active = self.active == idx;
        let head = Rect::from_min_size(body.min, Vec2::new(body.width(), HEAD_H));
        let pane_bg = if !self.settings.single_pane && !is_active { pal.list_bg_inactive } else { pal.list_bg };
        let alt_bg = if !self.settings.single_pane && !is_active { pal.row_alt_inactive } else { pal.row_alt };
        let visible_cols = self.settings.visible_columns.clone();
        {
            let p = &self.panes[idx];
            let painter = ui.painter_at(head);
            painter.rect_filled(head, CornerRadius::ZERO, pane_bg);
            painter.line_segment([head.left_bottom() + Vec2::new(8.0, 0.0), head.right_bottom() - Vec2::new(8.0, 0.0)], Stroke::new(1.0, pal.line));
            let layout = columns_for(head, &visible_cols, &self.settings);

            // Header background registered first so individual column headers take priority on clicks
            let head_bg = ui.interact(head, ui.scope_id().with(("head-menu", idx)), Sense::click());
            head_bg.context_menu(|ui| columns_menu(ui, &visible_cols, cmds));

            // Name column header
            {
                let r = layout.name;
                let resp = ui.interact(r.expand2(Vec2::new(4.0, 0.0)), ui.scope_id().with(("head", idx, "Name")), Sense::click());
                let on = p.sort == SortKey::Name;
                let font = FontId::proportional(11.5);
                let tw = ui.fonts_mut(|f| f.layout_no_wrap("Name".to_string(), font.clone(), pal.text).size().x);
                painter.text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, "Name", font, if on { pal.text } else { pal.head_text });
                if on {
                    sort_arrow(&painter, Pos2::new(r.left() + tw + 10.0, r.center().y), p.asc, pal.head_text);
                }
                if resp.clicked() {
                    cmds.push(Cmd::Sort(SortKey::Name));
                }
                resp.context_menu(|ui| columns_menu(ui, &visible_cols, cmds));
            }

            // Dynamic optional column headers
            for (ci, (col, r)) in layout.cols.iter().enumerate() {
                let label = col.title();
                let resp = ui.interact(r.expand2(Vec2::new(4.0, 0.0)), ui.scope_id().with(("head", idx, label)), Sense::click());
                let sk = col_sort_key(*col);
                let on = sk.map(|k| k == p.sort).unwrap_or(false);
                let font = FontId::proportional(11.5);
                let tw = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), font.clone(), pal.text).size().x);
                let (pos, al, arrow_x) = if col.right_align() {
                    (Pos2::new(r.right(), r.center().y), Align2::RIGHT_CENTER, r.right() - tw - 10.0)
                } else {
                    (Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, r.left() + tw + 10.0)
                };
                painter.text(pos, al, label, font, if on { pal.text } else { pal.head_text });
                if on {
                    sort_arrow(&painter, Pos2::new(arrow_x, r.center().y), p.asc, pal.head_text);
                }
                if resp.clicked() {
                    if let Some(k) = sk {
                        cmds.push(Cmd::Sort(k));
                    }
                }
                resp.context_menu(|ui| columns_menu(ui, &visible_cols, cmds));
                let x = r.left() - 5.0;
                painter.line_segment([Pos2::new(x, r.top() + 6.0), Pos2::new(x, r.bottom() - 6.0)], Stroke::new(1.0, pal.line));
                let handle = Rect::from_x_y_ranges(x - 5.0..=x + 5.0, r.y_range());
                let h = ui.interact(handle, ui.scope_id().with(("resize", idx, label)), Sense::drag());
                if h.hovered() || h.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
                }
                if h.dragged() {
                    if let Some(pt) = ui.ctx().pointer_latest_pos() {
                        let dx = pt.x - x;
                        if dx.abs() >= 0.5 {
                            let left_col = if ci > 0 { Some(layout.cols[ci - 1].0) } else { None };
                            let name_room = layout.name.width() - MIN_NAME_W;
                            cmds.push(Cmd::ResizeDynamicCol { left: left_col, right: *col, dx, name_room });
                        }
                    }
                }
            }
        }

        let shown = self.panes[idx].visible(self.show_hidden(), &self.filters[idx]);
        let inline_here = self.inline_edit.as_ref().map(|e| e.side == idx && e.dir == self.panes[idx].path).unwrap_or(false);
        let draft_kind = self
            .inline_edit
            .as_ref()
            .filter(|e| e.side == idx && e.dir == self.panes[idx].path && matches!(e.kind, InlineKind::NewFolder | InlineKind::NewFile))
            .map(|e| e.kind.clone());

        #[derive(Clone)]
        enum ListRow {
            Header { key: String, count: usize, collapsed: bool },
            Draft,
            Item { entry_idx: usize, stripe: usize },
        }
        let mut rows: Vec<ListRow> = if self.panes[idx].group_by == GroupBy::None {
            shown.iter().enumerate().map(|(s, &i)| ListRow::Item { entry_idx: i, stripe: s }).collect()
        } else {
            let p = &self.panes[idx];
            let groups = build_groups(p, &shown, self.settings.folders_first);
            let mut out = Vec::new();
            for (title, count, items) in groups {
                let collapsed = p.collapsed_groups.contains(&title);
                out.push(ListRow::Header { key: title, count, collapsed });
                if !collapsed {
                    for (s, i) in items.into_iter().enumerate() {
                        out.push(ListRow::Item { entry_idx: i, stripe: s });
                    }
                }
            }
            out
        };
        if let Some(dk) = draft_kind {
            let at = if dk == InlineKind::NewFolder || !self.settings.folders_first {
                0
            } else {
                rows.iter()
                    .position(|r| matches!(r, ListRow::Item { entry_idx, .. } if !self.panes[idx].entries[*entry_idx].is_dir && self.panes[idx].entries[*entry_idx].depth() == 0))
                    .unwrap_or(rows.len())
            };
            rows.insert(at.min(rows.len()), ListRow::Draft);
        }

        let (list_rect, more) = split_more(Rect::from_min_max(Pos2::new(body.left(), head.bottom()), body.max), rows.len(), ROW_H);
        let bg = ui.interact(list_rect, ui.scope_id().with(("pane-bg", idx)), Sense::click_and_drag());
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("list-ui", idx)).max_rect(list_rect).layout(egui::Layout::top_down(egui::Align::Min)));
        child.set_clip_rect(list_rect);
        let placeholder = self.pane_placeholder(&mut child, idx, shown.is_empty());
        let off_id = ui.scope_id().with(("list-offset", idx));
        let prev_off = ui.ctx().data(|d| d.get_temp::<f32>(off_id)).unwrap_or(0.0);
        let mut off = prev_off;
        let marquee_here = self.marquee.as_ref().map(|m| m.side == idx).unwrap_or(false);
        let pointer = ui.ctx().pointer_latest_pos();
        if !placeholder && !rows.is_empty() {
            let inline_scroll_to = if inline_here {
                self.inline_edit.as_ref().filter(|e| e.init).and_then(|ed| match &ed.kind {
                    InlineKind::NewFolder | InlineKind::NewFile => rows.iter().position(|r| matches!(r, ListRow::Draft)),
                    InlineKind::Rename { old, .. } => {
                        rows.iter().position(|r| matches!(r, ListRow::Item { entry_idx, .. } if self.panes[idx].entries[*entry_idx].name == *old))
                    }
                })
            } else {
                None
            };
            let scroll_to = inline_scroll_to.or_else(|| {
                if self.panes[idx].scroll_to_cursor {
                    self.panes[idx].cursor.and_then(|c| rows.iter().position(|r| matches!(r, ListRow::Item { entry_idx, .. } if *entry_idx == c)))
                } else {
                    None
                }
            });
            self.panes[idx].scroll_to_cursor = false;
            let mut sa = egui::ScrollArea::vertical().id_salt(("list", idx)).auto_shrink([false, false]);
            if let Some(pos) = scroll_to {
                let y = pos as f32 * ROW_H;
                let h = (list_rect.height() - ROW_H).max(0.0);
                if y < prev_off {
                    sa = sa.vertical_scroll_offset(y);
                } else if y > prev_off + h {
                    if inline_scroll_to.is_some() {
                        sa = sa.vertical_scroll_offset((y - h * 0.5).max(0.0));
                    } else {
                        sa = sa.vertical_scroll_offset(y - h);
                    }
                }
            } else if marquee_here {
                if let Some(pt) = pointer {
                    let max = (rows.len() as f32 * ROW_H - list_rect.height()).max(0.0);
                    let step = if pt.y < list_rect.top() { -(list_rect.top() - pt.y).min(40.0) } else if pt.y > list_rect.bottom() { (pt.y - list_rect.bottom()).min(40.0) } else { 0.0 };
                    if step != 0.0 {
                        sa = sa.vertical_scroll_offset((prev_off + step / 2.0).clamp(0.0, max));
                        ui.ctx().request_repaint();
                    }
                }
            }
            let mut inline = if inline_here { self.inline_edit.take() } else { None };
            let app: &App = self;
            let p = &app.panes[idx];
            let local_like = p.local_like();
            let sel_color = if is_active { pal.sel_active } else { pal.sel_inactive };
            // the items being dragged, by path (they can come from unfolded folders)
            let dragging_here: BTreeSet<String> = app.drag.as_ref().filter(|d| d.side == idx).map(|d| d.items.iter().map(|i| i.path.clone()).collect()).unwrap_or_default();
            let mut targets: Vec<(Rect, DropTarget)> = Vec::new();
            let tex = app.file_icons.as_ref();
            // disclosure triangles: rows move right to make room, and by one step per level
            let folding = app.folding(idx);
            let fold_w = if folding { 14.0 } else { 0.0 };
            // before show_rows: it adds the spacing to the row height it works with
            child.spacing_mut().item_spacing.y = 0.0;
            let out = sa.show_rows(&mut child, ROW_H, rows.len(), |ui, range| {
                for r_idx in range {
                    match &rows[r_idx] {
                        ListRow::Header { key, count, collapsed } => {
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click());
                            let painter = ui.painter();
                            let pill = rect.shrink2(Vec2::new(8.0, 1.0));
                            if resp.hovered() {
                                painter.rect_filled(pill, CornerRadius::same(4), pal.surface_hover.gamma_multiply(0.65));
                            }
                            chevron(painter, Pos2::new(rect.left() + 18.0, rect.center().y), !*collapsed, pal.head_text);
                            painter.text(Pos2::new(rect.left() + 30.0, rect.center().y), Align2::LEFT_CENTER, key, FontId::proportional(12.0), pal.head_text);
                            painter.text(Pos2::new(rect.right() - 16.0, rect.center().y), Align2::RIGHT_CENTER, format!("{count}"), FontId::proportional(11.0), pal.text_dim);
                            painter.line_segment([Pos2::new(rect.left() + 10.0, rect.bottom() - 0.5), Pos2::new(rect.right() - 10.0, rect.bottom() - 0.5)], Stroke::new(1.0, pal.line));
                            if resp.clicked() {
                                cmds.push(Cmd::ToggleGroup(key.clone()));
                            }
                        }
                        ListRow::Draft => {
                            let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::hover());
                            let painter = ui.painter();
                            let pill = rect.shrink2(Vec2::new(8.0, 0.0));
                            painter.rect_filled(pill, CornerRadius::same(5), sel_color);
                            if let Some(ed) = inline.as_mut() {
                                let ic = Pos2::new(rect.left() + 30.0 + fold_w, rect.center().y);
                                if ed.kind == InlineKind::NewFolder {
                                    paint_folder(painter, ic, is_active);
                                } else {
                                    paint_entry_file_icon(painter, tex, ic, 16.0, &ed.text);
                                }
                                let mut layout = columns_for(rect, &visible_cols, &app.settings);
                                layout.name = layout.name.with_min_x((layout.name.left() + fold_w).min(layout.name.right()));
                                paint_inline_edit(ui, layout.name, ed, cmds);
                            }
                        }
                        ListRow::Item { entry_idx, stripe } => {
                            let i = *entry_idx;
                            let e = &p.entries[i];
                            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click_and_drag());
                            let painter = ui.painter();
                            let selected = p.selected.contains(&e.name);
                            let pill = rect.shrink2(Vec2::new(8.0, 0.0));
                            if selected {
                                painter.rect_filled(pill, CornerRadius::same(5), sel_color);
                            } else if *stripe % 2 == 1 {
                                painter.rect_filled(pill, CornerRadius::same(5), alt_bg);
                            }
                            let path = vfs::join(&p.path, &e.name);
                            if e.is_dir && !dragging_here.contains(&path) {
                                let t = DropTarget::Folder { side: idx, path: path.clone() };
                                if app.drag.is_some() && app.drop_hover.as_ref() == Some(&t) {
                                    painter.rect_stroke(pill, CornerRadius::same(5), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
                                }
                                add_target(&mut targets, list_rect, rect, t);
                            }
                            if is_active && p.cursor == Some(i) && !selected {
                                painter.rect_stroke(pill.shrink(0.5), CornerRadius::same(5), Stroke::new(1.0, pal.cursor_ring), StrokeKind::Inside);
                            }
                            let strong = selected && is_active;
                            let txt = if strong { pal.sel_active_text } else { pal.text };
                            let dim = if strong { pal.sel_active_dim } else { pal.text_dim };
                            let indent = if folding { e.depth() as f32 * 16.0 } else { 0.0 };
                            let tri = Rect::from_center_size(Pos2::new(rect.left() + 20.0 + indent, rect.center().y), Vec2::new(16.0, ROW_H));
                            if folding && e.foldable() {
                                let open = p.expanded.contains(&e.name);
                                let hot = resp.hovered() && ui.input(|inp| inp.pointer.hover_pos()).is_some_and(|h| tri.contains(h));
                                chevron(painter, tri.center(), open, if hot { txt } else { dim });
                            }
                            let ic = Pos2::new(rect.left() + 30.0 + fold_w + indent, rect.center().y);
                            if e.is_dir {
                                paint_folder(painter, ic, strong);
                            } else {
                                paint_entry_file_icon(painter, tex, ic, 16.0, e.leaf());
                            }
                            if e.link {
                                paint_link_badge(painter, ic + Vec2::new(-5.0, 5.0), 1.0);
                            }
                            let mut layout = columns_for(rect, &visible_cols, &app.settings);
                            layout.name = layout.name.with_min_x((layout.name.left() + fold_w + indent).min(layout.name.right()));
                            let f = FontId::proportional(13.0);
                            let name_color = if e.hidden() { txt.gamma_multiply(0.55) } else { txt };
                            let name_w = ui.fonts_mut(|fo| fo.layout_no_wrap(e.leaf().to_string(), f.clone(), name_color).size().x);
                            let renaming = inline
                                .as_ref()
                                .map(|ed| matches!(&ed.kind, InlineKind::Rename { old, .. } if old == &e.name))
                                .unwrap_or(false);
                            if !renaming {
                                // cloud-only items get Finder's cloud, lined up at the right end of the column
                                // (left out when the column is too narrow to hold it beside some name)
                                let tags_w = if e.tags.is_empty() { 0.0 } else { 6.0 * e.tags.len().min(4) as f32 + 6.0 };
                                let cloud = e.not_downloaded && layout.name.width() >= 40.0 + tags_w;
                                let name_room = if cloud { layout.name.with_max_x(layout.name.right() - 20.0) } else { layout.name };
                                if cloud {
                                    paint_cloud(painter, Pos2::new(layout.name.right() - 10.0, layout.name.center().y), 1.0, dim);
                                }
                                let name_clip = if e.tags.is_empty() { name_room } else { name_room.with_max_x((name_room.right() - tags_w).max(name_room.left())) };
                                painter.with_clip_rect(name_clip).text(Pos2::new(layout.name.left(), layout.name.center().y), Align2::LEFT_CENTER, e.leaf(), f.clone(), name_color);
                                if !e.tags.is_empty() {
                                    let tx = (layout.name.left() + name_w + 8.0).min(name_clip.right() + 6.0);
                                    paint_tags(painter, tx, layout.name.center().y, &e.tags);
                                }
                            }
                            for (col, r) in &layout.cols {
                                match col {
                                    ListColumn::DateModified => {
                                        painter.with_clip_rect(*r).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, human_date(e.modified), f.clone(), dim);
                                    }
                                    ListColumn::DateCreated => {
                                        painter.with_clip_rect(*r).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, human_date(e.created), f.clone(), dim);
                                    }
                                    ListColumn::Size => {
                                        painter.with_clip_rect(*r).text(Pos2::new(r.right(), r.center().y), Align2::RIGHT_CENTER, app.size_text(idx, e), f.clone(), dim);
                                    }
                                    ListColumn::Kind => {
                                        painter.with_clip_rect(*r).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, kind_of(e), f.clone(), dim);
                                    }
                                    ListColumn::Permissions => {
                                        painter.with_clip_rect(*r).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, format_mode(e.mode, e.is_dir), FontId::monospace(11.5), dim);
                                    }
                                    ListColumn::Tags => {
                                        let label = if e.tags.is_empty() { "--".to_string() } else { e.tags.join(", ") };
                                        painter.with_clip_rect(*r).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, label, f.clone(), dim);
                                    }
                                    ListColumn::Extension => {
                                        let ext = if e.is_dir {
                                            "--".to_string()
                                        } else {
                                            e.leaf().rsplit_once('.').map(|(_, x)| x.to_lowercase()).filter(|x| !x.is_empty()).unwrap_or_else(|| "--".into())
                                        };
                                        painter.with_clip_rect(*r).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER, ext, f.clone(), dim);
                                    }
                                }
                            }
                            if renaming {
                                if let Some(ed) = inline.as_mut() {
                                    paint_inline_edit(ui, layout.name, ed, cmds);
                                }
                            }
                            if !renaming {
                                if resp.drag_started() {
                                    let origin = ui.input(|inp| inp.pointer.press_origin()).unwrap_or(rect.center());
                                    let grab = Rect::from_x_y_ranges(rect.left() + 8.0..=(layout.name.left() + name_w + 8.0).min(layout.name.right()), rect.y_range());
                                    if grab.contains(origin) {
                                        cmds.push(Cmd::StartDrag(e.name.clone()));
                                    } else {
                                        cmds.push(Cmd::StartMarquee(Pos2::new(origin.x, origin.y - list_rect.top() + prev_off)));
                                    }
                                }
                                let on_tri = folding && e.foldable() && ui.input(|inp| inp.pointer.interact_pos()).is_some_and(|pos| tri.contains(pos));
                                if on_tri && (resp.clicked() || resp.double_clicked()) {
                                    cmds.push(Cmd::Fold(e.name.clone()));
                                } else if resp.double_clicked() {
                                    cmds.push(Cmd::Click(i, ui.input(|inp| inp.modifiers), true));
                                } else if resp.clicked() {
                                    let mods = ui.input(|inp| inp.modifiers);
                                    let click_pos = ui.input(|inp| inp.pointer.interact_pos()).unwrap_or(rect.center());
                                    if is_active && !mods.command && !mods.shift && p.selected.len() == 1 && p.selected.contains(&e.name) && layout.name.contains(click_pos) {
                                        cmds.push(Cmd::PendingRename(e.name.clone()));
                                    } else {
                                        cmds.push(Cmd::Click(i, mods, false));
                                    }
                                } else if resp.secondary_clicked() {
                                    cmds.push(Cmd::RightClick(i));
                                }
                                resp.context_menu(|ui| entry_menu(ui, app, e, local_like, cmds));
                            }
                        }
                    }
                }
            });
            if inline_here {
                self.inline_edit = inline;
            }
            off = out.state.clamped_offset().y;
            ui.ctx().data_mut(|d| d.insert_temp(off_id, off));
            self.drop_targets.extend(targets);
            if let Some(strip) = more {
                let below = rows
                    .iter()
                    .skip(rows_seen(off, list_rect.height(), ROW_H))
                    .map(|r| match r {
                        ListRow::Header { count, collapsed, .. } => if *collapsed { *count } else { 0 },
                        ListRow::Draft | ListRow::Item { .. } => 1,
                    })
                    .sum();
                more_strip(ui, strip, below);
            }
        }
        if bg.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(list_rect.min);
            cmds.push(Cmd::StartMarquee(Pos2::new(origin.x, origin.y - list_rect.top() + prev_off)));
        }
        if bg.clicked() {
            cmds.push(Cmd::BgClick);
        }
        let app: &App = self;
        bg.context_menu(|ui| background_menu(ui, app, idx, cmds));

        // the rubber band: select the rows it touches
        if marquee_here && !rows.is_empty() {
            if let (Some(m), Some(pt)) = (&self.marquee, pointer) {
                let cur = Pos2::new(pt.x, pt.y - list_rect.top() + off);
                let (y0, y1) = (m.start.y.min(cur.y), m.start.y.max(cur.y));
                let mut sel = m.base.clone();
                let mut last = None;
                if y1 >= 0.0 {
                    let first = (y0.max(0.0) / ROW_H).floor() as usize;
                    let lastrow = ((y1 / ROW_H).floor() as usize).min(rows.len() - 1);
                    for row in rows.iter().take(lastrow + 1).skip(first) {
                        if let ListRow::Item { entry_idx, .. } = row {
                            sel.insert(self.panes[idx].entries[*entry_idx].name.clone());
                            last = Some(*entry_idx);
                        }
                    }
                }
                let screen = Rect::from_two_pos(Pos2::new(m.start.x, m.start.y + list_rect.top() - off), pt);
                let painter = ui.painter_at(list_rect);
                painter.rect(screen, CornerRadius::same(2), pal.accent.gamma_multiply(0.12), Stroke::new(1.0, pal.accent.gamma_multiply(0.7)), StrokeKind::Inside);
                let p = &mut self.panes[idx];
                p.selected = sel;
                if last.is_some() {
                    p.cursor = last;
                }
            }
        }
    }

    fn icon_view(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let pal = crate::theme::palette();
        let is_active = self.active == idx;
        let shown = self.panes[idx].visible(self.show_hidden(), &self.filters[idx]);
        let cols = (((body.width() - 16.0) / ICON_CELL.x).floor() as usize).max(1);
        self.panes[idx].grid_cols = cols;
        let off_id = ui.scope_id().with(("icon-offset", idx));
        let prev_off = ui.ctx().data(|d| d.get_temp::<f32>(off_id)).unwrap_or(0.0);
        let mut off = prev_off;
        let row_h = ICON_CELL.y;
        let marquee_here = self.marquee.as_ref().map(|m| m.side == idx).unwrap_or(false);
        let pointer = ui.ctx().pointer_latest_pos();

        let inline_here = self.inline_edit.as_ref().map(|e| e.side == idx && e.dir == self.panes[idx].path).unwrap_or(false);
        let draft_kind = self
            .inline_edit
            .as_ref()
            .filter(|e| e.side == idx && e.dir == self.panes[idx].path && matches!(e.kind, InlineKind::NewFolder | InlineKind::NewFile))
            .map(|e| e.kind.clone());

        #[derive(Clone)]
        enum IconRow {
            Header { key: String, count: usize, collapsed: bool },
            Items(Vec<usize>),
        }
        let icon_rows: Vec<IconRow> = if self.panes[idx].group_by == GroupBy::None {
            let mut list = shown.clone();
            if let Some(dk) = draft_kind {
                let at = if dk == InlineKind::NewFolder || !self.settings.folders_first {
                    0
                } else {
                    list.iter().position(|&i| !self.panes[idx].entries[i].is_dir).unwrap_or(list.len())
                };
                list.insert(at.min(list.len()), usize::MAX);
            }
            list.chunks(cols).map(|c| IconRow::Items(c.to_vec())).collect()
        } else {
            let p = &self.panes[idx];
            let groups = build_groups(p, &shown, self.settings.folders_first);
            let mut out = Vec::new();
            if draft_kind.is_some() {
                out.push(IconRow::Items(vec![usize::MAX]));
            }
            for (title, count, items) in groups {
                let collapsed = p.collapsed_groups.contains(&title);
                out.push(IconRow::Header { key: title, count, collapsed });
                if !collapsed {
                    for chunk in items.chunks(cols) {
                        out.push(IconRow::Items(chunk.to_vec()));
                    }
                }
            }
            out
        };

        let (body, more) = split_more(body, icon_rows.len(), row_h);
        let bg = ui.interact(body, ui.scope_id().with(("pane-bg", idx)), Sense::click_and_drag());
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("icons-ui", idx)).max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        child.set_clip_rect(body);
        let placeholder = self.pane_placeholder(&mut child, idx, shown.is_empty());
        if !placeholder && !icon_rows.is_empty() {
            let rows = icon_rows.len();
            let mut sa = egui::ScrollArea::vertical().id_salt(("icons", idx)).auto_shrink([false, false]);
            let inline_scroll_to = if inline_here {
                self.inline_edit.as_ref().filter(|e| e.init).and_then(|ed| match &ed.kind {
                    InlineKind::NewFolder | InlineKind::NewFile => {
                        icon_rows.iter().position(|r| matches!(r, IconRow::Items(v) if v.contains(&usize::MAX)))
                    }
                    InlineKind::Rename { old, .. } => {
                        let target_idx = self.panes[idx].entries.iter().position(|e| &e.name == old);
                        target_idx.and_then(|ti| icon_rows.iter().position(|r| matches!(r, IconRow::Items(v) if v.contains(&ti))))
                    }
                })
            } else {
                None
            };
            let cursor_pos = self.panes[idx]
                .scroll_to_cursor
                .then(|| self.panes[idx].cursor.and_then(|c| icon_rows.iter().position(|r| matches!(r, IconRow::Items(v) if v.contains(&c)))))
                .flatten();
            if let Some(pos) = inline_scroll_to.or(cursor_pos) {
                let y = pos as f32 * row_h;
                let h = (body.height() - row_h).max(0.0);
                if y < prev_off {
                    sa = sa.vertical_scroll_offset(y);
                } else if y > prev_off + h {
                    if inline_scroll_to.is_some() {
                        sa = sa.vertical_scroll_offset((y - h * 0.5).max(0.0));
                    } else {
                        sa = sa.vertical_scroll_offset(y - h);
                    }
                }
            } else if marquee_here {
                if let Some(pt) = pointer {
                    let max = (rows as f32 * row_h - body.height()).max(0.0);
                    let step = if pt.y < body.top() { -(body.top() - pt.y).min(40.0) } else if pt.y > body.bottom() { (pt.y - body.bottom()).min(40.0) } else { 0.0 };
                    if step != 0.0 {
                        sa = sa.vertical_scroll_offset((prev_off + step / 2.0).clamp(0.0, max));
                        ui.ctx().request_repaint();
                    }
                }
            }
            self.panes[idx].scroll_to_cursor = false;
            let mut inline = if inline_here { self.inline_edit.take() } else { None };
            let app: &App = self;
            let p = &app.panes[idx];
            let local_like = p.local_like();
            let dragging_here: BTreeSet<String> = app.drag.as_ref().filter(|d| d.side == idx && d.dir == p.path).map(|d| d.items.iter().map(|i| i.name.clone()).collect()).unwrap_or_default();
            let mut targets: Vec<(Rect, DropTarget)> = Vec::new();
            let tex = app.file_icons.as_ref();
            let thumb_place = app.thumb_place(idx, child.ctx());
            // before show_rows: it adds the spacing to the row height it works with
            child.spacing_mut().item_spacing = Vec2::ZERO;
            let out = sa.show_rows(&mut child, row_h, rows, |ui, range| {
                for row in range {
                    match &icon_rows[row] {
                        IconRow::Header { key, count, collapsed } => {
                            let (row_rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::click());
                            let bar = Rect::from_min_size(Pos2::new(row_rect.left() + 8.0, row_rect.bottom() - 26.0), Vec2::new(row_rect.width() - 16.0, 24.0));
                            let painter = ui.painter();
                            if resp.hovered() {
                                painter.rect_filled(bar, CornerRadius::same(5), pal.surface_hover.gamma_multiply(0.6));
                            }
                            chevron(painter, Pos2::new(bar.left() + 10.0, bar.center().y), !*collapsed, pal.head_text);
                            painter.text(Pos2::new(bar.left() + 24.0, bar.center().y), Align2::LEFT_CENTER, key, FontId::proportional(13.0), pal.head_text);
                            painter.text(Pos2::new(bar.right() - 8.0, bar.center().y), Align2::RIGHT_CENTER, format!("{count} items"), FontId::proportional(11.5), pal.text_dim);
                            painter.line_segment([Pos2::new(bar.left(), bar.bottom()), Pos2::new(bar.right(), bar.bottom())], Stroke::new(1.0, pal.line));
                            if resp.clicked() {
                                cmds.push(Cmd::ToggleGroup(key.clone()));
                            }
                        }
                        IconRow::Items(items) => {
                            let (row_rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                            for (col, &i) in items.iter().enumerate() {
                                let cell = Rect::from_min_size(Pos2::new(row_rect.left() + 8.0 + col as f32 * ICON_CELL.x, row_rect.top()), ICON_CELL);
                                let icon_c = Pos2::new(cell.center().x, cell.top() + 32.0);
                                let icon_bg = Rect::from_center_size(icon_c, Vec2::splat(58.0));
                                if i == usize::MAX {
                                    let painter = ui.painter();
                                    painter.rect_filled(icon_bg, CornerRadius::same(8), pal.surface_active);
                                    if let Some(ed) = inline.as_mut() {
                                        if ed.kind == InlineKind::NewFolder {
                                            paint_folder_sized(painter, icon_c, 2.9, false);
                                        } else {
                                            paint_entry_file_icon(painter, tex, icon_c, 44.0, &ed.text);
                                        }
                                        let edit_rect = Rect::from_center_size(Pos2::new(cell.center().x, cell.top() + 74.0), Vec2::new(ICON_CELL.x - 8.0, 22.0));
                                        paint_inline_edit(ui, edit_rect, ed, cmds);
                                    }
                                    continue;
                                }
                                let e = &p.entries[i];
                                let resp = ui.interact(cell.shrink(2.0), ui.scope_id().with(("icon", i)), Sense::click_and_drag());
                                let painter = ui.painter();
                                let selected = p.selected.contains(&e.name);
                                if selected {
                                    painter.rect_filled(icon_bg, CornerRadius::same(8), pal.surface_active);
                                } else if resp.hovered() {
                                    painter.rect_filled(icon_bg, CornerRadius::same(8), pal.surface_hover);
                                }
                                if e.is_dir && !dragging_here.contains(&e.name) {
                                    let t = DropTarget::Folder { side: idx, path: vfs::join(&p.path, &e.name) };
                                    if app.drag.is_some() && app.drop_hover.as_ref() == Some(&t) {
                                        painter.rect_stroke(icon_bg, CornerRadius::same(8), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
                                    }
                                    add_target(&mut targets, body, cell, t);
                                }
                                if e.is_dir {
                                    paint_folder_sized(painter, icon_c, 2.9, false);
                                } else if let Some(t) = thumb_place.as_ref().and_then(|tp| tp.thumbnail(ui.ctx(), p, e)) {
                                    paint_thumbnail(painter, &t, icon_c, 54.0);
                                } else {
                                    paint_entry_file_icon(painter, tex, icon_c, 44.0, &e.name);
                                }
                                if e.link {
                                    paint_link_badge(painter, icon_c + Vec2::new(-14.0, 15.0), 1.6);
                                }
                                if e.not_downloaded {
                                    let at = icon_c + Vec2::new(17.0, 15.0);
                                    painter.circle_filled(at, 10.0, pal.surface);
                                    paint_cloud(painter, at, 1.2, pal.text_dim);
                                }
                                let mut job = egui::text::LayoutJob::simple(e.name.clone(), FontId::proportional(12.0), if selected && is_active { pal.sel_active_text } else { pal.text }, ICON_CELL.x - 8.0);
                                job.wrap.max_rows = 2;
                                job.wrap.break_anywhere = true;
                                job.halign = egui::Align::Center;
                                let galley = painter.layout_job(job);
                                let gsize = galley.size();
                                let top = cell.top() + 64.0;
                                let text_rect = Rect::from_min_size(Pos2::new(cell.center().x - gsize.x / 2.0, top), gsize);
                                let renaming = inline
                                    .as_ref()
                                    .map(|ed| matches!(&ed.kind, InlineKind::Rename { old, .. } if old == &e.name))
                                    .unwrap_or(false);
                                if renaming {
                                    if let Some(ed) = inline.as_mut() {
                                        let edit_rect = Rect::from_center_size(Pos2::new(cell.center().x, cell.top() + 74.0), Vec2::new(ICON_CELL.x - 8.0, 22.0));
                                        paint_inline_edit(ui, edit_rect, ed, cmds);
                                    }
                                } else {
                                    if selected {
                                        painter.rect_filled(text_rect.expand2(Vec2::new(5.0, 1.0)), CornerRadius::same(5), if is_active { pal.sel_active } else { pal.sel_inactive });
                                    }
                                    painter.galley(Pos2::new(cell.center().x, top), galley, pal.text);
                                    if !e.tags.is_empty() {
                                        let n = e.tags.len().min(4) as f32;
                                        paint_tags(painter, cell.center().x - (n - 1.0) * 3.0, text_rect.bottom() + 6.0, &e.tags);
                                    }
                                    if resp.drag_started() {
                                        let origin = ui.input(|inp| inp.pointer.press_origin()).unwrap_or(cell.center());
                                        if icon_bg.contains(origin) || text_rect.expand(4.0).contains(origin) {
                                            cmds.push(Cmd::StartDrag(e.name.clone()));
                                        } else {
                                            cmds.push(Cmd::StartMarquee(Pos2::new(origin.x, origin.y - body.top() + prev_off)));
                                        }
                                    }
                                    if resp.double_clicked() {
                                        cmds.push(Cmd::Click(i, ui.input(|inp| inp.modifiers), true));
                                    } else if resp.clicked() {
                                        let mods = ui.input(|inp| inp.modifiers);
                                        let click_pos = ui.input(|inp| inp.pointer.interact_pos()).unwrap_or(cell.center());
                                        if is_active && !mods.command && !mods.shift && p.selected.len() == 1 && p.selected.contains(&e.name) && text_rect.expand(4.0).contains(click_pos) {
                                            cmds.push(Cmd::PendingRename(e.name.clone()));
                                        } else {
                                            cmds.push(Cmd::Click(i, mods, false));
                                        }
                                    } else if resp.secondary_clicked() {
                                        cmds.push(Cmd::RightClick(i));
                                    }
                                    let resp = resp.on_hover_text(format!("{}\n{}", e.name, if e.is_dir { app.size_text(idx, e) } else { format!("{} · {}", app.size_text(idx, e), human_date(e.modified)) }));
                                    resp.context_menu(|ui| entry_menu(ui, app, e, local_like, cmds));
                                }
                            }
                        }
                    }
                }
            });
            if inline_here {
                self.inline_edit = inline;
            }
            off = out.state.clamped_offset().y;
            ui.ctx().data_mut(|d| d.insert_temp(off_id, off));
            self.drop_targets.extend(targets);
            if let Some(strip) = more {
                let below = icon_rows
                    .iter()
                    .skip(rows_seen(off, body.height(), row_h))
                    .map(|r| match r {
                        IconRow::Header { count, collapsed, .. } => if *collapsed { *count } else { 0 },
                        IconRow::Items(v) => v.len(),
                    })
                    .sum();
                more_strip(ui, strip, below);
            }
        }
        if bg.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(body.min);
            cmds.push(Cmd::StartMarquee(Pos2::new(origin.x, origin.y - body.top() + prev_off)));
        }
        if bg.clicked() {
            cmds.push(Cmd::BgClick);
        }
        let app: &App = self;
        bg.context_menu(|ui| background_menu(ui, app, idx, cmds));

        if marquee_here && !icon_rows.is_empty() {
            if let (Some(m), Some(pt)) = (&self.marquee, pointer) {
                let cur = Pos2::new(pt.x, pt.y - body.top() + off);
                let band = Rect::from_two_pos(m.start, cur);
                let mut sel = m.base.clone();
                for (r, row) in icon_rows.iter().enumerate() {
                    if let IconRow::Items(items) = row {
                        for (c, &i) in items.iter().enumerate() {
                            if i == usize::MAX {
                                continue;
                            }
                            let cell = Rect::from_min_size(Pos2::new(body.left() + 8.0 + c as f32 * ICON_CELL.x, r as f32 * row_h), ICON_CELL).shrink2(Vec2::new(14.0, 6.0));
                            if band.intersects(cell) {
                                sel.insert(self.panes[idx].entries[i].name.clone());
                            }
                        }
                    }
                }
                let screen = Rect::from_two_pos(Pos2::new(m.start.x, m.start.y + body.top() - off), pt);
                ui.painter_at(body).rect(screen, CornerRadius::same(2), pal.accent.gamma_multiply(0.12), Stroke::new(1.0, pal.accent.gamma_multiply(0.7)), StrokeKind::Inside);
                self.panes[idx].selected = sel;
            }
        }
    }

    fn column_view(&mut self, ui: &mut egui::Ui, idx: usize, body: Rect, cmds: &mut Vec<Cmd>) {
        let pal = crate::theme::palette();
        let is_active = self.active == idx;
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
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("cols-ph", idx)).max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
            let shown = self.panes[idx].visible(show_hidden, &self.filters[idx]);
            if self.pane_placeholder(&mut child, idx, shown.is_empty()) {
                return;
            }
        }
        let current_shown = self.panes[idx].visible(show_hidden, &self.filters[idx]);
        let inline_here = self.inline_edit.as_ref().map(|e| e.side == idx && e.dir == path).unwrap_or(false);
        let mut inline = if inline_here { self.inline_edit.take() } else { None };
        let app: &App = self;
        let p = &app.panes[idx];
        let local_like = p.local_like();
        let mut targets: Vec<(Rect, DropTarget)> = Vec::new();
        for (k, (dir, is_preview)) in visible.iter().enumerate() {
            let col = Rect::from_min_size(Pos2::new(body.left() + k as f32 * COLUMN_W, body.top()), Vec2::new(COLUMN_W, body.height()));
            let col = if k == visible.len() - 1 { col.with_max_x(body.right()) } else { col };
            ui.painter().line_segment([col.right_top(), col.right_bottom()], Stroke::new(1.0, pal.line));
            let is_current = *dir == path && !is_preview;
            let next_on_path = chain.iter().position(|c| c == dir).and_then(|j| chain.get(j + 1)).map(|c| vfs::file_name(c));
            let cached = p.cols.get(dir);
            let mut rows: Vec<(usize, Entry)> = if is_current {
                current_shown.iter().map(|&i| (i, p.entries[i].clone())).collect()
            } else {
                match cached {
                    Some(list) => {
                        let ff = app.settings.folders_first;
                        let mut l: Vec<Entry> = list.iter().filter(|e| show_hidden || !e.hidden()).cloned().collect();
                        l.sort_by(|a, b| {
                            let d = if ff { b.is_dir.cmp(&a.is_dir) } else { std::cmp::Ordering::Equal };
                            d.then_with(|| crate::app::natural_cmp(&a.name, &b.name))
                        });
                        l.into_iter().map(|e| (usize::MAX, e)).collect()
                    }
                    None => Vec::new(),
                }
            };
            if is_current {
                if let Some(ed) = &inline {
                    if matches!(ed.kind, InlineKind::NewFolder | InlineKind::NewFile) {
                        rows.insert(0, (usize::MAX - 1, Entry { name: ed.text.clone(), is_dir: ed.kind == InlineKind::NewFolder, ..Default::default() }));
                    }
                }
            }
            let (list, more) = split_more(col.shrink2(Vec2::new(0.0, 1.0)), rows.len(), ROW_H);
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("col", idx, dir.as_str())).max_rect(list).layout(egui::Layout::top_down(egui::Align::Min)));
            child.set_clip_rect(list);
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
                    ui.label(egui::RichText::new(if is_current && p.loading.is_some() { "Loading…" } else { "Empty" }).color(pal.text_dim));
                });
            }
            let col_bg = ui.interact(list, ui.scope_id().with(("col-bg", idx, dir.as_str())), Sense::click());
            if col_bg.clicked() {
                if is_current {
                    cmds.push(Cmd::BgClick);
                } else if !is_preview {
                    cmds.push(Cmd::Nav(dir.clone()));
                }
            }
            if is_current {
                col_bg.context_menu(|ui| background_menu(ui, app, idx, cmds));
            }
            let mut sa = egui::ScrollArea::vertical().id_salt(("colsa", idx, dir.as_str())).auto_shrink([false, false]);
            let inline_pos = if is_current {
                inline.as_ref().filter(|ed| ed.init).and_then(|ed| match &ed.kind {
                    InlineKind::NewFolder | InlineKind::NewFile => rows.iter().position(|(i, _)| *i == usize::MAX - 1),
                    InlineKind::Rename { old, .. } => rows.iter().position(|(i, e)| *i != usize::MAX - 1 && &e.name == old),
                })
            } else {
                None
            };
            if let Some(pos) = inline_pos {
                sa = sa.vertical_scroll_offset((pos as f32 * ROW_H - list.height() * 0.25).max(0.0));
            } else if is_current && p.scroll_to_cursor {
                if let Some(pos) = p.cursor.and_then(|c| current_shown.iter().position(|&i| i == c)) {
                    sa = sa.vertical_scroll_offset((pos as f32 * ROW_H - list.height() / 2.0).max(0.0));
                }
            }
            if !is_current {
                if let Some(pos) = next_on_path.as_ref().and_then(|n| rows.iter().position(|(_, e)| &e.name == n)) {
                    let key = ui.scope_id().with(("col-scrolled", idx, dir.as_str()));
                    if !ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false) {
                        sa = sa.vertical_scroll_offset((pos as f32 * ROW_H - list.height() / 3.0).max(0.0));
                        ui.ctx().data_mut(|d| d.insert_temp(key, true));
                    }
                }
            }
            // before show_rows: it adds the spacing to the row height it works with
            child.spacing_mut().item_spacing.y = 0.0;
            let out = sa.show_rows(&mut child, ROW_H, rows.len(), |ui, range| {
                for r in range {
                    let (i, e) = &rows[r];
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::click_and_drag());
                    let painter = ui.painter();
                    let selected = if is_current { p.selected.contains(&e.name) } else { next_on_path.as_deref() == Some(e.name.as_str()) };
                    let strong = selected && is_current && is_active;
                    let pill = rect.shrink2(Vec2::new(6.0, 0.5));
                    if selected {
                        painter.rect_filled(pill, CornerRadius::same(5), if strong { pal.sel_active } else { pal.sel_inactive });
                    }
                    let dragged = app.drag.as_ref().map(|d| d.side == idx && d.items.iter().any(|it| it.path == vfs::join(dir, &e.name))).unwrap_or(false);
                    if is_current && e.is_dir && !dragged {
                        let t = DropTarget::Folder { side: idx, path: vfs::join(dir, &e.name) };
                        if app.drag.is_some() && app.drop_hover.as_ref() == Some(&t) {
                            painter.rect_stroke(pill, CornerRadius::same(5), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
                        }
                        add_target(&mut targets, list, rect, t);
                    }
                    let txt = if strong { pal.sel_active_text } else { pal.text };
                    let tex = app.file_icons.as_ref();
                    let ic = Pos2::new(rect.left() + 20.0, rect.center().y);
                    if e.is_dir {
                        paint_folder(painter, ic, strong);
                    } else {
                        paint_entry_file_icon(painter, tex, ic, 16.0, &e.name);
                    }
                    let name_rect = Rect::from_x_y_ranges(rect.left() + 36.0..=rect.right() - 22.0, rect.y_range());
                    // the right end holds a folder's chevron or a file's tags; a cloud goes left of them
                    // (left out when the column is too narrow to hold it beside some name)
                    let end_used = if e.is_dir { 14.0 } else if e.tags.is_empty() { 4.0 } else { 6.0 * e.tags.len().min(4) as f32 + 8.0 };
                    let cloud_x = rect.right() - 14.0 - end_used;
                    let cloud = e.not_downloaded && cloud_x - 10.0 >= name_rect.left() + 40.0;
                    let name_clip = if cloud { name_rect.with_max_x(cloud_x - 10.0) } else { name_rect };
                    let is_draft = is_current && *i == usize::MAX - 1;
                    let renaming = is_current
                        && !is_draft
                        && inline
                            .as_ref()
                            .map(|ed| matches!(&ed.kind, InlineKind::Rename { old, .. } if old == &e.name))
                            .unwrap_or(false);
                    if is_draft || renaming {
                        if let Some(ed) = inline.as_mut() {
                            paint_inline_edit(ui, name_rect, ed, cmds);
                        }
                        continue;
                    }
                    let color = if e.hidden() { txt.gamma_multiply(0.55) } else { txt };
                    painter.with_clip_rect(name_clip).text(Pos2::new(name_rect.left(), rect.center().y), Align2::LEFT_CENTER, &e.name, FontId::proportional(13.0), color);
                    if e.is_dir {
                        chevron(painter, Pos2::new(rect.right() - 14.0, rect.center().y), false, if strong { pal.sel_active_text } else { pal.text_dim });
                    } else if !e.tags.is_empty() {
                        paint_tags(painter, rect.right() - 14.0 - 6.0 * (e.tags.len().min(4) as f32 - 1.0), rect.center().y, &e.tags);
                    }
                    if cloud {
                        paint_cloud(painter, Pos2::new(cloud_x, rect.center().y), 1.0, if strong { pal.sel_active_dim } else { pal.text_dim });
                    }
                    if is_current {
                        if resp.drag_started() {
                            cmds.push(Cmd::StartDrag(e.name.clone()));
                        }
                        if resp.double_clicked() {
                            cmds.push(Cmd::Click(*i, ui.input(|inp| inp.modifiers), true));
                        } else if resp.clicked() {
                            let mods = ui.input(|inp| inp.modifiers);
                            let click_pos = ui.input(|inp| inp.pointer.interact_pos()).unwrap_or(rect.center());
                            if is_active && !mods.command && !mods.shift && p.selected.len() == 1 && p.selected.contains(&e.name) && name_rect.contains(click_pos) {
                                cmds.push(Cmd::PendingRename(e.name.clone()));
                            } else {
                                cmds.push(Cmd::Click(*i, mods, false));
                            }
                        } else if resp.secondary_clicked() {
                            cmds.push(Cmd::RightClick(*i));
                        }
                        resp.context_menu(|ui| entry_menu(ui, app, e, local_like, cmds));
                    } else {
                        if resp.clicked() || resp.double_clicked() {
                            cmds.push(Cmd::ColClick { dir: dir.clone(), name: e.name.clone(), is_dir: e.is_dir, double: resp.double_clicked() });
                        }
                        if e.is_dir {
                            let full = vfs::join(dir, &e.name);
                            resp.context_menu(|ui| {
                                if ui.button("Open in New Tab").clicked() {
                                    cmds.push(Cmd::OpenFolderTab(full.clone(), false));
                                    ui.close();
                                }
                                if ui.button("Open in New Window").clicked() {
                                    cmds.push(Cmd::PathNewWindow(full.clone()));
                                    ui.close();
                                }
                                if ui.button("Open in Other Pane").clicked() {
                                    cmds.push(Cmd::OpenFolderTab(full.clone(), true));
                                    ui.close();
                                }
                            });
                        }
                    }
                }
            });
            if let Some(strip) = more {
                let below = rows.len().saturating_sub(rows_seen(out.state.clamped_offset().y, list.height(), ROW_H));
                more_strip(ui, strip, below);
            }
        }
        if inline_here {
            self.inline_edit = inline;
        }
        self.drop_targets.extend(targets);
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let pal = crate::theme::palette();
        let mut stop: Option<u64> = None;
        for j in &self.jobs {
            if j.quiet && j.finished.is_none() && j.started.elapsed() < std::time::Duration::from_millis(700) {
                continue;
            }
            ui.horizontal(|ui| {
                ui.add_space(12.0);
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
                ui.label(egui::RichText::new(&j.title).size(12.0).color(pal.text));
                ui.add(egui::ProgressBar::new(frac).desired_width(180.0).desired_height(6.0));
                if j.finished.is_none() && ui.small_button("✕").on_hover_text("Stop").clicked() {
                    stop = Some(j.id);
                }
                ui.add(egui::Label::new(egui::RichText::new(status).size(11.5).color(pal.text_dim)).truncate());
                if j.files > 1 && j.finished.is_none() {
                    ui.label(egui::RichText::new(format!("({} files)", j.files)).size(11.5).color(pal.text_dim));
                }
            });
        }
        if let Some(id) = stop {
            self.stop_job(id);
        }
        // Finder's status line: "31 items, 313.86 GB available"
        let p = &self.panes[self.active];
        let mut text = if p.blank {
            "No tabs open".to_string()
        } else {
            let shown = p.visible(self.show_hidden(), &self.filters[self.active]).len();
            let sel = p.selected.len();
            let mut t = if sel > 0 {
                let size: u64 = p.entries.iter().filter(|e| p.selected.contains(&e.name)).filter_map(|e| p.entry_size(e)).sum();
                let sz = if size > 0 { format!(" ({})", human_size(size)) } else { String::new() };
                format!("{sel} of {shown} selected{sz}")
            } else {
                format!("{shown} item{}", if shown == 1 { "" } else { "s" })
            };
            if !p.is_remote() {
                if let Some(free) = crate::mac::free_space(std::path::Path::new(&p.path)) {
                    t += &format!(", {} available", human_size(free));
                }
            } else if let Some(f) = &p.server {
                t += &format!(" · {} · {}", f.protocol.title(), if f.username.is_empty() { f.host.clone() } else { format!("{}@{}", f.username, f.host) });
                if !f.encoding.is_empty() {
                    t += &format!(" · {}", crate::favorites::encoding_title(&f.encoding));
                }
            }
            t
        };
        if self.sync_browsing {
            text += " · Mirror on";
        }
        ui.vertical_centered(|ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(text).size(11.5).color(pal.text_dim));
        });
    }

    /// The panes' rectangles in the area they share, and the divider between them.
    fn layout_panes(&mut self, ui: &mut egui::Ui) {
        let r = ui.max_rect();
        let s = &self.settings;
        if s.single_pane {
            let a = self.active;
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", a)).max_rect(r));
            child.set_clip_rect(r);
            self.pane(&mut child, a);
            return;
        }
        let vertical = s.split == Split::Vertical;
        let total = if vertical { r.width() } else { r.height() };
        let first = (total * s.split_ratio.clamp(0.15, 0.85)).floor();
        let (a, b, line) = if vertical {
            let a = Rect::from_min_size(r.min, Vec2::new(first, r.height()));
            let b = Rect::from_min_max(Pos2::new(a.right() + 1.0, r.top()), r.max);
            (a, b, [Pos2::new(a.right() + 0.5, r.top()), Pos2::new(a.right() + 0.5, r.bottom())])
        } else {
            let a = Rect::from_min_size(r.min, Vec2::new(r.width(), first));
            let b = Rect::from_min_max(Pos2::new(r.left(), a.bottom() + 1.0), r.max);
            (a, b, [Pos2::new(r.left(), a.bottom() + 0.5), Pos2::new(r.right(), a.bottom() + 0.5)])
        };
        for (i, rect) in [(0usize, a), (1usize, b)] {
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("pane", i)).max_rect(rect));
            child.set_clip_rect(rect);
            self.pane(&mut child, i);
        }
        let pal = crate::theme::palette();
        let active_rect = if self.active == 0 { a } else { b };
        ui.painter().rect_stroke(active_rect.shrink(0.5), CornerRadius::ZERO, Stroke::new(1.5, pal.accent.gamma_multiply(0.32)), StrokeKind::Inside);
        ui.painter().line_segment(line, Stroke::new(1.0, pal.divider));
        // drag the divider to share the space differently
        let hit = Rect::from_two_pos(line[0], line[1]).expand(3.0);
        let resp = ui.interact(hit, ui.scope_id().with("divider"), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(if vertical { egui::CursorIcon::ResizeColumn } else { egui::CursorIcon::ResizeRow });
        }
        if resp.dragged() {
            if let Some(pt) = ui.ctx().pointer_latest_pos() {
                let v = if vertical { (pt.x - r.left()) / r.width() } else { (pt.y - r.top()) / r.height() };
                self.settings.split_ratio = v.clamp(0.15, 0.85);
                self.settings_changed();
            }
        }
        if resp.double_clicked() {
            self.settings.split_ratio = 0.5;
            self.settings_changed();
        }
    }

    /// Ends drags and rubber bands, and draws what is being dragged under the pointer.
    fn finish_pointer(&mut self, ctx: &egui::Context) {
        let pointer = ctx.pointer_latest_pos();
        self.drop_hover = pointer.and_then(|pt| self.drop_targets.iter().rev().find(|(r, _)| r.contains(pt)).map(|(_, t)| t.clone()));
        let released = ctx.input(|i| i.pointer.any_released() || !i.pointer.any_down());
        if self.marquee.is_some() && released {
            self.marquee = None;
        }
        if let Some((_, uid)) = self.tab_drag {
            // where the tab would go: a place in a tab bar, or the end of the pane under the pointer
            let mut drop: Option<(usize, usize, Option<f32>)> = None;
            if let Some(pt) = pointer {
                if let Some((side, bar)) = self.tab_bars.iter().find(|(_, r)| r.expand2(Vec2::new(0.0, 6.0)).contains(pt)).copied() {
                    let mine: Vec<&(usize, usize, Rect)> = self.tab_slots.iter().filter(|(s, _, _)| *s == side).collect();
                    let at = mine.iter().filter(|(_, _, r)| r.center().x < pt.x).count();
                    // pinned tabs stay in front: the line shows where the tab will really go
                    let pinned_tab = self.panes.all().find(|t| t.uid == uid).map(|t| t.pinned).unwrap_or(false);
                    let n_pinned = self.panes.sides[side].tabs.iter().filter(|t| t.pinned && !t.blank).count();
                    let at = if pinned_tab { at.min(n_pinned) } else { at.max(n_pinned) }.min(mine.len());
                    let x = if at == 0 {
                        mine.first().map(|(_, _, r)| r.left()).unwrap_or(bar.left())
                    } else {
                        mine[at - 1].2.right()
                    };
                    drop = Some((side, at, Some(x)));
                    let pal = crate::theme::palette();
                    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("tab-insert")));
                    painter.line_segment([Pos2::new(x, bar.top() + 3.0), Pos2::new(x, bar.bottom() - 3.0)], Stroke::new(2.5, pal.accent));
                } else if let Some(s) = self.hover_pane.filter(|s| Some(*s) != self.panes.side_of(uid)) {
                    // anywhere else over the other pane (an empty one too): its last tab
                    let n = self.panes.sides[s].tabs.len();
                    drop = Some((s, n, None));
                }
            }
            if released {
                self.tab_drag = None;
                if let (Some((to, at, _)), Some(from)) = (drop, self.panes.side_of(uid)) {
                    if let Some(index) = self.panes.sides[from].tabs.iter().position(|t| t.uid == uid) {
                        let same_place = from == to && (at == index || at == index + 1);
                        if !same_place {
                            self.move_tab(from, index, to, at);
                        }
                    }
                }
            } else if let Some(pt) = pointer {
                let pal = crate::theme::palette();
                let name = self.panes.all().find(|t| t.uid == uid).map(|t| t.tab_name()).unwrap_or_default();
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("tab-ghost")));
                let galley = painter.layout_no_wrap(name, FontId::proportional(12.0), pal.text);
                let r = Rect::from_min_size(pt + Vec2::new(10.0, 8.0), galley.size() + Vec2::new(34.0, 10.0));
                painter.rect(r, CornerRadius::same(6), pal.tab_cur, Stroke::new(1.0, pal.divider), StrokeKind::Inside);
                paint_folder(&painter, Pos2::new(r.left() + 14.0, r.center().y), false);
                painter.galley(Pos2::new(r.left() + 26.0, r.top() + 5.0), galley, pal.text);
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                ctx.request_repaint();
            }
        }
        #[cfg(test)]
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("test-tabs"), (self.tab_slots.clone(), self.tab_bars.clone())));
        self.tab_slots.clear();
        self.tab_bars.clear();
        if self.drag.is_none() {
            self.drag_prep = None;
        }
        if let Some(d) = &self.drag {
            if released {
                self.drag_prep = None;
                let target = self.drop_hover.clone();
                let mods = ctx.input(|i| i.modifiers);
                self.finish_drag(target, mods);
            } else if let Some(pt) = pointer {
                // Leaving the window hands the drag to macOS, so it can be dropped on other
                // apps. Those want real files: remote items are downloaded first (see dragout).
                let outside = !ctx.content_rect().shrink(4.0).contains(pt);
                let mut fetching: Option<String> = None;
                let mut failed: Option<String> = None;
                #[cfg(target_os = "macos")]
                let started_ext = {
                    use crate::dragout::{eager, Prep, State};
                    let mut files: Option<Vec<(PathBuf, bool)>> = None;
                    if d.local {
                        if outside {
                            files = Some(d.items.iter().map(|it| (PathBuf::from(&it.path), it.is_dir)).collect());
                        }
                    } else {
                        let have = self.drag_prep.as_ref().is_some_and(|p| p.is_for(&d.items));
                        if !have && (outside || eager(&d.items)) {
                            self.drag_prep = Some(Prep::start(d.conn.clone(), &d.items, ctx.clone()));
                        }
                        if outside {
                            match self.drag_prep.as_ref().map(|p| p.state()) {
                                Some(State::Ready(v)) => files = Some(v),
                                Some(State::Failed(e)) => failed = Some(e),
                                Some(State::Working { done, total }) => {
                                    let name = if d.items.len() == 1 { format!("\u{201c}{}\u{201d}", d.items[0].name) } else { format!("{} items", d.items.len()) };
                                    let amount = match total {
                                        Some(t) if t > 0 => format!("{}%", (done.saturating_mul(100) / t).min(100)),
                                        _ => human_size(done),
                                    };
                                    fetching = Some(format!("Downloading {name}\u{2026} {amount}"));
                                }
                                None => {}
                            }
                        }
                    }
                    match files {
                        Some(files) => {
                            let ns_view = self.ns_view.map(|p| p as *mut std::ffi::c_void).or_else(crate::mac::window_ns_view_for_key);
                            ns_view.map(|v| crate::mac::start_external_drag(v, files)).unwrap_or(false)
                        }
                        None => false,
                    }
                };
                #[cfg(not(target_os = "macos"))]
                let started_ext = { let _ = outside; false };
                if let Some(e) = failed {
                    self.drag = None;
                    self.drag_prep = None;
                    self.dialog = Some(Dialog::Message(format!("Couldn\u{2019}t download for dragging out: {e}")));
                } else if started_ext {
                    self.drag = None;
                    self.drag_prep = None;
                } else {
                    let pal = crate::theme::palette();
                    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drag-ghost")));
                    let text = match &fetching {
                        Some(t) => t.clone(),
                        None if d.items.len() == 1 => d.items[0].name.clone(),
                        None => format!("{} items", d.items.len()),
                    };
                    let galley = painter.layout_no_wrap(text, FontId::proportional(12.5), pal.accent_text);
                    let mut r = Rect::from_min_size(pt + Vec2::new(14.0, 10.0), galley.size() + Vec2::new(38.0, 10.0));
                    if fetching.is_some() {
                        // the pointer is outside the window: keep the progress where it can be seen
                        let area = ctx.content_rect().shrink(8.0);
                        let min = Pos2::new(
                            r.min.x.clamp(area.left(), (area.right() - r.width()).max(area.left())),
                            r.min.y.clamp(area.top(), (area.bottom() - r.height()).max(area.top())),
                        );
                        r = Rect::from_min_size(min, r.size());
                    }
                    painter.rect_filled(r, CornerRadius::same(8), pal.accent.gamma_multiply(0.92));
                    if d.items[0].is_dir {
                        paint_folder(&painter, Pos2::new(r.left() + 15.0, r.center().y), true);
                    } else {
                        paint_entry_file_icon(&painter, self.file_icons.as_ref(), Pos2::new(r.left() + 15.0, r.center().y), 16.0, &d.items[0].name);
                    }
                    painter.galley(Pos2::new(r.left() + 30.0, r.top() + 5.0), galley, pal.accent_text);
                    ctx.set_cursor_icon(if fetching.is_some() { egui::CursorIcon::Progress } else { egui::CursorIcon::Grabbing });
                    ctx.request_repaint();
                }
            }
        }
        self.drop_targets.clear();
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
            if let Some(side) = step.strip_prefix("side") {
                self.active = side.parse().unwrap_or(0).min(1);
            } else if let Some(dir) = step.strip_prefix("go:") {
                let (dir, sel) = match dir.split_once('#') {
                    Some((d, n)) => (d, Some(n.to_string())),
                    None => (dir, None),
                };
                self.navigate(self.active, dir.to_string(), true, sel);
            } else if let Some(name) = step.strip_prefix("sel:") {
                let a = self.active;
                self.panes[a].select_only(name);
            } else if let Some(text) = step.strip_prefix("filter:") {
                self.filters[self.active] = text.to_string();
            } else if let Some(act) = Action::ALL.iter().find(|x| format!("{x:?}") == step) {
                self.run_action(*act);
            } else {
                eprintln!("screenshot: unknown step {step}");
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

    /// Menu clicks and menu shortcuts.
    fn menu_events(&mut self, ctx: &egui::Context) {
        let cmds = match &self.menu {
            Some(m) => m.poll(),
            None => return,
        };
        for cmd in cmds {
            self.apply_menu_cmd(cmd, ctx);
        }
    }

    pub fn apply_menu_cmd(&mut self, cmd: crate::menu::MenuCmd, ctx: &egui::Context) {
        use crate::menu::MenuCmd;
        match cmd {
            MenuCmd::Quit => {
                if !self.managed_by_host {
                    if self.screenshot.is_none() {
                        self.settings.save();
                        self.sidebar.save();
                        self.save_session();
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            // while a dialog is open the menu only offers Quit and the window commands
            _ if self.dialog.is_some() => {}
            MenuCmd::Act(a) => self.fire(a),
            MenuCmd::Sidebar(g, i) => {
                if self.once(format!("side:{g}:{i}")) {
                    if let Some(it) = self.sidebar.groups.get(g).and_then(|x| x.items.get(i)).cloned() {
                        let a = self.active;
                        self.open_sidebar_item(a, &it, false);
                    }
                }
            }
            MenuCmd::Workspace(i) => {
                if let Some(w) = self.workspaces.get(i).cloned() {
                    self.open_workspace(&w);
                }
            }
            MenuCmd::WorkspaceInNewWindow(i) => {
                if let Some(w) = self.workspaces.get(i).cloned() {
                    self.want_new_window = Some(WindowRequest::Workspace(w));
                }
            }
            MenuCmd::Template(path) => {
                let a = self.active;
                self.start_inline_template(a, path);
            }
            MenuCmd::DeleteWorkspace(i) => {
                if i < self.workspaces.len() {
                    self.workspaces.remove(i);
                    crate::settings::save_workspaces(&self.workspaces);
                    self.shared_rev += 1;
                }
            }
            MenuCmd::Sort(key) => {
                let ff = self.settings.folders_first;
                let p = &mut self.panes[self.active];
                if p.sort == key {
                    p.asc = !p.asc;
                } else {
                    p.sort = key;
                    p.asc = true;
                }
                p.sort_entries(ff);
            }
            MenuCmd::Group(by) => {
                let p = &mut self.panes[self.active];
                if p.group_by != by {
                    p.group_by = by;
                    p.collapsed_groups.clear();
                }
            }
            MenuCmd::ToggleColumn(col) => {
                let cols = &mut self.settings.visible_columns;
                if let Some(pos) = cols.iter().position(|c| *c == col) {
                    if cols.len() > 1 {
                        cols.remove(pos);
                    }
                } else {
                    cols.push(col);
                    cols.sort_by_key(|c| ListColumn::ALL.iter().position(|x| x == c).unwrap_or(99));
                }
                self.settings_changed();
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.glass_active() {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            crate::theme::set_active(self.settings.theme);
            crate::theme::palette().bg.to_normalized_gamma_f32()
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame_ui(ui);
    }
}

impl eframe::App for crate::app::AppHost {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.root.glass_active() {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            crate::theme::set_active(self.root.settings.theme);
            crate::theme::palette().bg.to_normalized_gamma_f32()
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some((pos, size, max)) = self.pending_root_geom.take() {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.into()));
            if let Some(p) = pos {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(p.into()));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(max));
        }

        #[cfg(target_os = "macos")]
        if crate::mac::take_reopen() && !self.root_visible {
            self.reopen_last_window(ctx);
        }
        #[cfg(target_os = "macos")]
        {
            let opened = crate::mac::take_open_requests();
            if !opened.is_empty() {
                if !self.root_visible {
                    self.reopen_last_window(ctx);
                }
                let app = self.focused_app_mut();
                for path in &opened {
                    app.open_local_path(path);
                }
                // a minimized window comes back to show the new tab
                let viewport = match self.focused.checked_sub(1).and_then(|i| self.extras.get(i)) {
                    Some((id, _)) => *id,
                    None => egui::ViewportId::ROOT,
                };
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
            }
        }

        let menu_cmds = self.root.menu.as_ref().map(|m| m.poll()).unwrap_or_default();
        for cmd in menu_cmds {
            use crate::menu::MenuCmd;
            match cmd {
                MenuCmd::Quit => {
                    self.quitting = true;
                    self.root.settings.save();
                    self.root.sidebar.save();
                    self.save_all_sessions();
                    if !self.root_visible || ctx.input(|i| i.viewport().minimized == Some(true)) {
                        std::process::exit(0);
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ctx.request_repaint();
                }
                MenuCmd::Act(Action::NewWindow) => {
                    self.open_new_window(ctx, None);
                }
                // needs no window, and like New Window isn't held up by a dialog in one
                MenuCmd::WorkspaceInNewWindow(i) => self.open_workspace_window(ctx, i),
                MenuCmd::Workspace(i) if !self.root_visible => self.open_workspace_window(ctx, i),
                MenuCmd::Act(Action::Settings | Action::Connect) if !self.root_visible => {
                    self.reopen_last_window(ctx);
                    self.root.apply_menu_cmd(cmd, ctx);
                }
                MenuCmd::Act(Action::DisconnectAll) if !self.root_visible => self.disconnect_servers(None),
                MenuCmd::Act(Action::CheckForUpdates) if !self.root_visible => {
                    self.reopen_last_window(ctx);
                    self.check_for_updates(true);
                }
                _ => {
                    if self.focused > 0 {
                        if let Some((_, win)) = self.extras.get_mut(self.focused - 1) {
                            win.apply_menu_cmd(cmd, ctx);
                        }
                    } else if self.root_visible {
                        self.root.apply_menu_cmd(cmd, ctx);
                    }
                }
            }
        }

        self.poll_updates();

        if !self.root_visible {
            if let Some(mut m) = self.root.menu.take() {
                m.sync_no_windows(&self.root);
                self.root.menu = Some(m);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.root_visible && ctx.input(|i| i.viewport().focused == Some(true)) {
            self.focused = 0;
        }

        if self.root_visible {
            self.root.frame_ui(ui);
            let root_close = self.root.want_close_window || ctx.input(|i| i.viewport().close_requested());
            self.root.want_close_window = false;
            if root_close && !self.quitting && self.root.screenshot.is_none() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.root.settings.save();
                self.root.sidebar.save();
                if !self.extras.is_empty() {
                    // the window goes away (with no other window it is only hidden, to come back)
                    self.root.put_away();
                    let (_, mut promoted) = self.extras.remove(0);
                    promoted.menu = self.root.menu.take();
                    promoted.ns_view = self.root.ns_view.take();
                    promoted.file_icons = self.root.file_icons.clone();
                    promoted.closed = std::mem::take(&mut self.root.closed);
                    promoted.is_secondary = false;
                    promoted.managed_by_host = true;
                    promoted.title_sent.clear();
                    self.root = promoted;
                    self.pending_root_geom = Some((self.root.win_pos, self.root.win_size, self.root.win_maximized));
                    self.focused = 0;
                    self.extras_need_glass = true;
                    self.save_all_sessions();
                    ctx.request_repaint();
                } else {
                    self.root.call_off_drops();
                    self.save_all_sessions();
                    self.root_visible = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    ctx.request_repaint_after(std::time::Duration::from_millis(150));
                }
            }
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }

        let mut close_indices = Vec::new();
        let mut focused_override = None;
        let mut new_win_from_extra = None;
        for (idx, (vp_id, win)) in self.extras.iter_mut().enumerate() {
            if win.title_sent.is_empty() {
                win.title_sent = win.window_title();
            }
            let mut builder = egui::ViewportBuilder::default()
                .with_title(win.title_sent.clone())
                .with_inner_size(win.win_size)
                .with_min_inner_size([820.0, 480.0])
                .with_fullsize_content_view(true)
                .with_titlebar_shown(false)
                .with_title_shown(false)
                .with_transparent(true);
            if let Some(pos) = win.win_pos {
                builder = builder.with_position(pos);
            }
            if win.win_maximized {
                builder = builder.with_maximized(true);
            }
            let mut should_close = false;
            ctx.show_viewport_immediate(*vp_id, builder, |vp_ui, _| {
                let vp_ctx = vp_ui.ctx().clone();
                if vp_ctx.input(|i| i.viewport().focused == Some(true)) {
                    focused_override = Some(idx + 1);
                }
                win.frame_ui(vp_ui);
                if let Some(what) = win.want_new_window.take() {
                    new_win_from_extra = Some(what);
                }
                if win.want_close_window || vp_ctx.input(|i| i.viewport().close_requested()) {
                    win.want_close_window = false;
                    should_close = true;
                }
            });
            if should_close {
                close_indices.push(idx);
            }
        }
        if let Some(f) = focused_override {
            self.focused = f;
        }
        if !close_indices.is_empty() {
            for idx in close_indices.into_iter().rev() {
                self.extras.remove(idx).1.put_away();
            }
            ctx.request_repaint();
            if self.focused > self.extras.len() {
                self.focused = 0;
            }
            self.save_all_sessions();
        }
        let windows = std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, win)| win));
        let disconnect: Vec<_> = windows.filter_map(|win| win.want_disconnect.take()).collect();
        for server in disconnect {
            self.disconnect_servers(server.as_ref());
            ctx.request_repaint();
        }
        if let Some(what) = self.root.want_new_window.take().or(new_win_from_extra) {
            self.open_window_showing(&ctx, what);
        }

        if self.extras_need_glass {
            self.extras_need_glass = false;
            #[cfg(target_os = "macos")]
            {
                crate::mac::apply_appearance_all(self.root.settings.theme.is_dark());
                let active = crate::mac::apply_liquid_glass_all(self.root.settings.liquid_glass);
                self.root.glass_on = active;
                for (_, a) in &mut self.extras {
                    a.glass_on = active;
                }
            }
        }

        self.sync_shared();
        self.refresh_titles(&ctx);
        if self.root.session_dirty.take().is_some() || self.extras.iter_mut().any(|(_, a)| a.session_dirty.take().is_some()) {
            self.session_dirty.get_or_insert_with(std::time::Instant::now);
        }
        if self.session_dirty.map(|t| t.elapsed() > std::time::Duration::from_secs(2)).unwrap_or(false) {
            self.save_all_sessions();
            self.session_dirty = None;
        }

        if let Some(mut m) = self.root.menu.take() {
            if !self.root_visible {
                m.sync_no_windows(&self.root);
            } else {
                let target = if self.focused > 0 {
                    self.extras.get(self.focused - 1).map(|(_, a)| a).unwrap_or(&self.root)
                } else {
                    &self.root
                };
                let keys_on = target.dialog.is_none() && target.inline_edit.is_none() && ctx.memory(|mem| mem.focused().is_none());
                m.sync(target, keys_on);
            }
            self.root.menu = Some(m);
        }
    }
}

impl App {
    /// One frame of the whole window.
    pub fn frame_ui(&mut self, ui: &mut egui::Ui) {
        crate::theme::set_active(self.settings.theme);
        let focused = ui.ctx().input(|i| i.viewport().focused.unwrap_or(false));
        self.templates.refresh(focused);
        let ctx = ui.ctx().clone();
        let vp = ctx.input(|i| i.viewport().clone());
        let minimized = vp.minimized.unwrap_or(false);
        if !minimized {
            if let Some(outer) = vp.outer_rect {
                let p = [outer.min.x, outer.min.y];
                if self.win_pos.map(|old| (old[0] - p[0]).abs() > 1.0 || (old[1] - p[1]).abs() > 1.0).unwrap_or(true) {
                    self.win_pos = Some(p);
                    self.session_changed();
                }
            }
            if let Some(inner) = vp.inner_rect {
                let sz = [inner.width(), inner.height()];
                if sz[0] >= 200.0 && sz[1] >= 200.0 && ((sz[0] - self.win_size[0]).abs() > 1.0 || (sz[1] - self.win_size[1]).abs() > 1.0) {
                    self.win_size = sz;
                    self.session_changed();
                }
            }
            if let Some(max) = vp.maximized {
                if max != self.win_maximized {
                    self.win_maximized = max;
                    self.session_changed();
                }
            }
        }
        if self.file_icons.is_none() {
            self.file_icons = Some(crate::file_icons::load_atlas(&ctx));
        }
        self.poll();
        self.poll_app_icons();
        crate::thumbs::poll(&ctx);
        // a dialog waiting for its turn opens before any keys reach what is behind it
        if self.dialog.is_none() {
            self.dialog = self.waiting_dialogs.pop_front();
        }
        if !self.managed_by_host {
            self.menu_events(&ctx);
        }
        // the mouse's back and forward buttons (and the swipes mouse tools send for them),
        // for the pane under the pointer
        // One step per frame at most: a folder's path changes only once its listing
        // arrives, so several steps at once would go back from the same place twice.
        if !self.managed_by_host || vp.focused != Some(false) {
            let (back, fwd) = crate::mac::take_nav();
            if back != fwd && self.dialog.is_none() {
                let side = self.hover_pane.unwrap_or(self.active);
                if back > fwd {
                    self.go_back(side);
                } else {
                    self.go_forward(side);
                }
            }
        }
        // Tab switches panes here: with nothing focused, egui would also hand the keyboard
        // to the first text field or button (which turns the menu shortcuts off)
        let tab = ctx.input(|i| i.key_pressed(egui::Key::Tab));
        if tab && self.dialog.is_none() && ctx.memory(|m| m.focused().is_none()) {
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        self.hover_pane = None;
        self.keys(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            // into the pane under the pointer, else the active one
            let side = self.drop_hover.as_ref().and_then(|t| match t {
                DropTarget::Pane(s) | DropTarget::Folder { side: s, .. } => Some(*s),
                _ => None,
            });
            self.upload_dropped(side.unwrap_or(self.active), dropped);
        }
        if !self.managed_by_host && ctx.input(|i| i.viewport().close_requested()) && self.screenshot.is_none() {
            self.settings.save();
            self.sidebar.save();
            self.save_session();
        }
        // finished lines ask for their own frame when they are due to leave (in `poll`)
        if self.jobs.iter().any(|j| j.finished.is_none()) || self.panes.all().any(|p| p.loading.is_some() || !p.sizing.is_empty() || !p.cols_pending.is_empty()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        if matches!(self.dialog, Some(Dialog::Find { running: true, .. }) | Some(Dialog::Sync { comparing: true, .. }) | Some(Dialog::Info { result: None, .. })) {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        let pal = crate::theme::palette();
        let glass = self.glass_active();
        let with_alpha = |c: Color32, a: u8| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a);
        let sidebar_fill = if glass { with_alpha(pal.sidebar_bg, if pal.dark { 175 } else { 165 }) } else { pal.sidebar_bg };
        let bar_fill = if glass { with_alpha(pal.toolbar_bg, if pal.dark { 195 } else { 192 }) } else { pal.toolbar_bg };
        let central_fill = if glass { Color32::TRANSPARENT } else { pal.bg };
        let bar_stroke = Stroke::new(1.0, if glass { Color32::from_rgba_unmultiplied(if pal.dark { 255 } else { 0 }, if pal.dark { 255 } else { 0 }, if pal.dark { 255 } else { 0 }, 24) } else { pal.line });

        if !self.settings.sidebar_hidden {
            let w = self.settings.sidebar_width.clamp(140.0, 400.0);
            let resp = egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(w)
                .size_range(140.0..=400.0)
                .frame(egui::Frame::new().fill(sidebar_fill).stroke(Stroke::new(1.0, pal.line)))
                .show(ui, |ui| self.sidebar(ui));
            let nw = resp.response.rect.width();
            if (nw - self.settings.sidebar_width).abs() > 0.5 {
                self.settings.sidebar_width = nw;
                self.settings_changed();
            }
        }
        egui::Panel::top("toolbar")
            .exact_size(TOOLBAR_H)
            .frame(egui::Frame::new().fill(bar_fill).stroke(bar_stroke))
            .show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(bar_fill).stroke(bar_stroke).inner_margin(egui::Margin::symmetric(0, 3)))
            .show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(central_fill)).show(ui, |ui| self.layout_panes(ui));
        let had_dialog = self.dialog.is_some();
        crate::dialogs::show(self, &ctx);
        // the next waiting dialog shows on the next frame, without waiting for input
        if self.dialog.is_none() && !self.waiting_dialogs.is_empty() {
            ctx.request_repaint();
        }
        // a dialog that just closed takes the keyboard with it, so the menu shortcuts and
        // the panes have it again right away
        if had_dialog && self.dialog.is_none() {
            ctx.memory_mut(|m| m.stop_text_input());
        }
        self.typing = self.inline_edit.is_some() || ctx.memory(|m| m.focused().is_some());
        self.finish_pointer(&ctx);
        // the menu bar's shortcuts stay off while a dialog or a text field has the keyboard
        if !self.managed_by_host {
            let keys_on = self.dialog.is_none() && self.inline_edit.is_none() && ctx.memory(|m| m.focused().is_none());
            if let Some(mut m) = self.menu.take() {
                m.sync(self, keys_on);
                self.menu = Some(m);
            }
        }
        self.screenshot_tick(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home folder of its own, so the test never reads or writes the person's settings.
    fn test_app() -> (egui::Context, App) {
        let home = std::env::temp_dir().join(format!("flyexplorer-ui-test-{}", std::process::id()));
        for d in ["Desktop", "Documents", "Downloads", "work/a", "work/b"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::write(home.join("work/one.txt"), "1").unwrap();
        // SAFETY: set before anything else in this test process reads HOME
        unsafe { std::env::set_var("HOME", &home) };
        let ctx = egui::Context::default();
        let app = App::with_ctx(ctx.clone(), Some(home.join("never.png")));
        (ctx, app)
    }

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1240.0, 760.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.frame_ui(ui));
        out.textures_delta.clear();
    }

    fn click(ctx: &egui::Context, app: &mut App, at: Pos2) {
        frame(ctx, app, vec![egui::Event::PointerMoved(at)]);
        frame(ctx, app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
        frame(ctx, app, vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
        frame(ctx, app, vec![]);
    }

    fn drag(ctx: &egui::Context, app: &mut App, from: Pos2, to: Pos2) {
        frame(ctx, app, vec![egui::Event::PointerMoved(from)]);
        frame(ctx, app, vec![egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
        for k in 1..=10 {
            let p = from + (to - from) * (k as f32 / 10.0);
            frame(ctx, app, vec![egui::Event::PointerMoved(p)]);
        }
        frame(ctx, app, vec![egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
        frame(ctx, app, vec![]);
    }

    /// Runs frames until `done` holds (folder listings arrive from other threads).
    fn wait(ctx: &egui::Context, app: &mut App, done: impl Fn(&App) -> bool) -> bool {
        within(ctx, app, 500, done)
    }

    /// `wait` for a number of frames: to see that something doesn't happen.
    fn within(ctx: &egui::Context, app: &mut App, frames: usize, done: impl Fn(&App) -> bool) -> bool {
        for _ in 0..frames {
            if done(app) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            frame(ctx, app, vec![]);
        }
        done(app)
    }

    #[test]
    fn new_document_from_templates() {
        let (ctx, mut app) = test_app();
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let t = home.join("from-templates");
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("a folder")).unwrap();
        std::fs::write(t.join("report.txt"), "quarterly").unwrap();
        let s = |p: PathBuf| p.to_string_lossy().to_string();
        let listed = |a: &App, name: &str| a.panes[0].entries.iter().any(|e| e.name == name);

        // ---- the Templates folder starts with blank Office files
        let dir = app.templates.dir.clone();
        assert!(dir.starts_with(&home), "templates outside the test home: {dir:?}");
        let offered = |a: &App, want: &str| a.templates.list.iter().any(|x| x.label == want);
        let built_in = ["Excel Workbook", "PowerPoint Presentation", "Word Document"];
        assert!(wait(&ctx, &mut app, |a| built_in.iter().all(|w| offered(a, w))), "blank Office templates not offered");

        // ---- a file put there is offered
        std::fs::write(dir.join("Letterhead.docx"), "letterhead").unwrap();
        app.templates.invalidate();
        assert!(wait(&ctx, &mut app, |a| offered(a, "Letterhead")), "Letterhead not offered");
        let letterhead = dir.join("Letterhead.docx");

        // ---- choosing it names an untitled file with its extension and copies it
        app.active = 0;
        app.navigate(0, s(t.clone()), false, None);
        assert!(wait(&ctx, &mut app, |a| a.panes[0].path == s(t.clone()) && a.panes[0].entries.len() == 2), "folder not listed");
        app.start_inline_template(0, letterhead.clone());
        assert_eq!(app.inline_edit.as_ref().map(|e| e.text.as_str()), Some("untitled.docx"));
        app.commit_inline_edit();
        assert!(wait(&ctx, &mut app, |a| listed(a, "untitled.docx")), "untitled.docx not made");
        let copied = |file: &str, want: &[u8]| std::fs::read(t.join(file)).map(|got| got == want).unwrap_or(false);
        assert!(wait(&ctx, &mut app, |_| copied("untitled.docx", b"letterhead")), "untitled.docx has the wrong contents");

        // ---- the next one gets a free name; a name already there is never written over
        app.start_inline_template(0, letterhead.clone());
        assert_eq!(app.inline_edit.as_ref().map(|e| e.text.as_str()), Some("untitled 2.docx"));
        app.cancel_inline_edit();
        std::fs::write(t.join("taken.docx"), "mine").unwrap();
        app.new_from_template(0, "taken.docx".into(), letterhead.clone());
        let idle = |a: &App| a.jobs.iter().all(|j| j.finished.is_some());
        assert!(wait(&ctx, &mut app, |a| a.dialog.is_some() && idle(a)), "no error for a name already there");
        assert_eq!(std::fs::read(t.join("taken.docx")).unwrap(), b"mine");
        app.dialog = None;

        // ---- a blank Word template copies as a real package
        let word = app.templates.list.iter().position(|x| x.label == "Word Document").unwrap();
        app.new_from_template(0, "Notes.docx".into(), app.templates.list[word].path.clone());
        let package = |a: &App| idle(a) && std::fs::read(t.join("Notes.docx")).map(|b| b.starts_with(b"PK")).unwrap_or(false);
        assert!(wait(&ctx, &mut app, package), "Notes.docx not made as a zip package");

        // ---- Save as Template copies the chosen file in; folders can't be templates
        app.refresh(0);
        assert!(wait(&ctx, &mut app, |a| listed(a, "report.txt") && listed(a, "Notes.docx")), "folder not refreshed");
        app.panes[0].select_only("a folder");
        assert!(!app.enabled(Action::SaveAsTemplate));
        app.panes[0].select_only("report.txt");
        assert!(app.enabled(Action::SaveAsTemplate));
        assert_eq!(app.menu_label(Action::SaveAsTemplate), "Save “report.txt” as Template");
        app.fire(Action::SaveAsTemplate);
        assert!(wait(&ctx, &mut app, |a| a.templates.list.iter().any(|x| x.label == "report")), "report not offered");
        assert_eq!(std::fs::read(dir.join("report.txt")).unwrap(), b"quarterly");

        // ---- Open Templates Folder shows it in the pane
        app.fire(Action::OpenTemplatesFolder);
        assert!(wait(&ctx, &mut app, |a| a.panes[a.active].path == s(dir.clone())), "templates folder not shown");
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn fold_folders_in_list_view() {
        use crate::app::{local_conn, Dest};
        use crate::jobs::{Item, Kind};
        let (ctx, mut app) = test_app();
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let t = home.join("fold");
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("sub/deeper")).unwrap();
        std::fs::write(t.join("sub/inner.txt"), "i").unwrap();
        std::fs::write(t.join("sub/deeper/x.txt"), "x").unwrap();
        std::fs::write(t.join("top.txt"), "t").unwrap();
        let s = |p: PathBuf| p.to_string_lossy().to_string();
        let key = |k: egui::Key| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let shown = |a: &App| a.panes[0].visible(true, "").into_iter().map(|i| a.panes[0].entries[i].name.clone()).collect::<Vec<_>>();
        app.settings.fold_folders = true;
        app.settings.folders_first = true;
        app.active = 0;
        app.panes[0].view = ViewMode::List;
        app.panes[0].group_by = GroupBy::None;
        app.navigate(0, s(t.clone()), false, None);
        assert!(wait(&ctx, &mut app, |a| a.panes[0].path == s(t.clone()) && a.panes[0].entries.len() == 2), "folder not listed");

        // ---- right arrow unfolds the folder under the cursor; its contents follow it
        app.panes[0].select_only("sub");
        frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight)]);
        assert!(wait(&ctx, &mut app, |a| a.panes[0].entries.iter().any(|e| e.name == "sub/inner.txt")), "sub didn't unfold");
        assert_eq!(shown(&app), vec!["sub", "sub/deeper", "sub/inner.txt", "top.txt"]);
        app.panes[0].select_only("sub/inner.txt");
        let items = app.panes[0].target_items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, s(t.join("sub/inner.txt")));
        assert_eq!(items[0].name, "inner.txt");

        // ---- a second level
        app.panes[0].select_only("sub/deeper");
        frame(&ctx, &mut app, vec![key(egui::Key::ArrowRight)]);
        assert!(wait(&ctx, &mut app, |a| a.panes[0].entries.iter().any(|e| e.name == "sub/deeper/x.txt")), "deeper didn't unfold");
        assert_eq!(shown(&app), vec!["sub", "sub/deeper", "sub/deeper/x.txt", "sub/inner.txt", "top.txt"]);
        // the filter keeps the folders holding a match
        let filtered: Vec<String> = app.panes[0].visible(true, "x.t").into_iter().map(|i| app.panes[0].entries[i].name.clone()).collect();
        assert_eq!(filtered, vec!["sub", "sub/deeper", "sub/deeper/x.txt"]);

        // ---- a folder and something inside it, both selected: the folder alone is acted on
        app.panes[0].selected = ["sub".to_string(), "sub/inner.txt".to_string(), "top.txt".to_string()].into_iter().collect();
        let paths: Vec<String> = app.panes[0].selected_items().into_iter().map(|i| i.path).collect();
        assert_eq!(paths, vec![s(t.join("sub")), s(t.join("top.txt"))]);
        // re-sorting keeps the cursor on the same entry
        app.panes[0].select_only("sub/inner.txt");
        app.panes[0].asc = false;
        app.panes[0].sort_entries(true);
        assert_eq!(app.panes[0].entries[app.panes[0].cursor.unwrap()].name, "sub/inner.txt");
        app.panes[0].asc = true;
        app.panes[0].sort_entries(true);
        // two items of one name from different folders don't go into one folder together
        std::fs::write(t.join("sub/deeper/top.txt"), "d").unwrap();
        let twins = vec![
            Item { path: s(t.join("top.txt")), name: "top.txt".into(), is_dir: false, size: None, modified: None, to_name: None },
            Item { path: s(t.join("sub/deeper/top.txt")), name: "top.txt".into(), is_dir: false, size: None, modified: None, to_name: None },
        ];
        let jobs_before = app.jobs.len();
        let dest = Dest { conn: local_conn(), dir: s(t.join("sub")), title: "sub".into(), local: true };
        app.transfer_items(Kind::Move, local_conn(), String::new(), true, twins, dest, None);
        assert_eq!(app.jobs.len(), jobs_before, "a clashing move started");
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m.contains("top.txt")));
        app.dialog = None;
        std::fs::remove_file(t.join("sub/deeper/top.txt")).unwrap();

        // Select All with a filter leaves out folders shown only for a match inside them
        let all: Vec<String> = app.panes[0].selectable(true, "x.t").into_iter().map(|i| app.panes[0].entries[i].name.clone()).collect();
        assert_eq!(all, vec!["sub/deeper/x.txt"]);
        // names that differ only in case clash too (the Mac's disks ignore case)
        let cased = vec![
            Item { path: s(t.join("top.txt")), name: "top.txt".into(), is_dir: false, size: None, modified: None, to_name: None },
            Item { path: s(t.join("sub/deeper/Top.txt")), name: "Top.txt".into(), is_dir: false, size: None, modified: None, to_name: None },
        ];
        let dest = Dest { conn: local_conn(), dir: s(t.join("sub")), title: "sub".into(), local: true };
        app.transfer_items(Kind::Move, local_conn(), String::new(), true, cased, dest, None);
        assert_eq!(app.jobs.len(), jobs_before, "a case-clashing move started");
        app.dialog = None;

        // ---- a refresh keeps folders unfolded and lists them again
        std::fs::write(t.join("sub/new.txt"), "n").unwrap();
        app.refresh(0);
        assert!(wait(&ctx, &mut app, |a| a.panes[0].entries.iter().any(|e| e.name == "sub/new.txt")), "unfolded folder not listed again");
        assert!(app.panes[0].entries.iter().any(|e| e.name == "sub/deeper/x.txt"));

        // ---- renaming inside an unfolded folder renames there, and selects the result
        app.inline_edit = None;
        app.panes[0].select_only("sub/inner.txt");
        app.start_rename(0);
        match &app.inline_edit {
            Some(InlineEdit { kind: InlineKind::Rename { old, .. }, text, .. }) => {
                assert_eq!(old, "sub/inner.txt");
                assert_eq!(text, "inner.txt");
            }
            _ => panic!("no inline rename"),
        }
        app.inline_edit.as_mut().unwrap().text = "renamed.txt".into();
        app.commit_inline_edit();
        assert!(wait(&ctx, &mut app, |a| a.panes[0].selected.contains("sub/renamed.txt")), "renamed item not selected");
        assert!(t.join("sub/renamed.txt").exists() && !t.join("sub/inner.txt").exists() && !t.join("renamed.txt").exists());

        // ---- left arrow goes to the enclosing folder, then folds it
        app.panes[0].select_only("sub/deeper/x.txt");
        frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft)]);
        assert!(app.panes[0].selected.contains("sub/deeper"));
        frame(&ctx, &mut app, vec![key(egui::Key::ArrowLeft)]);
        assert!(!app.panes[0].expanded.contains("sub/deeper"));
        assert!(!app.panes[0].entries.iter().any(|e| e.name.starts_with("sub/deeper/")));
        assert!(app.panes[0].expanded.contains("sub"));

        // ---- another view (or the setting off) folds everything
        app.panes[0].view = ViewMode::Icons;
        frame(&ctx, &mut app, vec![]);
        assert!(app.panes[0].expanded.is_empty());
        assert_eq!(shown(&app), vec!["sub", "top.txt"]);
        let _ = std::fs::remove_dir_all(&t);
    }

    /// A server that is reached nowhere: everything fails, and nothing is on this Mac.
    struct Nowhere;

    impl crate::vfs::Vfs for Nowhere {
        fn label(&self) -> String {
            "nowhere".into()
        }
        fn kind(&self) -> &'static str {
            "SMB"
        }
        fn home(&mut self) -> crate::vfs::Res<String> {
            Ok("/".into())
        }
        fn list(&mut self, _: &str) -> crate::vfs::Res<Vec<crate::vfs::Entry>> {
            Err("nowhere".into())
        }
        fn mkdir(&mut self, _: &str) -> crate::vfs::Res<()> {
            Err("nowhere".into())
        }
        fn remove_file(&mut self, _: &str) -> crate::vfs::Res<()> {
            Err("nowhere".into())
        }
        fn remove_dir(&mut self, _: &str) -> crate::vfs::Res<()> {
            Err("nowhere".into())
        }
        fn rename(&mut self, _: &str, _: &str) -> crate::vfs::Res<()> {
            Err("nowhere".into())
        }
        fn download(&mut self, _: &str, _: &std::path::Path, _: &mut dyn FnMut(u64)) -> crate::vfs::Res<()> {
            Err("nowhere".into())
        }
        fn upload(&mut self, _: &std::path::Path, _: &str, _: &mut dyn FnMut(u64)) -> crate::vfs::Res<()> {
            Err("nowhere".into())
        }
    }

    /// Part of `window_interactions` (each test of its own would set HOME again while another
    /// runs): finished lines in the bottom bar leave on their own, even in an idle window.
    fn finished_job_lines_leave(ctx: &egui::Context, app: &mut App) {
        use crate::app::{local_conn, Dest, JOB_SHOWN};
        use crate::jobs::{Item, Kind};
        use std::time::{Duration, Instant};
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let t = home.join("job-lines");
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("to")).unwrap();
        std::fs::write(t.join("note.txt"), "n").unwrap();
        let s = |p: PathBuf| p.to_string_lossy().to_string();
        let item = |name: &str| Item { path: s(t.join(name)), name: name.into(), is_dir: false, size: None, modified: None, to_name: None };
        let dest = Dest { conn: local_conn(), dir: s(t.join("to")), title: "to".into(), local: true };
        // done, and both panes listed again: nothing left that changes settings or the session
        let quiet = |a: &App| {
            !a.jobs.is_empty() && a.jobs.iter().all(|j| j.finished.is_some()) && a.panes.all().all(|p| p.loading.is_none() && p.sizing.is_empty() && p.cols_pending.is_empty())
        };
        app.dialog = None;
        app.waiting_dialogs.clear();
        app.jobs.clear();
        // a missing file fails at once instead of after the retries
        let retry = app.settings.retry;
        app.settings.retry = false;
        // one frame without the screenshot mode, which asks for every frame (and keeps settings
        // and the session from being saved, so it is back on between frames): the wait egui is
        // then asked for
        let idle_frame = |app: &mut App| {
            let screenshot = app.screenshot.take();
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1240.0, 760.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.frame_ui(ui));
            out.textures_delta.clear();
            app.screenshot = screenshot;
            out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX)
        };
        // frames until nothing more is asked for at once
        let settled = |app: &mut App| {
            let mut delay = Duration::ZERO;
            for _ in 0..50 {
                delay = idle_frame(app);
                if delay > Duration::from_millis(250) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            delay
        };
        let long_ago = || Instant::now().checked_sub(JOB_SHOWN + Duration::from_millis(100)).expect("the Mac has been up a few seconds");
        let due = |delay: Duration| delay > Duration::from_secs(2) && delay <= JOB_SHOWN + Duration::from_millis(100);

        // ---- a finished copy: the idle window asks for the frame that takes its line away
        app.start_transfer_to(Kind::Copy, local_conn(), s(t.clone()), vec![item("note.txt")], dest.clone(), crate::settings::Policy::Replace);
        assert!(wait(ctx, app, quiet), "copy didn't finish");
        assert!(matches!(app.jobs[0].finished, Some(Ok(()))));
        assert!(t.join("to/note.txt").exists());
        let delay = settled(app);
        assert!(due(delay), "the Done line doesn't ask for its frame: {delay:?}");
        app.jobs[0].started = long_ago();
        let delay = idle_frame(app);
        assert!(app.jobs.is_empty(), "the Done line stayed");
        assert!(delay > JOB_SHOWN, "frames still asked for after the Done line left: {delay:?}");

        // ---- a copy that fails leaves too, after the same few seconds
        app.start_transfer_to(Kind::Copy, local_conn(), s(t.clone()), vec![item("gone.txt")], dest, crate::settings::Policy::Replace);
        assert!(wait(ctx, app, quiet), "failing copy didn't finish");
        assert!(matches!(app.jobs[0].finished, Some(Err(_))));
        app.dialog = None;
        app.waiting_dialogs.clear();
        let delay = settled(app);
        assert!(due(delay), "the Stopped line doesn't ask for its frame: {delay:?}");
        app.jobs[0].started = long_ago();
        let delay = idle_frame(app);
        assert!(app.jobs.is_empty(), "the Stopped line stayed");
        assert!(delay > JOB_SHOWN, "frames still asked for after the Stopped line left: {delay:?}");

        app.settings.retry = retry;
        let _ = std::fs::remove_dir_all(&t);
    }

    /// Called from `window_interactions` (each test of its own would set HOME again while
    /// another runs).
    fn busy_connections_and_background_errors(ctx: &egui::Context, app: &mut App) {
        use crate::jobs::{Conn, Msg};
        use std::sync::{Arc, Mutex};
        app.dialog = None;
        app.waiting_dialogs.clear();
        // a folder with something in it is shown (an error for another folder must not
        // empty it)
        app.panes[0].entries = vec![crate::vfs::Entry { name: "shown.txt".into(), ..Default::default() }];

        // ---- a folder that couldn't be opened while a dialog is open: said once it closes
        app.dialog = Some(Dialog::Message("already open".into()));
        // (a listing still on its way for this tab no longer counts)
        app.panes[0].seq += 1;
        let (uid, seq) = (app.panes[0].uid, app.panes[0].seq);
        let path = format!("{}/nowhere", app.panes[0].path);
        app.tx.send(Msg::Listed { uid, seq, path, result: Err("boom".into()), select: None }).unwrap();
        frame(ctx, app, vec![]);
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m == "already open"), "the open dialog was replaced");
        assert!(app.waiting_dialogs.iter().any(|d| matches!(d, Dialog::Message(m) if m == "boom")), "the listing error was dropped");
        app.dialog = None;
        app.waiting_dialogs.clear();

        // ---- a share tab whose connection a job holds: the window doesn't wait for it
        // (held until the test says so; a window that waits would be let go after a while,
        // so a regression fails instead of hanging)
        let busy: Conn = Arc::new(Mutex::new(Box::new(Nowhere) as Box<dyn crate::vfs::Vfs>));
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let busy = busy.clone();
            std::thread::spawn(move || {
                let _g = busy.lock().unwrap();
                held_tx.send(()).unwrap();
                let _ = go_rx.recv_timeout(std::time::Duration::from_secs(10));
            })
        };
        held_rx.recv().unwrap();
        let old_conn = std::mem::replace(&mut app.panes[0].conn, busy.clone());
        let (old_proto, old_path, old_on) = (app.panes[0].protocol, app.panes[0].path.clone(), app.panes[0].on_server);
        app.panes[0].protocol = Some(crate::favorites::Protocol::Smb);
        app.panes[0].on_server = true;
        app.panes[0].path = "/share".into();
        app.panes[0].entries = vec![crate::vfs::Entry { name: "a.txt".into(), ..Default::default() }];
        app.panes[0].select_only("a.txt");
        app.active = 0;
        let t = std::time::Instant::now();
        app.copy_items(false);
        assert!(app.clip.as_ref().is_some_and(|c| c.items.len() == 1));
        // the connection for that tab failed again (a reconnect): it isn't waited on either
        let uid = app.panes[0].uid;
        app.tx.send(Msg::Connected { uid, result: Err("refused".into()), fav: crate::favorites::Favorite::new(), goto: None }).unwrap();
        frame(ctx, app, vec![]);
        let waited = t.elapsed();
        assert!(busy.try_lock().is_err(), "the connection was let go before the window was done");
        go_tx.send(()).unwrap();
        holder.join().unwrap();
        assert!(waited < std::time::Duration::from_secs(5), "the window waited for a busy connection");
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m.contains("refused")));
        assert_eq!(app.panes[0].protocol, Some(crate::favorites::Protocol::Smb), "a working server tab was reset");
        app.panes[0].conn = old_conn;
        app.panes[0].protocol = old_proto;
        app.panes[0].on_server = old_on;
        app.panes[0].path = old_path;
        app.clip = None;
        app.dialog = None;
    }

    #[test]
    fn a_connected_server_is_disconnected_from_the_sidebar() {
        let (mut fav, conn, _) = crate::connections::tests::fake("sidebar", false);
        fav.id = 7;
        let ctx = egui::Context::default();
        let png = std::env::temp_dir().join(format!("flyexplorer-sidebar-{}.png", std::process::id()));
        let mut app = App::with_ctx_window(ctx.clone(), Some(png), false);
        app.favorites = vec![fav.clone()];
        app.sidebar.groups = vec![crate::sidebar::Group { id: 1, name: "Servers".into(), kind: GroupKind::Servers, items: vec![SItem::Server { fav: 7 }], collapsed: false }];
        app.settings.sidebar_hidden = false;
        let button = |ctx: &egui::Context| ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("test-disconnect").with(7u64)));

        // ---- no tab shows the server, and it can still be disconnected
        crate::connections::set_aside(&conn.upgrade().unwrap());
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        let tabs = app.panes.all().count();
        click(&ctx, &mut app, button(&ctx).expect("no Disconnect button").center());
        assert_eq!(app.want_disconnect.take().flatten().map(|f| f.id), Some(7));
        assert_eq!(app.panes.all().count(), tabs, "the click must not open the server too");

        // ---- once disconnected the button is gone
        crate::connections::close_idle(&fav);
        ctx.data_mut(|d| d.remove::<Rect>(egui::Id::unique("test-disconnect").with(7u64)));
        frame(&ctx, &mut app, vec![]);
        assert!(button(&ctx).is_none());
    }

    #[test]
    fn files_dropped_on_sidebar_rows_go_into_them() {
        use crate::connections::{self, tests::fake_for};
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("flyexplorer-side-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["from/dir", "local", "start", "deep"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"] {
            std::fs::write(root.join("from").join(f), f).unwrap();
        }
        let s = |p: &str| root.join(p).to_string_lossy().to_string();
        let mut server = crate::favorites::Favorite::new();
        server.id = 70;
        server.host = "127.0.0.1".into();
        server.port = 1;
        server.username = "side-drop".into();
        server.path = s("start");
        let (server, conn, _) = fake_for(server, false);
        connections::set_aside(&conn.upgrade().unwrap());
        let mut nobody = server.clone();
        nobody.id = 71;
        nobody.username = "side-drop-nobody".into();

        let mut app = App::with_ctx_window(ctx.clone(), Some(root.join("never.png")), false);
        app.favorites = vec![server.clone(), nobody];
        app.settings.sidebar_hidden = false;
        app.settings.policy = crate::settings::Policy::Ask;
        let items = vec![
            SItem::Folder { name: String::new(), path: s("local") },
            SItem::Server { fav: 70 },
            SItem::Remote { fav: 70, name: String::new(), path: s("deep") },
            SItem::Server { fav: 71 },
        ];
        app.sidebar.groups = vec![crate::sidebar::Group { id: 1, name: "Mine".into(), kind: GroupKind::Custom, items, collapsed: false }];
        app.active = 0;
        app.navigate(0, s("from"), false, None);
        assert!(wait(&ctx, &mut app, |a| a.panes[0].path == s("from") && a.panes[0].entries.len() == 7), "folder not listed");

        // drags an item of the pane to `at` (0 top, 1 bottom) of a sidebar row
        let drop_on = |app: &mut App, name: &str, row: usize, at: f32, mods: Modifiers| {
            frame(&ctx, app, vec![]);
            let rows: Vec<(Rect, usize, Option<usize>)> = ctx.data(|d| d.get_temp(egui::Id::unique("test-sidebar-rows"))).expect("sidebar drawn");
            let r = rows.iter().find(|(_, _, i)| *i == Some(row)).unwrap().0;
            let (from, to) = (Pos2::new(700.0, 600.0), Pos2::new(r.center().x, r.top() + r.height() * at));
            let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: mods };
            frame(&ctx, app, vec![egui::Event::PointerMoved(from)]);
            frame(&ctx, app, vec![button(from, true)]);
            // (the press was on empty space: no rubber band)
            app.panes[0].select_only(name);
            app.start_drag(0, name);
            app.marquee = None;
            assert!(app.drag.as_ref().is_some_and(|d| d.items.len() == 1));
            frame(&ctx, app, vec![egui::Event::PointerMoved(to)]);
            frame(&ctx, app, vec![egui::Event::ModifiersChanged(mods), button(to, false)]);
            frame(&ctx, app, vec![egui::Event::ModifiersChanged(Modifiers::NONE)]);
            assert!(app.drag.is_none());
        };
        let there = |p: &str| root.join(p).exists();

        // ---- a folder on this Mac: moved on the same disk, copied with Option
        drop_on(&mut app, "a.txt", 0, 0.5, Modifiers::NONE);
        assert!(wait(&ctx, &mut app, |_| there("local/a.txt") && !there("from/a.txt")), "a.txt not moved");
        drop_on(&mut app, "b.txt", 0, 0.5, Modifiers::ALT);
        assert!(wait(&ctx, &mut app, |_| there("local/b.txt")), "b.txt not copied");
        assert!(there("from/b.txt"));
        // only folders are added to the sidebar, so a file's whole row is the folder
        drop_on(&mut app, "c.txt", 0, 0.05, Modifiers::NONE);
        assert!(wait(&ctx, &mut app, |_| there("local/c.txt")), "c.txt not moved");

        // ---- a folder goes into the row, or between two rows as a favorite
        drop_on(&mut app, "dir", 0, 0.05, Modifiers::NONE);
        assert_eq!(app.sidebar.groups[0].items[0], SItem::Folder { name: String::new(), path: s("from/dir") });
        assert!(there("from/dir"));
        // nor does it go into its own row
        drop_on(&mut app, "dir", 0, 0.5, Modifiers::NONE);
        assert!(there("from/dir") && app.dialog.is_none());
        assert_eq!(app.sidebar.groups[0].items.len(), 5);
        app.sidebar.groups[0].items.remove(0);
        drop_on(&mut app, "dir", 0, 0.5, Modifiers::NONE);
        assert!(wait(&ctx, &mut app, |_| there("local/dir") && !there("from/dir")), "dir not moved");
        assert_eq!(app.sidebar.groups[0].items.len(), 4);

        // ---- servers no tab shows: connected without one, and left connected
        let tabs = app.panes.all().count();
        drop_on(&mut app, "d.txt", 1, 0.5, Modifiers::NONE);
        assert!(wait(&ctx, &mut app, |_| there("start/d.txt")), "d.txt not uploaded: {}", app.jobs.len());
        assert!(there("from/d.txt"), "another place: copied, not moved");
        assert!(wait(&ctx, &mut app, |a| a.jobs.iter().all(|j| j.finished.is_some())));
        drop_on(&mut app, "e.txt", 2, 0.5, Modifiers::NONE);
        assert!(wait(&ctx, &mut app, |_| there("deep/e.txt")), "e.txt not uploaded");
        assert!(wait(&ctx, &mut app, |a| a.jobs.iter().all(|j| j.finished.is_some())));
        assert_eq!(app.panes.all().count(), tabs);
        assert!(connections::is_idle(&server) && app.dialog.is_none());

        // ---- once it is disconnected, undoing the copy doesn't connect it again
        assert!(app.undo.len() >= 2);
        let before = app.undo.len();
        connections::close_all(Some(&server));
        frame(&ctx, &mut app, vec![]);
        assert_eq!(app.undo.len(), before - 2);

        // ---- a server that doesn't answer: nothing happens but a message
        drop_on(&mut app, "f.txt", 3, 0.5, Modifiers::COMMAND);
        let told = |a: &App| matches!(&a.dialog, Some(Dialog::Message(m)) if m.contains("nothing was copied or moved"));
        assert!(wait(&ctx, &mut app, told), "no message");
        assert!(there("from/f.txt") && app.jobs.iter().all(|j| j.finished.is_some()));
        app.dialog = None;

        // ---- stopped, or disconnected, before the server answers: the files stay
        let mut later = server.clone();
        later.id = 72;
        later.username = "side-drop-later".into();
        let (later, conn, _) = fake_for(later, false);
        connections::set_aside(&conn.upgrade().unwrap());
        app.favorites.push(later.clone());
        let pending = |app: &mut App| {
            app.panes[0].select_only("f.txt");
            app.start_drag(0, "f.txt");
            app.finish_drag(Some(DropTarget::SidebarItem(SItem::Server { fav: 72 })), Modifiers::NONE);
            app.jobs.iter().find(|j| j.finished.is_none()).expect("a line in the bottom bar").id
        };
        let job = pending(&mut app);
        app.stop_job(job);
        assert!(app.jobs.iter().all(|j| j.id != job));
        assert!(!within(&ctx, &mut app, 75, |a| there("start/f.txt") || a.dialog.is_some()), "the drop went on");
        assert!(connections::is_idle(&later), "not left connected");
        let job = pending(&mut app);
        app.leave_servers(Some(&later));
        assert!(app.jobs.iter().all(|j| j.id != job));
        assert!(wait(&ctx, &mut app, |_| !connections::is_open(&later)), "connected again");
        assert!(there("from/f.txt") && !there("start/f.txt") && app.dialog.is_none());
        let _ = pending(&mut app);
        app.call_off_drops();
        assert!(!within(&ctx, &mut app, 75, |a| a.dialog.is_some() || a.jobs.iter().any(|j| j.finished.is_none())), "the drop went on");

        // ---- disconnected while asking about a name that exists: answering doesn't connect it
        let mut asking = server.clone();
        asking.id = 73;
        asking.username = "side-drop-asking".into();
        let (asking, conn, _) = fake_for(asking, false);
        connections::set_aside(&conn.upgrade().unwrap());
        app.favorites.push(asking.clone());
        std::fs::write(root.join("start/f.txt"), "old").unwrap();
        app.panes[0].select_only("f.txt");
        app.start_drag(0, "f.txt");
        app.finish_drag(Some(DropTarget::SidebarItem(SItem::Server { fav: 73 })), Modifiers::NONE);
        assert!(wait(&ctx, &mut app, |a| matches!(a.dialog, Some(Dialog::Conflict { .. }))), "no question");
        connections::close_all(Some(&asking));
        let Some(Dialog::Conflict { kind, items, src, src_dir, dest, .. }) = app.dialog.take() else { unreachable!() };
        app.start_transfer_to(kind, src, src_dir, items, dest, crate::settings::Policy::Replace);
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m.contains("disconnected")));
        assert_eq!(std::fs::read_to_string(root.join("start/f.txt")).unwrap(), "old");

        // ---- a folder that is gone, and an SMB server's list of shares, take nothing
        let mut shares = server.clone();
        shares.id = 74;
        shares.protocol = crate::favorites::Protocol::Smb;
        shares.path = String::new();
        app.favorites.push(shares);
        let gone = SItem::Folder { name: String::new(), path: s("gone") };
        for (item, why) in [(gone, "couldn't be opened"), (SItem::Server { fav: 74 }, "shows its shares")] {
            app.dialog = None;
            app.start_drag(0, "f.txt");
            app.finish_drag(Some(DropTarget::SidebarItem(item)), Modifiers::NONE);
            assert!(wait(&ctx, &mut app, |a| matches!(&a.dialog, Some(Dialog::Message(m)) if m.contains(why))), "not told it {why}");
        }
        assert!(there("from/f.txt") && !there("gone"));

        // ---- another key may lead to another account's folder: not the same files
        let mut key = server.clone();
        key.key_path = "/other/key".into();
        assert!(connections::same_files(&server, &server) && !connections::same_files(&server, &key));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The strips drawn in one frame: where each is, and how many items it says are below.
    fn strips(ctx: &egui::Context, app: &mut App) -> Vec<(Rect, usize)> {
        let id = egui::Id::unique("test-more");
        ctx.data_mut(|d| d.remove::<Vec<(Rect, usize)>>(id));
        frame(ctx, app, vec![]);
        ctx.data(|d| d.get_temp(id)).unwrap_or_default()
    }

    #[test]
    fn long_lists_fill_the_pane_and_tell_what_is_below() {
        let (ctx, mut app) = test_app();
        let root = std::env::temp_dir().join(format!("flyexplorer-long-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("few")).unwrap();
        std::fs::create_dir_all(root.join("many")).unwrap();
        std::fs::write(root.join("few/a.txt"), "a").unwrap();
        for i in 1..=30 {
            std::fs::write(root.join(format!("many/f{i}.txt")), "x").unwrap();
            std::fs::write(root.join(format!("many/g{i}.png")), "x").unwrap();
        }
        app.settings.split = Split::Vertical;
        app.settings.single_pane = false;
        let s = |p: &str| root.join(p).to_string_lossy().to_string();
        app.open_local_tab(0, s("many"));
        app.open_local_tab(1, s("few"));
        app.active = 0;
        assert!(wait(&ctx, &mut app, |a| a.panes[0].entries.len() == 60 && a.panes[1].entries.len() == 1));

        // ---- only the list that goes on has a strip, and its rows reach down to it
        let seen = strips(&ctx, &mut app);
        assert_eq!(seen.len(), 1, "{seen:?}");
        let (strip, below) = seen[0];
        click(&ctx, &mut app, Pos2::new(strip.left() + 60.0, strip.top() - ROW_H));
        let last = app.panes[0].cursor.expect("no row just above the strip");
        assert!((59 - below..=60 - below).contains(&last), "row {last} is above the strip, {below} below");

        // ---- at the end nothing is below, and the last row sits right above the strip
        app.panes[0].cursor = Some(59);
        app.panes[0].scroll_to_cursor = true;
        frame(&ctx, &mut app, vec![]);
        assert_eq!(strips(&ctx, &mut app), vec![(strip, 0)]);
        click(&ctx, &mut app, Pos2::new(strip.left() + 60.0, strip.top() - ROW_H / 2.0));
        assert_eq!(app.panes[0].cursor, Some(59));

        // ---- items in a folded group count too
        app.panes[0].group_by = GroupBy::Kind;
        let groups = build_groups(&app.panes[0], &app.panes[0].visible(false, ""), true);
        assert_eq!(groups.len(), 2);
        app.panes[0].collapsed_groups.insert(groups[1].0.clone());
        app.panes[0].cursor = Some(groups[0].2[0]);
        app.panes[0].scroll_to_cursor = true;
        frame(&ctx, &mut app, vec![]);
        let (_, below) = strips(&ctx, &mut app)[0];
        assert!((31..60).contains(&below), "{below} below leaves out the folded group");

        // ---- icons and columns have it as well
        app.panes[0].group_by = GroupBy::None;
        for view in [ViewMode::Icons, ViewMode::Columns] {
            app.panes[0].view = view;
            frame(&ctx, &mut app, vec![]);
            assert!(strips(&ctx, &mut app).iter().any(|(_, below)| (1..60).contains(below)), "no strip in {view:?}");
        }

        // ---- a click on a column's strip isn't one on the column's background
        app.panes[0].select_only("f1.txt");
        let (strip, _) = strips(&ctx, &mut app)[0];
        click(&ctx, &mut app, strip.center());
        assert!(app.panes[0].selected.contains("f1.txt"), "the click cleared the selection");

        // ---- an area too short for a row beside the strip has none
        let area = |h: f32| Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, h));
        assert_eq!(split_more(area(ROW_H + MORE_H - 1.0), 9, ROW_H), (area(ROW_H + MORE_H - 1.0), None));
        assert_eq!(split_more(area(ROW_H + MORE_H), 9, ROW_H).0.height(), ROW_H);
        assert_eq!(split_more(Rect::from_min_max(Pos2::new(0.0, 5.0), Pos2::new(200.0, 0.0)), 0, ROW_H).1, None);

        // ---- a folder's row cut off by the end of the list takes no drops past it
        let mut targets = Vec::new();
        for top in [90.0, 100.0] {
            add_target(&mut targets, area(100.0), area(ROW_H).translate(Vec2::new(0.0, top)), DropTarget::Pane(0));
        }
        assert_eq!(targets.iter().map(|(r, _)| (r.top(), r.bottom())).collect::<Vec<_>>(), [(90.0, 100.0)]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_filter_belongs_to_the_active_pane() {
        let (ctx, mut app) = test_app();
        // a name too long for the path bar
        let root = std::env::temp_dir().join(format!("flyexplorer-filter-{}-{}", std::process::id(), "long".repeat(30)));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for f in ["apple.txt", "banana.txt", "cherry.txt"] {
            std::fs::write(root.join(f), f).unwrap();
        }
        app.settings.split = Split::Vertical;
        app.settings.single_pane = false;
        let dir = root.to_string_lossy().to_string();
        app.open_local_tab(0, dir.clone());
        app.open_local_tab(1, dir);
        app.active = 0;
        assert!(wait(&ctx, &mut app, |a| (0..2).all(|i| a.panes[i].entries.len() == 3)));
        let shown = |app: &App, side: usize| app.panes[side].visible(false, &app.filters[side]).len();
        let filter_box = Pos2::new(1240.0 - 60.0, TOOLBAR_H / 2.0);

        // ---- typing filters the active pane alone
        click(&ctx, &mut app, filter_box);
        frame(&ctx, &mut app, vec![egui::Event::Text("apple".into())]);
        assert_eq!(app.filters, ["apple".to_string(), String::new()]);
        assert_eq!((shown(&app, 0), shown(&app, 1)), (1, 3));

        // ---- the other pane gets its own filter, and the first keeps its
        click(&ctx, &mut app, Pos2::new(1200.0, 600.0));
        assert_eq!(app.active, 1);
        click(&ctx, &mut app, filter_box);
        frame(&ctx, &mut app, vec![egui::Event::Text("an".into())]);
        assert_eq!(app.filters, ["apple".to_string(), "an".to_string()]);

        // ---- Select All takes what the active pane shows
        app.run_action(Action::SelectAll);
        assert_eq!(app.panes[1].selected.iter().collect::<Vec<_>>(), ["banana.txt"]);

        // ---- swapping the panes takes the filters along
        app.swap_panes();
        assert_eq!(app.filters, ["an".to_string(), "apple".to_string()]);
        frame(&ctx, &mut app, vec![]);

        // ---- switching panes from the menu bar takes the keyboard from the filter box
        assert_eq!(app.active, 0);
        click(&ctx, &mut app, filter_box);
        assert!(ctx.memory(|m| m.focused()).is_some(), "the filter box didn't get the keyboard");
        app.run_action(Action::SwitchPane);
        frame(&ctx, &mut app, vec![]);
        assert_eq!(ctx.memory(|m| m.focused()), None);

        // ---- the other pane's filter tag isn't covered by a long path: a click only makes it active
        let seq = app.panes[0].seq;
        let tag = ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("test-filter-tag").with(0usize))).expect("no filter tag");
        click(&ctx, &mut app, tag.center());
        assert_eq!((app.active, app.panes[0].seq), (0, seq));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn window_interactions() {
        let (ctx, mut app) = test_app();
        app.settings.split = Split::Vertical;
        app.settings.single_pane = false;
        app.settings.sidebar_hidden = false;
        for _ in 0..3 {
            frame(&ctx, &mut app, vec![]);
        }

        // ---- a folder in the sidebar opens with one click
        let rows: Vec<(Rect, usize, Option<usize>)> = ctx.data(|d| d.get_temp(egui::Id::unique("test-sidebar-rows"))).expect("sidebar drawn");
        let (g, i) = app
            .sidebar
            .groups
            .iter()
            .enumerate()
            .find_map(|(g, grp)| grp.items.iter().position(|it| matches!(it, SItem::Folder { path, .. } if path.ends_with("/Desktop"))).map(|i| (g, i)))
            .expect("Desktop in the sidebar");
        let row = rows.iter().find(|(_, gg, ii)| *gg == g && *ii == Some(i)).expect("Desktop row drawn").0;
        app.active = 0;
        click(&ctx, &mut app, row.center());
        assert!(wait(&ctx, &mut app, |a| a.panes[0].path.ends_with("/Desktop")), "sidebar click didn't open Desktop: {}", app.panes[0].path);

        // ---- a group header folds its group
        let header = rows.iter().find(|(_, gg, ii)| *gg == g && ii.is_none()).unwrap().0;
        click(&ctx, &mut app, header.center());
        assert!(app.sidebar.groups[g].collapsed, "header click didn't fold the group");
        click(&ctx, &mut app, header.center());
        assert!(!app.sidebar.groups[g].collapsed);

        // ---- dragging a tab onto the other pane's tab bar moves it there
        app.new_tab(0);
        for _ in 0..3 {
            frame(&ctx, &mut app, vec![]);
        }
        assert_eq!(app.panes.sides[0].tabs.len(), 2);
        type Tabs = (Vec<(usize, usize, Rect)>, Vec<(usize, Rect)>);
        let (slots, bars): Tabs = ctx.data(|d| d.get_temp(egui::Id::unique("test-tabs"))).unwrap();
        let first_tab = slots.iter().find(|(s, i, _)| *s == 0 && *i == 0).unwrap().2;
        let other_bar = bars.iter().find(|(s, _)| *s == 1).unwrap().1;
        let moved_uid = app.panes.sides[0].tabs[0].uid;
        drag(&ctx, &mut app, first_tab.center(), Pos2::new(other_bar.right() - 60.0, other_bar.center().y));
        assert_eq!(app.panes.sides[0].tabs.len(), 1, "tab didn't leave pane 1");
        assert!(app.panes.sides[1].tabs.iter().any(|t| t.uid == moved_uid), "tab didn't arrive in pane 2");

        // ---- clicking "×" closes an unfocused tab and closes the last remaining tab in a pane
        assert_eq!(app.panes.sides[1].tabs.len(), 2);
        app.select_tab(1, 1);
        frame(&ctx, &mut app, vec![]);
        let (slots, _): Tabs = ctx.data(|d| d.get_temp(egui::Id::unique("test-tabs"))).unwrap();
        let unfocused_tab = slots.iter().find(|(s, i, _)| *s == 1 && *i == 0).unwrap().2;
        let close_x = Pos2::new(unfocused_tab.left() + 14.0, unfocused_tab.center().y);
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(close_x)]);
        click(&ctx, &mut app, close_x);
        assert_eq!(app.panes.sides[1].tabs.len(), 1, "clicking × on unfocused tab failed");
        let (slots, _): Tabs = ctx.data(|d| d.get_temp(egui::Id::unique("test-tabs"))).unwrap();
        let last_tab = slots.iter().find(|(s, i, _)| *s == 1 && *i == 0).unwrap().2;
        click(&ctx, &mut app, Pos2::new(last_tab.left() + 14.0, last_tab.center().y));
        assert!(app.panes[1].blank, "clicking × on last tab should leave blank pane");
        app.reopen_tab();
        app.reopen_tab();
        assert!(!app.panes[1].blank);

        // ---- dragging a column edge resizes the two columns next to it
        app.panes[0].view = ViewMode::List;
        let before = app.settings.col_widths;
        frame(&ctx, &mut app, vec![]);
        let pane_w = 1240.0 - app.settings.sidebar_width;
        let _ = pane_w;
        // the Size column's left edge sits right of Date: find it from the layout
        let left = app.settings.sidebar_width;
        let pane = Rect::from_min_max(Pos2::new(left, TOOLBAR_H), Pos2::new(left + (1240.0 - left) * app.settings.split_ratio, 760.0));
        let head = Rect::from_min_size(Pos2::new(pane.left(), pane.top() + TAB_H + PATHBAR_H), Vec2::new(pane.width(), HEAD_H));
        let c = columns(head, before);
        if let Some(size) = c.size {
            let edge = Pos2::new(size.left() - 5.0, head.center().y);
            drag(&ctx, &mut app, edge, edge + Vec2::new(-30.0, 0.0));
            let after = app.settings.col_widths;
            if c.date.is_some() {
                assert!((after[0] - (before[0] - 30.0)).abs() < 2.0 && (after[1] - (before[1] + 30.0)).abs() < 2.0, "{before:?} -> {after:?}");
            } else {
                assert!((after[1] - (before[1] + 30.0)).abs() < 2.0, "{before:?} -> {after:?}");
            }
        }

        // ---- widths too narrow (a hand-edited settings.json) don't panic a resize
        app.settings.col_widths = [40.0, 40.0, 120.0];
        frame(&ctx, &mut app, vec![]);
        let c = columns(head, app.settings.col_widths);
        if let Some(size) = c.size {
            let edge = Pos2::new(size.left() - 5.0, head.center().y);
            drag(&ctx, &mut app, edge, edge + Vec2::new(-400.0, 0.0));
            drag(&ctx, &mut app, edge, edge + Vec2::new(400.0, 0.0));
        }
        assert!(app.settings.col_widths.iter().all(|w| *w >= MIN_COL_W), "{:?}", app.settings.col_widths);

        // ---- a pinned tab stays in front of the others when dragged behind them
        let n = app.panes.sides[1].tabs.len();
        assert!(n >= 2);
        app.toggle_pin(1, 0);
        let pinned_uid = app.panes.sides[1].tabs[0].uid;
        app.move_tab(1, 0, 1, n);
        assert_eq!(app.panes.sides[1].tabs[0].uid, pinned_uid, "pinned tab left the front");
        app.toggle_pin(1, 0);

        // ---- a tab dropped on an empty pane's body lands there
        app.close_all_tabs(0);
        for _ in 0..3 {
            frame(&ctx, &mut app, vec![]);
        }
        assert!(app.panes[0].blank);
        let (slots, _): Tabs = ctx.data(|d| d.get_temp(egui::Id::unique("test-tabs"))).unwrap();
        let tab = slots.iter().find(|(s, _, _)| *s == 1).unwrap().2;
        let uid = app.panes.sides[1].tabs[slots.iter().find(|(s, _, _)| *s == 1).unwrap().1].uid;
        drag(&ctx, &mut app, tab.center(), pane.center());
        assert!(app.panes.sides[0].tabs.iter().any(|t| t.uid == uid), "tab didn't land in the empty pane");

        // ---- a drop onto a folder with the Ask setting: the job reads the folder (not this
        // thread) and comes back to ask; a dialog that is open stays until it is closed
        use crate::app::{local_conn, Dest};
        use crate::jobs::{Item, Kind};
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let t = home.join("clash");
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("from")).unwrap();
        std::fs::create_dir_all(t.join("to")).unwrap();
        std::fs::write(t.join("from/x.txt"), "new").unwrap();
        std::fs::write(t.join("to/x.txt"), "old").unwrap();
        let s = |p: PathBuf| p.to_string_lossy().to_string();
        let x = || vec![Item { path: s(t.join("from/x.txt")), name: "x.txt".into(), is_dir: false, size: Some(3), modified: None, to_name: None }];
        let to = |dir: &str| Dest { conn: local_conn(), dir: s(t.join(dir)), title: dir.into(), local: true };
        app.settings.policy = crate::settings::Policy::Ask;
        app.dialog = Some(Dialog::Message("already open".into()));
        let jobs_before = app.jobs.len();
        app.transfer_items(Kind::Copy, local_conn(), s(t.join("from")), true, x(), to("to"), None);
        assert_eq!(app.jobs.len(), jobs_before + 1, "the job should do the asking");
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m == "already open"));
        assert!(wait(&ctx, &mut app, |a| !a.waiting_dialogs.is_empty()), "no question came back");
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m == "already open"), "the open dialog was replaced");
        // closing it (Esc) brings the question up on the next frame
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        frame(&ctx, &mut app, vec![esc]);
        assert!(app.dialog.is_none() && app.waiting_dialogs.len() == 1);
        frame(&ctx, &mut app, vec![]);
        match &app.dialog {
            Some(Dialog::Conflict { clashes, .. }) => assert_eq!(clashes, &vec!["x.txt".to_string()]),
            _ => panic!("expected the conflict dialog"),
        }
        assert_eq!(std::fs::read_to_string(t.join("to/x.txt")).unwrap(), "old");
        app.dialog = None;
        // a destination folder that can't be read: the job stops and the message says why
        app.transfer_items(Kind::Copy, local_conn(), s(t.join("from")), true, x(), to("missing"), None);
        assert!(wait(&ctx, &mut app, |a| matches!(&a.dialog, Some(Dialog::Message(m)) if m.contains("couldn't be read"))), "no error shown");
        assert!(!t.join("missing").exists());
        app.dialog = None;
        let _ = std::fs::remove_dir_all(&t);

        // ---- inline create scrolls a scrolled-down list back to show the draft edit box
        app.panes[0].view = ViewMode::List;
        app.panes[0].entries = (0..60)
            .map(|i| crate::vfs::Entry { name: format!("file_{i:03}.txt"), is_dir: false, size: Some(10), ..Default::default() })
            .collect();
        frame(&ctx, &mut app, vec![egui::Event::PointerMoved(pane.center())]);
        frame(
            &ctx,
            &mut app,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -400.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }],
        );
        frame(&ctx, &mut app, vec![]);
        app.start_inline_new(0, true);
        assert!(app.inline_edit.as_ref().is_some_and(|e| e.init));
        frame(&ctx, &mut app, vec![]);
        assert!(app.inline_edit.as_ref().is_some_and(|e| !e.init), "inline draft box was not scrolled into view");
        app.cancel_inline_edit();

        // ---- switching to a dark open-source theme updates egui visuals cleanly
        app.settings.theme = crate::theme::ThemeId::CatppuccinMocha;
        app.apply_theme(&ctx);
        frame(&ctx, &mut app, vec![]);
        assert!(ctx.global_style().visuals.dark_mode);
        app.settings.theme = crate::theme::ThemeId::FinderLight;
        app.apply_theme(&ctx);
        frame(&ctx, &mut app, vec![]);
        assert!(!ctx.global_style().visuals.dark_mode);

        locations_eject_and_network(&ctx, &mut app);
        busy_connections_and_background_errors(&ctx, &mut app);
        finished_job_lines_leave(&ctx, &mut app);
    }

    /// Part of `window_interactions` (one test, as both need HOME).
    fn locations_eject_and_network(ctx: &egui::Context, app: &mut App) {
        use crate::volumes::Volume;
        let spot = |ctx: &egui::Context, id: egui::Id| ctx.data(|d| d.get_temp::<Rect>(id));
        app.settings.sidebar_hidden = false;
        app.dialog = None;
        // one real refresh, so that the pretend disk stays for the next 3 seconds
        frame(ctx, app, vec![]);
        assert_eq!(app.devices[0].path, "/");
        assert!(spot(ctx, egui::Id::unique("test-eject").with("/")).is_none(), "the startup disk offers Eject");
        std::thread::sleep(std::time::Duration::from_millis(3100));
        frame(ctx, app, vec![]);

        // ---- the eject button ejects, and doesn't open the disk
        let disk = std::env::temp_dir().join(format!("flyexplorer-ui-test-{}/work", std::process::id())).to_string_lossy().to_string();
        app.devices.insert(1, Volume::fake("USB", &disk, Some(("nas.local", "USB"))));
        app.active = 0;
        app.open_local_tab(0, format!("{disk}/a"));
        assert!(wait(ctx, app, |a| a.panes[0].loading.is_none()));
        assert!(app.panes[0].path.ends_with("/work/a"));
        let button = spot(ctx, egui::Id::unique("test-eject").with(&disk)).expect("an eject button");
        click(ctx, app, button.center());
        assert!(wait(ctx, app, |a| a.ejected.len() == 1 && a.panes[0].loading.is_none()), "not ejected");
        assert_eq!(app.panes[0].path, crate::app::home_path());
        assert!(app.dialog.is_none() && app.ejecting.is_empty());
        app.ejected.clear();

        // ---- Network unfolds to the computers found, and folds again
        crate::network::pretend(&[("Fly test NAS", crate::favorites::Protocol::Smb)]);
        let computer = egui::Id::unique("test-computer").with("Fly test NAS");
        assert!(spot(ctx, computer).is_none());
        let network = spot(ctx, egui::Id::unique("test-network-row")).expect("a Network row");
        click(ctx, app, network.center());
        assert!(app.sidebar.network_open);
        let row = spot(ctx, computer).expect("the computer is listed");
        assert!(row.top() >= network.bottom() - 1.0);
        click(ctx, app, row.center());
        assert!(app.resolving.contains("Fly test NAS"));
        let network = spot(ctx, egui::Id::unique("test-network-row")).unwrap();
        click(ctx, app, network.center());
        assert!(!app.sidebar.network_open);
    }
}
