//! Work that runs on its own threads and reports back: copy, move, delete, trash, sync,
//! batches of small changes (undo, multi-rename...), folder sizes and Find.

use crate::favorites::Favorite;
use crate::settings::Policy;
use crate::vfs::{self, join, Entry, Info, Res, Vfs};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub type Conn = Arc<Mutex<Box<dyn Vfs>>>;

pub enum Msg {
    Listed {
        uid: u64,
        seq: u64,
        path: String,
        result: Res<Vec<Entry>>,
        select: Option<String>,
    },
    /// A folder listed for the column view.
    ColListed { uid: u64, path: String, result: Res<Vec<Entry>> },
    /// An unfolded folder listed for the list view; `rel` is relative to the pane's folder.
    SubListed { uid: u64, seq: u64, token: u64, rel: String, result: Res<Vec<Entry>>, quiet: bool },
    Connected {
        uid: u64,
        result: Res<(Conn, String)>,
        fav: Favorite,
        goto: Option<String>,
    },
    /// Where items dropped on the sidebar go: the connection and the folder. The connection
    /// looks after itself (see `App::drop_on_sidebar_item`), so this can go unread.
    DropReady { id: u64, result: Res<(Conn, String)> },
    JobTotal { id: u64, total: u64, files: usize },
    JobProgress { id: u64, done: u64, current: String },
    JobDone { id: u64, result: Res<()>, output: Output },
    Opened { result: Res<()> },
    DirSize { uid: u64, dir: String, name: String, size: Res<u64> },
    /// Whether folder `name` in `dir` holds anything only in the cloud, from cloud check
    /// number `check` (see `Pane::cloud_checks`).
    CloudFolder { uid: u64, dir: String, check: u64, name: String, cloud: bool },
    /// Cloud check number `check` of `dir` has looked at all its folders.
    CloudCheckDone { uid: u64, dir: String, check: u64 },
    Found { search: u64, items: Vec<(String, Entry)>, done: bool },
    SyncPlan { token: u64, result: Res<Vec<crate::sync::Action>> },
    InfoLoaded { token: u64, result: Res<Vec<(String, Info)>> },
    /// Files for Quick Look; `token` is the request's number, to drop late answers.
    QuickLook { token: u64, result: Res<Vec<PathBuf>> },
    /// Where copied items on a mounted share are on this Mac, for the system clipboard.
    ClipPaths { token: u64, paths: Vec<PathBuf> },
    /// A volume was asked to be ejected.
    Ejected { volume: crate::volumes::Volume, result: Res<crate::volumes::Ejected> },
    /// Where a computer found on the network can be reached.
    Resolved { side: usize, name: String, protocol: crate::favorites::Protocol, result: Res<(String, u16)> },
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    /// Name to give the item at its destination, when it isn't `name`.
    pub to_name: Option<String>,
}

impl Item {
    pub fn from_entry(dir: &str, e: &Entry) -> Self {
        Item {
            path: join(dir, &e.name),
            name: e.leaf().to_string(),
            is_dir: e.is_dir,
            size: e.size,
            modified: e.modified,
            to_name: None,
        }
    }
    pub fn dst_name(&self) -> &str {
        self.to_name.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Copy,
    Move,
}

/// One small change, used by undo/redo and batch actions.
#[derive(Clone)]
pub enum Op {
    Rename { conn: Conn, from: String, to: String },
    Mkdir { conn: Conn, path: String },
    RemoveEmptyDir { conn: Conn, path: String },
    CreateFile { conn: Conn, path: String },
    /// A new file at `path` with the contents of `template` (a file on this Mac).
    CreateFromTemplate { conn: Conn, template: std::path::PathBuf, path: String },
    /// Deletes a file or a whole folder for good.
    RemoveTree { conn: Conn, path: String, is_dir: bool },
    /// Moves an item to the Trash (places on this Mac only).
    Trash { conn: Conn, path: String },
    /// Moves a locked item: unlocked first, locked again if the move fails, and locked
    /// where it lands with `lock_after` (places on this Mac only).
    RenameLocked { conn: Conn, from: String, to: String, lock_after: bool },
    Symlink { conn: Conn, target: String, path: String },
    /// A Finder alias at `path` for `target` (places on this Mac only).
    Alias { conn: Conn, target: String, path: String },
    SetMode { conn: Conn, path: String, mode: u32 },
    SetOwner { conn: Conn, path: String, owner: String, group: String },
    SetTags { conn: Conn, path: String, tags: Vec<String> },
    /// Empties the Trash on this Mac (can't be undone).
    EmptyTrash,
    Transfer { kind: Kind, src: Conn, items: Vec<Item>, dst: Conn, dst_dir: String, policy: Policy },
}

pub enum Work {
    Transfer { kind: Kind, src: Conn, dst: Conn, dst_dir: String, items: Vec<Item>, policy: Policy },
    /// Deletes for good.
    Delete { conn: Conn, items: Vec<Item> },
    /// Moves to the Trash. Locked items are left for the person to be asked about, unless
    /// `unlock`: then they are unlocked and moved too.
    Trash { conn: Conn, items: Vec<Item>, unlock: bool },
    Ops(Vec<Op>),
    Sync { src: Conn, dst: Conn, plan: Vec<crate::sync::Action> },
    /// Sync between this Mac and an SFTP server with rsync, falling back to the plan
    /// (or a fresh comparison) when rsync can't be used.
    Rsync {
        src: Conn,
        dst: Conn,
        src_dir: String,
        dst_dir: String,
        opts: crate::sync::Options,
        remote: crate::rsync::Remote,
        /// This Mac's folder (for a mounted share, its path on this Mac).
        local: String,
        upload: bool,
        plan: Option<Vec<crate::sync::Action>>,
    },
}

#[derive(Clone, Copy)]
pub struct Retry {
    pub tries: u32,
    pub delay: Duration,
}

/// What a finished job did, for undo.
#[derive(Default, Debug, Clone)]
pub struct Output {
    /// (source name, name at the destination) of the top-level items written.
    pub created: Vec<(String, String)>,
    /// (original path, path in the Trash).
    pub trashed: Vec<(String, String)>,
    /// A transfer with the Ask policy found these names in the destination and stopped
    /// before changing anything, so the person can be asked.
    pub ask: Vec<String>,
    /// Move to Trash left these alone because they are locked, so the person can be asked.
    pub locked: Vec<Item>,
}

impl Op {
    /// Adds the places this step works on.
    fn places<'a>(&'a self, out: &mut Vec<Place<'a>>) {
        match self {
            Op::Rename { conn, from, to } | Op::RenameLocked { conn, from, to, .. } => out.extend([Place::item(conn, from), Place::item(conn, to)]),
            Op::Mkdir { conn, path }
            | Op::RemoveEmptyDir { conn, path }
            | Op::CreateFile { conn, path }
            | Op::CreateFromTemplate { conn, path, .. }
            | Op::RemoveTree { conn, path, .. }
            | Op::Trash { conn, path }
            | Op::Symlink { conn, path, .. }
            | Op::Alias { conn, path, .. }
            | Op::SetMode { conn, path, .. }
            | Op::SetOwner { conn, path, .. }
            | Op::SetTags { conn, path, .. } => out.push(Place::item(conn, path)),
            Op::EmptyTrash => {}
            Op::Transfer { src, items, dst, dst_dir, .. } => {
                out.extend(items.iter().map(|it| Place::item(src, &it.path)));
                out.push(Place::folder(dst, dst_dir));
            }
        }
    }

    /// Whether a connection it works on was disconnected.
    pub fn on_closed(&self) -> bool {
        use crate::connections::was_closed;
        if let Op::Transfer { src, dst, .. } = self {
            return was_closed(src) || was_closed(dst);
        }
        let mut places = Vec::new();
        self.places(&mut places);
        places.first().is_some_and(|p| was_closed(p.conn))
    }

    /// Whether this step works on `conn`.
    pub fn uses(&self, c: &Conn) -> bool {
        match self {
            Op::Transfer { src, dst, .. } => Arc::ptr_eq(src, c) || Arc::ptr_eq(dst, c),
            Op::Rename { conn, .. }
            | Op::Mkdir { conn, .. }
            | Op::RemoveEmptyDir { conn, .. }
            | Op::CreateFile { conn, .. }
            | Op::CreateFromTemplate { conn, .. }
            | Op::RemoveTree { conn, .. }
            | Op::Trash { conn, .. }
            | Op::RenameLocked { conn, .. }
            | Op::Symlink { conn, .. }
            | Op::Alias { conn, .. }
            | Op::SetMode { conn, .. }
            | Op::SetOwner { conn, .. }
            | Op::SetTags { conn, .. } => Arc::ptr_eq(conn, c),
            Op::EmptyTrash => false,
        }
    }
}

pub fn lock(c: &Conn) -> std::sync::MutexGuard<'_, Box<dyn Vfs>> {
    c.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether two connections reach the same files at the same paths: one connection, or two
/// to the same server and account (two tabs, the same favorite opened twice). Locks both
/// in turn, so it waits for work on them: call it off the UI thread.
pub fn same_server(a: &Conn, b: &Conn) -> bool {
    if Arc::ptr_eq(a, b) {
        return true;
    }
    let pa = lock(a).place();
    let pb = lock(b).place();
    pa.is_some() && pa == pb
}

// ------------------------------------------------------------------ the runner

struct Run<'a> {
    id: u64,
    tx: &'a Sender<Msg>,
    ctx: &'a egui::Context,
    retry: Retry,
    cancel: &'a AtomicBool,
    done_before: u64,
    last: Instant,
}

impl Run<'_> {
    fn say(&mut self, done: u64, current: &str) {
        let _ = self.tx.send(Msg::JobProgress { id: self.id, done, current: current.to_string() });
        self.ctx.request_repaint();
    }
    fn check(&self) -> Res<()> {
        if self.cancel.load(Ordering::Relaxed) { Err("Stopped".into()) } else { Ok(()) }
    }
}

