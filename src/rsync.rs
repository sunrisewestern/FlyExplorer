//! "Sync to…" with rsync, between a folder on this Mac and one on an SFTP server.
//! Used when this Mac and the server both have rsync and ssh can sign in without asking
//! (SSH agent or key file); otherwise the job falls back to the file-by-file sync.

use crate::sync::Options;
use std::path::PathBuf;

/// The server end of an rsync run. `host` may be an alias from ~/.ssh/config.
#[derive(Clone, Debug)]
pub struct Remote {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_path: String,
    pub dir: String,
}

/// The rsync to use (Homebrew's first) and whether it is rsync 3 or later.
pub fn find() -> Option<(PathBuf, bool)> {
    for p in ["/opt/homebrew/bin/rsync", "/usr/local/bin/rsync", "/usr/bin/rsync"] {
        let path = PathBuf::from(p);
        if !path.exists() {
            continue;
        }
        let out = std::process::Command::new(&path).arg("--version").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let modern = text.lines().next().map(|l| l.contains("version 3.") || l.contains("version 4.")).unwrap_or(false);
        return Some((path, modern));
    }
    None
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn with_slash(p: &str) -> String {
    if p.ends_with('/') { p.to_string() } else { format!("{p}/") }
}

/// The arguments for syncing `local` to the server (`upload`) or the server to `local`.
pub fn args(o: &Options, local: &str, r: &Remote, upload: bool, modern: bool) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    // links, permissions, times, devices; owners and groups stay as they are
    a.push(if o.subfolders { "-rlptD".into() } else { "-dlptD".into() });
    a.push("--out-format=%n".into());
    let mut ssh = String::from("ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new");
    if r.port != 0 && r.port != 22 {
        ssh += &format!(" -p {}", r.port);
    }
    if !r.key_path.trim().is_empty() {
        ssh += &format!(" -i {}", sh_quote(&crate::sftp::shellexpand_home(r.key_path.trim())));
    }
    a.push("-e".into());
    a.push(ssh);
    if modern {
        // names with spaces reach the server unchanged
        a.push("-s".into());
    }
    if o.delete {
        a.push("--delete".into());
    }
    if !o.add {
        a.push("--existing".into());
    }
    if !o.update {
        a.push("--ignore-existing".into());
    }
    if !o.compare_size {
        // only newer files replace older ones
        a.push("-u".into());
    }
    let window = (o.offset_hours.abs() * 3600.0) as u64 + 2;
    a.push(format!("--modify-window={window}"));
    for pat in o.exclude.split([';', ',']).map(str::trim).filter(|s| !s.is_empty()) {
        a.push(format!("--exclude={pat}"));
    }
    if !o.hidden {
        a.push("--exclude=.*".into());
    }
    let include: Vec<&str> = o.include.split([';', ',']).map(str::trim).filter(|s| !s.is_empty()).collect();
    if !include.is_empty() {
        a.push("--include=*/".into());
        for pat in include {
            a.push(format!("--include={pat}"));
        }
        a.push("--exclude=*".into());
        a.push("--prune-empty-dirs".into());
    }
    let target = if r.user.trim().is_empty() { r.host.clone() } else { format!("{}@{}", r.user.trim(), r.host) };
    let remote_dir = with_slash(&r.dir);
    // old rsync passes the remote path through the server's shell
    let remote_dir = if modern { remote_dir } else { remote_dir.replace(' ', "\\ ") };
    let remote = format!("{target}:{remote_dir}");
    if upload {
        a.push(with_slash(local));
        a.push(remote);
    } else {
        a.push(remote);
        a.push(with_slash(local));
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_arguments() {
        let o = Options { delete: true, include: "*.html; *.css".into(), ..Default::default() };
        let r = Remote { host: "web".into(), port: 2222, user: "me".into(), key_path: String::new(), dir: "/srv/my site".into() };
        let a = args(&o, "/Users/me/site", &r, true, true);
        assert!(a.contains(&"--delete".to_string()));
        assert!(a.contains(&"--exclude=.DS_Store".to_string()));
        assert!(a.contains(&"--include=*.css".to_string()));
        assert!(a.iter().any(|x| x.contains("-p 2222")));
        assert_eq!(a[a.len() - 2], "/Users/me/site/");
        assert_eq!(a[a.len() - 1], "me@web:/srv/my site/");
        let down = args(&Options::default(), "/tmp/x", &r, false, false);
        assert_eq!(down[down.len() - 2], "me@web:/srv/my\\ site/");
        assert_eq!(down[down.len() - 1], "/tmp/x/");
    }
}
