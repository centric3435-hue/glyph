# glyph

[![ci](https://github.com/centric3435-hue/glyph/actions/workflows/ci.yml/badge.svg)](https://github.com/centric3435-hue/glyph/actions/workflows/ci.yml)

A minimal, keyboard-first code editor written in Rust with [egui](https://github.com/emilk/egui).
No tabs, no file tree, no toolbar, no sidebar, no status bar. One calm text
surface and overlays that appear only when you ask for them.

Runs on Linux (X11 and Wayland) and Windows.

## Principles

- **The code is the interface.** No permanent chrome â€” no tabs, tree, minimap
  or status bar. Everything else is a keyboard summon away.
- **Keyboard first.** Fuzzy finders and a command palette instead of menus.
- **Never block on I/O.** Disk reads, highlighting, indexing, diagnostics and
  language servers all run on background workers. Typing never waits.
- **On demand, not nagging.** No automatic squiggles or gutter noise. Problems
  appear when you ask.
- **Fast startup, fast typing.** Only visible lines are laid out; the rest of
  the buffer is never measured.

## Features

- **Rope-backed editing** (`ropey`) with grouped undo/redo, multi-line
  selection, word jumps and clipboard integration.
- **Tree-sitter syntax highlighting** for Rust, Python, JavaScript, TypeScript,
  TSX, JSON, HTML, CSS, Java, C and C++.
- **LSP** for Rust (`rust-analyzer`), Python (`pyright`/`basedpyright`/`pylsp`)
  and TypeScript (`typescript-language-server`): go to definition, hover and
  completion. Servers are discovered on `PATH` and only started for a language
  you actually open.
- **Workspace finder** (fuzzy, ignore-aware) plus a **global index** that can
  search files and folders across local drives.
- **Search and replace** in the file, and search across the workspace.
- **An embedded terminal** â€” a real PTY (`portable-pty`, `vt100`) painted
  directly into the UI. PowerShell on Windows, `$SHELL` on Linux.
- **Autosave** with a 500 ms debounce, plus explicit flush on `Ctrl+S`.
- **Session restore** â€” file, caret position and workspace come back on launch.
- **Single instance** â€” opening a file from the shell forwards it to the
  running window instead of spawning a second one.
- **Light/dark themes**, persistent font size, file frecency ranking.

## Install

### Arch / Omarchy (prebuilt)

Grab the latest `glyph-linux-x86_64.tar.gz` from
[Releases](https://github.com/centric3435-hue/glyph/releases), then:

```bash
tar xzf glyph-linux-x86_64.tar.gz
cd glyph-linux-x86_64
./install.sh
```

That places the binary in `~/.local/bin/glyph`, adds a desktop entry and icon,
and prints a Hyprland bind you can paste into your config:

```
bind = SUPER, G, exec, glyph
```

`~/.local/bin` is on `PATH` for a default Omarchy setup. If it isn't:

```bash
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
```

### Build from source

```bash
git clone https://github.com/centric3435-hue/glyph.git
cd glyph
cargo build --release
./target/release/glyph-app
```

On Arch/Omarchy the only things you may need to install are Rust and a C
compiler (the tree-sitter grammars are C):

```bash
sudo pacman -S --needed base-devel rust
```

The Wayland, X11, libxkbcommon and OpenGL libraries are loaded at runtime and
Omarchy already ships them. There is nothing to configure: the font and icon
are compiled into the binary.

Optional, for the on-demand intelligence features:

```bash
sudo pacman -S --needed rust-analyzer
sudo npm i -g pyright typescript-language-server typescript
```

To put the built binary on your `PATH`:

```bash
install -Dm755 target/release/glyph-app ~/.local/bin/glyph
```

### Windows

```powershell
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\install.ps1
```

`install.ps1` copies the exe to `%LOCALAPPDATA%\Programs\glyph`, generates an
icon, registers the app and adds Desktop and Start Menu shortcuts. Re-run it
after rebuilding.

## Shortcuts

| Key | Action |
|---|---|
| `Ctrl+P` | Find file in workspace (fuzzy) |
| `Ctrl+Shift+P` | Command palette (commands + files) |
| `Ctrl+O` | Open file or folder anywhere on the disk |
| `Ctrl+R` | Recent workspaces |
| `Ctrl+Shift+O` | Open workspace folder |
| `Ctrl+S` | Save now (autosave is always on) |
| `Ctrl+Shift+S` | Save asâ€¦ |
| `Ctrl+N` / `Ctrl+Shift+N` | New file / new folder |
| `Ctrl+F` / `Ctrl+H` | Find / replace in file |
| `Ctrl+Shift+F` | Search workspace |
| `Ctrl+G` | Go to line (`42` or `42:8`) |
| `Ctrl+T` | Toggle terminal |
| `Ctrl+Shift+E` | Toggle problems for the current file |
| `F12` / `Ctrl+K` | Go to definition / hover |
| `Ctrl+Space` | Complete at caret |
| `Ctrl+,` | Settings |
| `Ctrl+Shift+D` | Toggle light/dark theme |
| `Ctrl+=` / `Ctrl+-` | Font size (persisted) |
| `Ctrl+Q` | Quit |
| `F2` | Rename current file |

Everything else is standard: arrows, `Home`/`End`, `PageUp`/`PageDown`,
`Ctrl+â†`/`Ctrl+â†’` for word jumps, `Ctrl+A`, `Ctrl+Z`/`Ctrl+Y`, `Shift` to
select. The caret is static â€” no blink.

The window is borderless. Drag the 9 px strip at the top to move it,
double-click it to maximise.

## Configuration

Everything glyph persists lives in one directory:

| Platform | Path |
|---|---|
| Linux | `~/.config/glyph/` |
| Windows | `%APPDATA%\glyph\` |

Theme, font size, file frecency and the last session are stored there. There is
no config file to hand-edit yet; use the settings overlay (`Ctrl+,`).

## Architecture

```
crates/core   pure logic, no UI: rope buffers and grouped undo, tree-sitter
              highlighting, ignore-aware workspace indexing, global disk index,
              search, diagnostics parsing, atomic saves
crates/app    egui shell: custom-painted virtualised editor, background workers
              for highlighting/indexing/search/save/LSP/checks, a PTY terminal,
              keyboard-driven overlays
```

`crates/core` has no platform code except a Windows drive-enumeration shim.
The UI tests drive the real app headlessly through `egui_kittest` with synthetic
input.

```bash
cargo test --release
```

The suite runs one test thread at a time by design (`.cargo/config.toml`) â€”
each UI harness spins up a real GPU context.

## Known limitations

- **Reveal in file manager** and the external launcher integration are
  Windows-only (`explorer.exe`, File Pilot). On Linux these commands report an
  error rather than doing nothing.
- **LSP support is three languages** (Rust, Python, TypeScript). Highlighting
  covers eleven.
- No plugin system, and none is planned â€” see the principles above.

## License

MIT â€” see [LICENSE](LICENSE).

The bundled UI font, JetBrains Mono, is licensed under the SIL Open Font
License 1.1; see [assets/fonts/OFL.txt](assets/fonts/OFL.txt).
