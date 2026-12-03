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
    /// Keyboard shortcuts changed from the defaults: action name -> chords like "cmd+shift+T".
    /// An empty list means the action has no shortcut.
    pub shortcuts: std::collections::BTreeMap<String, Vec<String>>,
    /// Use rsync for Sync to… between this Mac and an SFTP server when the server has it.
    pub sync_rsync: bool,
    /// The toolbar's buttons, in order (see ui::TOOL_ITEMS); "space" starts a new group.
    pub toolbar: Vec<String>,
}

pub fn default_toolbar() -> Vec<String> {
    ["view", "layout", "space", "newfolder", "info", "trash", "terminal", "connect", "space", "hidden", "mirror", "sync"].iter().map(|s| s.to_string()).collect()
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
            shortcuts: Default::default(),
            sync_rsync: true,
            toolbar: default_toolbar(),
        }
    }
}

impl Settings {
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
