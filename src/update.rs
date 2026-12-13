//! Looks on GitHub for a newer release. FlyExplorer only says there is one and opens its
//! page in the browser; it never downloads or installs anything itself.

use crate::vfs::Res;
use std::time::Duration;

/// This build's version.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

const LATEST: &str = "https://api.github.com/repos/sunrisewestern/FlyExplorer/releases/latest";
const RELEASES: &str = "https://github.com/sunrisewestern/FlyExplorer/releases";

/// How long after an answer the automatic check asks again, in seconds.
pub const EVERY_SECS: u64 = 24 * 60 * 60;
/// How long the automatic check waits after a try that got no answer (offline, say).
pub const TRY_AGAIN: Duration = Duration::from_secs(60 * 60);

/// Most of a release's notes the dialog shows, in characters.
const NOTES_MAX: usize = 6000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// "0.8.0", without the tag's "v".
    pub version: String,
    /// Its page on GitHub.
    pub page: String,
    /// What's new, as plain text.
    pub notes: String,
}

impl Release {
    pub fn is_newer(&self) -> bool {
        order(&self.version) > order(CURRENT)
    }
}

/// The latest release on GitHub (drafts and pre-releases don't count). Takes a while: not
/// for the UI thread.
pub fn latest() -> Res<Release> {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(20)))
        .build();
    // GitHub turns away requests that don't name their app
    let mut resp = ureq::Agent::new_with_config(config)
        .get(LATEST)
        .header("User-Agent", concat!("FlyExplorer/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub couldn't be reached ({e})."))?;
    match resp.status().as_u16() {
        200 => {}
        403 | 429 => return Err("GitHub is limiting requests from this network. Try again in an hour.".into()),
        404 => return Err("There is no release on GitHub.".into()),
        code => return Err(format!("GitHub answered with an error ({code}).")),
    }
    let body = resp.body_mut().with_config().limit(2 * 1024 * 1024).read_to_string().map_err(|e| e.to_string())?;
    parse(&body)
}

fn parse(body: &str) -> Res<Release> {
    #[derive(serde::Deserialize)]
    struct Answer {
        tag_name: String,
        // null for a release without notes
        body: Option<String>,
    }
    let answer: Answer = serde_json::from_str(body).map_err(|_| "GitHub's answer couldn't be read.".to_string())?;
    let tag = answer.tag_name;
    let version = tag.strip_prefix(['v', 'V']).unwrap_or(&tag).to_string();
    let plain = tag.chars().all(|c| c.is_ascii_alphanumeric() || ".-+_".contains(c));
    if !plain || order(&version).is_none() {
        return Err(format!("The latest release has no version number (“{tag}”)."));
    }
    // the page is handed to macOS to open: made here, so it is only ever one of this project's
    let page = format!("{RELEASES}/tag/{tag}");
    Ok(Release { version, page, notes: plain_notes(&answer.body.unwrap_or_default()) })
}

/// "0.10.2" as something that compares in order: its numbers, then whether it is a finished
/// version ("0.8.0-beta" comes before "0.8.0"). Two pre-releases of one version count as equal.
fn order(version: &str) -> Option<([u64; 3], bool)> {
    let version = version.split('+').next()?;
    let (core, finished) = match version.split_once('-') {
        Some((core, _)) => (core, false),
        None => (version, true),
    };
    let mut out = [0; 3];
    for (i, part) in core.split('.').enumerate() {
        *out.get_mut(i)? = part.parse().ok()?;
    }
    Some((out, finished))
}

/// Release notes without their Markdown marks.
fn plain_notes(markdown: &str) -> String {
    let lines: Vec<String> = markdown
        .lines()
        .map(|line| {
            let text = line.trim_end().replace("**", "").replace('`', "");
            // "## Fixes" is a heading, "#142" isn't
            let heading = text.trim_start_matches('#');
            if heading.len() < text.len() && heading.starts_with(' ') {
                return heading.trim_start().to_string();
            }
            let body = text.trim_start();
            match body.strip_prefix("* ").or_else(|| body.strip_prefix("- ")) {
                Some(item) => format!("{}• {item}", &text[..text.len() - body.len()]),
                None => text,
            }
        })
        .collect();
    let all = lines.join("\n").trim().to_string();
    match all.char_indices().nth(NOTES_MAX) {
        Some((end, _)) => format!("{}…", all[..end].trim_end()),
        None => all,
    }
}

/// Whether the automatic check should ask again: `last` is when GitHub last answered and
/// `now` the time now, in seconds since 1970. A `last` in the future (the clock was set back)
/// counts as long ago.
pub fn due(last: u64, now: u64) -> bool {
    now < last || now - last >= EVERY_SECS
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, notes: &str) -> String {
        serde_json::json!({ "tag_name": tag, "html_url": "https://example.com/", "body": notes }).to_string()
    }

    #[test]
    fn versions_compare_in_order() {
        assert!(order("0.10.0") > order("0.9.1"));
        assert!(order("1.0") > order("0.99.99"));
        assert_eq!(order("1.2"), order("1.2.0"));
        assert_eq!(order("0.8.0+3"), order("0.8.0"));
        // a pre-release sits between the version before it and its own finished one
        assert!(order("0.8.0") > order("0.8.0-rc.1"));
        assert!(order("0.8.0-rc.1") > order("0.7.9"));
        for bad in ["", "nightly", "1.2.3.4", "1..2", "1.x"] {
            assert_eq!(order(bad), None, "{bad:?}");
        }
        assert!(order(CURRENT).is_some());
        let release = |version: &str| Release { version: version.into(), page: String::new(), notes: String::new() };
        assert!(release("9999.0.0").is_newer());
        assert!(!release(CURRENT).is_newer());
        assert!(!release("0.0.1").is_newer());
    }

    #[test]
    fn reads_githubs_answer() {
        let release = parse(&answer("v0.8.0", "## New\n* **Bold** and `code`\n#142 stays")).unwrap();
        let page = "https://github.com/sunrisewestern/FlyExplorer/releases/tag/v0.8.0";
        assert_eq!(release, Release { version: "0.8.0".into(), page: page.into(), notes: "New\n• Bold and code\n#142 stays".into() });
        // no notes
        assert_eq!(parse(r#"{"tag_name": "v1.0.0", "body": null}"#).unwrap().notes, "");
        // nothing but a plain version gets into the address
        for bad in ["nightly", "vv1.0.0", "v1.0.0-/../../../../evil", "v1.0.0-a b", "v1.0.0-%2e%2e", ""] {
            assert!(parse(&answer(bad, "")).is_err(), "{bad:?}");
        }
        assert!(parse("<html>").is_err());
    }

    #[test]
    fn long_notes_are_cut_at_a_character() {
        let notes = plain_notes(&"é".repeat(NOTES_MAX + 10));
        assert_eq!(notes.chars().count(), NOTES_MAX + 1);
        assert!(notes.ends_with('…'));
        assert_eq!(plain_notes("a\n  - b"), "a\n  • b");
    }

    #[test]
    fn asks_once_a_day() {
        assert!(due(0, 1_800_000_000));
        assert!(!due(1000, 1000 + EVERY_SECS - 1));
        assert!(due(1000, 1000 + EVERY_SECS));
        assert!(due(2000, 1000), "a clock set back must not stop the check");
    }
}
