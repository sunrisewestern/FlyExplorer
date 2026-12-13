//! macOS services: the Trash, Finder tags, aliases, "Open With" apps, Quick Look,
//! Terminal and Finder.

use crate::vfs::Res;
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::{CFURL, CFURLRef};
use core_foundation_sys::base::{Boolean, CFTypeRef};
use core_foundation_sys::error::CFErrorRef;
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

// ------------------------------------------------------------------ Objective-C, just enough

type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra_bytes: usize) -> Id;
    fn objc_registerClassPair(cls: Id);
    fn class_addMethod(cls: Id, name: Sel, imp: *const c_void, types: *const c_char) -> i8;
    fn object_getClass(obj: Id) -> Id;
    fn class_getName(cls: Id) -> *const c_char;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyApplicationURLsForURL(url: CFURLRef, roles: u32) -> CFArrayRef;
    fn LSCopyDefaultApplicationURLForURL(url: CFURLRef, roles: u32, err: *mut CFErrorRef) -> CFURLRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFURLTagNamesKey: CFStringRef;
    static kCFURLIsUbiquitousItemKey: CFStringRef;
    fn CFURLCopyResourcePropertyForKey(url: CFURLRef, key: CFStringRef, value: *mut CFTypeRef, err: *mut CFErrorRef) -> Boolean;
    fn CFURLSetResourcePropertyForKey(url: CFURLRef, key: CFStringRef, value: CFTypeRef, err: *mut CFErrorRef) -> Boolean;
}

fn sel(name: &str) -> Sel {
    let c = CString::new(name).unwrap();
    unsafe { sel_registerName(c.as_ptr()) }
}

fn class(name: &str) -> Id {
    let c = CString::new(name).unwrap();
    unsafe { objc_getClass(c.as_ptr()) }
}

fn file_url(p: &Path) -> Option<CFURL> {
    let is_dir = p.is_dir();
    CFURL::from_path(p, is_dir)
}

fn cf_error_text(err: CFErrorRef) -> String {
    if err.is_null() {
        return "unknown error".into();
    }
    unsafe {
        let e = core_foundation::error::CFError::wrap_under_create_rule(err);
        e.description().to_string()
    }
}

/// Cocoa's NSFeatureUnsupportedError: `trashItemAtURL` gives it when the volume has no
/// Trash, and also for cloud-only (dataless) items of OneDrive and other File Providers.
const FEATURE_UNSUPPORTED: isize = 3328;
/// Cocoa's NSFileWriteNoPermissionError: what `trashItemAtURL` gives for a locked item.
const NO_PERMISSION: isize = 513;
/// A cloud-only file or folder whose contents haven't been downloaded (`SF_DATALESS`).
const SF_DATALESS: u32 = 0x4000_0000;
/// Flags the kernel makes up and never takes back through chflags (`SF_SYNTHETIC`,
/// which holds `SF_DATALESS`).
const SF_SYNTHETIC: u32 = 0xC000_0000;
/// The user's own "locked" flag, the one Finder's Get Info sets (`UF_IMMUTABLE`).
const UF_IMMUTABLE: u32 = 0x0000_0002;

/// Why `trashItemAtURL` refused an item.
#[derive(Debug)]
pub struct TrashError {
    pub domain: String,
    pub code: isize,
    pub text: String,
}

impl TrashError {
    fn plain(text: String) -> Self {
        TrashError { domain: String::new(), code: 0, text }
    }

    fn is_feature_unsupported(&self) -> bool {
        self.domain == "NSCocoaErrorDomain" && self.code == FEATURE_UNSUPPORTED
    }

    /// Refused for lack of permission (NSFileWriteNoPermissionError), as for a locked item.
    pub fn is_no_permission(&self) -> bool {
        self.domain == "NSCocoaErrorDomain" && self.code == NO_PERMISSION
    }
}

impl From<String> for TrashError {
    fn from(text: String) -> Self {
        TrashError::plain(text)
    }
}

impl From<TrashError> for String {
    fn from(e: TrashError) -> Self {
        e.text
    }
}

/// What a walk found only in the cloud.
#[derive(Default)]
struct CloudOnly {
    /// Cloud-only files and their sizes.
    files: Vec<(PathBuf, u64)>,
    links: Vec<PathBuf>,
    /// A cloud-only folder was listed, which fetched its listing.
    folders: bool,
}

/// What `trash_with` is about to do, so it can be shown or stopped.
pub enum Visit {
    /// Looking through a folder for cloud-only items.
    Folder,
    /// Downloading a cloud-only item of this many bytes.
    Download(u64),
    /// About to move the item to the Trash, now that it is downloaded.
    Retry,
}

/// Moves an item to the Trash the way Finder does. Returns where it ended up.
/// A cloud-only item is downloaded first, when the disk has room for it. `on_visit` is told
/// what is about to happen, and can stop the work by returning an error.
pub fn trash_with(p: &Path, on_visit: &mut dyn FnMut(&Path, Visit) -> Res<()>) -> Result<PathBuf, TrashError> {
    let first = match trash_once(p) {
        Ok(t) => return Ok(t),
        Err(e) => e,
    };
    // refused on a disk that has a Trash: perhaps for cloud-only contents
    if !(first.is_feature_unsupported() && has_trash_volume(p)) {
        return Err(first);
    }
    let mut cloud = CloudOnly::default();
    find_cloud_only(p, on_visit, &mut cloud)?;
    if cloud.files.is_empty() && cloud.links.is_empty() && !cloud.folders {
        return Err(first);
    }
    let needed: u64 = cloud.files.iter().map(|(_, size)| size).sum();
    if let Some(free) = free_space(holding_folder(p))
        && needed > free
    {
        return Err(TrashError::plain(format!(
            "it is only in the cloud, and macOS can't put it in the Trash before it is downloaded: that needs {}, but the disk has {} free",
            crate::ui::human_size(needed),
            crate::ui::human_size(free)
        )));
    }
    for (file, size) in &cloud.files {
        on_visit(file, Visit::Download(*size))?;
        download_file(file)?;
    }
    for link in &cloud.links {
        on_visit(link, Visit::Download(0))?;
        // reading a cloud-only link fetches it
        std::fs::read_link(link).map_err(|e| format!("couldn't download “{}” from the cloud: {e}", file_name_of(link)))?;
    }
    // a Stop during the last download still counts
    on_visit(p, Visit::Retry)?;
    trash_once(p)
}

/// Moves an item to the Trash, downloading it first if it is only in the cloud.
#[cfg(test)]
pub fn trash(p: &Path) -> Res<PathBuf> {
    trash_with(p, &mut |_, _| Ok(())).map_err(String::from)
}

/// Whether Finder's "Locked" is on for the item itself (not for what is inside it).
pub fn is_locked(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| locked_in(&m))
}

/// Whether Finder's "Locked" is on, from metadata already read.
pub fn locked_in(m: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    m.st_flags() & UF_IMMUTABLE != 0
}

/// Turns Finder's "Locked" on or off for the item itself; its other flags stay as they are.
pub fn set_locked(p: &Path, locked: bool) -> Res<()> {
    use std::os::macos::fs::MetadataExt;
    use std::os::unix::ffi::OsStrExt;
    let current = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?.st_flags() & !SF_SYNTHETIC;
    let flags = if locked { current | UF_IMMUTABLE } else { current & !UF_IMMUTABLE };
    if flags == current {
        return Ok(());
    }
    let c_path = CString::new(p.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    if unsafe { libc::lchflags(c_path.as_ptr(), flags) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// Whether an item is only in the cloud (OneDrive or another File Provider hasn't
/// downloaded it), from metadata already read.
pub fn is_dataless(m: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    m.st_flags() & SF_DATALESS != 0
}

/// Where File Providers keep their folders, as real paths (links resolved):
/// ~/Library/CloudStorage (OneDrive, Dropbox, Google Drive and the like) and
/// ~/Library/Mobile Documents (iCloud Drive).
pub fn file_provider_roots() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return Vec::new() };
    ["Library/CloudStorage", "Library/Mobile Documents"]
        .iter()
        .map(|root| std::fs::canonicalize(home.join(root)).unwrap_or_else(|_| home.join(root)))
        .collect()
}

/// Whether folder `p` (a real path) is one a File Provider keeps: inside one of `roots`, or,
/// when `ask_macos`, what macOS calls a cloud item (such as iCloud's Desktop and Documents).
pub fn in_file_provider(p: &Path, roots: &[PathBuf], ask_macos: bool) -> bool {
    roots.iter().any(|root| p.starts_with(root)) || (ask_macos && is_ubiquitous_folder(p))
}

/// What macOS says of a folder's `NSURLIsUbiquitousItemKey`. Reads nothing from the cloud.
fn is_ubiquitous_folder(p: &Path) -> bool {
    let Some(url) = CFURL::from_path(p, true) else { return false };
    unsafe {
        let mut value: CFTypeRef = std::ptr::null();
        let ok = CFURLCopyResourcePropertyForKey(url.as_concrete_TypeRef(), kCFURLIsUbiquitousItemKey, &mut value, std::ptr::null_mut());
        if ok == 0 || value.is_null() {
            return false;
        }
        CFType::wrap_under_create_rule(value).downcast::<core_foundation::boolean::CFBoolean>().is_some_and(bool::from)
    }
}

/// Whether anything in folder `p`, at any depth, is only in the cloud. Each folder is
/// looked at before it is opened: a cloud-only one counts without being opened (listing it
/// would fetch it), and links aren't followed. Shallow items come first, so one big folder
/// deep down can't use up `limit` before the rest is seen. `None` when it can't tell:
/// stopped, `p` isn't a folder that can be read, or more than `limit` items looked at.
/// Folders inside that can't be read are passed over.
pub fn holds_cloud_only(p: &Path, limit: usize, cancel: &AtomicBool) -> Option<bool> {
    let mut queue = std::collections::VecDeque::from([p.to_path_buf()]);
    let mut seen = 0;
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // as it is now, not as it was listed: it may have become cloud-only or a link since
        let top = dir == p;
        let Ok(m) = std::fs::symlink_metadata(&dir) else {
            if top {
                return None;
            }
            continue;
        };
        if is_dataless(&m) {
            return Some(true);
        }
        let list = if m.is_dir() { std::fs::read_dir(&dir).ok() } else { None };
        let Some(list) = list else {
            if top {
                return None;
            }
            continue;
        };
        for entry in list.flatten() {
            seen += 1;
            if seen > limit || cancel.load(Ordering::Relaxed) {
                return None;
            }
            let Ok(m) = entry.metadata() else { continue };
            if is_dataless(&m) {
                return Some(true);
            }
            if m.is_dir() {
                queue.push_back(entry.path());
            }
        }
    }
    Some(false)
}

