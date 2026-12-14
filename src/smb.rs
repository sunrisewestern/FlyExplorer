//! SMB: like the original, shares are mounted by macOS itself (NetFS) and then
//! browsed as ordinary folders. The top level lists the server's shares.
//! Paths look like `/<share>/<folder>/...`.

use crate::vfs::{copy_local, list_local, Entry, Res, Vfs};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::TCFType;
use core_foundation::dictionary::CFMutableDictionary;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::{CFURLCreateWithString, CFURLRef, CFURL};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

#[link(name = "NetFS", kind = "framework")]
unsafe extern "C" {
    fn NetFSMountURLSync(
        url: CFURLRef,
        mountpath: CFURLRef,
        user: CFStringRef,
        passwd: CFStringRef,
        open_options: core_foundation::dictionary::CFMutableDictionaryRef,
        mount_options: core_foundation::dictionary::CFMutableDictionaryRef,
        mountpoints: *mut CFArrayRef,
    ) -> i32;
}

pub struct SmbVfs {
    host: String,
    port: u16,
    user: String,
    pass: String,
    start: String,
    /// Where each share (in lower case, as servers ignore it) is mounted, and since when this
    /// connection knows.
    mounts: HashMap<String, (PathBuf, Instant)>,
    /// Shares of this server the app mounted itself, shared by every connection to it: the last
    /// one to disconnect unmounts them.
    mounted_here: Arc<Mutex<Mounts>>,
}

type Mounts = Vec<(PathBuf, Instant)>;

/// `SmbVfs::mounted_here` of each server and account.
static SERVERS: Mutex<Vec<(String, Weak<Mutex<Mounts>>)>> = Mutex::new(Vec::new());

fn mounts_of(host: &str, port: u16, user: &str) -> Arc<Mutex<Mounts>> {
    let port = if matches!(port, 0 | 139) { 445 } else { port };
    let host = host.trim_end_matches('.').to_lowercase();
    let server = crate::vfs::place_id(user, host.trim_end_matches(".local"), port);
    let mut servers = SERVERS.lock().unwrap_or_else(|p| p.into_inner());
    servers.retain(|(_, mounts)| mounts.strong_count() > 0);
    if let Some(known) = servers.iter().find(|(s, _)| *s == server).and_then(|(_, mounts)| mounts.upgrade()) {
        return known;
    }
    let mounts = Arc::new(Mutex::new(Vec::new()));
    servers.push((server, Arc::downgrade(&mounts)));
    mounts
}

/// Gives up a connection's share of `mounts`: what is to be unmounted, when it was the last.
fn give_up(mounts: Arc<Mutex<Mounts>>) -> Mounts {
    // one at a time, so that of two connections one is the last
    let _servers = SERVERS.lock().unwrap_or_else(|p| p.into_inner());
    Arc::try_unwrap(mounts).map(|m| m.into_inner().unwrap_or_else(|p| p.into_inner())).unwrap_or_default()
}

/// When shares were ejected from the sidebar, by where they were mounted. A connection open
/// since before that neither mounts such a share again by itself (a refresh would undo the
/// eject) nor unmounts what is there later.
static EJECTED: Mutex<Vec<(PathBuf, Instant)>> = Mutex::new(Vec::new());

/// Notes when a share is ejected (None: never). Gives what was noted before, to put back when
/// it can't be ejected after all.
pub fn mark_ejected(mount: &Path, at: Option<Instant>) -> Option<Instant> {
    let mut list = EJECTED.lock().unwrap_or_else(|p| p.into_inner());
    let before = list.iter().find(|(path, _)| path == mount).map(|(_, at)| *at);
    list.retain(|(path, _)| path != mount);
    list.extend(at.map(|at| (mount.to_path_buf(), at)));
    before
}

fn ejected_since(mount: &Path, known: Instant) -> bool {
    EJECTED.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|(path, at)| path == mount && *at >= known)
}

fn url_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.~".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

