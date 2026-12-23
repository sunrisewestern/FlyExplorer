# FlyExplorer — mechanics sheet

What the original (ForkLift 4.4.2, `/Applications/ForkLift.app`) does for the parts this
rebuild covers, read from its arm64 code, and what the rebuild does with it.
Addresses are in the arm64 slice of `Contents/MacOS/ForkLift`.

## Protocols

The original's connection types (`FavoriteType` raw values, string table at `0x1006de1a0`):
`local, shares, ftp, ftptls, sftp, webdav, webdavs, s3, afp, smb, nfs, backblazeB2`.
The person asked for WebDAV, SMB, SFTP and FTP only, so the rebuild offers:
FTP, FTP with TLS, SFTP, WebDAV, WebDAV HTTPS, SMB.

## Default ports

Set per protocol in `ProtocolDescriptor.descriptor(for:)` at `0x1001372dc` (a jump table; the
port is the `w14` constant of each case):

| Protocol | Port | Where |
| --- | --- | --- |
| FTP | 21 | `0x100137a00` |
| FTP with TLS | 21 (explicit TLS on the normal port) | `0x100137820` |
| SFTP | 22 | `0x100137ab8` |
| WebDAV | 80 | `0x1001376b4` |
| WebDAV HTTPS | 443 — **estimated** (its case at `0x100137a84` sets no port of its own; 443 is the HTTPS standard) | — |
| SMB | 139 | `0x1001379b8` (case using the "server.rack" picture) |

Changing the protocol in the Connect dialog switches the port to the new default unless the
person typed their own (rebuild rule). For SMB the port is left out of the address when it is
139 or 445, so macOS picks the working one.

## Saved connections (favorites)

Fields the original stores per favorite (`FavoriteProperty` accessors, `0x10012c8c4`–`0x100134234`):
name, type, host, port, username, path, localPath, publicKeyPath, textEncoding, ftpMode,
noPassword, note, colorLabel and more. The rebuild keeps: name, protocol, host, port,
username, path, key file (publicKeyPath), FTP mode (passive/active), text encoding
(textEncoding, FTP and SFTP only), plus a group and a ⌃⌘1–⌃⌘9 shortcut (rebuild choices,
**estimated**). Passwords go to the macOS Keychain, never into the favorites file.

The sidebar (rebuild, Finder style) is a list of groups kept in `sidebar.json`: Favorites
(Applications, Desktop, Documents, Downloads, Home to start with), Servers, the person's own
groups, Workspaces (the saved workspaces, listed by themselves with a green window icon; click
to open, right-click to update, rename or delete, and "Save Current Tabs…" under them) and
Locations (disks, mounted shares and nearby computers, listed by themselves). One click on a row opens it. Groups fold and unfold
(remembered), and can be added, renamed, removed (Servers, Workspaces and Locations stay) and
dragged into a new order; nothing can be put into Workspaces or Locations;
items drag between and within groups. Folders on this Mac and folders on servers can be added
(Add to Favorites ⌃⌘T, the path bar's menu, or dragging folders between the sidebar's rows). The sidebar
can be resized and hidden (⌃⌘S). A shortcut belongs to one favorite at a time: giving it to
another takes it away from the first.

Locations lists what Finder would: the startup disk, the other disks, then mounted network shares
with their own icon and the server's name beside them (the tooltip has the full address, and the
right-click menu copies it). Volumes macOS hides, such as Recovery, are left out. Everything but
the startup disk has an eject button, also in its right-click menu. Ejecting a disk takes the
whole drive; when other volumes are on that drive the app asks whether to eject them all or only
that one. It is never forced: macOS refuses while files are open, and the app refuses while one of
its own copies, moves, deletions or syncs works with that volume. Tabs showing an ejected volume
go to the home folder, in every window, and an SMB tab showing an ejected share goes to the
server's list of shares. A connection open since before doesn't mount that share again: open
the server anew to open it. When part of a drive stays mounted, the app warns not to unplug it yet.

