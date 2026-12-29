//! How the window looks: side bar, toolbar, the three views of a folder, the preview.

use std::path::{Path, PathBuf};

use eframe::egui::{
	self, Align, Align2, Color32, CornerRadius, Frame, Id, Key, Layout, Margin, Painter, Rect,
	Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, text::LayoutJob, vec2,
};

use crate::app::{ModalKind, TorenYaziApp, ViewMode, name_of, things};
use crate::drives::{self, Drive};
use crate::fs_worker::{FileEntry, SortBy, format_size, is_archive_path, trash_files_dir};
use crate::icons;
use crate::jobs::Work;
use crate::preview::PreviewKind;
use crate::settings::save_bookmarks;
use crate::theme::{strong, text};

const TILE: Vec2 = vec2(116.0, 126.0);
const ROW: f32 = 32.0;
const BAR: f32 = 30.0;
/// How wide the side bar and how high the toolbar is.
const SIDE: f32 = 196.0;
const TOP: f32 = 50.0;

impl TorenYaziApp {
	pub fn draw(&mut self, ctx: &egui::Context) {
		let wide = ctx.screen_rect().width();
		// The toolbar and the side bar are one frame around the files
		self.toolbar(ctx);
		if wide >= 620.0 {
			self.sidebar(ctx);
		}
		if self.tabs.len() > 1 {
			self.tab_bar(ctx);
		}
		if !self.tab().filter.is_empty() {
			self.where_to_search(ctx);
		}
		self.status(ctx);
		if self.settings.preview && self.settings.view != ViewMode::Columns && wide >= 780.0 {
			egui::SidePanel::right("preview")
				.default_width(300.0)
				.width_range(220.0..=560.0)
				.show_separator_line(false)
				.frame(Frame::NONE.fill(self.theme.paper).inner_margin(Margin::same(16)))
				.show(ctx, |ui| {
					let edge = ui.max_rect().expand(16.0);
					let line = Stroke::new(1.0_f32, self.theme.line.gamma_multiply(0.6));
					ui.painter().with_clip_rect(edge).vline(edge.left() + 0.5, edge.y_range(), line);
					self.preview(ui);
				});
		}
		egui::CentralPanel::default()
			.frame(Frame::NONE.fill(self.theme.paper).inner_margin(Margin::symmetric(12, 4)))
			.show(ctx, |ui| {
				if self.nothing_to_show(ui) {
					return;
				}
				match self.settings.view {
					ViewMode::Grid => self.grid(ui),
					ViewMode::List => self.list(ui),
					ViewMode::Columns => self.columns(ui),
				}
			});
		if wide >= 620.0 && self.theme.round > 0 {
			self.inner_corner(ctx);
		}
		self.ghost(ctx);
	}

	/// Where the toolbar and the side bar meet, the files have a round corner.
	fn inner_corner(&self, ctx: &egui::Context) {
		let round = self.theme.round + 4;
		let size = Vec2::splat(round as f32);
		let corner = Rect::from_min_size(pos2(SIDE, TOP), size);
		let p = ctx.layer_painter(egui::LayerId::background());
		p.rect_filled(corner, CornerRadius::ZERO, self.theme.surface);
		p.rect_filled(corner, CornerRadius { nw: round, ..CornerRadius::ZERO }, self.theme.paper);
	}

	// ── Side bar ──────────────────────────────────────────────────────────────

