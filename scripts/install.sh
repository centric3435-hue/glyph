#!/usr/bin/env bash
# Installs glyph for the current user:
#   binary  -> ~/.local/bin/glyph
#   icon    -> ~/.local/share/icons/hicolor/256x256/apps/glyph.png
#   entry   -> ~/.local/share/applications/glyph.desktop
#
# Works from an extracted release tarball or from a source checkout.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

bin_dir="${HOME}/.local/bin"
icon_dir="${HOME}/.local/share/icons/hicolor/256x256/apps"
app_dir="${HOME}/.local/share/applications"

if [[ -x "${here}/glyph" ]]; then
    src_bin="${here}/glyph"
elif [[ -x "${here}/target/release/glyph-app" ]]; then
    src_bin="${here}/target/release/glyph-app"
else
    echo "glyph: no binary found next to this script." >&2
    echo "       build it first with 'cargo build --release'." >&2
    exit 1
fi

if [[ -f "${here}/glyph.png" ]]; then
    src_icon="${here}/glyph.png"
elif [[ -f "${here}/assets/icon.png" ]]; then
    src_icon="${here}/assets/icon.png"
else
    src_icon=""
fi

if [[ -f "${here}/glyph.desktop" ]]; then
    src_desktop="${here}/glyph.desktop"
elif [[ -f "${here}/assets/glyph.desktop" ]]; then
    src_desktop="${here}/assets/glyph.desktop"
else
    echo "glyph: glyph.desktop is missing." >&2
    exit 1
fi

install -Dm755 "${src_bin}" "${bin_dir}/glyph"
if [[ -n "${src_icon}" ]]; then
    install -Dm644 "${src_icon}" "${icon_dir}/glyph.png"
fi
install -Dm644 "${src_desktop}" "${app_dir}/glyph.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${app_dir}" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t "${HOME}/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Installed glyph to ${bin_dir}/glyph"

case ":${PATH}:" in
    *":${bin_dir}:"*) ;;
    *)
        echo
        echo "${bin_dir} is not on your PATH. Add it with:"
        echo "  echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> ~/.bashrc"
        ;;
esac

echo
echo "Hyprland (Omarchy) keybind — add to ~/.config/hypr/bindings.conf:"
echo "  bind = SUPER, G, exec, glyph"
