//! WebDAV over HTTP or HTTPS, with Basic sign-in.

use crate::vfs::{copy_with_progress, Entry, Res, Vfs};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::path::Path;
use std::time::{Duration, SystemTime};
use ureq::http::Request;
use ureq::Agent;

pub struct WebDavVfs {
    agent: Agent,
    base: String, // scheme://host:port
    auth: Option<String>,
    start: String,
    label: String,
    /// The account signed in as (empty for none).
    user: String,
    secure: bool,
}

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:getcontentlength/><D:getlastmodified/></D:prop></D:propfind>"#;

impl WebDavVfs {
    pub fn connect(host: &str, port: u16, user: &str, pass: &str, path: &str, secure: bool) -> Res<Self> {
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .timeout_connect(Some(Duration::from_secs(15)))
            .build();
        let agent = Agent::new_with_config(config);
        let scheme = if secure { "https" } else { "http" };
        let default = if secure { 443 } else { 80 };
        let host_part = host.trim().trim_end_matches('/');
        let host_part = host_part
            .strip_prefix("https://")
            .or_else(|| host_part.strip_prefix("http://"))
            .unwrap_or(host_part);
        let base = if port == default {
            format!("{scheme}://{host_part}")
        } else {
            format!("{scheme}://{host_part}:{port}")
        };
        let auth = if user.is_empty() {
            None
        } else {
            Some(format!("Basic {}", base64(format!("{user}:{pass}").as_bytes())))
        };
        let mut start = if path.trim().is_empty() { "/".to_string() } else { path.trim().to_string() };
        if !start.starts_with('/') {
            start.insert(0, '/');
        }
        let mut v = WebDavVfs {
            agent,
            base,
            auth,
            start,
            label: if user.is_empty() { host_part.to_string() } else { format!("{user}@{host_part}") },
            user: user.to_string(),
            secure,
        };
        // a first listing proves the address and sign-in work
        let start = v.start.clone();
        v.list(&start)?;
        Ok(v)
    }

    fn url(&self, path: &str, dir: bool) -> String {
        let mut enc = encode_path(path);
        if dir && !enc.ends_with('/') {
            enc.push('/');
        }
        format!("{}{}", self.base, enc)
    }

    fn send(&self, method: &str, url: &str, extra: &[(&str, String)], body: impl ureq::AsSendBody) -> Res<ureq::http::Response<ureq::Body>> {
        let mut b = Request::builder().method(method).uri(url);
        if let Some(a) = &self.auth {
            b = b.header("Authorization", a);
        }
        for (k, v) in extra {
            b = b.header(*k, v);
        }
        let req = b.body(body).map_err(|e| e.to_string())?;
        self.agent.run(req).map_err(|e| e.to_string())
    }

    fn expect_ok(resp: &ureq::http::Response<ureq::Body>, what: &str) -> Res<()> {
        let s = resp.status().as_u16();
        if (200..300).contains(&s) {
            Ok(())
        } else if s == 401 {
            Err("The server refused the user name or password (401)".into())
        } else {
            Err(format!("{what} failed: the server answered {s}"))
        }
    }
}

