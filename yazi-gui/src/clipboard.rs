//! Copied files, shared with the other programs of the desktop.
//!
//! Who copies has to answer when somebody pastes. The window may be closed by then,
//! so a small process of its own holds what was copied, as `wl-copy` does.

use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use wl_clipboard_rs::copy::{self, MimeSource, Options, Source};
use wl_clipboard_rs::paste;

use crate::app::Clipboard;
use crate::fs_worker::percent_decode;

/// Says also whether the files are to be moved; file managers know it.
const FILES: &str = "x-special/gnome-copied-files";
const LIST: &str = "text/uri-list";
pub const HOLD: &str = "--hold-clipboard";

fn usable() -> bool {
	!cfg!(test) && std::env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn offer(what: &Clipboard) {
	if !usable() {
		return;
	}
	let Ok(me) = std::env::current_exe() else { return };
	let child = Command::new(me)
		.args([HOLD, if what.cut { "cut" } else { "copy" }])
		.stdin(Stdio::piped())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn();
	if let Ok(mut child) = child {
		if let Some(mut pipe) = child.stdin.take() {
			let paths: Vec<&[u8]> = what.paths.iter().map(|p| p.as_os_str().as_bytes()).collect();
			let _ = pipe.write_all(&paths.join(&0));
		}
		// it ends when something else is copied
		std::thread::spawn(move || child.wait());
	}
}

/// The process that holds the clipboard: until another program copies something.
pub fn hold(cut: bool) {
	let mut all = Vec::new();
	if std::io::stdin().read_to_end(&mut all).is_err() || all.is_empty() {
		return;
	}
	// not a part of the terminal or window that began it
	unsafe { libc::setsid() };
	let paths: Vec<PathBuf> =
		all.split(|b| *b == 0).map(|p| std::ffi::OsString::from_vec(p.to_vec()).into()).collect();
	let uris: Vec<String> = paths.iter().map(|p| to_uri(p)).collect();
	let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
	let source = |kind: &str, words: String| MimeSource {
		source: Source::Bytes(words.into_bytes().into()),
		mime_type: copy::MimeType::Specific(kind.to_string()),
	};
	let text = text.join("\n");
	let _ = Options::new().foreground(true).clone().copy_multi(vec![
		source(FILES, format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"))),
		source(LIST, uris.iter().map(|u| format!("{u}\r\n")).collect()),
		source("text/plain;charset=utf-8", text.clone()),
		source("UTF8_STRING", text),
	]);
}

/// The files that are copied now, by this program or another one. The outer None
/// means that there is no such clipboard to ask.
pub fn read() -> Option<Option<Clipboard>> {
	if !usable() {
		return None;
	}
	let (tx, rx) = mpsc::channel();
	std::thread::spawn(move || {
		let get = |kind: &str| -> Option<String> {
			let (mut pipe, _) = paste::get_contents(
				paste::ClipboardType::Regular,
				paste::Seat::Unspecified,
				paste::MimeType::Specific(kind),
			)
			.ok()?;
			let mut text = String::new();
			pipe.read_to_string(&mut text).ok()?;
			Some(text)
		};
		let _ = tx.send(get(FILES).or_else(|| get(LIST)).and_then(|t| from_uris(&t)));
	});
	// a program that does not answer must not hold the window
	Some(rx.recv_timeout(Duration::from_millis(600)).ok().flatten())
}

pub fn clear() {
	if usable() {
		let _ = copy::clear(copy::ClipboardType::Regular, copy::Seat::All);
	}
}

fn to_uri(path: &Path) -> String {
	let mut out = String::from("file://");
	for b in path.as_os_str().as_bytes() {
		match b {
			b'/' | b'-' | b'_' | b'.' | b'~' => out.push(*b as char),
			b if b.is_ascii_alphanumeric() => out.push(*b as char),
			b => out.push_str(&format!("%{b:02X}")),
		}
	}
	out
}

fn from_uris(text: &str) -> Option<Clipboard> {
	let mut lines =
		text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).peekable();
	let cut = lines.peek() == Some(&"cut");
	let paths: Vec<PathBuf> = lines
		.filter_map(|l| l.strip_prefix("file://"))
		.map(|p| PathBuf::from(percent_decode(p.strip_prefix("localhost").unwrap_or(p))))
		.collect();
	(!paths.is_empty()).then_some(Clipboard { cut, paths })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn names_survive_the_clipboard() {
		let odd = PathBuf::from("/home/me/50% off & ü #1.txt");
		let uri = to_uri(&odd);
		assert_eq!(uri, "file:///home/me/50%25%20off%20%26%20%C3%BC%20%231.txt");
		let got = from_uris(&format!("cut\n{uri}\nfile:///b")).unwrap();
		assert!(got.cut && got.paths == [odd.clone(), PathBuf::from("/b")]);
		let got = from_uris(&format!("# from a browser\r\n{uri}\r\n")).unwrap();
		assert!(!got.cut && got.paths == [odd]);
		assert!(from_uris("https://torenlinux.dev\r\n").is_none());
		assert!(from_uris("just words").is_none());
	}
}