/// Notes what in `p` is only in the cloud. Entries on this Mac that can't be read are
/// passed over (`trashItemAtURL` has the last word on them); a cloud-only folder that can't
/// be listed is an error, since it can't be downloaded. Links are never followed.
fn find_cloud_only(p: &Path, on_visit: &mut dyn FnMut(&Path, Visit) -> Res<()>, cloud: &mut CloudOnly) -> Res<()> {
    let Ok(m) = std::fs::symlink_metadata(p) else { return Ok(()) };
    if m.file_type().is_symlink() {
        if is_dataless(&m) {
            cloud.links.push(p.to_path_buf());
        }
    } else if m.is_dir() {
        on_visit(p, Visit::Folder)?;
        // listing a cloud-only folder fetches its listing, page by page
        let cloud_folder = is_dataless(&m);
        let fail = |e: std::io::Error| format!("couldn't download “{}” from the cloud: {e}", file_name_of(p));
        let list = match std::fs::read_dir(p) {
            Ok(list) => list,
            Err(e) if cloud_folder => return Err(fail(e)),
            Err(_) => return Ok(()),
        };
        for entry in list {
            match entry {
                Ok(entry) => find_cloud_only(&entry.path(), on_visit, cloud)?,
                Err(e) if cloud_folder => return Err(fail(e)),
                Err(_) => {}
            }
        }
        cloud.folders |= cloud_folder;
    } else if m.is_file() && is_dataless(&m) {
        cloud.files.push((p.to_path_buf(), m.len()));
    }
    Ok(())
}

/// Reading a cloud-only file makes its File Provider fetch the whole file.
fn download_file(p: &Path) -> Res<()> {
    use std::io::Read;
    let fail = |e: std::io::Error| format!("couldn't download “{}” from the cloud: {e}", file_name_of(p));
    let mut file = std::fs::File::open(p).map_err(fail)?;
    let mut byte = [0u8; 1];
    loop {
        match file.read(&mut byte) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(fail(e)),
            Ok(_) => return Ok(()),
        }
    }
}

fn file_name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
}

/// Where to ask about `p`'s disk: `p` itself, or the folder holding it when `p` is a link
/// (so the link isn't followed).
fn holding_folder(p: &Path) -> &Path {
    let is_link = std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link {
        return p;
    }
    p.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(p)
}

/// Whether `p` is on a writable Mac disk (APFS or HFS+), where there is always a Trash.
fn has_trash_volume(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = CString::new(holding_folder(p).as_os_str().as_bytes()) else { return false };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c_path.as_ptr(), &mut st) } != 0 {
        return false;
    }
    if st.f_flags & libc::MNT_RDONLY as u32 != 0 {
        return false;
    }
    let kind = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) };
    matches!(kind.to_bytes(), b"apfs" | b"hfs")
}

/// Reads an NSError: its domain and code, and its message with the codes macOS gave, so a
/// failure can be told apart from others that read the same. Call inside an autorelease pool.
unsafe fn ns_error(err: Id) -> TrashError {
    unsafe {
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send_int: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as *const ());
        let send_obj: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send_is: unsafe extern "C" fn(Id, Sel, Id) -> i8 = std::mem::transmute(objc_msgSend as *const ());
        let text_of = |obj: Id| -> String {
            if obj.is_null() { String::new() } else { CFString::wrap_under_get_rule(obj as CFStringRef).to_string() }
        };
        let code = send_int(err, sel("code"));
        let domain = text_of(send0(err, sel("domain")));
        let mut text = text_of(send0(err, sel("localizedDescription")));
        if text.is_empty() {
            text = "The item couldn't be moved to the Trash".into();
        }
        let mut detail = format!("{domain} {code}");
        let info = send0(err, sel("userInfo"));
        if !info.is_null() {
            let key = CFString::from_static_string("NSUnderlyingError");
            let under = send_obj(info, sel("objectForKey:"), key.as_concrete_TypeRef() as Id);
            if !under.is_null() && send_is(under, sel("isKindOfClass:"), class("NSError")) != 0 {
                let under_domain = text_of(send0(under, sel("domain")));
                detail.push_str(&format!(", underlying {under_domain} {}", send_int(under, sel("code"))));
            }
        }
        TrashError { domain, code, text: format!("{text} ({detail})") }
    }
}

fn trash_once(p: &Path) -> Result<PathBuf, TrashError> {
    let url = file_url(p).ok_or_else(|| TrashError::plain(format!("Bad path {}", p.display())))?;
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let fm = send0(class("NSFileManager"), sel("defaultManager"));
        let send_trash: unsafe extern "C" fn(Id, Sel, Id, *mut Id, *mut Id) -> i8 =
            std::mem::transmute(objc_msgSend as *const ());
        let mut out: Id = std::ptr::null_mut();
        let mut err: Id = std::ptr::null_mut();
        let ok = send_trash(
            fm,
            sel("trashItemAtURL:resultingItemURL:error:"),
            url.as_concrete_TypeRef() as Id,
            &mut out,
            &mut err,
        );
        // the error is only meaningful when the call says it failed
        let moved_nowhere = || TrashError::plain("it went to the Trash, but macOS didn't say where, so Undo can't put it back".into());
        let result = if ok != 0 {
            if out.is_null() {
                Err(moved_nowhere())
            } else {
                CFURL::wrap_under_get_rule(out as CFURLRef).to_path().ok_or_else(moved_nowhere)
            }
        } else if !err.is_null() {
            Err(ns_error(err))
        } else {
            Err(TrashError::plain("The item couldn't be moved to the Trash".into()))
        };
        objc_autoreleasePoolPop(pool);
        result
    }
}

/// Empties the Trash through Finder (macOS may ask once for permission to control Finder).
pub fn empty_trash() -> Res<()> {
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", "tell application \"Finder\" to empty trash"])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

// ------------------------------------------------------------------ tags

/// The standard Finder tag colours, in Finder's order.
pub const TAG_COLORS: [&str; 7] = ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Gray"];

pub fn tag_color(name: &str) -> egui::Color32 {
    use egui::Color32;
    match name {
        "Red" => Color32::from_rgb(0xFF, 0x4A, 0x3D),
        "Orange" => Color32::from_rgb(0xFF, 0x9F, 0x0A),
        "Yellow" => Color32::from_rgb(0xFF, 0xD6, 0x0A),
        "Green" => Color32::from_rgb(0x32, 0xC7, 0x4F),
        "Blue" => Color32::from_rgb(0x0A, 0x84, 0xFF),
        "Purple" => Color32::from_rgb(0xBF, 0x5A, 0xF2),
        "Gray" => Color32::from_rgb(0x98, 0x98, 0x9D),
        _ => Color32::from_rgb(0xB0, 0xB0, 0xB6),
    }
}

fn has_tag_attr(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else { return false };
    let name = c"com.apple.metadata:_kMDItemUserTags";
    let n = unsafe { libc::getxattr(c.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, libc::XATTR_NOFOLLOW) };
    n > 0
}

