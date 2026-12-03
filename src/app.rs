//! The window's state and behaviour: two panes with tabs, navigation, connections, jobs,
//! undo. Drawing lives in ui.rs, dialogs in dialogs.rs.

use crate::actions::Action;
use crate::favorites::{self, Favorite, Protocol};
use crate::jobs::{self, lock, Conn, Item, Kind, Msg, Op, Output, Retry, Work};
use crate::settings::{self, Policy, Settings, ViewMode, Workspace, WsTab};
use crate::vfs::{self, Entry, Info, LocalVfs, Res, Vfs};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::{Index, IndexMut};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
pub enum SortKey {
    Name,
    Size,
    Date,
    Kind,
}

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

fn next_uid() -> u64 {
    NEXT_UID.fetch_add(1, Ordering::Relaxed)
}

/// One tab: a place (this Mac or a server) and a folder in it.
pub struct Pane {
    pub uid: u64,
    pub conn: Conn,
    pub title: String,
    pub protocol: Option<Protocol>,
    /// The server this tab is connected to (without its password).
    pub server: Option<Favorite>,
    /// Where Home goes: the home folder, or where the server connection started.
    pub home: String,
    pub path: String,
    pub entries: Vec<Entry>,
    pub selected: BTreeSet<String>,
    pub cursor: Option<usize>,
    pub anchor: Option<usize>,
    pub back: Vec<String>,
    pub fwd: Vec<String>,
    pub loading: Option<String>,
    pub error: Option<String>,
    pub seq: u64,
    pub sort: SortKey,
    pub asc: bool,
    pub scroll_to_cursor: bool,
    pub view: ViewMode,
    pub pinned: bool,
    /// Worked-out sizes of folders in this folder, by name.
    pub sizes: HashMap<String, u64>,
    pub sizing: HashSet<String>,
    pub size_cancel: Arc<AtomicBool>,
    /// Column view: listings of the folders around this one.
    pub cols: HashMap<String, Vec<Entry>>,
    pub cols_pending: HashSet<String>,
    /// Icon view: icons per row in the last frame (for arrow keys).
    pub grid_cols: usize,
    /// A listing started by sync browsing: failing quietly is fine.
    pub quiet_seq: Option<u64>,
}

pub fn local_conn() -> Conn {
    Arc::new(Mutex::new(Box::new(LocalVfs) as Box<dyn Vfs>))
}

impl Pane {
    pub fn local(path: String) -> Self {
        Pane::with_conn(local_conn(), path)
    }

    fn with_conn(conn: Conn, path: String) -> Self {
        Pane {
            uid: next_uid(),
            conn,
            title: "This Mac".into(),
            protocol: None,
            server: None,
            home: home_path(),
            path,
            entries: Vec::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            back: Vec::new(),
            fwd: Vec::new(),
            loading: None,
            error: None,
            seq: 0,
            sort: SortKey::Name,
            asc: true,
            scroll_to_cursor: false,
            view: ViewMode::List,
            pinned: false,
            sizes: HashMap::new(),
            sizing: HashSet::new(),
            size_cancel: Arc::new(AtomicBool::new(false)),
            cols: HashMap::new(),
            cols_pending: HashSet::new(),
            grid_cols: 1,
            quiet_seq: None,
        }
    }

    /// A new tab showing the same place and folder (sharing the connection).
    pub fn twin(&self) -> Pane {
        let mut p = Pane::with_conn(self.conn.clone(), self.path.clone());
        p.title = self.title.clone();
        p.protocol = self.protocol;
        p.server = self.server.clone();
        p.home = self.home.clone();
        p.entries = self.entries.clone();
        p.view = self.view;
        p.sort = self.sort;
        p.asc = self.asc;
        p
    }

    pub fn is_remote(&self) -> bool {
        self.protocol.is_some()
    }

    /// On this Mac, or on an SMB share mounted on it: the Trash, tags and aliases work.
    pub fn local_like(&self) -> bool {
        !self.is_remote() || self.protocol == Some(Protocol::Smb)
    }

    pub fn entry_size(&self, e: &Entry) -> Option<u64> {
        if e.is_dir { self.sizes.get(&e.name).copied() } else { e.size }
    }

    pub fn sort_entries(&mut self) {
        let key = self.sort;
        let asc = self.asc;
        let sizes = &self.sizes;
        let size_of = |e: &Entry| if e.is_dir { sizes.get(&e.name).copied().unwrap_or(0) } else { e.size.unwrap_or(0) };
        self.entries.sort_by(|a, b| {
            // folders first (estimated default)
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                let o = match key {
                    SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    SortKey::Size => size_of(a).cmp(&size_of(b)),
                    SortKey::Date => a.modified.cmp(&b.modified),
                    SortKey::Kind => crate::ui::kind_of(a).cmp(&crate::ui::kind_of(b)),
                };
                let o = o.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                if asc { o } else { o.reverse() }
            })
        });
    }

    pub fn visible(&self, show_hidden: bool, filter: &str) -> Vec<usize> {
        let f = filter.trim().to_lowercase();
        (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (show_hidden || !e.hidden()) && (f.is_empty() || e.name.to_lowercase().contains(&f))
            })
            .collect()
    }

    pub fn selected_items(&self) -> Vec<Item> {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.name))
            .map(|e| Item::from_entry(&self.path, e))
            .collect()
    }

    /// The selection, or the item under the cursor when nothing is selected.
    pub fn target_items(&self) -> Vec<Item> {
        let s = self.selected_items();
        if !s.is_empty() {
            return s;
        }
        self.cursor.and_then(|c| self.entries.get(c)).map(|e| vec![Item::from_entry(&self.path, e)]).unwrap_or_default()
    }

    pub fn tab_name(&self) -> String {
        if self.is_remote() {
            let leaf = vfs::file_name(&self.path);
            if leaf.is_empty() { self.title.clone() } else { format!("{leaf} — {}", self.title) }
        } else {
            let n = vfs::file_name(&self.path);
            if n.is_empty() { "Macintosh HD".to_string() } else { n }
        }
    }

    pub fn select_only(&mut self, name: &str) {
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.selected = [name.to_string()].into_iter().collect();
            self.cursor = Some(i);
            self.anchor = Some(i);
            self.scroll_to_cursor = true;
        }
    }
}

/// One side of the window: its tabs and which one is showing.
pub struct Side {
    pub tabs: Vec<Pane>,
    pub cur: usize,
}

pub struct Panes {
    pub sides: [Side; 2],
}

impl Index<usize> for Panes {
    type Output = Pane;
    fn index(&self, i: usize) -> &Pane {
        let s = &self.sides[i];
        &s.tabs[s.cur]
    }
}

impl IndexMut<usize> for Panes {
    fn index_mut(&mut self, i: usize) -> &mut Pane {
        let s = &mut self.sides[i];
        &mut s.tabs[s.cur]
    }
}

impl Panes {
    pub fn all(&self) -> impl Iterator<Item = &Pane> {
        self.sides.iter().flat_map(|s| s.tabs.iter())
    }
    pub fn by_uid(&mut self, uid: u64) -> Option<&mut Pane> {
        self.sides.iter_mut().flat_map(|s| s.tabs.iter_mut()).find(|p| p.uid == uid)
    }
    pub fn side_of(&self, uid: u64) -> Option<usize> {
        (0..2).find(|&s| self.sides[s].tabs.iter().any(|p| p.uid == uid))
    }
    /// Whether any tab still uses this connection.
    pub fn uses(&self, conn: &Conn) -> bool {
        self.all().any(|p| Arc::ptr_eq(&p.conn, conn))
    }
}

pub struct Job {
    pub id: u64,
    pub title: String,
    pub total: u64,
    pub done: u64,
    pub files: usize,
    pub current: String,
    pub finished: Option<Res<()>>,
    pub started: Instant,
    pub cancel: Arc<AtomicBool>,
    /// Small changes stay out of the bottom bar unless they take a while or fail.
    pub quiet: bool,
    record: Option<Record>,
    /// Select this name in this tab after the refresh.
    select: Option<(u64, String)>,
}

/// How a finished job becomes an undo step.
enum Record {
    Transfer { kind: Kind, src: Conn, src_dir: String, dst: Conn, dst_dir: String, dst_local: bool, items: Vec<Item>, label: String },
    Trash { label: String },
    Fixed(UndoEntry),
    /// Running an undo (true) or redo (false) step; it moves to the other list when done.
    Replay(UndoEntry, bool),
}

#[derive(Clone)]
pub struct UndoEntry {
    pub label: String,
    pub undo: Vec<Op>,
    pub redo: Vec<Op>,
}

pub enum QoTarget {
    Action(Action),
    Favorite(u64),
    Local(String),
    Workspace(usize),
    Entry(String),
}

pub enum Dialog {
    Connect {
        fav: Favorite,
        save: bool,
        editing: Option<u64>,
        pane: usize,
        busy: bool,
        error: Option<String>,
        target: Option<u64>,
    },
    NewFolder { name: String },
    NewFile { name: String },
    Rename { old: String, name: String },
    ConfirmDelete { items: Vec<Item> },
    ConfirmEmptyTrash,
    Conflict { kind: Kind, items: Vec<Item>, clashes: Vec<String> },
    Message(String),
    GoToFolder { text: String },
    QuickOpen { query: String, sel: usize },
    Find {
        query: String,
        subfolders: bool,
        uid: u64,
        root: String,
        search: u64,
        running: bool,
        results: Vec<(String, Entry)>,
        cancel: Arc<AtomicBool>,
    },
    Info {
        uid: u64,
        token: u64,
        paths: Vec<String>,
        result: Option<Res<Vec<(String, Info)>>>,
        mode: u32,
        octal: String,
        owner: String,
        group: String,
    },
    Sync {
        opts: crate::sync::Options,
        src: usize,
        token: u64,
        comparing: bool,
        plan: Option<Res<Vec<crate::sync::Action>>>,
        cancel: Arc<AtomicBool>,
    },
    MultiRename { rules: crate::rename::Rules, items: Vec<(String, bool)>, others: HashSet<String> },
    QuickSelect { pattern: String },
    Settings,
    SaveWorkspace { name: String },
}

