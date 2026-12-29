//! What Toren Files knows and does. How it looks is in view.rs and dialogs.rs.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Key, Modifiers, TextureHandle};
use tokio::runtime::Runtime;

use crate::away::Away;
use crate::clipboard;
use crate::drives::{self, Drive};
use crate::fs_worker::{
	DirLimiter, DirLoadResult, DirReader, FileEntry, acquire_worker, create, open_with_system,
	read_dir_entries, rename, spawn_dir_load, spawn_search, trash_files_dir,
};
use crate::jobs::{Clash, Job, Step, Work, clashes};
use crate::open_with::{self, Program};
use crate::preview::{PreviewKind, PreviewResult, spawn_preview};
use crate::settings::{self, Settings};
use crate::theme::{self, Theme};
use crate::thumbs::Thumbs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
	Grid,
	List,
	Columns,
}

#[derive(Clone, Debug)]
pub struct TabState {
	pub cwd: PathBuf,
	pub history: Vec<PathBuf>,
	pub history_idx: usize,
	pub entries: Arc<Vec<FileEntry>>,
	pub parent_entries: Arc<Vec<FileEntry>>,
	pub cursor: usize,
	/// Where a selection with Shift begins.
	pub anchor: usize,
	pub selected: HashSet<PathBuf>,
	pub filter: String,
	/// The search looks into all folders inside too.
	pub deep: bool,
	pub load_error: Option<String>,
	pub loaded: bool,
	pub pending_select: Option<PathBuf>,
	pub load_started: Option<Instant>,
	pending_nav: Option<PendingNav>,
}

/// Snapshot of where the person was before `navigate_to`, so a failed open puts
/// everything back without polluting history.
#[derive(Clone, Debug)]
struct PendingNav {
	generation: u64,
	cwd: PathBuf,
	history: Vec<PathBuf>,
	history_idx: usize,
	entries: Arc<Vec<FileEntry>>,
	parent_entries: Arc<Vec<FileEntry>>,
	cursor: usize,
	anchor: usize,
	selected: HashSet<PathBuf>,
	filter: String,
	deep: bool,
	load_error: Option<String>,
	loaded: bool,
	pending_select: Option<PathBuf>,
	load_started: Option<Instant>,
	folder_changed: Option<SystemTime>,
}

impl TabState {
	fn new(cwd: PathBuf) -> Self {
		Self {
			history: vec![cwd.clone()],
			history_idx: 0,
			cwd,
			entries: Arc::default(),
			parent_entries: Arc::default(),
			cursor: 0,
			anchor: 0,
			selected: HashSet::new(),
			filter: String::new(),
			deep: false,
			load_error: None,
			loaded: false,
			pending_select: None,
			load_started: None,
			pending_nav: None,
		}
	}

	/// Another folder. Nothing of the last one may stay selected: what is done to
	/// the selection would be done to files that are not on the screen.
	fn enter(&mut self, dir: PathBuf) {
		self.cwd = dir;
		self.cursor = 0;
		self.anchor = 0;
		self.filter.clear();
		self.deep = false;
		self.selected.clear();
		self.entries = Arc::default();
		self.load_error = None;
		self.loaded = false;
		self.load_started = Some(Instant::now());
	}

	pub fn filtered_indices(&self) -> Vec<usize> {
		if self.filter.is_empty() {
			return (0..self.entries.len()).collect();
		}
		let q = self.filter.to_lowercase();
		self
			.entries
			.iter()
			.enumerate()
			.filter(|(_, e)| e.name.to_lowercase().contains(&q))
			.map(|(i, _)| i)
			.collect()
	}

	/// The selected entries that are shown.
	pub fn chosen(&self) -> impl Iterator<Item = &FileEntry> {
		let shown = self.filtered_indices().into_iter().map(|i| &self.entries[i]);
		shown.filter(|e| self.selected.contains(&e.path))
	}

