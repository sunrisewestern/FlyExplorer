//! SFTP over SSH (password, key file or the SSH agent).

use crate::favorites::NameCodec;
use crate::vfs::{copy_with_progress, Entry, Info, Res, Vfs};
use ssh2::{CheckResult, FileStat, KnownHostFileKind, Session, Sftp};
use std::ffi::OsStr;
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Clone)]
struct Params {
    host: String,
    port: u16,
    user: String,
    pass: String,
    key_path: String,
    /// Key files to try after the SSH agent (from ~/.ssh/config, then ssh's defaults).
    identities: Vec<String>,
    /// A command whose stdin/stdout reach the server (ProxyJump / ProxyCommand).
    proxy: Option<String>,
}

/// Where and how to reach an SFTP server.
#[derive(Clone, Default)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
    pub key_path: String,
    pub identities: Vec<String>,
    pub proxy: Option<String>,
}

pub struct SftpVfs {
    session: Session,
    sftp: Sftp,
    proxy_child: Option<std::process::Child>,
    params: Params,
    codec: NameCodec,
    label: String,
    last_io: Instant,
}

fn e2s(e: ssh2::Error) -> String {
    e.message().to_string()
}

fn is_transport_error(e: &ssh2::Error) -> bool {
    matches!(e.code(), ssh2::ErrorCode::Session(_))
}

/// Checks the server's key against ~/.ssh/known_hosts and the app's own list.
/// A key seen for the first time is trusted and remembered in the app's list;
/// a key that changed is refused.
fn check_host_key(session: &Session, host: &str, port: u16) -> Res<()> {
    let Some((key, kind)) = session.host_key() else {
        return Err("The server sent no host key".into());
    };
    let mut kh = session.known_hosts().map_err(e2s)?;
    let home = dirs::home_dir().unwrap_or_default();
    for f in [home.join(".ssh/known_hosts"), home.join(".ssh/known_hosts2")] {
        if f.exists() {
            let _ = kh.read_file(&f, KnownHostFileKind::OpenSSH);
        }
    }
    let own = crate::favorites::app_dir().join("known_hosts");
    if own.exists() {
        let _ = kh.read_file(&own, KnownHostFileKind::OpenSSH);
    }
    match kh.check_port(host, port, key) {
        CheckResult::Match => Ok(()),
        CheckResult::Mismatch => Err(format!(
            "The host key of {host} has changed since the last visit. Connection refused for safety."
        )),
        CheckResult::NotFound | CheckResult::Failure => {
            let name = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
            let mut own_kh = session.known_hosts().map_err(e2s)?;
            if own.exists() {
                let _ = own_kh.read_file(&own, KnownHostFileKind::OpenSSH);
            }
            let _ = own_kh.add(&name, key, "added by FlyExplorer", kind.into());
            let _ = own_kh.write_file(&own, KnownHostFileKind::OpenSSH);
            Ok(())
        }
    }
}

