use std::fs;
use std::path::PathBuf;

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

#[derive(Clone, Debug)]
pub struct TorenPalette {
	pub paper: Color32,
	pub surface: Color32,
	pub surface_alt: Color32,
	pub line: Color32,
	pub ink: Color32,
	pub ink_dim: Color32,
	pub accent: Color32,
	pub on_accent: Color32,
	pub danger: Color32,
}

impl Default for TorenPalette {
	fn default() -> Self {
		Self {
			paper: Color32::from_rgb(14, 14, 16),
			surface: Color32::from_rgb(20, 20, 23),
			surface_alt: Color32::from_rgb(28, 28, 32),
			line: Color32::from_rgb(48, 48, 54),
			ink: Color32::from_rgb(236, 236, 240),
			ink_dim: Color32::from_rgb(148, 148, 158),
			accent: Color32::from_rgb(163, 201, 254),
			on_accent: Color32::from_rgb(18, 20, 24),
			danger: Color32::from_rgb(226, 52, 42),
		}
	}
}

impl TorenPalette {
	pub fn from_toren_cache() -> Self {
		let mut pal = Self::default();
		let Some(cache) = dirs::cache_dir() else {
			return pal;
		};
		let path: PathBuf = cache.join("toren").join("colors.json");
		let Ok(raw) = fs::read_to_string(path) else {
			return pal;
		};
		let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
			return pal;
		};
		if let Some(c) = json.get("primary").and_then(|v| v.as_str()).and_then(parse_hex) {
			pal.accent = c;
		}
		if let Some(c) = json.get("on_primary").and_then(|v| v.as_str()).and_then(parse_hex) {
			pal.on_accent = c;
		}
		if let Some(c) = json.get("background").and_then(|v| v.as_str()).and_then(parse_hex) {
			pal.paper = c;
		}
		if let Some(c) = json.get("surface_container").and_then(|v| v.as_str()).and_then(parse_hex) {
			pal.surface = c;
		}
		if let Some(c) = json.get("surface_container_high").and_then(|v| v.as_str()).and_then(parse_hex) {
			pal.surface_alt = c;
		}
		pal
	}

	pub fn apply(&self, ctx: &egui::Context) {
		let mut visuals = Visuals::dark();
		visuals.panel_fill = self.paper;
		visuals.window_fill = self.surface;
		visuals.extreme_bg_color = self.paper;
		visuals.faint_bg_color = self.surface;
		visuals.selection.bg_fill = self.accent.gamma_multiply(0.28);
		visuals.selection.stroke = Stroke::new(1.0_f32, self.accent);
		visuals.widgets.noninteractive.bg_fill = self.surface;
		visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.line);
		visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.ink);
		visuals.widgets.noninteractive.corner_radius = CornerRadius::ZERO;
		visuals.widgets.inactive.bg_fill = self.surface_alt;
		visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.line);
		visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.ink);
		visuals.widgets.inactive.corner_radius = CornerRadius::ZERO;
		visuals.widgets.hovered.bg_fill = self.surface_alt;
		visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent);
		visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.ink);
		visuals.widgets.hovered.corner_radius = CornerRadius::ZERO;
		visuals.widgets.active.bg_fill = self.accent;
		visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, self.accent);
		visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, self.on_accent);
		visuals.widgets.active.corner_radius = CornerRadius::ZERO;
		visuals.window_corner_radius = CornerRadius::ZERO;
		visuals.menu_corner_radius = CornerRadius::ZERO;
		ctx.set_visuals(visuals);
	}
}

fn parse_hex(s: &str) -> Option<Color32> {
	let hex = s.trim().strip_prefix('#')?;
	if hex.len() != 6 {
		return None;
	}
	let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
	let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
	let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
	Some(Color32::from_rgb(r, g, b))
}
