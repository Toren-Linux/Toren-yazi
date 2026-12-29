//! The questions Toren Files asks.

use std::path::Path;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Id, Key, Layout, Margin, RichText, Stroke, Ui, vec2};

use crate::app::{CompressFormat, ModalKind, TorenYaziApp, things};
use crate::fs_worker::{FileEntry, compress_items, create, empty_trash, format_size, rename};
use crate::theme::{Theme, strong};

const WIDTH: f32 = 340.0;

enum Answer {
	Wait,
	Yes,
	No,
}

impl TorenYaziApp {
	pub fn draw_dialog(&mut self, ctx: &egui::Context) {
		// Taken out while it is drawn: what is done may put up the next one
		let Some(mut modal) = self.modal.take() else { return };
		let new = std::mem::take(&mut self.modal_new);
		let t = self.theme.clone();
		let in_trash = self.is_in_trash();
		let frame = egui::Frame::NONE
			.fill(t.surface)
			.stroke(Stroke::new(1.0_f32, t.line))
			.corner_radius(t.corner())
			.inner_margin(Margin::same(20));
		let shown = egui::Modal::new(Id::new("dialog")).frame(frame).show(ctx, |ui| {
			ui.set_width(WIDTH);
			ui.spacing_mut().item_spacing.y = 8.0;
			let enter = ui.input(|i| i.key_pressed(Key::Enter));
			match &mut modal {
				ModalKind::NewEntry { name, is_dir } => {
					title(ui, &t, if *is_dir { "New folder" } else { "New file" });
					field(ui, name, new, None);
					buttons(ui, &t, "Create", false, enter, !name.trim().is_empty())
				}
				ModalKind::Rename { name, target } => {
					title(ui, &t, "Rename");
					// The name without its ending is what is mostly changed
					let ending = if target.is_dir() { None } else { Path::new(name.as_str()).extension() };
					let stem =
						name.chars().count() - ending.map_or(0, |e| e.to_string_lossy().chars().count() + 1);
					field(ui, name, new, Some(stem));
					buttons(ui, &t, "Rename", false, enter, !name.trim().is_empty())
				}
				ModalKind::ConfirmDelete { targets } if in_trash => {
					title(ui, &t, &format!("Delete {} for good?", things(targets)));
					note(ui, &t, "This cannot be undone.");
					buttons(ui, &t, "Delete", true, false, true)
				}
				ModalKind::ConfirmDelete { targets } => {
					title(ui, &t, &format!("Move {} to the trash?", things(targets)));
					let mut dont_ask = self.settings.dont_ask_trash;
					ui.scope(|ui| {
						let look = &mut ui.visuals_mut().widgets;
						look.inactive.bg_stroke = Stroke::new(1.0_f32, t.dim);
						look.hovered.bg_stroke = Stroke::new(1.0_f32, t.ink);
						for state in [&mut look.inactive, &mut look.hovered, &mut look.active] {
							state.corner_radius = egui::CornerRadius::same(t.round / 3);
						}
						ui.checkbox(&mut dont_ask, "Don't ask again");
					});
					self.change(|s| s.dont_ask_trash = dont_ask);
					buttons(ui, &t, "Move to the trash", true, enter && !new, true)
				}
				ModalKind::TrashFailed { targets, reason } => {
					title(ui, &t, &format!("{} could not go to the trash", things(targets)));
					note(ui, &t, "Nothing was deleted; it is still here.");
					if !reason.is_empty() {
						note(ui, &t, reason);
					}
					buttons(ui, &t, "Delete for good", true, false, true)
				}
				ModalKind::ConfirmEmptyTrash => {
					title(ui, &t, "Empty the trash?");
					note(ui, &t, "Everything in it is deleted for good. This cannot be undone.");
					buttons(ui, &t, "Empty the trash", true, false, true)
				}
				ModalKind::Compress { targets, name, format } => {
					title(ui, &t, &format!("Compress {}", things(targets)));
					field(ui, name, new, None);
					ui.horizontal(|ui| {
						for (kind, label) in [
							(CompressFormat::TarGz, "tar.gz"),
							(CompressFormat::Zip, "zip"),
							(CompressFormat::TarXz, "tar.xz"),
							(CompressFormat::TarZst, "tar.zst"),
						] {
							ui.selectable_value(format, kind, label);
						}
					});
					buttons(ui, &t, "Compress", false, enter, !name.trim().is_empty())
				}
				ModalKind::Properties { entry, total_size } => {
					properties(ui, &t, entry, *total_size);
					if total_size.is_none() {
						*total_size = self.folder_size(ctx, entry);
					}
					ui.add_space(8.0);
					let line = vec2(ui.available_width(), 34.0);
					ui.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
						if button(ui, &t, "Close", t.raised, t.ink, true) || enter {
							Answer::No
						} else {
							Answer::Wait
						}
					})
					.inner
				}
			}
		});
		match shown.inner {
			Answer::Yes => self.answered(modal, in_trash),
			Answer::No => {}
			Answer::Wait if shown.should_close() && !new => {}
			Answer::Wait => self.modal = Some(modal),
		}
	}

	fn answered(&mut self, modal: ModalKind, in_trash: bool) {
		let here = self.tab().cwd.clone();
		match modal {
			ModalKind::NewEntry { name, is_dir } => {
				let target = here.join(name.trim().trim_start_matches('/'));
				match create(&target, is_dir) {
					Ok(()) => {
						self.tab_mut().pending_select = Some(target);
						self.reload();
					}
					Err(e) => {
						self.say(e);
						self.ask(ModalKind::NewEntry { name, is_dir });
					}
				}
			}
			ModalKind::Rename { target, name } => {
				let to = target.with_file_name(name.trim().replace('/', "-"));
				match rename(&target, &to) {
					Ok(()) => {
						self.tab_mut().pending_select = Some(to);
						self.reload();
					}
					Err(e) => {
						self.say(e);
						self.ask(ModalKind::Rename { target, name });
					}
				}
			}
			ModalKind::ConfirmDelete { targets } if in_trash => self.delete_items(&targets),
			ModalKind::ConfirmDelete { targets } => self.trash_items(&targets),
			ModalKind::TrashFailed { targets, .. } => self.delete_items(&targets),
			ModalKind::ConfirmEmptyTrash => {
				match empty_trash() {
					Ok(()) => self.say("The trash is empty"),
					Err(e) => self.say(e),
				}
				self.tab_mut().selected.clear();
				self.reload();
			}
			ModalKind::Compress { targets, name, format } => {
				let name = name.trim();
				let file = if name.ends_with(format.ext()) {
					name.to_string()
				} else {
					format!("{name}{}", format.ext())
				};
				match compress_items(&targets, &here, &file) {
					Ok(()) => {
						self.say(format!("Made “{file}”"));
						self.tab_mut().selected.clear();
						self.tab_mut().pending_select = Some(here.join(file));
					}
					Err(e) => self.say(e),
				}
				self.reload();
			}
			ModalKind::Properties { .. } => {}
		}
	}

	/// Adds up a folder beside the window, which goes on working meanwhile.
	fn folder_size(&mut self, ctx: &egui::Context, entry: &FileEntry) -> Option<u64> {
		if !entry.is_dir {
			return Some(entry.size);
		}
		let id = Id::new(("size_of", &entry.path, entry.modified_secs));
		type Slot = std::sync::Arc<std::sync::Mutex<Option<u64>>>;
		if let Some(slot) = ctx.data(|d| d.get_temp::<Slot>(id)) {
			ctx.request_repaint_after(Duration::from_millis(200));
			return *slot.lock().ok()?;
		}
		let slot = Slot::default();
		ctx.data_mut(|d| d.insert_temp(id, slot.clone()));
		let (path, ctx) = (entry.path.clone(), ctx.clone());
		std::thread::spawn(move || {
			let size = size_of(&path);
			if let Ok(mut s) = slot.lock() {
				*s = Some(size);
			}
			ctx.request_repaint();
		});
		None
	}
}

