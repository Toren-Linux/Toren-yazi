//! Sticks, disks, phones and folders of other computers.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui;
use serde_json::Value;

use crate::app::Event;
use crate::fs_worker::percent_decode;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
	pub name: String,
	/// /dev/sda1; none for what is not a disk of this computer.
	pub device: Option<String>,
	/// Where it is open.
	pub place: Option<PathBuf>,
	/// It can be taken out, or disconnected.
	pub leaves: bool,
}

/// Tells the window about drives, now and whenever one comes or goes.
pub fn watch(tx: mpsc::Sender<Event>, ctx: egui::Context) {
	if cfg!(test) {
		return;
	}
	// Read gvfs entries on their own thread so a hung gvfsd-fuse cannot hide changes
	// in /proc/partitions or /proc/mounts.
	let (remote_tx, remote_rx) = mpsc::channel::<Vec<String>>();
	std::thread::spawn(move || {
		let mut last_remote = None;
		loop {
			let now = remote_folders();
			if last_remote.as_ref() != Some(&now) {
				last_remote = Some(now.clone());
				if remote_tx.send(now).is_err() {
					return;
				}
			}
			std::thread::sleep(Duration::from_secs(2));
		}
	});
	std::thread::spawn(move || {
		let mut last = None;
		let mut last_disks = Value::Null;
		let mut remote = remote_rx.recv_timeout(Duration::from_millis(200)).unwrap_or_default();
		loop {
			while let Ok(fresh) = remote_rx.try_recv() {
				remote = fresh;
			}
			// cheap to read; only when it is different the drives are asked for
			let read = |f: &str| fs::read_to_string(f).unwrap_or_default();
			let now = (read("/proc/partitions"), read("/proc/mounts"), remote.clone());
			if last.as_ref() != Some(&now) {
				if let Some(disks) = lsblk() {
					last_disks = disks;
				}
				let found = all(&last_disks, &now.1, &now.2);
				last = Some(now);
				if tx.send(Event::Drives(found)).is_err() {
					return;
				}
				ctx.request_repaint();
			}
			match remote_rx.recv_timeout(Duration::from_secs(2)) {
				Ok(fresh) => remote = fresh,
				Err(mpsc::RecvTimeoutError::Timeout) => {}
				Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_secs(2)),
			}
		}
	});
}

fn lsblk() -> Option<Value> {
	Command::new("timeout")
		.args(["5", "lsblk", "-J", "-o", "PATH,LABEL,SIZE,MOUNTPOINT,RM,HOTPLUG,FSTYPE"])
		.output()
		.ok()
		.filter(|o| o.status.success())
		.and_then(|o| serde_json::from_slice(&o.stdout).ok())
}

/// Where the desktop shows what is not a disk: /run/user/1000/gvfs
fn remote_root() -> PathBuf {
	PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default()).join("gvfs")
}

fn remote_folders() -> Vec<String> {
	let found = fs::read_dir(remote_root()).into_iter().flatten().flatten();
	let mut names: Vec<String> =
		found.map(|f| f.file_name().to_string_lossy().into_owned()).collect();
	names.sort();
	names
}

fn all(disks: &Value, mounts: &str, remote: &[String]) -> Vec<Drive> {
	let mut out = Vec::new();
	let mut todo: Vec<&Value> = disks["blockdevices"].as_array().into_iter().flatten().collect();
	todo.reverse();
	while let Some(d) = todo.pop() {
		todo.extend(d["children"].as_array().into_iter().flatten().rev());
		let word = |key: &str| d[key].as_str().filter(|s| !s.is_empty());
		let leaves = d["hotplug"] == true || d["rm"] == true;
		let Some(kind) = word("fstype").filter(|_| leaves) else { continue };
		if kind == "swap" || kind == "crypto_LUKS" {
			continue;
		}
		let name = word("label")
			.map_or_else(|| format!("{} drive", word("size").unwrap_or("Unnamed")), String::from);
		out.push(Drive {
			name,
			device: word("path").map(String::from),
			place: word("mountpoint").map(PathBuf::from),
			leaves,
		});
	}
	let known: HashSet<PathBuf> = out.iter().filter_map(|d| d.place.clone()).collect();
	for place in crate::settings::drives_in(mounts).into_iter().filter(|p| !known.contains(p)) {
		let name = crate::app::name_of(&place);
		out.push(Drive { name, device: None, place: Some(place), leaves: false });
	}
	for folder in remote {
		let place = Some(remote_root().join(folder));
		out.push(Drive { name: spoken(folder), device: None, place, leaves: true });
	}
	out
}