	fn sidebar(&mut self, ctx: &egui::Context) {
		let t = self.theme.clone();
		let trash = trash_files_dir();
		let mut drops: Vec<(Rect, PathBuf)> = Vec::new();
		let mut go = None;
		let (mut unpin, mut empty, mut connect) = (None, false, false);
		let (mut eject, mut plug): (Option<Drive>, Option<String>) = (None, None);
		let mut trash_rect = Rect::NOTHING;
		let panel = egui::SidePanel::left("places")
			.exact_width(SIDE)
			.resizable(false)
			.show_separator_line(false)
			.frame(Frame::NONE.fill(t.surface).inner_margin(Margin {
				left: 10,
				right: 10,
				top: 2,
				bottom: 12,
			}))
			.show(ctx, |ui| {
				ui.spacing_mut().item_spacing.y = 2.0;
				ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
					let mut row = |ui: &mut Ui, icon: &str, label: &str, dir: &Path| {
						let r = self.place(ui, icon, label, self.tab().cwd == dir);
						if r.clicked() {
							go = Some((dir.to_path_buf(), false));
						}
						if r.middle_clicked() {
							go = Some((dir.to_path_buf(), true));
						}
						r
					};
					if let Some(home) = dirs::home_dir() {
						let r = row(ui, icons::HOME, "Home", &home);
						drops.push((r.rect, home));
					}
					for (idx, dir) in self.bookmarks.iter().enumerate() {
						let r = row(ui, icons::place(dir), &name_of(dir), dir);
						drops.push((r.rect, dir.clone()));
						r.context_menu(|ui| {
							if ui.button("Unpin from the side bar").clicked() {
								unpin = Some(idx);
								ui.close_menu();
							}
						});
					}
					let r = row(ui, icons::TRASH, "Trash", &trash);
					trash_rect = r.rect;
					r.context_menu(|ui| {
						if ui.button(RichText::new("Empty the trash").color(t.danger)).clicked() {
							empty = true;
							ui.close_menu();
						}
					});
					ui.add_space(14.0);
					row(ui, icons::COMPUTER, "System", Path::new("/"));
					for drive in &self.drives {
						let icon = if drive.device.is_some() { icons::USB } else { icons::REMOTE };
						let here = drive.place.as_ref() == Some(&self.tab().cwd);
						let r = self.place(ui, icon, &drive.name, here);
						let button = Rect::from_center_size(
							pos2(r.rect.right() - 16.0, r.rect.center().y),
							Vec2::splat(24.0),
						);
						if drive.leaves && drive.place.is_some() {
							let out = ui.interact(button, Id::new(("eject", &drive.name)), Sense::click());
							let ink = if out.hovered() { t.ink } else { t.dim };
							ui.painter().rect_filled(button, t.corner(), t.surface);
							icons::glyph(ui.painter(), button.shrink(3.0), icons::EJECT, ink);
							if out.on_hover_text("Take it out safely").clicked() {
								eject = Some(drive.clone());
								continue;
							}
						}
						match &drive.place {
							Some(place) => {
								if r.clicked() {
									go = Some((place.clone(), false));
								}
								drops.push((r.rect, place.clone()));
							}
							None if r.clicked() => plug = drive.device.clone(),
							None => {}
						}
					}
					if self.place(ui, icons::ADD, "Connect to a server", false).clicked() {
						connect = true;
					}
				});
			});
		if let Some(drive) = eject {
			self.say(format!("Closing “{}”…", drive.name));
			drives::eject(drive, self.tx.clone(), ctx.clone());
		}
		if let Some(device) = plug {
			drives::open(device, self.tx.clone(), ctx.clone());
		}
		if connect {
			let empty = String::new;
			self.ask(ModalKind::Connect { address: empty(), user: empty(), password: empty() });
		}
		if empty {
			self.ask(ModalKind::ConfirmEmptyTrash);
		}
		if let Some(idx) = unpin {
			self.bookmarks.remove(idx);
			self.bookmarks_edited = true;
			save_bookmarks(&self.bookmarks);
		}
		if let Some((dir, new_tab)) = go {
			if new_tab {
				self.open_tab(dir);
			} else {
				self.navigate_to(dir, None);
			}
		}
		self.drop_on_sidebar(ctx, panel.response.rect, trash_rect, &drops);
	}

	fn place(&self, ui: &mut Ui, icon: &str, label: &str, active: bool) -> Response {
		let t = &self.theme;
		let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
		if ui.is_rect_visible(rect) {
			let p = ui.painter();
			if active || resp.hovered() {
				p.rect_filled(rect, t.corner(), if active { t.chosen() } else { t.raised });
			}
			let ink = if active { t.ink } else { t.dim };
			let at = Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(18.0));
			icons::glyph(p, at, icon, if active { t.accent } else { ink });
			let line = one_line(p, label, text(13.5), t.ink, rect.width() - 48.0);
			p.galley(pos2(rect.left() + 38.0, rect.center().y - line.size().y / 2.0), line, t.ink);
		}
		resp
	}

	/// Dropped on a folder it moves there, on the trash it goes there, and a folder
	/// dropped beside them is pinned.
	fn drop_on_sidebar(
		&mut self,
		ctx: &egui::Context,
		panel: Rect,
		trash: Rect,
		drops: &[(Rect, PathBuf)],
	) {
		let Some((entry, paths)) = self.dragging.clone() else { return };
		let Some(at) = ctx.input(|i| i.pointer.latest_pos()).filter(|p| panel.contains(*p)) else {
			return;
		};
		let folder = drops.iter().find(|(r, dir)| r.contains(at) && !paths.contains(dir));
		let pins = entry.is_dir && !self.bookmarks.contains(&entry.path);
		let mark = |rect: Rect, color: Color32| {
			let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("sidebar_drop"));
			let stroke = Stroke::new(2.0_f32, color);
			ctx.layer_painter(layer).rect_stroke(rect, self.theme.corner(), stroke, StrokeKind::Inside);
		};
		if trash.contains(at) {
			mark(trash, self.theme.danger);
		} else if let Some((rect, _)) = folder {
			mark(*rect, self.theme.accent);
		} else if pins {
			mark(panel.shrink(3.0), self.theme.accent);
		}
		if !ctx.input(|i| i.pointer.any_released()) {
			return;
		}
		self.dragging = None;
		if trash.contains(at) {
			self.trash_items(paths);
		} else if let Some((_, dir)) = folder {
			self.move_into(&paths, dir);
		} else if pins {
			self.pin(entry.path);
		}
	}

	fn pin(&mut self, dir: PathBuf) {
		self.say(format!("Pinned “{}”", name_of(&dir)));
		self.bookmarks.push(dir);
		self.bookmarks_edited = true;
		save_bookmarks(&self.bookmarks);
	}

	// ── Toolbar ───────────────────────────────────────────────────────────────

	fn toolbar(&mut self, ctx: &egui::Context) {
		egui::TopBottomPanel::top("toolbar")
			.exact_height(TOP)
			.show_separator_line(false)
			.frame(Frame::NONE.fill(self.theme.surface).inner_margin(Margin::symmetric(12, 10)))
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 2.0;
					let (idx, all) = (self.tab().history_idx, self.tab().history.len());
					if self.tool(ui, icons::BACK, "Back  Alt+←", idx > 0, false) {
						self.step(false);
					}
					if self.tool(ui, icons::FORWARD, "Forward  Alt+→", idx + 1 < all, false) {
						self.step(true);
					}
					let up = self.tab().cwd.parent().is_some();
					if self.tool(ui, icons::UP, "Up one folder  Backspace", up, false) {
						self.go_parent();
					}
					if self.tool(ui, icons::REFRESH, "Refresh  F5", true, false) {
						self.reload();
					}
					ui.add_space(6.0);
					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						ui.spacing_mut().item_spacing.x = 2.0;
						if self.close_button(ui) {
							ctx.send_viewport_cmd(egui::ViewportCommand::Close);
						}
						if self.tool(ui, icons::MINIMISE, "Minimise", true, false) {
							self.away.go(ctx);
						}
						ui.add_space(8.0);
						if self.tool(ui, icons::PREVIEW, "Preview  F3", true, self.settings.preview) {
							self.change(|s| s.preview = !s.preview);
						}
						ui.add_space(8.0);
						for (mode, icon, tip) in [
							(ViewMode::Columns, icons::COLUMNS, "Columns"),
							(ViewMode::List, icons::LIST, "List"),
							(ViewMode::Grid, icons::GRID, "Grid"),
						] {
							if self.tool(ui, icon, tip, true, self.settings.view == mode) {
								self.change(|s| s.view = mode);
							}
						}
						ui.add_space(8.0);
						if ui.available_width() > 330.0 {
							self.search(ui);
							ui.add_space(8.0);
						}
						ui.with_layout(Layout::left_to_right(Align::Center), |ui| self.path_bar(ui));
					});
				});
			});
	}

	fn tool(&self, ui: &mut Ui, icon: &str, tip: &str, enabled: bool, on: bool) -> bool {
		let t = &self.theme;
		let sense = if enabled { Sense::click() } else { Sense::hover() };
		let (rect, resp) = ui.allocate_exact_size(Vec2::splat(BAR), sense);
		if ui.is_rect_visible(rect) {
			let p = ui.painter();
			if on {
				p.rect_filled(rect, t.corner(), t.chosen());
			} else if enabled && resp.hovered() {
				p.rect_filled(rect, t.corner(), t.raised);
			}
			let color = match (enabled, on) {
				(false, _) => t.dim.gamma_multiply(0.35),
				(_, true) => t.accent,
				_ if resp.hovered() => t.ink,
				_ => t.dim,
			};
			icons::glyph(p, Rect::from_center_size(rect.center(), Vec2::splat(20.0)), icon, color);
		}
		resp.on_hover_text(tip).clicked()
	}

	/// Quiet like the others, and red under the pointer.
	fn close_button(&self, ui: &mut Ui) -> bool {
		let t = &self.theme;
		let (rect, resp) = ui.allocate_exact_size(Vec2::splat(BAR), Sense::click());
		let over = resp.hovered();
		if over {
			ui.painter().rect_filled(rect, t.corner(), t.danger);
		}
		let at = Rect::from_center_size(rect.center(), Vec2::splat(20.0));
		icons::glyph(ui.painter(), at, icons::CLOSE, if over { t.on_danger } else { t.dim });
		resp.on_hover_text("Close").clicked()
	}

	fn search(&mut self, ui: &mut Ui) {
		let t = self.theme.clone();
		let focused = ui.memory(|m| m.has_focus(Id::new("search")));
		let line = if focused { t.accent } else { Color32::TRANSPARENT };
		let (rect, _) = ui.allocate_exact_size(vec2(190.0, BAR), Sense::hover());
		ui.painter().rect(rect, t.corner(), t.paper, Stroke::new(1.0_f32, line), StrokeKind::Inside);
		let glass =
			Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), Vec2::splat(17.0));
		icons::glyph(ui.painter(), glass, icons::SEARCH, t.dim);
		let field = Rect::from_min_max(rect.min + vec2(30.0, 0.0), rect.max - vec2(6.0, 0.0));
		let resp = ui.put(
			field,
			egui::TextEdit::singleline(&mut self.tab_mut().filter)
				.id(Id::new("search"))
				.frame(false)
				.vertical_align(Align::Center)
				.hint_text("Search here"),
		);
		if resp.changed() {
			self.tab_mut().cursor = 0;
		}
		if self.focus_filter {
			resp.request_focus();
			self.focus_filter = false;
		}
		if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
			let tab = self.tab_mut();
			tab.filter.clear();
			tab.deep = false;
			resp.surrender_focus();
		}
	}

	fn path_bar(&mut self, ui: &mut Ui) {
		let t = self.theme.clone();
		if self.editing_path {
			let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), BAR), Sense::hover());
			let stroke = Stroke::new(1.0_f32, t.accent);
			ui.painter().rect(rect, t.corner(), t.paper, stroke, StrokeKind::Inside);
			let field = rect.shrink2(vec2(8.0, 0.0));
			let edit = egui::TextEdit::singleline(&mut self.path_input).frame(false);
			let resp = ui.put(field, edit.vertical_align(Align::Center));
			if self.focus_path_input {
				resp.request_focus();
				self.focus_path_input = false;
			}
			if ui.input(|i| i.key_pressed(Key::Escape)) {
				self.editing_path = false;
			} else if resp.lost_focus() {
				self.editing_path = false;
				if ui.input(|i| i.key_pressed(Key::Enter)) {
					let typed = self.path_input.trim().to_string();
					let dir = match (typed.strip_prefix('~'), dirs::home_dir()) {
						(Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
						_ => self.tab().cwd.join(typed),
					};
					self.navigate_to(dir, None);
				}
			}
			return;
		}

		let mut crumbs = crumbs(&self.tab().cwd);
		let wide = |ui: &Ui, s: &str| {
			let g = ui.painter().layout_no_wrap(s.to_string(), strong(14.0), t.ink);
			g.size().x + 30.0
		};
		let space = ui.available_width() - 24.0;
		let mut left_out = false;
		while crumbs.len() > 2
			&& crumbs.iter().map(|c| wide(ui, &c.0)).sum::<f32>() + if left_out { 30.0 } else { 0.0 }
				> space
		{
			crumbs.remove(1);
			left_out = true;
		}
		ui.spacing_mut().item_spacing.x = 0.0;
		let last = crumbs.len() - 1;
		let mut go = None;
		for (i, (label, dir)) in crumbs.iter().enumerate() {
			let color = if i == last { t.ink } else { t.dim };
			let font = if i == last { strong(14.0) } else { text(14.0) };
			let max = (space / (last + 1) as f32).max(60.0);
			let g = one_line(ui.painter(), label, font, color, max);
			let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 12.0, BAR), Sense::click());
			if resp.hovered() && i != last {
				ui.painter().rect_filled(rect, t.corner(), t.raised);
			}
			ui.painter().galley(pos2(rect.left() + 6.0, rect.center().y - g.size().y / 2.0), g, color);
			if resp.clicked() {
				if i == last {
					self.edit_path();
				} else {
					go = Some(dir.clone());
				}
			}
			if i != last {
				let (sep, _) = ui.allocate_exact_size(vec2(16.0, BAR), Sense::hover());
				if i == 0 && left_out {
					ui.painter().text(sep.center(), Align2::CENTER_CENTER, "…", text(14.0), t.dim);
				} else {
					let at = Rect::from_center_size(sep.center(), Vec2::splat(16.0));
					icons::glyph(ui.painter(), at, icons::CRUMB, t.dim.gamma_multiply(0.7));
				}
			}
		}
		let rest = vec2(ui.available_width().max(0.0), BAR);
		if rest.x > 4.0 {
			let (_, resp) = ui.allocate_exact_size(rest, Sense::click());
			if resp.on_hover_text("Type a folder  Ctrl+L").clicked() {
				self.edit_path();
			}
		}
		if let Some(dir) = go {
			self.navigate_to(dir, None);
		}
	}

	fn tab_bar(&mut self, ctx: &egui::Context) {
		let t = self.theme.clone();
		let (mut go, mut close, mut new) = (None, None, false);
		egui::TopBottomPanel::top("tabs")
			.exact_height(36.0)
			.show_separator_line(false)
			.frame(Frame::NONE.fill(t.paper).inner_margin(Margin::symmetric(12, 2)))
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 4.0;
					let each =
						((ui.available_width() - 40.0) / self.tabs.len() as f32 - 4.0).clamp(60.0, 190.0);
					for (idx, tab) in self.tabs.iter().enumerate() {
						let active = idx == self.active_tab;
						let (rect, resp) = ui.allocate_exact_size(vec2(each, BAR), Sense::click());
						let p = ui.painter();
						if active || resp.hovered() {
							p.rect_filled(rect, t.corner(), if active { t.raised } else { t.surface });
						}
						let ink = if active { t.ink } else { t.dim };
						let g = one_line(p, &label_of(&tab.cwd), text(13.0), ink, each - 42.0);
						p.galley(pos2(rect.left() + 12.0, rect.center().y - g.size().y / 2.0), g, ink);
						let x =
							Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), Vec2::splat(20.0));
						let shut = ui.interact(x, Id::new(("close_tab", idx)), Sense::click());
						if active || resp.hovered() || shut.hovered() {
							let ink = if shut.hovered() { t.ink } else { t.dim };
							icons::glyph(ui.painter(), x.shrink(2.0), icons::CLOSE, ink);
						}
						if shut.clicked() || resp.middle_clicked() {
							close = Some(idx);
						} else if resp.clicked() {
							go = Some(idx);
						}
					}
					new = self.tool(ui, icons::ADD, "New tab  Ctrl+T", true, false);
				});
			});
		if let Some(idx) = close {
			self.close_tab(idx);
		} else if let Some(idx) = go {
			self.go_tab(idx);
		} else if new {
			self.open_tab(self.tab().cwd.clone());
		}
	}

	/// Below the search: whether it is for this folder only.
	fn where_to_search(&mut self, ctx: &egui::Context) {
		let t = self.theme.clone();
		egui::TopBottomPanel::top("where_to_search")
			.exact_height(34.0)
			.show_separator_line(false)
			.frame(Frame::NONE.fill(t.paper).inner_margin(Margin::symmetric(12, 2)))
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					ui.spacing_mut().item_spacing.x = 4.0;
					for (deep, label) in [(false, "In this folder"), (true, "And in all folders inside")] {
						let on = self.tab().deep == deep;
						let ink = if on { t.ink } else { t.dim };
						let g = ui.painter().layout_no_wrap(label.to_string(), text(13.0), ink);
						let (rect, resp) = ui.allocate_exact_size(g.size() + vec2(20.0, 10.0), Sense::click());
						if on || resp.hovered() {
							let fill = if on { t.chosen() } else { t.raised };
							ui.painter().rect_filled(rect, t.corner(), fill);
						}
						ui.painter().galley(rect.min + vec2(10.0, 5.0), g, ink);
						if resp.clicked() {
							self.tab_mut().deep = deep;
						}
					}
				});
			});
	}

	fn status(&mut self, ctx: &egui::Context) {
		let t = self.theme.clone();
		let mut undo = false;
		egui::TopBottomPanel::bottom("status")
			.exact_height(30.0)
			.show_separator_line(false)
			.frame(Frame::NONE.fill(t.paper).inner_margin(Margin::symmetric(16, 4)))
			.show(ctx, |ui| {
				ui.horizontal_centered(|ui| {
					let tab = self.tab();
					let chosen: Vec<&FileEntry> = tab.chosen().collect();
					let left = if !chosen.is_empty() {
						let size: u64 = chosen.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
						let size = if size > 0 { format!(", {}", format_size(size)) } else { String::new() };
						format!("{} selected{size}", chosen.len())
					} else {
						let n = tab.filtered_indices().len();
						let count = format!("{n} item{}", if n == 1 { "" } else { "s" });
						match tab.current_entry() {
							Some(e) if e.is_dir => format!("{count}  ·  {}", e.name),
							Some(e) => format!("{count}  ·  {}  ·  {}", e.name, e.size_label()),
							None => count,
						}
					};
					let max = ui.available_width() * 0.6;
					let g = one_line(ui.painter(), &left, text(12.5), t.dim, max);
					ui.label(g);
					ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
						if !self.jobs.is_empty() {
							self.work(ui);
							return;
						}
						if let Some((_, true)) = self.message() {
							let word = egui::Label::new(RichText::new("Undo").size(12.5).color(t.accent));
							let word = ui.add(word.sense(Sense::click()));
							undo = word.on_hover_text("Ctrl+Z").clicked();
						}
						let say = match (self.message(), &self.clipboard) {
							(Some((m, _)), _) => Some((m.to_string(), t.ink)),
							(None, Some(cb)) => {
								let what = if cb.cut { "to move" } else { "to copy" };
								Some((format!("{} {what} here  Ctrl+V", things(&cb.paths)), t.dim))
							}
							_ => None,
						};
						if let Some((words, ink)) = say {
							ui.label(one_line(ui.painter(), &words, text(12.5), ink, ui.available_width()));
						}
					});
				});
			});
		if undo {
			self.undo();
		}
	}

	/// How far the work is that goes on beside the window, with a way to stop it.
	fn work(&self, ui: &mut Ui) {
		use std::sync::atomic::Ordering::Relaxed;
		let t = &self.theme;
		let Some(job) = self.jobs.first() else { return };
		// what is done at once does not flash by
		if job.started.elapsed().as_millis() < 250 {
			return;
		}
		let stopping = job.progress.stop.load(Relaxed);
		if !stopping && self.tool(ui, icons::CLOSE, "Stop", true, false) {
			job.progress.stop.store(true, Relaxed);
		}
		let (done, total) = (job.progress.done.load(Relaxed), job.progress.total.load(Relaxed));
		let (rect, _) = ui.allocate_exact_size(vec2(120.0, 6.0), Sense::hover());
		ui.painter().rect_filled(rect, CornerRadius::same(3), t.hover);
		let part = if total > 0 {
			(0.0, (done as f32 / total as f32).min(1.0))
		} else {
			// not known how much there is: a piece that goes to and fro
			let at = (job.started.elapsed().as_secs_f32() * 1.6).sin() * 0.35 + 0.35;
			(at, at + 0.3)
		};
		let x = rect.left() + part.0 * rect.width()..=rect.left() + part.1 * rect.width();
		let bar = Rect::from_x_y_ranges(x, rect.y_range());
		ui.painter().rect_filled(bar, CornerRadius::same(3), t.accent);
		let mut words = if stopping { "Stopping…".to_string() } else { job.label.clone() };
		if total > 0 && !stopping {
			words = format!("{words}  ·  {} of {}", format_size(done), format_size(total));
			let secs = job.started.elapsed().as_secs_f64();
			if done > 0 && secs > 2.0 {
				let left = (total.saturating_sub(done)) as f64 / (done as f64 / secs);
				words = format!("{words}  ·  {} left", span(left));
			}
		}
		if self.jobs.len() > 1 {
			words = format!("{words}  (and {} more)", self.jobs.len() - 1);
		}
		ui.label(one_line(ui.painter(), &words, text(12.5), t.ink, ui.available_width()));
	}

	// ── The folder ────────────────────────────────────────────────────────────

	/// Says why there is nothing, where there is nothing.
	fn nothing_to_show(&mut self, ui: &mut Ui) -> bool {
		let tab = self.tab();
		if !tab.filtered_indices().is_empty() {
			return false;
		}
		let stalled = !tab.loaded
			&& tab.load_error.is_none()
			&& tab.load_started.is_some_and(|at| at.elapsed() >= self.stall_after);
		let (title, more) = if let Some(e) = &tab.load_error {
			("This folder cannot be shown".to_string(), e.clone())
		} else if !tab.loaded && tab.deep && !tab.filter.is_empty() {
			("Searching…".to_string(), String::new())
		} else if stalled {
			(
				format!("“{}” is not answering", name_of(&tab.cwd)),
				"You can go back or open another folder".to_string(),
			)
		} else if !tab.loaded {
			if let Some(at) = tab.load_started {
				let left = self.stall_after.saturating_sub(at.elapsed());
				ui.ctx().request_repaint_after(left);
			}
			return true;
		} else if !tab.filter.is_empty() {
			(
				format!("Nothing here is called “{}”", tab.filter),
				if tab.deep { "Escape shows all again" } else { "It may be in a folder inside" }
					.to_string(),
			)
		} else if self.is_in_trash() {
			("The trash is empty".to_string(), String::new())
		} else {
			("This folder is empty".to_string(), "Right-click to make something new".to_string())
		};
		self.menu_of_the_folder(ui);
		let at = ui.max_rect().center() - vec2(0.0, 30.0);
		let t = &self.theme;
		let p = ui.painter();
		p.text(at, Align2::CENTER_CENTER, title, strong(16.0), t.ink);
		p.text(at + vec2(0.0, 26.0), Align2::CENTER_CENTER, more, text(13.5), t.dim);
		true
	}

	/// Rows of one height; only those on the screen are drawn.
	fn rows(
		&mut self,
		ui: &mut Ui,
		id: &str,
		count: usize,
		height: f32,
		show: Option<usize>,
		mut draw: impl FnMut(&mut Self, &mut Ui, usize, Rect),
	) {
		ScrollArea::vertical().id_salt((id, self.active_tab)).auto_shrink(false).show_viewport(
			ui,
			|ui, seen| {
				let width = ui.available_width() - 8.0;
				let top = ui.max_rect().min;
				ui.set_height(count as f32 * height + 8.0);
				let row =
					|n: usize| Rect::from_min_size(top + vec2(0.0, n as f32 * height), vec2(width, height));
				let first = (seen.min.y / height).floor().max(0.0) as usize;
				let end = ((seen.max.y / height).ceil().max(0.0) as usize).min(count);
				for n in first..end {
					draw(self, ui, n, row(n));
				}
				if let Some(n) = show {
					ui.scroll_to_rect(row(n), None);
				}
			},
		);
	}

	fn grid(&mut self, ui: &mut Ui) {
		let moved = self.cursor_moved();
		let shown = self.tab().filtered_indices();
		let entries = self.tab().entries.clone();
		let width = ui.available_width() - 8.0;
		let cols = (width / TILE.x).floor().max(1.0) as usize;
		let pitch = width / cols as f32;
		self.grid_cols = cols;
		self.menu_of_the_folder(ui);
		let show = moved.then(|| self.tab().cursor / cols);
		self.rows(ui, "grid", shown.len().div_ceil(cols), TILE.y + 6.0, show, |me, ui, n, row| {
			for col in 0..cols {
				let Some(&at) = shown.get(n * cols + col) else { break };
				let center = pos2(row.left() + (col as f32 + 0.5) * pitch, row.center().y);
				let rect = Rect::from_center_size(center, TILE);
				me.tile(ui, rect, n * cols + col, &entries[at]);
			}
		});
	}

	fn tile(&mut self, ui: &mut Ui, rect: Rect, idx: usize, entry: &FileEntry) {
		let resp = ui.interact(rect, Id::new(("tile", &entry.path)), Sense::click_and_drag());
		self.behind(ui, rect, idx, entry, &resp);
		let t = self.theme.clone();
		let p = ui.painter();
		let art = Rect::from_center_size(pos2(rect.center().x, rect.top() + 45.0), vec2(96.0, 70.0));
		match self.thumbs.get(entry) {
			Some(picture) => {
				let size = picture.size_vec2();
				let size = size * (art.width() / size.x).min(art.height() / size.y).min(1.0);
				let at = Rect::from_center_size(art.center(), size);
				egui::Image::new(&picture).corner_radius(CornerRadius::same(t.round / 2)).paint_at(ui, at);
			}
			None => {
				let side = Rect::from_center_size(art.center(), Vec2::splat(62.0));
				icons::entry(p, side, entry, &t);
			}
		}
		let mut job = LayoutJob::simple(entry.name.clone(), text(12.5), t.ink, rect.width() - 12.0);
		job.wrap.max_rows = 2;
		job.wrap.break_anywhere = false;
		job.halign = Align::Center;
		let name = ui.painter().layout_job(job);
		ui.painter().galley(pos2(rect.center().x, rect.top() + 86.0), name.clone(), t.ink);
		let resp = match &entry.within {
			Some(folder) if !folder.is_empty() => resp.on_hover_text(format!("In {folder}")),
			_ if name.elided => resp.on_hover_text(&entry.name),
			_ => resp,
		};
		self.use_entry(&resp, idx, entry);
	}

	fn list(&mut self, ui: &mut Ui) {
		let t = self.theme.clone();
		let width = ui.available_width() - 8.0;
		let (head, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
		let cells = Cells::of(head);
		for (by, label, rect) in [
			(SortBy::Name, "Name", cells.name),
			(SortBy::Size, "Size", cells.size),
			(SortBy::Modified, "Changed", cells.date),
		] {
			if rect.width() < 1.0 {
				continue;
			}
			let on = self.settings.sort == by;
			let resp = ui.interact(rect, Id::new(("sort", label)), Sense::click());
			let ink = if on || resp.hovered() { t.ink } else { t.dim };
			let g = ui.painter().layout_no_wrap(label.to_string(), text(12.5), ink);
			let x = if by == SortBy::Size { rect.right() - g.size().x } else { rect.left() };
			let words = Rect::from_min_size(pos2(x, rect.center().y - g.size().y / 2.0), g.size());
			ui.painter().galley(words.min, g, ink);
			if on {
				let x = if by == SortBy::Size { words.left() - 10.0 } else { words.right() + 10.0 };
				let arrow = Rect::from_center_size(pos2(x, rect.center().y), Vec2::splat(14.0));
				let icon = if self.settings.reverse { icons::SORT_DOWN } else { icons::SORT_UP };
				icons::glyph(ui.painter(), arrow, icon, t.accent);
			}
			if resp.clicked() {
				self.change(|s| {
					s.reverse = s.sort == by && !s.reverse;
					s.sort = by;
				});
			}
		}
		let line = Stroke::new(1.0_f32, t.line.gamma_multiply(0.6));
		ui.painter().hline(head.x_range(), head.bottom() + 1.0, line);

		let moved = self.cursor_moved();
		let shown = self.tab().filtered_indices();
		let entries = self.tab().entries.clone();
		self.menu_of_the_folder(ui);
		let show = moved.then(|| self.tab().cursor);
		self.rows(ui, "list", shown.len(), ROW, show, |me, ui, n, rect| {
			let entry = &entries[shown[n]];
			let resp = me.row(ui, rect.shrink2(vec2(0.0, 1.0)), n, entry, true);
			me.use_entry(&resp, n, entry);
		});
	}

	/// An entry in one line; with size and date where there is room for them.
	fn row(
		&mut self,
		ui: &mut Ui,
		rect: Rect,
		idx: usize,
		entry: &FileEntry,
		more: bool,
	) -> Response {
		let resp = ui.interact(rect, Id::new(("row", &entry.path)), Sense::click_and_drag());
		self.behind(ui, rect, idx, entry, &resp);
		let cells = if more { Cells::of(rect) } else { Cells::only_size(rect) };
		self.line(ui, cells.name, entry, self.theme.ink);
		let p = ui.painter();
		let y = rect.center().y;
		let dim = self.theme.dim;
		if cells.size.width() > 1.0 {
			let at = pos2(cells.size.right(), y);
			p.text(at, Align2::RIGHT_CENTER, entry.size_label(), text(12.5), dim);
		}
		if cells.date.width() > 1.0 {
			let at = pos2(cells.date.left(), y);
			p.text(at, Align2::LEFT_CENTER, entry.modified_label(), text(12.5), dim);
		}
		resp
	}

	/// The icon and the name.
	fn line(&mut self, ui: &mut Ui, rect: Rect, entry: &FileEntry, ink: Color32) {
		let at = Rect::from_center_size(pos2(rect.left() + 10.0, rect.center().y), Vec2::splat(20.0));
		match self.thumbs.get(entry) {
			Some(picture) => {
				let size = picture.size_vec2();
				let size = size * (22.0 / size.x.max(size.y)).min(1.0);
				let at = Rect::from_center_size(at.center(), size);
				egui::Image::new(&picture).corner_radius(CornerRadius::same(2)).paint_at(ui, at);
			}
			None => icons::entry(ui.painter(), at, entry, &self.theme),
		}
		let g = one_line(ui.painter(), &entry.name, text(13.5), ink, rect.width() - 34.0);
		let (at, y) = (rect.left() + 30.0, rect.center().y);
		let end = at + g.size().x + 10.0;
		ui.painter().galley(pos2(at, y - g.size().y / 2.0), g, ink);
		if let Some(folder) =
			entry.within.as_ref().filter(|f| !f.is_empty() && end + 40.0 < rect.right())
		{
			let dim = self.theme.dim.gamma_multiply(0.8);
			let g = one_line(ui.painter(), &format!("in {folder}"), text(12.0), dim, rect.right() - end);
			ui.painter().galley(pos2(end, y - g.size().y / 2.0), g, dim);
		}
	}

	/// The colour behind an entry that is chosen or under the pointer.
	fn behind(&self, ui: &Ui, rect: Rect, idx: usize, entry: &FileEntry, resp: &Response) {
		let t = &self.theme;
		let tab = self.tab();
		let selected = tab.selected.contains(&entry.path);
		let current = tab.cursor == idx;
		let p = ui.painter();
		if selected || (current && tab.selected.is_empty()) {
			p.rect_filled(rect, t.corner(), t.chosen());
		} else if resp.hovered() {
			p.rect_filled(rect, t.corner(), t.surface);
		}
		if current && !tab.selected.is_empty() {
			let stroke = Stroke::new(1.0_f32, t.accent);
			p.rect_stroke(rect, t.corner(), stroke, StrokeKind::Inside);
		}
	}

	fn columns(&mut self, ui: &mut Ui) {
		let all = ui.available_rect_before_wrap();
		let parent = (all.width() * 0.22).clamp(110.0, 230.0);
		let preview = if all.width() > 560.0 { (all.width() * 0.36).max(200.0) } else { 0.0 };
		let left = Rect::from_min_max(all.min, pos2(all.left() + parent, all.bottom()));
		let right = Rect::from_min_max(pos2(all.right() - preview, all.top()), all.max);
		let middle = Rect::from_min_max(
			pos2(left.right() + 13.0, all.top()),
			pos2(right.left() - 13.0, all.bottom()),
		);
		let line = Stroke::new(1.0_f32, self.theme.line.gamma_multiply(0.6));
		ui.painter().vline(left.right() + 6.0, all.y_range(), line);
		if preview > 0.0 {
			ui.painter().vline(right.left() - 6.0, all.y_range(), line);
		}

		ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
			let entries = self.tab().parent_entries.clone();
			let here = self.tab().cwd.clone();
			let at = entries.iter().position(|e| e.path == here);
			// where it is only moves when the folder does
			let key = Id::new("parent_shown");
			let seen = ui.data(|d| d.get_temp::<PathBuf>(key));
			let show = at.filter(|_| seen.as_ref() != Some(&here));
			if show.is_some() {
				ui.data_mut(|d| d.insert_temp(key, here.clone()));
			}
			self.rows(ui, "parent", entries.len(), ROW, show, |me, ui, n, rect| {
				let entry = &entries[n];
				let rect = rect.shrink2(vec2(0.0, 1.0));
				let resp = ui.interact(rect, Id::new(("parent", &entry.path)), Sense::click());
				let t = me.theme.clone();
				if at == Some(n) {
					ui.painter().rect_filled(rect, t.corner(), t.raised);
				} else if resp.hovered() {
					ui.painter().rect_filled(rect, t.corner(), t.surface);
				}
				let ink = if at == Some(n) { t.ink } else { t.dim };
				me.line(ui, rect.shrink2(vec2(8.0, 0.0)), entry, ink);
				if resp.clicked() && entry.is_dir {
					me.navigate_to(entry.path.clone(), None);
				}
			});
		});

		ui.scope_builder(egui::UiBuilder::new().max_rect(middle), |ui| {
			let moved = self.cursor_moved();
			let shown = self.tab().filtered_indices();
			let entries = self.tab().entries.clone();
			self.menu_of_the_folder(ui);
			let show = moved.then(|| self.tab().cursor);
			self.rows(ui, "columns", shown.len(), ROW, show, |me, ui, n, rect| {
				let Some(entry) = shown.get(n).and_then(|&i| entries.get(i)) else { return };
				let resp = me.row(ui, rect.shrink2(vec2(0.0, 1.0)), n, entry, false);
				me.use_entry(&resp, n, entry);
			});
		});

		if preview > 0.0 {
			let inner = right.shrink2(vec2(10.0, 8.0));
			ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| self.preview(ui));
		}
	}

	// ── Preview ───────────────────────────────────────────────────────────────

	fn preview(&mut self, ui: &mut Ui) {
		let t = self.theme.clone();
		let Some(entry) = self.tab().current_entry().cloned() else {
			return;
		};
		let kind = std::mem::replace(&mut self.preview_kind, PreviewKind::Empty);
		let width = ui.available_width();
		if let (PreviewKind::Image { .. }, Some(picture)) = (&kind, &self.preview_texture) {
			let size = picture.size_vec2();
			let room = vec2(width, (ui.available_height() * 0.6).max(80.0));
			let size = size * (room.x / size.x).min(room.y / size.y).min(1.0);
			let picture = egui::Image::new(picture).fit_to_exact_size(size);
			ui.vertical_centered(|ui| ui.add(picture.corner_radius(CornerRadius::same(t.round / 2))));
			ui.add_space(8.0);
		}
		ui.add(egui::Label::new(RichText::new(&entry.name).font(strong(15.0)).color(t.ink)).wrap());
		let mut facts = Vec::new();
		if !entry.is_dir {
			facts.push(entry.size_label());
		}
		if let PreviewKind::Image { whole, .. } = &kind {
			facts.extend(whole.map(|w| format!("{} × {}", w[0], w[1])));
		}
		if let PreviewKind::Directory(items) = &kind {
			facts.push(match items.len() {
				0 => "Empty".to_string(),
				1 => "1 item".to_string(),
				120 => "120 items or more".to_string(),
				n => format!("{n} items"),
			});
		}
		facts.push(entry.modified_label());
		ui.label(RichText::new(facts.join("  ·  ")).size(12.5).color(t.dim));
		ui.add_space(8.0);

		match &kind {
			PreviewKind::Empty | PreviewKind::Image { .. } => {}
			PreviewKind::Directory(items) => {
				self.rows(ui, "preview_folder", items.len(), 28.0, None, |me, ui, n, rect| {
					me.line(ui, rect, &items[n], t.dim);
				});
			}
			PreviewKind::Text(lines) => {
				let nums = (lines.len().max(1).ilog10() + 1) as f32 * 7.0 + 14.0;
				ScrollArea::both().id_salt("preview_text").auto_shrink(false).show_rows(
					ui,
					15.0,
					lines.len(),
					|ui, seen| {
						ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
						for n in seen {
							let mut job = LayoutJob::default();
							let font = egui::FontId::monospace(11.5);
							for span in &lines[n] {
								let [r, g, b] = span.color;
								let look = egui::TextFormat::simple(font.clone(), Color32::from_rgb(r, g, b));
								job.append(span.text.trim_end_matches('\n'), 0.0, look);
							}
							let g = ui.painter().layout_job(job);
							let size = vec2(nums + g.size().x, 15.0);
							let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
							let faint = t.dim.gamma_multiply(0.5);
							let at = pos2(rect.left() + nums - 10.0, rect.top());
							let num = (n + 1).to_string();
							ui.painter().text(at, Align2::RIGHT_TOP, num, font, faint);
							ui.painter().galley(pos2(rect.left() + nums, rect.top()), g, t.ink);
						}
					},
				);
			}
			PreviewKind::Binary => {
				ui.label(RichText::new("No preview for this kind of file.").color(t.dim));
			}
			PreviewKind::Error(e) => {
				ui.label(RichText::new(e).color(t.danger));
			}
		}
		self.preview_kind = kind;
	}

	// ── What can be done with an entry ────────────────────────────────────────

	fn use_entry(&mut self, resp: &Response, idx: usize, entry: &FileEntry) {
		if resp.clicked() {
			self.click(idx, resp.ctx.input(|i| i.modifiers));
		}
		if resp.double_clicked() {
			self.tab_mut().cursor = idx;
			self.activate_current();
		}
		if resp.middle_clicked() && entry.is_dir {
			self.open_tab(entry.path.clone());
			return;
		}
		if resp.secondary_clicked() {
			self.look_at_clipboard();
			if !self.tab().selected.contains(&entry.path) {
				self.click(idx, egui::Modifiers::NONE);
			}
		}
		if resp.drag_started() {
			self.dragging = Some((entry.clone(), self.targets_of(entry)));
		}
		if entry.is_dir {
			self.drop_on_folder(resp, entry);
		}
		let in_trash = self.is_in_trash();
		resp.context_menu(|ui| {
			ui.set_min_width(200.0);
			let targets = self.targets_of(entry);
			if in_trash {
				self.menu_in_trash(ui, entry, targets);
			} else {
				self.menu_of_entry(ui, idx, entry, targets);
			}
		});
	}

	fn drop_on_folder(&mut self, resp: &Response, entry: &FileEntry) {
		let Some((_, paths)) = &self.dragging else { return };
		if paths.contains(&entry.path) {
			return;
		}
		let over = resp.ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| resp.rect.contains(p));
		if !over {
			return;
		}
		let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("folder_drop"));
		let stroke = Stroke::new(2.0_f32, self.theme.accent);
		let p = resp.ctx.layer_painter(layer);
		p.rect_stroke(resp.rect, self.theme.corner(), stroke, StrokeKind::Inside);
		if resp.ctx.input(|i| i.pointer.any_released()) {
			let paths = paths.clone();
			self.dragging = None;
			self.move_into(&paths, &entry.path);
		}
	}

	fn menu_in_trash(&mut self, ui: &mut Ui, entry: &FileEntry, targets: Vec<PathBuf>) {
		if item(ui, "Restore", "") {
			self.start(Work::Restore(targets.clone()));
		}
		if item(ui, "Properties", "") {
			self.ask(ModalKind::Properties { entry: entry.clone(), total_size: None });
		}
		ui.separator();
		if risky(ui, "Delete for good", "Delete", self.theme.danger) {
			self.ask(ModalKind::ConfirmDelete { targets });
		}
	}

	fn menu_of_entry(&mut self, ui: &mut Ui, idx: usize, entry: &FileEntry, targets: Vec<PathBuf>) {
		let one = targets.len() == 1;
		if item(ui, "Open", "Enter") {
			self.tab_mut().cursor = idx;
			self.activate_current();
		}
		if one && !entry.is_dir && item(ui, "Open with…", "") {
			self.open_with(entry.path.clone());
		}
		if entry.is_dir {
			if item(ui, "Open in a new tab", "") {
				self.open_tab(entry.path.clone());
				return;
			}
			if !self.bookmarks.contains(&entry.path) && item(ui, "Pin to the side bar", "") {
				self.pin(entry.path.clone());
			}
		}
		ui.separator();
		if item(ui, "Copy", "Ctrl+C") {
			self.take(false, targets.clone());
		}
		if item(ui, "Cut", "Ctrl+X") {
			self.take(true, targets.clone());
		}
		if self.clipboard.is_some() && item(ui, "Paste", "Ctrl+V") {
			self.paste();
		}
		ui.separator();
		if one && item(ui, "Rename", "F2") {
			self.ask(ModalKind::Rename {
				target: entry.path.clone(),
				name: entry.name.clone(),
				is_dir: entry.is_dir,
			});
		}
		if is_archive_path(&entry.path) && item(ui, "Extract here", "") {
			let dest = entry.path.parent().unwrap_or(&self.tab().cwd).to_path_buf();
			self.start(Work::Extract { archive: entry.path.clone(), dest });
		}
		if item(ui, "Compress…", "") {
			let name = if one { entry.name.clone() } else { name_of(&self.tab().cwd) };
			let format = crate::app::CompressFormat::TarGz;
			self.ask(ModalKind::Compress { targets: targets.clone(), name, format });
		}
		ui.separator();
		self.menu_new(ui);
		ui.separator();
		if one && item(ui, "Properties", "") {
			self.ask(ModalKind::Properties { entry: entry.clone(), total_size: None });
		}
		if risky(ui, "Move to the trash", "Delete", self.theme.danger) {
			self.remove(targets);
		}
	}

	fn menu_new(&mut self, ui: &mut Ui) {
		if item(ui, "New folder", "Shift+A") {
			self.ask(ModalKind::NewEntry { name: String::new(), is_dir: true });
		}
		if item(ui, "New file", "A") {
			self.ask(ModalKind::NewEntry { name: String::new(), is_dir: false });
		}
	}

	/// The empty space of a folder: a click lets go of the selection, a right click
	/// has the menu of the folder itself.
	fn menu_of_the_folder(&mut self, ui: &mut Ui) {
		let id = ui.id().with(("folder", self.active_tab));
		let resp = ui.interact(ui.available_rect_before_wrap(), id, Sense::click());
		if resp.clicked() {
			self.tab_mut().selected.clear();
		}
		if resp.secondary_clicked() {
			self.look_at_clipboard();
		}
		let in_trash = self.is_in_trash();
		resp.context_menu(|ui| {
			ui.set_min_width(200.0);
			if in_trash {
				if risky(ui, "Empty the trash", "", self.theme.danger) {
					self.ask(ModalKind::ConfirmEmptyTrash);
				}
				return;
			}
			self.menu_new(ui);
			if let Some(cb) = &self.clipboard {
				if item(ui, &format!("Paste {}", things(&cb.paths)), "Ctrl+V") {
					self.paste();
				}
			}
			if !self.undos.is_empty() && item(ui, "Undo", "Ctrl+Z") {
				self.undo();
			}
			ui.separator();
			let hidden = self.settings.hidden;
			if item(ui, if hidden { "Hide hidden files" } else { "Show hidden files" }, "Ctrl+H") {
				self.change(|s| s.hidden = !s.hidden);
			}
		});
	}

	/// What is being dragged, beside the pointer.
	fn ghost(&self, ctx: &egui::Context) {
		let Some((entry, paths)) = &self.dragging else { return };
		let Some(at) = ctx.input(|i| i.pointer.latest_pos()) else { return };
		let t = &self.theme;
		let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::new("ghost")));
		let words = if paths.len() > 1 { things(paths) } else { entry.name.clone() };
		let name = one_line(&p, &words, text(13.0), t.ink, 200.0);
		let rect = Rect::from_min_size(at + vec2(12.0, 12.0), vec2(name.size().x + 48.0, 34.0));
		p.rect(rect, t.corner(), t.raised, Stroke::new(1.0_f32, t.line), StrokeKind::Inside);
		let icon = Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), Vec2::splat(20.0));
		icons::entry(&p, icon, entry, t);
		p.galley(pos2(rect.left() + 36.0, rect.center().y - name.size().y / 2.0), name, t.ink);
	}
}

