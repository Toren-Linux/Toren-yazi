//! What Toren Files remembers: how the person likes to see a folder, and the side bar.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::app::ViewMode;
use crate::fs_worker::SortBy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
	pub dont_ask_trash: bool,
	pub view: ViewMode,
	pub preview: bool,
	pub hidden: bool,
	pub sort: SortBy,
	pub reverse: bool,
}

fn file(name: &str) -> Option<PathBuf> {
	dirs::config_dir().map(|d| d.join("toren-yazi").join(name))
}

fn write(name: &str, value: &Value) {
	if cfg!(test) {
		return; // the settings of whoever runs the tests stay as they are
	}
	let Some(path) = file(name) else { return };
	if let Some(parent) = path.parent() {
		let _ = fs::create_dir_all(parent);
	}
	if let Ok(text) = serde_json::to_string_pretty(value) {
		let _ = fs::write(path, text);
	}
}

fn read(name: &str) -> Value {
	if cfg!(test) {
		return Value::Null;
	}
	file(name)
		.and_then(|p| fs::read_to_string(p).ok())
		.and_then(|t| serde_json::from_str(&t).ok())
		.unwrap_or_default()
}

impl Settings {
	pub fn load() -> Self {
		Self::from_json(&read("settings.json"))
	}

	fn from_json(v: &Value) -> Self {
		let on = |key: &str| v[key].as_bool().unwrap_or(false);
		Self {
			dont_ask_trash: on("dont_ask_trash"),
			view: match v["view"].as_str() {
				Some("list") => ViewMode::List,
				Some("columns") => ViewMode::Columns,
				_ => ViewMode::Grid,
			},
			preview: on("preview"),
			hidden: on("hidden"),
			sort: match v["sort"].as_str() {
				Some("size") => SortBy::Size,
				Some("modified") => SortBy::Modified,
				_ => SortBy::Name,
			},
			reverse: on("reverse"),
		}
	}

	fn to_json(self) -> Value {
		json!({
			"dont_ask_trash": self.dont_ask_trash,
			"view": match self.view {
				ViewMode::Grid => "grid",
				ViewMode::List => "list",
				ViewMode::Columns => "columns",
			},
			"preview": self.preview,
			"hidden": self.hidden,
			"sort": match self.sort {
				SortBy::Name => "name",
				SortBy::Size => "size",
				SortBy::Modified => "modified",
			},
			"reverse": self.reverse,
		})
	}

	pub fn save(self) {
		write("settings.json", &self.to_json());
	}
}

pub fn load_bookmarks() -> Vec<PathBuf> {
	match serde_json::from_value::<Vec<PathBuf>>(read("bookmarks.json")) {
		Ok(list) if !list.is_empty() => list,
		_ => Vec::new(),
	}
}

pub fn save_bookmarks(bookmarks: &[PathBuf]) {
	write("bookmarks.json", &json!(bookmarks));
}

/// Checks default side-bar folders off the window's thread, in parallel so one dead
/// mount does not hide the rest.
pub fn find_default_bookmarks(
	tx: std::sync::mpsc::Sender<crate::app::Event>,
	ctx: eframe::egui::Context,
) {
	if cfg!(test) {
		return;
	}
	let home = dirs::home_dir();
	let candidates = [
		(dirs::desktop_dir(), "Desktop"),
		(dirs::document_dir(), "Documents"),
		(dirs::download_dir(), "Downloads"),
		(dirs::audio_dir(), "Music"),
		(dirs::picture_dir(), "Pictures"),
		(dirs::video_dir(), "Videos"),
	];
	let paths: Vec<PathBuf> = candidates
		.into_iter()
		.filter_map(|(own, name)| own.or_else(|| home.as_ref().map(|h| h.join(name))))
		.collect();
	std::thread::spawn(move || {
		let (part_tx, part_rx) = std::sync::mpsc::channel();
		let total = paths.len();
		for (idx, p) in paths.into_iter().enumerate() {
			let part_tx = part_tx.clone();
			std::thread::spawn(move || {
				let ok = p.is_dir();
				let _ = part_tx.send((idx, p, ok));
			});
		}
		drop(part_tx);
		let mut found = Vec::new();
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
		for _ in 0..total {
			let wait = deadline.saturating_duration_since(std::time::Instant::now());
			match part_rx.recv_timeout(wait) {
				Ok((idx, p, true)) => found.push((idx, p)),
				Ok(_) => {}
				Err(_) => break,
			}
		}
		found.sort_by_key(|(idx, _)| *idx);
		let mut out = Vec::new();
		for (_, p) in found {
			if !out.contains(&p) && Some(&p) != home.as_ref() {
				out.push(p);
			}
		}
		if !out.is_empty() && tx.send(crate::app::Event::Bookmarks(out)).is_ok() {
			ctx.request_repaint();
		}
	});
}

/// Disks that are open, as the desktop mounts them.
pub fn drives_in(mounts: &str) -> Vec<PathBuf> {
	mounts
		.lines()
		.filter_map(|l| l.split(' ').nth(1))
		.map(|p| p.replace("\\040", " ").replace("\\011", "\t").replace("\\134", "\\"))
		.map(PathBuf::from)
		.filter(|p| ["/run/media", "/media", "/mnt"].iter().any(|d| p.starts_with(d)))
		.filter(|p| p != Path::new("/media"))
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn settings_come_back_as_they_were() {
		let s = Settings {
			dont_ask_trash: true,
			view: ViewMode::List,
			preview: true,
			hidden: false,
			sort: SortBy::Modified,
			reverse: true,
		};
		assert_eq!(Settings::from_json(&s.to_json()), s);
		// the file of an older version has one setting
		let old = Settings::from_json(&json!({ "dont_ask_trash": true }));
		assert!(old.dont_ask_trash && old.view == ViewMode::Grid && old.sort == SortBy::Name);
	}

	#[test]
	fn drives_are_the_ones_a_person_plugged_in() {
		let mounts = "/dev/a / btrfs rw 0 0\nproc /proc proc rw 0 0\n/dev/b /run/media/me/My\\040Stick vfat rw 0 0\n/dev/c /mnt ext4 rw 0 0\n";
		assert_eq!(drives_in(mounts), [PathBuf::from("/run/media/me/My Stick"), PathBuf::from("/mnt")]);
	}
}
