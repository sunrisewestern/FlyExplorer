//! Work that runs on its own threads and reports back: copy, move, delete, trash, sync,
//! batches of small changes (undo, multi-rename...), folder sizes and Find.

use crate::favorites::Favorite;
use crate::settings::Policy;
use crate::vfs::{self, join, Entry, Info, Res, Vfs};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
        result: Res<(Box<dyn Vfs>, String)>,
        fav: Favorite,
        goto: Option<String>,
    },
    JobTotal { id: u64, total: u64, files: usize },
    JobProgress { id: u64, done: u64, current: String },
    JobDone { id: u64, result: Res<()>, output: Output },
    Opened { result: Res<()> },
    DirSize { uid: u64, dir: String, name: String, size: Res<u64> },
    Found { search: u64, items: Vec<(String, Entry)>, done: bool },
    SyncPlan { token: u64, result: Res<Vec<crate::sync::Action>> },
    InfoLoaded { token: u64, result: Res<Vec<(String, Info)>> },
    QuickLook { result: Res<Vec<PathBuf>> },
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
    /// Deletes a file or a whole folder for good.
    RemoveTree { conn: Conn, path: String, is_dir: bool },
    /// Moves an item to the Trash (places on this Mac only).
    Trash { conn: Conn, path: String },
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
    Trash { conn: Conn, items: Vec<Item> },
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
}

