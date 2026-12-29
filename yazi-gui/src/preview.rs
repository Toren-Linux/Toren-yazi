use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, LazyLock, mpsc};

use eframe::egui::{self, ColorImage};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use tokio::runtime::Runtime;

use crate::fs_worker::{DirReader, FileEntry, SortBy, acquire_worker};
use crate::thumbs::{has_still, is_picture, still};

static SYNTAX_SET: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);
static THEME_SET: LazyLock<ThemeSet> = LazyLock::new(ThemeSet::load_defaults);

#[derive(Clone, Debug)]
pub struct HighlightSpan {
	pub color: [u8; 3],
	pub text: String,
}

#[derive(Clone, Debug)]
pub enum PreviewKind {
	Empty,
	Directory(Vec<FileEntry>),
	/// A copy that fits the preview, and how large the picture itself is.
	Image {
		size: [usize; 2],
		rgba: Vec<u8>,
		whole: Option<[u32; 2]>,
	},
	Text(Vec<Vec<HighlightSpan>>),
	Binary,
	Error(String),
}

impl PreviewKind {
	pub fn into_color_image(size: [usize; 2], rgba: &[u8]) -> ColorImage {
		ColorImage::from_rgba_unmultiplied(size, rgba)
	}
}

#[derive(Clone, Debug)]
pub struct PreviewResult {
	pub generation: u64,
	pub kind: PreviewKind,
}

/// Previews made at once; those of files that do not answer stay until they do.
const MAX_PREVIEW_WORKERS: usize = 32;

#[allow(clippy::too_many_arguments)]
pub fn spawn_preview(
	rt: &Runtime,
	active: &Arc<AtomicUsize>,
	reader: DirReader,
	tx: mpsc::Sender<PreviewResult>,
	generation: u64,
	path: PathBuf,
	show_hidden: bool,
	dark: bool,
	ctx: egui::Context,
) -> bool {
	let Some(slot) = acquire_worker(active, MAX_PREVIEW_WORKERS) else {
		return false;
	};
	rt.spawn_blocking(move || {
		let kind = build_preview(&path, show_hidden, dark, &reader);
		let _ = tx.send(PreviewResult { generation, kind });
		drop(slot);
		ctx.request_repaint();
	});
	true
}

fn build_preview(path: &Path, show_hidden: bool, dark: bool, reader: &DirReader) -> PreviewKind {
	if path.is_dir() {
		return match reader(path, show_hidden, SortBy::Name, false) {
			Ok(mut entries) => {
				entries.truncate(120);
				PreviewKind::Directory(entries)
			}
			Err(e) => PreviewKind::Error(e),
		};
	}

	if is_picture(path) {
		if let Ok(img) = image::open(path) {
			let whole = [img.width(), img.height()];
			let img = if whole[0].max(whole[1]) > 900 { img.thumbnail(900, 900) } else { img };
			let thumb = img.to_rgba8();
			let size = [thumb.width() as usize, thumb.height() as usize];
			return PreviewKind::Image { size, rgba: thumb.into_raw(), whole: Some(whole) };
		}
	}

	if has_still(path) {
		if let Some(img) = still(path, 900) {
			let still = img.to_rgba8();
			let size = [still.width() as usize, still.height() as usize];
			return PreviewKind::Image { size, rgba: still.into_raw(), whole: None };
		}
	}

	// opening a pipe would wait for ever, and so would the window when it closes
	if !path.metadata().is_ok_and(|m| m.is_file()) {
		return PreviewKind::Binary;
	}
	const MAX_BYTES: usize = 96 * 1024;
	let Ok(mut file) = File::open(path) else {
		return PreviewKind::Error("Cannot open file".to_string());
	};
	let mut buf = vec![0u8; MAX_BYTES];
	let Ok(n) = file.read(&mut buf) else {
		return PreviewKind::Error("Failed to read file".to_string());
	};
	buf.truncate(n);
	if buf.contains(&0) {
		return PreviewKind::Binary;
	}
	let text = String::from_utf8_lossy(&buf);
	let syntax = SYNTAX_SET
		.find_syntax_for_file(path)
		.ok()
		.flatten()
		.unwrap_or_else(|| SYNTAX_SET.find_syntax_plain_text());
	let theme = THEME_SET
		.themes
		.get(if dark { "base16-ocean.dark" } else { "InspiredGitHub" })
		.or_else(|| THEME_SET.themes.values().next())
		.expect("syntect has default themes");
	let mut h = HighlightLines::new(syntax, theme);
	let mut lines = Vec::new();
	for line in text.lines().take(300) {
		let Ok(ranges) = h.highlight_line(line, &SYNTAX_SET) else {
			lines.push(vec![HighlightSpan { color: [220, 220, 225], text: line.to_string() }]);
			continue;
		};
		let spans = ranges
			.into_iter()
			.map(|(style, s)| HighlightSpan {
				color: [style.foreground.r, style.foreground.g, style.foreground.b],
				text: s.to_string(),
			})
			.collect();
		lines.push(spans);
	}
	PreviewKind::Text(lines)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_pipe_is_not_waited_for() {
		let pipe = std::env::temp_dir().join(format!("toren_files_pipe_{}", std::process::id()));
		let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
		assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
		assert!(matches!(
			build_preview(
				&pipe,
				false,
				true,
				&(Arc::new(crate::fs_worker::read_dir_entries) as DirReader)
			),
			PreviewKind::Binary
		));
		std::fs::remove_file(&pipe).unwrap();
	}
}
