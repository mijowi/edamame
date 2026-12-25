//! Regression tests for typewriter free-scroll and scrollbar geometry.

use crossterm::event::KeyModifiers;
use edamame::config::Theme;
use edamame::document::Buffer;
use edamame::editor::{mouse_ops, EditorState, Mode};
use edamame::input::MouseAction;
use edamame::ui::editor_view::layout_doc_with_scrollbar;
use edamame::ui::{thumb_range, ScrollbarMetrics};
use ratatui::layout::Rect;

fn theme() -> &'static Theme {
    Box::leak(Box::new(Theme::default()))
}

fn long_doc(n: usize) -> String {
    (0..n).map(|i| format!("line {i:02}\n")).collect()
}

fn rendered_state(src: &str, w: usize) -> EditorState {
    let mut st = EditorState::new(Buffer::from_str(src), theme());
    st.mode = Mode::Rendered;
    st.set_viewport_width(w);
    st.set_reflow(false);
    st.set_typewriter_mode(true);
    st.update_cursor_block();
    st
}

#[test]
fn tw1_wheel_up_after_click_does_not_reverse() {
    let mut st = rendered_state(&long_doc(30), 20);
    st.recenter_cursor(10, 20);
    assert_eq!(st.typewriter_view_offset(), -5);
    let mut drag = None;
    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col: 0,
            row: 7,
            modifiers: KeyModifiers::NONE,
        },
        &mut drag,
        &[],
        10,
        20,
    );
    assert_eq!(st.typewriter_view_offset(), -5);
    assert!(st.typewriter_manual_scroll);
    mouse_ops::apply(&mut st, MouseAction::Scroll(-1), &mut drag, &[], 10, 20);
    assert_eq!(
        st.typewriter_view_offset(),
        -6,
        "one-row wheel up moves one row up"
    );
    assert!(st.typewriter_scroll_by(-1, 10, 20));
    assert_eq!(st.typewriter_view_offset(), -7);
    // Wheel down by two moves at most two rows.
    mouse_ops::apply(&mut st, MouseAction::Scroll(2), &mut drag, &[], 10, 20);
    assert_eq!(st.typewriter_view_offset(), -5);
}

#[test]
fn tw1_alt_keyboard_scrollup_does_not_reverse() {
    let mut st = rendered_state(&long_doc(30), 20);
    st.recenter_cursor(10, 20);
    let mut drag = None;
    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col: 0,
            row: 7,
            modifiers: KeyModifiers::NONE,
        },
        &mut drag,
        &[],
        10,
        20,
    );
    assert!(st.typewriter_scroll_by(-1, 10, 20));
    assert_eq!(st.typewriter_view_offset(), -6);
}

#[test]
fn tw3_short_doc_scrollbar_accounts_for_typewriter_padding() {
    let mut st = rendered_state(&long_doc(8), 20);
    st.recenter_cursor(10, 20);
    let total = st.total_visual_rows_for_mode(20);
    let pad = st.typewriter_padding();
    let virtual_total = st.typewriter_scrollbar_total(10, 20);
    let (_, bar) = layout_doc_with_scrollbar(Rect::new(0, 0, 20, 10), false, 0, |w| {
        st.typewriter_scrollbar_total(10, w as usize)
    });
    assert!(total <= 10, "base rows fit");
    assert!(virtual_total > 10, "virtual space overflows the viewport");
    assert!(
        bar.is_some(),
        "virtual padding overflow must show a scrollbar"
    );
    assert!(
        total - 1 + pad >= 10,
        "bottom document rows are clipped off-screen"
    );
}

#[test]
fn tw4_thumb_click_at_centered_eof_does_not_jump() {
    let mut st = rendered_state(&long_doc(40), 20);
    st.cursor.move_doc_end(&st.buffer);
    st.update_cursor_block();
    st.recenter_cursor(10, 20);
    let visible = 10usize;
    let total_rows = st.typewriter_scrollbar_total(visible, 20);
    let position_rows = st.typewriter_scrollbar_position(visible, 20);
    let max_scroll = total_rows.saturating_sub(visible);
    let metrics_position = position_rows.min(max_scroll);
    let scroll_before = st.scroll;
    assert_eq!(st.cursor_screen_row(20), 5);

    mouse_ops::set_scroll_absolute(&mut st, metrics_position, 20, visible);
    assert_eq!(
        st.scroll, scroll_before,
        "clicking the thumb's painted row must not move the view"
    );
    assert_eq!(st.cursor_screen_row(20), 5, "cursor stays centered");
}

fn published_metrics(st: &EditorState, visible: usize, width: usize) -> (usize, usize) {
    let total = st.typewriter_scrollbar_total(visible, width);
    let max_scroll = total.saturating_sub(visible);
    let position = st
        .typewriter_scrollbar_position(visible, width)
        .min(max_scroll);
    (total, position)
}