pub struct App {
    pub panes: Panes,
    pub active: usize,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub favorites: Vec<Favorite>,
    pub settings: Settings,
    settings_dirty: Option<Instant>,
    pub workspaces: Vec<Workspace>,
    pub filter: String,
    pub sync_browsing: bool,
    pub jobs: Vec<Job>,
    next_job: u64,
    next_token: u64,
    pub dialog: Option<Dialog>,
    pub undo: Vec<UndoEntry>,
    pub redo: Vec<UndoEntry>,
    pub devices: Vec<(String, String)>,
    devices_at: Option<Instant>,
    pub apps_cache: HashMap<String, Vec<crate::mac::AppInfo>>,
    ql: Option<std::process::Child>,
    pub ctx: egui::Context,
    pub screenshot: Option<PathBuf>,
    pub frames: u64,
    pub shot_done: Arc<AtomicBool>,
    pub shot_sent: bool,
}

pub fn home_path() -> String {
    dirs::home_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or("/".into())
}

/// Resolves a typed path against the current folder: "~", "..", relative names.
pub fn resolve_path(typed: &str, current: &str, home: &str) -> String {
    let t = typed.trim();
    let raw = if t == "~" {
        home.to_string()
    } else if let Some(rest) = t.strip_prefix("~/") {
        vfs::join(home, rest)
    } else if t.starts_with('/') {
        t.to_string()
    } else {
        vfs::join(current, t)
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    format!("/{}", parts.join("/"))
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, screenshot: Option<PathBuf>) -> Self {
        let ctx = cc.egui_ctx.clone();
        crate::ui::style(&ctx);
        let (tx, rx) = channel();
        let home = home_path();
        let right = if std::path::Path::new("/Applications").exists() { "/Applications".to_string() } else { home.clone() };
        let mut favorites = favorites::load();
        favorites.sort_by_key(|f| f.id);
        let mut app = App {
            panes: Panes {
                sides: [
                    Side { tabs: vec![Pane::local(home.clone())], cur: 0 },
                    Side { tabs: vec![Pane::local(right.clone())], cur: 0 },
                ],
            },
            active: 0,
            tx,
            rx,
            favorites,
            settings: Settings::load(),
            settings_dirty: None,
            workspaces: settings::load_workspaces(),
            filter: String::new(),
            sync_browsing: false,
            jobs: Vec::new(),
            next_job: 1,
            next_token: 1,
            dialog: None,
            undo: Vec::new(),
            redo: Vec::new(),
            devices: Vec::new(),
            devices_at: None,
            apps_cache: HashMap::new(),
            ql: None,
            ctx,
            screenshot,
            frames: 0,
            shot_done: Arc::new(AtomicBool::new(false)),
            shot_sent: false,
        };
        app.navigate(0, home, false, None);
        app.navigate(1, right, false, None);
        app
    }

    pub fn token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    pub fn settings_changed(&mut self) {
        self.settings_dirty.get_or_insert_with(Instant::now);
    }

    pub fn show_hidden(&self) -> bool {
        self.settings.show_hidden
    }

    fn retry(&self) -> Retry {
        if self.settings.retry {
            Retry { tries: self.settings.retries.clamp(1, 20), delay: Duration::from_secs(self.settings.retry_delay_secs.min(600)) }
        } else {
            Retry { tries: 0, delay: Duration::ZERO }
        }
    }

    // -------------------------------------------------------------- navigation

    /// Shows `path` in the current tab of `side`. With sync browsing on, the other pane follows.
    pub fn navigate(&mut self, side: usize, path: String, push: bool, select: Option<String>) {
        if self.sync_browsing && side == self.active {
            let from = self.panes[side].path.clone();
            let other = self.panes[1 - side].path.clone();
            if let Some(target) = synced_path(&from, &path, &other) {
                let uid = self.panes[1 - side].uid;
                self.navigate_uid(uid, target, push, None, true);
            }
        }
        let uid = self.panes[side].uid;
        self.navigate_uid(uid, path, push, select, false);
    }

    pub fn navigate_uid(&mut self, uid: u64, path: String, push: bool, select: Option<String>, quiet: bool) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let Some(p) = self.panes.by_uid(uid) else { return };
        if push && p.path != path {
            let cur = p.path.clone();
            p.back.push(cur);
            p.fwd.clear();
        }
        if p.path != path {
            p.sizes.clear();
            p.sizing.clear();
            p.size_cancel.store(true, Ordering::Relaxed);
            p.size_cancel = Arc::new(AtomicBool::new(false));
        } else {
            // a refresh: the column view lists again too
            p.cols.clear();
        }
        p.seq += 1;
        p.quiet_seq = if quiet { Some(p.seq) } else { None };
        p.loading = Some(format!("Loading {}…", crate::ui::display_path(&path)));
        let seq = p.seq;
        let conn = p.conn.clone();
        std::thread::spawn(move || {
            let result = lock(&conn).list(&path);
            let _ = tx.send(Msg::Listed { uid, seq, path, result, select });
            ctx.request_repaint();
        });
    }

    pub fn refresh(&mut self, side: usize) {
        let path = self.panes[side].path.clone();
        let uid = self.panes[side].uid;
        self.navigate_uid(uid, path, false, None, false);
    }

    pub fn go_up(&mut self, side: usize) {
        let cur = self.panes[side].path.clone();
        if let Some(parent) = vfs::parent(&cur) {
            let name = vfs::file_name(&cur);
            self.navigate(side, parent, true, Some(name));
        }
    }

    pub fn go_back(&mut self, side: usize) {
        let p = &mut self.panes[side];
        if let Some(prev) = p.back.pop() {
            let cur = p.path.clone();
            p.fwd.push(cur.clone());
            // select the folder we came out of, when going up a level
            let sel = if vfs::parent(&cur).as_deref() == Some(prev.as_str()) { Some(vfs::file_name(&cur)) } else { None };
            self.navigate(side, prev, false, sel);
        }
    }

    pub fn go_forward(&mut self, side: usize) {
        let p = &mut self.panes[side];
        if let Some(next) = p.fwd.pop() {
            let cur = p.path.clone();
            p.back.push(cur);
            self.navigate(side, next, false, None);
        }
    }

    pub fn open_entry(&mut self, side: usize, name: &str) {
        let Some(e) = self.panes[side].entries.iter().find(|e| e.name == name).cloned() else { return };
        let path = vfs::join(&self.panes[side].path, &e.name);
        if e.is_dir && !e.name.ends_with(".app") {
            self.navigate(side, path, true, None);
            return;
        }
        self.open_files(side, vec![path], None);
    }

    /// Opens files in their usual app (or `app`); remote files are downloaded first.
    pub fn open_files(&mut self, side: usize, paths: Vec<String>, app: Option<PathBuf>) {
        let conn = self.panes[side].conn.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = local_copies(&conn, &paths).and_then(|files| crate::mac::open_with(app.as_deref(), &files));
            let _ = tx.send(Msg::Opened { result });
            ctx.request_repaint();
        });
    }

    /// Shows a folder on this Mac in a pane, closing a server connection there first.
    pub fn go_local(&mut self, side: usize, path: String) {
        if self.panes[side].is_remote() {
            self.disconnect(side);
        }
        self.navigate(side, path, true, None);
    }

    /// Gives a tab a new connection; the old one closes when no other tab uses it.
    fn set_conn(&mut self, uid: u64, conn: Conn) {
        let Some(p) = self.panes.by_uid(uid) else { return };
        let old = std::mem::replace(&mut p.conn, conn);
        self.release(old);
    }

    /// Closes a connection no tab uses any more, and forgets undo steps that need it.
    fn release(&mut self, conn: Conn) {
        if self.panes.uses(&conn) {
            return;
        }
        let keep = |e: &UndoEntry| !e.undo.iter().chain(e.redo.iter()).any(|op| op.uses(&conn));
        self.undo.retain(keep);
        self.redo.retain(keep);
        std::thread::spawn(move || lock(&conn).disconnect());
    }

    pub fn disconnect(&mut self, side: usize) {
        let uid = self.panes[side].uid;
        self.set_conn(uid, local_conn());
        let home = home_path();
        let p = &mut self.panes[side];
        p.protocol = None;
        p.server = None;
        p.home = home.clone();
        p.title = "This Mac".into();
        p.back.clear();
        p.fwd.clear();
        p.error = None;
        p.cols.clear();
        p.path = home.clone();
        self.navigate(side, home, false, None);
    }

    pub fn connect(&mut self, side: usize, fav: Favorite) {
        let uid = self.panes[side].uid;
        self.connect_uid(uid, fav, None);
    }

    pub fn connect_uid(&mut self, uid: u64, fav: Favorite, goto: Option<String>) {
        let Some(p) = self.panes.by_uid(uid) else { return };
        p.seq += 1;
        p.loading = Some(format!("Connecting to {}…", fav.display_name()));
        p.error = None;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = open_connection(&fav);
            let _ = tx.send(Msg::Connected { uid, result, fav, goto });
            ctx.request_repaint();
        });
    }

    // -------------------------------------------------------------- tabs

    pub fn new_tab(&mut self, side: usize) {
        let t = self.panes[side].twin();
        let s = &mut self.panes.sides[side];
        s.tabs.insert(s.cur + 1, t);
        s.cur += 1;
        self.refresh(side);
    }

    pub fn close_tab(&mut self, side: usize, index: usize) {
        let s = &mut self.panes.sides[side];
        if s.tabs.len() <= 1 || index >= s.tabs.len() || s.tabs[index].pinned {
            return;
        }
        let gone = s.tabs.remove(index);
        if s.cur > index || s.cur >= s.tabs.len() {
            s.cur = s.cur.saturating_sub(1);
        }
        gone.size_cancel.store(true, Ordering::Relaxed);
        self.release(gone.conn);
        self.refresh(side);
    }

    /// Pins or unpins a tab; pinned tabs sit first, in the order they were pinned.
    pub fn toggle_pin(&mut self, side: usize, index: usize) {
        let s = &mut self.panes.sides[side];
        let Some(t) = s.tabs.get_mut(index) else { return };
        t.pinned = !t.pinned;
        let cur_uid = s.tabs[s.cur].uid;
        let tab = s.tabs.remove(index);
        let pinned = s.tabs.iter().filter(|t| t.pinned).count();
        let at = if tab.pinned { pinned } else { pinned.max(index.min(s.tabs.len())) };
        s.tabs.insert(at, tab);
        s.cur = s.tabs.iter().position(|t| t.uid == cur_uid).unwrap_or(0);
    }

    pub fn select_tab(&mut self, side: usize, index: usize) {
        if index < self.panes.sides[side].tabs.len() && index != self.panes.sides[side].cur {
            self.panes.sides[side].cur = index;
            self.refresh(side);
        }
        self.active = side;
    }

    pub fn close_other_tabs(&mut self, side: usize, keep: usize) {
        let s = &mut self.panes.sides[side];
        let Some(keep_uid) = s.tabs.get(keep).map(|t| t.uid) else { return };
        let mut gone = Vec::new();
        s.tabs.retain(|t| {
            let k = t.uid == keep_uid || t.pinned;
            if !k {
                gone.push(t.conn.clone());
            }
            k
        });
        s.cur = s.tabs.iter().position(|t| t.uid == keep_uid).unwrap_or(0);
        for c in gone {
            self.release(c);
        }
        self.refresh(side);
    }

    // -------------------------------------------------------------- jobs

    fn add_job(&mut self, title: String, quiet: bool, record: Option<Record>, select: Option<(u64, String)>) -> (u64, Arc<AtomicBool>) {
        let id = self.next_job;
        self.next_job += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.jobs.push(Job {
            id,
            title,
            total: 0,
            done: 0,
            files: 0,
            current: "Preparing…".into(),
            finished: None,
            started: Instant::now(),
            cancel: cancel.clone(),
            quiet,
            record,
            select,
        });
        (id, cancel)
    }

    fn run(&mut self, title: String, work: Work, quiet: bool, record: Option<Record>, select: Option<(u64, String)>) {
        let (id, cancel) = self.add_job(title, quiet, record, select);
        jobs::spawn(id, work, self.retry(), cancel, self.tx.clone(), self.ctx.clone());
    }

    /// A batch of small changes, recorded for undo.
    pub fn run_ops(&mut self, label: &str, ops: Vec<Op>, undo: Vec<Op>, select: Option<(u64, String)>) {
        let entry = UndoEntry { label: label.to_string(), undo, redo: ops.clone() };
        self.run(label.to_string(), Work::Ops(ops), true, Some(Record::Fixed(entry)), select);
    }

    fn what(items: &[Item]) -> String {
        if items.len() == 1 { format!("“{}”", items[0].name) } else { format!("{} items", items.len()) }
    }

    pub fn start_transfer(&mut self, kind: Kind, src_side: usize, items: Vec<Item>, policy: Policy) {
        if items.is_empty() {
            return;
        }
        let other = 1 - src_side;
        let what = Self::what(&items);
        let verb = if kind == Kind::Copy { "Copying" } else { "Moving" };
        let title = format!("{verb} {what} to {}", self.panes[other].title);
        let (src, dst) = (self.panes[src_side].conn.clone(), self.panes[other].conn.clone());
        let (src_dir, dst_dir) = (self.panes[src_side].path.clone(), self.panes[other].path.clone());
        let label = format!("{} of {what}", if kind == Kind::Copy { "Copy" } else { "Move" });
        let dst_local = !self.panes[other].is_remote();
        let record = Record::Transfer { kind, src: src.clone(), src_dir, dst: dst.clone(), dst_dir: dst_dir.clone(), dst_local, items: items.clone(), label };
        self.run(title, Work::Transfer { kind, src, dst, dst_dir, items, policy }, false, Some(record), None);
    }

    /// Copy or move the active pane's selection to the other pane, asking first about names
    /// that exist there when the setting says so.
    pub fn transfer(&mut self, kind: Kind) {
        let src = self.active;
        let items = self.panes[src].selected_items();
        if items.is_empty() {
            return;
        }
        let policy = self.settings.policy;
        let other = &self.panes[1 - src];
        let same_folder = Arc::ptr_eq(&other.conn, &self.panes[src].conn) && other.path == self.panes[src].path;
        let clashes: Vec<String> = items
            .iter()
            .filter(|i| other.entries.iter().any(|e| e.name == i.name))
            .map(|i| i.name.clone())
            .collect();
        if policy == Policy::Ask && !clashes.is_empty() && !same_folder {
            self.dialog = Some(Dialog::Conflict { kind, items, clashes });
        } else {
            self.start_transfer(kind, src, items, policy);
        }
    }

    /// Files dropped from Finder are copied into the active pane.
    pub fn upload_dropped(&mut self, files: Vec<PathBuf>) {
        let side = self.active;
        let items: Vec<Item> = files
            .into_iter()
            .filter_map(|p| {
                let meta = std::fs::metadata(&p).ok()?;
                Some(Item {
                    name: p.file_name()?.to_string_lossy().to_string(),
                    path: p.to_string_lossy().to_string(),
                    is_dir: meta.is_dir(),
                    size: Some(meta.len()),
                    modified: meta.modified().ok(),
                    to_name: None,
                })
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let title = format!("Copying {} dropped item(s) to {}", items.len(), self.panes[side].title);
        let dst = self.panes[side].conn.clone();
        let dst_dir = self.panes[side].path.clone();
        let policy = if self.settings.policy == Policy::Ask { Policy::Rename } else { self.settings.policy };
        let src_dir = vfs::parent(&items[0].path).unwrap_or_default();
        let label = format!("Copy of {}", Self::what(&items));
        let dst_local = !self.panes[side].is_remote();
        let record = Record::Transfer { kind: Kind::Copy, src: local_conn(), src_dir, dst: dst.clone(), dst_dir: dst_dir.clone(), dst_local, items: items.clone(), label };
        self.run(title, Work::Transfer { kind: Kind::Copy, src: local_conn(), dst, dst_dir, items, policy }, false, Some(record), None);
    }

    pub fn trash(&mut self, side: usize, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let what = Self::what(&items);
        let conn = self.panes[side].conn.clone();
        self.run(format!("Moving {what} to the Trash"), Work::Trash { conn, items }, true, Some(Record::Trash { label: format!("Move to Trash of {what}") }), None);
    }

    pub fn delete_now(&mut self, side: usize, items: Vec<Item>) {
        let what = Self::what(&items);
        let conn = self.panes[side].conn.clone();
        self.run(format!("Deleting {what}"), Work::Delete { conn, items }, false, None, None);
    }

    pub fn start_sync(&mut self, src_side: usize, plan: Vec<crate::sync::Action>) {
        let dst = 1 - src_side;
        let title = format!("Syncing {} to {}", crate::ui::display_path(&self.panes[src_side].path), self.panes[dst].tab_name());
        let work = Work::Sync { src: self.panes[src_side].conn.clone(), dst: self.panes[dst].conn.clone(), plan };
        self.run(title, work, false, None, None);
    }

    // -------------------------------------------------------------- undo

    fn record(&mut self, entry: UndoEntry) {
        self.undo.push(entry);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo_last(&mut self) {
        if let Some(e) = self.undo.pop() {
            let ops = e.undo.clone();
            self.run(format!("Undo {}", e.label), Work::Ops(ops), true, Some(Record::Replay(e, true)), None);
        }
    }

    pub fn redo_last(&mut self) {
        if let Some(e) = self.redo.pop() {
            let ops = e.redo.clone();
            self.run(format!("Redo {}", e.label), Work::Ops(ops), true, Some(Record::Replay(e, false)), None);
        }
    }

    fn entry_for(record: Record, output: &Output, ok: bool) -> Option<(UndoEntry, Option<bool>)> {
        match record {
            Record::Fixed(e) => ok.then_some((e, None)),
            Record::Replay(e, was_undo) => ok.then_some((e, Some(was_undo))),
            Record::Trash { label } => {
                if output.trashed.is_empty() {
                    return None;
                }
                let lc = local_conn();
                let undo = output.trashed.iter().map(|(orig, t)| Op::Rename { conn: lc.clone(), from: t.clone(), to: orig.clone() }).collect();
                let redo = output.trashed.iter().map(|(orig, t)| Op::Rename { conn: lc.clone(), from: orig.clone(), to: t.clone() }).collect();
                Some((UndoEntry { label, undo, redo }, None))
            }
            Record::Transfer { kind, src, src_dir, dst, dst_dir, dst_local, items, label } => {
                if output.created.is_empty() {
                    return None;
                }
                let by_name: HashMap<&str, &Item> = items.iter().map(|i| (i.name.as_str(), i)).collect();
                let mut undo = Vec::new();
                let mut back = Vec::new();
                let mut again = Vec::new();
                for (s, d) in &output.created {
                    let Some(it) = by_name.get(s.as_str()) else { continue };
                    let at = vfs::join(&dst_dir, d);
                    match kind {
                        Kind::Copy => {
                            undo.push(if dst_local {
                                Op::Trash { conn: dst.clone(), path: at }
                            } else {
                                Op::RemoveTree { conn: dst.clone(), path: at, is_dir: it.is_dir }
                            });
                        }
                        Kind::Move => back.push(Item {
                            path: at,
                            name: d.clone(),
                            is_dir: it.is_dir,
                            size: it.size,
                            modified: it.modified,
                            to_name: Some(s.clone()),
                        }),
                    }
                    let mut forward = (*it).clone();
                    forward.to_name = Some(d.clone());
                    again.push(forward);
                }
                if kind == Kind::Move {
                    undo.push(Op::Transfer { kind: Kind::Move, src: dst.clone(), items: back, dst: src.clone(), dst_dir: src_dir, policy: Policy::Replace });
                }
                let redo = vec![Op::Transfer { kind, src, items: again, dst, dst_dir, policy: Policy::Replace }];
                Some((UndoEntry { label, undo, redo }, None))
            }
        }
    }

    // -------------------------------------------------------------- messages

    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Listed { uid, seq, path, result, select } => self.on_listed(uid, seq, path, result, select),
                Msg::ColListed { uid, path, result } => {
                    if let Some(p) = self.panes.by_uid(uid) {
                        p.cols_pending.remove(&path);
                        p.cols.insert(path, result.unwrap_or_default());
                    }
                }
                Msg::Connected { uid, result, fav, goto } => self.on_connected(uid, result, fav, goto),
                Msg::JobTotal { id, total, files } => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                        j.total = total;
                        j.files = files;
                    }
                }
                Msg::JobProgress { id, done, current } => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
                        j.done = done;
                        j.current = current;
                    }
                }
                Msg::JobDone { id, result, output } => self.on_job_done(id, result, output),
                Msg::Opened { result } => {
                    if let Err(e) = result {
                        self.dialog = Some(Dialog::Message(format!("Couldn't open the file.\n\n{e}")));
                    }
                }
                Msg::DirSize { uid, dir, name, size } => {
                    if let Some(p) = self.panes.by_uid(uid) {
                        if p.path == dir {
                            p.sizing.remove(&name);
                            if let Ok(n) = size {
                                p.sizes.insert(name, n);
                                if p.sort == SortKey::Size {
                                    p.sort_entries();
                                }
                            }
                        }
                    }
                }
                Msg::Found { search, items, done } => {
                    if let Some(Dialog::Find { search: s, results, running, .. }) = &mut self.dialog {
                        if *s == search {
                            results.extend(items);
                            if done {
                                *running = false;
                            }
                        }
                    }
                }
                Msg::SyncPlan { token, result } => {
                    if let Some(Dialog::Sync { token: t, comparing, plan, .. }) = &mut self.dialog {
                        if *t == token {
                            *comparing = false;
                            *plan = Some(result);
                        }
                    }
                }
                Msg::InfoLoaded { token, result } => {
                    if let Some(Dialog::Info { token: t, result: r, mode, octal, owner, group, .. }) = &mut self.dialog {
                        if *t == token {
                            if let Ok(list) = &result {
                                if let Some((_, first)) = list.first() {
                                    *mode = first.mode.unwrap_or(0);
                                    *octal = format!("{:03o}", *mode & 0o777);
                                    *owner = first.owner.clone().or(first.uid.map(|u| u.to_string())).unwrap_or_default();
                                    *group = first.group.clone().or(first.gid.map(|g| g.to_string())).unwrap_or_default();
                                }
                            }
                            *r = Some(result);
                        }
                    }
                }
                Msg::QuickLook { result } => match result {
                    Ok(files) if !files.is_empty() => match crate::mac::quick_look(&files) {
                        Ok(child) => self.ql = Some(child),
                        Err(e) => self.dialog = Some(Dialog::Message(format!("Quick Look couldn't start.\n\n{e}"))),
                    },
                    Ok(_) => {}
                    Err(e) => self.dialog = Some(Dialog::Message(format!("Quick Look couldn't get the file.\n\n{e}"))),
                },
            }
        }
        // finished activities disappear after a few seconds
        self.jobs.retain(|j| !(matches!(j.finished, Some(Ok(()))) && j.started.elapsed().as_secs() > 4));
        if let Some(c) = &mut self.ql {
            if let Ok(Some(_)) = c.try_wait() {
                self.ql = None;
            }
        }
        if self.settings_dirty.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(false) {
            self.settings.save();
            self.settings_dirty = None;
        }
    }

    fn on_connected(&mut self, uid: u64, result: Res<(Box<dyn Vfs>, String)>, fav: Favorite, goto: Option<String>) {
        let dialog_target = match &self.dialog {
            Some(Dialog::Connect { target, .. }) => *target,
            _ => None,
        };
        let title = fav.display_name();
        match result {
            Ok((v, home)) => {
                if self.panes.side_of(uid).is_none() {
                    // the tab was closed meanwhile
                    let mut v = v;
                    std::thread::spawn(move || v.disconnect());
                    return;
                }
                if dialog_target == Some(uid) {
                    self.dialog = None;
                }
                self.set_conn(uid, Arc::new(Mutex::new(v)));
                let start = goto.unwrap_or(home);
                let mut server = fav.clone();
                server.password.clear();
                let p = self.panes.by_uid(uid).unwrap();
                p.title = title;
                p.protocol = Some(fav.protocol);
                p.server = Some(server);
                p.home = start.clone();
                p.back.clear();
                p.fwd.clear();
                p.entries.clear();
                p.cols.clear();
                p.path = start.clone();
                if let Some(side) = self.panes.side_of(uid) {
                    if self.panes[side].uid == uid {
                        self.active = side;
                    }
                }
                self.navigate_uid(uid, start, false, None, false);
            }
            Err(e) => {
                let mut reset = false;
                if let Some(p) = self.panes.by_uid(uid) {
                    p.loading = None;
                    // a workspace tab waiting for its server: fall back to this Mac
                    reset = p.protocol.is_some() && !lock(&p.conn).is_remote();
                }
                if reset {
                    if let Some(p) = self.panes.by_uid(uid) {
                        p.protocol = None;
                        p.server = None;
                        p.title = "This Mac".into();
                        p.path = home_path();
                    }
                    self.navigate_uid(uid, home_path(), false, None, false);
                }
                if let Some(Dialog::Connect { busy, error, .. }) = &mut self.dialog {
                    *busy = false;
                    *error = Some(e);
                } else {
                    self.dialog = Some(Dialog::Message(format!("Couldn't connect to {title}.\n\n{e}")));
                }
            }
        }
    }

    fn on_job_done(&mut self, id: u64, result: Res<()>, output: Output) {
        let Some(pos) = self.jobs.iter().position(|j| j.id == id) else { return };
        let ok = result.is_ok();
        let stopped = self.jobs[pos].cancel.load(Ordering::Relaxed);
        if let Err(e) = &result {
            if !stopped {
                self.dialog = Some(Dialog::Message(format!("{} stopped.\n\n{e}", self.jobs[pos].title)));
            }
        }
        let record = self.jobs[pos].record.take();
        let select = self.jobs[pos].select.take();
        self.jobs[pos].finished = Some(result);
        self.jobs[pos].started = Instant::now();
        if self.jobs[pos].quiet && ok {
            self.jobs.remove(pos);
        }
        if let Some(r) = record {
            if let Some((entry, replay)) = Self::entry_for(r, &output, ok) {
                match replay {
                    None => self.record(entry),
                    Some(true) => self.redo.push(entry),
                    Some(false) => self.undo.push(entry),
                }
            }
        }
        // show the result in both panes
        for side in 0..2 {
            let uid = self.panes[side].uid;
            let path = self.panes[side].path.clone();
            let sel = select.as_ref().filter(|(u, _)| *u == uid).map(|(_, n)| n.clone());
            self.navigate_uid(uid, path, false, sel, false);
        }
    }

    fn on_listed(&mut self, uid: u64, seq: u64, path: String, result: Res<Vec<Entry>>, select: Option<String>) {
        let auto_sizes = self.settings.auto_folder_sizes;
        let Some(p) = self.panes.by_uid(uid) else { return };
        if seq != p.seq {
            return;
        }
        p.loading = None;
        let quiet = p.quiet_seq == Some(seq);
        p.quiet_seq = None;
        let mut message = None;
        let mut note_local = None;
        match result {
            Ok(list) => {
                let same = p.path == path;
                p.path = path.clone();
                p.entries = list;
                p.error = None;
                p.sort_entries();
                p.cols.insert(path.clone(), p.entries.clone());
                if same {
                    let names: BTreeSet<String> = p.entries.iter().map(|e| e.name.clone()).collect();
                    p.selected.retain(|n| names.contains(n));
                    p.cursor = p.cursor.filter(|&c| c < p.entries.len());
                } else {
                    p.selected.clear();
                    p.cursor = None;
                    p.anchor = None;
                }
                if let Some(s) = select {
                    p.select_only(&s);
                }
                if !p.is_remote() {
                    note_local = Some(path);
                }
            }
            Err(e) => {
                if quiet {
                    // sync browsing: the other side has no matching folder; stay put
                    if p.back.last() == Some(&p.path) {
                        p.back.pop();
                    }
                } else if p.path == path || p.entries.is_empty() {
                    p.path = path;
                    p.entries.clear();
                    p.error = Some(e);
                } else {
                    // stay where we were and say what went wrong
                    if p.back.last() == Some(&p.path) {
                        p.back.pop();
                    }
                    message = Some(e);
                }
            }
        }
        if let Some(m) = message {
            self.dialog.get_or_insert(Dialog::Message(m));
        }
        if let Some(path) = note_local {
            self.settings.note_recent(&path);
            self.settings_changed();
            if auto_sizes {
                self.calc_sizes(uid, None);
            }
        }
    }

    /// Works out folder sizes in a tab: the given names, or every folder shown.
    pub fn calc_sizes(&mut self, uid: u64, names: Option<Vec<String>>) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let Some(p) = self.panes.by_uid(uid) else { return };
        let names: Vec<String> = names
            .unwrap_or_else(|| p.entries.iter().filter(|e| e.is_dir).map(|e| e.name.clone()).collect())
            .into_iter()
            .filter(|n| !p.sizing.contains(n) && p.entries.iter().any(|e| e.is_dir && &e.name == n))
            .collect();
        if names.is_empty() {
            return;
        }
        p.sizing.extend(names.iter().cloned());
        let (conn, dir, cancel) = (p.conn.clone(), p.path.clone(), p.size_cancel.clone());
        std::thread::spawn(move || {
            for name in names {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let size = jobs::dir_size(&conn, &vfs::join(&dir, &name), &cancel);
                let _ = tx.send(Msg::DirSize { uid, dir: dir.clone(), name, size });
                ctx.request_repaint();
            }
        });
    }

    /// Column view: lists a folder that isn't known yet.
    pub fn want_column(&mut self, side: usize, path: &str) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let p = &mut self.panes[side];
        if p.cols.contains_key(path) || p.cols_pending.contains(path) {
            return;
        }
        p.cols_pending.insert(path.to_string());
        let (uid, conn, path) = (p.uid, p.conn.clone(), path.to_string());
        std::thread::spawn(move || {
            let result = lock(&conn).list(&path);
            let _ = tx.send(Msg::ColListed { uid, path, result });
            ctx.request_repaint();
        });
    }

    pub fn refresh_devices(&mut self) {
        if self.devices_at.map(|t| t.elapsed().as_secs() < 3).unwrap_or(false) {
            return;
        }
        self.devices_at = Some(Instant::now());
        let mut list = Vec::new();
        if let Ok(rd) = std::fs::read_dir("/Volumes") {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let path = e.path();
                let is_root = std::fs::read_link(&path).map(|t| t == PathBuf::from("/")).unwrap_or(false);
                let path_s = if is_root { "/".to_string() } else { path.to_string_lossy().to_string() };
                list.push((name, path_s));
            }
        }
        list.sort();
        self.devices = list;
    }

    // -------------------------------------------------------------- keyboard

    pub fn keys(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let a = self.active;
        // favorites: Control-Command-<digit>; tabs: Command-<digit>
        let digits = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9];
        for (i, k) in digits.into_iter().enumerate() {
            let fav_mods = egui::Modifiers { ctrl: true, mac_cmd: true, command: true, ..Default::default() };
            if ctx.input(|inp| crate::actions::pressed_exact(inp, fav_mods, k)) {
                if let Some(f) = self.favorites.iter().find(|f| f.shortcut as usize == i + 1).cloned() {
                    self.connect_favorite(a, f);
                }
                return;
            }
            if ctx.input(|inp| crate::actions::pressed_exact(inp, egui::Modifiers::COMMAND, k)) {
                let n = self.panes.sides[a].tabs.len();
                self.select_tab(a, if i == 8 { n - 1 } else { i });
                return;
            }
        }
        if let Some(action) = ctx.input(crate::actions::from_keys) {
            // consume Tab so egui doesn't move keyboard focus with it
            ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                i.consume_key(egui::Modifiers::CTRL, egui::Key::Tab);
            });
            self.run_action(action);
            return;
        }
        let shown = self.panes[a].visible(self.show_hidden(), &self.filter);
        let pressed = |k: egui::Key| ctx.input(|i| i.key_pressed(k));
        let mods = ctx.input(|i| i.modifiers);
        if mods.command {
            return;
        }
        let view = self.panes[a].view;
        // columns: left goes up, right goes into the selected folder
        if view == ViewMode::Columns && pressed(egui::Key::ArrowLeft) {
            self.go_up(a);
            return;
        }
        if view == ViewMode::Columns && pressed(egui::Key::ArrowRight) {
            let p = &self.panes[a];
            if let Some(e) = p.cursor.and_then(|c| p.entries.get(c)).filter(|e| e.is_dir) {
                let path = vfs::join(&p.path, &e.name);
                self.navigate(a, path, true, None);
            }
            return;
        }
        let step: isize = match view {
            ViewMode::Icons => {
                let cols = self.panes[a].grid_cols.max(1) as isize;
                if pressed(egui::Key::ArrowLeft) {
                    -1
                } else if pressed(egui::Key::ArrowRight) {
                    1
                } else if pressed(egui::Key::ArrowUp) {
                    -cols
                } else if pressed(egui::Key::ArrowDown) {
                    cols
                } else {
                    0
                }
            }
            _ => {
                if pressed(egui::Key::ArrowUp) {
                    -1
                } else if pressed(egui::Key::ArrowDown) {
                    1
                } else {
                    0
                }
            }
        };
        if step != 0 && !shown.is_empty() {
            let p = &mut self.panes[a];
            let pos = p.cursor.and_then(|c| shown.iter().position(|&i| i == c));
            let next = match pos {
                None => 0,
                Some(x) => (x as isize + step).clamp(0, shown.len() as isize - 1) as usize,
            };
            let idx = shown[next];
            if mods.shift {
                p.selected.insert(p.entries[idx].name.clone());
            } else {
                p.selected = [p.entries[idx].name.clone()].into_iter().collect();
                p.anchor = Some(idx);
            }
            p.cursor = Some(idx);
            p.scroll_to_cursor = true;
            return;
        }
        // type the start of a name to jump to it
        let typed: String = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None })
                .collect()
        });
        let typed = typed.trim().to_string();
        if !typed.is_empty() {
            let t = typed.to_lowercase();
            let p = &mut self.panes[a];
            if let Some(&idx) = shown.iter().find(|&&i| p.entries[i].name.to_lowercase().starts_with(&t)) {
                p.selected = [p.entries[idx].name.clone()].into_iter().collect();
                p.cursor = Some(idx);
                p.anchor = Some(idx);
                p.scroll_to_cursor = true;
            }
        }
    }

    pub fn connect_favorite(&mut self, side: usize, mut f: Favorite) {
        f.password = favorites::load_password(&f);
        self.active = side;
        self.connect(side, f);
    }

    pub fn start_rename(&mut self, side: usize) {
        let p = &self.panes[side];
        let items = p.target_items();
        if items.len() == 1 {
            let old = items[0].name.clone();
            self.dialog = Some(Dialog::Rename { name: old.clone(), old });
        } else if items.len() > 1 {
            self.open_multi_rename(side);
        }
    }

    pub fn open_multi_rename(&mut self, side: usize) {
        let p = &self.panes[side];
        let items: Vec<(String, bool)> = p.target_items().iter().map(|i| (i.name.clone(), i.is_dir)).collect();
        if items.is_empty() {
            return;
        }
        let chosen: HashSet<&str> = items.iter().map(|(n, _)| n.as_str()).collect();
        let others = p.entries.iter().map(|e| e.name.clone()).filter(|n| !chosen.contains(n.as_str())).collect();
        self.dialog = Some(Dialog::MultiRename { rules: crate::rename::Rules::default(), items, others });
    }

    /// Renames in the active folder, recorded for undo. `pairs` are (old name, new name).
    pub fn rename_batch(&mut self, side: usize, pairs: Vec<(String, String)>, label: &str) {
        let p = &self.panes[side];
        let (conn, dir, uid) = (p.conn.clone(), p.path.clone(), p.uid);
        let ops: Vec<Op> = pairs
            .iter()
            .map(|(a, b)| Op::Rename { conn: conn.clone(), from: vfs::join(&dir, a), to: vfs::join(&dir, b) })
            .collect();
        let undo: Vec<Op> = pairs
            .iter()
            .rev()
            .map(|(a, b)| Op::Rename { conn: conn.clone(), from: vfs::join(&dir, b), to: vfs::join(&dir, a) })
            .collect();
        let select = pairs.last().map(|(_, b)| (uid, b.clone())).filter(|(_, b)| !b.starts_with(".flyexplorer-rename"));
        self.run_ops(label, ops, undo, select);
    }

    pub fn open_connect(&mut self, side: usize, editing: Option<&Favorite>) {
        let (fav, id) = match editing {
            Some(f) => {
                let mut f = f.clone();
                f.password = favorites::load_password(&f);
                let id = f.id;
                (f, Some(id))
            }
            None => (Favorite::new(), None),
        };
        self.dialog = Some(Dialog::Connect { fav, save: editing.is_some(), editing: id, pane: side, busy: false, error: None, target: None });
    }

    pub fn open_info(&mut self, side: usize) {
        let p = &self.panes[side];
        let mut paths: Vec<String> = p.target_items().into_iter().map(|i| i.path).collect();
        if paths.is_empty() {
            paths.push(p.path.clone());
        }
        let token = self.token();
        let (uid, conn, tx, ctx) = (self.panes[side].uid, self.panes[side].conn.clone(), self.tx.clone(), self.ctx.clone());
        let ps = paths.clone();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut err = None;
            for path in ps {
                match lock(&conn).info(&path) {
                    Ok(i) => out.push((path, i)),
                    Err(e) => {
                        err = Some(e);
                        break;
                    }
                }
            }
            let result = match err {
                Some(e) => Err(e),
                None => Ok(out),
            };
            let _ = tx.send(Msg::InfoLoaded { token, result });
            ctx.request_repaint();
        });
        self.dialog = Some(Dialog::Info { uid, token, paths, result: None, mode: 0, octal: String::new(), owner: String::new(), group: String::new() });
    }

    pub fn open_find(&mut self) {
        let p = &self.panes[self.active];
        self.dialog = Some(Dialog::Find {
            query: String::new(),
            subfolders: true,
            uid: p.uid,
            root: p.path.clone(),
            search: 0,
            running: false,
            results: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
    }

    pub fn quick_look(&mut self) {
        if let Some(mut c) = self.ql.take() {
            let _ = c.kill();
            return;
        }
        let a = self.active;
        let paths: Vec<String> = self.panes[a].target_items().into_iter().map(|i| i.path).collect();
        if paths.is_empty() {
            return;
        }
        let (conn, tx, ctx) = (self.panes[a].conn.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = local_copies(&conn, &paths);
            let _ = tx.send(Msg::QuickLook { result });
            ctx.request_repaint();
        });
    }

    // -------------------------------------------------------------- panes

    pub fn swap_panes(&mut self) {
        self.panes.sides.swap(0, 1);
        self.active = 1 - self.active;
    }

    /// Shows the active pane's place and folder in the other pane too.
    pub fn clone_pane(&mut self) {
        let a = self.active;
        let twin = self.panes[a].twin();
        let o = 1 - a;
        let other = &self.panes[o];
        // don't drop a server connection the other pane is using: open a tab instead
        let would_drop = other.is_remote() && !Arc::ptr_eq(&other.conn, &twin.conn) && self.panes.all().filter(|p| Arc::ptr_eq(&p.conn, &other.conn)).count() == 1;
        let s = &mut self.panes.sides[o];
        if would_drop || s.tabs[s.cur].pinned {
            s.tabs.insert(s.cur + 1, twin);
            s.cur += 1;
        } else {
            let old = std::mem::replace(&mut s.tabs[s.cur], twin);
            self.release(old.conn);
        }
        self.refresh(o);
    }

    /// Opens the selected folder (or the folder of the selected file) in the other pane.
    pub fn open_in_other_pane(&mut self) {
        let a = self.active;
        let p = &self.panes[a];
        let (path, select) = match p.target_items().first() {
            Some(it) if it.is_dir => (it.path.clone(), None),
            Some(it) => (p.path.clone(), Some(it.name.clone())),
            None => (p.path.clone(), None),
        };
        let conn = p.conn.clone();
        let (title, protocol, server, home) = (p.title.clone(), p.protocol, p.server.clone(), p.home.clone());
        let o = 1 - a;
        if !Arc::ptr_eq(&self.panes[o].conn, &conn) {
            let uid = self.panes[o].uid;
            self.set_conn(uid, conn);
            let q = &mut self.panes[o];
            q.title = title;
            q.protocol = protocol;
            q.server = server;
            q.home = home;
            q.back.clear();
            q.fwd.clear();
            q.cols.clear();
        }
        self.active = o;
        self.navigate(o, path, true, select);
    }

    pub fn set_view(&mut self, v: ViewMode) {
        let a = self.active;
        self.panes[a].view = v;
        self.panes[a].scroll_to_cursor = true;
    }

    // -------------------------------------------------------------- small tools

    pub fn new_file(&mut self, side: usize, name: String) {
        let p = &self.panes[side];
        let path = vfs::join(&p.path, &name);
        let (conn, uid) = (p.conn.clone(), p.uid);
        let undo = vec![Op::RemoveTree { conn: conn.clone(), path: path.clone(), is_dir: false }];
        self.run_ops(&format!("New File “{name}”"), vec![Op::CreateFile { conn, path }], undo, Some((uid, name)));
    }

    pub fn new_folder(&mut self, side: usize, name: String) {
        let p = &self.panes[side];
        let path = vfs::join(&p.path, &name);
        let (conn, uid) = (p.conn.clone(), p.uid);
        let undo = vec![Op::RemoveEmptyDir { conn: conn.clone(), path: path.clone() }];
        self.run_ops(&format!("New Folder “{name}”"), vec![Op::Mkdir { conn, path }], undo, Some((uid, name)));
    }

    pub fn duplicate(&mut self, side: usize) {
        let p = &self.panes[side];
        let items = p.target_items();
        if items.is_empty() {
            return;
        }
        let names: HashSet<String> = p.entries.iter().map(|e| e.name.clone()).collect();
        let mut taken = names.clone();
        let items: Vec<Item> = items
            .into_iter()
            .map(|mut it| {
                let n = vfs::copy_name(&it.name, it.is_dir, &|x| taken.contains(x));
                taken.insert(n.clone());
                it.to_name = Some(n);
                it
            })
            .collect();
        let (conn, dir, uid) = (p.conn.clone(), p.path.clone(), p.uid);
        let local = !p.is_remote();
        let undo = items
            .iter()
            .map(|it| {
                let at = vfs::join(&dir, it.dst_name());
                if local { Op::Trash { conn: conn.clone(), path: at } } else { Op::RemoveTree { conn: conn.clone(), path: at, is_dir: it.is_dir } }
            })
            .collect();
        let select = items.last().map(|it| (uid, it.dst_name().to_string()));
        let label = format!("Duplicate of {}", Self::what(&items));
        let op = Op::Transfer { kind: Kind::Copy, src: conn.clone(), items, dst: conn, dst_dir: dir, policy: Policy::Rename };
        self.run_ops(&label, vec![op], undo, select);
    }

    pub fn make_links(&mut self, side: usize, alias: bool) {
        let p = &self.panes[side];
        let items = p.target_items();
        if items.is_empty() {
            return;
        }
        let names: HashSet<String> = p.entries.iter().map(|e| e.name.clone()).collect();
        let (conn, dir, uid) = (p.conn.clone(), p.path.clone(), p.uid);
        let mut ops = Vec::new();
        let mut undo = Vec::new();
        let mut last = None;
        let mut taken = names;
        for it in &items {
            let base = if alias { format!("{} alias", it.name) } else { format!("{} symlink", it.name) };
            let name = vfs::unique_name(&base, false, &|x| taken.contains(x));
            taken.insert(name.clone());
            let path = vfs::join(&dir, &name);
            if alias {
                ops.push(Op::Alias { conn: conn.clone(), target: it.path.clone(), path: path.clone() });
            } else {
                ops.push(Op::Symlink { conn: conn.clone(), target: it.path.clone(), path: path.clone() });
            }
            undo.push(Op::RemoveTree { conn: conn.clone(), path, is_dir: false });
            last = Some((uid, name));
        }
        let label = if alias { "Make Alias" } else { "Make Symbolic Link" };
        self.run_ops(label, ops, undo, last);
    }

    pub fn toggle_tag(&mut self, side: usize, tag: &str) {
        let p = &self.panes[side];
        let items = p.target_items();
        let all_have = !items.is_empty() && items.iter().all(|it| p.entries.iter().any(|e| e.name == it.name && e.tags.iter().any(|t| t == tag)));
        let conn = p.conn.clone();
        let mut ops = Vec::new();
        let mut undo = Vec::new();
        if !p.local_like() {
            return;
        }
        for it in &items {
            let old: Vec<String> = p.entries.iter().find(|e| e.name == it.name).map(|e| e.tags.clone()).unwrap_or_default();
            let mut new = old.clone();
            if all_have {
                new.retain(|t| t != tag);
            } else if !new.iter().any(|t| t == tag) {
                new.push(tag.to_string());
            }
            ops.push(Op::SetTags { conn: conn.clone(), path: it.path.clone(), tags: new });
            undo.push(Op::SetTags { conn: conn.clone(), path: it.path.clone(), tags: old });
        }
        if !ops.is_empty() {
            let label = format!("{} Tag “{tag}”", if all_have { "Remove" } else { "Add" });
            self.run_ops(&label, ops, undo, None);
        }
    }

    pub fn quick_select(&mut self, pattern: &str, select: bool) {
        let a = self.active;
        let pats = vfs::patterns(pattern);
        let shown = self.panes[a].visible(self.show_hidden(), &self.filter);
        let p = &mut self.panes[a];
        for i in shown {
            let n = p.entries[i].name.clone();
            if vfs::matches_any(&pats, &n) {
                if select {
                    p.selected.insert(n);
                } else {
                    p.selected.remove(&n);
                }
            }
        }
    }

    pub fn open_in_terminal(&mut self) {
        let a = self.active;
        let p = &self.panes[a];
        let dir = match p.target_items().first() {
            Some(it) if it.is_dir => it.path.clone(),
            _ => p.path.clone(),
        };
        let r = match (p.protocol, &p.server) {
            (None, _) => crate::mac::open_terminal_at(std::path::Path::new(&dir)),
            (Some(Protocol::Sftp), Some(f)) => {
                let user = if f.username.trim().is_empty() { std::env::var("USER").unwrap_or_default() } else { f.username.clone() };
                crate::mac::open_terminal_ssh(&user, &f.host, f.port, &f.key_path, &dir)
            }
            (Some(Protocol::Smb), _) => match lock(&p.conn).local_path(&dir) {
                Some(l) => crate::mac::open_terminal_at(&l),
                None => Err("Open a share first.".into()),
            },
            _ => Err("Terminal can be opened on this Mac, on mounted shares and on SFTP servers.".into()),
        };
        if let Err(e) = r {
            self.dialog = Some(Dialog::Message(e));
        }
    }

    pub fn reveal_in_finder(&mut self) {
        let a = self.active;
        let p = &self.panes[a];
        let path = p.target_items().first().map(|i| i.path.clone()).unwrap_or_else(|| p.path.clone());
        let local = if p.is_remote() { lock(&p.conn).local_path(&path) } else { Some(PathBuf::from(&path)) };
        match local {
            Some(l) => {
                let _ = crate::mac::reveal_in_finder(&l);
            }
            None => self.dialog = Some(Dialog::Message("Only items on this Mac or on mounted shares can be shown in Finder.".into())),
        }
    }

    /// Apps that can open files like `name`, cached by extension.
    pub fn apps_for(&mut self, side: usize, name: &str) -> Vec<crate::mac::AppInfo> {
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        if let Some(v) = self.apps_cache.get(&ext) {
            return v.clone();
        }
        let p = &self.panes[side];
        let local = (!p.is_remote()).then(|| PathBuf::from(vfs::join(&p.path, name)));
        let sample = match local {
            Some(l) if l.exists() => l,
            _ => {
                let dir = std::env::temp_dir().join("FlyExplorer samples");
                let _ = std::fs::create_dir_all(&dir);
                let f = dir.join(if ext.is_empty() { "sample".to_string() } else { format!("sample.{ext}") });
                let _ = std::fs::write(&f, b"");
                f
            }
        };
        let apps = crate::mac::apps_for(&sample);
        self.apps_cache.insert(ext, apps.clone());
        apps
    }

    // -------------------------------------------------------------- workspaces

    pub fn current_workspace(&self, name: String) -> Workspace {
        let tab = |p: &Pane| WsTab { server: p.server.clone(), path: p.path.clone(), pinned: p.pinned, view: p.view };
        Workspace {
            name,
            sides: [self.panes.sides[0].tabs.iter().map(tab).collect(), self.panes.sides[1].tabs.iter().map(tab).collect()],
            current: [self.panes.sides[0].cur, self.panes.sides[1].cur],
            active: self.active,
        }
    }

    pub fn open_workspace(&mut self, ws: &Workspace) {
        let mut pending = Vec::new();
        for side in 0..2 {
            let mut tabs = Vec::new();
            for t in &ws.sides[side] {
                let mut p = Pane::local(t.path.clone());
                p.pinned = t.pinned;
                p.view = t.view;
                if let Some(f) = &t.server {
                    p.title = f.display_name();
                    p.protocol = Some(f.protocol);
                    p.server = Some(f.clone());
                    p.loading = Some(format!("Connecting to {}…", f.display_name()));
                    let mut f = f.clone();
                    f.password = favorites::load_password(&f);
                    pending.push((p.uid, f, t.path.clone()));
                }
                tabs.push(p);
            }
            if tabs.is_empty() {
                tabs.push(Pane::local(home_path()));
            }
            let cur = ws.current[side].min(tabs.len() - 1);
            let old = std::mem::replace(&mut self.panes.sides[side], Side { tabs, cur });
            for t in old.tabs {
                t.size_cancel.store(true, Ordering::Relaxed);
                self.release(t.conn);
            }
        }
        self.active = ws.active.min(1);
        for (uid, f, path) in pending {
            self.connect_uid(uid, f, Some(path));
        }
        for side in 0..2 {
            for i in 0..self.panes.sides[side].tabs.len() {
                let t = &self.panes.sides[side].tabs[i];
                if t.server.is_none() {
                    let (uid, path) = (t.uid, t.path.clone());
                    self.navigate_uid(uid, path, false, None, false);
                }
            }
        }
    }

    // -------------------------------------------------------------- actions

    pub fn enabled(&self, action: Action) -> bool {
        use Action::*;
        let p = &self.panes[self.active];
        let has = !p.selected.is_empty() || p.cursor.is_some();
        let sel = !p.selected.is_empty();
        let local_like = p.local_like();
        match action {
            CloseTab => self.panes.sides[self.active].tabs.len() > 1 && !p.pinned,
            NextTab | PrevTab => self.panes.sides[self.active].tabs.len() > 1,
            Open | QuickLook | Duplicate | MakeSymlink | Rename | MultiRename | MoveToTrash | DeleteNow | CopyPath => has,
            MakeAlias => has && local_like,
            CopyToOther | MoveToOther | SyncTo => sel || action == SyncTo,
            Disconnect => p.is_remote(),
            Undo => !self.undo.is_empty(),
            Redo => !self.redo.is_empty(),
            Back => !p.back.is_empty(),
            Forward => !p.fwd.is_empty(),
            Up => vfs::parent(&p.path).is_some(),
            OpenInTerminal => !p.is_remote() || matches!(p.protocol, Some(Protocol::Sftp) | Some(Protocol::Smb)),
            RevealInFinder => local_like,
            CalcSize => p.entries.iter().any(|e| e.is_dir),
            _ => true,
        }
    }

    pub fn checked(&self, action: Action) -> Option<bool> {
        let p = &self.panes[self.active];
        match action {
            Action::AsList => Some(p.view == ViewMode::List),
            Action::AsIcons => Some(p.view == ViewMode::Icons),
            Action::AsColumns => Some(p.view == ViewMode::Columns),
            Action::ShowHidden => Some(self.settings.show_hidden),
            Action::AutoSizes => Some(self.settings.auto_folder_sizes),
            Action::SyncBrowsing => Some(self.sync_browsing),
            Action::PinTab => Some(p.pinned),
            _ => None,
        }
    }

    pub fn undo_label(&self) -> String {
        self.undo.last().map(|e| format!("Undo {}", e.label)).unwrap_or_else(|| "Undo".into())
    }

    pub fn redo_label(&self) -> String {
        self.redo.last().map(|e| format!("Redo {}", e.label)).unwrap_or_else(|| "Redo".into())
    }

    pub fn run_action(&mut self, action: Action) {
        use Action::*;
        if !self.enabled(action) {
            return;
        }
        let a = self.active;
        match action {
            NewTab => self.new_tab(a),
            CloseTab => {
                let cur = self.panes.sides[a].cur;
                self.close_tab(a, cur);
            }
            PinTab => {
                let cur = self.panes.sides[a].cur;
                self.toggle_pin(a, cur);
            }
            NextTab | PrevTab => {
                let n = self.panes.sides[a].tabs.len();
                let cur = self.panes.sides[a].cur;
                let next = if action == NextTab { (cur + 1) % n } else { (cur + n - 1) % n };
                self.select_tab(a, next);
            }
            NewFolder => self.dialog = Some(Dialog::NewFolder { name: "untitled folder".into() }),
            NewFile => self.dialog = Some(Dialog::NewFile { name: "untitled.txt".into() }),
            Open => {
                let items = self.panes[a].target_items();
                if items.len() == 1 {
                    self.open_entry(a, &items[0].name);
                } else {
                    let files = items.into_iter().filter(|i| !i.is_dir).map(|i| i.path).collect::<Vec<_>>();
                    if !files.is_empty() {
                        self.open_files(a, files, None);
                    }
                }
            }
            QuickLook => self.quick_look(),
            GetInfo => self.open_info(a),
            Duplicate => self.duplicate(a),
            MakeAlias => self.make_links(a, true),
            MakeSymlink => {
                let ok = matches!(self.panes[a].protocol, None | Some(Protocol::Sftp) | Some(Protocol::Smb));
                if ok {
                    self.make_links(a, false);
                } else {
                    self.dialog = Some(Dialog::Message("Symbolic links can be made on this Mac, on mounted shares and on SFTP servers.".into()));
                }
            }
            Rename => self.start_rename(a),
            MultiRename => self.open_multi_rename(a),
            MoveToTrash => {
                let items = self.panes[a].target_items();
                if self.panes[a].local_like() {
                    self.trash(a, items);
                } else {
                    // servers have no Trash: ask, then delete for good
                    self.dialog = Some(Dialog::ConfirmDelete { items });
                }
            }
            DeleteNow => {
                let items = self.panes[a].target_items();
                self.dialog = Some(Dialog::ConfirmDelete { items });
            }
            EmptyTrash => self.dialog = Some(Dialog::ConfirmEmptyTrash),
            Connect => self.open_connect(a, None),
            Disconnect => self.disconnect(a),
            Undo => self.undo_last(),
            Redo => self.redo_last(),
            SelectAll => {
                let shown = self.panes[a].visible(self.show_hidden(), &self.filter);
                let p = &mut self.panes[a];
                p.selected = shown.iter().map(|&i| p.entries[i].name.clone()).collect();
            }
            InvertSelection => {
                let shown = self.panes[a].visible(self.show_hidden(), &self.filter);
                let p = &mut self.panes[a];
                p.selected = shown.iter().map(|&i| p.entries[i].name.clone()).filter(|n| !p.selected.contains(n)).collect();
            }
            QuickSelect => self.dialog = Some(Dialog::QuickSelect { pattern: String::new() }),
            CopyPath => {
                let paths: Vec<String> = self.panes[a].target_items().into_iter().map(|i| i.path).collect();
                self.ctx.copy_text(paths.join("\n"));
            }
            CopyToOther => self.transfer(Kind::Copy),
            MoveToOther => self.transfer(Kind::Move),
            SyncTo => {
                let token = self.token();
                self.dialog = Some(Dialog::Sync {
                    opts: crate::sync::Options { hidden: self.settings.show_hidden, ..Default::default() },
                    src: a,
                    token,
                    comparing: false,
                    plan: None,
                    cancel: Arc::new(AtomicBool::new(false)),
                });
            }
            Find => self.open_find(),
            AsList => self.set_view(ViewMode::List),
            AsIcons => self.set_view(ViewMode::Icons),
            AsColumns => self.set_view(ViewMode::Columns),
            ShowHidden => {
                self.settings.show_hidden = !self.settings.show_hidden;
                self.settings_changed();
            }
            CalcSize => {
                let p = &self.panes[a];
                let names: Vec<String> = p.target_items().into_iter().filter(|i| i.is_dir).map(|i| i.name).collect();
                let uid = p.uid;
                self.calc_sizes(uid, if names.is_empty() { None } else { Some(names) });
            }
            AutoSizes => {
                self.settings.auto_folder_sizes = !self.settings.auto_folder_sizes;
                self.settings_changed();
                if self.settings.auto_folder_sizes {
                    for side in 0..2 {
                        if !self.panes[side].is_remote() {
                            let uid = self.panes[side].uid;
                            self.calc_sizes(uid, None);
                        }
                    }
                }
            }
            SyncBrowsing => self.sync_browsing = !self.sync_browsing,
            Refresh => self.refresh(a),
            Back => self.go_back(a),
            Forward => self.go_forward(a),
            Up => self.go_up(a),
            Home => {
                let home = self.panes[a].home.clone();
                self.navigate(a, home, true, None);
            }
            GoToFolder => self.dialog = Some(Dialog::GoToFolder { text: String::new() }),
            QuickOpen => self.dialog = Some(Dialog::QuickOpen { query: String::new(), sel: 0 }),
            OpenInOtherPane => self.open_in_other_pane(),
            SwapPanes => self.swap_panes(),
            ClonePane => self.clone_pane(),
            SwitchPane => self.active = 1 - a,
            OpenInTerminal => self.open_in_terminal(),
            RevealInFinder => self.reveal_in_finder(),
            SaveWorkspace => {
                let name = format!("Workspace {}", self.workspaces.len() + 1);
                self.dialog = Some(Dialog::SaveWorkspace { name });
            }
            Settings => self.dialog = Some(Dialog::Settings),
        }
    }

    /// Everything Quick Open can jump to that matches `query`, best first.
    pub fn quick_open_items(&self, query: &str) -> Vec<(String, String, QoTarget)> {
        use crate::actions::fuzzy_score;
        let mut out: Vec<(i32, String, String, QoTarget)> = Vec::new();
        let mut add = |text: String, kind: &str, target: QoTarget, bonus: i32| {
            if let Some(s) = fuzzy_score(query, &text) {
                out.push((s + bonus, text, kind.to_string(), target));
            }
        };
        let p = &self.panes[self.active];
        for e in p.entries.iter().filter(|e| self.show_hidden() || !e.hidden()) {
            add(e.name.clone(), if e.is_dir { "folder here" } else { "file here" }, QoTarget::Entry(e.name.clone()), 3);
        }
        for f in &self.favorites {
            add(f.display_name(), &format!("{} favorite", f.protocol.title()), QoTarget::Favorite(f.id), 4);
        }
        let home = dirs::home_dir().unwrap_or_default();
        let mut places: Vec<(String, String)> = ["Desktop", "Documents", "Downloads"]
            .iter()
            .map(|n| (n.to_string(), home.join(n).to_string_lossy().to_string()))
            .collect();
        places.push(("Home".into(), home.to_string_lossy().to_string()));
        places.push(("Applications".into(), "/Applications".into()));
        for (n, path) in places {
            add(n, "place", QoTarget::Local(path), 2);
        }
        for (n, path) in &self.devices {
            add(n.clone(), "device", QoTarget::Local(path.clone()), 2);
        }
        for r in self.settings.recent.iter().take(30) {
            add(crate::ui::display_path(r), "recent folder", QoTarget::Local(r.clone()), 0);
        }
        for (i, w) in self.workspaces.iter().enumerate() {
            add(w.name.clone(), "workspace", QoTarget::Workspace(i), 1);
        }
        for act in Action::ALL {
            if self.enabled(act) {
                add(act.label().trim_end_matches('…').to_string(), "command", QoTarget::Action(act), 0);
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        out.truncate(60);
        out.into_iter().map(|(_, t, k, g)| (t, k, g)).collect()
    }

    pub fn quick_open_go(&mut self, target: QoTarget) {
        let a = self.active;
        match target {
            QoTarget::Action(act) => self.run_action(act),
            QoTarget::Favorite(id) => {
                if let Some(f) = self.favorites.iter().find(|f| f.id == id).cloned() {
                    self.connect_favorite(a, f);
                }
            }
            QoTarget::Local(path) => self.go_local(a, path),
            QoTarget::Workspace(i) => {
                if let Some(w) = self.workspaces.get(i).cloned() {
                    self.open_workspace(&w);
                }
            }
            QoTarget::Entry(name) => {
                let is_dir = self.panes[a].entries.iter().any(|e| e.name == name && e.is_dir);
                if is_dir {
                    self.open_entry(a, &name);
                } else {
                    self.panes[a].select_only(&name);
                }
            }
        }
    }
}

/// Sync browsing: where the other pane should go when this pane moves from `from` to `to`.
pub fn synced_path(from: &str, to: &str, other: &str) -> Option<String> {
    let from_t = from.trim_end_matches('/');
    let to_t = to.trim_end_matches('/');
    if from_t == to_t {
        return None;
    }
    let prefix = |a: &str, b: &str| b.strip_prefix(a).filter(|r| r.starts_with('/') || a.is_empty()).map(|r| r.trim_start_matches('/').to_string());
    if let Some(rel) = prefix(from_t, to_t) {
        // went down into rel
        return Some(rel.split('/').filter(|s| !s.is_empty()).fold(other.to_string(), |acc, seg| vfs::join(&acc, seg)));
    }
    if let Some(rel) = prefix(to_t, from_t) {
        // went up by as many levels
        let mut o = other.to_string();
        for _ in rel.split('/').filter(|s| !s.is_empty()) {
            o = vfs::parent(&o)?;
        }
        return Some(o);
    }
    None
}

/// Paths on this Mac for the given items: themselves when local, else downloaded copies.
fn local_copies(conn: &Conn, paths: &[String]) -> Res<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut c = lock(conn);
    for path in paths {
        match c.local_path(path) {
            Some(p) => out.push(p),
            None => {
                let dir = std::env::temp_dir().join("FlyExplorer open");
                let _ = std::fs::create_dir_all(&dir);
                let to = dir.join(vfs::file_name(path));
                c.download(path, &to, &mut |_| {})?;
                out.push(to);
            }
        }
    }
    Ok(out)
}

pub fn open_connection(f: &Favorite) -> Res<(Box<dyn Vfs>, String)> {
    let host = f.host.trim();
    if host.is_empty() {
        return Err("Type the server's address.".into());
    }
    let port = if f.port == 0 { f.protocol.default_port() } else { f.port };
    let mut v: Box<dyn Vfs> = match f.protocol {
        Protocol::Ftp => Box::new(crate::ftp::FtpVfs::connect(host, port, &f.username, &f.password, false, f.ftp_passive, &f.encoding)?),
        Protocol::FtpTls => Box::new(crate::ftp::FtpVfs::connect(host, port, &f.username, &f.password, true, f.ftp_passive, &f.encoding)?),
        Protocol::Sftp => Box::new(crate::sftp::SftpVfs::connect(host, port, &f.username, &f.password, &f.key_path, &f.encoding)?),
        Protocol::Webdav => Box::new(crate::webdav::WebDavVfs::connect(host, port, &f.username, &f.password, &f.path, false)?),
        Protocol::Webdavs => Box::new(crate::webdav::WebDavVfs::connect(host, port, &f.username, &f.password, &f.path, true)?),
        Protocol::Smb => Box::new(crate::smb::SmbVfs::connect(host, port, &f.username, &f.password, &f.path)?),
    };
    let uses_own_start = matches!(f.protocol, Protocol::Smb | Protocol::Webdav | Protocol::Webdavs);
    let start = if !f.path.trim().is_empty() && !uses_own_start {
        let p = f.path.trim();
        if p.starts_with('/') { p.to_string() } else { vfs::join(&v.home()?, p) }
    } else {
        v.home()?
    };
    Ok((v, start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_browsing_paths() {
        assert_eq!(synced_path("/a", "/a/b/c", "/x").as_deref(), Some("/x/b/c"));
        assert_eq!(synced_path("/a/b/c", "/a", "/x/y/z").as_deref(), Some("/x"));
        assert_eq!(synced_path("/", "/etc", "/srv").as_deref(), Some("/srv/etc"));
        assert_eq!(synced_path("/a", "/b", "/x"), None);
        assert_eq!(synced_path("/a/b", "/a", "/").as_deref(), None);
    }

    #[test]
    fn typed_paths() {
        assert_eq!(resolve_path("~/Documents", "/x", "/Users/me"), "/Users/me/Documents");
        assert_eq!(resolve_path("../b/./c", "/x/a", "/h"), "/x/b/c");
        assert_eq!(resolve_path("/", "/x", "/h"), "/");
        assert_eq!(resolve_path("sub", "/x", "/h"), "/x/sub");
    }
}
