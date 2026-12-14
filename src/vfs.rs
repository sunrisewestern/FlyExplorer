//! One small interface every place (this Mac, FTP, SFTP, WebDAV, SMB) speaks.
//! Paths are always absolute and use `/`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub type Res<T> = Result<T, String>;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub mode: Option<u32>,
    /// A symbolic link (or an alias shown through one).
    pub link: bool,
    /// Finder tags (this Mac and mounted shares only).
    pub tags: Vec<String>,
    /// Shown with Finder's cloud: a OneDrive (or other File Provider) item not downloaded to
    /// this Mac, or a folder with such an item anywhere inside (see `mac::holds_cloud_only`,
    /// checked after listing).
    pub not_downloaded: bool,
}

impl Entry {
    pub fn hidden(&self) -> bool {
        self.leaf().starts_with('.')
    }

    /// The entry's own name. In a List view with unfolded folders, `name` is the path
    /// relative to the pane's folder ("sub/file.txt"); for everything else it is just the name.
    pub fn leaf(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or(&self.name)
    }

    /// Relative path of the unfolded folder this entry sits in ("" for the pane's own folder).
    pub fn parent_rel(&self) -> &str {
        self.name.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
    }

    /// A folder that unfolds in List view (app bundles open like files instead).
    pub fn foldable(&self) -> bool {
        self.is_dir && !self.name.ends_with(".app")
    }

    /// How many unfolded folders deep the entry sits (0 for the pane's own folder).
    pub fn depth(&self) -> usize {
        self.name.matches('/').count()
    }
}

/// What Get Info shows.
#[derive(Clone, Debug, Default)]
pub struct Info {
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Permission bits (0o777 and the special bits), when the place knows them.
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub link_target: Option<String>,
    /// Whether permissions can be changed here.
    pub can_chmod: bool,
    /// Whether the owner and group can be changed here.
    pub can_chown: bool,
}

