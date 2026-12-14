//! The sidebar's contents: groups the person can fold, rename, add and reorder, holding
//! folders on this Mac, saved servers and folders on servers. The "Locations" group lists
//! the disks, mounted shares and nearby computers by itself. Kept in sidebar.json; server details stay in favorites.json.

use crate::favorites::{app_dir, Favorite};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Item {
    /// A folder on this Mac.
    Folder { name: String, path: String },
    /// A saved server (see favorites.json).
    Server { fav: u64 },
    /// A folder on a saved server.
    Remote { fav: u64, name: String, path: String },
}

impl Item {
    pub fn fav(&self) -> Option<u64> {
        match self {
            Item::Server { fav } | Item::Remote { fav, .. } => Some(*fav),
            Item::Folder { .. } => None,
        }
    }

    pub fn title(&self, favs: &[Favorite]) -> String {
        match self {
            Item::Folder { name, .. } | Item::Remote { name, .. } if !name.trim().is_empty() => name.clone(),
            Item::Folder { path, .. } => leaf(path),
            Item::Remote { path, fav, .. } => {
                let l = leaf(path);
                if l.is_empty() { favs.iter().find(|f| f.id == *fav).map(|f| f.display_name()).unwrap_or_default() } else { l }
            }
            Item::Server { fav } => favs.iter().find(|f| f.id == *fav).map(|f| f.display_name()).unwrap_or_else(|| "Server".into()),
        }
    }

    pub fn set_title(&mut self, t: String) {
        match self {
            Item::Folder { name, .. } | Item::Remote { name, .. } => *name = t,
            Item::Server { .. } => {}
        }
    }
}

fn leaf(path: &str) -> String {
    if path == "/" {
        return "Macintosh HD".into();
    }
    if Some(path.to_string()) == dirs::home_dir().map(|h| h.to_string_lossy().to_string()) {
        return std::env::var("USER").unwrap_or_else(|_| "Home".into());
    }
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    /// Made by the person (or the starting "Favorites").
    Custom,
    /// Where new saved servers go.
    Servers,
    /// The disks and mounted shares, and the computers nearby, listed automatically.
    Devices,
    /// The saved workspaces, listed automatically.
    Workspaces,
}