impl Vfs for WebDavVfs {
    fn label(&self) -> String {
        self.label.clone()
    }
    fn place(&self) -> Option<String> {
        // `base` holds the scheme, host and port
        Some(format!("{}@{}", self.user, self.base.to_ascii_lowercase()))
    }
    fn kind(&self) -> &'static str {
        if self.secure { "WebDAV HTTPS" } else { "WebDAV" }
    }
    fn home(&mut self) -> Res<String> {
        Ok(self.start.clone())
    }
    fn list(&mut self, path: &str) -> Res<Vec<Entry>> {
        let url = self.url(path, true);
        let resp = self.send(
            "PROPFIND",
            &url,
            &[("Depth", "1".into()), ("Content-Type", "application/xml; charset=utf-8".into())],
            PROPFIND_BODY,
        )?;
        Self::expect_ok(&resp, "Listing")?;
        let text = resp.into_body().read_to_string().map_err(|e| e.to_string())?;
        let mut out = parse_multistatus(&text);
        let me = path.trim_end_matches('/').to_string();
        out.retain(|(href, _)| decode_path(&strip_origin(href)).trim_end_matches('/') != me);
        Ok(out.into_iter().map(|(_, e)| e).filter(|e| !e.name.is_empty()).collect())
    }
    fn mkdir(&mut self, path: &str) -> Res<()> {
        let resp = self.send("MKCOL", &self.url(path, true), &[], ())?;
        Self::expect_ok(&resp, "New folder")
    }
    fn remove_file(&mut self, path: &str) -> Res<()> {
        let resp = self.send("DELETE", &self.url(path, false), &[], ())?;
        Self::expect_ok(&resp, "Delete")
    }
    fn remove_dir(&mut self, path: &str) -> Res<()> {
        let resp = self.send("DELETE", &self.url(path, true), &[], ())?;
        Self::expect_ok(&resp, "Delete")
    }
    fn rename(&mut self, from: &str, to: &str) -> Res<()> {
        let dest = self.url(to, false);
        let resp = self.send("MOVE", &self.url(from, false), &[("Destination", dest), ("Overwrite", "F".into())], ())?;
        Self::expect_ok(&resp, "Rename")
    }
    fn download(&mut self, path: &str, to: &Path, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let resp = self.send("GET", &self.url(path, false), &[], ())?;
        Self::expect_ok(&resp, "Download")?;
        let mut r = resp.into_body().into_reader();
        let mut w = std::fs::File::create(to).map_err(|e| e.to_string())?;
        copy_with_progress(&mut r, &mut w, progress).map_err(|e| e.to_string())?;
        Ok(())
    }
    fn upload(&mut self, from: &Path, path: &str, progress: &mut dyn FnMut(u64)) -> Res<()> {
        let f = std::fs::File::open(from).map_err(|e| e.to_string())?;
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let resp = self.send("PUT", &self.url(path, false), &[], f)?;
        Self::expect_ok(&resp, "Upload")?;
        progress(len);
        Ok(())
    }
}

fn strip_origin(href: &str) -> String {
    if let Some(i) = href.find("://") {
        let rest = &href[i + 3..];
        return rest.find('/').map(|j| rest[j..].to_string()).unwrap_or_else(|| "/".into());
    }
    href.to_string()
}

/// Reads a PROPFIND answer into (href, entry) pairs.
fn parse_multistatus(xml: &str) -> Vec<(String, Entry)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut href = String::new();
    let mut is_dir = false;
    let mut size: Option<u64> = None;
    let mut modified: Option<SystemTime> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_lowercase();
                if name == "response" {
                    href.clear();
                    is_dir = false;
                    size = None;
                    modified = None;
                }
                if name == "collection" {
                    is_dir = true;
                }
                stack.push(name);
            }
            Ok(Event::Empty(e)) => {
                let name = e.local_name().as_ref().to_lowercase();
                if name == "collection" {
                    is_dir = true;
                }
            }
            Ok(Event::Text(t)) => {
                let text = t.as_ref().to_string();
                let text = unescape_xml(&text);
                match stack.last().map(|s| s.as_str()) {
                    Some("href") => href.push_str(&text),
                    Some("getcontentlength") => size = text.trim().parse().ok(),
                    Some("getlastmodified") => {
                        modified = chrono::DateTime::parse_from_rfc2822(text.trim())
                            .ok()
                            .map(|d| SystemTime::from(d.with_timezone(&chrono::Utc)));
                    }
                    _ => {}
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if stack.last().map(|s| s.as_str()) == Some("href") {
                    let s = r.as_ref().to_string();
                    href.push_str(&unescape_xml(&format!("&{s};")));
                }
            }
            Ok(Event::End(e)) => {
                let name = e.local_name().as_ref().to_lowercase();
                if name == "response" {
                    let path = decode_path(&strip_origin(href.trim()));
                    let entry = Entry {
                        name: crate::vfs::file_name(&path),
                        is_dir,
                        size: if is_dir { None } else { size },
                        modified,
                        ..Default::default()
                    };
                    out.push((href.trim().to_string(), entry));
                }
                stack.pop();
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for b in path.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "/-_.~!$'()*+,;=:@".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn decode_path(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_listing() {
        let xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:">
<d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
<d:response><d:href>/dav/My%20File.txt</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>12</d:getcontentlength><d:getlastmodified>Mon, 12 Jan 2026 10:00:00 GMT</d:getlastmodified></d:prop></d:propstat></d:response>
<d:response><d:href>http://x.org/dav/Sub/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
</d:multistatus>"#;
        let v = parse_multistatus(xml);
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].1.name, "My File.txt");
        assert_eq!(v[1].1.size, Some(12));
        assert!(v[1].1.modified.is_some());
        assert!(v[2].1.is_dir);
        assert_eq!(v[2].1.name, "Sub");
    }
    #[test]
    fn b64() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
    }
}
