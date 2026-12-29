use std::cmp::Ordering;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::time::UNIX_EPOCH;

use chrono::{DateTime, Datelike, Local};
use eframe::egui;
use tokio::runtime::Runtime;

#[derive(Clone, Debug)]
pub struct FileEntry {
	pub name: String,
	pub path: PathBuf,
	pub is_dir: bool,
	pub is_symlink: bool,
	pub size: u64,
	pub modified_secs: i64,
	pub mode: u32,
}

impl FileEntry {
	pub fn size_label(&self) -> String {
		if self.is_dir { String::new() } else { format_size(self.size) }
	}

	/// When it was changed, the way a person would say it.
	pub fn modified_label(&self) -> String {
		DateTime::from_timestamp(self.modified_secs, 0)
			.map(|t| when(t.with_timezone(&Local), Local::now()))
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
	pub entries: Arc<Vec<FileEntry>>,
	pub parent_entries: Arc<Vec<FileEntry>>,
	pub error: Option<String>,
}

fn when(then: DateTime<Local>, now: DateTime<Local>) -> String {
	match (now.date_naive() - then.date_naive()).num_days() {
		0 => then.format("Today, %H:%M").to_string(),
		1 => then.format("Yesterday, %H:%M").to_string(),
		_ if then.year() == now.year() => then.format("%-d %b, %H:%M").to_string(),
		_ => then.format("%-d %b %Y").to_string(),
	}
}

pub fn format_size(bytes: u64) -> String {
	const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
	if bytes < 1024 {
		return format!("{bytes} B");
	}
	let mut val = bytes as f64;
	let mut idx = 0;
	while val >= 1024.0 && idx + 1 < UNITS.len() {
		val /= 1024.0;
		idx += 1;
	}
	if val >= 10.0 { format!("{val:.0} {}", UNITS[idx]) } else { format!("{val:.1} {}", UNITS[idx]) }
}

pub fn read_dir_entries(
	dir: &Path,
	show_hidden: bool,
	sort_by: SortBy,
	reverse: bool,
) -> Result<Vec<FileEntry>, String> {
	let rd = fs::read_dir(dir).map_err(|e| e.to_string())?;
	let mut entries = Vec::new();
	for item in rd.flatten() {
		let name = item.file_name().to_string_lossy().into_owned();
		if !show_hidden && name.starts_with('.') {
			continue;
		}
		let path = item.path();
		let sym_meta = fs::symlink_metadata(&path).ok();
		let is_symlink = sym_meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
		let meta = fs::metadata(&path).ok().or(sym_meta);
		let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
		let size = meta.as_ref().map_or(0, |m| m.len());
		let mode = meta_mode(meta.as_ref());
		let modified_secs = meta
			.as_ref()
			.and_then(|m| m.modified().ok())
			.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
			.map_or(0, |d| d.as_secs() as i64);
		entries.push(FileEntry { name, path, is_dir, is_symlink, size, modified_secs, mode });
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
			SortBy::Size => {
				a.size.cmp(&b.size).then_with(|| natsort(a.name.as_bytes(), b.name.as_bytes(), true))
			}
			SortBy::Modified => a
				.modified_secs
				.cmp(&b.modified_secs)
				.then_with(|| natsort(a.name.as_bytes(), b.name.as_bytes(), true)),
		};
		if reverse { ord.reverse() } else { ord }
	});
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_dir_load(
	rt: &Runtime,
	tx: mpsc::Sender<DirLoadResult>,
	generation: u64,
	dir: PathBuf,
	show_hidden: bool,
	sort_by: SortBy,
	reverse: bool,
	ctx: egui::Context,
) {
	rt.spawn_blocking(move || {
		let parent_entries = dir
			.parent()
			.and_then(|p| read_dir_entries(p, show_hidden, sort_by, reverse).ok())
			.map(Arc::new)
			.unwrap_or_default();
		match read_dir_entries(&dir, show_hidden, sort_by, reverse) {
			Ok(entries) => {
				let _ = tx.send(DirLoadResult {
					generation,
					entries: Arc::new(entries),
					parent_entries,
					error: None,
				});
			}
			Err(err) => {
				let _ = tx.send(DirLoadResult {
					generation,
					entries: Arc::default(),
					parent_entries,
					error: Some(err),
				});
			}
		}
		ctx.request_repaint();
	});
}

