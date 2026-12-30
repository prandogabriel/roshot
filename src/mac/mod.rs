mod app;
mod capture;
mod demo;
mod editor;
mod hotkeys;
mod hud;
mod ocr;
mod overlay;
mod prefs;
mod recbar;
mod record;
mod render;
mod shot;
#[allow(dead_code)] // Shared kit: some pieces are for surfaces still being built.
mod ui;
mod util;

pub use app::run;
