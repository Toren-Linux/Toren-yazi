use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{
	self, Align, Color32, CornerRadius, FontId, Frame, Key, Layout, Margin, Modifiers, Rect,
	RichText, ScrollArea, Sense, Stroke, TextureHandle, TextureOptions, Vec2, pos2,
};
use tokio::runtime::Runtime;

use crate::fs_worker::{
	DirLoadResult, FileEntry, SortBy, copy_or_move_items, open_with_system, spawn_dir_load,
	trash_or_delete,
};
use crate::icons::{IconKind, ToolbarIcon, entry_icon, paint_icon, paint_toolbar_icon, sidebar_icon};
use crate::preview::{PreviewKind, PreviewResult, spawn_preview};
use crate::theme::TorenPalette;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
	Grid,
	List,
	Columns,
}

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
	view_mode: ViewMode,
	show_preview: bool,
	show_hidden: bool,
	sort_by: SortBy,
	sort_reverse: bool,
	focus_filter: bool,
	editing_path: bool,
	path_input: String,
	focus_path_input: bool,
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

		let path_input = start_dir.to_string_lossy().into_owned();
		let mut app = Self {
			rt,
			palette,
			tabs: vec![TabState::new(start_dir)],
			active_tab: 0,
			view_mode: ViewMode::Grid,
			show_preview: false,
			show_hidden: false,
			sort_by: SortBy::Name,
			sort_reverse: false,
			focus_filter: false,
			editing_path: false,
			path_input,
			focus_path_input: false,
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
		self.editing_path = false;
		self.path_input = dir.to_string_lossy().into_owned();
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
			let cwd = tab.history[tab.history_idx].clone();
			tab.cwd = cwd.clone();
			tab.cursor = 0;
			tab.filter.clear();
			self.path_input = cwd.to_string_lossy().into_owned();
			self.reload_active();
		}
	}

	fn go_forward(&mut self) {
		let tab = self.tab_mut();
		if tab.history_idx + 1 < tab.history.len() {
			tab.history_idx += 1;
			let cwd = tab.history[tab.history_idx].clone();
			tab.cwd = cwd.clone();
			tab.cursor = 0;
			tab.filter.clear();
			self.path_input = cwd.to_string_lossy().into_owned();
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
		if !self.show_preview && self.view_mode != ViewMode::Columns {
			return;
		}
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
			if i.modifiers.ctrl && i.key_pressed(Key::L) {
				self.editing_path = !self.editing_path;
				if self.editing_path {
					self.path_input = self.tab().cwd.to_string_lossy().into_owned();
					self.focus_path_input = true;
				}
				return;
			}
			if i.key_pressed(Key::F3) {
				self.show_preview = !self.show_preview;
				self.last_preview_path = None;
				return;
			}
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
			if i.key_pressed(Key::Slash) || (i.modifiers.ctrl && i.key_pressed(Key::F)) {
				self.focus_filter = true;
				return;
			}
			if i.key_pressed(Key::Period) || (i.modifiers.ctrl && i.key_pressed(Key::H)) {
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
			if i.key_pressed(Key::Y) || (i.modifiers.ctrl && i.key_pressed(Key::C)) {
				let paths = self.target_paths();
				if !paths.is_empty() {
					self.status_msg = Some(format!("Copied {} item(s)", paths.len()));
					self.clipboard = Some(Clipboard { cut: false, paths });
				}
			}
			if i.key_pressed(Key::X) || (i.modifiers.ctrl && i.key_pressed(Key::X)) {
				let paths = self.target_paths();
				if !paths.is_empty() {
					self.status_msg = Some(format!("Cut {} item(s)", paths.len()));
					self.clipboard = Some(Clipboard { cut: true, paths });
				}
			}
			if i.key_pressed(Key::P) || (i.modifiers.ctrl && i.key_pressed(Key::V)) {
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
			if i.key_pressed(Key::R) || i.key_pressed(Key::F2) {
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

	fn paint_sidebar_row(&self, ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
		let width = ui.available_width().max(80.0);
		let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
		if ui.is_rect_visible(rect) {
			let painter = ui.painter();
			let bg = if active {
				self.palette.accent.gamma_multiply(0.18)
			} else if resp.hovered() {
				self.palette.surface_hover
			} else {
				Color32::TRANSPARENT
			};
			if bg != Color32::TRANSPARENT {
				painter.rect_filled(rect, CornerRadius::same(6), bg);
			}
			let icon_rect = Rect::from_min_size(pos2(rect.left() + 10.0, rect.center().y - 9.0), Vec2::splat(18.0));
			paint_icon(
				painter,
				icon_rect,
				sidebar_icon(label),
				if active { self.palette.accent } else { self.palette.ink_dim },
				self.palette.ink_dim,
			);
			painter.text(
				pos2(rect.left() + 36.0, rect.center().y),
				egui::Align2::LEFT_CENTER,
				label,
				FontId::proportional(13.0),
				if active { self.palette.ink } else { self.palette.ink.gamma_multiply(0.88) },
			);
		}
		resp
	}

	fn paint_icon_row(
		&self,
		ui: &mut egui::Ui,
		icon: IconKind,
		name: &str,
		right_text: Option<&str>,
		is_cursor: bool,
		is_marked: bool,
		dimmed: bool,
	) -> egui::Response {
		let width = ui.available_width().max(80.0);
		let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
		if ui.is_rect_visible(rect) {
			let painter = ui.painter();
			let bg = if is_cursor {
				self.palette.accent.gamma_multiply(0.20)
			} else if is_marked {
				self.palette.accent.gamma_multiply(0.10)
			} else if resp.hovered() {
				self.palette.surface_hover
			} else {
				Color32::TRANSPARENT
			};
			if bg != Color32::TRANSPARENT {
				painter.rect_filled(rect, CornerRadius::same(6), bg);
			}
			let mut x = rect.left() + 8.0;
			if is_marked {
				painter.circle_filled(pos2(x + 3.0, rect.center().y), 3.0, self.palette.accent);
				x += 10.0;
			}
			let icon_rect = Rect::from_min_size(pos2(x, rect.center().y - 9.0), Vec2::splat(18.0));
			paint_icon(painter, icon_rect, icon, self.palette.accent, self.palette.ink_dim);
			x += 24.0;

			let right_w = if let Some(rt) = right_text {
				let g = painter.layout_no_wrap(rt.to_string(), FontId::monospace(11.0), self.palette.ink_dim);
				let rw = g.size().x + 12.0;
				painter.galley(
					pos2(rect.right() - 10.0 - g.size().x, rect.center().y - g.size().y * 0.5),
					g,
					self.palette.ink_dim,
				);
				rw
			} else {
				8.0
			};

			let color = if dimmed { self.palette.ink_dim } else { self.palette.ink };
			let max_w = (rect.right() - right_w - x).max(20.0);
			let galley = ellipsize(painter, name, FontId::proportional(13.0), color, max_w);
			painter.galley(pos2(x, rect.center().y - galley.size().y * 0.5), galley, color);
		}
		resp
	}

	fn paint_grid_tile(
		&self,
		ui: &mut egui::Ui,
		entry: &FileEntry,
		is_cursor: bool,
		is_marked: bool,
	) -> egui::Response {
		let tile_size = Vec2::new(104.0, 102.0);
		let (rect, resp) = ui.allocate_exact_size(tile_size, Sense::click());
		if ui.is_rect_visible(rect) {
			let painter = ui.painter();
			let bg = if is_cursor {
				self.palette.accent.gamma_multiply(0.22)
			} else if is_marked {
				self.palette.accent.gamma_multiply(0.12)
			} else if resp.hovered() {
				self.palette.surface_hover
			} else {
				Color32::TRANSPARENT
			};
			if bg != Color32::TRANSPARENT {
				painter.rect_filled(rect, CornerRadius::same(8), bg);
			}
			if is_cursor {
				painter.rect_stroke(
					rect,
					CornerRadius::same(8),
					Stroke::new(1.0_f32, self.palette.accent.gamma_multiply(0.7)),
					egui::StrokeKind::Inside,
				);
			}
			if is_marked {
				painter.circle_filled(pos2(rect.right() - 10.0, rect.top() + 10.0), 4.0, self.palette.accent);
			}

			let icon_rect = Rect::from_center_size(
				pos2(rect.center().x, rect.top() + 34.0),
				Vec2::splat(48.0),
			);
			let icon = entry_icon(entry.is_dir, entry.is_symlink, entry.mode, &entry.path);
			paint_icon(painter, icon_rect, icon, self.palette.accent, self.palette.ink_dim);

			let galley = ellipsize(
				painter,
				&entry.name,
				FontId::proportional(12.0),
				self.palette.ink,
				rect.width() - 10.0,
			);
			painter.galley(
				pos2(rect.center().x - galley.size().x * 0.5, rect.top() + 68.0),
				galley,
				self.palette.ink,
			);
		}
		resp
	}

	fn render_toolbar(&mut self, ctx: &egui::Context) {
		egui::TopBottomPanel::top("toolbar")
			.exact_height(46.0)
			.frame(
				Frame::NONE
					.fill(self.palette.surface)
					.inner_margin(Margin::symmetric(10, 6))
					.stroke(Stroke::new(1.0_f32, self.palette.line)),
			)
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 5.0;

					let can_back = self.tab().history_idx > 0;
					let can_fwd = self.tab().history_idx + 1 < self.tab().history.len();
					if ui.add_enabled(can_back, egui::Button::new("◀")).on_hover_text("Back").clicked() {
						self.go_back();
					}
					if ui.add_enabled(can_fwd, egui::Button::new("▶")).on_hover_text("Forward").clicked() {
						self.go_forward();
					}
					if ui.button("↻").on_hover_text("Refresh").clicked() {
						self.reload_active();
					}

					let path_bar_w = (ui.available_width() - 310.0).max(160.0);
					if self.editing_path {
						let resp = ui.add_sized(
							[path_bar_w, 26.0],
							egui::TextEdit::singleline(&mut self.path_input)
								.vertical_align(Align::Center)
								.margin(Margin::symmetric(8, 4)),
						);
						if self.focus_path_input {
							resp.request_focus();
							self.focus_path_input = false;
						}
						if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
							let p = PathBuf::from(self.path_input.trim());
							if p.is_dir() {
								self.navigate_to(p, None);
							} else {
								self.status_msg = Some("Directory not found".to_string());
							}
							self.editing_path = false;
						} else if ui.input(|i| i.key_pressed(Key::Escape)) {
							self.editing_path = false;
						}
					} else {
						Frame::NONE
							.fill(self.palette.paper)
							.corner_radius(CornerRadius::same(6))
							.stroke(Stroke::new(1.0_f32, self.palette.line))
							.inner_margin(Margin::symmetric(8, 3))
							.show(ui, |ui| {
								ui.set_width(path_bar_w - 18.0);
								ui.set_height(20.0);
								ui.horizontal_centered(|ui| {
									ui.spacing_mut().item_spacing.x = 2.0;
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
											self.palette.ink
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
									ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
										if ui.add(egui::Button::new(RichText::new("Edit").size(11.0).color(self.palette.ink_dim)).frame(false))
											.on_hover_text("Edit path (Ctrl+L)")
											.clicked()
										{
											self.path_input = self.tab().cwd.to_string_lossy().into_owned();
											self.editing_path = true;
											self.focus_path_input = true;
										}
									});
								});
							});
					}

					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						if ui.selectable_label(self.show_preview, "Preview").on_hover_text("Toggle preview (F3)").clicked() {
							self.show_preview = !self.show_preview;
							self.last_preview_path = None;
						}

						for (mode, icon, tip) in [
							(ViewMode::Columns, ToolbarIcon::Columns, "Columns view"),
							(ViewMode::List, ToolbarIcon::List, "List view"),
							(ViewMode::Grid, ToolbarIcon::Grid, "Grid view"),
						] {
							let active = self.view_mode == mode;
							let (rect, resp) = ui.allocate_exact_size(Vec2::new(28.0, 26.0), Sense::click());
							if ui.is_rect_visible(rect) {
								let painter = ui.painter();
								let bg = if active {
									self.palette.accent.gamma_multiply(0.22)
								} else if resp.hovered() {
									self.palette.surface_hover
								} else {
									self.palette.surface_alt
								};
								let stroke_c = if active { self.palette.accent } else { self.palette.line };
								painter.rect_filled(rect, CornerRadius::same(6), bg);
								painter.rect_stroke(
									rect,
									CornerRadius::same(6),
									Stroke::new(1.0_f32, stroke_c),
									egui::StrokeKind::Inside,
								);
								paint_toolbar_icon(
									painter,
									rect.shrink(4.0),
									icon,
									if active { self.palette.accent } else { self.palette.ink_dim },
								);
							}
							if resp.on_hover_text(tip).clicked() {
								self.view_mode = mode;
								if mode == ViewMode::Columns {
									self.last_preview_path = None;
								}
							}
						}

						let resp = ui.add_sized(
							[140.0, 26.0],
							egui::TextEdit::singleline(&mut self.tab_mut().filter)
								.vertical_align(Align::Center)
								.margin(Margin::symmetric(8, 4))
								.hint_text("Search (/)"),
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
				.exact_height(30.0)
				.frame(
					Frame::NONE
						.fill(self.palette.paper)
						.inner_margin(Margin::symmetric(10, 4))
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
							Frame::NONE
								.fill(if selected { self.palette.surface_alt } else { Color32::TRANSPARENT })
								.stroke(Stroke::new(
									1.0_f32,
									if selected { self.palette.accent.gamma_multiply(0.6) } else { self.palette.line },
								))
								.corner_radius(CornerRadius::same(6))
								.inner_margin(Margin::symmetric(8, 2))
								.show(ui, |ui| {
									ui.horizontal(|ui| {
										if ui.add(egui::Button::new(RichText::new(name).size(12.0)).frame(false)).clicked() {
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
			.default_width(185.0)
			.resizable(false)
			.frame(
				Frame::NONE
					.fill(self.palette.surface)
					.inner_margin(Margin::symmetric(8, 10))
					.stroke(Stroke::new(1.0_f32, self.palette.line)),
			)
			.show(ctx, |ui| {
				ui.label(RichText::new("Places").size(11.5).strong().color(self.palette.ink_dim));
				ui.add_space(4.0);

				let places: Vec<(&str, Option<PathBuf>)> = vec![
					("Home", dirs::home_dir()),
					("Desktop", dirs::desktop_dir()),
					("Documents", dirs::document_dir()),
					("Downloads", dirs::download_dir()),
					("Music", dirs::audio_dir()),
					("Pictures", dirs::picture_dir()),
					("Videos", dirs::video_dir()),
				];
				for (label, path_opt) in places {
					let Some(path) = path_opt else {
						continue;
					};
					let active = self.tab().cwd == path;
					if self.paint_sidebar_row(ui, label, active).clicked() {
						self.navigate_to(path, None);
					}
				}

				ui.add_space(12.0);
				ui.label(RichText::new("Devices").size(11.5).strong().color(self.palette.ink_dim));
				ui.add_space(4.0);
				let root = PathBuf::from("/");
				let root_active = self.tab().cwd == root;
				if self.paint_sidebar_row(ui, "Root /", root_active).clicked() {
					self.navigate_to(root, None);
				}

				ui.add_space(16.0);
				ui.separator();
				ui.add_space(6.0);
				if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("+ New Folder")).clicked() {
					self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: true });
				}
				if ui.add_sized([ui.available_width(), 28.0], egui::Button::new("+ New File")).clicked() {
					self.modal = Some(ModalKind::NewEntry { name: String::new(), is_dir: false });
				}
				if ui
					.add_sized(
						[ui.available_width(), 28.0],
						egui::Button::new(if self.show_hidden { "Hide Hidden" } else { "Show Hidden" }),
					)
					.clicked()
				{
					self.show_hidden = !self.show_hidden;
					self.reload_active();
				}
			});
	}

	fn render_status(&self, ctx: &egui::Context) {
		egui::TopBottomPanel::bottom("status")
			.exact_height(26.0)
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
					ui.label(RichText::new(format!("{total} items")).size(11.5).color(self.palette.ink_dim));
					if !tab.selected.is_empty() {
						ui.separator();
						ui.label(
							RichText::new(format!("{} selected", tab.selected.len()))
								.size(11.5)
								.color(self.palette.accent),
						);
					}
					if let Some(entry) = tab.current_entry() {
						ui.separator();
						ui.label(
							RichText::new(format!("\"{}\" ({})", entry.name, entry.size_label()))
								.size(11.5)
								.color(self.palette.ink_dim),
						);
					}
					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						if let Some(msg) = &self.status_msg {
							ui.label(RichText::new(msg).size(11.5).color(self.palette.accent));
						} else if let Some(cb) = &self.clipboard {
							let op = if cb.cut { "CUT" } else { "COPIED" };
							ui.label(
								RichText::new(format!("{op}: {} item(s) — Ctrl+V / p to paste", cb.paths.len()))
									.size(11.5)
									.color(self.palette.warning),
							);
						}
					});
				});
			});
	}

	fn attach_entry_interactions(&mut self, resp: &egui::Response, vis_idx: usize, entry: &FileEntry) {
		if resp.clicked() {
			self.tab_mut().cursor = vis_idx;
		}
		if resp.double_clicked() {
			self.tab_mut().cursor = vis_idx;
			self.activate_current();
		}
		resp.context_menu(|ui| {
			if ui.button("Open").clicked() {
				self.tab_mut().cursor = vis_idx;
				self.activate_current();
				ui.close_menu();
			}
			if ui.button("Copy").clicked() {
				self.clipboard = Some(Clipboard { cut: false, paths: vec![entry.path.clone()] });
				ui.close_menu();
			}
			if ui.button("Cut").clicked() {
				self.clipboard = Some(Clipboard { cut: true, paths: vec![entry.path.clone()] });
				ui.close_menu();
			}
			if ui.button("Rename").clicked() {
				self.modal = Some(ModalKind::Rename {
					target: entry.path.clone(),
					name: entry.name.clone(),
				});
				ui.close_menu();
			}
			if ui.button(RichText::new("Move to Trash").color(self.palette.danger)).clicked() {
				self.modal = Some(ModalKind::ConfirmDelete { targets: vec![entry.path.clone()] });
				ui.close_menu();
			}
		});
	}

	fn render_grid_view(&mut self, ui: &mut egui::Ui) {
		if let Some(err) = self.tab().load_error.clone() {
			ui.label(RichText::new(err).color(self.palette.danger));
			return;
		}
		let visible = self.tab().filtered_indices();
		let cursor = self.tab().cursor;
		let entries = self.tab().entries.clone();
		let selected_set = self.tab().selected.clone();

		let cols = ((ui.available_width() - 12.0) / 112.0).floor().max(1.0) as usize;
		ScrollArea::vertical().id_salt("grid_scroll").show(ui, |ui| {
			for chunk in visible.chunks(cols).enumerate() {
				let (row_idx, slice) = chunk;
				ui.horizontal(|ui| {
					ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
					for (col_idx, &entry_idx) in slice.iter().enumerate() {
						let vis_idx = row_idx * cols + col_idx;
						let entry = &entries[entry_idx];
						let is_cur = vis_idx == cursor;
						let is_marked = selected_set.contains(&entry.path);
						let resp = self.paint_grid_tile(ui, entry, is_cur, is_marked);
						if is_cur {
							resp.scroll_to_me(Some(Align::Center));
						}
						self.attach_entry_interactions(&resp, vis_idx, entry);
					}
				});
				ui.add_space(4.0);
			}
		});
	}

	fn render_list_view(&mut self, ui: &mut egui::Ui) {
		if let Some(err) = self.tab().load_error.clone() {
			ui.label(RichText::new(err).color(self.palette.danger));
			return;
		}
		// Sortable column header like Nemo
		ui.horizontal(|ui| {
			let w = ui.available_width();
			let name_w = (w * 0.54).max(160.0);
			let size_w = (w * 0.16).max(70.0);
			if ui.add_sized([name_w, 24.0], egui::Button::new("Name").frame(false)).clicked() {
				if self.sort_by == SortBy::Name {
					self.sort_reverse = !self.sort_reverse;
				} else {
					self.sort_by = SortBy::Name;
					self.sort_reverse = false;
				}
				self.reload_active();
			}
			if ui.add_sized([size_w, 24.0], egui::Button::new("Size").frame(false)).clicked() {
				if self.sort_by == SortBy::Size {
					self.sort_reverse = !self.sort_reverse;
				} else {
					self.sort_by = SortBy::Size;
					self.sort_reverse = false;
				}
				self.reload_active();
			}
			if ui.add(egui::Button::new("Date Modified").frame(false)).clicked() {
				if self.sort_by == SortBy::Modified {
					self.sort_reverse = !self.sort_reverse;
				} else {
					self.sort_by = SortBy::Modified;
					self.sort_reverse = false;
				}
				self.reload_active();
			}
		});
		ui.separator();

		let visible = self.tab().filtered_indices();
		let cursor = self.tab().cursor;
		let entries = self.tab().entries.clone();
		let selected_set = self.tab().selected.clone();

		ScrollArea::vertical().id_salt("list_scroll").show(ui, |ui| {
			for (vis_idx, &entry_idx) in visible.iter().enumerate() {
				let entry = &entries[entry_idx];
				let is_cur = vis_idx == cursor;
				let is_marked = selected_set.contains(&entry.path);
				let icon = entry_icon(entry.is_dir, entry.is_symlink, entry.mode, &entry.path);
				let meta = format!("{:>9}   {}", entry.size_label(), entry.modified_label());
				let resp = self.paint_icon_row(ui, icon, &entry.name, Some(&meta), is_cur, is_marked, false);
				if is_cur {
					resp.scroll_to_me(Some(Align::Center));
				}
				self.attach_entry_interactions(&resp, vis_idx, entry);
			}
		});
	}

	fn render_columns_view(&mut self, ui: &mut egui::Ui) {
		let avail = ui.available_size();
		let gap = 8.0;
		let parent_w = (avail.x * 0.20).max(120.0);
		let current_w = (avail.x * 0.42).max(200.0);
		let preview_w = (avail.x - parent_w - current_w - gap * 2.0).max(180.0);

		ui.horizontal_top(|ui| {
			ui.spacing_mut().item_spacing.x = gap;
			Frame::NONE
				.fill(self.palette.surface)
				.corner_radius(CornerRadius::same(8))
				.stroke(Stroke::new(1.0_f32, self.palette.line))
				.inner_margin(Margin::same(6))
				.show(ui, |ui| {
					ui.set_min_size(Vec2::new(parent_w - 12.0, avail.y - 12.0));
					ui.set_max_width(parent_w - 12.0);
					ScrollArea::vertical().id_salt("parent_scroll").show(ui, |ui| {
						let cur_cwd = self.tab().cwd.clone();
						for entry in self.tab().parent_entries.clone() {
							let active = entry.path == cur_cwd;
							let icon = entry_icon(entry.is_dir, entry.is_symlink, entry.mode, &entry.path);
							let resp = self.paint_icon_row(ui, icon, &entry.name, None, active, false, !active);
							if resp.clicked() && entry.is_dir {
								self.navigate_to(entry.path, None);
							}
						}
					});
				});

			Frame::NONE
				.fill(self.palette.surface)
				.corner_radius(CornerRadius::same(8))
				.stroke(Stroke::new(1.0_f32, self.palette.line))
				.inner_margin(Margin::same(6))
				.show(ui, |ui| {
					ui.set_min_size(Vec2::new(current_w - 12.0, avail.y - 12.0));
					ui.set_max_width(current_w - 12.0);
					let visible = self.tab().filtered_indices();
					let cursor = self.tab().cursor;
					let entries = self.tab().entries.clone();
					let selected_set = self.tab().selected.clone();
					ScrollArea::vertical().id_salt("col_cur_scroll").show(ui, |ui| {
						for (vis_idx, &entry_idx) in visible.iter().enumerate() {
							let entry = &entries[entry_idx];
							let is_cur = vis_idx == cursor;
							let is_marked = selected_set.contains(&entry.path);
							let icon = entry_icon(entry.is_dir, entry.is_symlink, entry.mode, &entry.path);
							let size_str = entry.size_label();
							let resp = self.paint_icon_row(ui, icon, &entry.name, Some(&size_str), is_cur, is_marked, false);
							if is_cur {
								resp.scroll_to_me(Some(Align::Center));
							}
							self.attach_entry_interactions(&resp, vis_idx, entry);
						}
					});
				});

			self.render_preview_pane(ui, preview_w, avail.y);
		});
	}

	fn render_preview_pane(&mut self, ui: &mut egui::Ui, width: f32, height: f32) {
		Frame::NONE
			.fill(self.palette.surface)
			.corner_radius(CornerRadius::same(8))
			.stroke(Stroke::new(1.0_f32, self.palette.line))
			.inner_margin(Margin::same(10))
			.show(ui, |ui| {
				ui.set_min_size(Vec2::new((width - 20.0).max(120.0), (height - 20.0).max(120.0)));
				ui.set_max_width((width - 20.0).max(120.0));

				if let Some(entry) = self.tab().current_entry().cloned() {
					ui.label(RichText::new(&entry.name).size(14.0).strong().color(self.palette.ink));
					ui.label(
						RichText::new(format!("{} · {} · {}", entry.size_label(), entry.mode_label(), entry.modified_label()))
							.monospace()
							.size(11.0)
							.color(self.palette.ink_dim),
					);
					ui.separator();
				}

				ScrollArea::both().id_salt("preview_scroll").show(ui, |ui| match &self.preview_kind {
					PreviewKind::Empty => {
						ui.label(RichText::new("No preview").color(self.palette.ink_dim));
					}
					PreviewKind::Directory(items) => {
						for item in items {
							let icon = if item.is_dir { IconKind::Folder } else { IconKind::GenericFile };
							let _ = self.paint_icon_row(ui, icon, &item.name, None, false, false, !item.is_dir);
						}
					}
					PreviewKind::Image { size, .. } => {
						if let Some(tex) = &self.preview_texture {
							let tex_size = tex.size_vec2();
							let max_w = (width - 36.0).max(64.0);
							let max_h = (height - 120.0).max(64.0);
							let scale = (max_w / tex_size.x).min(max_h / tex_size.y).min(1.0);
							ui.add(egui::Image::new(tex).fit_to_exact_size(tex_size * scale).sense(Sense::hover()));
							ui.label(RichText::new(format!("{} × {} px", size[0], size[1])).size(11.0).color(self.palette.ink_dim));
						}
					}
					PreviewKind::Text(lines) => {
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
					}
					PreviewKind::Binary(msg) => {
						ui.label(RichText::new(msg).monospace().color(self.palette.ink_dim));
					}
					PreviewKind::Error(err) => {
						ui.label(RichText::new(err).color(self.palette.danger));
					}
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
			ModalKind::ConfirmDelete { .. } => "Move to Trash",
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
				if self.view_mode == ViewMode::Columns {
					self.render_columns_view(ui);
				} else if self.show_preview {
					let avail = ui.available_size();
					let main_w = (avail.x * 0.64).max(300.0);
					let prev_w = (avail.x - main_w - 10.0).max(180.0);
					ui.horizontal_top(|ui| {
						ui.allocate_ui_with_layout(
							Vec2::new(main_w, avail.y),
							Layout::top_down(Align::LEFT),
							|ui| match self.view_mode {
								ViewMode::Grid => self.render_grid_view(ui),
								ViewMode::List => self.render_list_view(ui),
								ViewMode::Columns => {}
							},
						);
						self.render_preview_pane(ui, prev_w, avail.y);
					});
				} else {
					match self.view_mode {
						ViewMode::Grid => self.render_grid_view(ui),
						ViewMode::List => self.render_list_view(ui),
						ViewMode::Columns => {}
					}
				}
			});

		self.render_modal(ctx);
	}
}

fn ellipsize(
	painter: &egui::Painter,
	text: &str,
	font: FontId,
	color: Color32,
	max_w: f32,
) -> std::sync::Arc<egui::Galley> {
	let g = painter.layout_no_wrap(text.to_string(), font.clone(), color);
	if g.size().x <= max_w {
		return g;
	}
	let mut clipped: String = text.chars().take(48).collect();
	while clipped.len() > 1 {
		clipped.pop();
		let cand = format!("{clipped}…");
		let g2 = painter.layout_no_wrap(cand, font.clone(), color);
		if g2.size().x <= max_w {
			return g2;
		}
	}
	g
}
