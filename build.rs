//! Compile-time codegen: turn keymap.toml into Rust tables (written to
//! $OUT_DIR/keymap.rs, included by config.rs). Also links the frameworks our
//! raw FFI needs.
//!
//! keymap.toml is one by-app map: `global` is the base layer, bundle-id blocks
//! override it. Each entry is `trigger -> action` where trigger is "Mod+...+Key"
//! and action is {launch}/{shell}/{send}. `send` actions can vary per app and
//! are compiled into per-trigger lookup tables (NAV_*); modifier-only triggers
//! (e.g. Fn+Ctrl) become chords.

use toml::Value;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

fn lit(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\t', "\\t"))
}

// Modifier token -> flag::* constant name, or None if it isn't a modifier.
fn mod_name(tok: &str) -> Option<&str> {
    Some(match tok {
        "Cmd" => "CMD",
        "Option" | "Opt" | "Alt" => "OPT",
        "Ctrl" => "CTRL",
        "Shift" => "SHIFT",
        "Fn" => "FN",
        _ => return None,
    })
}

// Key token -> core_graphics::event::KeyCode constant name.
fn key_name(tok: &str) -> &str {
    match tok {
        "[" => "ANSI_LEFT_BRACKET",
        "]" => "ANSI_RIGHT_BRACKET",
        "-" => "ANSI_MINUS",
        "\\" => "ANSI_BACKSLASH",
        "1" => "ANSI_1",
        "2" => "ANSI_2",
        "3" => "ANSI_3",
        "Left" => "LEFT_ARROW",
        "Right" => "RIGHT_ARROW",
        "Tab" => "TAB",
        other => other, // already a KeyCode::* name, e.g. F13
    }
}

fn mods_expr(mods: &[&str]) -> String {
    if mods.is_empty() {
        "NONE".into()
    } else {
        mods.iter()
            .map(|m| mod_name(m).unwrap_or_else(|| panic!("not a modifier token: {m}")))
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

// A trigger with no key part — all tokens are modifiers (e.g. "Fn+Ctrl").
fn is_chord(trig: &str) -> bool {
    trig.split('+').all(|tok| mod_name(tok).is_some())
}

// "Cmd+Shift+[" -> ("CMD | SHIFT", "KeyCode::ANSI_LEFT_BRACKET")
fn key_chord(s: &str) -> (String, String) {
    let parts: Vec<&str> = s.split('+').collect();
    let key = parts[parts.len() - 1];
    (mods_expr(&parts[..parts.len() - 1]), format!("KeyCode::{}", key_name(key)))
}

// "Fn+Ctrl" -> "FN | CTRL"
fn mod_chord(s: &str) -> String {
    mods_expr(&s.split('+').collect::<Vec<_>>())
}

// Valid ident suffix for a trigger: "Cmd+[" -> "CMD_LBRACKET"
fn nav_suffix(s: &str) -> String {
    let parts: Vec<&str> = s.split('+').collect();
    let key = parts[parts.len() - 1];
    let mut out: Vec<&str> = parts[..parts.len() - 1].to_vec();
    out.push(key_name(key));
    out.join("_").to_uppercase()
}

// launch/shell action -> Action::* expression.
fn action(v: &Value) -> String {
    let obj = v.as_table().unwrap_or_else(|| panic!("action must be a table: {v}"));
    if let Some(a) = obj.get("launch").and_then(Value::as_str) {
        format!("Action::Launch({})", lit(a))
    } else if let Some(u) = obj.get("url").and_then(Value::as_str) {
        format!("Action::OpenUrl({})", lit(u))
    } else if let Some(c) = obj.get("shell").and_then(Value::as_str) {
        format!("Action::Shell({})", lit(c))
    } else if let Some(c) = obj.get("send").and_then(Value::as_str) {
        let (m, k) = key_chord(c);
        format!("Action::Send(&[(\"global\", {k}, {m})])")
    } else {
        panic!("expected a launch/url/shell/send action: {v}");
    }
}

fn action_label(v: &Value) -> String {
    let obj = v.as_table().unwrap();
    if let Some(a) = obj.get("launch").and_then(Value::as_str) {
        format!("launch {a}")
    } else if let Some(u) = obj.get("url").and_then(Value::as_str) {
        format!("open {u}")
    } else if let Some(c) = obj.get("shell").and_then(Value::as_str) {
        let short: String = c.chars().take(48).collect();
        format!("shell: {short}{}", if c.chars().count() > 48 { "…" } else { "" })
    } else if let Some(s) = obj.get("send").and_then(Value::as_str) {
        s.to_string()
    } else {
        "?".into()
    }
}

// The send string for (block, trigger), if that entry is a send action.
fn send_of<'a>(block: &'a Value, trig: &str) -> Option<&'a str> {
    block.get(trig).and_then(|a| a.get("send")).and_then(Value::as_str)
}