pub trait Vfs: Send {
    /// Short label such as "alice@example.com" shown on the pane's tab.
    fn label(&self) -> String;
    /// Protocol name shown next to the label ("SFTP", "Local"...).
    fn kind(&self) -> &'static str;
    /// Where browsing starts after connecting.
    fn home(&mut self) -> Res<String>;
    fn list(&mut self, path: &str) -> Res<Vec<Entry>>;
    fn mkdir(&mut self, path: &str) -> Res<()>;
    fn remove_file(&mut self, path: &str) -> Res<()>;
    /// Removes an empty folder.
    fn remove_dir(&mut self, path: &str) -> Res<()>;
    fn rename(&mut self, from: &str, to: &str) -> Res<()>;
    fn download(&mut self, path: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()>;
    fn upload(&mut self, from: &Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()>;
    /// For places that are plain folders on this Mac (local disk, mounted SMB shares).
    fn local_path(&mut self, _path: &str) -> Option<PathBuf> {
        None
    }
    /// `local_path` as far as it is known without mounting anything.
    fn known_local_path(&self, _path: &str) -> Option<PathBuf> {
        None
    }
    fn is_remote(&self) -> bool {
        true
    }
    /// Whether names in folder `dir` ignore letter case, so that “Report.txt” and
    /// “report.txt” are one file there (most disks on this Mac, SMB shares). Asks the disk
    /// for places on this Mac and mounted shares; other servers are taken to tell case apart.
    fn ignores_case(&mut self, dir: &str) -> bool {
        self.local_path(dir).is_some_and(|p| local_ignores_case(&p))
    }
    /// Which server and account this connection reaches ("user@host:port"), so that two
    /// connections to the same one (two tabs, the same favorite twice) count as the same
    /// place. None on this Mac.
    fn place(&self) -> Option<String> {
        None
    }
    /// Closes the connection (unmounts, quits...). Best effort.
    fn disconnect(&mut self) {}

    /// Runs a shell command on the server (SFTP only): exit status and output.
    fn exec(&mut self, _command: &str) -> Res<(i32, String)> {
        Err("Commands can only be run on SFTP servers".into())
    }
    /// Opens the connection again after it dropped. Used before retrying a transfer.
    fn reconnect(&mut self) -> Res<()> {
        Ok(())
    }
    /// Makes a connection no tab has shown for a while ready for use: checks it, and opens it
    /// again when the server closed it.
    fn resume(&mut self) -> Res<()> {
        self.reconnect()
    }
    /// Details for Get Info. The default reads them from the parent folder's listing.
    fn info(&mut self, path: &str) -> Res<Info> {
        if let Some(p) = self.local_path(path) {
            return local_info(&p);
        }
        let dir = parent(path).unwrap_or_else(|| "/".into());
        let name = file_name(path);
        let e = self
            .list(&dir)?
            .into_iter()
            .find(|e| e.name == name)
            .ok_or_else(|| format!("“{name}” wasn't found"))?;
        Ok(Info { is_dir: e.is_dir, size: e.size, modified: e.modified, ..Default::default() })
    }
    fn set_mode(&mut self, path: &str, mode: u32) -> Res<()> {
        match self.local_path(path) {
            Some(p) => set_local_mode(&p, mode),
            None => Err("Permissions can't be changed on this kind of server".into()),
        }
    }
    fn set_owner(&mut self, path: &str, owner: &str, group: &str) -> Res<()> {
        match self.local_path(path) {
            Some(p) => set_local_owner(&p, owner, group),
            None => Err("The owner can't be changed on this kind of server".into()),
        }
    }
    /// Makes a symbolic link at `path` pointing to `target`.
    fn symlink(&mut self, target: &str, path: &str) -> Res<()> {
        match self.local_path(path) {
            Some(p) => std::os::unix::fs::symlink(target, p).map_err(|e| e.to_string()),
            None => Err("Symbolic links can't be made on this kind of server".into()),
        }
    }
    /// Makes an empty file.
    fn create_file(&mut self, path: &str) -> Res<()> {
        if let Some(p) = self.local_path(path) {
            return std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)
                .map(|_| ())
                .map_err(|e| e.to_string());
        }
        let tmp = std::env::temp_dir().join(format!("flyexplorer-empty-{}", std::process::id()));
        std::fs::write(&tmp, b"").map_err(|e| e.to_string())?;
        let r = self.upload(&tmp, path, &mut |_| {});
        let _ = std::fs::remove_file(&tmp);
        r
    }
}

/// Whether the disk holding `dir` ignores letter case in names. When it can't be told
/// (the folder is gone, the disk doesn't say), the answer is yes: taking two names for
/// one only means being asked about it, the other way round a file could be written over.
pub fn local_ignores_case(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return true };
    // 1: tells case apart, 0: ignores it, -1: unknown
    let r = unsafe { libc::pathconf(c.as_ptr(), libc::_PC_CASE_SENSITIVE) };
    r != 1
}

/// Names the way a folder compares them: as they are, or ignoring letter case.
pub fn name_key(name: &str, ignore_case: bool) -> String {
    if ignore_case { name.to_lowercase() } else { name.to_string() }
}