/// What running jobs work with and what is being ejected, in every window. Between two files
/// a copy has nothing open, so macOS alone wouldn't keep its disk from being ejected.
struct Disks {
    /// Folders and files on this Mac (and mounted shares) by job, each job with its own number.
    working: Vec<(u64, Vec<PathBuf>)>,
    ejecting: Vec<crate::volumes::Volume>,
}

static DISKS: Mutex<Disks> = Mutex::new(Disks { working: Vec::new(), ejecting: Vec::new() });
static NEXT_WORKING: AtomicU64 = AtomicU64::new(1);

fn disks() -> std::sync::MutexGuard<'static, Disks> {
    DISKS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Keeps a job's places in `DISKS` while it runs.
struct Working(u64);

impl Working {
    /// Fails when one of the places is being ejected.
    fn new(work: &Work) -> Res<Self> {
        let places = work.places();
        let mut disks = disks();
        if let Some(name) = places.iter().find_map(|place| crate::volumes::name_holding(&disks.ejecting, place)) {
            return Err(format!("“{name}” is being ejected."));
        }
        let id = NEXT_WORKING.fetch_add(1, Ordering::Relaxed);
        disks.working.push((id, places));
        Ok(Working(id))
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        disks().working.retain(|(id, _)| *id != self.0);
    }
}

/// Keeps jobs off volumes while they are ejected.
#[derive(Debug)]
pub struct Claim(Vec<String>);

/// Claims volumes for ejecting. Fails while a job works with one of them.
pub fn claim(volumes: &[crate::volumes::Volume]) -> Res<Claim> {
    let mut disks = disks();
    if let Some(name) = disks.working.iter().flat_map(|(_, places)| places).find_map(|place| crate::volumes::name_holding(volumes, place)) {
        return Err(format!("FlyExplorer is still working with files on “{name}”. Wait until it is done, or stop it first."));
    }
    if let Some(v) = volumes.iter().find(|v| disks.ejecting.iter().any(|e| e.path == v.path)) {
        return Err(format!("“{}” is already being ejected.", v.name));
    }
    disks.ejecting.extend(volumes.iter().cloned());
    Ok(Claim(volumes.iter().map(|v| v.path.clone()).collect()))
}

impl Drop for Claim {
    fn drop(&mut self) {
        disks().ejecting.retain(|v| !self.0.contains(&v.path));
    }
}

impl Work {
    fn uses(&self, c: &Conn) -> bool {
        match self {
            Work::Transfer { src, dst, .. } | Work::Sync { src, dst, .. } | Work::Rsync { src, dst, .. } => Arc::ptr_eq(src, c) || Arc::ptr_eq(dst, c),
            Work::Delete { conn, .. } | Work::Trash { conn, .. } => Arc::ptr_eq(conn, c),
            Work::Ops(ops) => ops.iter().any(|op| op.uses(c)),
        }
    }

    /// The places on this Mac this work reads or changes, with links followed: one per folder
    /// is enough to tell the disk. Mounts nothing, but may wait for a connection.
    fn places(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        match self {
            Work::Transfer { src, dst, dst_dir, items, .. } => {
                paths.extend(items.iter().map(|it| Place::item(src, &it.path)));
                paths.push(Place::folder(dst, dst_dir));
            }
            Work::Delete { conn, items } | Work::Trash { conn, items, .. } => paths.extend(items.iter().map(|it| Place::item(conn, &it.path))),
            Work::Ops(ops) => ops.iter().for_each(|op| op.places(&mut paths)),
            Work::Sync { src, dst, plan } => {
                // every step is inside the two folders being synced
                paths.extend(plan.iter().find(|step| !step.src.is_empty()).map(|step| Place::item(src, &step.src)));
                paths.extend(plan.iter().find(|step| !step.dst.is_empty()).map(|step| Place::item(dst, &step.dst)));
            }
            Work::Rsync { src, dst, src_dir, dst_dir, .. } => paths.extend([Place::folder(src, src_dir), Place::folder(dst, dst_dir)]),
        }
        // a volume can itself be the item, among others in the same folder (/Volumes)
        let volumes: HashSet<String> = crate::volumes::list().into_iter().map(|v| v.path).collect();
        let mut seen = HashSet::new();
        let mut places = Vec::new();
        for Place { conn, path, folder } in paths {
            let parent = vfs::parent(path).unwrap_or_default();
            if !folder && !volumes.contains(path) && !seen.insert((Arc::as_ptr(conn) as *const () as usize, parent)) {
                continue;
            }
            let Some(local) = lock(conn).known_local_path(path) else { continue };
            // an item that is a link is worked with itself, not what it points to
            let real = match (folder, local.parent(), local.file_name()) {
                (false, Some(parent), Some(name)) => real_path(parent).join(name),
                _ => real_path(&local),
            };
            places.push(real);
            places.push(local);
        }
        places
    }
}

/// A path some work is done at, and the connection it is on.
struct Place<'a> {
    conn: &'a Conn,
    path: &'a str,
    /// Work is done inside this folder, also when it is a link to another disk.
    folder: bool,
}

impl<'a> Place<'a> {
    fn item(conn: &'a Conn, path: &'a str) -> Self {
        Place { conn, path, folder: false }
    }
    fn folder(conn: &'a Conn, path: &'a str) -> Self {
        Place { conn, path, folder: true }
    }
}

/// `path` with links followed, as far as it exists.
fn real_path(path: &std::path::Path) -> PathBuf {
    path.ancestors()
        .find_map(|known| Some(known.canonicalize().ok()?.join(path.strip_prefix(known).ok()?)))
        .unwrap_or_else(|| path.to_path_buf())
}

pub fn spawn(id: u64, work: Work, retry: Retry, cancel: Arc<AtomicBool>, tx: Sender<Msg>, ctx: egui::Context) {
    let busy = crate::connections::busy(|conn| work.uses(conn));
    std::thread::spawn(move || {
        let _busy = busy;
        let (working, work) = match Working::new(&work) {
            Ok(working) => (working, work),
            Err(e) => {
                let _ = tx.send(Msg::JobDone { id, result: Err(e), output: Output::default() });
                ctx.request_repaint();
                return;
            }
        };
        let mut run = Run { id, tx: &tx, ctx: &ctx, retry, cancel: &cancel, done_before: 0, last: Instant::now() };
        let mut out = Output::default();
        let result = match work {
            Work::Transfer { kind, src, dst, dst_dir, items, policy } => {
                transfer(&mut run, kind, &src, &dst, &dst_dir, &items, policy, &mut out, true)
            }
            Work::Delete { conn, items } => delete(&mut run, &conn, &items),
            Work::Trash { conn, items, unlock } => trash(&mut run, &conn, &items, unlock, &mut out),
            Work::Ops(ops) => run_ops(&mut run, &ops, &mut out),
            Work::Sync { src, dst, plan } => sync(&mut run, &src, &dst, &plan),
            Work::Rsync { src, dst, src_dir, dst_dir, opts, remote, local, upload, plan } => {
                rsync_sync(&mut run, &src, &dst, &src_dir, &dst_dir, &opts, &remote, &local, upload, plan)
            }
        };
        drop(working);
        let _ = tx.send(Msg::JobDone { id, result, output: out });
        ctx.request_repaint();
    });
}

enum Step {
    MkDir(String),
    Copy { from: String, to: String, size: u64 },
    /// Deletes on the source side (`dst` false) or the destination side.
    DelFile { dst: bool, path: String },
    DelDir { dst: bool, path: String, quiet: bool },
}

fn newer(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a > b + Duration::from_secs(2),
        (Some(_), None) => true,
        _ => false,
    }
}

/// What a folder holds, found by name the way the folder compares names: where letter case
/// is ignored (most disks on this Mac, SMB shares) “Report.txt” finds “report.txt”.
#[derive(Default)]
struct Names {
    ignore_case: bool,
    /// The folder on this Mac, when it is one (a disk here, a mounted share): a name that
    /// isn't in the listing is looked up on the disk too, so the disk's own rules decide
    /// (letter case, and accented letters stored composed or decomposed).
    disk: Option<PathBuf>,
    map: HashMap<String, Entry>,
}

impl Names {
    fn with_case(ignore_case: bool) -> Self {
        Names { ignore_case, ..Default::default() }
    }
    fn get(&self, name: &str) -> Option<Entry> {
        if let Some(e) = self.map.get(&vfs::name_key(name, self.ignore_case)) {
            return Some(e.clone());
        }
        // only a plain name in this folder (a server could send “..” or “a/b”)
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return None;
        }
        let at = self.disk.as_ref()?.join(name);
        // as a listing shows it: a link to a folder is a folder, marked as a link
        let lm = std::fs::symlink_metadata(&at).ok()?;
        let link = lm.file_type().is_symlink();
        let m = if link { std::fs::metadata(&at).unwrap_or(lm) } else { lm };
        // the same item under another spelling: paths with either spelling reach it
        Some(Entry { name: name.to_string(), is_dir: m.is_dir(), link, size: Some(m.len()), modified: m.modified().ok(), ..Default::default() })
    }
    fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
    fn add(&mut self, e: Entry) {
        self.map.insert(vfs::name_key(&e.name, self.ignore_case), e);
    }
}

fn listing(conn: &Conn, dir: &str, ignore_case: bool) -> Res<Names> {
    let (list, disk) = {
        let mut c = lock(conn);
        (c.list(dir)?, c.local_path(dir))
    };
    // a folder on this Mac: its disk answers for names not spelled as listed (exactly,
    // where guessing the disk's rules could take two different names for one)
    let mut names = Names { ignore_case: ignore_case && disk.is_none(), disk, map: HashMap::new() };
    for e in list {
        names.add(e);
    }
    Ok(names)
}

