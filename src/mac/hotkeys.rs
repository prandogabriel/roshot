//! Global shortcuts through Carbon's hot key API, which needs no Accessibility permission.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;

use super::app::{self, Action};
use super::util::on_main;

type Ref = *mut c_void;

#[repr(C)]
struct EventTypeSpec {
    class: u32,
    kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Ref;
    fn InstallEventHandler(
        target: Ref,
        handler: extern "C" fn(Ref, Ref, *mut c_void) -> i32,
        count: usize,
        types: *const EventTypeSpec,
        user: *mut c_void,
        out: *mut Ref,
    ) -> i32;
    fn GetEventParameter(
        event: Ref,
        name: u32,
        kind: u32,
        actual_kind: *mut u32,
        size: usize,
        actual_size: *mut usize,
        out: *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(code: u32, mods: u32, id: HotKeyId, target: Ref, options: u32, out: *mut Ref) -> i32;
    fn UnregisterEventHotKey(key: Ref) -> i32;
}

const CMD: u32 = 0x0100;
const SHIFT: u32 = 0x0200;
const OPTION: u32 = 0x0800;

/// Action, digit on the keyboard, virtual key code.
pub const KEYS: [(Action, char, u32); 6] = [
    (Action::Screen, '3', 0x14),
    (Action::Area, '4', 0x15),
    (Action::Window, '5', 0x17),
    (Action::Text, '6', 0x16),
    (Action::RecordArea, '7', 0x1A),
    (Action::RecordScreen, '8', 0x1C),
];

thread_local!(static REGISTERED: RefCell<Vec<Ref>> = const { RefCell::new(vec![]) });

const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

extern "C" fn pressed(_: Ref, event: Ref, _: *mut c_void) -> i32 {
    let mut id = HotKeyId::default();
    let status = unsafe {
        GetEventParameter(
            event,
            code(b"----"),
            code(b"hkid"),
            null_mut(),
            size_of::<HotKeyId>(),
            null_mut(),
            (&raw mut id).cast(),
        )
    };
    if status == 0
        && let Some(&(action, ..)) = KEYS.get(id.id as usize)
    {
        on_main(move || app::perform(action));
    }
    0
}

pub fn install() {
    let spec = EventTypeSpec { class: code(b"keyb"), kind: 5 };
    unsafe { InstallEventHandler(GetApplicationEventTarget(), pressed, 1, &spec, null_mut(), null_mut()) };
}

/// Registers the shortcuts, replacing earlier ones. Returns false if any was refused.
pub fn register(command: bool) -> bool {
    REGISTERED.with_borrow_mut(|keys| {
        for k in keys.drain(..) {
            unsafe { UnregisterEventHotKey(k) };
        }
        let mods = SHIFT | if command { CMD } else { OPTION };
        for (i, &(_, _, key)) in KEYS.iter().enumerate() {
            let id = HotKeyId { signature: code(b"OShT"), id: i as u32 };
            let mut out = null_mut();
            if unsafe { RegisterEventHotKey(key, mods, id, GetApplicationEventTarget(), 0, &mut out) } == 0 {
                keys.push(out);
            }
        }
        keys.len() == KEYS.len()
    })
}
