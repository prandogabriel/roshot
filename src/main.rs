#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // Only the Mac code uses it.
mod aim;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // Only the Mac app uses it.
mod keys;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // Only the Mac code uses it.
mod model;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod recording;

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Roshot runs on macOS 14 or later.");
    std::process::exit(1);
}
