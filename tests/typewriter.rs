//! Integration tests for the optional typewriter mode: config defaults, visual
//! centering (including wrapped CJK and document start/end), free scrolling,
//! resize, mouse hit-testing, and leaving Preview untouched.

use crossterm::event::KeyModifiers;
use edamame::config::{Action, Config, Theme};
use edamame::document::Buffer;
use edamame::editor::{edit_ops, mouse_ops, EditorState, Mode};
use edamame::input::MouseAction;
use edamame::ui::table_view;
use edamame::ui::table_view::TableLayoutSnapshot;
use edamame::ui::{image_view, link_view};
use ratatui::layout::Rect;
use std::time::Instant;

fn theme() -> &'static Theme {
    Box::leak(Box::new(Theme::default()))
}

#[test]
fn typewriter_is_disabled_by_default_and_config_parses() {
    let config = Config::default();
    assert!(!config.editor.typewriter_mode);
    let parsed: Config = toml::from_str("[editor]\ntypewriter_mode = true\n").unwrap();
    assert!(parsed.editor.typewriter_mode);
    let st = EditorState::new(Buffer::from_str("hello\n"), theme());
    assert!(!st.typewriter_mode);
    assert_eq!(st.typewriter_padding(), 0);
}

#[test]
fn typewriter_only_applies_while_editing() {
    let mut st = EditorState::new(Buffer::from_str("hello\n"), theme());
    st.set_typewriter_mode(true);
    assert!(!st.typewriter_active(), "Preview stays normal");
    st.recenter_cursor(10, 20);
    assert_eq!(st.typewriter_top_padding, 0);
    assert_eq!(st.cursor_screen_row(20), 0);

    st.mode = Mode::Rendered;
    st.recenter_cursor(10, 20);
    assert!(st.typewriter_active());
    assert_eq!(st.cursor_screen_row(20), 5);
}

#[test]
fn typewriter_centers_start_end_and_grows_top_padding() {
    let mut st = EditorState::new(Buffer::from_str(""), theme());
    st.mode = Mode::Rendered;
    st.set_typewriter_mode(true);
    st.recenter_cursor(10, 20);
    assert_eq!(st.cursor_screen_row(20), 5);
    assert_eq!(st.buffer.contents(), "");

    let src: String = (0..40).map(|i| format!("line {i:02}\n")).collect();
    let mut st = EditorState::new(Buffer::from_str(&src), theme());
    st.mode = Mode::Rendered;
    st.set_typewriter_mode(true);
    st.cursor.move_doc_end(&st.buffer);
    st.update_cursor_block();
    st.recenter_cursor(10, 20);
    assert_eq!(st.cursor_screen_row(20), 5);
    assert_eq!(st.typewriter_top_padding, 0);
    assert!(st.scroll > 0);
}

