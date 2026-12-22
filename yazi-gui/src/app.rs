use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{
	self, Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Modifiers, RichText,
	ScrollArea, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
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

	fn badge_for(&self, entry: &FileEntry) -> (&'static str, Color32) {
		if entry.is_dir {
			return ("DIR", self.palette.accent);
		}
		if entry.is_symlink {
			return ("LNK", self.palette.teal);
		}
		let ext = entry
			.path
			.extension()
			.and_then(|s| s.to_str())
			.unwrap_or("")
			.to_ascii_lowercase();
		match ext.as_str() {
			"rs" => ("RS", self.palette.warning),
			"py" => ("PY", self.palette.warning),
			"js" | "mjs" | "cjs" => ("JS", self.palette.warning),
			"ts" | "tsx" | "jsx" => ("TS", self.palette.accent),
			"c" | "cpp" | "h" | "hpp" | "go" | "java" => ("SRC", self.palette.teal),
			"sh" | "bash" | "zsh" | "fish" => ("SH", self.palette.success),
			"json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "conf" => ("CFG", self.palette.teal),
			"md" | "txt" | "rst" | "log" => ("TXT", self.palette.ink_dim),
			"png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" => ("IMG", self.palette.purple),
			"mp4" | "mkv" | "webm" | "mov" | "avi" => ("VID", self.palette.purple),
			"mp3" | "flac" | "wav" | "ogg" | "opus" => ("AUD", self.palette.purple),
			"zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" => ("ARC", self.palette.danger),
			"pdf" | "doc" | "docx" | "epub" => ("DOC", self.palette.danger),
			_ if (entry.mode & 0o111) != 0 => ("BIN", self.palette.success),
			_ => ("FILE", self.palette.ink_dim),
		}
	}

	fn paint_list_row(
		&self,
		ui: &mut egui::Ui,
		id_salt: (&str, usize),
		badge: &str,
		badge_color: Color32,
		name: &str,
		right_text: Option<&str>,
		is_cursor: bool,
		is_marked: bool,
		dimmed: bool,
	) -> egui::Response {
		let width = ui.available_width().max(80.0);
		let height = 28.0;
		let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());

		if ui.is_rect_visible(rect) {
			let painter = ui.painter();
			let bg = if is_cursor {
				self.palette.accent.gamma_multiply(0.16)
			} else if is_marked {
				self.palette.accent.gamma_multiply(0.08)
			} else if resp.hovered() {
				self.palette.surface_hover
			} else {
				Color32::TRANSPARENT
			};

			if bg != Color32::TRANSPARENT {
				painter.rect_filled(rect, CornerRadius::same(6), bg);
			}
			if is_cursor {
				let bar = egui::Rect::from_min_size(
					rect.min + Vec2::new(1.0, 5.0),
					Vec2::new(3.0, rect.height() - 10.0),
				);
				painter.rect_filled(bar, CornerRadius::same(2), self.palette.accent);
			}

			let mut x = rect.left() + 10.0;
			if is_marked {
				let dot_center = egui::pos2(x + 3.0, rect.center().y);
				painter.circle_filled(dot_center, 3.0, self.palette.accent);
				x += 10.0;
			}

			let badge_rect = egui::Rect::from_min_size(
				egui::pos2(x, rect.center().y - 8.0),
				Vec2::new(32.0, 16.0),
			);
			painter.rect_filled(
				badge_rect,
				CornerRadius::same(4),
				badge_color.gamma_multiply(if dimmed { 0.10 } else { 0.18 }),
			);
			painter.text(
				badge_rect.center(),
				egui::Align2::CENTER_CENTER,
				badge,
				FontId::monospace(9.5),
				if dimmed { badge_color.gamma_multiply(0.8) } else { badge_color },
			);
			x += 40.0;

			let right_w = if let Some(rt) = right_text {
				let galley = painter.layout_no_wrap(
					rt.to_string(),
					FontId::monospace(11.0),
					self.palette.ink_dim,
				);
				let rw = galley.size().x + 12.0;
				painter.galley(
					egui::pos2(rect.right() - 10.0 - galley.size().x, rect.center().y - galley.size().y * 0.5),
					galley,
					self.palette.ink_dim,
				);
				rw
			} else {
				8.0
			};

			let text_color = if is_cursor {
				self.palette.ink
			} else if dimmed {
				self.palette.ink_dim
			} else {
				self.palette.ink
			};
			let max_name_w = (rect.right() - right_w - x).max(24.0);
			let mut name_galley = painter.layout(
				name.to_string(),
				FontId::proportional(13.0),
				text_color,
				f32::INFINITY,
			);
			if name_galley.size().x > max_name_w {
				// Truncate cleanly with ellipsis
				let mut clipped = name.chars().take(64).collect::<String>();
				while clipped.len() > 1 {
					clipped.pop();
					let cand = format!("{clipped}…");
					let g = painter.layout_no_wrap(cand, FontId::proportional(13.0), text_color);
					if g.size().x <= max_name_w {
						name_galley = g;
						break;
					}
				}
			}
			painter.galley(
				egui::pos2(x, rect.center().y - name_galley.size().y * 0.5),
				name_galley,
				text_color,
			);
		}

		let _ = id_salt;
		resp
	}

	fn render_toolbar(&mut self, ctx: &egui::Context) {
		egui::TopBottomPanel::top("toolbar")
			.exact_height(48.0)
			.frame(
				Frame::NONE
					.fill(self.palette.surface)
					.inner_margin(Margin::symmetric(12, 6))
					.stroke(Stroke::new(1.0_f32, self.palette.line)),
			)
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 6.0;

					let can_back = self.tab().history_idx > 0;
					let can_fwd = self.tab().history_idx + 1 < self.tab().history.len();

					if ui.add_enabled(can_back, egui::Button::new("◀")).on_hover_text("Back").clicked() {
						self.go_back();
					}
					if ui.add_enabled(can_fwd, egui::Button::new("▶")).on_hover_text("Forward").clicked() {
						self.go_forward();
					}
					if ui.button("▲").on_hover_text("Parent directory (h)").clicked() {
						self.go_parent();
					}

					ui.add_space(4.0);

					// Breadcrumb bar
					Frame::NONE
						.fill(self.palette.paper)
						.corner_radius(CornerRadius::same(6))
						.stroke(Stroke::new(1.0_f32, self.palette.line))
						.inner_margin(Margin::symmetric(8, 3))
						.show(ui, |ui| {
							ui.horizontal(|ui| {
								ui.spacing_mut().item_spacing.x = 3.0;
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
									let is_cur = target == cwd;
									let text = RichText::new(label).size(12.5).color(if is_cur {
										self.palette.accent
									} else {
										self.palette.ink_dim
									});
									if ui.add(egui::Button::new(text).frame(false)).clicked() {
										self.navigate_to(target.clone(), None);
									}
									if !is_cur {
										ui.label(RichText::new("›").size(12.5).color(self.palette.ink_dim));
									}
								}
							});
						});

					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						let yazi_btn = egui::Button::new(
							RichText::new("Yazi TUI").size(12.0).color(self.palette.on_accent).strong(),
						)
						.fill(self.palette.accent);
						if ui.add(yazi_btn).on_hover_text("Open current folder in terminal Yazi").clicked() {
							open_in_terminal_yazi(&self.tab().cwd);
						}

						if ui.button("↻").on_hover_text("Refresh").clicked() {
							self.reload_active();
						}
						if ui.button("+ Folder").on_hover_text("New folder (A)").clicked() {
							self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: true });
						}

						let hidden_btn = egui::Button::new(
							RichText::new(".*").color(if self.show_hidden {
								self.palette.accent
							} else {
								self.palette.ink_dim
							}),
						);
						if ui.add(hidden_btn).on_hover_text("Toggle hidden files (.)").clicked() {
							self.show_hidden = !self.show_hidden;
							self.reload_active();
						}

						let sort_label = match self.sort_by {
							SortBy::Name => "Name",
							SortBy::Size => "Size",
							SortBy::Modified => "Date",
						};
						let dir_arrow = if self.sort_reverse { "↓" } else { "↑" };
						if ui.button(format!("Sort: {sort_label} {dir_arrow}")).clicked() {
							self.sort_by = match self.sort_by {
								SortBy::Name => SortBy::Size,
								SortBy::Size => SortBy::Modified,
								SortBy::Modified => SortBy::Name,
							};
							self.reload_active();
						}

						let resp = ui.add(
							egui::TextEdit::singleline(&mut self.tab_mut().filter)
								.desired_width(170.0)
								.hint_text("Filter files (/)"),
						);
						if self.focus_filter {
							resp.request_focus();
							self.focus_filter = false;
						}
					});
				});
			});

		if self.tabs.len() > 1 {
			egui::TopBottomPanel::top("tabs")
				.exact_height(32.0)
				.frame(
					Frame::NONE
						.fill(self.palette.paper)
						.inner_margin(Margin::symmetric(12, 4))
						.stroke(Stroke::new(1.0_f32, self.palette.line)),
				)
				.show(ctx, |ui| {
					ui.horizontal_centered(|ui| {
						let mut switch_to = None;
						let mut close_idx = None;
						for (idx, t) in self.tabs.iter().enumerate() {
							let name = t
								.cwd
								.file_name()
								.map_or("/".to_string(), |s| s.to_string_lossy().into_owned());
							let selected = idx == self.active_tab;
							let tab_fill = if selected { self.palette.surface_alt } else { Color32::TRANSPARENT };
							let tab_stroke = if selected {
								Stroke::new(1.0_f32, self.palette.accent.gamma_multiply(0.6))
							} else {
								Stroke::new(1.0_f32, self.palette.line)
							};
							Frame::NONE
								.fill(tab_fill)
								.stroke(tab_stroke)
								.corner_radius(CornerRadius::same(6))
								.inner_margin(Margin::symmetric(8, 2))
								.show(ui, |ui| {
									ui.horizontal(|ui| {
										if ui
											.add(
												egui::Button::new(RichText::new(name).size(12.0).color(if selected {
													self.palette.ink
												} else {
													self.palette.ink_dim
												}))
												.frame(false),
											)
											.clicked()
										{
											switch_to = Some(idx);
										}
										if ui.add(egui::Button::new(RichText::new("×").size(12.0)).frame(false)).clicked() {
											close_idx = Some(idx);
										}
									});
								});
						}
						if ui.button("+").on_hover_text("New tab (Ctrl+T)").clicked() {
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
			.default_width(190.0)
			.resizable(false)
			.frame(
				Frame::NONE
					.fill(self.palette.surface)
					.inner_margin(Margin::symmetric(10, 10))
					.stroke(Stroke::new(1.0_f32, self.palette.line)),
			)
			.show(ctx, |ui| {
				ui.label(RichText::new("PLACES").size(10.5).strong().color(self.palette.ink_dim));
				ui.add_space(6.0);

				let places: Vec<(&str, &str, Option<PathBuf>)> = vec![
					("HOME", "Home", dirs::home_dir()),
					("DESK", "Desktop", dirs::desktop_dir()),
					("DOCS", "Documents", dirs::document_dir()),
					("DL", "Downloads", dirs::download_dir()),
					("PIC", "Pictures", dirs::picture_dir()),
					("VID", "Videos", dirs::video_dir()),
					("MUS", "Music", dirs::audio_dir()),
					("SYS", "Root /", Some(PathBuf::from("/"))),
				];
				for (idx, (badge, label, path_opt)) in places.into_iter().enumerate() {
					let Some(path) = path_opt else {
						continue;
					};
					let active = self.tab().cwd == path;
					let resp = self.paint_list_row(
						ui,
						("place", idx),
						badge,
						if active { self.palette.accent } else { self.palette.ink_dim },
						label,
						None,
						active,
						false,
						!active,
					);
					if resp.clicked() {
						self.navigate_to(path, None);
					}
				}

				ui.add_space(16.0);
				ui.label(RichText::new("ACTIONS").size(10.5).strong().color(self.palette.ink_dim));
				ui.add_space(6.0);
				if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("+ New File (a)")).clicked() {
					self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: false });
				}
				if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("+ New Folder (A)")).clicked() {
					self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: true });
				}
				if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("New Tab (Ctrl+T)")).clicked() {
					let cwd = self.tab().cwd.clone();
					self.tabs.push(TabState::new(cwd));
					self.active_tab = self.tabs.len() - 1;
					self.reload_active();
				}
			});
	}

	fn render_status(&self, ctx: &egui::Context) {
		egui::TopBottomPanel::bottom("status")
			.exact_height(28.0)
			.frame(
				Frame::NONE
					.fill(self.palette.surface)
					.inner_margin(Margin::symmetric(12, 4))
					.stroke(Stroke::new(1.0_f32, self.palette.line)),
			)
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					let tab = self.tab();
					let total = tab.filtered_indices().len();
					let pos = if total == 0 { 0 } else { tab.cursor + 1 };
					ui.label(
						RichText::new(format!("{pos}/{total}"))
							.monospace()
							.size(11.5)
							.strong()
							.color(self.palette.accent),
					);
					if !tab.selected.is_empty() {
						ui.separator();
						ui.label(
							RichText::new(format!("{} selected", tab.selected.len()))
								.monospace()
								.size(11.5)
								.color(self.palette.accent),
						);
					}
					if let Some(entry) = tab.current_entry() {
						ui.separator();
						ui.label(RichText::new(entry.mode_label()).monospace().size(11.5).color(self.palette.ink_dim));
						ui.separator();
						ui.label(RichText::new(entry.size_label()).monospace().size(11.5).color(self.palette.ink_dim));
						ui.separator();
						ui.label(RichText::new(entry.modified_label()).monospace().size(11.5).color(self.palette.ink_dim));
					}
					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						if let Some(msg) = &self.status_msg {
							ui.label(RichText::new(msg).size(11.5).color(self.palette.accent));
						} else if let Some(cb) = &self.clipboard {
							let op = if cb.cut { "CUT" } else { "YANK" };
							ui.label(
								RichText::new(format!("{op}: {} item(s) — press p to paste", cb.paths.len()))
									.monospace()
									.size(11.5)
									.color(self.palette.warning),
							);
						} else {
							ui.label(
								RichText::new("j/k move · h/l nav · Space select · y/x/p copy/cut/paste · / filter")
									.size(11.0)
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
				ui.set_min_width(300.0);
				match &mut modal {
					ModalKind::NewEntry { name, is_dir } => {
						let resp = ui.add_sized([280.0, 28.0], egui::TextEdit::singleline(name));
						resp.request_focus();
						ui.add_space(8.0);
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
						let resp = ui.add_sized([280.0, 28.0], egui::TextEdit::singleline(name));
						resp.request_focus();
						ui.add_space(8.0);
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
						ui.add_space(8.0);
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

	fn render_preview_pane(&mut self, ui: &mut egui::Ui, width: f32, height: f32) {
		Frame::NONE
			.fill(self.palette.surface)
			.corner_radius(CornerRadius::same(8))
			.stroke(Stroke::new(1.0_f32, self.palette.line))
			.inner_margin(Margin::same(12))
			.show(ui, |ui| {
				ui.set_min_size(Vec2::new((width - 24.0).max(120.0), (height - 24.0).max(120.0)));

				if let Some(entry) = self.tab().current_entry().cloned() {
					let (badge, badge_color) = self.badge_for(&entry);
					ui.horizontal(|ui| {
						Frame::NONE
							.fill(badge_color.gamma_multiply(0.18))
							.corner_radius(CornerRadius::same(4))
							.inner_margin(Margin::symmetric(6, 2))
							.show(ui, |ui| {
								ui.label(RichText::new(badge).monospace().size(10.5).strong().color(badge_color));
							});
						ui.label(RichText::new(&entry.name).size(14.5).strong().color(self.palette.ink));
					});
					ui.add_space(2.0);
					ui.horizontal(|ui| {
						ui.label(
							RichText::new(format!("{}  ·  {}  ·  {}", entry.size_label(), entry.mode_label(), entry.modified_label()))
								.monospace()
								.size(11.0)
								.color(self.palette.ink_dim),
						);
						ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
							if ui.small_button("Open").clicked() {
								self.activate_current();
							}
						});
					});
					ui.separator();
				}

				ScrollArea::both().id_salt("preview_scroll").show(ui, |ui| match &self.preview_kind {
					PreviewKind::Empty => {
						ui.add_space(24.0);
						ui.label(RichText::new("Select a file or folder to preview").color(self.palette.ink_dim));
					}
					PreviewKind::Directory(items) => {
						if items.is_empty() {
							ui.label(RichText::new("Empty directory").color(self.palette.ink_dim));
						} else {
							for (idx, item) in items.iter().enumerate() {
								let badge = if item.is_dir { "DIR" } else { "FILE" };
								let color = if item.is_dir { self.palette.accent } else { self.palette.ink_dim };
								let _ = self.paint_list_row(
									ui,
									("prev_dir", idx),
									badge,
									color,
									&item.name,
									None,
									false,
									false,
									!item.is_dir,
								);
							}
						}
					}
					PreviewKind::Image { size, .. } => {
						if let Some(tex) = &self.preview_texture {
							let tex_size = tex.size_vec2();
							let max_w = (width - 40.0).max(64.0);
							let max_h = (height - 130.0).max(64.0);
							let scale = (max_w / tex_size.x).min(max_h / tex_size.y).min(1.0);
							Frame::NONE
								.fill(self.palette.paper)
								.corner_radius(CornerRadius::same(6))
								.stroke(Stroke::new(1.0_f32, self.palette.line))
								.inner_margin(Margin::same(8))
								.show(ui, |ui| {
									ui.add(egui::Image::new(tex).fit_to_exact_size(tex_size * scale).sense(Sense::hover()));
								});
							ui.add_space(4.0);
							ui.label(
								RichText::new(format!("{} × {} px", size[0], size[1]))
									.monospace()
									.size(11.0)
									.color(self.palette.ink_dim),
							);
						}
					}
					PreviewKind::Text(lines) => {
						Frame::NONE
							.fill(self.palette.paper)
							.corner_radius(CornerRadius::same(6))
							.stroke(Stroke::new(1.0_f32, self.palette.line))
							.inner_margin(Margin::same(8))
							.show(ui, |ui| {
								for (line_no, spans) in lines.iter().enumerate() {
									ui.horizontal(|ui| {
										ui.spacing_mut().item_spacing.x = 0.0;
										ui.label(
											RichText::new(format!("{:>4}  ", line_no + 1))
												.monospace()
												.size(11.5)
												.color(self.palette.ink_dim.gamma_multiply(0.55)),
										);
										for span in spans {
											let c = Color32::from_rgb(span.color[0], span.color[1], span.color[2]);
											ui.label(RichText::new(&span.text).monospace().size(12.0).color(c));
										}
									});
								}
							});
					}
					PreviewKind::Binary(msg) => {
						ui.add_space(16.0);
						ui.label(RichText::new(msg).monospace().color(self.palette.ink_dim));
					}
					PreviewKind::Error(err) => {
						ui.label(RichText::new(err).color(self.palette.danger));
					}
				});
			});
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

		egui::CentralPanel::default()
			.frame(Frame::NONE.fill(self.palette.paper).inner_margin(Margin::same(10)))
			.show(ctx, |ui| {
				let avail = ui.available_size();
				let gap = 10.0;
				let parent_w = (avail.x * 0.18).max(130.0);
				let current_w = (avail.x * 0.43).max(240.0);
				let preview_w = (avail.x - parent_w - current_w - gap * 2.0).max(200.0);

				ui.horizontal_top(|ui| {
					ui.spacing_mut().item_spacing.x = gap;

					// 1. Parent pane
					Frame::NONE
						.fill(self.palette.surface)
						.corner_radius(CornerRadius::same(8))
						.stroke(Stroke::new(1.0_f32, self.palette.line))
						.inner_margin(Margin::same(8))
						.show(ui, |ui| {
							ui.set_min_size(Vec2::new(parent_w - 16.0, avail.y - 16.0));
							ui.set_max_width(parent_w - 16.0);
							ui.label(RichText::new("PARENT").size(10.5).strong().color(self.palette.ink_dim));
							ui.add_space(4.0);
							ScrollArea::vertical().id_salt("parent_scroll").show(ui, |ui| {
								let cur_cwd = self.tab().cwd.clone();
								let parent_entries = self.tab().parent_entries.clone();
								for (idx, entry) in parent_entries.into_iter().enumerate() {
									let active = entry.path == cur_cwd;
									let (badge, badge_color) = self.badge_for(&entry);
									let resp = self.paint_list_row(
										ui,
										("parent", idx),
										badge,
										badge_color,
										&entry.name,
										None,
										active,
										false,
										!active,
									);
									if resp.clicked() && entry.is_dir {
										self.navigate_to(entry.path, None);
									}
								}
							});
						});

					// 2. Current pane
					Frame::NONE
						.fill(self.palette.surface)
						.corner_radius(CornerRadius::same(8))
						.stroke(Stroke::new(1.0_f32, self.palette.line))
						.inner_margin(Margin::same(8))
						.show(ui, |ui| {
							ui.set_min_size(Vec2::new(current_w - 16.0, avail.y - 16.0));
							ui.set_max_width(current_w - 16.0);

							let dir_title = self
								.tab()
								.cwd
								.file_name()
								.map_or("/".to_string(), |s| s.to_string_lossy().into_owned());
							let visible = self.tab().filtered_indices();
							ui.horizontal(|ui| {
								ui.label(RichText::new(dir_title).size(12.5).strong().color(self.palette.ink));
								ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
									ui.label(
										RichText::new(format!("{} items", visible.len()))
											.monospace()
											.size(11.0)
											.color(self.palette.ink_dim),
									);
								});
							});
							ui.add_space(4.0);

							if let Some(err) = self.tab().load_error.clone() {
								ui.label(RichText::new(err).color(self.palette.danger));
								return;
							}
							let cursor = self.tab().cursor;
							let entries = self.tab().entries.clone();
							let selected_set = self.tab().selected.clone();

							ScrollArea::vertical().id_salt("current_scroll").show(ui, |ui| {
								for (vis_idx, &entry_idx) in visible.iter().enumerate() {
									let entry = &entries[entry_idx];
									let is_cur = vis_idx == cursor;
									let is_marked = selected_set.contains(&entry.path);
									let (badge, badge_color) = self.badge_for(entry);
									let size_str = entry.size_label();
									let row_resp = self.paint_list_row(
										ui,
										("cur", vis_idx),
										badge,
										badge_color,
										&entry.name,
										Some(&size_str),
										is_cur,
										is_marked,
										false,
									);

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
						});

					// 3. Preview pane
					self.render_preview_pane(ui, preview_w, avail.y);
				});
			});

		self.render_modal(ctx);
	}
}
