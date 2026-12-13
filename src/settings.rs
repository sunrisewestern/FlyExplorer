//! App settings and saved workspaces, kept as JSON next to the favorites.

use crate::favorites::{app_dir, Favorite};
use serde::{Deserialize, Serialize};

/// What to do when a copied item's name already exists at the destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// Ask each time (the dialog's answer then applies to the whole transfer).
    Ask,
    Replace,
    Skip,
    /// Keep both: the new copy gets a free name ("photo 2.jpg").
    Rename,
    /// Replace only when the item being copied is newer.
    Newer,
}

impl Policy {
    pub const ALL: [Policy; 5] = [Policy::Ask, Policy::Replace, Policy::Skip, Policy::Rename, Policy::Newer];

    pub fn title(self) -> &'static str {
        match self {
            Policy::Ask => "Ask each time",
            Policy::Replace => "Replace",
            Policy::Skip => "Skip",
            Policy::Rename => "Keep both (rename)",
            Policy::Newer => "Replace if newer",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    #[default]
    List,
    Icons,
    Columns,
}

/// How the two panes share the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    /// Left and right.
    #[default]
    Vertical,
    /// Top and bottom.
    Horizontal,
}

/// Optional list-view columns (Name is always shown first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListColumn {
    DateModified,
    DateCreated,
    Size,
    Kind,
    Permissions,
    Tags,
    Extension,
}

impl ListColumn {
    pub const ALL: [ListColumn; 7] = [
        ListColumn::DateModified,
        ListColumn::DateCreated,
        ListColumn::Size,
        ListColumn::Kind,
        ListColumn::Permissions,
        ListColumn::Tags,
        ListColumn::Extension,
    ];

    pub fn title(self) -> &'static str {
        match self {
            ListColumn::DateModified => "Date Modified",
            ListColumn::DateCreated => "Date Created",
            ListColumn::Size => "Size",
            ListColumn::Kind => "Kind",
            ListColumn::Permissions => "Permissions",
            ListColumn::Tags => "Tags",
            ListColumn::Extension => "Extension",
        }
    }

    pub fn default_width(self) -> f32 {
        match self {
            ListColumn::DateModified => 170.0,
            ListColumn::DateCreated => 170.0,
            ListColumn::Size => 80.0,
            ListColumn::Kind => 120.0,
            ListColumn::Permissions => 96.0,
            ListColumn::Tags => 110.0,
            ListColumn::Extension => 72.0,
        }
    }

    pub fn right_align(self) -> bool {
        matches!(self, ListColumn::Size)
    }

    pub fn default_visible() -> Vec<ListColumn> {
        vec![ListColumn::DateModified, ListColumn::Size, ListColumn::Kind]
    }
}

/// How files in a pane can be grouped into sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    #[default]
    None,
    Kind,
    DateModified,
    Size,
    NameInitial,
    Tags,
}

impl GroupBy {
    pub const ALL: [GroupBy; 6] = [
        GroupBy::None,
        GroupBy::Kind,
        GroupBy::DateModified,
        GroupBy::Size,
        GroupBy::NameInitial,
        GroupBy::Tags,
    ];

    pub fn title(self) -> &'static str {
        match self {
            GroupBy::None => "None",
            GroupBy::Kind => "Kind",
            GroupBy::DateModified => "Date Modified",
            GroupBy::Size => "Size",
            GroupBy::NameInitial => "Name",
            GroupBy::Tags => "Tags",
        }
    }
}

