//! The window's state and behaviour: two panes with tabs, navigation, connections, jobs,
//! undo. Drawing lives in ui.rs, dialogs in dialogs.rs.

use crate::actions::Action;
use crate::connections;
use crate::favorites::{self, Favorite, Protocol};
use crate::jobs::{self, lock, Conn, Item, Kind, Msg, Op, Output, Retry, Work};
use crate::settings::{self, GroupBy, Policy, SavedClosedTab, Session, Settings, ViewMode, WindowSession, Workspace, WsTab};
use crate::vfs::{self, Entry, Info, LocalVfs, Res, Vfs};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::{Index, IndexMut};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Size,
    Date,
    Created,
    Kind,
    Tags,
}

impl SortKey {
    pub const ALL: [SortKey; 6] = [
        SortKey::Name,
        SortKey::Date,
        SortKey::Created,
        SortKey::Size,
        SortKey::Kind,
        SortKey::Tags,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Date => "Date Modified",
            SortKey::Created => "Date Created",
            SortKey::Size => "Size",
            SortKey::Kind => "Kind",
            SortKey::Tags => "Tags",
        }
    }
}

/// Natural case-insensitive comparison: numeric runs compare by value (`file2` < `file10`).
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let is = i;
            let js = j;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let az = &ab[is..i];
            let bz = &bb[js..j];
            let an = az.iter().position(|&c| c != b'0').map(|k| &az[k..]).unwrap_or(&[]);
            let bn = bz.iter().position(|&c| c != b'0').map(|k| &bz[k..]).unwrap_or(&[]);
            let ord = an.len().cmp(&bn.len()).then_with(|| an.cmp(bn)).then_with(|| az.len().cmp(&bz.len()));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ca = ab[i..].iter().next().and_then(|_| a[i..].chars().next());
            let cb = bb[j..].iter().next().and_then(|_| b[j..].chars().next());
            let (Some(ca), Some(cb)) = (ca, cb) else { break };
            let ord = ca.to_lowercase().cmp(cb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            i += ca.len_utf8();
            j += cb.len_utf8();
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| a.cmp(b))
}

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

fn next_uid() -> u64 {
    NEXT_UID.fetch_add(1, Ordering::Relaxed)
}

/// One tab: a place (this Mac or a server) and a folder in it.
pub struct Pane {
    pub uid: u64,
    pub conn: Conn,
    /// `conn` is the server's own connection (a tab waiting for its server has a stand-in
    /// on this Mac until it is connected).
    pub on_server: bool,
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
    pub group_by: GroupBy,
    pub collapsed_groups: HashSet<String>,
    pub scroll_to_cursor: bool,
    pub view: ViewMode,
    pub pinned: bool,
    /// Worked-out sizes of folders in this folder, by name.
    pub sizes: HashMap<String, u64>,
    pub sizing: HashSet<String>,
    pub size_cancel: Arc<AtomicBool>,
    /// The cloud checks (`App::check_cloud_folders`) running for folders this tab shows, by
    /// folder: the latest check's number, and its stop flag. A check is forgotten when it
    /// ends or is stopped.
    pub cloud_checks: HashMap<String, (u64, Arc<AtomicBool>)>,
    /// Folders whose cloud check has ended, as listed now: a Columns view column shown again
    /// isn't looked through again, while one whose check was stopped is.
    pub cloud_checked: HashSet<String>,
    /// Column view: listings of the folders around this one.
    pub cols: HashMap<String, Vec<Entry>>,
    pub cols_pending: HashSet<String>,
    /// List view: unfolded folders, relative to `path` ("sub", "sub/deeper"). Their contents
    /// sit in `entries` with `name` set to the relative path, after this folder's own entries.
    pub expanded: BTreeSet<String>,
    /// An entry to select once the unfolded folder holding it is listed again.
    pub pending_select: Option<String>,
    /// The latest listing asked for each unfolded folder; older answers are dropped.
    pub sub_tokens: HashMap<String, u64>,
    /// Icon view: icons per row in the last frame (for arrow keys).
    pub grid_cols: usize,
    /// A listing started by sync browsing: failing quietly is fine.
    pub quiet_seq: Option<u64>,
    /// Stands in for "no tabs": the pane shows an empty panel.
    pub blank: bool,
    /// A new tab waiting for its server: closed again if connecting fails.
    pub placeholder: bool,
    /// The password this tab connected with (kept in memory only), so the server can be
    /// added to Favorites later.
    pub secret: String,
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
            on_server: false,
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
            group_by: GroupBy::None,
            collapsed_groups: HashSet::new(),
            scroll_to_cursor: false,
            view: ViewMode::List,
            pinned: false,
            sizes: HashMap::new(),
            sizing: HashSet::new(),
            size_cancel: Arc::new(AtomicBool::new(false)),
            cloud_checks: HashMap::new(),
            cloud_checked: HashSet::new(),
            cols: HashMap::new(),
            cols_pending: HashSet::new(),
            expanded: BTreeSet::new(),
            pending_select: None,
            sub_tokens: HashMap::new(),
            grid_cols: 1,
            quiet_seq: None,
            blank: false,
            placeholder: false,
            secret: String::new(),
        }
    }

    /// An empty panel (all its tabs closed).
    pub fn blank() -> Self {
        let mut p = Pane::local(home_path());
        p.blank = true;
        p.title = "No Tabs".into();
        p
    }

    /// A new tab showing the same place and folder (sharing the connection).
    pub fn twin(&self) -> Pane {
        let mut p = Pane::with_conn(self.conn.clone(), self.path.clone());
        p.on_server = self.on_server;
        p.title = self.title.clone();
        p.protocol = self.protocol;
        p.server = self.server.clone();
        p.home = self.home.clone();
        // unfolded folders stay with this tab (the twin is often sent somewhere else)
        p.entries = self.entries.iter().filter(|e| e.depth() == 0).cloned().collect();
        p.view = self.view;
        p.sort = self.sort;
        p.asc = self.asc;
        p.group_by = self.group_by;
        p.secret = self.secret.clone();
        p
    }

    pub fn is_remote(&self) -> bool {
        self.protocol.is_some()
    }

    /// On this Mac, or on an SMB share mounted on it: the Trash, tags and aliases work.
    pub fn local_like(&self) -> bool {
        !self.is_remote() || self.protocol == Some(Protocol::Smb)
    }

    /// A server tab still waiting for its connection (it has only a stand-in on this Mac).
    pub fn connecting(&self) -> bool {
        self.is_remote() && !self.on_server
    }

    /// Paths on this Mac for paths in this tab, when they can be told without the tab's
    /// connection (which a job may hold for a long time): a tab on this Mac. None for
    /// servers and shares: ask the connection on another thread.
    pub fn local_paths_now(&self, paths: &[String]) -> Option<Vec<PathBuf>> {
        (!self.is_remote()).then(|| paths.iter().map(PathBuf::from).collect())
    }

    pub fn entry_size(&self, e: &Entry) -> Option<u64> {
        if e.is_dir { self.sizes.get(&e.name).copied() } else { e.size }
    }

    pub fn sort_entries(&mut self, folders_first: bool) {
        // the cursor and anchor are indices: keep them on the same entries
        let name_at = |p: &Pane, i: Option<usize>| i.and_then(|c| p.entries.get(c)).map(|e| e.name.clone());
        let (cur, anc) = (name_at(self, self.cursor), name_at(self, self.anchor));
        self.sort_only(folders_first);
        if cur.is_some() {
            self.cursor = cur.and_then(|n| self.entries.iter().position(|e| e.name == n));
        }
        if anc.is_some() {
            self.anchor = anc.and_then(|n| self.entries.iter().position(|e| e.name == n));
        }
    }

    fn sort_only(&mut self, folders_first: bool) {
        let key = self.sort;
        let asc = self.asc;
        let sizes = &self.sizes;
        let size_of = |e: &Entry| if e.is_dir { sizes.get(&e.name).copied().unwrap_or(0) } else { e.size.unwrap_or(0) };
        self.entries.sort_by(|a, b| {
            let dir_ord = if folders_first { b.is_dir.cmp(&a.is_dir) } else { std::cmp::Ordering::Equal };
            dir_ord.then_with(|| {
                let o = match key {
                    SortKey::Name => natural_cmp(&a.name, &b.name),
                    SortKey::Size => size_of(a).cmp(&size_of(b)),
                    SortKey::Date => a.modified.cmp(&b.modified),
                    SortKey::Created => a.created.cmp(&b.created),
                    SortKey::Kind => crate::ui::kind_of(a).to_lowercase().cmp(&crate::ui::kind_of(b).to_lowercase()),
                    SortKey::Tags => {
                        let ta = a.tags.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "\u{10ffff}".into());
                        let tb = b.tags.first().map(|s| s.to_lowercase()).unwrap_or_else(|| "\u{10ffff}".into());
                        ta.cmp(&tb)
                    }
                };
                let o = o.then_with(|| natural_cmp(&a.name, &b.name));
                if asc { o } else { o.reverse() }
            })
        });
    }

    /// Indices into `entries` in the order they are shown. Contents of unfolded folders follow
    /// their folder; with a filter, a folder stays while anything inside it matches.
    pub fn visible(&self, show_hidden: bool, filter: &str) -> Vec<usize> {
        let f = filter.trim().to_lowercase();
        let ok = |e: &Entry| (show_hidden || !e.hidden()) && (f.is_empty() || e.leaf().to_lowercase().contains(&f));
        if self.expanded.is_empty() {
            return (0..self.entries.len()).filter(|&i| ok(&self.entries[i])).collect();
        }
        // children of each folder, in sorted order
        let mut kids: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            kids.entry(e.parent_rel()).or_default().push(i);
        }
        fn walk(p: &Pane, kids: &HashMap<&str, Vec<usize>>, at: &str, show_hidden: bool, ok: &dyn Fn(&Entry) -> bool, out: &mut Vec<usize>) {
            let Some(list) = kids.get(at) else { return };
            for &i in list {
                let e = &p.entries[i];
                if !show_hidden && e.hidden() {
                    continue;
                }
                let mut sub = Vec::new();
                if e.is_dir && p.expanded.contains(&e.name) {
                    walk(p, kids, &e.name, show_hidden, ok, &mut sub);
                }
                if ok(e) || !sub.is_empty() {
                    out.push(i);
                    out.extend(sub);
                }
            }
        }
        let mut out = Vec::new();
        walk(self, &kids, "", show_hidden, &ok, &mut out);
        out
    }

    /// What Select All takes: the rows shown, less unfolded folders shown only because
    /// something inside them matches the filter (selecting one would take all of it).
    pub fn selectable(&self, show_hidden: bool, filter: &str) -> Vec<usize> {
        let f = filter.trim().to_lowercase();
        self.visible(show_hidden, filter).into_iter().filter(|&i| f.is_empty() || self.entries[i].leaf().to_lowercase().contains(&f)).collect()
    }

    /// `path` relative to this pane's folder, when it is inside it.
    pub fn rel_of(&self, path: &str) -> Option<String> {
        let base = vfs::join(&self.path, "");
        path.strip_prefix(&base).filter(|r| !r.is_empty()).map(|r| r.to_string())
    }

    /// The entry for a full path, when this pane shows it.
    pub fn entry_at(&self, path: &str) -> Option<&Entry> {
        let rel = self.rel_of(path)?;
        self.entries.iter().find(|e| e.name == rel)
    }

    /// Where `dir` is shown in this pane: "" for its own folder, the relative path for an
    /// unfolded one, None when it isn't shown.
    fn sub_of(&self, dir: &str) -> Option<String> {
        if dir.trim_end_matches('/') == self.path.trim_end_matches('/') { Some(String::new()) } else { self.rel_of(dir) }
    }

    /// Names shown in `dir` (this pane's folder, or an unfolded one).
    pub fn names_in(&self, dir: &str) -> HashSet<String> {
        let Some(sub) = self.sub_of(dir) else { return HashSet::new() };
        self.entries.iter().filter(|e| e.parent_rel() == sub).map(|e| e.leaf().to_string()).collect()
    }

    /// The listing's name for `name` in `dir` (relative inside an unfolded folder).
    pub fn key_in(&self, dir: &str, name: &str) -> String {
        match self.sub_of(dir) {
            Some(sub) if !sub.is_empty() => format!("{sub}/{name}"),
            _ => name.to_string(),
        }
    }

    /// Names in this pane's own folder (not in unfolded subfolders).
    pub fn own_names(&self) -> Vec<String> {
        self.entries.iter().filter(|e| e.depth() == 0).map(|e| e.name.clone()).collect()
    }

    /// Folds every unfolded folder, dropping their contents from the listing.
    pub fn fold_all(&mut self) {
        if self.expanded.is_empty() && !self.entries.iter().any(|e| e.depth() > 0) {
            return;
        }
        let here = self.path.clone();
        self.stop_cloud_checks_where(|dir| dir != here && vfs::is_within(dir, &here, false));
        let keep = |n: &String| !n.contains('/');
        // a cursor inside an unfolded folder goes away (not onto the folder, unseen)
        let cur = self.cursor.and_then(|c| self.entries.get(c)).filter(|e| e.depth() == 0).map(|e| e.name.clone());
        self.expanded.clear();
        self.pending_select = None;
        self.sub_tokens.clear();
        self.entries.retain(|e| e.depth() == 0);
        self.selected.retain(keep);
        self.cursor = cur.and_then(|n| self.entries.iter().position(|e| e.name == n));
        self.anchor = self.cursor;
    }

    pub fn selected_items(&self) -> Vec<Item> {
        // an item inside a selected (unfolded) folder goes along with the folder, not again
        let under_selected = |name: &str| {
            let mut at = name;
            while let Some((up, _)) = at.rsplit_once('/') {
                if self.selected.contains(up) {
                    return true;
                }
                at = up;
            }
            false
        };
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.name) && !under_selected(&e.name))
            .map(|e| Item::from_entry(&self.path, e))
            .collect()
    }

    /// The listing's name for an item of this pane (relative inside an unfolded folder).
    pub fn key_of(&self, it: &Item) -> String {
        self.rel_of(&it.path).unwrap_or_else(|| it.name.clone())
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
        if self.blank {
            return "No Tabs".into();
        }
        if self.is_remote() {
            let leaf = vfs::file_name(&self.path);
            if leaf.is_empty() { self.title.clone() } else { format!("{leaf} — {}", self.title) }
        } else {
            let n = vfs::file_name(&self.path);
            if n.is_empty() { "Macintosh HD".to_string() } else { n }
        }
    }

    pub fn select_only(&mut self, name: &str) {
        self.pending_select = None;
        if let Some(i) = self.entries.iter().position(|e| e.name == name) {
            self.selected = [name.to_string()].into_iter().collect();
            self.cursor = Some(i);
            self.anchor = Some(i);
            self.scroll_to_cursor = true;
        } else if name.contains('/') {
            // inside an unfolded folder that is being listed again
            self.pending_select = Some(name.to_string());
        }
    }

    /// Stops the tab's work in the background (folder sizes, the cloud check).
    pub fn stop_background(&self) {
        self.size_cancel.store(true, Ordering::Relaxed);
        for (_, stop) in self.cloud_checks.values() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// A new cloud check of `dir`, which stops the one before it: its number and stop flag.
    pub fn new_cloud_check(&mut self, dir: &str) -> (u64, Arc<AtomicBool>) {
        let check = (next_uid(), Arc::new(AtomicBool::new(false)));
        if let Some((_, stop)) = self.cloud_checks.insert(dir.to_string(), check.clone()) {
            stop.store(true, Ordering::Relaxed);
        }
        self.cloud_checked.remove(dir);
        check
    }

    /// Stops and forgets the cloud checks of the folders `stop` picks. Such a folder counts
    /// as not looked through, so a Columns view column of it is checked again when shown.
    pub fn stop_cloud_checks_where(&mut self, stop: impl Fn(&str) -> bool) {
        self.cloud_checks.retain(|dir, (_, flag)| {
            let stopped = stop(dir);
            if stopped {
                flag.store(true, Ordering::Relaxed);
            }
            !stopped
        });
    }

    /// Whether a Columns view column of `dir` (listed in `cols`) still needs its cloud check.
    pub fn column_needs_cloud_check(&self, dir: &str) -> bool {
        !self.is_remote() && self.cols.contains_key(dir) && !self.cloud_checks.contains_key(dir) && !self.cloud_checked.contains(dir)
    }

    /// Gone to `path`: stops the cloud checks of folders not on the way there (Columns view
    /// still shows those).
    pub fn stop_cloud_checks_off(&mut self, path: &str) {
        self.stop_cloud_checks_where(|dir| !vfs::is_within(path, dir, false));
    }

    /// An answer from cloud check `check` of `dir`, taken only from the latest check.
    pub fn cloud_answer(&mut self, dir: &str, check: u64, name: &str, cloud: bool) {
        if self.cloud_checks.get(dir).is_some_and(|(latest, _)| *latest == check) {
            self.mark_cloud_folder(dir, name, cloud);
        }
    }

    /// Cloud check `check` of `dir` has looked at all its folders.
    pub fn cloud_check_done(&mut self, dir: &str, check: u64) {
        if self.cloud_checks.get(dir).is_some_and(|(latest, _)| *latest == check) {
            self.cloud_checks.remove(dir);
            self.cloud_checked.insert(dir.to_string());
        }
    }

    /// Notes whether folder `name` in `dir` holds anything only in the cloud, wherever the
    /// pane shows it: in its folder, inside an unfolded folder, or in a column.
    pub fn mark_cloud_folder(&mut self, dir: &str, name: &str, cloud: bool) {
        let shown = if dir == self.path {
            Some(name.to_string())
        } else {
            dir.strip_prefix(&format!("{}/", self.path.trim_end_matches('/'))).map(|rel| format!("{rel}/{name}"))
        };
        if let Some(e) = shown.and_then(|shown| self.entries.iter_mut().find(|e| e.is_dir && !e.link && e.name == shown)) {
            e.not_downloaded = cloud;
        }
        if let Some(e) = self.cols.get_mut(dir).and_then(|list| list.iter_mut().find(|e| e.is_dir && !e.link && e.name == name)) {
            e.not_downloaded = cloud;
        }
    }

    /// Folds an unfolded folder (`rel`, relative to this folder), and everything inside it.
    pub fn fold(&mut self, rel: &str) {
        if !self.expanded.remove(rel) {
            return;
        }
        let folded = vfs::join(&self.path, rel);
        self.stop_cloud_checks_where(|dir| vfs::is_within(dir, &folded, false));
        let inside = format!("{rel}/");
        let name_at = |p: &Pane, i: Option<usize>| i.and_then(|c| p.entries.get(c)).map(|e| e.name.clone());
        let (cur, anc) = (name_at(self, self.cursor), name_at(self, self.anchor));
        if self.pending_select.as_ref().is_some_and(|s| s.starts_with(&inside)) {
            self.pending_select = None;
        }
        self.expanded.retain(|r| !r.starts_with(&inside));
        self.entries.retain(|e| !e.name.starts_with(&inside));
        let had = self.selected.len();
        self.selected.retain(|n| !n.starts_with(&inside));
        if self.selected.len() != had && self.selected.is_empty() {
            // what was selected inside is now behind the folder
            self.selected.insert(rel.to_string());
        }
        // a cursor inside the folder lands on the folder
        let fix = |n: Option<String>| n.map(|n| if n.starts_with(&inside) { rel.to_string() } else { n });
        let (cur, anc) = (fix(cur), fix(anc));
        self.cursor = cur.and_then(|n| self.entries.iter().position(|e| e.name == n));
        self.anchor = anc.and_then(|n| self.entries.iter().position(|e| e.name == n));
    }

    /// Drops what was listed for folders that are no longer there or no longer unfolded.
    fn prune_tree(&mut self) {
        loop {
            let dirs: HashSet<String> = self.entries.iter().filter(|e| e.is_dir).map(|e| e.name.clone()).collect();
            let gone: Vec<String> = self.expanded.iter().filter(|r| !dirs.contains(*r)).map(|r| vfs::join(&self.path, r)).collect();
            self.stop_cloud_checks_where(|dir| gone.iter().any(|g| vfs::is_within(dir, g, false)));
            self.expanded.retain(|r| dirs.contains(r));
            let before = self.entries.len();
            let exp = &self.expanded;
            self.entries.retain(|e| {
                let up = e.parent_rel();
                up.is_empty() || exp.contains(up)
            });
            if self.entries.len() == before {
                break;
            }
        }
    }

    /// Runs `f` on the entries, then puts the cursor and anchor back on the same names.
    fn keep_cursor(&mut self, f: impl FnOnce(&mut Pane)) {
        let name_at = |p: &Pane, i: Option<usize>| i.and_then(|c| p.entries.get(c)).map(|e| e.name.clone());
        let (cur, anc) = (name_at(self, self.cursor), name_at(self, self.anchor));
        f(self);
        let names: HashSet<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        self.selected.retain(|n| names.contains(n.as_str()));
        self.cursor = cur.and_then(|n| self.entries.iter().position(|e| e.name == n));
        self.anchor = anc.and_then(|n| self.entries.iter().position(|e| e.name == n));
    }
}

/// The folder items came from (the first one's, when they come from several unfolded
/// folders), or `fallback` when there are none. Same-folder checks look at each item.
pub fn items_dir(items: &[Item], fallback: &str) -> String {
    items.first().and_then(|i| vfs::parent(&i.path)).unwrap_or_else(|| fallback.to_string())
}

/// One side of the window: its tabs and which one is showing.
pub struct Side {
    pub tabs: Vec<Pane>,
    pub cur: usize,
}

pub struct Panes {
    pub sides: [Side; 2],
}

impl Panes {
    /// Stops every tab's work in the background, for a window going away.
    pub fn stop_background(&self) {
        for t in self.sides.iter().flat_map(|s| &s.tabs) {
            t.stop_background();
        }
    }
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

/// What Quick Look was asked to show.
struct QuickLookState {
    /// The tab whose selection it shows.
    uid: u64,
    paths: Vec<String>,
    /// The latest request's number (see `quicklook::next_token`).
    token: u64,
    /// The panel has been shown (until then it isn't on screen yet).
    opened: bool,
    /// The latest request's files are still being downloaded.
    pending: bool,
}

/// How long a finished job's line stays in the bottom bar.
pub const JOB_SHOWN: Duration = Duration::from_secs(4);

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
    Transfer { kind: Kind, src: Conn, src_dir: String, dst: Conn, dst_dir: String, dst_local: bool, dst_title: String, items: Vec<Item>, label: String },
    /// Move to Trash; `conn` is where the items are, to ask about locked ones afterwards.
    /// The undo label names what actually went to the Trash. With `unlock` the items were
    /// locked: undo locks them again.
    Trash { conn: Conn, unlock: bool },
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

/// A tab that was closed, for Reopen Closed Tab.
pub struct ClosedTab {
    pub side: usize,
    pub server: Option<Favorite>,
    pub path: String,
    pub view: ViewMode,
    pub pinned: bool,
}

/// Where copied or moved items go: a folder in some place.
#[derive(Clone)]
pub struct Dest {
    pub conn: Conn,
    pub dir: String,
    pub title: String,
    /// On this Mac (not a server).
    pub local: bool,
}

/// Items copied (or cut) with ⌘C / ⌘X, waiting for ⌘V.
pub struct FileClip {
    pub conn: Conn,
    pub dir: String,
    pub items: Vec<Item>,
    pub cut: bool,
    pub local: bool,
    /// The system clipboard's change count right after copying: when it moves on,
    /// something else was copied since.
    pub pb_count: isize,
    /// Tells this copy apart from later ones (its paths on this Mac may come in later).
    pub token: u64,
}

/// Items being dragged with the mouse.
pub struct DragItems {
    pub side: usize,
    pub conn: Conn,
    pub dir: String,
    pub items: Vec<Item>,
    pub local: bool,
}

/// Where dragged items can be dropped.
#[derive(Clone, PartialEq, Debug)]
pub enum DropTarget {
    /// Into a folder shown in a pane.
    Folder { side: usize, path: String },
    /// Into the folder a pane shows.
    Pane(usize),
    /// Into the sidebar, as favorites: group, position.
    Sidebar { group: usize, index: usize },
    /// Into the folder, disk or server a sidebar row stands for.
    SidebarItem(crate::sidebar::Item),
}

/// Items dropped on a sidebar row, until the place it stands for answers.
struct PendingDrop {
    /// Its line in the bottom bar.
    job: u64,
    /// Names a connection being made for it (see `connections::cancel`).
    uid: u64,
    /// None for a folder on this Mac.
    server: Option<Favorite>,
    title: String,
    mods: egui::Modifiers,
    /// None once it was called off.
    drag: Option<DragItems>,
}

/// A rubber-band selection being drawn in a pane, in the list's own coordinates.
pub struct Marquee {
    pub side: usize,
    pub start: egui::Pos2,
    pub base: BTreeSet<String>,
}

/// Something being dragged in the sidebar to reorder it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SideDrag {
    Item { group: usize, index: usize },
    Group(usize),
}

/// What a typed-in name is for.
#[derive(Clone, Debug)]
pub enum Prompt {
    NewGroup,
    RenameGroup(usize),
    RenameItem(usize, usize),
    RenameWorkspace(usize),
}