	pub fn current_entry(&self) -> Option<&FileEntry> {
		let visible = self.filtered_indices();
		visible.get(self.cursor).and_then(|&idx| self.entries.get(idx))
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressFormat {
	TarGz,
	Zip,
	TarXz,
	TarZst,
}

impl CompressFormat {
	pub fn ext(self) -> &'static str {
		match self {
			Self::TarGz => ".tar.gz",
			Self::Zip => ".zip",
			Self::TarXz => ".tar.xz",
			Self::TarZst => ".tar.zst",
		}
	}
}

#[derive(Clone, Debug)]
pub enum ModalKind {
	NewEntry {
		name: String,
		is_dir: bool,
	},
	Rename {
		target: PathBuf,
		name: String,
		is_dir: bool,
	},
	ConfirmDelete {
		targets: Vec<PathBuf>,
	},
	/// The trash refused these; deleting them for good needs its own yes.
	TrashFailed {
		targets: Vec<PathBuf>,
		reason: String,
	},
	ConfirmEmptyTrash,
	/// Names that are taken where these are going.
	Clash {
		sources: Vec<PathBuf>,
		dest: PathBuf,
		cut: bool,
		taken: Vec<PathBuf>,
	},
	OpenWith {
		path: PathBuf,
		kind: String,
		all: Vec<Program>,
		filter: String,
		always: bool,
	},
	Connect {
		address: String,
		user: String,
		password: String,
	},
	Compress {
		targets: Vec<PathBuf>,
		name: String,
		format: CompressFormat,
	},
	Properties {
		entry: FileEntry,
		/// Of all that is in a folder; none until it has been added up.
		total_size: Option<u64>,
	},
}

#[derive(Clone, Debug)]
pub struct Clipboard {
	pub cut: bool,
	pub paths: Vec<PathBuf>,
}

/// News from work beside the window.
pub enum Event {
	Drives(Vec<Drive>),
	Open(PathBuf),
	Say(String),
	Bookmarks(Vec<PathBuf>),
	FolderChanged {
		generation: u64,
		cwd: PathBuf,
		modified: Option<SystemTime>,
	},
	Created {
		dir: PathBuf,
		target: PathBuf,
		name: String,
		is_dir: bool,
		result: Result<(), String>,
	},
	Renamed {
		dir: PathBuf,
		from: PathBuf,
		to: PathBuf,
		name: String,
		is_dir: bool,
		result: Result<(), String>,
	},
	TransferReady {
		sources: Vec<PathBuf>,
		dest: PathBuf,
		cut: bool,
		taken: Vec<PathBuf>,
	},
	OpenWith {
		generation: u64,
		path: PathBuf,
		kind: String,
		all: Vec<Program>,
	},
}

struct Message {
	text: String,
	at: Instant,
	/// What it tells of can be undone.
	undo: bool,
}

/// The shortest time between two frames, as there is no vsync to wait for.
const FRAME: Duration = Duration::from_millis(6);
/// How often an open folder is looked at for changes made elsewhere.
const LOOK: Duration = Duration::from_secs(2);
/// How long a message stays.
const SAY: Duration = Duration::from_secs(5);
/// How long a folder may take before the window says it is not answering.
pub const STALL: Duration = Duration::from_secs(3);
/// Small cap for create, rename and clash checks so stuck mounts cannot pile up threads.
const MAX_OPS_WORKERS: usize = 4;
/// Small cap for Open with lookups (`xdg-mime` can hang on a dead mount).
const MAX_OPEN_WITH_WORKERS: usize = 2;

pub struct TorenYaziApp {
	pub ctx: egui::Context,
	rt: Option<Runtime>,
	pub theme: Theme,
	pub thumbs: Thumbs,
	pub tabs: Vec<TabState>,
	pub active_tab: usize,
	pub settings: Settings,
	pub focus_filter: bool,
	pub editing_path: bool,
	pub path_input: String,
	pub focus_path_input: bool,
	pub modal: Option<ModalKind>,
	/// The dialog has just opened.
	pub modal_new: bool,
	pub modal_at: Instant,
	/// Questions that came up while another one was open.
	waiting: Vec<ModalKind>,
	pub clipboard: Option<Clipboard>,
	message: Option<Message>,
	pub jobs: Vec<Job>,
	/// How to take back what was done, the last at the end.
	pub undos: Vec<Vec<Step>>,
	pub tx: mpsc::Sender<Event>,
	events: mpsc::Receiver<Event>,
	/// What the search was last begun for, and when to begin the next.
	searched: (String, bool),
	search_at: Option<Instant>,
	pasted: bool,
	closing: Option<Instant>,
	pub away: Away,
	pub bookmarks: Vec<PathBuf>,
	pub bookmarks_edited: bool,
	pub drives: Vec<Drive>,
	/// What is being dragged: the entry under the pointer, and all that goes with it.
	pub dragging: Option<(FileEntry, Vec<PathBuf>)>,
	/// Tiles beside each other in the grid, for the arrow keys.
	pub grid_cols: usize,

	pub(crate) dir_reader: DirReader,
	pub(crate) stall_after: Duration,
	dir_limiter: Arc<Mutex<DirLimiter>>,
	dir_tx: mpsc::Sender<DirLoadResult>,
	dir_rx: mpsc::Receiver<DirLoadResult>,
	/// The number of the last request; older answers are not looked at.
	dir_gen: Arc<AtomicU64>,
	dir_loaded_gen: u64,
	folder_changed: Option<SystemTime>,
	looked: Instant,
	/// Independent worker caps per place: one hung mount in one place never stops the others.
	stat_active: Arc<AtomicUsize>,
	search_active: Arc<AtomicUsize>,
	prev_active: Arc<AtomicUsize>,
	ops_active: Arc<AtomicUsize>,
	open_with_active: Arc<AtomicUsize>,
	open_with_gen: u64,
	pending_ops: usize,

	prev_tx: mpsc::Sender<PreviewResult>,
	prev_rx: mpsc::Receiver<PreviewResult>,
	prev_gen: u64,
	last_preview_path: Option<PathBuf>,
	pub preview_kind: PreviewKind,
	pub preview_texture: Option<TextureHandle>,
	last_frame: Instant,
	/// The view and entry the list last scrolled to.
	scrolled_to: Option<(ViewMode, PathBuf)>,
}

impl Drop for TorenYaziApp {
	fn drop(&mut self) {
		// Closing the window must not wait for a worker stuck on a dead mount.
		if let Some(rt) = self.rt.take() {
			rt.shutdown_background();
		}
	}
}

impl TorenYaziApp {
	pub fn new(ctx: &egui::Context, start_dir: PathBuf) -> Self {
		let theme = Theme::read();
		theme::fonts(ctx);
		theme.apply(ctx);
		let (dir_tx, dir_rx) = mpsc::channel();
		let (prev_tx, prev_rx) = mpsc::channel();
		let (tx, events) = mpsc::channel();
		let bookmarks = settings::load_bookmarks();
		if bookmarks.is_empty() {
			settings::find_default_bookmarks(tx.clone(), ctx.clone());
		}
		drives::watch(tx.clone(), ctx.clone());
		let mut app = Self {
			ctx: ctx.clone(),
			rt: Some(Runtime::new().expect("tokio runtime")),
			theme,
			thumbs: Thumbs::new(ctx),
			path_input: start_dir.to_string_lossy().into_owned(),
			tabs: vec![TabState::new(start_dir)],
			active_tab: 0,
			settings: Settings::load(),
			focus_filter: false,
			editing_path: false,
			focus_path_input: false,
			modal: None,
			modal_new: false,
			modal_at: Instant::now(),
			waiting: Vec::new(),
			clipboard: None,
			message: None,
			jobs: Vec::new(),
			undos: Vec::new(),
			tx,
			events,
			searched: Default::default(),
			search_at: None,
			pasted: false,
			closing: None,
			away: Away::default(),
			bookmarks,
			bookmarks_edited: false,
			drives: Vec::new(),
			dragging: None,
			grid_cols: 1,
			dir_reader: Arc::new(read_dir_entries),
			stall_after: STALL,
			dir_limiter: Arc::default(),
			dir_tx,
			dir_rx,
			dir_gen: Arc::default(),
			dir_loaded_gen: 0,
			folder_changed: None,
			looked: Instant::now(),
			stat_active: Arc::default(),
			search_active: Arc::default(),
			prev_active: Arc::default(),
			ops_active: Arc::default(),
			open_with_active: Arc::default(),
			open_with_gen: 0,
			pending_ops: 0,
			prev_tx,
			prev_rx,
			prev_gen: 0,
			last_preview_path: None,
			preview_kind: PreviewKind::Empty,
			preview_texture: None,
			last_frame: Instant::now(),
			scrolled_to: None,
		};
		app.reload();
		app
	}

