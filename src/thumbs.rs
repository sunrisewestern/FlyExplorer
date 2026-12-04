//! Thumbnails of media files for Icon view, made by Quick Look the way Finder makes them.
//!
//! Files on this Mac (and on mounted SMB shares) are read in place. Files on FTP, SFTP and
//! WebDAV servers are downloaded over a connection of our own (so browsing never waits on
//! it), turned into a thumbnail and deleted again; the thumbnail is kept on disk so the next
//! visit needs no download.
//!
//! The UI asks with [`get`] for the files it draws and calls [`poll`] once a frame. Work
//! happens on background threads, most recently wanted first; requests for files that
//! scrolled away are dropped.

use crate::favorites::Favorite;
use crate::vfs::Vfs;
use egui::{ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// Long side of a thumbnail in pixels (Icon view draws them at up to 54 points on 2x screens).
const THUMB_PX: f64 = 128.0;
/// Textures kept in memory; the least recently drawn go first.
const MAX_TEXTURES: usize = 800;
/// A queued file not asked for again this long before the UI's latest frame is no longer on
/// screen. (Measured from the last frame, not the clock, so nothing goes stale while the window
/// sits idle and paints no frames.)
const STALE: Duration = Duration::from_millis(1000);
const LOCAL_WORKERS: usize = 3;
/// Remote connections close after this long without work.
const REMOTE_IDLE: Duration = Duration::from_secs(45);
/// After a server refuses a connection, its files wait this long before trying again.
const SERVER_BACKOFF: Duration = Duration::from_secs(60);
/// A thumbnail that failed for a passing reason (timeout, dropped connection) is tried again
/// after this long, then twice and four times as long; after that not in this session.
const RETRY_AFTER: Duration = Duration::from_secs(30);
const MAX_TRIES: u32 = 3;
/// A server connection younger than this is taken to be working: a download that fails on it
/// failed for that file alone, and no new connection is opened for another go.
const CONN_TRUSTED: Duration = Duration::from_secs(30);
const QUICK_LOOK_TIMEOUT: Duration = Duration::from_secs(20);
/// Thumbnails saved on disk and unused this long are deleted.
const DISK_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Past this many entries, failed ones are forgotten.
const MAX_SLOTS: usize = 20_000;

const IMAGE_EXT: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "gif", "bmp", "tif", "tiff", "heic", "heif", "webp", "avif", "jxl", "ico", "icns", "psd", "tga", "exr",
    "svg", "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raf", "pef", "srw", "x3f", "3fr", "erf", "mos", "raw",
];
const VIDEO_EXT: &[&str] = &["mp4", "m4v", "mov", "qt", "avi", "mkv", "webm", "3gp", "3g2", "mts", "m2ts", "mpg", "mpeg", "wmv", "flv"];
const OTHER_EXT: &[&str] = &["pdf", "mp3", "m4a", "aac", "flac", "aiff", "aif", "wav", "usdz"];

/// The lower-case extension of a file name (not of a path), if it has one.
fn ext_of(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty()).then(|| ext.to_ascii_lowercase())
}

/// Whether a file of this name can have a thumbnail.
pub fn wants(name: &str) -> bool {
    ext_of(name).is_some_and(|e| IMAGE_EXT.contains(&e.as_str()) || VIDEO_EXT.contains(&e.as_str()) || OTHER_EXT.contains(&e.as_str()))
}

/// Where a file to make a thumbnail of lives.
pub enum Source {
    /// A file on this Mac or on a mounted share.
    Local(PathBuf),
    /// A file on a server. `server` carries the password to connect with; `server_key` names
    /// the server and account (one connection each). Files bigger than `max_size` are not
    /// kept even if the listing said they were small.
    Remote { server: Box<Favorite>, server_key: String, path: String, max_size: u64 },
}

/// The cache key of a file: where it is, plus its size and date so a changed file gets a new
/// thumbnail.
pub fn key(place: &str, path: &str, size: Option<u64>, modified: Option<SystemTime>) -> String {
    let secs = modified.and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    format!("{place}\u{1}{path}\u{1}{}\u{1}{secs}", size.unwrap_or(0))
}

enum Slot {
    Queued { wanted: Instant },
    Working { wanted: Instant },
    Ready { tex: TextureHandle, used: u64 },
    /// No thumbnail; `retry` says when to try again, None for never.
    Failed { retry: Option<Instant> },
}