/// Makes a new file or folder. One that is there already is left alone.
pub fn create(target: &Path, is_dir: bool) -> Result<(), String> {
	let made = if is_dir {
		// "a/b" makes both
		target.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::create_dir(target))
	} else {
		fs::OpenOptions::new().write(true).create_new(true).open(target).map(|_| ())
	};
	made.map_err(|e| named(&e, target))
}

/// Gives an entry another name, but never the name of another one.
pub fn rename(from: &Path, to: &Path) -> Result<(), String> {
	if from == to {
		return Ok(());
	}
	if fs::symlink_metadata(to).is_ok() {
		return Err(named(&io::ErrorKind::AlreadyExists.into(), to));
	}
	fs::rename(from, to).map_err(|e| named(&e, to))
}

fn named(e: &io::Error, path: &Path) -> String {
	let name = path.file_name().unwrap_or_default().to_string_lossy();
	match e.kind() {
		io::ErrorKind::AlreadyExists => format!("“{name}” is already there"),
		io::ErrorKind::PermissionDenied => "This folder does not allow changes".to_string(),
		io::ErrorKind::NotFound => format!("“{name}” cannot be a name here"),
		_ => e.to_string(),
	}
}

pub fn open_with_system(path: &Path) {
	let _ = Command::new("xdg-open").arg(path).spawn();
}

fn meta_mode(meta: Option<&fs::Metadata>) -> u32 {
	meta.map_or(0, |m| m.mode())
}

pub fn trash_files_dir() -> PathBuf {
	dirs::data_local_dir()
		.unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".local/share"))
		.join("Trash/files")
}

pub fn trash_info_dir() -> PathBuf {
	dirs::data_local_dir()
		.unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".local/share"))
		.join("Trash/info")
}

fn percent_decode(s: &str) -> String {
	let bytes = s.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%' && i + 2 < bytes.len() {
			if let (Some(h), Some(l)) =
				((bytes[i + 1] as char).to_digit(16), (bytes[i + 2] as char).to_digit(16))
			{
				out.push(((h << 4) | l) as u8);
				i += 3;
				continue;
			}
		}
		out.push(bytes[i]);
		i += 1;
	}
	String::from_utf8_lossy(&out).into_owned()
}

pub fn restore_from_trash(paths: &[PathBuf]) -> Result<(), String> {
	let info_dir = trash_info_dir();
	for path in paths {
		let Some(name) = path.file_name() else {
			continue;
		};
		let mut info_name = name.to_os_string();
		info_name.push(".trashinfo");
		let info_path = info_dir.join(info_name);
		let raw = fs::read_to_string(&info_path)
			.map_err(|_| format!("Missing restore metadata for {}", name.to_string_lossy()))?;
		let orig_raw = raw
			.lines()
			.find_map(|l| l.strip_prefix("Path="))
			.ok_or_else(|| format!("Invalid .trashinfo for {}", name.to_string_lossy()))?;
		let orig_path = PathBuf::from(percent_decode(orig_raw.trim()));
		if let Some(parent) = orig_path.parent() {
			fs::create_dir_all(parent).map_err(|e| e.to_string())?;
		}
		let dst = if orig_path.exists() {
			if let Some(parent) = orig_path.parent() {
				unique_copy_path(parent, orig_path.file_name().unwrap_or(name).to_string_lossy().as_ref())
			} else {
				orig_path
			}
		} else {
			orig_path
		};
		if fs::rename(path, &dst).is_err() {
			copy_recursive(path, &dst)?;
			if path.is_dir() {
				fs::remove_dir_all(path).map_err(|e| e.to_string())?;
			} else {
				fs::remove_file(path).map_err(|e| e.to_string())?;
			}
		}
		let _ = fs::remove_file(&info_path);
	}
	Ok(())
}

/// Delete one entry: a link itself, never what it points to.
fn remove_entry(path: &Path) -> io::Result<()> {
	match fs::symlink_metadata(path) {
		Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
		Ok(_) => fs::remove_file(path),
		Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
		Err(e) => Err(e),
	}
}

