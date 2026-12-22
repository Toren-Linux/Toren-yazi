use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{
	self, Align, Color32, Key, Layout, Modifiers, RichText, ScrollArea, Sense, TextureHandle,
	TextureOptions, Vec2,
};
use tokio::runtime::Runtime;

use crate::fs_worker::{
	DirLoadResult, FileEntry, SortBy, copy_or_move_items, open_in_terminal_yazi, open_with_system,
	spawn_dir_load, trash_or_delete,
};
use crate::preview::{PreviewKind, PreviewResult, spawn_preview};
use crate::theme::TorenPalette;

#[derive(Clone, Debug)]
struct TabState {
	cwd: PathBuf,
	history: Vec<PathBuf>,
	history_idx: usize,
	entries: Vec<FileEntry>,
	parent_entries: Vec<FileEntry>,
	cursor: usize,
	selected: HashSet<PathBuf>,
	filter: String,
	load_error: Option<String>,
	pending_select: Option<PathBuf>,
}

impl TabState {
	fn new(cwd: PathBuf) -> Self {
		Self {
			history: vec![cwd.clone()],
			history_idx: 0,
			cwd,
			entries: Vec::new(),
			parent_entries: Vec::new(),
			cursor: 0,
			selected: HashSet::new(),
			filter: String::new(),
			load_error: None,
			pending_select: None,
		}
	}

	fn filtered_indices(&self) -> Vec<usize> {
		if self.filter.is_empty() {
			return (0..self.entries.len()).collect();
		}
		let q = self.filter.to_lowercase();
		self.entries
			.iter()
			.enumerate()
			.filter(|(_, e)| e.name.to_lowercase().contains(&q))
			.map(|(i, _)| i)
			.collect()
	}

	fn current_entry(&self) -> Option<&FileEntry> {
		let visible = self.filtered_indices();
		visible.get(self.cursor).and_then(|&idx| self.entries.get(idx))
	}
}

#[derive(Clone, Debug)]
enum ModalKind {
	NewEntry { name: String, is_dir: bool },
	Rename { target: PathBuf, name: String },
	ConfirmDelete { targets: Vec<PathBuf> },
}

#[derive(Clone, Debug)]
struct Clipboard {
	cut: bool,
	paths: Vec<PathBuf>,
}

pub struct TorenYaziApp {
	rt: Runtime,
	palette: TorenPalette,
	tabs: Vec<TabState>,
	active_tab: usize,
	show_hidden: bool,
	sort_by: SortBy,
	sort_reverse: bool,
	focus_filter: bool,
	modal: Option<ModalKind>,
	clipboard: Option<Clipboard>,
	status_msg: Option<String>,

	dir_tx: mpsc::Sender<DirLoadResult>,
	dir_rx: mpsc::Receiver<DirLoadResult>,
	dir_gen: u64,

	prev_tx: mpsc::Sender<PreviewResult>,
	prev_rx: mpsc::Receiver<PreviewResult>,
	prev_gen: u64,
	last_preview_path: Option<PathBuf>,
	preview_kind: PreviewKind,
	preview_texture: Option<TextureHandle>,
}

impl TorenYaziApp {
	pub fn new(cc: &eframe::CreationContext<'_>, start_dir: PathBuf) -> Self {
		let palette = TorenPalette::from_toren_cache();
		palette.apply(&cc.egui_ctx);

		let rt = Runtime::new().expect("tokio runtime");
		let (dir_tx, dir_rx) = mpsc::channel();
		let (prev_tx, prev_rx) = mpsc::channel();

		let mut app = Self {
			rt,
			palette,
			tabs: vec![TabState::new(start_dir)],
			active_tab: 0,
			show_hidden: false,
			sort_by: SortBy::Name,
			sort_reverse: false,
			focus_filter: false,
			modal: None,
			clipboard: None,
			status_msg: None,
			dir_tx,
			dir_rx,
			dir_gen: 0,
			prev_tx,
			prev_rx,
			prev_gen: 0,
			last_preview_path: None,
			preview_kind: PreviewKind::Empty,
			preview_texture: None,
		};
		app.reload_active();
		app
	}

