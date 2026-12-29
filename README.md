# Toren Files

The file manager of [Toren Linux](https://github.com/mohitjoer/Toren-Linux). A small window in Rust that takes its colours from the desktop.

    toren-yazi [FOLDER]

- A grid with small pictures, a list, or columns; in tabs
- A preview of pictures, text and code beside the files
- Choose files with the mouse, Ctrl and Shift, or the keys; drag them to a folder, the side bar or the trash
- Copy, move, rename, make and unpack archives
- Trash with restore, folders pinned to the side bar, and the drives that are plugged in
- Shows by itself what other programs change in the folder

## Keys

| Key | Does |
|---|---|
| Arrows, or `j` `k` | Move; in the list and the columns ← goes up a folder and → opens |
| Enter or `l` | Open |
| Backspace or `h` | Up one folder |
| `Alt+←` `Alt+→` | Back, forward |
| Home `g` / End `G` | First / last |
| Page Up / Page Down | Eight rows |
| Shift and an arrow | Select up to there |
| Space | Select, and on to the next |
| `Ctrl+A` | Select all |
| `Ctrl+C` `Ctrl+X` `Ctrl+V` or `y` `x` `p` | Copy, cut, paste |
| Delete or `d` | To the trash |
| F2 or `r` | Rename |
| `a` / `A` | New file / new folder |
| `/` or `Ctrl+F` | Search in this folder |
| `.` or `Ctrl+H` | Hidden files |
| `Ctrl+L` | Type a folder |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Tab` | New tab / close it / next one |
| F3 | Preview |
| F5 or `Ctrl+R` | Read the folder again |
| Escape | Let go of the selection and the search |

A click with the middle button opens a folder in a new tab.

## Build

    cargo build --release
    cargo test

The program is `target/release/toren-yazi`. Every push to `main` publishes the binary Toren Linux installs.

## Licence

MIT. The project began from [Yazi](https://github.com/sxyazi/yazi) by sxyazi, and is developed on its own since December 2026.
