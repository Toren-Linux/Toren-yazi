use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, Vec2, pos2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
	Folder,
	Symlink,
	Image,
	Video,
	Audio,
	Code,
	Config,
	Archive,
	Document,
	Executable,
	GenericFile,
	Home,
	Desktop,
	Downloads,
	Pictures,
	Music,
	Videos,
	Drive,
	Trash,
}

pub fn paint_icon(
	painter: &Painter,
	rect: Rect,
	kind: IconKind,
	accent: Color32,
	ink_dim: Color32,
) {
	let c = rect.center();
	let s = rect.width().min(rect.height());

	match kind {
		IconKind::Folder => {
			let w = s * 0.86;
			let h = s * 0.68;
			let left = c.x - w * 0.5;
			let top = c.y - h * 0.46;
			// Folder tab
			let tab = Rect::from_min_size(pos2(left, top), Vec2::new(w * 0.42, h * 0.22));
			painter.rect_filled(tab, CornerRadius::same((s * 0.08) as u8), accent.gamma_multiply(0.85));
			// Folder body
			let body = Rect::from_min_size(pos2(left, top + h * 0.14), Vec2::new(w, h * 0.86));
			painter.rect_filled(body, CornerRadius::same((s * 0.1) as u8), accent);
			// Subtle top highlight
			let hi = Rect::from_min_size(
				pos2(left + 1.0, top + h * 0.16),
				Vec2::new(w - 2.0, (h * 0.12).max(1.5)),
			);
			painter.rect_filled(hi, CornerRadius::ZERO, Color32::from_white_alpha(45));
		}
		IconKind::Home => {
			let stroke = Stroke::new((s * 0.09).max(1.4), accent);
			let roof = [
				pos2(c.x - s * 0.36, c.y - s * 0.02),
				pos2(c.x, c.y - s * 0.34),
				pos2(c.x + s * 0.36, c.y - s * 0.02),
			];
			painter.line_segment([roof[0], roof[1]], stroke);
			painter.line_segment([roof[1], roof[2]], stroke);
			let base = Rect::from_min_max(
				pos2(c.x - s * 0.24, c.y - s * 0.04),
				pos2(c.x + s * 0.24, c.y + s * 0.32),
			);
			painter.rect_stroke(base, CornerRadius::same(2), stroke, eframe::egui::StrokeKind::Inside);
		}
		IconKind::Desktop => {
			let stroke = Stroke::new((s * 0.08).max(1.3), accent);
			let screen = Rect::from_center_size(pos2(c.x, c.y - s * 0.05), Vec2::new(s * 0.72, s * 0.50));
			painter.rect_stroke(screen, CornerRadius::same(3), stroke, eframe::egui::StrokeKind::Inside);
			painter.line_segment(
				[pos2(c.x - s * 0.18, c.y + s * 0.30), pos2(c.x + s * 0.18, c.y + s * 0.30)],
				stroke,
			);
		}
		IconKind::Downloads => {
			let stroke = Stroke::new((s * 0.09).max(1.4), accent);
			painter.line_segment([pos2(c.x, c.y - s * 0.30), pos2(c.x, c.y + s * 0.14)], stroke);
			painter
				.line_segment([pos2(c.x - s * 0.18, c.y - s * 0.02), pos2(c.x, c.y + s * 0.16)], stroke);
			painter
				.line_segment([pos2(c.x + s * 0.18, c.y - s * 0.02), pos2(c.x, c.y + s * 0.16)], stroke);
			painter.line_segment(
				[pos2(c.x - s * 0.28, c.y + s * 0.30), pos2(c.x + s * 0.28, c.y + s * 0.30)],
				stroke,
			);
		}
		IconKind::Drive => {
			let stroke = Stroke::new((s * 0.08).max(1.3), accent);
			let box_r = Rect::from_center_size(c, Vec2::new(s * 0.72, s * 0.44));
			painter.rect_stroke(box_r, CornerRadius::same(3), stroke, eframe::egui::StrokeKind::Inside);
			painter.circle_filled(pos2(box_r.right() - s * 0.14, c.y), (s * 0.06).max(1.5), accent);
		}
		IconKind::Trash => {
			let stroke = Stroke::new((s * 0.08).max(1.3), accent);
			// Lid
			painter.line_segment(
				[pos2(c.x - s * 0.30, c.y - s * 0.22), pos2(c.x + s * 0.30, c.y - s * 0.22)],
				stroke,
			);
			painter.line_segment(
				[pos2(c.x - s * 0.12, c.y - s * 0.32), pos2(c.x + s * 0.12, c.y - s * 0.32)],
				stroke,
			);
			// Bin
			let bin = Rect::from_min_max(
				pos2(c.x - s * 0.24, c.y - s * 0.18),
				pos2(c.x + s * 0.24, c.y + s * 0.32),
			);
			painter.rect_stroke(bin, CornerRadius::same(2), stroke, eframe::egui::StrokeKind::Inside);
			// Vertical ribs
			painter.line_segment(
				[pos2(c.x - s * 0.08, c.y - s * 0.08), pos2(c.x - s * 0.08, c.y + s * 0.22)],
				stroke,
			);
			painter.line_segment(
				[pos2(c.x + s * 0.08, c.y - s * 0.08), pos2(c.x + s * 0.08, c.y + s * 0.22)],
				stroke,
			);
		}
		_ => {
			// Document page silhouette
			let w = s * 0.66;
			let h = s * 0.80;
			let page = Rect::from_center_size(c, Vec2::new(w, h));
			let fill = Color32::from_rgb(36, 40, 50);
			let border = match kind {
				IconKind::Image | IconKind::Pictures => Color32::from_rgb(179, 136, 255),
				IconKind::Video | IconKind::Videos => Color32::from_rgb(244, 114, 182),
				IconKind::Audio | IconKind::Music => Color32::from_rgb(78, 205, 196),
				IconKind::Code => Color32::from_rgb(246, 185, 59),
				IconKind::Config => Color32::from_rgb(96, 165, 250),
				IconKind::Archive => Color32::from_rgb(235, 97, 85),
				IconKind::Executable => Color32::from_rgb(72, 213, 151),
				IconKind::Symlink => Color32::from_rgb(78, 205, 196),
				_ => ink_dim,
			};
			painter.rect_filled(page, CornerRadius::same((s * 0.08) as u8), fill);
			painter.rect_stroke(
				page,
				CornerRadius::same((s * 0.08) as u8),
				Stroke::new((s * 0.05).max(1.0), border.gamma_multiply(0.85)),
				eframe::egui::StrokeKind::Inside,
			);
			// Folded corner accent
			let fold = s * 0.18;
			let corner = Rect::from_min_size(pos2(page.right() - fold, page.top()), Vec2::splat(fold));
			painter.rect_filled(corner, CornerRadius::ZERO, border.gamma_multiply(0.45));

			// Inner emblem lines
			let line_stroke = Stroke::new((s * 0.06).max(1.1), border);
			match kind {
				IconKind::Image | IconKind::Pictures => {
					painter.circle_filled(pos2(c.x - w * 0.16, c.y - h * 0.10), (s * 0.07).max(1.5), border);
					painter.line_segment(
						[pos2(c.x - w * 0.28, c.y + h * 0.20), pos2(c.x - w * 0.04, c.y - h * 0.02)],
						line_stroke,
					);
					painter.line_segment(
						[pos2(c.x - w * 0.04, c.y - h * 0.02), pos2(c.x + w * 0.24, c.y + h * 0.20)],
						line_stroke,
					);
				}
				IconKind::Video | IconKind::Videos => {
					let tri = vec![
						pos2(c.x - w * 0.12, c.y - h * 0.14),
						pos2(c.x + w * 0.20, c.y),
						pos2(c.x - w * 0.12, c.y + h * 0.14),
					];
					painter.add(eframe::egui::Shape::convex_polygon(tri, border, Stroke::NONE));
				}
				_ => {
					let lx1 = page.left() + w * 0.22;
					let lx2 = page.right() - w * 0.22;
					painter.line_segment([pos2(lx1, c.y - h * 0.04), pos2(lx2, c.y - h * 0.04)], line_stroke);
					painter.line_segment(
						[pos2(lx1, c.y + h * 0.14), pos2(lx2 - w * 0.14, c.y + h * 0.14)],
						line_stroke,
					);
				}
			}
		}
	}
}

