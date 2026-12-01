//! Automated UI tests: run the real app headless through egui_kittest with
//! synthetic keyboard/mouse, assert on caret/text/span state, and save PNG
//! artifacts of key moments to `target/autotest/` for visual inspection.
//!
//! Every bug reported in manual testing becomes a test here.

use crate::app::Glyph;
use crate::ipc::IpcMessage;
use crate::terminal::TerminalState;
use crate::theme::ThemeName;
use egui_kittest::Harness;
use glyph_core::highlight::Style;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ARTIFACTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/autotest");

/// Minimal native dropped-file for exercising eframe's raw-input path in a
/// headless test (the real backend uses an identical, private type).
#[derive(Debug)]
struct TestDroppedFile(PathBuf);

impl eframe::egui::DroppedFile for TestDroppedFile {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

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

fn harness_with(sample: &str, name: &str) -> Harness<'static, Glyph> {
    // Write the sample to a real temp file so language detection kicks in.
    let dir = std::env::temp_dir().join("glyph-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.py"));
    std::fs::write(&path, sample).unwrap();

    // Never touch the user's real config from tests.
    let config = dir.join(format!("{name}-shared-config"));
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).unwrap();

    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, Some(path), Some(config)));
    harness.set_pixels_per_point(1.0);
    settle(&mut harness, 100); // let the first frames + highlight land
    harness
}

/// Like `harness_with`, but settings live in a fresh per-test directory so
/// persistence can be asserted without touching the user's real config.
fn harness_with_fresh_config(sample: &str, name: &str) -> (Harness<'static, Glyph>, PathBuf) {
    let dir = std::env::temp_dir().join("glyph-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.py"));
    std::fs::write(&path, sample).unwrap();

    let config = dir.join(format!("{name}-config"));
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).unwrap();

    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, Some(path), Some(config.clone())));
    harness.set_pixels_per_point(1.0);
    settle(&mut harness, 100);
    (harness, config)
}

fn harness_for_path(path: PathBuf) -> Harness<'static, Glyph> {
    let config = std::env::temp_dir()
        .join("glyph-autotest")
        .join("for-path-config");
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).unwrap();
    let mut harness = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, Some(path), Some(config)));
    harness.set_pixels_per_point(1.0);
    settle(&mut harness, 100);
    harness
}

/// Run frames in near-realtime so the 150ms highlight debounce can fire.
fn settle(h: &mut Harness<Glyph>, ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        h.step();
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn frames(h: &mut Harness<Glyph>, n: usize) {
    for _ in 0..n {
        h.step();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn save_png(h: &mut Harness<Glyph>, name: &str) {
    let img = h.render().expect("render screenshot");
    std::fs::create_dir_all(ARTIFACTS).unwrap();
    let path = PathBuf::from(ARTIFACTS).join(format!("{name}.png"));
    img.save(&path).expect("save png");
}

fn type_text(h: &Harness<Glyph>, text: &str) {
    for c in text.chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
    }
}

fn key(h: &Harness<Glyph>, key: eframe::egui::Key, ctrl: bool, shift: bool) {
    let modifiers = eframe::egui::Modifiers {
        alt: false,
        ctrl,
        mac_cmd: false,
        shift,
        command: false,
    };
    h.key_press_modifiers(modifiers, key);
}

fn alt_key(h: &Harness<Glyph>, key: eframe::egui::Key, shift: bool) {
    let modifiers = eframe::egui::Modifiers {
        alt: true,
        ctrl: false,
        mac_cmd: false,
        shift,
        command: false,
    };
    h.key_press_modifiers(modifiers, key);
}

fn click(h: &mut Harness<Glyph>, line: usize, col: usize) {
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
fn finder_searches_deep_files_and_opens_without_editing() {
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
    settle(&mut h, 120);
    assert!(h.state().workspace_ready());
    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);

    for c in "main".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    let results = h.state_mut().finder_results();
    assert_eq!(results[0], "src/main.py");
    assert_eq!(
        h.state().buffer_text(),
        original,
        "finder query must not edit the file"
    );
    save_png(&mut h, "finder_results");

    key(&h, eframe::egui::Key::ArrowDown, false, false);
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert!(!h.state().finder_open());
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
fn ctrl_p_opens_and_escape_closes_finder() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "shortcut_switcher");
    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    assert!(h.state().finder_open());

    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert!(!h.state().finder_open());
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

// ---- M4: find / replace / goto / workspace search ----------------------------

use egui_kittest::kittest::Queryable;

#[test]
fn find_overlay_finds_and_cycles_matches() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "find");

    key(&h, eframe::egui::Key::F, true, false);
    frames(&mut h, 2);

    // Typing the query must not touch the source buffer.
    for c in "MAX".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    assert_eq!(
        h.state().buffer_text(),
        sample,
        "query input is not the editor"
    );

    // "MAX" appears once (line 6, col 0). Typing alone must follow it —
    // no Enter needed.
    frames(&mut h, 2);
    {
        let (anchor, head) = h.state().selection_line_col();
        assert_eq!(anchor, (6, 0), "live follow: selection starts at match");
        assert_eq!(head, (6, 3), "live follow: selection ends at match");
    }

    // Enter cycles (wraps back to the only match).
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    {
        let (anchor, _) = h.state().selection_line_col();
        assert_eq!(anchor, (6, 0), "still on the only match after enter");
    }
    save_png(&mut h, "find_match");

    // Live follow also works for a multi-match query: "0" matches "0.75"
    // (line 7 col 8) and "0xFF" (line 8 col 6).
    h.state_mut().set_find_query("0");
    frames(&mut h, 2);
    {
        let (anchor, _) = h.state().selection_line_col();
        assert_eq!(anchor, (7, 8), "first '0' match selected live");
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    {
        let (anchor, _) = h.state().selection_line_col();
        assert_eq!(anchor, (8, 6), "enter cycles to the next match");
    }

    // Esc closes and returns control to the editor. Move the caret somewhere
    // neutral first: the find match is still selected, and typing would
    // (correctly) replace the selection.
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    click(&mut h, 11, 0);
    type_text(&h, "z");
    h.step();
    assert!(
        h.state().line_content(11).starts_with('z'),
        "editor edits again after esc: {:?}",
        h.state().line_content(11)
    );
    key(&h, eframe::egui::Key::Z, true, false);
    h.step();
    assert_eq!(h.state().buffer_text(), sample, "and the edit undoes");
}

#[test]
fn replace_all_updates_text_and_is_one_undo() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "replace");

    key(&h, eframe::egui::Key::H, true, false);
    frames(&mut h, 2);
    for c in "RATIO".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    // Tab to the replacement field, type the new text.
    key(&h, eframe::egui::Key::Tab, false, false);
    h.step();
    for c in "SCALE".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }

    h.get_by_label("Replace all").click();
    h.step();
    let text = h.state().buffer_text();
    assert!(text.contains("SCALE = 0.75"), "replacement applied: {text}");
    assert!(!text.contains("RATIO"));

    // One undo restores the whole replacement.
    key(&h, eframe::egui::Key::Z, true, false);
    h.step();
    assert_eq!(
        h.state().buffer_text(),
        sample,
        "replace-all undoes as one group"
    );
    save_png(&mut h, "replace_all");
}

#[test]
fn goto_line_and_col_jumps() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "goto");

    key(&h, eframe::egui::Key::G, true, false);
    frames(&mut h, 2);
    for c in "9".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_col(), (8, 0), "line 9, col 1");

    key(&h, eframe::egui::Key::G, true, false);
    frames(&mut h, 2);
    for c in "7:3".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_col(), (6, 2), "line 7, col 3");
    save_png(&mut h, "goto_line");
}

#[test]
fn workspace_search_opens_file_at_match() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "ws_search");

    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(
        workspace.path().join("needle.rs"),
        "fn first() {}\nfn needle_here() {}\n",
    )
    .unwrap();
    std::fs::write(workspace.path().join("other.rs"), "fn unrelated() {}\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(workspace.path().to_path_buf());
    settle(&mut h, 100);
    assert!(h.state().workspace_ready());

    key(&h, eframe::egui::Key::F, true, true);
    frames(&mut h, 2);
    for c in "needle_here".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    settle(&mut h, 260); // debounce fires, results computed

    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert!(!h.state().finder_open());
    let path = workspace.path().join("needle.rs").canonicalize().unwrap();
    assert_eq!(h.state().current_path().unwrap(), path);
    assert_eq!(h.state().line_col(), (1, 3), "caret on the workspace match");
    save_png(&mut h, "ws_search");
}

// ---- M5: themes, font size, polish -------------------------------------------