/// "smb-share:server=nas,share=music" is "music on nas".
fn spoken(folder: &str) -> String {
	let (kind, rest) = folder.split_once(':').unwrap_or(("", folder));
	let part = |key: &str| {
		rest.split(',').find_map(|p| p.strip_prefix(key)?.strip_prefix('=')).map(percent_decode)
	};
	let host = part("server").or_else(|| part("host")).unwrap_or_else(|| percent_decode(rest));
	match (kind, part("share")) {
		(_, Some(share)) => format!("{share} on {host}"),
		("mtp" | "gphoto2", _) => {
			// Google_Pixel_7_2A151FDH: the last part is a number of the phone
			let words: Vec<&str> = host.split('_').collect();
			let keep = if words.len() > 2 { words.len() - 1 } else { words.len() };
			words[..keep].join(" ")
		}
		_ => host,
	}
}

fn run(command: &mut Command) -> Result<String, String> {
	let out = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
	if out.status.success() {
		Ok(String::from_utf8_lossy(&out.stdout).into_owned())
	} else {
		Err(String::from_utf8_lossy(&out.stderr).into_owned())
	}
}

/// Opens a drive that is plugged in, and shows it.
pub fn open(device: String, tx: mpsc::Sender<Event>, ctx: egui::Context) {
	std::thread::spawn(move || {
		let event = match run(Command::new("udisksctl").args(["mount", "-b", &device])) {
			// Mounted /dev/sda1 at /run/media/me/Stick
			Ok(said) => match said.trim().split_once(" at ") {
				Some((_, place)) => Event::Open(PathBuf::from(place.trim_end_matches('.'))),
				None => Event::Say("The drive is open".to_string()),
			},
			Err(e) if e.contains("NotAuthorized") => Event::Say("The drive was not opened".to_string()),
			Err(_) => Event::Say("This drive could not be opened".to_string()),
		};
		let _ = tx.send(event);
		ctx.request_repaint();
	});
}

/// Writes everything to the drive and lets go of it, so that it can be taken out.
pub fn eject(drive: Drive, tx: mpsc::Sender<Event>, ctx: egui::Context) {
	std::thread::spawn(move || {
		let done = match (&drive.device, &drive.place) {
			(Some(device), place) => {
				let closed = match place {
					Some(_) => run(Command::new("udisksctl").args(["unmount", "-b", device])),
					None => Ok(String::new()),
				};
				if closed.is_ok() {
					// some card readers cannot be switched off; the drive is closed all the same
					let _ = run(Command::new("udisksctl").args(["power-off", "-b", device]));
				}
				closed
			}
			(None, Some(place)) => run(Command::new("gio").args(["mount", "-u"]).arg(place)),
			_ => return,
		};
		let said = match done {
			Ok(_) if drive.device.is_some() => format!("“{}” can be taken out", drive.name),
			Ok(_) => format!("Disconnected from {}", drive.name),
			Err(e) if e.contains("busy") => {
				format!("“{}” is still in use. Close what is open from it, then try again", drive.name)
			}
			Err(_) => format!("“{}” could not be ejected", drive.name),
		};
		let _ = tx.send(Event::Say(said));
		ctx.request_repaint();
	});
}

/// A folder of another computer: smb://nas/music, sftp://me@server/home, dav, ftp, nfs.
pub fn connect(
	address: String,
	user: String,
	password: String,
	tx: mpsc::Sender<Event>,
	ctx: egui::Context,
) {
	std::thread::spawn(move || {
		let event = match connect_to(&address, &user, &password) {
			Ok(place) => Event::Open(place),
			Err(e) => Event::Say(e),
		};
		let _ = tx.send(event);
		ctx.request_repaint();
	});
}

