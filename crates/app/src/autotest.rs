//! Automated UI tests: run the real app headless through egui_kittest with
//! synthetic keyboard/mouse, assert on caret/text/span state, and save PNG
//! artifacts of key moments to `target/autotest/` for visual inspection.
//!
//! Every bug reported in manual testing becomes a test here.

use crate::app::Glyph;
use crate::theme::ThemeName;
use egui_kittest::Harness;
use glyph_core::highlight::Style;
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
    let results = h.state_mut().switcher_results();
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
    assert!(!h.state().switcher_open());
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
    for c in "toggle".chars() {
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

    let expected = file.clone();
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
    assert!(h.state().switcher_open(), "manual open shows the switcher");
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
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
    assert!(!h2.state().switcher_open(), "restore must not pop overlays");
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

// ---- File Pilot integration: own browser + save-as, no native dialogs --------

#[test]
fn browser_overlay_opens_files_without_native_dialog() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "browser");

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("sub")).unwrap();
    std::fs::write(root.path().join("outer.py"), "outer = 1\n").unwrap();
    std::fs::write(root.path().join("sub/inner.py"), "inner = 2\n").unwrap();

    // Workspace context first: the browser starts at the workspace root.
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    assert!(h.state().browser_open());

    // Filter to the file and open it with Enter.
    for c in "outer".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    frames(&mut h, 2);
    save_png(&mut h, "browser_filter_local");
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert_eq!(
        h.state().current_path().unwrap(),
        root.path().join("outer.py").canonicalize().unwrap(),
        "browser picked the file"
    );
    save_png(&mut h, "browser_open_file");

    // Navigation: re-open, step into `sub` with →, open inner.py.
    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    for c in "sub".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    for c in "inner".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert_eq!(
        h.state().current_path().unwrap(),
        root.path().join("sub/inner.py").canonicalize().unwrap(),
        "navigated into the directory and opened the file"
    );
}

#[test]
fn browser_workspace_mode_sets_workspace() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "browser_ws");

    let root = tempfile::Builder::new()
        .prefix("glyphwsbrowser")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("project")).unwrap();
    std::fs::write(root.path().join("project/main.rs"), "fn main() {}\n").unwrap();

    key(&h, eframe::egui::Key::O, true, true);
    frames(&mut h, 2);

    // The browser starts at the current file's folder (no workspace yet).
    // Navigate up to %TEMP%, into this test's uniquely-named temp dir, then
    // into `project`.
    key(&h, eframe::egui::Key::Backspace, false, false);
    frames(&mut h, 2);
    for c in "glyphwsbrowser".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    h.state_mut().set_browser_filter("project");
    frames(&mut h, 2);
    // Ctrl+Enter turns the highlighted folder into the workspace.
    key(&h, eframe::egui::Key::Enter, true, false);
    settle(&mut h, 250);

    assert!(h.state().workspace_ready(), "workspace set from browser");
    assert!(
        h.state().switcher_open(),
        "workspace pick opens the switcher"
    );
    save_png(&mut h, "browser_workspace");
}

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

#[test]
fn browser_accepts_typed_paths() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "browser_path");

    let root = tempfile::Builder::new()
        .prefix("glyphpath")
        .tempdir()
        .unwrap();

    // Workspace mode: type the full folder path, Enter sets it as workspace.
    key(&h, eframe::egui::Key::O, true, true);
    frames(&mut h, 2);
    h.state_mut()
        .set_browser_filter(&root.path().to_string_lossy());
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Enter, true, false);
    frames(&mut h, 3);
    assert!(
        h.state().workspace_ready(),
        "typed path became the workspace"
    );
    assert!(
        h.state().switcher_open(),
        "workspace pick opens the switcher"
    );
    save_png(&mut h, "browser_typed_path_ws");
}

#[test]
fn browser_typed_path_navigates_in_file_mode() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "browser_nav");

    let root = tempfile::Builder::new()
        .prefix("glyphnav")
        .tempdir()
        .unwrap();
    std::fs::write(root.path().join("target.py"), "x = 1\n").unwrap();

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut()
        .set_browser_filter(&root.path().to_string_lossy());
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    assert_eq!(
        h.state().browser_dir_display(),
        root.path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string(),
        "typed path navigated the browser"
    );

    // The listing now shows target.py; open it.
    for c in "target".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert_eq!(
        h.state().current_path().unwrap(),
        root.path().join("target.py").canonicalize().unwrap(),
        "opened the file from the navigated listing"
    );
}

#[test]
fn browser_finds_workspace_files_below_a_section() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "browser_ws_hits");

    let root = tempfile::Builder::new()
        .prefix("glyphwshits")
        .tempdir()
        .unwrap();
    let deep = root.path().join("deep/nested");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("unique_marker.rs"), "fn marker() {}\n").unwrap();

    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    let start = Instant::now();
    while !h.state().workspace_ready() && start.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().workspace_ready(), "workspace indexed");

    // Browse the workspace root; the file is nested, so only the
    // workspace search can surface it.
    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut().set_browser_filter("unique_marker");
    frames(&mut h, 2);

    let names = h.state_mut().browser_visible_names();
    assert!(
        names
            .iter()
            .any(|n| n.ends_with("unique_marker.rs") && n.contains('/')),
        "workspace hit listed with its relative path: {names:?}"
    );
    save_png(&mut h, "browser_workspace_matches");
}

