//! `OPENSHOT_TOUR=<dir>` shows the welcome and settings windows, light and dark, and leaves pictures in the
//! folder. It ends on the welcome window without the permission, for a script to press its buttons.

use std::path::PathBuf;

use objc2_app_kit::*;

use super::settings::Tab;
use super::util::*;
use super::{settings, welcome};

type Do = Box<dyn FnOnce()>;

fn dir() -> Option<PathBuf> {
    std::env::var_os("OPENSHOT_TOUR").map(PathBuf::from)
}

pub fn requested() -> bool {
    dir().is_some()
}

pub fn run() {
    // What to do, and the name of the picture to take afterwards.
    let looks = ["light", "dark"].into_iter().flat_map(|look| {
        let steps: [(Do, &str); 9] = [
            (
                Box::new(move || {
                    set_look(look == "dark");
                    welcome::demo(false);
                }),
                "welcome-1-missing",
            ),
            (Box::new(close_welcome), ""),
            (Box::new(|| welcome::demo(true)), "welcome-2-ready"),
            (Box::new(close_welcome), ""),
            (Box::new(|| settings::show(Some(Tab::General))), "settings-general"),
            (Box::new(|| settings::show(Some(Tab::Shortcuts))), "settings-shortcuts"),
            (Box::new(settings::demo_listen), "settings-recording"),
            (Box::new(|| settings::show(Some(Tab::About))), "settings-about"),
            (Box::new(settings::close), ""),
        ];
        steps
            .into_iter()
            .map(move |(f, name)| (f, if name.is_empty() { None } else { Some(format!("{look}-{name}.png")) }))
    });
    walk(looks.collect::<Vec<_>>().into_iter());
}

fn close_welcome() {
    welcome::close();
}

fn set_look(dark: bool) {
    let name = unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    NSApplication::sharedApplication(mtm()).setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}

fn walk(mut steps: impl Iterator<Item = (Do, Option<String>)> + 'static) {
    let Some((step, name)) = steps.next() else {
        welcome::demo(false);
        return println!("tour ok");
    };
    step();
    after(900, move || {
        if let Some(name) = name {
            photo(dir().unwrap_or_default().join(name));
        }
        walk(steps);
    });
}

fn photo(path: PathBuf) {
    if !std::process::Command::new("screencapture").arg("-x").arg(&path).status().is_ok_and(|s| s.success()) {
        eprintln!("screencapture failed for {}", path.display());
    }
}