/// Whether two folder paths are the same folder (on this Mac, links in the paths count).
pub fn same_dir(a: &str, b: &str, local: bool) -> bool {
    if a.trim_end_matches('/') == b.trim_end_matches('/') {
        return true;
    }
    local && matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// Whether `dir` is the folder `item` or inside it. On this Mac (`local`) links in the
/// paths count too, so /tmp/a/b is found inside /private/tmp/a.
pub fn is_within(dir: &str, item: &str, local: bool) -> bool {
    let plain = |d: &str, i: &str| {
        let (d, i) = (d.trim_end_matches('/'), i.trim_end_matches('/'));
        d == i || i.is_empty() || d.starts_with(&format!("{i}/"))
    };
    if plain(dir, item) {
        return true;
    }
    if !local {
        return false;
    }
    match (std::fs::canonicalize(dir), std::fs::canonicalize(item)) {
        (Ok(d), Ok(i)) => d.starts_with(&i),
        _ => false,
    }
}

/// A server and account as `Vfs::place` gives it: host names don't care about case.
pub fn place_id(user: &str, host: &str, port: u16) -> String {
    format!("{user}@{}:{port}", host.trim().to_ascii_lowercase())
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub fn parent(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".into()),
        Some(i) => Some(trimmed[..i].to_string()),
        None => None,
    }
}

pub fn file_name(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// "name.ext" -> ("name", ".ext"); folders and names without a dot keep everything in the stem.
pub fn split_ext(name: &str, is_dir: bool) -> (String, String) {
    if is_dir {
        return (name.to_string(), String::new());
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// A name not in `taken`, Finder style: "photo.jpg" -> "photo 2.jpg", "photo 3.jpg"...
pub fn unique_name(name: &str, is_dir: bool, taken: &dyn Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = split_ext(name, is_dir);
    for n in 2.. {
        let candidate = format!("{stem} {n}{ext}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Name for a copy in the same folder: "a.txt" -> "a copy.txt", "a copy 2.txt"...
pub fn copy_name(name: &str, is_dir: bool, taken: &dyn Fn(&str) -> bool) -> String {
    let (stem, ext) = split_ext(name, is_dir);
    let first = format!("{stem} copy{ext}");
    if !taken(&first) {
        return first;
    }
    for n in 2.. {
        let candidate = format!("{stem} copy {n}{ext}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Case-insensitive wildcard match: `*` any run, `?` one character.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Splits "*.jpg; *.png, notes*" into patterns. A pattern without wildcards matches as a part of
/// the name.
pub fn patterns(text: &str) -> Vec<String> {
    text.split([';', ','])
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| if s.contains(['*', '?']) { s.to_string() } else { format!("*{s}*") })
        .collect()
}

pub fn matches_any(pats: &[String], name: &str) -> bool {
    pats.iter().any(|p| glob_match(p, name))
}

/// Copies a stream, reporting the running byte count.
pub fn copy_with_progress(
    r: &mut dyn std::io::Read,
    w: &mut dyn std::io::Write,
    progress: &mut dyn FnMut(u64),
) -> std::io::Result<u64> {
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        total += n as u64;
        progress(total);
    }
    w.flush()?;
    Ok(total)
}

// ---------------------------------------------------------------- this Mac

pub struct LocalVfs;

impl Vfs for LocalVfs {
    fn label(&self) -> String {
        "This Mac".into()
    }
    fn kind(&self) -> &'static str {
        "Local"
    }
    fn home(&mut self) -> Res<String> {
        Ok(dirs::home_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "/".into()))
    }
    fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
        list_local(Path::new(path))
    }
    fn mkdir(&mut self, path: &str) -> Res<()> {
        std::fs::create_dir(path).map_err(|e| e.to_string())
    }
    fn remove_file(&mut self, path: &str) -> Res<()> {
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }
    fn remove_dir(&mut self, path: &str) -> Res<()> {
        std::fs::remove_dir(path).map_err(|e| e.to_string())
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        std::fs::rename(from, to).map_err(|e| e.to_string())
    }
    fn download(&mut self, path: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
        copy_local(Path::new(path), to, progress)
    }
    fn upload(&mut self, from: &Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
        copy_local(from, Path::new(path), progress)
    }
    fn local_path(&mut self, path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(path))
    }
    fn known_local_path(&self, path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(path))
    }
    fn is_remote(&self) -> bool {
        false
    }
}

pub fn list_local(dir: &Path) -> Res<Vec<Entry>> {
    list_local_opts(dir, true)
}

/// A listing without Finder tags, for walking many folders quickly.
pub fn list_local_quick(dir: &Path) -> Vec<Entry> {
    list_local_opts(dir, false).unwrap_or_default()
}

fn list_local_opts(dir: &Path, with_tags: bool) -> Res<Vec<Entry>> {
    let rd = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        let lmeta = item.metadata();
        let link = lmeta.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false);
        // the item's own flag (a link's, not its target's); reading it downloads nothing
        let not_downloaded = lmeta.as_ref().is_ok_and(crate::mac::is_dataless);
        // follow symlinks so linked folders open like folders (not a cloud-only one:
        // following it would download it)
        let meta = if link && !not_downloaded { std::fs::metadata(item.path()).or(lmeta) } else { lmeta };
        let (is_dir, size, modified, created, mode) = match meta {
            Ok(m) => {
                use std::os::unix::fs::MetadataExt;
                (m.is_dir(), Some(m.len()), m.modified().ok(), m.created().ok(), Some(m.mode() & 0o7777))
            }
            Err(_) => (false, None, None, None, None),
        };
        let tags = if with_tags { crate::mac::tags(&item.path()) } else { Vec::new() };
        out.push(Entry {
            name,
            is_dir,
            size: if is_dir { None } else { size },
            modified,
            created,
            mode,
            link,
            tags,
            not_downloaded,
        });
    }
    Ok(out)
}

pub fn copy_local(from: &Path, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
    // the same file under another path (a link in the path, a different letter case):
    // opening it for writing would empty it
    if let (Ok(a), Ok(b)) = (std::fs::metadata(from), std::fs::metadata(to)) {
        use std::os::unix::fs::MetadataExt;
        if a.dev() == b.dev() && a.ino() == b.ino() {
            return Err(format!("“{}” would be copied onto itself", from.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
        }
    }
    let mut r = std::fs::File::open(from).map_err(|e| e.to_string())?;
    let mut w = std::fs::File::create(to).map_err(|e| e.to_string())?;
    copy_with_progress(&mut r, &mut w, progress).map_err(|e| e.to_string())?;
    // keep the date, so "newer only" transfers and sync compare sensibly
    if let Ok(t) = std::fs::metadata(from).and_then(|m| m.modified()) {
        let _ = w.set_modified(t);
    }
    Ok(())
}

pub fn local_info(p: &Path) -> Res<Info> {
    use std::os::unix::fs::MetadataExt;
    let l = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    let link_target = if l.file_type().is_symlink() {
        std::fs::read_link(p).ok().map(|t| t.to_string_lossy().to_string())
    } else {
        None
    };
    let m = std::fs::metadata(p).unwrap_or(l);
    Ok(Info {
        is_dir: m.is_dir(),
        size: if m.is_dir() { None } else { Some(m.len()) },
        modified: m.modified().ok(),
        created: m.created().ok(),
        mode: Some(m.mode() & 0o7777),
        uid: Some(m.uid()),
        gid: Some(m.gid()),
        owner: user_name(m.uid()),
        group: group_name(m.gid()),
        link_target,
        can_chmod: true,
        can_chown: true,
    })
}

pub fn set_local_mode(p: &Path, mode: u32) -> Res<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())
}

pub fn set_local_owner(p: &Path, owner: &str, group: &str) -> Res<()> {
    let uid = if owner.trim().is_empty() { None } else { Some(user_id(owner.trim()).ok_or(format!("No user called “{owner}”"))?) };
    let gid = if group.trim().is_empty() { None } else { Some(group_id(group.trim()).ok_or(format!("No group called “{group}”"))?) };
    std::os::unix::fs::chown(p, uid, gid).map_err(|e| e.to_string())
}

pub fn user_name(uid: u32) -> Option<String> {
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().to_string())
    }
}

