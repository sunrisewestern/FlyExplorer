<p align="center">
  <img src="assets/AppIcon-256.png" width="96" height="96" alt="FlyExplorer Icon" />
</p>

<h1 align="center">FlyExplorer</h1>

<p align="center">
  A fast, Finder-inspired two-pane file manager for macOS supporting local files and FTP, FTPS, SFTP, WebDAV, and SMB servers.
</p>

<p align="center">
  <a href="https://github.com/sunrisewestern/FlyExplorer/releases">Download Latest Release (macOS)</a>
</p>

---

## Features

- **Dual-Pane & Multi-Window Browsing**
  - Side-by-side, top-bottom, or single-pane views with clear active-pane focus styling.
  - Tabbed browsing in both panes with pinned tabs, drag-to-reorder and cross-pane tab movement, closed-tab reopening (`⇧⌘T`), and tab-close (`×`) support on every tab.
  - Multiple independent windows (`⌘N`) with session persistence remembering open tabs, window size, window position, and maximized state across restarts.
  - **Open in New Window** for any folder or saved Workspace, from its right-click menu or the menu bar.
  - Closing all windows keeps FlyExplorer running in the Dock and menu bar; clicking the Dock icon restores the last closed window layout.

- **Remote Protocols & Folder Sync**
  - Built-in support for **FTP**, **FTPS**, **SFTP** (with TCP keepalive, automatic reconnect on transport drops, and `~/.ssh/config` host lookup), **WebDAV / WebDAVS**, and **SMB**.
  - Servers stay connected when their tabs or windows close; disconnect them yourself with `⌘E`, the ⏏ in the sidebar, or **File ▸ Disconnect All Servers**.
  - Passwords saved securely in the macOS Keychain.
  - Optional per-server accent color markers in tabs, path bar, and sidebar.
  - Interactive two-pane folder comparison and sync (`Sync to…`), with optional `rsync` acceleration over SFTP.
  - One-click **Open in Terminal** (Terminal, iTerm, Ghostty, Warp, WezTerm, kitty, Alacritty, or any custom app), opening SSH in the same remote folder for SFTP tabs.