/// Where name, size and date are in a row; the date goes first when it is narrow.
struct Cells {
	name: Rect,
	size: Rect,
	date: Rect,
}

impl Cells {
	fn cut(row: Rect, size: f32, date: f32) -> Self {
		let row = row.shrink2(vec2(10.0, 0.0));
		let x = |from: f32, to: f32| Rect::from_x_y_ranges(from..=to, row.y_range());
		let date_from = row.right() - date;
		let size_to = date_from - if date > 0.0 { 28.0 } else { 0.0 };
		Self {
			name: x(row.left(), size_to - size - 10.0),
			size: x(size_to - size, size_to),
			date: x(date_from, row.right()),
		}
	}
	fn of(row: Rect) -> Self {
		match row.width() {
			w if w > 460.0 => Self::cut(row, 80.0, 130.0),
			w if w > 260.0 => Self::cut(row, 80.0, 0.0),
			_ => Self::cut(row, 0.0, 0.0),
		}
	}
	fn only_size(row: Rect) -> Self {
		if row.width() > 260.0 { Self::cut(row, 70.0, 0.0) } else { Self::cut(row, 0.0, 0.0) }
	}
}

/// "40 seconds", "3 minutes"
fn span(seconds: f64) -> String {
	match seconds.ceil() as u64 {
		0..=1 => "1 second".to_string(),
		s @ 2..=59 => format!("{s} seconds"),
		60..=119 => "1 minute".to_string(),
		s => format!("{} minutes", s / 60),
	}
}

