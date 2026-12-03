//! "Sync to…": compares a source folder with a destination folder (on any two places) and
//! works out what to add, update and delete so the destination matches the source.

use crate::jobs::{lock, Conn};
use crate::vfs::{self, join, Entry, Res};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    MkDir,
    Add,
    Update,
    Delete,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub what: What,
    /// Path below the synced folders, e.g. "photos/a.jpg".
    pub rel: String,
    pub src: String,
    pub dst: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub subfolders: bool,
    pub hidden: bool,
    pub add: bool,
    pub update: bool,
    pub delete: bool,
    /// Only files matching these (e.g. "*.html; *.css") are synced. Empty for all.
    pub include: String,
    /// Files and folders matching these are left out (and never deleted).
    pub exclude: String,
    /// How many hours the destination's clock is ahead of the source's (negative: behind).
    pub offset_hours: f32,
    /// Also update files whose size differs, whatever their dates.
    pub compare_size: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            subfolders: true,
            hidden: false,
            add: true,
            update: true,
            delete: false,
            include: String::new(),
            exclude: ".DS_Store".into(),
            offset_hours: 0.0,
            compare_size: true,
        }
    }
}

struct Ctx<'a> {
    src: &'a Conn,
    dst: &'a Conn,
    o: &'a Options,
    include: Vec<String>,
    exclude: Vec<String>,
    cancel: &'a AtomicBool,
    out: Vec<Action>,
}

impl Ctx<'_> {
    fn keep(&self, e: &Entry) -> bool {
        if !self.o.hidden && e.hidden() {
            return false;
        }
        if vfs::matches_any(&self.exclude, &e.name) {
            return false;
        }
        if e.is_dir {
            return self.o.subfolders;
        }
        self.include.is_empty() || vfs::matches_any(&self.include, &e.name)
    }

    fn newer(&self, src: Option<SystemTime>, dst: Option<SystemTime>) -> bool {
        let (Some(s), Some(d)) = (src, dst) else { return src.is_some() && dst.is_none() };
        let off = (self.o.offset_hours * 3600.0) as i64;
        let d = if off >= 0 {
            d.checked_sub(Duration::from_secs(off as u64)).unwrap_or(d)
        } else {
            d + Duration::from_secs((-off) as u64)
        };
        // two seconds of slack: FAT disks and many servers keep coarse dates
        s > d + Duration::from_secs(2)
    }

    fn walk(&mut self, src_dir: &str, dst_dir: Option<&str>, rel: &str) -> Res<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Stopped".into());
        }
        let src_list: Vec<Entry> = lock(self.src).list(src_dir)?.into_iter().filter(|e| self.keep(e)).collect();
        let dst_list: HashMap<String, Entry> = match dst_dir {
            Some(d) => lock(self.dst).list(d)?.into_iter().filter(|e| self.keep(e)).map(|e| (e.name.clone(), e)).collect(),
            None => HashMap::new(),
        };
        let dst_path = |name: &str, base: &str| join(base, name);
        let target_dir = dst_dir.map(|s| s.to_string());
        for e in &src_list {
            let r = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
            let s = join(src_dir, &e.name);
            let base = target_dir.clone().unwrap_or_default();
            let d = dst_path(&e.name, &base);
            match dst_list.get(&e.name) {
                None => {
                    if !self.o.add {
                        continue;
                    }
                    if e.is_dir {
                        self.out.push(Action { what: What::MkDir, rel: r.clone(), src: s.clone(), dst: d.clone(), is_dir: true, size: 0 });
                        self.walk(&s, None, &r)?;
                    } else {
                        self.out.push(Action { what: What::Add, rel: r, src: s, dst: d, is_dir: false, size: e.size.unwrap_or(0) });
                    }
                }
                Some(t) if t.is_dir && e.is_dir => self.walk(&s, Some(&d), &r)?,
                Some(t) if !t.is_dir && !e.is_dir => {
                    let changed = self.newer(e.modified, t.modified) || (self.o.compare_size && e.size != t.size);
                    if self.o.update && changed {
                        self.out.push(Action { what: What::Update, rel: r, src: s, dst: d, is_dir: false, size: e.size.unwrap_or(0) });
                    }
                }
                Some(t) => {
                    // a file on one side, a folder on the other: replace only when deleting is allowed
                    if self.o.delete && self.o.add {
                        self.out.push(Action { what: What::Delete, rel: r.clone(), src: String::new(), dst: d.clone(), is_dir: t.is_dir, size: 0 });
                        if e.is_dir {
                            self.out.push(Action { what: What::MkDir, rel: r.clone(), src: s.clone(), dst: d, is_dir: true, size: 0 });
                            self.walk(&s, None, &r)?;
                        } else {
                            self.out.push(Action { what: What::Add, rel: r, src: s, dst: d, is_dir: false, size: e.size.unwrap_or(0) });
                        }
                    }
                }
            }
        }
        if self.o.delete {
            if let Some(base) = &target_dir {
                let names: std::collections::HashSet<&str> = src_list.iter().map(|e| e.name.as_str()).collect();
                let mut extra: Vec<&Entry> = dst_list.values().filter(|t| !names.contains(t.name.as_str())).collect();
                extra.sort_by(|a, b| a.name.cmp(&b.name));
                for t in extra {
                    let r = if rel.is_empty() { t.name.clone() } else { format!("{rel}/{}", t.name) };
                    self.out.push(Action { what: What::Delete, rel: r, src: String::new(), dst: join(base, &t.name), is_dir: t.is_dir, size: 0 });
                }
            }
        }
        Ok(())
    }
}