- **Views, Sorting, Columns & File Icons**
  - **List**, **Icon**, and **Column** view modes.
  - Fold and unfold folders in place in List view with disclosure triangles (or `→` / `←`), indented by level.
  - An always-visible **Up** button (`⌘↑`) beside Back and Forward goes to the enclosing folder.
  - Customizable List columns: *Date Modified*, *Date Created*, *Size*, *Kind*, *Permissions*, *Tags*, and *Extension*.
  - Natural name sorting, configurable grouping (*Kind*, *Date Modified*, *Size*, *Name*, *Tags*), and **Keep folders on top**.
  - File-type icons derived from [`vscode-icons`](https://github.com/vscode-icons/vscode-icons) (`assets/THIRD_PARTY_LICENSES.md`).

- **Inline Editing & Native macOS Integration**
  - In-place inline rename, new folder (`⇧⌘N`), and new file (`⌥⌘N`) editing that auto-scrolls the row into view and pre-selects the filename stem.
  - Slow single-click on an already-focused item's name triggers inline rename.
  - Batch **Multi-Rename** (`⇧⌘R`) with find/replace, case conversion, numbering, and live conflict checking.
  - Native macOS drag-and-drop out to Finder or other applications for both local files and remote files (via AppKit `NSDraggingSession` and `NSFilePromiseProvider`).
  - macOS **Quick Look** (`Space`), **Reveal in Finder** (`⌥⌘R`), macOS Finder tags, Quick Open (`⌘P`), and recursive **Find** (`⌘F`).

- **Themes & Liquid Glass**
  - **15 built-in Light and Dark themes** in **Settings → Appearance**:
    - **Light**: Finder Light, Catppuccin Latte, Solarized Light, Gruvbox Light, GitHub Light, Rosé Pine Dawn
    - **Dark**: Finder Dark, Catppuccin Mocha, Tokyo Night, Dracula, Nord, Gruvbox Dark, One Dark, Solarized Dark, Rosé Pine
  - Automatic macOS `NSAppearance` synchronization and optional **Liquid Glass** window translucency.

- **Customizable Workspace**
  - Drag-and-drop **Customize Toolbar…** dialog with live capsule preview and group dividers.
  - Reorderable sidebar (*Locations*, *Favorites*, *Servers*, *Workspaces*) and saved dual-pane Workspaces.
  - Drag files onto a sidebar folder, server or disk to move or copy them there; drop folders between rows to add them.
  - *Locations* lists disks and mounted network shares with an eject button, and **Network** finds nearby computers that share files.
  - Remappable keyboard shortcuts synced with the native macOS menu bar.

---

## Installation (macOS)

Requires **macOS 11.0 or later** (Apple Silicon `arm64` builds provided on GitHub Releases).

1. Download `FlyExplorer-<version>-arm64.dmg` (or `.app.zip`) from the [Releases](https://github.com/sunrisewestern/FlyExplorer/releases) page.
2. Drag `FlyExplorer.app` to **Applications**.
3. Open `FlyExplorer.app`. The first time, macOS says *Apple could not verify "FlyExplorer.app" is free of malware*, because release builds are self-signed rather than notarized with an Apple Developer ID. Allow it once:
   1. Click **Done** in the warning (not Move to Trash).
   2. Open **System Settings → Privacy & Security**, scroll down to **Security**, and click **Open Anyway** next to the line about FlyExplorer.
   3. Confirm with your password or Touch ID, then click **Open**.

   Or clear the download's quarantine flag in Terminal, then open the app as usual:

   ```bash
   xattr -dr com.apple.quarantine /Applications/FlyExplorer.app
   ```

   On macOS 14 and earlier, right-clicking the app and choosing **Open** also works. Each new version you download asks once more.

### Updates

FlyExplorer asks GitHub once a day whether there is a newer release and shows what's new; **Download…** opens the release's page in your browser, where you get and install it as above. Check any time with **FlyExplorer → Check for Updates…**, or turn the daily check off in **Settings → General**.

---

## Building from Source

### Prerequisites
- Rust toolchain (`stable`, edition 2024 / Rust 1.85+)
- Xcode Command Line Tools on macOS

### Commands

```sh
# Run the test suite
cargo test

# Run in release mode
cargo run --release

# Build signed macOS .app bundle and .dmg in dist/
./scripts/package-macos.sh
```

---

## Key Shortcuts

| Action | Default Shortcut |
| --- | --- |
| New Window | `⌘N` |
| New Tab | `⌘T` |
| Close Tab | `⌘W` |
| Reopen Closed Tab | `⇧⌘T` |
| Connect to Server… | `⌘K` |
| Quick Open… | `⌘P` |
| Find… | `⌘F` |
| New Folder | `⇧⌘N` / `F7` |
| New File | `⌥⌘N` |
| Rename | `F2` (or click focused name) |
| Quick Look | `Space` / `⌘Y` |
| Settings… | `⌘,` |

All shortcuts can be customized in **Settings → Shortcuts**.

---

## Project Layout

- `src/main.rs` — Entry point, window startup geometry restore, and CLI helpers
- `src/app.rs` — Multi-window `AppHost`, per-pane/tab state, jobs, undo/redo, inline editing, and session state
- `src/ui.rs` — Finder-inspired UI (toolbar, sidebar, tabs, list/icon/column views) and `eframe::App` host integration
- `src/dialogs.rs` — Connect to Server, Customize Toolbar, Get Info, Sync, Multi-Rename, Quick Open, Find, and Settings
- `src/theme.rs` — Built-in Light/Dark palettes and theme registry
- `src/mac.rs` — macOS AppKit / Foundation bindings (Liquid Glass, `NSAppearance`, native drag-out, Dock reopen, Keychain, Trash, tags)
- `src/menu.rs` & `src/actions.rs` — Native macOS menu bar and keymap
- `src/volumes.rs` & `src/network.rs` — Mounted disks and shares (and ejecting them), and computers found with Bonjour
- `src/update.rs` — Check for a newer GitHub release
- `src/sftp.rs`, `src/ftp.rs`, `src/webdav.rs`, `src/smb.rs`, `src/vfs.rs`, `src/rsync.rs` — Storage backends and sync engine
- `scripts/package-macos.sh` — Builds `dist/FlyExplorer.app` and `.dmg`, signed with the keychain certificate named by `FLYEXPLORER_SIGN_ID` (default `Local Self-Signed`, so folder permissions survive updates), else ad hoc
- `.github/workflows/release-macos.yml` — Automated macOS build & release asset workflow

## Third-Party Attributions

See [`assets/THIRD_PARTY_LICENSES.md`](assets/THIRD_PARTY_LICENSES.md) for license details regarding bundled [`vscode-icons`](https://github.com/vscode-icons/vscode-icons) artwork.