impl SmbVfs {
    pub fn connect(host: &str, port: u16, user: &str, pass: &str, path: &str) -> Res<Self> {
        let host = host.trim().trim_start_matches("smb://").trim_end_matches('/').to_string();
        let mut v = SmbVfs {
            mounted_here: mounts_of(&host, port, user),
            host,
            port,
            user: user.to_string(),
            pass: pass.to_string(),
            start: "/".into(),
            mounts: HashMap::new(),
        };
        match v.open_start(path) {
            Ok(()) => Ok(v),
            Err(e) => {
                // it may be the last one sharing `mounted_here` by now
                v.disconnect();
                Err(e)
            }
        }
    }

    fn open_start(&mut self, path: &str) -> Res<()> {
        let p = path.trim().trim_matches('/');
        if p.is_empty() {
            self.list_shares()?; // proves the server answers
        } else {
            let share = p.split('/').next().unwrap_or("").to_string();
            self.mount(&share)?;
            self.start = format!("/{p}");
        }
        Ok(())
    }

    fn host_with_port(&self) -> String {
        // 139 (the original's default) and 445 are both standard: let macOS pick
        if self.port == 139 || self.port == 445 || self.port == 0 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn list_shares(&self) -> Res<Vec<String>> {
        let who = if self.user.is_empty() {
            "guest".to_string()
        } else if self.pass.is_empty() {
            url_escape(&self.user)
        } else {
            format!("{}:{}", url_escape(&self.user), url_escape(&self.pass))
        };
        let target = format!("//{}@{}", who, self.host_with_port());
        let mut cmd = std::process::Command::new("/usr/bin/smbutil");
        cmd.arg("view");
        if self.pass.is_empty() {
            cmd.arg("-N");
        }
        let out = cmd.arg(&target).output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if msg.is_empty() {
                "Couldn't list the server's shares. Type a share name in Remote Path.".into()
            } else {
                format!("{msg}\nTip: type a share name in Remote Path.")
            });
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(parse_shares(&text))
    }
}

fn parse_shares(text: &str) -> Vec<String> {
        let mut shares = Vec::new();
        let mut in_table = false;
        for line in text.lines() {
            if line.starts_with("---") {
                in_table = true;
                continue;
            }
            if !in_table || line.contains("shares listed") || line.trim().is_empty() {
                continue;
            }
            let toks: Vec<&str> = line.split_whitespace().collect();
            if let Some(i) = toks.iter().position(|t| *t == "Disk") {
                if i > 0 {
                    let name = toks[..i].join(" ");
                    if !name.ends_with('$') {
                        shares.push(name);
                    }
                }
            }
        }
        shares
}

impl SmbVfs {

    fn existing_mount(&self, share: &str) -> Option<PathBuf> {
        let out = std::process::Command::new("/sbin/mount").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let host = self.host.to_lowercase();
        let share_l = share.to_lowercase();
        for line in text.lines() {
            if !line.contains("(smbfs") {
                continue;
            }
            let Some((src, rest)) = line.split_once(" on ") else { continue };
            let src = crate::webdav::decode_path(src).to_lowercase();
            let src_host_share = src.rsplit('@').next().unwrap_or(&src).trim_start_matches('/');
            let mut parts = src_host_share.splitn(2, '/');
            let h = parts.next().unwrap_or("");
            let s = parts.next().unwrap_or("");
            let h = h.split(':').next().unwrap_or(h);
            if (h == host || h.trim_end_matches(".local") == host.trim_end_matches(".local")) && s == share_l {
                let mp = rest.split(" (").next().unwrap_or("");
                return Some(PathBuf::from(mp));
            }
        }
        None
    }

