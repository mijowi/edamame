//! Regression tests for mouse hit-testing and clicks under typewriter top padding:
//! focusing an unfocused table via a handle must keep the table under the pointer,
//! and a footnote back-link glyph must resolve at its padded screen row.  With
//! typewriter mode off both paths must retain upstream behavior.

use crossterm::event::KeyModifiers;
use edamame::config::Theme;
use edamame::document::Buffer;
use edamame::editor::link::LinkTarget;
use edamame::editor::{mouse_ops, EditorState, Mode};
use edamame::input::MouseAction;
use edamame::ui::table_view::{self, TableLayoutSnapshot};
use ratatui::layout::Rect;

fn theme() -> &'static Theme {
    Box::leak(Box::new(Theme::default()))
}

fn click(col: u16, row: u16) -> MouseAction {
    MouseAction::Click {
        col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn setup(src: &str, cursor_byte: usize, w: usize, h: usize, typewriter: bool) -> EditorState {
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(w);
    st.viewport_height = h;
    if typewriter {
        st.set_typewriter_mode(true);
    }
    st.cursor.offset = st.buffer.rope().byte_to_char(cursor_byte);
    st.update_cursor_block();
    if typewriter {
        st.recenter_cursor(h, w);
    }
    st
}

fn snap_at(st: &EditorState, w: usize, h: usize) -> Vec<TableLayoutSnapshot> {
    let pad = st.typewriter_padding();
    let area = Rect::new(0, pad as u16, w as u16, (h.saturating_sub(pad)) as u16);
    table_view::build_snapshots(st, area, true)
}

const SRC: &str = "one\n\ntwo\n\nthree\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n";

#[test]
fn typewriter_focus_handle_keeps_table_under_pointer() {
    let table_byte = SRC.find("| a |").unwrap();
    let (w, h) = (30, 20);
    let mut st = setup(SRC, 0, w, h, true);
    let pad_before = st.typewriter_padding();
    assert!(pad_before > 0, "fixture must have virtual top padding");
    let snaps = snap_at(&st, w, h);
    assert_eq!(snaps.len(), 1);
    let snap = &snaps[0];
    let top = snap.top_border_row.unwrap();
    let col = snap.col_ranges[0].start + (snap.col_ranges[0].end - snap.col_ranges[0].start) / 2;
    let row = pad_before as u16 + top;
    let mut target = None;
    mouse_ops::apply(&mut st, click(col, row), &mut target, &snaps, h, w);
    assert_eq!(
        st.buffer.rope().char_to_byte(st.cursor.offset),
        table_byte,
        "clicking the handle focuses the table"
    );
    let after = snap_at(&st, w, h);
    let new_top = after[0].top_border_row.unwrap();
    assert_eq!(
        st.typewriter_padding() as u16 + new_top,
        row,
        "the table handle should stay under the pointer after the focusing click"
    );
}

#[test]
fn typewriter_footnote_backlink_glyph_click_and_hover_with_padding() {
    let src = "First line.\n\nBody[^1] more.\n\n[^1]: the note.\n";
    let width = 40;
    let (mut st, row, glyph_col, pad) = footnote_fixture(src, width, true);
    let screen_row = pad as u16 + row as u16;
    assert!(
        mouse_ops::hit_test_clickable_non_link(&st, glyph_col, screen_row, width, &[]),
        "the padded back-link glyph should show the hand pointer"
    );
    let mut drag = None;
    mouse_ops::apply(
        &mut st,
        click(glyph_col, screen_row),
        &mut drag,
        &[],
        30,
        width,
    );
    assert_eq!(
        st.pending_link_follow,
        Some(LinkTarget::FootnoteBack("1".into())),
        "a click on the padded back-link glyph should follow"
    );
}

#[test]
fn table_focus_handle_preserves_upstream_behavior_without_typewriter() {
    let table_byte = SRC.find("| a |").unwrap();
    let (w, h) = (30, 20);
    let mut st = setup(SRC, 0, w, h, false);
    assert_eq!(st.typewriter_padding(), 0);
    let snaps = snap_at(&st, w, h);
    assert_eq!(snaps.len(), 1);
    let snap = &snaps[0];
    let top = snap.top_border_row.unwrap();
    let col = snap.col_ranges[0].start + (snap.col_ranges[0].end - snap.col_ranges[0].start) / 2;
    let mut target = None;
    mouse_ops::apply(&mut st, click(col, top), &mut target, &snaps, h, w);
    assert_eq!(
        st.buffer.rope().char_to_byte(st.cursor.offset),
        table_byte,
        "clicking the handle focuses the table"
    );
    assert_eq!(st.scroll, 0, "visible table focus does not scroll upstream");
    assert_eq!(st.typewriter_padding(), 0);
    assert!(
        target.is_none(),
        "focus consumes the click before arming drag"
    );
    let after = snap_at(&st, w, h);
    assert_eq!(
        after[0].top_border_row.unwrap(),
        top,
        "the table stays on the same screen row without typewriter"
    );
}

#[test]
fn footnote_backlink_glyph_click_and_hover_without_typewriter() {
    let src = "First line.\n\nBody[^1] more.\n\n[^1]: the note.\n";
    let width = 40;
    let (mut st, row, glyph_col, pad) = footnote_fixture(src, width, false);
    assert_eq!(pad, 0);
    let screen_row = row as u16;
    assert!(
        mouse_ops::hit_test_clickable_non_link(&st, glyph_col, screen_row, width, &[]),
        "the unpadded back-link glyph should show the hand pointer"
    );
    let mut drag = None;
    mouse_ops::apply(
        &mut st,
        click(glyph_col, screen_row),
        &mut drag,
        &[],
        30,
        width,
    );
    assert_eq!(
        st.pending_link_follow,
        Some(LinkTarget::FootnoteBack("1".into())),
        "a click on the unpadded back-link glyph should follow"
    );
}

fn footnote_fixture(src: &str, width: usize, typewriter: bool) -> (EditorState, usize, u16, usize) {
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(width);
    st.viewport_height = 30;
    if typewriter {
        st.set_typewriter_mode(true);
    }
    st.cursor.offset = 0;
    st.update_cursor_block();
    if typewriter {
        st.recenter_cursor(30, width);
    }
    let pad = st.typewriter_padding();
    if typewriter {
        assert!(pad > 0, "fixture must have virtual top padding");
    }
    let row = st
        .parsed
        .lines
        .iter()
        .position(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .contains("the note.")
        })
        .expect("definition row");
    let def_line: String = st.parsed.lines[row]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(def_line.ends_with('↩'), "got: {def_line:?}");
    let glyph_col = (def_line.chars().count() - 1) as u16;
    (st, row, glyph_col, pad)
}