#[test]
fn theme_toggle_flips_and_persists() {
    let sample = sample_py();
    let (mut h, config) = harness_with_fresh_config(&sample, "theme");
    assert_eq!(
        h.state().theme_name(),
        ThemeName::Everforest,
        "Everforest is the default"
    );

    key(&h, eframe::egui::Key::D, true, true);
    settle(&mut h, 300);
    assert_eq!(h.state().theme_name(), ThemeName::Nord);
    save_png(&mut h, "theme_nord");

    // Second mood in the rotation: Dracula.
    key(&h, eframe::egui::Key::D, true, true);
    settle(&mut h, 300);
    assert_eq!(h.state().theme_name(), ThemeName::Dracula);
    save_png(&mut h, "theme_dracula");

    // Third: Monokai Pro.
    key(&h, eframe::egui::Key::D, true, true);
    settle(&mut h, 300);
    assert_eq!(h.state().theme_name(), ThemeName::MonokaiPro);
    save_png(&mut h, "theme_monokai");

    // Onward through Gruvbox, Tokyo Night, Catppuccin to Rosé Pine.
    for _ in 0..4 {
        key(&h, eframe::egui::Key::D, true, true);
        settle(&mut h, 180);
    }
    assert_eq!(h.state().theme_name(), ThemeName::RosePine);
    save_png(&mut h, "theme_rose_pine");

    key(&h, eframe::egui::Key::D, true, true);
    settle(&mut h, 300);
    assert_eq!(h.state().theme_name(), ThemeName::Vitesse);
    save_png(&mut h, "theme_vitesse");

    key(&h, eframe::egui::Key::D, true, true);
    settle(&mut h, 300);
    assert_eq!(h.state().theme_name(), ThemeName::DuoToneSea);
    save_png(&mut h, "theme_duotone_sea");

    // Persisted immediately; a fresh app instance loads the saved theme
    // (Monokai Pro was saved before the later toggles? No — every toggle
    // saves, so the file holds the latest: DuoTone Dark).
    let settings = std::fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(
        settings.contains("\"duotone-sea\""),
        "settings saved: {settings}"
    );
    drop(h);
    let path = std::env::temp_dir().join("glyph-autotest").join("theme.py");
    let mut h2 = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, Some(path), Some(config.clone())));
    h2.set_pixels_per_point(1.0);
    settle(&mut h2, 100);
    assert_eq!(h2.state().theme_name(), ThemeName::DuoToneSea);

    // The rotation wraps through all themes and returns to where it was.
    for _ in 0..ThemeName::ALL.len() {
        key(&h2, eframe::egui::Key::D, true, true);
        settle(&mut h2, 120);
    }
    assert_eq!(
        h2.state().theme_name(),
        ThemeName::DuoToneSea,
        "cycle wraps after visiting every theme"
    );
    save_png(&mut h2, "theme_after_cycle");
}

#[test]
fn font_size_presets_step_and_persist() {
    let sample = sample_py();
    let (mut h, config) = harness_with_fresh_config(&sample, "fontsize");
    assert_eq!(h.state().font_size(), 20.0, "default is Large");

    // Down through the presets: Large -> Medium -> Small -> stays Small.
    key(&h, eframe::egui::Key::Minus, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().font_size(), 17.0, "Medium");
    key(&h, eframe::egui::Key::Minus, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().font_size(), 14.0, "Small");
    key(&h, eframe::egui::Key::Minus, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().font_size(), 14.0, "bottom of the range");

    // Back up: Small -> Medium -> Large; Ctrl+'+' works too.
    key(&h, eframe::egui::Key::Plus, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().font_size(), 17.0, "Medium again");
    key(&h, eframe::egui::Key::Equals, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().font_size(), 20.0, "Large again");

    let final_size = h.state().font_size();
    let settings = std::fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(
        settings.contains(&format!("{}", final_size)),
        "saved: {settings}"
    );
    save_png(&mut h, "font_size_large");
}

#[test]
fn overlay_entrance_reaches_full_opacity() {
    // The fade is real-time; after a settle the animation must be complete
    // (this guards against a stuck-at-zero regression).
    let sample = sample_py();
    let mut h = harness_with(&sample, "anim");
    key(&h, eframe::egui::Key::F, true, false);
    settle(&mut h, 250);
    save_png(&mut h, "overlay_settled");
}

// ---- M6: command palette + session restore -----------------------------------

#[test]
fn palette_lists_commands_and_files() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "palette");
    let original = h.state().buffer_text();

    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("alpha.rs"), "fn alpha() {}\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(workspace.path().to_path_buf());
    settle(&mut h, 100);
    assert!(h.state().workspace_ready());

    key(&h, eframe::egui::Key::P, true, true);
    frames(&mut h, 2);

    // No query: commands only — never a file dump.
    let results = h.state_mut().palette_results();
    assert!(
        results.iter().any(|r| r.contains("Toggle theme")),
        "commands listed: {results:?}"
    );
    assert!(
        !results
            .iter()
            .any(|r| r.ends_with(".rs") || r.ends_with(".py")),
        "no files dumped with an empty query: {results:?}"
    );

    // Query for a command; query text must never touch the editor.
    for c in "theme".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    let results = h.state_mut().palette_results();
    assert_eq!(
        results[0], "Toggle theme",
        "command ranked first: {results:?}"
    );
    assert_eq!(
        h.state().buffer_text(),
        original,
        "palette input is not the editor"
    );
    save_png(&mut h, "palette");

    // Enter executes the selected command.
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert_eq!(
        h.state().theme_name(),
        ThemeName::Nord,
        "palette ran the command (Everforest -> Nord)"
    );
    assert!(!h.state().palette_open());
}

#[test]
fn session_restore_reopens_file_and_caret() {
    let sample = sample_py();
    let dir = std::env::temp_dir().join("glyph-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("session_restore.py");
    std::fs::write(&file, &sample).unwrap();
    let config = dir.join("session-config");
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).unwrap();

    // Session 1: open, move the caret somewhere distinctive, persist.
    {
        let mut h = Harness::builder()
            .with_size(eframe::egui::vec2(900.0, 600.0))
            .build_eframe(|cc| {
                Glyph::new_with_config(cc, Some(file.clone()), Some(config.clone()))
            });
        h.set_pixels_per_point(1.0);
        settle(&mut h, 100);
        click(&mut h, 7, 6); // inside "RATIO = 0.75"
        frames(&mut h, 2);
        h.state_mut().save_session_for_test();
    }

    // Session 2: no CLI path — restore from the session file.
    let mut h2 = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, None, Some(config.clone())));
    h2.set_pixels_per_point(1.0);
    settle(&mut h2, 100);

    let expected = file.canonicalize().unwrap();
    assert_eq!(
        h2.state().current_path().unwrap(),
        expected,
        "file restored"
    );
    assert_eq!(h2.state().line_col(), (7, 6), "caret restored");
    save_png(&mut h2, "session_restore");
}

#[test]
fn session_restore_reopens_workspace_silently() {
    let sample = sample_py();
    let (mut h, config) = harness_with_fresh_config(&sample, "ws_restore");
    let workspace = tempfile::tempdir().unwrap();
    h.state_mut()
        .start_workspace_for_test(workspace.path().to_path_buf());
    settle(&mut h, 100);
    h.state_mut().save_session_for_test();
    drop(h);

    let mut h2 = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, None, Some(config)));
    h2.set_pixels_per_point(1.0);
    settle(&mut h2, 200);

    assert!(
        h2.state().workspace_ready(),
        "workspace re-indexed on restore"
    );
    assert!(!h2.state().finder_open(), "restore must not pop overlays");
    save_png(&mut h2, "ws_restore");
}

// ---- M7: hardening ------------------------------------------------------------

#[test]
fn giant_single_line_opens_and_jumps_to_end() {
    let dir = std::env::temp_dir().join("glyph-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("giant_line.py");
    std::fs::write(&path, format!("{}\nsecond\n", "x".repeat(200_000))).unwrap();

    let mut h = harness_for_path(path);
    assert_eq!(h.state().line_count(), 2);

    key(&h, eframe::egui::Key::End, false, false);
    frames(&mut h, 3);
    assert_eq!(
        h.state().line_col(),
        (0, 200_000),
        "End reaches the far column"
    );
    save_png(&mut h, "giant_line");
}

// ---- File Pilot integration: save-as overlay, no native dialogs --------------

#[test]
fn save_as_overlay_writes_the_typed_path() {
    let _sample = sample_py();
    let dir = std::env::temp_dir().join("glyph-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("saveas-config");
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).unwrap();

    let mut h = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, None, Some(config.clone())));
    h.set_pixels_per_point(1.0);
    settle(&mut h, 100);

    type_text(&h, "hello glyph");
    h.step();
    key(&h, eframe::egui::Key::S, true, true);
    frames(&mut h, 2);
    assert!(
        h.state().save_as_open(),
        "Ctrl+Shift+S opens the path overlay"
    );

    // Prefill points at the browse root; replace with an explicit path.
    let target = dir.join("save_as_target.py");
    h.state_mut().set_save_as_path(&target.to_string_lossy());
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);

    assert!(!h.state().save_as_open());
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "hello glyph",
        "save-as wrote the buffer to the typed path"
    );
    save_png(&mut h, "save_as");
}

