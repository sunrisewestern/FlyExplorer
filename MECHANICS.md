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

Groups show as folders in the sidebar that open and close (remembered between launches);
a favorite moves to a group from its context menu or the Edit Favorite dialog. A shortcut
belongs to one favorite at a time: giving it to another takes it away from the first.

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
  it is then browsed as a folder. Shares the app mounted are unmounted on disconnect.

## Browsing

- Two panes side by side, each with its own place (this Mac or one server), a tab showing it,
  a clickable path bar and Name / Size / Date Modified / Kind columns. Sorting by any column,
  folders first (**estimated**), hidden files hidden unless turned on.
- Sizes are decimal (1 KB = 1000 bytes) like Finder (**estimated** for the original).
- Every command is in the menu bar (File, Edit, View, Go, Favorites, Workspaces) with its
  shortcut, and in Quick Open (⌘P).
- Keyboard (rebuild choices, **estimated**; the full table is in `src/actions.rs`):

  | Area | Keys |
  | --- | --- |
  | Panes | Tab switch pane, ⌘U swap, ⇧⌘U clone, ⌥⌘O open in other pane, ⇧⌘B sync browsing |
  | Tabs | ⌘T new, ⌘W close, ⌘1–⌘9 go to tab, ⌃Tab / ⌃⇧Tab (or ⇧⌘] ⇧⌘[) next/previous |
  | Moving | Enter / ⌘↓ / ⌘O open, Backspace / ⌘↑ up, ⌘[ ⌘] back/forward, ⇧⌘H home, ⇧⌘G go to folder, ⌘R refresh |
  | Views | ⌥⌘1 list, ⌥⌘2 icons, ⌥⌘3 columns, ⇧⌘. hidden files, ⌥⌘L folder sizes |
  | Find | ⌘P Quick Open, ⌘F Find, typing jumps to a name |
  | Files | Space / ⌘Y Quick Look, ⌘I Get Info, ⇧⌘N or F7 new folder, ⌥⌘N new file, ⌘D duplicate, ⌃⌘A make alias, F2 rename, ⇧⌘R or ⇧F2 multi-rename |
  | Delete | ⌘⌫ / Delete / F8 Move to Trash (servers: delete, asks first), ⌥⌘⌫ or ⇧F8 delete now, ⇧⌘⌫ Empty Trash |
  | Selection | ⌘A all, ⇧⌘I invert, ⌥⌘A Quick Select, ⌥⌘C copy path |
  | Transfers | F5 copy, F6 move, ⇧⌘S Sync to… |
  | Other | ⌘Z / ⇧⌘Z undo/redo, ⌘K connect, ⌘E disconnect, ⌃⌘1–9 favorites, ⌥⌘T Terminal, ⌥⌘R Reveal in Finder, ⌥⌘W save workspace, ⌘, settings |

## Tabs, views and moving around

- Each pane has its own row of tabs; each tab keeps its own place, connection, history,
  selection and view. Pinned tabs sit first, show only their icon and can't be closed with ⌘W.
  A pane's last tab can't be closed. A server connection is closed once
  no tab uses it.
- Views: list (columns, sortable), icons (a grid, file type on the icon) and columns (one
  column per folder level down to the current folder, the last one listing it).
- Sync Browsing: when the active pane goes into a folder, the other pane goes into the folder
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
  which pane was active; opening one reconnects server tabs with the Keychain password.

## Transfers

- Copy and move go to the other pane's current folder; folders are copied with everything
  in them. Server-to-server copies pass through a temporary file on this Mac.
- Names that already exist in the destination follow the conflict setting (the original's
  `ConflictPolicy`, TransfersView `0x1002adbf8`): Ask (default), Replace, Skip, Keep Both
  (the copy gets a free name like “photo 2.jpg”) or Replace if Newer. When asking, the choice
  covers the files inside merged folders too. Copying an item onto itself makes a copy named
  “name copy”.
- Failed transfers are retried (the original's `transfersRetryEnabled` and
  `transfersMaxRetry` settings). Rebuild defaults: on, 3 tries, 3 s apart (**estimated**);
  FTP and SFTP connections are checked and reopened before each retry. Each job has a stop
  button.
- Sync to… compares the active pane (source) with the other pane (destination) and makes the
  destination match: add new items, update changed ones (newer, or a different size if chosen),
  optionally delete what the source lacks. Options: subfolders, hidden files, name filters
  to include and to leave out (`.DS_Store` by default), and a time offset in hours for
  servers whose clocks differ (times within 2 s count as equal, **estimated**). Compare shows
  the plan first; nothing changes until Sync is pressed.
- Progress shows bytes done of total and the current file in the bottom bar.
- Move within this Mac is a rename; elsewhere it is copy then delete.
- On this Mac and mounted shares, Delete moves items to the Trash (NSFileManager
  `trashItemAtURL`), with no question; it can be undone. Delete Now and deleting on
  servers (no Trash there) are permanent and ask first. Empty Trash asks first and goes
  through Finder.
- Files dropped from Finder onto the window are copied into the active pane.
- Opening a remote file downloads it to a temporary folder and opens it in its usual app.

## File tools

- Quick Look is macOS's own (`qlmanage -p`); remote files are downloaded to a temporary folder
  first.
- Get Info shows kind, size, place, link target, dates, permissions (owner/group/everyone ×
  read/write/execute, or a number like 644) and owner/group. Changing them works on this
  Mac (chmod/chown), over SFTP (setstat; owner and group are numeric IDs there) and over FTP
  with `SITE CHMOD` (owner can't be changed over FTP). Several items can be changed at once.
- Multi-Rename applies, in this order: find/replace (optionally case-sensitive), case,
  text before/after, numbering (before, after or instead of the name; start, step, digits),
  and a new extension. The preview marks empty names, names with “/”, duplicates and names
  already in the folder; swapped names (a→b, b→a) go through a temporary name.
- New File, Duplicate (“name copy”), Make Alias (a Finder alias, this Mac only), Make Symlink
  (this Mac and SFTP), Finder Tags (the seven colour tags, this Mac only), Open With (apps
  from Launch Services), Open in Terminal (this Mac, mounted shares, or `ssh` into the folder
  on SFTP servers), Reveal in Finder, Invert Selection and Quick Select (select or deselect by
  pattern).
- Text encoding per connection, for FTP and SFTP: UTF-8 (default), Japanese (Shift JIS,
  EUC-JP, ISO-2022-JP), Chinese (GBK, GB18030, Big5), Korean, Cyrillic (Windows-1251,
  KOI8-R, KOI8-U, ISO 8859-5, IBM866), Western, Central European, Greek, Turkish, Hebrew,
  Arabic, Thai and Vietnamese. File names are read and written in it.

## Undo and Redo

Undo (⌘Z) and Redo (⇧⌘Z) cover rename, multi-rename, new folder/file, duplicate, alias,
symlink, tags, permissions/owner, copy, move and Move to Trash. Undoing a copy moves the
copies to the Trash (on servers they are deleted); undoing a move moves the items back;
undoing Move to Trash puts the items back where they were. Permanent deletes, Empty Trash
and Sync can't be undone. The menu names the step (“Undo Rename of “a.txt””). Steps that
need a server are dropped when it is disconnected (rebuild rules, **estimated**).

## Not included in this version

S3/AFP/NFS and the other cloud types, archives, a built-in preview pane (Quick Look is used
instead), asking about new SFTP host keys, transfer queue reordering and speed limits.
