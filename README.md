# forkz

A fast, native dual-pane file manager for macOS on Apple silicon, written in Rust with AppKit.

![forkz with a local folder on the left, an FTP server on the right, and a photo in the preview pane](docs/images/main.png)

**[Download the latest release](https://github.com/houseofmackee/forkz/releases/latest)** (Apple silicon, macOS 14 or later): signed with a Developer ID, notarized by Apple, and it updates itself. Or install it with Homebrew: `brew install --cask houseofmackee/tap/forkz`.

**Status:** early development. The local dual-pane file manager, SFTP, FTP and FTPS, WebDAV, S3, Google Cloud Storage, Azure Blob Storage, Box, and SMB, AFP, and NFS shares work; other cloud drives come later. See [PLAN.md](PLAN.md) for what is done and what is planned, and [CHANGELOG.md](CHANGELOG.md) for what changed in each release.

## Features

### Two panes, on the Mac and on servers

- Two panes side by side, or stacked one above the other (View > Stack Panes), each with tabs (drop files on a tab to copy or move them into its folder, or hold them there a moment to show it; drag a tab to the other pane to move it), and a sidebar with favorites, smart folders, iCloud Drive, volumes (network shares marked with a networked-drive icon, and grouped under their server when a server has two or more, with a chevron to collapse them; file servers on your network with nothing mounted are listed too (looked up at launch and when a share is mounted or unmounted), and clicking one connects to it; an eject button unmounts a share or ejects a drive, and names the app that is using it if macOS refuses), Network (the file servers on your network), saved sites, synclets, and Finder tags. Drag items in the sidebar to put them in the order you like, within each section. The sidebar, either pane, and the preview pane can each be hidden.
- A line in your accent color along the top of the active pane shows where commands, new connections, and Go to Folder will open. Tabs show a close button when the pointer is over them.
- A sortable list (name, date modified, size, kind, Git status, and more; on the Mac also image and video dimensions, duration, Date Last Opened, and Finder comments) with ".." on top to go up, groups by kind, dates, size, tag, name, extension, or owner, a clickable path bar (with a button for recent folders and servers), a filter field (text in the name, patterns such as `*.pdf; *.png`, or a regular expression between slashes, such as `/^IMG_\d+/`), and a status line with the selection size and free space; or icons, or columns, as in Finder
- A viewer for text and hex (F3) that highlights code and settings files and can edit them (on the Mac and on servers), and filename filters that hide items in the lists and leave them out of copies
- Copy, move, duplicate, trash, rename, new file, and new folder (right-click Copy To and Move To send items to the other pane, another open tab, or a folder you choose), with progress, Stop, Pause, and a conflict dialog (Replace, Replace if Older, Keep Both, Skip, Merge, and "Apply to all")
- Fast copies on APFS (clones), drag and drop with Finder, and Copy and Paste of files. Pasting an image (a screenshot, or an image copied in a browser) saves it as a PNG file in the pane's folder
- Undo and Redo (Command-Z and Shift-Command-Z) for renames, moves, Move to Trash (items are put back), new files and folders, and copies on the Mac, as in Finder; the Edit menu names what Undo will do
- New File starts empty or from a template: files you put in the templates folder (New File > Open Templates Folder) are offered there
- File > Make Link: symbolic links, Finder aliases, and hard links (into the other pane's folder when it shows another folder on the Mac, else beside the items); File > Set Date (as `touch` does, for files and folders); File > Flatten Folder (everything in a folder's subfolders moves up into it, and the emptied subfolders go)
- File > Images: convert images to JPEG, PNG, HEIC, TIFF, GIF, or BMP, make smaller copies (at most 640 to 3840 pixels), rotate them, or make one PDF of them, a page each
- File > Split File and Join Files: a large file in parts of any size ("movie.mkv.001", ".002", and so on, as 7-Zip and `split` make them), and back
- Commands > Copy to Several Folders: one copy of the selection to each folder checked (the other pane's, favorites, recent folders, or others you pick)
- Quick Look (Space, Command-Y, or a force click on the trackpad, as in Finder), Share in the right-click menu, a hidden files toggle, and live updates when folders change
- Flat View (Option-Command-F): every file in a folder and the folders in it, in one list
- Reopen Closed Tab (Shift-Command-T), Move Tab to Other Pane, Close Other Tabs (Option-Command-W) and Close Tabs to the Left or Right (also when you right-click a tab), New Folder in Other Pane, Select Same Type, and the mouse's Back and Forward buttons
- View > Show Item Info: under each name in the icon view, how many items a folder holds, an image's size in pixels, or a movie's or song's length, as in Finder
- Go > Recent Folders: the folders you were in lately, on the Mac and on servers
- App Cleaner (Commands > App Cleaner, as the AppCleaner app does): the apps selected (or chosen) and everything they left, in your Library (settings, caches, support files, containers, crash reports) and for all users in /Library (support files, background services, helper tools), to move to the Trash in one go. Moving an app to the Trash offers the same for what it left. Files for all users start unchecked and need an administrator's password, which Finder asks for once
- Sounds as in Finder for moving items to the Trash and deleting them, and a chime when a long transfer finishes (or a different sound if something failed); they follow macOS's "Play user interface sound effects" setting and can be turned off in Settings > General
- Folder sizes, checksums (MD5, SHA-1, SHA-256, SHA-384, and SHA-512; File > Checksums also writes a checksum file for files and folders, as `shasum` does, and verifies one, or a file against a checksum you copied), Export Folder Tree (a text listing of a folder and everything in it), a built-in compare for files and folders (or your own diff tool), Compare Panes, and Open in Terminal with your terminal app
- A terminal pane below the panes (View > Show Terminal, Control-`) that follows the active pane's folder
- Workspaces: saved sets of tabs for both panes, including server folders
- A transfer queue: speed limits, Pause and Resume, Pause All and Stop All, and waiting transfers that can be started now or moved up and down (right-click a transfer), plus rules for errors
- Zoom (Command-= and Command-minus) and a Settings window (Command-comma) with color themes, text size, row spacing, and your own keyboard shortcuts, and a search field that finds a setting (or a command's shortcut) by its words
- Optionally, each folder keeps its own view, sort, and grouping (Settings > General > Remember view settings for each folder); other folders use the default view, set with View > Use as Default View
- Optionally used for "Show in Finder" in other apps (Settings > General): the file opens selected in forkz. macOS keeps Finder as the app that opens folders, but forkz can open them with Open With

### Icons, columns, Group By, and Git status

![Icon view: folders and files as large icons, with the selected folder highlighted](docs/images/icons.png)

![Column view in the top pane, and below it a list grouped by kind with a Git column showing modified and untracked items](docs/images/columns.png)

Each pane shows a list (Command-1), icons (Command-2), columns (Command-3), or a gallery (Command-4), as in Finder. The gallery shows a large preview of the selected item (Quick Look, or its icon for items on servers and in archives), its name and details, and a strip of the folder's items below; the arrow keys move along the strip. Typing a name selects the item in every view. Icons and the gallery's strip show thumbnails of the files' contents, and icons grow with the text size (zoom); in column view, choosing a folder opens its contents in the next column, and the arrow keys browse. In every view, commands, Quick Look, the preview pane, and drag and drop work as in the list: drag items out to another pane or to Finder, or drop them on a folder (or a column or the view itself) to copy or move them there. As in Finder, dragging moves items on the same disk and copies them to another (Option copies, Command moves); Settings > General > Dragging can make drags between panes always move, on this Mac or within one server. View > Group By groups the list by kind, date modified, date created, or date last opened (Today, Yesterday, Previous 7 Days, and so on), size, tag, first letter of the name, extension, or owner, keeping the sort within each group. View > Stack Panes puts the panes one above the other.

In a Git repository, the Git column (View > Columns) shows whether each item is modified, added, untracked, renamed, ignored, or in conflict; a folder shows the most important change inside it. It uses Homebrew's git, or Apple's when the command line tools are installed. The Git menu (and the context menu's Git submenu) stages and unstages the selected items, commits with a message (optionally staging everything first), pulls, pushes (the first push of a branch sets its upstream), and switches branches or makes a new one; the end of the status line shows the branch and how far it is ahead of or behind its upstream ("main ↑2"), as a menu of the local branches to switch to. git never stops to ask for a password or open an editor: it uses your keychain and SSH agent, and if anything else is needed, its message says so.

### Preview pane and archives

![The preview pane listing the contents of a zip file](docs/images/archive.png)

The preview pane (Shift-Command-P) shows Info, a Quick Look preview, the session's transfers, and a log. It can expand to fill the window (Control-Command-P) and shrink back. For an archive it lists what is inside.

Archives (zip, tar, 7z, rar, iso, and more) open like folders: copy items out to extract them, on the Mac or on a server, or right-click an archive and choose Extract To (this folder, the other pane, another tab, or a folder you choose). Zip, tar (plain, gzip, bzip2, or xz), and 7z archives on the Mac can also be changed in place: copy or drag items into them, rename and delete items, and make folders. Other formats, and archives on servers, are read-only. Compress makes zip, tar.gz, 7z, and other archives.

### Rename Multiple Items

![Rename Multiple Items replacing a prefix and lowercasing extensions, with a live preview](docs/images/rename.png)

Select several items and press Return (or Option-Command-R). Rules (replace, regular expressions, insert, remove, case, numbers, dates including when a photo or video was taken, media names, scripts, and names from a list) stack, the preview shows every new name and any problems before anything changes, and presets keep rule sets for next time. Saved presets also appear in the sidebar: drop files on one, or click it, to rename the selection with it.

#### Movies, TV, music, and photos

The Media Name rule names files the way FileBot does, from a pattern such as `{n} - {s00e00} - {t}` ("Breaking Bad - S01E02 - Cat's in the Bag"). Its fields come from:

- **the file name**: title, year, season and episode, air date, source, HDR, and release group;
- **the file itself**, on the Mac: a video's resolution, codecs, audio channels, and length (read from MP4, MOV, and MKV files, so badly named files still say "1080p");
- **TV episodes** on TVmaze or TheMovieDB (episode titles and air dates; anime-style numbers such as "Show - 27" count from the first episode), and **movies** on TheMovieDB (the proper title and year). When several shows or movies have the name (Doctor Who, 1963 and 2005), forkz asks which, once;
- **songs' tags** (ID3, MP4, FLAC, and Ogg): `{artist}`, `{album}`, `{track}`, `{title}`, and more;
- **photos' EXIF**: `{date}`, `{time}`, `{camera}`, `{lens}`, `{focal}`, `{aperture}`, `{iso}`, and the town and country they were taken in (`{city}`, `{country}`, from their GPS position);
- **checksums**: `{crc32}` and `{md5}`. A CRC-32 already in a name ("[1A2B3C4D]") is checked, and a file that does not match keeps its name.

A `/` in the pattern sorts files into folders, made as needed: `{n}/Season {s}/{n} - {s00e00} - {t}` builds a Plex or Jellyfin library, and `{artist}/{album}/{track} {title}` a music one. Point at the pattern for every field; a field with no value leaves nothing behind, such as an empty "()". Files that belong to another go with it: subtitles ("Movie.en.srt" keeps its language), NFO files and artwork ("Movie-poster.jpg"), XMP sidecars, and RAW+JPEG pairs, whether or not they were selected. Files a database does not know keep their names, and the preview says why. With a database, "Also save posters and NFO files" writes what Kodi, Plex, Emby, and Jellyfin read: an NFO for each movie or episode, and "tvshow.nfo" and "poster.jpg" for a series.

Other rules: **Script** runs a small Rhai script for each name (`name`, `ext`, `index`, `number`, and `count`; for example `` `${number} ${name.to_upper()}` ``), limited in steps so a mistake cannot hang forkz. **Names from List** takes new names from a pasted list, one a line. Every rule can be limited to some files with **Only for** (`*.jpg; *.png`).

File > Rename History puts back the old names of an earlier rename on the Mac, days later if need be (the latest 500 are kept).

File > Download Subtitles finds the best subtitle for each selected video on OpenSubtitles (by the file's hash, which matches the exact release, and by its name) and saves it next to the video as "Video.en.srt". The language is asked for, starting with the Mac's. OpenSubtitles limits downloads per day; when the limit is reached, forkz offers to sign in to a free OpenSubtitles account, which raises it (the password can be kept in the Keychain).

Episode data comes from [TVmaze](https://www.tvmaze.com) (CC BY-SA). This product uses the TMDB API but is not endorsed or certified by [TMDB](https://www.themoviedb.org). Subtitles come from [OpenSubtitles](https://www.opensubtitles.com).

### Search

![Search results for images across subfolders, with a Folder column](docs/images/search.png)

Search (Shift-Command-F) finds items by name or contents, by kind (folders, images, movies, audio, documents, archives, source code, and more), by Finder tag, by size (larger or smaller than a size you type), and by when they were modified (today, the last 7 or 30 days, the last 12 months, more than 30 days or a year ago, or between two dates), or any mix of these. Smart folders keep dates relative, so "the last 7 days" stays current. It uses Spotlight on the Mac and also works on servers and in archives. The results open in a pane, with a column for the folder each one is in, and work like any other list.

A search on the Mac can be saved as a smart folder ("Save as a smart folder in the sidebar"): clicking it in the sidebar searches again and shows what it finds now. Right-click a smart folder to change its search, rename it, or delete it.

### Compare files and folders

![Two versions of a JavaScript file side by side, with changed lines in blue, the changed words marked, and added lines in green](docs/images/compare-files.png)

Compare Files (Control-Command-C) compares two selected files, or one selected in each pane, in a window of its own: side by side, line by line, with changed lines in blue (and the words that changed marked), removed lines in red, and added lines in green. Command-Down Arrow and Command-Up Arrow move to the next and previous change, and whitespace or case can be ignored. Binary files are compared byte by byte. It works on the Mac, on servers, and in archives.

The terminal pane (View > Show Terminal, Control-`) runs your login shell, with your shell settings, below the panes, starting in the active pane's folder. While the shell waits for a command, it follows the active pane to each folder you go to (View > Terminal Follows Active Pane turns that off). Control-` gives it the focus, and again hides it; it keeps its height. Copy, Paste, and Command-K (clear) work as in Terminal, and typing `exit` closes it. Drag files and folders into it (from the panes or Finder) to type their paths, quoted for the shell; items from a server pane give their paths on the server, for an `ssh` session there.

![Two website folders compared: files only on one side, files of different sizes, and identical files, with each folder's contents indented below it](docs/images/compare-folders.png)

Two folders are compared with everything in them: what only one side has, what differs in size or date (or in contents, with Compare Contents), and what is the same. Double-click two files to compare them. Settings > General can send Compare Files to FileMerge, Kaleidoscope, Beyond Compare, BBEdit, Visual Studio Code, or Araxis Merge instead.

Compare Panes (Commands menu) selects, in each pane, the items that differ from the other pane: what the other pane does not have, files that are newer, and files of the same date but a different size. Copy the selection over to bring the folders in line.

### Sync Folders and synclets

![Sync Folders comparing a local folder with a staging server, showing four copies and one delete](docs/images/sync.png)

Sync Folders (Shift-Command-S) compares the two panes' folders, on the Mac or on servers, and shows what would be copied or deleted and why, before anything happens. Any item can be left out. It syncs one way or both ways, with options for subfolders, hidden items, new and changed items, empty folders, deleting what only the target has (off unless chosen), a time offset for servers whose clocks differ, and names to skip.

A sync can be saved as a synclet in the sidebar: clicking it connects to its sites if needed and compares right away. Sync Browsing (Shift-Command-B) keeps the other pane in the matching folder while you browse.

Synclets can also run by themselves: right-click one and choose Schedule to run it every 15 minutes, every hour, every 6 hours, every day at a time, or a few seconds after files change in its folder on the Mac. A scheduled synclet runs in the background through macOS's launchd, even when forkz is closed (while you are logged in), using the saved sites and their Keychain passwords. Its icon in the sidebar shows a clock, or a warning if the last run failed; point at it to see when it last ran and what it did. Each run's output goes to `~/Library/Logs/forkz`. A synclet with a folder in Desktop, Documents, or Downloads may need macOS's permission for forkz to reach that folder the first time it runs. When a scheduled synclet stops working, forkz posts a notification (once, not at every failed run), and another when it works again; macOS asks the first time you schedule one whether forkz may post notifications.

### Menu bar

forkz also sits in the menu bar (Settings > General turns it off, as does Hide Menu Bar Icon in its menu). Its menu lists the synclets, each with its schedule and how its last run went, and Run Now (in the background), Open in forkz, and Show Log; the saved sites, to connect to one; and the running transfers, with Pause All (or Resume All) and Stop All. The icon shows a warning when a scheduled synclet's last run failed, and turns while one runs from the menu.

### Transfer queue

![Five uploads to a server: two running, three waiting with their place in line, and Pause All and Stop All above them](docs/images/queue.png)

Transfers beyond the simultaneous limit (Commands menu, default 2) wait in a queue, each showing its place in line. Right-click a transfer to start it now, move it to the top, up, down, or to the bottom, pause it, or stop it. With several transfers, a line above them shows how many are waiting, with Pause All (or Resume All) and Stop All. Speed limits for uploads and downloads, and what to do on errors, are in Settings > Transfers.

Uploads and downloads are checked: once a file is copied, its checksum is compared with the one the server keeps (MD5 on S3, Google Drive, and Azure; SHA-1 on Box; Dropbox's content hash; OneDrive's QuickXorHash; and SHA-256 on SFTP servers that run `sha256sum` or `shasum`), and a copy that differs is made again. When a connection drops or a server is busy, forkz connects again and goes on, up to five times, waiting 1, 2, 4, 8, then 16 seconds, before showing the error. Both are on by default, in Settings > Transfers, and apply to `forkz copy` and `forkz sync` too. So is keeping the Mac awake: while files are copied, moved, deleted, or compared for a sync (in the app, from the command line, or in a scheduled synclet), the Mac does not go to sleep for being idle, though the screen may.

### Command palette

![The command palette showing commands and saved sites that match "on"](docs/images/palette.png)

The command palette (Option-Command-P) runs any command and goes anywhere: places, favorites, recent folders, devices, sites, server folders, synclets, smart folders, and workspaces. It also applies rename presets to the selection and opens the selected file with any app that can open it.

### Color themes

![forkz in the Dracula theme, with rename presets in the sidebar](docs/images/themes.png)

Settings > Appearance has a theme for the file lists and the sidebar: macOS's own colors (light, dark, or following macOS), or one of the built-in themes, such as GitHub Light, Solarized, Catppuccin, Dracula, Nord, One Dark, Monokai, Gruvbox, and Tokyo Night. Customize… turns the chosen theme into one of your own, with a color well for each color.

<img src="docs/images/theme-editor.png" alt="The Customize Theme editor with a color well for each of a theme's colors" width="380">

Your themes are TOML files in the themes folder (`~/Library/Application Support/forkz/themes`), so they can also be written by hand or shared:

```toml
name = "Sunrise"
dark = false
background = "#fdf6e3"
alternate = "#eee8d5"
text = "#586e75"
secondary = "#93a1a1"
selection = "#268bd2"
selection_text = "#fdf6e3"
accent = "#b58900"
sidebar = "#eee8d5"
```

### Viewer

![The viewer showing a source file as text, with Text and Hex modes and a Wrap Lines option](docs/images/viewer.png)

View (F3) opens a file in a window of its own, on the Mac, on a server, or in an archive: as text (UTF-8, UTF-16, or Latin-1, with Command-F to search and optional line wrapping) or as hex, with offsets and characters. Files that look binary open in hex. Up to 64 MB of a file is read.

Code and settings files are highlighted: comments, strings, numbers, keywords, and keys, for Rust, Python, JavaScript and TypeScript, Swift, C and Objective-C, Go, Java and Kotlin, Ruby, PHP, shell scripts, SQL, CSS, Lua, JSON, YAML, TOML and INI, HTML and XML, and Markdown. Check Edit to change the text (with Undo); Command-S saves it, in the encoding the file had, on the Mac or the server. Closing with unsaved changes asks whether to save them.

### Filename filters

![Settings > Filters with filters for build output, macOS metadata, logs, and version control folders](docs/images/filters.png)

Filters are named sets of patterns, such as `node_modules; target; *.o`, as in FileZilla. Each can hide matching items in the lists, leave them out of the folders you copy (uploads and downloads included), or both, and apply to files, folders, or both. Settings > Filters edits them and comes with a few to start from; View > Use Filename Filters turns them all on or off, and the status line says how many items they hide. Items you choose yourself are always copied, and moves take everything, so nothing is left behind.

### Find Duplicates

![Duplicate photos and a movie in groups, with all but the oldest copy of each marked for the Trash](docs/images/duplicates.png)

Find Duplicates (Commands menu) looks through a folder on the Mac and everything in it for files with the same contents (by size, then by SHA-256), and lists them in groups, the ones that take the most space first. Mark copies by hand, or all but the oldest or newest of each group, and move them to the Trash; one copy of each file is always kept. Double-click a file to show it in the pane.

### Disk Usage

Disk Usage (Commands menu) measures the pane's folder and everything in it, on the Mac or on a server, and shows it as a tree, largest first: each item's size, its share of its folder as a bar, and how many files it holds. Open folders to see what takes the space; very full folders sum up their smallest items in one row. Show in Pane (or a double-click) selects an item in the active pane, and on the Mac, Move to Trash removes it right there.

### Environment Variables

Environment Variables (Commands menu) shows what a new terminal window gets, and where each variable comes from. forkz starts your login shell (zsh or bash) as Terminal does, with tracing on, so every variable is listed with the file and line that set it (your startup files, the files they load, or /etc), or as coming from the login session macOS starts or from the shell itself. Selecting a variable lists every line that sets it, in the order they run; for PATH, each folder with where it came from (folders added by path_helper point to their file in /etc/paths.d), whether it exists, and whether it is listed twice. Open Source shows the line in the viewer. Values of variables named like tokens, keys, and passwords stay hidden until Show Secrets is ticked.

Add, Change, Remove, and Add to PATH edit your own startup files (never /etc): a value is changed on the line that sets it when that line does nothing else, and otherwise set again at the end of ~/.zshrc. Clean Up looks for PATH folders that do not exist or are listed twice, lines a later line overrides, empty variables, and secrets kept in plain text, and offers fixes to tick. Every change is shown before it is saved, each file is backed up first (in ~/Library/Application Support/forkz/env-backups), and lines are turned into comments rather than deleted. Changes apply to terminal windows opened afterwards.

### Drop Stack

Window > Show Drop Stack (also a toolbar button) opens a small shelf that floats above other windows, Finder included. Drop files on it from any folder to gather them, then drag them out together onto a pane or into Finder, or copy or move them to the active pane's folder (on the Mac or a server) with its buttons. The stack keeps where the files are, not copies, and remembers them between launches; files moved away leave it.

### Finder tags and Select Matching

- Tags show as colors on file icons, and tagged folders take their tag's color, as in Finder; folders customized in Finder (macOS 26 and later) show their symbol or emoji. Tags… edits them, suggesting tags as you type (those you used lately, the selection's, and Finder's), and a tag in the sidebar finds everything with it.
- Select Matching (Option-Command-A) selects items by name pattern, and can add them to the selection or remove them from it.

### Shortcuts and forkz:// links

forkz has actions in the Shortcuts app: Open in forkz (a folder, or a file selected in its folder, in either pane or a new tab), Connect to Site in forkz, Search in forkz, Open Synclet, Open Smart Folder, Open Workspace, and Run forkz Command (Compare Panes, Find Duplicates, Flat View, and the other menu commands; commands that delete or move items are not offered). Saved sites, synclets, smart folders, and workspaces can be picked from a list.

The same things work as `forkz://` links, for scripts, launchers such as Raycast and Alfred, and web pages (`open "forkz://..."` in Terminal, or `forkz 'forkz://...'` from the command line). Values are percent-encoded (a space is `%20`):

| Link | Does |
| --- | --- |
| `forkz://open?path=~/Downloads` | Shows a folder (or a file, selected) in the active pane; add `pane=left`, `right`, or `other`, and `tab=new` |
| `forkz://connect?site=Staging&path=/var/www` | Connects to a saved site (by name), optionally in a folder |
| `forkz://search?path=~/Documents&text=invoice&kind=documents` | Searches a folder (`kind`: folders, files, images, movies, audio, documents, archives, or code; `contents=1` searches inside files; `larger=100MB`, `smaller=1MB`, and `days=7` for files modified in the last 7 days) |
| `forkz://synclet?name=Website` | Opens a synclet and compares its folders |
| `forkz://smart-folder?name=Photos` | Opens a smart folder |
| `forkz://workspace?name=Work` | Opens a workspace |
| `forkz://command?name=ComparePanes` | Runs a command by its id, such as `ComparePanes`, `FindDuplicates`, `FlatView`, `SwapPanes`, or `SyncFolders` (Run forkz Command in Shortcuts lists them all) |

## SFTP

- **Connect** with File > Connect to Server (Command-K), the toolbar, a saved site in the sidebar, Go to Folder, the command palette, or `forkz sftp://user@host:port/path`.
- **Log in** with a password (also keyboard-interactive), a private key file (asks for its passphrase), or the SSH agent. With nothing saved, keys from the agent and `~/.ssh` are tried before asking for a password.
- **Host keys** are checked against `~/.ssh/known_hosts` and keys you trusted in forkz. A new server asks you to compare the SHA256 fingerprint; a changed key gets a strong warning.
- **Sites** keep the server, login, a remote folder to open, and a local folder for the other pane. Passwords are kept in your login Keychain, never in a file. Connected sites show a green icon and an eject button in the sidebar.
- **Folders you open again** show at once, from their last listing, while forkz lists them again in the background ("updating" in the status line); the fresh listing then takes its place (Settings > Transfers > Server folders turns this off). The refresh button in a pane's bar lists its folder again; the toolbar's refreshes both panes.
- **Folders full of files** copy to and from servers four files at a time, each with its own connection.
- **Transfers** between the Mac and a server, or between two servers, run on their own connection with progress, Stop, and Pause, keep modification dates, and replace files only once the new copy is complete. Drag and drop works between panes and from Finder.
- **On the server:** browse, rename, new folder, delete (asks first: servers have no Trash), open a file (saving it uploads it back), Copy Server Link (an `sftp://` link), and Open in Terminal (an SSH session in that folder).
- **`~/.ssh/config`** hosts work anywhere a server name goes (HostName, User, Port, IdentityFile, IdentitiesOnly, ProxyCommand, ProxyJump, wildcards, Include); the Connect form lists them. ProxyJump uses the system `ssh` for the jump hosts (key or agent login).
- **Permissions, Owner, and Group** columns; Permissions… (Command-I) changes permissions, optionally for everything inside a folder.
- **Columns** are chosen by right-clicking the column titles or with View > Columns, separately for the Mac and for servers.
- **Simultaneous transfers** (Commands menu, default 2): more uploads and downloads wait their turn. Right-click a transfer to start it now or move it up or down the queue; with several, Pause All and Stop All appear above them.
- Dropped connections reconnect by themselves.
- **Interrupted transfers resume** from their partial file, if the original has not changed since.
- **Drag to Finder:** files and folders dragged from a server pane download where you drop them.

## FTP, WebDAV, S3, cloud storage, and network shares

Choose the protocol in Connect to Server; sites keep it.

- **FTP and FTPS:** encrypted with TLS when the server offers it (the default), TLS required, or plain FTP. Certificates are checked by macOS; a self-signed one shows its fingerprint to trust once. Passive mode, MLSD listings where available, and resumed transfers.
- **FXP:** copies between two FTP servers go straight from one server to the other when both allow it, without passing through your Mac (the activity shows "server to server"). Many servers refuse this; forkz checks once per pair of servers and otherwise copies through the Mac as usual. With FTPS, one of the servers must support SSCN; FXP is never used when only one of the two connections is encrypted.
- **WebDAV** over HTTPS or HTTP, with Basic login. Put the server's WebDAV path in Remote folder (for Nextcloud, `/remote.php/dav/files/USER`).
- **S3 and S3-compatible storage:** the access key ID goes in User and the secret key in Password (kept in the Keychain). The top level lists your buckets. The region comes from an AWS server name (`s3.eu-west-1.amazonaws.com`); for other providers, set it in Region (Cloudflare R2 uses `auto`). Files up to 5 GB; folders can be created and deleted, files renamed. Copies and moves within one account (between its buckets, say) happen on the server, also for folders and for files over 5 GB.
- **AWS profiles:** instead of keys, choose an AWS profile (from `~/.aws/config` and `~/.aws/credentials`, as the AWS CLI uses them) in AWS profile, or open `s3://profile@bucket/folder`; `s3://bucket` offers your profiles first. Profiles with IAM Identity Center (SSO) use the sign-in the AWS CLI made (`aws sso login`) and renew it, or forkz signs in in the browser itself (and keeps the sign-in where the CLI does). Roles assumed from another profile (asking for an MFA code if the profile has `mfa_serial`), `credential_process`, and keys with session tokens work too; keys that expire are renewed while connected.
- **Google Cloud Storage** through its S3-compatible XML API: create an HMAC key (Cloud Storage > Settings > Interoperability) and put the access key in User and the secret in Password. Server defaults to `storage.googleapis.com`.
- **Azure Blob Storage:** the storage account name goes in User and an access key in Password. Server defaults to `ACCOUNT.blob.core.windows.net`; the top level lists the account's containers, and Remote folder can start in one (`/container/folder`). Files up to 5000 MiB; folders work as in the Azure portal. For the Azurite emulator, set Server to `127.0.0.1` and Port to `10000`.
- **Dropbox:** choose Dropbox in Connect to Server, and sign in in the browser when forkz opens it; forkz keeps the sign-in in your login Keychain. Files of any size (large ones are uploaded in parts); copies within Dropbox happen on its servers; deleted items can be restored in Dropbox.
- **Google Drive:** choose Google Drive in Connect to Server, and sign in in the browser. My Drive shows as folders; Google Docs, Sheets, and Slides show as Word, Excel, and PowerPoint files (drawings as PDF) and are exported when copied or opened. Drive allows several items of one name in a folder: the second shows as "name (2)". Copies within Drive happen on Google's servers, and deleted items go to Drive's trash.
- **OneDrive:** choose OneDrive in Connect to Server, and sign in in the browser with a personal Microsoft account or a work or school account (an organization may need to approve forkz first). forkz keeps the sign-in in your login Keychain. Files of any size (large ones are uploaded in parts); files keep their dates; copies within OneDrive happen on Microsoft's servers, and deleted items go to the OneDrive recycle bin.
- **Box:** choose Box in Connect to Server (no server, user, or password), and sign in in the browser when forkz opens it. forkz keeps the sign-in in your login Keychain, so later connections go straight in (Box asks again after 60 days without connecting). Remote folder can start in a folder (`/Projects`). Files of any size the account allows (large ones are uploaded in parts); deleted items go to Box's trash.
- **SMB, AFP, and NFS** shares are mounted by macOS, as in Finder (its sign-in and share-picker dialogs included), and browsed like folders on the Mac. Put the share in Remote folder (for example `Public` or `Public/Photos`), or leave it empty to choose. A share that is already mounted is used as it is. Disconnect (Command-E) unmounts the share.
- `s3://bucket/folder` opens a bucket on AWS (forkz asks for the keys and finds the region).
- **Share links** (Edit > Copy Share Link): a link anyone can open to download a file, for 1 hour to 7 days: a presigned URL on S3 and Google Cloud Storage, a shared access signature on Azure, and a shared link on Box (also for folders; Box lets only paid accounts set when a link stops working, so on others it stays until removed in Box). On OneDrive it is a view-only link; personal accounts without Microsoft 365 cannot set when it stops working, so it stays until removed in OneDrive.
- Addresses work in Go to Folder and on the command line: `sftp://`, `ftp://`, `ftps://`, `dav://`, `davs://`, `s3://`, `gs://`, `azure://`, `box://`, `dropbox://`, `gdrive://`, `onedrive://`, `smb://`, `afp://`, and `nfs://`.

### Importing from FileZilla

File > Import Sites > Import from FileZilla reads `~/.config/filezilla` and shows what it found before changing anything:

- Sites from the Site Manager (SFTP, FTP, FTPS, S3, and WebDAV), with their folders, saved passwords (into the Keychain), key files, and default remote and local folders
- The host keys FileZilla trusts, so known servers do not ask again
- Settings forkz has an equivalent for: show hidden files, keeping modification dates, what to do when a file exists on download or upload, the number of simultaneous transfers, the connection timeout, and extra key files

Sites using implicit FTPS (port 990) or protocols forkz does not have, and passwords protected by a FileZilla master password, are listed as not imported. FileZilla's files are not changed.

### Other apps, and moving sites to another Mac

- File > Import Sites > Import from Cyberduck reads Cyberduck's bookmarks (SFTP, FTP, FTPS, WebDAV, S3, and SMB, with their folders and key files).
- File > Import Sites > Import from WinSCP reads a `WinSCP.ini` (in WinSCP on Windows: Tools > Export/Backup Configuration), with its folders.
- File > Export Sites saves your sites to a file, and File > Import Sites > Import Sites from File brings them in on another Mac. Passwords are not included: forkz asks for them when connecting.

Sites forkz already has are left as they are. Transmit's exports are in a private format, so its servers cannot be imported.

## From Terminal

`forkz .` opens the current folder in forkz, and `forkz ~/Projects` or `forkz sftp://me@host/var/www` other places; a running forkz shows them in its window. Installed with Homebrew, the `forkz` command is there already; otherwise choose forkz > Install Command Line Tool (it asks for an administrator's password, and puts the command in /usr/local/bin). Without the command, `open -a forkz .` works too.

### Copying and syncing without a window

`forkz copy`, `forkz sync`, and `forkz synclet` move files to and from servers with no window, for scripts and quick uploads; `forkz rename` renames a folder's files with a saved Rename Multiple Items preset (where several shows have a name, it skips them and says so). They use your saved sites, their passwords in the Keychain, and the server keys forkz trusts, as the app does.

```sh
forkz copy report.pdf notes.txt "Web Server:/var/www/files"   # files and folders into a folder
forkz sync --dry-run site/ mmg-staging.com:app/forkz          # what would change
forkz sync --hidden --delete site/ mmg-staging.com:app/forkz  # make the server's folder like site/
forkz synclet Website                                         # a saved synclet, with its options
forkz synclet Website --watch                                 # again after each change, until stopped
forkz rename --preset "TV Library" ~/Downloads/TV --dry-run    # the new names a saved preset gives
forkz rename --preset "TV Library" ~/Downloads/TV --watch      # rename downloads as they arrive
```

- **Places:** a path on the Mac, `SITE:PATH` for a saved site (by its name; a relative path starts in the site's remote folder), or an address such as `sftp://me@host/var/www`. An address uses the saved site for that server if there is one.
- **copy** copies into the destination folder, making it if needed. Files already there are replaced, and folders are merged.
- **rename** renames the files in a folder on the Mac with a preset saved in Rename Multiple Items. `--only 'PATTERNS'` picks names (`*.mkv;*.mp4`), `--dry-run` lists the new names without renaming, and `--watch` keeps running and renames files as they arrive (with `launchd` or a login item, a downloads folder sorts itself).
- **sync** copies what is new or changed. `--delete` also deletes what only the destination has, `--hidden` includes hidden items such as `.htaccess`, `--exclude 'PATTERNS'` leaves out names (separated by `;`; the default is `.DS_Store`), and `--dry-run` lists the changes without making them.
- **Passwords:** from the Keychain for saved sites. Otherwise forkz asks in the terminal, or reads the password from standard input with `--password-stdin`. A server key forkz has not trusted yet is asked about in the terminal; with no terminal, the connection stops.
- The exit status is 0 when everything worked, 1 when something failed, and 2 for a mistake in the command. `forkz --help` lists everything.

## AI tools (MCP)

AI apps such as Claude Code and Claude Desktop can use forkz through the Model Context Protocol: browse your saved sites and folders on the Mac, read text files, and copy and sync files, with the passwords staying in forkz's Keychain entries. Turn it on in Settings > AI, then add it to Claude Code with the command shown there (`claude mcp add -s user forkz -- /usr/local/bin/forkz mcp`, for Claude Code in any folder); other apps start `forkz mcp`, which talks over standard input and output (nothing listens on the network).

- **Off until turned on,** and **read-only** until you allow changes: then AI tools can copy, sync, and run synclets. They can never delete anything (a synclet that deletes can only be dry-run), and syncs are dry runs unless the AI asks otherwise.
- **Only the sites you choose** (or all saved sites), plus absolute paths on the Mac. Unsaved servers are refused. A server key forkz does not trust yet, or a password that is not saved (or not accepted), is refused rather than asked, and the error says which. Connections to servers close after two minutes without use, and open again when needed: each AI session runs its own `forkz mcp`, and servers limit how many logins stay open.
- **Tools:** `list_sites`, `list_synclets`, `list_folder`, `get_info`, `read_text_file` (up to 256 KB of text), `sync`, `copy`, and `run_synclet`. Places are named `SITE:PATH` (a saved site's name) or an absolute path.
- Every call is logged in `~/Library/Logs/forkz/mcp.log` (Settings > AI > Show Log).

## Raycast

The [Raycast](https://www.raycast.com) extension in `raycast/` connects to saved sites, opens recent folders and favorites, runs synclets, opens smart folders and workspaces, opens Finder's folder in forkz, and searches files, all through `forkz://` links. Its README is its Store page.

To work on it: `cd raycast && npm install --registry=https://registry.npmjs.org/`, then `npm run dev` (it shows up in Raycast while that runs), `npm run lint`, and `npm run build`. The lists come from `src/data.ts`, which reads forkz's `settings.toml` and `sites.toml` (names, folders, and addresses only, never the Keychain) and has no Raycast imports, so it runs in plain Node. Before publishing, check that `package-lock.json` only points at `registry.npmjs.org`, and add two or three 2000 by 1250 screenshots to `raycast/metadata` (Raycast's Capture Window command, with Save to Metadata). `npm run publish` must run in a real terminal; it opens a draft pull request in raycast/extensions, which needs `gh pr ready` before anyone reviews it. After it is merged, copy the reviewer's changes back (`npx @raycast/api@latest pull-contributions`).

## Custom tools

Settings > Tools holds your own commands, run by zsh in the pane's folder on the selection: from Commands > Tools, the toolbar (View > Customize Toolbar, with an SF Symbol as the icon), or the command palette. In a command, `{selection}` is the selected items (or the folder if none are selected), `{file}` the first one, `{names}` their names, `{folder}` the pane's folder, and `{other-folder}` and `{other-selection}` the other pane's; paths are quoted for the shell. The same are in the environment as `FORKZ_SELECTION` (one path a line), `FORKZ_FOLDER`, and `FORKZ_OTHER_FOLDER`. A tool can show what it printed when it is done; if it fails, forkz shows its error output. Stop in the activity area ends a tool that runs too long. A few examples come with forkz:

| Tool | Command |
| --- | --- |
| Make Executable | `chmod +x {selection}` |
| Count Lines | `wc -l {selection}` (shows the output) |
| Disk Usage | `du -sh {selection}` (shows the output) |

## Keyboard

| Key | Action |
| --- | --- |
| Tab | Switch to the other pane |
| Return or F2 | Rename in the list (several items: Rename Multiple Items); clicking the name of the selected item again does the same. While renaming, Tab and Shift-Tab rename and go on to the next or previous item |
| Command-Down or Command-O | Open |
| Option-Command-O | Open with the default app (right-click > Open With for another) |
| Command-Up, or open ".." | Enclosing folder |
| Command-[ and Command-] | Back and forward |
| Command-R, Control-Command-R | Refresh the pane, refresh both panes |
| Space or Command-Y | Quick Look (also a force click on the trackpad) |
| F3 | View (text or hex) |
| F5 or Shift-Command-C | Copy to the other pane |
| F6 or Shift-Command-M | Move to the other pane |
| Command-C, Command-V, Option-Command-V | Copy items, paste items, move items here |
| Option-Command-C | Copy Path (on a server: Copy Server Link) |
| F7 or Shift-Command-N | New folder |
| Option-Command-N, Control-Command-N | New file, new folder with the selection |
| Command-D | Duplicate |
| F8 or Command-Delete | Move to Trash |
| Option-Command-Delete | Delete immediately |
| Option-Command-R | Rename multiple items |
| Command-A | Select all items |
| Option-Command-A | Select matching items |
| Option-Command-F | Flat view (again: back to the folder) |
| Command-F | Filter the list |
| Shift-Command-F | Search |
| Option-Command-P | Command palette |
| Shift-Option-Command-R | Repeat Last Command (the last command run on items, such as Compress or Rotate Right) |
| Shift-Command-S, Shift-Command-B | Sync folders, sync browsing |
| Shift-Command-G | Go to folder |
| Shift-Command-H, Shift-Command-D, Shift-Command-O, Option-Command-L, Shift-Command-A | Home, Desktop, Documents, Downloads, Applications |
| Shift-Command-R | Show in Finder |
| Option-Command-T | Open in Terminal |
| Control-` | Show the terminal pane (again: hide it) |
| Control-Command-T | Add to the sidebar |
| Command-U | Swap panes |
| Option-Command-= | Same folder in the other pane |
| Command-K, Command-E | Connect to a server, disconnect |
| Command-I | Permissions |
| Option-Command-S | Calculate folder sizes |
| Control-Command-C | Compare files or folders |
| Command-Down Arrow, Command-Up Arrow | Next change, previous change (when comparing files) |
| Shift-Command-. | Show or hide hidden files |
| Command-1, Command-2, Command-3, Command-4 | Show as a list, as icons, as columns, as a gallery |
| Shift-Command-P | Show or hide the preview pane |
| Control-Command-P | Expand the preview pane to fill the window, or shrink it back |
| Control-Command-S | Show or hide the sidebar |
| Option-Command-1, Option-Command-2 | Hide or show the left pane, the right pane |
| Control-Shift-Command-S, Control-Command-1 to 9 | Save a workspace, open a workspace |
| Command-=, Command-minus, Command-0 | Zoom in, zoom out, actual size |
| Command-T, Command-W | New tab, close tab |
| Shift-Command-T | Reopen the last closed tab |
| Control-Tab, Control-Shift-Tab | Next tab, previous tab |
| Command-comma | Settings |

Settings > Shortcuts changes any of the menu shortcuts. To find a command, type its name in the Help menu's search field (Shift-Command-/): it shows where the command is in the menus.

## Requirements

- macOS 14 or later
- Apple silicon

## Building

```sh
cargo run                # run from source
cargo test               # unit tests
scripts/test_sftp.sh     # live SFTP tests against a throwaway local sshd
scripts/test_protocols.sh  # live FTP/FTPS, WebDAV, S3, Azure, and Box tests against throwaway local servers (Python; Azurite through npx; a stand-in for Box's API)
scripts/bundle.sh        # dist/forkz.app with Sparkle, signed (Developer ID if available)
scripts/make_icon.sh     # macos/AppIcon.svg to AppIcon.icns (needs librsvg)
```

Building needs Xcode (or its command line tools with the macOS SDK): the Shortcuts actions in `macos/Intents` are Swift, compiled into the app by `build.rs`, and `scripts/bundle.sh` adds the metadata Shortcuts reads. `FORKZ_NO_INTENTS=1 cargo build` leaves them out.

Signing in to Box needs a Box app (a Box Platform app with OAuth 2.0, redirect URI `http://127.0.0.1:53791`): set `FORKZ_BOX_CLIENT_ID` and `FORKZ_BOX_CLIENT_SECRET` when building (releases get forkz's from the repository's secrets) or when running forkz. The same goes for Dropbox (`FORKZ_DROPBOX_APP_KEY`), Google Drive (`FORKZ_GOOGLE_CLIENT_ID` and `FORKZ_GOOGLE_CLIENT_SECRET`), and OneDrive (`FORKZ_ONEDRIVE_CLIENT_ID`: a Microsoft Entra app for personal and work accounts, with the public client redirect URIs `http://localhost` and `http://127.0.0.1`). Movie and TV lookups on TheMovieDB need `FORKZ_TMDB_API_KEY` (an API key or read access token), and subtitle downloads `FORKZ_OPENSUBTITLES_API_KEY`; TVmaze needs no key.

## Releasing

Pushing a version tag (`git tag v0.1.0 && git push origin v0.1.0`) runs the Release workflow: it builds forkz, signs it with the Developer ID, notarizes it, and publishes it as the latest release with the DMG, zip, checksums, and a signed `appcast.xml` (so Sparkle offers it right away), then updates the Homebrew cask. The steps are in [docs/RELEASE_CHECKLIST.md](docs/RELEASE_CHECKLIST.md).

```sh
scripts/dist.sh          # the release files in dist/ (FORKZ_SPARKLE_KEY signs the appcast)
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
