//! Compile-time codegen: turn keymap.toml into Rust tables (written to
//! $OUT_DIR/keymap.rs, included by config.rs). Also links the frameworks our
//! raw FFI needs.
//!
//! keymap.toml is one by-app map: `global` is the base layer, bundle-id blocks
//! override it. Each entry is `trigger -> action` where trigger is "Mod+...+Key"
//! and action is {launch}/{url}/{shell}/{send}/{before,after}. Every trigger is
//! compiled into a per-trigger table of (block, action) rows (RULES_*), picked by
//! frontmost app at runtime; modifier-only triggers (e.g. Fn+Ctrl) become chords.

use std::collections::BTreeMap;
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
        "T" => "ANSI_T",
        other => other, // already a KeyCode::* name, e.g. F13
    }
}

// Sorted + deduped, so "Cmd+Shift" and "Shift+Cmd" give the same expression.
fn mods_expr(mods: &[&str]) -> String {
    if mods.is_empty() {
        return "NONE".into();
    }
    let mut names: Vec<&str> =
        mods.iter().map(|m| mod_name(m).unwrap_or_else(|| panic!("not a modifier token: {m}"))).collect();
    names.sort_unstable();
    names.dedup();
    names.join(" | ")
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

// "Fn+Ctrl" -> "CTRL | FN"
fn chord_mods(s: &str) -> String {
    mods_expr(&s.split('+').collect::<Vec<_>>())
}

// A trigger as what it matches: (mods expr, Some(KeyCode::*) or None for a chord).
// "Opt+1" / "Option+1" or "Cmd+Shift+T" / "Shift+Cmd+T" give the same Trigger.
type Trigger = (String, Option<String>);

fn parse_trigger(trig: &str) -> Trigger {
    if is_chord(trig) {
        (chord_mods(trig), None)
    } else {
        let (mods, key) = split_combo(trig);
        (mods, Some(key))
    }
}

// Valid ident suffix for a trigger: (CMD | SHIFT, KeyCode::ANSI_T) -> "CMD_SHIFT_ANSI_T"
fn rule_suffix((mods, key): &Trigger) -> String {
    let mut suffix = mods.replace(" | ", "_");
    if let Some(key) = key {
        suffix += "_";
        suffix += key.trim_start_matches("KeyCode::");
    }
    suffix
}

// Each action kind's fields; the first one names the kind.
const ACTION_FIELDS: &[&[&str]] =
    &[&["launch"], &["url"], &["shell"], &["send", "hold"], &["before", "after", "delay_ms"]];

// launch/url/shell/send/before+after action -> Action::* expression.
fn action(value: &Value) -> String {
    let obj = value.as_table().unwrap_or_else(|| panic!("action must be a table: {value}"));
    // Reject typos (`dealy_ms`) and mixed kinds instead of silently ignoring them.
    if let Some(fields) = ACTION_FIELDS.iter().find(|fields| obj.contains_key(fields[0]))
        && let Some(bad) = obj.keys().find(|k| !fields.contains(&k.as_str()))
    {
        panic!("unknown field `{bad}` in {value}");
    }
    let field = |name| obj.get(name).and_then(Value::as_str);
    if let Some(app) = field("launch") {
        format!("Action::Launch({})", quote_str(app))
    } else if let Some(url) = field("url") {
        format!("Action::OpenUrl({})", quote_str(url))
    } else if let Some(cmd) = field("shell") {
        format!("Action::Shell({})", quote_str(cmd))
    } else if let (Some(before), Some(after)) = (field("before"), field("after")) {
        let delay_ms = obj.get("delay_ms").and_then(Value::as_integer).unwrap_or(250);
        format!(
            "Action::Around {{ before: {}, after: {}, delay_ms: {delay_ms} }}",
            quote_str(before),
            quote_str(after)
        )
    } else if let Some(combo) = field("send") {
        let (mods, key) = split_combo(combo);
        format!("Action::Send({key}, {mods}, {})", hold_of(obj))
    } else {
        panic!("expected a launch/url/shell/send/before+after action: {value}");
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
    } else if field("before").is_some() {
        "before → after".into()
    } else {
        "?".into()
    }
}

// `hold = true` on a send: keep its modifiers down while the trigger's are held.
fn hold_of(obj: &toml::map::Map<String, Value>) -> bool {
    obj.get("hold").and_then(Value::as_bool).unwrap_or(false)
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

    // Every (block, action) grouped by the trigger it matches, so spelling variants
    // of one shortcut end up in one table instead of silently shadowing each other.
    let mut rules: BTreeMap<Trigger, Vec<(&str, &Value)>> = BTreeMap::new();
    for (app, block) in &apps {
        for (trig, act) in block.as_table().into_iter().flatten() {
            let rows = rules.entry(parse_trigger(trig)).or_default();
            assert!(!rows.iter().any(|(a, _)| a == app), "[{app}] defines {trig} twice (spelled differently)");
            rows.push((app, act));
        }
    }

    // === Codegen: RULES_* tables ===
    // One table per trigger: a (block, action) row for every block that defines it;
    // the "global" row is the fallback.
    let rule_tables: String = rules
        .iter()
        .map(|(trig, rows)| {
            let rows = rows.iter().map(|(app, act)| format!("({}, {})", quote_str(app), action(act)));
            table(&format!("const RULES_{}: Rules", rule_suffix(trig)), rows)
        })
        .collect();

    // === Codegen: KEY_RULES / CHORDS ===
    let key_rules = table(
        "const KEY_RULES: &[(Mods, Key, Rules)]",
        rules.keys().filter_map(|trig| {
            let (mods, key) = trig;
            key.as_ref().map(|key| format!("({mods}, {key}, RULES_{})", rule_suffix(trig)))
        }),
    );
    // Modifier-only triggers.
    let chord_rules = table(
        "const CHORDS: &[(Mods, Rules)]",
        rules.keys().filter(|(_, key)| key.is_none()).map(|trig| format!("({}, RULES_{})", trig.0, rule_suffix(trig))),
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
    let generated = format!("{rule_tables}{key_rules}{chord_rules}{summary}");
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("keymap.rs");
    fs::write(dest, generated).unwrap();
}
