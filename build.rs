//! Compile-time codegen: turn keymap.toml into Rust tables (written to
//! $OUT_DIR/keymap.rs, included by config.rs). Also links the frameworks our
//! raw FFI needs.
//!
//! keymap.toml is one by-app map: `global` is the base layer, bundle-id blocks
//! override it. Each entry is `trigger -> action` where trigger is "Mod+...+Key"
//! and action is {launch}/{shell}/{send}. `send` actions can vary per app and
//! are compiled into per-trigger lookup tables (NAV_*); modifier-only triggers
//! (e.g. Fn+Ctrl) become chords.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use toml::Value;

// Wrap a string as an escaped Rust string literal: world"s -> "world\"s".
fn quote_str(s: &str) -> String {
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
        "`" => "ANSI_GRAVE",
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
fn split_combo(s: &str) -> (String, String) {
    let parts: Vec<&str> = s.split('+').collect();
    let (key, mods) = parts.split_last().unwrap();
    (mods_expr(mods), format!("KeyCode::{}", key_name(key)))
}

// "Fn+Ctrl" -> "FN | CTRL"
fn chord_mods(s: &str) -> String {
    mods_expr(&s.split('+').collect::<Vec<_>>())
}

// Valid ident suffix for a trigger: "Cmd+[" -> "CMD_ANSI_LEFT_BRACKET"
fn nav_suffix(s: &str) -> String {
    let parts: Vec<&str> = s.split('+').collect();
    let (key, mods) = parts.split_last().unwrap();
    let mut tokens = mods.to_vec();
    tokens.push(key_name(key));
    tokens.join("_").to_uppercase()
}

// launch/url/shell/send action -> Action::* expression.
fn action(value: &Value) -> String {
    let obj = value.as_table().unwrap_or_else(|| panic!("action must be a table: {value}"));
    let field = |name| obj.get(name).and_then(Value::as_str);
    if let Some(app) = field("launch") {
        format!("Action::Launch({})", quote_str(app))
    } else if let Some(url) = field("url") {
        format!("Action::OpenUrl({})", quote_str(url))
    } else if let Some(cmd) = field("shell") {
        format!("Action::Shell({})", quote_str(cmd))
    } else if let Some(combo) = field("send") {
        let (mods, key) = split_combo(combo);
        format!("Action::Send(&[({}, {key}, {mods}, {})])", quote_str("global"), hold_of(obj))
    } else {
        panic!("expected a launch/url/shell/send action: {value}");
    }
}

// Human-readable one-liner for the startup banner.
fn action_label(value: &Value) -> String {
    let obj = value.as_table().unwrap();
    let field = |name| obj.get(name).and_then(Value::as_str);
    if let Some(app) = field("launch") {
        format!("launch {app}")
    } else if let Some(url) = field("url") {
        format!("open {url}")
    } else if let Some(cmd) = field("shell") {
        let head: String = cmd.chars().take(48).collect();
        let ellipsis = if cmd.chars().count() > 48 { "…" } else { "" };
        format!("shell: {head}{ellipsis}")
    } else if let Some(combo) = field("send") {
        let hold = if hold_of(obj) { " (hold)" } else { "" };
        format!("{combo}{hold}")
    } else {
        "?".into()
    }
}

// `hold = true` on a send: keep its modifiers down while the trigger's are held.
fn hold_of(obj: &toml::map::Map<String, Value>) -> bool {
    obj.get("hold").and_then(Value::as_bool).unwrap_or(false)
}

// The send string for (block, trigger), if that entry is a send action.
fn send_of<'a>(block: &'a Value, trig: &str) -> Option<&'a str> {
    block.get(trig).and_then(|a| a.get("send")).and_then(Value::as_str)
}

fn table(decl: &str, rows: impl IntoIterator<Item = String>) -> String {
    let body: String = rows.into_iter().map(|row| format!("    {row},\n")).collect();
    format!("{decl} = &[\n{body}];\n")
}

fn main() {
    // === Cargo directives ===
    // CoreGraphics/CoreFoundation are linked by the core-graphics/core-foundation
    // crates; AppKit isn't linked by anything else, so we do it (NSWorkspace).
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rerun-if-changed=keymap.toml");

    // === Parse keymap.toml ===
    let cfg: Value = toml::from_str(include_str!("keymap.toml")).expect("invalid keymap.toml");
    let root = cfg.as_table().expect("keymap.toml must be a table");

    // App blocks: every top-level table; "global" is the base layer.
    let apps: Vec<(&str, &Value)> = root.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let global = &cfg["global"];

    // Every trigger any block defines, deduplicated and sorted.
    let triggers: BTreeSet<&str> = apps
        .iter()
        .filter_map(|(_, block)| block.as_table())
        .flat_map(|block| block.keys().map(String::as_str))
        .collect();

    // === Lookups shared by the codegen sections ===
    // An action for a trigger, preferring the global layer.
    let action_of = |trig: &str| -> &Value {
        global
            .get(trig)
            .or_else(|| apps.iter().find_map(|(_, block)| block.get(trig)))
            .unwrap_or_else(|| panic!("no action for {trig}"))
    };
    let keys = || triggers.iter().filter(|t| !is_chord(t));
    let chords = || triggers.iter().filter(|t| is_chord(t));

    // === Codegen: NAV_* send tables ===
    // One table per send trigger; the "global" row is the fallback.
    let nav_tables: String = keys()
        .filter_map(|trig| {
            let rows: Vec<String> = apps
                .iter()
                .filter_map(|(app, block)| send_of(block, trig).map(|send| (*app, block, send)))
                .map(|(app, block, send)| {
                    let (mods, key) = split_combo(send);
                    let hold = hold_of(block[trig].as_table().unwrap());
                    format!("({}, {key}, {mods}, {hold})", quote_str(app))
                })
                .collect();
            let decl = format!("const NAV_{}: &[(&str, Key, Mods, Hold)]", nav_suffix(trig));
            (!rows.is_empty()).then(|| table(&decl, rows))
        })
        .collect();

    // === Codegen: KEY_RULES ===
    // Send triggers dispatch to their NAV table; others run launch/shell.
    let key_rules = table(
        "const KEY_RULES: &[(Mods, Key, Action)]",
        keys().map(|trig| {
            let (mods, key) = split_combo(trig);
            if apps.iter().any(|(_, block)| send_of(block, trig).is_some()) {
                format!("({mods}, {key}, Action::Send(NAV_{}))", nav_suffix(trig))
            } else {
                format!("({mods}, {key}, {})", action(action_of(trig)))
            }
        }),
    );

    // === Codegen: CHORDS ===
    // Modifier-only triggers.
    let chord_rules = table(
        "const CHORDS: &[(Mods, Action)]",
        chords().map(|trig| format!("({}, {})", chord_mods(trig), action(action_of(trig)))),
    );

    // === Codegen: SUMMARY banner ===
    // Global layer first, then each app's overrides.
    let mut ordered: Vec<&(&str, &Value)> = apps.iter().collect();
    ordered.sort_by_key(|(app, _)| (*app != "global", *app));
    let mut banner = String::from("keyremap — shortcuts (from keymap.toml):\n");
    for (app, block) in ordered {
        banner += &format!("  {app}:\n");
        for (trig, act) in block.as_table().into_iter().flatten() {
            banner += &format!("    {trig:<12} → {}\n", action_label(act));
        }
    }
    let summary = format!("pub const SUMMARY: &str = {};\n", quote_str(&banner));

    // === Write generated source ===
    let generated = format!("{nav_tables}{key_rules}{chord_rules}{summary}");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("keymap.rs");
    fs::write(dest, generated).unwrap();
}