Network, the last row of Locations, unfolds to the computers nearby that share files, found with
Bonjour (SMB, SFTP, WebDAV and FTP). Looking starts when it is first unfolded, since macOS may
then ask to allow finding devices on the local network. A click on a computer connects to the
saved server with that address, or else opens the Connect dialog filled in; right-click picks
another protocol. Computers reached only over a VPN don't announce themselves, so they don't
show here.

SFTP favorites can take a host from `~/.ssh/config`: the Connect dialog lists its hosts, and a
host that is an alias there connects with its HostName, User, Port, IdentityFile and
ProxyJump/ProxyCommand (`Include` is followed, `Match` blocks are skipped). What the favorite
sets itself wins.

## How each protocol is reached

- **SFTP**: the original links libssh2 (`_libssh2_sftp_init` `0x100494d38`) and reads
  `~/.ssh/known_hosts2` (string `0x1006de180`). The rebuild uses libssh2 too: password, key
  file, or the SSH agent when both are empty. Host keys are checked against
  `~/.ssh/known_hosts`, `known_hosts2` and the app's own list; a first-seen key is trusted and
  remembered in the app's list, a changed key is refused. The original asks the person about
  new keys (`SFTPHostKeyQueue`, `0x1006f6380`) — the rebuild trusts on first use instead
  (**simplified**).
- **FTP**: the original has its own client (`FTPConnection`, passive flag `_ftpPassiveMode`).
  The rebuild: passive by default, active selectable, binary transfers, MLSD listing with LIST
  fallback (Unix and DOS formats), anonymous login when no user name is given.
- **WebDAV**: PROPFIND (Depth 1) to list, GET/PUT, MKCOL, DELETE, MOVE; Basic sign-in.
- **SMB**: the original does not speak SMB itself; it asks macOS to mount the share through
  `NetFSMountURLSync` (import at `0x1007baa40`) and normalises Bonjour names
  `._smb._tcp.local` (`0x1006e26f0`). The rebuild does the same: the top level lists the
  server's shares (`smbutil view`), opening a share mounts it with NetFS (no macOS dialogs) and
  it is then browsed as a folder. Shares the app mounted are unmounted on Disconnect,
  not when a tab or window closes, and only once nothing else in the app is connected to that
  server.

## Browsing

- Two panes, side by side or top and bottom (toolbar buttons or the View menu), or a
  single pane (⌥⌘U); the divider drags (double-click: back to half and half). Each pane has
  its own place (this Mac or one server), a tab showing it,
  a path bar under its tabs (right-click a folder for Open in New Tab, Open in New Window, Open in
  Other Pane, Add to Favorites, Copy Path, Open in Terminal; drop files on a folder in it to move or copy them
  there) and Name / Date Modified / Size / Kind columns whose widths drag at the header's edges
  (each at least 50 pt, Name at least 140 pt; columns that don't fit are left out, Kind first,
  then Date). Sorting by any column,
  folders first (**estimated**), hidden files hidden unless turned on.
- Sizes are decimal (1 KB = 1000 bytes) like Finder (**estimated** for the original).
- Every command is in the macOS menu bar (FlyExplorer, File, Edit, View, Go, Favorites,
  Workspaces, Window) with its shortcut, and in Quick Open (⌘P). Shortcuts can be changed in
  Settings → Shortcuts (kept in `settings.json` under `shortcuts`).
- Back and forward: ⌘[ ⌘], the mouse's back/forward buttons (buttons 4 and 5, read from macOS
  itself, for the pane under the pointer; one step per press), and a two-finger sideways swipe
  on the trackpad (right = back, as in Finder). Up (the enclosing folder, ⌘↑) always sits
  beside them in the toolbar (rebuild choice); unlike Back it goes to the folder one level up,
  whatever the history, and selects the folder it came out of.
