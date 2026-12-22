use std::cmp::Ordering;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Local};
use tokio::runtime::Runtime;

#[derive(Clone, Debug)]
pub struct FileEntry {
	pub name: String,
	pub path: PathBuf,
	pub is_dir: bool,
	pub is_symlink: bool,
	#[allow(dead_code)]
	pub is_hidden: bool,
	pub size: u64,
	pub modified_secs: i64,
	pub mode: u32,
}

impl FileEntry {
	pub fn size_label(&self) -> String {
		if self.is_dir {
			"DIR".to_string()
		} else {
			format_size(self.size)
		}
	}

	pub fn modified_label(&self) -> String {
		DateTime::from_timestamp(self.modified_secs, 0)
			.map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
			.unwrap_or_default()
	}

	pub fn mode_label(&self) -> String {
		let kind = if self.is_symlink {
			'l'
		} else if self.is_dir {
			'd'
		} else {
			'-'
		};
		let m = self.mode;
		let bit = |mask: u32, ch: char| if m & mask != 0 { ch } else { '-' };
		format!(
			"{kind}{}{}{}{}{}{}{}{}{}",
			bit(0o400, 'r'),
			bit(0o200, 'w'),
			bit(0o100, 'x'),
			bit(0o040, 'r'),
			bit(0o020, 'w'),
			bit(0o010, 'x'),
			bit(0o004, 'r'),
			bit(0o002, 'w'),
			bit(0o001, 'x'),
		)
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
	Name,
	Size,
	Modified,
}

#[derive(Clone, Debug)]
pub struct DirLoadResult {
	pub generation: u64,
	#[allow(dead_code)]
	pub dir: PathBuf,
	#[allow(dead_code)]
	pub parent_dir: Option<PathBuf>,
	pub entries: Vec<FileEntry>,
	pub parent_entries: Vec<FileEntry>,
	pub error: Option<String>,
}

pub fn format_size(bytes: u64) -> String {
	const UNITS: &[&str] = &["B", "K", "M", "G", "T"];
	if bytes < 1024 {
		return format!("{bytes} B");
	}
	let mut val = bytes as f64;
	let mut idx = 0;
	while val >= 1024.0 && idx + 1 < UNITS.len() {
		val /= 1024.0;
		idx += 1;
	}
	if val >= 10.0 {
		format!("{val:.0} {}", UNITS[idx])
	} else {
		format!("{val:.1} {}", UNITS[idx])
	}
}

pub fn read_dir_entries(dir: &Path, show_hidden: bool, sort_by: SortBy, reverse: bool) -> Result<Vec<FileEntry>, String> {
	let rd = fs::read_dir(dir).map_err(|e| e.to_string())?;
	let mut entries = Vec::new();
	for item in rd.flatten() {
		let name = item.file_name().to_string_lossy().into_owned();
		let is_hidden = name.starts_with('.');
		if !show_hidden && is_hidden {
			continue;
		}
		let path = item.path();
		let sym_meta = fs::symlink_metadata(&path).ok();
		let is_symlink = sym_meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
		let meta = fs::metadata(&path).ok().or(sym_meta);
		let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
		let size = meta.as_ref().map_or(0, |m| m.len());
		let mode = meta.as_ref().map_or(0, |m| m.mode());
		let modified_secs = meta
			.as_ref()
			.and_then(|m| m.modified().ok())
			.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
			.map_or(0, |d| d.as_secs() as i64);
		entries.push(FileEntry {
			name,
			path,
			is_dir,
			is_symlink,
			is_hidden,
			size,
			modified_secs,
			mode,
		});
	}
	sort_entries(&mut entries, sort_by, reverse);
	Ok(entries)
}

pub fn sort_entries(entries: &mut [FileEntry], sort_by: SortBy, reverse: bool) {
	entries.sort_by(|a, b| {
		let dir_ord = b.is_dir.cmp(&a.is_dir);
		if dir_ord != Ordering::Equal {
			return dir_ord;
		}
		let ord = match sort_by {
			SortBy::Name => natsort(a.name.as_bytes(), b.name.as_bytes(), true),
			SortBy::Size => a.size.cmp(&b.size).then_with(|| natsort(a.name.as_bytes(), b.name.as_bytes(), true)),
			SortBy::Modified => a.modified_secs.cmp(&b.modified_secs).then_with(|| natsort(a.name.as_bytes(), b.name.as_bytes(), true)),
		};
		if reverse { ord.reverse() } else { ord }
	});
}

pub fn spawn_dir_load(
	rt: &Runtime,
	tx: mpsc::Sender<DirLoadResult>,
	generation: u64,
	dir: PathBuf,
	show_hidden: bool,
	sort_by: SortBy,
	reverse: bool,
) {
	rt.spawn_blocking(move || {
		let parent_dir = dir.parent().map(Path::to_path_buf);
		let parent_entries = parent_dir
			.as_deref()
			.and_then(|p| read_dir_entries(p, show_hidden, sort_by, reverse).ok())
			.unwrap_or_default();
		match read_dir_entries(&dir, show_hidden, sort_by, reverse) {
			Ok(entries) => {
				let _ = tx.send(DirLoadResult {
					generation,
					dir,
					parent_dir,
					entries,
					parent_entries,
					error: None,
				});
			}
			Err(err) => {
				let _ = tx.send(DirLoadResult {
					generation,
					dir,
					parent_dir,
					entries: Vec::new(),
					parent_entries,
					error: Some(err),
				});
			}
		}
	});
}

pub fn open_with_system(path: &Path) {
	let _ = Command::new("xdg-open").arg(path).spawn();
}

pub fn open_in_terminal_yazi(dir: &Path) {
	for term in ["ghostty", "alacritty", "kitty", "foot"] {
		if Command::new(term).arg("-e").arg("yazi").arg(dir).spawn().is_ok() {
			return;
		}
	}
}

pub fn trash_or_delete(paths: &[PathBuf]) -> Result<(), String> {
	for path in paths {
		let trashed = Command::new("gio")
			.args(["trash"])
			.arg(path)
			.status()
			.is_ok_and(|s| s.success());
		if trashed {
			continue;
		}
		if path.is_dir() {
			fs::remove_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
		} else {
			fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
		}
	}
	Ok(())
}

pub fn copy_or_move_items(sources: &[PathBuf], dest_dir: &Path, cut: bool) -> Result<(), String> {
	for src in sources {
		let Some(name) = src.file_name() else {
			continue;
		};
		let mut dst = dest_dir.join(name);
		if dst == *src && !cut {
			dst = unique_copy_path(dest_dir, name.to_string_lossy().as_ref());
		}
		if cut {
			if fs::rename(src, &dst).is_err() {
				copy_recursive(src, &dst)?;
				if src.is_dir() {
					fs::remove_dir_all(src).map_err(|e| e.to_string())?;
				} else {
					fs::remove_file(src).map_err(|e| e.to_string())?;
				}
			}
		} else {
			copy_recursive(src, &dst)?;
		}
	}
	Ok(())
}

fn unique_copy_path(dir: &Path, name: &str) -> PathBuf {
	let p = Path::new(name);
	let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
	let ext = p.extension().and_then(|s| s.to_str());
	for i in 1..1000 {
		let candidate = match ext {
			Some(e) if !e.is_empty() => format!("{stem}_copy{i}.{e}"),
			_ => format!("{stem}_copy{i}"),
		};
		let full = dir.join(candidate);
		if !full.exists() {
			return full;
		}
	}
	dir.join(format!("{name}_copy"))
}

fn natsort(a: &[u8], b: &[u8], insensitive: bool) -> Ordering {
	let (mut i, mut j) = (0, 0);
	while i < a.len() && j < b.len() {
		if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
			let mut ai = i;
			let mut bi = j;
			while ai < a.len() && a[ai] == b'0' {
				ai += 1;
			}
			while bi < b.len() && b[bi] == b'0' {
				bi += 1;
			}
			let mut ae = ai;
			let mut be = bi;
			while ae < a.len() && a[ae].is_ascii_digit() {
				ae += 1;
			}
			while be < b.len() && b[be].is_ascii_digit() {
				be += 1;
			}
			let len_cmp = (ae - ai).cmp(&(be - bi));
			if len_cmp != Ordering::Equal {
				return len_cmp;
			}
			let dig_cmp = a[ai..ae].cmp(&b[bi..be]);
			if dig_cmp != Ordering::Equal {
				return dig_cmp;
			}
			let raw_cmp = (ae - i).cmp(&(be - j));
			if raw_cmp != Ordering::Equal {
				return raw_cmp;
			}
			i = ae;
			j = be;
		} else {
			let ca = if insensitive { a[i].to_ascii_lowercase() } else { a[i] };
			let cb = if insensitive { b[j].to_ascii_lowercase() } else { b[j] };
			if ca != cb {
				return ca.cmp(&cb);
			}
			i += 1;
			j += 1;
		}
	}
	a.len().cmp(&b.len())
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
	if src.is_dir() {
		fs::create_dir_all(dst).map_err(|e| e.to_string())?;
		for entry in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
			copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
		}
		Ok(())
	} else {
		fs::copy(src, dst).map_err(|e| e.to_string())?;
		Ok(())
	}
}