pub fn group_name(gid: u32) -> Option<String> {
    unsafe {
        let gr = libc::getgrgid(gid);
        if gr.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*gr).gr_name).to_string_lossy().to_string())
    }
}

fn user_id(name: &str) -> Option<u32> {
    if let Ok(n) = name.parse() {
        return Some(n);
    }
    let c = std::ffi::CString::new(name).ok()?;
    unsafe {
        let pw = libc::getpwnam(c.as_ptr());
        if pw.is_null() { None } else { Some((*pw).pw_uid) }
    }
}

fn group_id(name: &str) -> Option<u32> {
    if let Ok(n) = name.parse() {
        return Some(n);
    }
    let c = std::ffi::CString::new(name).ok()?;
    unsafe {
        let gr = libc::getgrnam(c.as_ptr());
        if gr.is_null() { None } else { Some((*gr).gr_gid) }
    }
}

/// "rwxr-xr-x" for 0o755.
pub fn mode_string(mode: u32) -> String {
    let mut s = String::new();
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        s.push(if bits & 4 != 0 { 'r' } else { '-' });
        s.push(if bits & 2 != 0 { 'w' } else { '-' });
        s.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_ids_ignore_host_case() {
        assert_eq!(place_id("bob", " Example.COM ", 22), "bob@example.com:22");
        assert_ne!(place_id("bob", "example.com", 22), place_id("Bob", "example.com", 22));
        assert_ne!(place_id("bob", "example.com", 22), place_id("bob", "example.com", 2222));
    }

    #[test]
    fn same_file_under_a_link_is_not_emptied() {
        let base = std::env::temp_dir().join(format!("flyexplorer-vfs-test-{}", std::process::id()));
        let real = base.join("real");
        std::fs::create_dir_all(real.join("sub")).unwrap();
        let link = base.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        std::fs::write(real.join("a.txt"), "hello").unwrap();
        // the same file reached through the link: refused, and left as it was
        assert!(copy_local(&link.join("a.txt"), &real.join("a.txt"), &mut |_| {}).is_err());
        assert_eq!(std::fs::read_to_string(real.join("a.txt")).unwrap(), "hello");
        // folders through the link count as the same, and as inside
        let (l, r) = (link.to_string_lossy().to_string(), real.to_string_lossy().to_string());
        assert!(same_dir(&l, &r, true));
        assert!(is_within(&format!("{l}/sub"), &r, true));
        assert!(!is_within(&format!("{l}/sub"), &r, false));
        assert!(is_within("/a/b", "/a/b/", false));
        assert!(!is_within("/a/bc", "/a/b", false));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn files_on_this_disk_are_not_cloud_only() {
        let base = std::env::temp_dir().join(format!("flyexplorer-vfs-cloud-{}", std::process::id()));
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("a.txt"), "x").unwrap();
        let listed = list_local(&base).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|e| !e.not_downloaded), "{listed:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn case_of_names_on_this_mac() {
        let base = std::env::temp_dir().join(format!("flyexplorer-vfs-case-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("probe.txt"), "x").unwrap();
        // what the disk says matches what it does
        let folds = base.join("PROBE.TXT").exists();
        assert_eq!(local_ignores_case(&base), folds);
        assert_eq!(LocalVfs.ignores_case(&base.to_string_lossy()), folds);
        // a folder that isn't there counts as ignoring case (the safe guess)
        assert!(local_ignores_case(&base.join("missing")));
        assert_eq!(name_key("Report.TXT", true), "report.txt");
        assert_eq!(name_key("Report.TXT", false), "Report.TXT");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.JPG", "photo.jpg"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "abbc"));
        assert!(glob_match("*", ""));
        assert!(glob_match("*a*b*", "xxaxxbxx"));
        assert!(!glob_match("*.png", "photo.jpg"));
        let p = patterns("*.jpg; notes");
        assert!(matches_any(&p, "My Notes.txt"));
        assert!(matches_any(&p, "x.jpg"));
        assert!(!matches_any(&p, "x.png"));
    }

    #[test]
    fn names() {
        let taken = |n: &str| ["a.txt", "a 2.txt", "a copy.txt"].contains(&n);
        assert_eq!(unique_name("a.txt", false, &taken), "a 3.txt");
        assert_eq!(unique_name("b.txt", false, &taken), "b.txt");
        assert_eq!(copy_name("a.txt", false, &taken), "a copy 2.txt");
        assert_eq!(copy_name("folder.v2", true, &taken), "folder.v2 copy");
        assert_eq!(split_ext(".bashrc", false), (".bashrc".into(), "".into()));
        assert_eq!(mode_string(0o754), "rwxr-xr--");
    }
}