	pub fn tab(&self) -> &TabState {
		&self.tabs[self.active_tab]
	}

	pub fn tab_mut(&mut self) -> &mut TabState {
		&mut self.tabs[self.active_tab]
	}

	pub fn is_in_trash(&self) -> bool {
		self.tab().cwd == trash_files_dir()
	}

	pub fn say(&mut self, text: impl Into<String>) {
		self.message = Some(Message { text: text.into(), at: Instant::now(), undo: false });
	}

	/// What to say, and whether it can be undone.
	pub fn message(&self) -> Option<(&str, bool)> {
		self.message.as_ref().map(|m| (m.text.as_str(), m.undo && !self.undos.is_empty()))
	}

	/// Asks when the question that is open now has been answered. One that takes its place
	/// would get the click that was meant for the other.
	pub fn ask_later(&mut self, modal: ModalKind) {
		self.waiting.push(modal);
	}

	pub fn ask(&mut self, modal: ModalKind) {
		self.modal_at = Instant::now();
		self.modal = Some(modal);
		self.modal_new = true;
	}

	pub fn start(&mut self, work: Work) {
		self.tab_mut().selected.clear();
		self.jobs.push(work.start(&self.ctx));
	}

	fn poll_jobs(&mut self) {
		let mut done = Vec::new();
		self.jobs.retain(|job| match job.result.try_recv() {
			Ok(out) => {
				done.push(out);
				false
			}
			Err(mpsc::TryRecvError::Empty) => true,
			Err(mpsc::TryRecvError::Disconnected) => false,
		});
		if done.is_empty() {
			if !self.jobs.is_empty() {
				self.ctx.request_repaint_after(Duration::from_millis(120));
			}
			return;
		}
		for out in done {
			if !out.said.is_empty() {
				let undo = !out.undo.is_empty();
				self.message = Some(Message { text: out.said, at: Instant::now(), undo });
			}
			if !out.undo.is_empty() {
				self.undos.push(out.undo);
				if self.undos.len() > 30 {
					self.undos.remove(0);
				}
			}
			if let Some(kept) = out.kept {
				self.ask_later(ModalKind::TrashFailed { targets: kept.kept, reason: kept.reason });
			}
			let tab = self.tab_mut();
			if out.show.as_ref().and_then(|p| p.parent()) == Some(tab.cwd.as_path()) {
				tab.pending_select = out.show;
			}
		}
		self.reload();
	}

	fn hear(&mut self) {
		while let Ok(event) = self.events.try_recv() {
			match event {
				Event::Drives(drives) => self.drives = drives,
				Event::Open(place) => self.navigate_to(place, None),
				Event::Say(text) => self.say(text),
				Event::Bookmarks(list) => {
					if !self.bookmarks_edited && self.bookmarks.is_empty() {
						self.bookmarks = list;
					}
				}
				Event::FolderChanged { generation, cwd, modified } => {
					if generation == self.dir_gen.load(Relaxed)
						&& self.tab().cwd == cwd
						&& self.tab().loaded
						&& !self.tab().deep
						&& modified != self.folder_changed
					{
						self.reload();
					}
				}
				Event::Created { dir, target, name, is_dir, result } => {
					self.pending_ops = self.pending_ops.saturating_sub(1);
					match result {
						Ok(()) => {
							self.undos.push(vec![Step::Remove(target.clone())]);
							if self.tab().cwd == dir {
								self.tab_mut().pending_select = Some(target);
								self.reload();
							}
						}
						Err(e) => {
							self.say(e);
							if self.tab().cwd == dir && self.modal.is_none() {
								self.ask(ModalKind::NewEntry { name, is_dir });
							}
						}
					}
				}
				Event::Renamed { dir, from, to, name, is_dir, result } => {
					self.pending_ops = self.pending_ops.saturating_sub(1);
					match result {
						Ok(()) => {
							if to != from {
								self.undos.push(vec![Step::Back { from: to.clone(), to: from }]);
							}
							if self.tab().cwd == dir {
								self.tab_mut().pending_select = Some(to);
								self.reload();
							}
						}
						Err(e) => {
							self.say(e);
							if self.tab().cwd == dir && self.modal.is_none() {
								self.ask(ModalKind::Rename { target: from, name, is_dir });
							}
						}
					}
				}
				Event::TransferReady { sources, dest, cut, taken } => {
					self.pending_ops = self.pending_ops.saturating_sub(1);
					if taken.is_empty() {
						self.transfer_with(sources, dest, cut, None);
					} else if self.modal.is_none() {
						self.ask(ModalKind::Clash { sources, dest, cut, taken });
					} else {
						self.ask_later(ModalKind::Clash { sources, dest, cut, taken });
					}
				}
				Event::OpenWith { generation, path, kind, all } => {
					self.pending_ops = self.pending_ops.saturating_sub(1);
					if generation == self.open_with_gen {
						if let Some(ModalKind::OpenWith { path: cur, kind: cur_kind, all: cur_all, .. }) =
							&mut self.modal
						{
							if *cur == path {
								*cur_kind = kind;
								*cur_all = all;
							}
						}
					}
				}
			}
		}
	}