pub enum QoTarget {
    Action(Action),
    Favorite(u64),
    Local(String),
    Workspace(usize),
    Entry(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolbarDrag {
    Bar(usize),
    Palette(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineKind {
    Rename { old: String, is_dir: bool },
    NewFolder,
    NewFile,
}

#[derive(Clone, Debug)]
pub struct InlineEdit {
    pub side: usize,
    pub dir: String,
    pub kind: InlineKind,
    pub text: String,
    pub init: bool,
    /// New File from a template: the file to copy (None: an empty file).
    pub template: Option<PathBuf>,
}

pub fn unique_new_name(entries: &[Entry], base: &str, ext: Option<&str>) -> String {
    let taken = |cand: &str| entries.iter().any(|e| e.name.eq_ignore_ascii_case(cand));
    let first = match ext {
        Some(e) => format!("{base}.{e}"),
        None => base.to_string(),
    };
    if !taken(&first) {
        return first;
    }
    for n in 2..=999 {
        let cand = match ext {
            Some(e) => format!("{base} {n}.{e}"),
            None => format!("{base} {n}"),
        };
        if !taken(&cand) {
            return cand;
        }
    }
    first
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
    ConfirmDelete { items: Vec<Item> },
    ConfirmEmptyTrash,
    /// Move to Trash left these locked items alone: move them anyway?
    ConfirmTrashLocked { conn: Conn, items: Vec<Item> },
    ConfirmRemoveServer { fav: Favorite },
    /// Other volumes are on the same drive: eject them too?
    ConfirmEject { volume: crate::volumes::Volume, others: Vec<crate::volumes::Volume> },
    ConfirmDeleteWorkspace { index: usize },
    CustomizeToolbar { items: Vec<String>, drag: Option<ToolbarDrag> },
    Conflict { kind: Kind, items: Vec<Item>, clashes: Vec<String>, src: Conn, src_dir: String, dest: Dest },
    Prompt { title: String, text: String, purpose: Prompt },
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
    /// `sub`: the folder the items are in, relative to the pane's ("" for the pane's own).
    MultiRename { rules: crate::rename::Rules, items: Vec<(String, bool)>, others: HashSet<String>, sub: String },
    QuickSelect { pattern: String },
    Settings { tab: u8, recording: Option<crate::actions::Action>, filter: String },
    SaveWorkspace { name: String },
    Update(crate::update::Release),
}

/// What a new window starts with.
pub enum WindowRequest {
    /// The home folder, like ⌘N.
    Fresh,
    /// One folder. For a server, `tab` has no connection yet: the new window makes its own.
    Folder { tab: Box<Pane>, select: Option<String> },
    Workspace(Workspace),
}

pub struct App {
    pub panes: Panes,
    pub active: usize,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub favorites: Vec<Favorite>,
    pub settings: Settings,
    settings_dirty: Option<Instant>,
    pub session_dirty: Option<Instant>,
    pub workspaces: Vec<Workspace>,
    /// The workspace this window opened or saved last; it names the window until another
    /// workspace is opened, it is deleted or every tab of the window is closed, however the
    /// tabs change meanwhile.
    pub workspace: Option<String>,
    /// Workspaces renamed in this window (old name, new name), for the other windows.
    pub workspace_renames: Vec<(String, String)>,
    /// The window title last sent to macOS.
    pub title_sent: String,
    /// What the filter box holds for each pane; the box shows the active pane's.
    pub filters: [String; 2],
    pub sync_browsing: bool,
    pub jobs: Vec<Job>,
    next_job: u64,
    next_token: u64,
    pub dialog: Option<Dialog>,
    /// Dialogs from finished background work, shown once `dialog` is closed.
    pub waiting_dialogs: std::collections::VecDeque<Dialog>,
    pub undo: Vec<UndoEntry>,
    pub redo: Vec<UndoEntry>,
    /// The disks and shares in the sidebar's Locations.
    pub devices: Vec<crate::volumes::Volume>,
    /// Where the volumes being ejected are mounted, with the one each goes with (or itself).
    pub ejecting: HashMap<String, String>,
    /// Volumes ejected from this window, for the tabs of the other windows.
    pub ejected: Vec<crate::volumes::Volume>,
    /// Computers found on the network whose address is being looked up, by name.
    pub resolving: HashSet<String>,
    devices_at: Option<Instant>,
    pub apps_cache: HashMap<String, Vec<crate::mac::AppInfo>>,
    /// App icons for the Open With menu, by app path; None while loading or when there's none.
    pub app_icons: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// Icons read on a background thread, waiting to become textures.
    app_icons_done: Arc<Mutex<Vec<(PathBuf, crate::mac::Thumb)>>>,
    /// The files in the Templates folder (File ▸ New Document).
    pub templates: crate::templates::Watch,
    /// The Quick Look panel: what it was asked to show, and for which tab.
    ql: Option<QuickLookState>,
    pub ctx: egui::Context,
    pub screenshot: Option<PathBuf>,
    pub frames: u64,
    pub shot_done: Arc<AtomicBool>,
    pub shot_sent: bool,
    pub keymap: crate::actions::Keymap,
    pub sidebar: crate::sidebar::Sidebar,
    pub closed: Vec<ClosedTab>,
    pub clip: Option<FileClip>,
    pub drag: Option<DragItems>,
    /// Remote items being downloaded so they can be dragged out to other apps.
    pub drag_prep: Option<crate::dragout::Prep>,
    /// Drop targets drawn this frame (the last one under the pointer wins).
    pub drop_targets: Vec<(egui::Rect, DropTarget)>,
    /// The drop target under the pointer in the last frame.
    pub drop_hover: Option<DropTarget>,
    pending_drops: Vec<PendingDrop>,
    /// `connections::closings` when undo steps were last looked through.
    closings_seen: u64,
    /// A tab being dragged: (pane, tab uid).
    pub tab_drag: Option<(usize, u64)>,
    /// Tabs drawn this frame: (pane, index, rect), and each pane's tab bar.
    pub tab_slots: Vec<(usize, usize, egui::Rect)>,
    pub tab_bars: Vec<(usize, egui::Rect)>,
    /// The pane under the pointer in the last frame.
    pub hover_pane: Option<usize>,
    pub marquee: Option<Marquee>,
    pub side_drag: Option<SideDrag>,
    /// Two-finger horizontal swipe so far, per pane, and whether it already went back/forward.
    pub swipe: [(f32, bool); 2],
    /// The last command run, to run a shortcut once when both the menu and the keyboard see it.
    last_fired: Option<(String, Instant)>,
    /// (system clipboard change count, it holds files)
    pb_files: std::cell::Cell<(isize, bool)>,
    pub menu: Option<crate::menu::NativeMenu>,
    pub ns_view: Option<usize>,
    pub glass_on: bool,
    pub file_icons: Option<egui::TextureHandle>,
    pub inline_edit: Option<InlineEdit>,
    pub pending_rename: Option<(usize, String, Instant)>,
    pub win_pos: Option<[f32; 2]>,
    pub win_size: [f32; 2],
    pub win_maximized: bool,
    /// A new window was asked for here; `AppHost` opens it.
    pub want_new_window: Option<WindowRequest>,
    /// A server to disconnect in every window, or (Some(None)) all of them; `AppHost` does it.
    pub want_disconnect: Option<Option<Favorite>>,
    pub want_close_window: bool,
    pub is_secondary: bool,
    pub managed_by_host: bool,
    pub shared_rev: u64,
    /// Check for Updates was chosen in this window; `AppHost` runs the check.
    pub want_update_check: bool,
    /// A check the person asked for is running (set by `AppHost` in every window).
    pub checking_updates: bool,
    /// A name or other text was being typed in the last frame.
    pub typing: bool,
}

/// Whether a tab shows a folder on a volume: on this Mac, or through an SMB server tab.
fn shows_volume(p: &Pane, volume: &crate::volumes::Volume) -> bool {
    !p.blank && !p.connecting() && path_on_volume(p, &p.path, volume)
}

/// Whether `path`, in the place a tab shows, is on a volume.
fn path_on_volume(p: &Pane, path: &str, volume: &crate::volumes::Volume) -> bool {
    if !p.is_remote() {
        return crate::volumes::is_inside(path, &volume.path);
    }
    let (Some(Protocol::Smb), Some(tab), Some(share)) = (p.protocol, &p.server, &volume.server) else { return false };
    share.is_smb()
        && !share.share.is_empty()
        && crate::volumes::same_host(&tab.host, &share.host)
        && path.trim_start_matches('/').split('/').next().is_some_and(|first| first.to_lowercase() == share.share.to_lowercase())
}

fn display_dir(p: &str) -> String {
    crate::ui::display_path(p)
}

/// How many items `check_cloud_folders` looks at in one folder before it gives up on it.
const CLOUD_CHECK_LIMIT: usize = 50_000;

/// The folders in a listing to look inside for cloud-only items: all but links. Those
/// showing the cloud are looked at again too (it may be one kept from before, see
/// `keep_clouds`); a cloud-only one is told by its flag, without being opened.
fn cloud_candidates(list: &[Entry]) -> Vec<String> {
    list.iter().filter(|e| e.is_dir && !e.link).map(|e| e.name.clone()).collect()
}

/// Folders in a new listing of a folder keep the cloud they had in `before` (the same
/// folder as listed before) until they are checked again, so a refresh doesn't flicker.
fn keep_clouds<'a>(before: impl Iterator<Item = &'a Entry>, list: &mut [Entry]) {
    let clouded: HashSet<&str> = before.filter(|e| e.is_dir && !e.link && e.not_downloaded).map(|e| e.leaf()).collect();
    for e in list.iter_mut().filter(|e| e.is_dir && !e.link && clouded.contains(e.name.as_str())) {
        e.not_downloaded = true;
    }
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
        let mut app = Self::with_ctx(cc.egui_ctx.clone(), screenshot);
        #[cfg(target_os = "macos")]
        if app.screenshot.is_none() {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = cc.window_handle() {
                if let RawWindowHandle::AppKit(h) = handle.as_raw() {
                    app.ns_view = Some(h.ns_view.as_ptr() as usize);
                    app.apply_theme(&cc.egui_ctx);
                    app.sync_liquid_glass();
                }
            }
        }
        app
    }

    pub fn with_ctx(ctx: egui::Context, screenshot: Option<PathBuf>) -> Self {
        Self::with_ctx_window(ctx, screenshot, true)
    }

    pub fn with_ctx_window(ctx: egui::Context, screenshot: Option<PathBuf>, init_global: bool) -> Self {
        let (tx, rx) = channel();
        let home = home_path();
        let right = if std::path::Path::new("/Applications").exists() { "/Applications".to_string() } else { home.clone() };
        let mut favorites = favorites::load();
        favorites.sort_by_key(|f| f.id);
        let mut settings = Settings::load();
        if settings.visible_columns.is_empty() {
            settings.visible_columns = settings::ListColumn::default_visible();
        }
        if init_global {
            crate::theme::set_active(settings.theme);
            crate::ui::style(&ctx);
        }
        let keymap = crate::actions::Keymap::new(&settings.shortcuts);
        let sidebar = crate::sidebar::Sidebar::load(&favorites, &settings.collapsed_groups);
        let default_group_by = settings.default_group_by;
        let mut p0 = Pane::local(home.clone());
        let mut p1 = Pane::local(right.clone());
        p0.group_by = default_group_by;
        p1.group_by = default_group_by;
        let mut app = App {
            panes: Panes {
                sides: [
                    Side { tabs: vec![p0], cur: 0 },
                    Side { tabs: vec![p1], cur: 0 },
                ],
            },
            active: 0,
            tx,
            rx,
            favorites,
            settings,
            settings_dirty: None,
            session_dirty: None,
            workspaces: settings::load_workspaces(),
            workspace: None,
            workspace_renames: Vec::new(),
            title_sent: String::new(),
            filters: Default::default(),
            sync_browsing: false,
            jobs: Vec::new(),
            next_job: 1,
            next_token: 1,
            dialog: None,
            waiting_dialogs: Default::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            devices: Vec::new(),
            ejecting: HashMap::new(),
            ejected: Vec::new(),
            resolving: HashSet::new(),
            devices_at: None,
            apps_cache: HashMap::new(),
            app_icons: HashMap::new(),
            app_icons_done: Arc::new(Mutex::new(Vec::new())),
            templates: crate::templates::Watch::new(crate::templates::dir()),
            ql: None,
            ctx,
            screenshot,
            frames: 0,
            shot_done: Arc::new(AtomicBool::new(false)),
            shot_sent: false,
            keymap,
            sidebar,
            closed: Vec::new(),
            clip: None,
            drag: None,
            drag_prep: None,
            drop_targets: Vec::new(),
            pending_drops: Vec::new(),
            closings_seen: 0,
            drop_hover: None,
            tab_drag: None,
            tab_slots: Vec::new(),
            tab_bars: Vec::new(),
            hover_pane: None,
            marquee: None,
            side_drag: None,
            swipe: [(0.0, false); 2],
            last_fired: None,
            pb_files: std::cell::Cell::new((-1, false)),
            menu: None,
            ns_view: None,
            glass_on: false,
            file_icons: None,
            inline_edit: None,
            pending_rename: None,
            win_pos: None,
            win_size: [1240.0, 760.0],
            win_maximized: false,
            want_new_window: None,
            want_disconnect: None,
            want_close_window: false,
            is_secondary: !init_global,
            managed_by_host: false,
            shared_rev: 0,
            want_update_check: false,
            checking_updates: false,
            typing: false,
        };
        if init_global && app.screenshot.is_none() {
            crate::mac::watch_navigation(app.ctx.clone());
        }
        if init_global {
            app.menu = crate::menu::NativeMenu::new(&app);
        }
        let restored = if init_global && app.screenshot.is_none() && app.settings.reopen_last_tabs {
            if let Some(sess) = settings::load_session() {
                app.closed = sess
                    .closed
                    .iter()
                    .map(|c| ClosedTab { side: c.side, server: c.server.clone(), path: c.path.clone(), view: c.view, pinned: c.pinned })
                    .collect();
                let wins = sess.window_list();
                if let Some(w) = wins.first() {
                    app.apply_window_session(w);
                    !w.sides[0].is_empty() || !w.sides[1].is_empty()
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        if !restored {
            app.navigate(0, home, false, None);
            app.navigate(1, right, false, None);
        }
        app
    }

    pub fn token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    pub fn settings_changed(&mut self) {
        // screenshot runs leave the person's settings alone
        if self.screenshot.is_some() {
            return;
        }
        self.settings_dirty.get_or_insert_with(Instant::now);
        self.shared_rev += 1;
    }

    pub fn session_changed(&mut self) {
        if self.screenshot.is_some() {
            return;
        }
        self.session_dirty.get_or_insert_with(Instant::now);
    }

    pub fn window_session(&self) -> WindowSession {
        let ws = self.current_workspace(String::new());
        WindowSession {
            sides: ws.sides,
            current: ws.current,
            active: ws.active,
            pos: self.win_pos,
            size: Some(self.win_size),
            maximized: self.win_maximized,
            workspace: self.workspace.clone(),
        }
    }

    pub fn apply_window_session(&mut self, w: &WindowSession) {
        self.win_pos = w.pos;
        if let Some(sz) = w.size {
            if sz[0] >= 200.0 && sz[1] >= 200.0 {
                self.win_size = sz;
            }
        }
        self.win_maximized = w.maximized;
        if !w.sides[0].is_empty() || !w.sides[1].is_empty() {
            let ws = Workspace { name: String::new(), sides: w.sides.clone(), current: w.current, active: w.active };
            self.open_workspace(&ws);
            self.workspace = w.workspace.clone();
        }
    }

    pub fn save_session(&self) {
        if self.screenshot.is_some() {
            return;
        }
        let w = self.window_session();
        let closed = self
            .closed
            .iter()
            .map(|c| SavedClosedTab { side: c.side, server: c.server.clone(), path: c.path.clone(), view: c.view, pinned: c.pinned })
            .collect();
        settings::save_session(&Session {
            sides: w.sides.clone(),
            current: w.current,
            active: w.active,
            closed,
            windows: vec![w],
        });
    }

    pub fn apply_theme(&self, ctx: &egui::Context) {
        crate::theme::set_active(self.settings.theme);
        crate::ui::apply_visuals(ctx, self.settings.theme);
        #[cfg(target_os = "macos")]
        if self.screenshot.is_none() {
            crate::mac::apply_appearance_all(self.settings.theme.is_dark());
            if let Some(ptr) = self.ns_view {
                crate::mac::apply_appearance(ptr as *mut std::ffi::c_void, self.settings.theme.is_dark());
            }
        }
    }

    pub fn sync_liquid_glass(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(ptr) = self.ns_view {
            self.glass_on = crate::mac::apply_liquid_glass(ptr as *mut std::ffi::c_void, self.settings.liquid_glass);
            return;
        }
        self.glass_on = false;
    }

    pub fn glass_active(&self) -> bool {
        self.glass_on
    }

    pub fn resort_all(&mut self) {
        let ff = self.settings.folders_first;
        for side in &mut self.panes.sides {
            for t in &mut side.tabs {
                t.sort_entries(ff);
            }
        }
    }

    /// Runs a command once, even when the menu bar and the keyboard both report its shortcut.
    pub fn fire(&mut self, action: Action) {
        if self.once(action.name()) {
            self.run_action(action);
        }
    }

    pub fn once(&mut self, key: String) -> bool {
        if let Some((k, t)) = &self.last_fired {
            if *k == key && t.elapsed() < Duration::from_millis(150) {
                return false;
            }
        }
        self.last_fired = Some((key, Instant::now()));
        true
    }

    pub fn shortcut(&self, a: Action) -> String {
        self.keymap.shortcut(a)
    }

    pub fn save_sidebar(&mut self) {
        if self.screenshot.is_none() {
            self.sidebar.save();
            self.shared_rev += 1;
        }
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
        if p.blank || p.placeholder {
            return;
        }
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
            // a refresh: the column view lists again too, and every cloud check starts over
            // (on_listed, on_sub_listed and want_column start what still shows)
            p.cols.clear();
            p.cloud_checked.clear();
            p.stop_cloud_checks_where(|_| true);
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
        if self.inline_edit.as_ref().map(|e| e.side == self.active).unwrap_or(false) {
            self.inline_edit = None;
        }
        self.pending_rename = None;
        self.session_changed();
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

    /// Shows a folder on this Mac in a pane: in its tab when that tab is on this Mac, else
    /// in a new tab (a server tab is never replaced).
    pub fn go_local(&mut self, side: usize, path: String) {
        self.active = side;
        if self.panes[side].blank {
            self.panes[side].blank = false;
            self.navigate(side, path, false, None);
        } else if self.panes[side].is_remote() || self.panes[side].placeholder {
            self.open_local_tab(side, path);
        } else {
            self.navigate(side, path, true, None);
        }
    }

    pub fn open_local_tab(&mut self, side: usize, path: String) {
        self.open_local_tab_selecting(side, path, None);
    }

    fn open_local_tab_selecting(&mut self, side: usize, path: String, select: Option<String>) {
        let mut t = Pane::local(path.clone());
        t.view = self.panes[side].view;
        let uid = self.add_tab(side, t);
        self.navigate_uid(uid, path, false, select, false);
    }

    /// Gives a tab a new connection; the old one is set aside when no other tab uses it.
    fn set_conn(&mut self, uid: u64, conn: Conn, on_server: bool) {
        let Some(p) = self.panes.by_uid(uid) else { return };
        p.on_server = on_server;
        let old = std::mem::replace(&mut p.conn, conn);
        self.release(old);
    }

    /// Sets aside a connection no tab uses any more (it stays open, see `connections`), and
    /// forgets undo steps that need it: another window may take it over.
    fn release(&mut self, conn: Conn) {
        if self.panes.uses(&conn) {
            return;
        }
        self.forget_undo(&conn);
        connections::set_aside(&conn);
    }

    fn forget_undo(&mut self, conn: &Conn) {
        let keep = |e: &UndoEntry| !e.undo.iter().chain(e.redo.iter()).any(|op| op.uses(conn));
        self.undo.retain(keep);
        self.redo.retain(keep);
    }

    /// Forgets what would connect a disconnected server again: undoing, and pasting from it.
    pub fn forget(&mut self, conn: &Conn) {
        self.forget_undo(conn);
        if self.clip.as_ref().is_some_and(|c| Arc::ptr_eq(&c.conn, conn)) {
            self.clip = None;
        }
    }

    /// A connection that came for a window which is gone stays open.
    fn keep_answer(msg: &Msg) {
        if let Msg::Connected { uid, result: Ok((conn, _)), .. } = msg {
            if connections::cancelled(*uid) {
                connections::close(conn);
            } else {
                connections::set_aside(conn);
            }
        }
    }

    /// The window goes away: its background work stops, its servers stay connected.
    pub fn put_away(&mut self) {
        self.panes.stop_background();
        // answers still to come find the receiver gone (see `connect_uid`)
        let rx = std::mem::replace(&mut self.rx, channel().1);
        for msg in rx.try_iter() {
            Self::keep_answer(&msg);
        }
        drop(rx);
        for p in self.panes.all() {
            connections::set_aside(&p.conn);
        }
    }

    /// Takes this window's tabs off a server, or (None) off every server.
    pub fn leave_servers(&mut self, server: Option<&Favorite>) {
        let leaves = |p: &Pane| p.is_remote() && p.server.as_ref().is_some_and(|s| server.is_none_or(|gone| connections::same_server(s, gone)));
        let uids: Vec<u64> = self.panes.all().filter(|p| leaves(p)).map(|p| p.uid).collect();
        for uid in uids {
            self.disconnect_tab(uid);
        }
        self.drop_no_more_on(server);
    }

    /// Drops still waiting for a server, or (None) for any, are called off, and don't leave
    /// it connected.
    fn drop_no_more_on(&mut self, server: Option<&Favorite>) {
        for d in &mut self.pending_drops {
            if d.server.as_ref().is_some_and(|s| server.is_none_or(|gone| connections::same_server(s, gone))) {
                connections::cancel(d.uid);
                d.drag = None;
                self.jobs.retain(|j| j.id != d.job);
            }
        }
    }

    /// The window is closed: what was dropped on the sidebar and hasn't started yet won't.
    pub fn call_off_drops(&mut self) {
        for d in &mut self.pending_drops {
            d.drag = None;
            self.jobs.retain(|j| j.id != d.job);
        }
    }

    /// Takes a tab off its server, which is disconnected unless another tab still shows it.
    pub fn disconnect(&mut self, side: usize) {
        let server = self.panes[side].server.clone();
        self.disconnect_tab(self.panes[side].uid);
        // what closed tabs left open on it goes too
        if let Some(server) = server {
            self.drop_no_more_on(Some(&server));
            for conn in connections::close_idle(&server) {
                self.forget(&conn);
            }
        }
    }

    fn disconnect_tab(&mut self, uid: u64) {
        let home = home_path();
        let Some(p) = self.panes.by_uid(uid) else { return };
        if p.connecting() {
            connections::cancel(uid);
        }
        p.stop_background();
        p.size_cancel = Arc::new(AtomicBool::new(false));
        p.sizes.clear();
        p.sizing.clear();
        p.entries.clear();
        p.selected.clear();
        p.secret.clear();
        p.placeholder = false;
        p.on_server = false;
        let old = std::mem::replace(&mut p.conn, local_conn());
        p.protocol = None;
        p.server = None;
        p.home = home.clone();
        p.title = "This Mac".into();
        p.back.clear();
        p.fwd.clear();
        p.error = None;
        p.cols.clear();
        p.fold_all();
        p.path = home.clone();
        if !self.panes.uses(&old) {
            self.forget(&old);
            connections::close(&old);
        }
        self.navigate_uid(uid, home, false, None, false);
    }

    /// Connects in a new tab (never in place of an open one). Returns the new tab.
    pub fn connect(&mut self, side: usize, fav: Favorite) -> u64 {
        self.connect_new_tab(side, fav, None)
    }

    pub fn connect_new_tab(&mut self, side: usize, fav: Favorite, goto: Option<String>) -> u64 {
        let mut p = Pane::local(home_path());
        p.title = fav.display_name();
        p.protocol = Some(fav.protocol);
        let mut server = fav.clone();
        server.password.clear();
        p.server = Some(server);
        p.placeholder = true;
        p.view = self.panes[side].view;
        let uid = self.add_tab(side, p);
        self.connect_uid(uid, fav, goto);
        uid
    }

    pub fn connect_uid(&mut self, uid: u64, mut fav: Favorite, goto: Option<String>) {
        let Some(p) = self.panes.by_uid(uid) else { return };
        p.seq += 1;
        p.loading = Some(format!("Connecting to {}…", fav.display_name()));
        p.error = None;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = connections::open(&mut fav);
            if let Err(unsent) = tx.send(Msg::Connected { uid, result, fav, goto }) {
                // the window was closed meanwhile
                Self::keep_answer(&unsent.0);
            }
            ctx.request_repaint();
        });
    }

    // -------------------------------------------------------------- tabs

    /// Adds a tab after the current one (or in place of the empty panel) and shows it.
    pub fn add_tab(&mut self, side: usize, mut pane: Pane) -> u64 {
        if pane.group_by == GroupBy::None {
            pane.group_by = self.settings.default_group_by;
        }
        let uid = pane.uid;
        let s = &mut self.panes.sides[side];
        if s.tabs.len() == 1 && s.tabs[0].blank {
            s.tabs[0] = pane;
            s.cur = 0;
        } else {
            s.tabs.insert(s.cur + 1, pane);
            s.cur += 1;
        }
        self.active = side;
        self.session_changed();
        uid
    }

    pub fn new_tab(&mut self, side: usize) {
        let src = &self.panes[side];
        let t = if src.blank || src.placeholder { Pane::local(home_path()) } else { src.twin() };
        let (uid, path) = (t.uid, t.path.clone());
        self.add_tab(side, t);
        self.navigate_uid(uid, path, false, None, false);
    }

    fn remember_closed(&mut self, side: usize, p: &Pane) {
        if p.blank || p.placeholder {
            return;
        }
        self.closed.push(ClosedTab { side, server: p.server.clone(), path: p.path.clone(), view: p.view, pinned: p.pinned });
        if self.closed.len() > 30 {
            self.closed.remove(0);
        }
    }

    /// Closes a tab; closing the last one leaves an empty panel.
    pub fn close_tab(&mut self, side: usize, index: usize) {
        self.close_tab_inner(side, index, true);
    }

    fn close_tab_inner(&mut self, side: usize, index: usize, remember: bool) {
        let s = &mut self.panes.sides[side];
        if index >= s.tabs.len() || s.tabs[index].blank {
            return;
        }
        let gone = s.tabs.remove(index);
        if s.tabs.is_empty() {
            s.tabs.push(Pane::blank());
            s.cur = 0;
        } else if s.cur > index || s.cur >= s.tabs.len() {
            s.cur = s.cur.saturating_sub(1);
        }
        if remember {
            self.remember_closed(side, &gone);
        }
        gone.stop_background();
        self.release(gone.conn);
        self.refresh(side);
        self.forget_workspace_if_empty();
        self.session_changed();
    }

    /// Whether the window shows no tab: every pane is empty, or in Single Pane mode the one
    /// on screen is (the hidden pane's tabs don't count).
    pub fn no_tabs_open(&self) -> bool {
        let empty = |side: usize| self.panes.sides[side].tabs.iter().all(|t| t.blank);
        if self.settings.single_pane {
            return empty(self.active);
        }
        empty(0) && empty(1)
    }

    /// A window whose last tab closed no longer holds its workspace, so it is named after
    /// its tabs again.
    fn forget_workspace_if_empty(&mut self) {
        if self.workspace.is_some() && self.no_tabs_open() {
            self.workspace = None;
        }
    }

    /// Moves a tab to position `at` of pane `to` (counted before the move); a pane left
    /// without tabs becomes empty.
    pub fn move_tab(&mut self, from: usize, index: usize, to: usize, at: usize) {
        if index >= self.panes.sides[from].tabs.len() || self.panes.sides[from].tabs[index].blank {
            return;
        }
        // pinned tabs stay together at the front: a tab lands within its own block
        let fit = |tabs: &[Pane], pinned: bool, at: usize| {
            let n = tabs.iter().filter(|t| t.pinned && !t.blank).count();
            if pinned { at.min(n) } else { at.clamp(n, tabs.len()) }
        };
        if from == to {
            let s = &mut self.panes.sides[from];
            let t = s.tabs.remove(index);
            let at = fit(&s.tabs, t.pinned, if index < at { at - 1 } else { at });
            let was_cur = s.cur == index;
            s.tabs.insert(at, t);
            s.cur = at;
            self.active = to;
            if !was_cur {
                self.refresh(to);
            }
            self.session_changed();
            return;
        }
        let s = &mut self.panes.sides[from];
        let t = s.tabs.remove(index);
        if s.tabs.is_empty() {
            s.tabs.push(Pane::blank());
            s.cur = 0;
        } else if s.cur > index || s.cur >= s.tabs.len() {
            s.cur = s.cur.saturating_sub(1);
        }
        let d = &mut self.panes.sides[to];
        if d.tabs.len() == 1 && d.tabs[0].blank {
            d.tabs[0] = t;
            d.cur = 0;
        } else {
            let at = fit(&d.tabs, t.pinned, at);
            d.tabs.insert(at, t);
            d.cur = at;
        }
        self.active = to;
        self.refresh(from);
        self.refresh(to);
        self.session_changed();
    }

    /// Closes every tab of a pane, pinned ones too, leaving an empty panel.
    pub fn close_all_tabs(&mut self, side: usize) {
        let old = std::mem::replace(&mut self.panes.sides[side], Side { tabs: vec![Pane::blank()], cur: 0 });
        for t in old.tabs {
            self.remember_closed(side, &t);
            t.stop_background();
            self.release(t.conn);
        }
        self.forget_workspace_if_empty();
        self.session_changed();
    }

    /// Opens the last closed tab again, where it was.
    pub fn reopen_tab(&mut self) {
        if let Some(last) = self.closed.len().checked_sub(1) {
            self.reopen_closed_at(last);
        }
    }

    /// Opens a specific entry from the closed-tab stack again.
    pub fn reopen_closed_at(&mut self, index: usize) {
        if index >= self.closed.len() {
            return;
        }
        let c = self.closed.remove(index);
        let side = c.side.min(1);
        match c.server {
            None => {
                let mut t = Pane::local(c.path.clone());
                t.view = c.view;
                t.pinned = c.pinned;
                let uid = self.add_tab(side, t);
                self.navigate_uid(uid, c.path, false, None, false);
            }
            Some(f) => {
                // share a connection to the same server when a tab still has one
                let same = |g: &Favorite| g.protocol == f.protocol && g.host == f.host && g.port == f.port && g.username == f.username;
                let open = self.panes.all().find(|p| !p.placeholder && p.server.as_ref().map(same).unwrap_or(false)).map(|p| p.twin());
                match open {
                    Some(mut t) => {
                        t.path = c.path.clone();
                        t.entries.clear();
                        t.view = c.view;
                        t.pinned = c.pinned;
                        let uid = self.add_tab(side, t);
                        self.navigate_uid(uid, c.path, false, None, false);
                    }
                    None => {
                        let mut f = f.clone();
                        f.password = favorites::load_password(&f);
                        let uid = self.connect_new_tab(side, f, Some(c.path));
                        if let Some(p) = self.panes.by_uid(uid) {
                            p.view = c.view;
                            p.pinned = c.pinned;
                        }
                    }
                }
            }
        }
        self.session_changed();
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
        self.session_changed();
    }

    pub fn select_tab(&mut self, side: usize, index: usize) {
        if index < self.panes.sides[side].tabs.len() && index != self.panes.sides[side].cur {
            self.panes.sides[side].cur = index;
            self.refresh(side);
        }
        self.active = side;
        self.session_changed();
    }

    pub fn close_other_tabs(&mut self, side: usize, keep: usize) {
        let s = &mut self.panes.sides[side];
        let Some(keep_uid) = s.tabs.get(keep).map(|t| t.uid) else { return };
        let all = std::mem::take(&mut s.tabs);
        let mut gone = Vec::new();
        for t in all {
            if t.uid == keep_uid || t.pinned {
                s.tabs.push(t);
            } else {
                gone.push(t);
            }
        }
        s.cur = s.tabs.iter().position(|t| t.uid == keep_uid).unwrap_or(0);
        for t in gone {
            self.remember_closed(side, &t);
            t.stop_background();
            self.release(t.conn);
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

    /// The ✕ of a line in the bottom bar.
    pub fn stop_job(&mut self, id: u64) {
        if let Some(d) = self.pending_drops.iter_mut().find(|d| d.job == id) {
            // nothing has started: the server may still answer, and then stays connected
            d.drag = None;
            self.jobs.retain(|j| j.id != id);
        } else if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Shows a dialog now, or after the one that is open (and those already waiting) (work that ends in the background
    /// shouldn't throw away what the person is typing).
    pub fn show_dialog(&mut self, d: Dialog) {
        if self.dialog.is_none() && self.waiting_dialogs.is_empty() {
            self.dialog = Some(d);
        } else {
            self.waiting_dialogs.push_back(d);
        }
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

    /// The folder a pane shows, as a place to copy to.
    pub fn pane_dest(&self, side: usize) -> Dest {
        let p = &self.panes[side];
        Dest { conn: p.conn.clone(), dir: p.path.clone(), title: p.title.clone(), local: !p.is_remote() }
    }

    pub fn start_transfer_to(&mut self, kind: Kind, src: Conn, src_dir: String, items: Vec<Item>, dest: Dest, policy: Policy) {
        if items.is_empty() {
            return;
        }
        // disconnected while a question was on screen, or while a drop waited
        if connections::was_closed(&src) || connections::was_closed(&dest.conn) {
            self.show_dialog(Dialog::Message("The server was disconnected, so nothing was copied or moved.".into()));
            return;
        }
        let what = Self::what(&items);
        let verb = if kind == Kind::Copy { "Copying" } else { "Moving" };
        let place = if dest.local { display_dir(&dest.dir) } else { dest.title.clone() };
        let title = format!("{verb} {what} to {place}");
        let label = format!("{} of {what}", if kind == Kind::Copy { "Copy" } else { "Move" });
        let dst = dest.conn.clone();
        let record = Record::Transfer {
            kind,
            src: src.clone(),
            src_dir,
            dst: dst.clone(),
            dst_dir: dest.dir.clone(),
            dst_local: dest.local,
            dst_title: dest.title.clone(),
            items: items.clone(),
            label,
        };
        self.run(title, Work::Transfer { kind, src, dst, dst_dir: dest.dir, items, policy }, false, Some(record), None);
    }

    /// Copies or moves items to a folder, asking first about names that exist there when the
    /// setting says so. `known` lists the destination's names when they are already known;
    /// otherwise the job reads the folder itself (never this thread, which a slow server or
    /// a busy connection would freeze) and comes back to ask when names clash.
    pub fn transfer_items(&mut self, kind: Kind, src: Conn, src_dir: String, src_local: bool, items: Vec<Item>, dest: Dest, known: Option<Vec<String>>) {
        if items.is_empty() {
            return;
        }
        let same_place = Arc::ptr_eq(&src, &dest.conn) || (src_local && dest.local);
        let local = src_local && dest.local;
        let in_dest = |i: &Item| vfs::parent(&i.path).is_some_and(|d| vfs::same_dir(&d, &dest.dir, local));
        let same_folder = same_place && items.iter().all(in_dest);
        if same_folder && kind == Kind::Move {
            return;
        }
        // items from several (unfolded) folders: those already there stay put
        let mut items = items;
        if same_place && kind == Kind::Move {
            items.retain(|i| !in_dest(i));
        }
        // two items of one name (from different folders) would land on each other
        // (ignoring case: the Mac's disks usually do)
        let mut seen = HashSet::new();
        if let Some(i) = items.iter().find(|i| !seen.insert(i.dst_name().to_lowercase())) {
            self.show_dialog(Dialog::Message(format!("More than one of the items is called “{}”, so they can't go into one folder together.", i.dst_name())));
            return;
        }
        // a folder can't go inside itself (two connections to one server are checked by the job)
        if same_place && items.iter().any(|i| i.is_dir && vfs::is_within(&dest.dir, &i.path, src_local && dest.local)) {
            self.show_dialog(Dialog::Message("A folder can't be copied or moved into itself.".into()));
            return;
        }
        let policy = self.settings.policy;
        if policy == Policy::Ask && !same_folder {
            // between two connections only the job can tell whether they reach the same
            // files (two tabs on one server, a share mounted here), so it does the asking
            let Some(names) = known.filter(|_| same_place) else {
                self.start_transfer_to(kind, src, src_dir, items, dest, Policy::Ask);
                return;
            };
            // names spelled differently can be one name there (“Report.txt” and “report.txt”
            // where case is ignored, accents stored two ways): only the job can ask the disk
            // (never this thread), so when that could be, it does the asking for all of them
            // (a question about some names would let the answer replace the others unasked)
            let maybe = |i: &Item| {
                let n = i.dst_name();
                !n.is_ascii() || names.iter().any(|x| x != n && x.to_lowercase() == n.to_lowercase())
            };
            if items.iter().any(maybe) {
                self.start_transfer_to(kind, src, src_dir, items, dest, Policy::Ask);
                return;
            }
            let clashes: Vec<String> = items.iter().filter(|i| names.iter().any(|n| *n == i.dst_name())).map(|i| i.name.clone()).collect();
            if !clashes.is_empty() {
                self.dialog = Some(Dialog::Conflict { kind, items, clashes, src, src_dir, dest });
                return;
            }
        }
        self.start_transfer_to(kind, src, src_dir, items, dest, policy);
    }

    /// Copy or move the active pane's selection to the other pane's folder.
    pub fn transfer(&mut self, kind: Kind) {
        let src = self.active;
        let items = self.panes[src].selected_items();
        if items.is_empty() {
            return;
        }
        if self.panes[1 - src].blank {
            self.dialog = Some(Dialog::Message("The other pane has no tab open. Open one (⌘T there) to copy or move into it.".into()));
            return;
        }
        let p = &self.panes[src];
        let (conn, dir, local) = (p.conn.clone(), items_dir(&items, &p.path), !p.is_remote());
        let known = Some(self.panes[1 - src].own_names());
        let dest = self.pane_dest(1 - src);
        self.transfer_items(kind, conn, dir, local, items, dest, known);
    }

    /// Files from this Mac (dropped from Finder, or pasted) are copied into a pane's folder.
    pub fn copy_local_files_to(&mut self, side: usize, files: Vec<PathBuf>, ask: bool) {
        if self.panes[side].blank {
            return;
        }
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
        let src_dir = vfs::parent(&items[0].path).unwrap_or_default();
        let dest = self.pane_dest(side);
        if ask {
            let known = Some(self.panes[side].entries.iter().map(|e| e.name.clone()).collect());
            self.transfer_items(Kind::Copy, local_conn(), src_dir, true, items, dest, known);
        } else {
            let policy = if self.settings.policy == Policy::Ask { Policy::Rename } else { self.settings.policy };
            self.start_transfer_to(Kind::Copy, local_conn(), src_dir, items, dest, policy);
        }
    }

    /// Files dropped from Finder are copied into the pane under the pointer (or the active one).
    pub fn upload_dropped(&mut self, side: usize, files: Vec<PathBuf>) {
        self.copy_local_files_to(side, files, false);
    }

    // -------------------------------------------------------------- clipboard

    /// ⌘C / ⌘X: remembers the selection; on this Mac also puts it on the system clipboard,
    /// so Finder can paste it.
    pub fn copy_items(&mut self, cut: bool) {
        let a = self.active;
        let p = &self.panes[a];
        let items = p.target_items();
        if items.is_empty() {
            return;
        }
        let paths: Vec<String> = items.iter().map(|i| i.path.clone()).collect();
        let mut pb_count = crate::mac::pasteboard_change_count();
        let token = self.token();
        let p = &self.panes[a];
        if let Some(local) = p.local_paths_now(&paths) {
            pb_count = crate::mac::pasteboard_write_files(&local);
        } else if p.local_like() && !p.connecting() {
            // a mounted share: the connection knows where, and a job may be using it, so
            // it is asked on another thread and the clipboard is filled when it answers
            let (conn, tx, ctx) = (p.conn.clone(), self.tx.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let found: Option<Vec<PathBuf>> = {
                    let mut c = lock(&conn);
                    paths.iter().map(|x| c.local_path(x)).collect()
                };
                if let Some(paths) = found {
                    let _ = tx.send(Msg::ClipPaths { token, paths });
                    ctx.request_repaint();
                }
            });
        }
        self.clip = Some(FileClip { conn: p.conn.clone(), dir: items_dir(&items, &p.path), items, cut, local: !p.is_remote(), pb_count, token });
    }

    /// Whether ⌘V has something to paste (cheap: the system clipboard is read only when it changed).
    pub fn can_paste(&self) -> bool {
        if self.clip.is_some() {
            return true;
        }
        let n = crate::mac::pasteboard_change_count();
        let (seen, has) = self.pb_files.get();
        if seen == n {
            return has;
        }
        let has = !crate::mac::pasteboard_read_files().is_empty();
        self.pb_files.set((n, has));
        has
    }

    /// ⌘V: items copied here, or files copied in Finder, go into the pane's folder.
    pub fn paste(&mut self, side: usize) {
        if self.panes[side].blank {
            return;
        }
        let ours = self.clip.as_ref().map(|c| c.pb_count == crate::mac::pasteboard_change_count()).unwrap_or(false);
        if !ours {
            let files = crate::mac::pasteboard_read_files();
            if !files.is_empty() {
                self.clip = None;
                self.copy_local_files_to(side, files, true);
                return;
            }
        }
        let Some(c) = self.clip.take() else { return };
        let kind = if c.cut { Kind::Move } else { Kind::Copy };
        let known = Some(self.panes[side].entries.iter().map(|e| e.name.clone()).collect());
        let dest = self.pane_dest(side);
        let (conn, dir, local, items, cut) = (c.conn.clone(), c.dir.clone(), c.local, c.items.clone(), c.cut);
        if !cut {
            self.clip = Some(c);
        }
        self.transfer_items(kind, conn, dir, local, items, dest, known);
    }

    // -------------------------------------------------------------- drag and drop

    /// Starts dragging the selection of a pane (or `name` alone when it isn't selected).
    pub fn start_drag(&mut self, side: usize, name: &str) {
        let p = &mut self.panes[side];
        if !p.selected.contains(name) {
            p.select_only(name);
            p.scroll_to_cursor = false;
        }
        let items = p.selected_items();
        if items.is_empty() {
            return;
        }
        self.active = side;
        self.drag = Some(DragItems { side, conn: p.conn.clone(), dir: items_dir(&items, &p.path), items, local: !p.is_remote() });
    }

    /// Drops what is being dragged. Within one disk it moves (⌥ copies); elsewhere it copies (⌘ moves).
    pub fn finish_drag(&mut self, target: Option<DropTarget>, mods: egui::Modifiers) {
        let Some(d) = self.drag.take() else { return };
        let Some(target) = target else { return };
        let (side, dir) = match &target {
            DropTarget::Folder { side, path } => (*side, path.clone()),
            DropTarget::Pane(side) => (*side, self.panes[*side].path.clone()),
            DropTarget::Sidebar { group, index } => {
                let items = self.sidebar_items_for(d.side, &d.items);
                if items.is_empty() {
                    self.dialog = Some(Dialog::Message("Only folders can be added to the sidebar.".into()));
                } else {
                    self.sidebar.insert(*group, *index, items);
                    self.save_sidebar();
                }
                return;
            }
            DropTarget::SidebarItem(item) => {
                self.drop_on_sidebar_item(d, item, mods);
                return;
            }
        };
        if self.panes[side].blank {
            return;
        }
        let p = &self.panes[side];
        let dest = Dest { conn: p.conn.clone(), dir, title: p.title.clone(), local: !p.is_remote() };
        let shown = matches!(target, DropTarget::Pane(_));
        let known = shown.then(|| p.entries.iter().map(|e| e.name.clone()).collect());
        self.drop_items(d, dest, !shown, known, mods);
    }

    /// Copies or moves dragged items to `dest`: a folder they were dropped `onto`, or the one
    /// a pane shows.
    fn drop_items(&mut self, d: DragItems, dest: Dest, onto: bool, known: Option<Vec<String>>, mods: egui::Modifiers) {
        let dir = &dest.dir;
        let same_place = Arc::ptr_eq(&d.conn, &dest.conn) || (d.local && dest.local);
        // dropped where they came from: nothing to do (with Option held, Finder makes copies)
        let local = d.local && dest.local;
        if same_place && d.items.iter().all(|i| vfs::parent(&i.path).is_some_and(|up| vfs::same_dir(&up, dir, local))) && !mods.alt {
            return;
        }
        // dropped onto one of the dragged folders itself: cancel
        if same_place && onto && d.items.iter().any(|i| i.path == *dir) {
            return;
        }
        let same_disk = same_place
            && (!d.local || crate::mac::device_of(std::path::Path::new(&d.dir)) == crate::mac::device_of(std::path::Path::new(dir)));
        let kind = if same_disk {
            if mods.alt { Kind::Copy } else { Kind::Move }
        } else if mods.command {
            Kind::Move
        } else {
            Kind::Copy
        };
        self.transfer_items(kind, d.conn, d.dir, d.local, d.items, dest, known);
    }

    /// Drops items into the folder a sidebar row stands for (a server: the folder it opens
    /// in). A server no tab here shows is connected first, without a tab. The place is asked
    /// on another thread, as a server or a sleeping share can take long to answer.
    fn drop_on_sidebar_item(&mut self, d: DragItems, item: &crate::sidebar::Item, mods: egui::Modifiers) {
        use crate::sidebar::Item as S;
        let (fav, path) = match item {
            S::Folder { path, .. } => (None, Some(path.clone())),
            S::Server { fav } => (Some(*fav), None),
            S::Remote { fav, path, .. } => (Some(*fav), Some(path.clone())),
        };
        let server = fav.and_then(|id| self.favorites.iter().find(|f| f.id == id).cloned());
        if fav.is_some() && server.is_none() {
            return;
        }
        let title = server.as_ref().map(|s| s.display_name()).unwrap_or_else(|| "This Mac".into());
        let opens_shares = |s: &Favorite| s.protocol == Protocol::Smb && path.as_ref().unwrap_or(&s.path).trim().trim_matches('/').is_empty();
        if server.as_ref().is_some_and(opens_shares) {
            self.show_dialog(Dialog::Message(format!("“{title}” shows its shares, and files can't go beside them. Drop them on a folder in one of the shares.")));
            return;
        }
        // a tab's connection, best the one the items come from (there a move is a rename)
        let conn = match &server {
            None => Some(local_conn()),
            Some(server) => {
                let same = if path.is_some() { connections::same_files } else { connections::same_start };
                let reaches = |p: &&Pane| p.on_server && p.server.as_ref().is_some_and(|s| same(s, server));
                self.panes.all().filter(reaches).max_by_key(|p| Arc::ptr_eq(&p.conn, &d.conn)).map(|p| p.conn.clone())
            }
        };
        let place = match (&server, &path) {
            (None, Some(path)) => display_dir(path),
            _ => title.clone(),
        };
        // usually over at once: shown only when it takes a while
        let (job, _) = self.add_job(format!("Dropping {} on {place}", Self::what(&d.items)), conn.is_some(), None, None);
        if let Some(j) = self.jobs.last_mut() {
            j.current = if conn.is_some() { "Waiting for an answer…".into() } else { format!("Connecting to {title}…") };
        }
        let uid = next_uid();
        self.pending_drops.push(PendingDrop { job, uid, server: server.clone(), title, mods, drag: Some(d) });
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let found = match (conn, server) {
                (Some(conn), None) => {
                    // a share that sleeps wakes up here, not when the drop looks at it
                    let looked = path.as_ref().map(std::fs::metadata).transpose();
                    looked.map(|_| (conn, String::new())).map_err(|e| e.to_string())
                }
                (Some(conn), Some(server)) if path.is_none() => {
                    let start = {
                        let mut vfs = lock(&conn);
                        // asking would connect it again
                        if connections::was_closed(&conn) { Err("The server was disconnected.".into()) } else { start_folder(&mut **vfs, &server) }
                    };
                    start.map(|start| (conn, start))
                }
                (Some(conn), _) => Ok((conn, String::new())),
                (None, Some(mut server)) => {
                    server.password = favorites::load_password(&server);
                    let made = connections::open(&mut server);
                    if let Ok((conn, _)) = &made {
                        // no tab shows it: it stays connected until it is disconnected
                        connections::set_aside_unless_cancelled(conn, uid);
                    }
                    made
                }
                (None, None) => return,
            };
            let result = found.map(|(conn, start)| (conn, path.unwrap_or(start)));
            let _ = tx.send(Msg::DropReady { id: job, result });
            ctx.request_repaint();
        });
    }

    /// The place something was dropped on answered.
    fn on_drop_ready(&mut self, id: u64, result: Res<(Conn, String)>) {
        let Some(i) = self.pending_drops.iter().position(|d| d.job == id) else { return };
        let PendingDrop { uid, server, title, mods, drag, .. } = self.pending_drops.remove(i);
        // nothing is being connected for it any more
        connections::cancelled(uid);
        self.jobs.retain(|j| j.id != id);
        // called off meanwhile
        let Some(drag) = drag else { return };
        match result {
            Ok((conn, dir)) => {
                let dest = Dest { conn, dir, title, local: server.is_none() };
                self.drop_items(drag, dest, true, None, mods);
            }
            Err(e) if server.is_none() => self.show_dialog(Dialog::Message(format!("The folder couldn't be opened, so nothing was copied or moved.\n\n{e}"))),
            Err(e) => self.show_dialog(Dialog::Message(format!("Couldn't connect to {title}, so nothing was copied or moved.\n\n{e}"))),
        }
    }

    /// Forgets undo steps on connections that were disconnected, perhaps by another window
    /// (one may be made for a drop and shown in no tab): undoing would connect them again.
    fn forget_closed(&mut self) {
        self.closings_seen = connections::closings();
        let keep = |e: &UndoEntry| !e.undo.iter().chain(e.redo.iter()).any(|op| op.on_closed());
        self.undo.retain(keep);
        self.redo.retain(keep);
    }

    // -------------------------------------------------------------- sidebar

    /// Sidebar entries for folders of a pane (a server is saved as a favorite first).
    pub fn sidebar_items_for(&mut self, side: usize, items: &[Item]) -> Vec<crate::sidebar::Item> {
        use crate::sidebar::Item as S;
        let folders: Vec<&Item> = items.iter().filter(|i| i.is_dir).collect();
        if folders.is_empty() {
            return Vec::new();
        }
        if !self.panes[side].is_remote() {
            return folders.iter().map(|i| S::Folder { name: String::new(), path: i.path.clone() }).collect();
        }
        let Some(fav) = self.ensure_favorite(side) else { return Vec::new() };
        folders.iter().map(|i| S::Remote { fav, name: String::new(), path: i.path.clone() }).collect()
    }

    /// The saved favorite of a server tab, saving the server now if it isn't one.
    pub fn ensure_favorite(&mut self, side: usize) -> Option<u64> {
        let p = &self.panes[side];
        let mut f = p.server.clone()?;
        if f.id != 0 && self.favorites.iter().any(|x| x.id == f.id) {
            return Some(f.id);
        }
        // an unsaved connection: save it (with the password it used, in the Keychain)
        if let Some(x) = self.favorites.iter().find(|x| x.protocol == f.protocol && x.host == f.host && x.port == f.port && x.username == f.username) {
            return Some(x.id);
        }
        f.id = self.favorites.iter().map(|x| x.id).max().unwrap_or(0) + 1;
        f.password = p.secret.clone();
        let id = f.id;
        favorites::save_password(&f);
        f.password.clear();
        self.favorites.push(f.clone());
        favorites::save(&self.favorites);
        for t in self.panes.sides.iter_mut().flat_map(|s| s.tabs.iter_mut()) {
            if let Some(sv) = &mut t.server {
                if sv.id == 0 && sv.host == f.host && sv.port == f.port && sv.username == f.username && sv.protocol == f.protocol {
                    sv.id = id;
                }
            }
        }
        self.sidebar.reconcile(&self.favorites);
        self.shared_rev += 1;
        Some(id)
    }

    /// Add to Favorites: the selected folders, or the folder shown.
    pub fn add_to_favorites(&mut self, side: usize, paths: Option<Vec<String>>) {
        let p = &self.panes[side];
        let items: Vec<Item> = match paths {
            Some(list) => list.into_iter().map(|path| Item { name: vfs::file_name(&path), path, is_dir: true, size: None, modified: None, to_name: None }).collect(),
            None => {
                let sel: Vec<Item> = p.target_items().into_iter().filter(|i| i.is_dir).collect();
                if sel.is_empty() { vec![Item { name: vfs::file_name(&p.path), path: p.path.clone(), is_dir: true, size: None, modified: None, to_name: None }] } else { sel }
            }
        };
        let entries = self.sidebar_items_for(side, &items);
        if entries.is_empty() {
            return;
        }
        let g = self.sidebar.favorites_group();
        let n = self.sidebar.groups[g].items.len();
        self.sidebar.groups[g].collapsed = false;
        self.sidebar.insert(g, n, entries);
        self.save_sidebar();
    }

    /// Opens a sidebar entry in a pane (a new tab when `new_tab`, or when it is a server).
    pub fn open_sidebar_item(&mut self, side: usize, item: &crate::sidebar::Item, new_tab: bool) {
        use crate::sidebar::Item as S;
        match item {
            S::Folder { path, .. } => {
                if new_tab {
                    self.open_local_tab(side, path.clone());
                } else {
                    self.go_local(side, path.clone());
                }
            }
            S::Server { fav } => {
                if let Some(f) = self.favorites.iter().find(|f| f.id == *fav).cloned() {
                    self.connect_favorite(side, f);
                }
            }
            S::Remote { fav, path, .. } => {
                let here = self.panes[side].server.as_ref().map(|s| s.id == *fav).unwrap_or(false) && !self.panes[side].placeholder;
                if here && !new_tab {
                    self.active = side;
                    self.navigate(side, path.clone(), true, None);
                    return;
                }
                let open = self.panes.all().find(|p| !p.placeholder && p.server.as_ref().map(|s| s.id == *fav).unwrap_or(false)).map(|p| p.twin());
                if let Some(open) = open {
                    let mut t = open;
                    t.path = path.clone();
                    t.entries.clear();
                    let uid = self.add_tab(side, t);
                    self.navigate_uid(uid, path.clone(), false, None, false);
                } else if let Some(mut f) = self.favorites.iter().find(|f| f.id == *fav).cloned() {
                    f.password = favorites::load_password(&f);
                    self.connect_new_tab(side, f, Some(path.clone()));
                }
            }
        }
    }

    pub fn trash(&mut self, side: usize, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let conn = self.panes[side].conn.clone();
        self.trash_items(conn, items, false);
    }

    /// Moves items to the Trash; locked ones are asked about afterwards, unless `unlock`.
    pub fn trash_items(&mut self, conn: Conn, items: Vec<Item>, unlock: bool) {
        let what = Self::what(&items);
        let record = Record::Trash { conn: conn.clone(), unlock };
        self.run(format!("Moving {what} to the Trash"), Work::Trash { conn, items, unlock }, true, Some(record), None);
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

    /// rsync can sync these panes: one is on this Mac, the other on an SFTP server.
    pub fn rsync_possible(&self, src_side: usize) -> bool {
        let (s, d) = (&self.panes[src_side], &self.panes[1 - src_side]);
        let sftp = |p: &Pane| p.protocol == Some(Protocol::Sftp) && p.server.is_some();
        (sftp(s) && !d.is_remote() && !d.blank) || (sftp(d) && !s.is_remote() && !s.blank)
    }

    /// Syncs with rsync; the job falls back to `plan` (or compares afresh) when it can't.
    pub fn start_rsync(&mut self, src_side: usize, opts: crate::sync::Options, plan: Option<Vec<crate::sync::Action>>) {
        let dst = 1 - src_side;
        let upload = !self.panes[src_side].is_remote();
        let (local_side, remote_side) = if upload { (src_side, dst) } else { (dst, src_side) };
        let Some(f) = self.panes[remote_side].server.clone() else { return };
        let remote = crate::rsync::Remote {
            host: f.host.trim().to_string(),
            port: f.port,
            user: f.username.trim().to_string(),
            key_path: f.key_path.clone(),
            dir: self.panes[remote_side].path.clone(),
        };
        let title = format!("Syncing {} to {} (rsync)", crate::ui::display_path(&self.panes[src_side].path), self.panes[dst].tab_name());
        let work = Work::Rsync {
            src: self.panes[src_side].conn.clone(),
            dst: self.panes[dst].conn.clone(),
            src_dir: self.panes[src_side].path.clone(),
            dst_dir: self.panes[dst].path.clone(),
            opts,
            remote,
            local: self.panes[local_side].path.clone(),
            upload,
            plan,
        };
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
        self.forget_closed();
        if let Some(e) = self.undo.pop() {
            let ops = e.undo.clone();
            self.run(format!("Undo {}", e.label), Work::Ops(ops), true, Some(Record::Replay(e, true)), None);
        }
    }

    pub fn redo_last(&mut self) {
        self.forget_closed();
        if let Some(e) = self.redo.pop() {
            let ops = e.redo.clone();
            self.run(format!("Redo {}", e.label), Work::Ops(ops), true, Some(Record::Replay(e, false)), None);
        }
    }

    fn entry_for(record: Record, output: &Output, ok: bool) -> Option<(UndoEntry, Option<bool>)> {
        match record {
            Record::Fixed(e) => ok.then_some((e, None)),
            Record::Replay(e, was_undo) => ok.then_some((e, Some(was_undo))),
            Record::Trash { unlock, .. } => {
                let what = match output.trashed.as_slice() {
                    [] => return None,
                    [(orig, _)] => format!("“{}”", vfs::file_name(orig)),
                    many => format!("{} items", many.len()),
                };
                let lc = local_conn();
                let mut undo = Vec::new();
                let mut redo = Vec::new();
                for (orig, t) in &output.trashed {
                    if unlock {
                        // unlocked to go to the Trash: locked again when put back
                        undo.push(Op::RenameLocked { conn: lc.clone(), from: t.clone(), to: orig.clone(), lock_after: true });
                        redo.push(Op::RenameLocked { conn: lc.clone(), from: orig.clone(), to: t.clone(), lock_after: false });
                    } else {
                        undo.push(Op::Rename { conn: lc.clone(), from: t.clone(), to: orig.clone() });
                        redo.push(Op::Rename { conn: lc.clone(), from: orig.clone(), to: t.clone() });
                    }
                }
                Some((UndoEntry { label: format!("Move to Trash of {what}"), undo, redo }, None))
            }
            Record::Transfer { kind, src, src_dir, dst, dst_dir, dst_local, items, label, .. } => {
                if output.created.is_empty() {
                    return None;
                }
                let by_name: HashMap<&str, &Item> = items.iter().map(|i| (i.name.as_str(), i)).collect();
                let mut undo = Vec::new();
                let mut back: BTreeMap<String, Vec<Item>> = BTreeMap::new();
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
                        Kind::Move => back.entry(vfs::parent(&it.path).unwrap_or_else(|| src_dir.clone())).or_default().push(Item {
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
                for (dir, items) in back {
                    undo.push(Op::Transfer { kind: Kind::Move, src: dst.clone(), items, dst: src.clone(), dst_dir: dir, policy: Policy::Replace });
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
                Msg::SubListed { uid, seq, token, rel, result, quiet } => self.on_sub_listed(uid, seq, token, rel, result, quiet),
                Msg::ColListed { uid, path, result } => {
                    if let Some(p) = self.panes.by_uid(uid) {
                        p.cols_pending.remove(&path);
                        // the tab's own folder, listed meanwhile, keeps on_listed's listing
                        if !(path == p.path && p.cols.contains_key(&path)) {
                            // looked through for the cloud when it shows (see `want_column`); an
                            // unfolded folder's own check (List view) goes on
                            let unfolded = p.expanded.iter().any(|rel| vfs::join(&p.path, rel) == path);
                            if !unfolded {
                                p.stop_cloud_checks_where(|dir| dir == path);
                            }
                            p.cloud_checked.remove(&path);
                            p.cols.insert(path, result.unwrap_or_default());
                        }
                    }
                }
                Msg::Connected { uid, result, fav, goto } => self.on_connected(uid, result, fav, goto),
                Msg::DropReady { id, result } => self.on_drop_ready(id, result),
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
                        let text = if e.contains("Finder") || e.contains("couldn't be opened") { e } else { format!("Couldn't open the file.\n\n{e}") };
                        self.show_dialog(Dialog::Message(text));
                    }
                }
                Msg::CloudFolder { uid, dir, check, name, cloud } => {
                    if let Some(p) = self.panes.by_uid(uid) {
                        p.cloud_answer(&dir, check, &name, cloud);
                    }
                }
                Msg::CloudCheckDone { uid, dir, check } => {
                    if let Some(p) = self.panes.by_uid(uid) {
                        p.cloud_check_done(&dir, check);
                    }
                }
                Msg::DirSize { uid, dir, name, size } => {
                    let ff = self.settings.folders_first;
                    if let Some(p) = self.panes.by_uid(uid) {
                        if p.path == dir {
                            p.sizing.remove(&name);
                            if let Ok(n) = size {
                                p.sizes.insert(name, n);
                                if p.sort == SortKey::Size {
                                    p.sort_entries(ff);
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
                Msg::ClipPaths { token, paths } => {
                    // still the latest copy, and nothing else was copied meanwhile
                    let now = crate::mac::pasteboard_change_count();
                    if let Some(c) = self.clip.as_mut().filter(|c| c.token == token && c.pb_count == now) {
                        c.pb_count = crate::mac::pasteboard_write_files(&paths);
                    }
                }
                Msg::QuickLook { token, result } => self.quick_look_answer(token, result),
                Msg::Ejected { volume, result } => self.on_ejected(volume, result),
                Msg::Resolved { side, name, protocol, result } => self.on_resolved(side, name, protocol, result),
            }
        }
        if self.closings_seen != connections::closings() {
            self.forget_closed();
        }
        // finished activities, done or stopped, disappear after a few seconds
        self.jobs.retain(|j| !(j.finished.is_some() && j.started.elapsed() > JOB_SHOWN));
        // an idle window draws no frames: ask for the one that takes the next line away
        if let Some(left) = self.next_job_line_leaves() {
            self.ctx.request_repaint_after(left + Duration::from_millis(50));
        }
        self.quick_look_follow();
        if self.settings_dirty.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(false) {
            self.settings.save();
            self.settings_dirty = None;
        }
        if self.settings_dirty.is_some() {
            // an idle window draws no frames: ask for the one that saves
            self.ctx.request_repaint_after(Duration::from_secs(1));
        }
        if !self.managed_by_host && self.session_dirty.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(false) {
            self.save_session();
            self.session_dirty = None;
        }
        if let Some((side, name, at)) = self.pending_rename.clone() {
            if self.dialog.is_some()
                || self.drag.is_some()
                || self.inline_edit.is_some()
                || self.active != side
                || self.panes[side].selected.len() != 1
                || !self.panes[side].selected.contains(&name)
            {
                self.pending_rename = None;
            } else {
                let delay = Duration::from_millis(450);
                if at.elapsed() >= delay {
                    self.pending_rename = None;
                    self.start_rename(side);
                } else {
                    self.ctx.request_repaint_after(delay.saturating_sub(at.elapsed()));
                }
            }
        }
    }

    fn on_connected(&mut self, uid: u64, result: Res<(Conn, String)>, fav: Favorite, goto: Option<String>) {
        let dialog_target = match &self.dialog {
            Some(Dialog::Connect { target, .. }) => *target,
            _ => None,
        };
        let title = fav.display_name();
        // disconnected while it was still connecting
        if connections::cancelled(uid) {
            if let Ok((conn, _)) = result {
                connections::close(&conn);
            }
            if let Some(Dialog::Connect { busy, .. }) = self.dialog.as_mut().filter(|_| dialog_target == Some(uid)) {
                *busy = false;
            }
            return;
        }
        match result {
            Ok((conn, home)) => {
                if self.panes.side_of(uid).is_none() {
                    // the tab was closed meanwhile
                    connections::set_aside(&conn);
                    return;
                }
                if dialog_target == Some(uid) {
                    self.dialog = None;
                }
                self.set_conn(uid, conn, true);
                let start = goto.unwrap_or(home);
                let mut server = fav.clone();
                server.password.clear();
                let p = self.panes.by_uid(uid).unwrap();
                p.blank = false;
                p.placeholder = false;
                p.secret = fav.password.clone();
                p.title = title;
                p.protocol = Some(fav.protocol);
                p.server = Some(server);
                p.home = start.clone();
                p.back.clear();
                p.fwd.clear();
                p.entries.clear();
                p.cols.clear();
                p.path = start.clone();
                // a file to select, when the tab was opened for one (see `show_in_new_window`)
                let select = p.pending_select.take();
                if let Some(side) = self.panes.side_of(uid) {
                    if self.panes[side].uid == uid {
                        self.active = side;
                    }
                }
                self.navigate_uid(uid, start, false, select, false);
            }
            Err(e) => {
                let mut reset = false;
                // a tab opened just for this connection goes away again
                if let Some(side) = self.panes.side_of(uid) {
                    if let Some(i) = self.panes.sides[side].tabs.iter().position(|t| t.uid == uid && t.placeholder) {
                        self.close_tab_inner(side, i, false);
                    }
                }
                if let Some(p) = self.panes.by_uid(uid) {
                    p.loading = None;
                    // a workspace tab waiting for its server: fall back to this Mac (told
                    // without locking the connection, which a job may hold)
                    reset = p.protocol.is_some() && !p.on_server;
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
                    self.show_dialog(Dialog::Message(format!("Couldn't connect to {title}.\n\n{e}")));
                }
            }
        }
    }

    /// How long until the next finished line leaves the bottom bar; none while nothing has finished.
    fn next_job_line_leaves(&self) -> Option<Duration> {
        self.jobs.iter().filter(|j| j.finished.is_some()).map(|j| JOB_SHOWN.saturating_sub(j.started.elapsed())).min()
    }

    fn on_job_done(&mut self, id: u64, result: Res<()>, output: Output) {
        // Save as Template (or its undo) may have changed the Templates folder
        self.templates.invalidate();
        let Some(pos) = self.jobs.iter().position(|j| j.id == id) else { return };
        let ok = result.is_ok();
        let stopped = self.jobs[pos].cancel.load(Ordering::Relaxed);
        if let Err(e) = &result {
            if !stopped {
                self.show_dialog(Dialog::Message(format!("{} stopped.\n\n{e}", self.jobs[pos].title)));
            }
        }
        // names exist in the destination and the setting is Ask: nothing was changed; ask now
        if ok && !output.ask.is_empty() && matches!(self.jobs[pos].record, Some(Record::Transfer { .. })) {
            let job = self.jobs.remove(pos);
            if stopped {
                return;
            }
            if let Some(Record::Transfer { kind, src, src_dir, dst, dst_dir, dst_local, dst_title, items, .. }) = job.record {
                let dest = Dest { conn: dst, dir: dst_dir, title: dst_title, local: dst_local };
                self.show_dialog(Dialog::Conflict { kind, items, clashes: output.ask, src, src_dir, dest });
            }
            return;
        }
        let record = self.jobs[pos].record.take();
        let select = self.jobs[pos].select.take();
        // locked items were left where they were: ask whether to move them anyway
        if let Some(Record::Trash { conn, .. }) = &record
            && !stopped
            && !output.locked.is_empty()
        {
            self.show_dialog(Dialog::ConfirmTrashLocked { conn: conn.clone(), items: output.locked.clone() });
        }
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
                self.forget_closed();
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
        let folders_first = self.settings.folders_first;
        let Some(p) = self.panes.by_uid(uid) else { return };
        if seq != p.seq {
            return;
        }
        p.loading = None;
        let quiet = p.quiet_seq == Some(seq);
        p.quiet_seq = None;
        let mut message = None;
        let mut note_local = None;
        let mut relist: Vec<String> = Vec::new();
        let mut cloud_check = Vec::new();
        match result {
            Ok(mut list) => {
                let same = p.path == path;
                if !p.is_remote() {
                    cloud_check = cloud_candidates(&list);
                }
                if same {
                    keep_clouds(p.entries.iter().filter(|e| e.depth() == 0), &mut list);
                } else {
                    p.stop_cloud_checks_off(&path);
                    if let Some(column) = p.cols.get(&path) {
                        // Columns view: a column being opened
                        keep_clouds(column.iter(), &mut list);
                    }
                }
                p.path = path.clone();
                p.error = None;
                p.cols.insert(path.clone(), list.clone());
                if same {
                    // unfolded folders keep their contents until they are listed again
                    p.keep_cursor(|p| {
                        let nested: Vec<Entry> = std::mem::take(&mut p.entries).into_iter().filter(|e| e.depth() > 0).collect();
                        p.entries = list;
                        p.entries.extend(nested);
                        p.prune_tree();
                        p.sort_entries(folders_first);
                    });
                    relist = p.expanded.iter().cloned().collect();
                } else {
                    p.entries = list;
                    p.sort_entries(folders_first);
                    p.expanded.clear();
                    p.pending_select = None;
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
                    p.expanded.clear();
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
            self.show_dialog(Dialog::Message(m));
        }
        for rel in relist {
            // folders gone meanwhile fold without a word
            self.list_sub(uid, rel, true);
        }
        if let Some(path) = &note_local {
            self.check_cloud_folders(uid, path.clone(), cloud_check);
        }
        if let Some(path) = note_local {
            self.settings.note_recent(&path);
            self.settings_changed();
            if auto_sizes {
                self.calc_sizes(uid, None);
            }
        }
    }

    /// Looks through folders on this Mac for anything only in the cloud (OneDrive and other
    /// File Providers), so they show Finder's cloud. `names` are folders in `dir`; each
    /// answer is sent as it comes. A newer check of `dir` stops it, and so do folding `dir`,
    /// previewing another folder in Columns view, going where `dir` isn't on the way, and
    /// closing the tab (see `Pane::cloud_checks`).
    fn check_cloud_folders(&mut self, uid: u64, dir: String, names: Vec<String>) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let Some(p) = self.panes.by_uid(uid) else { return };
        if p.is_remote() {
            return;
        }
        if names.is_empty() {
            // nothing to look through: answers still coming from before are dropped
            p.stop_cloud_checks_where(|d| d == dir);
            p.cloud_checked.insert(dir);
            return;
        }
        let (check, cancel) = p.new_cloud_check(&dir);
        std::thread::spawn(move || {
            let real = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let roots = crate::mac::file_provider_roots();
            let here = real(std::path::Path::new(&dir));
            let all_kept = crate::mac::in_file_provider(&here, &roots, true);
            // macOS is asked about each folder only in the home folder (iCloud's Desktop and Documents)
            let at_home = dirs::home_dir().is_some_and(|home| real(&home) == here);
            for name in names {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                // not a link (see `cloud_candidates`), so its real path is here's
                let folder = here.join(&name);
                if !all_kept && !crate::mac::in_file_provider(&folder, &roots, at_home) {
                    continue;
                }
                let cloud = match crate::mac::holds_cloud_only(&folder, CLOUD_CHECK_LIMIT, &cancel) {
                    Some(cloud) => cloud,
                    None if cancel.load(Ordering::Relaxed) => return,
                    // not a folder any more, or too big to tell: shown without the cloud
                    None => false,
                };
                if tx.send(Msg::CloudFolder { uid, dir: dir.clone(), check, name, cloud }).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
            let _ = tx.send(Msg::CloudCheckDone { uid, dir, check });
        });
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

    /// Whether a pane's List view shows folders that fold and unfold (not when grouped).
    pub fn folding(&self, side: usize) -> bool {
        let p = &self.panes[side];
        self.settings.fold_folders && p.view == ViewMode::List && p.group_by == GroupBy::None
    }

    /// List view: unfolds a folder, or folds it when it is unfolded (`rel` is relative to
    /// the pane's folder).
    pub fn toggle_fold(&mut self, side: usize, rel: &str) {
        if self.panes[side].expanded.contains(rel) {
            self.panes[side].fold(rel);
        } else {
            self.unfold(side, rel);
        }
    }

    pub fn unfold(&mut self, side: usize, rel: &str) {
        let p = &mut self.panes[side];
        if !p.entries.iter().any(|e| e.foldable() && e.name == rel) || !p.expanded.insert(rel.to_string()) {
            return;
        }
        let uid = p.uid;
        self.list_sub(uid, rel.to_string(), false);
    }

    /// Lists an unfolded folder in the background; the answer is dropped when the pane has
    /// moved on (a new listing) or the folder was folded meanwhile.
    fn list_sub(&mut self, uid: u64, rel: String, quiet: bool) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let Some(p) = self.panes.by_uid(uid) else { return };
        let token = next_uid();
        p.sub_tokens.insert(rel.clone(), token);
        let (seq, conn, path) = (p.seq, p.conn.clone(), vfs::join(&p.path, &rel));
        std::thread::spawn(move || {
            let result = lock(&conn).list(&path);
            let _ = tx.send(Msg::SubListed { uid, seq, token, rel, result, quiet });
            ctx.request_repaint();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn on_sub_listed(&mut self, uid: u64, seq: u64, token: u64, rel: String, result: Res<Vec<Entry>>, quiet: bool) {
        let folders_first = self.settings.folders_first;
        let auto_sizes = self.settings.auto_folder_sizes;
        let Some(p) = self.panes.by_uid(uid) else { return };
        if seq != p.seq || !p.expanded.contains(&rel) || p.sub_tokens.get(&rel) != Some(&token) {
            return;
        }
        p.sub_tokens.remove(&rel);
        let mut list = match result {
            Ok(list) => list,
            Err(e) => {
                p.fold(&rel);
                if quiet {
                    return;
                }
                let msg = format!("“{}” can't be unfolded: {e}", vfs::file_name(&rel));
                self.show_dialog(Dialog::Message(msg));
                return;
            }
        };
        let dirs: Vec<String> = list.iter().filter(|e| e.is_dir).map(|e| format!("{rel}/{}", e.name)).collect();
        let (cloud_dir, cloud_check) = (vfs::join(&p.path, &rel), cloud_candidates(&list));
        keep_clouds(p.entries.iter().filter(|e| e.parent_rel() == rel), &mut list);
        p.keep_cursor(|p| {
            // this folder's contents are replaced; what was inside folders now gone goes too
            p.entries.retain(|e| e.parent_rel() != rel);
            p.entries.extend(list.into_iter().map(|mut e| {
                e.name = format!("{rel}/{}", e.name);
                e
            }));
            p.prune_tree();
            p.sort_entries(folders_first);
        });
        // a selection waiting on this folder: made now, or given up
        if let Some(s) = p.pending_select.clone().filter(|s| s.rsplit_once('/').map(|(up, _)| up) == Some(rel.as_str())) {
            p.pending_select = None;
            if p.entries.iter().any(|e| e.name == s) {
                p.select_only(&s);
            }
        }
        if auto_sizes && !p.is_remote() {
            self.calc_sizes(uid, Some(dirs));
        }
        self.check_cloud_folders(uid, cloud_dir, cloud_check);
    }

    /// Column view: lists a folder that isn't known yet.
    pub fn want_column(&mut self, side: usize, path: &str) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let p = &mut self.panes[side];
        // its stand-in connection would list this Mac's folder of the same path
        if p.connecting() {
            return;
        }
        let (uid, here) = (p.uid, p.path.clone());
        if !p.cloud_checks.is_empty() && vfs::parent(path).as_deref() == Some(here.as_str()) {
            // a preview: the folder previewed before stops being looked through
            p.stop_cloud_checks_where(|dir| dir != path && vfs::parent(dir).as_deref() == Some(here.as_str()));
        }
        if p.column_needs_cloud_check(path) {
            let folders = cloud_candidates(&p.cols[path]);
            self.check_cloud_folders(uid, path.to_string(), folders);
            return;
        }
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
        self.devices = crate::volumes::list();
    }

    /// Ejects a disk or disconnects a mounted share, in the background. `others` are the
    /// volumes known to go with it.
    pub fn eject(&mut self, volume: crate::volumes::Volume, others: &[crate::volumes::Volume], extent: crate::volumes::Extent) {
        if !volume.ejectable() || self.ejecting.contains_key(&volume.path) {
            return;
        }
        // reading folders there for their size or cloud mark would keep it busy
        for v in std::iter::once(&volume).chain(others) {
            self.ejecting.insert(v.path.clone(), volume.path.clone());
            for p in self.panes.sides.iter_mut().flat_map(|s| s.tabs.iter_mut()).filter(|p| shows_volume(p, v)) {
                p.stop_background();
                p.size_cancel = Arc::new(AtomicBool::new(false));
                p.sizing.clear();
            }
        }
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = crate::volumes::eject(&volume, extent);
            let _ = tx.send(Msg::Ejected { volume, result });
            ctx.request_repaint();
        });
    }

    /// A volume wasn't ejected: lists it again where it shows, which also takes up folder
    /// sizes and cloud marks again.
    pub fn stay_on_volume(&mut self, path: &str) {
        for side in 0..2 {
            let p = &self.panes[side];
            if !p.blank && !p.is_remote() && crate::volumes::is_inside(&p.path, path) {
                self.refresh(side);
            }
        }
    }

    fn on_ejected(&mut self, volume: crate::volumes::Volume, result: Res<crate::volumes::Ejected>) {
        // this volume and those that were to go with it
        let asked: Vec<String> = self.ejecting.iter().filter(|(_, lead)| **lead == volume.path).map(|(path, _)| path.clone()).collect();
        self.ejecting.retain(|_, lead| *lead != volume.path);
        self.devices_at = None;
        let left = match &result {
            Ok(crate::volumes::Ejected::Done { gone, .. }) => asked.into_iter().filter(|path| !gone.iter().any(|v| v.path == *path)).collect(),
            // the dialog does this when it is cancelled
            Ok(crate::volumes::Ejected::Shared(_)) => Vec::new(),
            Err(_) => asked,
        };
        for path in left {
            self.stay_on_volume(&path);
        }
        match result {
            Ok(crate::volumes::Ejected::Done { gone, stuck }) => {
                let names: Vec<String> = gone.iter().map(|v| format!("“{}”", v.name)).collect();
                for v in gone {
                    self.leave_volume(&v);
                    self.ejected.push(v);
                }
                if let Some(why) = stuck {
                    self.show_dialog(Dialog::Message(format!(
                        "Don't unplug the drive yet.\n\n{} ejected, but the rest of the drive is still in use.\n\n{why}",
                        if names.len() == 1 { format!("{} was", names[0]) } else { format!("{} were", names.join(", ")) }
                    )));
                }
            }
            Ok(crate::volumes::Ejected::Shared(others)) => self.show_dialog(Dialog::ConfirmEject { volume, others }),
            Err(e) => self.show_dialog(Dialog::Message(format!("“{}” couldn't be ejected. Files on it may still be open.\n\n{e}", volume.name))),
        }
    }

    /// Takes every tab off a volume that is gone: tabs on this Mac go home, and server tabs
    /// showing that share go to the list of shares. They stay connected: disconnecting would
    /// unmount the server's other shares too.
    pub fn leave_volume(&mut self, volume: &crate::volumes::Volume) {
        let gone: Vec<(u64, bool)> = self.panes.all().filter(|p| shows_volume(p, volume)).map(|p| (p.uid, p.is_remote())).collect();
        for (uid, remote) in gone {
            let to = if remote { "/".to_string() } else { home_path() };
            if let Some(p) = self.panes.by_uid(uid) {
                // nothing to stay on when the new place can't be listed
                p.entries.clear();
                p.expanded.clear();
                p.selected.clear();
                p.cursor = None;
            }
            self.navigate_uid(uid, to, false, None, false);
        }
        for p in self.panes.sides.iter_mut().flat_map(|s| s.tabs.iter_mut()) {
            let (back, fwd) = (std::mem::take(&mut p.back), std::mem::take(&mut p.fwd));
            p.back = back.into_iter().filter(|path| !path_on_volume(p, path, volume)).collect();
            p.fwd = fwd.into_iter().filter(|path| !path_on_volume(p, path, volume)).collect();
        }
    }

    /// Opens a computer found on the network: its saved server when there is one, else the
    /// Connect dialog, filled in.
    pub fn open_computer(&mut self, side: usize, computer: crate::network::Computer, protocol: Protocol) {
        if !self.resolving.insert(computer.name.clone()) {
            return;
        }
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = crate::network::resolve(&computer, protocol);
            let _ = tx.send(Msg::Resolved { side, name: computer.name, protocol, result });
            ctx.request_repaint();
        });
    }

    fn on_resolved(&mut self, side: usize, name: String, protocol: Protocol, result: Res<(String, u16)>) {
        self.resolving.remove(&name);
        let (host, port) = match result {
            Ok(found) => found,
            Err(e) => return self.show_dialog(Dialog::Message(e)),
        };
        // 445 is what the usual SMB port setting stands for (see `SmbVfs::host_with_port`)
        let usual = |port: u16| if protocol == Protocol::Smb && matches!(port, 0 | 445) { protocol.default_port() } else { port };
        let port = usual(port);
        if let Some(f) = self.favorites.iter().find(|f| f.protocol == protocol && usual(f.port) == port && crate::volumes::same_host(&f.host, &host)).cloned() {
            return self.connect_favorite(side, f);
        }
        let mut fav = Favorite::new();
        fav.name = name;
        fav.protocol = protocol;
        fav.host = host;
        fav.port = port;
        self.show_dialog(Dialog::Connect { fav, save: false, editing: None, pane: side, busy: false, error: None, target: None });
    }

    // -------------------------------------------------------------- keyboard

    /// Moves the cursor `step` places through `shown` (the listed entries' indexes),
    /// selecting the item it lands on (adding it to the selection when `extend`).
    fn step_cursor(&mut self, a: usize, shown: &[usize], step: isize, extend: bool) {
        if step == 0 || shown.is_empty() {
            return;
        }
        let p = &mut self.panes[a];
        let pos = p.cursor.and_then(|c| shown.iter().position(|&i| i == c));
        let next = match pos {
            None => 0,
            Some(x) => (x as isize + step).clamp(0, shown.len() as isize - 1) as usize,
        };
        let idx = shown[next];
        if extend {
            p.selected.insert(p.entries[idx].name.clone());
        } else {
            p.selected = [p.entries[idx].name.clone()].into_iter().collect();
            p.anchor = Some(idx);
        }
        p.cursor = Some(idx);
        p.scroll_to_cursor = true;
    }

    pub fn keys(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || self.inline_edit.is_some() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let a = self.active;
        // favorites: Control-Command-<digit>; tabs: Command-<digit>
        let digits = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9];
        for (i, k) in digits.into_iter().enumerate() {
            let fav_mods = egui::Modifiers { ctrl: true, mac_cmd: true, command: true, ..Default::default() };
            if ctx.input(|inp| crate::actions::pressed_exact(inp, fav_mods, k)) {
                if let Some(f) = self.favorites.iter().find(|f| f.shortcut as usize == i + 1).cloned() {
                    if self.once(format!("fav:{}", f.id)) {
                        self.connect_favorite(a, f);
                    }
                }
                return;
            }
            if ctx.input(|inp| crate::actions::pressed_exact(inp, egui::Modifiers::COMMAND, k)) {
                let n = self.panes.sides[a].tabs.len();
                self.select_tab(a, if i == 8 { n - 1 } else { i });
                return;
            }
        }
        if let Some(action) = ctx.input(|i| self.keymap.from_keys(i)) {
            // consume Tab so egui doesn't move keyboard focus with it
            ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                i.consume_key(egui::Modifiers::CTRL, egui::Key::Tab);
            });
            self.fire(action);
            return;
        }
        let shown = self.panes[a].visible(self.show_hidden(), &self.filters[a]);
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
        // list: right unfolds the folder under the cursor, left folds it (or goes to the
        // folder holding it)
        if view == ViewMode::List && self.folding(a) && (pressed(egui::Key::ArrowLeft) || pressed(egui::Key::ArrowRight)) {
            let right = pressed(egui::Key::ArrowRight);
            let p = &self.panes[a];
            let Some(e) = p.cursor.and_then(|c| p.entries.get(c)) else { return };
            let (name, up, is_dir) = (e.name.clone(), e.parent_rel().to_string(), e.foldable());
            if right {
                if is_dir {
                    self.unfold(a, &name);
                }
            } else if p.expanded.contains(&name) {
                self.panes[a].fold(&name);
            } else if !up.is_empty() {
                self.panes[a].select_only(&up);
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
            self.step_cursor(a, &shown, step, mods.shift);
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
            if let Some(&idx) = shown.iter().find(|&&i| p.entries[i].leaf().to_lowercase().starts_with(&t)) {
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
        if p.blank {
            return;
        }
        let items = p.target_items();
        if items.len() == 1 {
            let item = &items[0];
            // `old` is the entry's name in the listing: relative, inside an unfolded folder
            let old = p.rel_of(&item.path).unwrap_or_else(|| item.name.clone());
            self.pending_rename = None;
            self.inline_edit = Some(InlineEdit {
                side,
                dir: p.path.clone(),
                kind: InlineKind::Rename { old, is_dir: item.is_dir },
                text: item.name.clone(),
                init: true,
                template: None,
            });
        } else if items.len() > 1 {
            self.open_multi_rename(side);
        }
    }

    pub fn start_inline_new(&mut self, side: usize, folder: bool) {
        let p = &self.panes[side];
        if p.blank {
            return;
        }
        let (kind, text) = if folder {
            (InlineKind::NewFolder, unique_new_name(&p.entries, "untitled folder", None))
        } else {
            (InlineKind::NewFile, unique_new_name(&p.entries, "untitled", Some("txt")))
        };
        self.pending_rename = None;
        self.inline_edit = Some(InlineEdit {
            side,
            dir: p.path.clone(),
            kind,
            text,
            init: true,
            template: None,
        });
    }

    /// New File from a template file: the name field opens with a free "untitled" name that
    /// has the template's extension.
    pub fn start_inline_template(&mut self, side: usize, template: PathBuf) {
        let p = &self.panes[side];
        if p.blank {
            return;
        }
        let file_name = template.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let ext = crate::templates::split_name(&file_name).1;
        let text = unique_new_name(&p.entries, "untitled", ext.as_deref());
        self.active = side;
        self.pending_rename = None;
        self.inline_edit = Some(InlineEdit {
            side,
            dir: p.path.clone(),
            kind: InlineKind::NewFile,
            text,
            init: true,
            template: Some(template),
        });
    }

    pub fn commit_inline_edit(&mut self) {
        let Some(edit) = self.inline_edit.take() else { return };
        let name = edit.text.trim().to_string();
        if name.is_empty() {
            return;
        }
        if name.contains('/') || name == "." || name == ".." {
            self.show_dialog(Dialog::Message("Names cannot contain `/` or be `.` or `..`.".into()));
            return;
        }
        if self.panes[edit.side].path != edit.dir {
            return;
        }
        match edit.kind {
            InlineKind::Rename { old, .. } => {
                let new = match old.rsplit_once('/') {
                    Some((up, _)) => format!("{up}/{name}"),
                    None => name,
                };
                if new != old {
                    let label = format!("Rename of “{}”", vfs::file_name(&old));
                    self.rename_batch(edit.side, vec![(old, new)], &label);
                }
            }
            InlineKind::NewFolder => {
                if self.panes[edit.side].entries.iter().any(|e| e.name == name) {
                    self.show_dialog(Dialog::Message(format!("“{name}” already exists in this folder.")));
                    return;
                }
                self.new_folder(edit.side, name);
            }
            InlineKind::NewFile => {
                if self.panes[edit.side].entries.iter().any(|e| e.name == name) {
                    self.show_dialog(Dialog::Message(format!("“{name}” already exists in this folder.")));
                    return;
                }
                match edit.template {
                    Some(template) => self.new_from_template(edit.side, name, template),
                    None => self.new_file(edit.side, name),
                }
            }
        }
    }

    pub fn cancel_inline_edit(&mut self) {
        self.inline_edit = None;
    }

    pub fn open_multi_rename(&mut self, side: usize) {
        let p = &self.panes[side];
        let targets = p.target_items();
        if targets.is_empty() {
            return;
        }
        // names are edited within one folder: the items' own, which may be an unfolded one
        let dir = items_dir(&targets, "");
        let Some(sub) = p.sub_of(&dir).filter(|_| targets.iter().all(|t| vfs::parent(&t.path).as_deref() == Some(dir.as_str()))) else {
            self.dialog = Some(Dialog::Message("Multi-Rename works on items in one folder. Select items from a single folder.".into()));
            return;
        };
        let items: Vec<(String, bool)> = targets.iter().map(|i| (i.name.clone(), i.is_dir)).collect();
        let chosen: HashSet<&str> = items.iter().map(|(n, _)| n.as_str()).collect();
        let others = p.entries.iter().filter(|e| e.parent_rel() == sub).map(|e| e.leaf().to_string()).filter(|n| !chosen.contains(n.as_str())).collect();
        self.dialog = Some(Dialog::MultiRename { rules: crate::rename::Rules::default(), items, others, sub });
    }

    /// Renames in the active folder, recorded for undo. `pairs` are (old name, new name),
    /// relative to the pane's folder ("sub/name" inside an unfolded folder).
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
        let select = pairs.last().map(|(_, b)| (uid, b.clone())).filter(|(_, b)| !vfs::file_name(b).starts_with(".flyexplorer-rename"));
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

    /// Get Info: Finder's own window for items on this Mac (and mounted shares), the app's
    /// panel for items on servers.
    pub fn get_info(&mut self, side: usize) {
        let p = &self.panes[side];
        if p.connecting() {
            self.dialog = Some(Dialog::Message(format!("{} isn't connected yet.", p.title)));
            return;
        }
        if !p.local_like() {
            self.open_info(side);
            return;
        }
        let mut paths: Vec<String> = p.target_items().into_iter().map(|i| i.path).collect();
        if paths.is_empty() {
            paths.push(p.path.clone());
        }
        let now = p.local_paths_now(&paths);
        // the list of shares isn't a folder on this Mac
        if now.is_none() && paths.iter().all(|x| x.trim_matches('/').is_empty()) {
            self.open_info(side);
            return;
        }
        // a share's folder on this Mac comes from its connection, which a job may be
        // using: asked on the other thread
        let (conn, tx, ctx) = (p.conn.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let local = now.unwrap_or_else(|| {
                let mut c = lock(&conn);
                paths.iter().filter_map(|x| c.local_path(x)).collect()
            });
            if local.is_empty() {
                let _ = tx.send(Msg::Opened { result: Err("The share isn't mounted on this Mac, so Finder can't show its info.".into()) });
                ctx.request_repaint();
                return;
            }
            let result = crate::mac::finder_info(&local).map_err(|e| format!("Finder couldn't show the info window. Allow FlyExplorer to control Finder in System Settings → Privacy & Security → Automation.\n\n{e}"));
            let _ = tx.send(Msg::Opened { result });
            ctx.request_repaint();
        });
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

    /// Opens Quick Look on the selected items, or closes it.
    pub fn quick_look(&mut self) {
        if crate::quicklook::is_open() {
            crate::quicklook::close();
            self.ql = None;
            return;
        }
        // asked again while the files are still coming: that cancels it
        if self.ql.take().is_some_and(|state| !state.opened) {
            return;
        }
        self.quick_look_request(false);
    }

    /// What Quick Look shows for the active tab: its selected items (on a server, its
    /// selected files: folders there aren't downloaded).
    fn quick_look_paths(&self) -> Vec<String> {
        let p = &self.panes[self.active];
        let remote = p.is_remote();
        p.target_items().into_iter().filter(|item| !(remote && item.is_dir)).map(|item| item.path).collect()
    }

    /// Asks for the active tab's selected items in Quick Look (downloaded first from a server).
    fn quick_look_request(&mut self, opened: bool) {
        let a = self.active;
        let paths = self.quick_look_paths();
        if paths.is_empty() {
            if opened {
                crate::quicklook::close();
            }
            self.ql = None;
            return;
        }
        let token = crate::quicklook::next_token();
        self.ql = Some(QuickLookState { uid: self.panes[a].uid, paths: paths.clone(), token, opened, pending: true });
        if let Some(files) = self.panes[a].local_paths_now(&paths) {
            self.quick_look_answer(token, Ok(files));
            return;
        }
        let (conn, tx, ctx) = (self.panes[a].conn.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = local_copies(&conn, &paths);
            let _ = tx.send(Msg::QuickLook { token, result });
            ctx.request_repaint();
        });
    }

    /// The files for Quick Look request `token` are ready (or couldn't be had).
    fn quick_look_answer(&mut self, token: u64, result: Res<Vec<PathBuf>>) {
        // a later request, or none (closed meanwhile): this answer is out of date
        let Some(state) = self.ql.as_mut().filter(|state| state.token == token) else { return };
        state.pending = false;
        let opened = state.opened;
        if opened && !crate::quicklook::is_open() {
            // closed in the panel before the files came: leave it closed
            self.ql = None;
            return;
        }
        match result {
            Ok(files) if !files.is_empty() => match crate::quicklook::show(&files, token, &self.ctx) {
                Ok(()) => {
                    if let Some(state) = &mut self.ql {
                        state.opened = true;
                    }
                }
                Err(e) => {
                    self.ql = None;
                    self.show_dialog(Dialog::Message(format!("Quick Look couldn't start.\n\n{e}")));
                }
            },
            Ok(_) => {
                if !opened {
                    self.ql = None;
                }
            }
            Err(e) => {
                if !opened {
                    self.ql = None;
                }
                self.show_dialog(Dialog::Message(format!("Quick Look couldn't get the file.\n\n{e}")));
            }
        }
    }

    /// While Quick Look is open: arrow keys pressed in it move the selection, and the
    /// panel follows the selection, however it changed.
    fn quick_look_follow(&mut self) {
        let Some(state) = &self.ql else { return };
        if !state.opened {
            return;
        }
        // another window showed its files since: the panel is that window's now
        if crate::quicklook::shown_token() > state.token {
            self.ql = None;
            return;
        }
        if !crate::quicklook::is_open() {
            // AppKit hides it while the app is in the background; otherwise it was closed
            if crate::quicklook::app_active() {
                self.ql = None;
            }
            return;
        }
        let in_flight = state.pending;
        let arrows = crate::quicklook::take_arrows();
        let a = self.active;
        let icons = self.panes[a].view == ViewMode::Icons;
        crate::quicklook::set_side_keys(icons);
        // a question or a rename is open: the selection stays as it is
        if !arrows.is_empty() && self.dialog.is_none() && self.inline_edit.is_none() {
            let shown = self.panes[a].visible(self.show_hidden(), &self.filters[a]);
            let cols = self.panes[a].grid_cols.max(1) as isize;
            for arrow in arrows {
                use crate::quicklook::Arrow;
                let step = match (arrow, icons) {
                    (Arrow::Up, true) => -cols,
                    (Arrow::Down, true) => cols,
                    (Arrow::Up, false) => -1,
                    (Arrow::Down, false) => 1,
                    (Arrow::Left, true) => -1,
                    (Arrow::Right, true) => 1,
                    (Arrow::Left | Arrow::Right, false) => 0,
                };
                self.step_cursor(a, &shown, step, false);
            }
        }
        let paths = self.quick_look_paths();
        let moved = self.ql.as_ref().is_some_and(|s| s.uid != self.panes[a].uid || s.paths != paths);
        // one download at a time from a server: the latest selection is asked for after it
        if moved && !in_flight {
            self.quick_look_request(true);
        }
    }

    // -------------------------------------------------------------- panes

    pub fn swap_panes(&mut self) {
        self.panes.sides.swap(0, 1);
        self.filters.swap(0, 1);
        self.active = 1 - self.active;
    }

    /// Shows the active pane's place and folder in a new tab of the other pane.
    pub fn clone_pane(&mut self) {
        let a = self.active;
        let twin = self.panes[a].twin();
        let (uid, path) = (twin.uid, twin.path.clone());
        self.add_tab(1 - a, twin);
        self.navigate_uid(uid, path, false, None, false);
    }

    /// Opens the selected folder (or the folder of the selected file) in a new tab, in this
    /// pane or the other one.
    pub fn open_in_tab(&mut self, other: bool) {
        let a = self.active;
        let (path, select) = self.target_folder();
        self.open_path_in_tab(a, if other { 1 - a } else { a }, path, select);
    }

    /// Opens the selected folder (or the folder of the selected file) in a new window.
    pub fn open_in_window(&mut self) {
        let (path, select) = self.target_folder();
        self.open_path_in_window(self.active, path, select);
    }

    /// The selected folder, or the folder of the selected file and that file's name; with
    /// nothing selected, the folder the active pane shows.
    fn target_folder(&self) -> (String, Option<String>) {
        let p = &self.panes[self.active];
        match p.target_items().first() {
            Some(it) if it.is_dir => (it.path.clone(), None),
            Some(it) => (vfs::parent(&it.path).unwrap_or_else(|| p.path.clone()), Some(it.name.clone())),
            None => (p.path.clone(), None),
        }
    }

    /// Opens a folder on this Mac in a new tab of the active pane; for a file (or an app
    /// bundle), its folder with it selected.
    pub fn open_local_path(&mut self, path: &std::path::Path) {
        let is_app = path.extension().is_some_and(|ext| ext == "app");
        let (dir, select) = if path.is_dir() && !is_app {
            (path.to_path_buf(), None)
        } else {
            match (path.parent(), path.file_name()) {
                (Some(parent), Some(name)) if parent.is_absolute() => (parent.to_path_buf(), Some(name.to_string_lossy().into_owned())),
                _ => return,
            }
        };
        let side = self.active;
        self.open_local_tab_selecting(side, dir.to_string_lossy().into_owned(), select);
    }

    /// Opens a folder of `from`'s place in a new tab of `to`.
    pub fn open_path_in_tab(&mut self, from: usize, to: usize, path: String, select: Option<String>) {
        let mut t = self.panes[from].twin();
        t.path = path.clone();
        t.entries.clear();
        let uid = self.add_tab(to, t);
        self.navigate_uid(uid, path, false, select, false);
    }

    /// Opens a folder of `from`'s place in a new window. A server folder gets a connection of
    /// its own there: a window closing its tabs must not disconnect another window's.
    pub fn open_path_in_window(&mut self, from: usize, path: String, select: Option<String>) {
        let src = &self.panes[from];
        if src.connecting() {
            return;
        }
        let mut tab = src.twin();
        tab.conn = local_conn();
        tab.on_server = false;
        tab.path = path;
        tab.entries.clear();
        self.want_new_window = Some(WindowRequest::Folder { tab: Box::new(tab), select });
    }

    /// Opens a sidebar folder, on this Mac or a server, in a new window.
    pub fn open_sidebar_item_in_window(&mut self, item: &crate::sidebar::Item) {
        use crate::sidebar::Item as S;
        let mut tab = match item {
            S::Folder { path, .. } => Pane::local(path.clone()),
            S::Remote { fav, path, .. } => {
                let Some(mut f) = self.favorites.iter().find(|f| f.id == *fav).cloned() else { return };
                f.password.clear();
                let mut t = Pane::local(path.clone());
                t.title = f.display_name();
                t.protocol = Some(f.protocol);
                t.server = Some(f);
                t
            }
            S::Server { .. } => return,
        };
        tab.view = self.panes[self.active].view;
        self.want_new_window = Some(WindowRequest::Folder { tab: Box::new(tab), select: None });
    }

    /// Puts what was asked for into this window, which has just opened.
    pub fn show_in_new_window(&mut self, what: WindowRequest) {
        match what {
            WindowRequest::Fresh => {}
            WindowRequest::Workspace(ws) => self.open_workspace(&ws),
            WindowRequest::Folder { mut tab, select } => {
                // in place of the home folder a fresh window starts with
                self.panes.sides[0] = Side { tabs: vec![Pane::blank()], cur: 0 };
                let path = tab.path.clone();
                match tab.server.clone() {
                    Some(mut f) => {
                        f.password = if tab.secret.is_empty() { favorites::load_password(&f) } else { tab.secret.clone() };
                        // like a workspace's server tab: kept in the session while it connects,
                        // and back to this Mac if that fails
                        tab.pending_select = select;
                        let uid = self.add_tab(0, *tab);
                        self.connect_uid(uid, f, Some(path));
                    }
                    None => {
                        let uid = self.add_tab(0, *tab);
                        self.navigate_uid(uid, path, false, select, false);
                    }
                }
            }
        }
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
        let undo = vec![Self::undo_new_file(p, &conn, &path)];
        self.run_ops(&format!("New File “{name}”"), vec![Op::CreateFile { conn, path }], undo, Some((uid, name)));
    }

    /// Undoing a new file: to the Trash on this Mac (it may have been edited since), deleted
    /// on servers.
    fn undo_new_file(p: &Pane, conn: &Conn, path: &str) -> Op {
        if p.is_remote() {
            Op::RemoveTree { conn: conn.clone(), path: path.to_string(), is_dir: false }
        } else {
            Op::Trash { conn: conn.clone(), path: path.to_string() }
        }
    }

    pub fn new_from_template(&mut self, side: usize, name: String, template: PathBuf) {
        let p = &self.panes[side];
        let path = vfs::join(&p.path, &name);
        let (conn, uid) = (p.conn.clone(), p.uid);
        let undo = vec![Self::undo_new_file(p, &conn, &path)];
        let op = Op::CreateFromTemplate { conn, template, path };
        self.run_ops(&format!("New File “{name}”"), vec![op], undo, Some((uid, name)));
    }

    /// Copies the chosen files into the Templates folder (a name already there asks first).
    pub fn save_as_template(&mut self, side: usize) {
        let p = &self.panes[side];
        let items: Vec<Item> = p.target_items().into_iter().filter(|i| !i.is_dir).collect();
        if items.is_empty() {
            self.show_dialog(Dialog::Message("Only files can be templates: choose one or more files, not folders.".into()));
            return;
        }
        let dir = self.templates.dir.clone();
        // made with the blank Office files, as on first use, if it isn't there yet
        if let Err(e) = crate::templates::seed(&dir) {
            self.show_dialog(Dialog::Message(format!("The Templates folder couldn't be made: {e}")));
            return;
        }
        let (conn, src_dir) = (p.conn.clone(), items_dir(&items, &p.path));
        let dest = Dest { conn: local_conn(), dir: dir.to_string_lossy().to_string(), title: "Templates".into(), local: true };
        self.start_transfer_to(Kind::Copy, conn, src_dir, items, dest, Policy::Ask);
    }

    pub fn open_templates_folder(&mut self, side: usize) {
        let dir = self.templates.dir.clone();
        let _ = crate::templates::seed(&dir);
        self.templates.invalidate();
        self.go_local(side, dir.to_string_lossy().to_string());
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
        let (conn, uid) = (p.conn.clone(), p.uid);
        let local = !p.is_remote();
        // each copy goes next to its original (items can come from unfolded folders)
        let mut by_dir: BTreeMap<String, Vec<Item>> = BTreeMap::new();
        for it in items {
            by_dir.entry(vfs::parent(&it.path).unwrap_or_else(|| p.path.clone())).or_default().push(it);
        }
        let (mut ops, mut undo, mut all, mut select) = (Vec::new(), Vec::new(), Vec::new(), None);
        for (dir, items) in by_dir {
            // free whether or not the place ignores letter case (the undo steps below name
            // it); on this Mac the disk is asked too (accents can be stored two ways)
            let mut taken: HashSet<String> = p.names_in(&dir).into_iter().map(|n| n.to_lowercase()).collect();
            let on_disk = |x: &str| local && std::fs::symlink_metadata(vfs::join(&dir, x)).is_ok();
            let items: Vec<Item> = items
                .into_iter()
                .map(|mut it| {
                    let n = vfs::copy_name(&it.name, it.is_dir, &|x| taken.contains(&x.to_lowercase()) || on_disk(x));
                    taken.insert(n.to_lowercase());
                    it.to_name = Some(n);
                    it
                })
                .collect();
            for it in &items {
                let at = vfs::join(&dir, it.dst_name());
                undo.push(if local { Op::Trash { conn: conn.clone(), path: at } } else { Op::RemoveTree { conn: conn.clone(), path: at, is_dir: it.is_dir } });
            }
            if let Some(it) = items.last() {
                select = Some((uid, p.key_in(&dir, it.dst_name())));
            }
            all.extend(items.iter().cloned());
            ops.push(Op::Transfer { kind: Kind::Copy, src: conn.clone(), items, dst: conn.clone(), dst_dir: dir, policy: Policy::Rename });
        }
        let label = format!("Duplicate of {}", Self::what(&all));
        self.run_ops(&label, ops, undo, select);
    }

    pub fn make_links(&mut self, side: usize, alias: bool) {
        let p = &self.panes[side];
        let items = p.target_items();
        if items.is_empty() {
            return;
        }
        let (conn, uid) = (p.conn.clone(), p.uid);
        let mut ops = Vec::new();
        let mut undo = Vec::new();
        let mut last = None;
        // each link goes next to its original (items can come from unfolded folders)
        let mut taken: HashMap<String, HashSet<String>> = HashMap::new();
        for it in &items {
            let dir = vfs::parent(&it.path).unwrap_or_else(|| p.path.clone());
            let taken = taken.entry(dir.clone()).or_insert_with(|| p.names_in(&dir));
            let base = if alias { format!("{} alias", it.name) } else { format!("{} symlink", it.name) };
            let name = vfs::unique_name(&base, false, &|x| taken.contains(x));
            taken.insert(name.clone());
            let path = vfs::join(&dir, &name);
            let name = p.key_in(&dir, &name);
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
        let all_have = !items.is_empty() && items.iter().all(|it| p.entry_at(&it.path).is_some_and(|e| e.tags.iter().any(|t| t == tag)));
        let conn = p.conn.clone();
        let mut ops = Vec::new();
        let mut undo = Vec::new();
        if !p.local_like() {
            return;
        }
        for it in &items {
            let old: Vec<String> = p.entry_at(&it.path).map(|e| e.tags.clone()).unwrap_or_default();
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
        let shown = self.panes[a].visible(self.show_hidden(), &self.filters[a]);
        let p = &mut self.panes[a];
        for i in shown {
            let n = p.entries[i].name.clone();
            if vfs::matches_any(&pats, p.entries[i].leaf()) {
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
        self.open_terminal(a, dir);
    }

    /// Opens the terminal app in a folder of the pane (an SSH session for SFTP servers).
    /// The terminal app is driven off the main thread: iTerm's AppleScript can take a while.
    pub fn open_terminal(&mut self, side: usize, dir: String) {
        let p = &self.panes[side];
        if p.connecting() {
            self.dialog = Some(Dialog::Message(format!("{} isn't connected yet.", p.title)));
            return;
        }
        let app = self.settings.terminal.clone();
        let job: Res<Box<dyn FnOnce() -> Res<()> + Send>> = match (p.protocol, &p.server) {
            (None, _) => Ok(Box::new(move || crate::mac::open_terminal_at(&app, std::path::Path::new(&dir)))),
            // ssh reads ~/.ssh/config for the host itself, user and port included
            (Some(Protocol::Sftp), Some(f)) => {
                let f = f.clone();
                Ok(Box::new(move || crate::mac::open_terminal_ssh(&app, f.username.trim(), &f.host, f.port, &f.key_path, &dir)))
            }
            (Some(Protocol::Smb), _) if dir.trim_matches('/').is_empty() => Err("Open a share first.".into()),
            // where the share is mounted comes from its connection, which a job may be using
            (Some(Protocol::Smb), _) => {
                let conn = p.conn.clone();
                Ok(Box::new(move || {
                    let l = lock(&conn)
                        .local_path(&dir)
                        .ok_or_else(|| "The terminal couldn't be opened there: the share isn't mounted on this Mac.".to_string())?;
                    crate::mac::open_terminal_at(&app, &l)
                }))
            }
            _ => Err("Terminal can be opened on this Mac, on mounted shares and on SFTP servers.".into()),
        };
        match job {
            Ok(job) => {
                let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let result = job().map_err(|e| if e.contains("couldn't be opened") { e } else { format!("The terminal app couldn't be opened.\n\n{e}") });
                    let _ = tx.send(Msg::Opened { result });
                    ctx.request_repaint();
                });
            }
            Err(e) => self.dialog = Some(Dialog::Message(e)),
        }
    }

    pub fn reveal_in_finder(&mut self) {
        let a = self.active;
        let p = &self.panes[a];
        let path = p.target_items().first().map(|i| i.path.clone()).unwrap_or_else(|| p.path.clone());
        const ONLY: &str = "Only items on this Mac or on mounted shares can be shown in Finder.";
        if p.connecting() {
            self.dialog = Some(Dialog::Message(format!("{} isn't connected yet.", p.title)));
            return;
        }
        if !p.local_like() {
            self.dialog = Some(Dialog::Message(ONLY.into()));
            return;
        }
        // a share's folder on this Mac comes from its connection, which a job may be using
        let now = p.local_paths_now(std::slice::from_ref(&path)).and_then(|v| v.into_iter().next());
        let (conn, tx, ctx) = (p.conn.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let local = now.or_else(|| lock(&conn).local_path(&path));
            match local {
                Some(l) => {
                    let _ = crate::mac::reveal_in_finder(&l);
                }
                None => {
                    let _ = tx.send(Msg::Opened { result: Err(ONLY.into()) });
                    ctx.request_repaint();
                }
            }
        });
    }

    /// Turns app icons read in the background into textures. Call once a frame.
    pub fn poll_app_icons(&mut self) {
        let done = std::mem::take(&mut *self.app_icons_done.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        for (path, icon) in done {
            let img = egui::ColorImage::from_rgba_unmultiplied([icon.width, icon.height], &icon.rgba);
            let tex = self.ctx.load_texture(format!("app-icon:{}", path.display()), img, egui::TextureOptions::LINEAR);
            self.app_icons.insert(path, Some(tex));
        }
    }

    /// Apps that can open files like `name`, cached by extension.
    pub fn apps_for(&mut self, side: usize, name: &str) -> Vec<crate::mac::AppInfo> {
        let ext = vfs::file_name(name).rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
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
        // icons load off the UI thread (about 30 ms each the first time); the menu shows each as it arrives
        let missing: Vec<PathBuf> = apps.iter().take(25).map(|a| a.path.clone()).filter(|path| !self.app_icons.contains_key(path)).collect();
        if !missing.is_empty() {
            for path in &missing {
                self.app_icons.insert(path.clone(), None);
            }
            let done = self.app_icons_done.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                for path in missing {
                    // 32 px: sharp at the menu's 16 points on Retina screens
                    if let Some(icon) = crate::mac::file_icon(&path, 32.0) {
                        done.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((path, icon));
                        ctx.request_repaint();
                    }
                }
            });
        }
        self.apps_cache.insert(ext, apps.clone());
        apps
    }

    // -------------------------------------------------------------- workspaces

    pub fn current_workspace(&self, name: String) -> Workspace {
        let tab = |p: &Pane| WsTab { server: p.server.clone(), path: p.path.clone(), pinned: p.pinned, view: p.view };
        Workspace {
            name,
            sides: [
                self.panes.sides[0].tabs.iter().filter(|p| !p.blank && !p.placeholder).map(tab).collect(),
                self.panes.sides[1].tabs.iter().filter(|p| !p.blank && !p.placeholder).map(tab).collect(),
            ],
            current: [self.panes.sides[0].cur, self.panes.sides[1].cur],
            active: self.active,
        }
    }

    /// The window's title, for Mission Control, ⌘` and the Window menu: the workspace it
    /// has open, else the current tab of the active pane.
    pub fn window_title(&mut self) -> String {
        if let Some(name) = &self.workspace {
            if self.workspaces.iter().any(|w| &w.name == name) {
                return name.clone();
            }
            self.workspace = None;
            self.session_changed();
        }
        self.panes[self.active].tab_name()
    }

    pub fn open_workspace(&mut self, ws: &Workspace) {
        if !ws.name.is_empty() {
            self.workspace = Some(ws.name.clone());
            self.session_changed();
        } else {
            self.workspace = None;
        }
        let mut pending = Vec::new();
        for side in 0..2 {
            let mut tabs = Vec::new();
            for t in &ws.sides[side] {
                let mut p = Pane::local(t.path.clone());
                p.pinned = t.pinned;
                p.view = t.view;
                p.group_by = self.settings.default_group_by;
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
                t.stop_background();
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
        // whatever is selected, an open Quick Look can be closed
        if matches!(action, QuickLook) && crate::quicklook::is_open() {
            return true;
        }
        let p = &self.panes[self.active];
        if p.blank {
            // an empty panel: only what makes or finds a tab
            return matches!(
                action,
                NewWindow | CloseWindow | CloseTab | NewTab | ReopenTab | Connect | DisconnectAll | Settings | CheckForUpdates | QuickOpen | OpenTemplatesFolder | SwitchPane | SwapPanes | SideBySide | TopBottom | SinglePane | ToggleSidebar | CustomizeToolbar | ShowHidden | KeepFoldersFirst | AutoSizes | SyncBrowsing | SaveWorkspace | EmptyTrash | Undo | Redo | Home
            ) && match action {
                // with no tab open anywhere in the window, ⌘W closes the window
                CloseTab => self.no_tabs_open(),
                SaveWorkspace => !self.no_tabs_open(),
                ReopenTab => !self.closed.is_empty(),
                Undo => !self.undo.is_empty(),
                Redo => !self.redo.is_empty(),
                CheckForUpdates => !self.checking_updates,
                DisconnectAll => connections::any_open(),
                _ => true,
            };
        }
        let has = !p.selected.is_empty() || p.cursor.is_some();
        let sel = !p.selected.is_empty();
        let local_like = p.local_like();
        let other_open = !self.panes[1 - self.active].blank;
        match action {
            CloseTab => !p.pinned,
            ReopenTab => !self.closed.is_empty(),
            NextTab | PrevTab => self.panes.sides[self.active].tabs.len() > 1,
            Open | QuickLook | Duplicate | MakeSymlink | Rename | MultiRename | MoveToTrash | DeleteNow | CopyPath | Cut | Copy => has,
            Paste => self.can_paste(),
            MakeAlias => has && local_like,
            SaveAsTemplate => has && p.target_items().iter().any(|i| !i.is_dir),
            CopyToOther | MoveToOther => sel && other_open,
            SyncTo => other_open,
            Disconnect => p.is_remote(),
            DisconnectAll => connections::any_open(),
            Undo => !self.undo.is_empty(),
            Redo => !self.redo.is_empty(),
            Back => !p.back.is_empty(),
            Forward => !p.fwd.is_empty(),
            Up => vfs::parent(&p.path).is_some(),
            // a tab still connecting has no folder to show yet
            OpenInNewWindow => !p.connecting(),
            OpenInTerminal => !p.is_remote() || matches!(p.protocol, Some(Protocol::Sftp) | Some(Protocol::Smb)),
            RevealInFinder => local_like,
            CalcSize => p.entries.iter().any(|e| e.is_dir),
            CheckForUpdates => !self.checking_updates,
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
            Action::KeepFoldersFirst => Some(self.settings.folders_first),
            Action::AutoSizes => Some(self.settings.auto_folder_sizes),
            Action::SyncBrowsing => Some(self.sync_browsing),
            Action::PinTab => Some(p.pinned),
            Action::SideBySide => Some(self.settings.split == crate::settings::Split::Vertical),
            Action::TopBottom => Some(self.settings.split == crate::settings::Split::Horizontal),
            Action::SinglePane => Some(self.settings.single_pane),
            _ => None,
        }
    }

    /// A command's title in menus, which can depend on the state (Undo …, Pin/Unpin …).
    pub fn menu_label(&self, a: Action) -> String {
        let p = &self.panes[self.active];
        let n = p.target_items().len();
        let what = |verb: &str| {
            let items = p.target_items();
            match items.len() {
                0 => verb.to_string(),
                1 => format!("{verb} “{}”", items[0].name),
                k => format!("{verb} {k} Items"),
            }
        };
        match a {
            Action::Undo => self.undo_label(),
            Action::Redo => self.redo_label(),
            Action::PinTab if p.pinned => "Unpin Tab".into(),
            Action::CheckForUpdates if self.checking_updates => "Checking for Updates…".into(),
            Action::ToggleSidebar => if self.settings.sidebar_hidden { "Show Sidebar".into() } else { "Hide Sidebar".into() },
            Action::Copy if n > 0 => what("Copy"),
            Action::Cut if n > 0 => what("Cut"),
            Action::SaveAsTemplate => {
                let files: Vec<Item> = p.target_items().into_iter().filter(|i| !i.is_dir).collect();
                match files.len() {
                    0 => "Save as Template".into(),
                    1 => format!("Save “{}” as Template", files[0].name),
                    k => format!("Save {k} Files as Templates"),
                }
            }
            Action::Paste => match &self.clip {
                Some(c) if c.items.len() == 1 => format!("{} “{}”", if c.cut { "Move" } else { "Paste" }, c.items[0].name),
                Some(c) => format!("{} {} Items", if c.cut { "Move" } else { "Paste" }, c.items.len()),
                None => "Paste".into(),
            },
            _ => a.label().to_string(),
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
            NewWindow => self.want_new_window = Some(WindowRequest::Fresh),
            CloseWindow => self.want_close_window = true,
            NewTab => self.new_tab(a),
            ReopenTab => self.reopen_tab(),
            CloseAllTabs => self.close_all_tabs(a),
            OpenInNewTab => self.open_in_tab(false),
            OpenInNewWindow => self.open_in_window(),
            Permissions => self.open_info(a),
            Cut => self.copy_items(true),
            Copy => self.copy_items(false),
            Paste => self.paste(a),
            AddToFavorites => self.add_to_favorites(a, None),
            SideBySide | TopBottom => {
                self.settings.split = if action == SideBySide { crate::settings::Split::Vertical } else { crate::settings::Split::Horizontal };
                self.settings.single_pane = false;
                self.settings_changed();
            }
            SinglePane => {
                self.settings.single_pane = !self.settings.single_pane;
                self.settings_changed();
            }
            ToggleSidebar => {
                self.settings.sidebar_hidden = !self.settings.sidebar_hidden;
                self.settings_changed();
            }
            CustomizeToolbar => {
                self.dialog = Some(Dialog::CustomizeToolbar { items: self.settings.toolbar.clone(), drag: None })
            }
            CloseTab if self.no_tabs_open() => self.want_close_window = true,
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
            NewFolder => self.start_inline_new(a, true),
            NewFile => self.start_inline_new(a, false),
            SaveAsTemplate => self.save_as_template(a),
            OpenTemplatesFolder => self.open_templates_folder(a),
            Open => {
                let items = self.panes[a].target_items();
                if items.len() == 1 {
                    let key = self.panes[a].key_of(&items[0]);
                    self.open_entry(a, &key);
                } else {
                    let files = items.into_iter().filter(|i| !i.is_dir).map(|i| i.path).collect::<Vec<_>>();
                    if !files.is_empty() {
                        self.open_files(a, files, None);
                    }
                }
            }
            QuickLook => self.quick_look(),
            GetInfo => self.get_info(a),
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
            DisconnectAll => self.want_disconnect = Some(None),
            Undo => self.undo_last(),
            Redo => self.redo_last(),
            SelectAll => {
                let shown = self.panes[a].selectable(self.show_hidden(), &self.filters[a]);
                let p = &mut self.panes[a];
                p.selected = shown.iter().map(|&i| p.entries[i].name.clone()).collect();
            }
            InvertSelection => {
                let shown = self.panes[a].selectable(self.show_hidden(), &self.filters[a]);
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
            KeepFoldersFirst => {
                self.settings.folders_first = !self.settings.folders_first;
                self.resort_all();
                self.settings_changed();
            }
            CalcSize => {
                let p = &self.panes[a];
                let names: Vec<String> = p.target_items().iter().filter(|i| i.is_dir).map(|i| p.key_of(i)).collect();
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
            Home if self.panes[a].blank => {
                let h = home_path();
                self.go_local(a, h);
            }
            Home => {
                let home = self.panes[a].home.clone();
                self.navigate(a, home, true, None);
            }
            GoToFolder => self.dialog = Some(Dialog::GoToFolder { text: String::new() }),
            QuickOpen => self.dialog = Some(Dialog::QuickOpen { query: String::new(), sel: 0 }),
            OpenInOtherPane => self.open_in_tab(true),
            SwapPanes => self.swap_panes(),
            ClonePane => self.clone_pane(),
            SwitchPane => self.active = 1 - a,
            OpenInTerminal => self.open_in_terminal(),
            RevealInFinder => self.reveal_in_finder(),
            SaveWorkspace => {
                let name = format!("Workspace {}", self.workspaces.len() + 1);
                self.dialog = Some(Dialog::SaveWorkspace { name });
            }
            Settings => self.dialog = Some(Dialog::Settings { tab: 0, recording: None, filter: String::new() }),
            CheckForUpdates => {
                self.want_update_check = true;
                self.ctx.request_repaint();
            }
        }
    }

    // -------------------------------------------------------------- updates

    /// Tells the person what an update check found. `asked`: they chose Check for Updates, so
    /// they hear back whatever the answer; the daily check only speaks up about a new version.
    /// False when that has to wait, as the person is typing or has a dialog open.
    pub fn on_latest(&mut self, asked: bool, result: &Res<crate::update::Release>) -> bool {
        let release = match result {
            Ok(release) => release,
            Err(e) => {
                if asked {
                    self.show_dialog(Dialog::Message(format!("Couldn't check for updates.\n\n{e}")));
                }
                return true;
            }
        };
        let wanted = asked || (self.settings.auto_update_check && release.version != self.settings.skipped_version);
        let tell = wanted && release.is_newer();
        if tell && !asked && (self.typing || self.inline_edit.is_some() || self.dialog.is_some() || !self.waiting_dialogs.is_empty()) {
            return false;
        }
        self.settings.last_update_check = crate::update::now_secs();
        self.settings_changed();
        if tell {
            self.show_dialog(Dialog::Update(release.clone()));
        } else if asked {
            let text = format!("You're up to date.\n\nFlyExplorer {} is the latest version.", crate::update::CURRENT);
            self.show_dialog(Dialog::Message(text));
        }
        true
    }

    /// Opens a release's page in the browser.
    pub fn open_release_page(&self, page: String) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Opened { result: crate::mac::open_page(&page) });
            ctx.request_repaint();
        });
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
        for e in p.visible(self.show_hidden(), "").into_iter().map(|i| &p.entries[i]) {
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
        for v in &self.devices {
            add(v.name.clone(), if v.network { "network share" } else { "device" }, QoTarget::Local(v.path.clone()), 2);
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

/// Grouping bucket `(sort_rank, display_title)` for an entry under `GroupBy`.
pub fn group_label(e: &Entry, by: GroupBy, pane: &Pane) -> (u8, String) {
    match by {
        GroupBy::None => (0, String::new()),
        GroupBy::Kind => {
            if e.is_dir {
                return if e.name.ends_with(".app") { (1, "Applications".into()) } else { (0, "Folders".into()) };
            }
            let ext = e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
            match ext.as_str() {
                "png" | "jpg" | "jpeg" | "gif" | "heic" | "webp" | "tiff" | "svg" | "bmp" | "ico" | "psd" => (2, "Images".into()),
                "pdf" | "txt" | "md" | "rtf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv" | "tex" => (3, "Documents".into()),
                "rs" | "js" | "jsx" | "ts" | "tsx" | "py" | "go" | "c" | "cpp" | "h" | "hpp" | "swift" | "java" | "kt" | "rb" | "php"
                | "cs" | "lua" | "zig" | "html" | "css" | "scss" | "vue" | "svelte" | "json" | "toml" | "yml" | "yaml" | "xml" | "sh"
                | "sql" => (4, "Source Code".into()),
                "mp3" | "wav" | "m4a" | "flac" | "aac" | "ogg" => (5, "Audio".into()),
                "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => (6, "Movies".into()),
                "zip" | "gz" | "tar" | "tgz" | "7z" | "rar" | "dmg" | "xz" | "bz2" => (7, "Archives".into()),
                _ => (8, "Other".into()),
            }
        }
        GroupBy::DateModified => {
            use chrono::{Datelike, Local};
            let Some(t) = e.modified else { return (255, "No Date".into()) };
            let d: chrono::DateTime<Local> = t.into();
            let date = d.date_naive();
            let today = Local::now().date_naive();
            let days = today.signed_duration_since(date).num_days();
            if days <= 0 {
                (0, "Today".into())
            } else if days == 1 {
                (1, "Yesterday".into())
            } else if days <= 7 {
                (2, "Previous 7 Days".into())
            } else if days <= 30 {
                (3, "Previous 30 Days".into())
            } else if date.year() == today.year() {
                (4, "Earlier This Year".into())
            } else {
                let rank = (2100 - date.year().clamp(1900, 2095)) as u8;
                (rank, date.year().to_string())
            }
        }
        GroupBy::Size => {
            if e.is_dir {
                return (0, "Folders".into());
            }
            match pane.entry_size(e) {
                None => (5, "Unknown".into()),
                Some(0) => (4, "Empty (0 B)".into()),
                Some(s) if s < 1_000_000 => (3, "Small (< 1 MB)".into()),
                Some(s) if s <= 100_000_000 => (2, "Medium (1–100 MB)".into()),
                Some(_) => (1, "Large (> 100 MB)".into()),
            }
        }
        GroupBy::NameInitial => {
            let Some(ch) = e.name.chars().next() else { return (27, "#".into()) };
            if ch.is_ascii_digit() {
                (0, "0–9".into())
            } else if ch.is_ascii_alphabetic() {
                let u = ch.to_ascii_uppercase();
                ((u as u8 - b'A') + 1, u.to_string())
            } else {
                (27, "#".into())
            }
        }
        GroupBy::Tags => {
            if let Some(first) = e.tags.first() {
                (0, first.clone())
            } else {
                (1, "Untagged".into())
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
    let mut used = HashSet::new();
    for path in paths {
        match c.local_path(path) {
            Some(p) => out.push(p),
            None => {
                // two files of one name (from unfolded folders) each get their own copy
                let name = vfs::file_name(path);
                let mut dir = std::env::temp_dir().join("FlyExplorer open");
                let mut n = 1;
                while !used.insert(dir.join(name.to_lowercase())) {
                    n += 1;
                    dir = std::env::temp_dir().join("FlyExplorer open").join(n.to_string());
                }
                let _ = std::fs::create_dir_all(&dir);
                let to = dir.join(&name);
                c.download(path, &to, &mut |_| {})?;
                out.push(to);
            }
        }
    }
    Ok(out)
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Where an SFTP favorite really goes, with what ~/.ssh/config says for its host:
/// HostName, User, Port, IdentityFile, ProxyJump and ProxyCommand. What the favorite itself
/// sets wins over the config.
pub fn sftp_target(f: &Favorite) -> crate::sftp::Target {
    let alias = f.host.trim();
    let c = crate::sshconfig::resolve(alias);
    let host = c.hostname.clone().unwrap_or_else(|| alias.to_string());
    let port = if f.port == 0 || (f.port == 22 && c.port.is_some()) { c.port.unwrap_or(22) } else { f.port };
    let user = if f.username.trim().is_empty() { c.user.clone().unwrap_or_default() } else { f.username.trim().to_string() };
    let mut identities = c.identity_files.clone();
    for d in crate::sshconfig::default_identities() {
        if !identities.contains(&d) {
            identities.push(d);
        }
    }
    let hostport = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let proxy = if let Some(j) = &c.proxy_jump {
        let hops: Vec<&str> = j.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        let mut cmd = String::from("exec ssh -o BatchMode=yes");
        if hops.len() > 1 {
            cmd += &format!(" -J {}", sh_quote(&hops[..hops.len() - 1].join(",")));
        }
        cmd += &format!(" -W {} {}", sh_quote(&hostport), sh_quote(hops.last().copied().unwrap_or_default()));
        Some(cmd)
    } else {
        c.proxy_command.as_ref().map(|pc| {
            pc.replace("%%", "\u{1}")
                .replace("%h", &host)
                .replace("%p", &port.to_string())
                .replace("%r", &user)
                .replace("%n", alias)
                .replace('\u{1}', "%")
        })
    };
    crate::sftp::Target { host, port, user, pass: f.password.clone(), key_path: f.key_path.clone(), identities, proxy }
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
        Protocol::Sftp => Box::new(crate::sftp::SftpVfs::connect(&sftp_target(f), &f.encoding)?),
        Protocol::Webdav => Box::new(crate::webdav::WebDavVfs::connect(host, port, &f.username, &f.password, &f.path, false)?),
        Protocol::Webdavs => Box::new(crate::webdav::WebDavVfs::connect(host, port, &f.username, &f.password, &f.path, true)?),
        Protocol::Smb => Box::new(crate::smb::SmbVfs::connect(host, port, &f.username, &f.password, &f.path)?),
    };
    let start = start_folder(&mut *v, f)?;
    Ok((v, start))
}

/// The folder a connection to `f` starts in.
pub fn start_folder(v: &mut dyn Vfs, f: &Favorite) -> Res<String> {
    let uses_own_start = matches!(f.protocol, Protocol::Smb | Protocol::Webdav | Protocol::Webdavs);
    if !f.path.trim().is_empty() && !uses_own_start {
        let p = f.path.trim();
        Ok(if p.starts_with('/') { p.to_string() } else { vfs::join(&v.home()?, p) })
    } else {
        v.home()
    }
}

/// An update check: one for the whole app, whichever windows come and go meanwhile.
struct UpdateCheck {
    /// The person chose Check for Updates (else it is the daily check).
    asked: bool,
    answer: Receiver<Res<crate::update::Release>>,
    /// GitHub's answer, until a window has shown it.
    result: Option<Res<crate::update::Release>>,
}

/// Owns all open FlyExplorer windows and keeps the app alive when every window is closed.
pub struct AppHost {
    pub root: App,
    pub root_visible: bool,
    pub extras: Vec<(egui::ViewportId, App)>,
    next_win_id: u64,
    /// `0` = root window, `1 + i` = `extras[i]`.
    pub focused: usize,
    pub quitting: bool,
    pub pending_root_geom: Option<(Option<[f32; 2]>, [f32; 2], bool)>,
    last_glass: bool,
    last_theme: crate::theme::ThemeId,
    last_shared_rev: u64,
    pub session_dirty: Option<Instant>,
    pub extras_need_glass: bool,
    update_check: Option<UpdateCheck>,
    /// When the daily update check last ran, whether or not GitHub answered.
    update_tried: Option<Instant>,
}

impl AppHost {
    pub fn new(cc: &eframe::CreationContext<'_>, screenshot: Option<PathBuf>) -> Self {
        let mut root = App::new(cc, screenshot.clone());
        root.managed_by_host = true;
        #[cfg(target_os = "macos")]
        if screenshot.is_none() {
            crate::mac::watch_reopen(cc.egui_ctx.clone());
        }
        let last_glass = root.settings.liquid_glass;
        let last_theme = root.settings.theme;
        let last_shared_rev = root.shared_rev;
        let mut host = Self {
            root,
            root_visible: true,
            extras: Vec::new(),
            next_win_id: 1,
            focused: 0,
            quitting: false,
            pending_root_geom: None,
            last_glass,
            last_theme,
            last_shared_rev,
            session_dirty: None,
            extras_need_glass: false,
            update_check: None,
            update_tried: None,
        };
        if screenshot.is_none() && host.root.settings.reopen_last_tabs {
            if let Some(sess) = settings::load_session() {
                for ws in sess.window_list().into_iter().skip(1) {
                    host.open_new_window(&cc.egui_ctx, Some(ws));
                }
            }
        }
        host.focused = 0;
        host
    }

    /// Asks GitHub for the latest release, or joins the check that is running. An answer that
    /// is already in and waiting to be shown may be old: the person asking gets a new one.
    pub fn check_for_updates(&mut self, asked: bool) {
        if let Some(check) = self.update_check.as_mut().filter(|check| check.result.is_none()) {
            check.asked |= asked;
            return;
        }
        let (tx, answer) = channel();
        let ctx = self.root.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::update::latest());
            ctx.request_repaint();
        });
        self.update_check = Some(UpdateCheck { asked, answer, result: None });
    }

    /// Starts the update checks that are asked for or due, and shows what they found in the
    /// front window. With every window closed the answer waits for one. Runs every frame.
    pub fn poll_updates(&mut self) {
        let mut asked = false;
        for win in std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, win)| win)) {
            asked |= std::mem::take(&mut win.want_update_check);
        }
        if asked {
            self.check_for_updates(true);
        }
        let settings = &self.root.settings;
        if self.update_check.is_none()
            && self.root.screenshot.is_none()
            && self.root_visible
            && settings.auto_update_check
            && self.update_tried.is_none_or(|at| at.elapsed() >= crate::update::TRY_AGAIN)
            && crate::update::due(settings.last_update_check, crate::update::now_secs())
        {
            self.update_tried = Some(Instant::now());
            self.check_for_updates(false);
        }
        if let Some(mut check) = self.update_check.take() {
            if check.result.is_none() {
                check.result = match check.answer.try_recv() {
                    Ok(result) => Some(result),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(Err("The check stopped unexpectedly.".into())),
                };
            }
            let shown = match &check.result {
                Some(result) if self.root_visible => self.focused_app_mut().on_latest(check.asked, result),
                _ => false,
            };
            if !shown && check.result.is_some() && !check.asked && !self.root_visible {
                // it would be old by the time a window opens: the daily check runs again then
                self.update_tried = None;
            } else if !shown {
                if check.result.is_some() && self.root_visible {
                    // look again soon: closing a dialog or leaving a text field draws no new frame
                    self.root.ctx.request_repaint_after(Duration::from_secs(1));
                }
                self.update_check = Some(check);
            }
        }
        // with every window closed the menu offers the check again: it opens one for the answer
        let checking = self.root_visible && self.update_check.as_ref().is_some_and(|check| check.asked);
        for win in std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, win)| win)) {
            win.checking_updates = checking;
        }
    }

    pub fn reopen_last_window(&mut self, ctx: &egui::Context) {
        // a window closed once it had no tab left comes back as a fresh one, like ⌘N
        if !self.root_visible && self.root.no_tabs_open() {
            self.open_new_window(ctx, None);
            return;
        }
        if !self.root_visible {
            self.root_visible = true;
            self.focused = 0;
            self.pending_root_geom = Some((self.root.win_pos, self.root.win_size, self.root.win_maximized));
            #[cfg(target_os = "macos")]
            crate::mac::activate_app();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.extras_need_glass = true;
            ctx.request_repaint();
        }
    }

    /// Disconnects a server in every window, or (None) all servers, also those no tab shows.
    pub fn disconnect_servers(&mut self, server: Option<&Favorite>) {
        let conns = connections::all(server);
        for win in std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, win)| win)) {
            win.leave_servers(server);
            conns.iter().for_each(|conn| win.forget(conn));
        }
        connections::close_all(server);
    }

    /// Opens a window showing a folder or a workspace (or a fresh one, like ⌘N).
    pub fn open_window_showing(&mut self, ctx: &egui::Context, what: WindowRequest) {
        self.open_new_window(ctx, None);
        self.focused_app_mut().show_in_new_window(what);
    }

    pub fn open_workspace_window(&mut self, ctx: &egui::Context, index: usize) {
        if let Some(ws) = self.root.workspaces.get(index).cloned() {
            self.open_window_showing(ctx, WindowRequest::Workspace(ws));
        }
    }

    pub fn open_new_window(&mut self, ctx: &egui::Context, initial: Option<WindowSession>) {
        if !self.root_visible {
            if let Some(ws) = initial.as_ref() {
                self.root.apply_window_session(ws);
                self.pending_root_geom = Some((ws.pos, self.root.win_size, ws.maximized));
            } else {
                let mut fresh = App::with_ctx_window(ctx.clone(), None, false);
                fresh.menu = self.root.menu.take();
                fresh.ns_view = self.root.ns_view.take();
                fresh.file_icons = self.root.file_icons.clone();
                fresh.closed = std::mem::take(&mut self.root.closed);
                fresh.win_pos = self.root.win_pos;
                fresh.win_size = self.root.win_size;
                fresh.win_maximized = self.root.win_maximized;
                fresh.glass_on = self.root.glass_on;
                fresh.settings = self.root.settings.clone();
                fresh.favorites = self.root.favorites.clone();
                fresh.sidebar = self.root.sidebar.clone();
                fresh.workspaces = self.root.workspaces.clone();
                fresh.keymap = self.root.keymap.clone();
                fresh.shared_rev = self.last_shared_rev;
                fresh.is_secondary = false;
                fresh.managed_by_host = true;
                self.root.put_away();
                self.root = fresh;
                self.pending_root_geom = Some((self.root.win_pos, self.root.win_size, self.root.win_maximized));
            }
            self.root_visible = true;
            self.focused = 0;
            #[cfg(target_os = "macos")]
            crate::mac::activate_app();
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.extras_need_glass = true;
            ctx.request_repaint();
            return;
        }
        let interactive = initial.is_none();
        let id = self.next_win_id;
        self.next_win_id += 1;
        let vp_id = egui::ViewportId::from_hash_of(("fly-window", id));
        let mut win = App::with_ctx_window(ctx.clone(), None, false);
        win.is_secondary = true;
        win.managed_by_host = true;
        win.glass_on = self.root.glass_on;
        win.settings = self.root.settings.clone();
        win.favorites = self.root.favorites.clone();
        win.sidebar = self.root.sidebar.clone();
        win.workspaces = self.root.workspaces.clone();
        win.keymap = self.root.keymap.clone();
        win.shared_rev = self.last_shared_rev;

        if let Some(ws) = initial {
            win.apply_window_session(&ws);
        } else {
            let src = self.focused_app();
            win.win_size = src.win_size;
            win.win_pos = src.win_pos.map(|p| [p[0] + 28.0, p[1] + 28.0]);
        }
        self.extras.push((vp_id, win));
        self.focused = self.extras.len();
        self.session_dirty.get_or_insert_with(Instant::now);
        self.extras_need_glass = true;
        if interactive {
            #[cfg(target_os = "macos")]
            crate::mac::activate_app();
        }
        ctx.request_repaint();
    }

    pub fn focused_app_mut(&mut self) -> &mut App {
        match self.focused.checked_sub(1).filter(|i| *i < self.extras.len()) {
            Some(i) => &mut self.extras[i].1,
            None => &mut self.root,
        }
    }

    pub fn focused_app(&self) -> &App {
        if self.focused == 0 {
            &self.root
        } else {
            self.extras.get(self.focused - 1).map(|(_, a)| a).unwrap_or(&self.root)
        }
    }

    pub fn save_all_sessions(&self) {
        if self.root.screenshot.is_some() {
            return;
        }
        let mut windows = Vec::new();
        if self.root_visible {
            windows.push(self.root.window_session());
            for (_, a) in &self.extras {
                windows.push(a.window_session());
            }
        } else {
            windows.push(self.root.window_session());
        }
        let first = windows.first().cloned().unwrap_or_else(|| self.root.window_session());
        let closed = self
            .root
            .closed
            .iter()
            .map(|c| SavedClosedTab { side: c.side, server: c.server.clone(), path: c.path.clone(), view: c.view, pinned: c.pinned })
            .collect();
        settings::save_session(&Session {
            sides: first.sides,
            current: first.current,
            active: first.active,
            closed,
            windows,
        });
    }

    /// Gives every window its title (see `App::window_title`). Runs after `sync_shared`, so
    /// a rename or delete in one window reaches the others in the same frame.
    pub fn refresh_titles(&mut self, ctx: &egui::Context) {
        if self.root_visible {
            let title = self.root.window_title();
            if title != self.root.title_sent {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Title(title.clone()));
                self.root.title_sent = title;
            }
        }
        for (_, win) in &mut self.extras {
            let title = win.window_title();
            if title != win.title_sent {
                // an extra window takes its title from its ViewportBuilder on the next frame
                win.title_sent = title;
                ctx.request_repaint();
            }
        }
    }

    pub fn sync_shared(&mut self) {
        let mut renames = std::mem::take(&mut self.root.workspace_renames);
        for (_, a) in &mut self.extras {
            renames.append(&mut a.workspace_renames);
        }
        for (old, new) in &renames {
            for a in std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, a)| a)) {
                if a.workspace.as_ref() == Some(old) {
                    a.workspace = Some(new.clone());
                    a.session_changed();
                }
            }
        }
        // the window that ejected a volume has already left it
        let mut ejected = Vec::new();
        for (i, a) in std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, a)| a)).enumerate() {
            ejected.extend(a.ejected.drain(..).map(|volume| (i, volume)));
        }
        if !ejected.is_empty() {
            // the windows have drawn this frame already, with the volume still in the sidebar
            self.root.ctx.request_repaint();
        }
        for (from, volume) in &ejected {
            for (i, a) in std::iter::once(&mut self.root).chain(self.extras.iter_mut().map(|(_, a)| a)).enumerate() {
                a.devices_at = None;
                if i != *from {
                    a.leave_volume(volume);
                }
            }
        }
        let mut src_rev = self.last_shared_rev;
        let mut src_idx: Option<usize> = None;
        if self.root.shared_rev > src_rev {
            src_rev = self.root.shared_rev;
            src_idx = Some(0);
        }
        for (i, (_, a)) in self.extras.iter().enumerate() {
            if a.shared_rev > src_rev {
                src_rev = a.shared_rev;
                src_idx = Some(i + 1);
            }
        }
        if let Some(idx) = src_idx {
            let (settings, favorites, sidebar, workspaces, keymap) = {
                let s = if idx == 0 { &self.root } else { &self.extras[idx - 1].1 };
                (s.settings.clone(), s.favorites.clone(), s.sidebar.clone(), s.workspaces.clone(), s.keymap.clone())
            };
            self.last_shared_rev = src_rev;
            self.root.shared_rev = src_rev;
            if idx != 0 {
                self.root.settings = settings.clone();
                self.root.favorites = favorites.clone();
                self.root.sidebar = sidebar.clone();
                self.root.workspaces = workspaces.clone();
                self.root.keymap = keymap.clone();
            }
            for (i, (_, a)) in self.extras.iter_mut().enumerate() {
                a.shared_rev = src_rev;
                if idx != i + 1 {
                    a.settings = settings.clone();
                    a.favorites = favorites.clone();
                    a.sidebar = sidebar.clone();
                    a.workspaces = workspaces.clone();
                    a.keymap = keymap.clone();
                }
            }
            if settings.theme != self.last_theme {
                self.last_theme = settings.theme;
                self.root.apply_theme(&self.root.ctx);
            }
            if settings.liquid_glass != self.last_glass {
                self.last_glass = settings.liquid_glass;
                #[cfg(target_os = "macos")]
                let active = crate::mac::apply_liquid_glass_all(settings.liquid_glass);
                #[cfg(not(target_os = "macos"))]
                let active = false;
                self.root.glass_on = active;
                for (_, a) in &mut self.extras {
                    a.glass_on = active;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_folders_are_marked_wherever_shown() {
        let dir = |name: &str| Entry { name: name.into(), is_dir: true, ..Default::default() };
        let mut p = Pane::local("/a".into());
        p.entries = vec![dir("x"), dir("sub"), dir("sub/y"), Entry { name: "x.txt".into(), ..Default::default() }];
        p.cols.insert("/a/sub".into(), vec![dir("y")]);
        p.mark_cloud_folder("/a", "x", true);
        p.mark_cloud_folder("/a/sub", "y", true);
        let marked: Vec<&str> = p.entries.iter().filter(|e| e.not_downloaded).map(|e| e.name.as_str()).collect();
        assert_eq!(marked, ["x", "sub/y"]);
        assert!(p.cols["/a/sub"][0].not_downloaded);
        // an answer that it is all downloaded takes the cloud away
        p.mark_cloud_folder("/a", "x", false);
        assert!(!p.entries[0].not_downloaded);
        // folders elsewhere are left alone
        p.mark_cloud_folder("/b", "x", true);
        assert!(!p.entries[0].not_downloaded);
        // the root folder
        let mut root = Pane::local("/".into());
        root.entries = vec![dir("Users"), dir("Users/me")];
        root.mark_cloud_folder("/Users", "me", true);
        assert!(root.entries[1].not_downloaded);
    }

    #[test]
    fn cloud_answers_come_only_from_the_latest_check() {
        let dir = |name: &str| Entry { name: name.into(), is_dir: true, ..Default::default() };
        let mut p = Pane::local("/o/a".into());
        p.entries = vec![dir("x")];
        let (old, old_stop) = p.new_cloud_check("/o/a");
        let (new, _) = p.new_cloud_check("/o/a");
        assert!(old_stop.load(Ordering::Relaxed), "a newer check stops the one before");
        p.cloud_answer("/o/a", old, "x", true);
        assert!(!p.entries[0].not_downloaded, "a stale answer is dropped");
        p.cloud_answer("/o/a", new, "x", true);
        assert!(p.entries[0].not_downloaded);
        // a finished check is forgotten, and its column isn't looked through again
        p.cols.insert("/o/a".into(), vec![dir("x")]);
        assert!(!p.column_needs_cloud_check("/o/a"), "still running");
        p.cloud_check_done("/o/a", new);
        assert!(p.cloud_checks.is_empty());
        assert!(!p.column_needs_cloud_check("/o/a"));
        // going to a sibling keeps the parent's check (Columns view shows it) and stops the rest;
        // a column whose check was stopped is looked through again when it shows
        let (_, parent_stop) = p.new_cloud_check("/o");
        let (_, own_stop) = p.new_cloud_check("/o/a");
        let (_, preview_stop) = p.new_cloud_check("/o/a/sub");
        p.cols.insert("/o/a/sub".into(), vec![dir("deep")]);
        p.stop_cloud_checks_off("/o/b");
        assert!(!parent_stop.load(Ordering::Relaxed));
        assert!(own_stop.load(Ordering::Relaxed) && preview_stop.load(Ordering::Relaxed));
        assert!(p.cloud_checks.contains_key("/o") && p.cloud_checks.len() == 1);
        assert!(p.column_needs_cloud_check("/o/a/sub"));
        assert!(!p.column_needs_cloud_check("/o/c"), "not listed");
        p.stop_background();
        assert!(parent_stop.load(Ordering::Relaxed));
    }

    #[test]
    fn folding_stops_the_cloud_checks_inside() {
        let dir = |name: &str| Entry { name: name.into(), is_dir: true, ..Default::default() };
        let mut p = Pane::local("/o".into());
        p.entries = vec![dir("a"), dir("a/b"), dir("c")];
        p.expanded.insert("a".into());
        let (_, here_stop) = p.new_cloud_check("/o");
        let (_, a_stop) = p.new_cloud_check("/o/a");
        let (_, b_stop) = p.new_cloud_check("/o/a/b");
        p.fold("a");
        assert!(a_stop.load(Ordering::Relaxed) && b_stop.load(Ordering::Relaxed));
        assert!(!here_stop.load(Ordering::Relaxed));
        assert_eq!(p.cloud_checks.keys().collect::<Vec<_>>(), ["/o"]);
    }

    #[test]
    fn folders_keep_their_cloud_until_checked_again() {
        let entry = |name: &str, is_dir: bool, link: bool, cloud: bool| Entry { name: name.into(), is_dir, link, not_downloaded: cloud, ..Default::default() };
        let before = [entry("sub/a", true, false, true), entry("sub/l", true, true, true), entry("sub/f", false, false, true)];
        let mut list = vec![entry("a", true, false, false), entry("l", true, true, false), entry("f", false, false, false), entry("n", true, false, false)];
        keep_clouds(before.iter(), &mut list);
        let kept: Vec<&str> = list.iter().filter(|e| e.not_downloaded).map(|e| e.name.as_str()).collect();
        assert_eq!(kept, ["a"], "only folders that aren't links");
    }

    fn run_work(work: Work) -> (Res<()>, Output) {
        let (tx, rx) = std::sync::mpsc::channel();
        let retry = jobs::Retry { tries: 0, delay: std::time::Duration::ZERO };
        jobs::spawn(1, work, retry, Arc::new(AtomicBool::new(false)), tx, egui::Context::default());
        loop {
            if let Msg::JobDone { result, output, .. } = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("the job didn't finish") {
                return (result, output);
            }
        }
    }

    #[test]
    fn folders_and_workspaces_open_in_a_new_window() {
        let root = std::env::temp_dir().join(format!("flyexplorer-new-window-{}", std::process::id()));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("one.txt"), "1").unwrap();
        let png = root.join("unused.png");
        let window = || App::with_ctx_window(egui::Context::default(), Some(png.clone()), false);
        let here = root.to_string_lossy().to_string();
        let sub = format!("{here}/sub");
        let entry = |name: &str, is_dir: bool| Entry { name: name.into(), is_dir, ..Default::default() };
        let source = |select: &str| {
            let mut app = window();
            app.active = 1;
            let p = &mut app.panes[1];
            p.path = here.clone();
            p.view = ViewMode::Icons;
            p.entries = vec![entry("sub", true), entry("one.txt", false)];
            p.selected = [select.to_string()].into_iter().collect();
            app
        };
        let first_tabs = |app: &App| app.panes.sides[0].tabs.iter().map(|t| t.path.clone()).collect::<Vec<_>>();

        // ---- a folder: alone in the new window's first pane; the window it came from stays
        let mut app = source("sub");
        app.run_action(Action::OpenInNewWindow);
        assert_eq!(app.panes[1].path, here);
        assert_eq!(app.panes.sides[1].tabs.len(), 1);
        let mut new = window();
        new.show_in_new_window(app.want_new_window.take().expect("a window was asked for"));
        assert_eq!(first_tabs(&new), [sub.clone()]);
        assert_eq!(new.active, 0);
        assert_eq!(new.panes[0].view, ViewMode::Icons);
        assert!(new.panes[0].back.is_empty(), "Back must not lead to the home folder");

        // ---- a file: its folder, with the file selected once it is listed
        let mut app = source("one.txt");
        app.run_action(Action::OpenInNewWindow);
        let mut new = window();
        new.show_in_new_window(app.want_new_window.take().unwrap());
        assert_eq!(first_tabs(&new), [here.clone()]);
        let until = Instant::now() + Duration::from_secs(10);
        while new.panes[0].loading.is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            new.poll();
        }
        assert!(new.panes[0].selected.contains("one.txt"));

        // ---- a server folder: a connection of its own, and the tab's password goes along
        let mut app = source("sub");
        let mut server = Favorite::new();
        server.host = "127.0.0.1".into();
        server.port = 1;
        let conn = app.panes[1].conn.clone();
        let p = &mut app.panes[1];
        p.protocol = Some(server.protocol);
        p.server = Some(server);
        p.secret = "kept in memory".into();
        assert!(!app.enabled(Action::OpenInNewWindow), "still connecting");
        app.panes[1].on_server = true;
        app.run_action(Action::OpenInNewWindow);
        let request = app.want_new_window.take().unwrap();
        match &request {
            WindowRequest::Folder { tab, .. } => {
                assert!(!Arc::ptr_eq(&tab.conn, &conn));
                assert!(tab.is_remote() && !tab.on_server);
                assert_eq!((tab.path.as_str(), tab.secret.as_str()), (sub.as_str(), "kept in memory"));
            }
            _ => panic!("not a folder"),
        }
        let mut new = window();
        new.show_in_new_window(request);
        assert!(new.panes[0].connecting());
        assert_eq!(new.window_session().sides[0].len(), 1, "kept in the session while it connects");
        new.want_column(0, "/");
        assert!(new.panes[0].cols_pending.is_empty(), "this Mac's folders must not show as the server's");
        // nothing answers there: the window falls back to the home folder and says why
        let until = Instant::now() + Duration::from_secs(60);
        while new.dialog.is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            new.poll();
        }
        assert!(matches!(new.dialog, Some(Dialog::Message(_))));
        assert!(!new.panes[0].blank && !new.panes[0].is_remote());
        assert_eq!(new.panes[0].path, home_path());

        // ---- a workspace: its tabs and name, in the new window only
        let tab = |path: &str| settings::WsTab { server: None, path: path.into(), pinned: false, view: ViewMode::List };
        let ws = Workspace { name: "Work".into(), sides: [vec![tab(&here), tab(&sub)], vec![tab(&sub)]], current: [1, 0], active: 1 };
        let mut new = window();
        new.show_in_new_window(WindowRequest::Workspace(ws));
        assert_eq!(first_tabs(&new), [here.clone(), sub.clone()]);
        assert_eq!((new.panes[0].path.as_str(), new.active), (sub.as_str(), 1));
        assert_eq!(new.workspace.as_deref(), Some("Work"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn servers_stay_connected_until_disconnected() {
        use connections::tests::{fake, wait_for};
        let png = std::env::temp_dir().join(format!("flyexplorer-stay-{}.png", std::process::id()));
        let window = || App::with_ctx_window(egui::Context::default(), Some(png.clone()), false);
        let (fav, conn, disconnected) = fake("stays", false);
        let count = || disconnected.load(Ordering::SeqCst);
        let show = |app: &mut App| {
            let mut p = Pane::with_conn(conn.upgrade().unwrap(), "/".into());
            p.protocol = Some(fav.protocol);
            p.server = Some(Favorite { password: String::new(), ..fav.clone() });
            p.on_server = true;
            app.add_tab(0, p)
        };
        // until the tab shows the server
        let connect = |app: &mut App| {
            let uid = app.connect_new_tab(0, fav.clone(), None);
            let until = Instant::now() + Duration::from_secs(10);
            while !app.panes.by_uid(uid).is_some_and(|p| p.on_server) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
                app.poll();
            }
            assert!(Arc::ptr_eq(&app.panes.by_uid(uid).unwrap().conn, &conn.upgrade().unwrap()), "a new connection was made");
        };

        // ---- closing the tab keeps the connection, and opening the server takes it back
        let mut first = window();
        show(&mut first);
        let cur = first.panes.sides[0].cur;
        first.close_tab(0, cur);
        assert!(connections::is_open(&fav));
        connect(&mut first);

        // ---- so does closing the window, for another window to take
        first.put_away();
        drop(first);
        let mut second = window();
        connect(&mut second);

        // ---- and closing a tab while it is still connecting
        let cur = second.panes.sides[0].cur;
        second.close_tab(0, cur);
        let uid = second.connect_new_tab(0, fav.clone(), None);
        let cur = second.panes.sides[0].cur;
        second.close_tab(0, cur);
        assert!(second.panes.by_uid(uid).is_none());
        assert!(wait_for(|| !connections::is_idle(&fav)), "nothing connects");
        let until = Instant::now() + Duration::from_secs(10);
        while !connections::is_idle(&fav) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            second.poll();
        }
        connect(&mut second);
        assert_eq!(count(), 0);

        // ---- Disconnect with another tab on the same connection: only that tab leaves
        show(&mut second);
        second.disconnect(0);
        assert!(!second.panes[0].is_remote());
        assert!(connections::is_open(&fav));

        // ---- disconnecting the server takes every tab off it, and closes it
        second.leave_servers(Some(&fav));
        assert!(second.panes.all().all(|p| !p.is_remote()));
        assert!(!connections::is_open(&fav));
        assert!(wait_for(|| count() == 1));

        // ---- nothing copied from it is left to paste: that would connect again
        let (fav, conn, _) = fake("stays-copied", false);
        let copied = conn.upgrade().unwrap();
        second.clip = Some(FileClip { conn: copied.clone(), dir: "/".into(), items: Vec::new(), cut: false, local: false, pb_count: 0, token: 0 });
        connections::set_aside(&copied);
        second.forget(&copied);
        assert!(second.clip.is_none());
        connections::close_idle(&fav);

        // ---- disconnected while still connecting: the answer doesn't bring the server back
        let (fav, conn, disconnected) = fake("stays-cancelled", false);
        connections::set_aside(&conn.upgrade().unwrap());
        let uid = second.connect_new_tab(0, fav.clone(), None);
        second.disconnect_tab(uid);
        let index = second.panes.sides[0].tabs.iter().position(|t| t.uid == uid).unwrap();
        assert!(!second.panes.sides[0].tabs[index].is_remote() && !second.panes.sides[0].tabs[index].placeholder);
        second.close_tab(0, index);
        let until = Instant::now() + Duration::from_secs(10);
        while connections::is_open(&fav) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            second.poll();
        }
        assert!(!connections::is_open(&fav));
        assert!(wait_for(|| disconnected.load(Ordering::SeqCst) == 1));
    }

    #[test]
    fn closing_every_tab_forgets_the_workspace_and_cmd_w_closes_the_window() {
        // screenshot mode leaves the person's settings and session alone, and opens one
        // unpinned tab in each pane
        let png = std::env::temp_dir().join(format!("flyexplorer-close-all-{}.png", std::process::id()));
        let fresh = || {
            let mut app = App::with_ctx_window(egui::Context::default(), Some(png.clone()), false);
            app.workspace = Some("Work".into());
            // the person's own settings are read: set the pane mode each case needs
            app.settings.single_pane = false;
            app
        };

        // ---- one pane emptied: the window still has tabs and keeps its workspace
        let mut app = fresh();
        app.active = 0;
        app.run_action(Action::CloseTab);
        assert!(app.panes[0].blank);
        assert!(!app.no_tabs_open());
        assert_eq!(app.workspace.as_deref(), Some("Work"));
        assert!(!app.enabled(Action::CloseTab), "⌘W must not close a window that still has tabs");
        app.run_action(Action::CloseTab);
        assert!(!app.want_close_window);

        // ---- the last tab closed with ⌘W: the window is no longer that workspace
        app.active = 1;
        app.run_action(Action::CloseTab);
        assert!(app.no_tabs_open());
        assert_eq!(app.workspace, None);
        assert!(!app.enabled(Action::SaveWorkspace), "an empty window has nothing to save");

        // ---- ⌘W with no tab open closes the window
        assert!(app.enabled(Action::CloseTab));
        app.run_action(Action::CloseTab);
        assert!(app.want_close_window);

        // ---- Close All Tabs emptying the window forgets the workspace too
        let mut app = fresh();
        app.close_all_tabs(1);
        assert_eq!(app.workspace.as_deref(), Some("Work"));
        app.close_all_tabs(0);
        assert!(app.no_tabs_open());
        assert_eq!(app.workspace, None);

        // ---- Single Pane: only the pane on screen counts, the hidden one's tabs don't
        let mut app = fresh();
        app.settings.single_pane = true;
        app.active = 0;
        app.run_action(Action::CloseTab);
        assert!(!app.panes[1].blank, "the hidden pane keeps its tab");
        assert!(app.no_tabs_open());
        assert_eq!(app.workspace, None);
        app.run_action(Action::CloseTab);
        assert!(app.want_close_window);
    }

    #[test]
    fn update_check_speaks_up_only_when_it_should() {
        use crate::update::{Release, CURRENT};
        // screenshot mode leaves the person's settings and session alone
        let png = std::env::temp_dir().join(format!("flyexplorer-update-{}.png", std::process::id()));
        let fresh = || {
            let mut app = App::with_ctx_window(egui::Context::default(), Some(png.clone()), false);
            app.settings.auto_update_check = true;
            app.settings.skipped_version = String::new();
            app.settings.last_update_check = 0;
            app
        };
        let release = |version: &str| Ok(Release { version: version.into(), page: String::new(), notes: String::new() });
        let offline = Err("offline".to_string());

        // ---- the daily check: silent unless there is a new version
        let mut app = fresh();
        assert!(app.on_latest(false, &offline));
        assert!(app.dialog.is_none());
        assert_eq!(app.settings.last_update_check, 0, "a failed check must not count as today's");
        assert!(app.on_latest(false, &release(CURRENT)));
        assert!(app.dialog.is_none());
        assert!(app.settings.last_update_check > 0);
        assert!(app.on_latest(false, &release("9999.0.0")));
        assert!(matches!(&app.dialog, Some(Dialog::Update(r)) if r.version == "9999.0.0"));

        // ---- a skipped version stays quiet, the next one doesn't
        let mut app = fresh();
        app.settings.skipped_version = "9999.0.0".into();
        assert!(app.on_latest(false, &release("9999.0.0")));
        assert!(app.dialog.is_none());
        assert!(app.on_latest(false, &release("9999.0.1")));
        assert!(matches!(app.dialog, Some(Dialog::Update(_))));

        // ---- turned off while GitHub was being asked
        let mut app = fresh();
        app.settings.auto_update_check = false;
        assert!(app.on_latest(false, &release("9999.0.0")));
        assert!(app.dialog.is_none());

        // ---- typing and open dialogs aren't interrupted: the news waits
        let mut app = fresh();
        app.typing = true;
        assert!(!app.on_latest(false, &release("9999.0.0")));
        app.typing = false;
        app.dialog = Some(Dialog::GoToFolder { text: String::new() });
        assert!(!app.on_latest(false, &release("9999.0.0")));
        assert!(app.waiting_dialogs.is_empty());
        assert_eq!(app.settings.last_update_check, 0);

        // ---- Check for Updates always answers, also about a skipped version
        let mut app = fresh();
        assert!(app.on_latest(true, &offline));
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m.contains("offline")));
        let mut app = fresh();
        assert!(app.on_latest(true, &release(CURRENT)));
        assert!(matches!(&app.dialog, Some(Dialog::Message(m)) if m.contains("up to date")));
        let mut app = fresh();
        app.settings.skipped_version = "9999.0.0".into();
        app.settings.auto_update_check = false;
        assert!(app.on_latest(true, &release("9999.0.0")));
        assert!(matches!(app.dialog, Some(Dialog::Update(_))));
    }

    #[test]
    fn one_update_check_for_all_windows() {
        let png = std::env::temp_dir().join(format!("flyexplorer-updates-{}.png", std::process::id()));
        let window = || App::with_ctx_window(egui::Context::default(), Some(png.clone()), false);
        let root = window();
        let (tx, answer) = channel();
        let mut host = AppHost {
            last_glass: root.settings.liquid_glass,
            last_theme: root.settings.theme,
            last_shared_rev: 0,
            root,
            root_visible: true,
            extras: vec![(egui::ViewportId::from_hash_of("second"), window())],
            next_win_id: 2,
            focused: 1,
            quitting: false,
            pending_root_geom: None,
            session_dirty: None,
            extras_need_glass: false,
            // the daily check is running: nothing here asks GitHub
            update_check: Some(UpdateCheck { asked: false, answer, result: None }),
            update_tried: None,
        };
        host.poll_updates();
        assert!(host.root.enabled(Action::CheckForUpdates));

        // ---- asking in a window joins the check that runs, and every window shows it
        host.extras[0].1.run_action(Action::CheckForUpdates);
        host.poll_updates();
        assert!(host.update_check.as_ref().is_some_and(|check| check.asked));
        assert!(!host.root.enabled(Action::CheckForUpdates));
        assert_eq!(host.root.menu_label(Action::CheckForUpdates), "Checking for Updates…");

        // ---- the answer waits while every window is closed
        tx.send(Err("offline".into())).unwrap();
        host.root_visible = false;
        host.poll_updates();
        assert!(host.update_check.is_some());
        assert!(host.root.enabled(Action::CheckForUpdates));

        // ---- then the front window shows it, once
        host.root_visible = true;
        host.poll_updates();
        assert!(host.update_check.is_none());
        assert!(host.root.dialog.is_none());
        assert!(matches!(&host.extras[0].1.dialog, Some(Dialog::Message(m)) if m.contains("offline")));
        assert!(host.root.enabled(Action::CheckForUpdates));

        // ---- the daily check's answer isn't kept while every window is closed
        let (tx, answer) = channel();
        tx.send(Err("offline".into())).unwrap();
        host.update_check = Some(UpdateCheck { asked: false, answer, result: None });
        host.update_tried = Some(Instant::now());
        host.root_visible = false;
        host.poll_updates();
        assert!(host.update_check.is_none());
        assert!(host.update_tried.is_none(), "it has to run again once a window opens");

        // ---- news waits for the dialog in the front window to close
        host.root_visible = true;
        for win in [&mut host.root, &mut host.extras[0].1] {
            win.settings.auto_update_check = true;
            win.settings.skipped_version = String::new();
        }
        let (tx, answer) = channel();
        tx.send(Ok(crate::update::Release { version: "9999.0.0".into(), page: String::new(), notes: String::new() })).unwrap();
        host.update_check = Some(UpdateCheck { asked: false, answer, result: None });
        host.poll_updates();
        assert!(host.update_check.is_some());
        host.extras[0].1.dialog = None;
        host.poll_updates();
        assert!(matches!(host.extras[0].1.dialog, Some(Dialog::Update(_))));
        assert!(host.update_check.is_none());
    }

    #[test]
    fn open_local_path_opens_folders_and_shows_files_in_their_folder() {
        let dir = std::env::temp_dir().join(format!("flyexplorer-open-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join("Tool.app")).unwrap();
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        // screenshot mode leaves the person's settings and session alone
        let mut app = App::with_ctx_window(egui::Context::default(), Some(dir.join("unused.png")), false);
        let text = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
        let tabs = |app: &App| app.panes.sides[app.active].tabs.len();

        app.open_local_path(&dir.join("sub"));
        assert_eq!(app.panes[app.active].path, text(dir.join("sub")));
        let after_folder = tabs(&app);

        app.open_local_path(&dir.join("a.txt"));
        assert_eq!(app.panes[app.active].path, text(dir.clone()));
        assert_eq!(tabs(&app), after_folder + 1);

        // an app bundle is shown in its folder, not opened like one
        app.open_local_path(&dir.join("Tool.app"));
        assert_eq!(app.panes[app.active].path, text(dir.clone()));
        assert_eq!(tabs(&app), after_folder + 2);

        // a relative path (what a non-file URL would give) opens nothing
        app.open_local_path(std::path::Path::new("user@host"));
        assert_eq!(tabs(&app), after_folder + 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn locked_trash_undo_locks_again_and_redo_unlocks() {
        let dir = std::env::temp_dir().join(format!("flyexplorer-app-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // names of its own: jobs.rs's Trash test runs alongside and sends plain.txt and
        // locked.txt to the same Trash, where the two would take each other's places
        let plain = dir.join("undo plain.txt");
        let locked = dir.join("undo locked.txt");
        std::fs::write(&plain, b"plain").unwrap();
        std::fs::write(&locked, b"locked").unwrap();
        crate::mac::set_locked(&locked, true).unwrap();
        let item = |path: &std::path::Path| Item {
            path: path.to_string_lossy().to_string(),
            name: path.file_name().unwrap().to_string_lossy().to_string(),
            is_dir: false,
            size: None,
            modified: None,
            to_name: None,
        };
        let conn = local_conn();

        // the label names what went to the Trash, not what was selected
        let (result, first) = run_work(Work::Trash { conn: conn.clone(), items: vec![item(&plain), item(&locked)], unlock: false });
        result.unwrap();
        let (plain_entry, _) = App::entry_for(Record::Trash { conn: conn.clone(), unlock: false }, &first, true).unwrap();
        assert_eq!(plain_entry.label, "Move to Trash of “undo plain.txt”");

        let (result, second) = run_work(Work::Trash { conn: conn.clone(), items: first.locked.clone(), unlock: true });
        result.unwrap();
        let (locked_entry, _) = App::entry_for(Record::Trash { conn: conn.clone(), unlock: true }, &second, true).unwrap();
        assert_eq!(locked_entry.label, "Move to Trash of “undo locked.txt”");

        // undo puts it back locked; redo unlocks it into the Trash; undo again locks it
        run_work(Work::Ops(locked_entry.undo.clone())).0.unwrap();
        assert!(locked.exists() && crate::mac::is_locked(&locked));
        run_work(Work::Ops(locked_entry.redo.clone())).0.unwrap();
        assert!(!locked.exists());
        run_work(Work::Ops(locked_entry.undo.clone())).0.unwrap();
        assert!(crate::mac::is_locked(&locked));
        assert_eq!(std::fs::read_to_string(&locked).unwrap(), "locked");

        // a redo that can't move it leaves it where it is, locked
        let in_trash = std::path::PathBuf::from(&second.trashed[0].1);
        std::fs::create_dir(&in_trash).unwrap();
        std::fs::write(in_trash.join("blocker"), b"x").unwrap();
        assert!(run_work(Work::Ops(locked_entry.redo.clone())).0.is_err());
        assert!(locked.exists() && crate::mac::is_locked(&locked));
        std::fs::remove_dir_all(&in_trash).unwrap();

        run_work(Work::Ops(plain_entry.undo)).0.unwrap();
        assert!(plain.exists() && !crate::mac::is_locked(&plain));
        crate::mac::set_locked(&locked, false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    #[test]
    fn natural_sort_and_grouping() {
        use std::cmp::Ordering;
        assert_eq!(natural_cmp("file2.txt", "file10.txt"), Ordering::Less);
        assert_eq!(natural_cmp("Alpha", "beta"), Ordering::Less);

        let mut p = Pane::local("/tmp".into());
        p.entries = vec![
            Entry { name: "z.txt".into(), is_dir: false, size: Some(10), ..Default::default() },
            Entry { name: "b_dir".into(), is_dir: true, ..Default::default() },
            Entry { name: "a.txt".into(), is_dir: false, size: Some(2_000_000), ..Default::default() },
        ];
        p.sort = SortKey::Name;
        p.asc = true;
        p.sort_entries(true);
        assert_eq!(p.entries[0].name, "b_dir");
        assert_eq!(p.entries[1].name, "a.txt");

        p.sort_entries(false);
        assert_eq!(p.entries[0].name, "a.txt");
        assert_eq!(p.entries[1].name, "b_dir");
        assert_eq!(p.entries[2].name, "z.txt");

        assert_eq!(group_label(&p.entries[1], GroupBy::Kind, &p).1, "Folders");
        assert_eq!(group_label(&p.entries[0], GroupBy::Kind, &p).1, "Documents");
        assert_eq!(group_label(&p.entries[0], GroupBy::Size, &p).1, "Medium (1–100 MB)");
        assert_eq!(group_label(&p.entries[2], GroupBy::NameInitial, &p).1, "Z");
    }

    #[test]
    fn ejecting_takes_tabs_off_the_volume() {
        use crate::volumes::{Ejected, Extent, Volume};
        let png = std::env::temp_dir().join(format!("flyexplorer-eject-{}.png", std::process::id()));
        let mut app = App::with_ctx_window(egui::Context::default(), Some(png), false);
        app.favorites.clear();
        let usb = Volume::fake("USB", "/Volumes/USB", None);

        // ---- a tab on the disk goes home, one on a disk with a similar name stays
        let mut inside = Pane::local("/Volumes/USB/photos".into());
        inside.back = vec!["/Volumes/USB".into(), "/Users".into()];
        let inside = app.add_tab(0, inside);
        let beside = app.add_tab(0, Pane::local("/Volumes/USB 1".into()));
        app.on_ejected(usb.clone(), Ok(Ejected::Done { gone: vec![usb.clone()], stuck: None }));
        let heading = |app: &mut App, uid: u64| app.panes.by_uid(uid).unwrap().loading.clone();
        assert!(heading(&mut app, inside).is_some());
        assert_eq!(app.panes.by_uid(inside).unwrap().back, ["/Users"]);
        assert!(heading(&mut app, beside).is_none());
        assert_eq!(app.ejected, [usb.clone()], "the other windows aren't told");
        assert!(app.dialog.is_none());

        // ---- a server tab showing an ejected share goes to the shares, and neither it nor one
        // on another share disconnects (that would unmount the server's other shares)
        let share = Volume::fake("Media", "/Volumes/Media", Some(("NAS.local", "Media")));
        let tab = |path: &str| {
            let mut p = Pane::local(path.into());
            p.protocol = Some(Protocol::Smb);
            p.on_server = true;
            p.server = Some(Favorite { host: "nas".into(), protocol: Protocol::Smb, ..Favorite::new() });
            p
        };
        let shown = app.add_tab(0, tab("/media/films"));
        let mut other = tab("/Backup");
        other.back = vec!["/".into(), "/Media/films".into()];
        let other = app.add_tab(0, other);
        app.leave_volume(&share);
        assert!(heading(&mut app, shown).is_some() && app.panes.by_uid(shown).unwrap().is_remote());
        assert!(heading(&mut app, other).is_none());
        assert_eq!(app.panes.by_uid(other).unwrap().back, ["/"], "Back would open the ejected share");

        // ---- only part of the drive went: warns before it is unplugged
        app.on_ejected(usb.clone(), Ok(Ejected::Done { gone: vec![usb.clone()], stuck: Some("in use".into()) }));
        assert!(matches!(app.dialog.take(), Some(Dialog::Message(m)) if m.contains("Don't unplug")));

        // ---- others on the drive: asks; refused: says why, and it can be tried again
        app.ejecting.insert(usb.path.clone(), usb.path.clone());
        app.ejecting.insert("/Volumes/USB 2".into(), usb.path.clone());
        app.on_ejected(usb.clone(), Ok(Ejected::Shared(vec![Volume::fake("USB 2", "/Volumes/USB 2", None)])));
        assert!(matches!(app.dialog.take(), Some(Dialog::ConfirmEject { .. })));
        app.on_ejected(usb.clone(), Err("in use".into()));
        assert!(matches!(app.dialog.take(), Some(Dialog::Message(m)) if m.contains("USB") && m.contains("in use")));
        assert!(app.ejecting.is_empty());

        // ---- the startup disk is never ejected
        app.eject(Volume::fake("Macintosh HD", "/", None), &[], Extent::Ask);
        assert!(app.ejecting.is_empty());
    }

    #[test]
    fn a_computer_found_nearby_fills_in_the_connect_dialog() {
        let png = std::env::temp_dir().join(format!("flyexplorer-nearby-{}.png", std::process::id()));
        let mut app = App::with_ctx_window(egui::Context::default(), Some(png), false);
        app.favorites.clear();
        app.on_resolved(1, "Attic".into(), Protocol::Sftp, Ok(("attic.local".into(), 2222)));
        let Some(Dialog::Connect { fav, pane, save, .. }) = app.dialog.take() else { panic!("no Connect dialog") };
        assert_eq!((fav.name.as_str(), fav.host.as_str(), fav.port, fav.protocol), ("Attic", "attic.local", 2222, Protocol::Sftp));
        assert!(pane == 1 && !save);
        app.on_resolved(0, "Attic".into(), Protocol::Smb, Ok(("attic.local".into(), 445)));
        assert!(matches!(app.dialog.take(), Some(Dialog::Connect { fav, .. }) if fav.port == Protocol::Smb.default_port()));
        app.on_resolved(0, "Attic".into(), Protocol::Smb, Err("asleep".into()));
        assert!(matches!(app.dialog.take(), Some(Dialog::Message(m)) if m == "asleep"));
    }
}
