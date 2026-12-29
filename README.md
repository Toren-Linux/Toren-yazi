# Toren Files

The file manager of [Toren Linux](https://github.com/mohitjoer/Toren-Linux). A small window in Rust that takes its colours from the desktop.

    toren-yazi [FOLDER]

- Columns, a list or a grid, in tabs
- A preview of pictures, text and code beside the files
- Copy, move, rename, make and unpack archives
- Trash with restore, and folders you use often in the side bar

## Keys

| Key | Does |
|---|---|
| ↑ ↓ or `k` `j` | Move up and down |
| → Enter or `l` | Open |
| ← Backspace or `h` | Up one folder |
| `g` / `G` | First / last |
| Space | Select |
| `Ctrl+A` | Select all |
| `Ctrl+C` `Ctrl+X` `Ctrl+V` or `y` `x` `p` | Copy, cut, paste |
| Delete or `d` | To the trash |
| F2 or `r` | Rename |
| `a` / `A` | New file / new folder |
| `/` or `Ctrl+F` | Filter |
| `.` or `Ctrl+H` | Hidden files |
| `Ctrl+L` | Type a folder |
| `Ctrl+T` / `Ctrl+W` | New tab / close tab |
| F3 | Preview on or off |
| Escape | Clear the selection and the filter |

## Build

    cargo build --release
    cargo test

The program is `target/release/toren-yazi`. Every push to `main` publishes the binary Toren Linux installs.

## Licence

MIT. The project began from [Yazi](https://github.com/sxyazi/yazi) by sxyazi, and is developed on its own since December 2026.