    fn mount(&mut self, share: &str) -> Res<PathBuf> {
        if let Some((p, known)) = self.mounts.get(&share.to_lowercase()) {
            if ejected_since(p, *known) {
                return Err(format!("“{share}” was ejected. Disconnect from the server and connect again to open it."));
            }
            if p.exists() {
                return Ok(p.clone());
            }
        }
        if let Some(p) = self.existing_mount(share) {
            self.mounts.insert(share.to_lowercase(), (p.clone(), Instant::now()));
            return Ok(p);
        }
        let url_s = format!("smb://{}/{}", self.host_with_port(), url_escape(share));
        let path = unsafe {
            let cf_url_s = CFString::new(&url_s);
            let url_ref = CFURLCreateWithString(std::ptr::null(), cf_url_s.as_concrete_TypeRef(), std::ptr::null());
            if url_ref.is_null() {
                return Err(format!("Bad address: {url_s}"));
            }
            let url = CFURL::wrap_under_create_rule(url_ref);
            let user = CFString::new(&self.user);
            let pass = CFString::new(&self.pass);
            let mut open: CFMutableDictionary<CFString, CFString> = CFMutableDictionary::new();
            open.add(&CFString::new("UIOption"), &CFString::new("NoUI"));
            if self.user.is_empty() {
                open.add(&CFString::new("Guest"), &CFString::new("true"));
            }
            let mut points: CFArrayRef = std::ptr::null();
            let rc = NetFSMountURLSync(
                url.as_concrete_TypeRef(),
                std::ptr::null(),
                if self.user.is_empty() { std::ptr::null() } else { user.as_concrete_TypeRef() },
                if self.pass.is_empty() { std::ptr::null() } else { pass.as_concrete_TypeRef() },
                open.as_concrete_TypeRef(),
                std::ptr::null_mut(),
                &mut points,
            );
            if rc == 17 {
                // already mounted somewhere
                if let Some(p) = self.existing_mount(share) {
                    p
                } else {
                    return Err(format!("“{share}” is already connected, but its folder wasn't found."));
                }
            } else if rc != 0 {
                return Err(match rc {
                    2 => format!("The share “{share}” doesn't exist on {}.", self.host),
                    13 | 80 | -6003 => "The server refused the user name or password.".into(),
                    60 | 64 | 65 => format!("{} didn't answer.", self.host),
                    _ => format!("Couldn't connect to “{share}” (error {rc})."),
                });
            } else if points.is_null() {
                return Err("macOS mounted the share but didn't say where.".into());
            } else {
                let arr: CFArray<CFString> = CFArray::wrap_under_create_rule(points);
                let first = arr.get(0).map(|s| s.to_string()).ok_or("No mount point")?;
                let p = PathBuf::from(first);
                self.mounted_here.lock().unwrap_or_else(|p| p.into_inner()).push((p.clone(), Instant::now()));
                p
            }
        };
        self.mounts.insert(share.to_lowercase(), (path.clone(), Instant::now()));
        Ok(path)
    }

    /// `/share/a/b` -> (share, "a/b")
    fn split(path: &str) -> Option<(String, String)> {
        let p = path.trim_matches('/');
        if p.is_empty() {
            return None;
        }
        let mut it = p.splitn(2, '/');
        let share = it.next()?.to_string();
        Some((share, it.next().unwrap_or("").to_string()))
    }

    fn local(&mut self, path: &str) -> Res<PathBuf> {
        let (share, rest) = Self::split(path).ok_or("Pick a share first")?;
        let mp = self.mount(&share)?;
        Ok(if rest.is_empty() { mp } else { mp.join(rest) })
    }
}

