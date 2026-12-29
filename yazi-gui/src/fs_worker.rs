use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
	/// Found by a search: the folder it is in, seen from where the search began.
	pub within: Option<String>,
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
	pub modified: Option<SystemTime>,
}

/// The one function a worker calls to list a folder; tests swap in a blocking stand-in.
pub type DirReader =
	Arc<dyn Fn(&Path, bool, SortBy, bool) -> Result<Vec<FileEntry>, String> + Send + Sync>;

/// Holds one slot in a small worker cap until the task finishes or panics.
pub struct WorkerSlot(Arc<AtomicUsize>);

impl Drop for WorkerSlot {
	fn drop(&mut self) {
		self.0.fetch_sub(1, Relaxed);
	}
}

pub fn acquire_worker(active: &Arc<AtomicUsize>, limit: usize) -> Option<WorkerSlot> {
	let mut cur = active.load(Relaxed);
	loop {
		if cur >= limit {
			return None;
		}
		match active.compare_exchange_weak(cur, cur + 1, Relaxed, Relaxed) {
			Ok(_) => return Some(WorkerSlot(active.clone())),
			Err(now) => cur = now,
		}
	}
}

/// Folders read at once, each by one worker. Those on a server that is gone stay
/// until it answers; far below what the pool has room for, and far above what a
/// person opens.
const MAX_DIR_WORKERS: usize = 64;
/// Searches at once: one that is not wanted any more ends at its next folder.
const MAX_SEARCH_WORKERS: usize = 64;

/// One reading of a folder that was asked for.
struct DirRequest {
	generation: u64,
	show_hidden: bool,
	sort_by: SortBy,
	reverse: bool,
	tx: mpsc::Sender<DirLoadResult>,
	ctx: egui::Context,
}

/// The folders being read, each with the newest request that came meanwhile.
#[derive(Default)]
pub struct DirLimiter {
	busy: HashMap<PathBuf, Option<DirRequest>>,
}

