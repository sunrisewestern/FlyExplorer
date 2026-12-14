//! The disks and network shares mounted on this Mac, for the sidebar's Locations, and
//! ejecting them.

use crate::vfs::Res;
use std::ffi::CStr;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

/// Where a mounted network share comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub host: String,
    /// The share's name on the server (an NFS export's path, empty when unknown).
    pub share: String,
    /// The address as a person would type it, e.g. "smb://nas.local/Projects".
    pub address: String,
    smb: bool,
}

impl Server {
    pub fn is_smb(&self) -> bool {
        self.smb
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub name: String,
    /// Where it is mounted.
    pub path: String,
    /// The device ("/dev/disk4s1") or the share's address, as macOS keeps it.
    source: String,
    pub network: bool,
    pub server: Option<Server>,
}

impl Volume {
    /// Anything but the startup disk.
    pub fn ejectable(&self) -> bool {
        self.path != "/"
    }
}

/// Whether two host names mean the same computer ("NAS.local.", "nas" and "smb://nas/").
pub fn same_host(a: &str, b: &str) -> bool {
    let plain = |host: &str| {
        let host = host.trim().trim_end_matches('/');
        let host = host.rsplit("://").next().unwrap_or(host).trim_end_matches('.').to_lowercase();
        host.strip_suffix(".local").map(str::to_string).unwrap_or(host)
    };
    plain(a) == plain(b)
}

/// Whether `path` is the folder `root` or inside it.
pub fn is_inside(path: &str, root: &str) -> bool {
    Path::new(path).starts_with(root)
}

/// What Finder shows: the startup disk, then the other disks, then network shares by server.
/// Answers at once, even when a share's server is gone.
pub fn list() -> Vec<Volume> {
    let mut volumes: Vec<Volume> = mounts()
        .into_iter()
        .filter(|st| st.f_flags & libc::MNT_DONTBROWSE as u32 == 0)
        .map(|st| {
            let path = text(&st.f_mntonname);
            let source = text(&st.f_mntfromname);
            let network = st.f_flags & libc::MNT_LOCAL as u32 == 0;
            Volume {
                name: if path == "/" { startup_name() } else { crate::vfs::file_name(&path) },
                server: if network { server_of(&text(&st.f_fstypename), &source) } else { None },
                path,
                source,
                network,
            }
        })
        .collect();
    volumes.sort_by_cached_key(|v| {
        let host = v.server.as_ref().map(|s| s.host.to_lowercase()).unwrap_or_default();
        (v.path != "/", v.network, host, v.name.to_lowercase())
    });
    volumes
}

/// Every mounted file system, from the kernel's own list (no disk or server is asked).
fn mounts() -> Vec<libc::statfs> {
    unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        if count <= 0 {
            return Vec::new();
        }
        // room for a few mounted in between
        let mut list: Vec<libc::statfs> = vec![std::mem::zeroed(); count as usize + 8];
        let size = (list.len() * std::mem::size_of::<libc::statfs>()) as libc::c_int;
        let got = libc::getfsstat(list.as_mut_ptr(), size, libc::MNT_NOWAIT);
        list.truncate(got.max(0) as usize);
        list
    }
}

fn text(field: &[libc::c_char]) -> String {
    // the kernel ends these with a NUL
    unsafe { CStr::from_ptr(field.as_ptr()) }.to_string_lossy().into_owned()
}

/// The startup disk's name: macOS keeps a link to "/" under it in /Volumes.
fn startup_name() -> String {
    std::fs::read_dir("/Volumes")
        .into_iter()
        .flatten()
        .flatten()
        // the type comes with the listing; only links are looked at, never a share whose server may be gone
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_symlink()))
        .find(|e| std::fs::read_link(e.path()).is_ok_and(|to| to == Path::new("/")))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .unwrap_or_else(|| "Macintosh HD".into())
}