- The toolbar's buttons can be chosen and ordered (View → Customize Toolbar…, or right-click
  the toolbar), kept in `settings.json` under `toolbar`; "space" starts a new group. A window
  too narrow for all of them leaves out the first groups. Mirror shows a mirrored triangle;
  Sync to… shows ⇆.
- While a dialog or a text field has the keyboard, the menu bar's shortcuts step aside, so
  ⌘A, ⌘C, ⌘V, ⌘X and ⌘Z edit the text.
- The filter box (rebuild choice) shows the names holding its text in the active pane only. Each
  pane has its own filter: the box shows the active pane's, and the other pane's is written at the
  end of its path bar. It stays when the pane goes to another folder or tab, and moves with the
  pane on Swap.
- A list whose items don't all fit has a strip under it (rebuild choice): “37 more below” counts
  the items not fully in view yet (a folded group's too), “End of list” means there are no more. In Columns
  view each column has its own.
- Selecting: click, ⌘-click, ⇧-click, or drag from empty space (or a row's empty part) to draw
  a selection box; the list scrolls when the box reaches its edge.
- Dragging items (from their icon or name) onto a folder or the other pane copies them, or
  moves them on the same disk (⌥ copies, ⌘ moves), like Finder.
  Right-clicking a file offers Cut, Copy and Paste too; Copy also puts files from this Mac on
  the macOS pasteboard, and files copied in Finder can be pasted.
- Dragging them onto a sidebar row (a folder on this Mac or on a server, a server, or a disk or
  share in Locations) puts them in that folder by the same rules; a server row stands for the
  folder it opens in (an SMB server that opens with its list of shares takes none). The row gets
  an outline. When everything dragged is a folder, dropping near the top or bottom edge of a row
  (a quarter of its height, **estimated**) adds the folders to the sidebar there instead, where a
  line shows; so does dropping folders on a group's name or in an empty group. A server no tab of
  the window shows is connected in the background, without a tab, and stays connected; the bottom
  bar shows it and its ✕ calls the drop off, as do disconnecting that server and closing the
  window. If it can't be reached nothing is copied or moved and a message says so. Once a server
  is disconnected, in any window, copies to it can't be undone any more (undoing would connect it
  again). Workspaces and computers under Network take no files.
- Keyboard (rebuild choices, **estimated**; the full table is in `src/actions.rs`):

  | Area | Keys |
  | --- | --- |
  | Panes | Tab switch pane, ⌘U swap, ⇧⌘U clone, ⌥⌘O open in other pane (in a new tab), ⇧⌘B Mirror, ⌥⌘U single pane, ⌃⌘S sidebar |
  | Tabs | ⌘T new, ⌘W close, ⇧⌘W close all, ⇧⌘T reopen closed, ⌘1–⌘9 go to tab, ⌃Tab / ⌃⇧Tab (or ⇧⌘] ⇧⌘[) next/previous |
  | Moving | Enter / ⌘↓ / ⌘O open, Backspace / ⌘↑ up, ⌘[ ⌘] back/forward, ⇧⌘H home, ⇧⌘G go to folder, ⌘R refresh |
  | Views | ⌥⌘1 list, ⌥⌘2 icons, ⌥⌘3 columns, ⇧⌘. hidden files, ⌥⌘L folder sizes |
  | Find | ⌘P Quick Open, ⌘F Find, typing jumps to a name |
  | Files | Space / ⌘Y Quick Look, ⌘I Get Info, ⇧⌘N or F7 new folder, ⌥⌘N new file, ⌘D duplicate, ⌃⌘A make alias, F2 rename, ⇧⌘R or ⇧F2 multi-rename |
  | Delete | ⌘⌫ / Delete / F8 Move to Trash (servers: delete, asks first), ⌥⌘⌫ or ⇧F8 delete now, ⇧⌘⌫ Empty Trash |
  | Selection | ⌘A all, ⇧⌘I invert, ⌥⌘A Quick Select, ⌥⌘C copy path, ⌘X / ⌘C / ⌘V cut, copy, paste |
  | Transfers | F5 copy, F6 move, ⇧⌘S Sync to… |
  | Other | ⌘Z / ⇧⌘Z undo/redo, ⌘K connect, ⌘E disconnect, ⌃⌘1–9 favorites, ⌥⌘T terminal (the app set in Settings: Terminal, iTerm, Ghostty, Warp, WezTerm, kitty, Alacritty or another), ⌥⌘R Reveal in Finder, ⌥⌘W save workspace, ⌘, settings |

## Tabs, views and moving around

- Folders opened with the app (`open -a FlyExplorer <folder>`, Finder's Open With, or a
  folder dropped on the Dock icon) open in a new tab of the front window; a file or an app
  opens its folder with it selected. Links that aren't files on this Mac are ignored.
- Open in New Window (right-click a folder in a pane, the path bar, or a sidebar folder, disk or
  share; File menu; no shortcut to start with) opens the folder in the left pane of a window of
  its own, with the view and sorting it had; the window it came from stays as it was. For a
  file (File menu), its folder opens with the file selected. A server folder connects again
  there (if that fails, the window shows the home folder). Not available for a tab that is
  still connecting.
- Each pane has its own row of tabs; each tab keeps its own place, connection, history,
  selection and view. Pinned tabs sit first, show only their icon and can't be closed with ⌘W.
  Opening something never replaces a tab: Open in Other Pane, a new connection, a server or
  device from the sidebar opened with ⌘, and Clone Pane all open a new tab. Closing a pane's
  last tab (or Close All Tabs) leaves the pane empty; once both panes are empty (in Single
  Pane, the one on screen), ⌘W closes the window (the Dock icon then opens a fresh one).
  Closed tabs (up to 30, rebuild choice) come back with Reopen Closed Tab; a server tab
  reconnects. Closing a tab or a window never disconnects a server: the connection stays open
  (a share stays mounted) and the next tab that opens the server, in any window, takes it back;
  one the server dropped meanwhile is opened again. Disconnect (⌘E, the tab's ⏏) takes the tab
  off its server and disconnects it unless another tab shares the connection. The ⏏ on a
  connected server in the sidebar (also in its right-click menu) disconnects it in every window,
  with or without a tab, and File ▸ Disconnect All Servers does so for all. Quitting ends every
  connection but leaves shares mounted. Tabs drag to a new place in their row, or onto the other pane's row
  (or anywhere over the other pane, an empty one too) to move there; pinned tabs stay in front.
- Views: list (columns, sortable), icons (a grid, file type on the icon) and columns (one
  column per folder level down to the current folder, the last one listing it).
- Items on this Mac that are only in the cloud (OneDrive and other File Provider folders,
  not yet downloaded) show Finder's cloud with a down arrow: at the right end of the Name
  column in List view, on the icon's lower right in Icons view, and before the chevron or
  tags in Columns view; it is left out where the column is too narrow. It is read from the
  item's own flag (`SF_DATALESS`), so showing it downloads nothing (a cloud-only link is
  shown as it is, not followed). A folder shows it too when anything inside it, at any
  depth, is only in the cloud: after a folder on this Mac is listed, those of its folders in
  ~/Library/CloudStorage or ~/Library/Mobile Documents (or that macOS calls a cloud item,
  such as iCloud's Desktop and Documents) are looked through in the background (one at a
  time, shallow items first, stopping at the first cloud-only item, never opening a
  cloud-only folder or following a link) and get the cloud as each answer comes; one with
  more than 50,000 items to look at, or that can't be read, shows none. This covers the
  tab's folder, unfolded folders and every Columns view column as it shows. Listing a
  folder again starts its looking over; it stops when the folder is folded or gone, another
  folder is previewed, the tab has gone somewhere the folder isn't on the way to (Columns
  view still shows those), or the tab or a window that goes away closes. A column whose
  looking was stopped is looked through again when it shows. Finder's own rule for folders
  isn't public and sometimes differs.
  It all changes when the folder is listed again (⌘R, going back in, or after a file
  operation); until it is looked through again a folder keeps its cloud.
