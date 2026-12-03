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
use std::process::{Child, Command, Stdio};

// ------------------------------------------------------------------ Objective-C, just enough

type Id = *mut c_void;
type Sel = *mut c_void;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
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

/// Moves an item to the Trash the way Finder does. Returns where it ended up.
pub fn trash(p: &Path) -> Res<PathBuf> {
    let url = file_url(p).ok_or_else(|| format!("Bad path {}", p.display()))?;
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
        let result = if ok != 0 && !out.is_null() {
            let u = CFURL::wrap_under_get_rule(out as CFURLRef);
            u.to_path().ok_or_else(|| "The Trash gave back no path".to_string())
        } else if !err.is_null() {
            let desc = send0(err, sel("localizedDescription"));
            let s = if desc.is_null() {
                "unknown error".to_string()
            } else {
                CFString::wrap_under_get_rule(desc as CFStringRef).to_string()
            };
            Err(s)
        } else {
            Err("The item couldn't be moved to the Trash".into())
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

// ------------------------------------------------------------------ Quick Look, Finder, Terminal

/// Shows macOS's own Quick Look preview of the files. Returns the preview process.
pub fn quick_look(files: &[PathBuf]) -> Res<Child> {
    Command::new("/usr/bin/qlmanage")
        .arg("-p")
        .args(files)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())
}

pub fn reveal_in_finder(p: &Path) -> Res<()> {
    Command::new("/usr/bin/open").arg("-R").arg(p).status().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn open_terminal_at(dir: &Path) -> Res<()> {
    let st = Command::new("/usr/bin/open").args(["-a", "Terminal"]).arg(dir).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err("Terminal couldn't be opened".into()) }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Opens Terminal with an SSH session to the server, in the given folder.
pub fn open_terminal_ssh(user: &str, host: &str, port: u16, key: &str, dir: &str) -> Res<()> {
    let tmp = std::env::temp_dir().join("FlyExplorer terminal");
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let file = tmp.join(format!("ssh-{}.command", std::process::id()));
    let mut cmd = String::from("ssh -t");
    if port != 22 {
        cmd += &format!(" -p {port}");
    }
    if !key.trim().is_empty() {
        cmd += &format!(" -i {}", sh_quote(&crate::sftp::shellexpand_home(key.trim())));
    }
    let target = if user.is_empty() { host.to_string() } else { format!("{user}@{host}") };
    let remote = format!("cd {} && exec \"$SHELL\" -l", sh_quote(dir));
    cmd += &format!(" {} {}", sh_quote(&target), sh_quote(&remote));
    let script = format!("#!/bin/sh\nrm -f {}\nexec {cmd}\n", sh_quote(&file.to_string_lossy()));
    std::fs::write(&file, script).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700));
    let st = Command::new("/usr/bin/open").args(["-a", "Terminal"]).arg(&file).status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err("Terminal couldn't be opened".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