/// Terminal apps "Open in Terminal" can use; anything else is opened by its app name.
pub const TERMINALS: [&str; 7] = ["Terminal", "iTerm", "Ghostty", "Warp", "WezTerm", "kitty", "Alacritty"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub policy: Policy,
    pub retry: bool,
    pub retries: u32,
    pub retry_delay_secs: u64,
    pub show_hidden: bool,
    /// Work out folder sizes on this Mac as soon as a folder is shown.
    pub auto_folder_sizes: bool,
    /// Recently visited folders on this Mac, newest first (for Quick Open).
    pub recent: Vec<String>,
    /// Favorite groups folded away in the sidebar (before the sidebar had its own file).
    pub collapsed_groups: Vec<String>,
    pub split: Split,
    /// Show only the active pane.
    pub single_pane: bool,
    /// Share of the window the first pane gets.
    pub split_ratio: f32,
    pub sidebar_width: f32,
    pub sidebar_hidden: bool,
    /// The app "Open in Terminal" uses ("Terminal", "iTerm", ... or any app name).
    pub terminal: String,
    /// List view widths of Date Modified, Size and Kind; Name takes the rest.
    pub col_widths: [f32; 3],
    /// Which optional columns are shown in List view, in display order.
    pub visible_columns: Vec<ListColumn>,
    /// Widths for columns other than DateModified / Size / Kind.
    pub extra_col_widths: std::collections::BTreeMap<ListColumn, f32>,
    /// Keyboard shortcuts changed from the defaults: action name -> chords like "cmd+shift+T".
    /// An empty list means the action has no shortcut.
    pub shortcuts: std::collections::BTreeMap<String, Vec<String>>,
    /// Use rsync for Sync to… between this Mac and an SFTP server when the server has it.
    pub sync_rsync: bool,
    /// The toolbar's buttons, in order (see ui::TOOL_ITEMS); "space" starts a new group.
    pub toolbar: Vec<String>,
    /// macOS Liquid Glass window translucency.
    pub liquid_glass: bool,
    /// Reopen the previous session's open tabs and closed-tab history on launch.
    pub reopen_last_tabs: bool,
    /// Keep folders above files when sorting.
    pub folders_first: bool,
    /// List view: folders get a disclosure triangle that unfolds them in place.
    pub fold_folders: bool,
    /// Default grouping for newly opened tabs.
    pub default_group_by: GroupBy,
    /// Color theme.
    pub theme: crate::theme::ThemeId,
    /// Show pictures, videos and PDFs as thumbnails in Icon view.
    pub thumbnails: bool,
    /// Also for files on FTP, SFTP and WebDAV servers (each file is downloaded once).
    pub remote_thumbnails: bool,
    /// Largest server file downloaded for a thumbnail, in MB.
    pub remote_thumb_max_mb: u32,
    /// Ask GitHub once a day whether there is a newer release.
    pub auto_update_check: bool,
    /// When GitHub last answered, in seconds since 1970 (0: never).
    pub last_update_check: u64,
    /// The version the person chose to skip: the automatic check doesn't mention it.
    pub skipped_version: String,
}

pub fn default_toolbar() -> Vec<String> {
    ["view", "sort", "layout", "space", "newfolder", "info", "trash", "terminal", "connect", "space", "hidden", "mirror", "sync"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Strips leading/trailing `"space"` tokens and collapses consecutive `"space"` tokens.
pub fn normalize_toolbar(items: &mut Vec<String>) {
    let mut out = Vec::with_capacity(items.len());
    for id in items.drain(..) {
        if id == "space" {
            if !out.is_empty() && out.last().map(|s: &String| s.as_str()) != Some("space") {
                out.push(id);
            }
        } else if id != "up" {
            // "up" (Enclosing Folder) now always sits beside Back and Forward
            out.push(id);
        }
    }
    while out.last().map(|s| s.as_str()) == Some("space") {
        out.pop();
    }
    *items = out;
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            policy: Policy::Ask,
            retry: true,
            retries: 3,
            retry_delay_secs: 3,
            show_hidden: false,
            auto_folder_sizes: false,
            recent: Vec::new(),
            collapsed_groups: Vec::new(),
            split: Split::Vertical,
            single_pane: false,
            split_ratio: 0.5,
            sidebar_width: 190.0,
            sidebar_hidden: false,
            terminal: "Terminal".into(),
            col_widths: [170.0, 80.0, 120.0],
            visible_columns: ListColumn::default_visible(),
            extra_col_widths: Default::default(),
            shortcuts: Default::default(),
            sync_rsync: true,
            toolbar: default_toolbar(),
            liquid_glass: true,
            reopen_last_tabs: true,
            folders_first: true,
            fold_folders: true,
            default_group_by: GroupBy::None,
            theme: crate::theme::ThemeId::FinderLight,
            thumbnails: true,
            remote_thumbnails: true,
            remote_thumb_max_mb: 20,
            auto_update_check: true,
            last_update_check: 0,
            skipped_version: String::new(),
        }
    }
}

impl Settings {
    pub fn col_width(&self, col: ListColumn) -> f32 {
        let raw = match col {
            ListColumn::DateModified => self.col_widths[0],
            ListColumn::Size => self.col_widths[1],
            ListColumn::Kind => self.col_widths[2],
            other => self.extra_col_widths.get(&other).copied().unwrap_or_else(|| other.default_width()),
        };
        if raw.is_finite() { raw.max(50.0) } else { col.default_width() }
    }

    pub fn set_col_width(&mut self, col: ListColumn, w: f32) {
        let clamped = if w.is_finite() { w.max(50.0) } else { col.default_width() };
        match col {
            ListColumn::DateModified => self.col_widths[0] = clamped,
            ListColumn::Size => self.col_widths[1] = clamped,
            ListColumn::Kind => self.col_widths[2] = clamped,
            other => {
                self.extra_col_widths.insert(other, clamped);
            }
        }
    }

    pub fn load() -> Self {
        std::fs::read_to_string(app_dir().join("settings.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(app_dir().join("settings.json"), t);
        }
    }

    pub fn note_recent(&mut self, path: &str) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_string());
        self.recent.truncate(40);
    }
}