impl Op {
    /// Whether this step works on `conn`.
    pub fn uses(&self, c: &Conn) -> bool {
        match self {
            Op::Transfer { src, dst, .. } => Arc::ptr_eq(src, c) || Arc::ptr_eq(dst, c),
            Op::Rename { conn, .. }
            | Op::Mkdir { conn, .. }
            | Op::RemoveEmptyDir { conn, .. }
            | Op::CreateFile { conn, .. }
            | Op::RemoveTree { conn, .. }
            | Op::Trash { conn, .. }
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

pub fn spawn(id: u64, work: Work, retry: Retry, cancel: Arc<AtomicBool>, tx: Sender<Msg>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let mut run = Run { id, tx: &tx, ctx: &ctx, retry, cancel: &cancel, done_before: 0, last: Instant::now() };
        let mut out = Output::default();
        let result = match work {
            Work::Transfer { kind, src, dst, dst_dir, items, policy } => {
                transfer(&mut run, kind, &src, &dst, &dst_dir, &items, policy, &mut out, true)
            }
            Work::Delete { conn, items } => delete(&mut run, &conn, &items),
            Work::Trash { conn, items } => trash(&mut run, &conn, &items, &mut out),
            Work::Ops(ops) => run_ops(&mut run, &ops, &mut out),
            Work::Sync { src, dst, plan } => sync(&mut run, &src, &dst, &plan),
            Work::Rsync { src, dst, src_dir, dst_dir, opts, remote, local, upload, plan } => {
                rsync_sync(&mut run, &src, &dst, &src_dir, &dst_dir, &opts, &remote, &local, upload, plan)
            }
        };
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

fn listing(conn: &Conn, dir: &str) -> Res<HashMap<String, Entry>> {
    Ok(lock(conn).list(dir)?.into_iter().map(|e| (e.name.clone(), e)).collect())
}

/// Adds the steps that delete `path` (a file, or a folder and everything in it).
fn plan_delete(conn: &Conn, path: &str, is_dir: bool, on_dst: bool, steps: &mut Vec<Step>) -> Res<()> {
    if is_dir {
        let list = lock(conn).list(path)?;
        for e in list {
            plan_delete(conn, &join(path, &e.name), e.is_dir, on_dst, steps)?;
        }
        steps.push(Step::DelDir { dst: on_dst, path: path.to_string(), quiet: false });
    } else {
        steps.push(Step::DelFile { dst: on_dst, path: path.to_string() });
    }
    Ok(())
}

/// Adds the steps that copy (or move) one item to `dst_dir/name`. `existing` is what is in
/// `dst_dir` already when merging into it.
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
    steps: &mut Vec<Step>,
) -> Res<()> {
    let to = join(dst_dir, name);
    if item.is_dir {
        // a folder that can't be read must not look empty: its files would be written over
        let existing = if merge {
            listing(dst, &to).map_err(|e| format!("“{to}” couldn't be read, so nothing in it was replaced.\n\n{e}"))?
        } else {
            HashMap::new()
        };
        if !merge {
            steps.push(Step::MkDir(to.clone()));
        }
        let list = lock(src).list(&item.path)?;
        for e in list {
            let child = Item::from_entry(&item.path, &e);
            let mut child_merge = false;
            if let Some(ex) = existing.get(&e.name) {
                match resolve(policy, &child, ex) {
                    Resolve::Skip => continue,
                    Resolve::Merge => child_merge = true,
                    Resolve::Overwrite => {}
                    Resolve::ReplaceOther => plan_delete(dst, &join(&to, &e.name), ex.is_dir, true, steps)?,
                }
            }
            plan_copy(src, dst, kind, &child, &to, &e.name, child_merge, policy, steps)?;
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
    if item.is_dir && existing.is_dir {
        return Resolve::Merge;
    }
    let replace = if item.is_dir != existing.is_dir { Resolve::ReplaceOther } else { Resolve::Overwrite };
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
    let mut existing = listing(dst, dst_dir).map_err(|e| format!("The destination folder “{dst_dir}” couldn't be read, so nothing was copied or moved.\n\n{e}"))?;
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
            items.iter().filter(|it| !onto_itself(it) && existing.contains_key(it.dst_name())).map(|it| it.name.clone()).collect();
        if !clashes.is_empty() {
            out.ask = clashes;
            return Ok(());
        }
    }
    let mut steps = Vec::new();
    // written only if every item could be planned, so undo never takes away what was there
    let mut planned = Vec::new();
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
            name = vfs::copy_name(&want, it.is_dir, &|n| existing.contains_key(n));
        } else if let Some(ex) = existing.get(&want).cloned() {
            if policy == Policy::Rename {
                name = vfs::unique_name(&want, it.is_dir, &|n| existing.contains_key(n));
            } else {
                match resolve(policy, it, &ex) {
                    Resolve::Skip => continue,
                    Resolve::Merge => merge = true,
                    Resolve::Overwrite => {}
                    Resolve::ReplaceOther => {
                        let mut del = Vec::new();
                        plan_delete(dst, &join(dst_dir, &want), ex.is_dir, true, &mut del)?;
                        run_steps(run, src, dst, del)?;
                    }
                }
            }
        }
        existing.insert(name.clone(), Entry { name: name.clone(), is_dir: it.is_dir, ..Default::default() });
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
        plan_copy(src, dst, kind, it, dst_dir, &name, merge, policy, &mut steps)?;
        planned.push((it.name.clone(), name.clone()));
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
    let tmp = temp_file(&vfs::file_name(from));
    let r = lock(src).download(from, &tmp, &mut |n| progress(n / 2)).and_then(|_| {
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

fn trash(run: &mut Run, conn: &Conn, items: &[Item], out: &mut Output) -> Res<()> {
    let _ = run.tx.send(Msg::JobTotal { id: run.id, total: 0, files: items.len() });
    let mut failed = Vec::new();
    for it in items {
        run.check()?;
        run.say(0, &it.name);
        let local = lock(conn).local_path(&it.path);
        let r = match local {
            Some(p) => crate::mac::trash(&p),
            None => Err("this place has no Trash".into()),
        };
        let orig = lock(conn).local_path(&it.path).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| it.path.clone());
        match r {
            Ok(t) => out.trashed.push((orig, t.to_string_lossy().to_string())),
            Err(e) => failed.push(format!("“{}”: {e}", it.name)),
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} couldn't be moved to the Trash:\n{}\n\nUse Delete Immediately (⌥⌘⌫) to delete them for good.",
            if failed.len() == 1 { "One item" } else { "Some items" },
            failed.join("\n")
        ))
    }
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
            Op::RemoveTree { conn, path, is_dir } => {
                let mut steps = Vec::new();
                plan_delete(conn, path, *is_dir, false, &mut steps)?;
                run_steps(run, conn, conn, steps)?;
            }
            Op::Trash { conn, path } => {
                let local = lock(conn).local_path(path).ok_or("this place has no Trash")?;
                let t = crate::mac::trash(&local)?;
                out.trashed.push((local.to_string_lossy().to_string(), t.to_string_lossy().to_string()));
            }
            Op::Symlink { conn, target, path } => lock(conn).symlink(target, path)?,
            Op::Alias { conn, target, path } => {
                let (t, p) = (lock(conn).local_path(target), lock(conn).local_path(path));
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
    }

    fn server(place: &'static str, broken: Option<String>) -> Conn {
        Arc::new(Mutex::new(Box::new(FakeServer { place, broken, mounted: false }) as Box<dyn Vfs>))
    }

    fn mounted_share() -> Conn {
        Arc::new(Mutex::new(Box::new(FakeServer { place: "guest@nas:445", broken: None, mounted: true }) as Box<dyn Vfs>))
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
}