/// Works out what "sync `src_dir` to `dst_dir`" would do.
pub fn compare(src: &Conn, src_dir: &str, dst: &Conn, dst_dir: &str, o: &Options, cancel: &AtomicBool) -> Res<Vec<Action>> {
    let mut ctx = Ctx {
        src,
        dst,
        o,
        include: vfs::patterns(&o.include),
        // exclusions are exact names or wildcards, not "contains"
        exclude: o.exclude.split([';', ',']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        cancel,
        out: Vec::new(),
    };
    ctx.walk(src_dir, Some(dst_dir), "")?;
    Ok(ctx.out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{LocalVfs, Vfs};
    use std::sync::{Arc, Mutex};

    #[test]
    fn plans_a_sync() {
        let d = std::env::temp_dir().join(format!("flyexplorer-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (s, t) = (d.join("s"), d.join("t"));
        std::fs::create_dir_all(s.join("new/deep")).unwrap();
        std::fs::create_dir_all(t.join("gone")).unwrap();
        std::fs::write(s.join("same.txt"), b"1").unwrap();
        std::fs::write(s.join("changed.txt"), b"longer").unwrap();
        std::fs::write(s.join("new/deep/x.txt"), b"x").unwrap();
        std::fs::write(s.join(".hidden"), b"h").unwrap();
        std::fs::write(s.join(".DS_Store"), b"h").unwrap();
        std::fs::write(t.join("same.txt"), b"1").unwrap();
        std::fs::write(t.join("changed.txt"), b"short").unwrap();
        std::fs::write(t.join("extra.txt"), b"e").unwrap();
        // make the target copy of same.txt as old as the source
        let m = std::fs::metadata(s.join("same.txt")).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(t.join("same.txt")).unwrap().set_modified(m).unwrap();
        let c: Conn = Arc::new(Mutex::new(Box::new(LocalVfs) as Box<dyn Vfs>));
        let o = Options { delete: true, ..Default::default() };
        let plan = compare(&c, &s.to_string_lossy(), &c, &t.to_string_lossy(), &o, &AtomicBool::new(false)).unwrap();
        let got: Vec<(What, &str)> = plan.iter().map(|a| (a.what, a.rel.as_str())).collect();
        assert!(got.contains(&(What::Update, "changed.txt")), "{got:?}");
        assert!(got.contains(&(What::MkDir, "new")));
        assert!(got.contains(&(What::MkDir, "new/deep")));
        assert!(got.contains(&(What::Add, "new/deep/x.txt")));
        assert!(got.contains(&(What::Delete, "extra.txt")));
        assert!(got.contains(&(What::Delete, "gone")));
        assert!(!got.iter().any(|(_, r)| *r == "same.txt" || r.starts_with('.')), "{got:?}");
        // without deleting, nothing is removed; with only *.txt, folders still walk
        let o = Options { include: "*.txt".into(), ..Default::default() };
        let plan = compare(&c, &s.to_string_lossy(), &c, &t.to_string_lossy(), &o, &AtomicBool::new(false)).unwrap();
        assert!(plan.iter().all(|a| a.what != What::Delete));
        assert!(plan.iter().any(|a| a.rel == "new/deep/x.txt"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