	fn tab(&self) -> &TabState {
		&self.tabs[self.active_tab]
	}

	fn tab_mut(&mut self) -> &mut TabState {
		&mut self.tabs[self.active_tab]
	}

	fn reload_active(&mut self) {
		self.dir_gen += 1;
		let cwd = self.tab().cwd.clone();
		spawn_dir_load(
			&self.rt,
			self.dir_tx.clone(),
			self.dir_gen,
			cwd,
			self.show_hidden,
			self.sort_by,
			self.sort_reverse,
		);
	}

	fn navigate_to(&mut self, dir: PathBuf, select_child: Option<PathBuf>) {
		if !dir.is_dir() {
			return;
		}
		{
			let tab = self.tab_mut();
			if tab.cwd != dir {
				tab.history.truncate(tab.history_idx + 1);
				tab.history.push(dir.clone());
				tab.history_idx = tab.history.len() - 1;
			}
			tab.cwd = dir;
			tab.cursor = 0;
			tab.filter.clear();
			tab.pending_select = select_child;
		}
		self.reload_active();
	}

	fn go_parent(&mut self) {
		let cur = self.tab().cwd.clone();
		if let Some(parent) = cur.parent().map(Path::to_path_buf) {
			self.navigate_to(parent, Some(cur));
		}
	}

	fn go_back(&mut self) {
		let tab = self.tab_mut();
		if tab.history_idx > 0 {
			tab.history_idx -= 1;
			tab.cwd = tab.history[tab.history_idx].clone();
			tab.cursor = 0;
			tab.filter.clear();
			self.reload_active();
		}
	}

	fn go_forward(&mut self) {
		let tab = self.tab_mut();
		if tab.history_idx + 1 < tab.history.len() {
			tab.history_idx += 1;
			tab.cwd = tab.history[tab.history_idx].clone();
			tab.cursor = 0;
			tab.filter.clear();
			self.reload_active();
		}
	}

	fn activate_current(&mut self) {
		let Some(entry) = self.tab().current_entry().cloned() else {
			return;
		};
		if entry.is_dir {
			self.navigate_to(entry.path, None);
		} else {
			open_with_system(&entry.path);
		}
	}

	fn target_paths(&self) -> Vec<PathBuf> {
		let tab = self.tab();
		if !tab.selected.is_empty() {
			return tab.selected.iter().cloned().collect();
		}
		tab.current_entry().map(|e| vec![e.path.clone()]).unwrap_or_default()
	}

	fn request_preview_if_needed(&mut self) {
		let target = self.tab().current_entry().map(|e| e.path.clone());
		if target == self.last_preview_path {
			return;
		}
		self.last_preview_path = target.clone();
		self.preview_texture = None;
		let Some(path) = target else {
			self.preview_kind = PreviewKind::Empty;
			return;
		};
		self.prev_gen += 1;
		spawn_preview(&self.rt, self.prev_tx.clone(), self.prev_gen, path, self.show_hidden);
	}

	fn poll_workers(&mut self, ctx: &egui::Context) {
		while let Ok(res) = self.dir_rx.try_recv() {
			if res.generation != self.dir_gen {
				continue;
			}
			let tab = self.tab_mut();
			tab.entries = res.entries;
			tab.parent_entries = res.parent_entries;
			tab.load_error = res.error;
			if let Some(target) = tab.pending_select.take() {
				if let Some(pos) = tab.entries.iter().position(|e| e.path == target) {
					tab.cursor = pos;
				}
			} else if tab.cursor >= tab.entries.len() {
				tab.cursor = tab.entries.len().saturating_sub(1);
			}
			self.last_preview_path = None;
			self.request_preview_if_needed();
			ctx.request_repaint();
		}

		while let Ok(res) = self.prev_rx.try_recv() {
			if res.generation != self.prev_gen {
				continue;
			}
			if let PreviewKind::Image { size, ref rgba } = res.kind {
				let img = PreviewKind::into_color_image(size, rgba);
				self.preview_texture = Some(ctx.load_texture(
					format!("preview-{}", res.generation),
					img,
					TextureOptions::LINEAR,
				));
			} else {
				self.preview_texture = None;
			}
			self.preview_kind = res.kind;
			ctx.request_repaint();
		}
	}