	/// Closing the window would break off a copy: that takes a second try.
	fn stay_for_work(&mut self) {
		if self.jobs.is_empty() || !self.ctx.input(|i| i.viewport().close_requested()) {
			return;
		}
		if self.closing.is_some_and(|at| at.elapsed() < Duration::from_secs(6)) {
			// it takes away what is half done
			for job in &self.jobs {
				job.progress.stop.store(true, Relaxed);
			}
			for job in &self.jobs {
				let _ = job.result.recv_timeout(Duration::from_secs(3));
			}
		} else {
			self.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
			self.closing = Some(Instant::now());
			self.say("Still working. Close again to stop it");
		}
	}

	pub fn undo(&mut self) {
		match self.undos.pop() {
			Some(steps) => self.start(Work::Undo(steps)),
			None => self.say("There is nothing to undo"),
		}
	}

	pub fn delete_items(&mut self, targets: Vec<PathBuf>) {
		self.start(Work::Delete(targets));
	}

	/// Move items to the trash; ask what to do with any the trash refused.
	pub fn trash_items(&mut self, targets: Vec<PathBuf>) {
		// a second time would lose where they were
		if self.is_in_trash() {
			return self.say("This is in the trash already");
		}
		self.start(Work::Trash(targets));
	}

	/// To the trash, or for good when it is the trash that is open; asks first.
	pub fn remove(&mut self, targets: Vec<PathBuf>) {
		if targets.is_empty() {
			return;
		}
		if self.settings.dont_ask_trash && !self.is_in_trash() {
			self.trash_items(targets);
		} else {
			self.ask(ModalKind::ConfirmDelete { targets });
		}
	}

	pub fn take(&mut self, cut: bool, paths: Vec<PathBuf>) {
		if paths.is_empty() {
			return;
		}
		self.say(format!("{} {}", if cut { "Cut" } else { "Copied" }, things(&paths)));
		let all = Clipboard { cut, paths };
		clipboard::offer(&all);
		self.clipboard = Some(all);
	}

	/// Another program may have copied files since.
	pub fn look_at_clipboard(&mut self) {
		if let Some(now) = clipboard::read() {
			self.clipboard = now;
		}
	}

	pub fn paste(&mut self) {
		self.look_at_clipboard();
		match self.clipboard.clone() {
			Some(cb) => self.transfer(cb.paths, self.tab().cwd.clone(), cb.cut),
			None => self.say("There are no files to paste"),
		}
	}

	/// Copies or moves; asks first when a name is taken.
	pub fn transfer(&mut self, sources: Vec<PathBuf>, dest: PathBuf, cut: bool) {
		// without a record it could not be restored
		if dest == trash_files_dir() {
			return self.say("Use Delete to move things to the trash");
		}
		let Some(slot) = acquire_worker(&self.ops_active, MAX_OPS_WORKERS) else {
			return self.say("Still waiting for an earlier change");
		};
		self.pending_ops += 1;
		let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
		std::thread::spawn(move || {
			let taken = clashes(&sources, &dest);
			let _ = tx.send(Event::TransferReady { sources, dest, cut, taken });
			drop(slot);
			ctx.request_repaint();
		});
	}

	pub fn create_entry(&mut self, dir: PathBuf, target: PathBuf, name: String, is_dir: bool) {
		let Some(slot) = acquire_worker(&self.ops_active, MAX_OPS_WORKERS) else {
			return self.say("Still waiting for an earlier change");
		};
		self.pending_ops += 1;
		let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
		std::thread::spawn(move || {
			let result = create(&target, is_dir);
			let _ = tx.send(Event::Created { dir, target, name, is_dir, result });
			drop(slot);
			ctx.request_repaint();
		});
	}

	pub fn rename_entry(
		&mut self,
		dir: PathBuf,
		from: PathBuf,
		to: PathBuf,
		name: String,
		is_dir: bool,
	) {
		let Some(slot) = acquire_worker(&self.ops_active, MAX_OPS_WORKERS) else {
			return self.say("Still waiting for an earlier change");
		};
		self.pending_ops += 1;
		let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
		std::thread::spawn(move || {
			let result = rename(&from, &to);
			let _ = tx.send(Event::Renamed { dir, from, to, name, is_dir, result });
			drop(slot);
			ctx.request_repaint();
		});
	}

	pub fn transfer_with(
		&mut self,
		sources: Vec<PathBuf>,
		dest: PathBuf,
		cut: bool,
		clash: Option<Clash>,
	) {
		// what was cut can be pasted once
		if cut && self.clipboard.as_ref().is_some_and(|c| c.cut && c.paths == sources) {
			self.clipboard = None;
			clipboard::clear();
		}
		self.start(Work::Transfer { sources, dest, cut, clash });
	}

	pub fn move_into(&mut self, paths: &[PathBuf], dir: &Path) {
		self.transfer(paths.to_vec(), dir.to_path_buf(), true);
	}

	pub fn open_with(&mut self, path: PathBuf) {
		self.open_with_gen += 1;
		let generation = self.open_with_gen;
		self.ask(ModalKind::OpenWith {
			path: path.clone(),
			kind: String::new(),
			all: Vec::new(),
			filter: String::new(),
			always: false,
		});
		let Some(slot) = acquire_worker(&self.open_with_active, MAX_OPEN_WITH_WORKERS) else {
			return self.say("Still checking an earlier file");
		};
		self.pending_ops += 1;
		let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
		std::thread::spawn(move || {
			let kind = open_with::kind_of(&path);
			let all = open_with::programs(&kind);
			let _ = tx.send(Event::OpenWith { generation, path, kind, all });
			drop(slot);
			ctx.request_repaint();
		});
	}

