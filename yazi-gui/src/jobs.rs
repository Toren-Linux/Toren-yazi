//! Work that takes time: it runs beside the window, can be stopped, and can be undone.

use std::fs::{self, File, FileTimes};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

use eframe::egui;

use crate::app::{name_of, things};
use crate::fs_worker::{
	TrashError, compress_items, delete_permanently, empty_trash, extract_archive, move_to_trash,
	restore_from_trash, trash_of, unique_copy_path,
};

/// What to do with a file whose name is taken where it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
	/// The one that is there goes to the trash.
	Replace,
	KeepBoth,
	Skip,
}

#[derive(Clone, Debug)]
pub enum Work {
	Transfer { sources: Vec<PathBuf>, dest: PathBuf, cut: bool, clash: Option<Clash> },
	Extract { archive: PathBuf, dest: PathBuf },
	Compress { targets: Vec<PathBuf>, dest: PathBuf, name: String },
	Trash(Vec<PathBuf>),
	Delete(Vec<PathBuf>),
	Restore(Vec<PathBuf>),
	EmptyTrash,
	Undo(Vec<Step>),
}

/// One thing to do to undo another; the last one is done first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
	Back { from: PathBuf, to: PathBuf },
	Remove(PathBuf),
	Untrash(PathBuf),
}

#[derive(Default)]
pub struct Progress {
	pub done: AtomicU64,
	/// Zero while it is not known.
	pub total: AtomicU64,
	pub stop: AtomicBool,
}

#[derive(Default)]
pub struct Outcome {
	pub said: String,
	pub failed: bool,
	pub undo: Vec<Step>,
	/// What came out of it, to show it in the folder.
	pub show: Option<PathBuf>,
	pub kept: Option<TrashError>,
}

pub struct Job {
	pub label: String,
	pub progress: Arc<Progress>,
	pub started: Instant,
	pub result: mpsc::Receiver<Outcome>,
}

const STOPPED: &str = "Stopped";

impl Work {
	fn label(&self) -> String {
		match self {
			Self::Transfer { sources, cut: true, .. } => format!("Moving {}", things(sources)),
			Self::Transfer { sources, .. } => format!("Copying {}", things(sources)),
			Self::Extract { archive, .. } => format!("Extracting “{}”", name_of(archive)),
			Self::Compress { name, .. } => format!("Making “{name}”"),
			Self::Trash(p) => format!("Moving {} to the trash", things(p)),
			Self::Delete(p) => format!("Deleting {}", things(p)),
			Self::Restore(p) => format!("Restoring {}", things(p)),
			Self::EmptyTrash => "Emptying the trash".to_string(),
			Self::Undo(_) => "Undoing".to_string(),
		}
	}

	pub fn start(self, ctx: &egui::Context) -> Job {
		let progress = Arc::new(Progress::default());
		let (tx, result) = mpsc::channel();
		let label = self.label();
		let (inner, ctx) = (progress.clone(), ctx.clone());
		std::thread::spawn(move || {
			let _ = tx.send(self.run(&inner));
			ctx.request_repaint();
		});
		Job { label, progress, started: Instant::now(), result }
	}

	pub fn run(self, p: &Progress) -> Outcome {
		let plain = |res: Result<(), String>, said: String| match res {
			Ok(()) => Outcome { said, ..Outcome::default() },
			Err(e) => Outcome { said: e, failed: true, ..Outcome::default() },
		};
		match self {
			Self::Transfer { sources, dest, cut, clash } => transfer(&sources, &dest, cut, clash, p),
			Self::Extract { archive, dest } => {
				let said = format!("Extracted “{}”", name_of(&archive));
				plain(extract_archive(&archive, &dest, &p.stop), said)
			}
			Self::Compress { targets, dest, name } => {
				let made = dest.join(&name);
				let out = plain(compress_items(&targets, &dest, &name, &p.stop), format!("Made “{name}”"));
				if out.failed {
					return out;
				}
				Outcome { undo: vec![Step::Remove(made.clone())], show: Some(made), ..out }
			}
			Self::Trash(paths) => {
				let kept = move_to_trash(&paths).err();
				let gone = |p: &&PathBuf| !kept.as_ref().is_some_and(|k| k.kept.contains(p));
				let undo: Vec<Step> = paths.iter().filter(gone).cloned().map(Step::Untrash).collect();
				let said = if undo.is_empty() {
					String::new()
				} else {
					let gone: Vec<PathBuf> = paths.iter().filter(gone).cloned().collect();
					format!("Moved {} to the trash", things(&gone))
				};
				Outcome { said, undo, kept, ..Outcome::default() }
			}
			Self::Delete(paths) => {
				plain(delete_permanently(&paths), format!("Deleted {}", things(&paths)))
			}
			Self::Restore(paths) => {
				plain(restore_from_trash(&paths), format!("Restored {}", things(&paths)))
			}
			Self::EmptyTrash => plain(empty_trash(), "The trash is empty".to_string()),
			Self::Undo(steps) => undo(steps, p),
		}
	}
}

