"""One-off refactor: every overlay now uses Theme::modal_frame()."""

from pathlib import Path

p = Path(__file__).resolve().parent.parent / "crates/app/src/app.rs"
s = p.read_text(encoding="utf-8")

old = """        let frame = Frame::NONE
            .fill(self.theme.bg)
            .stroke(Stroke::new(1.0, self.theme.hairline))
            .corner_radius(8)
            .inner_margin(Margin::same(16));"""
new = "        let frame = self.theme.modal_frame();"
count = s.count(old)
s = s.replace(old, new)
p.write_text(s, encoding="utf-8")
print("replaced:", count)
