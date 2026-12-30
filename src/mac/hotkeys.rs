//! Global shortcuts through Carbon's hot key API, which needs no Accessibility permission.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use super::util::{ns, on_main};
use super::{app, prefs};
use crate::keys::{ACTIONS, Mods, Shortcut};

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
    fn CopySymbolicHotKeys(out: *mut *mut NSArray<NSDictionary<NSString, AnyObject>>) -> i32;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> Ref;
    fn TISGetInputSourceProperty(source: Ref, key: Ref) -> Ref;
    static kTISPropertyUnicodeKeyLayoutData: Ref;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        code: u16,
        action: u16,
        mods: u32,
        keyboard: u32,
        options: u32,
        dead: *mut u32,
        max: usize,
        len: *mut usize,
        out: *mut u16,
    ) -> i32;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFRelease(value: Ref);
}

/// Modifiers the way Carbon counts them.
const MODS: [(Mods, u32); 4] =
    [(Mods::COMMAND, 0x0100), (Mods::SHIFT, 0x0200), (Mods::OPTION, 0x0800), (Mods::CONTROL, 0x1000)];

fn carbon(mods: Mods) -> u32 {
    MODS.iter().filter(|m| mods.has(m.0)).map(|m| m.1).sum()
}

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
        && let Some(action) = ACTIONS.get(id.id as usize).map(|i| i.action)
    {
        on_main(move || app::perform(action));
    }
    0
}

pub fn install() {
    let spec = EventTypeSpec { class: code(b"keyb"), kind: 5 };
    unsafe { InstallEventHandler(GetApplicationEventTarget(), pressed, 1, &spec, null_mut(), null_mut()) };
}

fn register(s: Shortcut, id: u32) -> Option<Ref> {
    let id = HotKeyId { signature: code(b"OShT"), id };
    let mut out = null_mut();
    let status =
        unsafe { RegisterEventHotKey(s.code.into(), carbon(s.mods), id, GetApplicationEventTarget(), 0, &mut out) };
    (status == 0).then_some(out)
}

/// Registers the stored shortcuts, replacing earlier ones. Returns false if any was refused.
pub fn apply() -> bool {
    suspend();
    let wanted: Vec<_> =
        ACTIONS.iter().enumerate().filter_map(|(i, a)| Some((i as u32, prefs::shortcut(a.action)?))).collect();
    let keys: Vec<_> = wanted.iter().filter_map(|&(id, s)| register(s, id)).collect();
    let all = keys.len() == wanted.len();
    REGISTERED.set(keys);
    all
}

/// Lets go of every shortcut until [`apply`], so that a recorder receives the keys.
pub fn suspend() {
    for k in REGISTERED.take() {
        unsafe { UnregisterEventHotKey(k) };
    }
}

/// Whether macOS accepts the shortcut. Only meaningful while ours are suspended.
pub fn accepted(s: Shortcut) -> bool {
    register(s, u32::MAX).map(|k| unsafe { UnregisterEventHotKey(k) }).is_some()
}

/// Whether a shortcut of macOS itself, such as ⇧⌘4, is on and would get the keys first.
pub fn used_by_system(s: Shortcut) -> bool {
    let mut list = null_mut();
    if unsafe { CopySymbolicHotKeys(&mut list) } != 0 {
        return false;
    }
    // SAFETY: the function returns an array of dictionaries with string keys that the caller owns.
    let Some(list) = (unsafe { Retained::from_raw(list) }) else { return false };
    let mask: u32 = MODS.iter().map(|m| m.1).sum();
    list.iter().any(|d| {
        let number = |key: &str| d.objectForKey(&ns(key))?.downcast::<NSNumber>().ok().map(|n| n.as_i64());
        number("kHISymbolicHotKeyEnabled").is_some_and(|n| n != 0)
            && number("kHISymbolicHotKeyCode") == Some(s.code.into())
            && number("kHISymbolicHotKeyModifiers").is_some_and(|m| m as u32 & mask == carbon(s.mods))
    })
}

/// What the user's keyboard layout prints on a key.
pub fn typed(code: u16) -> Option<char> {
    const DISPLAY: u16 = 3;
    const NO_DEAD_KEYS: u32 = 1;
    // SAFETY: the layout data belongs to the input source, which lives until the release at the end.
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let (mut dead, mut len, mut out) = (0, 0, [0u16; 4]);
        let ok = !data.is_null()
            && UCKeyTranslate(
                CFDataGetBytePtr(data),
                code,
                DISPLAY,
                0,
                LMGetKbdType().into(),
                NO_DEAD_KEYS,
                &mut dead,
                out.len(),
                &mut len,
                out.as_mut_ptr(),
            ) == 0;
        CFRelease(source);
        // Keys that print nothing or several characters fall back to the table in `keys`.
        let text = String::from_utf16(&out[..len.min(out.len())]).ok().filter(|_| ok)?;
        let mut chars = text.chars();
        chars.next().filter(|_| chars.next().is_none())
    }
}

/// For example `⌥⇧4`, by the user's keyboard layout.
pub fn label(s: Shortcut) -> String {
    s.label(typed(s.code))
}