fn size_of(dir: &Path) -> u64 {
	let mut total = 0_u64;
	let mut todo = vec![dir.to_path_buf()];
	while let Some(dir) = todo.pop() {
		for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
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

fn title(ui: &mut Ui, t: &Theme, words: &str) {
	ui.add(egui::Label::new(RichText::new(words).font(strong(16.0)).color(t.ink)).wrap());
}

fn note(ui: &mut Ui, t: &Theme, words: &str) {
	ui.add(egui::Label::new(RichText::new(words).color(t.dim)).wrap());
}

/// A line to type in, with the keyboard on it and the first `select` letters chosen.
fn field(ui: &mut Ui, value: &mut String, new: bool, select: Option<usize>) {
	let out = egui::TextEdit::singleline(value)
		.desired_width(f32::INFINITY)
		.margin(Margin::symmetric(10, 8))
		.show(ui);
	if new {
		out.response.request_focus();
		let end = select.unwrap_or(value.chars().count());
		let mut state = out.state;
		let range =
			egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end));
		state.cursor.set_char_range(Some(range));
		state.store(ui.ctx(), out.response.id);
	}
}

fn buttons(ui: &mut Ui, t: &Theme, yes: &str, risky: bool, enter: bool, ready: bool) -> Answer {
	ui.add_space(8.0);
	let line = vec2(ui.available_width(), 34.0);
	ui.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
		let (fill, ink) = if risky { (t.danger, t.on_danger) } else { (t.accent, t.on_accent) };
		let agreed = button(ui, t, yes, fill, ink, ready) || (enter && ready);
		let refused = button(ui, t, "Cancel", t.raised, t.ink, true);
		if agreed {
			Answer::Yes
		} else if refused {
			Answer::No
		} else {
			Answer::Wait
		}
	})
	.inner
}

fn button(ui: &mut Ui, t: &Theme, label: &str, fill: Color32, ink: Color32, ready: bool) -> bool {
	let words = RichText::new(label).color(ink);
	let button =
		egui::Button::new(words).fill(fill).corner_radius(t.corner()).min_size(vec2(84.0, 34.0));
	ui.add_enabled(ready, button).clicked()
}

fn properties(ui: &mut Ui, t: &Theme, entry: &FileEntry, size: Option<u64>) {
	title(ui, t, &entry.name);
	ui.add_space(4.0);
	let kind = if entry.is_symlink {
		"Link"
	} else if entry.is_dir {
		"Folder"
	} else {
		"File"
	};
	let place = entry.path.parent().unwrap_or(&entry.path).display().to_string();
	let rights = format!("{}  ({:o})", entry.mode_label(), entry.mode & 0o777);
	let size = size.map_or_else(|| "Adding up…".to_string(), format_size);
	egui::Grid::new("properties").num_columns(2).spacing([18.0, 8.0]).show(ui, |ui| {
		for (what, value) in [
			("Kind", kind.to_string()),
			("In", place),
			("Size", size),
			("Changed", entry.modified_label()),
			("Permissions", rights),
		] {
			ui.label(RichText::new(what).color(t.dim));
			ui.add(egui::Label::new(RichText::new(value).color(t.ink)).wrap());
			ui.end_row();
		}
	});
}