/// Reads a share's source: "//user@host/share" (SMB, AFP), "host:/export" (NFS) or a web
/// address (WebDAV).
fn server_of(kind: &str, source: &str) -> Option<Server> {
    let (host, share) = if kind == "nfs" {
        source.split_once(":/")?
    } else {
        let rest = source.split_once("//")?.1;
        let (place, share) = rest.split_once('/').unwrap_or((rest, ""));
        (place.rsplit('@').next().unwrap_or(place), share)
    };
    let (host, share) = (crate::webdav::decode_path(host), crate::webdav::decode_path(share));
    let (smb, web) = (kind == "smbfs", source.starts_with("http://") || source.starts_with("https://"));
    // Finder mounts a computer it found with Bonjour as "NAS._smb._tcp.local"
    let host = host.split("._smb._tcp").next().unwrap_or(&host);
    let share = share.trim_end_matches('/').to_string();
    let scheme = match kind {
        _ if web => source.split("://").next().unwrap_or("http"),
        "smbfs" => "smb",
        "afpfs" => "afp",
        other => other,
    };
    let address = format!("{scheme}://{host}/{share}");
    // "nas:4455", "[fe80::1]:4455", but not "fe80::1"
    let host = match host.rsplit_once(':') {
        Some((name, port)) if (!name.contains(':') || name.ends_with(']')) && port.chars().all(|d| d.is_ascii_digit()) => name,
        _ => host,
    };
    if host.is_empty() {
        return None;
    }
    Some(Server { host: host.to_string(), share, address, smb })
}

/// The other volumes Finder shows that are on the same drive as `volume` and would go with
/// it. None when there is no drive to eject: a network share, a file system made by an app, or
/// a volume beside the startup disk. Asks diskutil: call it off the UI thread.
fn drive_mates(volume: &Volume) -> Res<Option<Vec<Volume>>> {
    if volume.network || whole_disk(&volume.source).is_none() {
        return Ok(None);
    }
    let disks = disk_list()?;
    let drives = drives_of(&volume.source, &disks);
    let mates: Vec<Volume> = list()
        .into_iter()
        .filter(|v| !v.network && v.path != volume.path && drives_of(&v.source, &disks).iter().any(|d| drives.contains(d)))
        .collect();
    Ok((!mates.iter().any(|v| v.path == "/")).then_some(mates))
}

fn disk_list() -> Res<serde_json::Value> {
    use std::io::Write;
    let failed = || "Couldn't read the list of disks.".to_string();
    let plist = Command::new("/usr/sbin/diskutil").args(["list", "-plist"]).output().map_err(|e| e.to_string())?;
    if !plist.status.success() {
        return Err(failed());
    }
    let mut convert = Command::new("/usr/bin/plutil")
        .args(["-convert", "json", "-o", "-", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = convert.stdin.take().ok_or_else(failed)?;
    // plutil reads everything before it writes; if this fails, so does reading its answer
    let _ = stdin.write_all(&plist.stdout);
    drop(stdin);
    let json = convert.wait_with_output().map_err(|e| e.to_string())?;
    serde_json::from_slice(&json.stdout).map_err(|_| failed())
}

/// The physical drives ("disk4") a device ("/dev/disk5s1") is on. An APFS volume is on a disk
/// macOS makes up, which names the partitions that hold it (two on a Fusion Drive).
fn drives_of(device: &str, disks: &serde_json::Value) -> Vec<String> {
    let Some(whole) = whole_disk(device) else { return Vec::new() };
    let stores: Vec<String> = disks["AllDisksAndPartitions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["DeviceIdentifier"] == whole.as_str())
        .flat_map(|d| d["APFSPhysicalStores"].as_array().into_iter().flatten())
        .filter_map(|store| whole_disk(store["DeviceIdentifier"].as_str()?))
        .collect();
    if stores.is_empty() { vec![whole] } else { stores }
}

/// "/dev/disk3s1s1" -> "disk3".
fn whole_disk(device: &str) -> Option<String> {
    let number = device.trim_start_matches("/dev/").strip_prefix("disk")?;
    let digits: String = number.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| format!("disk{digits}"))
}

/// What came of asking to eject a volume.
#[derive(Debug)]
pub enum Ejected {
    /// These volumes are gone. When the drive's others wouldn't go: why, as the drive isn't
    /// safe to unplug then.
    Done { gone: Vec<Volume>, stuck: Option<String> },
    /// Nothing was done: these other volumes are on the same drive, so ask first.
    Shared(Vec<Volume>),
}

/// How much to eject.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    /// The whole drive, but ask when other volumes are on it.
    Ask,
    /// Only this volume; the drive stays.
    Volume,
    /// The drive with everything on it.
    Drive,
}

/// Unmounts a volume and ejects its drive. Never forced: macOS refuses while files on it are
/// open. Waits for the disk or server: call it off the UI thread.
pub fn eject(volume: &Volume, extent: Extent) -> Res<Ejected> {
    // the list on screen may be old, and another volume may have taken the place meanwhile
    if !list().iter().any(|v| v.path == volume.path && v.source == volume.source) {
        return Ok(Ejected::Done { gone: vec![volume.clone()], stuck: None });
    }
    if !volume.ejectable() {
        return Err("The startup disk can't be ejected.".into());
    }
    let mates = if extent == Extent::Volume { None } else { drive_mates(volume)? };
    let whole_drive = mates.is_some();
    let mates = mates.unwrap_or_default();
    if extent == Extent::Ask && !mates.is_empty() {
        return Ok(Ejected::Shared(mates));
    }
    let mut going = vec![volume.clone()];
    going.extend(mates);
    // no job starts on these until this is done
    let _claim = crate::jobs::claim(&going)?;
    // from before it goes, so that no refresh mounts it again
    let mount = Path::new(&volume.path);
    let before = if volume.network { crate::smb::mark_ejected(mount, Some(Instant::now())) } else { None };
    let out = Command::new("/usr/sbin/diskutil")
        .arg(if whole_drive { "eject" } else { "unmount" })
        .arg(&volume.path)
        .output();
    let now = list();
    let (left, gone): (Vec<Volume>, Vec<Volume>) = going.into_iter().partition(|v| now.iter().any(|l| l.path == v.path && l.source == v.source));
    if volume.network {
        // noted anew when it is gone: a connection may have seen it mounted in between
        crate::smb::mark_ejected(mount, if gone.is_empty() { before } else { Some(Instant::now()) });
    }
    let out = out.map_err(|e| e.to_string())?;
    if left.is_empty() && (out.status.success() || !whole_drive) {
        return Ok(Ejected::Done { gone, stuck: None });
    }
    let said = [out.stderr, out.stdout].map(|b| String::from_utf8_lossy(&b).trim().to_string());
    let why = said.into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| "macOS didn't say why.".into());
    if gone.is_empty() {
        return Err(why);
    }
    Ok(Ejected::Done { gone, stuck: Some(why) })
}