impl GroupKind {
    /// Whether folders and servers can be put in it (the automatic lists can't take any).
    pub fn holds_items(self) -> bool {
        matches!(self, GroupKind::Custom | GroupKind::Servers)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    pub id: u64,
    pub name: String,
    pub kind: GroupKind,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Sidebar {
    pub groups: Vec<Group>,
    /// Network (in Locations) is unfolded and shows the computers found nearby.
    #[serde(default)]
    pub network_open: bool,
}

impl Sidebar {
    pub fn load(favs: &[Favorite], legacy_collapsed: &[String]) -> Self {
        let mut s: Sidebar = std::fs::read_to_string(app_dir().join("sidebar.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| Sidebar::starting(favs, legacy_collapsed));
        s.reconcile(favs);
        s
    }

    pub fn save(&self) {
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(app_dir().join("sidebar.json"), t);
        }
    }

    /// What a new sidebar holds: Locations, Favorites, saved servers, and Workspaces.
    fn starting(favs: &[Favorite], legacy_collapsed: &[String]) -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        let folder = |p: std::path::PathBuf| Item::Folder { name: String::new(), path: p.to_string_lossy().to_string() };
        let mut groups = vec![
            Group { id: 3, name: "Locations".into(), kind: GroupKind::Devices, items: Vec::new(), collapsed: false },
            Group {
                id: 1,
                name: "Favorites".into(),
                kind: GroupKind::Custom,
                items: vec![
                    folder("/Applications".into()),
                    folder(home.join("Desktop")),
                    folder(home.join("Documents")),
                    folder(home.join("Downloads")),
                    folder(home.clone()),
                ],
                collapsed: false,
            },
            Group { id: 2, name: "Servers".into(), kind: GroupKind::Servers, items: Vec::new(), collapsed: false },
        ];
        let mut names: Vec<String> = favs.iter().map(|f| f.group.trim().to_string()).filter(|g| !g.is_empty()).collect();
        names.sort_by_key(|g| g.to_lowercase());
        names.dedup();
        for (i, n) in names.into_iter().enumerate() {
            let collapsed = legacy_collapsed.contains(&n);
            groups.push(Group { id: 10 + i as u64, name: n, kind: GroupKind::Custom, items: Vec::new(), collapsed });
        }
        groups.push(Group { id: 4, name: "Workspaces".into(), kind: GroupKind::Workspaces, items: Vec::new(), collapsed: false });
        Sidebar { groups, network_open: false }
    }

    /// Drops servers that no longer exist and lists new ones (in the group their `group`
    /// field names, else in Servers).
    pub fn reconcile(&mut self, favs: &[Favorite]) {
        for g in &mut self.groups {
            g.items.retain(|it| it.fav().map(|id| favs.iter().any(|f| f.id == id)).unwrap_or(true));
            // the automatic lists hold nothing of their own (a hand-edited file might)
            if !g.kind.holds_items() {
                g.items.clear();
            }
        }
        if !self.groups.iter().any(|g| g.kind == GroupKind::Devices) {
            let id = self.next_id();
            self.groups.insert(0, Group { id, name: "Locations".into(), kind: GroupKind::Devices, items: Vec::new(), collapsed: false });
        }
        if !self.groups.iter().any(|g| g.kind == GroupKind::Servers) {
            let id = self.next_id();
            let at = self.groups.iter().position(|g| g.kind == GroupKind::Workspaces).unwrap_or(self.groups.len());
            self.groups.insert(at, Group { id, name: "Servers".into(), kind: GroupKind::Servers, items: Vec::new(), collapsed: false });
        }
        if !self.groups.iter().any(|g| g.kind == GroupKind::Workspaces) {
            let id = self.next_id();
            self.groups.push(Group { id, name: "Workspaces".into(), kind: GroupKind::Workspaces, items: Vec::new(), collapsed: false });
        }
        for f in favs {
            let listed = self.groups.iter().any(|g| g.items.iter().any(|it| *it == Item::Server { fav: f.id }));
            if listed {
                continue;
            }
            let g = f.group.trim();
            let at = self
                .groups
                .iter()
                .position(|x| x.kind == GroupKind::Custom && !g.is_empty() && x.name == g)
                .or_else(|| self.groups.iter().position(|x| x.kind == GroupKind::Servers))
                .unwrap_or(0);
            self.groups[at].items.push(Item::Server { fav: f.id });
        }
    }

    /// Restores the default section order: Locations > Favorites > Servers > Workspaces.
    pub fn reset_order(&mut self) {
        self.groups.sort_by_key(|g| match g.kind {
            GroupKind::Devices => 0u8,
            GroupKind::Custom if g.name == "Favorites" => 1,
            GroupKind::Custom => 2,
            GroupKind::Servers => 3,
            GroupKind::Workspaces => 4,
        });
    }

    pub fn next_id(&self) -> u64 {
        self.groups.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }

    /// Where "Add to Favorites" puts things: the first group of the person's own.
    pub fn favorites_group(&mut self) -> usize {
        if let Some(i) = self.groups.iter().position(|g| g.kind == GroupKind::Custom) {
            return i;
        }
        let id = self.next_id();
        self.groups.insert(0, Group { id, name: "Favorites".into(), kind: GroupKind::Custom, items: Vec::new(), collapsed: false });
        0
    }

    /// Moves an item to group `to_g`, before position `to_i` (counted before the move).
    pub fn move_item(&mut self, from: (usize, usize), to_g: usize, to_i: usize) {
        if from.0 >= self.groups.len() || to_g >= self.groups.len() || from.1 >= self.groups[from.0].items.len() {
            return;
        }
        if !self.groups[to_g].kind.holds_items() {
            return;
        }
        let it = self.groups[from.0].items.remove(from.1);
        let mut at = to_i;
        if from.0 == to_g && from.1 < to_i {
            at -= 1;
        }
        let len = self.groups[to_g].items.len();
        self.groups[to_g].items.insert(at.min(len), it);
    }

    /// Moves a group to sit before position `to` (counted before the move).
    pub fn move_group(&mut self, from: usize, to: usize) {
        if from >= self.groups.len() {
            return;
        }
        let g = self.groups.remove(from);
        let at = if from < to { to - 1 } else { to };
        let len = self.groups.len();
        self.groups.insert(at.min(len), g);
    }

    /// Adds items to a group at a position, skipping ones already in it.
    pub fn insert(&mut self, g: usize, at: usize, items: Vec<Item>) {
        let Some(grp) = self.groups.get_mut(g) else { return };
        if !grp.kind.holds_items() {
            return;
        }
        let mut at = at.min(grp.items.len());
        for it in items {
            let same = |x: &Item| match (x, &it) {
                (Item::Folder { path: a, .. }, Item::Folder { path: b, .. }) => a == b,
                (Item::Remote { fav: f1, path: a, .. }, Item::Remote { fav: f2, path: b, .. }) => f1 == f2 && a == b,
                (a, b) => a == b,
            };
            if grp.items.iter().any(same) {
                continue;
            }
            grp.items.insert(at, it);
            at += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_and_reconciles() {
        let mut f = Favorite::new();
        f.id = 7;
        f.host = "a".into();
        f.group = "Work".into();
        let mut s = Sidebar::starting(std::slice::from_ref(&f), &[]);
        s.reconcile(std::slice::from_ref(&f));
        let kinds: Vec<GroupKind> = s.groups.iter().map(|g| g.kind).collect();
        assert_eq!(kinds, vec![GroupKind::Devices, GroupKind::Custom, GroupKind::Servers, GroupKind::Custom, GroupKind::Workspaces]);
        assert_eq!(s.groups[1].name, "Favorites");
        let work = s.groups.iter().position(|g| g.name == "Work").unwrap();
        assert_eq!(s.groups[work].items, vec![Item::Server { fav: 7 }]);
        // move Desktop (index 1) to the end of Favorites
        let fav_g = s.groups.iter().position(|g| g.name == "Favorites").unwrap();
        let n = s.groups[fav_g].items.len();
        s.move_item((fav_g, 1), fav_g, n);
        assert!(matches!(&s.groups[fav_g].items[n - 1], Item::Folder { path, .. } if path.ends_with("Desktop")));
        // nothing goes into Locations
        let loc = s.groups.iter().position(|g| g.kind == GroupKind::Devices).unwrap();
        s.move_item((fav_g, 0), loc, 0);
        assert!(s.groups[loc].items.is_empty());
        // groups reorder and reset_order restores Locations > Favorites > Servers > Workspaces
        let ws = s.groups.iter().position(|g| g.kind == GroupKind::Workspaces).unwrap();
        s.move_group(ws, 0);
        assert_eq!(s.groups[0].kind, GroupKind::Workspaces);
        s.reset_order();
        assert_eq!(s.groups[0].kind, GroupKind::Devices);
        assert_eq!(s.groups[1].name, "Favorites");
        assert_eq!(s.groups.last().unwrap().kind, GroupKind::Workspaces);
        // a removed server disappears
        s.reconcile(&[]);
        assert!(s.groups.iter().all(|g| g.items.iter().all(|i| i.fav().is_none())));
    }
}
