//! Apply [`MouseAction`] values to the editor state.
//!
//! Mirrors `edit_ops` for mouse input: click placement, drag selection, word/line chords,
//! wheel scrolling, checkbox and `<details>` toggles, table gestures.  Screen coordinates are
//! translated here (`coord` finds the row a click hits), then mapped to a buffer offset by
//! [`row_offset`](crate::editor::row_offset); the `mouse.rs` dispatcher only sees
//! document-area-relative cells.

mod checkbox;
mod coord;
mod details;
mod footnotes;
mod links;
mod selection;
mod table_drag;

pub use footnotes::footnote_at_offset;
pub use links::{hovered_link_url, link_at_offset};
pub use selection::visual_selection_to_rendered_text;

use std::time::Duration;

use crate::document::wrap;
use crate::document::{
    row_map, str_next_grapheme, str_prev_grapheme, CellBand, Selection, VisualSelection,
};
use crate::editor::list_edit;
use crate::editor::table_edit_ops;
use crate::editor::{EditorState, Mode};
use crate::input::{extends_selection, MouseAction};
use crate::ui::table_view::{TableHit, TableLayoutSnapshot};

use self::checkbox::toggle_checkbox_at;
use self::coord::{
    click_to_char_offset, extension_cell_range, preview_extension_band, preview_table_cell_band,
    rendered_click_to_line_col, rendered_line_at_row, table_cell_char_range_at,
};
use self::details::{details_at_click, toggle_details_at};
use self::links::{follow_footnote_at_click, follow_link_at_click, link_at_rendered_pos};
use self::selection::{
    expand_selection_to_inline_markers, select_line_at_cursor, select_word_at_cursor,
    word_range_around,
};
use self::table_drag::{
    commit_column_border_drag, commit_column_drag, commit_row_drag, current_widths_for_table,
    delete_table_column_at, delete_table_row_at, resize_widths,
};

/// What a mouse-down/drag interaction targets, decided at mouse-down so `Drag` events dispatch
/// on the original intent.  Variants carry only state invariant across the drag; live
/// coordinates arrive with each `Drag` and are folded into the `Release` commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragTarget {
    /// Text selection anchored at a char offset.  `cell` is the char range of the table cell
    /// the drag began in (Rendered mode only); `Drag` clamps the active end into it.
    TextSelection {
        anchor: usize,
        cell: Option<(usize, usize)>,
    },
    /// Row-handle drag.  `row_idx` is a `TableInfo` row index (≥ 2: header and alignment rows
    /// aren't draggable); `Release` swaps it with `hover_row_idx`.
    TableRow {
        table_byte_start: usize,
        row_idx: usize,
        /// Most-recent hover target; drives the drop indicator and the swap destination.
        hover_row_idx: usize,
    },
    /// Column-border resize at border `col_idx` (between columns `col_idx - 1` and `col_idx`).
    /// `start_widths` makes drag deltas additive from mouse-down; `start_user_widths` keeps
    /// prior pins on other columns intact (the width comment may mix `[10, _, 15]` entries).
    TableColumnBorder {
        table_byte_start: usize,
        col_idx: usize,
        start_widths: Vec<usize>,
        start_user_widths: Vec<Option<usize>>,
        anchor_x: u16,
        /// The table's outer left `│`, in document-area cells: nonzero behind a container's
        /// prefix (a footnote definition's leader).  The drag may grow the table only to the
        /// viewport edge, so its budget is the viewport less this.
        table_left: u16,
    },
    /// Column-header drag from `col_idx`; `hover_col_idx` is the current drop target.
    TableColumnHeader {
        table_byte_start: usize,
        col_idx: usize,
        hover_col_idx: usize,
    },
    /// Scrollbar thumb drag.  `grab_offset` is the row distance from the thumb's top edge to
    /// the mouse-down row, keeping the thumb anchored under the pointer.
    Scrollbar { grab_offset: u16 },
}

/// Lines a wheel tick may scroll beyond the last document line.  Keyboard scrolling uses the
/// stricter bound in [`EditorState::scroll_down`], which keeps at least one line visible.
pub const MOUSE_SCROLL_OVERSHOOT: usize = 0;

/// Whether `(col, row)` (document-area-relative) is on a clickable element: checkbox, link,
/// footnote marker, one of the table buttons, or a resizable column border.  The leftmost outer
/// border is not clickable (nothing to its left to resize).
///
/// The complete answer, used by tests.  The app's mouse-move handler composes
/// [`hit_test_clickable_non_link`] with the link hover it already resolved for the hint line.
pub fn hit_test_clickable(
    state: &EditorState,
    col: u16,
    row: u16,
    viewport_width: usize,
    snapshots: &[TableLayoutSnapshot],
) -> bool {
    hit_test_clickable_non_link(state, col, row, viewport_width, snapshots)
        || link_at_rendered_pos(state, col as usize, row as usize, viewport_width).is_some()
}