fn item(ui: &mut Ui, label: &str, keys: &str) -> bool {
	entry_of_menu(ui, RichText::new(label), keys)
}

fn risky(ui: &mut Ui, label: &str, keys: &str, color: Color32) -> bool {
	entry_of_menu(ui, RichText::new(label).color(color), keys)
}

fn entry_of_menu(ui: &mut Ui, label: RichText, keys: &str) -> bool {
	let hit = ui.add(egui::Button::new(label).shortcut_text(keys)).clicked();
	if hit {
		ui.close_menu();
	}
	hit
}

/// The folders on the way to this one. Home and the trash have a name instead.
fn crumbs(cwd: &Path) -> Vec<(String, PathBuf)> {
	let trash = trash_files_dir();
	let home = dirs::home_dir().filter(|h| cwd.starts_with(h));
	let (name, from) = if cwd.starts_with(&trash) {
		("Trash", trash)
	} else if let Some(home) = home {
		("Home", home)
	} else {
		("System", PathBuf::from("/"))
	};
	let mut out = vec![(name.to_string(), from.clone())];
	let mut dir = from.clone();
	for part in cwd.strip_prefix(&from).into_iter().flat_map(Path::components) {
		dir.push(part);
		out.push((part.as_os_str().to_string_lossy().into_owned(), dir.clone()));
	}
	out
}

