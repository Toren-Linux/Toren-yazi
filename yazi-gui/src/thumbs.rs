//! Small pictures of picture files, made by a few threads and kept for the folders seen last.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use eframe::egui::{self, ColorImage, TextureHandle};

use image::DynamicImage;

use crate::drives::is_remote;
use crate::fs_worker::FileEntry;

const THREADS: usize = 3;
const KEEP: usize = 500;
const SIDE: u32 = 256;
/// Larger files take too long for a small picture.
const MAX_BYTES: u64 = 60 * 1024 * 1024;

struct Job {
	folder: u64,
	path: PathBuf,
	modified: i64,
}

struct Kept {
	modified: i64,
	picture: Option<TextureHandle>,
	used: u64,
}

pub struct Thumbs {
	jobs: mpsc::Sender<Job>,
	done: mpsc::Receiver<(Job, Option<ColorImage>)>,
	kept: HashMap<PathBuf, Kept>,
	waiting: HashSet<PathBuf>,
	folder: Arc<AtomicU64>,
	clock: u64,
}

pub fn is_picture(path: &Path) -> bool {
	let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
	matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tga")
}

/// Files of which a program can make a still picture.
pub fn has_still(path: &Path) -> bool {
	let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
	matches!(
		ext.as_str(),
		"mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "mpg" | "mpeg" | "wmv" | "ogv" | "ts" | "pdf"
	)
}

impl Thumbs {
	pub fn new(ctx: &egui::Context) -> Self {
		let (jobs, take) = mpsc::channel::<Job>();
		let (give, done) = mpsc::channel();
		let take = Arc::new(Mutex::new(take));
		let folder = Arc::new(AtomicU64::new(0));
		for _ in 0..THREADS {
			let (take, give, folder, ctx) = (take.clone(), give.clone(), folder.clone(), ctx.clone());
			std::thread::spawn(move || {
				loop {
					let job = match take.lock().map(|t| t.recv()) {
						Ok(Ok(job)) => job,
						_ => return,
					};
					// The person has moved on to another folder
					if job.folder != folder.load(Ordering::Relaxed) {
						continue;
					}
					let picture = make(&job.path);
					if give.send((job, picture)).is_err() {
						return;
					}
					ctx.request_repaint();
				}
			});
		}
		Self { jobs, done, kept: HashMap::new(), waiting: HashSet::new(), folder, clock: 0 }
	}

	/// Another folder is shown: what was asked for the last one is not needed.
	pub fn new_folder(&mut self) {
		self.folder.fetch_add(1, Ordering::Relaxed);
		self.waiting.clear();
	}

	pub fn collect(&mut self, ctx: &egui::Context) {
		while let Ok((job, picture)) = self.done.try_recv() {
			self.waiting.remove(&job.path);
			let picture = picture
				.map(|p| ctx.load_texture(job.path.to_string_lossy(), p, egui::TextureOptions::LINEAR));
			self.kept.insert(job.path, Kept { modified: job.modified, picture, used: self.clock });
		}
		self.clock += 1;
		if self.kept.len() > KEEP {
			let mut ages: Vec<u64> = self.kept.values().map(|k| k.used).collect();
			ages.sort_unstable();
			let limit = ages[ages.len() - KEEP * 3 / 4];
			self.kept.retain(|_, k| k.used >= limit);
		}
	}

	/// The picture, once it is there. Asks for it the first time.
	pub fn get(&mut self, entry: &FileEntry) -> Option<TextureHandle> {
		let picture = is_picture(&entry.path) && entry.size <= MAX_BYTES;
		if entry.is_dir || !(picture || has_still(&entry.path)) || is_remote(&entry.path) {
			return None;
		}
		if let Some(k) = self.kept.get_mut(&entry.path) {
			k.used = self.clock;
			if k.modified == entry.modified_secs {
				return k.picture.clone();
			}
		}
		if self.waiting.insert(entry.path.clone()) {
			let _ = self.jobs.send(Job {
				folder: self.folder.load(Ordering::Relaxed),
				path: entry.path.clone(),
				modified: entry.modified_secs,
			});
		}
		None
	}
}

fn make(path: &Path) -> Option<ColorImage> {
	let picture = if is_picture(path) { open(path)? } else { still(path, SIDE)? };
	let small = if picture.width().max(picture.height()) > SIDE {
		picture.thumbnail(SIDE, SIDE)
	} else {
		picture
	}
	.to_rgba8();
	let size = [small.width() as usize, small.height() as usize];
	Some(ColorImage::from_rgba_unmultiplied(size, &small))
}

fn open(path: &Path) -> Option<DynamicImage> {
	image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()
}

/// One picture of a video, or the first page of a PDF.
pub fn still(path: &Path, side: u32) -> Option<DynamicImage> {
	static COUNT: AtomicU64 = AtomicU64::new(0);
	let name =
		format!("toren-files-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
	let base = std::env::temp_dir().join(name);
	let out = base.with_extension("png");
	let side = side.to_string();
	let mut command = Command::new("timeout");
	command.arg("10");
	if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
		command.args(["pdftoppm", "-png", "-singlefile", "-f", "1", "-l", "1", "-scale-to", &side]);
		command.arg(path).arg(&base);
	} else {
		command
			.args(["ffmpegthumbnailer", "-s", &side, "-c", "png", "-i"])
			.arg(path)
			.arg("-o")
			.arg(&out);
	}
	let made = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
	let picture = made.ok().filter(|s| s.success()).and_then(|_| open(&out));
	let _ = std::fs::remove_file(&out);
	picture
}