#[test]
fn typewriter_free_wheel_scroll_survives_sync_until_edit() {
    let src: String = (0..30).map(|i| format!("line {i:02}\n")).collect();
    let mut st = EditorState::new(Buffer::from_str(&src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(20);
    st.set_typewriter_mode(true);
    st.update_cursor_block();
    st.recenter_cursor(10, 20);
    assert_eq!(st.typewriter_top_padding, 5);

    mouse_ops::scroll_by_mouse(&mut st, 3, 20);
    assert_eq!(st.typewriter_top_padding, 2);
    assert!(st.typewriter_manual_scroll);
    st.typewriter_sync(10, 20);
    assert_eq!(
        st.typewriter_top_padding, 2,
        "per-frame sync respects free scroll"
    );

    edit_ops::apply(&mut st, Action::MoveDown, 10, 20);
    assert_eq!(st.cursor_screen_row(20), 5, "editing re-centers");
    assert!(!st.typewriter_manual_scroll);
}

#[test]
fn typewriter_resize_restores_logical_padding_after_short_viewport() {
    let src: String = (0..60).map(|i| format!("line {i:02}\n")).collect();
    let mut st = EditorState::new(Buffer::from_str(&src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(20);
    st.set_typewriter_mode(true);
    st.update_cursor_block();
    st.recenter_cursor(18, 20);
    assert_eq!(st.typewriter_top_padding, 9);

    mouse_ops::scroll_by_mouse(&mut st, 3, 20);
    assert_eq!(st.typewriter_top_padding, 6);
    st.typewriter_sync(4, 20);
    assert_eq!(
        st.typewriter_padding(),
        3,
        "short viewport clamps painted padding"
    );
    assert!(st.cursor_screen_row(20) < 4);
    assert_eq!(st.doc_screen_row(3), Some(0));

    st.typewriter_sync(18, 20);
    assert_eq!(st.cursor_screen_row(20), 6);
    assert_eq!(st.typewriter_padding(), 6);
}

#[test]
fn typewriter_leaving_preview_does_not_leak_padding() {
    let src: String = (0..30).map(|i| format!("line {i:02}\n")).collect();
    let mut st = EditorState::new(Buffer::from_str(&src), theme());
    st.set_typewriter_mode(true);
    st.set_viewport_width(20);
    st.mode = Mode::Rendered;
    st.update_cursor_block();
    st.recenter_cursor(10, 20);
    assert_eq!(st.typewriter_top_padding, 5);

    edit_ops::apply(&mut st, Action::ExitToPreview, 10, 20);
    assert_eq!(st.mode, Mode::Preview);
    assert_eq!(st.typewriter_top_padding, 0);
    assert!(!st.typewriter_manual_scroll);
    assert_eq!(st.cursor_screen_row(20), 0);
}

#[test]
fn typewriter_mouse_click_uses_padded_screen_rows() {
    let mut st = EditorState::new(Buffer::from_str("hello\n"), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(20);
    st.set_typewriter_mode(true);
    st.recenter_cursor(10, 20);
    let mut drag = None;
    let click = MouseAction::Click {
        col: 0,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    mouse_ops::apply(&mut st, click, &mut drag, &[], 10, 20);
    assert_eq!(st.cursor.offset, 0);
    assert_eq!(st.typewriter_padding(), 5);
}

#[test]
fn typewriter_table_hit_testing_under_padding() {
    let src = "one\n\ntwo\n\nthree\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n";
    let (w, h) = (30, 20);
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(w);
    st.viewport_height = h;
    st.set_typewriter_mode(true);
    st.update_cursor_block();
    st.recenter_cursor(h, w);
    let pad = st.typewriter_padding();
    assert!(pad > 0);
    let area = Rect::new(0, pad as u16, w as u16, (h - pad) as u16);
    let snaps: Vec<TableLayoutSnapshot> = edamame::ui::table_view::build_snapshots(&st, area, true);
    assert_eq!(snaps.len(), 1);
    let snap = &snaps[0];
    let top = snap.top_border_row.unwrap();
    let col = snap.col_ranges[0].start + (snap.col_ranges[0].end - snap.col_ranges[0].start) / 2;
    let row = pad as u16 + top;
    let table_byte = src.find("| a |").unwrap();
    let mut target = None;
    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col,
            row,
            modifiers: KeyModifiers::NONE,
        },
        &mut target,
        &snaps,
        h,
        w,
    );
    assert_eq!(st.buffer.rope().char_to_byte(st.cursor.offset), table_byte);
}

#[test]
fn typewriter_link_hit_testing_and_click_use_padded_row() {
    let src = "See [docs](other.md) after\n";
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(40);
    st.set_typewriter_mode(true);
    st.update_cursor_block();
    st.recenter_cursor(10, 40);
    let pad = st.typewriter_padding();
    assert!(pad > 0);

    let area = Rect::new(0, 0, 40, 10);
    let snaps = link_view::build_snapshots(&st, area, 0);
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].rect.y, pad as u16);

    let mut drag = None;
    let click = MouseAction::Click {
        col: snaps[0].rect.x + 1,
        row: snaps[0].rect.y,
        modifiers: KeyModifiers::CONTROL,
    };
    mouse_ops::apply(&mut st, click, &mut drag, &[], 10, 40);
    assert!(
        st.pending_link_follow.is_some(),
        "ctrl-click on the padded link row follows the link"
    );
}

#[test]
fn typewriter_image_snapshot_and_click_use_padding() {
    let src = "![alt](local.png)\n";
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(40);
    st.set_typewriter_mode(true);
    st.cursor.offset = 0;
    st.update_cursor_block();
    st.cursor_block_entered_at = Some(Instant::now());
    st.cursor_reveal_latched = false;
    assert!(!st.cursor_block_revealed());
    st.recenter_cursor(10, 40);
    let pad = st.typewriter_padding();
    assert_eq!(pad, 5);

    let area = Rect::new(0, 0, 40, 10);
    let snaps = image_view::build_snapshots(&st, area, 0);
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].rect.y, pad as u16);

    let mut drag = None;
    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col: 2,
            row: 0,
            modifiers: KeyModifiers::NONE,
        },
        &mut drag,
        &[],
        10,
        40,
    );
    assert_eq!(
        st.cursor.offset, 0,
        "click in virtual top padding is ignored"
    );

    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col: 2,
            row: pad as u16,
            modifiers: KeyModifiers::NONE,
        },
        &mut drag,
        &[],
        10,
        40,
    );
    assert_eq!(
        st.cursor.offset,
        src.trim_end_matches('\n').chars().count(),
        "click on the image at its padded screen row selects the image block"
    );
}

