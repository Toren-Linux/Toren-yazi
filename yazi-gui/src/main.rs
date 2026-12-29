mod app;
mod fs_worker;
mod icons;
mod preview;
mod theme;

use std::path::PathBuf;

use clap::Parser;
use eframe::egui;

#[derive(Parser, Debug)]
#[command(name = "toren-yazi", about = "Toren Files — fast native file manager")]
struct Args {
	/// Starting directory (defaults to current working directory or $HOME)
	path: Option<PathBuf>,
}

fn main() -> eframe::Result<()> {
	let args = Args::parse();
	let start_dir = args
		.path
		.filter(|p| p.is_dir())
		.or_else(|| std::env::current_dir().ok())
		.or_else(dirs::home_dir)
		.unwrap_or_else(|| PathBuf::from("/"));

	let options = eframe::NativeOptions {
		viewport: egui::ViewportBuilder::default()
			.with_title("Toren Files")
			.with_app_id("org.toren.yazi")
			.with_inner_size([1180.0, 740.0])
			.with_min_inner_size([720.0, 460.0]),
		// With vsync on, a hidden window waits inside a draw for a frame that the
		// desktop sends only to visible ones. Until then it answers nothing, and the
		// desktop reports it as not responding. `update` keeps the frame rate down.
		vsync: false,
		..Default::default()
	};

	eframe::run_native(
		"Toren Files",
		options,
		Box::new(move |cc| Ok(Box::new(app::TorenYaziApp::new(cc, start_dir)))),
	)
}