/// Adds the steps that delete `path` (a file, or a folder and everything in it). A link
/// to a folder is deleted itself, never what is in the folder it points to.
fn plan_delete(conn: &Conn, path: &str, is_dir: bool, on_dst: bool, steps: &mut Vec<Step>) -> Res<()> {
    let link_here = || {
        let local = lock(conn).local_path(path);
        local.is_some_and(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()))
    };
    if is_dir && !link_here() {
        let list = lock(conn).list(path)?;
        for e in list {
            plan_delete(conn, &join(path, &e.name), e.is_dir && !e.link, on_dst, steps)?;
        }
        steps.push(Step::DelDir { dst: on_dst, path: path.to_string(), quiet: false });
    } else {
        steps.push(Step::DelFile { dst: on_dst, path: path.to_string() });
    }
    Ok(())
}

/// Adds the steps that copy (or move) one item to `dst_dir/name`. When `merge`, `dst_dir/name`
/// is a folder already and the item's contents go into it; `ignore_case` says how names
/// there compare.
#[allow(clippy::too_many_arguments)]
fn plan_copy(
    src: &Conn,
    dst: &Conn,
    kind: Kind,
    item: &Item,
    dst_dir: &str,
    name: &str,
    merge: bool,
    policy: Policy,
    ignore_case: bool,
    steps: &mut Vec<Step>,
) -> Res<()> {
    let to = join(dst_dir, name);
    if item.is_dir {
        // a folder that can't be read must not look empty: its files would be written over
        let existing = if merge {
            listing(dst, &to, ignore_case).map_err(|e| format!("“{to}” couldn't be read, so nothing in it was replaced.\n\n{e}"))?
        } else {
            Names::default()
        };
        // what this copy puts there: two names that are one name there (they differ only
        // in letter case) must not land on each other
        let mut ours = Names::with_case(ignore_case);
        if !merge {
            steps.push(Step::MkDir(to.clone()));
        }
        let list = lock(src).list(&item.path)?;
        for e in list {
            let child = Item::from_entry(&item.path, &e);
            let mut child_merge = false;
            let mut name = e.name.clone();
            if ours.has(&e.name) {
                name = vfs::unique_name(&e.name, e.is_dir, &|n| ours.has(n) || existing.has(n));
            } else if let Some(ex) = existing.get(&e.name) {
                match resolve(policy, &child, &ex) {
                    Resolve::Skip => continue,
                    // into the folder that is there, spelled as it is
                    Resolve::Merge => {
                        child_merge = true;
                        name = ex.name.clone();
                    }
                    Resolve::Overwrite => {}
                    Resolve::ReplaceOther => plan_delete(dst, &join(&to, &ex.name), ex.is_dir && !ex.link, true, steps)?,
                }
            }
            ours.add(Entry { name: name.clone(), is_dir: e.is_dir, ..Default::default() });
            plan_copy(src, dst, kind, &child, &to, &name, child_merge, policy, ignore_case, steps)?;
        }
        if kind == Kind::Move {
            // stays when something inside was skipped
            steps.push(Step::DelDir { dst: false, path: item.path.clone(), quiet: true });
        }
    } else {
        steps.push(Step::Copy { from: item.path.clone(), to, size: item.size.unwrap_or(0) });
        if kind == Kind::Move {
            steps.push(Step::DelFile { dst: false, path: item.path.clone() });
        }
    }
    Ok(())
}

enum Resolve {
    Skip,
    /// Both are folders: copy into the existing one.
    Merge,
    /// Write over the existing file.
    Overwrite,
    /// The existing item is of the other type (file vs folder): delete it first.
    ReplaceOther,
}

/// What to do with an item whose name exists already (`Rename` is handled by the caller).
fn resolve(policy: Policy, item: &Item, existing: &Entry) -> Resolve {
    // a link is replaced by the item itself: merging or writing through it would change
    // the folder or file it points to, somewhere else
    if item.is_dir && existing.is_dir && !existing.link {
        return Resolve::Merge;
    }
    let replace = if item.is_dir != existing.is_dir || existing.link { Resolve::ReplaceOther } else { Resolve::Overwrite };
    match policy {
        Policy::Skip => Resolve::Skip,
        Policy::Newer => {
            if item.is_dir == existing.is_dir && newer(item.modified, existing.modified) { replace } else { Resolve::Skip }
        }
        Policy::Replace | Policy::Rename => replace,
        // never replace without asking (the transfer asks about names at the top level
        // before it starts, so this only guards against surprises)
        Policy::Ask => Resolve::Skip,
    }
}

#[allow(clippy::too_many_arguments)]
fn transfer(
    run: &mut Run,
    kind: Kind,
    src: &Conn,
    dst: &Conn,
    dst_dir: &str,
    items: &[Item],
    policy: Policy,
    out: &mut Output,
    top: bool,
) -> Res<()> {
    let same = Arc::ptr_eq(src, dst);
    let both_local = !lock(src).is_remote() && !lock(dst).is_remote();
    // the same files at the same paths: this Mac, or one server and account
    let same_place = both_local || same_server(src, dst);
    // a move can be a rename only through one connection (or on this Mac)
    let can_rename = same || both_local;
    let ignore_case = lock(dst).ignores_case(dst_dir);
    let mut existing = listing(dst, dst_dir, ignore_case).map_err(|e| format!("The destination folder “{dst_dir}” couldn't be read, so nothing was copied or moved.\n\n{e}"))?;
    // places on this Mac (its disk, mounted shares) also compare by where the files really
    // are, whichever connection and path spelling reach them (/Volumes/x in a local tab and
    // the same share in an SMB tab)
    // (the source is looked at only when the destination is such a place, and the
    // connection isn't held while the disk is asked)
    let here = |c: &Conn, p: &str| {
        let local = lock(c).local_path(p);
        local.and_then(|p| std::fs::canonicalize(p).ok())
    };
    let dst_here = here(dst, dst_dir);
    let src_here = |p: &str| if dst_here.is_some() { here(src, p) } else { None };
    // a folder can't go inside itself: checked for all items before anything changes
    for it in items.iter().filter(|it| it.is_dir) {
        let inside = (same_place && crate::vfs::is_within(dst_dir, &it.path, both_local))
            || matches!((&dst_here, src_here(&it.path)), (Some(d), Some(i)) if d.starts_with(&i));
        if inside {
            return Err(format!("“{}” can't be copied or moved into itself", it.name));
        }
    }
    // the item would land where it is: same name, same folder (folders compared, not the
    // item itself, so a link named like its target isn't taken for it)
    let onto_itself = |it: &Item| {
        if same_place && join(dst_dir, it.dst_name()) == it.path {
            return true;
        }
        it.dst_name() == it.name
            && matches!((&dst_here, vfs::parent(&it.path).and_then(|p| src_here(&p))), (Some(a), Some(b)) if *a == b)
    };
    if policy == Policy::Ask && top {
        run.check()?;
        let clashes: Vec<String> =
            items.iter().filter(|it| !onto_itself(it) && existing.has(it.dst_name())).map(|it| it.name.clone()).collect();
        if !clashes.is_empty() {
            out.ask = clashes;
            return Ok(());
        }
    }
    let mut steps = Vec::new();
    // written only if every item could be planned, so undo never takes away what was there
    // (folders merged into one that was there aren't written at all: undo would take away
    // everything in it)
    let mut planned = Vec::new();
    // what this transfer puts there (see plan_copy)
    let mut ours = Names::with_case(ignore_case);
    for it in items {
        run.check()?;
        let want = it.dst_name().to_string();
        let mut name = want.clone();
        let mut merge = false;
        if onto_itself(it) {
            // onto itself: a copy becomes a duplicate, a move does nothing
            if kind == Kind::Move {
                continue;
            }
            name = vfs::copy_name(&want, it.is_dir, &|n| existing.has(n) || ours.has(n));
        } else if ours.has(&want) {
            name = vfs::unique_name(&want, it.is_dir, &|n| existing.has(n) || ours.has(n));
        } else if let Some(ex) = existing.get(&want) {
            if policy == Policy::Rename {
                name = vfs::unique_name(&want, it.is_dir, &|n| existing.has(n) || ours.has(n));
            } else {
                match resolve(policy, it, &ex) {
                    Resolve::Skip => continue,
                    // into the folder that is there, spelled as it is
                    Resolve::Merge => {
                        merge = true;
                        name = ex.name.clone();
                    }
                    Resolve::Overwrite => {}
                    Resolve::ReplaceOther => {
                        let mut del = Vec::new();
                        plan_delete(dst, &join(dst_dir, &ex.name), ex.is_dir && !ex.link, true, &mut del)?;
                        run_steps(run, src, dst, del)?;
                    }
                }
            }
        }
        existing.add(Entry { name: name.clone(), is_dir: it.is_dir, ..Default::default() });
        ours.add(Entry { name: name.clone(), is_dir: it.is_dir, ..Default::default() });
        // a move inside one place is a rename
        if kind == Kind::Move && !merge && can_rename {
            let to = join(dst_dir, &name);
            let renamed = if both_local {
                std::fs::rename(&it.path, &to).is_ok()
            } else {
                lock(src).rename(&it.path, &to).is_ok()
            };
            if renamed {
                // done already: undo can take it back even if a later item fails
                if top {
                    out.created.push((it.name.clone(), name.clone()));
                }
                continue;
            }
        }
        plan_copy(src, dst, kind, it, dst_dir, &name, merge, policy, ignore_case, &mut steps)?;
        if !merge {
            planned.push((it.name.clone(), name.clone()));
        }
    }
    if top {
        out.created.extend(planned);
    }
    run_steps(run, src, dst, steps)
}