fn label_of(dir: &Path) -> String {
	crumbs(dir).pop().map(|c| c.0).unwrap_or_default()
}

/// Text in one line, cut with … where it does not fit.
fn one_line(
	p: &Painter,
	words: &str,
	font: egui::FontId,
	color: Color32,
	width: f32,
) -> std::sync::Arc<egui::Galley> {
	let mut job = LayoutJob::simple_singleline(words.to_string(), font, color);
	job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.0));
	p.layout_job(job)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_way_to_a_folder_begins_where_a_person_would() {
		let names = |p: &Path| crumbs(p).into_iter().map(|c| c.0).collect::<Vec<_>>().join("/");
		assert_eq!(names(Path::new("/")), "System");
		assert_eq!(names(Path::new("/usr/share")), "System/usr/share");
		let home = dirs::home_dir().unwrap();
		assert_eq!(names(&home.join("a/b")), "Home/a/b");
		assert_eq!(names(&trash_files_dir()), "Trash");
		assert_eq!(crumbs(&home.join("a/b"))[1].1, home.join("a"));
	}

	#[test]
	fn columns_of_a_list_do_not_run_into_each_other() {
		for w in [120.0, 300.0, 500.0, 1200.0] {
			let c = Cells::of(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, 30.0)));
			assert!(c.name.width() > 60.0 && c.name.right() <= c.size.left());
			assert!(c.size.right() <= c.date.left() && c.date.right() <= w);
		}
	}
}
