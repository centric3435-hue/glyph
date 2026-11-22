//! Automated UI tests: run the real app headless through egui_kittest with
//! synthetic keyboard/mouse, assert on caret/text/span state, and save PNG
//! artifacts of key moments to `target/autotest/` for visual inspection.
//!
//! Every bug reported in manual testing becomes a test here.

use crate::app::Hush;
use egui_kittest::Harness;
use hush_core::highlight::Style;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ARTIFACTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/autotest");

/// A small python sample whose line numbers are stable and meaningful.
/// Line indices (0-based) used by tests:
///   5: comment line "# --- constants and numbers ---"
///   6: "MAX = 42"
///   7: "RATIO = 0.75"
///  11: f-string return line
fn sample_py() -> String {
    String::from(
        "\"\"\"sample for autotest\"\"\"\n\
        \n\
        import os\n\
        from typing import Optional\n\
        \n\
        # --- constants and numbers ---\n\
        MAX = 42\n\
        RATIO = 0.75\n\
        HEX = 0xFF\n\
        \n\
        def greet(name: str) -> str:\n\
            return f\"hello {name}\"\n\
        \n\
        class Greeter:\n\
            prefix = \"hi \"\n\
        \n\
            def build(self, who: str) -> str:\n\
                return self.prefix + who\n\
        \n\
        if __name__ == \"__main__\":\n\
            print(greet(\"world\"))\n\
        \"\"\"",
    )
}

fn harness_with(sample: &str, name: &str) -> Harness<'static, Hush> {
    // Write the sample to a real temp file so language detection kicks in.
    let dir = std::env::temp_dir().join("hush-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.py"));
    std::fs::write(&path, sample).unwrap();

    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Hush::new(cc, Some(path)));
    harness.set_pixels_per_point(1.0);
    settle(&mut harness, 100); // let the first frames + highlight land
    harness
}

fn harness_for_path(path: PathBuf) -> Harness<'static, Hush> {
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Hush::new(cc, Some(path)));
    harness.set_pixels_per_point(1.0);
    settle(&mut harness, 100);
    harness
}

/// Run frames in near-realtime so the 150ms highlight debounce can fire.
fn settle(h: &mut Harness<Hush>, ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        h.step();
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn frames(h: &mut Harness<Hush>, n: usize) {
    for _ in 0..n {
        h.step();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn save_png(h: &mut Harness<Hush>, name: &str) {
    let img = h.render().expect("render screenshot");
    std::fs::create_dir_all(ARTIFACTS).unwrap();
    let path = PathBuf::from(ARTIFACTS).join(format!("{name}.png"));
    img.save(&path).expect("save png");
}

fn type_text(h: &Harness<Hush>, text: &str) {
    for c in text.chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
    }
}

fn key(h: &Harness<Hush>, key: eframe::egui::Key, ctrl: bool, shift: bool) {
    let modifiers = eframe::egui::Modifiers {
        alt: false,
        ctrl,
        mac_cmd: false,
        shift,
        command: false,
    };
    h.key_press_modifiers(modifiers, key);
}

fn click(h: &mut Harness<Hush>, line: usize, col: usize) {
    let pos = h
        .state()
        .click_pos(line, col)
        .unwrap_or_else(|| panic!("no layout to click at line {line} col {col}"));
    h.hover_at(pos);
    h.step();
    h.drag_at(pos);
    h.step();
    h.drop_at(pos);
    h.step();
}

fn style_at(styles: &[(usize, Style)], col: usize) -> Style {
    styles
        .iter()
        .rev()
        .find(|(start, _)| *start <= col)
        .map(|(_, style)| *style)
        .unwrap_or(Style::Normal)
}

// ---- tests -------------------------------------------------------------------

#[test]
fn click_places_caret_immediately() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "click");

    // Click at end of the "MAX = 42" line (line 6, col 8, right after "42").
    click(&mut h, 6, 8);
    frames(&mut h, 3);

    let app = h.state();
    assert_eq!(
        app.line_col(),
        (6, 8),
        "caret must be exactly at the click point"
    );
    save_png(&mut h, "click_caret");
}

#[test]
fn opens_real_highlights_fixture_and_moves_at_eof() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/highlights.py")
        .canonicalize()
        .unwrap();
    let mut h = harness_for_path(path);
    assert_eq!(h.state().line_count(), 148);

    key(&h, eframe::egui::Key::End, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_col(), (147, 10));

    key(&h, eframe::egui::Key::ArrowDown, false, false);
    frames(&mut h, 2);
    assert!(h.state().line_col().0 <= 147);
    save_png(&mut h, "real_highlights_eof");
}