/// Finder tags of an item ("Red", "Work"...). Cheap when there are none.
pub fn tags(p: &Path) -> Vec<String> {
    if !has_tag_attr(p) {
        return Vec::new();
    }
    let Some(url) = file_url(p) else { return Vec::new() };
    unsafe {
        let mut value: CFTypeRef = std::ptr::null();
        let ok = CFURLCopyResourcePropertyForKey(url.as_concrete_TypeRef(), kCFURLTagNamesKey, &mut value, std::ptr::null_mut());
        if ok == 0 || value.is_null() {
            return Vec::new();
        }
        let any = CFType::wrap_under_create_rule(value);
        match any.downcast::<CFArray>() {
            Some(arr) => arr
                .get_all_values()
                .into_iter()
                .filter_map(|v| CFType::wrap_under_get_rule(v as CFTypeRef).downcast::<CFString>())
                .map(|s| s.to_string())
                .collect(),
            None => Vec::new(),
        }
    }
}

pub fn set_tags(p: &Path, names: &[String]) -> Res<()> {
    let url = file_url(p).ok_or_else(|| format!("Bad path {}", p.display()))?;
    let strings: Vec<CFString> = names.iter().map(|n| CFString::new(n)).collect();
    let arr = CFArray::from_CFTypes(&strings);
    unsafe {
        let mut err: CFErrorRef = std::ptr::null_mut();
        let ok = CFURLSetResourcePropertyForKey(url.as_concrete_TypeRef(), kCFURLTagNamesKey, arr.as_CFTypeRef(), &mut err);
        if ok == 0 { Err(cf_error_text(err)) } else { Ok(()) }
    }
}

// ------------------------------------------------------------------ aliases

/// Makes a Finder alias file at `alias` pointing to `target`.
pub fn make_alias(target: &Path, alias: &Path) -> Res<()> {
    use core_foundation_sys::url::{kCFURLBookmarkCreationSuitableForBookmarkFile, CFURLCreateBookmarkData, CFURLWriteBookmarkDataToFile};
    let t = file_url(target).ok_or("Bad target")?;
    let a = CFURL::from_path(alias, false).ok_or("Bad alias path")?;
    unsafe {
        let mut err: CFErrorRef = std::ptr::null_mut();
        let data = CFURLCreateBookmarkData(
            std::ptr::null(),
            t.as_concrete_TypeRef(),
            kCFURLBookmarkCreationSuitableForBookmarkFile,
            std::ptr::null(),
            std::ptr::null(),
            &mut err,
        );
        if data.is_null() {
            return Err(cf_error_text(err));
        }
        let data = core_foundation::data::CFData::wrap_under_create_rule(data);
        let mut err2: CFErrorRef = std::ptr::null_mut();
        if CFURLWriteBookmarkDataToFile(data.as_concrete_TypeRef(), a.as_concrete_TypeRef(), 0, &mut err2) == 0 {
            return Err(cf_error_text(err2));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ apps

#[derive(Clone, Debug)]
pub struct AppInfo {
    pub name: String,
    pub path: PathBuf,
    pub default: bool,
}

/// Apps that can open a file, its default app first. `sample` is a file of the same kind.
pub fn apps_for(sample: &Path) -> Vec<AppInfo> {
    let Some(url) = file_url(sample) else { return Vec::new() };
    let mut out: Vec<AppInfo> = Vec::new();
    unsafe {
        let d = LSCopyDefaultApplicationURLForURL(url.as_concrete_TypeRef(), 0xFFFF_FFFF, std::ptr::null_mut());
        if !d.is_null() {
            let u = CFURL::wrap_under_create_rule(d);
            if let Some(p) = u.to_path() {
                out.push(AppInfo { name: app_name(&p), path: p, default: true });
            }
        }
        let arr = LSCopyApplicationURLsForURL(url.as_concrete_TypeRef(), 0xFFFF_FFFF);
        if !arr.is_null() {
            let arr: CFArray<CFURL> = CFArray::wrap_under_create_rule(arr);
            for u in arr.iter() {
                if let Some(p) = u.to_path() {
                    if !out.iter().any(|a| a.path == p) {
                        out.push(AppInfo { name: app_name(&p), path: p, default: false });
                    }
                }
            }
        }
    }
    let (first, mut rest): (Vec<AppInfo>, Vec<AppInfo>) = out.into_iter().partition(|a| a.default);
    rest.sort_by_key(|a| a.name.to_lowercase());
    // the same app can be installed twice (e.g. in /Applications and ~/Applications)
    rest.dedup_by(|a, b| a.name == b.name);
    first.into_iter().chain(rest).collect()
}

fn app_name(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

pub fn open_with(app: Option<&Path>, files: &[PathBuf]) -> Res<()> {
    let mut cmd = Command::new("/usr/bin/open");
    if let Some(a) = app {
        cmd.arg("-a").arg(a);
    }
    let st = cmd.args(files).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err("The app couldn't open the file".into()) }
}

/// Opens a web page in the person's browser.
pub fn open_page(url: &str) -> Res<()> {
    let opened = Command::new("/usr/bin/open").arg(url).status().is_ok_and(|st| st.success());
    if opened { Ok(()) } else { Err(format!("The page couldn't be opened. Its address is {url}")) }
}

// ------------------------------------------------------------------ Quick Look, Finder, Terminal

pub fn reveal_in_finder(p: &Path) -> Res<()> {
    Command::new("/usr/bin/open").arg("-R").arg(p).status().map_err(|e| e.to_string())?;
    Ok(())
}

fn osascript(lines: &[String]) -> Res<()> {
    let mut cmd = Command::new("/usr/bin/osascript");
    for l in lines {
        cmd.arg("-e").arg(l);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

fn as_quote(s: &str) -> String {
    let body = s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r");
    format!("\"{body}\"")
}

/// Opens Finder's own Get Info window for each item (macOS may ask once to let the app
/// control Finder).
pub fn finder_info(paths: &[PathBuf]) -> Res<()> {
    let mut lines = vec!["tell application \"Finder\"".to_string(), "activate".to_string()];
    for p in paths {
        lines.push(format!("open information window of (POSIX file {} as alias)", as_quote(&p.to_string_lossy())));
    }
    lines.push("end tell".into());
    osascript(&lines)
}

/// The terminal app's name as `open -a` knows it.
fn terminal_app(app: &str) -> String {
    let a = app.trim();
    if a.is_empty() { "Terminal".into() } else { a.to_string() }
}

fn open_a(app: &str, args: &[&std::ffi::OsStr]) -> Res<()> {
    let st = Command::new("/usr/bin/open").args(args).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("{app} couldn't be opened. Is it installed? (Settings → Terminal app)")) }
}

/// Opens a new terminal window in `dir`, in the app chosen in Settings.
pub fn open_terminal_at(app: &str, dir: &Path) -> Res<()> {
    let app = terminal_app(app);
    let d = dir.as_os_str();
    let os = |s: &'static str| std::ffi::OsStr::new(s);
    let lower = app.to_lowercase();
    if lower.starts_with("iterm") {
        // a new tab whose shell starts in the folder
        let cmd = format!("cd {} && clear", sh_quote(&dir.to_string_lossy()));
        return iterm_run(&cmd);
    }
    let wd = format!("--working-directory={}", dir.to_string_lossy());
    match lower.as_str() {
        "ghostty" => open_a(&app, &[os("-na"), os("Ghostty"), os("--args"), std::ffi::OsStr::new(&wd)]),
        "alacritty" => open_a(&app, &[os("-na"), os("Alacritty"), os("--args"), std::ffi::OsStr::new(&wd)]),
        "kitty" => open_a(&app, &[os("-na"), os("kitty"), os("--args"), os("--directory"), d]),
        "wezterm" => open_a(&app, &[os("-na"), os("WezTerm"), os("--args"), os("start"), os("--cwd"), d]),
        _ => open_a(&app, &[os("-a"), std::ffi::OsStr::new(&app), d]),
    }
}

/// Runs a command in a new iTerm tab of the front window (a new window when iTerm has
/// none, or only minimized ones). Slow when iTerm has to start: call it off the main thread.
fn iterm_run(command: &str) -> Res<()> {
    // the command is typed into a live shell: a control character in a folder name would act
    // as a key press there (Ctrl-C, Return), so such names aren't sent at all
    if command.chars().any(|ch| ch.is_control()) {
        return Err("iTerm couldn't be opened there: the folder's name has control characters (such as a line break) in it.".into());
    }
    let c = as_quote(command);
    osascript(&[
        "set wasRunning to application \"iTerm\" is running".into(),
        "tell application \"iTerm\"".into(),
        "activate".into(),
        // a freshly started iTerm opens (or restores) its own windows: wait for them
        "if not wasRunning then".into(),
        "repeat 20 times".into(),
        "if (count of windows) > 0 then exit repeat".into(),
        "delay 0.1".into(),
        "end repeat".into(),
        "end if".into(),
        "if current window is missing value then".into(),
        "set w to (create window with default profile)".into(),
        format!("tell current session of w to write text {c}"),
        // the window a fresh iTerm opened by itself: use its one tab, not a second one
        "else if (not wasRunning) and (count of tabs of current window) = 1 then".into(),
        format!("tell current session of current window to write text {c}"),
        "else".into(),
        "tell current window to set t to (create tab with default profile)".into(),
        format!("tell current session of t to write text {c}"),
        "end if".into(),
        "end tell".into(),
    ])
    .map_err(|e| format!("iTerm couldn't be opened.\n\n{e}"))
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Opens the terminal app with an SSH session to the server, in the given folder.
/// `host` may be a Host alias from ~/.ssh/config: ssh reads the config itself.
pub fn open_terminal_ssh(app: &str, user: &str, host: &str, port: u16, key: &str, dir: &str) -> Res<()> {
    let mut cmd = String::from("ssh -t");
    if port != 22 && port != 0 {
        cmd += &format!(" -p {port}");
    }
    if !key.trim().is_empty() {
        cmd += &format!(" -i {}", sh_quote(&crate::sftp::shellexpand_home(key.trim())));
    }
    let target = if user.is_empty() { host.to_string() } else { format!("{user}@{host}") };
    let remote = format!("cd {} && exec \"$SHELL\" -l", sh_quote(dir));
    cmd += &format!(" {} {}", sh_quote(&target), sh_quote(&remote));
    let app = terminal_app(app);
    let lower = app.to_lowercase();
    if lower.starts_with("iterm") {
        return iterm_run(&cmd);
    }
    let tmp = std::env::temp_dir().join("FlyExplorer terminal");
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let file = tmp.join(format!("ssh-{}-{}.command", std::process::id(), crate::mac::now_ms()));
    let script = format!("#!/bin/sh\nrm -f {}\nexec {cmd}\n", sh_quote(&file.to_string_lossy()));
    std::fs::write(&file, script).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700));
    let f = file.as_os_str();
    let os = |s: &'static str| std::ffi::OsStr::new(s);
    match lower.as_str() {
        "ghostty" => open_a(&app, &[os("-na"), os("Ghostty"), os("--args"), os("-e"), f]),
        "alacritty" => open_a(&app, &[os("-na"), os("Alacritty"), os("--args"), os("-e"), f]),
        "kitty" => open_a(&app, &[os("-na"), os("kitty"), os("--args"), f]),
        "wezterm" => open_a(&app, &[os("-na"), os("WezTerm"), os("--args"), os("start"), os("--"), f]),
        _ => open_a(&app, &[os("-a"), std::ffi::OsStr::new(&app), f]),
    }
}

pub fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

// ------------------------------------------------------------------ the menu bar

/// Takes the shortcut off the menu bar items with these titles (all menus, nested too).
/// muda can set a shortcut but not remove one, so this does it on the NSMenuItems.
pub fn clear_key_equivalents(titles: &[String]) {
    if titles.is_empty() {
        return;
    }
    unsafe fn walk(menu: Id, titles: &[String], empty: Id, skip: Id) {
        unsafe {
            let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
            let count: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as *const ());
            let at: unsafe extern "C" fn(Id, Sel, isize) -> Id = std::mem::transmute(objc_msgSend as *const ());
            let set: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
            let utf8: unsafe extern "C" fn(Id, Sel) -> *const c_char = std::mem::transmute(objc_msgSend as *const ());
            if menu.is_null() {
                return;
            }
            for i in 0..count(menu, sel("numberOfItems")) {
                let item = at(menu, sel("itemAtIndex:"), i);
                if item.is_null() {
                    continue;
                }
                let sub = send0(item, sel("submenu"));
                if !sub.is_null() {
                    // macOS's Services menu isn't the app's: leave its shortcuts alone
                    if sub != skip {
                        walk(sub, titles, empty, skip);
                    }
                    continue;
                }
                let t = send0(item, sel("title"));
                let p = if t.is_null() { std::ptr::null() } else { utf8(t, sel("UTF8String")) };
                if p.is_null() {
                    continue;
                }
                let title = std::ffi::CStr::from_ptr(p).to_string_lossy();
                if titles.iter().any(|x| *x == title) {
                    set(item, sel("setKeyEquivalent:"), empty);
                }
            }
        }
    }
    let empty = CFString::new("");
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        if !app.is_null() {
            let services = send0(app, sel("servicesMenu"));
            walk(send0(app, sel("mainMenu")), titles, empty.as_concrete_TypeRef() as Id, services);
        }
        objc_autoreleasePoolPop(pool);
    }
}

