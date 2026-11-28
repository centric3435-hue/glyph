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
    "workspace picker": "Search workspaces",
    "workspace picker empty": "No projects yet",
    "workspace tag": "workspace",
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
