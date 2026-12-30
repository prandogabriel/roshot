mod app;
mod capture;
mod demo;
mod editor;
mod form;
mod hotkeys;
mod hud;
mod ocr;
mod overlay;
mod prefs;
mod recbar;
mod record;
mod recorder;
mod render;
mod settings;
mod shot;
mod tour;
#[allow(dead_code)] // Shared kit: some pieces are for surfaces still being built.
mod ui;
mod util;
mod welcome;

pub use app::run;
