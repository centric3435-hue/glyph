"""Confirm the built/installed binary actually contains clean UTF-8 UI strings.

Console codepages corrupted these strings twice during the rename; this check
fails loudly if the exe on disk was built from damaged source.
"""

import os
import sys
from pathlib import Path

NEEDLES = {
    "file finder": "Search this project",
    "file finder empty": "No matches in this project",
    "global finder": "Search files and folders on this PC",
    "global finder empty": "Type a name, folder, or path",
    "recent projects": "Filter recent projects",
    "index status": "Indexing drives",
    "workspace tag": "workspace",
    "problems command": "Check current file",
    "problems clean": "No problems found",
    "terminal command": "Toggle terminal",
    "terminal exited": "Shell exited",
    "drop overlay": "Drop to open",
    "workspace refreshing": "Refreshing workspace",
    "new file command": "New file",
    "new folder command": "New folder",
    "rename command": "Rename current file",
    "recycle bin": "Recycle Bin",
    "terminal here": "Open terminal here",
    "file op name hint": "Type a name first",
    "folder create enter": "create & enter",
    "word wrap command": "Toggle word wrap",
}

CANDIDATES = [
    Path(os.environ["LOCALAPPDATA"]) / "Programs" / "glyph" / "glyph.exe",
    Path(__file__).resolve().parent.parent / "target" / "release" / "glyph-app.exe",
]


def main() -> int:
    failed = False
    for exe in CANDIDATES:
        if not exe.is_file():
            print(f"skip (missing): {exe}")
            continue
        data = exe.read_bytes()
        print(f"checking {exe} ({len(data) // 1024 // 1024} MB)")
        for label, text in NEEDLES.items():
            needle = text.encode("utf-8")
            found = needle in data
            print(f"  {label}: {'OK' if found else 'MISSING'}")
            if not found:
                failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
