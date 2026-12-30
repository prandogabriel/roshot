use std::path::PathBuf;

use objc2::rc::Retained;
use objc2_foundation::{NSHomeDirectory, NSString, NSUserDefaults};

use super::util::ns;
use crate::keys::{self, ACTIONS, Action, Shortcut};

pub const COPY: &str = "copyAfterCapture";
pub const SOUND: &str = "playSound";
pub const RECORD_SYSTEM: &str = "recordSystemSound";
pub const RECORD_MICROPHONE: &str = "recordMicrophone";
pub const WELCOMED: &str = "welcomed";
const DIR: &str = "saveFolder";
/// Until 0.1 one switch moved all shortcuts to Command and Shift.
const OLD_COMMAND_SHIFT: &str = "useCommandShift";

fn default(key: &str) -> bool {
    matches!(key, COPY | SOUND | RECORD_SYSTEM)
}

pub fn get(key: &str) -> bool {
    let d = NSUserDefaults::standardUserDefaults();
    if d.objectForKey(&ns(key)).is_some() { d.boolForKey(&ns(key)) } else { default(key) }
}

pub fn set(key: &str, v: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(v, &ns(key));
}

/// Pictures, not Desktop: macOS asks for extra permission before an app may write to the Desktop.
pub fn save_dir() -> PathBuf {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&ns(DIR))
        .map(|s| PathBuf::from(s.to_string()))
        .unwrap_or_else(|| PathBuf::from(NSHomeDirectory().to_string()).join("Pictures/Roshot"))
}

pub fn set_save_dir(path: &str) {
    unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&ns(path)), &ns(DIR)) };
}

fn shortcut_key(action: Action) -> Retained<NSString> {
    ns(&format!("shortcut.{}", action.info().id))
}

pub fn shortcut(action: Action) -> Option<Shortcut> {
    match NSUserDefaults::standardUserDefaults().stringForKey(&shortcut_key(action)) {
        Some(s) => Shortcut::parse(&s.to_string()),
        None => keys::default(action, false),
    }
}

/// `None` is stored as an empty text, to tell a removed shortcut from one that was never changed.
pub fn set_shortcut(action: Action, s: Option<Shortcut>) {
    let text = ns(&s.map(Shortcut::store).unwrap_or_default());
    unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&text), &shortcut_key(action)) };
}

pub fn restore_shortcuts() {
    for i in ACTIONS {
        NSUserDefaults::standardUserDefaults().removeObjectForKey(&shortcut_key(i.action));
    }
}

/// Carries settings of earlier versions over.
pub fn migrate() {
    let d = NSUserDefaults::standardUserDefaults();
    if d.boolForKey(&ns(OLD_COMMAND_SHIFT)) {
        for i in ACTIONS.iter().filter(|i| d.objectForKey(&shortcut_key(i.action)).is_none()) {
            if let Some(s) = keys::default(i.action, true) {
                set_shortcut(i.action, Some(s));
            }
        }
    }
    d.removeObjectForKey(&ns(OLD_COMMAND_SHIFT));
}

/// Saved background presets as (name, encoded look).
pub fn presets() -> Vec<(String, String)> {
    let all = text("presets").unwrap_or_default();
    all.lines().filter_map(|l| l.split_once('\t')).map(|(n, f)| (n.into(), f.into())).collect()
}

pub fn set_presets(all: &[(String, String)]) {
    let lines: Vec<String> = all.iter().map(|(n, f)| format!("{n}\t{f}")).collect();
    set_text("presets", &lines.join("\n"));
}

/// The background used last, and the preset that new screenshots start with.
pub const LAST_LOOK: &str = "lastLook";
pub const START_PRESET: &str = "startPreset";
pub const OWN_PICTURE: &str = "ownPicture";

pub fn text(key: &str) -> Option<String> {
    NSUserDefaults::standardUserDefaults().stringForKey(&ns(key)).map(|s| s.to_string()).filter(|s| !s.is_empty())
}

pub fn set_text(key: &str, v: &str) {
    unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&ns(v)), &ns(key)) };
}