/// Whether `local` is on one of `volumes`; gives that volume's name.
pub fn name_holding<'a>(volumes: &'a [Volume], local: &Path) -> Option<&'a str> {
    volumes.iter().find(|v| local.starts_with(&v.path)).map(|v| v.name.as_str())
}

#[cfg(test)]
impl Volume {
    pub fn fake(name: &str, path: &str, server: Option<(&str, &str)>) -> Self {
        Volume {
            name: name.into(),
            path: path.into(),
            source: format!("fake:{path}"),
            network: server.is_some(),
            server: server.map(|(host, share)| Server { host: host.into(), share: share.into(), address: format!("smb://{host}/{share}"), smb: true }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_disk_comes_first_and_stays() {
        let volumes = list();
        assert_eq!(volumes[0].path, "/");
        assert!(!volumes[0].ejectable() && !volumes[0].network && !volumes[0].name.is_empty());
        assert!(volumes.iter().all(|v| !v.path.starts_with("/System/Volumes")), "{volumes:?}");
        assert!(eject(&volumes[0], Extent::Drive).is_err());
    }

    #[test]
    fn reads_where_shares_come_from() {
        let smb = server_of("smbfs", "//Doe,%20Jo@100.64.2.1/My%20Files").unwrap();
        assert_eq!((smb.host.as_str(), smb.share.as_str()), ("100.64.2.1", "My Files"));
        assert_eq!(smb.address, "smb://100.64.2.1/My Files");
        assert!(smb.is_smb());
        let nfs = server_of("nfs", "nas.local:/export/media").unwrap();
        assert_eq!(nfs.address, "nfs://nas.local/export/media");
        let dav = server_of("webdav", "https://dav.example.com:8443/files/").unwrap();
        assert_eq!((dav.host.as_str(), dav.share.as_str()), ("dav.example.com", "files"));
        assert_eq!(dav.address, "https://dav.example.com:8443/files");
        let found = server_of("smbfs", "//jo@NAS._smb._tcp.local/media").unwrap();
        assert_eq!(found.address, "smb://NAS/media");
        assert_eq!(server_of("smbfs", "//jo@nas:4455/media").unwrap().host, "nas");
        assert_eq!(server_of("smbfs", "//jo@[fe80::1]:4455/media").unwrap().host, "[fe80::1]");
        assert_eq!(server_of("autofs", "map auto_home"), None);
    }

    #[test]
    fn hosts_and_folders_compare() {
        assert!(same_host("NAS.local.", "nas") && same_host("smb://nas.local/", "nas"));
        assert!(!same_host("nas", "nas2"));
        assert!(is_inside("/Volumes/USB/a", "/Volumes/USB") && is_inside("/Volumes/USB", "/Volumes/USB"));
        assert!(!is_inside("/Volumes/USB 1/a", "/Volumes/USB"));
    }

    #[test]
    fn finds_the_drive_under_an_apfs_volume() {
        let disks = serde_json::json!({"AllDisksAndPartitions": [
            {"DeviceIdentifier": "disk4", "Partitions": [{"DeviceIdentifier": "disk4s1"}, {"DeviceIdentifier": "disk4s2"}]},
            {"DeviceIdentifier": "disk5", "APFSPhysicalStores": [{"DeviceIdentifier": "disk4s2"}]},
            {"DeviceIdentifier": "disk6", "APFSPhysicalStores": [{"DeviceIdentifier": "disk0s2"}, {"DeviceIdentifier": "disk1s2"}]},
        ]});
        assert_eq!(drives_of("/dev/disk4s1", &disks), ["disk4"]);
        assert_eq!(drives_of("/dev/disk5s1s1", &disks), ["disk4"]);
        assert_eq!(drives_of("/dev/disk6s1", &disks), ["disk0", "disk1"]);
        assert!(drives_of("//host/share", &disks).is_empty());
    }

    /// Makes disk images and ejects them for real: `cargo test ejects_disk_images -- --ignored`.
    #[test]
    #[ignore]
    fn ejects_disk_images() {
        let dir = std::env::temp_dir().join(format!("flyexplorer-eject-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hdiutil = |args: &[&str]| {
            let out = Command::new("/usr/bin/hdiutil").args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        let find = |name: &str| list().into_iter().find(|v| v.name == name);

        // ---- one APFS volume: the image goes away with it
        let (one, name) = (dir.join("one.dmg"), format!("FlyOne{}", std::process::id()));
        hdiutil(&["create", "-size", "20m", "-fs", "APFS", "-volname", &name, one.to_str().unwrap()]);
        hdiutil(&["attach", one.to_str().unwrap()]);
        let volume = find(&name).expect("mounted");
        let open = std::fs::File::create(Path::new(&volume.path).join("open.txt")).unwrap();
        let refused = eject(&volume, Extent::Ask).unwrap_err();
        assert!(find(&name).is_some(), "ejected while a file was open: {refused}");
        drop(open);
        assert!(matches!(eject(&volume, Extent::Ask), Ok(Ejected::Done { gone, stuck: None }) if gone == [volume.clone()]));
        assert!(find(&name).is_none());
        let info = Command::new("/usr/bin/hdiutil").arg("info").output().unwrap();
        assert!(!String::from_utf8_lossy(&info.stdout).contains(one.to_str().unwrap()), "the image is still attached");

        // ---- two volumes on one drive: asks, ejects one, then the drive
        let (two, a, b) = (dir.join("two.dmg"), format!("FlyA{}", std::process::id()), format!("FlyB{}", std::process::id()));
        hdiutil(&["create", "-size", "60m", "-layout", "NONE", two.to_str().unwrap()]);
        let out = Command::new("/usr/bin/hdiutil").args(["attach", "-nomount", two.to_str().unwrap()]).output().unwrap();
        let device = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap().to_string();
        assert!(whole_disk(&device).is_some_and(|d| device.ends_with(&d)), "{device}");
        let split = Command::new("/usr/sbin/diskutil").args(["partitionDisk", &device, "2", "GPT", "HFS+", &a, "30m", "HFS+", &b, "R"]).output().unwrap();
        assert!(split.status.success(), "{}", String::from_utf8_lossy(&split.stderr));
        let (va, vb) = (find(&a).expect("first"), find(&b).expect("second"));
        assert!(matches!(eject(&va, Extent::Ask), Ok(Ejected::Shared(others)) if others == [vb.clone()]));
        // the other volume is in use: whatever came of the first, it isn't called done
        let open = std::fs::File::create(Path::new(&vb.path).join("open.txt")).unwrap();
        let partly = eject(&va, Extent::Drive);
        assert!(matches!(&partly, Err(_) | Ok(Ejected::Done { stuck: Some(_), .. })), "{partly:?}");
        assert!(find(&b).is_some());
        drop(open);
        if find(&a).is_some() {
            assert!(matches!(eject(&va, Extent::Volume), Ok(Ejected::Done { stuck: None, .. })));
        }
        assert!(find(&a).is_none() && find(&b).is_some());
        assert!(matches!(eject(&vb, Extent::Ask), Ok(Ejected::Done { stuck: None, .. })));
        assert!(find(&b).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