fn connect_to(address: &str, user: &str, password: &str) -> Result<PathBuf, String> {
	let address = with_user(address, user)?;
	let mut command = Command::new("timeout");
	command.args(["30", "gio", "mount"]);
	if user.is_empty() && password.is_empty() && address.starts_with("smb") {
		command.arg("-a");
	}
	let mut child = command
		.arg(&address)
		.env("LC_ALL", "C.UTF-8")
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.map_err(|e| e.to_string())?;
	if let Some(mut pipe) = child.stdin.take() {
		// what it asks depends on the server: the answers to an unknown server and to
		// the password are given, the user is in the address
		let answers = if address.starts_with("smb") {
			format!("{user}\n\n{password}\n")
		} else {
			format!("{password}\n")
		};
		let _ = pipe.write_all(answers.as_bytes());
	}
	let out = child.wait_with_output().map_err(|e| e.to_string())?;
	let said = String::from_utf8_lossy(&out.stderr).to_lowercase();
	if !out.status.success() && !said.contains("already mounted") {
		return Err(if said.contains("not supported") || said.contains("volume doesn") {
			"This kind of address needs a package that is not installed".to_string()
		} else if said.contains("denied") || said.contains("password") {
			"The name or the password is not right".to_string()
		} else {
			format!("{address} did not answer")
		});
	}
	let info = run(Command::new("gio").args(["info", &address]).env("LC_ALL", "C.UTF-8"))
		.map_err(|_| "Connected, but the folder cannot be shown".to_string())?;
	let place = info.lines().find_map(|l| l.trim().strip_prefix("local path: "));
	place.map(PathBuf::from).ok_or_else(|| "Connected, but the folder cannot be shown".to_string())
}

fn with_user(address: &str, user: &str) -> Result<String, String> {
	let address = address.trim();
	let (kind, rest) = address.split_once("://").unwrap_or(("smb", address.trim_start_matches('/')));
	if rest.is_empty() || !["smb", "sftp", "ftp", "ftps", "dav", "davs", "nfs"].contains(&kind) {
		return Err("An address is like smb://server/folder or sftp://server".to_string());
	}
	Ok(if user.is_empty() || rest.contains('@') {
		format!("{kind}://{rest}")
	} else {
		format!("{kind}://{user}@{rest}")
	})
}

pub fn is_remote(place: &Path) -> bool {
	place.starts_with(remote_root())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn drives_that_can_be_taken_out() {
		let disks = serde_json::json!({ "blockdevices": [
			{ "path": "/dev/nvme0n1", "hotplug": false, "rm": false, "fstype": null, "children": [
				{ "path": "/dev/nvme0n1p1", "hotplug": false, "rm": false, "fstype": "vfat", "mountpoint": "/boot" } ] },
			{ "path": "/dev/sda", "hotplug": true, "rm": true, "fstype": null, "children": [
				{ "path": "/dev/sda1", "hotplug": true, "rm": true, "fstype": "vfat", "label": "PHOTOS", "size": "29G", "mountpoint": "/run/media/me/PHOTOS" },
				{ "path": "/dev/sda2", "hotplug": true, "rm": true, "fstype": "ext4", "label": null, "size": "8G", "mountpoint": null },
				{ "path": "/dev/sda3", "hotplug": true, "rm": true, "fstype": "swap" } ] } ] });
		let mounts = "/dev/sda1 /run/media/me/PHOTOS vfat rw 0 0\n/dev/x /mnt/data ext4 rw 0 0\n";
		let got = all(&disks, mounts, &["smb-share:server=nas,share=my%20music".to_string()]);
		let names: Vec<&str> = got.iter().map(|d| d.name.as_str()).collect();
		assert_eq!(names, ["PHOTOS", "8G drive", "data", "my music on nas"]);
		assert!(got[1].place.is_none() && got[1].leaves && !got[2].leaves && got[3].leaves);
	}

	#[test]
	fn names_and_addresses() {
		assert_eq!(spoken("mtp:host=Google_Pixel_7_2A151FDH"), "Google Pixel 7");
		assert_eq!(spoken("sftp:host=server,user=me"), "server");
		assert_eq!(with_user("nas/music", "").unwrap(), "smb://nas/music");
		assert_eq!(with_user(" sftp://server/x ", "me").unwrap(), "sftp://me@server/x");
		assert!(with_user("http://x", "").is_err() && with_user("smb://", "").is_err());
	}
}
