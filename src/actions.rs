//! Every command, its menu title and its keyboard shortcut. The menu bar, the keyboard,
//! context menus and Quick Open all go through these.

use egui::{Key, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Action {
    // tabs
    NewTab,
    CloseTab,
    PinTab,
    NextTab,
    PrevTab,
    // file
    NewFolder,
    NewFile,
    Open,
    QuickLook,
    GetInfo,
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
    // edit
    Undo,
    Redo,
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
    CalcSize,
    AutoSizes,
    SyncBrowsing,
    Refresh,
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
    // app
    SaveWorkspace,
    Settings,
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
    pub const ALL: [Action; 52] = [
        Action::NewTab,
        Action::CloseTab,
        Action::PinTab,
        Action::NextTab,
        Action::PrevTab,
        Action::NewFolder,
        Action::NewFile,
        Action::Open,
        Action::QuickLook,
        Action::GetInfo,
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
        Action::Undo,
        Action::Redo,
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
        Action::CalcSize,
        Action::AutoSizes,
        Action::SyncBrowsing,
        Action::Refresh,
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
        Action::SaveWorkspace,
        Action::Settings,
    ];

    pub fn label(self) -> &'static str {
        use Action::*;
        match self {
            NewTab => "New Tab",
            CloseTab => "Close Tab",
            PinTab => "Pin Tab",
            NextTab => "Next Tab",
            PrevTab => "Previous Tab",
            NewFolder => "New Folder…",
            NewFile => "New File…",
            Open => "Open",
            QuickLook => "Quick Look",
            GetInfo => "Get Info",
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
            Undo => "Undo",
            Redo => "Redo",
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
            CalcSize => "Calculate Folder Size",
            AutoSizes => "Always Calculate Folder Sizes",
            SyncBrowsing => "Sync Browsing",
            Refresh => "Refresh",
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
            SaveWorkspace => "Save Workspace…",
            Settings => "Settings…",
        }
    }

    /// The shortcuts that trigger it; the first is shown in menus.
    pub fn keys(self) -> &'static [(Modifiers, Key)] {
        use Action::*;
        match self {
            NewTab => &[(CMD, Key::T)],
            CloseTab => &[(CMD, Key::W)],
            NextTab => &[(CTRL, Key::Tab), (CMD_SHIFT, Key::CloseBracket)],
            PrevTab => &[(CTRL_SHIFT, Key::Tab), (CMD_SHIFT, Key::OpenBracket)],
            NewFolder => &[(CMD_SHIFT, Key::N), (NONE, Key::F7)],
            NewFile => &[(CMD_ALT, Key::N)],
            Open => &[(CMD, Key::O), (NONE, Key::Enter), (CMD, Key::ArrowDown)],
            QuickLook => &[(NONE, Key::Space), (CMD, Key::Y)],
            GetInfo => &[(CMD, Key::I)],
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
            SaveWorkspace => &[(CMD_ALT, Key::W)],
            Settings => &[(CMD, Key::Comma)],
            PinTab | MakeSymlink | AutoSizes => &[],
        }
    }

    pub fn shortcut(self) -> String {
        self.keys().first().map(|(m, k)| shortcut_text(*m, *k)).unwrap_or_default()
    }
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

/// The action whose shortcut was pressed this frame, if any.
pub fn from_keys(i: &egui::InputState) -> Option<Action> {
    Action::ALL.into_iter().find(|a| a.keys().iter().any(|(m, k)| pressed_exact(i, *m, *k)))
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
        assert_eq!(Action::Redo.shortcut(), "⇧⌘Z");
    }

    #[test]
    fn fuzzy() {
        assert!(fuzzy_score("gtf", "Go to Folder…").is_some());
        assert!(fuzzy_score("xyz", "Go to Folder…").is_none());
        assert!(fuzzy_score("down", "Downloads").unwrap() > fuzzy_score("down", "Markdown notes").unwrap());
    }
}