#[test]
fn deleting_entire_multiline_file_paints_same_frame_safely() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "delete_all");
    key(&h, eframe::egui::Key::A, true, false);
    key(&h, eframe::egui::Key::Backspace, false, false);
    // Both actions reach the editor in this single frame; paint must use the
    // now-empty document's line count rather than the previous frame's count.
    h.step();
    assert_eq!(h.state().buffer_text(), "");
    assert_eq!(h.state().line_count(), 0);
    save_png(&mut h, "delete_all");
}

#[test]
fn workspace_switcher_searches_and_opens_without_editing_current_buffer() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "switcher");
    let original = h.state().buffer_text();

    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::create_dir_all(workspace.path().join("tests")).unwrap();
    std::fs::write(workspace.path().join("src/main.py"), "print('main')\n").unwrap();
    std::fs::write(
        workspace.path().join("tests/test_main.py"),
        "def test_main(): pass\n",
    )
    .unwrap();
    std::fs::write(workspace.path().join("README.md"), "hello\n").unwrap();

    h.state_mut()
        .start_workspace_for_test(workspace.path().to_path_buf());
    assert!(h.state().switcher_open());
    settle(&mut h, 100);
    assert!(h.state().workspace_ready());

    for c in "main".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    let results = h.state().switcher_results();
    assert_eq!(results[0], "src/main.py");
    assert_eq!(
        h.state().buffer_text(),
        original,
        "switcher query must not edit the file"
    );
    save_png(&mut h, "file_switcher_results");

    key(&h, eframe::egui::Key::ArrowDown, false, false);
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert!(!h.state().switcher_open());
    assert_eq!(
        h.state().current_path().unwrap(),
        workspace
            .path()
            .join("tests/test_main.py")
            .canonicalize()
            .unwrap()
    );
    assert_eq!(h.state().buffer_text(), "def test_main(): pass\n");
}

#[test]
fn ctrl_p_opens_and_escape_closes_switcher() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "shortcut_switcher");
    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    assert!(h.state().switcher_open());

    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert!(!h.state().switcher_open());
    assert_eq!(
        h.state().buffer_text(),
        sample,
        "shortcut input must not edit source"
    );
}

#[test]
fn dirty_buffer_is_not_discarded_when_changing_workspace() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "dirty_workspace");
    type_text(&h, "x");
    h.step();
    let edited = h.state().buffer_text();

    let workspace = tempfile::tempdir().unwrap();
    h.state_mut()
        .start_workspace_for_test(workspace.path().to_path_buf());
    assert_eq!(h.state().buffer_text(), edited);
    assert!(!h.state().workspace_ready());
}

#[test]
fn typing_in_comment_stays_gray() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "comment");

    // Click at the end of the comment line (line 5).
    let col = sample.lines().nth(5).unwrap().chars().count();
    click(&mut h, 5, col);
    assert_eq!(h.state().line_col(), (5, col), "caret at comment end");

    // Type one character per frame, checking the actual painted-state model
    // immediately after every keystroke (not just after the debounce).
    for c in " more words".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
        let styles = h.state().line_styles(5);
        assert!(
            styles.iter().all(|(_, s)| *s == Style::Comment),
            "typed text inside comment must be comment-colored on every frame, got {styles:?}"
        );
    }
    settle(&mut h, 250); // debounce fires, rehighlight replaces spans
    let styles = h.state().line_styles(5);
    assert!(
        styles.iter().all(|(_, s)| *s == Style::Comment),
        "after rehighlight the whole line is still a comment, got {styles:?}"
    );
    save_png(&mut h, "typing_in_comment");
}

#[test]
fn typing_in_string_stays_green() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "string");

    // Line 11 is: `    return f"hello {name}"` — click inside the f-string.
    let line11 = sample.lines().nth(11).unwrap();
    let col = line11.find("hello").unwrap() + 2;
    click(&mut h, 11, col);

    for (n, c) in "XY".chars().enumerate() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
        let styles = h.state().line_styles(11);
        let inside = |at: usize| {
            styles
                .iter()
                .rev()
                .find(|(start, _)| *start <= at)
                .unwrap()
                .1
        };
        assert_eq!(
            inside(col + n),
            Style::Str,
            "typed char inherits string color in the same frame"
        );
    }
    save_png(&mut h, "typing_in_string");
}

#[test]
fn extending_number_stays_purple() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "number");

    // Line 7: "RATIO = 0.75" — click between the 7 and the 5 (col 11), type 7.
    click(&mut h, 7, 11);
    assert_eq!(h.state().line_col(), (7, 11));

    h.event(eframe::egui::Event::Text("7".to_string()));
    h.step();
    let styles = h.state().line_styles(7);
    let inside = |c: usize| {
        styles
            .iter()
            .rev()
            .find(|(start, _)| *start <= c)
            .unwrap()
            .1
    };
    assert_eq!(inside(9), Style::Number, "the number is purple");
    assert_eq!(inside(10), Style::Number, "original digit stays purple");
    assert_eq!(
        inside(11),
        Style::Number,
        "inserted digit is purple immediately"
    );
    assert_eq!(
        inside(12),
        Style::Number,
        "inserted digit is purple immediately"
    );
    save_png(&mut h, "extend_number");
}