/// Delete an entry of the trash, read-only folders included. Nothing can be
/// removed from such a folder, not even by its owner, and tools do make them:
/// Go's module cache is read-only throughout.
fn remove_trashed(path: &Path) -> io::Result<()> {
	match remove_entry(path) {
		Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
			make_dirs_writable(path);
			remove_entry(path)
		}
		res => res,
	}
}

/// Give the owner access to a folder and all folders in it, not through links.
/// What cannot be changed is left for the delete to report.
fn make_dirs_writable(path: &Path) {
	use std::os::unix::fs::PermissionsExt;

	let Ok(meta) = fs::symlink_metadata(path) else { return };
	if !meta.is_dir() {
		return;
	}
	let mode = meta.permissions().mode();
	if mode & 0o700 != 0o700 {
		let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
	}
	for entry in fs::read_dir(path).into_iter().flatten().flatten() {
		make_dirs_writable(&entry.path());
	}
}

/// Deletes all it can, then reports the first failure and how many there were.
pub fn delete_permanently(paths: &[PathBuf]) -> Result<(), String> {
	delete_from(paths, &trash_files_dir(), &trash_info_dir())
}

fn delete_from(paths: &[PathBuf], files_dir: &Path, info_dir: &Path) -> Result<(), String> {
	let mut errors = Vec::new();
	for path in paths {
		// Only an item in the trash has a record there; a file elsewhere may share
		// its name with a trashed one.
		let trashed = path.parent() == Some(files_dir);
		let removed = if trashed { remove_trashed(path) } else { remove_entry(path) };
		if let Err(e) = removed {
			errors.push(format!("{}: {e}", path.display()));
			continue;
		}
		if let (true, Some(name)) = (trashed, path.file_name()) {
			let mut info_name = name.to_os_string();
			info_name.push(".trashinfo");
			let _ = fs::remove_file(info_dir.join(info_name));
		}
	}
	first_error(errors)
}

fn first_error(errors: Vec<String>) -> Result<(), String> {
	match errors.as_slice() {
		[] => Ok(()),
		[only] => Err(format!("Not deleted: {only}")),
		[first, rest @ ..] => Err(format!("Not deleted: {first} (and {} more)", rest.len())),
	}
}

pub fn empty_trash() -> Result<(), String> {
	empty_trash_in(&trash_files_dir(), &trash_info_dir())
}

fn empty_trash_in(files_dir: &Path, info_dir: &Path) -> Result<(), String> {
	let list = |dir: &Path| -> Result<Vec<PathBuf>, String> {
		match fs::read_dir(dir) {
			Ok(rd) => Ok(rd.flatten().map(|e| e.path()).collect()),
			Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
			Err(e) => Err(e.to_string()),
		}
	};
	let deleted = delete_from(&list(files_dir)?, files_dir, info_dir);
	// Records whose item is gone
	for info in list(info_dir)? {
		let orphan = info.extension().is_some_and(|e| e == "trashinfo")
			&& info.file_stem().is_some_and(|name| fs::symlink_metadata(files_dir.join(name)).is_err());
		if orphan {
			let _ = fs::remove_file(&info);
		}
	}
	deleted
}

/// Items that could not go to the trash. They are still where they were.
#[derive(Clone, Debug)]
pub struct TrashError {
	pub kept: Vec<PathBuf>,
	pub reason: String,
}

/// Move items to the trash. Never deletes: an item the trash refuses, such as
/// one on a file system without trash support, is kept and reported.
pub fn move_to_trash(paths: &[PathBuf]) -> Result<(), TrashError> {
	move_to_trash_with("gio", paths)
}

fn move_to_trash_with(program: &str, paths: &[PathBuf]) -> Result<(), TrashError> {
	let mut kept = Vec::new();
	let mut reason = String::new();
	for path in paths {
		let failure = match Command::new(program).arg("trash").arg(path).output() {
			Ok(out) if out.status.success() => continue,
			Ok(out) => {
				let text = String::from_utf8_lossy(&out.stderr);
				// "gio: file:///path: Why it failed"
				text.trim().rsplit(": ").next().unwrap_or_default().to_string()
			}
			Err(e) => format!("{program}: {e}"),
		};
		if reason.is_empty() {
			reason = failure;
		}
		kept.push(path.clone());
	}
	if kept.is_empty() { Ok(()) } else { Err(TrashError { kept, reason }) }
}

