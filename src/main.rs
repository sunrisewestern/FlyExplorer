//! FlyExplorer: a simple two-pane file browser for this Mac and FTP, SFTP, WebDAV and SMB servers.

mod actions;
mod app;
mod connections;
mod dialogs;
mod dragout;
mod favorites;
mod file_icons;
mod ftp;
mod jobs;
mod mac;
mod menu;
mod network;
mod quicklook;
mod rename;
mod rsync;
mod settings;
mod sftp;
mod sidebar;
mod sshconfig;
mod smb;
mod sync;
mod templates;
mod theme;
mod thumbs;
mod ui;
mod update;
mod vfs;
mod volumes;
mod webdav;

use std::path::PathBuf;

fn app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/AppIcon-256.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let screenshot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // `--probe <protocol> <host> <port> <user> <password> [path]`: connect, list, try a
    // round trip (new folder, upload, download, rename, delete) and print the result.
    if let Some(i) = args.iter().position(|a| a == "--probe") {
        std::process::exit(probe(&args[i + 1..]));
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("FlyExplorer")
        .with_inner_size([1240.0, 760.0])
        .with_min_inner_size([820.0, 480.0])
        // Finder's look: the toolbar sits in the title bar, beside the window buttons
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
        .with_transparent(true);
    if screenshot.is_none() {
        let s = settings::Settings::load();
        if s.reopen_last_tabs {
            if let Some(sess) = settings::load_session() {
                if let Some(w) = sess.window_list().first() {
                    if let Some(sz) = w.size {
                        if sz[0] >= 820.0 && sz[1] >= 480.0 {
                            viewport = viewport.with_inner_size(sz);
                        }
                    }
                    if let Some(pos) = w.pos {
                        viewport = viewport.with_position(pos);
                    }
                    if w.maximized {
                        viewport = viewport.with_maximized(true);
                    }
                }
            }
        }
    }
    if let Some(icon) = app_icon() {
        viewport = viewport.with_icon(icon);
    }
    if screenshot.is_some() {
        // don't take focus from whatever the person is doing
        viewport = viewport.with_active(false);
        #[cfg(target_os = "windows")]
        {
            viewport = viewport.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
    }
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    #[cfg(target_os = "macos")]
    {
        let background = screenshot.is_some();
        options.event_loop_builder = Some(Box::new(move |builder| {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            if background {
                builder.with_activate_ignoring_other_apps(false);
            } else {
                mac::watch_open_requests();
            }
        }));
    }
    eframe::run_native(
        "FlyExplorer",
        options,
        Box::new(move |cc| Ok(Box::new(app::AppHost::new(cc, screenshot)))),
    )
}

fn probe(a: &[String]) -> i32 {
    use favorites::{Favorite, Protocol};
    let get = |i: usize| a.get(i).cloned().unwrap_or_default();
    let protocol = match get(0).as_str() {
        "ftp" => Protocol::Ftp,
        "ftps" => Protocol::FtpTls,
        "sftp" => Protocol::Sftp,
        "webdav" => Protocol::Webdav,
        "webdavs" => Protocol::Webdavs,
        "smb" => Protocol::Smb,
        other => {
            eprintln!("unknown protocol {other:?}");
            return 2;
        }
    };
    let mut f = Favorite::new();
    f.protocol = protocol;
    f.host = get(1);
    f.port = get(2).parse().unwrap_or(protocol.default_port());
    f.username = get(3);
    f.password = get(4);
    f.path = get(5);
    let (mut v, start) = match app::open_connection(&f) {
        Ok(x) => x,
        Err(e) => {
            println!("CONNECT FAIL: {e}");
            return 1;
        }
    };
    println!("connected as {} ({}), start {start}", v.label(), v.kind());
    let step = |name: &str, r: vfs::Res<()>| -> bool {
        match r {
            Ok(()) => { println!("  {name}: ok"); true }
            Err(e) => { println!("  {name}: FAIL {e}"); false }
        }
    };
    match v.list(&start) {
        Ok(list) => println!("  list: ok, {} items {:?}", list.len(), list.iter().take(5).map(|e| (&e.name, e.is_dir, e.size)).collect::<Vec<_>>()),
        Err(e) => { println!("  list: FAIL {e}"); return 1; }
    }
    let dir = vfs::join(&start, "flyexplorer-probe");
    let tmp = std::env::temp_dir().join("flyexplorer-probe-up.txt");
    let back = std::env::temp_dir().join("flyexplorer-probe-down.txt");
    let _ = std::fs::write(&tmp, b"hello from FlyExplorer\n");
    let mut ok = step("mkdir", v.mkdir(&dir));
    let file = vfs::join(&dir, "a.txt");
    ok &= step("upload", v.upload(&tmp, &file, &mut |_| {}));
    ok &= step("download", v.download(&file, &back, &mut |_| {}));
    let same = std::fs::read(&back).ok() == std::fs::read(&tmp).ok();
    println!("  content matches: {same}");
    let renamed = vfs::join(&dir, "b.txt");
    ok &= step("rename", v.rename(&file, &renamed));
    ok &= step("list after rename", v.list(&dir).map(|l| println!("    {:?}", l.iter().map(|e| &e.name).collect::<Vec<_>>())));
    ok &= step("delete file", v.remove_file(&renamed));
    ok &= step("delete folder", v.remove_dir(&dir));
    v.disconnect();
    if ok && same { 0 } else { 1 }
}