/// The names that are taken where these would go.
pub fn clashes(sources: &[PathBuf], dest: &Path) -> Vec<PathBuf> {
	let taken = |src: &&PathBuf| {
		src.file_name().map(|n| dest.join(n)).is_some_and(|dst| dst != **src && there(&dst))
	};
	sources.iter().filter(taken).cloned().collect()
}

fn there(path: &Path) -> bool {
	fs::symlink_metadata(path).is_ok()
}

fn transfer(
	sources: &[PathBuf],
	dest: &Path,
	cut: bool,
	clash: Option<Clash>,
	p: &Progress,
) -> Outcome {
	let mut out = Outcome::default();
	let mut moved = Vec::new();
	if !cut {
		p.total.store(sources.iter().map(|s| size_of(s, &p.stop)).sum(), Ordering::Relaxed);
	}
	for src in sources {
		if let Err(e) = one(src, dest, cut, clash, p, &mut out, &mut moved) {
			out.said = e;
			out.failed = true;
			return out;
		}
	}
	let verb = if cut { "Moved" } else { "Copied" };
	out.said = match (moved.is_empty(), moved.len() == sources.len()) {
		(true, _) => "Nothing was changed".to_string(),
		(_, true) => format!("{verb} {} to “{}”", things(sources), name_of(dest)),
		_ => format!("{verb} {} of {} items to “{}”", moved.len(), sources.len(), name_of(dest)),
	};
	out.show = moved.pop();
	out
}

fn one(
	src: &Path,
	dest: &Path,
	cut: bool,
	clash: Option<Clash>,
	p: &Progress,
	out: &mut Outcome,
	moved: &mut Vec<PathBuf>,
) -> Result<(), String> {
	let Some(name) = src.file_name() else { return Ok(()) };
	let mut dst = dest.join(name);
	if dst == src {
		if cut {
			return Ok(());
		}
		dst = unique_copy_path(dest, &name.to_string_lossy());
	} else if dest.starts_with(src) && src.is_dir() {
		return Err(format!("“{}” cannot go into itself", name_of(src)));
	} else if there(&dst) {
		match clash {
			Some(Clash::Skip) => return Ok(()),
			Some(Clash::KeepBoth) => dst = unique_copy_path(dest, &name.to_string_lossy()),
			// it would go to the trash with that folder
			Some(Clash::Replace) if src.starts_with(&dst) => {
				return Err(format!("“{}” cannot replace the folder it is in", name_of(src)));
			}
			Some(Clash::Replace) => {
				move_to_trash(std::slice::from_ref(&dst))
					.map_err(|_| format!("“{}” could not be replaced", name_of(&dst)))?;
				out.undo.push(Step::Untrash(dst.clone()));
			}
			None => return Err(format!("“{}” is already there", name_of(&dst))),
		}
	}
	if cut {
		shift(src, &dst, p)?;
		out.undo.push(Step::Back { from: dst.clone(), to: src.to_path_buf() });
	} else {
		copy_whole(src, &dst, p)?;
		out.undo.push(Step::Remove(dst.clone()));
	}
	moved.push(dst);
	Ok(())
}

/// Moves, also to another disk: there it is copied, and gone here only after that.
pub fn shift(src: &Path, dst: &Path, p: &Progress) -> Result<(), String> {
	free(dst)?;
	match fs::rename(src, dst) {
		Ok(()) => Ok(()),
		Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
			p.total.fetch_add(size_of(src, &p.stop), Ordering::Relaxed);
			copy_whole(src, dst, p)?;
			let gone = if fs::symlink_metadata(src).is_ok_and(|m| m.is_dir()) {
				fs::remove_dir_all(src)
			} else {
				fs::remove_file(src)
			};
			gone.map_err(|e| said(&e, src))
		}
		Err(e) => Err(said(&e, src)),
	}
}

/// Nothing is there. Another job may have put something there since the question was asked.
fn free(dst: &Path) -> Result<(), String> {
	if there(dst) { Err(said(&io::ErrorKind::AlreadyExists.into(), dst)) } else { Ok(()) }
}