- Folding (rebuild choice, on by default; Settings → General → "Fold and unfold folders in
  List view"): in an ungrouped List view each folder has a disclosure triangle. Clicking it,
  or → on the folder, unfolds it in place: its contents follow it, indented one step per
  level, sorted like the rest. ← folds it, or from inside it goes to the folder holding it.
  Folding a folder folds everything inside it. Items inside unfolded folders select, open,
  drag, copy, move, rename, duplicate, tag and go to the Trash like any other; Multi-Rename
  takes items from one folder at a time. A refresh keeps folders unfolded and lists them
  again. Going to another folder, grouping, Icons or Columns view, or turning the setting
  off folds everything. The filter keeps a folder shown while anything inside it matches.
- Mirror (was “Sync Browsing”): when the active pane goes into a folder, the other pane goes into the folder
  with the same path relative to where both started; if it doesn't exist there the other
  pane stays put (rebuild rule, **estimated**).
- Go to Folder takes `~` (home, or the server's starting folder), absolute paths and paths
  relative to the current folder. Quick Open fuzzy-matches names in the current folder,
  places, favorites, workspaces, recent folders and every command. Find searches names
  (wildcards `*` `?`, several patterns split by `;`) in the current folder and optionally its
  subfolders, on this Mac and on servers; it stops at 5000 results.
- Calculate Folder Size (⌥⌘L) adds up a folder's contents in the background and shows it in
  the Size column; a setting does it for every folder on this Mac.
- Workspaces save both panes with all their tabs (place, server favorite, view, pinned) and
  which pane was active; opening one reconnects server tabs with the Keychain password. They
  are listed in the sidebar and the Workspaces menu. Opening one replaces the window's tabs;
  Open in New Window (right-click it in the sidebar, or the Workspaces menu) opens it beside
  them in a window of its own. With every window closed, choosing a workspace in the menu
  opens a window for it.
- Window titles (hidden on the window itself; shown in Mission Control, the Window menu and
  the Dock menu): a window that opened, saved or updated a workspace is named after it, however
  its tabs change afterwards, until it opens another workspace, the workspace is deleted or
  it shows no tab any more (renaming it renames the window). Any other window is
  named after the current tab of the active pane, like Finder. The name is kept with the window when tabs are reopened at launch.
- Open in Terminal: iTerm gets a new tab in its front window (a new window when it has none
  open); other terminal apps get a new window.

## Transfers

- Copy and move go to the other pane's current folder; folders are copied with everything
  in them. Server-to-server copies pass through a temporary file on this Mac.
- Names that already exist in the destination follow the conflict setting (the original's
  `ConflictPolicy`, TransfersView `0x1002adbf8`): Ask (default), Replace, Skip, Keep Both
  (the copy gets a free name like “photo 2.jpg”) or Replace if Newer. When asking, the choice
  covers the files inside merged folders too. Copying an item onto itself makes a copy named
  “name copy”. When the destination's names aren't on screen already (a drop onto a folder
  row or a path bar crumb), the job reads the folder in the background and stops to ask
  before changing anything; that question waits until any open dialog is closed. If the
  destination folder (or, when merging, a folder inside it) can't be read, the job stops with
  that error and nothing in it is replaced.
- Names spelled differently can be one name at the destination: on most disks on this Mac
  and on SMB shares letter case doesn't count, and on this Mac's disks an accented letter
  stored as one character or as a letter plus a mark is the same name. Such a name counts as
  already there and follows the setting above: “Report.txt” going where “report.txt” is is
  asked about, skipped, kept both (“Report 2.txt”) or replaced, and a folder “Sub” is merged
  into the existing “sub”. On this Mac and mounted shares the disk itself decides; FTP, SFTP
  and WebDAV servers are taken to tell case apart. Two items of one copy that would become
  one name there (“Report.txt” and “report.txt” from a server that tells them apart) are
  both kept: the later one gets a free name (“report 2.txt”).
- A folder can't be copied or moved into itself or a folder inside it, and moving an item
  to the folder it is already in does nothing. This holds within one tab and also between
  two tabs connected separately to the same server and account (same host, port and user,
  e.g. two workspace tabs or one favorite opened twice), and between a folder on this Mac and
  the same folder reached another way (a mounted share in a local tab and in an SMB tab, or a
  path through a link); all items are checked before anything is changed.
- Failed transfers are retried (the original's `transfersRetryEnabled` and
  `transfersMaxRetry` settings). Rebuild defaults: on, 3 tries, 3 s apart (**estimated**);
  FTP and SFTP connections are checked and reopened before each retry. Each job has a stop
  button.
- Sync to… compares the active pane (source) with the other pane (destination) and makes the
  destination match: add new items, update changed ones (newer, or a different size if chosen),
  optionally delete what the source lacks. Options: subfolders, hidden files, name filters
  to include and to leave out (`.DS_Store` by default), and a time offset in hours for
  servers whose clocks differ (times within 2 s count as equal, **estimated**). Compare shows
  the plan first; nothing changes until Sync is pressed. Between this Mac and an SFTP server
  it uses rsync when both have it (on by default, a Settings option): rsync runs over `ssh`
  with the favorite's host (so `~/.ssh/config` applies), signs in with the agent or a key file
  only, and the job falls back to the file-by-file sync when ssh can't sign in that way or the
  server has no rsync.
- Progress shows bytes done of total and the current file in the bottom bar. A finished line
  (“Done”, or “Stopped” when it failed or was stopped) leaves on its own after 4 s
  (**estimated**), even when the window is idle.
- Move within this Mac is a rename; elsewhere it is copy then delete.
- On this Mac and mounted shares, Delete moves items to the Trash (NSFileManager
  `trashItemAtURL`), with no question; it can be undone. Locked items (Finder's Get Info
  “Locked”) are left where they are while the rest go; then one question asks whether to
  move them anyway, and on yes the ones still locked are unlocked and moved (one unlocked
  or gone in the meantime is left alone and named). Undo puts them back locked again; a
  folder isn't held back by locked items inside it. The undo step names what went to the
  Trash. Cloud-only items in OneDrive and other File Provider folders are downloaded
  first (the bottom bar shows each file; Stop stops the job), since macOS won't trash them
  otherwise; when the disk hasn't room for them nothing is downloaded and the message says
  how much is needed. A failure names macOS's error code. Delete Now and deleting on
  servers (no Trash there) are permanent and ask first. Empty Trash asks first and goes
  through Finder. Deleting (or replacing) a link to a folder on this Mac or a mounted share
  deletes the link itself, never what is in the folder it points to, also when the link sits
  inside a folder being deleted. Copying onto a link replaces the link itself: a folder is
  never merged through a link, and a file never written through one.
- Files dropped from Finder onto the window are copied into the pane under the pointer.
- Opening a remote file downloads it to a temporary folder and opens it in its usual app.

## File tools

- Quick Look is macOS's own panel (`QLPreviewPanel`), shown inside the app; remote files are
  downloaded to a temporary folder first. While it is open, ↑/↓ (and ←/→ in Icons view, when
  one item is shown) move the selection and the panel shows the new item; it follows the
  selection however it changes. Space, ⌘Y or Esc close it.
- Get Info on this Mac and mounted shares opens Finder's own Info window (Finder asks once
  for permission to be controlled). Permissions… (⌥⌘I), and Get Info on servers, shows kind, size, place, link target, dates, permissions (owner/group/everyone ×
  read/write/execute, or a number like 644) and owner/group. Changing them works on this
  Mac (chmod/chown), over SFTP (setstat; owner and group are numeric IDs there) and over FTP
  with `SITE CHMOD` (owner can't be changed over FTP). Several items can be changed at once.
- Multi-Rename applies, in this order: find/replace (optionally case-sensitive), case,
  text before/after, numbering (before, after or instead of the name; start, step, digits),
  and a new extension. The preview marks empty names, names with “/”, duplicates and names
  already in the folder; swapped names (a→b, b→a) go through a temporary name.
- New File, Duplicate (“name copy”), Make Alias (a Finder alias, this Mac only), Make Symlink
  (this Mac and SFTP), Finder Tags (the seven colour tags, this Mac only), Open With (apps
  from Launch Services, each with its icon), Open in Terminal (this Mac, mounted shares, or `ssh` into the folder
  on SFTP servers), Reveal in Finder, Invert Selection and Quick Select (select or deselect by
  pattern).
- New Document (File menu, and a folder's right-click menu) lists every file in the Templates
  folder, `~/Library/Application Support/FlyExplorer/Templates`, by name without its
  extension (the whole name when two share one); hidden files and folders in it are left
  out. Choosing one opens the name field with a free “untitled” name carrying the template's
  extension (“untitled.docx”, then “untitled 2.docx”), then copies the template there: on
  this Mac, mounted shares and servers alike, never over a file already there, and Undo
  removes it. The folder is made with blank Word, Excel and PowerPoint files the first time
  it is needed; after that it is the person's (deleted templates stay deleted). Files added
  to it show up within a second. Save as Template (File menu, or right-click a file) copies
  the chosen files into it (a name already there asks first); Open Templates Folder (at the
  bottom of New Document) shows it in the pane. New File (⌥⌘N) still makes an empty file.
- Text encoding per connection, for FTP and SFTP: UTF-8 (default), Japanese (Shift JIS,
  EUC-JP, ISO-2022-JP), Chinese (GBK, GB18030, Big5), Korean, Cyrillic (Windows-1251,
  KOI8-R, KOI8-U, ISO 8859-5, IBM866), Western, Central European, Greek, Turkish, Hebrew,
  Arabic, Thai and Vietnamese. File names are read and written in it.

## Undo and Redo

Undo (⌘Z) and Redo (⇧⌘Z) cover rename, multi-rename, new folder/file (also from a template), duplicate, alias,
symlink, tags, permissions/owner, copy, move and Move to Trash. Undoing a copy moves the
copies to the Trash (on servers they are deleted); undoing a move moves the items back;
undoing Move to Trash puts the items back where they were. A folder that was merged into a
folder already there is left as it is by undo, so what was in it before isn't taken away.
Permanent deletes, Empty Trash and Sync can't be undone. The menu names the step (“Undo Rename of “a.txt””). Steps that
need a server are dropped once no tab of the window shows it (rebuild rules, **estimated**).

## Updates

- FlyExplorer → Check for Updates… asks GitHub for the project's latest release (drafts and
  pre-releases don't count) and says whether it is newer than this version, or why it couldn't
  check. A newer one is shown with its notes: Download… opens its page in the browser, Later
  closes, Skip This Version stops the daily check from mentioning that version again. Nothing
  is downloaded or installed by the app (rebuild choice).
- The same check runs by itself once a day while a window is open (Settings → General → "Check
  for updates automatically", on by default; `auto_update_check` in `settings.json`). It only
  speaks up about a newer version, in the front window, once no text is being typed and no
  dialog is open; when GitHub gives no usable answer it tries again after an hour (rebuild
  choices, **estimated**).

## Not included in this version

S3/AFP/NFS and the other cloud types, archives, a built-in preview pane (Quick Look is used
instead), asking about new SFTP host keys, transfer queue reordering and speed limits.
