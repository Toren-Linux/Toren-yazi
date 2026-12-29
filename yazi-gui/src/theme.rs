//! Toren's colours, fonts and corners, read from the files the desktop writes.

use std::fs;

use eframe::egui::{
	self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
	Visuals, vec2,
};

#[derive(Clone, Debug)]
pub struct Theme {
	pub paper: Color32,
	pub surface: Color32,
	pub raised: Color32,
	pub hover: Color32,
	pub line: Color32,
	pub ink: Color32,
	pub dim: Color32,
	pub accent: Color32,
	pub on_accent: Color32,
	pub danger: Color32,
	pub on_danger: Color32,
	pub dark: bool,
	pub round: u8,
}

fn hex(s: &str) -> Option<Color32> {
	let n = u32::from_str_radix(s.trim().strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
	Some(Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

pub fn strong(size: f32) -> FontId {
	FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn icon(size: f32) -> FontId {
	FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn text(size: f32) -> FontId {
	FontId::proportional(size)
}

impl Theme {
	pub fn read() -> Self {
		let colours =
			dirs::cache_dir().and_then(|d| fs::read_to_string(d.join("toren/colors.json")).ok());
		let colours: serde_json::Value =
			colours.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
		let get = |name: &str, or: u32| {
			let own = colours[name].as_str().and_then(hex);
			own.unwrap_or(Color32::from_rgb((or >> 16) as u8, (or >> 8) as u8, or as u8))
		};
		let paper = get("background", 0x0c0d10);
		let light = 0.3 * paper.r() as f32 + 0.6 * paper.g() as f32 + 0.1 * paper.b() as f32;
		// The file Settings writes for rounded corners; outside Toren there is none
		let corners =
			dirs::config_dir().and_then(|d| fs::read_to_string(d.join("gtk-4.0/toren-corners.css")).ok());
		Self {
			paper,
			surface: get("surface_container", 0x13151a),
			raised: get("surface_container_high", 0x1b1e25),
			hover: get("surface_container_highest", 0x232731),
			line: get("outline_variant", 0x282c36),
			ink: get("on_surface", 0xeceef4),
			dim: get("on_surface_variant", 0x8c92a0),
			accent: get("primary", 0x82b4ff),
			on_accent: get("on_primary", 0x0e1016),
			danger: get("error", 0xffb4ab),
			on_danger: get("on_error", 0x690005),
			dark: light < 128.0,
			round: if corners.is_some_and(|c| c.contains("sharp-gtk")) { 0 } else { 8 },
		}
	}

	pub fn corner(&self) -> CornerRadius {
		CornerRadius::same(self.round)
	}

	/// Behind the current entry, and behind the selected ones.
	pub fn chosen(&self) -> Color32 {
		self.accent.gamma_multiply(if self.dark { 0.20 } else { 0.26 })
	}

	pub fn apply(&self, ctx: &egui::Context) {
		let mut v = if self.dark { Visuals::dark() } else { Visuals::light() };
		let r = self.corner();
		v.panel_fill = self.paper;
		v.window_fill = self.surface;
		v.extreme_bg_color = self.paper;
		v.faint_bg_color = self.surface;
		v.window_corner_radius = r;
		v.menu_corner_radius = r;
		v.window_stroke = Stroke::new(1.0_f32, self.line);
		v.selection.bg_fill = self.accent.gamma_multiply(0.35);
		v.selection.stroke = Stroke::new(1.0_f32, self.accent);
		let w = &mut v.widgets;
		for (state, fill, ink) in [
			(&mut w.noninteractive, self.surface, self.ink),
			(&mut w.inactive, self.raised, self.ink),
			(&mut w.hovered, self.hover, self.ink),
			(&mut w.active, self.hover, self.accent),
			(&mut w.open, self.raised, self.ink),
		] {
			state.bg_fill = fill;
			state.weak_bg_fill = fill;
			state.bg_stroke = Stroke::NONE;
			state.fg_stroke = Stroke::new(1.0_f32, ink);
			state.corner_radius = r;
			state.expansion = 0.0;
		}
		v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.line);
		ctx.set_visuals(v);
		ctx.style_mut(|s| {
			s.spacing.item_spacing = vec2(8.0, 6.0);
			s.spacing.button_padding = vec2(10.0, 5.0);
			s.spacing.menu_margin = Margin::same(6);
			s.spacing.scroll.bar_width = 7.0;
			for font in s.text_styles.values_mut() {
				font.size = font.size.max(13.5);
			}
		});
	}
}

/// Toren's own fonts where they are installed, egui's elsewhere.
pub fn fonts(ctx: &egui::Context) {
	let mut f = FontDefinitions::default();
	let add = |f: &mut FontDefinitions, name: &str, files: &[&str]| {
		let found = files.iter().find_map(|p| fs::read(p).ok());
		let Some(bytes) = found.filter(|b| ttf_parser::Face::parse(b, 0).is_ok()) else {
			return false;
		};
		f.font_data.insert(name.into(), FontData::from_owned(bytes).into());
		true
	};
	const DIR: &str = "/usr/share/fonts/TTF/";
	let path = |file: &str| format!("{DIR}{file}");
	let body = add(&mut f, "body", &[&path("SpaceGrotesk-Regular.ttf")]);
	let bold = add(&mut f, "bold", &[&path("SpaceGrotesk-Medium.ttf"), &path("DejaVuSans-Bold.ttf")]);
	let mono = add(&mut f, "mono", &[&path("JetBrainsMonoNerdFont-Regular.ttf")]);
	let glyphs = add(&mut f, "glyphs", &[&path("MaterialSymbolsRounded.ttf")]);
	let wide =
		add(&mut f, "wide", &["/usr/share/fonts/noto/NotoSans-Regular.ttf", &path("DejaVuSans.ttf")]);
	let proportional = f.families.entry(FontFamily::Proportional).or_default();
	if body {
		proportional.insert(0, "body".into());
	}
	if wide {
		proportional.push("wide".into());
	}
	let all = proportional.clone();
	let monospace = f.families.entry(FontFamily::Monospace).or_default();
	if mono {
		monospace.insert(0, "mono".into());
	}
	if wide {
		monospace.push("wide".into());
	}
	let with = |own: bool, name: &str| {
		own.then(|| name.to_string()).into_iter().chain(all.clone()).collect::<Vec<_>>()
	};
	f.families.insert(FontFamily::Name("strong".into()), with(bold, "bold"));
	f.families.insert(FontFamily::Name("icons".into()), with(glyphs, "glyphs"));
	ctx.set_fonts(f);
}
