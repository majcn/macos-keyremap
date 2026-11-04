//! macOS plumbing: synthesize keystrokes, launch apps, run shell commands,
//! read the frontmost app.

use std::io::Read;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use core_graphics::event::CGEvent;
use core_graphics::event::CGEventFlags;
use core_graphics::event::CGEventTapLocation;
use core_graphics::event::EventField;
use core_graphics::event::KeyCode;
use core_graphics::event_source::CGEventSource;
use core_graphics::event_source::CGEventSourceStateID;

/// Tag stamped on events we synthesize, so our own tap ignores them.
const MAGIC_TOKEN: i64 = 0x6D_616A_636E; // "majcn"

/// True if `event` is one we synthesized (tagged in [`send_keystroke`]).
pub fn is_synthetic(event: &CGEvent) -> bool {
    event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == MAGIC_TOKEN
}

/// A set of modifier flags — a subset of `CGEventFlags`' bits; named in `flag::*`.
pub type Mods = u64;

/// A macOS virtual key code (`CGKeyCode`), e.g. `KeyCode::COMMAND`.
pub type Key = u16;

/// Short keymap-facing names for the `core-graphics` modifier flag bits.
pub mod flag {
    use super::Mods;
    use core_graphics::event::CGEventFlags as F;
    pub const NONE: Mods = 0;
    pub const SHIFT: Mods = F::CGEventFlagShift.bits();
    pub const CTRL: Mods = F::CGEventFlagControl.bits();
    pub const OPT: Mods = F::CGEventFlagAlternate.bits();
    pub const CMD: Mods = F::CGEventFlagCommand.bits();
    pub const FN: Mods = F::CGEventFlagSecondaryFn.bits();
}

// Each modifier flag and the key code that produces it.
const MOD_KEYS: [(Mods, Key); 4] = [
    (flag::CMD, KeyCode::COMMAND),
    (flag::SHIFT, KeyCode::SHIFT),
    (flag::OPT, KeyCode::OPTION),
    (flag::CTRL, KeyCode::CONTROL),
];

// Post one key event from a private source (ignores the user's physically-held
// keys), tagged with MAGIC_TOKEN so our own tap skips it; freed on drop.
fn post(code: Key, down: bool, flags: Mods) {
    let Ok(src) = CGEventSource::new(CGEventSourceStateID::Private) else { return };
    if let Ok(ev) = CGEvent::new_keyboard_event(src, code, down) {
        ev.set_flags(CGEventFlags::from_bits_truncate(flags));
        ev.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, MAGIC_TOKEN);
        ev.post(CGEventTapLocation::HID);
    }
}

/// Press `code` under `mods`, pressing the modifier keys for real — apps like
/// Slack need a live modifier, not just a flag. Modifiers already in `held` (the
/// user's physical keys) are left untouched so we don't synthesize a release that
/// desyncs their state; the flag still rides on every event. With `keep`, the
/// modifiers we pressed stay down until [`release_mods`].
pub fn send_keystroke(code: Key, mods: Mods, held: Mods, keep: bool) {
    let mut flags: Mods = 0;
    for (bit, mk) in MOD_KEYS {
        if mods & bit != 0 {
            flags |= bit;
            if held & bit == 0 {
                post(mk, true, flags);
            }
        }
    }
    post(code, true, flags);
    post(code, false, flags);
    if keep {
        return;
    }
    for &(bit, mk) in MOD_KEYS.iter().rev() {
        if mods & bit != 0 && held & bit == 0 {
            flags &= !bit;
            post(mk, false, flags);
        }
    }
}

/// Release modifiers a `keep` [`send_keystroke`] left pressed.
pub fn release_mods(mods: Mods) {
    let mut flags = mods;
    for &(bit, mk) in MOD_KEYS.iter().rev() {
        if mods & bit != 0 {
            flags &= !bit;
            post(mk, false, flags);
        }
    }
}

// Start `cmd` without waiting for it; a thread reaps it when it exits, so it
// doesn't linger as a zombie for the lifetime of this long-running agent.
fn spawn(cmd: &mut Command) {
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

pub fn launch(app: &str) {
    log::debug!("launch {app}");
    spawn(Command::new("open").arg("-a").arg(app));
}

pub fn open_url(url: &str) {
    log::debug!("openUrl {url}");
    spawn(Command::new("open").arg("-g").arg(url));
}

pub fn shell(cmd: &str) {
    log::debug!("shell: {cmd}");
    spawn(Command::new("sh").arg("-c").arg(cmd));
}

/// Max time the `before` command may block the event tap (all typing waits on it).
const BEFORE_TIMEOUT: Duration = Duration::from_millis(300);

/// Run `before` and wait for it, then — if it succeeded and printed something — run
/// `after` after `delay_ms` with that output in `$BEFORE`. The caller lets the
/// original key through in between. `before` runs inside the tap callback, so it's
/// killed after [`BEFORE_TIMEOUT`] (e.g. a hung Finder) and `after` is skipped.
pub fn run_around(before: &str, after: &'static str, delay_ms: u64) {
    log::debug!("before: {before}");
    let Ok(mut child) = Command::new("sh").arg("-c").arg(before).stdout(Stdio::piped()).spawn() else { return };
    let deadline = Instant::now() + BEFORE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                log::warn!("before timed out, skipping after: {before}");
                let _ = child.kill();
                let _ = child.wait(); // reap
                return;
            }
        }
    };
    let mut output = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut output);
    }
    let output = output.trim().to_owned();
    if !status.success() || output.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(delay_ms));
        log::debug!("after: {after}");
        let _ = Command::new("sh").arg("-c").arg(after).env("BEFORE", output).status();
    });
}

/// Bundle id of the frontmost app, e.g. "com.apple.Terminal".
/// `[[NSWorkspace sharedWorkspace] frontmostApplication].bundleIdentifier` via the
/// bare objc2 runtime (so we avoid the objc2-app-kit crate family). Messaging nil
/// returns nil, so a single guard on the final C string covers no-frontmost-app.
pub fn frontmost() -> String {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use std::ffi::{CStr, c_char};

    autoreleasepool(|_| unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
        let bundle: *mut AnyObject = msg_send![app, bundleIdentifier];
        let utf8: *const c_char = msg_send![bundle, UTF8String];
        if utf8.is_null() {
            return String::new();
        }
        CStr::from_ptr(utf8).to_string_lossy().into_owned()
    })
}