/// One tab of a saved workspace.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsTab {
    /// The server, or None for this Mac. The password is looked up in the Keychain.
    pub server: Option<Favorite>,
    pub path: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub view: ViewMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
    pub sides: [Vec<WsTab>; 2],
    pub current: [usize; 2],
    pub active: usize,
}

pub fn load_workspaces() -> Vec<Workspace> {
    std::fs::read_to_string(app_dir().join("workspaces.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_workspaces(list: &[Workspace]) {
    if let Ok(t) = serde_json::to_string_pretty(list) {
        let _ = std::fs::write(app_dir().join("workspaces.json"), t);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedClosedTab {
    pub side: usize,
    pub server: Option<Favorite>,
    pub path: String,
    #[serde(default)]
    pub view: ViewMode,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowSession {
    pub sides: [Vec<WsTab>; 2],
    #[serde(default)]
    pub current: [usize; 2],
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub pos: Option<[f32; 2]>,
    #[serde(default)]
    pub size: Option<[f32; 2]>,
    #[serde(default)]
    pub maximized: bool,
    /// The workspace the window had open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub sides: [Vec<WsTab>; 2],
    pub current: [usize; 2],
    pub active: usize,
    pub closed: Vec<SavedClosedTab>,
    pub windows: Vec<WindowSession>,
}

impl Session {
    pub fn window_list(&self) -> Vec<WindowSession> {
        if !self.windows.is_empty() {
            return self.windows.clone();
        }
        if !self.sides[0].is_empty() || !self.sides[1].is_empty() {
            return vec![WindowSession {
                sides: self.sides.clone(),
                current: self.current,
                active: self.active,
                pos: None,
                size: None,
                maximized: false,
                workspace: None,
            }];
        }
        Vec::new()
    }
}

pub fn load_session() -> Option<Session> {
    std::fs::read_to_string(app_dir().join("session.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

pub fn save_session(s: &Session) {
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(app_dir().join("session.json"), t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_toolbar_spaces_and_legacy_json() {
        let mut items: Vec<String> = ["space", "view", "space", "space", "sort", "space"].iter().map(|s| s.to_string()).collect();
        normalize_toolbar(&mut items);
        assert_eq!(items, vec!["view", "space", "sort"]);

        let legacy: Settings = serde_json::from_str(r#"{"show_hidden": true, "col_widths": [150.0, 90.0, 110.0]}"#).unwrap();
        assert!(legacy.show_hidden);
        assert!(legacy.liquid_glass);
        assert!(legacy.reopen_last_tabs);
        assert!(legacy.folders_first);
        assert_eq!(legacy.theme, crate::theme::ThemeId::FinderLight);
        assert_eq!(legacy.visible_columns, ListColumn::default_visible());
        assert_eq!(legacy.col_width(ListColumn::Size), 90.0);
    }

    #[test]
    fn session_multi_window_and_legacy_migration() {
        let legacy_json = r#"{
            "sides": [[{"path": "/tmp", "pinned": false}], [{"path": "/var", "pinned": true}]],
            "current": [0, 0],
            "active": 1
        }"#;
        let legacy: Session = serde_json::from_str(legacy_json).unwrap();
        let migrated = legacy.window_list();
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].sides[0][0].path, "/tmp");
        assert_eq!(migrated[0].sides[1][0].path, "/var");
        assert!(migrated[0].sides[1][0].pinned);
        assert_eq!(migrated[0].active, 1);
        assert_eq!(migrated[0].pos, None);
        assert_eq!(migrated[0].size, None);
        assert!(!migrated[0].maximized);

        let multi = Session {
            windows: vec![
                WindowSession {
                    sides: legacy.sides.clone(),
                    current: [0, 0],
                    active: 0,
                    pos: Some([120.0, 80.0]),
                    size: Some([1400.0, 900.0]),
                    maximized: false,
                    workspace: Some("Work".into()),
                },
                WindowSession {
                    sides: [vec![WsTab { server: None, path: "/Users".into(), pinned: false, view: ViewMode::Icons }], vec![]],
                    current: [0, 0],
                    active: 0,
                    pos: Some([180.0, 140.0]),
                    size: Some([1100.0, 700.0]),
                    maximized: true,
                    workspace: None,
                },
            ],
            ..Default::default()
        };
        let encoded = serde_json::to_string(&multi).unwrap();
        let decoded: Session = serde_json::from_str(&encoded).unwrap();
        let list = decoded.window_list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].pos, Some([120.0, 80.0]));
        assert_eq!(list[0].size, Some([1400.0, 900.0]));
        assert!(!list[0].maximized);
        assert_eq!(list[0].workspace.as_deref(), Some("Work"));
        assert_eq!(list[1].workspace, None);
        assert_eq!(list[1].sides[0][0].path, "/Users");
        assert_eq!(list[1].pos, Some([180.0, 140.0]));
        assert_eq!(list[1].size, Some([1100.0, 700.0]));
        assert!(list[1].maximized);
    }
}