pub fn sidebar_icon(label: &str) -> IconKind {
	match label {
		"Home" => IconKind::Home,
		"Desktop" => IconKind::Desktop,
		"Downloads" => IconKind::Downloads,
		"Pictures" => IconKind::Pictures,
		"Videos" => IconKind::Videos,
		"Music" => IconKind::Music,
		"Root /" => IconKind::Drive,
		"Trash" => IconKind::Trash,
		_ => IconKind::Folder,
	}
}

pub fn entry_icon(is_dir: bool, is_symlink: bool, mode: u32, path: &std::path::Path) -> IconKind {
	if is_dir {
		return IconKind::Folder;
	}
	if is_symlink {
		return IconKind::Symlink;
	}
	let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
	match ext.as_str() {
		"png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" => IconKind::Image,
		"mp4" | "mkv" | "webm" | "mov" | "avi" => IconKind::Video,
		"mp3" | "flac" | "wav" | "ogg" | "opus" => IconKind::Audio,
		"rs" | "py" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "go" | "sh" => {
			IconKind::Code
		}
		"json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "conf" => IconKind::Config,
		"zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" => IconKind::Archive,
		"pdf" | "doc" | "docx" | "epub" | "md" | "txt" => IconKind::Document,
		_ if (mode & 0o111) != 0 => IconKind::Executable,
		_ => IconKind::GenericFile,
	}
}