enum Outcome {
    Thumb(ColorImage),
    /// The file has no thumbnail.
    Never,
    /// Something passing went wrong; try again later.
    Later,
}

struct Job {
    key: String,
    source: Source,
}

struct State {
    slots: HashMap<String, Slot>,
    local: Vec<Job>,
    remote: Vec<Job>,
    done: Vec<(String, Outcome)>,
    ctx: Option<egui::Context>,
    tick: u64,
    ready: usize,
    started: bool,
    /// When the UI last painted a frame.
    last_frame: Instant,
    /// Passing failures so far, per key.
    tries: HashMap<String, u32>,
}

struct Shared {
    state: Mutex<State>,
    local_cv: Condvar,
    remote_cv: Condvar,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(|| Shared {
        state: Mutex::new(State {
            slots: HashMap::new(),
            local: Vec::new(),
            remote: Vec::new(),
            done: Vec::new(),
            ctx: None,
            tick: 0,
            ready: 0,
            started: false,
            last_frame: Instant::now(),
            tries: HashMap::new(),
        }),
        local_cv: Condvar::new(),
        remote_cv: Condvar::new(),
    })
}

fn lock(s: &Shared) -> MutexGuard<'_, State> {
    s.state.lock().unwrap_or_else(|p| p.into_inner())
}

fn repaint(ctx: Option<egui::Context>) {
    if let Some(c) = ctx {
        c.request_repaint();
    }
}

/// The thumbnail for `key` if it is ready. Otherwise asks for one, calling `source` only when
/// a new request is needed; None from `source` means "not now" (it is asked again on a later
/// frame). Cheap enough to call for every file drawn, every frame.
pub fn get(ctx: &egui::Context, key: &str, source: impl FnOnce() -> Option<Source>) -> Option<TextureHandle> {
    let sh = shared();
    {
        let mut st = lock(sh);
        if !st.started {
            st.started = true;
            st.ctx = Some(ctx.clone());
            start_workers();
        }
        let now = Instant::now();
        st.tick += 1;
        let tick = st.tick;
        match st.slots.get_mut(key) {
            Some(Slot::Ready { tex, used }) => {
                *used = tick;
                return Some(tex.clone());
            }
            Some(Slot::Queued { wanted } | Slot::Working { wanted }) => {
                *wanted = now;
                return None;
            }
            Some(Slot::Failed { retry }) if retry.is_none_or(|t| now < t) => return None,
            _ => {}
        }
    }
    // outside the lock: making the source may clone a server's details
    let source = source()?;
    let mut st = lock(sh);
    if matches!(st.slots.get(key), Some(Slot::Queued { .. } | Slot::Working { .. } | Slot::Ready { .. })) {
        return None;
    }
    st.slots.insert(key.to_string(), Slot::Queued { wanted: Instant::now() });
    // every job starts on a local worker: a server file may already have a thumbnail on disk
    st.local.push(Job { key: key.to_string(), source });
    sh.local_cv.notify_one();
    None
}

/// Turns finished thumbnails into textures. Call once a frame, on the UI thread.
pub fn poll(ctx: &egui::Context) {
    let sh = shared();
    let done = {
        let mut st = lock(sh);
        st.last_frame = Instant::now();
        std::mem::take(&mut st.done)
    };
    if done.is_empty() {
        return;
    }
    let made: Vec<(String, Option<Slot>)> = done
        .into_iter()
        .map(|(key, out)| {
            let slot = match out {
                Outcome::Thumb(img) => Some(Slot::Ready { tex: ctx.load_texture(format!("thumb:{key}"), img, TextureOptions::LINEAR), used: 0 }),
                Outcome::Never => Some(Slot::Failed { retry: None }),
                Outcome::Later => None,
            };
            (key, slot)
        })
        .collect();
    let now = Instant::now();
    let mut st = lock(sh);
    let mut next_retry: Option<Duration> = None;
    for (key, slot) in made {
        let mut slot = match slot {
            Some(s) => s,
            None => {
                let n = st.tries.entry(key.clone()).or_insert(0);
                *n += 1;
                if *n >= MAX_TRIES {
                    Slot::Failed { retry: None }
                } else {
                    let wait = RETRY_AFTER * (1 << (*n - 1));
                    next_retry = Some(next_retry.map_or(wait, |w| w.min(wait)));
                    Slot::Failed { retry: Some(now + wait) }
                }
            }
        };
        if let Slot::Ready { used, .. } = &mut slot {
            st.tick += 1;
            *used = st.tick;
            st.ready += 1;
        }
        if let Some(Slot::Ready { .. }) = st.slots.insert(key, slot) {
            st.ready -= 1;
        }
    }
    while st.ready > MAX_TEXTURES {
        let oldest = st
            .slots
            .iter()
            .filter_map(|(k, s)| match s {
                Slot::Ready { used, .. } => Some((*used, k)),
                _ => None,
            })
            .min_by_key(|(used, _)| *used)
            .map(|(_, k)| k.clone());
        let Some(k) = oldest else { break };
        st.slots.remove(&k);
        st.ready -= 1;
    }
    if st.slots.len() > MAX_SLOTS {
        st.slots.retain(|_, s| !matches!(s, Slot::Failed { .. }));
        st.tries.clear();
    }
    drop(st);
    if let Some(wait) = next_retry {
        // so a window left alone still tries again
        ctx.request_repaint_after(wait + Duration::from_millis(100));
    }
}