// ------------------------------------------------------------------ the file clipboard

/// The pasteboard's change count: it goes up whenever anything is copied, here or elsewhere.
pub fn pasteboard_change_count() -> isize {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let count: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as *const ());
        let pb = send0(class("NSPasteboard"), sel("generalPasteboard"));
        let n = count(pb, sel("changeCount"));
        objc_autoreleasePoolPop(pool);
        n
    }
}

/// Puts files on the system clipboard, so Finder (and other apps) can paste them.
/// Returns the new change count.
pub fn pasteboard_write_files(paths: &[PathBuf]) -> isize {
    let urls: Vec<CFURL> = paths.iter().filter_map(|p| file_url(p)).collect();
    let arr = CFArray::from_CFTypes(&urls);
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send1: unsafe extern "C" fn(Id, Sel, Id) -> i8 = std::mem::transmute(objc_msgSend as *const ());
        let pb = send0(class("NSPasteboard"), sel("generalPasteboard"));
        send0(pb, sel("clearContents"));
        send1(pb, sel("writeObjects:"), arr.as_concrete_TypeRef() as Id);
        objc_autoreleasePoolPop(pool);
    }
    pasteboard_change_count()
}

/// Files on the system clipboard (copied in Finder, for example).
pub fn pasteboard_read_files() -> Vec<PathBuf> {
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    let key = CFString::new("NSPasteboardURLReadingFileURLsOnlyKey");
    let opts = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFBoolean::true_value().as_CFType())]);
    let mut out = Vec::new();
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send1: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send2: unsafe extern "C" fn(Id, Sel, Id, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let pb = send0(class("NSPasteboard"), sel("generalPasteboard"));
        let classes = send1(class("NSArray"), sel("arrayWithObject:"), class("NSURL"));
        let res = send2(pb, sel("readObjectsForClasses:options:"), classes, opts.as_concrete_TypeRef() as Id);
        if !res.is_null() {
            let arr: CFArray<CFURL> = CFArray::wrap_under_get_rule(res as CFArrayRef);
            for u in arr.iter() {
                if let Some(p) = u.to_path() {
                    out.push(p);
                }
            }
        }
        objc_autoreleasePoolPop(pool);
    }
    out
}

/// Free space on the disk holding `p`, in bytes.
pub fn free_space(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_bsize as u64)
}