#[allow(dead_code)]
pub fn _unused_pos(_: Pos2) {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarIcon {
	Grid,
	List,
	Columns,
	Search,
	Eye,
}

pub fn paint_toolbar_icon(painter: &Painter, rect: Rect, icon: ToolbarIcon, color: Color32) {
	let c = rect.center();
	let s = rect.width().min(rect.height()) * 0.72;
	match icon {
		ToolbarIcon::Grid => {
			let cell = s * 0.42;
			let gap = s * 0.16;
			let start_x = c.x - cell - gap * 0.5;
			let start_y = c.y - cell - gap * 0.5;
			for r in 0..2 {
				for col in 0..2 {
					let box_r = Rect::from_min_size(
						pos2(start_x + col as f32 * (cell + gap), start_y + r as f32 * (cell + gap)),
						Vec2::splat(cell),
					);
					painter.rect_filled(box_r, CornerRadius::same(1), color);
				}
			}
		}
		ToolbarIcon::List => {
			let left = c.x - s * 0.48;
			let right = c.x + s * 0.48;
			let stroke = Stroke::new((s * 0.13).max(1.5), color);
			for row in [-0.30_f32, 0.0, 0.30] {
				let y = c.y + s * row;
				painter.circle_filled(pos2(left + s * 0.08, y), (s * 0.08).max(1.2), color);
				painter.line_segment([pos2(left + s * 0.24, y), pos2(right, y)], stroke);
			}
		}
		ToolbarIcon::Columns => {
			let col_w = s * 0.25;
			let gap = s * 0.12;
			let total_w = col_w * 3.0 + gap * 2.0;
			let start_x = c.x - total_w * 0.5;
			let h = s * 0.78;
			let top = c.y - h * 0.5;
			for i in 0..3 {
				let col_r =
					Rect::from_min_size(pos2(start_x + i as f32 * (col_w + gap), top), Vec2::new(col_w, h));
				painter.rect_filled(col_r, CornerRadius::same(1), color);
			}
		}
		ToolbarIcon::Search => {
			let r = s * 0.34;
			let center = pos2(c.x - s * 0.08, c.y - s * 0.08);
			let stroke = Stroke::new((s * 0.13).max(1.5), color);
			painter.circle_stroke(center, r, stroke);
			let handle_start = pos2(center.x + r * 0.72, center.y + r * 0.72);
			let handle_end = pos2(c.x + s * 0.44, c.y + s * 0.44);
			painter.line_segment([handle_start, handle_end], stroke);
		}
		ToolbarIcon::Eye => {
			let stroke = Stroke::new((s * 0.12).max(1.4), color);
			let w = s * 0.48;
			let h = s * 0.30;
			let pts_top = [
				pos2(c.x - w, c.y),
				pos2(c.x - w * 0.45, c.y - h),
				pos2(c.x + w * 0.45, c.y - h),
				pos2(c.x + w, c.y),
			];
			let pts_bot = [
				pos2(c.x - w, c.y),
				pos2(c.x - w * 0.45, c.y + h),
				pos2(c.x + w * 0.45, c.y + h),
				pos2(c.x + w, c.y),
			];
			for win in pts_top.windows(2) {
				painter.line_segment([win[0], win[1]], stroke);
			}
			for win in pts_bot.windows(2) {
				painter.line_segment([win[0], win[1]], stroke);
			}
			painter.circle_filled(c, (s * 0.15).max(2.0), color);
		}
	}
}