/// [`hit_test_clickable`] minus the link test.
///
/// Exists because `App::dispatch_mouse_event` already resolves the hovered link for the hint
/// line on every `Moved` event; the link resolver is expensive (allocates the line's char vector
/// and wrap table, re-parses the block on a hit), so it must not run twice per pointer report.
/// The substitution is exact only when `hovered_link` was resolved for the same position and
/// viewport width.
pub fn hit_test_clickable_non_link(
    state: &EditorState,
    col: u16,
    row: u16,
    viewport_width: usize,
    snapshots: &[TableLayoutSnapshot],
) -> bool {
    // Table snapshots are built relative to the area below typewriter top padding,
    // while mouse rows are document-area relative.
    let table_row = row.checked_sub(state.typewriter_padding() as u16);
    // Checked before the "past end of line" early return: the `⠿` row handle sits in the
    // external gutter, beyond the table's own line width.
    if let Some(table_row) = table_row {
        for snap in snapshots {
            match snap.hit_test(col, table_row) {
                Some(TableHit::RowHandle { .. })
                | Some(TableHit::ColumnHandle { .. })
                | Some(TableHit::DeleteRowHandle { .. })
                | Some(TableHit::DeleteColumnHandle { .. }) => return true,
                // Same predicate as `dispatch_table_click`: the leftmost outer border is inert.
                Some(TableHit::ColumnBorder { col_idx })
                    if col_idx > 0 && col_idx <= snap.col_count =>
                {
                    return true;
                }
                _ => {}
            }
        }
    }

    let c = col as usize;
    let r = row as usize;
    let Some((idx, sub_row)) = rendered_line_at_row(state, r) else {
        return false;
    };
    // Past the cells this wrapped row paints, in cells: a char count would stop short of a
    // footnote marker after wide text (issue #60).
    let line = &state.parsed.lines[idx];
    let indent = state.parsed.row_indent(idx);
    if c >= wrap::sub_row_end_cell(line, indent, state.viewport_width, sub_row) {
        return false;
    }

    // The `↩` back-link glyph is appended chrome with no raw byte, so it needs a
    // rendered-line hit-test; markers and leaders are found by the source scan below.
    if footnotes::back_link_glyph_at_click(state, col, row).is_some() {
        return true;
    }
    if details_at_click(state, c, r).is_some() {
        return true;
    }

    // Hover hitbox must match the toggle hitbox in `toggle_checkbox_at`
    // (`item.start..task_box + 3`, so the bullet itself shows the click cursor).
    if let Some(offset) = click_to_char_offset(state, c, r, viewport_width) {
        let source = state.buffer.contents();
        let click_byte = state.buffer.rope().char_to_byte(offset);
        if footnotes::footnote_at_offset(&source, click_byte).is_some() {
            return true;
        }
        if let Some(info) = list_edit::find_list_at(&source, click_byte) {
            if let Some(item_idx) = list_edit::cursor_item_idx(&info, click_byte) {
                let item = &info.items[item_idx];
                if let Some(task_box) = item.task_box {
                    if click_byte >= item.start && click_byte < task_box + 3 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Preview-mode mouse handler.  Selection lives in `state.visual_selection` (rendered-line
/// coordinates) rather than `state.selection` so `Action::Copy` can extract rendered text
/// without Markdown markers.  Preview is read-only, so a plain click on a link follows it.
fn apply_preview_action(
    state: &mut EditorState,
    action: MouseAction,
    drag_target: &mut Option<DragTarget>,
    viewport_width: usize,
) {
    match action {
        MouseAction::Click {
            col,
            row,
            modifiers,
        } if extends_selection(modifiers)
            && extend_preview_selection(state, col, row, viewport_width) =>
        {
            // `anchor` is unused here, as below.
            *drag_target = Some(DragTarget::TextSelection {
                anchor: 0,
                cell: None,
            });
            state.drag_in_progress = true;
        }
        MouseAction::Click {
            col,
            row,
            modifiers,
        } => {
            // An extending press with nothing to extend only sets the anchor.
            if !extends_selection(modifiers)
                && (follow_link_at_click(state, col, row, viewport_width)
                    || toggle_details_at(state, col as usize, row as usize))
            {
                *drag_target = None;
                state.drag_in_progress = false;
                return;
            }
            match rendered_click_to_line_col(state, col as usize, row as usize, viewport_width) {
                Some((line_idx, char_col)) => {
                    // A click inside a table cell pins drag, painting, and copy to that cell.
                    let band = preview_table_cell_band(state, line_idx, char_col);
                    let char_col = match band {
                        Some(b) => {
                            let (lo, hi) = b.char_cols(&state.parsed.lines[line_idx]);
                            char_col.clamp(lo, hi)
                        }
                        None => char_col,
                    };
                    state.visual_selection = Some(VisualSelection {
                        anchor: (line_idx, char_col),
                        active: (line_idx, char_col),
                        band,
                    });
                    // `anchor` is unused here; the Drag arm only checks for `Some(_)`.
                    *drag_target = Some(DragTarget::TextSelection {
                        anchor: 0,
                        cell: None,
                    });
                    state.drag_in_progress = true;
                }
                None => {
                    state.visual_selection = None;
                }
            }
        }
        MouseAction::DoubleClick { col, row, .. } => {
            if let Some((line_idx, char_col)) =
                rendered_click_to_line_col(state, col as usize, row as usize, viewport_width)
            {
                if let Some((s, e)) = preview_word_range(state, line_idx, char_col) {
                    state.visual_selection =
                        Some(VisualSelection::span((line_idx, s), (line_idx, e)));
                }
            }
            *drag_target = None;
            state.drag_in_progress = false;
        }
        MouseAction::TripleClick { col, row, .. } => {
            if let Some((line_idx, char_col)) =
                rendered_click_to_line_col(state, col as usize, row as usize, viewport_width)
            {
                if let Some(b) = preview_table_cell_band(state, line_idx, char_col) {
                    // Whole cell: every wrapped sub-line of the row within the column band,
                    // ending at the last sub-line's trimmed content (as `select_line_at_cursor`).
                    let lines = &state.parsed.lines;
                    let start_col = lines.get(b.lines.0).map_or(0, |l| b.char_cols(l).0);
                    let end_col = lines.get(b.lines.1).map_or(start_col, |l| {
                        let (lo, hi) = b.char_cols(l);
                        let cell: String = l
                            .spans
                            .iter()
                            .flat_map(|s| s.content.chars())
                            .skip(lo)
                            .take(hi - lo)
                            .collect();
                        lo + cell.trim_end().chars().count()
                    });
                    state.visual_selection = Some(VisualSelection {
                        anchor: (b.lines.0, start_col),
                        active: (b.lines.1, end_col),
                        band: Some(b),
                    });
                } else {
                    let end_col = state
                        .parsed
                        .lines
                        .get(line_idx)
                        .map(|l| l.spans.iter().map(|s| s.content.chars().count()).sum())
                        .unwrap_or(0);
                    state.visual_selection =
                        Some(VisualSelection::span((line_idx, 0), (line_idx, end_col)));
                }
            }
            *drag_target = None;
            state.drag_in_progress = false;
        }
        MouseAction::Drag { col, row } => {
            if drag_target.is_none() {
                return;
            }
            if let Some(mut active) =
                rendered_click_to_line_col(state, col as usize, row as usize, viewport_width)
            {
                let mut sel = state
                    .visual_selection
                    .unwrap_or_else(|| VisualSelection::span(active, active));
                if let Some(b) = sel.band {
                    active = clamp_to_band(state, b, active);
                }
                sel.active = active;
                state.visual_selection = Some(sel);
            }
        }
        MouseAction::Release => {
            // An empty selection is kept: with no cursor to show in Preview, it is where a later
            // Shift+click extends from.
            state.drag_in_progress = false;
            *drag_target = None;
        }
        MouseAction::Scroll(delta) => {
            scroll_by_mouse(state, delta, viewport_width);
        }
    }
}

/// Extend the Preview selection to the click at `(col, row)`.  Returns `false`, leaving the click
/// to start a new selection, when there is no anchor to extend from or no text under the pointer.
fn extend_preview_selection(
    state: &mut EditorState,
    col: u16,
    row: u16,
    viewport_width: usize,
) -> bool {
    let Some(anchor) = state
        .visual_selection
        .map(|sel| sel.anchor)
        .filter(|anchor| anchor.0 < state.parsed.lines.len())
    else {
        return false;
    };
    let Some(mut active) =
        rendered_click_to_line_col(state, col as usize, row as usize, viewport_width)
    else {
        return false;
    };
    let band = preview_extension_band(state, anchor, active);
    if let Some(b) = band {
        active = clamp_to_band(state, b, active);
    }
    state.visual_selection = Some(VisualSelection {
        anchor,
        active,
        band,
    });
    true
}

/// The position inside `band` nearest to `pos`.
fn clamp_to_band(state: &EditorState, band: CellBand, pos: (usize, usize)) -> (usize, usize) {
    let line_idx = pos.0.clamp(band.lines.0, band.lines.1);
    let col = state.parsed.lines.get(line_idx).map_or(pos.1, |line| {
        let (lo, hi) = band.char_cols(line);
        pos.1.clamp(lo, hi)
    });
    (line_idx, col)
}

/// Word range under `(line_idx, char_col)` in rendered-line coordinates; boundary detection is
/// the shared `word_range_around`.
fn preview_word_range(
    state: &EditorState,
    line_idx: usize,
    char_col: usize,
) -> Option<(usize, usize)> {
    let line = state.parsed.lines.get(line_idx)?;
    let chars: Vec<char> = line.spans.iter().flat_map(|s| s.content.chars()).collect();
    if chars.is_empty() {
        return None;
    }
    let clamped = char_col.min(chars.len());
    if let Some(range) = word_range_around(chars.len(), clamped, |i| chars[i]) {
        return Some(range);
    }
    // On whitespace, select the glyph under the click (a space and any mark it carries) so the
    // double-click still gives visible feedback.
    if clamped < chars.len() {
        let text: String = chars.iter().collect();
        Some((
            str_prev_grapheme(&text, clamped + 1),
            str_next_grapheme(&text, clamped),
        ))
    } else {
        None
    }
}

/// Hit-test a mouse-down against every visible table snapshot and arm a drag target or perform
/// a delete.  Returns `true` when the click was consumed; `false` when it should fall through
/// to cursor placement (a `Cell` hit, the inert leftmost outer border, or no table).
///
/// Shared by the single-, double-, and triple-click arms: a quick re-grab of a handle after a
/// release arrives as a `DoubleClick`, and must behave like the first press.  The `✕` guard is
/// a cooldown keyed off the last delete (`table_delete_allowed`), not off the click chord — the
/// multi-click window restarts on every press, so chord-gating would swallow every press of a
/// user clicking steadily.
fn dispatch_table_click(
    state: &mut EditorState,
    snapshots: &[TableLayoutSnapshot],
    col: u16,
    row: u16,
    drag_target: &mut Option<DragTarget>,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    let Some(table_row) = row.checked_sub(state.typewriter_padding() as u16) else {
        return false;
    };
    let Some((snap, hit)) = snapshots
        .iter()
        .find_map(|s| s.hit_test(col, table_row).map(|h| (s, h)))
    else {
        return false;
    };

    // `Cell` and the inert leftmost border fall through to cursor placement, which focuses the
    // table at the clicked position rather than at its start.
    let acts_on_handle = match hit {
        TableHit::Cell { .. } => false,
        TableHit::ColumnBorder { col_idx } => col_idx > 0 && col_idx <= snap.col_count,
        _ => true,
    };
    if acts_on_handle && focus_table_first(state, snap, viewport_height, viewport_width) {
        *drag_target = None;
        state.drag_in_progress = false;
        return true;
    }

    match hit {
        TableHit::RowHandle { row_idx } => {
            *drag_target = Some(DragTarget::TableRow {
                table_byte_start: snap.table_byte_start,
                row_idx,
                hover_row_idx: row_idx,
            });
            state.drag_in_progress = true;
            true
        }
        TableHit::ColumnHandle { col_idx } => {
            *drag_target = Some(DragTarget::TableColumnHeader {
                table_byte_start: snap.table_byte_start,
                col_idx,
                hover_col_idx: col_idx,
            });
            state.drag_in_progress = true;
            true
        }
        TableHit::ColumnBorder { col_idx } => {
            // Interior borders and the rightmost outer border (resizes the last column).
            if col_idx > 0 && col_idx <= snap.col_count {
                if let Some(info) = table_edit_ops::locate_table(state, snap.table_byte_start) {
                    let (start_widths, start_user_widths) = current_widths_for_table(state, &info);
                    *drag_target = Some(DragTarget::TableColumnBorder {
                        table_byte_start: info.start,
                        col_idx,
                        start_widths,
                        start_user_widths,
                        anchor_x: col,
                        table_left: snap
                            .col_ranges
                            .first()
                            .map_or(0, |r| r.start.saturating_sub(1)),
                    });
                    state.drag_in_progress = true;
                    return true;
                }
            }
            false
        }
        TableHit::DeleteRowHandle { row_idx } => {
            if !table_delete_allowed(state) {
                return true;
            }
            delete_table_row_at(
                state,
                snap.table_byte_start,
                row_idx,
                viewport_height,
                viewport_width,
            );
            *drag_target = None;
            state.drag_in_progress = false;
            true
        }
        TableHit::DeleteColumnHandle { col_idx } => {
            if !table_delete_allowed(state) {
                return true;
            }
            delete_table_column_at(
                state,
                snap.table_byte_start,
                col_idx,
                viewport_height,
                viewport_width,
            );
            *drag_target = None;
            state.drag_in_progress = false;
            true
        }
        TableHit::Cell { .. } => false,
    }
}

/// A `✕` press within this long of the previous delete is a double-click on one button, not a
/// request to delete a second row.  Anchored to the delete so it always expires.
const TABLE_DELETE_COOLDOWN: Duration = Duration::from_millis(250);

fn table_delete_allowed(state: &EditorState) -> bool {
    state
        .last_table_delete_at
        .is_none_or(|t| t.elapsed() >= TABLE_DELETE_COOLDOWN)
}

/// Focus guard for every table handle: when the cursor isn't in `snap`'s table, move it there
/// and return `true` so the caller consumes the click without acting on the handle.
///
/// `paint_handles` draws handles only on the cursor's table, but hit-testing runs against every
/// visible snapshot; without this a press on another table would drive a control the user was
/// never shown.
fn focus_table_first(
    state: &mut EditorState,
    snap: &TableLayoutSnapshot,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    let cursor_byte = state.buffer.rope().char_to_byte(state.cursor.offset);
    if cursor_byte >= snap.table_byte_start && cursor_byte < snap.table_byte_end {
        return false;
    }
    let offset = state
        .buffer
        .rope()
        .byte_to_char(snap.table_byte_start.min(state.buffer.rope().len_bytes()));
    state.selection = None;
    state.cursor.offset = offset.min(state.buffer.len_chars());
    state.cursor.preferred_col = state.current_visual_col(viewport_width);
    state.update_cursor_block();
    keep_text_under_pointer(state, viewport_height, viewport_width);
    true
}

/// Keep text under the pointer across presses, drags, and repeated clicks. The next keyboard
/// movement or edit can resume typewriter centering just as it does after a wheel scroll.
fn keep_text_under_pointer(state: &mut EditorState, height: usize, width: usize) {
    if state.typewriter_active() {
        state.typewriter_free_scroll();
    } else {
        state.ensure_cursor_visible(height, width);
    }
}

/// Apply a mouse action to the editor.
///
/// `drag_target` persists across a click → drag → release sequence.  `snapshots` are the table
/// layout snapshots captured by the last render (empty when no tables are visible).
pub fn apply(
    state: &mut EditorState,
    action: MouseAction,
    drag_target: &mut Option<DragTarget>,
    snapshots: &[TableLayoutSnapshot],
    viewport_height: usize,
    viewport_width: usize,
) {
    // Mouse input deliberately never calls `enter_edit_if_preview`: the user may want to copy
    // rendered text without flipping into edit mode and exposing raw markers.
    if state.mode == Mode::Preview {
        apply_preview_action(state, action, drag_target, viewport_width);
        return;
    }

    // Virtual typewriter padding is not document content: a press or drag in the blank band
    // must not resolve to document start/end or move the cursor/selection.
    if let MouseAction::Click { row, .. }
    | MouseAction::DoubleClick { row, .. }
    | MouseAction::TripleClick { row, .. }
    | MouseAction::Drag { row, .. } = &action
    {
        if (*row as usize) < state.typewriter_padding() {
            if !matches!(action, MouseAction::Drag { .. }) {
                *drag_target = None;
                state.drag_in_progress = false;
            }
            return;
        }
    }

    match action {
        MouseAction::Click {
            col,
            row,
            modifiers,
        } => {
            // Ctrl-click on a link leaves the cursor where it was.
            if modifiers.contains(crossterm::event::KeyModifiers::CONTROL)
                && follow_link_at_click(state, col, row, viewport_width)
            {
                return;
            }
            // Ahead of every other target: extending across a link, checkbox or table handle must
            // not trigger it.
            if extends_selection(modifiers) {
                extend_selection_to_click(
                    state,
                    col,
                    row,
                    drag_target,
                    viewport_height,
                    viewport_width,
                );
                return;
            }
            // A plain click follows footnotes in Rendered mode only; in Raw the markers are
            // literal editable text, so a plain click places the cursor.
            if state.mode == Mode::Rendered
                && follow_footnote_at_click(state, col, row, viewport_width)
            {
                *drag_target = None;
                state.drag_in_progress = false;
                return;
            }
            if dispatch_table_click(
                state,
                snapshots,
                col,
                row,
                drag_target,
                viewport_height,
                viewport_width,
            ) {
                return;
            }

            if toggle_checkbox_at(state, col as usize, row as usize, viewport_width)
                || toggle_details_at(state, col as usize, row as usize)
            {
                *drag_target = None;
                state.drag_in_progress = false;
                return;
            }
            // Image blocks are hit-tested by rendered line, not via `click_to_char_offset`,
            // whose offset can spill into the next block at the end of a placeholder line.
            // Once the block's raw source is revealed, clicks land on text normally.
            if let Some(block_idx) = image_block_at_click(state, row as usize, viewport_width) {
                let already_revealed =
                    state.cursor_block_idx == Some(block_idx) && state.cursor_block_revealed();
                if !already_revealed {
                    if let Some(target) = image_block_cursor_target(state, block_idx) {
                        state.selection = None;
                        state.cursor.offset = target;
                        state.cursor.preferred_col = state.current_visual_col(viewport_width);
                        state.update_cursor_block();
                        state.cursor_block_entered_at = None;
                        keep_text_under_pointer(state, viewport_height, viewport_width);
                        *drag_target = None;
                        state.drag_in_progress = false;
                        return;
                    }
                }
            }

            if let Some(offset) =
                click_to_char_offset(state, col as usize, row as usize, viewport_width)
            {
                state.selection = None;
                let new_offset = offset.min(state.buffer.len_chars());

                let keeps_reveal = press_keeps_reveal(state, new_offset);

                state.cursor.offset = new_offset;
                // `preferred_col` must be the screen cell column, not the line-relative one:
                // on a wrapped continuation row the latter is far past the content's right
                // edge and makes vertical nav clamp every row to its end.
                state.cursor.preferred_col = state.current_visual_col(viewport_width);
                state.update_cursor_block();
                keep_text_under_pointer(state, viewport_height, viewport_width);
                *drag_target = Some(DragTarget::TextSelection {
                    anchor: state.cursor.offset,
                    // Raw shows the pipes, so free selection is correct there.
                    cell: if state.mode == Mode::Rendered {
                        table_cell_char_range_at(state, state.cursor.offset)
                    } else {
                        None
                    },
                });
                if !keeps_reveal {
                    state.drag_in_progress = true;
                }

                let source = state.buffer.contents();
                let click_byte = state.buffer.rope().char_to_byte(state.cursor.offset);
                if let Some(url) = link_at_offset(&source, click_byte) {
                    tracing::info!(target: "mouse", url = %url, "link clicked");
                }
            }
        }
        MouseAction::DoubleClick {
            col,
            row,
            modifiers: _,
        } => {
            if dispatch_table_click(
                state,
                snapshots,
                col,
                row,
                drag_target,
                viewport_height,
                viewport_width,
            ) {
                return;
            }
            if let Some(offset) =
                click_to_char_offset(state, col as usize, row as usize, viewport_width)
            {
                state.cursor.offset = offset.min(state.buffer.len_chars());
                select_word_at_cursor(state);
                state.update_cursor_block();
                keep_text_under_pointer(state, viewport_height, viewport_width);
                *drag_target = None;
            }
        }
        MouseAction::TripleClick {
            col,
            row,
            modifiers: _,
        } => {
            if dispatch_table_click(
                state,
                snapshots,
                col,
                row,
                drag_target,
                viewport_height,
                viewport_width,
            ) {
                return;
            }
            if let Some(offset) =
                click_to_char_offset(state, col as usize, row as usize, viewport_width)
            {
                state.cursor.offset = offset.min(state.buffer.len_chars());
                select_line_at_cursor(state);
                state.update_cursor_block();
                keep_text_under_pointer(state, viewport_height, viewport_width);
                *drag_target = None;
            }
        }
        MouseAction::Drag { col, row } => match drag_target {
            Some(DragTarget::TextSelection { anchor, cell }) => {
                let anchor = *anchor;
                let cell = *cell;
                // An image is taken whole, as an extending press takes it.
                if let Some(offset) = image_extension_target(state, row, anchor, viewport_width)
                    .or_else(|| {
                        click_to_char_offset(state, col as usize, row as usize, viewport_width)
                    })
                {
                    let mut active = offset.min(state.buffer.len_chars());
                    if let Some((lo, hi)) = cell {
                        active = active.clamp(lo, hi);
                    }
                    // The reveal stays off from the first move until mouse-up, whichever line the
                    // press was on: revealing as the drag goes would shift text under the pointer.
                    // A drag within one diagram is exempt, as its press is.
                    let hide_reveal = active != state.cursor.offset
                        && !in_one_diagram_block(state, anchor, active);
                    state.cursor.offset = active;
                    state.cursor.preferred_col = state.current_visual_col(viewport_width);
                    state.selection = Some(Selection { anchor, active });
                    if hide_reveal {
                        state.drag_in_progress = true;
                        state.rearm_cursor_reveal();
                    } else {
                        state.update_cursor_block();
                    }
                    keep_text_under_pointer(state, viewport_height, viewport_width);
                }
            }
            Some(DragTarget::TableRow {
                table_byte_start,
                hover_row_idx,
                ..
            }) => {
                // Resolved from the pointer's y alone: a full `hit_test` classification stalled
                // the hover whenever the pointer strayed onto a `│` border or a `├─┼─┤`
                // separator, so the drop indicator tracked the pointer only half the time.
                if let Some(snap) = snapshots
                    .iter()
                    .find(|s| s.table_byte_start == *table_byte_start)
                {
                    if let Some(table_row) = row.checked_sub(state.typewriter_padding() as u16) {
                        if let Some(row_idx) = snap.data_row_at_y(table_row) {
                            *hover_row_idx = row_idx;
                        }
                    }
                }
            }
            Some(DragTarget::TableColumnBorder {
                table_byte_start,
                col_idx,
                start_widths,
                start_user_widths,
                anchor_x,
                table_left,
            }) => {
                let delta = col as i32 - *anchor_x as i32;
                if let Some(new_user_widths) = resize_widths(
                    start_widths,
                    start_user_widths,
                    *col_idx,
                    delta,
                    viewport_width.saturating_sub(usize::from(*table_left)),
                ) {
                    state.live_table_widths = Some((*table_byte_start, new_user_widths));
                    state.refresh_parsed();
                }
            }
            Some(DragTarget::TableColumnHeader {
                table_byte_start,
                hover_col_idx,
                ..
            }) => {
                // Same rule as the row case, on the x axis.
                if let Some(snap) = snapshots
                    .iter()
                    .find(|s| s.table_byte_start == *table_byte_start)
                {
                    if let Some(col_idx) = snap.column_at_x(col) {
                        *hover_col_idx = col_idx;
                    }
                }
            }
            // Scrollbar drags are driven by the App layer, which sees the gutter Rect in
            // absolute terminal coordinates.
            Some(DragTarget::Scrollbar { .. }) => {}
            None => {}
        },
        MouseAction::Release => {
            match drag_target.take() {
                Some(DragTarget::TextSelection { .. }) => {
                    if let Some(sel) = state.selection {
                        if sel.is_empty() {
                            state.selection = None;
                        } else {
                            state.selection =
                                Some(expand_selection_to_inline_markers(&state.buffer, sel));
                        }
                    }
                }
                Some(DragTarget::TableRow {
                    table_byte_start,
                    row_idx,
                    hover_row_idx,
                }) => {
                    commit_row_drag(state, table_byte_start, row_idx, hover_row_idx);
                }
                Some(DragTarget::TableColumnBorder {
                    table_byte_start, ..
                }) => {
                    commit_column_border_drag(state, table_byte_start);
                }
                Some(DragTarget::TableColumnHeader {
                    table_byte_start,
                    col_idx,
                    hover_col_idx,
                }) => {
                    commit_column_drag(state, table_byte_start, col_idx, hover_col_idx);
                }
                Some(DragTarget::Scrollbar { .. }) => {}
                None => {}
            }
            state.drag_in_progress = false;
        }
        MouseAction::Scroll(delta) => {
            scroll_by_mouse(state, delta, viewport_width);
        }
    }
}

/// Shift+click (or Alt+click) in Rendered and Raw: keep the selection's anchor, or start one at
/// the cursor, and move the active end to the click.  Arms the same drag a plain press does, so
/// moving on with the button held keeps extending.
fn extend_selection_to_click(
    state: &mut EditorState,
    col: u16,
    row: u16,
    drag_target: &mut Option<DragTarget>,
    viewport_height: usize,
    viewport_width: usize,
) {
    let anchor = state
        .selection
        .map_or(state.cursor.offset, |s| s.anchor)
        .min(state.buffer.len_chars());
    let Some(mut active) = image_extension_target(state, row, anchor, viewport_width)
        .or_else(|| click_to_char_offset(state, col as usize, row as usize, viewport_width))
        .map(|offset| offset.min(state.buffer.len_chars()))
    else {
        return;
    };
    // Raw shows the pipes, so free selection is correct there.
    let cell = if state.mode == Mode::Rendered {
        extension_cell_range(state, anchor, active)
    } else {
        None
    };
    if let Some((lo, hi)) = cell {
        active = active.clamp(lo, hi);
    }

    let keeps_reveal = press_keeps_reveal(state, active);
    state.cursor.offset = active;
    state.cursor.preferred_col = state.current_visual_col(viewport_width);
    state.selection = Some(Selection { anchor, active });
    state.update_cursor_block();
    keep_text_under_pointer(state, viewport_height, viewport_width);
    *drag_target = Some(DragTarget::TextSelection { anchor, cell });
    if !keeps_reveal {
        state.drag_in_progress = true;
    }
}

/// Where a selection from `anchor` ends when extended to a click on an unrevealed image block:
/// its far side, so the image clicked is part of the selection.  `None` off such a block, or when
/// the anchor is inside the block's own source, which has no far side.
fn image_extension_target(
    state: &EditorState,
    row: u16,
    anchor: usize,
    viewport_width: usize,
) -> Option<usize> {
    let block_idx = image_block_at_click(state, row as usize, viewport_width)?;
    if state.cursor_block_idx == Some(block_idx) && state.cursor_block_revealed() {
        return None;
    }
    let range = state
        .parsed
        .source_map
        .original_range_for_block(block_idx)?;
    let rope = state.buffer.rope();
    let start = rope.byte_to_char(range.start.min(rope.len_bytes()));
    let end = rope.byte_to_char(range.end.min(rope.len_bytes()));
    let trailing = rope
        .slice(start..end)
        .chars_at(end - start)
        .reversed()
        .take_while(|c| *c == '\n')
        .count();
    let content_end = end - trailing;
    if anchor <= start {
        Some(content_end)
    } else if anchor >= content_end {
        Some(start)
    } else {
        None
    }
}

/// Whether a press moving the cursor to `new_offset` should leave `drag_in_progress` unset.
///
/// The flag makes `cursor_block_revealed()` false until mouse-up, so a press on the cursor's own
/// line would flash raw → rendered → raw.  It is skipped there (the `Drag` arm sets it once the
/// cursor moves) — except in tables, whose cell-based reveal needs the suppression to track which
/// cell was clicked — and within one diagram block ([`in_one_diagram_block`]).
fn press_keeps_reveal(state: &EditorState, new_offset: usize) -> bool {
    let new_line = state.buffer.char_to_line(new_offset);
    let same_logical_line = state.cursor_line_idx == Some(new_line);
    // Asked of the cursor row's origin, so a table nested in a list or a quote counts.
    let cursor_row_is_table = state.cursor_block_idx.is_some_and(|idx| {
        let row = crate::editor::state::cursor_rendered_line_idx(state)
            .saturating_sub(state.parsed.source_map.rendered_lines_for_block(idx).start);
        row_map::table_row(&state.parsed, idx, row).is_some()
    });
    (same_logical_line && !cursor_row_is_table)
        || in_one_diagram_block(state, state.cursor.offset, new_offset)
}

/// Whether char offsets `a` and `b` lie in the same diagram block (mermaid fence, `$$...$$`
/// math).  A diagram reveals as a single unit, so a press or drag that stays inside one must not
/// set `drag_in_progress`: that would flash the image back in over the source being selected.
fn in_one_diagram_block(state: &EditorState, a: usize, b: usize) -> bool {
    let block = |offset: usize| {
        state
            .parsed
            .source_map
            .block_for_byte(state.buffer.rope().char_to_byte(offset))
    };
    let a_block = block(a);
    a_block == block(b) && a_block.is_some_and(|idx| state.parsed.is_diagram_reveal_block(idx))
}

/// Index of the top-level image block whose reserved rendered lines contain doc-relative `row`
/// (scroll applied), if any.  A nested image is a run of chrome rows inside its container, where
/// a click places the cursor on the image's line like any other.
fn image_block_at_click(state: &EditorState, row: usize, viewport_width: usize) -> Option<usize> {
    // Raw shows no images, and its rows are source rows rather than the rendered ones used here.
    if state.mode == Mode::Raw || state.parsed.image_blocks.is_empty() {
        return None;
    }
    // A click inside the virtual typewriter top padding lands on no block.
    let row = state.doc_screen_row(row)?;
    let (line_idx, _) =
        state.rendered_line_at_visual_row(state.scroll.saturating_add(row), viewport_width);
    state
        .parsed
        .image_blocks
        .iter()
        .find(|info| !info.nested && info.rows.contains(&line_idx))
        .map(|info| info.block_idx)
}

/// Cursor offset for a click anywhere on a rendered image block: the end of the `![alt](url)`
/// line, or for diagram-reveal blocks (mermaid fences, `$$...$$` math) the end of the last content
/// line before the closing delimiter.  Landing inside the block's range (not at its trailing
/// boundary) keeps a click on a block at end-of-file resolving back to the same block so the
/// reveal opens.  `None` when the block has no resolvable source range.
fn image_block_cursor_target(state: &EditorState, block_idx: usize) -> Option<usize> {
    let range = state
        .parsed
        .source_map
        .original_range_for_block(block_idx)?;
    let source = state.buffer.contents();
    let end = range.end.min(source.len());
    let block_text = source.get(range.start..end)?;
    let trimmed = block_text.trim_end_matches('\n');

    let target_in_block = if state.parsed.is_mermaid_block(block_idx) {
        trimmed.rfind("\n```").unwrap_or(trimmed.len())
    } else if state.parsed.is_latex_block(block_idx) {
        // Land on the last line of the `$$...$$` source, before the
        // closing delimiter — mirroring the mermaid fence.  Fall back to
        // the last `$$` on a single-line `$$x$$` formula so the target
        // still lands inside the block rather than past its end.
        trimmed
            .rfind("\n$$")
            .or_else(|| trimmed.rfind("$$"))
            .unwrap_or(trimmed.len())
    } else {
        trimmed.len()
    };

    let absolute_byte = range.start + target_in_block;
    Some(
        state
            .buffer
            .rope()
            .byte_to_char(absolute_byte.min(source.len())),
    )
}

/// Set the scroll position from a scrollbar interaction.  Clamped to `total - visible`, the
/// same bound `position_for_click` / `position_for_drag` use, so the thumb's bottom-most
/// position matches the bottom-most reachable scroll; [`scroll_by_mouse`] uses the looser wheel
/// bound.  Does not disturb the cursor.
pub fn set_scroll_absolute(
    state: &mut EditorState,
    position: usize,
    viewport_width: usize,
    viewport_height: usize,
) {
    let total = state.total_visual_rows_for_mode(viewport_width);
    if state.typewriter_active() {
        // Scrollbar positions live in the virtual coordinate space that includes the centered
        // top-padding band, so the thumb and the free-scrolling view agree at every row.
        let target = (viewport_height / 2) as isize;
        let max_position = state
            .typewriter_scrollbar_total(viewport_height, viewport_width)
            .saturating_sub(viewport_height);
        let mut offset = position as isize - target;
        let current = state.typewriter_view_offset();
        // The thumb saturates at the track ends while the view can still be wheeled into the
        // virtual top/bottom bands; clicking a pinned thumb must not jump the view back.
        if (position >= max_position && current > offset) || (position == 0 && current < offset) {
            offset = current;
        }
        let max_offset = total.saturating_sub(1) as isize;
        let min_offset = -(viewport_height.saturating_sub(1) as isize);
        state.set_typewriter_view_offset(offset.clamp(min_offset, max_offset.max(min_offset)));
        state.typewriter_manual_scroll = true;
        return;
    }
    state.typewriter_free_scroll();
    let max_scroll = total.saturating_sub(viewport_height);
    state.scroll = position.min(max_scroll);
}

/// Scroll by `delta` lines, allowing the last rendered line to sit at the top of the viewport.
/// Does not disturb the cursor — re-implemented rather than calling `EditorState::scroll_down`
/// to avoid its companion `clamp_cursor_to_viewport_top`.
pub fn scroll_by_mouse(state: &mut EditorState, delta: i32, _viewport_width: usize) {
    if delta == 0 {
        return;
    }
    if state.typewriter_active() {
        state.typewriter_scroll_by(delta as isize, state.viewport_height, state.viewport_width);
        return;
    }
    let total = state.total_visual_rows_for_mode(state.viewport_width);
    if total == 0 {
        state.scroll = 0;
        return;
    }
    let max_scroll = total.saturating_sub(1) + MOUSE_SCROLL_OVERSHOOT;
    if delta > 0 {
        state.scroll = (state.scroll + delta as usize).min(max_scroll);
    } else {
        state.scroll = state.scroll.saturating_sub((-delta) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Theme;
    use crate::document::Buffer;
    use crossterm::event::KeyModifiers;

    fn theme() -> &'static Theme {
        Box::leak(Box::new(Theme::default()))
    }

    fn click_plain(col: u16, row: u16) -> MouseAction {
        MouseAction::Click {
            col,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn scroll_down_mouse_respects_max() {
        let mut state = EditorState::new(Buffer::from_str("a\nb\nc\nd\n"), theme());
        state.mode = Mode::Rendered;
        scroll_by_mouse(&mut state, 100, 80);
        assert_eq!(state.scroll, state.parsed.line_count().saturating_sub(1));
    }

    #[test]
    fn scroll_up_clamps_at_zero() {
        let mut state = EditorState::new(Buffer::from_str("hello\nworld\n"), theme());
        state.mode = Mode::Rendered;
        state.scroll = 1;
        scroll_by_mouse(&mut state, -5, 80);
        assert_eq!(state.scroll, 0);
    }

    #[test]
    fn click_places_cursor_on_paragraph() {
        let text = "Hello world\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(6, 0), &mut target, &[], 10, 80);
        assert_eq!(state.cursor.offset, 6);
        assert_eq!(state.selection, None);
        assert_eq!(
            target,
            Some(DragTarget::TextSelection {
                anchor: 6,
                cell: None
            })
        );
    }

    #[test]
    fn double_click_selects_word() {
        let text = "hello world";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        state.cursor.offset = 7; // inside "world"
        select_word_at_cursor(&mut state);
        assert_eq!(
            state.selection,
            Some(Selection {
                anchor: 6,
                active: 11
            })
        );
    }

    #[test]
    fn preview_double_click_keeps_a_combining_mark_in_the_word() {
        let text = "x cafe\u{301}s y\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Preview;
        assert_eq!(preview_word_range(&state, 0, 3), Some((2, 8)));
        assert_eq!(
            preview_word_range(&state, 0, 6),
            Some((2, 8)),
            "on the mark itself"
        );
    }

    #[test]
    fn preview_double_click_on_a_space_takes_the_mark_it_carries() {
        let text = "a  \u{301} b\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Preview;
        assert_eq!(preview_word_range(&state, 0, 2), Some((2, 4)));
        assert_eq!(
            preview_word_range(&state, 0, 3),
            Some((2, 4)),
            "on the mark itself"
        );
    }

    #[test]
    fn triple_click_selects_line() {
        let text = "first line\nsecond\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        state.cursor.offset = 3;
        select_line_at_cursor(&mut state);
        let sel = state.selection.expect("selection set");
        assert_eq!(sel.anchor, 0);
        assert_eq!(sel.active, 11); // up to end of "first line\n"
    }

    /// Clicking a promoted `$$...$$` block must drop the cursor *inside*
    /// the block (before the closing `$$`), so it resolves back to the same
    /// block and the raw-source reveal opens — even for a formula at EOF
    /// with no trailing newline, the case where the generic "end of source"
    /// target used to land past the block.
    #[test]
    fn click_target_lands_inside_a_latex_block_at_eof() {
        let text = "intro\n\n$$\nE = mc^2\n$$";
        let state = EditorState::new(Buffer::from_str(text), theme());
        let block_idx = state
            .parsed
            .image_blocks
            .iter()
            .find(|i| state.parsed.is_latex_block(i.block_idx))
            .expect("$$...$$ promotes to a latex image block")
            .block_idx;
        let target = image_block_cursor_target(&state, block_idx).expect("resolvable target");
        let byte = state.buffer.rope().char_to_byte(target);
        assert!(
            byte < text.len(),
            "target must land before the block's end, got byte {byte} of {}",
            text.len()
        );
        assert_eq!(
            state.parsed.source_map.block_for_byte(byte),
            Some(block_idx),
            "target must resolve back to the latex block so the reveal opens"
        );
    }

    #[test]
    fn drag_extends_selection() {
        let text = "hello world";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(0, 0), &mut target, &[], 10, 80);
        apply(
            &mut state,
            MouseAction::Drag { col: 5, row: 0 },
            &mut target,
            &[],
            10,
            80,
        );
        let sel = state.selection.expect("drag selects");
        assert_eq!(sel.anchor, 0);
        assert_eq!(sel.active, 5);
    }

    #[test]
    fn click_in_preview_stays_in_preview_and_seeds_visual_selection() {
        let mut state = EditorState::new(Buffer::from_str("hello"), theme());
        assert_eq!(state.mode, Mode::Preview);
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(1, 0), &mut target, &[], 10, 80);
        assert_eq!(state.mode, Mode::Preview);
        let vs = state.visual_selection.expect("visual selection seeded");
        assert_eq!(vs.anchor, (0, 1));
        assert_eq!(vs.active, (0, 1));
    }

    #[test]
    fn click_on_checkbox_toggles_it() {
        let text = "- [ ] todo\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        // Clicking the bullet itself (col 0 of `• [ ] todo`) is inside the toggle hitbox.
        apply(&mut state, click_plain(0, 0), &mut target, &[], 10, 80);
        assert!(state.buffer.contents().contains("[x]"));
    }

    #[test]
    fn click_past_end_of_line_clamps_to_line_end() {
        let text = "hi\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(50, 0), &mut target, &[], 10, 80);
        assert!(state.cursor.offset <= 2);
    }

    #[test]
    fn link_at_offset_detects_markdown_link() {
        let src = "See [the docs](https://example.com) for more.\n";
        assert_eq!(
            link_at_offset(src, 8),
            Some("https://example.com".to_owned())
        );
        assert_eq!(
            link_at_offset(src, 20),
            Some("https://example.com".to_owned())
        );
    }

    #[test]
    fn link_at_offset_returns_none_outside_link() {
        let src = "See [the docs](https://example.com) for more.\n";
        assert_eq!(link_at_offset(src, 40), None);
        assert_eq!(link_at_offset(src, 1), None);
    }

    #[test]
    fn link_at_offset_ignores_escaped_bracket() {
        let src = r"See \[the docs](https://example.com) for more.";
        assert_eq!(link_at_offset(src, 9), None);
        // A doubled backslash leaves the link live.
        let live = r"See \\[the docs](https://example.com) end";
        assert_eq!(
            link_at_offset(live, 9),
            Some("https://example.com".to_owned())
        );
    }

    #[test]
    fn link_at_offset_handles_nested_brackets() {
        let src = "[one [nested] two](https://ex.com)\n";
        assert_eq!(link_at_offset(src, 7), Some("https://ex.com".to_owned()));
    }

    #[test]
    fn raw_mode_click_places_cursor_on_line() {
        let text = "first\nsecond\nthird\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Raw;
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(2, 1), &mut target, &[], 10, 80);
        assert_eq!(state.cursor.offset, 8);
    }

    // The click-mapping tests below put the cursor on a spacer line 0 so the clicked line
    // stays rendered (the cursor's own line is revealed raw and would map against raw chars).

    /// `==highlight==` markers must not make the click land off-by-two.
    #[test]
    fn click_in_highlight_places_cursor_correctly() {
        let text = "x\nalpha ==beta== gamma\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        // Rendered "alpha beta gamma", col 8 is the 't' of "beta": raw col 10.
        apply(&mut state, click_plain(8, 1), &mut target, &[], 10, 80);
        assert_eq!(state.cursor.offset, 2 + 10);
    }

    /// Both the `• ` bullet replacing `- ` and the `**` markers must be accounted for.
    #[test]
    fn click_in_bold_inside_list_item_places_cursor_correctly() {
        let text = "x\n- **bold** text\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        // Rendered "• bold text", col 3 is the `o`: raw col 5.
        apply(&mut state, click_plain(3, 1), &mut target, &[], 10, 80);
        assert_eq!(state.cursor.offset, 2 + 5);
    }

    /// Ordered-list variant: `1. ` keeps its width, but the `**` markers are still skipped.
    #[test]
    fn click_in_bold_inside_ordered_list_item_places_cursor_correctly() {
        let text = "x\n1. **bold** text\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        // Rendered "1. bold text", col 4 is the `o`: raw col 6.
        apply(&mut state, click_plain(4, 1), &mut target, &[], 10, 80);
        assert_eq!(state.cursor.offset, 2 + 6);
    }

    /// Blockquote variant: the rendered `▎ ` bar has no Text-event counterpart in the parse.
    #[test]
    fn click_in_bold_inside_blockquote_places_cursor_correctly() {
        let text = "x\n> **bold** text\n";
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        let mut target: Option<DragTarget> = None;
        // Rendered "▎ bold text", col 3 is the `o`: raw col 5.
        apply(&mut state, click_plain(3, 1), &mut target, &[], 10, 80);
        assert_eq!(state.cursor.offset, 2 + 5);
    }

    fn padded_lines(n: usize, mode: Mode, height: usize) -> EditorState {
        let text: String = (0..n).map(|i| format!("line {i:02}\n")).collect();
        let mut state = EditorState::new(Buffer::from_str(&text), theme());
        state.mode = mode;
        state.set_typewriter_mode(true);
        state.set_viewport_width(40);
        state.cursor.offset = 0;
        state.update_cursor_block();
        state.recenter_cursor(height, 40);
        state
    }

    #[test]
    fn typewriter_click_in_top_padding_is_ignored_rendered() {
        let mut state = padded_lines(20, Mode::Rendered, 10);
        assert_eq!(state.typewriter_top_padding, 5);
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(2, 2), &mut target, &[], 10, 40);
        assert_eq!(state.cursor.offset, 0);
        assert_eq!(state.selection, None);
        assert_eq!(target, None);
    }

    #[test]
    fn typewriter_click_in_top_padding_is_ignored_raw() {
        let mut state = padded_lines(20, Mode::Raw, 20);
        let cursor = state.buffer.line_to_char(4);
        state.cursor.offset = cursor;
        state.update_cursor_block();
        state.recenter_cursor(20, 40);
        assert_eq!(state.typewriter_top_padding, 6);
        let mut target: Option<DragTarget> = None;
        apply(&mut state, click_plain(2, 2), &mut target, &[], 20, 40);
        assert_eq!(state.cursor.offset, cursor);
        assert_eq!(state.selection, None);
        assert_eq!(target, None);
    }

    #[test]
    fn typewriter_drag_into_top_padding_is_ignored() {
        let mut state = padded_lines(20, Mode::Rendered, 10);
        assert_eq!(state.typewriter_top_padding, 5);
        let mut target: Option<DragTarget> = None;
        // Row 6 is document row 1 (line 02); rows 0..4 are virtual padding.
        apply(&mut state, click_plain(0, 6), &mut target, &[], 10, 40);
        let clicked = state.cursor.offset;
        assert_ne!(clicked, 0, "click on a document row moves the cursor");
        assert_eq!(state.selection, None);
        apply(
            &mut state,
            MouseAction::Drag { col: 3, row: 2 },
            &mut target,
            &[],
            10,
            40,
        );
        assert_eq!(
            state.cursor.offset, clicked,
            "drag in padding must not move"
        );
        assert_eq!(state.selection, None);
    }
}