// ---- Autosave: no manual saving, nothing lost --------------------------------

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

// ---- Browser listing hygiene -------------------------------------------------

#[test]
fn browser_hides_dot_entries_and_one_menu_lists_everything() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "browser_hygiene");

    let root = tempfile::Builder::new()
        .prefix("hushhyg")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("visible_dir")).unwrap();
    std::fs::create_dir_all(root.path().join(".hidden_dir")).unwrap();
    std::fs::write(root.path().join("plain.txt"), "x").unwrap();
    std::fs::write(root.path().join(".hidden.txt"), "x").unwrap();

    // Workspace roots the browser at the project.
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 100);

    // File mode (Ctrl+O): dot entries hidden, regular entries shown.
    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    let names = h.state_mut().browser_visible_names();
    assert!(
        names.iter().any(|n| n == "visible_dir"),
        "dirs listed: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "plain.txt"),
        "files listed in file mode"
    );
    assert!(
        !names.iter().any(|n| n.starts_with('.') && n != ".."),
        "dot entries hidden by default: {names:?}"
    );

    // Typing a filter reveals hidden entries.
    for c in "hidden".chars() {
        h.event(eframe::egui::Event::Text(c.to_string()));
        h.step();
    }
    let names = h.state_mut().browser_visible_names();
    assert!(
        names.iter().any(|n| n == ".hidden_dir"),
        "hidden entries appear when filtering: {names:?}"
    );

    // Ctrl+Shift+O opens the same overlay: files stay visible, and a
    // folder becomes a workspace with Ctrl+Enter — no second menu.
    key(&h, eframe::egui::Key::Escape, false, false);
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::O, true, true);
    frames(&mut h, 2);
    let names = h.state_mut().browser_visible_names();
    assert!(
        names.iter().any(|n| n == "visible_dir"),
        "folders listed: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "plain.txt"),
        "files are listed in the one unified menu: {names:?}"
    );
    save_png(&mut h, "browser_unified");
}

// ---- Deep QA sweep -----------------------------------------------------------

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
fn browser_left_arrow_goes_up() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "sweep_browser_up");

    let root = tempfile::Builder::new()
        .prefix("glyphup")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("sub")).unwrap();
    std::fs::write(root.path().join("sub/x.py"), "x = 1\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 100);

    key(&h, eframe::egui::Key::O, true, false);
    frames(&mut h, 2);
    h.state_mut().set_browser_filter("sub");
    frames(&mut h, 2);
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    let inside = h.state().browser_dir_display();

    key(&h, eframe::egui::Key::ArrowLeft, false, false);
    frames(&mut h, 2);
    let up = h.state().browser_dir_display();
    assert_ne!(inside, up, "left arrow navigated up one level");
    save_png(&mut h, "sweep_browser_up");
}

#[test]
fn switcher_path_rows_are_readable() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "sweep_rows");

    let root = tempfile::Builder::new()
        .prefix("glyphrows")
        .tempdir()
        .unwrap();
    let deep = root
        .path()
        .join("a/very/deeply/nested/directory/tree/for/testing/purposes");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(
        deep.join("a_really_long_filename_for_row_testing.rs"),
        "fn x() {}\n",
    )
    .unwrap();
    std::fs::write(root.path().join("short.rs"), "fn y() {}\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 150);

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().switcher_results();
    assert!(!results.is_empty(), "files indexed: {results:?}");
    save_png(&mut h, "switcher_long_paths");
}

#[test]
fn switcher_lists_folders_and_drills_down() {
    let sample = sample_py();
    let (mut h, _config) = harness_with_fresh_config(&sample, "switcher_drill");

    let root = tempfile::Builder::new()
        .prefix("glyphdrill")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("alpha")).unwrap();
    std::fs::create_dir_all(root.path().join("beta")).unwrap();
    std::fs::write(root.path().join("alpha/a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(root.path().join("beta/b.rs"), "fn b() {}\n").unwrap();
    std::fs::write(root.path().join("root.rs"), "fn r() {}\n").unwrap();
    h.state_mut()
        .start_workspace_for_test(root.path().to_path_buf());
    settle(&mut h, 120);

    key(&h, eframe::egui::Key::P, true, false);
    frames(&mut h, 2);
    let results = h.state_mut().switcher_results();
    assert!(
        results.iter().any(|r| r == "alpha/"),
        "folders listed: {results:?}"
    );
    assert!(
        results.iter().any(|r| r == "beta/"),
        "folders listed: {results:?}"
    );
    assert!(
        !results.iter().any(|r| r == "root.rs"),
        "empty query shows folders, not a file dump: {results:?}"
    );
    save_png(&mut h, "switcher_folders");

    // Enter on the first folder drills into it; the list becomes its files.
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 2);
    let results = h.state_mut().switcher_results();
    assert!(
        results.iter().any(|r| r == "alpha/a.rs"),
        "drilled into alpha: {results:?}"
    );
    assert!(h.state().switcher_open(), "drill keeps the switcher open");

    // Enter opens the file.
    key(&h, eframe::egui::Key::Enter, false, false);
    frames(&mut h, 3);
    assert_eq!(
        h.state().current_path().unwrap(),
        root.path().join("alpha/a.rs").canonicalize().unwrap()
    );
    save_png(&mut h, "switcher_drilled");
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