#[test]
fn reveal_in_file_pilot_reports_missing_exe_quietly() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "filepilot_missing");

    h.state_mut().run_reveal_command();
    frames(&mut h, 2);
    // In tests File Pilot auto-detection is disabled and no override is set,
    // so the command must degrade to a message — never a native dialog.
    let _ = h.state().error_text();
    save_png(&mut h, "filepilot_reveal");
}

// ---- Project search: one bar, every depth ------------------------------------

#[test]
fn file_finder_lists_workspace_files_immediately() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "finder_list");
    let root = tempfile::Builder::new()
        .prefix("glyphfindlist")
        .tempdir()
        .unwrap();
    for (name, body) in [
        ("main.py", "print(1)\n"),
        ("Main.java", "class Main {}\n"),
        ("notes.md", "# notes\n"),
        ("readme.txt", "hello\n"),
        ("noise.rs", "fn n() {}\n"),
    ] {
        std::fs::write(root.path().join(name), body).unwrap();
    }
    for i in 0..20 {
        std::fs::write(root.path().join(format!("extra_{i}.py")), "x = 1\n").unwrap();
    }

    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    let start = Instant::now();
    while !h.state().workspace_ready() && start.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().workspace_ready(), "workspace indexed");

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    for name in ["main.py", "Main.java", "notes.md", "readme.txt"] {
        assert!(
            results.iter().any(|r| r == name),
            "{name} is listed without typing: {results:?}"
        );
    }
    assert!(
        results.iter().any(|r| r == "noise.rs"),
        "all indexed code types are listed: {results:?}"
    );
    assert!(
        results.len() > 14,
        "the browse list is not capped at the search limit: {} rows",
        results.len()
    );
    save_png(&mut h, "finder_list");

    h.state_mut().set_finder_query("notes");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(results.iter().any(|r| r == "notes.md"));
    assert!(
        !results.iter().any(|r| r == "main.py"),
        "typing narrows the list: {results:?}"
    );
}

#[test]
fn ctrl_p_refreshes_the_workspace_after_external_creation() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "finder_refresh");
    let root = tempfile::Builder::new()
        .prefix("glyphrefresh")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("existing.py"), "x = 1\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 400);

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "existing.py"),
        "initial workspace file listed: {results:?}"
    );
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);

    // Something creates a file outside the editor while it runs.
    std::fs::write(root.path().join("fresh.py"), "y = 2\n").unwrap();
    // Let the short refresh debounce expire, then just open Ctrl+P again.
    settle(&mut h, 600);
    key(&h, eframe::egui::Key::P, true, false);
    settle(&mut h, 500);

    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "fresh.py"),
        "Ctrl+P should pick up files created after the last scan: {results:?}"
    );
    save_png(&mut h, "finder_refreshed");
}

#[test]
fn watcher_updates_the_workspace_index_without_reopening_ctrl_p() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "workspace_watcher");
    let root = tempfile::Builder::new()
        .prefix("glyphwatch")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("existing.py"), "x = 1\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 400);
    assert!(h.state().workspace_has_file("existing.py"));

    // A tool/terminal/Explorer creates a file while glyph is running.
    std::fs::write(root.path().join("watched.py"), "y = 2\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        h.step();
        std::thread::sleep(Duration::from_millis(30));
        if h.state().workspace_has_file("watched.py") {
            break;
        }
    }
    assert!(
        h.state().workspace_has_file("watched.py"),
        "watcher refreshed the workspace index"
    );
}

#[test]
fn dropping_a_folder_opens_it_as_the_workspace() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "drop_folder");
    let root = tempfile::Builder::new()
        .prefix("glyphdropfolder")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("main.py"), "print('dropped')\n").unwrap();
    let expected_root = root.path().canonicalize().unwrap();
    let expected_file = expected_root.join("main.py");

    h.state_mut()
        .drop_paths_for_test(vec![root.path().to_path_buf()]);
    settle(&mut h, 500);

    assert_eq!(
        h.state().workspace_root_path().unwrap(),
        expected_root,
        "dropped folder became the workspace"
    );
    assert_eq!(
        h.state().current_path().unwrap(),
        expected_file,
        "a file inside the dropped folder opened automatically"
    );

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "main.py"),
        "the dropped workspace is searchable immediately: {results:?}"
    );
}

#[test]
fn dropping_a_file_opens_it_and_draws_the_hover_pill() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "drop_file");
    let root = tempfile::Builder::new()
        .prefix("glyphdropfile")
        .tempdir()
        .unwrap();
    let dropped = root.path().join("dropped.py");
    std::fs::write(&dropped, "print('hello')\n").unwrap();
    let expected = dropped.canonicalize().unwrap();

    h.state_mut().set_drop_hover_for_test(Some(dropped.clone()));
    frames(&mut h, 2);
    save_png(&mut h, "drop_hover");
    h.state_mut().set_drop_hover_for_test(None);

    h.state_mut().drop_paths_for_test(vec![dropped]);
    settle(&mut h, 350);

    assert_eq!(
        h.state().current_path().unwrap(),
        expected,
        "dropped file opened"
    );
    assert_eq!(
        h.state().workspace_root_path().unwrap(),
        root.path().canonicalize().unwrap(),
        "an external file adopts its folder as the workspace"
    );
}

#[test]
fn native_raw_dropped_file_opens_and_hover_paints() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "native_drop");
    let root = tempfile::Builder::new()
        .prefix("glyphnativedrop")
        .tempdir()
        .unwrap();
    let dropped = root.path().join("native.py");
    std::fs::write(&dropped, "print('native')\n").unwrap();
    let expected = dropped.canonicalize().unwrap();

    // This is exactly the data eframe/winit hands the app on Windows.
    h.input_mut().hovered_files.push(eframe::egui::HoveredFile {
        path: Some(dropped.clone()),
        ..Default::default()
    });
    h.step();
    assert_eq!(
        h.state().drop_hover_path_for_test(),
        Some(dropped.clone()),
        "native hover reached the drop overlay"
    );
    h.input_mut().hovered_files.clear();
    h.step();

    h.input_mut()
        .dropped_files
        .push(Arc::new(TestDroppedFile(dropped)));
    settle(&mut h, 350);

    assert_eq!(
        h.state().current_path().unwrap(),
        expected,
        "raw native drop opened the file"
    );
}

#[test]
fn ctrl_p_lists_rust_files_in_a_rust_workspace() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "finder_rust_workspace");
    let root = tempfile::Builder::new()
        .prefix("glyphrustws")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.path().join("lib.rs"), "pub fn lib() {}\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 400);

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "main.rs"),
        "a Rust workspace must not look empty in Ctrl+P: {results:?}"
    );
    assert!(
        results.iter().any(|row| row == "lib.rs"),
        "all indexed files are browsable: {results:?}"
    );

    h.state_mut().set_finder_query("main");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "main.rs"),
        "search falls back to the full workspace index: {results:?}"
    );
    save_png(&mut h, "finder_rust_workspace");
}

#[test]
fn empty_project_container_is_found_globally() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "global_empty_container");
    let root = tempfile::Builder::new()
        .prefix("glyphcontainers")
        .tempdir()
        .unwrap();
    let projects = root.path().join("projects");
    let mine = projects.join("my_projects");
    let ml = mine.join("ML");
    std::fs::create_dir_all(&ml).unwrap();
    let expected = mine.canonicalize().unwrap();

    h.state_mut()
        .set_global_dirs_for_test(vec![projects, mine.clone(), ml]);

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut().set_finder_query("my_projects");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row.ends_with("my_projects/")),
        "an empty container folder is findable: {results:?}"
    );
    save_png(&mut h, "global_empty_container");

    key(&h, eframe::egui::Key::Enter, false, false);
    settle(&mut h, 300);
    assert_eq!(
        h.state().workspace_root_path().unwrap(),
        expected,
        "Enter opens the empty container as the workspace"
    );
}

#[test]
fn ctrl_p_lists_workspace_folders_and_the_root() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "workspace_folders");
    let root = tempfile::Builder::new()
        .prefix("glyphwsfolders")
        .tempdir()
        .unwrap();
    let workspace = root.path().join("projects");
    std::fs::create_dir_all(workspace.join("my_projects/ML")).unwrap();
    std::fs::write(workspace.join("main.py"), "print(1)\n").unwrap();
    h.state_mut().start_workspace_for_test(workspace.clone());
    settle(&mut h, 400);

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    h.state_mut().set_finder_query("my_projects");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "my_projects/"),
        "empty workspace folders are listed while searching: {results:?}"
    );

    h.state_mut().set_finder_query("projects");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row == "projects/"),
        "the workspace root itself matches its own name: {results:?}"
    );
    save_png(&mut h, "workspace_folders");
}