fn start_workers() {
    for i in 0..LOCAL_WORKERS {
        let _ = std::thread::Builder::new().name(format!("thumbs-local-{i}")).spawn(local_worker);
    }
    let _ = std::thread::Builder::new().name("thumbs-remote".into()).spawn(remote_worker);
}

/// Takes the most recently wanted job from a queue, after dropping the ones whose files are no
/// longer on screen. The bool says whether any were dropped.
fn next_job(st: &mut State, remote: bool) -> (Option<Job>, bool) {
    let State { slots, local, remote: remote_q, last_frame, .. } = st;
    let queue = if remote { remote_q } else { local };
    let before = queue.len();
    queue.retain(|j| match slots.get(&j.key) {
        Some(Slot::Queued { wanted }) if last_frame.saturating_duration_since(*wanted) < STALE => true,
        Some(Slot::Queued { .. }) => {
            slots.remove(&j.key);
            false
        }
        _ => false,
    });
    let dropped = queue.len() != before;
    let best = queue
        .iter()
        .enumerate()
        .max_by_key(|(_, j)| match slots.get(&j.key) {
            Some(Slot::Queued { wanted }) => Some(*wanted),
            _ => None,
        })
        .map(|(i, _)| i);
    let job = best.map(|i| queue.swap_remove(i));
    if let Some(j) = &job
        && let Some(Slot::Queued { wanted }) = slots.get(&j.key)
    {
        let wanted = *wanted;
        slots.insert(j.key.clone(), Slot::Working { wanted });
    }
    (job, dropped)
}

/// Waits for the next job of a kind. None when `idle` passes with no work.
fn wait_job(sh: &Shared, remote: bool, idle: Option<Duration>) -> Option<Job> {
    let cv = if remote { &sh.remote_cv } else { &sh.local_cv };
    let started = Instant::now();
    let mut st = lock(sh);
    loop {
        let (job, dropped) = next_job(&mut st, remote);
        if dropped {
            // whatever is still on screen asks again on the next frame
            let ctx = st.ctx.clone();
            drop(st);
            repaint(ctx);
            if job.is_some() {
                return job;
            }
            // the queue may have changed while unlocked: look again before sleeping
            st = lock(sh);
            continue;
        }
        if job.is_some() {
            return job;
        }
        match idle {
            Some(d) => {
                let left = d.saturating_sub(started.elapsed());
                if left.is_zero() {
                    return None;
                }
                st = cv.wait_timeout(st, left).unwrap_or_else(|p| p.into_inner()).0;
            }
            None => st = cv.wait(st).unwrap_or_else(|p| p.into_inner()),
        }
    }
}

fn finish(sh: &Shared, key: String, out: Outcome) {
    let ctx = {
        let mut st = lock(sh);
        st.done.push((key, out));
        st.ctx.clone()
    };
    repaint(ctx);
}

fn to_color_image(t: &crate::mac::Thumb) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([t.width, t.height], &t.rgba)
}

fn quick_look(path: &Path) -> Result<Option<crate::mac::Thumb>, String> {
    crate::mac::thumbnail(path, THUMB_PX, QUICK_LOOK_TIMEOUT)
}

