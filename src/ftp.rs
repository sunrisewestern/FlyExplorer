//! FTP and FTP with TLS (explicit, AUTH TLS on port 21).

use crate::favorites::NameCodec;
use crate::vfs::{copy_with_progress, file_name, parent, Entry, Info, Res, Vfs};
use std::net::ToSocketAddrs;
use std::path::Path;
use std::time::Duration;
use suppaftp::list::{File as FtpFile, ListParser, PosixPexQuery};
use suppaftp::native_tls::TlsConnector;
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, NativeTlsConnector, NativeTlsFtpStream};

#[derive(Clone)]
struct Params {
    host: String,
    port: u16,
    user: String,
    pass: String,
    tls: bool,
    passive: bool,
    codec: NameCodec,
}

pub struct FtpVfs {
    ftp: NativeTlsFtpStream,
    params: Params,
    label: String,
    mlsd_ok: bool,
}

fn err(e: FtpError) -> String {
    e.to_string()
}

fn open(p: &Params) -> Res<NativeTlsFtpStream> {
    let host = p.host.as_str();
    let addr = (host, p.port)
        .to_socket_addrs()
        .map_err(|e| format!("Can't find {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("Can't find {host}"))?;
    let mut ftp = NativeTlsFtpStream::connect_timeout(addr, Duration::from_secs(15)).map_err(err)?;
    if p.tls {
        let conn = TlsConnector::new().map_err(|e| e.to_string())?;
        ftp = ftp.into_secure(NativeTlsConnector::from(conn), host).map_err(err)?;
    }
    if !p.codec.is_utf8() {
        ftp.set_encoding(p.codec);
    }
    let (u, pw) = login_pair(&p.user, &p.pass);
    ftp.login(u, pw).map_err(err)?;
    ftp.set_mode(if p.passive { Mode::Passive } else { Mode::Active });
    ftp.transfer_type(FileType::Binary).map_err(err)?;
    Ok(ftp)
}

fn login_pair<'a>(user: &'a str, pass: &'a str) -> (&'a str, &'a str) {
    if user.trim().is_empty() {
        ("anonymous", if pass.is_empty() { "anonymous@" } else { pass })
    } else {
        (user, pass)
    }
}

impl FtpVfs {
    pub fn connect(host: &str, port: u16, user: &str, pass: &str, tls: bool, passive: bool, encoding: &str) -> Res<Self> {
        let params = Params {
            host: host.to_string(),
            port,
            user: user.to_string(),
            pass: pass.to_string(),
            tls,
            passive,
            codec: NameCodec::new(encoding),
        };
        let ftp = open(&params)?;
        let (u, _) = login_pair(user, pass);
        Ok(FtpVfs { ftp, label: format!("{u}@{host}"), params, mlsd_ok: true })
    }

    fn to_entry(f: &FtpFile) -> Option<Entry> {
        let name = f.name().to_string();
        if name == "." || name == ".." || name.is_empty() {
            return None;
        }
        Some(Entry {
            is_dir: f.is_directory(),
            size: if f.is_directory() { None } else { Some(f.size() as u64) },
            modified: Some(f.modified()),
            created: None,
            mode: None,
            link: f.is_symlink(),
            name,
            tags: Vec::new(),
            not_downloaded: false,
        })
    }

    /// LIST in the Unix format, which carries permissions and owners.
    fn list_posix(&mut self, path: &str) -> Res<Vec<FtpFile>> {
        let lines = self.ftp.list(Some(path)).map_err(err)?;
        Ok(lines
            .iter()
            .filter_map(|l| ListParser::parse_posix(l).or_else(|_| ListParser::parse_dos(l)).ok())
            .collect())
    }
}

fn mode_of(f: &FtpFile) -> u32 {
    let mut m = 0;
    for (i, who) in [PosixPexQuery::Owner, PosixPexQuery::Group, PosixPexQuery::Others].into_iter().enumerate() {
        let shift = 6 - 3 * i as u32;
        if f.can_read(who) {
            m |= 4 << shift;
        }
        if f.can_write(who) {
            m |= 2 << shift;
        }
        if f.can_execute(who) {
            m |= 1 << shift;
        }
    }
    m
}

impl Vfs for FtpVfs {
    fn label(&self) -> String {
        self.label.clone()
    }
    fn place(&self) -> Option<String> {
        let (u, _) = login_pair(&self.params.user, &self.params.pass);
        Some(crate::vfs::place_id(u, &self.params.host, self.params.port))
    }
    fn kind(&self) -> &'static str {
        if self.params.tls { "FTPS" } else { "FTP" }
    }
    fn home(&mut self) -> Res<String> {
        let p = self.ftp.pwd().map_err(err)?;
        Ok(if p.is_empty() { "/".into() } else { p })
    }
    fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
        if self.mlsd_ok {
            match self.ftp.mlsd(Some(path)) {
                Ok(lines) => {
                    return Ok(lines
                        .iter()
                        .filter_map(|l| ListParser::parse_mlsd(l).ok())
                        .filter_map(|f| Self::to_entry(&f))
                        .collect());
                }
                Err(FtpError::UnexpectedResponse(_)) => self.mlsd_ok = false,
                Err(e) => return Err(err(e)),
            }
        }
        Ok(self.list_posix(path)?.iter().filter_map(Self::to_entry).collect())
    }
    fn mkdir(&mut self, path: &str) -> Res<()> {
        self.ftp.mkdir(path).map_err(err)
    }
    fn remove_file(&mut self, path: &str) -> Res<()> {
        self.ftp.rm(path).map_err(err)
    }
    fn remove_dir(&mut self, path: &str) -> Res<()> {
        self.ftp.rmdir(path).map_err(err)
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        self.ftp.rename(from, to).map_err(err)
    }
    fn download(&mut self, path: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let mut out = std::fs::File::create(to).map_err(|e| e.to_string())?;
        self.ftp
            .retr(path, |r| {
                copy_with_progress(r, &mut out, progress).map_err(FtpError::ConnectionError)?;
                Ok(())
            })
            .map_err(err)
    }
    fn upload(&mut self, from: &Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let mut f = std::fs::File::open(from).map_err(|e| e.to_string())?;
        let n = self.ftp.put_file(path, &mut f).map_err(err)?;
        progress(n);
        // keep the file's date where the server allows it (MFMT); fine if it doesn't
        if let Ok(t) = std::fs::metadata(from).and_then(|m| m.modified()) {
            let d: chrono::DateTime<chrono::Utc> = t.into();
            let _ = self.ftp.custom_command(
                format!("MFMT {} {}", d.format("%Y%m%d%H%M%S"), path),
                &[suppaftp::Status::File],
            );
        }
        Ok(())
    }
    fn disconnect(&mut self) {
        let _ = self.ftp.quit();
    }
    fn resume(&mut self) -> Res<()> {
        // a connection lost while the Mac slept may never answer: don't wait for it
        let _ = self.ftp.get_ref().set_read_timeout(Some(Duration::from_secs(5)));
        self.reconnect()?;
        let _ = self.ftp.get_ref().set_read_timeout(None);
        Ok(())
    }
    fn reconnect(&mut self) -> Res<()> {
        if self.ftp.noop().is_ok() {
            return Ok(());
        }
        self.ftp = open(&self.params)?;
        Ok(())
    }
    fn info(&mut self, path: &str) -> Res<Info> {
        let dir = parent(path).unwrap_or_else(|| "/".into());
        let name = file_name(path);
        let files = self.list_posix(&dir)?;
        let f = files.iter().find(|f| f.name() == name).ok_or_else(|| format!("“{name}” wasn't found"))?;
        Ok(Info {
            is_dir: f.is_directory(),
            size: if f.is_directory() { None } else { Some(f.size() as u64) },
            modified: Some(f.modified()),
            mode: Some(mode_of(f)),
            uid: f.uid(),
            gid: f.gid(),
            link_target: f.symlink().map(|p| p.to_string_lossy().to_string()),
            can_chmod: true,
            ..Default::default()
        })
    }
    fn set_mode(&mut self, path: &str, mode: u32) -> Res<()> {
        self.ftp.site(format!("CHMOD {:o} {}", mode & 0o7777, path)).map(|_| ()).map_err(|e| {
            format!("The server didn't accept SITE CHMOD: {e}")
        })
    }
}