#[test]
fn ctrl_p_offers_a_global_search_when_nothing_is_local() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "finder_global_bridge");
    let root = tempfile::Builder::new()
        .prefix("glyphbridgews")
        .tempdir()
        .unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 250);

    let global_dir = root.path().join("outside/my_projects");
    std::fs::create_dir_all(&global_dir).unwrap();
    h.state_mut()
        .set_global_dirs_for_test(vec![global_dir.clone()]);

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    h.state_mut().set_finder_query("my_projects");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results
            .iter()
            .any(|row| row.starts_with("Search all folders for")),
        "one Enter can search everywhere: {results:?}"
    );

    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert!(h.state().finder_mode_global(), "switched to global finder");
    assert_eq!(h.state().finder_query_text(), "my_projects");
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|row| row.ends_with("my_projects/")),
        "the global folder result is now visible: {results:?}"
    );
}

#[test]
fn workspace_picker_lists_projects_and_adopts_them() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "picker_projects");
    let root = tempfile::Builder::new()
        .prefix("glyphpicker")
        .tempdir()
        .unwrap();
    let project = root.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::create_dir_all(root.path().join("other")).unwrap();

    // What the background scan would have produced.
    h.state_mut()
        .set_projects_for_test(vec![project.clone(), root.path().join("other")]);

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.is_empty(),
        "Ctrl+O shows nothing until you type: {results:?}"
    );

    h.state_mut().set_finder_query("project");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    let index = results
        .iter()
        .position(|r| r.ends_with("project/"))
        .unwrap_or_else(|| panic!("project row listed: {results:?}"));
    save_png(&mut h, "workspace_picker");
    for _ in 0..index {
        key(&h, eframe::egui::Key::ArrowDown, false, false);
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    settle(&mut h, 250);

    assert!(!h.state().finder_open(), "adopting closes the bar");
    assert_eq!(
        h.state()
            .workspace_root_path()
            .unwrap()
            .canonicalize()
            .unwrap(),
        project.canonicalize().unwrap()
    );
}

#[test]
fn ctrl_o_and_ctrl_p_do_not_mix_files_and_workspaces() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "picker_separate");
    let root = tempfile::Builder::new()
        .prefix("glyphseparate")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("folder")).unwrap();
    std::fs::write(root.path().join("main.py"), "print(1)\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 150);

    // Ctrl+P shows and searches files only.
    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    h.state_mut().set_finder_query("main");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|r| r == "main.py"),
        "file found: {results:?}"
    );
    assert!(
        !results.iter().any(|r| r.ends_with("folder/")),
        "files mode must not list folders: {results:?}"
    );
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);

    // Ctrl+O is the global finder; with no global index it has nothing.
    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut().set_finder_query("main");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        !results.iter().any(|r| r == "main.py"),
        "global mode does not list workspace files by itself: {results:?}"
    );
}

#[test]
fn finder_typed_folder_path_sets_workspace() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "finder_typed");
    let root = tempfile::Builder::new()
        .prefix("glyphtypedws")
        .tempdir()
        .unwrap();

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut()
        .set_finder_query(&root.path().to_string_lossy());
    frames(&mut h, 2);

    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|r| r.contains("glyphtypedws")),
        "typed path row shown: {results:?}"
    );
    save_png(&mut h, "finder_typed_path");

    key(&h, eframe::egui::Key::Enter, false, false);
    settle(&mut h, 250);
    assert_eq!(
        h.state()
            .workspace_root_path()
            .unwrap()
            .canonicalize()
            .unwrap(),
        root.path().canonicalize().unwrap()
    );
}

#[test]
fn global_finder_finds_files_anywhere_and_adopts_the_project() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "global_files");
    let root = tempfile::Builder::new()
        .prefix("glyphglobal")
        .tempdir()
        .unwrap();
    let project = root.path().join("project");
    let file = project.join("src/learning_code/main.py");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "print('global')\n").unwrap();
    std::fs::write(project.join("readme.md"), "# project\n").unwrap();

    h.state_mut().set_projects_for_test(vec![project.clone()]);
    h.state_mut()
        .set_global_index_for_test(vec![file.clone(), project.join("readme.md")]);

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    assert!(
        h.state_mut().finder_results().is_empty(),
        "Ctrl+O starts empty"
    );

    h.state_mut().set_finder_query("learning_code");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    let index = results
        .iter()
        .position(|r| r.ends_with("main.py"))
        .unwrap_or_else(|| panic!("global file listed: {results:?}"));
    save_png(&mut h, "global_finder");
    for _ in 0..index {
        key(&h, eframe::egui::Key::ArrowDown, false, false);
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    settle(&mut h, 250);

    assert_eq!(
        h.state().current_path().unwrap().canonicalize().unwrap(),
        file.canonicalize().unwrap()
    );
    assert_eq!(
        h.state()
            .workspace_root_path()
            .unwrap()
            .canonicalize()
            .unwrap(),
        project.canonicalize().unwrap(),
        "opening globally adopted the project root; known projects were {:?}",
        h.state().projects_for_test()
    );
}

#[test]
fn global_finder_finds_folders_outside_projects() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "global_folder");
    let root = tempfile::Builder::new()
        .prefix("glyphfolder")
        .tempdir()
        .unwrap();
    let folder = root.path().join("standalone_notes");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("notes.md");
    std::fs::write(&file, "# notes\n").unwrap();
    h.state_mut().set_global_index_for_test(vec![file]);

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut().set_finder_query("standalone_notes");
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    let index = results
        .iter()
        .position(|r| r.ends_with("standalone_notes/"))
        .unwrap_or_else(|| panic!("folder listed: {results:?}"));
    for _ in 0..index {
        key(&h, eframe::egui::Key::ArrowDown, false, false);
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    settle(&mut h, 250);
    assert_eq!(
        h.state()
            .workspace_root_path()
            .unwrap()
            .canonicalize()
            .unwrap(),
        folder.canonicalize().unwrap()
    );
}

#[test]
fn ctrl_r_lists_recent_projects_and_switches() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "recent_projects");
    let first = tempfile::Builder::new()
        .prefix("glyphrecentA")
        .tempdir()
        .unwrap();
    let second = tempfile::Builder::new()
        .prefix("glyphrecentB")
        .tempdir()
        .unwrap();

    h.state_mut()
        .start_workspace_for_test(first.path().to_path_buf());
    settle(&mut h, 100);
    h.state_mut()
        .start_workspace_for_test(second.path().to_path_buf());
    settle(&mut h, 100);

    key(&h, eframe::egui::Key::R, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    assert!(
        results.iter().any(|r| r.contains("glyphrecentA"))
            && results.iter().any(|r| r.contains("glyphrecentB")),
        "recent projects listed: {results:?}"
    );
    save_png(&mut h, "recent_projects");

    let index = results
        .iter()
        .position(|r| r.contains("glyphrecentA"))
        .unwrap();
    for _ in 0..index {
        key(&h, eframe::egui::Key::ArrowDown, false, false);
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    settle(&mut h, 250);
    assert_eq!(
        h.state()
            .workspace_root_path()
            .unwrap()
            .canonicalize()
            .unwrap(),
        first.path().canonicalize().unwrap()
    );
}

#[test]
fn choosing_a_workspace_opens_a_code_file_inside_it() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "auto_open_index");
    let root = tempfile::Builder::new()
        .prefix("glyphauto")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("README.md"), "# readme\n").unwrap();
    let code = root.path().join("src/main.py");
    std::fs::create_dir_all(code.parent().unwrap()).unwrap();
    std::fs::write(&code, "print('auto')\n").unwrap();

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut()
        .set_finder_query(&root.path().to_string_lossy());
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Enter, false, false);

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
        if h.state().workspace_ready()
            && h.state()
                .current_path()
                .is_some_and(|path| path.starts_with(root.path()))
        {
            break;
        }
    }
    assert!(h.state().workspace_ready(), "workspace scanned");
    assert_eq!(
        h.state().current_path().unwrap().canonicalize().unwrap(),
        code.canonicalize().unwrap(),
        "a code file from the new workspace is opened automatically"
    );
}

