# keyremap

Tiny macOS key remapper on a CGEventTap. All shortcuts live in
[`keymap.toml`](keymap.toml) — `build.rs` codegens it into Rust at compile time.

## Layout

- `keymap.toml` — **the only file you edit.** Shortcuts as data.
- `build.rs` — turns `keymap.toml` into tables (`$OUT_DIR/keymap.rs`) at build time.
- `src/config.rs` — the dispatch engine that runs those tables.
- `src/macos.rs` — plumbing: `send_keystroke`/`launch`/`shell`/`frontmost`, key codes, flags.
- `src/main.rs` — the CGEventTap engine.

## What it does

A **per-app remapper**: any trigger — a key combo, a modifier-only **chord**, or a
mouse side-button surfaced as a function key — can **launch an app**, **run a shell
command**, or **send another shortcut**, with a different mapping per frontmost app.
It's all data in [`keymap.toml`](keymap.toml).

## Editing shortcuts

`keymap.toml` is one table per app: `[global]` is the base layer; a bundle-id
block overrides it for that app. Rebuild after editing (`./install.sh` or
`cargo build --release`).

```toml
[global]
"Option+1" = { launch = "Arc" }        # launch an app
"Fn+Ctrl"  = { shell = "…" }           # run a command (modifier-only = chord)
"F13"      = { send = "Cmd+[" }        # send a shortcut

["com.apple.Terminal"]
"Cmd+[" = { send = "Cmd+Shift+[" }     # per-app override
```

- **Trigger** — `"Mod+…+Key"`. Mods: `Cmd Option Ctrl Shift Fn`. Keys: `key::*`
  names plus `[ ] - \ 1 2 3 Left Right Tab`, ``` ` ``` (add more in `build.rs` / `src/macos.rs`).
- **Actions** — `{ launch = "App" }`, `{ shell = "cmd" }`, `{ send = "Mod+Key" }`, `{ url = "…" }`,
  `{ before = "cmd", after = "sleep 0.25; cmd" }` (run `before`, let the key through,
  then `after` in the background with `before`'s output in `$BEFORE`).
- A modifier-only trigger (e.g. `Fn+Ctrl`) is a **chord**.
- Any trigger with no `[global]` row passes through for apps that don't define it
  (e.g. `Cmd+[` is only overridden in Terminal / VS Code).
- Bundle-id headers with dots must be quoted (`["com.apple.Terminal"]`), else TOML
  reads the dots as nested tables.

Find a key code by running with `RUST_LOG=trace` and pressing the key.

## Build & run

```sh
cargo build --release
RUST_LOG=trace ./target/release/keyremap   # logs to stderr (trace=per-key, debug=actions)
```

## Permissions

Needs **both** in System Settings → Privacy & Security:
- **Accessibility** — create the tap / post events.
- **Input Monitoring** — receive key-down events.

Grant them to the binary (the script prints its path). **Important:** an unsigned /
ad-hoc binary gets a new identity on every build, so TCC silently drops the grant
(checkbox stays on but stops working). Fix it once by creating a stable self-signed
signing identity:

```sh
./make-cert.sh   # creates the 'keyremap-dev' code-signing cert (run once)
```

`install.sh` then signs each build with it, and the grant persists across rebuilds.

## Autostart at login

```sh
./install.sh     # build + install a LaunchAgent (RunAtLoad + KeepAlive)
./uninstall.sh   # stop and remove it
```

`install.sh` writes `~/Library/LaunchAgents/si.majcn.keyremap.plist` pointing at the
release binary, then loads it. After the first install, grant **Accessibility** and
**Input Monitoring** to the binary (the script prints the exact path), then
`launchctl kickstart -k gui/$(id -u)/si.majcn.keyremap`. Logs: `~/Library/Logs/keyremap.err.log`.

Because launchd (not a terminal) runs it, the permission grants attach to the binary
itself. Re-run `./install.sh` after code changes to rebuild and reload.

## Notes

- The mouse side-buttons arrive as synthetic **F13 / F14** key events; a
  session-level tap sees synthetic events, so keyremap catches them like real keys.
- `send` presses modifier keys for real (not just flags) — apps like Slack require a
  live modifier for `⌘[` to register.