	fn handle_keys(&mut self, ctx: &egui::Context) {
		if self.modal.is_some() || ctx.wants_keyboard_input() {
			return;
		}
		let visible_len = self.tab().filtered_indices().len();
		ctx.input(|i| {
			if i.modifiers.ctrl && i.key_pressed(Key::T) {
				let cwd = self.tab().cwd.clone();
				self.tabs.push(TabState::new(cwd));
				self.active_tab = self.tabs.len() - 1;
				self.reload_active();
				return;
			}
			if i.modifiers.ctrl && i.key_pressed(Key::W) && self.tabs.len() > 1 {
				self.tabs.remove(self.active_tab);
				self.active_tab = self.active_tab.min(self.tabs.len() - 1);
				self.reload_active();
				return;
			}
			if i.key_pressed(Key::Slash) {
				self.focus_filter = true;
				return;
			}
			if i.key_pressed(Key::Period) {
				self.show_hidden = !self.show_hidden;
				self.reload_active();
				return;
			}
			if i.key_pressed(Key::J) || i.key_pressed(Key::ArrowDown) {
				if visible_len > 0 {
					let tab = self.tab_mut();
					tab.cursor = (tab.cursor + 1).min(visible_len - 1);
				}
			}
			if i.key_pressed(Key::K) || i.key_pressed(Key::ArrowUp) {
				let tab = self.tab_mut();
				tab.cursor = tab.cursor.saturating_sub(1);
			}
			if i.key_pressed(Key::G) {
				if i.modifiers.shift && visible_len > 0 {
					self.tab_mut().cursor = visible_len - 1;
				} else {
					self.tab_mut().cursor = 0;
				}
			}
			if i.key_pressed(Key::H) || i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::Backspace) {
				self.go_parent();
			}
			if i.key_pressed(Key::L) || i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::Enter) {
				self.activate_current();
			}
			if i.key_pressed(Key::Space) {
				if let Some(entry) = self.tab().current_entry().cloned() {
					let tab = self.tab_mut();
					if !tab.selected.remove(&entry.path) {
						tab.selected.insert(entry.path);
					}
					if visible_len > 0 {
						tab.cursor = (tab.cursor + 1).min(visible_len - 1);
					}
				}
			}
			if i.key_pressed(Key::Y) {
				let paths = self.target_paths();
				if !paths.is_empty() {
					self.status_msg = Some(format!("Yanked {} item(s)", paths.len()));
					self.clipboard = Some(Clipboard { cut: false, paths });
				}
			}
			if i.key_pressed(Key::X) {
				let paths = self.target_paths();
				if !paths.is_empty() {
					self.status_msg = Some(format!("Cut {} item(s)", paths.len()));
					self.clipboard = Some(Clipboard { cut: true, paths });
				}
			}
			if i.key_pressed(Key::P) {
				if let Some(cb) = self.clipboard.clone() {
					match copy_or_move_items(&cb.paths, &self.tab().cwd, cb.cut) {
						Ok(()) => {
							self.status_msg = Some(format!(
								"{} {} item(s)",
								if cb.cut { "Moved" } else { "Copied" },
								cb.paths.len()
							));
							if cb.cut {
								self.clipboard = None;
							}
							self.tab_mut().selected.clear();
							self.reload_active();
						}
						Err(e) => self.status_msg = Some(format!("Paste error: {e}")),
					}
				}
			}
			if i.key_pressed(Key::D) || i.key_pressed(Key::Delete) {
				let targets = self.target_paths();
				if !targets.is_empty() {
					self.modal = Some(ModalKind::ConfirmDelete { targets });
				}
			}
			if i.key_pressed(Key::R) {
				if let Some(entry) = self.tab().current_entry().cloned() {
					self.modal = Some(ModalKind::Rename { target: entry.path, name: entry.name });
				}
			}
			if i.key_pressed(Key::A) {
				self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: i.modifiers.shift });
			}
			if i.modifiers == Modifiers::NONE && i.key_pressed(Key::Escape) {
				let tab = self.tab_mut();
				tab.selected.clear();
				tab.filter.clear();
			}
		});
	}

	fn render_toolbar(&mut self, ctx: &egui::Context) {
		egui::TopBottomPanel::top("toolbar")
			.exact_height(42.0)
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;
					let can_back = self.tab().history_idx > 0;
					let can_fwd = self.tab().history_idx + 1 < self.tab().history.len();
					if ui.add_enabled(can_back, egui::Button::new("◀")).clicked() {
						self.go_back();
					}
					if ui.add_enabled(can_fwd, egui::Button::new("▶")).clicked() {
						self.go_forward();
					}
					if ui.button("▲").on_hover_text("Parent (h)").clicked() {
						self.go_parent();
					}
					ui.separator();

					// Breadcrumbs
					let cwd = self.tab().cwd.clone();
					let mut acc = PathBuf::new();
					for (idx, comp) in cwd.components().enumerate() {
						acc.push(comp);
						let target = acc.clone();
						let label = if idx == 0 {
							"/".to_string()
						} else {
							comp.as_os_str().to_string_lossy().into_owned()
						};
						if ui.selectable_label(target == cwd, label).clicked() {
							self.navigate_to(target.clone(), None);
						}
						if idx > 0 && target != cwd {
							ui.label(RichText::new("›").color(self.palette.ink_dim));
						}
					}

					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						if ui.button("Yazi TUI").on_hover_text("Open current folder in terminal Yazi").clicked() {
							open_in_terminal_yazi(&self.tab().cwd);
						}
						if ui.button("↻").on_hover_text("Refresh").clicked() {
							self.reload_active();
						}
						if ui.button("+ Dir").on_hover_text("New folder (A)").clicked() {
							self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: true });
						}
						if ui.selectable_label(self.show_hidden, ".*").on_hover_text("Toggle hidden files (.)").clicked() {
							self.show_hidden = !self.show_hidden;
							self.reload_active();
						}
						let sort_label = match self.sort_by {
							SortBy::Name => "Name",
							SortBy::Size => "Size",
							SortBy::Modified => "Date",
						};
						if ui.button(format!("Sort: {sort_label}")).clicked() {
							self.sort_by = match self.sort_by {
								SortBy::Name => SortBy::Size,
								SortBy::Size => SortBy::Modified,
								SortBy::Modified => SortBy::Name,
							};
							self.reload_active();
						}
						let resp = ui.add(
							egui::TextEdit::singleline(&mut self.tab_mut().filter)
								.desired_width(150.0)
								.hint_text("Filter (/)"),
						);
						if self.focus_filter {
							resp.request_focus();
							self.focus_filter = false;
						}
					});
				});
			});

		if self.tabs.len() > 1 {
			egui::TopBottomPanel::top("tabs").exact_height(28.0).show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					let mut switch_to = None;
					let mut close_idx = None;
					for (idx, t) in self.tabs.iter().enumerate() {
						let name = t.cwd.file_name().map_or("/".to_string(), |s| s.to_string_lossy().into_owned());
						let selected = idx == self.active_tab;
						if ui.selectable_label(selected, format!(" {name} ")).clicked() {
							switch_to = Some(idx);
						}
						if ui.small_button("×").clicked() {
							close_idx = Some(idx);
						}
					}
					if ui.small_button("+").clicked() {
						let cwd = self.tab().cwd.clone();
						self.tabs.push(TabState::new(cwd));
						self.active_tab = self.tabs.len() - 1;
						self.reload_active();
					}
					if let Some(i) = switch_to {
						self.active_tab = i;
						self.reload_active();
					}
					if let Some(i) = close_idx {
						if self.tabs.len() > 1 {
							self.tabs.remove(i);
							self.active_tab = self.active_tab.min(self.tabs.len() - 1);
							self.reload_active();
						}
					}
				});
			});
		}
	}

	fn render_places(&mut self, ctx: &egui::Context) {
		egui::SidePanel::left("places")
			.default_width(165.0)
			.resizable(false)
			.show(ctx, |ui| {
				ui.add_space(6.0);
				ui.label(RichText::new("PLACES").size(11.0).color(self.palette.ink_dim));
				ui.add_space(4.0);

				let places: Vec<(&str, Option<PathBuf>)> = vec![
					("Home", dirs::home_dir()),
					("Desktop", dirs::desktop_dir()),
					("Documents", dirs::document_dir()),
					("Downloads", dirs::download_dir()),
					("Pictures", dirs::picture_dir()),
					("Videos", dirs::video_dir()),
					("Music", dirs::audio_dir()),
					("Root /", Some(PathBuf::from("/"))),
				];
				for (label, path_opt) in places {
					let Some(path) = path_opt else {
						continue;
					};
					let active = self.tab().cwd == path;
					if ui.selectable_label(active, label).clicked() {
						self.navigate_to(path, None);
					}
				}
			});
	}

	fn render_status(&self, ctx: &egui::Context) {
		egui::TopBottomPanel::bottom("status").exact_height(26.0).show(ctx, |ui| {
			ui.horizontal_centered(|ui| {
				let tab = self.tab();
				let total = tab.filtered_indices().len();
				let pos = if total == 0 { 0 } else { tab.cursor + 1 };
				ui.label(
					RichText::new(format!("{pos}/{total}"))
						.monospace()
						.color(self.palette.accent),
				);
				if !tab.selected.is_empty() {
					ui.separator();
					ui.label(
						RichText::new(format!("{} selected", tab.selected.len()))
							.monospace()
							.color(self.palette.accent),
					);
				}
				if let Some(entry) = tab.current_entry() {
					ui.separator();
					ui.label(RichText::new(entry.mode_label()).monospace().color(self.palette.ink_dim));
					ui.separator();
					ui.label(RichText::new(entry.size_label()).monospace().color(self.palette.ink_dim));
					ui.separator();
					ui.label(RichText::new(entry.modified_label()).monospace().color(self.palette.ink_dim));
				}
				ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
					if let Some(msg) = &self.status_msg {
						ui.label(RichText::new(msg).color(self.palette.accent));
					} else if let Some(cb) = &self.clipboard {
						let op = if cb.cut { "CUT" } else { "YANK" };
						ui.label(
							RichText::new(format!("{op}: {} (p to paste)", cb.paths.len()))
								.monospace()
								.color(self.palette.ink_dim),
						);
					}
				});
			});
		});
	}

	fn render_modal(&mut self, ctx: &egui::Context) {
		let Some(mut modal) = self.modal.clone() else {
			return;
		};
		let mut close = false;
		let title = match &modal {
			ModalKind::NewEntry { is_dir: true, .. } => "New Folder",
			ModalKind::NewEntry { is_dir: false, .. } => "New File",
			ModalKind::Rename { .. } => "Rename",
			ModalKind::ConfirmDelete { .. } => "Delete / Trash",
		};
		egui::Window::new(title)
			.collapsible(false)
			.resizable(false)
			.anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
			.show(ctx, |ui| {
				match &mut modal {
					ModalKind::NewEntry { name, is_dir } => {
						let resp = ui.text_edit_singleline(name);
						resp.request_focus();
						let submit = ui.input(|i| i.key_pressed(Key::Enter));
						ui.horizontal(|ui| {
							if (ui.button("Create").clicked() || submit) && !name.trim().is_empty() {
								let target = self.tab().cwd.join(name.trim());
								let res = if *is_dir {
									fs::create_dir_all(&target)
								} else {
									fs::File::create(&target).map(|_| ())
								};
								match res {
									Ok(()) => self.reload_active(),
									Err(e) => self.status_msg = Some(e.to_string()),
								}
								close = true;
							}
							if ui.button("Cancel").clicked() {
								close = true;
							}
						});
					}
					ModalKind::Rename { target, name } => {
						let resp = ui.text_edit_singleline(name);
						resp.request_focus();
						let submit = ui.input(|i| i.key_pressed(Key::Enter));
						ui.horizontal(|ui| {
							if (ui.button("Rename").clicked() || submit) && !name.trim().is_empty() {
								if let Some(parent) = target.parent() {
									match fs::rename(&*target, parent.join(name.trim())) {
										Ok(()) => self.reload_active(),
										Err(e) => self.status_msg = Some(e.to_string()),
									}
								}
								close = true;
							}
							if ui.button("Cancel").clicked() {
								close = true;
							}
						});
					}
					ModalKind::ConfirmDelete { targets } => {
						ui.label(format!("Move {} item(s) to trash?", targets.len()));
						ui.horizontal(|ui| {
							if ui.button(RichText::new("Trash / Delete").color(self.palette.danger)).clicked() {
								match trash_or_delete(targets) {
									Ok(()) => {
										self.tab_mut().selected.clear();
										self.reload_active();
									}
									Err(e) => self.status_msg = Some(e),
								}
								close = true;
							}
							if ui.button("Cancel").clicked() {
								close = true;
							}
						});
					}
				}
			});
		if ctx.input(|i| i.key_pressed(Key::Escape)) {
			close = true;
		}
		self.modal = if close { None } else { Some(modal) };
	}
}

