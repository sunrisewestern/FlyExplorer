//! The server connections that are open, in every window. Closing a tab or a window never
//! disconnects a server: a connection no tab shows any more is set aside here, and opening
//! the server again takes it back. Only Disconnect closes it (and quitting, which leaves
//! shares mounted).

use crate::favorites::{Favorite, Protocol};
use crate::jobs::{lock, Conn};
use crate::vfs::{Res, Vfs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::Duration;

pub type WeakConn = Weak<Mutex<Box<dyn Vfs>>>;

struct Open {
    /// How it was reached, with the password it signed in with (in memory only).
    server: Favorite,
    conn: Conn,
    /// No tab shows it.
    idle: bool,
    /// Copies, deletions and other jobs working on it.
    jobs: usize,
}

static OPEN: Mutex<Vec<Open>> = Mutex::new(Vec::new());

/// Disconnected ones something still holds (an undo step, a question on screen).
static CLOSED: Mutex<Vec<WeakConn>> = Mutex::new(Vec::new());
static CLOSINGS: AtomicU64 = AtomicU64::new(0);

fn list() -> MutexGuard<'static, Vec<Open>> {
    OPEN.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether both are the same account on the same server, whatever they are called.
pub fn same_server(a: &Favorite, b: &Favorite) -> bool {
    let port = |f: &Favorite| match (f.protocol, f.port) {
        // the same to macOS (see `SmbVfs::host_with_port`)
        (Protocol::Smb, 0 | 139 | 445) => 445,
        (p, 0) => p.default_port(),
        (_, port) => port,
    };
    a.protocol == b.protocol && port(a) == port(b) && a.username == b.username && crate::volumes::same_host(&a.host, &b.host)
}

/// Whether the folder connections to these start in is part of what they are.
fn keeps_start(fav: &Favorite) -> bool {
    matches!(fav.protocol, Protocol::Smb | Protocol::Webdav | Protocol::Webdavs)
}

/// Whether a connection made for `open` reaches the files of `wanted` under the same paths
/// (another key can lead to another account or folder).
pub fn same_files(open: &Favorite, wanted: &Favorite) -> bool {
    same_server(open, wanted) && open.encoding == wanted.encoding && open.key_path == wanted.key_path
}

/// Whether it also gives the folder `wanted` starts in (see `start_folder`).
pub fn same_start(open: &Favorite, wanted: &Favorite) -> bool {
    same_files(open, wanted) && (!keeps_start(wanted) || open.path == wanted.path)
}

/// Whether a connection made for `open` serves `wanted` as a new one would.
fn serves(open: &Favorite, wanted: &Favorite) -> bool {
    same_start(open, wanted)
        && open.ftp_passive == wanted.ftp_passive
        // another password must be tried; one that was typed for a server never saved is known
        // only here
        && (open.password == wanted.password || (wanted.password.is_empty() && wanted.id == 0 && open.id == 0))
}

/// A connection for `fav`: one that was set aside, else a new one, and the folder to start
/// in. Fills in the password it signed in with. Waits for the server: call it off the UI
/// thread.
pub fn open(fav: &mut Favorite) -> Res<(Conn, String)> {
    if let Some((conn, password)) = take_soon(fav) {
        let start = {
            let mut vfs = lock(&conn);
            vfs.resume().and_then(|_| crate::app::start_folder(&mut **vfs, fav))
        };
        fav.password = password;
        match start {
            Ok(start) => return Ok((conn, start)),
            // it dropped and can't be picked up again
            Err(_) => close(&conn),
        }
    }
    let (vfs, start) = crate::app::open_connection(fav)?;
    let conn: Conn = Arc::new(Mutex::new(vfs));
    add(fav.clone(), conn.clone());
    Ok((conn, start))
}

fn add(server: Favorite, conn: Conn) {
    list().push(Open { server, conn, idle: false, jobs: 0 });
}

/// `take`, waiting a moment for a folder the closed tab was still listing.
fn take_soon(fav: &Favorite) -> Option<(Conn, String)> {
    for _ in 0..20 {
        let taken = take(fav);
        if taken.is_some() || !list().iter().any(|o| o.idle && o.jobs == 0 && serves(&o.server, fav)) {
            return taken;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Takes back a connection that was set aside, unless it is busy: a copy started from a
/// closed tab goes on, and is neither waited for nor disturbed.
fn take(fav: &Favorite) -> Option<(Conn, String)> {
    let mut open = list();
    let free = |o: &Open| o.jobs == 0 && !matches!(o.conn.try_lock(), Err(TryLockError::WouldBlock));
    let found = open.iter_mut().find(|o| o.idle && serves(&o.server, fav) && free(o))?;
    found.idle = false;
    Some((found.conn.clone(), found.server.password.clone()))
}

/// No tab shows this connection any more: it stays open until it is wanted again.
pub fn set_aside(conn: &Conn) {
    if let Some(o) = list().iter_mut().find(|o| Arc::ptr_eq(&o.conn, conn)) {
        o.idle = true;
    }
}

/// `set_aside` for a connection made for no tab, unless it was cancelled meanwhile: then it
/// is closed. In one step, so that disconnecting the server at this moment finds it.
pub fn set_aside_unless_cancelled(conn: &Conn, uid: u64) {
    let mut open = list();
    if cancelled(uid) {
        drop(open);
        close(conn);
    } else if let Some(o) = open.iter_mut().find(|o| Arc::ptr_eq(&o.conn, conn)) {
        o.idle = true;
    }
}

/// Disconnects, in the background (work on the connection finishes its current step first).
pub fn close(conn: &Conn) {
    {
        let mut closed = CLOSED.lock().unwrap_or_else(|p| p.into_inner());
        closed.retain(|c| c.strong_count() > 0);
        closed.push(Arc::downgrade(conn));
        CLOSINGS.fetch_add(1, Ordering::Relaxed);
    }
    list().retain(|o| !Arc::ptr_eq(&o.conn, conn));
    let conn = conn.clone();
    std::thread::spawn(move || lock(&conn).disconnect());
}

/// Marks the connections a job works on (`uses`) as busy until the result is dropped.
pub fn busy(uses: impl Fn(&Conn) -> bool) -> Busy {
    let mut open = list();
    let used = open.iter_mut().filter(|o| uses(&o.conn));
    Busy(used.map(|o| { o.jobs += 1; o.conn.clone() }).collect())
}

pub struct Busy(Vec<Conn>);

impl Drop for Busy {
    fn drop(&mut self) {
        for o in list().iter_mut().filter(|o| self.0.iter().any(|c| Arc::ptr_eq(c, &o.conn))) {
            o.jobs -= 1;
        }
    }
}

/// Tabs (by their number) that were disconnected while still connecting.
static CANCELLED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// The connection being made for this tab isn't wanted any more.
pub fn cancel(uid: u64) {
    CANCELLED.lock().unwrap_or_else(|p| p.into_inner()).push(uid);
}

/// Whether it was cancelled. Asked once, when the server has answered.
pub fn cancelled(uid: u64) -> bool {
    let mut list = CANCELLED.lock().unwrap_or_else(|p| p.into_inner());
    let before = list.len();
    list.retain(|u| *u != uid);
    list.len() < before
}

/// Disconnects what no tab shows of a server. Gives what was closed.
pub fn close_idle(server: &Favorite) -> Vec<Conn> {
    close_where(|o| o.idle && same_server(&o.server, server))
}

/// Disconnects a server, or (None) all of them. The tabs on it must have left it.
pub fn close_all(server: Option<&Favorite>) {
    close_where(|o| server.is_none_or(|s| same_server(&o.server, s)));
}

/// The open connections to a server, or (None) to all of them.
pub fn all(server: Option<&Favorite>) -> Vec<Conn> {
    list().iter().filter(|o| server.is_none_or(|s| same_server(&o.server, s))).map(|o| o.conn.clone()).collect()
}

fn close_where(which: impl Fn(&Open) -> bool) -> Vec<Conn> {
    let gone: Vec<Conn> = list().iter().filter(|o| which(o)).map(|o| o.conn.clone()).collect();
    for conn in &gone {
        close(conn);
    }
    gone
}

/// Whether the server is connected, in any window or without a tab.
pub fn is_open(server: &Favorite) -> bool {
    list().iter().any(|o| same_server(&o.server, server))
}

/// Whether this connection was disconnected. Using it would connect it again.
pub fn was_closed(conn: &Conn) -> bool {
    CLOSED.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|c| std::ptr::addr_eq(c.as_ptr(), Arc::as_ptr(conn)))
}

/// How many connections were disconnected so far: tells when to ask `was_closed` again.
pub fn closings() -> u64 {
    CLOSINGS.load(Ordering::Relaxed)
}

pub fn any_open() -> bool {
    !list().is_empty()
}

#[cfg(test)]
pub fn is_idle(server: &Favorite) -> bool {
    list().iter().any(|o| o.idle && same_server(&o.server, server))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::vfs::{Entry, LocalVfs};
    use std::path::Path;
    use std::sync::atomic::AtomicUsize;

    /// This Mac posing as a server, counting how often it is disconnected.
    pub struct FakeServer {
        pub disconnected: Arc<AtomicUsize>,
        pub dropped: bool,
    }

    impl Vfs for FakeServer {
        fn label(&self) -> String {
            "fake".into()
        }
        fn kind(&self) -> &'static str {
            "SFTP"
        }
        fn home(&mut self) -> Res<String> {
            Ok("/".into())
        }
        fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
            LocalVfs.list(path)
        }
        fn mkdir(&mut self, _: &str) -> Res<()> {
            Err("no".into())
        }
        fn remove_file(&mut self, _: &str) -> Res<()> {
            Err("no".into())
        }
        fn remove_dir(&mut self, _: &str) -> Res<()> {
            Err("no".into())
        }
        fn rename(&mut self, from: &str, to: &str) -> Res<()> {
            std::fs::rename(from, to).map_err(|e| e.to_string())
        }
        fn download(&mut self, _: &str, _: &Path, _: &mut dyn FnMut(u64)) -> Res<()> {
            Err("no".into())
        }
        fn upload(&mut self, from: &Path, to: &str, _: &mut dyn FnMut(u64)) -> Res<()> {
            std::fs::copy(from, to).map(|_| ()).map_err(|e| e.to_string())
        }
        fn disconnect(&mut self) {
            self.disconnected.fetch_add(1, Ordering::SeqCst);
        }
        fn resume(&mut self) -> Res<()> {
            if self.dropped { Err("gone".into()) } else { Ok(()) }
        }
    }

    /// A server at an address where nothing answers, connected. Each test names its own:
    /// the list of connections is one for all of them.
    pub fn fake(user: &str, dropped: bool) -> (Favorite, WeakConn, Arc<AtomicUsize>) {
        let mut fav = Favorite::new();
        fav.host = "127.0.0.1".into();
        fav.port = 1;
        fav.username = user.into();
        fav.password = "secret".into();
        fake_for(fav, dropped)
    }

    pub fn fake_for(fav: Favorite, dropped: bool) -> (Favorite, WeakConn, Arc<AtomicUsize>) {
        let disconnected = Arc::new(AtomicUsize::new(0));
        let conn: Conn = Arc::new(Mutex::new(Box::new(FakeServer { disconnected: disconnected.clone(), dropped })));
        let weak = Arc::downgrade(&conn);
        add(fav.clone(), conn);
        (fav, weak, disconnected)
    }

    pub fn wait_for(what: impl Fn() -> bool) -> bool {
        for _ in 0..500 {
            if what() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_connection_set_aside_is_picked_up_again() {
        let (fav, conn, disconnected) = fake("picked-up", false);
        let mut again = fav.clone();
        again.password.clear();
        assert!(open(&mut again.clone()).is_err(), "a tab shows it: another one is made, and nothing answers");
        set_aside(&conn.upgrade().unwrap());
        assert!(is_open(&fav));

        // ---- another password or encoding isn't served by it
        let mut other = fav.clone();
        other.password = "typed".into();
        assert!(take(&other).is_none());
        let mut other = fav.clone();
        other.encoding = "Shift_JIS".into();
        assert!(take(&other).is_none());

        // ---- nor is one a copy is busy with
        let held = conn.upgrade().unwrap();
        let listing = lock(&held);
        assert!(take(&fav).is_none());
        drop(listing);
        let copying = busy(|c| Arc::ptr_eq(c, &held));
        assert!(take(&fav).is_none());
        drop(copying);
        // (`held` stays, as the clipboard may hold it: that doesn't make it busy)

        // ---- nor, for a saved server, is one whose password was deleted since
        let mut saved = again.clone();
        saved.id = 3;
        assert!(take(&saved).is_none());

        // ---- a server never saved: the password it signed in with goes along
        let (same, start) = open(&mut again).unwrap();
        assert!(Arc::ptr_eq(&same, &conn.upgrade().unwrap()) && start == "/" && again.password == "secret");
        assert_eq!(disconnected.load(Ordering::SeqCst), 0);

        // ---- only those without a tab are closed by close_idle
        close_idle(&fav);
        assert!(is_open(&fav));
        set_aside(&conn.upgrade().unwrap());
        close_idle(&fav);
        assert!(!is_open(&fav));
        assert!(wait_for(|| disconnected.load(Ordering::SeqCst) == 1));
    }

    #[test]
    fn one_that_dropped_is_replaced() {
        let (fav, conn, disconnected) = fake("dropped", true);
        set_aside(&conn.upgrade().unwrap());
        assert!(open(&mut fav.clone()).is_err(), "a new one is tried, and nothing answers");
        assert!(!is_open(&fav));
        assert!(wait_for(|| disconnected.load(Ordering::SeqCst) == 1));
    }
}
