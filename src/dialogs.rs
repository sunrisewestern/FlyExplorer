//! Dialog windows: Connect to Server, New Folder/File, Rename, Delete, name clashes, Go to
//! Folder, Quick Open, Find, Get Info, Sync, Multi-Rename, Quick Select, Settings, workspaces,
//! updates.

use crate::app::{resolve_path, App, Dialog, QoTarget, ToolbarDrag};
use crate::favorites::{self, Protocol, ENCODINGS, SERVER_COLORS};
use crate::jobs::{lock, Msg, Op};
use crate::rename::{Case, NumPos};
use crate::settings::{Policy, Workspace};
use crate::sync::What;
use crate::theme::{palette, ThemeId};
use crate::ui::{display_path, human_date, human_size};
use crate::vfs;
use egui::{Align2, Color32, CornerRadius, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn window(title: &str) -> egui::Window<'static> {
    egui::Window::new(title.to_string())
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
}

fn primary(text: &str) -> egui::Button<'static> {
    let pal = palette();
    egui::Button::new(egui::RichText::new(text.to_string()).color(pal.accent_text)).fill(pal.accent)
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(11.0).color(palette().text_dim)).wrap());
}

fn danger_btn(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_string()).color(Color32::WHITE)).fill(palette().danger_bg)
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut dialog) = app.dialog.take() else { return };
    let mut keep = true;
    let enter = ctx.input(|i| i.key_pressed(Key::Enter));
    let esc = ctx.input(|i| i.key_pressed(Key::Escape));
    let a = app.active;

    match &mut dialog {
        Dialog::Connect { fav, save, editing, pane, busy, error, target } => {
            let mut go = false;
            let mut save_only = false;
            let title = if editing.is_some() { "Edit Favorite" } else { "Connect to Server" };
            let groups: Vec<String> = {
                let mut g: Vec<String> = app.favorites.iter().map(|f| f.group.clone()).filter(|g| !g.is_empty()).collect();
                g.sort();
                g.dedup();
                g
            };
            window(title).min_width(460.0).show(ctx, |ui| {
                egui::Grid::new("connect").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Protocol");
                    let before = fav.protocol;
                    egui::ComboBox::from_id_salt("proto").selected_text(fav.protocol.title()).width(280.0).show_ui(ui, |ui| {
                        for pr in Protocol::ALL {
                            ui.selectable_value(&mut fav.protocol, pr, pr.title());
                        }
                    });
                    // the port follows the protocol unless it was changed by hand
                    if before != fav.protocol && (fav.port == before.default_port() || fav.port == 0) {
                        fav.port = fav.protocol.default_port();
                    }
                    ui.end_row();

                    if fav.protocol == Protocol::Sftp {
                        ui.label("SSH Config");
                        egui::ComboBox::from_id_salt("sshconfig").selected_text("Choose a host from ~/.ssh/config").width(280.0).show_ui(ui, |ui| {
                            let hosts = crate::sshconfig::hosts();
                            if hosts.is_empty() {
                                ui.label(egui::RichText::new("No hosts in ~/.ssh/config").color(palette().text_dim));
                            }
                            for h in hosts {
                                let detail = match (&h.user, &h.hostname) {
                                    (Some(u), Some(n)) => format!("{u}@{n}"),
                                    (None, Some(n)) => n.clone(),
                                    (Some(u), None) => format!("{u}@{}", h.alias),
                                    (None, None) => String::new(),
                                };
                                let label = if detail.is_empty() { h.alias.clone() } else { format!("{}   {detail}", h.alias) };
                                if ui.selectable_label(fav.host == h.alias, label).clicked() {
                                    // the alias is kept as the server: HostName, User, Port, keys and
                                    // proxies come from the config when connecting
                                    fav.host = h.alias.clone();
                                    fav.port = h.port.unwrap_or(22);
                                    fav.username = h.user.clone().unwrap_or_default();
                                    fav.key_path = String::new();
                                    if fav.name.trim().is_empty() {
                                        fav.name = h.alias.clone();
                                    }
                                }
                            }
                        });
                        ui.end_row();
                    }

                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut fav.name).hint_text("optional").desired_width(280.0));
                    ui.end_row();

                    ui.label("Server");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut fav.host).hint_text("example.com").desired_width(188.0));
                        ui.label("Port");
                        let mut port = if fav.port == 0 { String::new() } else { fav.port.to_string() };
                        if ui.add(egui::TextEdit::singleline(&mut port).desired_width(48.0)).changed() {
                            fav.port = port.trim().parse().unwrap_or(0);
                        }
                    });
                    ui.end_row();

                    ui.label("Username");
                    let hint = if fav.protocol.uses_ftp_mode() { "anonymous" } else { "" };
                    ui.add(egui::TextEdit::singleline(&mut fav.username).hint_text(hint).desired_width(280.0));
                    ui.end_row();

                    ui.label("Password");
                    ui.add(egui::TextEdit::singleline(&mut fav.password).password(true).desired_width(280.0));
                    ui.end_row();

                    let (label, hint) = if fav.protocol == Protocol::Smb { ("Share", "optional, e.g. Public") } else { ("Remote Path", "optional, e.g. /var/www") };
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(&mut fav.path).hint_text(hint).desired_width(280.0));
                    ui.end_row();

                    if fav.protocol.uses_key_file() {
                        ui.label("Key File");
                        ui.add(egui::TextEdit::singleline(&mut fav.key_path).hint_text("optional, e.g. ~/.ssh/id_ed25519").desired_width(280.0));
                        ui.end_row();
                    }
                    if fav.protocol.uses_ftp_mode() {
                        ui.label("Mode");
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut fav.ftp_passive, true, "Passive");
                            ui.radio_value(&mut fav.ftp_passive, false, "Active");
                        });
                        ui.end_row();
                    }
                    if fav.protocol.uses_encoding() {
                        ui.label("Encoding");
                        egui::ComboBox::from_id_salt("enc").selected_text(favorites::encoding_title(&fav.encoding)).width(280.0).show_ui(ui, |ui| {
                            for (label, title) in ENCODINGS {
                                ui.selectable_value(&mut fav.encoding, label.to_string(), title);
                            }
                        });
                        ui.end_row();
                    }
                    if *save || editing.is_some() {
                        ui.label("Group");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut fav.group).hint_text("none").desired_width(188.0));
                            if !groups.is_empty() {
                                egui::ComboBox::from_id_salt("groups").selected_text("Pick").width(80.0).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut fav.group, String::new(), "No Group");
                                    for g in &groups {
                                        ui.selectable_value(&mut fav.group, g.clone(), g.as_str());
                                    }
                                });
                            }
                        });
                        ui.end_row();
                        ui.label("Shortcut");
                        let text = if fav.shortcut == 0 { "None".to_string() } else { format!("⌃⌘{}", fav.shortcut) };
                        egui::ComboBox::from_id_salt("shortcut").selected_text(text).width(120.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut fav.shortcut, 0, "None");
                            for n in 1..=9u8 {
                                let used = app.favorites.iter().find(|f| f.shortcut == n && Some(f.id) != *editing).map(|f| format!("  (now {})", f.display_name())).unwrap_or_default();
                                ui.selectable_value(&mut fav.shortcut, n, format!("⌃⌘{n}{used}"));
                            }
                        });
                        ui.end_row();
                        ui.label("Color");
                        ui.horizontal(|ui| {
                            let none_sel = fav.color.is_none();
                            if ui.selectable_label(none_sel, "None").clicked() {
                                fav.color = None;
                            }
                            for (cname, col) in SERVER_COLORS {
                                let selected = fav.color.as_deref().map(|c| c.eq_ignore_ascii_case(cname)).unwrap_or(false);
                                let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                                ui.painter().circle_filled(r.center(), 6.5, col);
                                if selected {
                                    ui.painter().circle_stroke(r.center(), 8.5, Stroke::new(1.5, palette().text));
                                } else if resp.hovered() {
                                    ui.painter().circle_stroke(r.center(), 8.0, Stroke::new(1.0, palette().text_dim));
                                }
                                if resp.on_hover_text(cname).clicked() {
                                    fav.color = Some(cname.to_string());
                                }
                            }
                        });
                        ui.end_row();
                    }
                });
                let tip = match fav.protocol {
                    Protocol::Sftp if fav.password.is_empty() && fav.key_path.trim().is_empty() => Some("With no password or key file, your SSH agent and the keys ~/.ssh/config names are tried. A host from ~/.ssh/config uses its HostName, User, Port and ProxyJump."),
                    Protocol::Smb if fav.path.trim().is_empty() => Some("Leave Share empty to see all the server's shares."),
                    Protocol::Ftp | Protocol::FtpTls if fav.username.trim().is_empty() => Some("No user name signs in as anonymous."),
                    _ => None,
                };
                if let Some(t) = tip {
                    note(ui, t);
                }
                ui.add_space(4.0);
                if editing.is_none() {
                    ui.checkbox(save, "Add to Favorites (password kept in the Keychain)");
                }
                if let Some(e) = error {
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(egui::RichText::new(e.as_str()).color(palette().danger)).wrap());
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if *busy {
                        ui.spinner();
                        ui.label("Connecting…");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!*busy, primary("Connect")).clicked() {
                            go = true;
                        }
                        if editing.is_some() && ui.add_enabled(!*busy, egui::Button::new("Save")).clicked() {
                            save_only = true;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            });
            if enter && !*busy {
                go = true;
            }
            if esc {
                keep = false;
            }
            if (go || save_only) && keep {
                if fav.port == 0 {
                    fav.port = fav.protocol.default_port();
                }
                fav.group = fav.group.trim().to_string();
                if *save || editing.is_some() {
                    let mut f = fav.clone();
                    // a shortcut belongs to one favorite
                    if f.shortcut > 0 {
                        for other in app.favorites.iter_mut().filter(|x| Some(x.id) != *editing && x.shortcut == f.shortcut) {
                            other.shortcut = 0;
                        }
                    }
                    match *editing {
                        Some(id) => {
                            f.id = id;
                            if let Some(old) = app.favorites.iter_mut().find(|x| x.id == id) {
                                favorites::forget_password(old);
                                *old = f.clone();
                            }
                            for side in &mut app.panes.sides {
                                for t in &mut side.tabs {
                                    if let Some(s) = &mut t.server {
                                        if s.id == id {
                                            s.color = f.color.clone();
                                            s.name = f.name.clone();
                                        }
                                    }
                                }
                            }
                        }
                        None => {
                            f.id = app.favorites.iter().map(|x| x.id).max().unwrap_or(0) + 1;
                            app.favorites.push(f.clone());
                            *editing = Some(f.id);
                            *save = false;
                        }
                    }
                    favorites::save(&app.favorites);
                    favorites::save_password(&f);
                    app.sidebar.reconcile(&app.favorites);
                    app.save_sidebar();
                }
                if save_only {
                    keep = false;
                } else {
                    *busy = true;
                    *error = None;
                    let (pn, f) = (*pane, fav.clone());
                    *target = None;
                    app.dialog = Some(dialog);
                    let uid = app.connect(pn, f);
                    if let Some(Dialog::Connect { target, .. }) = &mut app.dialog {
                        *target = Some(uid);
                    }
                    return;
                }
            }
        }
        Dialog::ConfirmDelete { items } => {
            let mut ok = false;
            window("Delete Immediately").show(ctx, |ui| {
                let what = if items.len() == 1 { format!("“{}”", items[0].name) } else { format!("these {} items", items.len()) };
                ui.label(format!("Delete {what} for good? This can't be undone."));
                if items.iter().any(|i| i.is_dir) {
                    note(ui, "Folders are deleted with everything inside them.");
                }
                if app.panes[a].is_remote() && !app.panes[a].local_like() {
                    note(ui, "Servers have no Trash.");
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    let del = danger_btn("Delete");
                    if ui.add(del).clicked() {
                        ok = true;
                    }
                });
            });
            if esc {
                keep = false;
            }
            if ok && keep {
                let items = std::mem::take(items);
                app.delete_now(a, items);
                keep = false;
            }
        }
        Dialog::ConfirmTrashLocked { conn, items } => {
            let mut ok = false;
            window("Move to Trash").show(ctx, |ui| {
                if items.len() == 1 {
                    ui.label(format!("“{}” is locked. Move it to the Trash anyway?", items[0].name));
                    note(ui, "It is unlocked first. Undo puts it back and locks it again.");
                } else {
                    ui.label(format!("{} items are locked. Move them to the Trash anyway?", items.len()));
                    note(ui, "They are unlocked first. Undo puts them back and locks them again.");
                }
                // the question can come after the pane has moved on: say where they are
                let folders: std::collections::BTreeSet<String> = items.iter().filter_map(|it| crate::vfs::parent(&it.path)).collect();
                if folders.len() == 1
                    && let Some(folder) = folders.first()
                {
                    note(ui, &format!("In {}", crate::ui::display_path(folder)));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.button("Move to Trash").clicked() {
                        ok = true;
                    }
                });
            });
            if esc {
                keep = false;
            }
            if ok && keep {
                let items = std::mem::take(items);
                app.trash_items(conn.clone(), items, true);
                keep = false;
            }
        }
        Dialog::ConfirmEmptyTrash => {
            let mut ok = false;
            window("Empty Trash").show(ctx, |ui| {
                ui.label("Erase the items in the Trash for good? This can't be undone.");
                note(ui, "Finder empties it; macOS may ask once whether FlyExplorer may control Finder.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    let b = danger_btn("Empty Trash");
                    if ui.add(b).clicked() {
                        ok = true;
                    }
                });
            });
            if esc {
                keep = false;
            }
            if ok && keep {
                app.run_ops("Empty Trash", vec![Op::EmptyTrash], Vec::new(), None);
                app.undo.pop(); // emptying the Trash can't be undone
                keep = false;
            }
        }
        Dialog::ConfirmRemoveServer { fav } => {
            let mut ok = false;
            window("Remove Server").show(ctx, |ui| {
                ui.label(format!("Remove “{}” from your servers?", fav.display_name()));
                note(ui, "Its saved password is deleted from the Keychain. Open tabs stay connected.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    let b = danger_btn("Remove");
                    if ui.add(b).clicked() {
                        ok = true;
                    }
                });
            });
            if esc {
                keep = false;
            }
            if ok && keep {
                favorites::forget_password(fav);
                let id = fav.id;
                app.favorites.retain(|x| x.id != id);
                favorites::save(&app.favorites);
                app.sidebar.reconcile(&app.favorites);
                app.save_sidebar();
                keep = false;
            }
        }
        Dialog::ConfirmEject { volume, others } => {
            use crate::volumes::Extent;
            let mut choice = None;
            window("Eject").show(ctx, |ui| {
                ui.set_max_width(420.0);
                let names: Vec<String> = others.iter().map(|v| format!("“{}”", v.name)).collect();
                let rest = if names.len() == 1 { format!("{} is", names[0]) } else { format!("{} are", names.join(", ")) };
                ui.add(egui::Label::new(format!("{rest} on the same drive as “{}”. Eject the whole drive?", volume.name)).wrap());
                note(ui, "Eject the whole drive before unplugging it.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.button(format!("Only “{}”", volume.name)).clicked() {
                        choice = Some(Extent::Volume);
                    }
                    if ui.button("Eject All").clicked() {
                        choice = Some(Extent::Drive);
                    }
                });
            });
            // no ↩: this comes up by itself, maybe while something is being typed
            if esc || !keep {
                keep = false;
                app.stay_on_volume(&volume.path);
            } else if let Some(extent) = choice {
                let with: &[_] = if extent == Extent::Drive { others } else { &[] };
                app.eject(volume.clone(), with, extent);
                keep = false;
            }
        }
        Dialog::ConfirmDeleteWorkspace { index } => {
            let mut ok = false;
            let name = app.workspaces.get(*index).map(|w| w.name.clone()).unwrap_or_default();
            window("Delete Workspace").show(ctx, |ui| {
                ui.label(format!("Delete the workspace “{name}”?"));
                note(ui, "Open tabs stay as they are.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    let b = danger_btn("Delete");
                    if ui.add(b).clicked() {
                        ok = true;
                    }
                });
            });
            if esc {
                keep = false;
            }
            if ok && keep {
                if *index < app.workspaces.len() {
                    app.workspaces.remove(*index);
                    crate::settings::save_workspaces(&app.workspaces);
                    app.shared_rev += 1;
                }
                keep = false;
            }
        }
        Dialog::CustomizeToolbar { items, drag } => {
            let mut done = false;
            crate::settings::normalize_toolbar(items);

            // Split items into capsule groups while remembering each item's original index.
            let mut groups: Vec<(usize, Vec<(usize, String)>)> = Vec::new();
            for (idx, id) in items.iter().enumerate() {
                if id == "space" {
                    if groups.last().map(|(_, g)| !g.is_empty()).unwrap_or(false) {
                        groups.push((idx + 1, Vec::new()));
                    }
                } else {
                    if groups.is_empty() {
                        groups.push((idx, Vec::new()));
                    }
                    groups.last_mut().unwrap().1.push((idx, id.clone()));
                }
            }
            groups.retain(|(_, g)| !g.is_empty());

            let palette: Vec<(&'static str, &'static str)> = crate::ui::TOOL_ITEMS
                .iter()
                .copied()
                .filter(|(id, _)| *id == "space" || !items.iter().any(|x| x == id))
                .collect();

            let mut preview_rect = Rect::NOTHING;
            let mut item_rects: Vec<(Rect, usize)> = Vec::new();
            let mut gap_slots: Vec<(Rect, usize)> = Vec::new();
            let mut add_id: Option<String> = None;

            window("Customize Toolbar").min_width(680.0).show(ctx, |ui| {
                note(ui, "Drag buttons in the preview to reorder, drop between capsules to start a new group, or drag out to remove. Click or drag items below to add them.");
                ui.add_space(6.0);

                let pal = crate::theme::palette();
                // ---- Live Toolbar Preview
                let preview_frame = egui::Frame::new()
                    .fill(pal.tab_bar)
                    .stroke(Stroke::new(1.0, pal.line))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 8));
                let resp_frame = preview_frame.show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        // Fixed Back / Forward / Up preview capsule
                        crate::ui::capsule_glass(ui, 3, 28.0, true, |ui| {
                            for ic in [crate::ui::Ic::Back, crate::ui::Ic::Forward, crate::ui::Ic::Up] {
                                let (r, resp) = ui.allocate_exact_size(Vec2::new(28.0, 30.0), Sense::hover());
                                crate::ui::paint_ic(ui.painter(), r.center(), ic, pal.text_dim);
                                resp.on_hover_text("Back / Forward / Enclosing Folder (always shown)");
                            }
                        });
                        ui.label(egui::RichText::new("Documents").size(13.5).color(pal.text));
                        ui.add_space(6.0);

                        let dragging = drag.is_some();
                        let gap_w = if dragging { 22.0 } else { 8.0 };

                        if groups.is_empty() {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(140.0, 34.0), Sense::hover());
                            ui.painter().rect_stroke(r, CornerRadius::same(17), Stroke::new(1.0, pal.text_dim), StrokeKind::Inside);
                            ui.painter().text(r.center(), Align2::CENTER_CENTER, "Drop items here", FontId::proportional(11.5), pal.text_dim);
                            gap_slots.push((r, 0));
                        } else {
                            let first_at = groups[0].0;
                            let (gr0, _) = ui.allocate_exact_size(Vec2::new(gap_w, 34.0), Sense::hover());
                            gap_slots.push((gr0, first_at));

                            for (gi, (_, grp)) in groups.iter().enumerate() {
                                let btn_count: usize = grp.iter().map(|(_, id)| crate::ui::tool_preview_icons(id).len().max(1)).sum();
                                crate::ui::capsule_glass(ui, btn_count, 32.0, true, |ui| {
                                    for (orig_idx, id) in grp {
                                        let icons = crate::ui::tool_preview_icons(id);
                                        let w = icons.len().max(1) as f32 * 32.0;
                                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click_and_drag());
                                        let is_dragged = *drag == Some(ToolbarDrag::Bar(*orig_idx));
                                        if is_dragged {
                                            ui.painter().rect_filled(r.shrink(2.0), CornerRadius::same(7), pal.accent.gamma_multiply(0.18));
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(r.shrink(2.0), CornerRadius::same(7), pal.surface_hover);
                                        }
                                        for (k, ic) in icons.iter().enumerate() {
                                            let c = Pos2::new(r.left() + 16.0 + k as f32 * 32.0, r.center().y);
                                            crate::ui::paint_ic(ui.painter(), c, *ic, if is_dragged { pal.text_dim } else { pal.text });
                                        }
                                        if resp.drag_started() {
                                            *drag = Some(ToolbarDrag::Bar(*orig_idx));
                                        }
                                        let tip = format!("{} (drag to move, drag out to remove)", crate::ui::tool_title(id));
                                        resp.on_hover_text(tip);
                                        item_rects.push((r, *orig_idx));
                                    }
                                });
                                let after_at = if gi + 1 < groups.len() { groups[gi + 1].0 } else { items.len() };
                                let (gr, _) = ui.allocate_exact_size(Vec2::new(gap_w, 34.0), Sense::hover());
                                gap_slots.push((gr, after_at));
                            }
                        }

                        // Fixed Filter preview pill
                        let (fr, _) = ui.allocate_exact_size(Vec2::new(82.0, 28.0), Sense::hover());
                        ui.painter().rect(fr, CornerRadius::same(14), pal.input_bg, Stroke::new(1.0, pal.line), StrokeKind::Inside);
                        ui.painter().text(Pos2::new(fr.left() + 12.0, fr.center().y), Align2::LEFT_CENTER, "🔍 Filter", FontId::proportional(11.5), pal.text_dim);
                    });
                });
                preview_rect = resp_frame.response.rect;

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Available Items (click or drag to toolbar)").strong());
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for (pi, (id, title)) in palette.iter().enumerate() {
                        let label = if *id == "space" { "| Group Divider" } else { *title };
                        let icons = crate::ui::tool_preview_icons(id);
                        let icon_w = if *id == "space" { 14.0 } else { icons.len().max(1) as f32 * 22.0 };
                        let font = FontId::proportional(12.0);
                        let text_w = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), font.clone(), pal.text).size().x);
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(icon_w + text_w + 18.0, 28.0), Sense::click_and_drag());
                        let fill = if resp.hovered() { pal.surface_hover } else { pal.surface };
                        ui.painter().rect(r, CornerRadius::same(7), fill, Stroke::new(1.0, pal.line), StrokeKind::Inside);
                        if *id == "space" {
                            let x = r.left() + 12.0;
                            ui.painter().line_segment([Pos2::new(x, r.top() + 6.0), Pos2::new(x, r.bottom() - 6.0)], Stroke::new(2.0, pal.accent));
                        } else {
                            for (k, ic) in icons.iter().enumerate() {
                                let c = Pos2::new(r.left() + 14.0 + k as f32 * 20.0, r.center().y);
                                crate::ui::paint_ic(ui.painter(), c, *ic, pal.text);
                            }
                        }
                        ui.painter().text(Pos2::new(r.left() + icon_w + 8.0, r.center().y), Align2::LEFT_CENTER, label, font, pal.text);
                        if resp.drag_started() {
                            *drag = Some(ToolbarDrag::Palette(pi));
                        } else if resp.clicked() {
                            add_id = Some((*id).to_string());
                        }
                    }
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Reset to Default").clicked() {
                        *items = crate::settings::default_toolbar();
                        *drag = None;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(primary("Done")).clicked() {
                            done = true;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            });

            if let Some(id) = add_id {
                if id != "space" || !items.is_empty() {
                    items.push(id);
                    crate::settings::normalize_toolbar(items);
                }
            }

            // ---- Interactive drag feedback & drop commit
            if let Some(active_drag) = *drag {
                let dragged_id: Option<String> = match active_drag {
                    ToolbarDrag::Bar(i) => items.get(i).cloned(),
                    ToolbarDrag::Palette(pi) => palette.get(pi).map(|(id, _)| (*id).to_string()),
                };
                if let Some(did) = dragged_id {
                    let is_space = did == "space";
                    let ptr = ctx.pointer_latest_pos();
                    enum Target {
                        Into { insert_at: usize, line_x: f32, y0: f32, y1: f32 },
                        NewGroup { insert_at: usize, rect: Rect },
                        Remove,
                    }
                    let target = ptr.and_then(|pt| {
                        if !is_space {
                            if let Some((r, at)) = gap_slots.iter().find(|(r, _)| r.expand2(Vec2::new(4.0, 6.0)).contains(pt)) {
                                return Some(Target::NewGroup { insert_at: *at, rect: *r });
                            }
                        }
                        if let Some((r, idx)) = item_rects.iter().find(|(r, _)| r.expand2(Vec2::new(2.0, 6.0)).contains(pt)) {
                            let right_half = pt.x >= r.center().x;
                            let insert_at = if right_half { idx + 1 } else { *idx };
                            let line_x = if right_half { r.right() } else { r.left() };
                            return Some(Target::Into { insert_at, line_x, y0: r.top() + 2.0, y1: r.bottom() - 2.0 });
                        }
                        if preview_rect.contains(pt) && !is_space {
                            if let Some((r, at)) = gap_slots.last() {
                                return Some(Target::NewGroup { insert_at: *at, rect: *r });
                            }
                        }
                        if matches!(active_drag, ToolbarDrag::Bar(_)) && !preview_rect.expand(12.0).contains(pt) {
                            return Some(Target::Remove);
                        }
                        None
                    });

                    let released = ctx.input(|i| i.pointer.any_released() || !i.pointer.primary_down());
                    if released {
                        match (active_drag, target) {
                            (ToolbarDrag::Bar(from), Some(Target::Remove)) if from < items.len() => {
                                items.remove(from);
                            }
                            (ToolbarDrag::Bar(from), Some(Target::Into { insert_at, .. })) if from < items.len() => {
                                let moved = items.remove(from);
                                let at = if from < insert_at { insert_at - 1 } else { insert_at };
                                items.insert(at.min(items.len()), moved);
                            }
                            (ToolbarDrag::Bar(from), Some(Target::NewGroup { insert_at, .. })) if from < items.len() => {
                                let moved = items.remove(from);
                                let at = (if from < insert_at { insert_at - 1 } else { insert_at }).min(items.len());
                                items.insert(at, "space".into());
                                items.insert(at + 1, moved);
                                items.insert(at + 2, "space".into());
                            }
                            (ToolbarDrag::Palette(_), Some(Target::Into { insert_at, .. })) => {
                                items.insert(insert_at.min(items.len()), did);
                            }
                            (ToolbarDrag::Palette(_), Some(Target::NewGroup { insert_at, .. })) => {
                                let at = insert_at.min(items.len());
                                items.insert(at, "space".into());
                                items.insert(at + 1, did);
                                items.insert(at + 2, "space".into());
                            }
                            _ => {}
                        }
                        crate::settings::normalize_toolbar(items);
                        *drag = None;
                    } else if let Some(pt) = ptr {
                        let pal = crate::theme::palette();
                        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("tb-drag-overlay")));
                        match &target {
                            Some(Target::Into { line_x, y0, y1, .. }) => {
                                painter.line_segment([Pos2::new(*line_x, *y0), Pos2::new(*line_x, *y1)], Stroke::new(2.5, pal.accent));
                            }
                            Some(Target::NewGroup { rect, .. }) => {
                                painter.rect(*rect, CornerRadius::same(11), pal.accent.gamma_multiply(0.18), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                                painter.text(rect.center(), Align2::CENTER_CENTER, "+", FontId::proportional(14.0), pal.accent);
                            }
                            _ => {}
                        }
                        let ghost_label = if matches!(target, Some(Target::Remove)) {
                            format!("Remove {}", crate::ui::tool_title(&did))
                        } else if did == "space" {
                            "Group Divider".into()
                        } else {
                            crate::ui::tool_title(&did)
                        };
                        let (bg, fg) = if matches!(target, Some(Target::Remove)) {
                            (pal.danger_bg, Color32::WHITE)
                        } else {
                            (pal.accent, pal.accent_text)
                        };
                        let galley = painter.layout_no_wrap(ghost_label, FontId::proportional(12.0), fg);
                        let gr = Rect::from_min_size(pt + Vec2::new(12.0, 10.0), galley.size() + Vec2::new(16.0, 8.0));
                        painter.rect_filled(gr, CornerRadius::same(6), bg.gamma_multiply(0.92));
                        painter.galley(gr.min + Vec2::new(8.0, 4.0), galley, fg);
                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        ctx.request_repaint();
                    }
                } else {
                    *drag = None;
                }
            }

            if esc {
                keep = false;
            }
            if done && keep {
                crate::settings::normalize_toolbar(items);
                app.settings.toolbar = items.clone();
                app.settings_changed();
                keep = false;
            }
        }
        Dialog::Prompt { title, text, purpose } => {
            let mut ok = false;
            window(title).min_width(320.0).show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(300.0));
                if !r.has_focus() && !ui.ctx().memory(|m| m.focused().is_some()) {
                    r.request_focus();
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.add(primary("OK")).clicked() {
                        ok = true;
                    }
                });
            });
            if enter {
                ok = true;
            }
            if esc {
                keep = false;
            }
            let t = text.trim().to_string();
            if ok && keep && !t.is_empty() {
                use crate::app::Prompt;
                use crate::sidebar::{Group, GroupKind};
                match *purpose {
                    Prompt::NewGroup => {
                        let id = app.sidebar.next_id();
                        // after the person's own groups, before the automatic lists at the bottom
                        let at = app.sidebar.groups.iter().rposition(|g| g.kind.holds_items()).map(|i| i + 1).unwrap_or(0);
                        app.sidebar.groups.insert(at, Group { id, name: t, kind: GroupKind::Custom, items: Vec::new(), collapsed: false });
                    }
                    Prompt::RenameGroup(g) => {
                        if let Some(x) = app.sidebar.groups.get_mut(g) {
                            x.name = t;
                        }
                    }
                    Prompt::RenameWorkspace(i) => {
                        if app.workspaces.iter().enumerate().any(|(j, w)| j != i && w.name == t) {
                            app.dialog = Some(Dialog::Message(format!("A workspace named “{t}” already exists.")));
                            return;
                        }
                        if let Some(w) = app.workspaces.get_mut(i).filter(|w| w.name != t) {
                            let old = std::mem::replace(&mut w.name, t.clone());
                            if app.workspace.as_ref() == Some(&old) {
                                app.workspace = Some(t.clone());
                                app.session_changed();
                            }
                            app.workspace_renames.push((old, t));
                        }
                        crate::settings::save_workspaces(&app.workspaces);
                    }
                    Prompt::RenameItem(g, i) => {
                        if let Some(x) = app.sidebar.groups.get_mut(g).and_then(|x| x.items.get_mut(i)) {
                            x.set_title(t);
                        }
                    }
                }
                app.save_sidebar();
                keep = false;
            }
        }
        Dialog::Conflict { kind, items, clashes, src, src_dir, dest } => {
            let mut choice: Option<Option<Policy>> = None;
            window("Items Already Exist").show(ctx, |ui| {
                if clashes.len() == 1 {
                    ui.label(format!("“{}” already exists in “{}”.", clashes[0], dest.title));
                } else {
                    ui.label(format!("{} items already exist in “{}”.", clashes.len(), dest.title));
                }
                note(ui, "Folders with the same name are merged; the choice applies to the files inside them too. Settings (⌘,) can make a choice the default.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        choice = Some(None);
                    }
                    if ui.button("Skip").clicked() {
                        choice = Some(Some(Policy::Skip));
                    }
                    if ui.button("Keep Both").on_hover_text("The copies get free names, e.g. “photo 2.jpg”").clicked() {
                        choice = Some(Some(Policy::Rename));
                    }
                    if ui.button("Replace if Newer").clicked() {
                        choice = Some(Some(Policy::Newer));
                    }
                    if ui.add(primary("Replace")).clicked() {
                        choice = Some(Some(Policy::Replace));
                    }
                });
            });
            if esc {
                choice = Some(None);
            }
            if let Some(c) = choice {
                if let Some(policy) = c {
                    let items = std::mem::take(items);
                    app.start_transfer_to(*kind, src.clone(), src_dir.clone(), items, dest.clone(), policy);
                }
                keep = false;
            }
        }
        Dialog::Message(text) => {
            window("FlyExplorer").show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.add(egui::Label::new(text.as_str()).wrap());
                ui.add_space(6.0);
                if ui.button("OK").clicked() {
                    keep = false;
                }
            });
            if enter || esc {
                keep = false;
            }
        }
        Dialog::Update(release) => {
            window("Update Available").show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(egui::RichText::new(format!("FlyExplorer {} is available", release.version)).strong());
                ui.label(format!("You have {}.", crate::update::CURRENT));
                if !release.notes.is_empty() {
                    ui.add_space(4.0);
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                        ui.add(egui::Label::new(release.notes.as_str()).wrap());
                    });
                    ui.separator();
                }
                note(ui, "Download opens the release's page in your browser. Quit FlyExplorer before replacing the app.");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Skip This Version").clicked() {
                        app.settings.skipped_version = release.version.clone();
                        app.settings_changed();
                        keep = false;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(primary("Download…")).clicked() {
                            app.open_release_page(release.page.clone());
                            keep = false;
                        }
                        if ui.button("Later").clicked() {
                            keep = false;
                        }
                    });
                });
            });
            // Return does nothing: the daily check can open this at any moment
            if esc {
                keep = false;
            }
        }
        Dialog::GoToFolder { text } => {
            let mut go = false;
            let p = &app.panes[a];
            let place = if p.is_remote() { p.title.clone() } else { "this Mac".into() };
            window("Go to Folder").min_width(420.0).show(ctx, |ui| {
                ui.label(format!("Go to a folder on {place}:"));
                ui.add(egui::TextEdit::singleline(text).hint_text("e.g. ~/Documents, /var/www or ../photos").desired_width(400.0)).request_focus();
                note(ui, "~ is your home folder (the starting folder on a server); other paths are relative to the current folder.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.add(primary("Go")).clicked() {
                        go = true;
                    }
                });
            });
            if enter {
                go = true;
            }
            if esc {
                keep = false;
            }
            if go && keep && !text.trim().is_empty() {
                let p = &app.panes[a];
                let target = resolve_path(text, &p.path, &p.home);
                app.navigate(a, target, true, None);
                keep = false;
            }
        }
        Dialog::QuickOpen { query, sel } => {
            let items = app.quick_open_items(query);
            let mut chosen: Option<usize> = None;
            if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
                *sel = (*sel + 1).min(items.len().saturating_sub(1));
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
                *sel = sel.saturating_sub(1);
            }
            *sel = (*sel).min(items.len().saturating_sub(1));
            egui::Window::new("Quick Open")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 90.0))
                .min_width(520.0)
                .show(ctx, |ui| {
                    let r = ui.add(egui::TextEdit::singleline(query).hint_text("Jump to a folder, file, favorite, workspace or command…").desired_width(500.0));
                    r.request_focus();
                    if r.changed() {
                        *sel = 0;
                    }
                    ui.add_space(4.0);
                    let pal = crate::theme::palette();
                    egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                        for (i, (text, kind, _)) in items.iter().enumerate() {
                            let resp = ui.add_sized([500.0, 22.0], egui::Button::new(egui::RichText::new(text).color(pal.text)).shortcut_text(egui::RichText::new(kind).color(pal.text_dim)).selected(i == *sel).frame(i == *sel));
                            if i == *sel {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() {
                                chosen = Some(i);
                            }
                        }
                        if items.is_empty() {
                            ui.label(egui::RichText::new("Nothing matches").color(pal.text_dim));
                        }
                    });
                });
            if enter && !items.is_empty() {
                chosen = Some(*sel);
            }
            if esc {
                keep = false;
            }
            if let Some(i) = chosen {
                if let Some((_, _, target)) = items.into_iter().nth(i) {
                    app.dialog = None;
                    app.quick_open_go(target);
                    if app.dialog.is_some() {
                        return;
                    }
                }
                keep = false;
            }
            let _ = QoTarget::Entry(String::new());
        }
        Dialog::Find { query, subfolders, uid, root, search, running, results, cancel } => {
            let mut start = false;
            let mut show: Option<(String, String)> = None;
            window("Find").min_width(560.0).show(ctx, |ui| {
                ui.label(format!("Find by name in {}", display_path(root)));
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(query).hint_text("name, or wildcards like *.jpg; report*").desired_width(330.0));
                    if !*running && results.is_empty() {
                        r.request_focus();
                    }
                    ui.checkbox(subfolders, "Subfolders");
                    if *running {
                        if ui.button("Stop").clicked() {
                            cancel.store(true, Ordering::Relaxed);
                        }
                    } else if ui.add(primary("Find")).clicked() {
                        start = true;
                    }
                });
                let pal = crate::theme::palette();
                ui.horizontal(|ui| {
                    if *running {
                        ui.spinner();
                        ui.label(format!("Searching… {} found", results.len()));
                    } else if *search > 0 {
                        let more = if results.len() >= 5000 { " (stopped at 5000)" } else { "" };
                        ui.label(egui::RichText::new(format!("{} found{more}. Double-click one to show it.", results.len())).color(pal.text_dim));
                    }
                });
                egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show_rows(ui, 20.0, results.len(), |ui, range| {
                    for i in range {
                        let (dir, e) = &results[i];
                        let rel = dir.strip_prefix(root.as_str()).unwrap_or(dir).trim_start_matches('/');
                        let label = format!("{} {}", if e.is_dir { "📁" } else { "📄" }, e.name);
                        let resp = ui.add_sized([540.0, 20.0], egui::Button::new(egui::RichText::new(label).color(pal.text)).shortcut_text(egui::RichText::new(if rel.is_empty() { "." } else { rel }).color(pal.text_dim)).frame(false));
                        if resp.double_clicked() {
                            show = Some((dir.clone(), e.name.clone()));
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                });
            });
            if enter && !*running {
                start = true;
            }
            if esc {
                keep = false;
            }
            if start && !query.trim().is_empty() {
                cancel.store(true, Ordering::Relaxed);
                *cancel = Arc::new(AtomicBool::new(false));
                *search = app.token();
                *running = true;
                results.clear();
                let conn = app.panes.by_uid(*uid).map(|p| p.conn.clone());
                if let Some(conn) = conn {
                    crate::jobs::find(*search, conn, root.clone(), query.clone(), *subfolders, app.show_hidden(), cancel.clone(), app.tx.clone(), ctx.clone());
                } else {
                    *running = false;
                }
            }
            if !keep {
                cancel.store(true, Ordering::Relaxed);
            }
            if let Some((dir, name)) = show {
                if let Some(side) = app.panes.side_of(*uid) {
                    if let Some(i) = app.panes.sides[side].tabs.iter().position(|t| t.uid == *uid) {
                        app.select_tab(side, i);
                    }
                    app.navigate(side, dir, true, Some(name));
                }
            }
        }
        Dialog::Info { uid, token: _, paths, result, mode, octal, owner, group } => {
            let mut apply = false;
            let mut calc: Option<String> = None;
            window("Get Info").min_width(380.0).show(ctx, |ui| {
                match result {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Reading…");
                        });
                    }
                    Some(Err(e)) => {
                        ui.add(egui::Label::new(egui::RichText::new(e.as_str()).color(palette().danger)).wrap());
                    }
                    Some(Ok(list)) => {
                        let pal = crate::theme::palette();
                        let pane = app.panes.by_uid(*uid);
                        let sizes = pane.as_ref().map(|p| (p.path.clone(), p.sizes.clone(), p.sizing.clone()));
                        if list.len() == 1 {
                            let (path, info) = &list[0];
                            let name = vfs::file_name(path);
                            ui.label(egui::RichText::new(if name.is_empty() { "/".to_string() } else { name.clone() }).size(16.0).strong().color(pal.text));
                            ui.add_space(4.0);
                            egui::Grid::new("info").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                                let e = crate::vfs::Entry { name: name.clone(), is_dir: info.is_dir, link: info.link_target.is_some(), ..Default::default() };
                                ui.label("Kind");
                                ui.label(crate::ui::kind_of(&e));
                                ui.end_row();
                                ui.label("Size");
                                if info.is_dir {
                                    // sizes are kept by the name in the listing (relative inside an unfolded folder)
                                    let key = sizes.as_ref().and_then(|(dir, _, _)| path.strip_prefix(&vfs::join(dir, "")).filter(|r| !r.is_empty()).map(|r| r.to_string()));
                                    let known = sizes.as_ref().zip(key.as_ref()).map(|((_, s, busy), k)| (s.get(k).copied(), busy.contains(k)));
                                    match known {
                                        Some((Some(n), _)) => {
                                            ui.label(format!("{} ({n} bytes)", human_size(n)));
                                        }
                                        Some((None, true)) => {
                                            ui.label("Calculating…");
                                        }
                                        Some((None, false)) => {
                                            if ui.small_button("Calculate").clicked() {
                                                calc = key.clone();
                                            }
                                        }
                                        None => {
                                            ui.label("--");
                                        }
                                    }
                                } else {
                                    ui.label(info.size.map(|n| format!("{} ({n} bytes)", human_size(n))).unwrap_or("--".into()));
                                }
                                ui.end_row();
                                ui.label("Where");
                                ui.add(egui::Label::new(display_path(&vfs::parent(path).unwrap_or_default())).wrap());
                                ui.end_row();
                                if let Some(t) = &info.link_target {
                                    ui.label("Points to");
                                    ui.add(egui::Label::new(t.as_str()).wrap());
                                    ui.end_row();
                                }
                                if info.created.is_some() {
                                    ui.label("Created");
                                    ui.label(human_date(info.created));
                                    ui.end_row();
                                }
                                ui.label("Modified");
                                ui.label(human_date(info.modified));
                                ui.end_row();
                            });
                        } else {
                            let files: u64 = list.iter().filter_map(|(_, i)| i.size).sum();
                            ui.label(egui::RichText::new(format!("{} items", list.len())).size(16.0).strong().color(pal.text));
                            ui.label(format!("Files: {}", human_size(files)));
                            note(ui, "Changes below apply to every selected item.");
                        }
                        ui.separator();
                        let first = &list[0].1;
                        if first.mode.is_some() {
                            ui.label(egui::RichText::new("Permissions").strong());
                            let before = *mode;
                            egui::Grid::new("perm").num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
                                ui.label("");
                                ui.label("Read");
                                ui.label("Write");
                                ui.label("Execute");
                                ui.end_row();
                                for (who, shift) in [("Owner", 6), ("Group", 3), ("Everyone", 0)] {
                                    ui.label(who);
                                    for bit in [4u32, 2, 1] {
                                        let mut on = *mode & (bit << shift) != 0;
                                        if ui.add_enabled(first.can_chmod, egui::Checkbox::without_text(&mut on)).changed() {
                                            if on {
                                                *mode |= bit << shift;
                                            } else {
                                                *mode &= !(bit << shift);
                                            }
                                        }
                                    }
                                    ui.end_row();
                                }
                            });
                            if *mode != before {
                                *octal = format!("{:03o}", *mode & 0o777);
                            }
                            ui.horizontal(|ui| {
                                ui.label("Numeric");
                                let r = ui.add_enabled(first.can_chmod, egui::TextEdit::singleline(octal).desired_width(50.0));
                                if r.changed() {
                                    if let Ok(m) = u32::from_str_radix(octal.trim(), 8) {
                                        if m <= 0o7777 {
                                            *mode = (*mode & !0o7777) | m;
                                        }
                                    }
                                }
                                ui.label(egui::RichText::new(vfs::mode_string(*mode)).monospace().color(pal.text_dim));
                            });
                            if first.can_chown {
                                ui.horizontal(|ui| {
                                    ui.label("Owner");
                                    ui.add(egui::TextEdit::singleline(owner).desired_width(90.0));
                                    ui.label("Group");
                                    ui.add(egui::TextEdit::singleline(group).desired_width(90.0));
                                });
                                if app.panes.by_uid(*uid).map(|p| p.protocol == Some(Protocol::Sftp)).unwrap_or(false) {
                                    note(ui, "Over SFTP, owner and group are numbers (user and group IDs).");
                                }
                            } else if first.uid.is_some() {
                                note(ui, &format!("Owner {} · group {}", first.uid.unwrap_or(0), first.gid.unwrap_or(0)));
                            }
                        } else {
                            note(ui, "This place doesn't report permissions.");
                        }
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                    let can = matches!(result, Some(Ok(l)) if l.first().map(|(_, i)| i.can_chmod || i.can_chown).unwrap_or(false));
                    if can && ui.add(primary("Apply")).clicked() {
                        apply = true;
                    }
                });
            });
            if esc {
                keep = false;
            }
            if let Some(name) = calc {
                app.calc_sizes(*uid, Some(vec![name]));
            }
            if apply {
                if let (Some(Ok(list)), Some(conn)) = (result.as_ref(), app.panes.by_uid(*uid).map(|p| p.conn.clone())) {
                    let mut ops = Vec::new();
                    let mut undo = Vec::new();
                    for (path, info) in list {
                        if info.can_chmod {
                            if let Some(old) = info.mode {
                                let new = (old & !0o7777) | (*mode & 0o7777);
                                if new != old {
                                    ops.push(Op::SetMode { conn: conn.clone(), path: path.clone(), mode: new & 0o7777 });
                                    undo.push(Op::SetMode { conn: conn.clone(), path: path.clone(), mode: old & 0o7777 });
                                }
                            }
                        }
                        if info.can_chown {
                            let cur_o = info.owner.clone().or(info.uid.map(|u| u.to_string())).unwrap_or_default();
                            let cur_g = info.group.clone().or(info.gid.map(|g| g.to_string())).unwrap_or_default();
                            let (o, g) = (owner.trim().to_string(), group.trim().to_string());
                            if (!o.is_empty() && o != cur_o) || (!g.is_empty() && g != cur_g) {
                                let new_o = if o != cur_o { o.clone() } else { String::new() };
                                let new_g = if g != cur_g { g.clone() } else { String::new() };
                                ops.push(Op::SetOwner { conn: conn.clone(), path: path.clone(), owner: new_o, group: new_g });
                                let old_o = info.uid.map(|u| u.to_string()).unwrap_or_default();
                                let old_g = info.gid.map(|g| g.to_string()).unwrap_or_default();
                                undo.push(Op::SetOwner { conn: conn.clone(), path: path.clone(), owner: old_o, group: old_g });
                            }
                        }
                    }
                    let n = paths.len();
                    if !ops.is_empty() {
                        app.run_ops(&format!("Permissions of {}", if n == 1 { format!("“{}”", vfs::file_name(&paths[0])) } else { format!("{n} items") }), ops, undo, None);
                    }
                }
                keep = false;
            }
        }
        Dialog::Sync { opts, src, token, comparing, plan, cancel } => {
            let (s, d) = (*src, 1 - *src);
            let short = |p: &str| {
                let p = display_path(p);
                let n = p.chars().count();
                if n > 64 { format!("…{}", p.chars().skip(n - 63).collect::<String>()) } else { p }
            };
            let from = format!("{} · {}", app.panes[s].tab_name(), short(&app.panes[s].path));
            let to = format!("{} · {}", app.panes[d].tab_name(), short(&app.panes[d].path));
            let mut compare = false;
            let mut run = false;
            let before = format!("{opts:?}");
            let rsync_ok = app.rsync_possible(s);
            window("Sync").min_width(560.0).show(ctx, |ui| {
                let pal = crate::theme::palette();
                egui::Grid::new("sync-where").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    ui.label("From");
                    ui.label(egui::RichText::new(&from).color(pal.text));
                    ui.end_row();
                    ui.label("To");
                    ui.label(egui::RichText::new(&to).color(pal.text));
                    ui.end_row();
                });
                note(ui, "The destination is made to match the source. Nothing changes until you press Sync.");
                ui.separator();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut opts.subfolders, "Subfolders");
                    ui.checkbox(&mut opts.hidden, "Hidden files");
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut opts.add, "Add new items");
                    ui.checkbox(&mut opts.update, "Update changed items");
                    let c = if opts.delete { pal.danger } else { pal.text };
                    ui.checkbox(&mut opts.delete, egui::RichText::new("Delete items missing from the source").color(c));
                });
                ui.checkbox(&mut opts.compare_size, "Also update files whose size differs");
                if rsync_ok {
                    if ui.checkbox(&mut app.settings.sync_rsync, "Use rsync when the server has it").changed() {
                        app.settings_changed();
                    }
                    if app.settings.sync_rsync {
                        note(ui, "rsync copies only the changed parts of files. It signs in with your SSH agent or key file (not a password); when that fails, or the server has no rsync, the usual sync runs instead.");
                    }
                }
                egui::Grid::new("sync-filters").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label("Only files named");
                    ui.add(egui::TextEdit::singleline(&mut opts.include).hint_text("all files, or e.g. *.html; *.css").desired_width(300.0));
                    ui.end_row();
                    ui.label("Leave out");
                    ui.add(egui::TextEdit::singleline(&mut opts.exclude).hint_text("e.g. .DS_Store; *.tmp; node_modules").desired_width(300.0));
                    ui.end_row();
                    ui.label("Time offset");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut opts.offset_hours).speed(0.25).range(-24.0..=24.0).suffix(" h"));
                        ui.label(egui::RichText::new("the destination's clock is ahead by (minus: behind)").size(11.0).color(pal.text_dim));
                    });
                    ui.end_row();
                });
                ui.separator();
                match plan {
                    _ if *comparing => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Comparing…");
                            if ui.button("Stop").clicked() {
                                cancel.store(true, Ordering::Relaxed);
                            }
                        });
                    }
                    None => note(ui, "Press Compare to see what would change."),
                    Some(Err(e)) => {
                        ui.add(egui::Label::new(egui::RichText::new(e.as_str()).color(pal.danger)).wrap());
                    }
                    Some(Ok(actions)) => {
                        let count = |w: What| actions.iter().filter(|x| x.what == w).count();
                        let bytes: u64 = actions.iter().map(|x| x.size).sum();
                        if actions.is_empty() {
                            ui.label("Already in sync: nothing to do.");
                        } else {
                            ui.label(format!(
                                "{} to add, {} to update, {} to delete, {} new folders · {} to copy",
                                count(What::Add),
                                count(What::Update),
                                count(What::Delete),
                                count(What::MkDir),
                                human_size(bytes)
                            ));
                            egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show_rows(ui, 18.0, actions.len(), |ui, range| {
                                for x in &actions[range] {
                                    let (sym, c) = match x.what {
                                        What::Add => ("+ add", pal.success),
                                        What::Update => ("↻ update", pal.accent),
                                        What::Delete => ("− delete", pal.danger),
                                        What::MkDir => ("+ folder", pal.success),
                                    };
                                    ui.horizontal(|ui| {
                                        ui.add_sized([70.0, 18.0], egui::Label::new(egui::RichText::new(sym).size(11.5).color(c)));
                                        ui.label(egui::RichText::new(&x.rel).size(12.0).color(pal.text));
                                    });
                                }
                            });
                        }
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.add_enabled(!*comparing, egui::Button::new("Compare")).clicked() {
                        compare = true;
                    }
                    let n = match plan {
                        Some(Ok(p)) => p.len(),
                        _ => 0,
                    };
                    let use_rsync = rsync_ok && app.settings.sync_rsync;
                    let label = if n > 0 {
                        format!("Sync {n} items")
                    } else if use_rsync && plan.is_none() {
                        "Sync with rsync".to_string()
                    } else {
                        "Sync".to_string()
                    };
                    let can = !*comparing && (n > 0 || (use_rsync && plan.is_none()));
                    if ui.add_enabled(can, primary(&label)).clicked() {
                        run = true;
                    }
                });
            });
            if format!("{opts:?}") != before {
                *plan = None;
            }
            if esc {
                keep = false;
            }
            if !keep {
                cancel.store(true, Ordering::Relaxed);
            }
            if compare {
                cancel.store(true, Ordering::Relaxed);
                *cancel = Arc::new(AtomicBool::new(false));
                *token = app.token();
                *comparing = true;
                *plan = None;
                let (sc, dc) = (app.panes[s].conn.clone(), app.panes[d].conn.clone());
                let (sd, dd) = (app.panes[s].path.clone(), app.panes[d].path.clone());
                let (o, c, t, tx, ctx2) = (opts.clone(), cancel.clone(), *token, app.tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let result = crate::sync::compare(&sc, &sd, &dc, &dd, &o, &c);
                    let _ = tx.send(Msg::SyncPlan { token: t, result });
                    ctx2.request_repaint();
                });
            }
            if run {
                if rsync_ok && app.settings.sync_rsync {
                    let p = match plan.take() {
                        Some(Ok(actions)) => Some(actions),
                        _ => None,
                    };
                    app.start_rsync(s, opts.clone(), p);
                } else if let Some(Ok(actions)) = plan.take() {
                    app.start_sync(s, actions);
                }
                keep = false;
            }
        }
        Dialog::MultiRename { rules, items, others, sub } => {
            let mut go = false;
            let rows = crate::rename::preview(rules, items, others);
            let bad = rows.iter().filter(|r| r.problem.is_some()).count();
            let changed = rows.iter().filter(|r| r.old != r.new).count();
            window("Multi-Rename").min_width(600.0).show(ctx, |ui| {
                ui.label(format!("Rename {} items", items.len()));
                ui.add_space(2.0);
                egui::Grid::new("mr").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.checkbox(&mut rules.replace_on, "Replace");
                    ui.horizontal(|ui| {
                        ui.add_enabled(rules.replace_on, egui::TextEdit::singleline(&mut rules.find).hint_text("find").desired_width(150.0));
                        ui.label("with");
                        ui.add_enabled(rules.replace_on, egui::TextEdit::singleline(&mut rules.with).hint_text("nothing").desired_width(150.0));
                        ui.add_enabled(rules.replace_on, egui::Checkbox::new(&mut rules.match_case, "Match case"));
                    });
                    ui.end_row();
                    ui.label("Case");
                    ui.horizontal(|ui| {
                        for (c, t) in [(Case::Keep, "Keep"), (Case::Lower, "lower"), (Case::Upper, "UPPER"), (Case::Title, "Title Case")] {
                            ui.radio_value(&mut rules.case, c, t);
                        }
                    });
                    ui.end_row();
                    ui.label("Add");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut rules.prefix).hint_text("before").desired_width(120.0));
                        ui.label("name");
                        ui.add(egui::TextEdit::singleline(&mut rules.suffix).hint_text("after").desired_width(120.0));
                    });
                    ui.end_row();
                    ui.checkbox(&mut rules.number_on, "Number");
                    ui.add_enabled_ui(rules.number_on, |ui| {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("numpos")
                                .selected_text(match rules.number_pos {
                                    NumPos::Before => "before name",
                                    NumPos::After => "after name",
                                    NumPos::Replace => "instead of name",
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut rules.number_pos, NumPos::Before, "before name");
                                    ui.selectable_value(&mut rules.number_pos, NumPos::After, "after name");
                                    ui.selectable_value(&mut rules.number_pos, NumPos::Replace, "instead of name");
                                });
                            if rules.number_pos == NumPos::Replace {
                                ui.add(egui::TextEdit::singleline(&mut rules.number_text).hint_text("text, e.g. Photo ").desired_width(100.0));
                            } else {
                                ui.label("separator");
                                ui.add(egui::TextEdit::singleline(&mut rules.number_sep).desired_width(30.0));
                            }
                            ui.label("from");
                            ui.add(egui::DragValue::new(&mut rules.number_start));
                            ui.label("step");
                            ui.add(egui::DragValue::new(&mut rules.number_step));
                            ui.label("digits");
                            ui.add(egui::DragValue::new(&mut rules.number_digits).range(1..=8));
                        });
                    });
                    ui.end_row();
                    ui.checkbox(&mut rules.ext_on, "Extension");
                    ui.horizontal(|ui| {
                        ui.add_enabled(rules.ext_on, egui::TextEdit::singleline(&mut rules.ext).hint_text("new extension, or empty to remove").desired_width(200.0));
                        ui.checkbox(&mut rules.include_ext, "Replace and case also change the extension");
                    });
                    ui.end_row();
                });
                ui.separator();
                let pal = crate::theme::palette();
                egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                    egui::Grid::new("mr-preview").num_columns(3).striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
                        ui.label(egui::RichText::new("Now").strong());
                        ui.label(egui::RichText::new("New name").strong());
                        ui.label("");
                        ui.end_row();
                        for r in &rows {
                            ui.label(&r.old);
                            ui.label(egui::RichText::new(&r.new).color(if r.problem.is_some() { pal.danger } else if r.new != r.old { pal.accent } else { pal.text_dim }));
                            ui.label(egui::RichText::new(r.problem.clone().unwrap_or_default()).size(11.0).color(pal.danger));
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.add_enabled(bad == 0 && changed > 0, primary(&format!("Rename {changed} items"))).clicked() {
                        go = true;
                    }
                    if bad > 0 {
                        ui.label(egui::RichText::new(format!("{bad} names need fixing")).color(pal.danger));
                    }
                });
            });
            if esc {
                keep = false;
            }
            if go {
                let mut steps = crate::rename::steps(&rows);
                if !sub.is_empty() {
                    // the items sit in an unfolded folder
                    for (from, to) in &mut steps {
                        *from = format!("{sub}/{from}");
                        *to = format!("{sub}/{to}");
                    }
                }
                app.rename_batch(a, steps, &format!("Multi-Rename of {changed} items"));
                keep = false;
            }
        }
        Dialog::QuickSelect { pattern } => {
            let mut act: Option<bool> = None;
            window("Quick Select").min_width(360.0).show(ctx, |ui| {
                ui.label("Select the items whose names match:");
                ui.add(egui::TextEdit::singleline(pattern).hint_text("e.g. *.jpg; *.png or report").desired_width(340.0)).request_focus();
                note(ui, "* matches anything, ? one character; separate patterns with ;");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.button("Deselect").clicked() {
                        act = Some(false);
                    }
                    if ui.add(primary("Select")).clicked() {
                        act = Some(true);
                    }
                });
            });
            if enter {
                act = Some(true);
            }
            if esc {
                keep = false;
            }
            if let Some(sel) = act {
                let p = pattern.clone();
                app.quick_select(&p, sel);
                keep = false;
            }
        }
        Dialog::Settings { tab, recording, filter } => {
            let before = format!("{:?}", app.settings);
            // a key pressed while recording becomes the action's shortcut
            let mut recorded: Option<(crate::actions::Action, Modifiers, Key)> = None;
            let mut stop_recording = false;
            if let Some(act) = *recording {
                ctx.input(|i| {
                    for e in &i.events {
                        if let egui::Event::Key { key, pressed: true, modifiers, .. } = e {
                            if *key == Key::Escape && !modifiers.any() {
                                stop_recording = true;
                            } else {
                                recorded = Some((act, *modifiers, *key));
                            }
                        }
                    }
                });
            }
            window("Settings").min_width(560.0).show(ctx, |ui| {
                let pal = crate::theme::palette();
                ui.horizontal(|ui| {
                    ui.selectable_value(tab, 0, "General");
                    ui.selectable_value(tab, 1, "Appearance");
                    ui.selectable_value(tab, 2, "Shortcuts");
                });
                ui.separator();
                if *tab == 0 {
                    // scrolls when the window is too low for all of it, so Done stays in reach
                    let room = (ctx.content_rect().height() - 150.0).max(200.0);
                    egui::ScrollArea::vertical().id_salt("settings-general").max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                        ui.label(egui::RichText::new("Transfers").strong());
                        egui::Grid::new("settings").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                            ui.label("When a name exists");
                            egui::ComboBox::from_id_salt("policy").selected_text(app.settings.policy.title()).width(200.0).show_ui(ui, |ui| {
                                for p in Policy::ALL {
                                    ui.selectable_value(&mut app.settings.policy, p, p.title());
                                }
                            });
                            ui.end_row();
                            ui.label("Failed transfers");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut app.settings.retry, "Retry");
                                ui.add_enabled(app.settings.retry, egui::DragValue::new(&mut app.settings.retries).range(1..=20).suffix(" times"));
                                ui.label("after");
                                ui.add_enabled(app.settings.retry, egui::DragValue::new(&mut app.settings.retry_delay_secs).range(0..=600).suffix(" s"));
                            });
                            ui.end_row();
                            ui.label("Sync to…");
                            ui.checkbox(&mut app.settings.sync_rsync, "Use rsync with SFTP servers that have it");
                            ui.end_row();
                        });
                        note(ui, "Before retrying, a dropped FTP or SFTP connection is opened again.");
                        ui.separator();
                        ui.label(egui::RichText::new("Browsing").strong());
                        ui.checkbox(&mut app.settings.show_hidden, "Show hidden files");
                        if ui.checkbox(&mut app.settings.folders_first, "Keep folders on top when sorting").changed() {
                            app.resort_all();
                        }
                        if ui.checkbox(&mut app.settings.fold_folders, "Fold and unfold folders in List view (disclosure triangles)").changed() && !app.settings.fold_folders {
                            for p in app.panes.sides.iter_mut().flat_map(|s| s.tabs.iter_mut()) {
                                p.fold_all();
                            }
                        }
                        ui.checkbox(&mut app.settings.auto_folder_sizes, "Always calculate folder sizes on this Mac");
                        ui.checkbox(&mut app.settings.reopen_last_tabs, "Reopen tabs from last session on launch");
                        ui.checkbox(&mut app.settings.thumbnails, "Show previews of pictures, videos and PDFs in Icon view");
                        ui.add_enabled_ui(app.settings.thumbnails, |ui| {
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut app.settings.remote_thumbnails, "Also on servers, for files up to");
                                ui.add_enabled(app.settings.remote_thumbnails, egui::DragValue::new(&mut app.settings.remote_thumb_max_mb).range(1..=2000).suffix(" MB"));
                            });
                        });
                        note(ui, "Previews of files on FTP, SFTP and WebDAV servers download each file once, over a connection of its own.");
                        ui.separator();
                        ui.label(egui::RichText::new("Terminal").strong());
                        egui::Grid::new("settings-term").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                            ui.label("Open folders in");
                            ui.horizontal(|ui| {
                                let known = crate::settings::TERMINALS.contains(&app.settings.terminal.as_str());
                                let shown = if known { app.settings.terminal.clone() } else { "Other…".to_string() };
                                egui::ComboBox::from_id_salt("terminal").selected_text(shown).width(140.0).show_ui(ui, |ui| {
                                    for t in crate::settings::TERMINALS {
                                        ui.selectable_value(&mut app.settings.terminal, t.to_string(), t);
                                    }
                                    if ui.selectable_label(!known, "Other…").clicked() && known {
                                        app.settings.terminal = String::new();
                                    }
                                });
                                if !known {
                                    ui.add(egui::TextEdit::singleline(&mut app.settings.terminal).hint_text("App name").desired_width(140.0));
                                }
                            });
                            ui.end_row();
                        });
                        note(ui, "For SFTP tabs the terminal opens an ssh session in the same folder.");
                        ui.separator();
                        ui.label(egui::RichText::new("Updates").strong());
                        ui.checkbox(&mut app.settings.auto_update_check, "Check for updates automatically");
                        note(ui, &format!("Asks GitHub once a day for a newer version. This is FlyExplorer {}.", crate::update::CURRENT));
                    });
                } else if *tab == 1 {
                    ui.label(egui::RichText::new("Window").strong());
                    if ui.checkbox(&mut app.settings.liquid_glass, "Liquid Glass translucency (macOS)").changed() {
                        app.sync_liquid_glass();
                    }
                    note(ui, "Uses a frosted translucent window backdrop behind the sidebar and toolbars on macOS.");
                    ui.separator();
                    let render_group = |ui: &mut egui::Ui, heading: &str, themes: &[ThemeId], app: &mut App| {
                        ui.label(egui::RichText::new(heading).strong());
                        ui.add_space(4.0);
                        for row in themes.chunks(3) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                for &t in row {
                                    let selected = app.settings.theme == t;
                                    let tp = t.palette();
                                    let (r, resp) = ui.allocate_exact_size(Vec2::new(176.0, 44.0), Sense::click());
                                    let stroke = if selected {
                                        Stroke::new(2.0, pal.accent)
                                    } else if resp.hovered() {
                                        Stroke::new(1.5, pal.text_dim)
                                    } else {
                                        Stroke::new(1.0, pal.line)
                                    };
                                    ui.painter().rect(r, CornerRadius::same(8), tp.bg, stroke, StrokeKind::Inside);
                                    let sw = t.swatches();
                                    for (si, col) in sw.iter().enumerate() {
                                        let sr = Rect::from_min_size(Pos2::new(r.left() + 8.0 + (si % 2) as f32 * 10.0, r.center().y - 9.0 + (si / 2) as f32 * 10.0), Vec2::splat(8.5));
                                        ui.painter().rect(sr, CornerRadius::same(2), *col, Stroke::new(0.5, tp.line), StrokeKind::Inside);
                                    }
                                    ui.painter().with_clip_rect(r.shrink2(Vec2::new(6.0, 4.0))).text(
                                        Pos2::new(r.left() + 34.0, r.center().y),
                                        Align2::LEFT_CENTER,
                                        t.title(),
                                        FontId::proportional(12.5),
                                        tp.text,
                                    );
                                    if resp.clicked() {
                                        app.settings.theme = t;
                                        app.apply_theme(ctx);
                                    }
                                }
                            });
                            ui.add_space(4.0);
                        }
                    };
                    render_group(ui, "Light Themes", &ThemeId::LIGHT, app);
                    ui.add_space(4.0);
                    render_group(ui, "Dark Themes", &ThemeId::DARK, app);
                } else {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(filter).hint_text("🔍 Search commands").desired_width(260.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Reset All").clicked() {
                                app.settings.shortcuts.clear();
                                *recording = None;
                            }
                        });
                    });
                    note(ui, "Click a shortcut, then press the new keys. Esc cancels. Shortcuts with ⌘ or ⌃ also show in the menu bar.");
                    ui.add_space(4.0);
                    let q = filter.trim().to_lowercase();
                    egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
                        egui::Grid::new("shortcuts").num_columns(3).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                            for act in crate::actions::Action::ALL {
                                let label = act.label();
                                if !q.is_empty() && !label.to_lowercase().contains(&q) {
                                    continue;
                                }
                                ui.label(label);
                                let current = app.keymap.shortcut(act);
                                let rec = *recording == Some(act);
                                let text = if rec { "Press keys…".to_string() } else if current.is_empty() { "—".to_string() } else { current };
                                let b = egui::Button::new(egui::RichText::new(text).color(if rec { pal.accent } else { pal.text })).min_size(Vec2::new(120.0, 0.0)).selected(rec);
                                if ui.add(b).clicked() {
                                    *recording = if rec { None } else { Some(act) };
                                }
                                ui.horizontal(|ui| {
                                    let custom = app.settings.shortcuts.contains_key(&act.name());
                                    if ui.add_enabled(!app.keymap.keys(act).is_empty(), egui::Button::new("Clear").small()).clicked() {
                                        app.settings.shortcuts.insert(act.name(), Vec::new());
                                    }
                                    if ui.add_enabled(custom, egui::Button::new("Default").small()).clicked() {
                                        app.settings.shortcuts.remove(&act.name());
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    });
                }
                ui.add_space(6.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary("Done")).clicked() {
                        keep = false;
                    }
                });
            });
            if let Some((act, m, k)) = recorded {
                let chord = (m, k);
                // the keys move from whatever had them
                if let Some(other) = app.keymap.user_of(chord, act) {
                    let rest: Vec<String> = app.keymap.keys(other).iter().filter(|c| **c != chord).map(|(m, k)| crate::actions::chord_to_string(*m, *k)).collect();
                    app.settings.shortcuts.insert(other.name(), rest);
                }
                app.settings.shortcuts.insert(act.name(), vec![crate::actions::chord_to_string(m, k)]);
                *recording = None;
            }
            if stop_recording {
                *recording = None;
            }
            if format!("{:?}", app.settings) != before {
                app.keymap = crate::actions::Keymap::new(&app.settings.shortcuts);
                app.settings_changed();
            }
            if recording.is_none() && !stop_recording && recorded.is_none() && (esc || (enter && ctx.memory(|m| m.focused().is_none()))) {
                keep = false;
            }
        }
        Dialog::SaveWorkspace { name } => {
            let mut ok = false;
            window("Save Workspace").min_width(360.0).show(ctx, |ui| {
                ui.label("Save both panes and their tabs as:");
                ui.add(egui::TextEdit::singleline(name).desired_width(320.0)).request_focus();
                let exists = app.workspaces.iter().any(|w| w.name == name.trim());
                if exists {
                    note(ui, "A workspace with this name is replaced.");
                }
                note(ui, "Server tabs reconnect with the password kept in the Keychain.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                    if ui.add(primary("Save")).clicked() {
                        ok = true;
                    }
                });
            });
            if enter {
                ok = true;
            }
            if esc {
                keep = false;
            }
            if ok && keep && !name.trim().is_empty() {
                let ws: Workspace = app.current_workspace(name.trim().to_string());
                app.workspace = Some(ws.name.clone());
                app.session_changed();
                app.shared_rev += 1;
                if let Some(w) = app.workspaces.iter_mut().find(|w| w.name == ws.name) {
                    *w = ws;
                } else {
                    app.workspaces.push(ws);
                }
                crate::settings::save_workspaces(&app.workspaces);
                keep = false;
            }
        }
    }
    let _ = lock;
    if keep && app.dialog.is_none() {
        app.dialog = Some(dialog);
    }
}