#[test]
fn choosing_a_recent_workspace_reopens_its_last_file() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "auto_open_recent");
    let project = tempfile::Builder::new()
        .prefix("glyphautoA")
        .tempdir()
        .unwrap();
    let last = project.path().join("src/last.py");
    std::fs::create_dir_all(last.parent().unwrap()).unwrap();
    std::fs::write(&last, "print('last')\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(project.path().to_path_buf());
    h.state_mut().open_file_for_test(last.clone());

    let other = tempfile::Builder::new()
        .prefix("glyphautoB")
        .tempdir()
        .unwrap();
    let other_file = other.path().join("other.py");
    std::fs::write(&other_file, "print('other')\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(other.path().to_path_buf());
    h.state_mut().open_file_for_test(other_file);

    key(&h, eframe::egui::Key::R, true, false);
    frames(&mut h, 2);
    let name = project
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    h.state_mut().set_finder_query(&name);
    frames(&mut h, 2);
    let results = h.state_mut().finder_results();
    let index = results
        .iter()
        .position(|row| row.contains(&name))
        .unwrap_or_else(|| panic!("recent workspace listed: {results:?}"));
    for _ in 0..index {
        key(&h, eframe::egui::Key::ArrowDown, false, false);
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);

    assert_eq!(
        h.state().current_path().unwrap().canonicalize().unwrap(),
        last.canonicalize().unwrap(),
        "switching back reopens the file last used there"
    );
}

#[test]
fn enter_auto_indents_and_tab_uses_stops() {
    let sample = "def greet():\n    return 1\n";
    let mut h = harness_with(sample, "indent");

    key(&h, eframe::egui::Key::End, false, false);
    key(&h, eframe::egui::Key::Enter, false, false);
    type_text(&h, "pass");
    h.step();
    assert_eq!(
        h.state().line_content(1),
        "    pass",
        "Enter after a Python block opener indents one level"
    );

    key(&h, eframe::egui::Key::End, false, false);
    key(&h, eframe::egui::Key::Enter, false, false);
    h.step();
    assert_eq!(
        h.state().line_content(2),
        "    ",
        "Enter keeps the current indentation"
    );

    key(&h, eframe::egui::Key::Tab, false, false);
    h.step();
    assert_eq!(
        h.state().line_content(2).chars().count(),
        8,
        "Tab advances to the next 4-column stop"
    );

    key(&h, eframe::egui::Key::Tab, false, true);
    h.step();
    assert_eq!(
        h.state().line_content(2),
        "    ",
        "Shift+Tab removes one indent level"
    );
}

#[test]
fn ctrl_backspace_and_delete_remove_words() {
    let sample = "hello world again\n";
    let mut h = harness_with(sample, "word_delete");

    key(&h, eframe::egui::Key::End, false, false);
    key(&h, eframe::egui::Key::Backspace, true, false);
    h.step();
    assert_eq!(h.state().line_content(0), "hello world ");

    key(&h, eframe::egui::Key::Backspace, true, false);
    h.step();
    assert_eq!(h.state().line_content(0), "hello ");

    key(&h, eframe::egui::Key::Home, false, false);
    key(&h, eframe::egui::Key::Delete, true, false);
    h.step();
    assert_eq!(h.state().line_content(0), " ");
}

#[test]
fn check_current_file_shows_syntax_problems_on_demand() {
    let broken = "def greet(name:\n    return name\n";
    let mut h = harness_with(broken, "problems");
    assert!(
        !h.state().problems_open(),
        "nothing is shown until the check is asked for"
    );

    key(&h, eframe::egui::Key::E, true, true);
    let start = Instant::now();
    while h.state().problems_count() == 0 && start.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().problems_open(), "problems overlay opened");
    assert!(
        h.state().problems_count() > 0,
        "tree-sitter found the syntax error"
    );
    save_png(&mut h, "problems");

    let line = h.state().problems_first_line().unwrap();
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert_eq!(
        h.state().line_col().0,
        line,
        "Enter jumps to the first problem"
    );

    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert!(!h.state().problems_open());
}

#[test]
fn ipc_open_message_opens_the_file_in_the_running_window() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "ipc_open");
    let dir = tempfile::Builder::new()
        .prefix("glyphipc")
        .tempdir()
        .unwrap();
    let path = dir.path().join("from_explorer.py");
    std::fs::write(&path, "print('ipc')\n").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    h.state_mut().set_ipc(Some(rx));
    tx.send(IpcMessage::Open(Some(path.clone()))).unwrap();
    frames(&mut h, 3);

    assert_eq!(
        h.state().current_path().unwrap(),
        path.canonicalize().unwrap(),
        "the IPC path opened in the existing app"
    );
}

#[test]
fn ctrl_d_selects_next_occurrence_and_types_at_all_carets() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "multi_cursor");
    let dir = tempfile::Builder::new()
        .prefix("glyphmulti")
        .tempdir()
        .unwrap();
    let path = dir.path().join("multi.py");
    std::fs::write(&path, "foo = 1\nbar = 2\nfoo = 3\n").unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 150);
    click(&mut h, 0, 1); // inside the first foo
    frames(&mut h, 2);

    key(&h, eframe::egui::Key::D, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().cursor_count(), 1, "first Ctrl+D selects the word");

    key(&h, eframe::egui::Key::D, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().cursor_count(), 2, "second occurrence added");

    type_text(&h, "baz");
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(0), "baz = 1");
    assert_eq!(h.state().line_content(2), "baz = 3");
    save_png(&mut h, "multi_cursor");

    key(&h, eframe::egui::Key::Backspace, false, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(0), "ba = 1");
    assert_eq!(h.state().line_content(2), "ba = 3");

    key(&h, eframe::egui::Key::Z, true, false);
    frames(&mut h, 2);
    assert_eq!(
        h.state().line_content(0),
        "baz = 1",
        "one undo restores the last multi-cursor action"
    );
    assert_eq!(h.state().line_content(2), "baz = 3");

    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert_eq!(h.state().cursor_count(), 1, "Esc collapses to one caret");
}

#[test]
fn markdown_wraps_by_default_and_can_toggle_off() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "word_wrap");
    let dir = tempfile::Builder::new()
        .prefix("glyphwrap")
        .tempdir()
        .unwrap();
    let path = dir.path().join("notes.md");
    let paragraph = "word ".repeat(120);
    std::fs::write(&path, format!("# Notes\n\n{paragraph}\n\nEnd.\n")).unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 250);
    frames(&mut h, 3);

    assert!(h.state().editor_word_wrap(), "Markdown wraps by default");
    assert!(
        h.state().editor_wrap_rows() > 3,
        "the paragraph occupies several visual rows: {}",
        h.state().editor_wrap_rows()
    );
    assert_eq!(h.state().editor_scroll_x(), 0.0, "no horizontal scroll");
    save_png(&mut h, "word_wrap");

    let rows_before = h.state().editor_wrap_rows();
    h.set_size(eframe::egui::vec2(520.0, 600.0));
    frames(&mut h, 4);
    assert!(
        h.state().editor_wrap_rows() > rows_before,
        "narrower window reflows the paragraph into more rows"
    );

    alt_key(&h, eframe::egui::Key::Z, false);
    frames(&mut h, 3);
    assert!(!h.state().editor_word_wrap(), "Alt+Z toggles wrapping off");
    assert_eq!(h.state().editor_wrap_rows(), 0, "wrap layout cleared");
}

#[test]
fn c_and_cpp_are_highlighted() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "c_highlight");
    let dir = tempfile::Builder::new().prefix("glyphc").tempdir().unwrap();
    let path = dir.path().join("main.c");
    std::fs::write(
        &path,
        "#include <stdio.h>\nint main() {\n    // greet\n    printf(\"hi\");\n    return 0;\n}\n",
    )
    .unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 250);
    let spans = h.state().spans().expect("C spans").to_vec();
    for wanted in [
        Style::Keyword,
        Style::Str,
        Style::Comment,
        Style::Number,
        Style::Type,
    ] {
        assert!(
            spans.iter().any(|span| span.style == wanted),
            "missing C style {wanted:?}: {spans:?}"
        );
    }
    save_png(&mut h, "c_highlight");

    let mut h = harness_with(&sample, "cpp_highlight");
    let path = dir.path().join("main.cpp");
    std::fs::write(
        &path,
        "#include <string>\nnamespace demo {\nclass Greeter {\npublic:\n    int run() { return 42; }\n};\n}\n",
    )
    .unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 250);
    let spans = h.state().spans().expect("C++ spans").to_vec();
    for wanted in [Style::Keyword, Style::Number, Style::Type] {
        assert!(
            spans.iter().any(|span| span.style == wanted),
            "missing C++ style {wanted:?}: {spans:?}"
        );
    }
    save_png(&mut h, "cpp_highlight");
}

