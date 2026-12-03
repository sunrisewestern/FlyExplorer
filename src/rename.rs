//! Multi-rename: rules applied in order to each selected name, with a live preview.

use crate::vfs::split_ext;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Keep,
    Lower,
    Upper,
    Title,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumPos {
    Before,
    After,
    /// The whole name becomes "<text><number>".
    Replace,
}

#[derive(Clone, Debug)]
pub struct Rules {
    pub replace_on: bool,
    pub find: String,
    pub with: String,
    pub match_case: bool,
    pub case: Case,
    pub prefix: String,
    pub suffix: String,
    pub number_on: bool,
    pub number_pos: NumPos,
    pub number_text: String,
    pub number_start: i64,
    pub number_step: i64,
    pub number_digits: usize,
    pub number_sep: String,
    pub ext_on: bool,
    pub ext: String,
    /// Apply find/replace and case to the extension as well.
    pub include_ext: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            replace_on: true,
            find: String::new(),
            with: String::new(),
            match_case: false,
            case: Case::Keep,
            prefix: String::new(),
            suffix: String::new(),
            number_on: false,
            number_pos: NumPos::After,
            number_text: String::new(),
            number_start: 1,
            number_step: 1,
            number_digits: 2,
            number_sep: " ".into(),
            ext_on: false,
            ext: String::new(),
            include_ext: false,
        }
    }
}

fn replace_all(s: &str, find: &str, with: &str, match_case: bool) -> String {
    if find.is_empty() {
        return s.to_string();
    }
    if match_case {
        return s.replace(find, with);
    }
    let lower = s.to_lowercase();
    let f = find.to_lowercase();
    // lowercasing can change byte lengths for a few scripts: fall back to exact matching then
    if lower.len() != s.len() || f.len() != find.len() {
        return s.replace(find, with);
    }
    let mut out = String::new();
    let mut i = 0;
    while let Some(pos) = lower[i..].find(&f) {
        out.push_str(&s[i..i + pos]);
        out.push_str(with);
        i += pos + f.len();
    }
    out.push_str(&s[i..]);
    out
}

fn title_case(s: &str) -> String {
    let mut out = String::new();
    let mut start = true;
    for c in s.chars() {
        if start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        start = c.is_whitespace() || c == '-' || c == '_' || c == '.';
    }
    out
}

fn apply_case(s: &str, c: Case) -> String {
    match c {
        Case::Keep => s.to_string(),
        Case::Lower => s.to_lowercase(),
        Case::Upper => s.to_uppercase(),
        Case::Title => title_case(s),
    }
}

impl Rules {
    /// The new name of the `index`-th selected item.
    pub fn apply(&self, name: &str, is_dir: bool, index: usize) -> String {
        let (mut stem, mut ext) = if self.include_ext { (name.to_string(), String::new()) } else { split_ext(name, is_dir) };
        if self.replace_on {
            stem = replace_all(&stem, &self.find, &self.with, self.match_case);
        }
        stem = apply_case(&stem, self.case);
        if self.include_ext && !is_dir {
            // the rules above saw the whole name; split again for the steps below
            let (s, e) = split_ext(&stem, false);
            stem = s;
            ext = e;
        }
        stem = format!("{}{stem}{}", self.prefix, self.suffix);
        if self.number_on {
            let n = self.number_start + self.number_step * index as i64;
            let num = if n < 0 {
                format!("-{:0width$}", -n, width = self.number_digits)
            } else {
                format!("{:0width$}", n, width = self.number_digits)
            };
            stem = match self.number_pos {
                NumPos::Before => format!("{num}{}{stem}", self.number_sep),
                NumPos::After => format!("{stem}{}{num}", self.number_sep),
                NumPos::Replace => format!("{}{num}", self.number_text),
            };
        }
        if self.ext_on && !is_dir {
            let e = self.ext.trim().trim_start_matches('.');
            ext = if e.is_empty() { String::new() } else { format!(".{e}") };
        }
        format!("{stem}{ext}")
    }
}

/// One planned rename.
#[derive(Clone, Debug)]
pub struct Row {
    pub old: String,
    pub new: String,
    pub problem: Option<String>,
}

/// Applies the rules to `items` (name, is folder) and checks the results against each other and
/// against the other names in the folder.
pub fn preview(rules: &Rules, items: &[(String, bool)], others: &HashSet<String>) -> Vec<Row> {
    let news: Vec<String> = items.iter().enumerate().map(|(i, (n, d))| rules.apply(n, *d, i)).collect();
    let mut rows = Vec::new();
    for (i, (old, _)) in items.iter().enumerate() {
        let new = news[i].clone();
        let problem = if new.trim().is_empty() {
            Some("empty name".to_string())
        } else if new.contains('/') {
            Some("names can't contain /".into())
        } else if news.iter().enumerate().any(|(j, n)| j != i && n == &new) {
            Some("same as another new name".into())
        } else if others.contains(&new) {
            Some("already in the folder".into())
        } else {
            None
        };
        rows.push(Row { old: old.clone(), new, problem });
    }
    rows
}

/// The renames to run, in an order that works when new names reuse old ones (a→b, b→a):
/// such items first go through a temporary name.
pub fn steps(rows: &[Row]) -> Vec<(String, String)> {
    let olds: HashSet<&str> = rows.iter().map(|r| r.old.as_str()).collect();
    let changed: Vec<&Row> = rows.iter().filter(|r| r.old != r.new).collect();
    let mut direct = Vec::new();
    let mut second = Vec::new();
    for (i, r) in changed.iter().enumerate() {
        if olds.contains(r.new.as_str()) {
            let tmp = format!(".flyexplorer-rename-{i}-{}", r.old);
            direct.push((r.old.clone(), tmp.clone()));
            second.push((tmp, r.new.clone()));
        } else {
            direct.push((r.old.clone(), r.new.clone()));
        }
    }
    direct.extend(second);
    direct
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let mut r = Rules { find: "IMG".into(), with: "Trip".into(), ..Default::default() };
        assert_eq!(r.apply("img_0001.JPG", false, 0), "Trip_0001.JPG");
        r.case = Case::Lower;
        r.ext_on = true;
        r.ext = "jpeg".into();
        assert_eq!(r.apply("IMG_1.JPG", false, 0), "trip_1.jpeg");
        let n = Rules {
            replace_on: false,
            number_on: true,
            number_pos: NumPos::Replace,
            number_text: "Beach ".into(),
            number_start: 5,
            number_step: 5,
            number_digits: 3,
            ..Default::default()
        };
        assert_eq!(n.apply("x.png", false, 2), "Beach 015.png");
        let t = Rules { case: Case::Title, prefix: "[".into(), suffix: "]".into(), ..Default::default() };
        assert_eq!(t.apply("my holiday-notes.txt", false, 0), "[My Holiday-Notes].txt");
        assert_eq!(t.apply("folder.v2", true, 0), "[Folder.V2]");
    }

    #[test]
    fn swaps_and_problems() {
        let r = Rules { find: "a".into(), with: "b".into(), match_case: true, ..Default::default() };
        let items = vec![("a".to_string(), false), ("x".to_string(), false)];
        let rows = preview(&r, &items, &HashSet::from(["b".to_string()]));
        assert_eq!(rows[0].problem.as_deref(), Some("already in the folder"));
        let swap = vec![
            Row { old: "a".into(), new: "b".into(), problem: None },
            Row { old: "b".into(), new: "a".into(), problem: None },
        ];
        let s = steps(&swap);
        assert_eq!(s.len(), 4);
        assert!(s[0].1.starts_with(".flyexplorer-rename"));
        assert_eq!(s[3].1, "a");
    }
}