#[test]
fn extending_integer_42_stays_purple_in_first_painted_frame() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "integer_42");

    // `MAX = 42`: insert between 4 and 2, producing 472.
    click(&mut h, 6, 7);
    h.event(eframe::egui::Event::Text("7".to_string()));
    h.step();

    let styles = h.state().line_styles(6);
    assert_eq!(style_at(&styles, 6), Style::Number);
    assert_eq!(
        style_at(&styles, 7),
        Style::Number,
        "new digit colored before paint"
    );
    assert_eq!(style_at(&styles, 8), Style::Number);
    save_png(&mut h, "extend_integer_42");
}

#[test]
fn inline_comment_edit_does_not_flash_other_code_white() {
    let sample = sample_py().replace("MAX = 42", "MAX = 42  # baseline comment");
    let mut h = harness_with(&sample, "inline_comment");
    let comment_col = sample.lines().nth(6).unwrap().find("#").unwrap() + 3;
    click(&mut h, 6, comment_col);

    let unaffected: Vec<_> = (0..6).map(|line| h.state().line_styles(line)).collect();
    for c in "added words".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
        let styles = h.state().line_styles(6);
        assert_eq!(
            style_at(&styles, comment_col),
            Style::Comment,
            "inline comment text should stay comment-colored on every frame"
        );
        for (line, before) in unaffected.iter().enumerate() {
            assert_eq!(
                h.state().line_styles(line),
                *before,
                "line {line} changed color"
            );
        }
    }
    save_png(&mut h, "inline_comment");
}

#[test]
fn held_undo_keeps_colors() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "undo");

    // Click at end of "MAX = 42" (line 6) and type a run.
    click(&mut h, 6, 8);
    let spans_before_typing = h
        .state()
        .spans()
        .map(|s| s.to_vec())
        .expect("spans present");
    let unaffected_lines: Vec<_> = (0..6).map(|line| h.state().line_styles(line)).collect();
    type_text(&h, "  # typed run");
    settle(&mut h, 250); // rehighlight: spans fresh for the new text

    // Hold-style undo: several Ctrl+Z in a row.
    for _ in 0..8 {
        key(&h, eframe::egui::Key::Z, true, false);
        frames(&mut h, 2);
        let app = h.state();
        assert!(app.spans().is_some(), "undo must never blank syntax colors");
        for (line, before) in unaffected_lines.iter().enumerate() {
            assert_eq!(
                app.line_styles(line),
                *before,
                "undo must not recolor untouched line {line}"
            );
        }
    }
    let app = h.state();
    assert_eq!(app.buffer_text(), sample, "all typed text must be undone");
    let spans_after = app.spans().expect("spans present");
    assert_eq!(
        spans_before_typing, spans_after,
        "spans after full undo must exactly match the pre-typing snapshot"
    );
    save_png(&mut h, "held_undo");
}

#[test]
fn space_never_jumps_to_top() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "space");

    click(&mut h, 6, 6); // line 6 "MAX = 42", before the '4'
    let start_head = h.state().cursor_head();
    assert!(start_head > 0, "caret must be mid-document");

    for i in 1..=5 {
        type_text(&h, " ");
        frames(&mut h, 2);
        assert_eq!(
            h.state().cursor_head(),
            start_head + i,
            "each space advances the caret by exactly one"
        );
    }
    assert_eq!(
        h.state().line_content(6),
        "MAX =      42",
        "5 spaces inserted between '= ' and '42'"
    );
    save_png(&mut h, "space_inserts");
}

#[test]
fn spaces_mid_document_then_undo_restores() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "space_undo");

    click(&mut h, 7, 3); // line 7 "RATIO = 0.75", after "RAT"
    type_text(&h, "   ");
    frames(&mut h, 4);
    key(&h, eframe::egui::Key::Z, true, false);
    frames(&mut h, 3);

    let app = h.state();
    assert_eq!(
        app.buffer_text(),
        sample,
        "one undo removes the 3-space run"
    );
    assert_eq!(app.line_col(), (7, 3), "caret back at edit start");
    save_png(&mut h, "space_undo");
}

#[test]
fn caret_line_col_tracks_selection_endpoints() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "selection");

    // Drag-select "42" on line 6: from col 6 to col 8.
    let press = h.state().click_pos(6, 6).unwrap();
    let release = h.state().click_pos(6, 8).unwrap();
    click(&mut h, 6, 6);
    h.drag_at(press);
    h.step();
    h.hover_at(release);
    h.step();
    h.drop_at(release);
    h.step();

    let app = h.state();
    assert_eq!(app.line_col(), (6, 8), "caret at selection end");
    save_png(&mut h, "selection");
}