	/// A search in all folders begins when the person stops typing.
	fn search_when_typed(&mut self) {
		let now = (self.tab().filter.trim().to_string(), self.tab().deep);
		if now != self.searched {
			if now.1 || self.searched.1 {
				self.search_at = Some(Instant::now() + Duration::from_millis(200));
			}
			self.searched = now;
		}
		if let Some(at) = self.search_at {
			let left = at.saturating_duration_since(Instant::now());
			if left.is_zero() {
				self.search_at = None;
				self.reload();
			} else {
				self.ctx.request_repaint_after(left);
			}
		}
	}

	pub fn change(&mut self, with: impl FnOnce(&mut Settings)) {
		let before = self.settings;
		with(&mut self.settings);
		if self.settings == before {
			return;
		}
		self.settings.save();
		self.last_preview_path = None;
		let s = self.settings;
		if (s.hidden, s.sort, s.reverse) != (before.hidden, before.sort, before.reverse) {
			self.reload();
		}
	}

	pub fn reload(&mut self) {
		let number = self.dir_gen.fetch_add(1, Relaxed) + 1;
		self.looked = Instant::now();
		let tab = &mut self.tabs[self.active_tab];
		if !tab.loaded && tab.load_started.is_none() {
			tab.load_started = Some(Instant::now());
		}
		let cwd = tab.cwd.clone();
		let s = self.settings;
		let rt = self.rt.as_ref().expect("runtime");
		if tab.deep && !tab.filter.trim().is_empty() {
			tab.pending_nav = None;
			tab.loaded = false;
			tab.entries = Arc::default();
			spawn_search(
				rt,
				&self.search_active,
				self.dir_reader.clone(),
				self.dir_tx.clone(),
				number,
				self.dir_gen.clone(),
				cwd,
				tab.filter.trim().to_string(),
				s.hidden,
				s.sort,
				s.reverse,
				self.ctx.clone(),
			);
			return;
		}
		if let Some(pending) = &mut tab.pending_nav {
			pending.generation = number;
		}
		let (tx, ctx) = (self.dir_tx.clone(), self.ctx.clone());
		spawn_dir_load(
			rt,
			self.dir_limiter.clone(),
			self.dir_reader.clone(),
			self.dir_gen.clone(),
			tx,
			number,
			cwd,
			s.hidden,
			s.sort,
			s.reverse,
			ctx,
		);
	}

	/// Shows what another program did in this folder, such as a download.
	fn look_for_changes(&mut self) {
		if !self.ctx.input(|i| i.focused) || self.tab().deep || !self.tab().loaded {
			return;
		}
		if self.looked.elapsed() >= LOOK {
			self.looked = Instant::now();
			// At most one outstanding stat check: a dead mount must never spawn more threads.
			if let Some(slot) = acquire_worker(&self.stat_active, 1) {
				let generation = self.dir_gen.load(Relaxed);
				let cwd = self.tab().cwd.clone();
				let expected = self.folder_changed;
				let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
				self.rt.as_ref().expect("runtime").spawn_blocking(move || {
					let modified = fs::metadata(&cwd).and_then(|m| m.modified()).ok();
					if modified != expected {
						let _ = tx.send(Event::FolderChanged { generation, cwd, modified });
						drop(slot);
						ctx.request_repaint();
					}
				});
			}
		}
		self.ctx.request_repaint_after(LOOK);
	}

	pub fn navigate_to(&mut self, dir: PathBuf, select_child: Option<PathBuf>) {
		let folder_changed = self.folder_changed;
		let tab = self.tab_mut();
		if !(tab.cwd == dir && tab.pending_nav.is_some()) {
			tab.pending_nav = Some(PendingNav {
				generation: 0,
				cwd: tab.cwd.clone(),
				history: tab.history.clone(),
				history_idx: tab.history_idx,
				entries: tab.entries.clone(),
				parent_entries: tab.parent_entries.clone(),
				cursor: tab.cursor,
				anchor: tab.anchor,
				selected: tab.selected.clone(),
				filter: tab.filter.clone(),
				deep: tab.deep,
				load_error: tab.load_error.clone(),
				loaded: tab.loaded,
				pending_select: tab.pending_select.clone(),
				load_started: tab.load_started,
				folder_changed,
			});
		}
		if tab.cwd != dir {
			tab.history.truncate(tab.history_idx + 1);
			tab.history.push(dir.clone());
			tab.history_idx = tab.history.len() - 1;
		}
		tab.pending_select = select_child;
		self.show(dir);
	}

	fn show(&mut self, dir: PathBuf) {
		self.editing_path = false;
		self.path_input = dir.to_string_lossy().into_owned();
		let started =
			(self.tab().cwd == dir && !self.tab().loaded).then(|| self.tab().load_started).flatten();
		self.tab_mut().enter(dir);
		if let Some(at) = started {
			self.tab_mut().load_started = Some(at);
		}
		self.thumbs.new_folder();
		// a look at the folder before, that is not answered, must not stop the next ones
		self.stat_active = Arc::default();
		self.reload();
	}

	pub fn go_parent(&mut self) {
		let cur = self.tab().cwd.clone();
		if let Some(parent) = cur.parent().map(Path::to_path_buf) {
			self.navigate_to(parent, Some(cur));
		}
	}

	/// One step through the folders seen before: back, or forward again.
	pub fn step(&mut self, forward: bool) {
		let tab = self.tab_mut();
		let to = if forward { tab.history_idx + 1 } else { tab.history_idx.wrapping_sub(1) };
		let Some(dir) = tab.history.get(to).cloned() else { return };
		tab.history_idx = to;
		tab.pending_nav = None;
		self.show(dir);
	}

	pub fn open_tab(&mut self, dir: PathBuf) {
		self.tabs.push(TabState::new(dir));
		self.go_tab(self.tabs.len() - 1);
	}

	pub fn close_tab(&mut self, idx: usize) {
		if self.tabs.len() > 1 && idx < self.tabs.len() {
			self.tabs.remove(idx);
			let now = if idx < self.active_tab { self.active_tab - 1 } else { self.active_tab };
			self.go_tab(now.min(self.tabs.len() - 1));
		}
	}