fn main() {
    // CoreGraphics/CoreFoundation are linked by the core-graphics/core-foundation
    // crates; AppKit isn't linked by anything else, so we do it (NSWorkspace).
    println!("cargo:rustc-link-lib=framework=AppKit");

    let cfg: Value = toml::from_str(include_str!("keymap.toml")).expect("invalid keymap.toml");
    let top = cfg.as_table().expect("keymap.toml must be a table");

    // App blocks: every top-level table; "global" is the base layer.
    let apps: Vec<(&str, &Value)> = top.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let global = &cfg["global"];

    // Union of every trigger any block defines.
    let mut triggers: BTreeSet<&str> = BTreeSet::new();
    for (_, block) in &apps {
        if let Some(m) = block.as_table() {
            triggers.extend(m.keys().map(String::as_str));
        }
    }

    // Find an action object for a trigger (global preferred).
    let action_of = |trig: &str| -> &Value {
        global
            .get(trig)
            .or_else(|| apps.iter().find_map(|(_, b)| b.get(trig)))
            .unwrap_or_else(|| panic!("no action for {trig}"))
    };

    let mut o = String::new();

    // Per-trigger send tables (NAV_*). The "global" row is the fallback.
    for trig in &triggers {
        if is_chord(trig) {
            continue;
        }
        let rows: Vec<(&str, &str)> = apps.iter().filter_map(|(app, b)| send_of(b, trig).map(|s| (*app, s))).collect();
        if rows.is_empty() {
            continue;
        }
        writeln!(o, "const NAV_{}: &[(&str, Key, Mods)] = &[", nav_suffix(trig)).unwrap();
        for (app, send) in rows {
            let (m, k) = key_chord(send);
            writeln!(o, "    ({}, {k}, {m}),", lit(app)).unwrap();
        }
        writeln!(o, "];").unwrap();
    }

    // Key rules: send triggers dispatch to their NAV table; others run launch/shell.
    writeln!(o, "const KEY_RULES: &[(Mods, Key, Action)] = &[").unwrap();
    for trig in &triggers {
        if is_chord(trig) {
            continue;
        }
        let (m, k) = key_chord(trig);
        if apps.iter().any(|(_, b)| send_of(b, trig).is_some()) {
            writeln!(o, "    ({m}, {k}, Action::Send(NAV_{})),", nav_suffix(trig)).unwrap();
        } else {
            writeln!(o, "    ({m}, {k}, {}),", action(action_of(trig))).unwrap();
        }
    }
    writeln!(o, "];").unwrap();

    // Modifier-only triggers = chords.
    writeln!(o, "const CHORDS: &[(Mods, Action)] = &[").unwrap();
    for trig in &triggers {
        if is_chord(trig) {
            writeln!(o, "    ({}, {}),", mod_chord(trig), action(action_of(trig))).unwrap();
        }
    }
    writeln!(o, "];").unwrap();

    // --- startup summary (global first, then apps) ---
    let mut s = String::from("keyremap — shortcuts (from keymap.toml):\n");
    let mut ordered: Vec<&(&str, &Value)> = apps.iter().collect();
    ordered.sort_by_key(|(app, _)| (*app != "global", *app));
    for (app, block) in ordered {
        writeln!(s, "  {app}:").unwrap();
        if let Some(m) = block.as_table() {
            for (trig, act) in m {
                writeln!(s, "    {trig:<12} → {}", action_label(act)).unwrap();
            }
        }
    }
    writeln!(o, "pub const SUMMARY: &str = {};", lit(&s)).unwrap();

    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("keymap.rs");
    fs::write(dest, o).unwrap();
    println!("cargo:rerun-if-changed=keymap.toml");
}