fn run_steps(run: &mut Run, src: &Conn, dst: &Conn, steps: Vec<Step>) -> Res<()> {
    if steps.is_empty() {
        return Ok(());
    }
    let total: u64 = steps.iter().map(|s| if let Step::Copy { size, .. } = s { *size } else { 0 }).sum();
    let files = steps.iter().filter(|s| matches!(s, Step::Copy { .. } | Step::DelFile { .. })).count();
    let _ = run.tx.send(Msg::JobTotal { id: run.id, total: run.done_before + total, files });
    for step in &steps {
        run.check()?;
        match step {
            Step::MkDir(p) => {
                let _ = lock(dst).mkdir(p); // fine if it already exists
            }
            Step::Copy { from, to, size } => {
                let name = vfs::file_name(from);
                let mut attempt = 0;
                loop {
                    let base = run.done_before;
                    run.say(base, &name);
                    let (tx, ctx, id) = (run.tx, run.ctx, run.id);
                    let mut last = run.last;
                    let mut report = |n: u64| {
                        if last.elapsed() > Duration::from_millis(100) {
                            last = Instant::now();
                            let _ = tx.send(Msg::JobProgress { id, done: base + n, current: name.clone() });
                            ctx.request_repaint();
                        }
                    };
                    let r = copy_file(src, dst, from, to, &mut report);
                    run.last = last;
                    match r {
                        Ok(()) => break,
                        Err(e) if attempt < run.retry.tries => {
                            attempt += 1;
                            run.say(base, &format!("{name} failed ({e}); retrying {attempt} of {}…", run.retry.tries));
                            let until = Instant::now() + run.retry.delay;
                            while Instant::now() < until {
                                run.check()?;
                                std::thread::sleep(Duration::from_millis(100));
                            }
                            let _ = lock(src).reconnect();
                            if !Arc::ptr_eq(src, dst) {
                                let _ = lock(dst).reconnect();
                            }
                        }
                        Err(e) => {
                            let tries = if attempt > 0 { format!(" (after {} tries)", attempt + 1) } else { String::new() };
                            return Err(format!("{name}: {e}{tries}"));
                        }
                    }
                }
                run.done_before += size;
            }
            Step::DelFile { dst: on_dst, path } => {
                let c = if *on_dst { dst } else { src };
                let name = vfs::file_name(path);
                run.say(run.done_before, &name);
                lock(c).remove_file(path).map_err(|e| format!("{name}: {e}"))?;
            }
            Step::DelDir { dst: on_dst, path, quiet } => {
                let c = if *on_dst { dst } else { src };
                let r = lock(c).remove_dir(path);
                if let Err(e) = r {
                    if !quiet {
                        return Err(format!("{}: {e}", vfs::file_name(path)));
                    }
                }
            }
        }
    }
    run.say(run.done_before, "");
    Ok(())
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("FlyExplorer transfers");
    let _ = std::fs::create_dir_all(&dir);
    let stamp = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    dir.join(format!("{stamp}-{name}"))
}

/// Copies one file between any two places.
fn copy_file(src: &Conn, dst: &Conn, from: &str, to: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
    let src_local = lock(src).local_path(from);
    if let Some(sl) = src_local {
        return lock(dst).upload(&sl, to, progress);
    }
    let dst_local = lock(dst).local_path(to);
    if let Some(dl) = dst_local {
        return lock(src).download(from, &dl, progress);
    }
    // remote to remote: through a temporary file on this Mac
    // (each side is locked in a statement of its own: src and dst can be one connection,
    // and a guard kept alive while the other side is locked would wait on itself)
    let tmp = temp_file(&vfs::file_name(from));
    let got = lock(src).download(from, &tmp, &mut |n| progress(n / 2));
    let r = got.and_then(|_| {
        let size = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        lock(dst).upload(&tmp, to, &mut |n| progress(size / 2 + n / 2))
    });
    let _ = std::fs::remove_file(&tmp);
    r
}

fn delete(run: &mut Run, conn: &Conn, items: &[Item]) -> Res<()> {
    let mut steps = Vec::new();
    for it in items {
        plan_delete(conn, &it.path, it.is_dir, false, &mut steps)?;
    }
    run_steps(run, conn, conn, steps)
}

/// Moves one item on this Mac to the Trash, downloading it first if it is only in the cloud.
fn trash_local(run: &mut Run, path: &std::path::Path) -> Result<std::path::PathBuf, crate::mac::TrashError> {
    let mut last: Option<Instant> = None;
    crate::mac::trash_with(path, &mut |item, visit| {
        run.check()?;
        if let crate::mac::Visit::Download(size) = visit {
            // a big download is always named; small ones at most every 100 ms
            let due = last.is_none_or(|said| said.elapsed() > Duration::from_millis(100));
            if due || size >= 1_000_000 {
                last = Some(Instant::now());
                let name = item.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                run.say(0, &format!("Downloading “{name}” from the cloud"));
            }
        }
        Ok(())
    })
}

/// Unlocks a locked item and moves it to the Trash; if it stays where it was, it is
/// locked again.
fn trash_unlocked(run: &mut Run, path: &std::path::Path) -> Res<std::path::PathBuf> {
    crate::mac::set_locked(path, false).map_err(|e| format!("it is locked and couldn't be unlocked ({e})"))?;
    match trash_local(run, path) {
        Ok(t) => Ok(t),
        Err(e) if std::fs::symlink_metadata(path).is_ok() => match crate::mac::set_locked(path, true) {
            Ok(()) => Err(e.text),
            Err(lock_err) => Err(format!("{}; it is left unlocked, as locking it again failed ({lock_err})", e.text)),
        },
        Err(e) => Err(e.text),
    }
}

/// Moves an item, unlocking it first if it is locked (and locking it again if the move
/// fails); with `lock_after`, it is locked where it lands. Undo and redo of Move to Trash
/// for locked items.
fn rename_locked(conn: &Conn, from: &str, to: &str, lock_after: bool) -> Res<()> {
    let name = vfs::file_name(from);
    let (from_local, to_local) = {
        let mut c = lock(conn);
        (c.local_path(from), c.local_path(to))
    };
    let (Some(from_local), Some(to_local)) = (from_local, to_local) else {
        return Err("Locked items can only be moved on this Mac or on a mounted share".into());
    };
    let was_locked = crate::mac::is_locked(&from_local);
    if was_locked {
        crate::mac::set_locked(&from_local, false).map_err(|e| format!("“{name}” is locked and couldn't be unlocked ({e})"))?;
    }
    if let Err(e) = lock(conn).rename(from, to) {
        if was_locked && let Err(lock_err) = crate::mac::set_locked(&from_local, true) {
            return Err(format!("“{name}”: {e}; it is left unlocked, as locking it again failed ({lock_err})"));
        }
        return Err(format!("“{name}”: {e}"));
    }
    if lock_after {
        crate::mac::set_locked(&to_local, true).map_err(|e| format!("“{name}” is back but unlocked: locking it again failed ({e})"))?;
    }
    Ok(())
}

fn trash(run: &mut Run, conn: &Conn, items: &[Item], unlock: bool, out: &mut Output) -> Res<()> {
    let _ = run.tx.send(Msg::JobTotal { id: run.id, total: 0, files: items.len() });
    let mut failed = Vec::new();
    // changed since the person was asked about them: not failures, so no Delete Immediately
    let mut left_alone = Vec::new();
    for it in items {
        run.check()?;
        run.say(0, &it.name);
        let local = lock(conn).local_path(&it.path);
        let Some(local) = local else {
            failed.push(format!("“{}”: this place has no Trash", it.name));
            continue;
        };
        if unlock {
            // the person agreed to move these locked items anyway
            match std::fs::symlink_metadata(&local) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    left_alone.push(format!("“{}” isn't there any more.", it.name));
                    continue;
                }
                Err(e) => {
                    failed.push(format!("“{}”: {e}", it.name));
                    continue;
                }
                Ok(m) if !crate::mac::locked_in(&m) => {
                    left_alone.push(format!("“{}” isn't locked any more, so it was left where it is.", it.name));
                    continue;
                }
                Ok(_) => {}
            }
        }
        let moved = if unlock {
            trash_unlocked(run, &local)
        } else {
            match trash_local(run, &local) {
                // refused because it is locked: asked about once the others are in the Trash
                Err(e) if e.is_no_permission() && crate::mac::is_locked(&local) => {
                    run.check()?;
                    out.locked.push(it.clone());
                    continue;
                }
                moved => moved.map_err(String::from),
            }
        };
        match moved {
            Ok(t) => out.trashed.push((local.to_string_lossy().to_string(), t.to_string_lossy().to_string())),
            Err(e) => {
                // Stop ends the job rather than counting as this item failing
                run.check()?;
                failed.push(format!("“{}”: {e}", it.name));
            }
        }
    }
    let mut report = Vec::new();
    if !failed.is_empty() {
        report.push(format!(
            "{} couldn't be moved to the Trash:\n{}\n\nUse Delete Immediately (⌥⌘⌫) to delete them for good.",
            if failed.len() == 1 { "One item" } else { "Some items" },
            failed.join("\n")
        ));
    }
    if !left_alone.is_empty() {
        report.push(left_alone.join("\n"));
    }
    if report.is_empty() { Ok(()) } else { Err(report.join("\n\n")) }
}

/// Copies a template to `path`, never over a file that is already there.
fn create_from_template(conn: &Conn, template: &std::path::Path, path: &str) -> Res<()> {
    let name = vfs::file_name(path);
    if !template.is_file() {
        return Err(format!("The template “{}” isn't in the Templates folder any more", template.display()));
    }
    let mut c = lock(conn);
    if let Some(local) = c.local_path(path) {
        let mut src = std::fs::File::open(template).map_err(|e| e.to_string())?;
        let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(&local).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => format!("“{name}” already exists in this folder"),
            _ => format!("{name}: {e}"),
        })?;
        return match std::io::copy(&mut src, &mut dst) {
            Ok(_) => Ok(()),
            Err(e) => {
                drop(dst);
                let _ = std::fs::remove_file(&local);
                Err(format!("{name}: {e}"))
            }
        };
    }
    let dir = vfs::parent(path).unwrap_or_else(|| "/".into());
    // Uploads replace what is there, so the folder must be read first. Names differing only
    // in letter case count as taken: many servers can't tell them apart.
    let entries = c.list(&dir).map_err(|e| format!("{name}: the folder couldn't be read to check the name is free ({e})"))?;
    let lower = name.to_lowercase();
    if entries.iter().any(|e| e.leaf().to_lowercase() == lower) {
        return Err(format!("“{name}” already exists in this folder"));
    }
    c.upload(template, path, &mut |_| {})
}

