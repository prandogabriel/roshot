use std::path::PathBuf;

use objc2_foundation::{NSHomeDirectory, NSUserDefaults};

use super::util::ns;

pub const COPY: &str = "copyAfterCapture";
pub const SOUND: &str = "playSound";
pub const SYSTEM_KEYS: &str = "useCommandShift";
pub const RECORD_SYSTEM: &str = "recordSystemSound";
pub const RECORD_MICROPHONE: &str = "recordMicrophone";
pub const WELCOMED: &str = "welcomed";
const DIR: &str = "saveFolder";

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
        .unwrap_or_else(|| PathBuf::from(NSHomeDirectory().to_string()).join("Pictures/OpenShot"))
}

pub fn set_save_dir(path: &str) {
    unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&ns(path)), &ns(DIR)) };
}
