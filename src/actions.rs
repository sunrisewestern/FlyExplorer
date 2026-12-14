//! Every command, its menu title and its keyboard shortcut. The menu bar, the keyboard,
//! context menus and Quick Open all go through these.

use egui::{Key, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Action {
    // windows & tabs
    NewWindow,
    CloseWindow,
    NewTab,
    ReopenTab,
    CloseTab,
    CloseAllTabs,
    PinTab,
    NextTab,
    PrevTab,
    // file
    NewFolder,
    NewFile,
    SaveAsTemplate,
    OpenTemplatesFolder,
    Open,
    OpenInNewTab,
    OpenInNewWindow,
    QuickLook,
    GetInfo,
    Permissions,
    Duplicate,
    MakeAlias,
    MakeSymlink,
    Rename,
    MultiRename,
    MoveToTrash,
    DeleteNow,
    EmptyTrash,
    Connect,
    Disconnect,
    DisconnectAll,
    // edit
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    InvertSelection,
    QuickSelect,
    CopyPath,
    CopyToOther,
    MoveToOther,
    SyncTo,
    Find,
    // view
    AsList,
    AsIcons,
    AsColumns,
    ShowHidden,
    KeepFoldersFirst,
    CalcSize,
    AutoSizes,
    SyncBrowsing,
    Refresh,
    SideBySide,
    TopBottom,
    SinglePane,
    ToggleSidebar,
    CustomizeToolbar,
    // go
    Back,
    Forward,
    Up,
    Home,
    GoToFolder,
    QuickOpen,
    OpenInOtherPane,
    SwapPanes,
    ClonePane,
    SwitchPane,
    OpenInTerminal,
    RevealInFinder,
    AddToFavorites,
    // app
    SaveWorkspace,
    Settings,
    CheckForUpdates,
}

const CMD: Modifiers = Modifiers { alt: false, ctrl: false, shift: false, mac_cmd: true, command: true };
const CMD_SHIFT: Modifiers = Modifiers { alt: false, ctrl: false, shift: true, mac_cmd: true, command: true };
const CMD_ALT: Modifiers = Modifiers { alt: true, ctrl: false, shift: false, mac_cmd: true, command: true };
const CMD_CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: true, command: true };
const CTRL: Modifiers = Modifiers { alt: false, ctrl: true, shift: false, mac_cmd: false, command: false };
const CTRL_SHIFT: Modifiers = Modifiers { alt: false, ctrl: true, shift: true, mac_cmd: false, command: false };
const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers { alt: false, ctrl: false, shift: true, mac_cmd: false, command: false };

impl Action {
    pub const ALL: [Action; 73] = [
        Action::NewWindow,
        Action::CloseWindow,
        Action::NewTab,
        Action::ReopenTab,
        Action::CloseTab,
        Action::CloseAllTabs,
        Action::PinTab,
        Action::NextTab,
        Action::PrevTab,
        Action::NewFolder,
        Action::NewFile,
        Action::SaveAsTemplate,
        Action::OpenTemplatesFolder,
        Action::Open,
        Action::OpenInNewTab,
        Action::OpenInNewWindow,
        Action::QuickLook,
        Action::GetInfo,
        Action::Permissions,
        Action::Duplicate,
        Action::MakeAlias,
        Action::MakeSymlink,
        Action::Rename,
        Action::MultiRename,
        Action::MoveToTrash,
        Action::DeleteNow,
        Action::EmptyTrash,
        Action::Connect,
        Action::Disconnect,
        Action::DisconnectAll,
        Action::Undo,
        Action::Redo,
        Action::Cut,
        Action::Copy,
        Action::Paste,
        Action::SelectAll,
        Action::InvertSelection,
        Action::QuickSelect,
        Action::CopyPath,
        Action::CopyToOther,
        Action::MoveToOther,
        Action::SyncTo,
        Action::Find,
        Action::AsList,
        Action::AsIcons,
        Action::AsColumns,
        Action::ShowHidden,
        Action::KeepFoldersFirst,
        Action::CalcSize,
        Action::AutoSizes,
        Action::SyncBrowsing,
        Action::Refresh,
        Action::SideBySide,
        Action::TopBottom,
        Action::SinglePane,
        Action::ToggleSidebar,
        Action::CustomizeToolbar,
        Action::Back,
        Action::Forward,
        Action::Up,
        Action::Home,
        Action::GoToFolder,
        Action::QuickOpen,
        Action::OpenInOtherPane,
        Action::SwapPanes,
        Action::ClonePane,
        Action::SwitchPane,
        Action::OpenInTerminal,
        Action::RevealInFinder,
        Action::AddToFavorites,
        Action::SaveWorkspace,
        Action::Settings,
        Action::CheckForUpdates,
    ];