fn open(p: &Params) -> Res<(Session, Sftp, String, Option<std::process::Child>)> {
    let host = p.host.as_str();
    let mut session = Session::new().map_err(e2s)?;
    let mut child = None;
    if let Some(cmd) = &p.proxy {
        // the proxy command talks to the server; libssh2 talks to the proxy through a socket pair
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;
        use std::process::{Command, Stdio};
        let (ours, theirs) = UnixStream::pair().map_err(|e| e.to_string())?;
        let theirs2 = theirs.try_clone().map_err(|e| e.to_string())?;
        let c = Command::new("/bin/sh")
            .arg("-c")
            .arg(cmd)
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::from(OwnedFd::from(theirs2)))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("The proxy for {host} couldn't start: {e}"))?;
        child = Some(c);
        session.set_tcp_stream(ours);
    } else {
        let addr = (host, p.port)
            .to_socket_addrs()
            .map_err(|e| format!("Can't find {host}: {e}"))?
            .next()
            .ok_or_else(|| format!("Can't find {host}"))?;
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(15)).map_err(|e| e.to_string())?;
        let _ = tcp.set_nodelay(true);
        session.set_tcp_stream(tcp);
    }
    session.set_timeout(30_000);
    if let Err(e) = session.handshake() {
        if let Some(mut c) = child {
            let _ = c.kill();
        }
        let hint = if p.proxy.is_some() { " (through the ProxyJump/ProxyCommand from ~/.ssh/config)" } else { "" };
        return Err(format!("{}{hint}", e2s(e)));
    }
    session.set_keepalive(true, 25);
    check_host_key(&session, host, p.port)?;

    let user = if p.user.trim().is_empty() { std::env::var("USER").unwrap_or_default() } else { p.user.clone() };
    let key_path = p.key_path.trim();
    if !key_path.is_empty() {
        let key = shellexpand_home(key_path);
        let pass_opt = if p.pass.is_empty() { None } else { Some(p.pass.as_str()) };
        session.userauth_pubkey_file(&user, None, Path::new(&key), pass_opt).map_err(e2s)?;
    } else if p.pass.is_empty() {
        // the SSH agent first, then the key files ssh would use
        let mut last = session.userauth_agent(&user).err().map(e2s);
        if !session.authenticated() {
            for k in &p.identities {
                if !Path::new(k).exists() {
                    continue;
                }
                match session.userauth_pubkey_file(&user, None, Path::new(k), None) {
                    Ok(()) => break,
                    Err(e) => last = Some(e2s(e)),
                }
            }
        }
        if !session.authenticated() {
            return Err(last.unwrap_or_else(|| "The server refused the login".into()));
        }
    } else {
        session.userauth_password(&user, &p.pass).map_err(e2s)?;
    }
    if !session.authenticated() {
        return Err("The server refused the login".into());
    }
    let sftp = session.sftp().map_err(e2s)?;
    Ok((session, sftp, user, child))
}

impl SftpVfs {
    pub fn connect(t: &Target, encoding: &str) -> Res<Self> {
        let params = Params {
            host: t.host.clone(),
            port: t.port,
            user: t.user.clone(),
            pass: t.pass.clone(),
            key_path: t.key_path.clone(),
            identities: t.identities.clone(),
            proxy: t.proxy.clone(),
        };
        let host = t.host.as_str();
        let (session, sftp, user, proxy_child) = open(&params)?;
        Ok(SftpVfs {
            session,
            sftp,
            proxy_child,
            label: format!("{user}@{host}"),
            params,
            codec: NameCodec::new(encoding),
            last_io: Instant::now(),
        })
    }

    fn force_reconnect(&mut self) -> Res<()> {
        let (session, sftp, _, child) = open(&self.params)?;
        if let Some(mut old) = std::mem::replace(&mut self.proxy_child, child) {
            let _ = old.kill();
            let _ = old.wait();
        }
        self.session = session;
        self.sftp = sftp;
        self.last_io = Instant::now();
        Ok(())
    }

    /// Runs an SFTP/SSH closure, sending a keepalive check after idle gaps and transparently
    /// reconnecting once when the underlying SSH session or channel dropped.
    fn run_sftp<T>(&mut self, mut f: impl FnMut(&Session, &Sftp) -> Result<T, ssh2::Error>) -> Res<T> {
        if self.last_io.elapsed() >= Duration::from_secs(25) && self.session.keepalive_send().is_err() {
            let _ = self.force_reconnect();
        }
        match f(&self.session, &self.sftp) {
            Ok(v) => {
                self.last_io = Instant::now();
                Ok(v)
            }
            Err(e) if is_transport_error(&e) => {
                self.force_reconnect()?;
                let v = f(&self.session, &self.sftp).map_err(e2s)?;
                self.last_io = Instant::now();
                Ok(v)
            }
            Err(e) => Err(e2s(e)),
        }
    }

    /// A path as the server spells it (in its text encoding).
    fn p(&self, path: &str) -> Res<PathBuf> {
        let bytes = self.codec.encode(path).map_err(|e| e.to_string())?;
        Ok(PathBuf::from(OsStr::from_bytes(&bytes)))
    }