impl Vfs for SmbVfs {
    fn label(&self) -> String {
        if self.user.is_empty() {
            self.host.clone()
        } else {
            format!("{}@{}", self.user, self.host)
        }
    }
    fn kind(&self) -> &'static str {
        "SMB"
    }
    fn place(&self) -> Option<String> {
        Some(crate::vfs::place_id(&self.user, &self.host, self.port))
    }
    fn home(&mut self) -> Res<String> {
        Ok(self.start.clone())
    }
    fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
        if Self::split(path).is_none() {
            return Ok(self
                .list_shares()?
                .into_iter()
                .map(|name| Entry { name, is_dir: true, ..Default::default() })
                .collect());
        }
        let p = self.local(path)?;
        list_local(&p)
    }
    fn mkdir(&mut self, path: &str) -> Res<()> {
        let p = self.local(path)?;
        std::fs::create_dir(p).map_err(|e| e.to_string())
    }
    fn remove_file(&mut self, path: &str) -> Res<()> {
        let p = self.local(path)?;
        std::fs::remove_file(p).map_err(|e| e.to_string())
    }
    fn remove_dir(&mut self, path: &str) -> Res<()> {
        if Self::split(path).map(|(_, r)| r.is_empty()).unwrap_or(true) {
            return Err("A whole share can't be deleted".into());
        }
        let p = self.local(path)?;
        std::fs::remove_dir(p).map_err(|e| e.to_string())
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        let a = self.local(from)?;
        let b = self.local(to)?;
        std::fs::rename(a, b).map_err(|e| e.to_string())
    }
    fn download(&mut self, path: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let p = self.local(path)?;
        copy_local(&p, to, progress)
    }
    fn upload(&mut self, from: &Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let p = self.local(path)?;
        copy_local(from, &p, progress)
    }
    fn local_path(&mut self, path: &str) -> Option<PathBuf> {
        Self::split(path)?;
        self.local(path).ok()
    }
    fn known_local_path(&self, path: &str) -> Option<PathBuf> {
        let (share, rest) = Self::split(path)?;
        let mount = self.mounts.get(&share.to_lowercase()).map(|(p, _)| p.clone()).or_else(|| self.existing_mount(&share))?;
        Some(if rest.is_empty() { mount } else { mount.join(rest) })
    }
    fn ignores_case(&mut self, dir: &str) -> bool {
        // the mounted share says; SMB servers usually ignore case
        self.local_path(dir).is_none_or(|p| crate::vfs::local_ignores_case(&p))
    }
    fn resume(&mut self) -> Res<()> {
        // opening the server anew opens ejected shares again, like a new connection
        self.mounts.retain(|_, (p, known)| !ejected_since(p, *known));
        Ok(())
    }
    fn disconnect(&mut self) {
        let mounts = std::mem::replace(&mut self.mounted_here, Arc::new(Mutex::new(Vec::new())));
        for (p, known) in give_up(mounts) {
            if ejected_since(&p, known) {
                continue;
            }
            let _ = std::process::Command::new("/usr/sbin/diskutil").arg("unmount").arg(&p).output();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_connection_to_a_server_unmounts_its_shares() {
        let (first, second) = (mounts_of("last.local", 139, "me"), mounts_of("LAST", 445, "me"));
        first.lock().unwrap().push(("/Volumes/last".into(), Instant::now()));
        assert!(give_up(first).is_empty(), "another connection still shows it");
        assert_eq!(give_up(second).len(), 1);
        assert!(mounts_of("last.local", 139, "me").lock().unwrap().is_empty());
    }

    #[test]
    fn an_ejected_share_is_not_mounted_again() {
        let dir = std::env::temp_dir();
        let mut v = SmbVfs {
            host: "nas.invalid".into(),
            port: 139,
            user: String::new(),
            pass: String::new(),
            start: "/".into(),
            mounts: HashMap::from([("media".to_string(), (dir.clone(), Instant::now()))]),
            mounted_here: mounts_of("nas.invalid", 139, ""),
        };
        assert_eq!(v.mount("media").unwrap(), dir);
        let first = Instant::now();
        assert_eq!(mark_ejected(&dir, Some(first)), None);
        assert!(v.mount("Media").unwrap_err().contains("ejected"));
        assert_eq!(v.known_local_path("/media/a"), Some(dir.join("a")), "a job there must still be seen");
        // a later eject that fails leaves the earlier one noted
        let before = mark_ejected(&dir, Some(Instant::now()));
        assert_eq!(before, Some(first));
        mark_ejected(&dir, before);
        assert!(v.mount("media").is_err());
        mark_ejected(&dir, None);
        assert!(v.mount("media").is_ok());
        // mounted again by a later connection
        mark_ejected(&dir, Some(Instant::now()));
        v.mounts.insert("media".into(), (dir.clone(), Instant::now() + std::time::Duration::from_secs(1)));
        assert!(v.mount("media").is_ok());
        mark_ejected(&dir, None);
    }

    #[test]
    fn reads_share_list() {
        let out = "Share                                           Type    Comments\n-------------------------------\nIPC$                                            Pipe    IPC Service\nPublic Files                                    Disk    \nhome                                            Disk    Home Directories\nADMIN$                                          Disk    \n3 shares listed\n";
        assert_eq!(super::parse_shares(out), vec!["Public Files".to_string(), "home".to_string()]);
    }
}
