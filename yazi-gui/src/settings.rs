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
		_ => default_bookmarks(),
	}
}

pub fn save_bookmarks(bookmarks: &[PathBuf]) {
	write("bookmarks.json", &json!(bookmarks));
}

fn default_bookmarks() -> Vec<PathBuf> {
	let home = dirs::home_dir();
	let candidates = [
		(dirs::desktop_dir(), "Desktop"),
		(dirs::document_dir(), "Documents"),
		(dirs::download_dir(), "Downloads"),
		(dirs::audio_dir(), "Music"),
		(dirs::picture_dir(), "Pictures"),
		(dirs::video_dir(), "Videos"),
	];
	let mut out = Vec::new();
	for (own, name) in candidates {
		if let Some(p) = own.or_else(|| home.as_ref().map(|h| h.join(name))) {
			if p.is_dir() && !out.contains(&p) && Some(&p) != home.as_ref() {
				out.push(p);
			}
		}
	}
	out
}

/// Disks and sticks that are open, as the desktop mounts them.
pub fn drives() -> Vec<PathBuf> {
	drives_in(&fs::read_to_string("/proc/mounts").unwrap_or_default())
}

fn drives_in(mounts: &str) -> Vec<PathBuf> {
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