fn local_worker() {
    let sh = shared();
    loop {
        let Some(job) = wait_job(sh, false, None) else { continue };
        let out = match &job.source {
            Source::Local(p) => match quick_look(p) {
                Ok(Some(t)) => Outcome::Thumb(to_color_image(&t)),
                Ok(None) => Outcome::Never,
                Err(_) => Outcome::Later,
            },
            Source::Remote { .. } => match cached(&job.key) {
                Some(out) => out,
                None => {
                    // not made yet: on to the remote worker
                    let mut st = lock(sh);
                    let wanted = match st.slots.get(&job.key) {
                        Some(Slot::Working { wanted }) => *wanted,
                        _ => Instant::now(),
                    };
                    st.slots.insert(job.key.clone(), Slot::Queued { wanted });
                    st.remote.push(job);
                    sh.remote_cv.notify_one();
                    continue;
                }
            },
        };
        finish(sh, job.key, out);
    }
}

// ------------------------------------------------------------------ files on servers

fn cache_dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("FlyExplorer").join("thumbs"))
}

/// The file name a key's thumbnail is kept under. FNV-1a, so it stays the same across builds.
fn hash_name(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes().chain((THUMB_PX as u32).to_le_bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// A file in the cache that says "this file has no thumbnail", so it is not downloaded again.
fn none_marker(png: &Path) -> PathBuf {
    png.with_extension("none")
}

/// What the disk cache already knows about a key.
fn cached(key: &str) -> Option<Outcome> {
    let png = cache_dir()?.join(format!("{}.png", hash_name(key)));
    if let Some(img) = load_png(&png) {
        // keep it from being pruned as unused
        if let Ok(f) = std::fs::File::options().append(true).open(&png) {
            let _ = f.set_modified(SystemTime::now());
        }
        return Some(Outcome::Thumb(img));
    }
    none_marker(&png).exists().then_some(Outcome::Never)
}

fn load_png(p: &Path) -> Option<ColorImage> {
    let img = image::open(p).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

fn save_png(p: &Path, t: &crate::mac::Thumb) {
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // write next to it and rename, so a half-written file is never read back
    let tmp = p.with_extension("part.png");
    if image::save_buffer(&tmp, &t.rgba, t.width as u32, t.height as u32, image::ExtendedColorType::Rgba8).is_ok() {
        let _ = std::fs::rename(&tmp, p);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn remote_worker() {
    let sh = shared();
    // before any download starts, so it never deletes one in progress
    prune_disk_cache();
    let mut conns: HashMap<String, (Box<dyn Vfs>, Instant)> = HashMap::new();
    let mut refused: HashMap<String, Instant> = HashMap::new();
    loop {
        let idle = (!conns.is_empty()).then_some(REMOTE_IDLE);
        let Some(job) = wait_job(sh, true, idle) else {
            for (_, (mut c, _)) in conns.drain() {
                c.disconnect();
            }
            continue;
        };
        let out = remote_thumb(&job.key, &job.source, &mut conns, &mut refused);
        finish(sh, job.key, out);
    }
}

type Conns = HashMap<String, (Box<dyn Vfs>, Instant)>;

fn connect(server: &Favorite, server_key: &str, conns: &mut Conns, refused: &mut HashMap<String, Instant>) -> bool {
    if refused.get(server_key).is_some_and(|t| t.elapsed() < SERVER_BACKOFF) {
        return false;
    }
    match crate::app::open_connection(server) {
        Ok((c, _)) => {
            refused.remove(server_key);
            conns.insert(server_key.to_string(), (c, Instant::now()));
            true
        }
        Err(_) => {
            refused.insert(server_key.to_string(), Instant::now());
            false
        }
    }
}

fn remote_thumb(key: &str, source: &Source, conns: &mut Conns, refused: &mut HashMap<String, Instant>) -> Outcome {
    let Source::Remote { server, server_key, path, max_size } = source else { return Outcome::Never };
    let Some(dir) = cache_dir() else { return Outcome::Never };
    let name = hash_name(key);
    let png = dir.join(format!("{name}.png"));
    let dl_dir = dir.join("dl");
    let _ = std::fs::create_dir_all(&dl_dir);
    // Quick Look goes by the extension; keep only a safe one
    let file_name = path.rsplit('/').next().unwrap_or_default();
    let ext: String = ext_of(file_name).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let tmp = dl_dir.join(format!("{name}.{ext}"));

    if !conns.contains_key(server_key) && !connect(server, server_key, conns, refused) {
        return Outcome::Later;
    }
    let mut reconnected = false;
    loop {
        let Some((conn, opened)) = conns.get_mut(server_key) else { return Outcome::Later };
        if conn.download(path, &tmp, &mut |_| {}).is_ok() {
            break;
        }
        let _ = std::fs::remove_file(&tmp);
        if opened.elapsed() < CONN_TRUSTED || reconnected {
            // the connection works: this file can't be read (no permission, gone...)
            return Outcome::Never;
        }
        // a connection kept from earlier may have been closed by the server: one more go
        if let Some((mut c, _)) = conns.remove(server_key) {
            c.disconnect();
        }
        if !connect(server, server_key, conns, refused) {
            return Outcome::Later;
        }
        reconnected = true;
    }
    let too_big = std::fs::metadata(&tmp).map(|m| m.len() > *max_size).unwrap_or(true);
    let out = if too_big {
        Outcome::Never
    } else {
        match quick_look(&tmp) {
            Ok(Some(t)) => {
                save_png(&png, &t);
                Outcome::Thumb(to_color_image(&t))
            }
            Ok(None) => {
                let _ = std::fs::write(none_marker(&png), b"");
                Outcome::Never
            }
            Err(_) => Outcome::Later,
        }
    };
    let _ = std::fs::remove_file(&tmp);
    out
}

/// Deletes downloads left over from a crash and thumbnails not used for a month.
fn prune_disk_cache() {
    let Some(dir) = cache_dir() else { return };
    let _ = std::fs::remove_dir_all(dir.join("dl"));
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let now = SystemTime::now();
    for e in rd.flatten() {
        let Ok(md) = e.metadata() else { continue };
        if !md.is_file() {
            continue;
        }
        let old = md.modified().ok().and_then(|m| now.duration_since(m).ok()).is_some_and(|age| age > DISK_MAX_AGE);
        let partial = e.file_name().to_string_lossy().ends_with(".part.png");
        if old || partial {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_names() {
        assert!(wants("photo.JPG"));
        assert!(wants("clip.mov"));
        assert!(wants("doc.pdf"));
        assert!(!wants("notes.txt"));
        assert!(!wants(".jpg"));
        assert!(!wants("jpg"));
        assert!(!wants("trailing."));
    }

    #[test]
    fn key_changes_with_size_and_date() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let a = key("local", "/a.jpg", Some(1), Some(t));
        assert_ne!(a, key("local", "/a.jpg", Some(2), Some(t)));
        assert_ne!(a, key("local", "/a.jpg", Some(1), Some(t + Duration::from_secs(1))));
        assert_ne!(a, key("sftp://x", "/a.jpg", Some(1), Some(t)));
        assert_eq!(hash_name(&a), hash_name(&a));
        assert_ne!(hash_name(&a), hash_name(&key("local", "/b.jpg", Some(1), Some(t))));
        assert_eq!(hash_name("").len(), 16);
    }

    fn red_png(dir: &Path, w: u32, h: u32) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join("red.png");
        let px: Vec<u8> = (0..w * h).flat_map(|_| [220u8, 30, 30, 255]).collect();
        image::save_buffer(&p, &px, w, h, image::ExtendedColorType::Rgba8).unwrap();
        p
    }

    /// Quick Look makes a thumbnail of a PNG written to a temporary folder.
    #[test]
    fn quick_look_png() {
        let dir = std::env::temp_dir().join(format!("flyexplorer-thumb-test-{}", std::process::id()));
        let p = red_png(&dir, 600, 400);
        let t = quick_look(&p);
        let _ = std::fs::remove_dir_all(&dir);
        let t = t.expect("Quick Look answered").expect("Quick Look made a thumbnail");
        assert!(t.width <= THUMB_PX as usize && t.height <= THUMB_PX as usize, "{}x{}", t.width, t.height);
        assert!(t.width > t.height, "keeps the aspect ratio");
        let mid = (t.height / 2 * t.width + t.width / 2) * 4;
        assert!(t.rgba[mid] > 150 && t.rgba[mid + 1] < 100, "red pixels came through: {:?}", &t.rgba[mid..mid + 4]);
    }

    /// A text file has no thumbnail: Quick Look answers None rather than timing out.
    #[test]
    fn quick_look_no_thumbnail() {
        let dir = std::env::temp_dir().join(format!("flyexplorer-thumb-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("data.bin");
        std::fs::write(&p, [0u8, 1, 2, 3, 4, 5]).unwrap();
        let t = quick_look(&p);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(t, Ok(None)), "expected no thumbnail");
    }
}
