//! Dispatch engine. Edit shortcuts in **keymap.toml** (not here) — build.rs
//! turns that into the KEY_RULES / CHORDS / NAV_* tables this consumes.

use crate::macos::Key;
use crate::macos::Mods;
use crate::macos::flag::CMD;
use crate::macos::flag::CTRL;
use crate::macos::flag::FN;
use crate::macos::flag::NONE;
use crate::macos::flag::OPT;
use crate::macos::flag::SHIFT;
use crate::macos::{self};

use core_graphics::event::KeyCode;

use std::sync::atomic::AtomicU32;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

/// A `send` row's `hold` flag: keep its modifiers down while the trigger's are held.
pub type Hold = bool;

/// What a rule does. Built by build.rs from keymap.toml.
pub enum Action {
    Launch(&'static str),
    OpenUrl(&'static str),
    Shell(&'static str),
    // Rows are (bundle id, key, mods, hold); the "global" row is the fallback.
    Send(&'static [(&'static str, Key, Mods, Hold)]),
}

include!(concat!(env!("OUT_DIR"), "/keymap.rs"));

// A `hold` send keeps its modifiers pressed (e.g. Ctrl for an app's Ctrl+Tab
// switcher) while the user keeps the trigger's modifiers down. HELD = the
// synthetic modifiers still pressed; ANCHOR = the user's modifiers that keep them.
static HELD: AtomicU64 = AtomicU64::new(0);
static ANCHOR: AtomicU64 = AtomicU64::new(0);

pub fn on_key_down(code: Key, flags: Mods) -> bool {
    // Drop the bits macOS auto-stamps but triggers never carry: secondary-Fn on
    // F-keys/arrows, numeric-pad on arrows, non-coalesced on most keys — and any
    // modifier we're holding ourselves.
    let mods = flags & (CMD | OPT | CTRL | SHIFT) & !HELD.load(Ordering::Relaxed);
    match KEY_RULES.iter().find(|(m, k, _)| *m == mods && *k == code) {
        // Pass `mods` (held modifiers) so a `send` won't re-press one already down.
        Some((_, _, act)) => run(act, mods),
        None => false,
    }
}

pub fn on_flags_changed(flags: Mods) {
    static FIRED: AtomicU32 = AtomicU32::new(0); // one bit per chord, fire-once

    let held = HELD.load(Ordering::Relaxed);
    let anchor = ANCHOR.load(Ordering::Relaxed);
    if held != 0 && flags & anchor != anchor {
        HELD.store(0, Ordering::Relaxed);
        log::debug!("release held mods {held:#x}");
        macos::release_mods(held);
    }

    let mods = flags & (CMD | OPT | CTRL | SHIFT | FN) & !HELD.load(Ordering::Relaxed);
    for (i, (m, act)) in CHORDS.iter().enumerate() {
        let bit = 1u32 << i;
        let fired = FIRED.load(Ordering::Relaxed) & bit != 0;
        if mods == *m {
            if !fired {
                FIRED.fetch_or(bit, Ordering::Relaxed);
                run(act, 0);
            }
        } else if mods & *m != *m {
            // Re-arm only once a required modifier is gone, so adding/removing an
            // extra modifier mid-chord doesn't re-fire.
            FIRED.fetch_and(!bit, Ordering::Relaxed);
        }
    }
}

fn run(act: &Action, held: Mods) -> bool {
    match act {
        Action::Launch(app) => macos::launch(app),
        Action::OpenUrl(url) => macos::open_url(url),
        Action::Shell(cmd) => macos::shell(cmd),
        Action::Send(table) => return send_for_frontmost(table, held),
    }
    true
}

/// Send this trigger's keystroke for the frontmost app (app row wins, else
/// "global"). Returns false when nothing matches, so the original key passes through.
fn send_for_frontmost(table: &[(&str, Key, Mods, Hold)], user: Mods) -> bool {
    let mut global: Option<(Key, Mods, Hold)> = None;
    let mut front: Option<String> = None;
    for &(bundle, code, mods, hold) in table {
        if bundle == "global" {
            global = Some((code, mods, hold));
        } else if bundle == front.get_or_insert_with(macos::frontmost).as_str() {
            log::debug!("{bundle} → key {code:#x} mods {mods:#x}");
            send(code, mods, hold, user);
            return true;
        }
    }
    match global {
        Some((code, mods, hold)) => {
            log::debug!("global → key {code:#x} mods {mods:#x}");
            send(code, mods, hold, user);
            true
        }
        None => false,
    }
}

// `user` = the trigger's modifiers the user is physically holding.
fn send(code: Key, mods: Mods, hold: Hold, user: Mods) {
    let ours = HELD.load(Ordering::Relaxed);
    // Shift alone doesn't anchor: releasing it mid-cycle shouldn't end the hold.
    let anchor = user & !SHIFT;
    let keep = hold && anchor != 0;
    macos::send_keystroke(code, mods, user | ours, keep);
    if keep {
        HELD.store(ours | (mods & !user), Ordering::Relaxed);
        ANCHOR.store(anchor, Ordering::Relaxed);
    }
}
