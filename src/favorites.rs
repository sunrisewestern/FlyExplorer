//! Saved connections ("favorites") and the protocols they can use.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Ftp,
    FtpTls,
    Sftp,
    Webdav,
    Webdavs,
    Smb,
}

impl Protocol {
    pub const ALL: [Protocol; 6] = [
        Protocol::Sftp,
        Protocol::Ftp,
        Protocol::FtpTls,
        Protocol::Smb,
        Protocol::Webdav,
        Protocol::Webdavs,
    ];

    /// Default ports, as the original sets them per protocol (see MECHANICS.md).
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Ftp | Protocol::FtpTls => 21,
            Protocol::Sftp => 22,
            Protocol::Webdav => 80,
            Protocol::Webdavs => 443,
            Protocol::Smb => 139,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Protocol::Ftp => "FTP",
            Protocol::FtpTls => "FTP with TLS",
            Protocol::Sftp => "SFTP",
            Protocol::Webdav => "WebDAV",
            Protocol::Webdavs => "WebDAV HTTPS",
            Protocol::Smb => "SMB",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Protocol::Ftp => "FTP",
            Protocol::FtpTls => "FTPS",
            Protocol::Sftp => "SFTP",
            Protocol::Webdav | Protocol::Webdavs => "DAV",
            Protocol::Smb => "SMB",
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            Protocol::Ftp | Protocol::FtpTls => egui::Color32::from_rgb(0xE0, 0x8A, 0x1E),
            Protocol::Sftp => egui::Color32::from_rgb(0x2F, 0x9E, 0x5B),
            Protocol::Webdav | Protocol::Webdavs => egui::Color32::from_rgb(0x7A, 0x52, 0xC7),
            Protocol::Smb => egui::Color32::from_rgb(0x2B, 0x7B, 0xD9),
        }
    }

    pub fn uses_key_file(self) -> bool {
        self == Protocol::Sftp
    }

    pub fn uses_ftp_mode(self) -> bool {
        matches!(self, Protocol::Ftp | Protocol::FtpTls)
    }

    /// Protocols whose file names can be in another text encoding.
    pub fn uses_encoding(self) -> bool {
        matches!(self, Protocol::Ftp | Protocol::FtpTls | Protocol::Sftp)
    }
}

/// Text encodings offered per connection: (label for encoding_rs, menu title).
pub const ENCODINGS: [(&str, &str); 20] = [
    ("", "Unicode (UTF-8)"),
    ("windows-1252", "Western (ISO Latin 1 / Windows)"),
    ("shift_jis", "Japanese (Shift JIS)"),
    ("euc-jp", "Japanese (EUC)"),
    ("iso-2022-jp", "Japanese (ISO 2022-JP)"),
    ("gbk", "Chinese, Simplified (GBK)"),
    ("gb18030", "Chinese, Simplified (GB 18030)"),
    ("big5", "Chinese, Traditional (Big 5)"),
    ("euc-kr", "Korean (EUC)"),
    ("windows-1251", "Cyrillic (Windows)"),
    ("koi8-r", "Cyrillic (KOI8-R)"),
    ("koi8-u", "Ukrainian (KOI8-U)"),
    ("iso-8859-5", "Cyrillic (ISO 8859-5)"),
    ("ibm866", "Cyrillic (DOS)"),
    ("windows-1250", "Central European (Windows)"),
    ("iso-8859-2", "Central European (ISO Latin 2)"),
    ("windows-1253", "Greek (Windows)"),
    ("windows-1254", "Turkish (Windows)"),
    ("windows-1255", "Hebrew (Windows)"),
    ("windows-1256", "Arabic (Windows)"),
];

pub fn encoding_title(label: &str) -> &'static str {
    ENCODINGS.iter().find(|(l, _)| *l == label).map(|(_, t)| *t).unwrap_or("Unicode (UTF-8)")
}