	pub fn go_tab(&mut self, idx: usize) {
		self.active_tab = idx;
		self.editing_path = false;
		self.thumbs.new_folder();
		// a look at the folder before, that is not answered, must not stop the next ones
		self.stat_active = Arc::default();
		self.reload();
	}

	pub fn edit_path(&mut self) {
		self.path_input = self.tab().cwd.to_string_lossy().into_owned();
		self.editing_path = true;
		self.focus_path_input = true;
	}

	pub fn activate_current(&mut self) {
		let Some(entry) = self.tab().current_entry().cloned() else {
			return;
		};
		if entry.is_dir {
			self.navigate_to(entry.path, None);
		} else {
			open_with_system(&entry.path);
		}
	}

	/// The selected entries in the order they are shown, or else the current one. Not
	/// those that a search hides.
	pub fn target_paths(&self) -> Vec<PathBuf> {
		let tab = self.tab();
		let chosen: Vec<PathBuf> = tab.chosen().map(|e| e.path.clone()).collect();
		if !chosen.is_empty() {
			return chosen;
		}
		tab.current_entry().map(|e| vec![e.path.clone()]).unwrap_or_default()
	}

	/// What a command on this entry is for: the selection when it is part of it.
	pub fn targets_of(&self, entry: &FileEntry) -> Vec<PathBuf> {
		if self.tab().selected.contains(&entry.path) {
			self.target_paths()
		} else {
			vec![entry.path.clone()]
		}
	}

	/// A click: alone, with Ctrl to add or take away, with Shift up to here.
	pub fn click(&mut self, idx: usize, modifiers: Modifiers) {
		self.tab_mut().click(idx, modifiers);
	}

	/// Whether the list has to scroll to the current entry: only when that is
	/// another one than before. Every scroll asks for a new frame, so scrolling
	/// in each frame would redraw the window for ever.
	pub fn cursor_moved(&mut self) -> bool {
		let now = self.tab().current_entry().map(|e| (self.settings.view, e.path.clone()));
		let moved = now != self.scrolled_to;
		self.scrolled_to = now;
		moved
	}

	fn request_preview_if_needed(&mut self) {
		if !self.settings.preview && self.settings.view != ViewMode::Columns {
			return;
		}
		let target = self.tab().current_entry().map(|e| e.path.clone());
		if target == self.last_preview_path {
			return;
		}
		self.preview_texture = None;
		self.preview_kind = PreviewKind::Empty;
		self.prev_gen += 1;
		let Some(path) = target.clone() else {
			self.last_preview_path = None;
			return;
		};
		let started = spawn_preview(
			self.rt.as_ref().expect("runtime"),
			&self.prev_active,
			self.dir_reader.clone(),
			self.prev_tx.clone(),
			self.prev_gen,
			path,
			self.settings.hidden,
			self.theme.dark,
			self.ctx.clone(),
		);
		if started {
			self.last_preview_path = target;
		}
	}

	fn poll_workers(&mut self) {
		while let Ok(res) = self.dir_rx.try_recv() {
			if res.generation != self.dir_gen.load(Relaxed) {
				continue;
			}
			self.dir_loaded_gen = res.generation;
			if res.error.is_some()
				&& self.tab().pending_nav.as_ref().is_some_and(|p| p.generation == res.generation)
			{
				let failed = self.tab().cwd.clone();
				let origin = self.tab_mut().pending_nav.take().expect("checked");
				let tab = self.tab_mut();
				tab.cwd = origin.cwd;
				tab.history = origin.history;
				tab.history_idx = origin.history_idx;
				tab.entries = origin.entries;
				tab.parent_entries = origin.parent_entries;
				tab.cursor = origin.cursor;
				tab.anchor = origin.anchor;
				tab.selected = origin.selected;
				tab.filter = origin.filter;
				tab.deep = origin.deep;
				tab.load_error = origin.load_error;
				tab.loaded = origin.loaded;
				tab.pending_select = origin.pending_select;
				tab.load_started = origin.load_started;
				let need_reload = !tab.loaded && tab.cwd != failed;
				if !tab.loaded && tab.cwd == failed {
					tab.load_error = res.error;
					tab.loaded = true;
					tab.load_started = None;
				}
				self.folder_changed = origin.folder_changed;
				self.editing_path = false;
				self.path_input = self.tab().cwd.to_string_lossy().into_owned();
				self.last_preview_path = None;
				self.say(format!("“{}” cannot be opened", name_of(&failed)));
				if need_reload {
					self.reload();
				}
				continue;
			}
			let tab = self.tab_mut();
			let current = tab.current_entry().map(|e| e.path.clone());
			let deep = tab.deep;
			tab.pending_nav = None;
			tab.entries = res.entries;
			if !deep {
				tab.parent_entries = res.parent_entries;
			}
			tab.load_error = res.error;
			tab.loaded = true;
			tab.load_started = None;
			let there: HashSet<&PathBuf> = tab.entries.iter().map(|e| &e.path).collect();
			tab.selected.retain(|p| there.contains(p));
			// The same one stays the current one when others came before it: a key would
			// be for another file than the one that was chosen
			if let Some(target) = tab.pending_select.take().or(current) {
				let shown = tab.filtered_indices();
				if let Some(pos) = shown.iter().position(|&i| tab.entries[i].path == target) {
					if pos != tab.cursor {
						tab.anchor = pos;
					}
					tab.cursor = pos;
				}
			}
			tab.cursor = tab.cursor.min(tab.filtered_indices().len().saturating_sub(1));
			if !deep {
				self.folder_changed = res.modified;
			}
			self.last_preview_path = None;
		}

		while let Ok(res) = self.prev_rx.try_recv() {
			if res.generation != self.prev_gen {
				continue;
			}
			if let PreviewKind::Image { size, rgba, .. } = &res.kind {
				let img = PreviewKind::into_color_image(*size, rgba);
				self.preview_texture =
					Some(self.ctx.load_texture("preview", img, egui::TextureOptions::LINEAR));
			}
			self.preview_kind = res.kind;
		}
	}

