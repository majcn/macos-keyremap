//! Dispatch engine. Edit shortcuts in **keymap.toml** (not here) — build.rs
//! turns that into the KEY_RULES / CHORDS / RULES_* tables this consumes.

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
    // Run `before`, let the key through, then run `after` (with `before`'s output
    // in $BEFORE) in the background — put a `sleep` in it to wait for the app.
    Around { before: &'static str, after: &'static str },
    Send(Key, Mods, Hold),
}

/// One trigger's actions: (bundle id, action) rows; the "global" row is the fallback.
pub type Rules = &'static [(&'static str, Action)];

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
    KEY_RULES
        .iter()
        .find(|(m, k, _)| *m == mods && *k == code)
        .and_then(|(_, _, rules)| pick(rules))
        // Pass `mods` (held modifiers) so a `send` won't re-press one already down.
        .is_some_and(|act| run(act, mods))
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
    for (i, (m, rules)) in CHORDS.iter().enumerate() {
        let bit = 1u32 << i;
        let fired = FIRED.load(Ordering::Relaxed) & bit != 0;
        if mods == *m {
            if !fired {
                FIRED.fetch_or(bit, Ordering::Relaxed);
                if let Some(act) = pick(rules) {
                    run(act, 0);
                }
            }
        } else if mods & *m != *m {
            // Re-arm only once a required modifier is gone, so adding/removing an
            // extra modifier mid-chord doesn't re-fire.
            FIRED.fetch_and(!bit, Ordering::Relaxed);
        }
    }
}

/// The frontmost app's action (app row wins, else "global"), or None so the
/// original key passes through. Only asks for the frontmost app if an app row exists.
fn pick(rules: Rules) -> Option<&'static Action> {
    let mut global = None;
    let mut front: Option<String> = None;
    for (bundle, act) in rules {
        if *bundle == "global" {
            global = Some(act);
        } else if *bundle == front.get_or_insert_with(macos::frontmost).as_str() {
            log::debug!("{bundle} rule");
            return Some(act);
        }
    }
    global.inspect(|_| log::debug!("global rule"))
}

/// Returns false to let the original key through.
fn run(act: &Action, user: Mods) -> bool {
    match act {
        Action::Launch(app) => macos::launch(app),
        Action::OpenUrl(url) => macos::open_url(url),
        Action::Shell(cmd) => macos::shell(cmd),
        Action::Around { before, after } => {
            macos::run_around(before, after);
            return false; // the original key always passes through
        }
        Action::Send(code, mods, hold) => {
            log::debug!("send key {code:#x} mods {mods:#x}");
            send(*code, *mods, *hold, user);
        }
    }
    true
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
