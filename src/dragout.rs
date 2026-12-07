//! Getting remote items ready to be dragged out to other apps.
//!
//! Finder takes file promises, but Chrome, Electron apps (Slack, VS Code...) and most others
//! only take real files. So remote items are downloaded to a temporary folder first and the
//! drag carries those copies. Small selections start downloading as soon as the drag starts,
//! so they are usually ready by the time the pointer leaves the window; bigger ones start
//! when it leaves.

use crate::jobs::{lock, Conn, Item};
use crate::vfs::{self, Res};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// Selections up to this size (files only, all sizes known) are fetched as soon as the drag starts.
const EAGER_LIMIT: u64 = 32 * 1024 * 1024;
/// Copies from earlier drags are kept this long: apps such as Chrome read the file only
/// when it is uploaded, well after the drop.
const KEEP: Duration = Duration::from_secs(24 * 3600);

/// What a drag-out preparation has got to.
pub enum State {
    Working { done: u64, total: Option<u64> },
    /// Copies on this Mac, with whether each is a folder.
    Ready(Vec<(PathBuf, bool)>),
    Failed(String),
}

pub struct Prep {
    paths: Vec<String>,
    total: Option<u64>,
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Res<Vec<(PathBuf, bool)>>>>>,
}

/// Whether to fetch these items as soon as the drag starts, before the pointer leaves the window.
pub fn eager(items: &[Item]) -> bool {
    let mut total = 0u64;
    for it in items {
        match (it.is_dir, it.size) {
            (false, Some(s)) => total += s,
            _ => return false,
        }
    }
    total <= EAGER_LIMIT
}

fn root() -> PathBuf {
    std::env::temp_dir().join("FlyExplorer drag")
}

/// Removes copies left by drags more than a day old.
fn clean_old(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let now = SystemTime::now();
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|age| age > KEEP)
            .unwrap_or(false);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn fetch(conn: &Conn, path: &str, is_dir: bool, dest: &Path, done: &AtomicU64, cancel: &AtomicBool) -> Res<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Stopped".into());
    }
    if !is_dir {
        let before = done.load(Ordering::Relaxed);
        return lock(conn).download(path, dest, &mut |n| done.store(before + n, Ordering::Relaxed));
    }
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let children = lock(conn).list(path)?;
    for e in children {
        fetch(conn, &vfs::join(path, &e.name), e.is_dir, &dest.join(&e.name), done, cancel)?;
    }
    Ok(())
}

impl Prep {
    pub fn start(conn: Conn, items: &[Item], ctx: egui::Context) -> Prep {
        let total = items.iter().try_fold(0u64, |acc, it| if it.is_dir { None } else { it.size.map(|s| acc + s) });
        let prep = Prep {
            paths: items.iter().map(|i| i.path.clone()).collect(),
            total,
            done: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            result: Arc::new(Mutex::new(None)),
        };
        let items: Vec<(String, String, bool)> = items.iter().map(|i| (i.path.clone(), i.name.clone(), i.is_dir)).collect();
        let (done, cancel, result) = (prep.done.clone(), prep.cancel.clone(), prep.result.clone());
        std::thread::spawn(move || {
            let root = root();
            clean_old(&root);
            let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let dir = root.join(format!("{}-{stamp}", std::process::id()));
            let res = (|| -> Res<Vec<(PathBuf, bool)>> {
                let mut out = Vec::new();
                let mut used = std::collections::HashSet::new();
                for (k, (path, name, is_dir)) in items.iter().enumerate() {
                    // mounted shares are already on this Mac
                    if let Some(p) = lock(&conn).local_path(path) {
                        out.push((p, *is_dir));
                        continue;
                    }
                    // two items of one name (from unfolded folders) each get a folder of their own
                    let at = if used.insert(name.to_lowercase()) { dir.clone() } else { dir.join(k.to_string()) };
                    std::fs::create_dir_all(&at).map_err(|e| e.to_string())?;
                    let to = at.join(name);
                    fetch(&conn, path, *is_dir, &to, &done, &cancel)?;
                    out.push((to, *is_dir));
                }
                Ok(out)
            })();
            if cancel.load(Ordering::Relaxed) {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            if res.is_err() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            if let Ok(mut r) = result.lock() {
                *r = Some(res);
            }
            ctx.request_repaint();
        });
        prep
    }

    /// Whether this preparation is for these items.
    pub fn is_for(&self, items: &[Item]) -> bool {
        self.paths.len() == items.len() && self.paths.iter().zip(items).all(|(p, i)| *p == i.path)
    }

    pub fn state(&self) -> State {
        match self.result.lock().ok().and_then(|r| r.clone()) {
            Some(Ok(v)) => State::Ready(v),
            Some(Err(e)) => State::Failed(e),
            None => State::Working { done: self.done.load(Ordering::Relaxed), total: self.total },
        }
    }
}

impl Drop for Prep {
    /// Stops at the next file; what was downloaded is removed.
    fn drop(&mut self) {
        let finished = self.result.lock().map(|r| r.is_some()).unwrap_or(true);
        if !finished {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, is_dir: bool, size: Option<u64>) -> Item {
        Item { path: format!("/r/{name}"), name: name.into(), is_dir, size, modified: None, to_name: None }
    }

    #[test]
    fn eager_only_for_small_known_files() {
        assert!(eager(&[item("a", false, Some(10)), item("b", false, Some(20))]));
        assert!(!eager(&[item("a", false, Some(EAGER_LIMIT + 1))]));
        assert!(!eager(&[item("a", false, None)]));
        assert!(!eager(&[item("d", true, None)]));
    }
}