/// Copies, or leaves nothing behind.
fn copy_whole(src: &Path, dst: &Path, p: &Progress) -> Result<(), String> {
	// or what is there would be taken for a copy that failed, and removed
	free(dst)?;
	let done = copy(src, dst, p);
	if done.is_err() {
		let _ = match fs::symlink_metadata(dst) {
			Ok(m) if m.is_dir() => fs::remove_dir_all(dst),
			_ => fs::remove_file(dst),
		};
	}
	done
}

fn copy(src: &Path, dst: &Path, p: &Progress) -> Result<(), String> {
	if p.stop.load(Ordering::Relaxed) {
		return Err(STOPPED.to_string());
	}
	let bad = |e: io::Error| said(&e, src);
	let meta = fs::symlink_metadata(src).map_err(bad)?;
	if meta.is_symlink() {
		// the link itself: following it could lead back here, for ever
		return symlink(fs::read_link(src).map_err(bad)?, dst).map_err(bad);
	}
	if meta.is_dir() {
		fs::create_dir(dst).map_err(|e| said(&e, dst))?;
		for entry in fs::read_dir(src).map_err(bad)? {
			let entry = entry.map_err(bad)?;
			copy(&entry.path(), &dst.join(entry.file_name()), p)?;
		}
		let _ = fs::set_permissions(dst, meta.permissions());
		if let (Ok(dir), Ok(at)) = (File::open(dst), meta.modified()) {
			let _ = dir.set_times(FileTimes::new().set_modified(at));
		}
		return Ok(());
	}
	if !meta.is_file() {
		return Err(format!("“{}” is not a file that can be copied", name_of(src)));
	}
	let mut from = File::open(src).map_err(bad)?;
	let mut to = File::create_new(dst).map_err(|e| said(&e, dst))?;
	if same_disk_copy(&from, &to) {
		p.done.fetch_add(meta.len(), Ordering::Relaxed);
	} else {
		let mut part = vec![0_u8; 1 << 20];
		loop {
			if p.stop.load(Ordering::Relaxed) {
				return Err(STOPPED.to_string());
			}
			let n = from.read(&mut part).map_err(bad)?;
			if n == 0 {
				break;
			}
			to.write_all(&part[..n]).map_err(|e| said(&e, dst))?;
			p.done.fetch_add(n as u64, Ordering::Relaxed);
		}
	}
	let _ = to.set_permissions(meta.permissions());
	if let Ok(at) = meta.modified() {
		let _ = to.set_times(FileTimes::new().set_modified(at));
	}
	Ok(())
}

/// On Btrfs both can use the same blocks: done at once, and it takes no space.
fn same_disk_copy(from: &File, to: &File) -> bool {
	const FICLONE: libc::c_ulong = 0x4004_9409;
	unsafe { libc::ioctl(to.as_raw_fd(), FICLONE as _, from.as_raw_fd()) == 0 }
}

pub fn size_of(path: &Path, stop: &AtomicBool) -> u64 {
	let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
	if !meta.is_dir() {
		return meta.len();
	}
	let mut total = 0_u64;
	let mut todo = vec![path.to_path_buf()];
	while let Some(dir) = todo.pop() {
		if stop.load(Ordering::Relaxed) {
			break;
		}
		for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
			// of a link itself, not of what it points to
			match entry.metadata() {
				Ok(m) if m.is_dir() => todo.push(entry.path()),
				Ok(m) => total = total.saturating_add(m.len()),
				Err(_) => {}
			}
		}
	}
	total
}

fn said(e: &io::Error, path: &Path) -> String {
	let name = name_of(path);
	match e.kind() {
		io::ErrorKind::StorageFull => "There is not enough space on the disk".to_string(),
		io::ErrorKind::PermissionDenied => format!("There is no permission for “{name}”"),
		io::ErrorKind::ReadOnlyFilesystem => "This disk can only be read".to_string(),
		io::ErrorKind::NotFound => format!("“{name}” is not there any more"),
		io::ErrorKind::AlreadyExists => format!("“{name}” is already there"),
		io::ErrorKind::FileTooLarge => format!("“{name}” is too large for this disk"),
		_ => format!("“{name}”: {e}"),
	}
}