/// The disk an item is on (to tell a move within one disk from a copy to another).
pub fn device_of(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| m.dev())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_on_this_disk_hold_nothing_in_the_cloud() {
        let base = std::env::temp_dir().join(format!("flyexplorer-cloud-check-{}", std::process::id()));
        std::fs::create_dir_all(base.join("a/b")).unwrap();
        std::fs::write(base.join("a/b/c.txt"), "x").unwrap();
        std::fs::write(base.join("d.txt"), "x").unwrap();
        let go = AtomicBool::new(false);
        assert_eq!(holds_cloud_only(&base, 100, &go), Some(false));
        // too many items, or stopped: can't tell
        assert_eq!(holds_cloud_only(&base, 2, &go), None);
        assert_eq!(holds_cloud_only(&base, 100, &AtomicBool::new(true)), None);
        assert_eq!(holds_cloud_only(&base.join("a/b"), 100, &go), Some(false));
        std::fs::create_dir_all(base.join("empty")).unwrap();
        assert_eq!(holds_cloud_only(&base.join("empty"), 100, &AtomicBool::new(true)), None);
        assert_eq!(holds_cloud_only(&base.join("d.txt"), 100, &go), None);
        assert_eq!(holds_cloud_only(&base.join("missing"), 100, &go), None);
        let roots = file_provider_roots();
        assert!(!in_file_provider(&base, &roots, true));
        assert!(roots.iter().all(|root| in_file_provider(&root.join("OneDrive-Test/x"), &roots, false)));
        assert!(!in_file_provider(&base.join("CloudStorage"), &roots, false));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn app_icon_has_pixels() {
        let icon = file_icon(Path::new("/System/Applications/TextEdit.app"), 32.0).expect("an icon");
        assert_eq!((icon.width, icon.height), (32, 32));
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
        // some pixels drawn, some see-through around the shape
        assert!(icon.rgba.chunks_exact(4).any(|px| px[3] == 255));
        assert!(icon.rgba.chunks_exact(4).any(|px| px[3] == 0));
    }

    #[test]
    fn trash_and_tags_round_trip() {
        let dir = std::env::temp_dir().join(format!("flyexplorer-mac-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("tagged.txt");
        std::fs::write(&f, b"x").unwrap();
        assert!(tags(&f).is_empty());
        set_tags(&f, &["Red".into(), "Work".into()]).unwrap();
        assert_eq!(tags(&f), vec!["Red".to_string(), "Work".to_string()]);
        let alias = dir.join("tagged alias");
        make_alias(&f, &alias).unwrap();
        assert!(alias.exists());
        let where_ = trash(&f).unwrap();
        assert!(!f.exists());
        assert!(where_.exists());
        std::fs::rename(&where_, &f).unwrap(); // put it back
        assert!(f.exists());
        // a locked item stays put, and the message carries macOS's own codes
        set_locked(&f, true).unwrap();
        assert!(is_locked(&f));
        let refused = trash(&f).unwrap_err();
        assert!(refused.contains("NSCocoaErrorDomain 513"), "{refused}");
        assert!(f.exists());
        set_locked(&f, false).unwrap();
        assert!(!is_locked(&f));
        // locking leaves the item's other flags (here: hidden) as they were
        let hidden = |p: &Path| {
            use std::os::macos::fs::MetadataExt;
            std::fs::symlink_metadata(p).unwrap().st_flags() & 0x8000 != 0
        };
        let c_path = CString::new(f.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::lchflags(c_path.as_ptr(), 0x8000) }, 0);
        set_locked(&f, true).unwrap();
        set_locked(&f, false).unwrap();
        assert!(hidden(&f) && !is_locked(&f));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks the item's File Provider to drop its local copy; false until it has uploaded it.
    fn evict(p: &Path) -> bool {
        let url = file_url(p).unwrap();
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
            let send_evict: unsafe extern "C" fn(Id, Sel, Id, *mut Id) -> i8 = std::mem::transmute(objc_msgSend as *const ());
            let fm = send0(class("NSFileManager"), sel("defaultManager"));
            let mut err: Id = std::ptr::null_mut();
            let evicted = send_evict(fm, sel("evictUbiquitousItemAtURL:error:"), url.as_concrete_TypeRef() as Id, &mut err) != 0;
            objc_autoreleasePoolPop(pool);
            evicted
        }
    }

    /// Needs a OneDrive (or other File Provider) folder: run with
    /// `FLYEXPLORER_CLOUD_DIR=<folder> cargo test cloud_only -- --ignored`.
    /// It makes and trashes its own items there, then takes them out of the Trash.
    #[test]
    #[ignore]
    fn cloud_only_items_are_downloaded_then_trashed() {
        let cloud = PathBuf::from(std::env::var("FLYEXPLORER_CLOUD_DIR").expect("FLYEXPLORER_CLOUD_DIR"));
        let file = cloud.join(format!("zz_flyexplorer_cloud_test_{}.txt", std::process::id()));
        let folder = cloud.join(format!("zz_flyexplorer_cloud_test_{}", std::process::id()));
        std::fs::write(&file, b"cloud file").unwrap();
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub/inner.txt"), b"inner").unwrap();
        // wait for the upload, then make both cloud-only
        let started = std::time::Instant::now();
        while !(evict(&file) && evict(&folder.join("sub/inner.txt"))) {
            assert!(started.elapsed().as_secs() < 120, "the File Provider didn't upload the test items");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        // the listing marks them cloud-only, without downloading them
        let cloud_only = |dir: &Path, name: &str| crate::vfs::list_local(dir).unwrap().into_iter().find(|e| e.name == name).map(|e| e.not_downloaded);
        assert_eq!(cloud_only(&cloud, &file_name_of(&file)), Some(true));
        assert_eq!(cloud_only(&folder.join("sub"), "inner.txt"), Some(true));
        assert!(is_dataless(&std::fs::symlink_metadata(&file).unwrap()), "listing downloaded nothing");
        // the folder holding it shows the cloud too
        assert!(in_file_provider(&std::fs::canonicalize(&folder).unwrap(), &file_provider_roots(), true));
        assert_eq!(holds_cloud_only(&folder, 1000, &AtomicBool::new(false)), Some(true));
        let mut cloud = CloudOnly::default();
        find_cloud_only(&folder, &mut |_, _| Ok(()), &mut cloud).unwrap();
        assert_eq!(cloud.files.len(), 1, "the file in the test folder is cloud-only");
        let mut downloaded = Vec::new();
        let mut note = |p: &Path, visit: Visit| {
            if let Visit::Download(_) = visit {
                downloaded.push(file_name_of(p));
            }
            Ok(())
        };
        let file_in_trash = trash_with(&file, &mut note).unwrap();
        let folder_in_trash = trash_with(&folder, &mut note).unwrap();
        assert!(!file.exists() && !folder.exists());
        assert_eq!(std::fs::read_to_string(&file_in_trash).unwrap(), "cloud file");
        assert_eq!(std::fs::read_to_string(folder_in_trash.join("sub/inner.txt")).unwrap(), "inner");
        assert!(downloaded.len() == 2, "downloaded {downloaded:?}");
        std::fs::remove_file(&file_in_trash).unwrap();
        std::fs::remove_dir_all(&folder_in_trash).unwrap();
    }
}

// ------------------------------------------------------------------ back / forward & drag events from AppKit

static NAV_BACK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static NAV_FORWARD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static LAST_DRAG_EVENT: std::sync::Mutex<usize> = std::sync::Mutex::new(0);

/// Watches the app's events for the mouse's back and forward buttons (buttons 4 and 5),
/// swipe gestures, and left-mouse-dragged events (used to initiate native macOS drag-out
/// sessions). Call once, on the main thread.
pub fn watch_navigation(ctx: egui::Context) {
    const LEFT_MOUSE_DRAGGED: u64 = 6;
    const SWIPE: u64 = 31;
    const OTHER_DOWN: u64 = 25;
    let debug = std::env::var_os("FLYEXPLORER_DEBUG_INPUT").is_some();
    let handler = block2::RcBlock::new(move |event: *mut c_void| -> *mut c_void {
        if event.is_null() {
            return event;
        }
        unsafe {
            let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
            let release: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(objc_msgSend as *const ());
            let kind: unsafe extern "C" fn(Id, Sel) -> u64 = std::mem::transmute(objc_msgSend as *const ());
            let num: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as *const ());
            let float: unsafe extern "C" fn(Id, Sel) -> f64 = std::mem::transmute(objc_msgSend as *const ());
            let t = kind(event, sel("type"));
            if t == LEFT_MOUSE_DRAGGED {
                if let Ok(mut guard) = LAST_DRAG_EVENT.lock() {
                    if *guard != 0 {
                        release(*guard as Id, sel("release"));
                    }
                    send0(event, sel("retain"));
                    *guard = event as usize;
                }
                return event;
            }
            let mut hit = None;
            if t == OTHER_DOWN {
                let b = num(event, sel("buttonNumber"));
                if debug {
                    eprintln!("input: other mouse button {b}");
                }
                hit = match b {
                    3 => Some(true),
                    4 => Some(false),
                    _ => None,
                };
            } else if t == SWIPE {
                let dx = float(event, sel("deltaX"));
                if debug {
                    eprintln!("input: swipe deltaX {dx}");
                }
                // a swipe to the right goes back, as in Finder and Safari
                if dx > 0.0 {
                    hit = Some(true);
                } else if dx < 0.0 {
                    hit = Some(false);
                }
            }
            match hit {
                Some(true) => {
                    NAV_BACK.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ctx.request_repaint();
                }
                Some(false) => {
                    NAV_FORWARD.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ctx.request_repaint();
                }
                None => {}
            }
        }
        event
    });
    unsafe {
        let add: unsafe extern "C" fn(Id, Sel, u64, *const c_void) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let mask: u64 = (1 << LEFT_MOUSE_DRAGGED) | (1 << SWIPE) | (1 << OTHER_DOWN);
        let block: &block2::Block<dyn Fn(*mut c_void) -> *mut c_void> = &handler;
        let _monitor = add(class("NSEvent"), sel("addLocalMonitorForEventsMatchingMask:handler:"), mask, block as *const _ as *const c_void);
    }
    // the monitor keeps a copy of the block; this one can stay too
    std::mem::forget(handler);
}

/// How many back and forward presses came in since the last call.
pub fn take_nav() -> (u32, u32) {
    (NAV_BACK.swap(0, std::sync::atomic::Ordering::SeqCst), NAV_FORWARD.swap(0, std::sync::atomic::Ordering::SeqCst))
}

// ------------------------------------------------------------------ native macOS drag-out

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    w: f64,
    h: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

static DRAG_CLASSES: std::sync::Once = std::sync::Once::new();

unsafe extern "C" fn drag_source_mask(_this: Id, _sel: Sel, _session: Id, context: isize) -> usize {
    if context == 0 { 1 } else { usize::MAX } // NSDragOperationCopy outside app
}

unsafe extern "C" fn drag_source_ended(_this: Id, _sel: Sel, _session: Id, _pt: NSPoint, _op: usize) {}

fn ensure_drag_classes() {
    DRAG_CLASSES.call_once(|| unsafe {
        let obj_cls = class("NSObject");
        let src = objc_allocateClassPair(obj_cls, c"FlyDragSource".as_ptr(), 0);
        if !src.is_null() {
            class_addMethod(src, sel("draggingSession:sourceOperationMaskForDraggingContext:"), drag_source_mask as *const c_void, c"Q@:@q".as_ptr());
            class_addMethod(src, sel("draggingSession:endedAtPoint:operation:"), drag_source_ended as *const c_void, c"v@:@{CGPoint=dd}Q".as_ptr());
            objc_registerClassPair(src);
        }
    });
}

/// Returns the `contentView` (`NSView*`) of the current macOS key window, if any.
pub fn window_ns_view_for_key() -> Option<*mut c_void> {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        let win = if app.is_null() { std::ptr::null_mut() } else { send0(app, sel("keyWindow")) };
        let cv = if win.is_null() { std::ptr::null_mut() } else { send0(win, sel("contentView")) };
        objc_autoreleasePoolPop(pool);
        if cv.is_null() { None } else { Some(cv) }
    }
}

