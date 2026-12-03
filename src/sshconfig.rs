//! Reads ~/.ssh/config: the hosts it names (for the Connect dialog) and, for a host or
//! alias, the settings ssh would use (HostName, User, Port, IdentityFile, ProxyJump,
//! ProxyCommand). Only what SFTP connections need is read; `Match` blocks are skipped.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostConfig {
    /// The `Host` name as written in the config.
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_files: Vec<String>,
    pub proxy_jump: Option<String>,
    pub proxy_command: Option<String>,
}

struct Block {
    patterns: Vec<String>,
    /// (keyword in lower case, value)
    lines: Vec<(String, String)>,
}

fn config_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".ssh/config")
}

fn expand(p: &str) -> String {
    crate::sftp::shellexpand_home(p.trim().trim_matches('"'))
}

/// Splits `Keyword value` or `Keyword=value`.
fn split_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (k, v) = match line.find(|c: char| c.is_whitespace() || c == '=') {
        Some(i) => (&line[..i], line[i..].trim_start_matches(|c: char| c.is_whitespace() || c == '=')),
        None => (line, ""),
    };
    Some((k.to_lowercase(), v.trim().to_string()))
}

fn glob_files(pattern: &str) -> Vec<PathBuf> {
    let full = {
        let e = expand(pattern);
        if e.starts_with('/') { e } else { dirs::home_dir().unwrap_or_default().join(".ssh").join(e).to_string_lossy().to_string() }
    };
    let p = Path::new(&full);
    let (Some(dir), Some(name)) = (p.parent(), p.file_name().map(|n| n.to_string_lossy().to_string())) else { return Vec::new() };
    if !name.contains('*') && !name.contains('?') {
        return vec![p.to_path_buf()];
    }
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|f| crate::vfs::glob_match(&name, &f.file_name().unwrap_or_default().to_string_lossy())).collect())
        .unwrap_or_default();
    out.sort();
    out
}

fn read_blocks(file: &Path, depth: u32, out: &mut Vec<Block>) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    for line in text.lines() {
        let Some((k, v)) = split_line(line) else { continue };
        match k.as_str() {
            "host" => out.push(Block { patterns: v.split_whitespace().map(|s| s.trim_matches('"').to_string()).collect(), lines: Vec::new() }),
            // a Match block applies under conditions we can't judge: skip its lines
            "match" => out.push(Block { patterns: Vec::new(), lines: Vec::new() }),
            "include" if depth < 5 => {
                for pat in v.split_whitespace() {
                    for f in glob_files(pat) {
                        read_blocks(&f, depth + 1, out);
                    }
                }
            }
            _ => match out.last_mut() {
                Some(b) => b.lines.push((k, v)),
                // lines before the first Host apply to every host
                None => out.push(Block { patterns: vec!["*".into()], lines: vec![(k, v)] }),
            },
        }
    }
}

fn blocks() -> Vec<Block> {
    let mut out = Vec::new();
    read_blocks(&config_path(), 0, &mut out);
    out
}

fn matches(patterns: &[String], host: &str) -> bool {
    let mut hit = false;
    for p in patterns {
        if let Some(neg) = p.strip_prefix('!') {
            if crate::vfs::glob_match(neg, host) {
                return false;
            }
        } else if crate::vfs::glob_match(p, host) {
            hit = true;
        }
    }
    hit
}

/// The hosts named in the config (no wildcards), in file order.
pub fn hosts() -> Vec<HostConfig> {
    let mut names: Vec<String> = Vec::new();
    for b in blocks() {
        for p in &b.patterns {
            if !p.contains(['*', '?', '!']) && !names.contains(p) {
                names.push(p.clone());
            }
        }
    }
    names.iter().map(|n| resolve(n)).collect()
}

/// What ssh would use for `host`: the first value of each setting wins, as in ssh.
pub fn resolve(host: &str) -> HostConfig {
    let mut c = HostConfig { alias: host.to_string(), ..Default::default() };
    for b in blocks() {
        if !matches(&b.patterns, host) {
            continue;
        }
        for (k, v) in &b.lines {
            match k.as_str() {
                "hostname" if c.hostname.is_none() => c.hostname = Some(v.replace("%h", host)),
                "user" if c.user.is_none() => c.user = Some(v.clone()),
                "port" if c.port.is_none() => c.port = v.parse().ok(),
                "identityfile" => {
                    let f = expand(v);
                    if !c.identity_files.contains(&f) {
                        c.identity_files.push(f);
                    }
                }
                "proxyjump" if c.proxy_jump.is_none() && c.proxy_command.is_none() => {
                    if !v.eq_ignore_ascii_case("none") {
                        c.proxy_jump = Some(v.clone());
                    }
                }
                "proxycommand" if c.proxy_command.is_none() && c.proxy_jump.is_none() => {
                    if !v.eq_ignore_ascii_case("none") {
                        c.proxy_command = Some(v.clone());
                    }
                }
                _ => {}
            }
        }
    }
    c
}

/// Key files ssh would try by default, when they exist.
pub fn default_identities() -> Vec<String> {
    let home = dirs::home_dir().unwrap_or_default();
    ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|n| home.join(".ssh").join(n)).filter(|p| p.exists()).map(|p| p.to_string_lossy().to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lines() {
        assert_eq!(split_line("  HostName=example.com"), Some(("hostname".into(), "example.com".into())));
        assert_eq!(split_line("Port 2222"), Some(("port".into(), "2222".into())));
        assert_eq!(split_line("# comment"), None);
        assert!(matches(&["web*".into(), "!web-old".into()], "web1"));
        assert!(!matches(&["web*".into(), "!web-old".into()], "web-old"));
    }
}
