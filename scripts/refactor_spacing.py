"""Apply editor top padding + status-strip padding consistently."""

from pathlib import Path

repo = Path(__file__).resolve().parent.parent
editor = repo / "crates/app/src/editor.rs"
s = editor.read_text(encoding="utf-8")

s = s.replace(
    "(((y - rect.top()) + scroll_y) / m.row_height)",
    "(((y - rect.top() - TOP_PAD) + scroll_y) / m.row_height)",
)
s = s.replace(
    "rect.top() + line as f32 * m.row_height - state.scroll_y",
    "rect.top() + TOP_PAD + line as f32 * m.row_height - state.scroll_y",
)
s = s.replace(
    "rect.top() + row as f32 * m.row_height - state.scroll_y",
    "rect.top() + TOP_PAD + row as f32 * m.row_height - state.scroll_y",
)
editor.write_text(s, encoding="utf-8")

app = repo / "crates/app/src/app.rs"
a = app.read_text(encoding="utf-8")
old = """        egui::Panel::bottom("status")
            .exact_size(22.0)
            .frame(egui::Frame::NONE.fill(self.theme.bg))"""
new = """        egui::Panel::bottom("status")
            .exact_size(26.0)
            .frame(
                egui::Frame::NONE
                    .fill(self.theme.bg)
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 0,
                        bottom: 0,
                    }),
            )"""
count = a.count(old)
a = a.replace(old, new)
app.write_text(a, encoding="utf-8")
print("status strip replaced:", count)
