//! The programs that can open a file.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
	pub name: String,
	/// The name of its file, such as org.toren.viewer.desktop.
	pub id: String,
	pub file: PathBuf,
	kinds: Vec<String>,
	/// Says itself that it opens this kind of file.
	pub fits: bool,
}

/// What kind of file it is, such as image/png.
pub fn kind_of(path: &Path) -> String {
	let out =
		Command::new("timeout").args(["10", "xdg-mime", "query", "filetype"]).arg(path).output();
	let kind = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
	kind.split(';').next().unwrap_or("").to_string()
}

/// All programs that open files, those that fit first.
pub fn programs(kind: &str) -> Vec<Program> {
	let mut folders = vec![dirs::data_dir().unwrap_or_default()];
	let system =
		std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
	folders.extend(std::env::split_paths(&system));
	let mut seen = HashSet::new();
	let mut all = Vec::new();
	for folder in folders {
		for item in fs::read_dir(folder.join("applications")).into_iter().flatten().flatten() {
			let (file, id) = (item.path(), item.file_name().to_string_lossy().into_owned());
			// the first one of a name is the one that counts
			if !id.ends_with(".desktop") || !seen.insert(id.clone()) {
				continue;
			}
			let Ok(text) = fs::read_to_string(&file) else { continue };
			all.extend(parse(&text, id, file));
		}
	}
	for p in &mut all {
		p.fits = p.kinds.iter().any(|k| k == kind || is_text(kind) && k == "text/plain");
	}
	all.sort_by_key(|p| (!p.fits, p.name.to_lowercase()));
	all
}

fn is_text(kind: &str) -> bool {
	kind.starts_with("text/")
		|| ["json", "xml", "javascript", "shellscript", "toml", "yaml"]
			.iter()
			.any(|k| kind.ends_with(k))
}

fn parse(text: &str, id: String, file: PathBuf) -> Option<Program> {
	let main =
		text.split("\n[").find(|part| part.trim_start_matches('[').starts_with("Desktop Entry]"))?;
	let get = |key: &str| {
		main.lines().find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('=').map(str::trim))
	};
	let takes_files =
		["%f", "%F", "%u", "%U"].iter().any(|c| get("Exec").is_some_and(|e| e.contains(c)));
	if get("Type") != Some("Application")
		|| get("NoDisplay") == Some("true")
		|| get("Hidden") == Some("true")
		|| !takes_files
	{
		return None;
	}
	let kinds = get("MimeType").unwrap_or("").split(';').filter(|k| !k.is_empty());
	let kinds = kinds.map(String::from).collect();
	Some(Program { name: get("Name")?.to_string(), id, file, kinds, fits: false })
}

pub fn open(program: &Program, path: &Path) {
	let child = Command::new("gio")
		.arg("launch")
		.arg(&program.file)
		.arg(path)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.spawn();
	if let Ok(mut child) = child {
		std::thread::spawn(move || child.wait());
	}
}

/// From now on files of this kind open with it.
pub fn always(program: &Program, kind: &str) {
	let _ = Command::new("xdg-mime").args(["default", &program.id, kind]).status();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn programs_are_read_from_their_files() {
		let text = "[Desktop Entry]\nType=Application\nName=Paint\nName[de]=Malen\nExec=paint %F\nMimeType=image/png;image/jpeg;\n\n[Desktop Action new]\nName=New\nExec=paint\n";
		let p = parse(text, "paint.desktop".into(), "/x".into()).unwrap();
		assert_eq!((p.name.as_str(), p.kinds.len()), ("Paint", 2));
		assert!(parse(&text.replace("%F", ""), "a".into(), "/x".into()).is_none());
		assert!(
			parse(&text.replace("Name=Paint", "NoDisplay=true\nName=P"), "a".into(), "/x".into())
				.is_none()
		);
		assert!(is_text("application/json") && is_text("text/x-rust") && !is_text("image/png"));
	}
}