pub fn copy_or_move_items(sources: &[PathBuf], dest_dir: &Path, cut: bool) -> Result<(), String> {
	for src in sources {
		let Some(name) = src.file_name() else {
			continue;
		};
		let mut dst = dest_dir.join(name);
		if dst == *src {
			if cut {
				continue;
			}
			dst = unique_copy_path(dest_dir, name.to_string_lossy().as_ref());
		}
		if cut {
			if src.is_dir() && dst.starts_with(src) {
				return Err("Cannot move a folder into itself".to_string());
			}
			if dst.exists() {
				return Err(format!("Destination already exists: {}", dst.display()));
			}
			if let Err(err) = fs::rename(src, &dst) {
				// Only fall back to copy+delete on cross-device move (EXDEV = 18 on Linux).
				if err.raw_os_error() == Some(18) {
					copy_recursive(src, &dst)?;
					if src.is_dir() {
						fs::remove_dir_all(src).map_err(|e| e.to_string())?;
					} else {
						fs::remove_file(src).map_err(|e| e.to_string())?;
					}
				} else {
					return Err(format!("Move failed: {err}"));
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

pub fn is_archive_path(path: &Path) -> bool {
	let lower = path.to_string_lossy().to_ascii_lowercase();
	[
		".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tar.bz2", ".tbz2", ".7z",
		".rar",
	]
	.iter()
	.any(|ext| lower.ends_with(ext))
}

pub fn extract_archive(archive: &Path, dest_dir: &Path) -> Result<(), String> {
	let lower = archive.to_string_lossy().to_ascii_lowercase();
	let status = if lower.ends_with(".zip") {
		Command::new("unzip").args(["-n"]).arg(archive).arg("-d").arg(dest_dir).status()
	} else if lower.ends_with(".tar")
		|| lower.ends_with(".tar.gz")
		|| lower.ends_with(".tgz")
		|| lower.ends_with(".tar.xz")
		|| lower.ends_with(".txz")
		|| lower.ends_with(".tar.zst")
		|| lower.ends_with(".tar.bz2")
		|| lower.ends_with(".tbz2")
	{
		Command::new("tar")
			.args(["--skip-old-files", "-xf"])
			.arg(archive)
			.arg("-C")
			.arg(dest_dir)
			.status()
	} else if let Ok(st) = Command::new("7z")
		.args(["x", "-aou"])
		.arg(archive)
		.arg(format!("-o{}", dest_dir.display()))
		.status()
	{
		Ok(st)
	} else {
		Command::new("file-roller").arg("--extract-here").arg(archive).status()
	};

	match status {
		Ok(s) if s.success() => Ok(()),
		Ok(s) => Err(format!("Extract exited with status {s}")),
		Err(e) => Err(format!("Failed to run extractor: {e}")),
	}
}

pub fn compress_items(
	sources: &[PathBuf],
	dest_dir: &Path,
	archive_name: &str,
) -> Result<(), String> {
	if sources.is_empty() {
		return Err("No items selected".to_string());
	}
	let out_path = dest_dir.join(archive_name);
	if out_path.exists() {
		return Err(format!("“{archive_name}” is already there"));
	}
	let lower = archive_name.to_ascii_lowercase();
	let names: Vec<String> = sources
		.iter()
		// ./ in front, so that a name that starts with - is not taken for an option
		.filter_map(|p| p.file_name().map(|n| format!("./{}", n.to_string_lossy())))
		.collect();

	if lower.ends_with(".zip") {
		let zip_res =
			Command::new("zip").arg("-r").arg(&out_path).args(&names).current_dir(dest_dir).status();
		match zip_res {
			Ok(s) if s.success() => return Ok(()),
			_ => {
				let fr = Command::new("file-roller")
					.arg(format!("--add-to={}", out_path.display()))
					.args(sources)
					.status();
				return match fr {
					Ok(s) if s.success() => Ok(()),
					Ok(s) => Err(format!("Compress exited with status {s}")),
					Err(e) => Err(format!("Install `zip` or use `.tar.gz`: {e}")),
				};
			}
		}
	}

	let flag = if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
		"-cJf"
	} else if lower.ends_with(".tar.zst") {
		"--zstd -cf"
	} else if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
		"-cjf"
	} else if lower.ends_with(".tar") {
		"-cf"
	} else {
		"-czf"
	};

	let mut cmd = Command::new("tar");
	if flag == "--zstd -cf" {
		cmd.args(["--zstd", "-cf"]);
	} else {
		cmd.arg(flag);
	}
	let st = cmd
		.arg(&out_path)
		.args(&names)
		.current_dir(dest_dir)
		.status()
		.map_err(|e| format!("Failed to run tar: {e}"))?;
	if st.success() { Ok(()) } else { Err(format!("tar exited with status {st}")) }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn natsort_orders_numbers_naturally() {
		assert_eq!(natsort(b"file2.txt", b"file10.txt", true), Ordering::Less);
		assert_eq!(natsort(b"img10", b"img2", true), Ordering::Greater);
	}

	#[test]
	fn a_new_name_never_replaces_a_file() {
		let base = std::env::temp_dir().join(format!("toren_files_names_{}", std::process::id()));
		fs::create_dir_all(&base).unwrap();
		let (a, b) = (base.join("a.txt"), base.join("b.txt"));
		fs::write(&a, "first").unwrap();
		fs::write(&b, "second").unwrap();
		assert!(create(&a, false).is_err() && create(&a, true).is_err());
		assert!(rename(&b, &a).unwrap_err().contains("already there"));
		assert!(compress_items(std::slice::from_ref(&b), &base, "a.txt").is_err());
		assert_eq!(fs::read_to_string(&a).unwrap(), "first");
		assert_eq!(fs::read_to_string(&b).unwrap(), "second");
		rename(&b, &base.join("c.txt")).unwrap();
		create(&base.join("new"), true).unwrap();
		assert!(base.join("c.txt").is_file() && base.join("new").is_dir());
		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn unpacking_keeps_the_files_that_are_there() {
		let base = std::env::temp_dir().join(format!("toren_files_unpack_{}", std::process::id()));
		fs::create_dir_all(&base).unwrap();
		let file = base.join("-note.txt");
		fs::write(&file, "old").unwrap();
		compress_items(std::slice::from_ref(&file), &base, "x.tar.gz").unwrap();
		fs::write(&file, "new").unwrap();
		extract_archive(&base.join("x.tar.gz"), &base).unwrap();
		assert_eq!(fs::read_to_string(&file).unwrap(), "new");
		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn dates_are_said_plainly() {
		let at = |s: &str| {
			let t = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap();
			t.and_local_timezone(Local).unwrap()
		};
		let now = at("2026-12-29 10:00");
		assert_eq!(when(at("2026-12-29 09:05"), now), "Today, 09:05");
		assert_eq!(when(at("2026-12-28 23:59"), now), "Yesterday, 23:59");
		assert_eq!(when(at("2026-03-04 08:00"), now), "4 Mar, 08:00");
		assert_eq!(when(at("2024-03-04 08:00"), now), "4 Mar 2024");
	}

	#[test]
	fn archive_detection_works() {
		assert!(is_archive_path(Path::new("backup.tar.gz")));
		assert!(is_archive_path(Path::new("photos.ZIP")));
		assert!(is_archive_path(Path::new("data.tar.zst")));
		assert!(!is_archive_path(Path::new("notes.txt")));
	}

	#[test]
	fn read_only_folders_leave_the_trash() {
		use std::os::unix::fs::PermissionsExt;

		let base = std::env::temp_dir().join(format!("toren_yazi_readonly_{}", std::process::id()));
		let (files, info) = (base.join("files"), base.join("info"));
		let outside = base.join("outside");
		let lock = |p: &Path| fs::set_permissions(p, fs::Permissions::from_mode(0o555)).unwrap();
		// Like a Go module cache: read-only folders inside read-only folders
		let fill = || {
			let deep = files.join("go/pkg/mod");
			fs::create_dir_all(&deep).unwrap();
			fs::create_dir_all(&info).unwrap();
			fs::create_dir_all(&outside).unwrap();
			fs::write(deep.join("a.go"), "x").unwrap();
			fs::write(files.join("z.txt"), "x").unwrap();
			fs::write(info.join("go.trashinfo"), "x").unwrap();
			fs::write(info.join("z.txt.trashinfo"), "x").unwrap();
			fs::write(info.join("gone.trashinfo"), "x").unwrap();
			std::os::unix::fs::symlink(&outside, deep.join("link")).unwrap();
			lock(&outside);
			lock(&deep);
			lock(&files.join("go/pkg"));
		};

		fill();
		delete_from(&[files.join("go")], &files, &info).unwrap();
		assert!(!files.join("go").exists() && !info.join("go.trashinfo").exists());
		assert!(files.join("z.txt").exists() && info.join("z.txt.trashinfo").exists());

		fill();
		empty_trash_in(&files, &info).unwrap();
		assert_eq!(fs::read_dir(&files).unwrap().count(), 0);
		assert_eq!(fs::read_dir(&info).unwrap().count(), 0);
		// The link went; the folder it pointed to was not touched
		assert_eq!(fs::metadata(&outside).unwrap().permissions().mode() & 0o777, 0o555);

		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn failed_trash_keeps_the_files() {
		let base = std::env::temp_dir().join(format!("toren_yazi_trash_{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let dir = base.join("dir");
		fs::create_dir_all(&dir).unwrap();
		let file = base.join("file.txt");
		fs::write(&file, "keep me").unwrap();

		for program in ["false", "toren-no-such-program"] {
			let err = move_to_trash_with(program, &[file.clone(), dir.clone()]).unwrap_err();
			assert_eq!(err.kept, [file.clone(), dir.clone()]);
			assert_eq!(fs::read_to_string(&file).unwrap(), "keep me");
			assert!(dir.is_dir());
		}
		assert!(move_to_trash_with("true", &[file]).is_ok());

		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn permanent_delete_removes_a_link_not_its_target() {
		let base = std::env::temp_dir().join(format!("toren_yazi_delete_{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let target = base.join("target");
		fs::create_dir_all(&target).unwrap();
		fs::write(target.join("file.txt"), "keep me").unwrap();
		let link = base.join("link");
		let dangling = base.join("dangling");
		std::os::unix::fs::symlink(&target, &link).unwrap();
		std::os::unix::fs::symlink(base.join("missing"), &dangling).unwrap();

		delete_permanently(&[link.clone(), dangling.clone()]).unwrap();
		assert!(fs::symlink_metadata(&link).is_err());
		assert!(fs::symlink_metadata(&dangling).is_err());
		assert!(target.join("file.txt").exists());

		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn compress_and_extract_tar_gz_roundtrip() {
		let base = std::env::temp_dir().join(format!("toren_yazi_test_{}", std::process::id()));
		let src_dir = base.join("src");
		let out_dir = base.join("out");
		let _ = fs::remove_dir_all(&base);
		fs::create_dir_all(&src_dir).unwrap();
		fs::create_dir_all(&out_dir).unwrap();

		let sample = src_dir.join("hello.txt");
		fs::write(&sample, b"toren-yazi").unwrap();
		compress_items(&[sample], &src_dir, "bundle.tar.gz").unwrap();
		let archive = src_dir.join("bundle.tar.gz");
		assert!(archive.exists());

		extract_archive(&archive, &out_dir).unwrap();
		let extracted = fs::read(out_dir.join("hello.txt")).unwrap();
		assert_eq!(extracted, b"toren-yazi");

		let _ = fs::remove_dir_all(&base);
	}

	#[test]
	fn move_refuses_existing_or_self() {
		let base = std::env::temp_dir().join(format!("toren_yazi_mv_{}", std::process::id()));
		let dir_a = base.join("a");
		let dir_b = base.join("b");
		let _ = fs::remove_dir_all(&base);
		fs::create_dir_all(&dir_a).unwrap();
		fs::create_dir_all(&dir_b).unwrap();

		assert!(copy_or_move_items(std::slice::from_ref(&dir_a), &dir_a, true).is_err());

		let f = base.join("item.txt");
		fs::write(&f, b"1").unwrap();
		fs::write(dir_b.join("item.txt"), b"2").unwrap();
		assert!(copy_or_move_items(&[f], &dir_b, true).is_err());

		let _ = fs::remove_dir_all(&base);
	}
}
