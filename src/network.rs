//! Computers nearby that share files, found with Bonjour (the sidebar's Network). Looking
//! starts when Network is first unfolded, because macOS then asks whether the app may find
//! devices on the local network; one search serves every window.

use crate::favorites::Protocol;
use crate::vfs::Res;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::Mutex;
use std::time::{Duration, Instant};

type Ref = *mut c_void;
type OnFound = unsafe extern "C" fn(Ref, u32, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
type OnResolved = unsafe extern "C" fn(Ref, u32, u32, i32, *const c_char, *const c_char, u16, u16, *const u8, *mut c_void);

// part of libSystem
unsafe extern "C" {
    fn DNSServiceBrowse(sd: *mut Ref, flags: u32, interface: u32, kind: *const c_char, domain: *const c_char, done: OnFound, context: *mut c_void) -> i32;
    fn DNSServiceResolve(sd: *mut Ref, flags: u32, interface: u32, name: *const c_char, kind: *const c_char, domain: *const c_char, done: OnResolved, context: *mut c_void) -> i32;
    fn DNSServiceRefSockFD(sd: Ref) -> c_int;
    fn DNSServiceProcessResult(sd: Ref) -> i32;
    fn DNSServiceRefDeallocate(sd: Ref);
}

const FLAG_ADD: u32 = 2;
/// kDNSServiceErr_PolicyDenied: not allowed in Privacy & Security > Local Network.
const POLICY_DENIED: i32 = -65570;
/// How long finding nothing is still "looking".
const LOOKING: Duration = Duration::from_secs(5);
const DENIED: &str = "Not allowed: turn on FlyExplorer in System Settings > Privacy & Security > Local Network";

/// The services looked for, best first: a click on a computer uses its first one.
const KINDS: [(Protocol, &CStr); 5] = [
    (Protocol::Smb, c"_smb._tcp"),
    (Protocol::Sftp, c"_sftp-ssh._tcp"),
    (Protocol::Webdavs, c"_webdavs._tcp"),
    (Protocol::Webdav, c"_webdav._tcp"),
    (Protocol::Ftp, c"_ftp._tcp"),
];

/// One announcement. A computer on both Wi-Fi and Ethernet announces itself on each.
#[derive(Clone, Debug, PartialEq)]
struct Service {
    name: String,
    protocol: Protocol,
    domain: String,
    interface: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Computer {
    pub name: String,
    pub domain: String,
    /// The ways to connect it offers, best first.
    pub protocols: Vec<Protocol>,
}

struct Search {
    since: Option<Instant>,
    found: Vec<Service>,
    error: Option<String>,
    ctx: Option<egui::Context>,
}

static SEARCH: Mutex<Search> = Mutex::new(Search { since: None, found: Vec::new(), error: None, ctx: None });

fn search() -> std::sync::MutexGuard<'static, Search> {
    SEARCH.lock().unwrap_or_else(|p| p.into_inner())
}

/// What to show under Network.
#[derive(Clone, Debug, PartialEq)]
pub enum Nearby {
    Looking,
    Found(Vec<Computer>),
    Problem(String),
}

/// The computers found so far. The first call starts looking.
pub fn nearby(ctx: &egui::Context) -> Nearby {
    let mut s = search();
    let since = match s.since {
        Some(since) => since,
        None => {
            s.ctx = Some(ctx.clone());
            s.since = Some(Instant::now());
            std::thread::spawn(browse);
            Instant::now()
        }
    };
    if !s.found.is_empty() {
        return Nearby::Found(group(&s.found));
    }
    if let Some(e) = &s.error {
        return Nearby::Problem(e.clone());
    }
    match LOOKING.checked_sub(since.elapsed()) {
        Some(left) => {
            ctx.request_repaint_after(left);
            Nearby::Looking
        }
        None => Nearby::Found(Vec::new()),
    }
}

fn group(found: &[Service]) -> Vec<Computer> {
    let mut list: Vec<Computer> = Vec::new();
    for (protocol, _) in KINDS {
        for s in found.iter().filter(|s| s.protocol == protocol) {
            match list.iter_mut().find(|c| c.name == s.name && c.domain == s.domain) {
                Some(c) if c.protocols.contains(&protocol) => {}
                Some(c) => c.protocols.push(protocol),
                None => list.push(Computer { name: s.name.clone(), domain: s.domain.clone(), protocols: vec![protocol] }),
            }
        }
    }
    list.sort_by_cached_key(|c| c.name.to_lowercase());
    list
}

/// Looks for as long as the app runs, and starts over when macOS's Bonjour service restarts
/// or refuses (it may be allowed later).
fn browse() {
    loop {
        let code = browse_once();
        {
            let mut s = search();
            s.found.clear();
            s.error = Some(if code == POLICY_DENIED { DENIED.into() } else { format!("Couldn't look for computers (error {code})") });
            if let Some(ctx) = &s.ctx {
                ctx.request_repaint();
            }
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

/// Runs until something fails; returns the error's number.
fn browse_once() -> i32 {
    /// What a callback needs to know: its protocol, and where to leave an error.
    struct Context {
        protocol: Protocol,
        error: i32,
    }
    unsafe extern "C" fn on_found(_: Ref, flags: u32, interface: u32, error: i32, name: *const c_char, _: *const c_char, domain: *const c_char, context: *mut c_void) {
        let context = unsafe { &mut *(context as *mut Context) };
        if error != 0 {
            context.error = error;
            return;
        }
        if name.is_null() || domain.is_null() {
            return;
        }
        let read = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        let service = Service { name: read(name), protocol: context.protocol, domain: read(domain), interface };
        let mut s = search();
        s.error = None;
        s.found.retain(|x| *x != service);
        if flags & FLAG_ADD != 0 {
            s.found.push(service);
        }
        if let Some(ctx) = &s.ctx {
            ctx.request_repaint();
        }
    }

    let mut contexts = KINDS.map(|(protocol, _)| Context { protocol, error: 0 });
    let base = contexts.as_mut_ptr();
    let mut refs: Vec<Ref> = Vec::new();
    let mut code = 0;
    for (i, (_, kind)) in KINDS.iter().enumerate() {
        let mut sd: Ref = std::ptr::null_mut();
        code = unsafe { DNSServiceBrowse(&mut sd, 0, 0, kind.as_ptr(), std::ptr::null(), on_found, base.add(i) as *mut c_void) };
        if code != 0 {
            break;
        }
        refs.push(sd);
    }
    // a refusal comes at once; two quiet seconds mean looking works, even with nothing to find
    let mut works = false;
    while code == 0 {
        match wait(&refs, if works { -1 } else { 2000 }) {
            Ok(false) => {
                works = true;
                let mut s = search();
                if let (Some(_), Some(ctx)) = (s.error.take(), &s.ctx) {
                    ctx.request_repaint();
                }
            }
            Ok(true) => {}
            Err(e) => code = e,
        }
        for i in 0..KINDS.len() {
            let error = unsafe { (*base.add(i)).error };
            if code == 0 && error != 0 {
                code = error;
            }
        }
    }
    for sd in refs {
        unsafe { DNSServiceRefDeallocate(sd) };
    }
    code
}

/// Waits for answers (at most `ms`, -1 for ever) and runs their callbacks. Gives false when
/// none came in time.
fn wait(refs: &[Ref], ms: c_int) -> Result<bool, i32> {
    let mut fds: Vec<libc::pollfd> =
        refs.iter().map(|sd| libc::pollfd { fd: unsafe { DNSServiceRefSockFD(*sd) }, events: libc::POLLIN, revents: 0 }).collect();
    if fds.iter().any(|fd| fd.fd < 0) {
        return Err(-1);
    }
    let ready = loop {
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
        if ready >= 0 {
            break ready;
        }
        // a signal isn't an answer, nor the time being up
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return Err(-1);
        }
    };
    for (fd, sd) in fds.iter().zip(refs) {
        if fd.revents != 0 {
            let code = unsafe { DNSServiceProcessResult(*sd) };
            if code != 0 {
                return Err(code);
            }
        }
    }
    Ok(ready > 0)
}

/// A computer's address and port for one of its services. Waits for the answer: call it off
/// the UI thread.
pub fn resolve(computer: &Computer, protocol: Protocol) -> Res<(String, u16)> {
    type Answer = Option<Result<(String, u16), i32>>;
    unsafe extern "C" fn on_resolved(_: Ref, _: u32, _: u32, error: i32, _: *const c_char, host: *const c_char, port: u16, _: u16, _: *const u8, context: *mut c_void) {
        let answer = unsafe { &mut *(context as *mut Answer) };
        *answer = Some(if error != 0 || host.is_null() {
            Err(error)
        } else {
            let host = unsafe { CStr::from_ptr(host) }.to_string_lossy();
            Ok((host.trim_end_matches('.').to_string(), u16::from_be(port)))
        });
    }
    let gone = || format!("“{}” didn't answer. It may be asleep or no longer on this network.", computer.name);
    let kind = KINDS.iter().find(|(p, _)| *p == protocol).map(|(_, k)| *k).ok_or_else(gone)?;
    let name = CString::new(computer.name.as_str()).map_err(|_| gone())?;
    let domain = CString::new(computer.domain.as_str()).map_err(|_| gone())?;
    let mut answer: Answer = None;
    let context = &raw mut answer;
    let mut sd: Ref = std::ptr::null_mut();
    let code = unsafe { DNSServiceResolve(&mut sd, 0, 0, name.as_ptr(), kind.as_ptr(), domain.as_ptr(), on_resolved, context as *mut c_void) };
    if code != 0 {
        return Err(if code == POLICY_DENIED { DENIED.into() } else { gone() });
    }
    let until = Instant::now() + Duration::from_secs(5);
    while unsafe { (*context).is_none() } {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if let Err(code) = wait(&[sd], left.as_millis() as c_int + 1) {
            answer = Some(Err(code));
            break;
        }
    }
    unsafe { DNSServiceRefDeallocate(sd) };
    match answer {
        Some(Ok(found)) => Ok(found),
        Some(Err(POLICY_DENIED)) => Err(DENIED.into()),
        _ => Err(gone()),
    }
}

/// Stands in for what was found, without looking.
#[cfg(test)]
pub fn pretend(names: &[(&str, Protocol)]) {
    let mut s = search();
    s.since = Some(Instant::now());
    s.found = names.iter().map(|(n, p)| Service { name: n.to_string(), protocol: *p, domain: "local.".into(), interface: 1 }).collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_per_computer_with_its_best_way_first() {
        let service = |name: &str, protocol, interface| Service { name: name.into(), protocol, domain: "local.".into(), interface };
        let list = group(&[
            service("nas", Protocol::Sftp, 4),
            service("nas", Protocol::Smb, 4),
            service("nas", Protocol::Smb, 9),
            service("Attic", Protocol::Ftp, 4),
        ]);
        let names: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Attic", "nas"]);
        assert_eq!(list[1].protocols, [Protocol::Smb, Protocol::Sftp]);
    }

    /// Announces a service on this Mac, then finds and resolves it:
    /// `cargo test finds_a_computer -- --ignored`.
    #[test]
    #[ignore]
    fn finds_a_computer() {
        let name = format!("FlyExplorer test {}", std::process::id());
        let mut announcer = std::process::Command::new("/usr/bin/dns-sd").args(["-R", &name, "_smb._tcp", "local", "4455"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let ctx = egui::Context::default();
        let mut hit = None;
        for _ in 0..100 {
            if let Nearby::Found(list) = nearby(&ctx) {
                hit = list.into_iter().find(|c| c.name == name);
                if hit.is_some() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let resolved = hit.as_ref().map(|c| resolve(c, Protocol::Smb));
        announcer.kill().unwrap();
        announcer.wait().unwrap();
        let (host, port) = resolved.expect("not found").expect("not resolved");
        assert!(host.ends_with(".local"), "{host}");
        assert_eq!(port, 4455);
    }
}