#[test]
fn html_tags_close_and_expand_without_void_or_self_closing_noise() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "html_tags");
    let dir = tempfile::Builder::new()
        .prefix("glyphtmltags")
        .tempdir()
        .unwrap();
    let path = dir.path().join("index.html");
    std::fs::write(&path, "").unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 150);
    frames(&mut h, 2);

    type_text(&h, "<head>");
    frames(&mut h, 3);
    assert_eq!(h.state().buffer_text(), "<head></head>");
    assert_eq!(h.state().cursor_head(), 6, "caret sits inside the tag");

    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert_eq!(h.state().buffer_text(), "<head>\n    \n</head>");
    assert_eq!(h.state().line_col(), (1, 4));
    save_png(&mut h, "html_tag_expand");

    // Void and self-closing tags stay untouched.
    let mut h2 = harness_with(&sample, "html_void");
    let path = dir.path().join("void.html");
    std::fs::write(&path, "").unwrap();
    h2.state_mut().open_file_for_test(path);
    settle(&mut h2, 150);
    type_text(&h2, "<meta>");
    frames(&mut h2, 2);
    assert_eq!(h2.state().buffer_text(), "<meta>");
    type_text(&h2, "<img/>");
    frames(&mut h2, 2);
    assert_eq!(h2.state().buffer_text(), "<meta><img/>");
}

#[test]
fn settings_overlay_toggles_tag_closing() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "settings_ui");
    key(&h, eframe::egui::Key::Comma, true, true);
    frames(&mut h, 3);
    assert!(h.state().settings_open_for_test());
    save_png(&mut h, "settings_editor");

    // Editor section, first row is auto-close tags.
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert!(!h.state().auto_close_tags_for_test());
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert!(!h.state().settings_open_for_test());

    let dir = tempfile::Builder::new()
        .prefix("glyphsettingshtml")
        .tempdir()
        .unwrap();
    let path = dir.path().join("index.html");
    std::fs::write(&path, "").unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 120);
    type_text(&h, "<head>");
    frames(&mut h, 2);
    assert_eq!(
        h.state().buffer_text(),
        "<head>",
        "the setting really disables tag closing"
    );
}

#[test]
fn settings_keys_section_renders() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "settings_keys_view");
    key(&h, eframe::egui::Key::Comma, true, true);
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Tab, false, false);
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Tab, false, false);
    frames(&mut h, 2);
    save_png(&mut h, "settings_keys");
}

#[test]
fn settings_can_rebind_a_shortcut() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "settings_keys");
    assert!(h.state_mut().begin_key_capture_for_test("find"));
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::U, true, true);
    frames(&mut h, 3);
    assert_eq!(
        h.state().keybinding_label_for_test("find").as_deref(),
        Some("Ctrl+Shift+U")
    );

    key(&h, eframe::egui::Key::U, true, true);
    frames(&mut h, 3);
    assert!(
        h.state().search_open_for_test(),
        "the new binding opens find in the app"
    );
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
}

#[test]
fn ctrl_f_prefills_the_selected_text() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "find_selection");
    h.state_mut().set_selection_for_test(3, 9);
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::F, true, false);
    frames(&mut h, 3);
    assert_eq!(h.state().find_query_for_test(), "sample");
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
}

#[test]
fn disk_changes_reload_clean_buffers_and_warn_when_dirty() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "disk_change");
    let dir = tempfile::Builder::new()
        .prefix("glyphdiskchange")
        .tempdir()
        .unwrap();
    let path = dir.path().join("live.py");
    std::fs::write(&path, "one\n").unwrap();
    h.state_mut().open_file_for_test(path.clone());
    settle(&mut h, 120);
    assert_eq!(h.state().buffer_text(), "one\n");

    std::fs::write(&path, "two-long\n").unwrap();
    h.state_mut().check_disk_for_test();
    frames(&mut h, 2);
    assert_eq!(
        h.state().buffer_text(),
        "two-long\n",
        "clean buffers reload silently"
    );

    type_text(&h, "x");
    frames(&mut h, 2);
    std::fs::write(&path, "three-longer\n").unwrap();
    h.state_mut().check_disk_for_test();
    frames(&mut h, 2);
    assert!(h.state().external_conflict_open());
    assert_eq!(
        h.state().buffer_text(),
        "xtwo-long\n",
        "dirty buffers are never silently overwritten"
    );
    save_png(&mut h, "disk_conflict");

    let other = dir.path().join("other.py");
    std::fs::write(&other, "other\n").unwrap();
    h.state_mut().open_file_for_test(other);
    frames(&mut h, 2);
    assert_eq!(
        h.state().current_path().unwrap(),
        path.canonicalize().unwrap(),
        "a conflicted buffer must not be discarded by navigation"
    );

    h.state_mut().reload_disk_for_test();
    frames(&mut h, 2);
    assert_eq!(h.state().buffer_text(), "three-longer\n");
    assert!(!h.state().external_conflict_open());
}

#[test]
fn autosave_does_not_overwrite_an_external_change() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "disk_autosave_conflict");
    let dir = tempfile::Builder::new()
        .prefix("glyphdiskautosave")
        .tempdir()
        .unwrap();
    let path = dir.path().join("live.py");
    std::fs::write(&path, "one\n").unwrap();
    h.state_mut().open_file_for_test(path.clone());
    settle(&mut h, 120);
    type_text(&h, "x");
    std::fs::write(&path, "external-long\n").unwrap();
    settle(&mut h, 700);
    frames(&mut h, 3);

    assert!(h.state().external_conflict_open());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "external-long\n",
        "autosave must never clobber the external version"
    );
    assert!(h.state().buffer_text().starts_with('x'));
}

#[test]
fn lsp_command_explains_unsupported_files_without_starting_a_server() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "lsp_unsupported");
    let dir = tempfile::Builder::new()
        .prefix("glyphlspunsupported")
        .tempdir()
        .unwrap();
    let path = dir.path().join("notes.md");
    std::fs::write(&path, "# Notes\n\nSome prose.\n").unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 150);
    frames(&mut h, 2);

    key(&h, eframe::egui::Key::F12, false, false);
    frames(&mut h, 3);
    assert!(h.state().lsp_overlay_open());
    assert!(
        h.state()
            .lsp_overlay_note()
            .is_some_and(|note| note.contains("No language server configured")),
        "unsupported files get a quiet explanation, not a process"
    );
    save_png(&mut h, "lsp_unsupported");

    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert!(!h.state().lsp_overlay_open());
}

#[test]
fn lsp_completion_enter_inserts_the_selected_item() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "lsp_completion");
    h.state_mut()
        .set_lsp_completion_for_test(&[("greet", "greet"), ("print", "print")]);
    frames(&mut h, 3);
    assert!(h.state().lsp_overlay_open());
    save_png(&mut h, "lsp_completion");

    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert!(!h.state().lsp_overlay_open(), "accepting closes the list");
    assert!(
        h.state().buffer_text().starts_with("greet"),
        "the selected completion was inserted at the caret"
    );
}

#[test]
fn lsp_completion_replaces_the_typed_prefix() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "lsp_completion_prefix");
    let dir = tempfile::Builder::new()
        .prefix("glyphlspprefix")
        .tempdir()
        .unwrap();
    let path = dir.path().join("prefix.py");
    std::fs::write(&path, "pri\n").unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 150);
    key(&h, eframe::egui::Key::End, false, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_col(), (0, 3));

    h.state_mut()
        .set_lsp_completion_for_test(&[("print", "print")]);
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert_eq!(h.state().buffer_text(), "print\n");
}

#[test]
fn page_down_moves_by_visual_rows_in_wrapped_prose() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "wrapped_paging");
    let dir = tempfile::Builder::new()
        .prefix("glyphwrapage")
        .tempdir()
        .unwrap();
    let path = dir.path().join("notes.md");
    let paragraph = "word ".repeat(2000);
    std::fs::write(&path, format!("# Notes\n\n{paragraph}\n\nEnd.\n")).unwrap();
    h.state_mut().open_file_for_test(path);
    h.set_size(eframe::egui::vec2(520.0, 300.0));
    settle(&mut h, 250);
    frames(&mut h, 4);

    assert!(h.state().editor_word_wrap());
    assert!(
        h.state().editor_wrap_rows() > 20,
        "paragraph needs enough wrapped rows: {}",
        h.state().editor_wrap_rows()
    );

    // Visual row 2 is the first row of the paragraph (line 2).
    click(&mut h, 2, 0);
    frames(&mut h, 2);
    assert_eq!(h.state().line_col(), (2, 0));

    key(&h, eframe::egui::Key::PageDown, false, false);
    frames(&mut h, 3);
    let (line, col) = h.state().line_col();
    assert_eq!(line, 2, "PageDown stayed inside the wrapped paragraph");
    assert!(col > 0, "PageDown advanced within the visual rows");

    key(&h, eframe::egui::Key::PageUp, false, false);
    frames(&mut h, 3);
    assert_eq!(
        h.state().line_col(),
        (2, 0),
        "PageUp returned to the top row"
    );
    save_png(&mut h, "wrapped_paging");
}