	fn handle_keys(&mut self) {
		if self.modal.is_some() || self.ctx.wants_keyboard_input() {
			return;
		}
		let shown = self.tab().filtered_indices().len();
		let ctx = self.ctx.clone();
		let pressed = |k: Key| ctx.input(|i| i.key_pressed(k));
		let m = ctx.input(|i| i.modifiers);
		// egui turns Ctrl+C, X and V into events of their own
		let (copy, cut, paste) = ctx.input(|i| {
			let has = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
			(
				has(|e| matches!(e, egui::Event::Copy)),
				has(|e| matches!(e, egui::Event::Cut)),
				has(|e| matches!(e, egui::Event::Paste(_))),
			)
		});
		// It says nothing at all when there are files but no text: then the key that
		// is let go of tells
		let let_go = ctx.input(|i| i.modifiers.ctrl && i.key_released(Key::V));
		let paste = paste || (let_go && !std::mem::take(&mut self.pasted));
		if paste && !let_go {
			self.pasted = true;
		}
		if copy || (m.ctrl && pressed(Key::C)) {
			return self.take(false, self.target_paths());
		}
		if cut || (m.ctrl && pressed(Key::X)) {
			return self.take(true, self.target_paths());
		}
		if paste {
			return self.paste();
		}
		if m.ctrl {
			if pressed(Key::L) {
				if self.editing_path { self.editing_path = false } else { self.edit_path() }
			} else if pressed(Key::T) {
				self.open_tab(self.tab().cwd.clone());
			} else if pressed(Key::W) {
				self.close_tab(self.active_tab);
			} else if pressed(Key::Tab) {
				let n = self.tabs.len();
				let to = if m.shift { self.active_tab + n - 1 } else { self.active_tab + 1 };
				self.go_tab(to % n);
			} else if pressed(Key::F) {
				self.focus_filter = true;
				self.tab_mut().deep = m.shift;
			} else if pressed(Key::Z) {
				self.undo();
			} else if pressed(Key::H) {
				self.change(|s| s.hidden = !s.hidden);
			} else if pressed(Key::R) {
				self.reload();
			} else if pressed(Key::A) {
				let tab = self.tab_mut();
				let all = tab.filtered_indices().into_iter().map(|i| tab.entries[i].path.clone());
				tab.selected = all.collect();
			}
			return;
		}
		if m.alt {
			if pressed(Key::ArrowLeft) {
				self.step(false);
			} else if pressed(Key::ArrowRight) {
				self.step(true);
			} else if pressed(Key::ArrowUp) {
				self.go_parent();
			}
			return;
		}

		// In the grid the arrows go where they point; else left is up and right opens
		let grid = self.settings.view == ViewMode::Grid;
		let row = if grid { self.grid_cols.max(1) } else { 1 };
		let cursor = self.tab().cursor;
		let last = shown.saturating_sub(1);
		let mut to = cursor;
		if pressed(Key::ArrowDown) || pressed(Key::J) {
			to = if cursor + row <= last { cursor + row } else { cursor };
		}
		if pressed(Key::ArrowUp) || pressed(Key::K) {
			to = cursor.checked_sub(row).unwrap_or(cursor);
		}
		if pressed(Key::PageDown) {
			to = (cursor + row * 8).min(last);
		}
		if pressed(Key::PageUp) {
			to = cursor.saturating_sub(row * 8);
		}
		if pressed(Key::Home) || (pressed(Key::G) && !m.shift) {
			to = 0;
		}
		if pressed(Key::End) || (pressed(Key::G) && m.shift) {
			to = last;
		}
		if grid && pressed(Key::ArrowRight) {
			to = (cursor + 1).min(last);
		}
		if grid && pressed(Key::ArrowLeft) {
			to = cursor.saturating_sub(1);
		}
		if to != cursor {
			if m.shift && !pressed(Key::G) {
				return self.click(to, Modifiers::SHIFT);
			}
			let tab = self.tab_mut();
			tab.cursor = to;
			tab.anchor = to;
			return;
		}

		if pressed(Key::Backspace) || pressed(Key::H) || (!grid && pressed(Key::ArrowLeft)) {
			self.go_parent();
		} else if pressed(Key::Enter) || pressed(Key::L) || (!grid && pressed(Key::ArrowRight)) {
			self.activate_current();
		} else if pressed(Key::Space) {
			let tab = self.tab_mut();
			if let Some(path) = tab.current_entry().map(|e| e.path.clone()) {
				if !tab.selected.remove(&path) {
					tab.selected.insert(path);
				}
				tab.cursor = (tab.cursor + 1).min(last);
			}
		} else if pressed(Key::Y) {
			self.take(false, self.target_paths());
		} else if pressed(Key::X) {
			self.take(true, self.target_paths());
		} else if pressed(Key::P) {
			self.paste();
		} else if pressed(Key::D) || pressed(Key::Delete) {
			self.remove(self.target_paths());
		} else if pressed(Key::R) || pressed(Key::F2) {
			if self.is_in_trash() {
				// its record would not find it any more
				self.say("Restore it first, to give it another name");
			} else if let Some(e) = self.tab().current_entry().cloned() {
				self.ask(ModalKind::Rename { target: e.path, name: e.name, is_dir: e.is_dir });
			}
		} else if pressed(Key::A) && !self.is_in_trash() {
			self.ask(ModalKind::NewEntry { name: String::new(), is_dir: m.shift });
		} else if pressed(Key::Slash) {
			self.focus_filter = true;
		} else if pressed(Key::Period) {
			self.change(|s| s.hidden = !s.hidden);
		} else if pressed(Key::F3) {
			self.change(|s| s.preview = !s.preview);
		} else if pressed(Key::F5) {
			self.reload();
		} else if pressed(Key::Escape) {
			let tab = self.tab_mut();
			tab.selected.clear();
			tab.filter.clear();
			tab.deep = false;
		}
	}
}

impl TabState {
	fn click(&mut self, idx: usize, modifiers: Modifiers) {
		let shown = self.filtered_indices();
		let path = |i: usize| shown.get(i).map(|&n| self.entries[n].path.clone());
		if modifiers.command {
			// the one that was chosen with a plain click is part of it
			let first = (self.selected.is_empty() && self.cursor != idx).then(|| path(self.cursor));
			let this = path(idx);
			self.selected.extend(first.flatten());
			if let Some(p) = this {
				if !self.selected.remove(&p) {
					self.selected.insert(p);
				}
			}
			self.anchor = idx;
		} else if modifiers.shift {
			let (from, to) = (self.anchor.min(idx), self.anchor.max(idx));
			self.selected = (from..=to).filter_map(path).collect();
		} else {
			self.selected.clear();
			self.anchor = idx;
		}
		self.cursor = idx;
	}
}

impl eframe::App for TorenYaziApp {
	fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
		std::thread::sleep(FRAME.saturating_sub(self.last_frame.elapsed()));
		self.last_frame = Instant::now();
		self.frame(ctx);
	}
}