fn undo(steps: Vec<Step>, p: &Progress) -> Outcome {
	let mut show = None;
	for step in steps.into_iter().rev() {
		let done = match &step {
			Step::Back { from, .. } | Step::Remove(from) if !there(from) => {
				Err(format!("“{}” is not there any more", name_of(from)))
			}
			Step::Back { to, .. } if there(to) => {
				Err(format!("“{}” is there again, so it stays where it is", name_of(to)))
			}
			Step::Back { from, to } => {
				show = Some(to.clone());
				shift(from, to, p)
			}
			Step::Remove(path) => move_to_trash(std::slice::from_ref(path))
				.map_err(|_| format!("“{}” could not go to the trash", name_of(path))),
			Step::Untrash(path) => {
				show = Some(path.clone());
				trash_of(path)
					.ok_or_else(|| format!("“{}” is not in the trash any more", name_of(path)))
					.and_then(|t| restore_from_trash(&[t]))
			}
		};
		if let Err(e) = done {
			return Outcome { said: format!("Not undone: {e}"), failed: true, ..Outcome::default() };
		}
	}
	Outcome { said: "Undone".to_string(), show, ..Outcome::default() }
}

#[cfg(test)]
mod tests {
	use super::*;

	fn place(name: &str) -> PathBuf {
		let dir = std::env::temp_dir().join(format!("toren_files_job_{name}_{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(dir.join("to")).unwrap();
		dir
	}

	fn go(sources: &[PathBuf], dest: &Path, cut: bool, clash: Option<Clash>) -> Outcome {
		let sources = sources.to_vec();
		Work::Transfer { sources, dest: dest.to_path_buf(), cut, clash }.run(&Progress::default())
	}

	#[test]
	fn a_copy_is_whole_and_can_be_undone_by_moving() {
		let d = place("whole");
		let src = d.join("src");
		fs::create_dir_all(src.join("deep")).unwrap();
		fs::write(src.join("deep/x"), vec![7_u8; 3 << 20]).unwrap();
		symlink("..", src.join("loop")).unwrap();
		let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
		File::open(src.join("deep/x")).unwrap().set_times(FileTimes::new().set_modified(old)).unwrap();

		let p = Progress::default();
		let work =
			Work::Transfer { sources: vec![src.clone()], dest: d.join("to"), cut: false, clash: None };
		let out = work.run(&p);
		assert!(!out.failed, "{}", out.said);
		let got = d.join("to/src");
		assert_eq!(fs::read(got.join("deep/x")).unwrap(), fs::read(src.join("deep/x")).unwrap());
		assert_eq!(fs::metadata(got.join("deep/x")).unwrap().modified().unwrap(), old);
		assert_eq!(fs::read_link(got.join("loop")).unwrap(), Path::new(".."));
		assert!(p.done.load(Ordering::Relaxed) >= 3 << 20);
		assert_eq!(out.undo, [Step::Remove(got.clone())]);

		fs::remove_dir_all(&got).unwrap();
		let out = go(std::slice::from_ref(&src), &d.join("to"), true, None);
		assert!(!src.exists() && got.exists());
		let out = Work::Undo(out.undo).run(&Progress::default());
		assert!(!out.failed && src.join("deep/x").exists() && !got.exists());
		fs::remove_dir_all(&d).unwrap();
	}

	#[test]
	fn a_taken_name_is_a_question() {
		let d = place("clash");
		let (a, b) = (d.join("a"), d.join("b"));
		fs::write(&a, "new").unwrap();
		fs::write(&b, "b").unwrap();
		fs::write(d.join("to/a"), "old").unwrap();
		let both = [a.clone(), b.clone()];
		assert_eq!(clashes(&both, &d.join("to")), std::slice::from_ref(&a));
		assert!(clashes(&both, &d).is_empty(), "a copy beside itself gets its own name");
		assert!(go(&both, &d.join("to"), false, None).failed);
		let out = go(&both, &d.join("to"), true, Some(Clash::Skip));
		assert!(out.said.contains("1 of 2") && a.exists() && !b.exists());
		go(std::slice::from_ref(&a), &d.join("to"), false, Some(Clash::KeepBoth));
		assert_eq!(fs::read_to_string(d.join("to/a")).unwrap(), "old");
		assert_eq!(fs::read_dir(d.join("to")).unwrap().count(), 3);
		fs::remove_dir_all(&d).unwrap();
	}

	#[test]
	fn a_folder_does_not_go_into_itself_and_stopping_leaves_nothing() {
		let d = place("stop");
		fs::write(d.join("big"), vec![1_u8; 4 << 20]).unwrap();
		for cut in [true, false] {
			assert!(go(std::slice::from_ref(&d), &d.join("to"), cut, None).said.contains("into itself"));
		}
		let p = Progress::default();
		p.stop.store(true, Ordering::Relaxed);
		let sources = vec![d.join("big")];
		let out = Work::Transfer { sources, dest: d.join("to"), cut: false, clash: None }.run(&p);
		assert!(out.failed && out.said == STOPPED);
		assert_eq!(fs::read_dir(d.join("to")).unwrap().count(), 0);
		assert!(d.join("big").exists());
		fs::remove_dir_all(&d).unwrap();
	}

	#[test]
	fn what_is_there_already_is_not_removed() {
		let d = place("there");
		fs::write(d.join("a"), "new").unwrap();
		fs::write(d.join("to/a"), "old").unwrap();
		let p = Progress::default();
		assert!(copy_whole(&d.join("a"), &d.join("to/a"), &p).is_err());
		assert!(shift(&d.join("a"), &d.join("to/a"), &p).is_err());
		assert_eq!(fs::read_to_string(d.join("to/a")).unwrap(), "old");
		// x/x to where x is
		fs::create_dir_all(d.join("x/x")).unwrap();
		let out = go(&[d.join("x/x")], &d, true, Some(Clash::Replace));
		assert!(out.failed && out.undo.is_empty() && d.join("x/x").is_dir());
		fs::remove_dir_all(&d).unwrap();
	}

	#[test]
	fn undo_does_not_replace_what_came_since() {
		let d = place("since");
		fs::write(d.join("a"), "a").unwrap();
		let out = go(&[d.join("a")], &d.join("to"), true, None);
		fs::write(d.join("a"), "newer").unwrap();
		let back = Work::Undo(out.undo).run(&Progress::default());
		assert!(back.failed && back.said.contains("there again"));
		assert_eq!(fs::read_to_string(d.join("a")).unwrap(), "newer");
		assert_eq!(fs::read_to_string(d.join("to/a")).unwrap(), "a");
		fs::remove_dir_all(&d).unwrap();
	}

	/// The trash is the person's own, so this runs again in a process whose trash is
	/// in a folder of the test.
	#[test]
	fn the_trash_and_back() {
		if !std::process::Command::new("gio")
			.arg("--version")
			.output()
			.is_ok_and(|o| o.status.success())
		{
			return;
		}
		if std::env::var_os("TOREN_FILES_TRASH_TEST").is_none() {
			let d = place("trash");
			let out = std::process::Command::new(std::env::current_exe().unwrap())
				.args(["--exact", "jobs::tests::the_trash_and_back", "--nocapture"])
				.env("TOREN_FILES_TRASH_TEST", &d)
				.env("XDG_DATA_HOME", d.join("data"))
				.output()
				.unwrap();
			let _ = fs::remove_dir_all(&d);
			assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
			return;
		}
		let d = PathBuf::from(std::env::var_os("TOREN_FILES_TRASH_TEST").unwrap());
		assert!(crate::fs_worker::trash_files_dir().starts_with(&d));
		let odd = d.join("my file%20 ü.txt");
		fs::write(&odd, "odd").unwrap();
		let out = Work::Trash(vec![odd.clone()]).run(&Progress::default());
		if out.kept.is_some() {
			eprintln!("this disk has no trash: {:?}", out.kept);
			return;
		}
		assert!(!odd.exists());
		let back = Work::Undo(out.undo).run(&Progress::default());
		assert!(!back.failed, "{}", back.said);
		assert_eq!(fs::read_to_string(&odd).unwrap(), "odd");

		// replaced: the old one comes back too
		fs::write(d.join("a"), "new").unwrap();
		fs::write(d.join("to/a"), "old").unwrap();
		let out = go(&[d.join("a")], &d.join("to"), true, Some(Clash::Replace));
		assert_eq!(fs::read_to_string(d.join("to/a")).unwrap(), "new");
		let back = Work::Undo(out.undo).run(&Progress::default());
		assert!(!back.failed, "{}", back.said);
		assert_eq!(fs::read_to_string(d.join("to/a")).unwrap(), "old");
		assert_eq!(fs::read_to_string(d.join("a")).unwrap(), "new");

		// restore, delete for good, empty
		Work::Trash(vec![odd.clone(), d.join("a")]).run(&Progress::default());
		let out = Work::Restore(vec![trash_of(&odd).unwrap()]).run(&Progress::default());
		assert!(!out.failed && odd.exists());
		assert!(!Work::EmptyTrash.run(&Progress::default()).failed);
		assert!(trash_of(&d.join("a")).is_none());
	}
}