/// Starts a native macOS AppKit drag session (`NSDraggingSession`) carrying file URLs, so
/// the items can be dropped onto Finder or any other app. Takes (path, is folder) pairs of
/// files on this Mac: remote items are downloaded first (see `dragout`), since most apps
/// (Chrome, Electron apps...) ignore file promises.
pub fn start_external_drag(ns_view: *mut c_void, items: Vec<(PathBuf, bool)>) -> bool {
    if ns_view.is_null() || items.is_empty() {
        return false;
    }
    let event = match LAST_DRAG_EVENT.lock() {
        Ok(g) if *g != 0 => *g as Id,
        _ => return false,
    };
    ensure_drag_classes();
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send1: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send1_void: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        let set_size: unsafe extern "C" fn(Id, Sel, NSSize) = std::mem::transmute(objc_msgSend as *const ());
        let set_frame: unsafe extern "C" fn(Id, Sel, NSRect, Id) = std::mem::transmute(objc_msgSend as *const ());
        let pt_fn: unsafe extern "C" fn(Id, Sel) -> NSPoint = std::mem::transmute(objc_msgSend as *const ());
        let conv_pt: unsafe extern "C" fn(Id, Sel, NSPoint, Id) -> NSPoint = std::mem::transmute(objc_msgSend as *const ());
        let begin_drag: unsafe extern "C" fn(Id, Sel, Id, Id, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());

        let ev_win = send0(event, sel("window"));
        let ev_view = if ev_win.is_null() { std::ptr::null_mut() } else { send0(ev_win, sel("contentView")) };
        let target_view = if ev_view.is_null() { ns_view } else { ev_view };

        let win_pt = pt_fn(event, sel("locationInWindow"));
        let view_pt = conv_pt(target_view, sel("convertPoint:fromView:"), win_pt, std::ptr::null_mut());
        let ws = send0(class("NSWorkspace"), sel("sharedWorkspace"));
        let arr = send0(send0(send0(class("NSMutableArray"), sel("alloc")), sel("init")), sel("autorelease"));

        for (idx, it) in items.into_iter().enumerate() {
            let offset = (idx as f64) * 3.0;
            let frame = NSRect { x: view_pt.x - 16.0 + offset, y: view_pt.y - 16.0 - offset, w: 32.0, h: 32.0 };
            let (path, is_dir) = it;
            let Some(url) = CFURL::from_path(&path, is_dir) else { continue };
            let writer = send0(send0(url.as_concrete_TypeRef() as Id, sel("retain")), sel("autorelease"));
            let pstr = CFString::new(&path.to_string_lossy());
            let icon = send1(ws, sel("iconForFile:"), pstr.as_concrete_TypeRef() as Id);
            if writer.is_null() {
                continue;
            }
            if !icon.is_null() {
                set_size(icon, sel("setSize:"), NSSize { w: 32.0, h: 32.0 });
            }
            let drag_item = send1(send0(class("NSDraggingItem"), sel("alloc")), sel("initWithPasteboardWriter:"), writer);
            if !drag_item.is_null() {
                set_frame(drag_item, sel("setDraggingFrame:contents:"), frame, icon);
                send1_void(arr, sel("addObject:"), send0(drag_item, sel("autorelease")));
            }
        }

        let count_fn: unsafe extern "C" fn(Id, Sel) -> usize = std::mem::transmute(objc_msgSend as *const ());
        let ok = if count_fn(arr, sel("count")) > 0 {
            let src_cls = class("FlyDragSource");
            let src = send0(send0(send0(src_cls, sel("alloc")), sel("init")), sel("autorelease"));
            let session = begin_drag(target_view, sel("beginDraggingSessionWithItems:event:source:"), arr, event, src);
            !session.is_null()
        } else {
            false
        };
        objc_autoreleasePoolPop(pool);
        ok
    }
}

// ------------------------------------------------------------------ Dock reopen (when all windows closed)

static REOPEN_APP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static REOPEN_CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
static REOPEN_INIT: std::sync::Once = std::sync::Once::new();

unsafe extern "C" fn handle_reopen(_this: Id, _sel: Sel, _app: Id, has_visible: i8) -> i8 {
    if has_visible == 0 {
        REOPEN_APP.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(ctx) = REOPEN_CTX.get() {
            ctx.request_repaint();
        }
    }
    0
}

/// Registers `applicationShouldHandleReopen:hasVisibleWindows:` on `NSApp`'s delegate
/// so clicking the Dock icon while all windows are closed restores the last closed window.
pub fn watch_reopen(ctx: egui::Context) {
    let _ = REOPEN_CTX.set(ctx);
    REOPEN_INIT.call_once(|| unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        let delegate = if app.is_null() { std::ptr::null_mut() } else { send0(app, sel("delegate")) };
        if !delegate.is_null() {
            let cls = object_getClass(delegate);
            if !cls.is_null() {
                class_addMethod(
                    cls,
                    sel("applicationShouldHandleReopen:hasVisibleWindows:"),
                    handle_reopen as *const c_void,
                    c"c@:@c".as_ptr(),
                );
            }
        }
        objc_autoreleasePoolPop(pool);
    });
}

pub fn take_reopen() -> bool {
    REOPEN_APP.swap(false, std::sync::atomic::Ordering::SeqCst)
}

// ------------------------------------------------------------------ folders macOS asks us to open

/// Folders and files from `open -a FlyExplorer <path>`, the Dock icon or Finder's Open With.
static OPEN_REQUESTS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
static OPEN_INIT: std::sync::Once = std::sync::Once::new();

unsafe extern "C" fn handle_open_urls(_this: Id, _sel: Sel, _app: Id, urls: Id) {
    if urls.is_null() {
        return;
    }
    unsafe {
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let count_fn: unsafe extern "C" fn(Id, Sel) -> usize = std::mem::transmute(objc_msgSend as *const ());
        let item_at: unsafe extern "C" fn(Id, Sel, usize) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let utf8: unsafe extern "C" fn(Id, Sel) -> *const c_char = std::mem::transmute(objc_msgSend as *const ());
        let is_file_url: unsafe extern "C" fn(Id, Sel) -> i8 = std::mem::transmute(objc_msgSend as *const ());
        let mut paths = Vec::new();
        for i in 0..count_fn(urls, sel("count")) {
            let url = item_at(urls, sel("objectAtIndex:"), i);
            // only files and folders on this Mac, not web or mail links
            if url.is_null() || is_file_url(url, sel("isFileURL")) == 0 {
                continue;
            }
            let path = send0(url, sel("path"));
            let text = if path.is_null() { std::ptr::null() } else { utf8(path, sel("UTF8String")) };
            if !text.is_null() {
                paths.push(PathBuf::from(std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned()));
            }
        }
        if paths.is_empty() {
            return;
        }
        OPEN_REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).extend(paths);
    }
    if let Some(ctx) = REOPEN_CTX.get() {
        ctx.request_repaint();
    }
}

/// Lets macOS hand the app folders to open (without it, AppKit answers with a "can't open
/// files in the folder format" alert). Call it before the event loop is built: macOS sends a
/// launch's folders before `applicationDidFinishLaunching:`, so the handler goes onto winit's
/// app delegate when the app posts `NSApplicationWillFinishLaunchingNotification`.
pub fn watch_open_requests() {
    OPEN_INIT.call_once(|| unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let add_observer: unsafe extern "C" fn(Id, Sel, Id, Id, Id, *const c_void) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let handler = block2::RcBlock::new(move |_note: Id| {
            let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
            let app = send0(class("NSApplication"), sel("sharedApplication"));
            let delegate = if app.is_null() { std::ptr::null_mut() } else { send0(app, sel("delegate")) };
            if !delegate.is_null() {
                let cls = object_getClass(delegate);
                if !cls.is_null() {
                    class_addMethod(cls, sel("application:openURLs:"), handle_open_urls as *const c_void, c"v@:@@".as_ptr());
                }
            }
        });
        let center = send0(class("NSNotificationCenter"), sel("defaultCenter"));
        let name = CFString::new("NSApplicationWillFinishLaunchingNotification");
        let block: &block2::Block<dyn Fn(Id)> = &handler;
        // the center copies the block and keeps it; the observer is never removed
        add_observer(
            center,
            sel("addObserverForName:object:queue:usingBlock:"),
            name.as_concrete_TypeRef() as Id,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            block as *const _ as *const c_void,
        );
        objc_autoreleasePoolPop(pool);
    });
}

