# keyremap

Tiny macOS per-app key remapper on a CGEventTap. Any trigger — a key combo, a
modifier-only chord, or a mouse side-button surfaced as a function key (e.g. F13/F14)
— can launch an app, run a shell command, or send another shortcut, per frontmost app.

## Files

- `keymap.toml` — **the only file you edit.** All shortcuts as data.
- `build.rs` — compiles keymap.toml into Rust tables (`$OUT_DIR/keymap.rs`) + a
  startup banner. Has the `mod_name` / `key_name` token tables.
- `src/config.rs` — dispatch engine (`Action` enum, `pick` = row for frontmost app, `run`). Rarely changes.
- `src/macos.rs` — macOS glue via the `core-graphics` crate: `send_keystroke`/`launch`/`shell`/`frontmost`, key codes, flags.
- `src/main.rs` — the CGEventTap engine (`core-graphics` tap + `core-foundation` run loop).
- `install.sh` / `uninstall.sh` — LaunchAgent (autostart). `make-cert.sh` — signing.

## keymap.toml

One table per app: `[global]` is the base layer, bundle-ids override it.

```toml
[global]
"Option+1" = { launch = "Arc" }          # launch an app
"Fn+Ctrl"  = { shell = "…" }             # run a command (modifier-only = chord)
"F13"      = { send = "Cmd+[" }          # send a shortcut (fallback)

["com.apple.Terminal"]                    # dotted bundle ids MUST be quoted
"F13"   = { send = "Cmd+Shift+[" }       # per-app override
"Cmd+[" = { send = "Cmd+Shift+[" }       # only Terminal; passthrough elsewhere
```

- **Trigger / send value**: `"Mod+...+Key"`. Mods: `Cmd Option Ctrl Shift Fn`.
  Keys: `key::*` names plus `[ ] - \ 1 2 3 Left Right Tab`, ``` ` ``` (add more in `build.rs`).
- **Actions**: `{ launch }`, `{ shell }`, `{ send }`, `{ url }`, `{ before, after }`
  (run `before`, let the key through, then `after` in the background with
  `$BEFORE` = its output; wait for the app with `sleep` inside `after`).
- Every trigger compiles to a per-app `RULES_*` table: frontmost app's row wins,
  else `[global]`, else the key passes through.
- Bundle-id headers contain dots → quote the whole key (`["com.apple.Terminal"]`),
  else TOML parses them as nested tables.

## Build / deploy

```sh
cargo build --release      # build.rs reruns when keymap.toml changes
./install.sh               # build + sign + (re)load the login agent
RUST_LOG=trace ./target/release/keyremap   # run with logging (trace=per-key, debug=actions)
```

## Gotchas

- Needs **Accessibility** (create tap / post) **and Input Monitoring** (receive
  keys). Symptom of missing Input Monitoring: only modifier events, no `keyDown`.
- TCC binds the grant to the binary's signature. Ad-hoc signatures change every
  build → grant silently drops. `make-cert.sh` makes a stable `keyremap-dev`
  cert; `install.sh` signs with it so grants survive rebuilds.
- Synthesized keys are tagged (`MAGIC_TOKEN`) and use a private event source so they
  aren't re-caught and don't inherit held modifiers. `send` presses real
  modifier keys (Slack-style apps need a live modifier).
- `macos.rs` is now safe (core-graphics wrappers). The only `unsafe` left is in
  `main.rs`: re-enabling the tap via the one C call the crate doesn't wrap
  (`CGEventTapEnable`, port stashed in `TAP_PORT`) and adding the run-loop source.
- `…/configurations` is a symlink to this repo (`…/macos-settings`).
