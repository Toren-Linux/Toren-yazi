//! Icons: Material Symbols, the set the desktop uses, and a folder and a page of our own.

use std::path::Path;

use eframe::egui::{Align2, Color32, CornerRadius, Painter, Rect, Vec2, pos2, vec2};

use crate::fs_worker::FileEntry;
use crate::theme::{self, Theme};

pub const BACK: &str = "\u{e5c4}";
pub const FORWARD: &str = "\u{e5c8}";
pub const UP: &str = "\u{e5d8}";
pub const REFRESH: &str = "\u{e5d5}";
pub const SEARCH: &str = "\u{e8b6}";
pub const CLOSE: &str = "\u{e5cd}";
pub const MINIMISE: &str = "\u{e15b}";
pub const ADD: &str = "\u{e145}";
pub const GRID: &str = "\u{e9b0}";
pub const LIST: &str = "\u{e8ef}";
pub const COLUMNS: &str = "\u{e8ec}";
pub const PREVIEW: &str = "\u{e8f4}";
pub const CRUMB: &str = "\u{e5cc}";
pub const SORT_UP: &str = "\u{e5d8}";
pub const SORT_DOWN: &str = "\u{e5db}";
pub const HOME: &str = "\u{e88a}";
pub const FOLDER: &str = "\u{e2c7}";
pub const TRASH: &str = "\u{e872}";
pub const COMPUTER: &str = "\u{e30a}";
pub const REMOTE: &str = "\u{e875}";
pub const EJECT: &str = "\u{e8fb}";
pub const USB: &str = "\u{e1e0}";
const DESKTOP: &str = "\u{e30c}";
const DOWNLOADS: &str = "\u{f090}";
const DOCUMENTS: &str = "\u{e873}";
const PICTURE: &str = "\u{e3f4}";
const VIDEO: &str = "\u{e02c}";
const MUSIC: &str = "\u{e405}";
const CODE: &str = "\u{e86f}";
const CONFIG: &str = "\u{e8b8}";
const ARCHIVE: &str = "\u{eb2c}";
const TABLE: &str = "\u{e265}";
const PROGRAM: &str = "\u{eb8e}";
const LINK: &str = "\u{e157}";

/// The icon of a folder in the side bar, by which of the person's folders it is.
pub fn place(path: &Path) -> &'static str {
	let is = |d: Option<std::path::PathBuf>| d.as_deref() == Some(path);
	if is(dirs::home_dir()) {
		HOME
	} else if is(dirs::desktop_dir()) {
		DESKTOP
	} else if is(dirs::download_dir()) {
		DOWNLOADS
	} else if is(dirs::document_dir()) {
		DOCUMENTS
	} else if is(dirs::picture_dir()) {
		PICTURE
	} else if is(dirs::video_dir()) {
		VIDEO
	} else if is(dirs::audio_dir()) {
		MUSIC
	} else {
		FOLDER
	}
}

/// What is on the page of a file; None for a plain one.
fn emblem(entry: &FileEntry) -> Option<&'static str> {
	if entry.is_symlink {
		return Some(LINK);
	}
	let ext = entry.path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
	Some(match ext.as_str() {
		"png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "avif" | "heic" | "jxl" | "tif"
		| "tiff" | "ico" | "xcf" | "psd" | "kra" => PICTURE,
		"mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "mpg" => VIDEO,
		"mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" => MUSIC,
		"rs" | "py" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "hpp" | "go"
		| "qml" | "lua" | "html" | "css" | "java" | "rb" | "php" => CODE,
		"json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "conf" | "desktop" => CONFIG,
		"zip" | "tar" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "iso" | "deb" | "xbps" => {
			ARCHIVE
		}
		"xls" | "xlsx" | "ods" | "csv" | "tsv" => TABLE,
		"pdf" | "doc" | "docx" | "odt" | "rtf" | "epub" | "md" | "txt" => DOCUMENTS,
		"sh" | "bash" | "zsh" | "fish" | "appimage" => PROGRAM,
		_ if entry.mode & 0o111 != 0 => PROGRAM,
		_ => return None,
	})
}

pub fn glyph(painter: &Painter, rect: Rect, icon: &str, color: Color32) {
	painter.text(rect.center(), Align2::CENTER_CENTER, icon, theme::icon(rect.height()), color);
}

/// The icon of an entry, in a square.
pub fn entry(painter: &Painter, rect: Rect, item: &FileEntry, theme: &Theme) {
	if item.is_dir {
		return folder(painter, rect, theme.accent, item.is_symlink.then_some(theme.on_accent));
	}
	let s = rect.height();
	if s < 30.0 {
		let icon = emblem(item).unwrap_or("\u{e66d}");
		return glyph(painter, rect, icon, theme.dim);
	}
	let page = Rect::from_center_size(rect.center(), vec2(s * 0.74, s * 0.92));
	painter.rect_filled(page, CornerRadius::same((s * 0.09) as u8), theme.hover);
	match emblem(item) {
		Some(icon) => {
			glyph(painter, Rect::from_center_size(page.center(), Vec2::splat(s * 0.42)), icon, theme.dim)
		}
		None => {
			for (row, w) in [(-0.12, 0.40), (0.02, 0.40), (0.16, 0.24)] {
				let from = pos2(page.center().x - s * 0.20, page.center().y + s * row);
				let line = Rect::from_min_size(from, vec2(s * w, s * 0.05));
				painter.rect_filled(line, CornerRadius::same(2), theme.dim.gamma_multiply(0.6));
			}
		}
	}
}

fn folder(painter: &Painter, rect: Rect, color: Color32, link: Option<Color32>) {
	let s = rect.height();
	let r = CornerRadius::same((s * 0.10).max(2.0) as u8);
	let body = Rect::from_center_size(rect.center() + vec2(0.0, s * 0.06), vec2(s * 0.92, s * 0.66));
	let back =
		Rect::from_min_size(pos2(body.left(), body.top() - s * 0.10), vec2(s * 0.42, s * 0.40));
	painter.rect_filled(back, r, color.gamma_multiply(0.62));
	let lid = Rect::from_min_max(body.min, pos2(body.right(), body.top() + s * 0.30));
	painter.rect_filled(lid, r, color.gamma_multiply(0.62));
	painter.rect_filled(Rect::from_min_max(body.min + vec2(0.0, s * 0.09), body.max), r, color);
	if let Some(ink) = link {
		glyph(painter, Rect::from_center_size(body.center(), Vec2::splat(s * 0.34)), LINK, ink);
	}
}
