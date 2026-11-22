"""Verify glyph sources are valid UTF-8 with no mojibake markers.

Run this after any bulk edit made through PowerShell/console tools, which
are prone to codepage corruption. Read-only: it reports problems, it does
not rewrite files.
"""

import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
MOJIBAKE = ("\u00c3\u00a2", "\u00c3\u00a9", "\u00e2\u20ac", "\u00d4\u00e5", "\u00c3\u00b3")


def main() -> int:
    bad = []
    checked = 0
    for path in sorted(REPO.glob("crates/**/*.rs")):
        checked += 1
        raw = path.read_bytes()
        try:
            decoded = raw.decode("utf-8")
        except UnicodeDecodeError as exc:
            bad.append((path, f"invalid utf-8: {exc}"))
            continue
        if any(marker in decoded for marker in MOJIBAKE):
            bad.append((path, "contains mojibake markers"))

    for path, reason in bad:
        print(f"CORRUPT {path}: {reason}")
    print(f"checked {checked} files:", "clean" if not bad else f"{len(bad)} problems")
    return 0 if not bad else 1


if __name__ == "__main__":
    sys.exit(main())