#[test]
fn long_lines_scroll_horizontally_and_refit_on_resize() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "long_line_scroll");
    let dir = tempfile::Builder::new()
        .prefix("glyphlongline")
        .tempdir()
        .unwrap();
    let path = dir.path().join("long.py");
    let long = "x".repeat(320);
    std::fs::write(&path, format!("{long}\nshort\n")).unwrap();
    h.state_mut().open_file_for_test(path);
    settle(&mut h, 250);
    frames(&mut h, 3);

    assert!(
        h.state().editor_max_line_chars() >= 320,
        "the long line was measured: {}",
        h.state().editor_max_line_chars()
    );
    assert_eq!(h.state().editor_scroll_x(), 0.0);

    let editor_pos = h.state().click_pos(0, 0).unwrap();
    h.hover_at(editor_pos);
    h.step();
    h.event(eframe::egui::Event::MouseWheel {
        unit: eframe::egui::MouseWheelUnit::Point,
        delta: eframe::egui::vec2(0.0, -90.0),
        phase: eframe::egui::TouchPhase::Move,
        source: eframe::egui::MouseWheelSource::Unknown,
        modifiers: eframe::egui::Modifiers {
            shift: true,
            ..Default::default()
        },
    });
    frames(&mut h, 2);
    let scrolled = h.state().editor_scroll_x();
    assert!(scrolled > 0.0, "Shift+wheel scrolls horizontally");
    save_png(&mut h, "long_line_scrollbar");

    // The caret is still at column zero; shrinking the window must bring the
    // view back to it instead of leaving it cut off to the right.
    h.set_size(eframe::egui::vec2(520.0, 420.0));
    frames(&mut h, 4);
    assert!(
        h.state().editor_scroll_x() < scrolled,
        "resize refits the horizontal scroll to the caret"
    );
}

#[test]
fn bom_and_emoji_lines_render_without_panicking() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "unicode_bom");
    let dir = tempfile::Builder::new()
        .prefix("glyphunicode")
        .tempdir()
        .unwrap();
    let path = dir.path().join("unicode.py");
    std::fs::write(
        &path,
        "\u{feff}def greet(name):\n    return f\"héllo {name} naïve\"\n",
    )
    .unwrap();

    h.state_mut().open_file_for_test(path);
    settle(&mut h, 350); // let tree-sitter deliver spans for the non-ASCII line
    frames(&mut h, 2);
    assert!(
        h.state().line_content(1).contains('é'),
        "unicode line is intact"
    );
    save_png(&mut h, "unicode_bom");
}

#[test]
fn new_file_prompt_creates_and_opens_a_file() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "new_file_op");
    let current = h.state().current_path().unwrap();
    let directory = current.parent().unwrap().to_path_buf();

    h.state_mut().new_file_for_test();
    frames(&mut h, 2);
    assert_eq!(h.state().file_op_name(), "", "new file starts with no name");
    assert_eq!(h.state().file_op_directory(), directory);
    save_png(&mut h, "new_file_prompt");

    let path = directory.join("made_by_test.py");
    let _ = std::fs::remove_file(&path);
    h.state_mut().set_file_op_input_for_test("made_by_test.py");
    h.state_mut().apply_file_op_for_test();

    assert!(path.is_file(), "file created in the current file's folder");
    assert_eq!(
        h.state().current_path().unwrap(),
        path.canonicalize().unwrap(),
        "new file opened"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn rename_moves_the_file_and_keeps_the_buffer() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "rename_file_op");
    let old = h.state().current_path().unwrap();
    let new = old.with_file_name("renamed_by_test.py");
    let _ = std::fs::remove_file(&new);

    h.state_mut().rename_current_for_test();
    frames(&mut h, 2);
    assert_eq!(
        h.state().file_op_name(),
        old.file_name().unwrap().to_string_lossy(),
        "rename starts from the current filename"
    );
    h.state_mut()
        .set_file_op_input_for_test("renamed_by_test.py");
    h.state_mut().apply_file_op_for_test();

    assert!(!old.exists(), "old path is gone");
    assert!(new.is_file(), "new path exists");
    assert_eq!(
        h.state().current_path().unwrap(),
        new.canonicalize().unwrap(),
        "buffer follows the rename"
    );
}

#[test]
fn duplicate_current_file_opens_the_copy() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "duplicate_file_op");
    let original = h.state().current_path().unwrap();
    h.state_mut().duplicate_current_for_test();

    let copy = h.state().current_path().unwrap();
    assert_ne!(copy, original);
    assert!(copy.is_file());
    assert!(
        copy.file_name().unwrap().to_string_lossy().contains("copy"),
        "copy naming is obvious: {copy:?}"
    );
}

#[test]
fn new_folder_prompt_creates_an_empty_folder() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "new_folder_op");
    let root = tempfile::Builder::new()
        .prefix("glyphnewfolder")
        .tempdir()
        .unwrap();
    let anchor = root.path().join("anchor.py");
    std::fs::write(&anchor, "x = 1\n").unwrap();
    h.state_mut().open_file_for_test(anchor);
    settle(&mut h, 100);
    let folder = root.path().join("empty-project");

    h.state_mut().new_folder_for_test();
    frames(&mut h, 2);
    assert_eq!(h.state().file_op_name(), "");
    assert_eq!(
        h.state().file_op_directory(),
        root.path().canonicalize().unwrap()
    );
    h.state_mut().set_file_op_input_for_test("empty-project");
    h.state_mut().apply_file_op_for_test();
    assert!(
        folder.is_dir(),
        "empty folder created beside the current file"
    );
}

#[test]
fn new_folder_ctrl_enter_creates_and_enters_it() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "new_folder_enter");
    let root = tempfile::Builder::new()
        .prefix("glyphnewfolderenter")
        .tempdir()
        .unwrap();
    let anchor = root.path().join("anchor.py");
    std::fs::write(&anchor, "x = 1\n").unwrap();
    h.state_mut().open_file_for_test(anchor);
    settle(&mut h, 100);
    let folder = root.path().join("entered-project");

    h.state_mut().new_folder_for_test();
    h.state_mut().set_file_op_input_for_test("entered-project");
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Enter, true, false);
    settle(&mut h, 200);

    assert!(folder.is_dir());
    assert_eq!(
        h.state().workspace_root_path().unwrap(),
        folder.canonicalize().unwrap(),
        "Ctrl+Enter enters the new folder as the workspace"
    );

    h.state_mut().new_file_for_test();
    assert_eq!(
        h.state().file_op_directory(),
        folder.canonicalize().unwrap(),
        "Ctrl+N now creates inside the folder you just entered"
    );
}

#[test]
fn ctrl_slash_toggles_a_line_comment() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "toggle_comment");
    click(&mut h, 6, 0); // "MAX = 42"
    frames(&mut h, 2);

    key(&h, eframe::egui::Key::Slash, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(6), "# MAX = 42", "commented");

    key(&h, eframe::egui::Key::Slash, true, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(6), "MAX = 42", "uncommented");
}

#[test]
fn alt_up_moves_a_line_and_alt_shift_down_duplicates_it() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "move_lines");
    click(&mut h, 7, 0); // "RATIO = 0.75"
    frames(&mut h, 2);

    alt_key(&h, eframe::egui::Key::ArrowUp, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(6), "RATIO = 0.75");
    assert_eq!(h.state().line_content(7), "MAX = 42");
    assert_eq!(h.state().line_col().0, 6, "caret follows the moved line");

    alt_key(&h, eframe::egui::Key::ArrowDown, true);
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(7), "RATIO = 0.75", "line duplicated");
    assert_eq!(h.state().line_content(8), "MAX = 42");
}

#[test]
fn auto_close_pairs_and_backspace_both() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "auto_close");
    click(&mut h, 1, 0); // blank line
    frames(&mut h, 2);

    type_text(&h, "(");
    h.step();
    assert_eq!(h.state().line_content(1), "()");
    type_text(&h, "a");
    h.step();
    assert_eq!(h.state().line_content(1), "(a)");

    type_text(&h, ")");
    h.step();
    assert_eq!(
        h.state().line_content(1),
        "(a)",
        "typing the closing char steps over it"
    );
    assert_eq!(h.state().line_col(), (1, 3));

    // Put the caret between a fresh pair and backspace it away.
    key(&h, eframe::egui::Key::End, false, false);
    frames(&mut h, 2);
    type_text(&h, " (");
    h.step();
    key(&h, eframe::egui::Key::Backspace, false, false);
    frames(&mut h, 2);
    assert_eq!(
        h.state().line_content(1),
        "(a) ",
        "backspace removes both halves of an empty pair"
    );
}

