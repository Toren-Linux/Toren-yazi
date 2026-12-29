//! The questions Toren Files asks.

use std::path::Path;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Id, Key, Layout, Margin, RichText, Stroke, Ui, vec2};

use crate::app::{CompressFormat, ModalKind, TorenYaziApp, things};
use crate::drives;
use crate::fs_worker::{FileEntry, create, format_size, rename};
use crate::jobs::{Clash, Step, Work, size_of};
use crate::open_with::{self, Program};
use crate::theme::{Theme, strong};

const WIDTH: f32 = 340.0;

enum Answer {
	Wait,
	Yes,
	Do(Clash),
	With(Program),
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
					tick(ui, &t, &mut dont_ask, "Don't ask again");
					self.change(|s| s.dont_ask_trash = dont_ask);
					buttons(ui, &t, "Move to the trash", true, enter && !new, true)
				}
				ModalKind::TrashFailed { targets, reason } => {
					title(ui, &t, &format!("{} could not go to the trash", things(targets)));
					note(ui, &t, "Nothing was deleted; it is still here.");
					if !reason.is_empty() {
						note(ui, &t, reason);
					}
					// It comes by itself: the second click of a double click must not hit it
					let ready = self.modal_at.elapsed() > Duration::from_millis(700);
					if !ready {
						ctx.request_repaint_after(Duration::from_millis(100));
					}
					buttons(ui, &t, "Delete for good", true, false, ready)
				}
				ModalKind::ConfirmEmptyTrash => {
					title(ui, &t, "Empty the trash?");
					note(
						ui,
						&t,
						"All of it, also on other disks, is deleted for good. This cannot be undone.",
					);
					buttons(ui, &t, "Empty the trash", true, false, true)
				}
				ModalKind::Clash { dest, taken, .. } => {
					let to = crate::app::name_of(dest);
					title(
						ui,
						&t,
						&match taken.as_slice() {
							[one] => format!("“{}” is already in “{to}”", crate::app::name_of(one)),
							many => format!("{} of these names are already in “{to}”", many.len()),
						},
					);
					if taken.len() > 1 {
						let mut names: Vec<String> =
							taken.iter().take(4).map(|p| crate::app::name_of(p)).collect();
						if taken.len() > 4 {
							names.push(format!("and {} more", taken.len() - 4));
						}
						note(ui, &t, &names.join(", "));
					}
					note(ui, &t, "What you replace goes to the trash.");
					ui.add_space(8.0);
					let line = vec2(ui.available_width(), 34.0);
					ui.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
						ui.spacing_mut().item_spacing.x = 6.0;
						let mut answer = Answer::Wait;
						if small(ui, &t, "Keep both", t.accent, t.on_accent) {
							answer = Answer::Do(Clash::KeepBoth);
						}
						if small(ui, &t, "Replace", t.danger, t.on_danger) {
							answer = Answer::Do(Clash::Replace);
						}
						if small(ui, &t, "Skip", t.raised, t.ink) {
							answer = Answer::Do(Clash::Skip);
						}
						if small(ui, &t, "Cancel", t.raised, t.ink) {
							answer = Answer::No;
						}
						answer
					})
					.inner
				}
				ModalKind::OpenWith { path, all, filter, always, .. } => {
					title(ui, &t, &format!("Open “{}” with", crate::app::name_of(path)));
					field(ui, filter, new, None);
					let words = filter.to_lowercase();
					let shown: Vec<&Program> =
						all.iter().filter(|p| p.name.to_lowercase().contains(&words)).collect();
					let mut picked = shown.first().filter(|_| enter && !new).map(|p| (*p).clone());
					egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(
						ui,
						|ui| {
							ui.spacing_mut().item_spacing.y = 2.0;
							for (i, program) in shown.iter().enumerate() {
								if !program.fits && (i == 0 || shown[i - 1].fits) {
									ui.add_space(6.0);
									ui.label(RichText::new("Other programs").size(12.5).color(t.dim));
								}
								let label = RichText::new(&program.name).color(t.ink);
								let row = egui::Button::new(label).fill(Color32::TRANSPARENT);
								let row = row
									.min_size(vec2(ui.available_width() - 8.0, 30.0))
									.wrap_mode(egui::TextWrapMode::Truncate);
								if ui.add(row).clicked() {
									picked = Some((*program).clone());
								}
							}
							if shown.is_empty() {
								note(ui, &t, "No program is called that.");
							}
						},
					);
					ui.add_space(4.0);
					tick(ui, &t, always, "Always open this kind of file with it");
					ui.add_space(4.0);
					let line = vec2(ui.available_width(), 34.0);
					let cancel = ui
						.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
							button(ui, &t, "Cancel", t.raised, t.ink, true)
						})
						.inner;
					match picked {
						Some(program) => Answer::With(program),
						None if cancel => Answer::No,
						None => Answer::Wait,
					}
				}
				ModalKind::Connect { address, user, password } => {
					title(ui, &t, "Connect to a server");
					field(ui, address, new, None);
					note(ui, &t, "Such as smb://nas/music or sftp://server");
					for (label, value, secret) in
						[("Name", &mut *user, false), ("Password", &mut *password, true)]
					{
						ui.label(RichText::new(label).color(t.dim));
						ui.add(
							egui::TextEdit::singleline(value)
								.password(secret)
								.desired_width(f32::INFINITY)
								.margin(Margin::symmetric(10, 8)),
						);
					}
					note(ui, &t, "Leave both empty for a server that is open to all.");
					buttons(ui, &t, "Connect", false, enter, !address.trim().is_empty())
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
			Answer::Do(clash) => {
				if let ModalKind::Clash { sources, dest, cut, .. } = modal {
					self.transfer_with(sources, dest, cut, Some(clash));
				}
			}
			Answer::With(program) => {
				if let ModalKind::OpenWith { path, kind, always, .. } = modal {
					if always && !kind.is_empty() {
						open_with::always(&program, &kind);
					}
					open_with::open(&program, &path);
				}
			}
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
						self.undos.push(vec![Step::Remove(target.clone())]);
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
						if to != target {
							self.undos.push(vec![Step::Back { from: to.clone(), to: target }]);
						}
						self.tab_mut().pending_select = Some(to);
						self.reload();
					}
					Err(e) => {
						self.say(e);
						self.ask(ModalKind::Rename { target, name });
					}
				}
			}
			ModalKind::ConfirmDelete { targets } if in_trash => self.delete_items(targets),
			ModalKind::ConfirmDelete { targets } => self.trash_items(targets),
			ModalKind::TrashFailed { targets, .. } => self.delete_items(targets),
			ModalKind::ConfirmEmptyTrash => self.start(Work::EmptyTrash),
			ModalKind::Compress { targets, name, format } => {
				let name = name.trim();
				let file = if name.ends_with(format.ext()) {
					name.to_string()
				} else {
					format!("{name}{}", format.ext())
				};
				self.start(Work::Compress { targets, dest: here, name: file });
			}
			ModalKind::Connect { address, user, password } => {
				self.say("Connecting…");
				let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
				drives::connect(address, user.trim().to_string(), password, tx, ctx);
			}
			ModalKind::Properties { .. } | ModalKind::Clash { .. } | ModalKind::OpenWith { .. } => {}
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
			let size = size_of(&path, &Default::default());
			if let Ok(mut s) = slot.lock() {
				*s = Some(size);
			}
			ctx.request_repaint();
		});
		None
	}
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

fn small(ui: &mut Ui, t: &Theme, label: &str, fill: Color32, ink: Color32) -> bool {
	let words = RichText::new(label).color(ink);
	ui.add(egui::Button::new(words).fill(fill).corner_radius(t.corner()).min_size(vec2(0.0, 34.0)))
		.clicked()
}

/// A box to tick.
fn tick(ui: &mut Ui, t: &Theme, on: &mut bool, label: &str) {
	ui.scope(|ui| {
		let look = &mut ui.visuals_mut().widgets;
		look.inactive.bg_stroke = Stroke::new(1.0_f32, t.dim);
		look.hovered.bg_stroke = Stroke::new(1.0_f32, t.ink);
		for state in [&mut look.inactive, &mut look.hovered, &mut look.active] {
			state.corner_radius = egui::CornerRadius::same(t.round / 3);
		}
		ui.checkbox(on, label);
	});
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
