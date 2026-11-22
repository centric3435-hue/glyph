# glyph

A fully native, minimal code editor for Windows — Rust + egui, no tabs, no file
tree, no toolbar. One calm text surface and keyboard-driven overlays.

```
cargo run --release -- <path-to-file>      # open a file
cargo run --release                        # restore last session
cargo test --release                       # 66 tests (core + UI harness)
```

## Shortcuts

| Key | Action |
|---|---|
| Ctrl+P | Find file in workspace (fuzzy) |
| Ctrl+Shift+P | Command palette (commands + files) |
| Ctrl+Shift+O | Open workspace folder |
| Ctrl+F / Ctrl+H | Find / replace (top-right overlay) |
| Ctrl+Shift+F | Search workspace |
| Ctrl+G | Go to line (`42` or `42:8`) |
| Ctrl+S / Ctrl+O | Save / open file |
| Ctrl+Shift+D | Toggle light/dark theme |
| Ctrl+= / Ctrl+- | Font size (persisted) |

Everything else: arrows, Home/End, PageUp/Down, Ctrl+arrows (word jumps),
Ctrl+A/Z/Y, clipboard. Static caret. Session (file + caret + workspace)
restores on launch; theme, font size and file frecency persist in
`%APPDATA%\glyph\`.

## Architecture

- `crates/core` — pure logic: rope buffers (ropey) with grouped undo,
  tree-sitter highlighting (Python, Rust, JS/TS, JSON, HTML, CSS, Java),
  ignore-aware workspace indexing, search, atomic saves. Unit-tested.
- `crates/app` — egui shell: custom-painted virtualized editor (only visible
  lines are laid out), background highlight/index workers, keyboard-first
  overlays. Tested headless with egui_kittest: synthetic input drives the real
  app; screenshots reviewed per milestone.

## Build a distributable exe

```
cargo build --release
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\glyph-app.exe dist\glyph.exe
```

## Install as a desktop app

```
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

Copies the exe to `%LOCALAPPDATA%\Programs\glyph`, generates an icon, and puts
shortcuts on the Desktop and in the Start Menu. Re-run after rebuilding.
