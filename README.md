<img src="assets/icon.png" width="96" alt="">

# Roshot

A small, fast screenshot tool for macOS, written in Rust. It lives in the menu bar, and screenshots never leave your Mac.

## Install

You need macOS 14 or later, [Rust](https://rustup.rs) and Apple's command line tools (`xcode-select --install`).

```sh
git clone https://github.com/prandogabriel/openshot && cd openshot
./scripts/install.sh
```

The script builds the app, puts it in Applications and opens it. A small window helps you allow Screen Recording, which macOS requires, and reopens Roshot if needed.

After your first capture, macOS 15 and later also ask whether Roshot may "bypass the system private window picker". Choose **Allow**. macOS repeats that question from time to time for every screenshot app that works this way.

If your keychain has a code signing certificate, such as the free "Apple Development" one that Xcode creates, the script uses it and macOS remembers the permission after an update. Without one you have to grant it again after each update.

The `Roshot.dmg` built by CI is not notarized, because that needs a paid Apple Developer account. macOS blocks it on first open until you choose **Open Anyway** in System Settings, Privacy & Security.

## Use

| Shortcut | What it does |
| --- | --- |
| ⌥⇧4 | Capture an area. Space switches to windows, Space while dragging moves the selection, Shift makes it square, Option grows it from the centre, Esc cancels |
| ⌥⇧5 | Capture a window |
| ⌥⇧3 | Capture the screen under the mouse |
| ⌥⇧6 | Copy the text in an area |
| ⌥⇧7 | Record an area or window, and stop recording |
| ⌥⇧8 | Record the screen under the mouse, and stop recording |

Change them in Settings, Shortcuts, where Repeat Last Area can have one too. To use ⇧⌘3, ⇧⌘4 or ⇧⌘5, first turn off the macOS ones in Keyboard settings.

After a capture, a preview appears in the corner. Hover it to copy, save, annotate, pin or read its text, or drag it straight into another app. Swipe it left with two fingers to dismiss it. A pinned shot stays on top: drag a corner or pinch to resize it, scroll to fade it, double-click to close it.

A recording starts with a small bar that switches the Mac's sound and the microphone on or off. Press Return to record. The menu bar shows the time, and a click there stops. Recordings are MP4 files in the same folder as saved screenshots, with both sounds mixed into one track. macOS asks for microphone access the first time you turn it on.

In the editor, each tool has a key: `V` select, `C` crop, `A` arrow, `L` line, `R` rectangle, `O` ellipse, `P` pen, `H` highlighter, `T` text, `N` counter, `B` pixelate. `1` to `7` pick a colour, and Shift keeps lines straight and boxes square.

`G` opens the background panel: gradients, your desktop picture, your own picture, a blur or a plain colour, with padding, inset, corners, shadow and a fixed ratio. Save a look you like as a preset, and choose one that every new screenshot starts with. Zoom with a pinch or ⌘ and scroll. ⌘S saves to your folder and ⇧⌘S asks where. **Drag Me** drops the finished picture into another app.

## Develop

- `src/model.rs` is the annotation document: geometry, hit testing, undo. It has no platform code, like `src/keys.rs`, so `cargo test` runs anywhere.
- `src/keys.rs` lists the actions and their shortcuts. A new action goes there and in `perform` in `src/mac/app.rs`; the menu and the settings follow.
- `src/recording.rs` is the arithmetic of recording: pauses, sound mixing, frame sizes. It has no platform code either.
- `src/mac/` is the app, on AppKit, ScreenCaptureKit, Core Animation and Vision through [objc2](https://github.com/madsmtm/objc2).
- `cargo clippy --target aarch64-apple-darwin` type-checks the Mac code from any system.
- `scripts/demo.sh <folder>` runs the built app through every screen and leaves pictures. CI does this on each push.
- `scripts/input-test.sh <folder>` uses the installed app with real keyboard and mouse events. It takes over the mouse and the clipboard, so leave it to CI. It also starts the app with `ROSHOT_TOUR=<folder>`, which photographs the welcome and settings windows.
- `scripts/record-test.sh <folder>` records with a virtual sound device and checks the videos. Also for CI only.