impl TorenYaziApp {
	#[cfg(test)]
	pub fn is_busy(&self) -> bool {
		self.dir_loaded_gen != self.dir_gen.load(Relaxed)
			|| self.pending_ops > 0
			|| self.stat_active.load(Relaxed) > 0
	}

	#[cfg(test)]
	pub fn dir_workers_in_flight(&self) -> usize {
		self.dir_limiter.lock().map(|s| s.in_flight()).unwrap_or(0)
	}

	#[cfg(test)]
	pub fn set_stat_check_stuck(&mut self) {
		self.stat_active.store(1, Relaxed);
		self.looked = Instant::now() - LOOK * 2;
	}

	#[cfg(test)]
	pub fn stat_checks_in_flight(&self) -> usize {
		self.stat_active.load(Relaxed)
	}

	pub fn frame(&mut self, ctx: &egui::Context) {
		self.poll_workers();
		self.poll_jobs();
		self.hear();
		self.stay_for_work();
		self.away.look(ctx.input(|i| i.focused));
		self.thumbs.collect(ctx);
		self.look_for_changes();
		self.handle_keys();
		self.request_preview_if_needed();

		if self.modal.is_none() && !self.waiting.is_empty() {
			let next = self.waiting.remove(0);
			self.ask(next);
		}
		self.draw(ctx);
		self.draw_dialog(ctx);
		if self.modal.is_none() && !self.waiting.is_empty() {
			ctx.request_repaint();
		}
		self.search_when_typed();

		// Let go somewhere that takes nothing
		if self.dragging.is_some() && ctx.input(|i| i.pointer.any_released()) {
			self.dragging = None;
		}
		if let Some(message) = &self.message {
			let stay = if message.undo { SAY * 2 } else { SAY };
			let left = stay.saturating_sub(message.at.elapsed());
			if left.is_zero() {
				self.message = None;
			}
			ctx.request_repaint_after(left);
		}
	}
}

/// "“notes.md”", or "3 items".
pub fn things(paths: &[PathBuf]) -> String {
	match paths {
		[one] => format!("“{}”", name_of(one)),
		many => format!("{} items", many.len()),
	}
}

pub fn name_of(path: &Path) -> String {
	path.file_name().map_or_else(|| "System".to_string(), |s| s.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::fs_worker::{SortBy, read_dir_entries};

	#[test]
	fn what_a_search_hides_is_not_chosen() {
		let base = std::env::temp_dir().join(format!("toren_files_chosen_{}", std::process::id()));
		fs::create_dir_all(&base).unwrap();
		for n in ["apple", "pear"] {
			fs::write(base.join(n), "").unwrap();
		}
		let mut tab = TabState::new(base.clone());
		tab.entries = Arc::new(read_dir_entries(&base, false, SortBy::Name, false).unwrap());
		tab.selected = tab.entries.iter().map(|e| e.path.clone()).collect();
		assert_eq!(tab.chosen().count(), 2);
		tab.filter = "pear".into();
		assert_eq!(tab.chosen().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["pear"]);
		fs::remove_dir_all(&base).unwrap();
	}

	#[test]
	fn clicks_select_as_everywhere_else() {
		let base = std::env::temp_dir().join(format!("toren_files_clicks_{}", std::process::id()));
		fs::create_dir_all(&base).unwrap();
		for n in ["a", "b", "c", "d", "e"] {
			fs::write(base.join(n), "").unwrap();
		}
		let mut tab = TabState::new(base.clone());
		tab.entries = Arc::new(read_dir_entries(&base, false, SortBy::Name, false).unwrap());
		let names = |t: &TabState| {
			let mut v: Vec<String> = t.selected.iter().map(|p| name_of(p)).collect();
			v.sort();
			v.concat()
		};
		tab.click(1, Modifiers::NONE);
		assert_eq!((tab.cursor, names(&tab).as_str()), (1, ""));
		tab.click(3, Modifiers::COMMAND);
		assert_eq!(names(&tab), "bd");
		tab.click(1, Modifiers::COMMAND);
		assert_eq!(names(&tab), "d");
		tab.click(2, Modifiers::NONE);
		tab.click(4, Modifiers::SHIFT);
		assert_eq!(names(&tab), "cde");
		tab.click(0, Modifiers::SHIFT);
		assert_eq!(names(&tab), "abc");
		// another folder: nothing of this one is still selected
		tab.enter(std::env::temp_dir());
		assert!(tab.selected.is_empty() && tab.current_entry().is_none());
		fs::remove_dir_all(&base).unwrap();
	}
}