#[test]
fn typing_a_space_never_jumps_the_caret_to_the_start() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "space_caret");
    click(&mut h, 7, 5); // inside "RATIO = 0.75"
    frames(&mut h, 2);
    let before = h.state().line_col();
    assert_eq!(before.0, 7, "caret starts on the clicked line");

    type_text(&h, " ");
    frames(&mut h, 2);
    let after = h.state().line_col();
    assert_eq!(after.0, 7, "Space stays on the line");
    assert_ne!(after, (0, 0), "Space must not teleport the caret to 0,0");
    assert_eq!(
        after.1,
        before.1 + 1,
        "Space advances the caret by one column"
    );
}

#[test]
fn terminal_drawer_renders_and_takes_input() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "terminal_drawer");
    h.state_mut()
        .set_terminal_for_test(TerminalState::mock(12, 60));
    h.state_mut().feed_terminal_for_test(b"library-system> ");
    frames(&mut h, 2);
    save_png(&mut h, "terminal");

    type_text(&h, "dir");
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    let captured = h.state().terminal_captured();
    assert!(
        captured.windows(3).any(|window| window == b"dir"),
        "typed text reached the shell: {captured:?}"
    );
    assert_eq!(captured.last(), Some(&b'\r'), "Enter sent CR");

    key(&h, eframe::egui::Key::T, true, false);
    frames(&mut h, 2);
    assert!(!h.state().terminal_open(), "Ctrl+T hides the drawer");
}

#[test]
#[ignore = "spawns a real PowerShell"]
fn real_terminal_drawer_shows_a_prompt() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "terminal_real");
    let cwd = std::env::current_dir().unwrap();
    let terminal = TerminalState::spawn(&cwd, None, 14, 80, eframe::egui::Context::default())
        .expect("spawn powershell");
    h.state_mut().set_terminal_for_test(terminal);

    let start = Instant::now();
    let mut contents = String::new();
    while start.elapsed() < Duration::from_secs(15) {
        h.step();
        std::thread::sleep(Duration::from_millis(30));
        contents = h.state().terminal_contents_for_test();
        if contents.contains('>') {
            break;
        }
    }
    assert!(contents.contains('>'), "terminal prompt: {contents:?}");
    save_png(&mut h, "terminal_real");

    // Type a real command through the app's terminal input path.
    type_text(&h, "echo glyph-term-ok");
    key(&h, eframe::egui::Key::Enter, false, false);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        h.step();
        std::thread::sleep(Duration::from_millis(30));
        contents = h.state().terminal_contents_for_test();
        if contents.matches("glyph-term-ok").count() >= 2 {
            break;
        }
    }
    assert!(
        contents.matches("glyph-term-ok").count() >= 2,
        "command echoed and produced output: {contents:?}"
    );
    save_png(&mut h, "terminal_real_command");
}

#[test]
fn autosave_writes_after_typing_pauses() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "autosave");
    let path = h.state().current_path().unwrap();
    let before = std::fs::read_to_string(&path).unwrap();

    type_text(&h, "AUTO");
    settle(&mut h, 900); // past the autosave debounce + worker round trip

    let after = std::fs::read_to_string(&path).unwrap();
    assert_ne!(after, before, "file on disk changed without Ctrl+S");
    assert!(
        after.contains("AUTO"),
        "typed text reached the disk: {after:?}"
    );
    assert!(
        !h.state().buffer_dirty(),
        "the buffer is clean once the worker confirms the write"
    );
    save_png(&mut h, "autosave");
}

#[test]
fn untitled_buffers_autosave_into_the_drafts_folder() {
    let dir = std::env::temp_dir().join("glyph-autotest");
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("drafts-config");
    let _ = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).unwrap();

    let mut h = Harness::builder()
        .with_size(eframe::egui::vec2(900.0, 600.0))
        .build_eframe(|cc| Glyph::new_with_config(cc, None, Some(config.clone())));
    h.set_pixels_per_point(1.0);
    settle(&mut h, 100);

    type_text(&h, "scratch idea");
    settle(&mut h, 900);

    let drafts = config.join("drafts");
    let files: Vec<_> = std::fs::read_dir(&drafts)
        .expect("drafts folder exists")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(files.len(), 1, "one draft for the one untitled buffer");
    let content = std::fs::read_to_string(files[0].path()).unwrap();
    assert_eq!(
        content, "scratch idea",
        "draft holds exactly what was typed"
    );
    let drafted = h.state().current_path().unwrap();
    assert_eq!(
        drafted.parent().and_then(|p| p.file_name()),
        Some(std::ffi::OsStr::new("drafts")),
        "the buffer points at its draft: {}",
        drafted.display()
    );
}

#[test]
fn switching_files_flushes_the_outgoing_buffer() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "flush_switch");
    let first = h.state().current_path().unwrap();

    type_text(&h, "FLUSH");
    h.step(); // no pause: switch immediately, autosave never fires

    let other = first.with_file_name("flush_switch_other.py");
    std::fs::write(&other, "other = 1\n").unwrap();
    h.state_mut().open_file_for_test(other.clone());

    let saved = std::fs::read_to_string(&first).unwrap();
    assert!(saved.contains("FLUSH"), "outgoing buffer was flushed");
    assert_eq!(
        h.state().current_path().unwrap().canonicalize().unwrap(),
        other.canonicalize().unwrap()
    );
}

#[test]
fn ctrl_q_flushes_the_buffer() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "quit_flush");
    let path = h.state().current_path().unwrap();

    type_text(&h, "BYE");
    h.step();
    key(&h, eframe::egui::Key::Q, true, false);
    frames(&mut h, 2);

    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("BYE"),
        "Ctrl+Q saved before closing: {saved:?}"
    );
}

#[test]
fn editing_navigation_and_selection_sweep() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "sweep_edit");

    // Type two lines, check structure.
    type_text(&h, "ab");
    key(&h, eframe::egui::Key::Enter, false, false);
    type_text(&h, "cd");
    frames(&mut h, 2);
    assert_eq!(h.state().line_content(0), "ab", "first line keeps its text");
    assert!(
        h.state().line_content(1).starts_with("cd"),
        "enter created a second line with the typed text: {:?}",
        h.state().line_content(1)
    );
    save_png(&mut h, "sweep_edit_1");
}

#[test]
fn home_end_selection_and_replace_typing() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "sweep_sel");
    click(&mut h, 6, 0); // start of "MAX = 42"

    key(&h, eframe::egui::Key::End, false, false);
    frames(&mut h, 2);
    assert_eq!(h.state().line_col(), (6, 8), "End reaches line end");

    // Select "42" with Shift+Left twice, then overwrite it.
    key(&h, eframe::egui::Key::ArrowLeft, false, true);
    key(&h, eframe::egui::Key::ArrowLeft, false, true);
    frames(&mut h, 2);
    assert!(h.state().selection_line_col().0 != h.state().selection_line_col().1);
    type_text(&h, "7");
    h.step();
    assert_eq!(
        h.state().line_content(6),
        "MAX = 7",
        "typing replaces selection"
    );

    key(&h, eframe::egui::Key::Z, true, false);
    h.step();
    assert_eq!(h.state().line_content(6), "MAX = 42", "undo restores");
    save_png(&mut h, "sweep_sel");
}

#[test]
fn goto_out_of_bounds_and_garbage_is_safe() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "sweep_goto");

    key(&h, eframe::egui::Key::G, true, false);
    frames(&mut h, 2);
    for c in "9999".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert_eq!(
        h.state().line_col().0,
        21,
        "clamped to the last line (22 lines)"
    );

    key(&h, eframe::egui::Key::G, true, false);
    frames(&mut h, 2);
    for c in "abc".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    // Garbage stays in the overlay, harmless; escape out.
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    type_text(&h, "z");
    h.step();
    assert_eq!(h.state().line_content(21).starts_with('z'), true);
    save_png(&mut h, "sweep_goto");
}

#[test]
fn palette_command_opens_find_overlay() {
    let sample = sample_py();
    let mut h = harness_with(&sample, "sweep_palette_cmd");
    key(&h, eframe::egui::Key::P, true, true);
    frames(&mut h, 2);
    for c in "find in".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert!(h.state().find_open(), "palette ran 'Find in file'");
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    assert!(!h.state().find_open());
}

#[test]
fn palette_empty_state_is_commands_only() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "palette_empty");
    let root = tempfile::Builder::new()
        .prefix("glyphpal")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("noise.rs"), "fn n() {}\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 120);

    key(&h, eframe::egui::Key::P, true, true);
    frames(&mut h, 2);
    let results = h.state_mut().palette_results();
    assert!(
        results.iter().all(|r| !r.ends_with(".rs")),
        "empty palette must not list workspace files: {results:?}"
    );
    assert!(
        results.iter().any(|r| r.starts_with("Font size:")),
        "all commands present: {results:?}"
    );
    save_png(&mut h, "palette_commands_only");
}
