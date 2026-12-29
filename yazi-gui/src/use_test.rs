//! Uses the window as a person does, with keys and the mouse, but without a screen.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{
	Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2,
};

use crate::app::{ModalKind, TorenYaziApp, ViewMode, name_of};
use crate::fs_worker::{SortBy, trash_files_dir};

struct Person {
	ctx: Context,
	app: TorenYaziApp,
	dir: PathBuf,
	time: f64,
	/// When the window wants to be drawn again if nothing happens.
	next_frame: Duration,
	/// What the window asked the desktop for.
	asked: Vec<eframe::egui::ViewportCommand>,
	/// All text on the screen, and where it is.
	seen: Vec<(String, Rect)>,
	size: eframe::egui::Vec2,
}

const NONE: Modifiers = Modifiers::NONE;
const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

impl Person {
	/// Opens a folder of its own with: Docs/, Work/inner.txt, a.txt, b.txt, c.txt, .secret
	fn new(name: &str) -> Self {
		let dir = std::env::temp_dir().join(format!("toren_files_{name}_{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		fs::create_dir_all(dir.join("Docs")).unwrap();
		fs::create_dir_all(dir.join("Work")).unwrap();
		fs::write(dir.join("Work/inner.txt"), "inner").unwrap();
		for (file, text) in [("a.txt", "a"), ("b.txt", "bbbb"), ("c.txt", "cc"), (".secret", "s")] {
			fs::write(dir.join(file), text).unwrap();
		}
		let ctx = Context::default();
		let app = TorenYaziApp::new(&ctx, dir.clone());
		let mut me = Self {
			ctx,
			app,
			dir,
			time: 0.0,
			next_frame: Duration::ZERO,
			asked: Vec::new(),
			seen: Vec::new(),
			size: vec2(1200.0, 760.0),
		};
		me.wait();
		me
	}

	fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) {
		self.time += 0.02;
		let input = RawInput {
			screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
			time: Some(self.time),
			modifiers,
			events,
			focused: true,
			..Default::default()
		};
		let app = &mut self.app;
		let out = self.ctx.run(input, |ctx| app.frame(ctx));
		self.next_frame = out.viewport_output.values().map(|v| v.repaint_delay).min().unwrap();
		self.asked.extend(out.viewport_output.values().flat_map(|v| v.commands.clone()));
		self.seen.clear();
		for shape in out.shapes {
			look(&shape.shape, &mut self.seen);
		}
	}

	/// Until the folder and what is in it has been read.
	fn wait(&mut self) {
		for n in 0..300 {
			std::thread::sleep(Duration::from_millis(12));
			self.frame(vec![], NONE);
			if n >= 5 && self.app.jobs.is_empty() && !self.app.is_busy() {
				break;
			}
		}
		assert!(self.app.jobs.is_empty(), "the work does not end");
	}

	fn key(&mut self, key: Key, modifiers: Modifiers) {
		for pressed in [true, false] {
			let event = Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
			self.frame(vec![event], modifiers);
		}
		self.wait();
	}

	fn write(&mut self, text: &str) {
		self.frame(vec![Event::Text(text.into())], NONE);
		self.frame(vec![], NONE);
	}

	fn find(&self, text: &str) -> Pos2 {
		// the last is the one on top
		let hit = self.seen.iter().rev().find(|(t, _)| t == text);
		let all = || self.seen.iter().map(|s| s.0.as_str()).collect::<Vec<_>>().join(" | ");
		hit.unwrap_or_else(|| panic!("“{text}” is not on the screen: {}", all())).1.center()
	}

	fn sees(&self, text: &str) -> bool {
		self.seen.iter().any(|(t, _)| t.contains(text))
	}

	fn press(&mut self, pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
		self.frame(vec![Event::PointerButton { pos, button, pressed, modifiers }], modifiers);
	}

	fn click_at(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) {
		self.time += 1.0; // not the second half of a double click
		self.frame(vec![Event::PointerMoved(pos)], modifiers);
		self.press(pos, button, true, modifiers);
		self.press(pos, button, false, modifiers);
		self.wait();
	}

	fn click(&mut self, text: &str) {
		self.click_at(self.find(text), PointerButton::Primary, NONE);
	}

	fn double_click(&mut self, text: &str) {
		let pos = self.find(text);
		self.time += 1.0;
		self.frame(vec![Event::PointerMoved(pos)], NONE);
		for _ in 0..2 {
			self.press(pos, PointerButton::Primary, true, NONE);
			self.press(pos, PointerButton::Primary, false, NONE);
		}
		self.wait();
	}

	fn menu(&mut self, of: &str, choose: &str) {
		self.click_at(self.find(of), PointerButton::Secondary, NONE);
		self.click(choose);
	}

	fn drag(&mut self, from: Pos2, to: Pos2) {
		self.time += 1.0;
		self.frame(vec![Event::PointerMoved(from)], NONE);
		self.press(from, PointerButton::Primary, true, NONE);
		for step in 1..=5 {
			let at = from + (to - from) * (step as f32 / 5.0);
			self.frame(vec![Event::PointerMoved(at)], NONE);
		}
		self.press(to, PointerButton::Primary, false, NONE);
		self.wait();
	}

	fn has(&self, file: &str) -> bool {
		self.dir.join(file).exists()
	}

	fn chosen(&self) -> String {
		let paths = self.app.target_paths();
		paths.iter().map(|p| name_of(p)).collect::<Vec<_>>().join(" ")
	}

	fn here(&self) -> &Path {
		&self.app.tab().cwd
	}

	fn done(self) {
		fs::remove_dir_all(&self.dir).unwrap();
	}
}

fn look(shape: &eframe::egui::Shape, seen: &mut Vec<(String, Rect)>) {
	match shape {
		eframe::egui::Shape::Text(t) => {
			let words = t.galley.text().to_string();
			seen.push((words, t.galley.rect.translate(t.pos.to_vec2())));
		}
		eframe::egui::Shape::Vec(all) => all.iter().for_each(|s| look(s, seen)),
		_ => {}
	}
}

/// Places a name in the folder itself, not in the side bar or the path.
fn in_folder(me: &Person, name: &str) -> Pos2 {
	let found = me.seen.iter().find(|(t, r)| t == name && r.left() > 196.0 && r.top() > 50.0);
	found.unwrap_or_else(|| panic!("“{name}” is not in the folder")).1.center()
}

#[test]
fn folders_open_and_lead_back() {
	let mut me = Person::new("walk");
	assert_eq!(me.chosen(), "Docs");
	me.double_click("Work");
	assert!(me.here().ends_with("Work") && me.sees("inner.txt"));
	me.key(Key::Backspace, NONE);
	assert_eq!(me.here(), me.dir);
	assert_eq!(me.chosen(), "Work", "the folder one came from is the current one");
	me.click("\u{e5c4}"); // back
	assert!(me.here().ends_with("Work"));
	me.click("\u{e5c8}"); // forward
	assert_eq!(me.here(), me.dir);
	me.click("\u{e5d8}"); // up
	assert_eq!(Some(me.here()), me.dir.parent());
	me.key(Key::ArrowLeft, Modifiers::ALT);
	assert_eq!(me.here(), me.dir);
	// a part of the path
	me.double_click("Work");
	me.click(&name_of(&me.dir.clone()));
	assert_eq!(me.here(), me.dir);
	// typed
	me.key(Key::L, CTRL);
	me.key(Key::A, CTRL);
	me.write(me.dir.join("Docs").to_str().unwrap().to_string().as_str());
	me.key(Key::Enter, NONE);
	assert!(me.here().ends_with("Docs"), "{:?}", me.here());
	assert!(me.sees("This folder is empty"));
	me.done();
}

#[test]
fn the_views_and_what_they_show() {
	let mut me = Person::new("views");
	for (icon, view) in [("\u{e8ef}", ViewMode::List), ("\u{e8ec}", ViewMode::Columns)] {
		me.click(icon);
		assert_eq!(me.app.settings.view, view);
		assert!(me.sees("a.txt") && me.sees("4 B"));
	}
	assert!(me.sees("Empty"), "columns show what is in the current folder");
	me.key(Key::J, NONE);
	assert!(me.sees("inner.txt"));
	me.click("\u{e9b0}");
	assert_eq!(me.app.settings.view, ViewMode::Grid);
	me.key(Key::F3, NONE);
	me.click("b.txt");
	// the first text takes a while on a busy computer
	for _ in 0..40 {
		if !me.sees("bbbb") {
			me.wait();
		}
	}
	assert!(me.app.settings.preview && me.sees("bbbb"), "the text of the file");
	me.click("\u{e8f4}");
	assert!(!me.app.settings.preview && !me.sees("bbbb"));

	assert!(!me.sees(".secret"));
	me.key(Key::Period, NONE);
	assert!(me.sees(".secret"));
	me.key(Key::H, CTRL);
	assert!(!me.sees(".secret"));

	me.click("\u{e8ef}");
	me.click("Size");
	assert_eq!((me.app.settings.sort, me.app.settings.reverse), (SortBy::Size, false));
	let order = |me: &Person| {
		me.app
			.tab()
			.entries
			.iter()
			.filter(|e| !e.is_dir)
			.map(|e| e.name[..1].to_string())
			.collect::<String>()
	};
	assert_eq!(order(&me), "acb");
	me.click("Size");
	assert_eq!(order(&me), "bca");
	me.click("Changed");
	assert_eq!(me.app.settings.sort, SortBy::Modified);
	me.click("Name");
	assert_eq!(order(&me), "abc");
	me.done();
}

#[test]
fn the_search_and_refresh() {
	let mut me = Person::new("search");
	me.key(Key::Slash, NONE);
	me.write("b.t");
	assert!(me.sees("b.txt") && !me.sees("a.txt"));
	me.write("zzz");
	assert!(me.sees("Nothing here is called “b.tzzz”"));
	me.key(Key::Escape, NONE);
	assert!(me.sees("a.txt"));
	fs::write(me.dir.join("late.txt"), "").unwrap();
	me.click("\u{e5d5}");
	assert!(me.sees("late.txt"));
	fs::write(me.dir.join("later.txt"), "").unwrap();
	std::thread::sleep(Duration::from_millis(2100));
	me.wait();
	assert!(me.sees("later.txt"), "a new file shows by itself");
	me.done();
}

#[test]
fn tabs() {
	let mut me = Person::new("tabs");
	me.key(Key::T, CTRL);
	assert_eq!((me.app.tabs.len(), me.app.active_tab), (2, 1));
	me.double_click("Work");
	me.key(Key::Tab, CTRL);
	assert_eq!(me.here(), me.dir);
	me.click("Work"); // the tab, which is drawn before the folder of that name
	me.click("\u{e145}");
	assert_eq!(me.app.tabs.len(), 3);
	me.click("\u{e5cd}");
	assert_eq!(me.app.tabs.len(), 2);
	me.key(Key::W, CTRL);
	me.key(Key::W, CTRL);
	assert_eq!(me.app.tabs.len(), 1, "the last one stays");
	me.done();
}

#[test]
fn choosing_with_the_mouse_and_the_keys() {
	let mut me = Person::new("choose");
	me.click("a.txt");
	assert_eq!(me.chosen(), "a.txt");
	me.click_at(me.find("c.txt"), PointerButton::Primary, CTRL);
	assert_eq!(me.chosen(), "a.txt c.txt");
	assert!(me.sees("2 selected, 3 B"));
	me.click_at(me.find("b.txt"), PointerButton::Primary, NONE);
	me.click_at(me.find("c.txt"), PointerButton::Primary, Modifiers::SHIFT);
	assert_eq!(me.chosen(), "b.txt c.txt");
	me.click_at(pos2(900.0, 600.0), PointerButton::Primary, NONE);
	assert!(me.app.tab().selected.is_empty(), "a click beside them lets go");
	me.key(Key::A, CTRL);
	assert_eq!(me.chosen(), "Docs Work a.txt b.txt c.txt");
	me.key(Key::Escape, NONE);
	me.key(Key::G, NONE);
	assert_eq!(me.chosen(), "Docs");
	me.key(Key::ArrowRight, NONE);
	me.key(Key::Space, NONE);
	assert_eq!(me.chosen(), "Work");
	me.key(Key::G, Modifiers::SHIFT);
	me.key(Key::Space, NONE);
	assert_eq!(me.chosen(), "Work c.txt");
	// what is chosen here is not chosen in the next folder
	me.double_click("Docs");
	assert_eq!(me.chosen(), "");
	me.done();
}

#[test]
fn copy_cut_and_paste() {
	let mut me = Person::new("paste");
	me.click("a.txt");
	me.frame(vec![Event::Copy], CTRL);
	me.double_click("Docs");
	me.frame(vec![Event::Paste(String::new())], CTRL);
	me.wait();
	assert!(me.has("a.txt") && me.has("Docs/a.txt"));
	me.key(Key::Backspace, NONE);
	me.click("b.txt");
	me.key(Key::X, NONE);
	assert!(me.sees("Cut “b.txt”"));
	me.double_click("Docs");
	me.key(Key::P, NONE);
	assert!(!me.has("b.txt") && me.has("Docs/b.txt"));
	// and with the menus
	me.key(Key::Backspace, NONE);
	me.menu("c.txt", "Copy");
	me.click_at(pos2(900.0, 600.0), PointerButton::Secondary, NONE);
	me.click("Paste “c.txt”");
	assert_eq!(fs::read_dir(&me.dir).unwrap().count(), 6, "a copy beside it");
	me.menu("c.txt", "Cut");
	assert!(me.app.clipboard.as_ref().unwrap().cut);
	me.done();
}

#[test]
fn new_things_and_new_names() {
	let mut me = Person::new("names");
	me.key(Key::A, Modifiers::SHIFT);
	me.write("Fresh");
	me.key(Key::Enter, NONE);
	assert!(me.dir.join("Fresh").is_dir());
	assert_eq!(me.chosen(), "Fresh");
	me.key(Key::A, NONE);
	me.write("new.txt");
	me.click("Create");
	assert!(me.dir.join("new.txt").is_file());
	// a name that is taken changes nothing and asks again
	me.key(Key::A, NONE);
	me.write("b.txt");
	me.key(Key::Enter, NONE);
	assert!(me.sees("“b.txt” is already there") && me.app.modal.is_some());
	assert_eq!(fs::read_to_string(me.dir.join("b.txt")).unwrap(), "bbbb");
	me.key(Key::Escape, NONE);
	assert!(me.app.modal.is_none());

	me.click("a.txt");
	me.key(Key::F2, NONE);
	me.write("first"); // only the name before the ending is chosen
	me.key(Key::Enter, NONE);
	assert!(me.has("first.txt") && !me.has("a.txt"));
	me.menu("first.txt", "Rename");
	me.click("Cancel");
	assert!(me.app.modal.is_none() && me.has("first.txt"));
	me.menu("first.txt", "New folder");
	me.write("x/y");
	me.key(Key::Enter, NONE);
	assert!(me.dir.join("x/y").is_dir());
	me.click_at(pos2(900.0, 600.0), PointerButton::Secondary, NONE);
	me.click("New file");
	assert!(matches!(me.app.modal, Some(ModalKind::NewEntry { is_dir: false, .. })));
	me.done();
}

#[test]
fn dragging() {
	let mut me = Person::new("drag");
	me.drag(in_folder(&me, "a.txt"), in_folder(&me, "Docs"));
	assert!(me.has("Docs/a.txt") && !me.has("a.txt"));
	// several at once
	me.click("b.txt");
	me.click_at(me.find("c.txt"), PointerButton::Primary, CTRL);
	me.drag(in_folder(&me, "c.txt"), in_folder(&me, "Work"));
	assert!(me.has("Work/b.txt") && me.has("Work/c.txt") && !me.has("b.txt"));
	// a folder to the side bar is pinned, and a file on it moves there
	me.app.bookmarks.clear();
	me.wait();
	me.drag(in_folder(&me, "Docs"), pos2(100.0, 600.0));
	assert_eq!(me.app.bookmarks, [me.dir.join("Docs")]);
	assert!(me.has("Docs"));
	me.double_click("Work");
	let side = me.seen.iter().find(|(t, r)| t == "Docs" && r.left() < 196.0).unwrap().1.center();
	me.drag(in_folder(&me, "inner.txt"), side);
	assert!(me.has("Docs/inner.txt"));
	me.click_at(side, PointerButton::Primary, NONE);
	assert!(me.here().ends_with("Docs"));
	me.click_at(side, PointerButton::Secondary, NONE);
	me.click("Unpin from the side bar");
	assert!(me.app.bookmarks.is_empty());
	me.done();
}

#[test]
fn the_trash_asks_first() {
	let mut me = Person::new("trash");
	me.click("a.txt");
	me.key(Key::Delete, NONE);
	assert!(me.sees("Move “a.txt” to the trash?"));
	me.click("Don't ask again");
	assert!(me.app.settings.dont_ask_trash);
	me.click("Cancel");
	assert!(me.has("a.txt"));
	me.app.settings.dont_ask_trash = false;
	me.menu("b.txt", "Move to the trash");
	assert!(me.sees("Move “b.txt” to the trash?"));
	me.key(Key::Escape, NONE);
	assert!(me.has("b.txt"));
	// the trash itself: only looked at, nothing in it is touched
	me.click_at(me.find("Trash"), PointerButton::Secondary, NONE);
	me.click("Empty the trash");
	assert!(me.sees("Empty the trash?"));
	me.click("Cancel");
	me.click("Trash");
	assert_eq!(me.here(), trash_files_dir());
	me.done();
}

#[test]
fn a_question_does_not_take_the_place_of_another() {
	let mut me = Person::new("later");
	me.click("b.txt");
	me.key(Key::F2, NONE);
	let targets = vec![me.dir.join("a.txt")];
	me.app.ask_later(ModalKind::TrashFailed { targets, reason: String::new() });
	me.wait();
	assert!(matches!(me.app.modal, Some(ModalKind::Rename { .. })));
	me.key(Key::Escape, NONE);
	assert!(me.sees("“a.txt” could not go to the trash"));
	// a click that was on its way does nothing
	me.app.modal_at = std::time::Instant::now();
	me.click("Delete for good");
	assert!(me.has("a.txt") && me.app.modal.is_some());
	std::thread::sleep(Duration::from_millis(750));
	me.click("Delete for good");
	assert!(!me.has("a.txt") && me.has("b.txt"));
	// a new file before it: the same one is still the current one
	me.click("b.txt");
	fs::write(me.dir.join("a1.txt"), "").unwrap();
	me.key(Key::F5, NONE);
	assert_eq!(me.app.target_paths(), [me.dir.join("b.txt")]);
	me.done();
}

#[test]
fn archives_and_properties() {
	let mut me = Person::new("zip");
	me.menu("Work", "Compress…");
	me.click("tar.xz");
	me.key(Key::Enter, NONE);
	assert!(me.has("Work.tar.xz"), "{:?}", me.app.message().map(|m| m.0));
	fs::remove_dir_all(me.dir.join("Work")).unwrap();
	me.key(Key::F5, NONE);
	me.menu("Work.tar.xz", "Extract here");
	assert!(me.has("Work/inner.txt"));
	me.menu("b.txt", "Properties");
	assert!(me.sees("4 B") && me.sees("Permissions") && me.sees("-rw"));
	me.click("Close");
	assert!(me.app.modal.is_none());
	me.menu("Work", "Properties");
	me.wait();
	assert!(me.sees("5 B"), "a folder is added up");
	me.key(Key::Escape, NONE);
	me.menu("Work", "Open in a new tab");
	assert!(me.app.tabs.len() == 2 && me.here().ends_with("Work"));
	me.done();
}

#[test]
fn a_still_window_does_not_draw_for_ever() {
	let mut me = Person::new("still");
	for _ in 0..30 {
		me.wait();
	}
	// only the look at the folder every two seconds
	assert!(me.next_frame > Duration::from_millis(500), "draws again after {:?}", me.next_frame);
	me.done();
}

#[test]
fn every_view_fits_a_small_window() {
	let mut me = Person::new("small");
	me.app.settings.preview = true;
	for size in [vec2(420.0, 320.0), vec2(300.0, 200.0), vec2(640.0, 360.0), vec2(900.0, 500.0)] {
		me.size = size;
		for view in [ViewMode::Grid, ViewMode::List, ViewMode::Columns] {
			me.app.settings.view = view;
			me.wait();
			let name = me.seen.iter().find(|(t, _)| t == "Docs").expect("the first folder is there");
			assert!(name.1.right() <= size.x, "{view:?} runs out of a window of {size}");
		}
	}
	me.done();
}

#[test]
fn a_name_that_is_taken() {
	let mut me = Person::new("taken");
	fs::write(me.dir.join("Docs/a.txt"), "old").unwrap();
	me.drag(in_folder(&me, "a.txt"), in_folder(&me, "Docs"));
	assert!(me.sees("“a.txt” is already in “Docs”"));
	me.click("Skip");
	assert!(me.sees("Nothing was changed") && me.has("a.txt"));
	me.drag(in_folder(&me, "a.txt"), in_folder(&me, "Docs"));
	me.click("Cancel");
	assert!(me.app.modal.is_none() && me.has("a.txt"));
	me.drag(in_folder(&me, "a.txt"), in_folder(&me, "Docs"));
	me.click("Keep both");
	assert_eq!(fs::read_to_string(me.dir.join("Docs/a.txt")).unwrap(), "old");
	assert!(!me.has("a.txt") && me.has("Docs/a_copy1.txt"));
	me.done();
}

#[test]
fn undo_with_the_key_the_word_and_the_menu() {
	let mut me = Person::new("undo");
	me.key(Key::Z, CTRL);
	assert!(me.sees("There is nothing to undo"));
	me.drag(in_folder(&me, "a.txt"), in_folder(&me, "Docs"));
	assert!(!me.has("a.txt"));
	me.click("Undo");
	assert!(me.has("a.txt") && !me.has("Docs/a.txt"));
	me.click("b.txt");
	me.key(Key::F2, NONE);
	me.write("named");
	me.key(Key::Enter, NONE);
	assert!(me.has("named.txt"));
	me.key(Key::Z, CTRL);
	assert!(me.has("b.txt") && !me.has("named.txt"));
	me.drag(in_folder(&me, "c.txt"), in_folder(&me, "Work"));
	me.click_at(pos2(900.0, 600.0), PointerButton::Secondary, NONE);
	me.click("Undo");
	assert!(me.has("c.txt"));
	assert!(me.app.undos.is_empty());
	me.done();
}

#[test]
fn the_search_goes_into_the_folders() {
	let mut me = Person::new("deep");
	fs::create_dir_all(me.dir.join("Docs/x/y")).unwrap();
	fs::write(me.dir.join("Docs/x/y/Inner two.txt"), "").unwrap();
	me.click("\u{e8ef}"); // the list says where
	me.key(Key::Slash, NONE);
	me.write("inner");
	assert!(me.sees("Nothing here is called") && me.sees("It may be in a folder inside"));
	me.click("And in all folders inside");
	std::thread::sleep(Duration::from_millis(220));
	me.wait();
	assert!(me.sees("inner.txt") && me.sees("Inner two.txt") && me.sees("in Docs/x/y"));
	me.click("In this folder"); // back
	std::thread::sleep(Duration::from_millis(220));
	me.wait();
	assert!(!me.sees("inner.txt"));
	me.key(Key::Escape, NONE);
	std::thread::sleep(Duration::from_millis(220));
	me.wait();
	assert!(me.sees("a.txt"));
	me.key(Key::F, Modifiers { shift: true, ..CTRL });
	me.write("two");
	std::thread::sleep(Duration::from_millis(220));
	me.wait();
	me.click("Inner two.txt");
	me.key(Key::Escape, NONE);
	me.done();
}

#[test]
fn programs_and_servers() {
	let mut me = Person::new("programs");
	me.click_at(me.find("a.txt"), PointerButton::Secondary, NONE);
	me.click("Open with…");
	assert!(me.sees("Open “a.txt” with") && me.sees("Always open this kind of file with it"));
	me.write("no program has this name");
	assert!(me.sees("No program is called that."));
	me.click("Cancel");
	me.click("Connect to a server");
	assert!(me.sees("Such as smb://nas/music"));
	me.write("http://x");
	me.key(Key::Enter, NONE);
	me.wait();
	assert!(me.sees("An address is like smb://server/folder"));

	let stick = me.dir.join("Work");
	me.app.drives = vec![
		crate::drives::Drive {
			name: "PHOTOS".into(),
			device: Some("/x".into()),
			place: Some(stick.clone()),
			leaves: true,
		},
		crate::drives::Drive {
			name: "8G drive".into(),
			device: Some("/y".into()),
			place: None,
			leaves: true,
		},
	];
	me.wait();
	assert!(me.sees("8G drive"));
	me.click("PHOTOS");
	assert_eq!(me.here(), stick);
	let ejects = me.seen.iter().filter(|(t, _)| t == "\u{e8fb}").count();
	assert_eq!(ejects, 1, "only one that is open can be closed");
	me.done();
}

#[test]
fn minimise_and_close() {
	use eframe::egui::ViewportCommand as Ask;
	let mut me = Person::new("close");
	me.click("\u{e15b}");
	assert!(me.asked.contains(&Ask::Minimized(true)) && !me.asked.contains(&Ask::Close));
	me.click("\u{e5cd}");
	assert!(me.asked.contains(&Ask::Close));
	me.done();
}

struct Gate {
	open: std::sync::Mutex<bool>,
	cv: std::sync::Condvar,
}

impl Gate {
	fn closed() -> std::sync::Arc<Self> {
		std::sync::Arc::new(Self { open: std::sync::Mutex::new(false), cv: std::sync::Condvar::new() })
	}

