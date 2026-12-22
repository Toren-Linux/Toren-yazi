use std::fs;
use std::path::PathBuf;

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Vec2, Visuals};

#[derive(Clone, Debug)]
pub struct TorenPalette {
	pub paper: Color32,
	pub surface: Color32,
	pub surface_alt: Color32,
	pub surface_hover: Color32,
	pub line: Color32,
	pub ink: Color32,
	pub ink_dim: Color32,
	pub accent: Color32,
	pub on_accent: Color32,
	pub danger: Color32,
	#[allow(dead_code)]
	pub success: Color32,
	pub warning: Color32,
	#[allow(dead_code)]
	pub purple: Color32,
	#[allow(dead_code)]
	pub teal: Color32,
}

impl Default for TorenPalette {
	fn default() -> Self {
		Self {
			paper: Color32::from_rgb(12, 13, 16),
			surface: Color32::from_rgb(19, 21, 26),
			surface_alt: Color32::from_rgb(27, 30, 37),
			surface_hover: Color32::from_rgb(35, 39, 49),
			line: Color32::from_rgb(40, 44, 54),
			ink: Color32::from_rgb(236, 238, 244),
			ink_dim: Color32::from_rgb(140, 146, 160),
			accent: Color32::from_rgb(130, 180, 255),
			on_accent: Color32::from_rgb(14, 16, 22),
			danger: Color32::from_rgb(235, 77, 75),
			success: Color32::from_rgb(72, 213, 151),
			warning: Color32::from_rgb(246, 185, 59),
			purple: Color32::from_rgb(179, 136, 255),
			teal: Color32::from_rgb(78, 205, 196),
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
		if let Some(c) = json.get("surface_container_high").and_then(|v| v.as_str()).and_then(parse_hex)
		{
			pal.surface_alt = c;
		}
		pal
	}

	pub fn apply(&self, ctx: &egui::Context) {
		let mut visuals = Visuals::dark();
		let radius_sm = CornerRadius::same(6);
		let radius_md = CornerRadius::same(8);

		visuals.panel_fill = self.paper;
		visuals.window_fill = self.surface;
		visuals.extreme_bg_color = Color32::from_rgb(10, 11, 14);
		visuals.faint_bg_color = self.surface;
		visuals.selection.bg_fill = self.accent.gamma_multiply(0.24);
		visuals.selection.stroke = Stroke::new(1.0_f32, self.accent);

		visuals.widgets.noninteractive.bg_fill = self.surface;
		visuals.widgets.noninteractive.weak_bg_fill = self.surface;
		visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.line);
		visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.ink);
		visuals.widgets.noninteractive.corner_radius = radius_sm;

		visuals.widgets.inactive.bg_fill = self.surface_alt;
		visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
		visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.line);
		visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.ink);
		visuals.widgets.inactive.corner_radius = radius_sm;

		visuals.widgets.hovered.bg_fill = self.surface_hover;
		visuals.widgets.hovered.weak_bg_fill = self.surface_hover;
		visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent.gamma_multiply(0.7));
		visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.ink);
		visuals.widgets.hovered.corner_radius = radius_sm;

		visuals.widgets.active.bg_fill = self.accent;
		visuals.widgets.active.weak_bg_fill = self.accent;
		visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, self.accent);
		visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, self.on_accent);
		visuals.widgets.active.corner_radius = radius_sm;

		visuals.window_corner_radius = radius_md;
		visuals.window_stroke = Stroke::new(1.0_f32, self.line);
		visuals.menu_corner_radius = radius_sm;
		ctx.set_visuals(visuals);

		let mut style = (*ctx.style()).clone();
		style.spacing.item_spacing = Vec2::new(8.0, 4.0);
		style.spacing.button_padding = Vec2::new(10.0, 5.0);
		style.spacing.window_margin = Margin::same(14);
		style.spacing.scroll.bar_width = 6.0;
		style.spacing.scroll.handle_min_length = 28.0;
		style.spacing.scroll.bar_inner_margin = 2.0;
		ctx.set_style(style);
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