/// Folders and files macOS asked the app to open since the last call.
pub fn take_open_requests() -> Vec<PathBuf> {
    std::mem::take(&mut *OPEN_REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// Brings the app to the foreground on macOS (e.g. after reopening a hidden window).
pub fn activate_app() {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let set_bool: unsafe extern "C" fn(Id, Sel, i8) = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        if !app.is_null() {
            set_bool(app, sel("activateIgnoringOtherApps:"), 1);
        }
        objc_autoreleasePoolPop(pool);
    }
}

// ------------------------------------------------------------------ Liquid Glass backdrop

static GLASS_VIEWS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, usize>>> = std::sync::OnceLock::new();

fn glass_map() -> &'static std::sync::Mutex<std::collections::HashMap<usize, usize>> {
    GLASS_VIEWS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Whether macOS Reduce Transparency is turned on in Accessibility settings.
pub fn reduce_transparency() -> bool {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let get_bool: unsafe extern "C" fn(Id, Sel) -> i8 = std::mem::transmute(objc_msgSend as *const ());
        let ws = send0(class("NSWorkspace"), sel("sharedWorkspace"));
        let res = !ws.is_null() && get_bool(ws, sel("accessibilityDisplayShouldReduceTransparency")) != 0;
        objc_autoreleasePoolPop(pool);
        res
    }
}

unsafe fn set_layers_opaque(view: Id, opaque: i8) {
    unsafe {
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let set_bool: unsafe extern "C" fn(Id, Sel, i8) = std::mem::transmute(objc_msgSend as *const ());
        let count: unsafe extern "C" fn(Id, Sel) -> usize = std::mem::transmute(objc_msgSend as *const ());
        let at: unsafe extern "C" fn(Id, Sel, usize) -> Id = std::mem::transmute(objc_msgSend as *const ());
        if view.is_null() {
            return;
        }
        let layer = send0(view, sel("layer"));
        if !layer.is_null() {
            set_bool(layer, sel("setOpaque:"), opaque);
        }
        let subviews = send0(view, sel("subviews"));
        if !subviews.is_null() {
            for i in 0..count(subviews, sel("count")) {
                let sub = at(subviews, sel("objectAtIndex:"), i);
                if !sub.is_null() {
                    let sub_layer = send0(sub, sel("layer"));
                    if !sub_layer.is_null() {
                        set_bool(sub_layer, sel("setOpaque:"), opaque);
                    }
                }
            }
        }
    }
}

/// Attaches (or toggles) a native macOS Liquid Glass backdrop (`NSGlassEffectView` on
/// macOS 26+, `NSVisualEffectView` fallback on earlier macOS) behind `ns_view`.
/// Returns `true` when translucency is active.
pub fn apply_liquid_glass(ns_view: *mut c_void, enabled: bool) -> bool {
    if ns_view.is_null() {
        return false;
    }
    let active = enabled && !reduce_transparency();
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let set_bool: unsafe extern "C" fn(Id, Sel, i8) = std::mem::transmute(objc_msgSend as *const ());
        let set_id: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        let set_isize: unsafe extern "C" fn(Id, Sel, isize) = std::mem::transmute(objc_msgSend as *const ());
        let set_usize: unsafe extern "C" fn(Id, Sel, usize) = std::mem::transmute(objc_msgSend as *const ());
        let init_rect: unsafe extern "C" fn(Id, Sel, NSRect) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let get_rect: unsafe extern "C" fn(Id, Sel) -> NSRect = std::mem::transmute(objc_msgSend as *const ());
        let add_sub: unsafe extern "C" fn(Id, Sel, Id, isize, Id) = std::mem::transmute(objc_msgSend as *const ());

        let window = send0(ns_view, sel("window"));
        let superview = send0(ns_view, sel("superview"));

        let mut glass = glass_map()
            .lock()
            .ok()
            .and_then(|m| m.get(&(ns_view as usize)).copied())
            .unwrap_or(0) as Id;

        if active {
            if !window.is_null() {
                set_bool(window, sel("setOpaque:"), 0);
                let clear = send0(class("NSColor"), sel("clearColor"));
                set_id(window, sel("setBackgroundColor:"), clear);
            }
            set_bool(ns_view, sel("setWantsLayer:"), 1);
            set_layers_opaque(ns_view, 0);

            if !glass.is_null() && send0(glass, sel("superview")) != superview {
                glass = std::ptr::null_mut();
            }
            if glass.is_null() && !superview.is_null() {
                let bounds = get_rect(superview, sel("bounds"));
                let glass_cls = class("NSGlassEffectView");
                if !glass_cls.is_null() {
                    let alloc = send0(glass_cls, sel("alloc"));
                    glass = init_rect(alloc, sel("initWithFrame:"), bounds);
                    if !glass.is_null() {
                        set_isize(glass, sel("setStyle:"), 0);
                    }
                } else {
                    let vev_cls = class("NSVisualEffectView");
                    if !vev_cls.is_null() {
                        let alloc = send0(vev_cls, sel("alloc"));
                        glass = init_rect(alloc, sel("initWithFrame:"), bounds);
                        if !glass.is_null() {
                            set_isize(glass, sel("setBlendingMode:"), 0); // NSVisualEffectBlendingModeBehindWindow
                            set_isize(glass, sel("setMaterial:"), 7); // NSVisualEffectMaterialSidebar
                            set_isize(glass, sel("setState:"), 0); // NSVisualEffectStateFollowsWindowActiveState
                        }
                    }
                }
                if !glass.is_null() {
                    set_usize(glass, sel("setAutoresizingMask:"), 18); // WidthSizable | HeightSizable
                    add_sub(superview, sel("addSubview:positioned:relativeTo:"), glass, -1, ns_view); // NSWindowBelow
                    if let Ok(mut m) = glass_map().lock() {
                        m.insert(ns_view as usize, glass as usize);
                    }
                }
            }
            if !glass.is_null() {
                set_bool(glass, sel("setHidden:"), 0);
            }
        } else {
            if !glass.is_null() {
                set_bool(glass, sel("setHidden:"), 1);
            }
            if !window.is_null() {
                set_bool(window, sel("setOpaque:"), 1);
                let bg = send0(class("NSColor"), sel("windowBackgroundColor"));
                set_id(window, sel("setBackgroundColor:"), bg);
            }
            set_layers_opaque(ns_view, 1);
        }
        objc_autoreleasePoolPop(pool);
    }
    active
}

/// Applies Liquid Glass across all visible `WinitView` windows in the application.
pub fn apply_liquid_glass_all(enabled: bool) -> bool {
    let mut views: Vec<Id> = Vec::new();
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let get_bool: unsafe extern "C" fn(Id, Sel) -> i8 = std::mem::transmute(objc_msgSend as *const ());
        let count: unsafe extern "C" fn(Id, Sel) -> usize = std::mem::transmute(objc_msgSend as *const ());
        let at: unsafe extern "C" fn(Id, Sel, usize) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        let wins = if app.is_null() { std::ptr::null_mut() } else { send0(app, sel("windows")) };
        if !wins.is_null() {
            for i in 0..count(wins, sel("count")) {
                let win = at(wins, sel("objectAtIndex:"), i);
                if win.is_null() || get_bool(win, sel("isVisible")) == 0 {
                    continue;
                }
                let cv = send0(win, sel("contentView"));
                if cv.is_null() {
                    continue;
                }
                let cls_name = std::ffi::CStr::from_ptr(class_getName(object_getClass(cv))).to_string_lossy();
                if cls_name == "WinitView" {
                    views.push(cv);
                }
            }
        }
        objc_autoreleasePoolPop(pool);
    }
    let mut any = enabled && !reduce_transparency();
    for cv in views {
        any = apply_liquid_glass(cv, enabled);
    }
    any
}

/// Sets the macOS window appearance (`NSAppearanceNameDarkAqua` or `NSAppearanceNameAqua`).
pub fn apply_appearance(ns_view: *mut c_void, dark: bool) {
    if ns_view.is_null() {
        return;
    }
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send1: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let set_id: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
        let win = send0(ns_view, sel("window"));
        if !win.is_null() {
            let name = CFString::new(if dark { "NSAppearanceNameDarkAqua" } else { "NSAppearanceNameAqua" });
            let app_cls = class("NSAppearance");
            let appearance = if app_cls.is_null() {
                std::ptr::null_mut()
            } else {
                send1(app_cls, sel("appearanceNamed:"), name.as_concrete_TypeRef() as Id)
            };
            if !appearance.is_null() {
                set_id(win, sel("setAppearance:"), appearance);
            }
        }
        objc_autoreleasePoolPop(pool);
    }
}