#[test]
fn short_doc_scrollbar_tracks_free_scroll_to_last_row() {
    let mut st = rendered_state(&long_doc(9), 20);
    st.recenter_cursor(10, 20);
    let rows = st.total_visual_rows_for_mode(20);
    assert_eq!(rows, 10);
    let mut previous = published_metrics(&st, 10, 20).1;
    for _ in 0..(rows + 4) {
        st.typewriter_scroll_by(1, 10, 20);
        let (total, position) = published_metrics(&st, 10, 20);
        assert_eq!(
            position,
            previous + 1,
            "thumb stopped before the view: offset={}, total={total}",
            st.typewriter_view_offset()
        );
        previous = position;
    }
    let bottom = st.typewriter_view_offset();
    mouse_ops::set_scroll_absolute(&mut st, previous, 20, 10);
    assert_eq!(
        st.typewriter_view_offset(),
        bottom,
        "bottom thumb click must not jump"
    );
    mouse_ops::set_scroll_absolute(&mut st, 0, 20, 10);
    assert_eq!(
        st.typewriter_view_offset(),
        -5,
        "top thumb maps to centered top"
    );
    st.set_typewriter_mode(false);
    assert_eq!(
        st.scrollbar_total_rows(10, 20),
        st.total_visual_rows_for_mode(20)
    );
}

#[test]
fn new1_click_text_with_stationary_viewport_keeps_scrollbar_metrics() {
    let mut st = rendered_state(&long_doc(40), 20);
    st.recenter_cursor(10, 20);
    let mut drag = None;
    // Exact user action: wheel down one row from the top-centered view, then click a visible text row.
    mouse_ops::apply(&mut st, MouseAction::Scroll(1), &mut drag, &[], 10, 20);
    assert_eq!(
        st.typewriter_view_offset(),
        -4,
        "wheel down consumed one top pad row"
    );
    let before_view = st.typewriter_view_offset();
    let before = published_metrics(&st, 10, 20);
    mouse_ops::apply(
        &mut st,
        MouseAction::Click {
            col: 0,
            row: 5,
            modifiers: KeyModifiers::NONE,
        },
        &mut drag,
        &[],
        10,
        20,
    );
    let after_view = st.typewriter_view_offset();
    let after = published_metrics(&st, 10, 20);
    println!(
        "new1 before(total,position)={before:?} after={after:?} view_offset {before_view}->{after_view} cursor_row={}",
        st.cursor_screen_row(20)
    );
    assert_eq!(after_view, before_view, "viewport stays stationary");
    assert_eq!(
        after, before,
        "scrollbar total/position must not change when only the cursor moved"
    );
}

#[test]
fn new2_thumb_click_after_scrolling_below_centered_eof_keeps_view() {
    let mut st = rendered_state(&long_doc(40), 20);
    st.cursor.move_doc_end(&st.buffer);
    st.update_cursor_block();
    st.recenter_cursor(10, 20);
    let mut drag = None;
    // Exact user action: at centered EOF, wheel down 3 rows into the blank tail, then click the thumb.
    mouse_ops::apply(&mut st, MouseAction::Scroll(3), &mut drag, &[], 10, 20);
    let before_view = st.typewriter_view_offset();
    let (total, position) = published_metrics(&st, 10, 20);
    assert_eq!(before_view, 38, "view scrolled 3 rows below centered EOF");
    assert_eq!(total, 55);
    assert_eq!(
        position, 43,
        "the thumb still tracks the view below centered EOF"
    );
    let metrics = ScrollbarMetrics {
        area: Rect::new(19, 0, 1, 10),
        total: total as u16,
        visible: 10,
        position: position as u16,
    };
    let track = metrics.area.height;
    let (thumb_top, thumb_h) =
        thumb_range(metrics.total, metrics.visible, metrics.position, track).expect("thumb exists");
    let click_row = thumb_top;
    let on_thumb = click_row >= thumb_top && click_row < thumb_top + thumb_h;
    assert!(on_thumb);
    // App-layer handler: an on-thumb press keeps `metrics.position` as the new position.
    let new_position = if on_thumb {
        metrics.position
    } else {
        unreachable!()
    };
    mouse_ops::set_scroll_absolute(&mut st, new_position as usize, 20, 10);
    let after_view = st.typewriter_view_offset();
    println!(
        "new2 before_view={before_view} after_view={after_view} total={total} position={position} thumb=({thumb_top},{thumb_h}) click_row={click_row}"
    );
    assert_eq!(
        after_view, before_view,
        "clicking the thumb must not move the view"
    );
}