impl eframe::App for TorenYaziApp {
	fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
		self.poll_workers(ctx);
		self.handle_keys(ctx);
		self.request_preview_if_needed();

		self.render_toolbar(ctx);
		self.render_places(ctx);
		self.render_status(ctx);

		egui::CentralPanel::default().show(ctx, |ui| {
			let avail = ui.available_size();
			let parent_w = (avail.x * 0.19).max(120.0);
			let current_w = (avail.x * 0.42).max(220.0);
			let preview_w = (avail.x - parent_w - current_w - 16.0).max(180.0);

			ui.horizontal_top(|ui| {
				// 1. Parent pane
				ui.allocate_ui_with_layout(
					Vec2::new(parent_w, avail.y),
					Layout::top_down(Align::LEFT),
					|ui| {
						ScrollArea::vertical().id_salt("parent_scroll").show(ui, |ui| {
							let cur_cwd = self.tab().cwd.clone();
							let parent_entries = self.tab().parent_entries.clone();
							for entry in parent_entries {
								let active = entry.path == cur_cwd;
								let prefix = if entry.is_dir { "▸ " } else { "  " };
								let text = RichText::new(format!("{prefix}{}", entry.name)).color(
									if active {
										self.palette.accent
									} else if entry.is_dir {
										self.palette.ink
									} else {
										self.palette.ink_dim
									},
								);
								if ui.selectable_label(active, text).clicked() && entry.is_dir {
									self.navigate_to(entry.path, None);
								}
							}
						});
					},
				);
				ui.separator();

				// 2. Current pane
				ui.allocate_ui_with_layout(
					Vec2::new(current_w, avail.y),
					Layout::top_down(Align::LEFT),
					|ui| {
						if let Some(err) = self.tab().load_error.clone() {
							ui.label(RichText::new(err).color(self.palette.danger));
							return;
						}
						let visible = self.tab().filtered_indices();
						let cursor = self.tab().cursor;
						let entries = self.tab().entries.clone();
						let selected_set = self.tab().selected.clone();

						ScrollArea::vertical().id_salt("current_scroll").show(ui, |ui| {
							for (vis_idx, &entry_idx) in visible.iter().enumerate() {
								let entry = &entries[entry_idx];
								let is_cur = vis_idx == cursor;
								let is_marked = selected_set.contains(&entry.path);
								let glyph = if entry.is_dir { "▸" } else { "·" };
								let mark = if is_marked { "* " } else { "" };
								let color = if is_marked {
									self.palette.accent
								} else if entry.is_dir {
									self.palette.accent
								} else {
									self.palette.ink
								};
								let row_resp = ui.horizontal(|ui| {
									let resp = ui.selectable_label(
										is_cur,
										RichText::new(format!("{mark}{glyph} {}", entry.name)).color(color),
									);
									ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
										ui.label(
											RichText::new(entry.size_label())
												.monospace()
												.size(11.0)
												.color(self.palette.ink_dim),
										);
									});
									resp
								}).inner;

								if is_cur {
									row_resp.scroll_to_me(Some(Align::Center));
								}
								if row_resp.clicked() {
									self.tab_mut().cursor = vis_idx;
								}
								if row_resp.double_clicked() {
									self.tab_mut().cursor = vis_idx;
									self.activate_current();
								}
								row_resp.context_menu(|ui| {
									if ui.button("Open").clicked() {
										self.tab_mut().cursor = vis_idx;
										self.activate_current();
										ui.close_menu();
									}
									if ui.button("Copy (y)").clicked() {
										self.clipboard = Some(Clipboard { cut: false, paths: vec![entry.path.clone()] });
										ui.close_menu();
									}
									if ui.button("Cut (x)").clicked() {
										self.clipboard = Some(Clipboard { cut: true, paths: vec![entry.path.clone()] });
										ui.close_menu();
									}
									if ui.button("Rename (r)").clicked() {
										self.modal = Some(ModalKind::Rename {
											target: entry.path.clone(),
											name: entry.name.clone(),
										});
										ui.close_menu();
									}
									if ui.button(RichText::new("Trash (d)").color(self.palette.danger)).clicked() {
										self.modal = Some(ModalKind::ConfirmDelete { targets: vec![entry.path.clone()] });
										ui.close_menu();
									}
								});
							}
						});
					},
				);
				ui.separator();

				// 3. Preview pane
				ui.allocate_ui_with_layout(
					Vec2::new(preview_w, avail.y),
					Layout::top_down(Align::LEFT),
					|ui| {
						ScrollArea::both().id_salt("preview_scroll").show(ui, |ui| match &self.preview_kind {
							PreviewKind::Empty => {
								ui.label(RichText::new("No preview").color(self.palette.ink_dim));
							}
							PreviewKind::Directory(items) => {
								for item in items {
									let glyph = if item.is_dir { "▸" } else { "·" };
									let c = if item.is_dir { self.palette.accent } else { self.palette.ink_dim };
									ui.label(RichText::new(format!("{glyph} {}", item.name)).color(c));
								}
							}
							PreviewKind::Image { .. } => {
								if let Some(tex) = &self.preview_texture {
									let tex_size = tex.size_vec2();
									let max_w = (preview_w - 16.0).max(64.0);
									let max_h = (avail.y - 16.0).max(64.0);
									let scale = (max_w / tex_size.x).min(max_h / tex_size.y).min(1.0);
									ui.add(egui::Image::new(tex).fit_to_exact_size(tex_size * scale).sense(Sense::hover()));
								}
							}
							PreviewKind::Text(lines) => {
								for spans in lines {
									ui.horizontal(|ui| {
										ui.spacing_mut().item_spacing.x = 0.0;
										for span in spans {
											let c = Color32::from_rgb(span.color[0], span.color[1], span.color[2]);
											ui.label(RichText::new(&span.text).monospace().size(12.0).color(c));
										}
									});
								}
							}
							PreviewKind::Binary(msg) => {
								ui.label(RichText::new(msg).monospace().color(self.palette.ink_dim));
							}
							PreviewKind::Error(err) => {
								ui.label(RichText::new(err).color(self.palette.danger));
							}
						});
					},
				);
			});
		});

		self.render_modal(ctx);
	}
}