/// Applies light/dark macOS appearance to all `WinitView` windows in the application.
pub fn apply_appearance_all(dark: bool) {
    let mut views: Vec<Id> = Vec::new();
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let count: unsafe extern "C" fn(Id, Sel) -> usize = std::mem::transmute(objc_msgSend as *const ());
        let at: unsafe extern "C" fn(Id, Sel, usize) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let app = send0(class("NSApplication"), sel("sharedApplication"));
        let wins = if app.is_null() { std::ptr::null_mut() } else { send0(app, sel("windows")) };
        if !wins.is_null() {
            for i in 0..count(wins, sel("count")) {
                let win = at(wins, sel("objectAtIndex:"), i);
                if win.is_null() {
                    continue;
                }
                let cv = send0(win, sel("contentView"));
                if cv.is_null() {
                    continue;
                }
                let cls_name = std::ffi::CStr::from_ptr(class_getName(object_getClass(cv))).to_string_lossy();
                if cls_name == "WinitView" {
                    views.push(cv);
                }
            }
        }
        objc_autoreleasePoolPop(pool);
    }
    for cv in views {
        apply_appearance(cv, dark);
    }
}

// ------------------------------------------------------------------ Quick Look thumbnails

#[link(name = "QuickLookThumbnailing", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: CFStringRef;
    fn CGImageGetWidth(img: *mut c_void) -> usize;
    fn CGImageGetHeight(img: *mut c_void) -> usize;
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> *mut c_void;
    fn CGColorSpaceRelease(cs: *mut c_void);
    fn CGBitmapContextCreate(data: *mut c_void, w: usize, h: usize, bits: usize, row_bytes: usize, cs: *mut c_void, info: u32) -> *mut c_void;
    fn CGContextDrawImage(c: *mut c_void, rect: CGRect, img: *mut c_void);
    fn CGContextRelease(c: *mut c_void);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

/// A thumbnail's pixels: RGBA, not premultiplied, top row first.
pub struct Thumb {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Copies a CGImage's pixels out as sRGB RGBA, scaled down to at most `max_px` on its long side.
unsafe fn cg_image_pixels(img: *mut c_void, max_px: f64) -> Option<Thumb> {
    if img.is_null() {
        return None;
    }
    let (iw, ih) = unsafe { (CGImageGetWidth(img), CGImageGetHeight(img)) };
    if iw == 0 || ih == 0 {
        return None;
    }
    let scale = (max_px / iw.max(ih) as f64).min(1.0);
    let w = ((iw as f64 * scale).round() as usize).max(1);
    let h = ((ih as f64 * scale).round() as usize).max(1);
    let mut rgba = vec![0u8; w * h * 4];
    unsafe {
        let cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if cs.is_null() {
            return None;
        }
        // premultiplied alpha last, bytes in R G B A order
        const PREMULTIPLIED_LAST: u32 = 1;
        const BYTE_ORDER_32_BIG: u32 = 4 << 12;
        let ctx = CGBitmapContextCreate(rgba.as_mut_ptr() as *mut c_void, w, h, 8, w * 4, cs, PREMULTIPLIED_LAST | BYTE_ORDER_32_BIG);
        CGColorSpaceRelease(cs);
        if ctx.is_null() {
            return None;
        }
        CGContextDrawImage(ctx, CGRect { x: 0.0, y: 0.0, width: w as f64, height: h as f64 }, img);
        CGContextRelease(ctx);
    }
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    Some(Thumb { width: w, height: h, rgba })
}

/// The icon Finder shows for a file or app bundle, at most `px` pixels on its long side.
/// NSWorkspace is thread-safe, so any thread will do.
pub fn file_icon(path: &Path, px: f64) -> Option<Thumb> {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send0: unsafe extern "C" fn(Id, Sel) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let send1: unsafe extern "C" fn(Id, Sel, Id) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let cg_image: unsafe extern "C" fn(Id, Sel, *mut CGRect, Id, Id) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        let ws = send0(class("NSWorkspace"), sel("sharedWorkspace"));
        let path_str = CFString::new(&path.to_string_lossy());
        let icon = if ws.is_null() { std::ptr::null_mut() } else { send1(ws, sel("iconForFile:"), path_str.as_concrete_TypeRef() as Id) };
        let out = if icon.is_null() {
            None
        } else {
            // asks for the representation that best fits px × px; the CGImage lives in the pool
            let mut rect = CGRect { x: 0.0, y: 0.0, width: px, height: px };
            let img = cg_image(icon, sel("CGImageForProposedRect:context:hints:"), &mut rect, std::ptr::null_mut(), std::ptr::null_mut());
            cg_image_pixels(img, px)
        };
        objc_autoreleasePoolPop(pool);
        out
    }
}

/// Asks Quick Look for a thumbnail of a file on this Mac, at most `max_px` pixels on its long
/// side, the way Finder makes them. Ok(None) when Quick Look has no thumbnail for the file
/// (only a generic icon); Err when it gave no answer within `timeout` (worth trying later).
/// Blocks; call it off the main thread.
pub fn thumbnail(path: &Path, max_px: f64, timeout: std::time::Duration) -> Result<Option<Thumb>, String> {
    let url = CFURL::from_path(path, false).ok_or("bad path")?;
    // SyncSender: the block may be called on any thread
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<Option<Thumb>, String>>(1);
    let send0: unsafe extern "C" fn(Id, Sel) -> Id = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let handler = block2::RcBlock::new(move |rep: Id, err: Id| {
        let t = unsafe {
            let pool = objc_autoreleasePoolPush();
            let t = if !rep.is_null() {
                // the CGImage belongs to the representation, which lives through this call
                let img = send0(rep, sel("CGImage"));
                cg_image_pixels(img, max_px).map(Some).ok_or_else(|| "could not read the thumbnail".to_string())
            } else if err.is_null() {
                Ok(None)
            } else {
                let code: unsafe extern "C" fn(Id, Sel) -> isize = std::mem::transmute(objc_msgSend as *const ());
                // QLThumbnailErrorGenerationFailed: Quick Look can't make one for this file.
                // Anything else (cancelled, iCloud, read errors) may pass.
                const GENERATION_FAILED: isize = 0;
                if code(err, sel("code")) == GENERATION_FAILED { Ok(None) } else { Err("Quick Look failed".to_string()) }
            };
            objc_autoreleasePoolPop(pool);
            t
        };
        let _ = tx.try_send(t);
    });
    let send1: unsafe extern "C" fn(Id, Sel, Id) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    let (generator, req) = unsafe {
        let req_class = class("QLThumbnailGenerationRequest");
        let gen_class = class("QLThumbnailGenerator");
        if req_class.is_null() || gen_class.is_null() {
            return Err("Quick Look thumbnails are not available".into());
        }
        let pool = objc_autoreleasePoolPush();
        let generator = send0(gen_class, sel("sharedGenerator"));
        // QLThumbnailGenerationRequestRepresentationTypeThumbnail: a real preview, never a
        // generic icon (the caller draws its own icon then)
        const THUMBNAIL: u64 = 1 << 2;
        let init: unsafe extern "C" fn(Id, Sel, Id, CGSize, f64, u64) -> Id = std::mem::transmute(objc_msgSend as *const ());
        let req = init(
            send0(req_class, sel("alloc")),
            sel("initWithFileAtURL:size:scale:representationTypes:"),
            url.as_concrete_TypeRef() as Id,
            CGSize { width: max_px, height: max_px },
            1.0,
            THUMBNAIL,
        );
        if generator.is_null() || req.is_null() {
            if !req.is_null() {
                let release: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(objc_msgSend as *const ());
                release(req, sel("release"));
            }
            objc_autoreleasePoolPop(pool);
            return Err("Quick Look could not start".into());
        }
        // sharedGenerator is a singleton; keep it past the pool anyway
        let _ = send0(generator, sel("retain"));
        let block: &block2::Block<dyn Fn(Id, Id)> = &handler;
        // the generator copies the block and keeps it until it calls it
        let generate: unsafe extern "C" fn(Id, Sel, Id, *const c_void) = std::mem::transmute(objc_msgSend as *const ());
        generate(generator, sel("generateBestRepresentationForRequest:completionHandler:"), req, block as *const _ as *const c_void);
        objc_autoreleasePoolPop(pool);
        (generator, req)
    };
    let answer = rx.recv_timeout(timeout);
    unsafe {
        let pool = objc_autoreleasePoolPush();
        if answer.is_err() {
            send1(generator, sel("cancelRequest:"), req);
        }
        let release: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(objc_msgSend as *const ());
        release(req, sel("release"));
        release(generator, sel("release"));
        objc_autoreleasePoolPop(pool);
    }
    drop(handler);
    answer.map_err(|_| "Quick Look took too long".to_string())?
}