/// Converts file names between a server's encoding and text. UTF-8 when `label` is empty.
#[derive(Clone, Copy, Debug)]
pub struct NameCodec(Option<&'static encoding_rs::Encoding>);

impl NameCodec {
    pub fn new(label: &str) -> Self {
        let e = encoding_rs::Encoding::for_label(label.trim().as_bytes()).filter(|e| *e != encoding_rs::UTF_8);
        NameCodec(e)
    }

    pub fn is_utf8(&self) -> bool {
        self.0.is_none()
    }

    pub fn decode(&self, bytes: &[u8]) -> String {
        match self.0 {
            None => String::from_utf8_lossy(bytes).into_owned(),
            Some(e) => e.decode_without_bom_handling(bytes).0.into_owned(),
        }
    }

    pub fn encode(&self, text: &str) -> std::io::Result<Vec<u8>> {
        match self.0 {
            None => Ok(text.as_bytes().to_vec()),
            Some(e) => {
                let (bytes, _, bad) = e.encode(text);
                if bad {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("“{text}” has characters that {} can't represent", e.name()),
                    ))
                } else {
                    Ok(bytes.into_owned())
                }
            }
        }
    }
}

impl suppaftp::Encoding for NameCodec {
    fn decode(&self, bytes: &[u8]) -> String {
        NameCodec::decode(self, bytes)
    }
    fn encode(&self, text: &str) -> std::io::Result<Vec<u8>> {
        NameCodec::encode(self, text)
    }
}

/// Distinct accent colors a person can assign to a saved server (shown on tabs and sidebar rows).
pub const SERVER_COLORS: [(&str, egui::Color32); 8] = [
    ("Red", egui::Color32::from_rgb(0xE5, 0x48, 0x4D)),
    ("Orange", egui::Color32::from_rgb(0xF7, 0x6B, 0x15)),
    ("Yellow", egui::Color32::from_rgb(0xE5, 0xA0, 0x00)),
    ("Green", egui::Color32::from_rgb(0x30, 0xA4, 0x6C)),
    ("Teal", egui::Color32::from_rgb(0x12, 0xA5, 0x94)),
    ("Blue", egui::Color32::from_rgb(0x0A, 0x84, 0xFF)),
    ("Purple", egui::Color32::from_rgb(0x8E, 0x4E, 0xC6)),
    ("Pink", egui::Color32::from_rgb(0xE9, 0x3D, 0x82)),
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Favorite {
    pub id: u64,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub key_path: String,
    #[serde(default = "yes")]
    pub ftp_passive: bool,
    /// Sidebar group; empty for none.
    #[serde(default)]
    pub group: String,
    /// 1-9: connect with Control-Command-<digit>. 0 for none.
    #[serde(default)]
    pub shortcut: u8,
    /// Text encoding of file names (FTP and SFTP); empty means UTF-8.
    #[serde(default)]
    pub encoding: String,
    /// Optional color name (from SERVER_COLORS) or "#RRGGBB" hex for tabs and sidebar.
    #[serde(default)]
    pub color: Option<String>,
    /// The password lives in the macOS Keychain, never in the file.
    #[serde(skip)]
    pub password: String,
}

fn yes() -> bool {
    true
}

impl Favorite {
    pub fn new() -> Self {
        Favorite {
            id: 0,
            name: String::new(),
            protocol: Protocol::Sftp,
            host: String::new(),
            port: Protocol::Sftp.default_port(),
            username: String::new(),
            path: String::new(),
            key_path: String::new(),
            ftp_passive: true,
            group: String::new(),
            shortcut: 0,
            encoding: String::new(),
            color: None,
            password: String::new(),
        }
    }

    pub fn accent_color(&self) -> Option<egui::Color32> {
        let raw = self.color.as_deref()?.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some((_, col)) = SERVER_COLORS.iter().find(|(n, _)| n.eq_ignore_ascii_case(raw)) {
            return Some(*col);
        }
        let hex = raw.strip_prefix('#').unwrap_or(raw);
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(egui::Color32::from_rgb(r, g, b));
        }
        None
    }

    pub fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            self.name.clone()
        } else if !self.host.is_empty() {
            self.host.clone()
        } else {
            "Untitled".into()
        }
    }

    fn keychain_account(&self) -> String {
        format!("{}://{}@{}:{}", self.protocol.badge(), self.username, self.host, self.port)
    }
}