fn run_ops(run: &mut Run, ops: &[Op], out: &mut Output) -> Res<()> {
    let _ = run.tx.send(Msg::JobTotal { id: run.id, total: 0, files: ops.len() });
    for op in ops {
        run.check()?;
        match op {
            Op::Rename { conn, from, to } => {
                run.say(0, &vfs::file_name(to));
                lock(conn).rename(from, to).map_err(|e| format!("{}: {e}", vfs::file_name(from)))?;
            }
            Op::Mkdir { conn, path } => lock(conn).mkdir(path)?,
            Op::RemoveEmptyDir { conn, path } => lock(conn)
                .remove_dir(path)
                .map_err(|e| format!("{} isn't empty any more, so it was kept ({e})", vfs::file_name(path)))?,
            Op::CreateFile { conn, path } => lock(conn).create_file(path)?,
            Op::CreateFromTemplate { conn, template, path } => {
                run.say(0, &vfs::file_name(path));
                create_from_template(conn, template, path)?
            }
            Op::RemoveTree { conn, path, is_dir } => {
                let mut steps = Vec::new();
                plan_delete(conn, path, *is_dir, false, &mut steps)?;
                run_steps(run, conn, conn, steps)?;
            }
            Op::Trash { conn, path } => {
                let local = lock(conn).local_path(path).ok_or("this place has no Trash")?;
                let t = trash_local(run, &local)?;
                out.trashed.push((local.to_string_lossy().to_string(), t.to_string_lossy().to_string()));
            }
            Op::RenameLocked { conn, from, to, lock_after } => rename_locked(conn, from, to, *lock_after)?,
            Op::Symlink { conn, target, path } => lock(conn).symlink(target, path)?,
            Op::Alias { conn, target, path } => {
                let (t, p) = {
                    let mut c = lock(conn);
                    (c.local_path(target), c.local_path(path))
                };
                match (t, p) {
                    (Some(t), Some(p)) => crate::mac::make_alias(&t, &p)?,
                    _ => return Err("Aliases can only be made on this Mac or on a mounted share".into()),
                }
            }
            Op::EmptyTrash => {
                run.say(0, "Trash");
                crate::mac::empty_trash()?
            }
            Op::SetMode { conn, path, mode } => lock(conn).set_mode(path, *mode)?,
            Op::SetOwner { conn, path, owner, group } => lock(conn).set_owner(path, owner, group)?,
            Op::SetTags { conn, path, tags } => {
                let p = lock(conn).local_path(path).ok_or("Tags can only be set on this Mac or on a mounted share")?;
                crate::mac::set_tags(&p, tags)?
            }
            Op::Transfer { kind, src, items, dst, dst_dir, policy } => {
                transfer(run, *kind, src, dst, dst_dir, items, *policy, out, true)?;
                // nobody is asked in the middle of a batch
                if !out.ask.is_empty() {
                    return Err(format!("“{}” already exists there", std::mem::take(&mut out.ask).join("”, “")));
                }
            }
        }
    }
    Ok(())
}

fn sync(run: &mut Run, src: &Conn, dst: &Conn, plan: &[crate::sync::Action]) -> Res<()> {
    use crate::sync::What;
    let mut steps = Vec::new();
    for a in plan {
        match a.what {
            What::MkDir => steps.push(Step::MkDir(a.dst.clone())),
            What::Add | What::Update => steps.push(Step::Copy { from: a.src.clone(), to: a.dst.clone(), size: a.size }),
            What::Delete => plan_delete(dst, &a.dst, a.is_dir, true, &mut steps)?,
        }
    }
    run_steps(run, src, dst, steps)
}

#[allow(clippy::too_many_arguments)]
fn rsync_sync(
    run: &mut Run,
    src: &Conn,
    dst: &Conn,
    src_dir: &str,
    dst_dir: &str,
    opts: &crate::sync::Options,
    remote: &crate::rsync::Remote,
    local: &str,
    upload: bool,
    plan: Option<Vec<crate::sync::Action>>,
) -> Res<()> {
    let server = if upload { dst } else { src };
    run.say(0, "Checking for rsync…");
    let local_rsync = crate::rsync::find();
    let remote_has = lock(server).exec("command -v rsync >/dev/null 2>&1").map(|(code, _)| code == 0).unwrap_or(false);
    let why_not = match (&local_rsync, remote_has) {
        (None, _) => Some("this Mac has no rsync"),
        (_, false) => Some("the server has no rsync"),
        _ => None,
    };
    if let (Some((bin, modern)), None) = (&local_rsync, why_not) {
        let args = crate::rsync::args(opts, local, remote, upload, *modern);
        match run_rsync(run, bin, &args)? {
            None => return Ok(()),
            // ssh couldn't sign in without a password, or the connection failed: fall back
            Some(err) => run.say(0, &format!("rsync couldn't connect ({err}); copying file by file")),
        }
    } else if let Some(w) = why_not {
        run.say(0, &format!("Copying file by file: {w}"));
    }
    let plan = match plan {
        Some(p) => p,
        None => crate::sync::compare(src, src_dir, dst, dst_dir, opts, run.cancel)?,
    };
    let total: u64 = plan.iter().map(|a| a.size).sum();
    let _ = run.tx.send(Msg::JobTotal { id: run.id, total, files: plan.len() });
    sync(run, src, dst, &plan)
}

/// Runs rsync. Ok(None) when it finished; Ok(Some(reason)) when ssh couldn't connect,
/// so the caller can fall back; Err for other failures.
fn run_rsync(run: &mut Run, bin: &std::path::Path, args: &[String]) -> Res<Option<String>> {
    use std::io::{BufRead, BufReader, Read};
    use std::process::{Command, Stdio};
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("rsync couldn't start: {e}"))?;
    let stderr = child.stderr.take();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = stderr {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    let mut files = 0u64;
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if run.cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                break;
            }
            if !line.trim().is_empty() {
                files += 1;
                run.say(0, &format!("rsync: {line} ({files} done)"));
            }
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    run.check()?;
    match status.code() {
        Some(0) => Ok(None),
        // 255: ssh failed (no key, host unreachable); 12/5: protocol errors before the transfer
        Some(255) | Some(12) | Some(5) if files == 0 => Ok(Some(err.lines().last().unwrap_or("ssh failed").trim().to_string())),
        Some(c) => Err(format!("rsync stopped with code {c}.\n\n{}", err.trim())),
        None => Err("rsync was stopped".into()),
    }
}

// ------------------------------------------------------------------ folder sizes and Find

/// Total size of the files in a folder and everything inside it (links are not followed).
pub fn dir_size(conn: &Conn, path: &str, cancel: &AtomicBool) -> Res<u64> {
    let local = lock(conn).local_path(path);
    if let Some(p) = local {
        return Ok(local_dir_size(&p, cancel));
    }
    let mut total = 0;
    let mut stack = vec![path.to_string()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Stopped".into());
        }
        for e in lock(conn).list(&dir)? {
            if e.is_dir {
                if !e.link {
                    stack.push(join(&dir, &e.name));
                }
            } else {
                total += e.size.unwrap_or(0);
            }
        }
    }
    Ok(total)
}

fn local_dir_size(p: &std::path::Path, cancel: &AtomicBool) -> u64 {
    let mut total = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else {
                total += m.len();
            }
        }
    }
    total
}

