//! What Toren Files knows and does. How it looks is in view.rs and dialogs.rs.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Key, Modifiers, TextureHandle};
use tokio::runtime::Runtime;

use crate::fs_worker::{
	DirLoadResult, FileEntry, copy_or_move_items, delete_permanently, move_to_trash,
	open_with_system, spawn_dir_load, trash_files_dir,
};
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
	pub load_error: Option<String>,
	pub loaded: bool,
	pub pending_select: Option<PathBuf>,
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
			load_error: None,
			loaded: false,
			pending_select: None,
		}
	}

	/// Another folder. Nothing of the last one may stay selected: what is done to
	/// the selection would be done to files that are not on the screen.
	fn enter(&mut self, dir: PathBuf) {
		self.cwd = dir;
		self.cursor = 0;
		self.anchor = 0;
		self.filter.clear();
		self.selected.clear();
		self.entries = Arc::default();
		self.loaded = false;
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

/// The shortest time between two frames, as there is no vsync to wait for.
const FRAME: Duration = Duration::from_millis(6);
/// How often an open folder is looked at for changes made elsewhere.
const LOOK: Duration = Duration::from_secs(2);
/// How long a message stays.
const SAY: Duration = Duration::from_secs(5);

pub struct TorenYaziApp {
	pub ctx: egui::Context,
	rt: Runtime,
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
	pub clipboard: Option<Clipboard>,
	message: Option<(String, Instant)>,
	pub bookmarks: Vec<PathBuf>,
	pub drives: Vec<PathBuf>,
	/// What is being dragged: the entry under the pointer, and all that goes with it.
	pub dragging: Option<(FileEntry, Vec<PathBuf>)>,
	/// Tiles beside each other in the grid, for the arrow keys.
	pub grid_cols: usize,

	dir_tx: mpsc::Sender<DirLoadResult>,
	dir_rx: mpsc::Receiver<DirLoadResult>,
	dir_gen: u64,
	folder_changed: Option<SystemTime>,
	looked: Instant,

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

impl TorenYaziApp {
	pub fn new(ctx: &egui::Context, start_dir: PathBuf) -> Self {
		let theme = Theme::read();
		theme::fonts(ctx);
		theme.apply(ctx);
		let (dir_tx, dir_rx) = mpsc::channel();
		let (prev_tx, prev_rx) = mpsc::channel();
		let mut app = Self {
			ctx: ctx.clone(),
			rt: Runtime::new().expect("tokio runtime"),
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
			clipboard: None,
			message: None,
			bookmarks: settings::load_bookmarks(),
			drives: settings::drives(),
			dragging: None,
			grid_cols: 1,
			dir_tx,
			dir_rx,
			dir_gen: 0,
			folder_changed: None,
			looked: Instant::now(),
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
		self.message = Some((text.into(), Instant::now()));
	}

	pub fn message(&self) -> Option<&str> {
		self.message.as_ref().map(|m| m.0.as_str())
	}

	pub fn ask(&mut self, modal: ModalKind) {
		self.modal = Some(modal);
		self.modal_new = true;
	}

	pub fn delete_items(&mut self, targets: &[PathBuf]) {
		match delete_permanently(targets) {
			Ok(()) => self.say(format!("Deleted {}", things(targets))),
			Err(e) => self.say(e),
		}
		self.tab_mut().selected.clear();
		self.reload();
	}

	/// Move items to the trash; ask what to do with any the trash refused.
	pub fn trash_items(&mut self, targets: &[PathBuf]) {
		let res = move_to_trash(targets);
		self.tab_mut().selected.clear();
		self.reload();
		match res {
			Ok(()) => self.say(format!("Moved {} to the trash", things(targets))),
			Err(e) => self.ask(ModalKind::TrashFailed { targets: e.kept, reason: e.reason }),
		}
	}

	/// To the trash, or for good when it is the trash that is open; asks first.
	pub fn remove(&mut self, targets: Vec<PathBuf>) {
		if targets.is_empty() {
			return;
		}
		if self.settings.dont_ask_trash && !self.is_in_trash() {
			self.trash_items(&targets);
		} else {
			self.ask(ModalKind::ConfirmDelete { targets });
		}
	}

	pub fn take(&mut self, cut: bool, paths: Vec<PathBuf>) {
		if paths.is_empty() {
			return;
		}
		self.say(format!("{} {}", if cut { "Cut" } else { "Copied" }, things(&paths)));
		self.clipboard = Some(Clipboard { cut, paths });
	}

	pub fn paste(&mut self) {
		let Some(cb) = self.clipboard.clone() else { return };
		match copy_or_move_items(&cb.paths, &self.tab().cwd, cb.cut) {
			Ok(()) => {
				self.say(format!("{} {}", if cb.cut { "Moved" } else { "Pasted" }, things(&cb.paths)));
				if cb.cut {
					self.clipboard = None;
				}
				self.tab_mut().selected.clear();
			}
			Err(e) => self.say(e),
		}
		self.reload();
	}

	pub fn move_into(&mut self, paths: &[PathBuf], dir: &Path) {
		match copy_or_move_items(paths, dir, true) {
			Ok(()) => self.say(format!("Moved {} to “{}”", things(paths), name_of(dir))),
			Err(e) => self.say(e),
		}
		self.tab_mut().selected.clear();
		self.reload();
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
		self.dir_gen += 1;
		self.looked = Instant::now();
		let cwd = self.tab().cwd.clone();
		self.folder_changed = fs::metadata(&cwd).and_then(|m| m.modified()).ok();
		spawn_dir_load(
			&self.rt,
			self.dir_tx.clone(),
			self.dir_gen,
			cwd,
			self.settings.hidden,
			self.settings.sort,
			self.settings.reverse,
			self.ctx.clone(),
		);
	}

	/// Shows what another program did in this folder, such as a download.
	fn look_for_changes(&mut self) {
		if !self.ctx.input(|i| i.focused) {
			return;
		}
		if self.looked.elapsed() >= LOOK {
			self.looked = Instant::now();
			self.drives = settings::drives();
			let now = fs::metadata(&self.tab().cwd).and_then(|m| m.modified()).ok();
			if now != self.folder_changed {
				self.reload();
			}
		}
		self.ctx.request_repaint_after(LOOK);
	}

	pub fn navigate_to(&mut self, dir: PathBuf, select_child: Option<PathBuf>) {
		if fs::read_dir(&dir).is_err() {
			self.say(format!("“{}” cannot be opened", name_of(&dir)));
			return;
		}
		let tab = self.tab_mut();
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
		self.tab_mut().enter(dir);
		self.thumbs.new_folder();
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

	/// The selected entries in the order they are shown, or else the current one.
	pub fn target_paths(&self) -> Vec<PathBuf> {
		let tab = self.tab();
		if !tab.selected.is_empty() {
			let all = tab.entries.iter().map(|e| &e.path);
			return all.filter(|p| tab.selected.contains(*p)).cloned().collect();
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
		self.last_preview_path = target.clone();
		self.preview_texture = None;
		self.preview_kind = PreviewKind::Empty;
		let Some(path) = target else { return };
		self.prev_gen += 1;
		spawn_preview(
			&self.rt,
			self.prev_tx.clone(),
			self.prev_gen,
			path,
			self.settings.hidden,
			self.theme.dark,
			self.ctx.clone(),
		);
	}

	fn poll_workers(&mut self) {
		while let Ok(res) = self.dir_rx.try_recv() {
			if res.generation != self.dir_gen {
				continue;
			}
			let tab = self.tab_mut();
			tab.entries = res.entries;
			tab.parent_entries = res.parent_entries;
			tab.load_error = res.error;
			tab.loaded = true;
			let there: HashSet<&PathBuf> = tab.entries.iter().map(|e| &e.path).collect();
			tab.selected.retain(|p| there.contains(p));
			if let Some(target) = tab.pending_select.take() {
				if let Some(pos) = tab.entries.iter().position(|e| e.path == target) {
					tab.cursor = pos;
					tab.anchor = pos;
				}
			}
			tab.cursor = tab.cursor.min(tab.filtered_indices().len().saturating_sub(1));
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
		if copy || (m.ctrl && pressed(Key::C)) {
			return self.take(false, self.target_paths());
		}
		if cut || (m.ctrl && pressed(Key::X)) {
			return self.take(true, self.target_paths());
		}
		if paste || (m.ctrl && pressed(Key::V)) {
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
			if let Some(e) = self.tab().current_entry().cloned() {
				self.ask(ModalKind::Rename { target: e.path, name: e.name });
			}
		} else if pressed(Key::A) {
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
	pub fn frame(&mut self, ctx: &egui::Context) {
		self.poll_workers();
		self.thumbs.collect(ctx);
		self.look_for_changes();
		self.handle_keys();
		self.request_preview_if_needed();

		self.draw(ctx);
		self.draw_dialog(ctx);

		// Let go somewhere that takes nothing
		if self.dragging.is_some() && ctx.input(|i| i.pointer.any_released()) {
			self.dragging = None;
		}
		if let Some((_, at)) = &self.message {
			let left = SAY.saturating_sub(at.elapsed());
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
