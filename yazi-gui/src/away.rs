//! Minimise. Hyprland has no such thing: the window goes to a workspace that is not
//! shown, and comes to the person as soon as it is called back, from the dock or the
//! window switcher.

use std::process::{Command, Stdio};

use eframe::egui;
use serde_json::Value;

const PLACE: &str = "special:minimized";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Away {
	#[default]
	No,
	/// On its way: the window still has the keyboard.
	Going,
	Yes,
}

fn on_hyprland() -> bool {
	!cfg!(test) && std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some()
}

fn ask(what: &str) -> Value {
	let out = Command::new("hyprctl").args(["-j", what]).stderr(Stdio::null()).output();
	out.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default()
}

/// Moves this window, without going there.
fn move_to(workspace: &str, focus: bool) {
	let me = std::process::id();
	let all = ask("clients");
	let mine = all.as_array().into_iter().flatten().find(|w| w["pid"] == me);
	let Some(address) = mine.and_then(|w| w["address"].as_str()) else { return };
	let name = workspace.replace(['"', '\\'], "");
	let window = format!("window = \"address:{address}\"");
	let mut steps =
		vec![format!("hl.dsp.window.move({{ workspace = \"{name}\", follow = false, {window} }})")];
	if focus {
		steps.push(format!("hl.dsp.focus({{ {window} }})"));
	}
	for step in steps {
		let _ = Command::new("hyprctl").arg("dispatch").arg(step).stdout(Stdio::null()).status();
	}
}

impl Away {
	pub fn go(&mut self, ctx: &egui::Context) {
		if !on_hyprland() {
			ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
			return;
		}
		*self = Self::Going;
		std::thread::spawn(|| move_to(PLACE, false));
	}

	/// Each frame: whether somebody called it back.
	pub fn look(&mut self, focused: bool) {
		match (*self, focused) {
			(Self::Going, false) => *self = Self::Yes,
			(Self::Yes, true) => {
				*self = Self::No;
				std::thread::spawn(|| {
					// the one the person looks at; the hidden one is only shown over it
					let here = ask("activeworkspace");
					if let Some(name) = here["name"].as_str().filter(|n| !n.starts_with("special")) {
						move_to(name, true);
					}
				});
			}
			_ => {}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn it_comes_back_only_when_it_is_called() {
		let mut away = Away::Going;
		away.look(true); // it still has the keyboard for a moment
		assert_eq!(away, Away::Going);
		away.look(false);
		away.look(false);
		assert_eq!(away, Away::Yes);
		away.look(true);
		assert_eq!(away, Away::No);
	}
}
