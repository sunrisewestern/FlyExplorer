//! The Templates folder (~/Library/Application Support/FlyExplorer/Templates). Every file
//! in it is offered under File ▸ New Document and in a folder's right-click menu; choosing
//! one copies it into the pane's folder under a free "untitled" name. The folder gets blank
//! Word, Excel and PowerPoint files the first time it is made; after that it is the
//! person's: what they delete stays deleted, and any file they put there is offered.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The blank files a new Templates folder starts with (scripts/build-office-templates.py).
const BUILT_IN: [(&str, &[u8]); 3] = [
    ("Word Document.docx", include_bytes!("../assets/templates/Word Document.docx")),
    ("Excel Workbook.xlsx", include_bytes!("../assets/templates/Excel Workbook.xlsx")),
    ("PowerPoint Presentation.pptx", include_bytes!("../assets/templates/PowerPoint Presentation.pptx")),
];

/// How often the folder is looked at for added, removed or renamed templates.
const RECHECK: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub path: PathBuf,
    /// The menu title: the file name without its extension (the whole name when two
    /// templates would otherwise share a title).
    pub label: String,
    /// The extension a file made from it gets ("docx"), if it has one.
    pub ext: Option<String>,
}

pub fn dir() -> PathBuf {
    crate::favorites::store_dir().join("Templates")
}

/// Makes `dir` with the built-in templates if it doesn't exist yet. The files go into a
/// folder beside it that is then renamed, so another window never sees it half made.
pub fn seed(dir: &Path) -> std::io::Result<()> {
    if dir.exists() {
        return Ok(());
    }
    let parent = dir.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".Templates-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir(&staging)?;
    let filled = BUILT_IN.iter().try_for_each(|(name, bytes)| std::fs::write(staging.join(name), bytes));
    let placed = filled.and_then(|_| std::fs::rename(&staging, dir));
    if placed.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    // another window made it first: theirs is as good
    if dir.is_dir() { Ok(()) } else { placed }
}

/// "Report.docx" → ("Report", Some("docx")); names without an extension stay whole.
pub fn split_name(name: &str) -> (String, Option<String>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem.to_string(), Some(ext.to_string())),
        _ => (name.to_string(), None),
    }
}

/// The templates in `dir`, sorted by title: files (or links to files), hidden ones left out.
pub fn list(dir: &Path) -> Vec<Template> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let found: Vec<(String, PathBuf)> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            (!name.starts_with('.') && std::fs::metadata(&path).map(|m| m.is_file()).unwrap_or(false)).then_some((name, path))
        })
        .collect();
    let stems: Vec<String> = found.iter().map(|(name, _)| split_name(name).0.to_lowercase()).collect();
    let mut out: Vec<Template> = found
        .iter()
        .map(|(name, path)| {
            let (stem, ext) = split_name(name);
            let shared = stems.iter().filter(|s| **s == stem.to_lowercase()).count() > 1;
            Template { path: path.clone(), label: if shared { name.clone() } else { stem }, ext }
        })
        .collect();
    // "Report.txt" (shown whole) and "Report.txt.bak" (its stem) would still look alike
    let titles: Vec<String> = out.iter().map(|t| t.label.to_lowercase()).collect();
    for (i, t) in out.iter_mut().enumerate() {
        if titles.iter().filter(|x| **x == titles[i]).count() > 1 {
            t.label = t.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        }
    }
    out.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()).then_with(|| a.label.cmp(&b.label)));
    out
}

/// The templates as last read, looked at again at most once a second and read again
/// only when the folder changed.
pub struct Watch {
    pub dir: PathBuf,
    pub list: Vec<Template>,
    seeded: bool,
    stamp: Option<SystemTime>,
    checked: Option<Instant>,
    focused: bool,
}

impl Watch {
    pub fn new(dir: PathBuf) -> Self {
        Watch { dir, list: Vec::new(), seeded: false, stamp: None, checked: None, focused: false }
    }

    /// Brings the list up to date; true when it changed. `focused`: whether the window has
    /// the keyboard; coming back to it (say from Finder) reads the folder at once.
    pub fn refresh(&mut self, focused: bool) -> bool {
        if focused && !self.focused {
            self.checked = None;
        }
        self.focused = focused;
        if self.checked.is_some_and(|at| at.elapsed() < RECHECK) {
            return false;
        }
        self.checked = Some(Instant::now());
        if !self.seeded {
            self.seeded = true;
            let _ = seed(&self.dir);
        }
        let stamp = std::fs::metadata(&self.dir).and_then(|m| m.modified()).ok();
        if stamp.is_some() && stamp == self.stamp {
            return false;
        }
        self.stamp = stamp;
        let list = list(&self.dir);
        let changed = list != self.list;
        self.list = list;
        changed
    }

    /// Reads the folder on the next `refresh` even if it seems unchanged.
    pub fn invalidate(&mut self) {
        self.checked = None;
        self.stamp = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flyexplorer-templates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn seeds_once_with_office_files_that_are_zip_packages() {
        let dir = temp("seed");
        seed(&dir).unwrap();
        let names: Vec<String> = list(&dir).into_iter().map(|t| t.label).collect();
        assert_eq!(names, ["Excel Workbook", "PowerPoint Presentation", "Word Document"]);
        for (name, _) in BUILT_IN {
            let bytes = std::fs::read(dir.join(name)).unwrap();
            assert!(bytes.starts_with(b"PK\x03\x04"), "{name} is not a zip package");
        }
        // what the person deletes stays deleted
        std::fs::remove_file(dir.join("Word Document.docx")).unwrap();
        seed(&dir).unwrap();
        assert!(!dir.join("Word Document.docx").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_files_with_titles_and_extensions() {
        let dir = temp("list");
        std::fs::create_dir_all(dir.join("A folder")).unwrap();
        for name in ["Letterhead.docx", ".DS_Store", "Report.docx", "Report.xlsx", "Report.xlsx.bak", "Makefile", "notes.md"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let got: Vec<(String, Option<String>)> = list(&dir).into_iter().map(|t| (t.label, t.ext)).collect();
        let want = [
            ("Letterhead", Some("docx")),
            ("Makefile", None),
            ("notes", Some("md")),
            ("Report.docx", Some("docx")),
            ("Report.xlsx", Some("xlsx")),
            ("Report.xlsx.bak", Some("bak")),
        ];
        let want: Vec<(String, Option<String>)> = want.iter().map(|(l, e)| (l.to_string(), e.map(str::to_string))).collect();
        assert_eq!(got, want);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_sees_added_templates() {
        let dir = temp("watch");
        let mut watch = Watch::new(dir.clone());
        assert!(watch.refresh(false));
        assert_eq!(watch.list.len(), 3);
        std::fs::write(dir.join("Budget.xlsx"), b"x").unwrap();
        // throttled, until the window comes back to the front
        assert!(!watch.refresh(false));
        assert!(watch.refresh(true));
        assert!(watch.list.iter().any(|t| t.label == "Budget"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
