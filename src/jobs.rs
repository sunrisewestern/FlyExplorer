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
            name: e.name.clone(),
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
        let existing = if merge { listing(dst, &to).unwrap_or_default() } else { HashMap::new() };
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
        Policy::Ask | Policy::Replace | Policy::Rename => replace,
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
    let same_place = same || both_local;
    let mut existing = listing(dst, dst_dir)?;
    let mut steps = Vec::new();
    let mut fast_moved = Vec::new();
    for it in items {
        run.check()?;
        if same_place && it.is_dir && (dst_dir == it.path || dst_dir.starts_with(&format!("{}/", it.path))) {
            return Err(format!("“{}” can't be copied into itself", it.name));
        }
        let want = it.dst_name().to_string();
        let mut name = want.clone();
        let mut merge = false;
        if same_place && join(dst_dir, &want) == it.path {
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
        if kind == Kind::Move && !merge && same_place {
            let to = join(dst_dir, &name);
            let renamed = if both_local {
                std::fs::rename(&it.path, &to).is_ok()
            } else {
                lock(src).rename(&it.path, &to).is_ok()
            };
            if renamed {
                fast_moved.push((it.name.clone(), name.clone()));
                continue;
            }
        }
        plan_copy(src, dst, kind, it, dst_dir, &name, merge, policy, &mut steps)?;
        if top {
            out.created.push((it.name.clone(), name.clone()));
        }
    }
    if top {
        out.created.extend(fast_moved);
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
}