    pub fn label(self) -> &'static str {
        use Action::*;
        match self {
            NewWindow => "New Window",
            CloseWindow => "Close Window",
            NewTab => "New Tab",
            ReopenTab => "Reopen Closed Tab",
            CloseTab => "Close Tab",
            CloseAllTabs => "Close All Tabs in Pane",
            PinTab => "Pin Tab",
            NextTab => "Next Tab",
            PrevTab => "Previous Tab",
            NewFolder => "New Folder…",
            NewFile => "New File…",
            SaveAsTemplate => "Save as Template",
            OpenTemplatesFolder => "Open Templates Folder",
            Open => "Open",
            OpenInNewTab => "Open in New Tab",
            OpenInNewWindow => "Open in New Window",
            QuickLook => "Quick Look",
            GetInfo => "Get Info",
            Permissions => "Permissions…",
            Duplicate => "Duplicate",
            MakeAlias => "Make Alias",
            MakeSymlink => "Make Symbolic Link",
            Rename => "Rename…",
            MultiRename => "Multi-Rename…",
            MoveToTrash => "Move to Trash",
            DeleteNow => "Delete Immediately…",
            EmptyTrash => "Empty Trash…",
            Connect => "Connect to Server…",
            Disconnect => "Disconnect",
            DisconnectAll => "Disconnect All Servers",
            Undo => "Undo",
            Redo => "Redo",
            Cut => "Cut",
            Copy => "Copy",
            Paste => "Paste",
            SelectAll => "Select All",
            InvertSelection => "Invert Selection",
            QuickSelect => "Quick Select…",
            CopyPath => "Copy Path",
            CopyToOther => "Copy to Other Pane",
            MoveToOther => "Move to Other Pane",
            SyncTo => "Sync to…",
            Find => "Find…",
            AsList => "as List",
            AsIcons => "as Icons",
            AsColumns => "as Columns",
            ShowHidden => "Show Hidden Files",
            KeepFoldersFirst => "Keep Folders on Top",
            CalcSize => "Calculate Folder Size",
            AutoSizes => "Always Calculate Folder Sizes",
            SyncBrowsing => "Mirror Browsing",
            Refresh => "Refresh",
            SideBySide => "Panes Side by Side",
            TopBottom => "Panes Top and Bottom",
            SinglePane => "Single Pane",
            ToggleSidebar => "Show Sidebar",
            CustomizeToolbar => "Customize Toolbar…",
            Back => "Back",
            Forward => "Forward",
            Up => "Enclosing Folder",
            Home => "Home",
            GoToFolder => "Go to Folder…",
            QuickOpen => "Quick Open…",
            OpenInOtherPane => "Open in Other Pane",
            SwapPanes => "Swap Panes",
            ClonePane => "Clone Pane",
            SwitchPane => "Switch Pane",
            OpenInTerminal => "Open in Terminal",
            RevealInFinder => "Reveal in Finder",
            AddToFavorites => "Add to Favorites",
            SaveWorkspace => "Save Workspace…",
            Settings => "Settings…",
            CheckForUpdates => "Check for Updates…",
        }
    }

    /// The shortcuts that trigger it; the first is shown in menus.
    pub fn keys(self) -> &'static [(Modifiers, Key)] {
        use Action::*;
        match self {
            NewWindow => &[(CMD, Key::N)],
            NewTab => &[(CMD, Key::T)],
            ReopenTab => &[(CMD_SHIFT, Key::T)],
            CloseTab => &[(CMD, Key::W)],
            CloseAllTabs => &[(CMD_SHIFT, Key::W)],
            NextTab => &[(CTRL, Key::Tab), (CMD_SHIFT, Key::CloseBracket)],
            PrevTab => &[(CTRL_SHIFT, Key::Tab), (CMD_SHIFT, Key::OpenBracket)],
            NewFolder => &[(CMD_SHIFT, Key::N), (NONE, Key::F7)],
            NewFile => &[(CMD_ALT, Key::N)],
            Open => &[(CMD, Key::O), (NONE, Key::Enter), (CMD, Key::ArrowDown)],
            QuickLook => &[(NONE, Key::Space), (CMD, Key::Y)],
            GetInfo => &[(CMD, Key::I)],
            Permissions => &[(CMD_ALT, Key::I)],
            Duplicate => &[(CMD, Key::D)],
            MakeAlias => &[(CMD_CTRL, Key::A)],
            Rename => &[(NONE, Key::F2)],
            MultiRename => &[(CMD_SHIFT, Key::R), (SHIFT, Key::F2)],
            MoveToTrash => &[(CMD, Key::Backspace), (NONE, Key::Delete), (NONE, Key::F8)],
            DeleteNow => &[(CMD_ALT, Key::Backspace), (SHIFT, Key::F8)],
            EmptyTrash => &[(CMD_SHIFT, Key::Backspace)],
            Connect => &[(CMD, Key::K)],
            Disconnect => &[(CMD, Key::E)],
            Undo => &[(CMD, Key::Z)],
            Redo => &[(CMD_SHIFT, Key::Z)],
            Cut => &[(CMD, Key::X)],
            Copy => &[(CMD, Key::C)],
            Paste => &[(CMD, Key::V)],
            SelectAll => &[(CMD, Key::A)],
            InvertSelection => &[(CMD_SHIFT, Key::I)],
            QuickSelect => &[(CMD_ALT, Key::A)],
            CopyPath => &[(CMD_ALT, Key::C)],
            CopyToOther => &[(NONE, Key::F5)],
            MoveToOther => &[(NONE, Key::F6)],
            SyncTo => &[(CMD_SHIFT, Key::S)],
            Find => &[(CMD, Key::F)],
            AsList => &[(CMD_ALT, Key::Num1)],
            AsIcons => &[(CMD_ALT, Key::Num2)],
            AsColumns => &[(CMD_ALT, Key::Num3)],
            ShowHidden => &[(CMD_SHIFT, Key::Period)],
            CalcSize => &[(CMD_ALT, Key::L)],
            SyncBrowsing => &[(CMD_SHIFT, Key::B)],
            Refresh => &[(CMD, Key::R)],
            SinglePane => &[(CMD_ALT, Key::U)],
            ToggleSidebar => &[(CMD_CTRL, Key::S)],
            Back => &[(CMD, Key::OpenBracket)],
            Forward => &[(CMD, Key::CloseBracket)],
            Up => &[(CMD, Key::ArrowUp), (NONE, Key::Backspace)],
            Home => &[(CMD_SHIFT, Key::H)],
            GoToFolder => &[(CMD_SHIFT, Key::G)],
            QuickOpen => &[(CMD, Key::P)],
            OpenInOtherPane => &[(CMD_ALT, Key::O)],
            SwapPanes => &[(CMD, Key::U)],
            ClonePane => &[(CMD_SHIFT, Key::U)],
            SwitchPane => &[(NONE, Key::Tab)],
            OpenInTerminal => &[(CMD_ALT, Key::T)],
            RevealInFinder => &[(CMD_ALT, Key::R)],
            AddToFavorites => &[(CMD_CTRL, Key::T)],
            SaveWorkspace => &[(CMD_ALT, Key::W)],
            Settings => &[(CMD, Key::Comma)],
            CloseWindow | PinTab | MakeSymlink | SaveAsTemplate | OpenTemplatesFolder | AutoSizes | KeepFoldersFirst | OpenInNewTab | OpenInNewWindow | DisconnectAll | SideBySide | TopBottom | CustomizeToolbar | CheckForUpdates => &[],
        }
    }

    /// The name used for it in the settings file.
    pub fn name(self) -> String {
        format!("{self:?}")
    }

    pub fn from_name(n: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|a| a.name() == n)
    }
}

