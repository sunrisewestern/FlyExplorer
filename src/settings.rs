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
    /// Favorite groups folded away in the sidebar.
    pub collapsed_groups: Vec<String>,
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