#[test]
fn typewriter_preview_keeps_upstream_geometry() {
    let src = "See [docs](other.md) after\n\n![alt](local.png)\n";
    let mut off = EditorState::new(Buffer::from_str(src), theme());
    let mut on = EditorState::new(Buffer::from_str(src), theme());
    off.mode = Mode::Preview;
    on.mode = Mode::Preview;
    on.set_typewriter_mode(true);
    on.recenter_cursor(10, 40);
    assert!(!on.typewriter_active());
    assert_eq!(on.typewriter_padding(), 0);
    assert_eq!(on.cursor_screen_row(40), off.cursor_screen_row(40));

    let area = Rect::new(0, 0, 40, 10);
    let links_off = link_view::build_snapshots(&off, area, 0);
    let links_on = link_view::build_snapshots(&on, area, 0);
    assert_eq!(
        links_on
            .iter()
            .map(|s| (s.rect, s.url.clone()))
            .collect::<Vec<_>>(),
        links_off
            .iter()
            .map(|s| (s.rect, s.url.clone()))
            .collect::<Vec<_>>(),
    );
    let images_off = image_view::build_snapshots(&off, area, 0);
    let images_on = image_view::build_snapshots(&on, area, 0);
    assert_eq!(
        images_on.iter().map(|s| s.rect).collect::<Vec<_>>(),
        images_off.iter().map(|s| s.rect).collect::<Vec<_>>(),
    );
}

#[test]
fn typewriter_mouse_table_delete_keeps_view_under_pointer() {
    let (w, h) = (30, 20);
    let src = "intro\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |\n| 7 | 8 |\n| 9 | 10 |\n| 11 | 12 |\n| 13 | 14 |\n\noutro\n";
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(w);
    st.viewport_height = h;
    st.set_typewriter_mode(true);
    let table_byte = src.find("| a |").unwrap();
    st.cursor.offset = st.buffer.rope().byte_to_char(table_byte);
    st.update_cursor_block();
    st.recenter_cursor(h, w);

    let pad = st.typewriter_padding();
    let area = Rect::new(0, pad as u16, w as u16, (h - pad) as u16);
    let snaps: Vec<TableLayoutSnapshot> = table_view::build_snapshots(&st, area, true);
    let snap = &snaps[0];
    let del_col = snap.delete_row_handle_col.expect("delete handle col");
    let y = snap.row_ranges[1].start;
    let before_offset = st.typewriter_view_offset();
    let before_top = snap.top_border_row.unwrap();

    let mut target = None;
    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col: del_col,
            row: pad as u16 + y as u16,
            modifiers: KeyModifiers::NONE,
        },
        &mut target,
        &snaps,
        h,
        w,
    );

    assert!(!st.buffer.contents().contains("| 3 | 4 |"), "row deleted");
    assert_eq!(
        st.typewriter_view_offset(),
        before_offset,
        "mouse table delete must not move the view under the pointer"
    );
    let after = table_view::build_snapshots(&st, area, true);
    assert_eq!(
        after[0].top_border_row.unwrap(),
        before_top,
        "table stays on the same screen row after delete"
    );
}