pub type Chord = (Modifiers, Key);

/// The shortcuts in use: the defaults, with the ones the person changed in Settings.
#[derive(Clone, Default)]
pub struct Keymap {
    map: std::collections::HashMap<Action, Vec<Chord>>,
}

impl Keymap {
    pub fn new(overrides: &std::collections::BTreeMap<String, Vec<String>>) -> Self {
        let mut map = std::collections::HashMap::new();
        for a in Action::ALL {
            let keys = match overrides.get(&a.name()) {
                Some(list) => list.iter().filter_map(|t| parse_chord(t)).collect(),
                None => a.keys().to_vec(),
            };
            map.insert(a, keys);
        }
        Keymap { map }
    }

    pub fn keys(&self, a: Action) -> &[Chord] {
        self.map.get(&a).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// The first shortcut, as menus show it.
    pub fn shortcut(&self, a: Action) -> String {
        self.keys(a).first().map(|(m, k)| shortcut_text(*m, *k)).unwrap_or_default()
    }

    /// The action whose shortcut was pressed this frame, if any.
    pub fn from_keys(&self, i: &egui::InputState) -> Option<Action> {
        Action::ALL.into_iter().find(|a| self.keys(*a).iter().any(|(m, k)| pressed_exact(i, *m, *k)))
    }

    /// Another action that already uses this chord.
    pub fn user_of(&self, chord: Chord, except: Action) -> Option<Action> {
        let t = shortcut_text(chord.0, chord.1);
        Action::ALL.into_iter().find(|a| *a != except && self.keys(*a).iter().any(|(m, k)| shortcut_text(*m, *k) == t))
    }
}

/// "cmd+shift+T" for the settings file.
pub fn chord_to_string(m: Modifiers, k: Key) -> String {
    let mut parts = Vec::new();
    if m.ctrl {
        parts.push("ctrl");
    }
    if m.alt {
        parts.push("alt");
    }
    if m.shift {
        parts.push("shift");
    }
    if m.command {
        parts.push("cmd");
    }
    parts.push(k.name());
    parts.join("+")
}

pub fn parse_chord(t: &str) -> Option<Chord> {
    let mut m = Modifiers::NONE;
    let mut key = None;
    for part in t.split('+') {
        match part.trim().to_lowercase().as_str() {
            "ctrl" | "control" => m.ctrl = true,
            "alt" | "option" | "opt" => m.alt = true,
            "shift" => m.shift = true,
            "cmd" | "command" => {
                m.command = true;
                m.mac_cmd = true;
            }
            _ => key = Key::from_name(part.trim()),
        }
    }
    key.map(|k| (m, k))
}

pub fn shortcut_text(m: Modifiers, k: Key) -> String {
    let mut s = String::new();
    if m.ctrl {
        s.push('⌃');
    }
    if m.alt {
        s.push('⌥');
    }
    if m.shift {
        s.push('⇧');
    }
    if m.command {
        s.push('⌘');
    }
    let key = match k {
        Key::Backspace => "⌫".to_string(),
        Key::Delete => "⌦".into(),
        Key::Enter => "↩".into(),
        Key::Tab => "⇥".into(),
        Key::Space => "Space".into(),
        Key::ArrowUp => "↑".into(),
        Key::ArrowDown => "↓".into(),
        Key::OpenBracket => "[".into(),
        Key::CloseBracket => "]".into(),
        Key::Period => ".".into(),
        Key::Comma => ",".into(),
        Key::ArrowLeft => "←".into(),
        Key::ArrowRight => "→".into(),
        Key::Escape => "⎋".into(),
        k => k.symbol_or_name().to_string(),
    };
    s + &key
}

/// Whether `key` was pressed this frame with exactly these modifiers.
pub fn pressed_exact(i: &egui::InputState, m: Modifiers, key: Key) -> bool {
    i.events.iter().any(|e| match e {
        egui::Event::Key { key: k, pressed: true, modifiers, .. } => {
            *k == key && modifiers.alt == m.alt && modifiers.shift == m.shift && modifiers.ctrl == m.ctrl && modifiers.command == m.command
        }
        _ => false,
    })
}

/// Subsequence match ("gtf" matches "Go to Folder"), better scores first.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut qi = 0;
    let mut score = 0;
    let mut prev_match = false;
    for (i, c) in t.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            let word_start = i == 0 || !t[i - 1].is_alphanumeric();
            score += if word_start { 8 } else if prev_match { 5 } else { 1 };
            qi += 1;
            prev_match = true;
        } else {
            prev_match = false;
        }
    }
    if qi == q.len() { Some(score * 100 / (t.len() as i32 + 10)) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for a in Action::ALL {
            for (m, k) in a.keys() {
                assert!(seen.insert(shortcut_text(*m, *k)), "{a:?} reuses {}", shortcut_text(*m, *k));
            }
        }
        let km = Keymap::new(&Default::default());
        assert_eq!(km.shortcut(Action::Redo), "⇧⌘Z");
        for a in Action::ALL {
            for (m, k) in a.keys() {
                assert_eq!(parse_chord(&chord_to_string(*m, *k)).map(|c| shortcut_text(c.0, c.1)), Some(shortcut_text(*m, *k)));
            }
        }
        let mut o = std::collections::BTreeMap::new();
        o.insert("NewTab".to_string(), vec!["ctrl+alt+N".to_string()]);
        o.insert("Refresh".to_string(), vec![]);
        let km = Keymap::new(&o);
        assert_eq!(km.shortcut(Action::NewTab), "⌃⌥N");
        assert!(km.keys(Action::Refresh).is_empty());
    }

    #[test]
    fn fuzzy() {
        assert!(fuzzy_score("gtf", "Go to Folder…").is_some());
        assert!(fuzzy_score("xyz", "Go to Folder…").is_none());
        assert!(fuzzy_score("down", "Downloads").unwrap() > fuzzy_score("down", "Markdown notes").unwrap());
    }
}