/// Searches `root` and its subfolders for names matching `pattern`, sending results in batches.
#[allow(clippy::too_many_arguments)]
pub fn find(
    search: u64,
    conn: Conn,
    root: String,
    pattern: String,
    subfolders: bool,
    hidden: bool,
    cancel: Arc<AtomicBool>,
    tx: Sender<Msg>,
    ctx: egui::Context,
) {
    std::thread::spawn(move || {
        let pats = vfs::patterns(&pattern);
        let local = lock(&conn).local_path(&root);
        let mut queue = std::collections::VecDeque::from([root.clone()]);
        let mut batch = Vec::new();
        let mut found = 0usize;
        let mut last = Instant::now();
        let mut seen = HashSet::new();
        while let Some(dir) = queue.pop_front() {
            if cancel.load(Ordering::Relaxed) || found >= 5000 {
                break;
            }
            let list = match &local {
                Some(_) => vfs::list_local_quick(std::path::Path::new(&dir)),
                None => lock(&conn).list(&dir).unwrap_or_default(),
            };
            for e in list {
                if !hidden && e.hidden() {
                    continue;
                }
                if vfs::matches_any(&pats, &e.name) {
                    batch.push((dir.clone(), e.clone()));
                    found += 1;
                }
                if subfolders && e.is_dir && !e.link {
                    let p = join(&dir, &e.name);
                    if seen.insert(p.clone()) {
                        queue.push_back(p);
                    }
                }
            }
            if !batch.is_empty() && last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                let _ = tx.send(Msg::Found { search, items: std::mem::take(&mut batch), done: false });
                ctx.request_repaint();
            }
        }
        let _ = tx.send(Msg::Found { search, items: batch, done: true });
        ctx.request_repaint();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::LocalVfs;

    fn conn() -> Conn {
        Arc::new(Mutex::new(Box::new(LocalVfs) as Box<dyn Vfs>))
    }

    fn setup(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("flyexplorer-jobs-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src/sub")).unwrap();
        std::fs::create_dir_all(d.join("dst/sub")).unwrap();
        std::fs::write(d.join("src/a.txt"), b"new a").unwrap();
        std::fs::write(d.join("src/sub/b.txt"), b"new b").unwrap();
        std::fs::write(d.join("dst/a.txt"), b"old a").unwrap();
        std::fs::write(d.join("dst/sub/b.txt"), b"old b").unwrap();
        d
    }

    fn items(d: &std::path::Path) -> Vec<Item> {
        let s = d.join("src").to_string_lossy().to_string();
        vfs::list_local(std::path::Path::new(&s)).unwrap().iter().map(|e| Item::from_entry(&s, e)).collect()
    }

    fn go(work: Work) -> (Res<()>, Output) {
        let (tx, rx) = std::sync::mpsc::channel();
        spawn(1, work, Retry { tries: 0, delay: Duration::ZERO }, Arc::new(AtomicBool::new(false)), tx, egui::Context::default());
        loop {
            if let Ok(Msg::JobDone { result, output, .. }) = rx.recv() {
                return (result, output);
            }
        }
    }

    #[test]
    fn policies() {
        for (policy, a, b, extra) in [
            (Policy::Replace, "new a", "new b", None),
            (Policy::Skip, "old a", "old b", None),
            (Policy::Rename, "old a", "old b", Some("a 2.txt")),
        ] {
            let d = setup(&format!("{policy:?}"));
            let c = conn();
            let dst = d.join("dst").to_string_lossy().to_string();
            let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: c.clone(), dst: c, dst_dir: dst, items: items(&d), policy });
            r.unwrap();
            assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), a, "{policy:?}");
            if let Some(x) = extra {
                assert_eq!(std::fs::read_to_string(d.join("dst").join(x)).unwrap(), "new a");
                assert!(out.created.iter().any(|(_, n)| n == x));
                assert!(d.join("dst/sub 2/b.txt").exists());
            } else {
                assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), b, "{policy:?}");
            }
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn move_and_duplicate() {
        let d = setup("move");
        let c = conn();
        let src = d.join("src").to_string_lossy().to_string();
        // copy onto itself makes a duplicate
        let it = items(&d).into_iter().filter(|i| i.name == "a.txt").collect();
        let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: c.clone(), dst: c.clone(), dst_dir: src.clone(), items: it, policy: Policy::Ask });
        r.unwrap();
        assert_eq!(out.created, vec![("a.txt".to_string(), "a copy.txt".to_string())]);
        // a folder can't go into itself
        let sub: Vec<Item> = items(&d).into_iter().filter(|i| i.name == "sub").collect();
        let (r, _) = go(Work::Transfer { kind: Kind::Copy, src: c.clone(), dst: c.clone(), dst_dir: format!("{src}/sub"), items: sub, policy: Policy::Ask });
        assert!(r.is_err());
        // move with merge keeps skipped content in the source
        let dst = d.join("dst").to_string_lossy().to_string();
        let (r, _) = go(Work::Transfer { kind: Kind::Move, src: c.clone(), dst: c, dst_dir: dst, items: items(&d), policy: Policy::Skip });
        r.unwrap();
        assert!(d.join("src/sub/b.txt").exists());
        assert!(d.join("dst/a copy.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server stand-in: files in a temp folder, reached only through the interface (no
    /// local paths), so transfers go the way they do between servers.
    struct FakeServer {
        place: &'static str,
        /// Listing this folder fails, like a server that drops the connection.
        broken: Option<String>,
        /// Its files can be reached on this Mac too, like a mounted SMB share.
        mounted: bool,
        /// Its names ignore letter case, like an SMB server.
        folds: bool,
    }

    impl Vfs for FakeServer {
        fn label(&self) -> String {
            "fake".into()
        }
        fn kind(&self) -> &'static str {
            "Fake"
        }
        fn home(&mut self) -> Res<String> {
            Ok("/".into())
        }
        fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
            if self.broken.as_deref() == Some(path) {
                return Err("connection reset".into());
            }
            LocalVfs.list(path)
        }
        fn mkdir(&mut self, path: &str) -> Res<()> {
            LocalVfs.mkdir(path)
        }
        fn remove_file(&mut self, path: &str) -> Res<()> {
            LocalVfs.remove_file(path)
        }
        fn remove_dir(&mut self, path: &str) -> Res<()> {
            LocalVfs.remove_dir(path)
        }
        fn rename(&mut self, from: &str, to: &str) -> Res<()> {
            LocalVfs.rename(from, to)
        }
        fn download(&mut self, path: &str, to: &std::path::Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
            LocalVfs.download(path, to, progress)
        }
        fn upload(&mut self, from: &std::path::Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
            LocalVfs.upload(from, path, progress)
        }
        fn place(&self) -> Option<String> {
            Some(self.place.into())
        }
        fn local_path(&mut self, path: &str) -> Option<PathBuf> {
            self.mounted.then(|| PathBuf::from(path))
        }
        fn ignores_case(&mut self, _dir: &str) -> bool {
            self.folds
        }
    }

    fn server(place: &'static str, broken: Option<String>) -> Conn {
        Arc::new(Mutex::new(Box::new(FakeServer { place, broken, mounted: false, folds: false }) as Box<dyn Vfs>))
    }

    fn folding_server(folds: bool) -> Conn {
        Arc::new(Mutex::new(Box::new(FakeServer { place: "u@nas:445", broken: None, mounted: false, folds }) as Box<dyn Vfs>))
    }

    /// Like `go`, but a job that doesn't finish in time (waiting on itself) fails the test
    /// instead of hanging it.
    fn go_soon(work: Work) -> (Res<()>, Output) {
        let (tx, rx) = std::sync::mpsc::channel();
        spawn(1, work, Retry { tries: 0, delay: Duration::ZERO }, Arc::new(AtomicBool::new(false)), tx, egui::Context::default());
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(Msg::JobDone { result, output, .. }) => return (result, output),
                Ok(_) => {}
                Err(_) => panic!("the job didn't finish: it waits on its own connection"),
            }
        }
    }

    fn mounted_share() -> Conn {
        Arc::new(Mutex::new(Box::new(FakeServer { place: "guest@nas:445", broken: None, mounted: true, folds: false }) as Box<dyn Vfs>))
    }

    #[test]
    fn copies_within_one_server_connection() {
        let d = setup("oneconn");
        let c = server("u@h:22", None);
        let (src, dst) = (d.join("src").to_string_lossy().to_string(), d.join("dst").to_string_lossy().to_string());
        let a: Vec<Item> = items(&d).into_iter().filter(|i| i.name == "a.txt").collect();
        // from one folder to another through the same connection (download, then upload)
        let (r, _) = go_soon(Work::Transfer { kind: Kind::Copy, src: c.clone(), dst: c.clone(), dst_dir: dst, items: a.clone(), policy: Policy::Replace });
        r.unwrap();
        assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), "new a");
        assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "old b");
        // Duplicate: onto itself through the same connection
        let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: c.clone(), dst: c.clone(), dst_dir: src, items: a, policy: Policy::Ask });
        r.unwrap();
        assert_eq!(out.created, vec![("a.txt".to_string(), "a copy.txt".to_string())]);
        assert_eq!(std::fs::read_to_string(d.join("src/a copy.txt")).unwrap(), "new a");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn alias_through_one_connection() {
        let d = setup("alias");
        let target = d.join("src/a.txt").to_string_lossy().to_string();
        let path = d.join("dst/a alias").to_string_lossy().to_string();
        let (r, _) = go_soon(Work::Ops(vec![Op::Alias { conn: conn(), target, path }]));
        r.unwrap();
        assert!(d.join("dst/a alias").exists());
        // a server without local paths says so (and doesn't wait on itself either)
        let (r, _) = go_soon(Work::Ops(vec![Op::Alias { conn: server("u@h:22", None), target: "/x".into(), path: "/y".into() }]));
        assert!(r.unwrap_err().contains("Aliases"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// “Report.txt” going where “report.txt” is, on a place that ignores case.
    fn case_setup(tag: &str) -> (PathBuf, Vec<Item>, String) {
        let d = std::env::temp_dir().join(format!("flyexplorer-jobs-case-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src/Sub")).unwrap();
        std::fs::create_dir_all(d.join("dst/sub")).unwrap();
        std::fs::write(d.join("src/Report.txt"), b"new").unwrap();
        std::fs::write(d.join("src/Sub/B.txt"), b"new b").unwrap();
        std::fs::write(d.join("dst/report.txt"), b"old").unwrap();
        std::fs::write(d.join("dst/sub/b.txt"), b"old b").unwrap();
        let s = d.join("src").to_string_lossy().to_string();
        let mut it: Vec<Item> = vfs::list_local(std::path::Path::new(&s)).unwrap().iter().map(|e| Item::from_entry(&s, e)).collect();
        it.sort_by(|x, y| x.name.cmp(&y.name));
        let dst = d.join("dst").to_string_lossy().to_string();
        (d, it, dst)
    }

    fn names_in(d: &std::path::Path) -> Vec<String> {
        let mut n: Vec<String> = vfs::list_local(d).unwrap().into_iter().map(|e| e.name).collect();
        n.sort();
        n
    }

    #[test]
    fn names_that_differ_only_in_case_clash_where_case_is_ignored() {
        // Ask: both names count as clashes, and nothing changes
        let (d, it, dst) = case_setup("ask");
        let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: folding_server(true), dst_dir: dst.clone(), items: it.clone(), policy: Policy::Ask });
        r.unwrap();
        assert_eq!(out.ask, vec!["Report.txt".to_string(), "Sub".to_string()]);
        assert_eq!(std::fs::read_to_string(d.join("dst/report.txt")).unwrap(), "old");
        // ...where case counts, they are different files
        let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: folding_server(false), dst_dir: dst, items: it.iter().filter(|i| i.is_dir).cloned().collect(), policy: Policy::Ask });
        assert!(r.is_ok() && out.ask.is_empty());
        let _ = std::fs::remove_dir_all(&d);

        // Skip: the file stays, and the folder is merged into the one that is there
        let (d, it, dst) = case_setup("skip");
        let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: folding_server(true), dst_dir: dst, items: it, policy: Policy::Skip });
        r.unwrap();
        // the merged folder was there before: undo must not take it away
        assert!(out.created.is_empty(), "{:?}", out.created);
        assert_eq!(std::fs::read_to_string(d.join("dst/report.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "old b");
        assert_eq!(names_in(&d.join("dst")), vec!["report.txt".to_string(), "sub".to_string()]);
        let _ = std::fs::remove_dir_all(&d);

        // Rename: a free name, the old file untouched
        let (d, it, dst) = case_setup("rename");
        let files: Vec<Item> = it.into_iter().filter(|i| !i.is_dir).collect();
        let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: folding_server(true), dst_dir: dst, items: files, policy: Policy::Rename });
        r.unwrap();
        assert_eq!(out.created, vec![("Report.txt".to_string(), "Report 2.txt".to_string())]);
        assert_eq!(std::fs::read_to_string(d.join("dst/report.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(d.join("dst/Report 2.txt")).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_items_one_name_where_case_is_ignored() {
        // “Report.txt” and “report.txt” (from two folders) into one folder: both are kept
        let d = std::env::temp_dir().join(format!("flyexplorer-jobs-two-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for x in ["a", "b", "dst"] {
            std::fs::create_dir_all(d.join(x)).unwrap();
        }
        std::fs::write(d.join("a/Report.txt"), b"first").unwrap();
        std::fs::write(d.join("b/report.txt"), b"second").unwrap();
        std::fs::write(d.join("dst/report 2.txt"), b"there").unwrap();
        let item = |dir: &str, name: &str| {
            let p = d.join(dir).join(name);
            Item { path: p.to_string_lossy().to_string(), name: name.into(), is_dir: false, size: Some(5), modified: Some(SystemTime::now()), to_name: None }
        };
        let dst = d.join("dst").to_string_lossy().to_string();
        // a server that ignores case, and this Mac's disk (when it does: it usually does)
        let mut places = vec![folding_server(true)];
        if vfs::local_ignores_case(&d) {
            places.push(conn());
        }
        for (policy, place) in [Policy::Replace, Policy::Newer, Policy::Skip, Policy::Rename].into_iter().flat_map(|p| places.iter().map(move |c| (p, c.clone()))) {
            for f in names_in(&d.join("dst")) {
                if f != "report 2.txt" {
                    std::fs::remove_file(d.join("dst").join(f)).unwrap();
                }
            }
            let items = vec![item("a", "Report.txt"), item("b", "report.txt")];
            let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: place, dst_dir: dst.clone(), items, policy });
            r.unwrap();
            assert_eq!(out.created, vec![("Report.txt".to_string(), "Report.txt".to_string()), ("report.txt".to_string(), "report 3.txt".to_string())], "{policy:?}");
            assert_eq!(std::fs::read_to_string(d.join("dst/Report.txt")).unwrap(), "first", "{policy:?}");
            assert_eq!(std::fs::read_to_string(d.join("dst/report 3.txt")).unwrap(), "second", "{policy:?}");
            assert_eq!(std::fs::read_to_string(d.join("dst/report 2.txt")).unwrap(), "there", "{policy:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn locked_items_are_asked_about_then_unlocked_into_the_trash() {
        let d = std::env::temp_dir().join(format!("flyexplorer-jobs-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("box")).unwrap();
        std::fs::write(d.join("plain.txt"), b"plain").unwrap();
        std::fs::write(d.join("locked.txt"), b"locked").unwrap();
        std::fs::write(d.join("box/inner locked.txt"), b"inner").unwrap();
        crate::mac::set_locked(&d.join("locked.txt"), true).unwrap();
        // a locked file inside a folder doesn't keep the folder out of the Trash
        crate::mac::set_locked(&d.join("box/inner locked.txt"), true).unwrap();
        let item = |name: &str, is_dir: bool| Item {
            path: d.join(name).to_string_lossy().to_string(),
            name: name.into(),
            is_dir,
            size: None,
            modified: None,
            to_name: None,
        };
        let all = vec![item("plain.txt", false), item("locked.txt", false), item("box", true)];

        let (r, out) = go_soon(Work::Trash { conn: conn(), items: all, unlock: false });
        r.unwrap();
        assert_eq!(out.locked.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), vec!["locked.txt"]);
        assert_eq!(out.trashed.len(), 2, "the others went to the Trash");
        assert!(d.join("locked.txt").exists() && crate::mac::is_locked(&d.join("locked.txt")), "left as it was");
        let mut in_trash = out.trashed.clone();

        let (r, out) = go_soon(Work::Trash { conn: conn(), items: out.locked, unlock: true });
        r.unwrap();
        assert!(out.locked.is_empty());
        assert_eq!(out.trashed.len(), 1);
        assert!(!d.join("locked.txt").exists());
        in_trash.extend(out.trashed);

        // unlocked in the meantime: left alone, and the person is told
        std::fs::write(d.join("was locked.txt"), b"x").unwrap();
        let (r, out) = go_soon(Work::Trash { conn: conn(), items: vec![item("was locked.txt", false)], unlock: true });
        let refused = r.unwrap_err();
        assert!(refused.contains("isn't locked any more") && !refused.contains("Delete Immediately"), "{refused}");
        assert!(out.trashed.is_empty() && d.join("was locked.txt").exists());

        // put everything back, then clean up
        for (orig, trashed) in &in_trash {
            std::fs::rename(trashed, orig).unwrap();
        }
        assert_eq!(std::fs::read_to_string(d.join("locked.txt")).unwrap(), "locked");
        crate::mac::set_locked(&d.join("box/inner locked.txt"), false).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn links_to_folders_are_deleted_themselves() {
        let d = setup("links");
        let keep = d.join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(keep.join("precious.txt"), b"keep me").unwrap();
        std::os::unix::fs::symlink(&keep, d.join("dst/sub/link")).unwrap();
        std::os::unix::fs::symlink(&keep, d.join("dst/top link")).unwrap();
        let dst = d.join("dst").to_string_lossy().to_string();
        // a folder with a link inside, and a link selected itself
        let doomed = vec![
            Item { path: format!("{dst}/sub"), name: "sub".into(), is_dir: true, size: None, modified: None, to_name: None },
            Item { path: format!("{dst}/top link"), name: "top link".into(), is_dir: true, size: None, modified: None, to_name: None },
        ];
        let (r, _) = go_soon(Work::Delete { conn: conn(), items: doomed });
        r.unwrap();
        assert!(!d.join("dst/sub").exists() && std::fs::symlink_metadata(d.join("dst/top link")).is_err());
        assert_eq!(std::fs::read_to_string(keep.join("precious.txt")).unwrap(), "keep me");
        // a folder copied onto a link to a folder, and a file onto a link to a file:
        // the links are replaced, what they point to stays as it was
        std::os::unix::fs::symlink(&keep, d.join("dst/sub")).unwrap();
        std::fs::remove_file(d.join("dst/a.txt")).unwrap();
        std::os::unix::fs::symlink(keep.join("precious.txt"), d.join("dst/a.txt")).unwrap();
        let (r, _) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: conn(), dst_dir: dst.clone(), items: items(&d), policy: Policy::Replace });
        r.unwrap();
        assert_eq!(std::fs::read_to_string(keep.join("precious.txt")).unwrap(), "keep me");
        assert_eq!(vfs::list_local(&keep).unwrap().len(), 1, "nothing was merged into the linked folder");
        assert!(!std::fs::symlink_metadata(d.join("dst/sub")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "new b");
        assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), "new a");
        // a file replacing a link to a folder (another case where case is ignored)
        std::os::unix::fs::symlink(&keep, d.join("dst/folder")).unwrap();
        std::fs::write(d.join("src/Folder"), b"a file").unwrap();
        let file = vec![Item { path: d.join("src/Folder").to_string_lossy().to_string(), name: "Folder".into(), is_dir: false, size: Some(6), modified: None, to_name: None }];
        let (r, _) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: conn(), dst_dir: dst, items: file, policy: Policy::Replace });
        r.unwrap();
        assert_eq!(std::fs::read_to_string(keep.join("precious.txt")).unwrap(), "keep me");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_disk_decides_for_names_spelled_differently() {
        // “café.txt” with the accent as one letter (as servers send it) going where
        // “café.txt” is stored with the accent as a mark of its own (as older Macs wrote
        // it), and a name that differs only in case: this Mac's disks take each pair for one
        let d = std::env::temp_dir().join(format!("flyexplorer-jobs-nfd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(d.join("dst")).unwrap();
        let (composed, decomposed) = ("caf\u{e9}.txt", "cafe\u{301}.txt");
        std::fs::write(d.join("src").join(composed), b"new").unwrap();
        std::fs::write(d.join("src/NOTES.txt"), b"new notes").unwrap();
        std::fs::write(d.join("dst").join(decomposed), b"old").unwrap();
        std::fs::write(d.join("dst/notes.txt"), b"old notes").unwrap();
        let one_accent = d.join("dst").join(composed).exists();
        let one_case = d.join("dst/NOTES.txt").exists();
        let s = d.join("src").to_string_lossy().to_string();
        let mut it: Vec<Item> = vfs::list_local(std::path::Path::new(&s)).unwrap().iter().map(|e| Item::from_entry(&s, e)).collect();
        it.sort_by(|x, y| x.name.cmp(&y.name));
        let dst = d.join("dst").to_string_lossy().to_string();
        // on this Mac (and on a mounted share) the disk is asked, whatever its rules
        for dst_conn in [conn(), mounted_share()] {
            let (r, out) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: dst_conn, dst_dir: dst.clone(), items: it.clone(), policy: Policy::Ask });
            r.unwrap();
            // (named as listed: a disk may store the accent either way)
            let mut want: Vec<String> = it
                .iter()
                .filter(|i| (i.name == "NOTES.txt" && one_case) || (i.name != "NOTES.txt" && one_accent))
                .map(|i| i.name.clone())
                .collect();
            want.sort();
            let mut got = out.ask.clone();
            got.sort();
            assert_eq!(got, want);
        }
        if one_accent && one_case {
            let (r, _) = go_soon(Work::Transfer { kind: Kind::Copy, src: conn(), dst: conn(), dst_dir: dst.clone(), items: it, policy: Policy::Skip });
            r.unwrap();
            assert_eq!(std::fs::read_to_string(d.join("dst").join(decomposed)).unwrap(), "old");
            assert_eq!(names_in(&d.join("dst")).len(), 2, "nothing was added");
            assert_eq!(std::fs::read_to_string(d.join("dst/notes.txt")).unwrap(), "old notes");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn two_connections_to_one_server_are_one_place() {
        let (a, b, other) = (server("u@h:22", None), server("u@h:22", None), server("u@elsewhere:22", None));
        assert!(same_server(&a, &a));
        assert!(same_server(&a, &b));
        assert!(!same_server(&a, &other));
        // this Mac has no server identity: only the same connection counts here
        assert!(!same_server(&conn(), &conn()));

        let d = setup("twoconns");
        let src = d.join("src").to_string_lossy().to_string();
        // a folder can't go into itself through a second tab on the same server
        let sub: Vec<Item> = items(&d).into_iter().filter(|i| i.name == "sub").collect();
        let (r, _) = go(Work::Transfer { kind: Kind::Copy, src: a.clone(), dst: b.clone(), dst_dir: format!("{src}/sub"), items: sub, policy: Policy::Replace });
        assert!(r.unwrap_err().contains("into itself"));
        assert_eq!(vfs::list_local(&d.join("src/sub")).unwrap().len(), 1, "nothing was copied");
        // ...checked before anything else in the batch changes (a.txt comes first)
        let mut batch = items(&d);
        batch.sort_by(|x, y| x.name.cmp(&y.name));
        assert_eq!(batch[0].name, "a.txt");
        let (r, _) = go(Work::Transfer { kind: Kind::Move, src: a.clone(), dst: b.clone(), dst_dir: format!("{src}/sub"), items: batch, policy: Policy::Replace });
        assert!(r.is_err());
        assert!(d.join("src/a.txt").exists(), "a.txt was moved before the check");
        // moving a file to where it already is (seen from the other tab) leaves it alone
        let a_txt: Vec<Item> = items(&d).into_iter().filter(|i| i.name == "a.txt").collect();
        let (r, out) = go(Work::Transfer { kind: Kind::Move, src: a.clone(), dst: b.clone(), dst_dir: src.clone(), items: a_txt.clone(), policy: Policy::Replace });
        r.unwrap();
        assert!(out.created.is_empty());
        assert_eq!(std::fs::read_to_string(d.join("src/a.txt")).unwrap(), "new a");
        // and copying it there makes a duplicate, as within one tab
        let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: a, dst: b, dst_dir: src.clone(), items: a_txt, policy: Policy::Ask });
        r.unwrap();
        assert_eq!(out.created, vec![("a.txt".to_string(), "a copy.txt".to_string())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ask_stops_before_changing_anything() {
        let d = setup("ask");
        let c = conn();
        let dst = d.join("dst").to_string_lossy().to_string();
        let (r, out) = go(Work::Transfer { kind: Kind::Move, src: c.clone(), dst: c.clone(), dst_dir: dst, items: items(&d), policy: Policy::Ask });
        r.unwrap();
        let mut ask = out.ask.clone();
        ask.sort();
        assert_eq!(ask, vec!["a.txt".to_string(), "sub".to_string()]);
        assert!(out.created.is_empty());
        assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), "old a");
        assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "old b");
        assert!(d.join("src/a.txt").exists() && d.join("src/sub/b.txt").exists());
        // no clashes: Ask just copies
        std::fs::create_dir_all(d.join("empty")).unwrap();
        let empty = d.join("empty").to_string_lossy().to_string();
        let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: c.clone(), dst: c, dst_dir: empty, items: items(&d), policy: Policy::Ask });
        r.unwrap();
        assert!(out.ask.is_empty());
        assert_eq!(std::fs::read_to_string(d.join("empty/sub/b.txt")).unwrap(), "new b");
        // inside a batch nobody can be asked: it stops instead of replacing
        let dst = d.join("dst").to_string_lossy().to_string();
        let op = Op::Transfer { kind: Kind::Copy, src: conn(), items: items(&d), dst: conn(), dst_dir: dst, policy: Policy::Ask };
        let (r, out) = go(Work::Ops(vec![op]));
        assert!(r.unwrap_err().contains("already exists"));
        assert!(out.ask.is_empty());
        assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), "old a");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unreadable_destination_never_replaces() {
        for policy in [Policy::Ask, Policy::Replace] {
            let d = setup(&format!("unreadable-{policy:?}"));
            let dst = d.join("dst").to_string_lossy().to_string();
            let s = server("u@h:21", Some(dst.clone()));
            let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: s.clone(), dst: s, dst_dir: dst, items: items(&d), policy });
            let e = r.unwrap_err();
            assert!(e.contains("couldn't be read") && e.contains("connection reset"), "{e}");
            assert!(out.ask.is_empty() && out.created.is_empty());
            assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), "old a", "{policy:?}");
            assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "old b", "{policy:?}");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn unreadable_folder_while_merging_replaces_nothing() {
        let d = setup("merge-unreadable");
        let dst = d.join("dst").to_string_lossy().to_string();
        let s = server("u@h:21", Some(format!("{dst}/sub")));
        let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: s.clone(), dst: s.clone(), dst_dir: dst.clone(), items: items(&d), policy: Policy::Replace });
        assert!(r.unwrap_err().contains("couldn't be read"));
        assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "old b");
        // nothing was written, so undo has nothing to take away (not the old a.txt)
        assert_eq!(std::fs::read_to_string(d.join("dst/a.txt")).unwrap(), "old a");
        assert!(out.created.is_empty(), "{:?}", out.created);
        // with Skip too, the files inside aren't written over
        let (r, _) = go(Work::Transfer { kind: Kind::Move, src: s.clone(), dst: s, dst_dir: dst, items: items(&d), policy: Policy::Skip });
        assert!(r.unwrap_err().contains("couldn't be read"));
        assert_eq!(std::fs::read_to_string(d.join("dst/sub/b.txt")).unwrap(), "old b");
        assert_eq!(std::fs::read_to_string(d.join("src/sub/b.txt")).unwrap(), "new b");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mounted_share_is_the_same_place_as_its_folder_here() {
        let d = setup("mounted");
        std::os::unix::fs::symlink(d.join("src"), d.join("link")).unwrap();
        let (here, share) = (conn(), mounted_share());
        let link = d.join("link").to_string_lossy().to_string();
        // the folder seen through the share (another path spelling) can't take itself
        let sub: Vec<Item> = items(&d).into_iter().filter(|i| i.name == "sub").collect();
        let (r, _) = go(Work::Transfer { kind: Kind::Copy, src: here.clone(), dst: share.clone(), dst_dir: format!("{link}/sub"), items: sub, policy: Policy::Replace });
        assert!(r.unwrap_err().contains("into itself"));
        // moving a file to where it already is does nothing; copying it makes a duplicate
        let a_txt: Vec<Item> = items(&d).into_iter().filter(|i| i.name == "a.txt").collect();
        let (r, out) = go(Work::Transfer { kind: Kind::Move, src: here.clone(), dst: share.clone(), dst_dir: link.clone(), items: a_txt.clone(), policy: Policy::Replace });
        r.unwrap();
        assert!(out.created.is_empty());
        assert_eq!(std::fs::read_to_string(d.join("src/a.txt")).unwrap(), "new a");
        let (r, out) = go(Work::Transfer { kind: Kind::Copy, src: here.clone(), dst: share.clone(), dst_dir: link, items: a_txt.clone(), policy: Policy::Ask });
        r.unwrap();
        assert!(out.ask.is_empty());
        assert_eq!(out.created, vec![("a.txt".to_string(), "a copy.txt".to_string())]);
        // a link in another folder pointing at the file isn't the file's own place: Ask asks
        std::fs::create_dir_all(d.join("other")).unwrap();
        std::os::unix::fs::symlink(d.join("src/a.txt"), d.join("other/a.txt")).unwrap();
        let other = d.join("other").to_string_lossy().to_string();
        let (r, out) = go(Work::Transfer { kind: Kind::Move, src: here, dst: share, dst_dir: other, items: a_txt, policy: Policy::Ask });
        r.unwrap();
        assert_eq!(out.ask, vec!["a.txt".to_string()]);
        assert_eq!(std::fs::read_to_string(d.join("src/a.txt")).unwrap(), "new a");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn running_work_keeps_its_disk_from_being_ejected() {
        use crate::volumes::Volume;
        let d = setup("eject");
        std::fs::create_dir_all(d.join("disk/in")).unwrap();
        let disk = d.join("disk").canonicalize().unwrap();
        let usb = [Volume::fake("USB", disk.to_str().unwrap(), None)];
        let into = disk.join("in").to_string_lossy().to_string();
        let item = Item { path: "/tmp/a".into(), name: "a".into(), is_dir: false, size: None, modified: None, to_name: None };
        let work = Work::Transfer { kind: Kind::Copy, src: conn(), dst: conn(), dst_dir: into.clone(), items: vec![item], policy: Policy::Ask };
        let working = Working::new(&work).unwrap();
        assert!(claim(&usb).unwrap_err().contains("USB"));
        drop(claim(&[Volume::fake("B", d.join("dis").to_str().unwrap(), None)]).unwrap());
        drop(working);
        // ---- deleting (undo of a copy), also through a link to the disk
        std::os::unix::fs::symlink(&disk, d.join("link")).unwrap();
        for path in [into, d.join("link/in").to_string_lossy().to_string()] {
            let undo = Work::Ops(vec![Op::RemoveTree { conn: conn(), path, is_dir: true }]);
            let working = Working::new(&undo).unwrap();
            assert!(claim(&usb).is_err());
            drop(working);
        }
        // ---- copying again (redo) into a link to the disk, or a folder in it yet to be made
        for dst_dir in [d.join("link"), d.join("link/new/deeper")] {
            let redo = Work::Ops(vec![Op::Transfer { kind: Kind::Copy, src: conn(), items: Vec::new(), dst: conn(), dst_dir: dst_dir.to_string_lossy().to_string(), policy: Policy::Ask }]);
            let working = Working::new(&redo).unwrap();
            assert!(claim(&usb).is_err(), "{dst_dir:?}");
            drop(working);
        }
        // ---- nothing starts on a disk being ejected, and it is ejected once
        let claimed = claim(&usb).unwrap();
        assert!(Working::new(&work).is_err_and(|e| e.contains("being ejected")));
        assert!(claim(&usb).unwrap_err().contains("already"));
        drop(claimed);
        assert!(Working::new(&work).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }
}