const SERVICE: &str = "FlyExplorer connection";
/// Keychain service used before the app was renamed from Duo Files.
const LEGACY_SERVICE: &str = "Duo Files connection";

/// The app's own folder in Application Support.
pub fn store_dir() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join("FlyExplorer");
    // First run after the rename from Duo Files: copy the old favorites and known hosts over.
    let legacy = base.join("Duo Files");
    if !dir.exists() && legacy.is_dir() && std::fs::create_dir_all(&dir).is_ok() {
        if let Ok(entries) = std::fs::read_dir(&legacy) {
            for e in entries.flatten() {
                if e.path().is_file() {
                    let _ = std::fs::copy(e.path(), dir.join(e.file_name()));
                }
            }
        }
    }
    dir
}

pub fn app_dir() -> PathBuf {
    let d = store_dir();
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn load() -> Vec<Favorite> {
    let file = store_dir().join("favorites.json");
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save(list: &[Favorite]) {
    let file = app_dir().join("favorites.json");
    if let Ok(text) = serde_json::to_string_pretty(list) {
        let _ = std::fs::write(file, text);
    }
}

pub fn save_password(f: &Favorite) {
    let account = f.keychain_account();
    if f.password.is_empty() {
        for service in [SERVICE, LEGACY_SERVICE] {
            let _ = std::process::Command::new("/usr/bin/security")
                .args(["delete-generic-password", "-a", &account, "-s", service])
                .output();
        }
        return;
    }
    let _ = std::process::Command::new("/usr/bin/security")
        .args([
            "add-generic-password",
            "-U",
            "-a",
            &account,
            "-s",
            SERVICE,
            "-w",
            &f.password,
        ])
        .output();
}

pub fn load_password(f: &Favorite) -> String {
    find_password(f, SERVICE).or_else(|| find_password(f, LEGACY_SERVICE)).unwrap_or_default()
}

fn find_password(f: &Favorite, service: &str) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/security")
        .args([
            "find-generic-password",
            "-a",
            &f.keychain_account(),
            "-s",
            service,
            "-w",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).trim_end_matches('\n').to_string()),
        _ => None,
    }
}

pub fn forget_password(f: &Favorite) {
    let mut g = f.clone();
    g.password.clear();
    save_password(&g);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs_round_trip() {
        let sj = NameCodec::new("shift_jis");
        let bytes = sj.encode("日本語.txt").unwrap();
        assert_ne!(bytes, "日本語.txt".as_bytes());
        assert_eq!(sj.decode(&bytes), "日本語.txt");
        let cy = NameCodec::new("windows-1251");
        assert_eq!(cy.decode(&cy.encode("Привет").unwrap()), "Привет");
        assert!(cy.encode("日本").is_err());
        assert!(NameCodec::new("").is_utf8());
        for (label, _) in ENCODINGS {
            assert!(label.is_empty() || encoding_rs::Encoding::for_label(label.as_bytes()).is_some(), "{label}");
        }
    }

    #[test]
    fn server_accent_colors() {
        let mut f = Favorite::new();
        assert_eq!(f.accent_color(), None);
        f.color = Some("teal".into());
        assert_eq!(f.accent_color(), Some(egui::Color32::from_rgb(0x12, 0xA5, 0x94)));
        f.color = Some("#112233".into());
        assert_eq!(f.accent_color(), Some(egui::Color32::from_rgb(0x11, 0x22, 0x33)));
        f.color = Some("invalid".into());
        assert_eq!(f.accent_color(), None);
    }
}