#[cfg(test)]
impl DirLimiter {
	pub fn in_flight(&self) -> usize {
		self.busy.len()
	}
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
	// The trash shows what other disks keep in theirs, too
	let in_trash = dir == trash_files_dir();
	let others = if in_trash { other_trashes() } else { Vec::new() };
	let own = match fs::read_dir(dir) {
		Ok(rd) => rd.flatten().collect(),
		Err(_) if !others.is_empty() => Vec::new(),
		Err(e) => return Err(e.to_string()),
	};
	let theirs =
		others.iter().filter_map(|t| fs::read_dir(&t.files).ok()).flat_map(|rd| rd.flatten());
	let mut entries = Vec::new();
	for item in own.into_iter().chain(theirs) {
		let name = item.file_name().to_string_lossy().into_owned();
		// all of it in the trash: what is emptied must have been there to see
		if !show_hidden && !in_trash && name.starts_with('.') {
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
		entries.push(FileEntry {
			name,
			path,
			is_dir,
			is_symlink,
			size,
			modified_secs,
			mode,
			within: None,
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
	limiter: Arc<Mutex<DirLimiter>>,
	reader: DirReader,
	wanted: Arc<AtomicU64>,
	tx: mpsc::Sender<DirLoadResult>,
	generation: u64,
	dir: PathBuf,
	show_hidden: bool,
	sort_by: SortBy,
	reverse: bool,
	ctx: egui::Context,
) {
	let mut request = DirRequest { generation, show_hidden, sort_by, reverse, tx, ctx };
	{
		let Ok(mut state) = limiter.lock() else { return };
		if let Some(next) = state.busy.get_mut(&dir) {
			// Its worker reads it once more when it is done
			*next = Some(request);
			return;
		}
		if state.busy.len() >= MAX_DIR_WORKERS {
			return;
		}
		state.busy.insert(dir.clone(), None);
	}
	rt.spawn_blocking(move || {
		loop {
			let DirRequest { generation, show_hidden, sort_by, reverse, tx, ctx } = request;
			if wanted.load(Relaxed) == generation {
				if dir == trash_files_dir() {
					// for the person alone, as the desktop makes it
					use std::os::unix::fs::DirBuilderExt;
					let _ = fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
				}
				// taken first: a change while it is read is then seen at the next look
				let modified = fs::metadata(&dir).and_then(|m| m.modified()).ok();
				let read = reader(&dir, show_hidden, sort_by, reverse);
				let parent = dir
					.parent()
					.filter(|p| read.is_ok() && limiter.lock().is_ok_and(|s| !s.busy.contains_key(*p)))
					.and_then(|p| reader(p, show_hidden, sort_by, reverse).ok());
				let (entries, error) = match read {
					Ok(entries) => (entries, None),
					Err(e) => (Vec::new(), Some(e)),
				};
				let _ = tx.send(DirLoadResult {
					generation,
					entries: Arc::new(entries),
					parent_entries: Arc::new(parent.unwrap_or_default()),
					error,
					modified,
				});
				ctx.request_repaint();
			}
			let Ok(mut state) = limiter.lock() else { return };
			match state.busy.get_mut(&dir).and_then(Option::take) {
				Some(next) => request = next,
				None => {
					state.busy.remove(&dir);
					return;
				}
			}
		}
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

/// A trash: the items, a record for each, and the disk its records are relative to.
#[derive(Debug)]
struct Trash {
	files: PathBuf,
	info: PathBuf,
	top: Option<PathBuf>,
}

impl Trash {
	fn home() -> Self {
		Self { files: trash_files_dir(), info: trash_info_dir(), top: None }
	}

	fn record(&self, name: &std::ffi::OsStr) -> PathBuf {
		let mut name = name.to_os_string();
		name.push(".trashinfo");
		self.info.join(name)
	}

	/// Where the item of a record was.
	fn origin(&self, record: &str) -> Option<PathBuf> {
		let path = percent_path(record.lines().find_map(|l| l.strip_prefix("Path="))?.trim());
		let path = self.top.as_ref().map_or(path.clone(), |top| top.join(path));
		// a disk from elsewhere may say anything: it only has a say about itself
		let up = path.components().any(|c| c == std::path::Component::ParentDir);
		let ours = self.top.as_ref().is_none_or(|top| path.starts_with(top) && path != *top);
		(path.is_absolute() && !up && ours && path.file_name().is_some()).then_some(path)
	}

	/// Whether this place is on the disk of the trash, also when links are followed.
	fn reaches(&self, place: &Path) -> bool {
		self
			.top
			.as_ref()
			.is_none_or(|top| fs::canonicalize(top).is_ok_and(|t| real(place).starts_with(t)))
	}
}

/// The trashes of the disk mounted at TOP: /disk/.Trash-1000 or /disk/.Trash/1000. Only
/// a real folder of our own counts; anyone may put something else there. A .Trash for all
/// has to have the sticky bit, or others could swap what is in it.
fn trashes_at(top: &Path) -> Vec<Trash> {
	let uid = unsafe { libc::getuid() };
	let own = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.uid() == uid);
	let shared = top.join(".Trash");
	let mut found = vec![top.join(format!(".Trash-{uid}"))];
	if fs::symlink_metadata(&shared).is_ok_and(|m| m.is_dir() && m.mode() & 0o1000 != 0) {
		found.push(shared.join(uid.to_string()));
	}
	found
		.into_iter()
		.filter(|d| own(d) && own(&d.join("files")) && own(&d.join("info")))
		.map(|d| Trash { files: d.join("files"), info: d.join("info"), top: Some(top.to_path_buf()) })
		.collect()
}

/// The trashes of all disks but the home one. Not of network folders: one that does not
/// answer would stop everything here.
fn other_trashes() -> Vec<Trash> {
	let id = |p: &Path| fs::metadata(p).map(|m| (m.dev(), m.ino()));
	let mut seen: std::collections::HashSet<_> = id(&trash_files_dir()).into_iter().collect();
	mounts()
		.lines()
		.filter_map(|l| {
			let mut f = l.split(' ');
			f.next()?.starts_with("/dev/").then(|| f.next().map(mount_name))?
		})
		.flat_map(|top| trashes_at(&top))
		// a disk may be mounted twice
		.filter(|t| id(&t.files).is_ok_and(|i| seen.insert(i)))
		.collect()
}

/// The disks that are open. A test only has those it names: emptying the trash in one must
/// not reach the disks of the person who runs it.
fn mounts() -> String {
	if cfg!(test) {
		return std::env::var("TOREN_FILES_TEST_MOUNTS").unwrap_or_default();
	}
	// a name on it may be in any encoding, and one of them must not hide all others
	String::from_utf8_lossy(&fs::read("/proc/self/mounts").unwrap_or_default()).into_owned()
}

/// The place without links on the way to it; its own name stays, link or not.
fn real(place: &Path) -> PathBuf {
	for dir in place.ancestors().skip(1) {
		if let (Ok(true_dir), Ok(rest)) = (fs::canonicalize(dir), place.strip_prefix(dir)) {
			return true_dir.join(rest);
		}
	}
	place.to_path_buf()
}

/// Something that is mounted at this place or in it. Deleting the folder would go on into
/// that disk, or into the folder that is shown there a second time.
fn mounted_in(place: &Path, mounts: &str) -> Option<PathBuf> {
	let place = real(place);
	mounts.lines().filter_map(|l| l.split(' ').nth(1)).map(mount_name).find(|m| m.starts_with(&place))
}

/// A mount point as the kernel writes it, "\\040" for a space.
fn mount_name(s: &str) -> PathBuf {
	use std::os::unix::ffi::OsStringExt;

	let b = s.as_bytes();
	let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
	while i < b.len() {
		let code =
			b.get(i + 1..i + 4).filter(|_| b[i] == b'\\').and_then(|c| std::str::from_utf8(c).ok());
		if let Some(c) = code.and_then(|c| u8::from_str_radix(c, 8).ok()) {
			out.push(c);
			i += 4;
		} else {
			out.push(b[i]);
			i += 1;
		}
	}
	PathBuf::from(std::ffi::OsString::from_vec(out))
}

/// Where the disk that holds this place is mounted.
fn disk_of(place: &Path) -> Option<PathBuf> {
	let mut way =
		place.ancestors().skip(1).filter_map(|p| fs::metadata(p).ok().map(|m| (p, m.dev())));
	let (mut top, dev) = way.next()?;
	for (p, d) in way {
		if d != dev {
			break;
		}
		top = p;
	}
	Some(top.to_path_buf())
}

/// The trash this is an item of. Told from where it is: a disk may be mounted twice, or
/// have a part of itself mounted in it.
fn trash_with(item: &Path) -> Option<Trash> {
	let files = item.parent()?;
	std::iter::once(Trash::home())
		.chain(files.ancestors().skip(2).take(2).flat_map(trashes_at))
		.find(|t| t.files == files)
}

pub fn percent_decode(s: &str) -> String {
	percent_path(s).to_string_lossy().into_owned()
}

/// A path as it was, also when its name is not UTF-8.
pub fn percent_path(s: &str) -> PathBuf {
	use std::os::unix::ffi::OsStringExt;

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
	PathBuf::from(std::ffi::OsString::from_vec(out))
}

/// The entry of the trash that was here before; the newest, if there are more.
pub fn trash_of(place: &Path) -> Option<PathBuf> {
	// behind a link it is on another disk than the folder with the link
	let disk = disk_of(&real(place)).map(|top| trashes_at(&top)).unwrap_or_default();
	newest_in(std::iter::once(Trash::home()).chain(disk), place)
}

fn newest_in(trashes: impl Iterator<Item = Trash>, place: &Path) -> Option<PathBuf> {
	let true_place = real(place);
	let mut found: Vec<(String, PathBuf)> = Vec::new();
	for trash in trashes {
		for info in fs::read_dir(&trash.info).into_iter().flatten().flatten() {
			let Ok(raw) = fs::read_to_string(info.path()) else { continue };
			let path = info.path();
			let Some(name) = path.file_stem() else { continue };
			if trash.origin(&raw).is_some_and(|p| p == place || p == true_place) {
				let date = raw.lines().find_map(|l| l.strip_prefix("DeletionDate=")).unwrap_or_default();
				found.push((date.trim().to_string(), trash.files.join(name)));
			}
		}
	}
	found.sort();
	found.pop().map(|f| f.1).filter(|f| fs::symlink_metadata(f).is_ok())
}

pub fn restore_from_trash(paths: &[PathBuf]) -> Result<(), String> {
	for path in paths {
		let Some(name) = path.file_name() else {
			continue;
		};
		// what is in a trashed folder has no record; one with its name is of something else
		let trash = trash_with(path).ok_or_else(|| {
			format!("“{}” can only be restored with its folder", name.to_string_lossy())
		})?;
		let info_path = trash.record(name);
		let raw = fs::read_to_string(&info_path)
			.map_err(|_| format!("Missing restore metadata for {}", name.to_string_lossy()))?;
		let orig_path = trash
			.origin(&raw)
			.filter(|p| trash.reaches(p))
			.ok_or_else(|| format!("It is not known where “{}” was", name.to_string_lossy()))?;
		if let Some(parent) = orig_path.parent() {
			fs::create_dir_all(parent).map_err(|e| e.to_string())?;
		}
		// a link that leads nowhere is there too
		let dst = if fs::symlink_metadata(&orig_path).is_ok() {
			if let Some(parent) = orig_path.parent() {
				unique_copy_path(parent, orig_path.file_name().unwrap_or(name).to_string_lossy().as_ref())
			} else {
				orig_path
			}
		} else {
			orig_path
		};
		crate::jobs::shift(path, &dst, &crate::jobs::Progress::default())?;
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
	let (mut errors, mounts) = (Vec::new(), mounts());
	for path in paths {
		let trash = trash_with(path).unwrap_or_else(Trash::home);
		delete_one(path, &trash.files, &trash.info, &mounts, &mut errors);
	}
	first_error(errors)
}

fn delete_from(paths: &[PathBuf], files_dir: &Path, info_dir: &Path) -> Result<(), String> {
	let (mut errors, mounts) = (Vec::new(), mounts());
	for path in paths {
		delete_one(path, files_dir, info_dir, &mounts, &mut errors);
	}
	first_error(errors)
}

fn delete_one(
	path: &Path,
	files_dir: &Path,
	info_dir: &Path,
	mounts: &str,
	errors: &mut Vec<String>,
) {
	if let Some(disk) = mounted_in(path, mounts) {
		errors.push(format!("{}: a disk is open in it, at {}", path.display(), disk.display()));
		return;
	}
	// Only an item in the trash has a record there; a file elsewhere may share
	// its name with a trashed one.
	let trashed = path.parent() == Some(files_dir);
	let removed = if trashed { remove_trashed(path) } else { remove_entry(path) };
	if let Err(e) = removed {
		errors.push(format!("{}: {e}", path.display()));
		return;
	}
	if let (true, Some(name)) = (trashed, path.file_name()) {
		let mut info_name = name.to_os_string();
		info_name.push(".trashinfo");
		let _ = fs::remove_file(info_dir.join(info_name));
	}
}

fn first_error(errors: Vec<String>) -> Result<(), String> {
	match errors.as_slice() {
		[] => Ok(()),
		[only] => Err(format!("Not deleted: {only}")),
		[first, rest @ ..] => Err(format!("Not deleted: {first} (and {} more)", rest.len())),
	}
}

pub fn empty_trash() -> Result<(), String> {
	// all of them, also when one fails
	std::iter::once(Trash::home())
		.chain(other_trashes())
		.map(|t| empty_trash_in(&t.files, &t.info))
		.fold(Ok(()), Result::and)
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

pub fn unique_copy_path(dir: &Path, name: &str) -> PathBuf {
	let p = Path::new(name);
	let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
	let ext = p.extension().and_then(|s| s.to_str());
	for i in 1_u64.. {
		let candidate = match ext {
			Some(e) if !e.is_empty() => format!("{stem}_copy{i}.{e}"),
			_ => format!("{stem}_copy{i}"),
		};
		let full = dir.join(candidate);
		if fs::symlink_metadata(&full).is_err() {
			return full;
		}
	}
	unreachable!("there is always a number left")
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

pub fn is_archive_path(path: &Path) -> bool {
	let lower = path.to_string_lossy().to_ascii_lowercase();
	[
		".zip", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.zst", ".tar.bz2", ".tbz2", ".7z",
		".rar",
	]
	.iter()
	.any(|ext| lower.ends_with(ext))
}

/// Runs a program to its end, or until it is stopped.
fn finish(command: &mut Command, stop: &AtomicBool) -> io::Result<ExitStatus> {
	let mut child =
		command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
	loop {
		if let Some(status) = child.try_wait()? {
			return Ok(status);
		}
		if stop.load(Relaxed) {
			let _ = child.kill();
			let _ = child.wait();
			return Err(io::Error::other("Stopped"));
		}
		std::thread::sleep(Duration::from_millis(30));
	}
}

pub fn extract_archive(archive: &Path, dest_dir: &Path, stop: &AtomicBool) -> Result<(), String> {
	let lower = archive.to_string_lossy().to_ascii_lowercase();
	let mut cmd = if lower.ends_with(".zip") {
		let mut c = Command::new("unzip");
		c.arg("-n").arg(archive).arg("-d").arg(dest_dir);
		c
	} else if lower.contains(".tar") || [".tgz", ".txz", ".tbz2"].iter().any(|e| lower.ends_with(e)) {
		let mut c = Command::new("tar");
		c.args(["--skip-old-files", "-xf"]).arg(archive).arg("-C").arg(dest_dir);
		c
	} else {
		let mut c = Command::new("7z");
		c.args(["x", "-aou"]).arg(archive).arg(format!("-o{}", dest_dir.display()));
		c
	};
	let mut done = finish(&mut cmd, stop);
	let mut unzip = cmd.get_program() == "unzip";
	if matches!(&done, Err(e) if e.kind() == io::ErrorKind::NotFound) {
		// bsdtar reads them all; k leaves the files that are there
		unzip = false;
		done = finish(Command::new("bsdtar").arg("-xkf").arg(archive).arg("-C").arg(dest_dir), stop);
	}
	match done {
		Ok(s) if s.success() => Ok(()),
		// 1 is a warning: it is unpacked, but its names were written in an odd way
		Ok(s) if unzip && s.code() == Some(1) => Ok(()),
		Err(e) if stop.load(Relaxed) => Err(e.to_string()),
		Err(_) => Err("No program for this kind of archive is installed".to_string()),
		Ok(_) => Err("The archive is damaged, or needs a password".to_string()),
	}
}

pub fn compress_items(
	sources: &[PathBuf],
	dest_dir: &Path,
	archive_name: &str,
	stop: &AtomicBool,
) -> Result<(), String> {
	if sources.is_empty() {
		return Err("Nothing is selected".to_string());
	}
	let out_path = dest_dir.join(archive_name);
	if fs::symlink_metadata(&out_path).is_ok() {
		return Err(format!("“{archive_name}” is already there"));
	}
	let lower = archive_name.to_ascii_lowercase();
	// ./ in front, so that a name that starts with - is not taken for an option
	let names = sources.iter().map(|p| match p.strip_prefix(dest_dir) {
		Ok(inside) => Path::new(".").join(inside),
		Err(_) => p.clone(),
	});
	let mut cmd = if lower.ends_with(".zip") {
		let mut c = Command::new("zip");
		c.args(["-r", "-y"]).arg(&out_path);
		c
	} else {
		let how = if lower.ends_with(".tar.xz") {
			"--xz"
		} else if lower.ends_with(".tar.zst") {
			"--zstd"
		} else {
			"--gzip"
		};
		let mut c = Command::new("tar");
		c.arg(how).arg("-cf").arg(&out_path);
		c
	};
	let names: Vec<PathBuf> = names.collect();
	let mut done = finish(cmd.args(&names).current_dir(dest_dir), stop);
	if matches!(&done, Err(e) if e.kind() == io::ErrorKind::NotFound) && lower.ends_with(".zip") {
		let mut bsd = Command::new("bsdtar");
		bsd.args(["--format", "zip", "-cf"]).arg(&out_path);
		done = finish(bsd.args(&names).current_dir(dest_dir), stop);
	}
	if matches!(&done, Ok(s) if s.success()) {
		return Ok(());
	}
	let _ = fs::remove_file(&out_path);
	Err(match done {
		Err(e) if e.kind() == io::ErrorKind::NotFound => {
			"The program for this kind of archive is not installed; tar.gz always works".to_string()
		}
		Err(e) => e.to_string(),
		Ok(_) => "The archive could not be made".to_string(),
	})
}

/// Looks for a name in a folder and all folders in it, until something newer is wanted.
#[allow(clippy::too_many_arguments)]
pub fn spawn_search(
	rt: &Runtime,
	active: &Arc<AtomicUsize>,
	reader: DirReader,
	tx: mpsc::Sender<DirLoadResult>,
	generation: u64,
	wanted: Arc<AtomicU64>,
	dir: PathBuf,
	words: String,
	show_hidden: bool,
	sort_by: SortBy,
	reverse: bool,
	ctx: egui::Context,
) {
	const MOST: usize = 3000;
	let Some(slot) = acquire_worker(active, MAX_SEARCH_WORKERS) else {
		return;
	};
	rt.spawn_blocking(move || {
		let words = words.to_lowercase();
		let mut found: Vec<FileEntry> = Vec::new();
		let mut todo = std::collections::VecDeque::from([dir.clone()]);
		let mut told = std::time::Instant::now();
		let tell = |found: &Vec<FileEntry>| {
			let mut entries = found.clone();
			sort_entries(&mut entries, sort_by, reverse);
			let entries = Arc::new(entries);
			let _ = tx.send(DirLoadResult {
				generation,
				entries,
				parent_entries: Arc::default(),
				error: None,
				modified: None,
			});
			ctx.request_repaint();
		};
		while let Some(folder) = todo.pop_front() {
			if wanted.load(Relaxed) != generation {
				return;
			}
			for mut entry in reader(&folder, show_hidden, SortBy::Name, false).unwrap_or_default() {
				if entry.is_dir && !entry.is_symlink {
					todo.push_back(entry.path.clone());
				}
				if entry.name.to_lowercase().contains(&words) {
					let within = folder.strip_prefix(&dir).unwrap_or(&folder);
					entry.within = Some(within.to_string_lossy().into_owned());
					found.push(entry);
				}
			}
			if found.len() >= MOST {
				break;
			}
			if told.elapsed() > Duration::from_millis(300) && !found.is_empty() {
				tell(&found);
				told = std::time::Instant::now();
			}
		}
		tell(&found);
		drop(slot);
		ctx.request_repaint();
	});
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
		assert!(
			compress_items(std::slice::from_ref(&b), &base, "a.txt", &AtomicBool::new(false)).is_err()
		);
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
		compress_items(std::slice::from_ref(&file), &base, "x.tar.gz", &AtomicBool::new(false))
			.unwrap();
		fs::write(&file, "new").unwrap();
		extract_archive(&base.join("x.tar.gz"), &base, &AtomicBool::new(false)).unwrap();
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
	fn the_trash_of_another_disk() {
		let top = std::env::temp_dir().join(format!("toren_yazi_disk_{}", std::process::id()));
		let _ = fs::remove_dir_all(&top);
		let trash = top.join(format!(".Trash-{}", unsafe { libc::getuid() }));
		fs::create_dir_all(trash.join("files")).unwrap();
		fs::create_dir_all(trash.join("info")).unwrap();
		for (name, date) in [("a b", "2026-01-01T10:00:00"), ("a b.2", "2026-02-01T10:00:00")] {
			fs::write(trash.join("files").join(name), date).unwrap();
			// relative to the disk, as the trash specification wants it there
			let record = format!("[Trash Info]\nPath=my/a%20b\nDeletionDate={date}\n");
			fs::write(trash.join("info").join(format!("{name}.trashinfo")), record).unwrap();
		}
		let place = top.join("my/a b");
		// the same place by way of a link
		std::os::unix::fs::symlink(&top, top.join("way")).unwrap();
		assert!(newest_in(trashes_at(&top).into_iter(), &top.join("way/my/a b")).is_some());
		let newest = newest_in(trashes_at(&top).into_iter(), &place).unwrap();
		assert_eq!(newest, trash.join("files/a b.2"));
		let t = &trashes_at(&top)[0];
		let record = fs::read_to_string(t.record(newest.file_name().unwrap())).unwrap();
		assert_eq!(t.origin(&record).unwrap(), place);

		// a link to somewhere else is not a trash
		fs::rename(&trash, top.join("real")).unwrap();
		std::os::unix::fs::symlink(top.join("real"), &trash).unwrap();
		assert!(trashes_at(&top).is_empty());
		fs::remove_dir_all(&top).unwrap();

		// a shared one without the sticky bit is not either; with it, it is
		use std::os::unix::fs::PermissionsExt;
		let shared = top.join(".Trash");
		let mine = shared.join(unsafe { libc::getuid() }.to_string());
		fs::create_dir_all(mine.join("files")).unwrap();
		fs::create_dir_all(mine.join("info")).unwrap();
		assert!(trashes_at(&top).is_empty());
		fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
		assert_eq!(trash_with(&mine.join("files/x")).unwrap().top.as_deref(), Some(top.as_path()));
		assert!(trash_with(&mine.join("files/x/y")).is_none());

		assert_eq!(mount_name("/run/media/me/My\\040Disk"), Path::new("/run/media/me/My Disk"));
		assert_eq!(disk_of(Path::new("/proc/self/gone/x")).as_deref(), Some(Path::new("/proc")));
	}

	#[test]
	fn a_disk_in_a_folder_is_not_deleted_with_it() {
		let base = std::env::temp_dir().join(format!("toren_yazi_mounted_{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let (files, info) = (base.join("files"), base.join("info"));
		fs::create_dir_all(files.join("old/my disk")).unwrap();
		fs::create_dir_all(files.join("old one")).unwrap();
		fs::create_dir_all(&info).unwrap();
		fs::write(files.join("old/my disk/photo"), "keep me").unwrap();
		let line = |p: &Path| {
			format!("/dev/x / ext4 rw 0 0\n/dev/x {} ext4 rw 0 0\n", p.display())
				.replace("my disk", "my\\040disk")
		};
		let mounts = line(&files.join("old/my disk"));
		let mut errors = Vec::new();
		delete_one(&files.join("old"), &files, &info, &mounts, &mut errors);
		assert!(errors.len() == 1 && files.join("old/my disk/photo").exists(), "{errors:?}");
		// one beside it, whose name only begins the same
		delete_one(&files.join("old one"), &files, &info, &mounts, &mut errors);
		assert!(errors.len() == 1 && !files.join("old one").exists());
		// a link to the disk is only a link
		std::os::unix::fs::symlink(files.join("old/my disk"), files.join("link")).unwrap();
		delete_one(&files.join("link"), &files, &info, &mounts, &mut errors);
		assert!(errors.len() == 1 && fs::symlink_metadata(files.join("link")).is_err());
		assert!(files.join("old/my disk/photo").exists());
		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn a_record_only_speaks_for_its_own_disk() {
		let base = std::env::temp_dir().join(format!("toren_yazi_origin_{}", std::process::id()));
		let _ = fs::remove_dir_all(&base);
		let top = base.join("disk");
		fs::create_dir_all(&top).unwrap();
		std::os::unix::fs::symlink(&base, top.join("out")).unwrap();
		let t = Trash { files: top.join("f"), info: top.join("i"), top: Some(top.clone()) };
		assert_eq!(t.origin("Path=a/b%FF").unwrap().as_os_str().len(), top.as_os_str().len() + 5);
		assert_eq!(t.origin(&format!("Path={}/a", top.display())), Some(top.join("a")));
		for bad in ["Path=../x", "Path=a/../../x", "Path=/etc/x", "Path=", "nothing"] {
			assert_eq!(t.origin(bad), None, "{bad}");
		}
		assert!(t.reaches(&top.join("new/a")) && !t.reaches(&top.join("out/new/a")));
		assert_eq!(Trash::home().origin("Path=x"), None);
		fs::remove_dir_all(&base).unwrap();
	}

	/// In a process of its own, whose trash and other disk are in a folder of the test.
	#[test]
	fn two_trashes_and_the_same_name_in_both() {
		let Some(d) = std::env::var_os("TOREN_FILES_DISKS_TEST").map(PathBuf::from) else {
			let d = std::env::temp_dir().join(format!("toren_yazi_disks_{}", std::process::id()));
			let _ = fs::remove_dir_all(&d);
			fs::create_dir_all(&d).unwrap();
			std::os::unix::fs::symlink(d.join("disk"), d.join("again")).unwrap();
			let mounts = ["disk", "again"].map(|n| format!("/dev/x {} ext4 rw 0 0", d.join(n).display()));
			let out = Command::new(std::env::current_exe().unwrap())
				.args(["--exact", "fs_worker::tests::two_trashes_and_the_same_name_in_both", "--nocapture"])
				.env("TOREN_FILES_DISKS_TEST", &d)
				.env("TOREN_FILES_TEST_MOUNTS", mounts.join("\n"))
				.env("XDG_DATA_HOME", d.join("data"))
				.output()
				.unwrap();
			let _ = fs::remove_dir_all(&d);
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			return;
		};
		let (home, info) = (trash_files_dir(), trash_info_dir());
		assert!(home.starts_with(&d));
		let disk = d.join("disk");
		let there = disk.join(format!(".Trash-{}", unsafe { libc::getuid() }));
		for p in [&home, &info, &there.join("files/a"), &there.join("info")] {
			fs::create_dir_all(p).unwrap();
		}
		let mine = d.join("mine/a");
		fs::write(home.join("a"), "home").unwrap();
		fs::write(info.join("a.trashinfo"), format!("Path={}\n", mine.display())).unwrap();
		fs::write(there.join("files/a/a"), "inside").unwrap();
		fs::write(there.join("files/.dot"), "").unwrap();
		fs::write(there.join("info/a.trashinfo"), "Path=dir/a\n").unwrap();
		fs::write(disk.join("a"), "not trashed").unwrap();

		// both are shown, the disk that is there twice once, and also a hidden one
		let list = || read_dir_entries(&home, false, SortBy::Name, false).unwrap();
		let shown: Vec<PathBuf> = list().into_iter().map(|e| e.path).collect();
		let theirs = there.join("files/a");
		assert_eq!(shown, [theirs.clone(), there.join("files/.dot"), home.join("a")]);

		// a file in a trashed folder does not get the record of its namesake
		assert!(restore_from_trash(&[theirs.join("a")]).is_err());
		assert!(theirs.join("a").exists() && info.join("a.trashinfo").exists());

		// each goes back to its own place; a link there, though it leads nowhere, stays
		fs::create_dir_all(disk.join("dir")).unwrap();
		std::os::unix::fs::symlink("nowhere", disk.join("dir/a")).unwrap();
		restore_from_trash(std::slice::from_ref(&theirs)).unwrap();
		assert!(fs::read_link(disk.join("dir/a")).is_ok() && disk.join("dir/a_copy1/a").exists());
		assert!(info.join("a.trashinfo").exists() && !there.join("info/a.trashinfo").exists());
		assert!(home.join("a").exists() && !mine.exists());

		// one of two with the same name is deleted
		fs::write(&theirs, "disk").unwrap();
		fs::write(there.join("info/a.trashinfo"), "Path=dir/a\n").unwrap();
		delete_permanently(&[home.join("a")]).unwrap();
		assert!(!info.join("a.trashinfo").exists());
		assert!(theirs.exists() && there.join("info/a.trashinfo").exists());

		empty_trash().unwrap();
		assert!(list().is_empty() && !there.join("info/a.trashinfo").exists());
		assert!(disk.join("a").exists() && disk.join("dir/a_copy1/a").exists());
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
		compress_items(&[sample], &src_dir, "bundle.tar.gz", &AtomicBool::new(false)).unwrap();
		let archive = src_dir.join("bundle.tar.gz");
		assert!(archive.exists());

		extract_archive(&archive, &out_dir, &AtomicBool::new(false)).unwrap();
		let extracted = fs::read(out_dir.join("hello.txt")).unwrap();
		assert_eq!(extracted, b"toren-yazi");

		let _ = fs::remove_dir_all(&base);
	}
}
