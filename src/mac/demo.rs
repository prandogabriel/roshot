//! `ROSHOT_DEMO=<dir>` walks through every surface on a real capture and leaves pictures in the folder.
//! CI uses it to show that the app launches, captures, draws and exports on a Mac.

use std::path::PathBuf;
use std::rc::Rc;

use objc2_app_kit::{NSAppearance, NSAppearanceNameDarkAqua, NSApplication};
use objc2_core_foundation::CGPoint;

use super::shot::Shot;
use super::util::*;
use super::{capture, editor, hud, ocr, overlay, shot};

fn dir() -> Option<PathBuf> {
    std::env::var_os("ROSHOT_DEMO").map(PathBuf::from)
}

pub fn requested() -> bool {
    dir().is_some()
}

fn fail(what: &str) -> ! {
    eprintln!("demo failed: {what}");
    std::process::exit(1)
}

/// Photograph the screen with the system tool, as an outside witness.
fn photo(name: &str) {
    let path = dir().unwrap_or_default().join(name);
    let ok = std::process::Command::new("screencapture").arg("-x").arg(path).status().is_ok_and(|s| s.success());
    if !ok {
        eprintln!("screencapture failed for {name}");
    }
}

fn write(name: &str, bytes: &[u8]) {
    if bytes.is_empty() || std::fs::write(dir().unwrap_or_default().join(name), bytes).is_err() {
        fail(name);
    }
}

pub fn run() {
    let started = std::time::Instant::now();
    capture::freeze(None, move |r| {
        let frozen = r.unwrap_or_else(|e| fail(&e));
        println!("captured {} display(s) in {:?}", frozen.len(), started.elapsed());
        println!("windows found: {:?}", frozen[0].windows.iter().map(|w| &w.title).collect::<Vec<_>>());
        let first = shot::Shot::new(frozen[0].image.clone(), frozen[0].scale);
        first.with_png(|png| write("1-capture.png", png));
        ocr::recognize(first.image.clone(), |t| {
            println!("text: {:?}", t.unwrap_or_else(|e| fail(&e)).chars().take(200).collect::<String>())
        });

        let target = frozen[0].windows.first().map(|w| w.window.clone());
        let strip = overlay::crop(&frozen[0], rect(80.0, 640.0, 660.0, 60.0));
        let part = overlay::crop(&frozen[0], rect(80.0, 460.0, 420.0, 256.0));
        overlay::open(frozen, false, |_| {});
        overlay::demo_aim(CGPoint::new(560.0, 330.0));
        after(500, move || {
            photo("2a-aim.png");
            // Ends on the sample text, so the picture also shows that the loupe is the right way up.
            overlay::demo(CGPoint::new(420.0, 420.0), CGPoint::new(135.0, 676.0));
            after(700, move || {
                photo("2-area.png");
                overlay::demo_close();
                if let Some(w) = target {
                    capture::window(&w, |r| match r {
                        Ok(s) => s.with_png(|png| write("3-window.png", png)),
                        Err(e) => fail(&e),
                    });
                }
                after(300, move || floating(first, strip, part));
            });
        });
    });
}

fn floating(first: Rc<Shot>, strip: Option<Rc<Shot>>, part: Option<Rc<Shot>>) {
    hud::preview(first.clone(), None);
    hud::demo_hover();
    hud::toast("Copied");
    after(900, move || {
        photo("4-preview.png");
        hud::demo_clear();
        if let (Some(strip), Some(part)) = (strip, part) {
            hud::preview(strip, None);
            hud::preview(part.clone(), None);
            hud::pin(&part);
        }
        hud::demo_pin_hover();
        hud::toast("Could not save: the disk is full");
        after(900, move || {
            photo("4b-floating.png");
            hud::demo_clear();
            edit(first);
        });
    });
}

fn edit(first: Rc<Shot>) {
    editor::open(first);
    after(700, || {
        editor::demo();
        after(700, || {
            photo("5-editor.png");
            let out = editor::demo_export().unwrap_or_else(|| fail("export"));
            out.with_png(|png| {
                write("6-export.png", png);
                backgrounds();
            });
        });
    });
}

/// The background panel in light and dark, with the picture it makes.
fn backgrounds() {
    editor::demo_background(6);
    after(900, || {
        photo("5b-background.png");
        let out = editor::demo_export().unwrap_or_else(|| fail("export with a background"));
        out.with_png(|png| write("6b-export-background.png", png));
        let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
        NSApplication::sharedApplication(mtm()).setAppearance(dark.as_deref());
        editor::demo_background(102);
        editor::demo_style();
        after(900, || {
            photo("5c-background-dark.png");
            println!("demo ok");
            after(300, || NSApplication::sharedApplication(mtm()).terminate(None));
        });
    });
}