    fn text(&self, p: &Path) -> String {
        self.codec.decode(p.as_os_str().as_bytes())
    }
}

pub fn shellexpand_home(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(h) = dirs::home_dir() {
            return h.join(rest).to_string_lossy().to_string();
        }
    }
    p.to_string()
}

impl Vfs for SftpVfs {
    fn label(&self) -> String {
        self.label.clone()
    }
    fn kind(&self) -> &'static str {
        "SFTP"
    }
    fn place(&self) -> Option<String> {
        // the label carries the user the server accepted (ssh's default when none was given)
        let user = self.label.rsplit_once('@').map(|(u, _)| u).unwrap_or(&self.params.user);
        let id = crate::vfs::place_id(user, &self.params.host, self.params.port);
        // the same address behind another jump host may be another machine
        Some(match &self.params.proxy {
            Some(p) => format!("{id} via {p}"),
            None => id,
        })
    }
    fn home(&mut self) -> Res<String> {
        let p = self.run_sftp(|_, sftp| sftp.realpath(Path::new(".")))?;
        Ok(self.text(&p))
    }
    fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
        let req = self.p(path)?;
        let items = self.run_sftp(|_, sftp| sftp.readdir(&req))?;
        let mut out = Vec::with_capacity(items.len());
        for (p, mut st) in items {
            let name = p.file_name().map(|s| self.codec.decode(s.as_bytes())).unwrap_or_default();
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            // follow links so linked folders open like folders
            let link = st.file_type().is_symlink();
            if link {
                if let Ok(t) = self.sftp.stat(&p) {
                    st = t;
                }
            }
            let is_dir = st.is_dir();
            out.push(Entry {
                name,
                is_dir,
                size: if is_dir { None } else { st.size },
                modified: st.mtime.map(|t| UNIX_EPOCH + Duration::from_secs(t)),
                created: None,
                mode: st.perm,
                link,
                tags: Vec::new(),
                not_downloaded: false,
            });
        }
        Ok(out)
    }
    fn mkdir(&mut self, path: &str) -> Res<()> {
        let req = self.p(path)?;
        self.run_sftp(|_, sftp| sftp.mkdir(&req, 0o755))
    }
    fn remove_file(&mut self, path: &str) -> Res<()> {
        let req = self.p(path)?;
        self.run_sftp(|_, sftp| sftp.unlink(&req))
    }
    fn remove_dir(&mut self, path: &str) -> Res<()> {
        let req = self.p(path)?;
        self.run_sftp(|_, sftp| sftp.rmdir(&req))
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        let f = self.p(from)?;
        let t = self.p(to)?;
        self.run_sftp(|_, sftp| sftp.rename(&f, &t, None))
    }
    fn download(&mut self, path: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let req = self.p(path)?;
        let mut r = self.run_sftp(|_, sftp| sftp.open(&req))?;
        let mut w = std::fs::File::create(to).map_err(|e| e.to_string())?;
        copy_with_progress(&mut r, &mut w, progress).map_err(|e| e.to_string())?;
        self.last_io = Instant::now();
        if let Some(t) = r.stat().ok().and_then(|s| s.mtime) {
            let _ = w.set_modified(UNIX_EPOCH + Duration::from_secs(t));
        }
        Ok(())
    }
    fn upload(&mut self, from: &Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let remote = self.p(path)?;
        let mut r = std::fs::File::open(from).map_err(|e| e.to_string())?;
        let mut w = self.run_sftp(|_, sftp| sftp.create(&remote))?;
        copy_with_progress(&mut r, &mut w, progress).map_err(|e| e.to_string())?;
        drop(w);
        self.last_io = Instant::now();
        // keep the file's date, so "newer only" and sync work across uploads
        if let Some(secs) = std::fs::metadata(from)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
        {
            let st = FileStat { size: None, uid: None, gid: None, perm: None, atime: Some(secs), mtime: Some(secs) };
            let _ = self.sftp.setstat(&remote, st);
        }
        Ok(())
    }
    fn disconnect(&mut self) {
        let _ = self.session.disconnect(None, "bye", None);
        if let Some(mut c) = self.proxy_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    fn resume(&mut self) -> Res<()> {
        // a connection lost while the Mac slept may never answer: don't wait for it
        let usual = self.session.timeout();
        self.session.set_timeout(5_000);
        self.reconnect()?;
        self.session.set_timeout(usual);
        Ok(())
    }
    fn reconnect(&mut self) -> Res<()> {
        if self.sftp.realpath(Path::new(".")).is_ok() {
            self.last_io = Instant::now();
            return Ok(());
        }
        self.force_reconnect()
    }
    fn exec(&mut self, command: &str) -> Res<(i32, String)> {
        use std::io::Read;
        let mut ch = self.run_sftp(|session, _| session.channel_session())?;
        ch.exec(command).map_err(e2s)?;
        let mut out = String::new();
        let _ = ch.read_to_string(&mut out);
        let _ = ch.wait_close();
        self.last_io = Instant::now();
        Ok((ch.exit_status().unwrap_or(-1), out))
    }
    fn info(&mut self, path: &str) -> Res<Info> {
        let p = self.p(path)?;
        let l = self.run_sftp(|_, sftp| sftp.lstat(&p))?;
        let link_target = if l.file_type().is_symlink() {
            self.sftp.readlink(&p).ok().map(|t| self.text(&t))
        } else {
            None
        };
        let st = if link_target.is_some() { self.sftp.stat(&p).unwrap_or(l) } else { l };
        let is_dir = st.is_dir();
        Ok(Info {
            is_dir,
            size: if is_dir { None } else { st.size },
            modified: st.mtime.map(|t| UNIX_EPOCH + Duration::from_secs(t)),
            mode: st.perm.map(|m| m & 0o7777),
            uid: st.uid,
            gid: st.gid,
            link_target,
            can_chmod: true,
            can_chown: true,
            ..Default::default()
        })
    }
    fn set_mode(&mut self, path: &str, mode: u32) -> Res<()> {
        let req = self.p(path)?;
        self.run_sftp(|_, sftp| {
            let st = FileStat { size: None, uid: None, gid: None, perm: Some(mode & 0o7777), atime: None, mtime: None };
            sftp.setstat(&req, st)
        })
    }
    fn set_owner(&mut self, path: &str, owner: &str, group: &str) -> Res<()> {
        let parse = |s: &str, what: &str| -> Res<Option<u32>> {
            let s = s.trim();
            if s.is_empty() {
                return Ok(None);
            }
            s.parse().map(Some).map_err(|_| format!("Over SFTP the {what} is given as a number (e.g. 1000)"))
        };
        let (uid, gid) = (parse(owner, "owner")?, parse(group, "group")?);
        if uid.is_none() && gid.is_none() {
            return Ok(());
        }
        // SFTP sets both at once: keep the one that wasn't given
        let req = self.p(path)?;
        let cur = self.run_sftp(|_, sftp| sftp.stat(&req))?;
        self.run_sftp(|_, sftp| {
            let st = FileStat {
                size: None,
                uid: uid.or(cur.uid),
                gid: gid.or(cur.gid),
                perm: None,
                atime: None,
                mtime: None,
            };
            sftp.setstat(&req, st)
        })
    }
    fn symlink(&mut self, target: &str, path: &str) -> Res<()> {
        let t = self.p(target)?;
        let p = self.p(path)?;
        self.run_sftp(|_, sftp| sftp.symlink(&p, &t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_transport_vs_sftp_errors() {
        let transport = ssh2::Error::new(ssh2::ErrorCode::Session(-7), "Unable to send FXP_OPEN*");
        let missing = ssh2::Error::new(ssh2::ErrorCode::SFTP(2), "No such file");
        let perm = ssh2::Error::new(ssh2::ErrorCode::SFTP(3), "Permission denied");
        assert!(is_transport_error(&transport));
        assert!(!is_transport_error(&missing));
        assert!(!is_transport_error(&perm));
    }
}