	fn wait(&self) {
		let mut open = self.open.lock().unwrap();
		while !*open {
			open = self.cv.wait(open).unwrap();
		}
	}

	fn set(&self, val: bool) {
		*self.open.lock().unwrap() = val;
		if val {
			self.cv.notify_all();
		}
	}
}

struct OpenOnDrop(std::sync::Arc<Gate>);

impl Drop for OpenOnDrop {
	fn drop(&mut self) {
		self.0.set(true);
	}
}

fn fake_file(dir: &Path, name: &str) -> crate::fs_worker::FileEntry {
	crate::fs_worker::FileEntry {
		name: name.to_string(),
		path: dir.join(name),
		is_dir: false,
		is_symlink: false,
		size: 1,
		modified_secs: 0,
		mode: 0o644,
		within: None,
	}
}

#[test]
fn a_blocked_folder_does_not_freeze_the_window() {
	use std::sync::Arc;
	use std::time::Instant;

	let mut me = Person::new("blocked");
	let blocked = me.dir.join("blocked");
	let other = me.dir.join("Work");
	let gate = Gate::closed();
	let _release = OpenOnDrop(gate.clone());
	let (b, g) = (blocked.clone(), gate.clone());
	me.app.stall_after = Duration::from_millis(80);
	me.app.dir_reader = Arc::new(move |path, hidden, sort, rev| {
		if path == b {
			g.wait();
			return Ok(vec![fake_file(path, "late.txt")]);
		}
		crate::fs_worker::read_dir_entries(path, hidden, sort, rev)
	});

	let started = Instant::now();
	me.app.navigate_to(blocked.clone(), None);
	assert!(started.elapsed() < Duration::from_millis(200), "navigate_to blocked");
	me.frame(vec![], NONE);
	assert_eq!(me.here(), blocked);
	assert!(!me.sees("is not answering"));

	std::thread::sleep(Duration::from_millis(100));
	me.frame(vec![], NONE);
	assert!(me.sees("“blocked” is not answering"));

	// The rest of the window still works, and another folder still loads while one hangs.
	// Send the key directly without `wait()`, because tab 2 starts on the blocked folder.
	for pressed in [true, false] {
		let event =
			Event::Key { key: Key::T, physical_key: None, pressed, repeat: false, modifiers: CTRL };
		me.frame(vec![event], CTRL);
	}
	assert_eq!(me.app.tabs.len(), 2);
	me.app.navigate_to(other.clone(), None);
	me.wait();
	assert_eq!(me.here(), other);
	assert!(me.sees("inner.txt"));

	// Unblocking the folder we already left drops its late answer.
	gate.set(true);
	for _ in 0..100 {
		if me.app.dir_workers_in_flight() == 0 {
			break;
		}
		std::thread::sleep(Duration::from_millis(5));
	}
	assert_eq!(me.app.dir_workers_in_flight(), 0);
	me.wait();
	assert_eq!(me.here(), other);
	assert!(me.sees("inner.txt") && !me.sees("late.txt"));

	// When still at the blocked folder, its list appears once it answers.
	gate.set(false);
	me.app.navigate_to(blocked.clone(), None);
	std::thread::sleep(Duration::from_millis(100));
	me.frame(vec![], NONE);
	assert!(me.sees("“blocked” is not answering"));
	gate.set(true);
	me.wait();
	assert!(me.sees("late.txt"));
	me.done();
}

#[test]
fn repeated_navigation_to_a_blocked_folder_does_not_pile_up_threads() {
	use std::sync::Arc;
	use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

	let mut me = Person::new("many_blocked");
	let blocked = me.dir.join("blocked");
	let gate = Gate::closed();
	let _release = OpenOnDrop(gate.clone());
	let calls = Arc::new(AtomicUsize::new(0));
	let (b, g, c) = (blocked.clone(), gate.clone(), calls.clone());
	me.app.dir_reader = Arc::new(move |path, hidden, sort, rev| {
		if path == b {
			c.fetch_add(1, Relaxed);
			g.wait();
			return Ok(vec![fake_file(path, "late.txt")]);
		}
		crate::fs_worker::read_dir_entries(path, hidden, sort, rev)
	});

	for _ in 0..10 {
		me.app.navigate_to(blocked.clone(), None);
	}
	for _ in 0..100 {
		if calls.load(Relaxed) > 0 {
			break;
		}
		std::thread::sleep(Duration::from_millis(5));
	}
	std::thread::sleep(Duration::from_millis(20));
	assert!(calls.load(Relaxed) <= 1, "one worker per blocked folder");
	assert_eq!(me.app.dir_workers_in_flight(), 1);
	gate.set(true);
	me.wait();
	assert!(me.sees("late.txt"), "the last request is answered");
	me.done();
}

#[test]
fn an_unreadable_folder_stays_put_without_polluting_history() {
	let mut me = Person::new("unreadable");
	let work = me.dir.join("Work");
	me.double_click("Work");
	me.key(Key::ArrowLeft, Modifiers::ALT);
	assert_eq!(me.here(), me.dir);
	let before = me.app.tab().history.clone();
	assert_eq!(before, [me.dir.clone(), work]);

	me.app.navigate_to(me.dir.join("missing"), None);
	me.wait();
	assert_eq!(me.here(), me.dir);
	assert!(me.sees("“missing” cannot be opened"));
	assert_eq!(me.app.tab().history, before);
	assert_eq!(me.app.tab().history_idx, 0);
	me.done();
}

#[test]
fn look_for_changes_starts_at_most_one_check() {
	let mut me = Person::new("stat_cap");
	me.app.set_stat_check_stuck();
	for _ in 0..10 {
		me.frame(vec![], NONE);
	}
	assert_eq!(me.app.stat_checks_in_flight(), 1);
	me.done();
}

#[test]
fn many_dead_folders_leave_room_for_the_next() {
	use std::sync::Arc;

	let mut me = Person::new("dead");
	let gate = Gate::closed();
	let _release = OpenOnDrop(gate.clone());
	let g = gate.clone();
	me.app.dir_reader = Arc::new(move |path, hidden, sort, rev| {
		if path.to_string_lossy().contains("dead-") {
			g.wait();
		}
		crate::fs_worker::read_dir_entries(path, hidden, sort, rev)
	});
	for n in 0..12 {
		me.app.navigate_to(me.dir.join(format!("dead-{n}")), None);
		me.frame(vec![], NONE);
	}
	me.app.navigate_to(me.dir.join("Work"), None);
	me.wait();
	assert!(me.sees("inner.txt"));
	gate.set(true);
	me.done();
}
