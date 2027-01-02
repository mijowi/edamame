use crate::config::Action;
use crate::document::row_map;
use crate::document::{next_grapheme_offset, prev_grapheme_offset, Buffer, EditDelta, Selection};
use crate::editor::footnote_edit;
use crate::editor::list_edit::{self, ListInfo};
use crate::editor::table_edit;
use crate::editor::table_edit_ops::{
    cursor_in_table, table_delete_column, table_delete_row, table_insert_column, table_insert_row,
    table_move_column, table_move_horizontal, table_move_row, table_next_cell, table_next_row,
    table_prev_cell, table_prev_row, try_move_cell_vertical,
};
use crate::editor::{EditorState, Mode};

/// True when `action` is a hot-path typing action that applies a single edit and doesn't read
/// `state.parsed`.  Lets `apply` skip the pre-action parse flush: the rendered view reads the
/// cursor block's raw text straight from the buffer, so no stale `source_map` is observed, and
/// cross-line edits (Newline, …) re-parse inline inside `apply_delta`.
fn is_hot_typing_action(action: &Action) -> bool {
    matches!(
        action,
        Action::InsertChar(_)
            | Action::InsertTab
            | Action::Newline
            | Action::DeleteCharBack
            | Action::DeleteCharForward
            | Action::DeleteWordBack
            | Action::DeleteWordForward
    )
}

/// Apply `action` to `state`, mutating the buffer, cursor, history and/or mode
/// as appropriate.
///
/// `viewport_width` is the column width of the document area and is used for
/// visual-line navigation when `state.visual_line_nav` is true.
///
/// Returns `true` if the application should quit.
pub fn apply(
    state: &mut EditorState,
    action: Action,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    // The sync point for the "re-parse on cursor move" invariant: non-typing actions read
    // `state.parsed`, so the deferred re-parse must land first.
    if !is_hot_typing_action(&action) {
        state.flush_parsed_if_dirty();
    }

    // Undo/Redo must NOT trigger the post-match renumber: they restore the previous buffer
    // exactly, so numbering the user deliberately reverted to must stick.
    let buffer_len_before = state.buffer.len_chars();
    let history_depth_before = state.history.undo_depth();
    let suppress_autonumber = matches!(action, Action::Undo | Action::Redo);

    match action {
        // ── Quit ──────────────────────────────────────────────────
        Action::Quit => return true,

        // ── Mode transitions ──────────────────────────────────────
        Action::EnterEditMode => {
            // A read-only document rests in Preview; leaving it is what read-only refuses.
            if state.mode == Mode::Preview && !state.readonly {
                sync_cursor_to_scroll(state, viewport_height, viewport_width);
                state.mode = Mode::Rendered;
                state.visual_selection = None;
                if state.typewriter_active() {
                    state.recenter_cursor(viewport_height, viewport_width);
                }
            }
        }
        Action::ExitToPreview => {
            state.mode = Mode::Preview;
            state.typewriter_top_padding = 0;
            state.typewriter_manual_scroll = false;
            state.selection = None;
            state.visual_selection = None;
        }
        Action::ToggleRawMode => {
            // Refused for the same reason as `EnterEditMode`: Rendered and Raw are the editing
            // presentation a read-only document never enters.
            if state.readonly {
                return false;
            }
            if state.mode == Mode::Preview {
                sync_cursor_to_scroll(state, viewport_height, viewport_width);
            }
            let was_preview = state.mode == Mode::Preview;
            state.visual_selection = None;
            // Rendered and Raw scroll in different units (rendered lines vs. buffer lines), so the
            // same `scroll` value lands elsewhere in the document; anchor on the screen row
            // instead.  Preview has no editing cursor to anchor on.
            let preserve_screen_row = if was_preview {
                None
            } else {
                Some(state.cursor_screen_row(viewport_width))
            };
            let was_raw = state.mode == Mode::Raw;
            state.mode = match state.mode {
                Mode::Preview => Mode::Rendered,
                Mode::Rendered => Mode::Raw,
                Mode::Raw => Mode::Rendered,
                // Unreachable in normal dispatch (`diff_safe_action` filters this out); no-op.
                Mode::Diff => Mode::Diff,
            };
            // A cursor inside an HTML comment is visible in Raw but not in Rendered; snap it to
            // the next visible block so hybrid rendering has a well-defined position.
            if was_raw && state.mode == Mode::Rendered {
                snap_cursor_out_of_hidden_block(state, viewport_width);
                state.update_cursor_block();
            }
            if let Some(row) = preserve_screen_row {
                state.set_scroll_for_cursor_screen_row(row, viewport_width);
                // Deliberately no `ensure_cursor_visible`: it tries to fit the whole *block*, which
                // clobbers this placement whenever the cursor's block overflows the viewport.
            } else if was_preview && state.typewriter_active() {
                state.recenter_cursor(viewport_height, viewport_width);
            }
        }

        // ── Cursor movement ───────────────────────────────────────
        Action::MoveLeft => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            // In Raw every character is a valid cursor position, table chrome included.
            if state.mode == Mode::Raw
                || (!table_move_horizontal(state, /*forward=*/ false)
                    && !list_move_horizontal(state, /*forward=*/ false))
            {
                state.cursor.move_left(&state.buffer);
            }
            sync_preferred_visual(state, viewport_width);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveRight => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            if state.mode == Mode::Raw
                || (!table_move_horizontal(state, /*forward=*/ true)
                    && !list_move_horizontal(state, /*forward=*/ true))
            {
                state.cursor.move_right(&state.buffer);
            }
            sync_preferred_visual(state, viewport_width);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveUp => {
            if state.mode == Mode::Preview {
                state.scroll_up(1);
                return false;
            }
            state.selection = None;
            if state.mode == Mode::Raw {
                // Plain line step — don't skip the alignment row.
                if state.visual_line_nav && viewport_width > 0 {
                    state.move_up_visual(viewport_width);
                } else {
                    state.cursor.move_up(&state.buffer);
                }
            } else if !try_move_cell_vertical(
                state,
                /*down=*/ false,
                viewport_height,
                viewport_width,
            ) {
                move_line_skipping_alignment(state, /*down=*/ false, viewport_width);
            }
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveDown => {
            if state.mode == Mode::Preview {
                state.scroll_down(1, viewport_height);
                return false;
            }
            state.selection = None;
            if state.mode == Mode::Raw {
                if state.visual_line_nav && viewport_width > 0 {
                    state.move_down_visual(viewport_width);
                } else {
                    state.cursor.move_down(&state.buffer);
                }
            } else if !try_move_cell_vertical(
                state,
                /*down=*/ true,
                viewport_height,
                viewport_width,
            ) {
                move_line_skipping_alignment(state, /*down=*/ true, viewport_width);
            }
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveWordLeft => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            state.cursor.move_word_left(&state.buffer);
            sync_preferred_visual(state, viewport_width);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveWordRight => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            state.cursor.move_word_right(&state.buffer);
            sync_preferred_visual(state, viewport_width);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveLineStart => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            state.cursor.move_line_start(&state.buffer);
            sync_preferred_visual(state, viewport_width);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveLineEnd => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            state.cursor.move_line_end(&state.buffer);
            sync_preferred_visual(state, viewport_width);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }
        Action::MoveDocStart => {
            state.selection = None;
            state.cursor.move_doc_start();
            state.update_cursor_block();
            if state.typewriter_active() {
                state.recenter_cursor(viewport_height, viewport_width);
            } else {
                state.scroll_to_top();
            }
        }
        Action::MoveDocEnd => {
            state.selection = None;
            state.cursor.move_doc_end(&state.buffer);
            state.update_cursor_block();
            state.scroll_to_bottom(viewport_height, viewport_width);
            state.ensure_cursor_visible(viewport_height, viewport_width);
        }

        // ── Selection ─────────────────────────────────────────────
        Action::SelectLeft => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            let anchor = state
                .selection
                .map(|s| s.anchor)
                .unwrap_or(state.cursor.offset);
            state.cursor.move_left(&state.buffer);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
            state.selection = Some(Selection {
                anchor,
                active: state.cursor.offset,
            });
        }
        Action::SelectRight => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            let anchor = state
                .selection
                .map(|s| s.anchor)
                .unwrap_or(state.cursor.offset);
            state.cursor.move_right(&state.buffer);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
            state.selection = Some(Selection {
                anchor,
                active: state.cursor.offset,
            });
        }
        Action::SelectUp => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            let anchor = state
                .selection
                .map(|s| s.anchor)
                .unwrap_or(state.cursor.offset);
            state.cursor.move_up(&state.buffer);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
            state.selection = Some(Selection {
                anchor,
                active: state.cursor.offset,
            });
        }
        Action::SelectDown => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            let anchor = state
                .selection
                .map(|s| s.anchor)
                .unwrap_or(state.cursor.offset);
            state.cursor.move_down(&state.buffer);
            state.update_cursor_block();
            state.ensure_cursor_visible(viewport_height, viewport_width);
            state.selection = Some(Selection {
                anchor,
                active: state.cursor.offset,
            });
        }
        Action::SelectPageUp => {
            select_page(state, /*down=*/ false, viewport_height, viewport_width);
        }
        Action::SelectPageDown => {
            select_page(state, /*down=*/ true, viewport_height, viewport_width);
        }
        Action::SelectAll => {
            if state.mode == Mode::Preview {
                // Preview selects rendered text, so span the whole rendered line list.
                let lines = &state.parsed.lines;
                if !lines.is_empty() {
                    let last = lines.len() - 1;
                    let last_col: usize = lines[last]
                        .spans
                        .iter()
                        .map(|s| s.content.chars().count())
                        .sum();
                    state.visual_selection = Some(crate::document::VisualSelection::span(
                        (0, 0),
                        (last, last_col),
                    ));
                }
                return false;
            }
            state.selection = Some(Selection {
                anchor: 0,
                active: state.buffer.len_chars(),
            });
            state.cursor.move_doc_end(&state.buffer);
        }

        // ── Scrolling ─────────────────────────────────────────────
        Action::ScrollUp => {
            if !state.typewriter_scroll_by(-1, viewport_height, viewport_width) {
                state.scroll_up(1);
            }
        }
        Action::ScrollDown => {
            if !state.typewriter_scroll_by(1, viewport_height, viewport_width) {
                state.scroll_down(1, viewport_height);
            }
            state.clamp_cursor_to_viewport_top();
        }
        Action::ScrollPageUp => {
            if !state.typewriter_scroll_by(
                -(viewport_height as isize),
                viewport_height,
                viewport_width,
            ) {
                state.scroll_up(viewport_height);
            }
        }
        Action::ScrollPageDown => {
            if !state.typewriter_scroll_by(
                viewport_height as isize,
                viewport_height,
                viewport_width,
            ) {
                state.scroll_down(viewport_height, viewport_height);
            }
            state.clamp_cursor_to_viewport_top();
        }
        Action::ScrollToTop => {
            if !state.typewriter_scroll_to_min(viewport_height, viewport_width) {
                state.scroll_to_top();
            }
        }
        Action::ScrollToBottom => {
            if !state.typewriter_scroll_to_bottom(viewport_height, viewport_width) {
                state.scroll_to_bottom(viewport_height, viewport_width);
            }
        }

        // ── Editing ───────────────────────────────────────────────
        Action::InsertChar(ch) => {
            if state.mode == Mode::Preview {
                // First keypress from Preview enters edit mode but does not insert.
                sync_cursor_to_scroll(state, viewport_height, viewport_width);
                state.mode = Mode::Rendered;
                if state.typewriter_active() {
                    state.recenter_cursor(viewport_height, viewport_width);
                }
                return false;
            }
            // `|` inside a table cell is escaped so it doesn't split the cell.
            if ch == '|' && cursor_in_table(state) {
                insert_text(state, "\\|");
            } else {
                insert_text(state, &ch.to_string());
            }
        }
        Action::InsertTab => {
            if state.mode == Mode::Preview {
                sync_cursor_to_scroll(state, viewport_height, viewport_width);
                state.mode = Mode::Rendered;
                if state.typewriter_active() {
                    state.recenter_cursor(viewport_height, viewport_width);
                }
                return false;
            }
            // Tab dispatches by context: next table cell, else indent the list item, else spaces.
            if cursor_in_table(state) {
                table_next_cell(state, viewport_height, viewport_width);
            } else if !list_indent(state) {
                let indent: String = " ".repeat(crate::constants::INDENT_WIDTH);
                insert_text(state, &indent);
            }
        }
        Action::Newline => {
            if state.mode == Mode::Preview {
                sync_cursor_to_scroll(state, viewport_height, viewport_width);
                state.mode = Mode::Rendered;
                if state.typewriter_active() {
                    state.recenter_cursor(viewport_height, viewport_width);
                }
                return false;
            }
            // Enter inside a table steps down a row, appending one on the last data row.
            if cursor_in_table(state) {
                table_next_row(state, viewport_height, viewport_width);
            } else if !list_handle_newline(state) {
                insert_text(state, "\n");
            }
        }
        Action::DeleteCharBack => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if let Some(sel) = state.selection.take() {
                delete_selection(state, sel);
            } else if state.mode == Mode::Rendered && list_backspace_consumes_marker(state) {
                // Handled: the whole marker was deleted as a single atomic edit.
            } else if state.cursor.offset > 0 {
                // Whole grapheme cluster, so ZWJ sequences and combining marks leave no fragments.
                let end = state.cursor.offset;
                let offset = prev_grapheme_offset(&state.buffer, end);
                let removed = state.buffer.slice_to_string(offset, end);
                state.apply_delta(EditDelta {
                    offset,
                    removed,
                    inserted: String::new(),
                });
            }
        }
        Action::DeleteCharForward => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if let Some(sel) = state.selection.take() {
                delete_selection(state, sel);
            } else if state.cursor.offset < state.buffer.len_chars() {
                let offset = state.cursor.offset;
                let end = next_grapheme_offset(&state.buffer, offset);
                let removed = state.buffer.slice_to_string(offset, end);
                state.apply_delta(EditDelta {
                    offset,
                    removed,
                    inserted: String::new(),
                });
            }
        }
        Action::DeleteWordBack => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            let end = state.cursor.offset;
            let mut temp = state.cursor;
            temp.move_word_left(&state.buffer);
            let start = temp.offset;
            if start < end {
                let removed = state.buffer.slice_to_string(start, end);
                state.cursor.offset = start;
                state.cursor.preferred_col = state.cursor.cell_col(&state.buffer);
                state.apply_delta(EditDelta {
                    offset: start,
                    removed,
                    inserted: String::new(),
                });
            }
        }
        Action::DeleteWordForward => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            let start = state.cursor.offset;
            let mut temp = state.cursor;
            temp.move_word_right(&state.buffer);
            let end = temp.offset;
            if start < end {
                let removed = state.buffer.slice_to_string(start, end);
                state.apply_delta(EditDelta {
                    offset: start,
                    removed,
                    inserted: String::new(),
                });
            }
        }
        Action::DeleteLine => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            state.selection = None;
            let (line, _) = state.cursor.line_col(&state.buffer);
            let start = state.buffer.line_to_char(line);
            let end = if line + 1 < state.buffer.line_count() {
                state.buffer.line_to_char(line + 1)
            } else {
                state.buffer.len_chars()
            };
            if start < end {
                let removed = state.buffer.slice_to_string(start, end);
                state.cursor.offset = start.min(state.buffer.len_chars().saturating_sub(1));
                state.apply_delta(EditDelta {
                    offset: start,
                    removed,
                    inserted: String::new(),
                });
            }
        }

        // ── History ───────────────────────────────────────────────
        Action::Undo => {
            if let Some(offset) = state.history.undo(&mut state.buffer) {
                state.cursor.offset = offset.min(state.buffer.len_chars());
                // Its offsets are into the text just replaced.
                state.selection = None;
                state.refresh_parsed();
                // Before the scroll below: an undo may land in a collapsed section.
                state.expand_details_at_cursor();
                // Don't clear dirty here: the buffer may still differ from disk.
                state.ensure_cursor_visible(viewport_height, viewport_width);
            }
        }
        Action::Redo => {
            if let Some(offset) = state.history.redo(&mut state.buffer) {
                state.cursor.offset = offset.min(state.buffer.len_chars());
                state.selection = None;
                state.refresh_parsed();
                state.expand_details_at_cursor();
                state.ensure_cursor_visible(viewport_height, viewport_width);
            }
        }

        // ── Clipboard ─────────────────────────────────────────────
        Action::Copy => {
            // Preview selects rendered characters (no Markdown markers); the editing modes
            // select raw buffer text.  Copy whichever the user actually sees.
            let text = if state.mode == Mode::Preview {
                // An empty one is only the anchor a click left behind.
                if let Some(vs) = state.visual_selection.filter(|vs| !vs.is_empty()) {
                    crate::editor::mouse_ops::visual_selection_to_rendered_text(
                        vs,
                        &state.parsed.lines,
                    )
                } else {
                    state
                        .parsed
                        .lines
                        .get(state.scroll)
                        .map(|line| {
                            line.spans
                                .iter()
                                .flat_map(|s| s.content.chars())
                                .collect::<String>()
                        })
                        .unwrap_or_default()
                }
            } else if let Some(sel) = &state.selection {
                sel.selected_text(&state.buffer)
            } else {
                let (line, _) = state.cursor.line_col(&state.buffer);
                state.buffer.line(line).unwrap_or_default()
            };
            copy_to_clipboard(state, text);
        }
        Action::Cut => {
            if let Some(sel) = state.selection.take() {
                let text = sel.selected_text(&state.buffer);
                copy_to_clipboard(state, text.clone());
                delete_selection_text(state, &sel);
            } else {
                let (line, _) = state.cursor.line_col(&state.buffer);
                let start = state.buffer.line_to_char(line);
                let end = if line + 1 < state.buffer.line_count() {
                    state.buffer.line_to_char(line + 1)
                } else {
                    state.buffer.len_chars()
                };
                if start < end {
                    let text = state.buffer.slice_to_string(start, end);
                    copy_to_clipboard(state, text.clone());
                    state.cursor.offset = start;
                    state.apply_delta(EditDelta {
                        offset: start,
                        removed: text,
                        inserted: String::new(),
                    });
                }
            }
        }
        // The App intercepts `Paste` to read the OS clipboard and calls `paste_text` itself;
        // reaching here means there is no App (a direct `apply`), so paste the kill-ring.
        Action::Paste => {
            let text = state.kill_ring.clone();
            paste_text(state, &text, viewport_height, viewport_width);
        }

        // ── Formatting ────────────────────────────────────────────
        Action::BoldSelection => toggle_wrap(state, "**"),
        Action::ItalicizeSelection => toggle_wrap(state, "*"),
        Action::InlineCodeSelection => toggle_wrap(state, "`"),
        Action::StrikethroughSelection => toggle_wrap(state, "~~"),
        Action::HighlightSelection => toggle_wrap(state, "=="),

        // ── File operations ───────────────────────────────────────
        // `Action::Save` is intercepted by `App::handle_app_action`
        // before this dispatch is reached — see `App::save_buffer`
        // for the single call site of `Buffer::save_file`.
        // ── List editing ─────────────────────────────────────────
        Action::ToggleCheckbox => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            list_toggle_checkbox(state);
        }

        // ── Collapsible sections ─────────────────────────────────
        // View state, not an edit: neither enters edit mode.
        Action::ToggleDetails => {
            state.toggle_details_at_cursor();
        }
        Action::ToggleAllDetails => state.toggle_all_details(viewport_width),

        // ── Table editing ────────────────────────────────────────
        Action::TableNextCell => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if cursor_in_table(state) {
                table_next_cell(state, viewport_height, viewport_width);
            }
        }
        Action::TablePrevCell => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if cursor_in_table(state) {
                table_prev_cell(state, viewport_height, viewport_width);
            } else {
                // Shift+Tab in a list outdents the current item by one level
                // (removes up to `INDENT_WIDTH` leading spaces).  Outside a
                // list it's a no-op.
                list_outdent(state);
            }
        }
        Action::TableNextRow => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if cursor_in_table(state) {
                table_next_row(state, viewport_height, viewport_width);
            }
        }
        Action::TablePrevRow => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if cursor_in_table(state) {
                table_prev_row(state, viewport_height, viewport_width);
            }
        }
        Action::TableMoveRowUp => {
            table_move_row(state, /*down=*/ false, viewport_height, viewport_width);
        }
        Action::TableMoveRowDown => {
            table_move_row(state, /*down=*/ true, viewport_height, viewport_width);
        }
        Action::TableMoveColumnLeft => {
            table_move_column(
                state,
                /*right=*/ false,
                viewport_height,
                viewport_width,
            );
        }
        Action::TableMoveColumnRight => {
            table_move_column(state, /*right=*/ true, viewport_height, viewport_width);
        }
        Action::TableInsertRowAbove => {
            table_insert_row(
                state,
                /*below=*/ false,
                viewport_height,
                viewport_width,
            );
        }
        Action::TableInsertRowBelow => {
            table_insert_row(state, /*below=*/ true, viewport_height, viewport_width);
        }
        Action::TableInsertColumnLeft => {
            table_insert_column(
                state,
                /*right=*/ false,
                viewport_height,
                viewport_width,
            );
        }
        Action::TableInsertColumnRight => {
            table_insert_column(state, /*right=*/ true, viewport_height, viewport_width);
        }
        Action::TableDeleteRow => {
            table_delete_row(state, viewport_height, viewport_width);
        }
        Action::TableDeleteColumn => {
            table_delete_column(state, viewport_height, viewport_width);
        }
        Action::TableInsertBreak => {
            enter_edit_if_preview(state, viewport_height, viewport_width);
            if cursor_in_table(state) {
                // A GFM `<br>` breaks the line without terminating the row.
                insert_text(state, "<br>");
            } else {
                insert_text(state, "\n");
            }
        }
        _ => {}
    }

    // A backstop for any path above that moves the cursor without `update_cursor_block` (which
    // runs the same check): the cursor never rests inside a collapsed `<details>` body.
    state.expand_details_at_cursor();

    // Keep any surrounding ordered list's source numbering monotonic.  Skipped for Undo/Redo
    // (they must stay exact inverses) and outside Rendered (Raw is deliberately raw).
    let edited = state.buffer.len_chars() != buffer_len_before
        || state.history.undo_depth() != history_depth_before;
    if !suppress_autonumber && state.mode == Mode::Rendered && edited {
        list_renumber_at_cursor(state);
    }

    // An action may have parked the cursor on a list marker (`DeleteLine` lands it on the next
    // line's marker); snap onto the content so the next keystroke goes where the caret is drawn.
    // Not in Raw, where the cursor is expected to reach every byte.
    if state.mode == Mode::Rendered && !suppress_autonumber {
        clamp_cursor_out_of_marker(state);
    }

    // Pure edit actions can push the cursor onto a newly-wrapped row past the viewport bottom;
    // the movement arms above already handle navigation.  In Rendered, `ensure_cursor_visible`
    // detects wrap from `parsed.lines`, which an in-line edit leaves stale — flush first.  Raw
    // reads the live buffer, so it needs no flush.
    if edited && state.mode != Mode::Preview {
        if state.mode != Mode::Raw {
            state.flush_parsed_if_dirty();
        }
        state.ensure_cursor_visible(viewport_height, viewport_width);
    }

    false
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// The single door out of Preview into an editing mode, used by every mutating action.
///
/// The `readonly` guard here is the mode-level backstop, twin of [`EditorState::apply_delta`]'s
/// text-level one: refusing the transition makes every call site a no-op at once, so read-only is
/// *made* rather than maintained by auditing each mutating path.
fn enter_edit_if_preview(state: &mut EditorState, viewport_height: usize, viewport_width: usize) {
    if state.readonly {
        return;
    }
    if state.mode == Mode::Preview {
        sync_cursor_to_scroll(state, viewport_height, viewport_width);
        state.mode = Mode::Rendered;
        state.visual_selection = None;
        if state.typewriter_active() {
            state.recenter_cursor(viewport_height, viewport_width);
        }
    }
}

/// Extend the selection by up to one viewport of visual rows.
///
/// Steps like the arrow keys do, so the preferred column, hidden blocks and collapsed `<details>`
/// bodies are handled the same way, but measures the distance in visual rows: a page of wrapped
/// paragraphs is far fewer buffer lines than rows.  A step that would overshoot the page is
/// undone unless it is the only one, so no text is selected without having been on screen but a
/// block taller than the viewport can still be crossed.
fn select_page(state: &mut EditorState, down: bool, viewport_height: usize, viewport_width: usize) {
    enter_edit_if_preview(state, viewport_height, viewport_width);
    if state.mode == Mode::Preview {
        // A read-only document stays in Preview, where a buffer selection would be invisible.
        if down {
            state.scroll_down(viewport_height, viewport_height);
        } else {
            state.scroll_up(viewport_height);
        }
        return;
    }

    let anchor = state
        .selection
        .map(|s| s.anchor)
        .unwrap_or(state.cursor.offset);
    let page = viewport_height.max(1);
    let start_row = state.cursor_visual_row(viewport_width);
    for step in 0..page {
        let before = state.cursor;
        state.move_cursor_line(down, state.visual_line_nav, viewport_width);
        if state.cursor.offset == before.offset {
            break;
        }
        let moved = state.cursor_visual_row(viewport_width).abs_diff(start_row);
        if moved > page && step > 0 {
            state.cursor = before;
        }
        if moved >= page {
            break;
        }
    }
    state.update_cursor_block();
    state.ensure_cursor_visible(viewport_height, viewport_width);
    state.selection = Some(Selection {
        anchor,
        active: state.cursor.offset,
    });
}

/// Under visual-line nav, restate `preferred_col` in visual columns so subsequent vertical moves
/// aim at the column the user sees rather than the raw one.
fn sync_preferred_visual(state: &mut EditorState, viewport_width: usize) {
    if state.visual_line_nav && viewport_width > 0 {
        state.cursor.preferred_col = state.current_visual_col(viewport_width);
    }
}

/// Move the cursor to the source position at the top of the viewport, unless it is already on
/// screen.  Called on the Preview → editing transition so the cursor appears where the user is
/// looking and the view stays put.
fn sync_cursor_to_scroll(state: &mut EditorState, viewport_height: usize, viewport_width: usize) {
    state.cursor.offset = synced_cursor_offset(state, viewport_height, viewport_width);
}

/// Where [`sync_cursor_to_scroll`] would put the cursor, without moving it.  Both the on-screen
/// test and the fallback are in `scroll`'s units — wrapped visual rows at `viewport_width`.
fn synced_cursor_offset(
    state: &EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> usize {
    let width = viewport_width.max(1);
    // The cursor's own row, not its block's first: a cursor in the visible part of a block that
    // starts above the viewport stays where it is.
    let cursor_row = state.cursor_visual_row(width);
    if (state.scroll..state.scroll + viewport_height).contains(&cursor_row) {
        return state.cursor.offset;
    }
    state.scroll_anchor_offset(width)
}

/// Coalesced version of a run of `Action::InsertChar` events: a held-key autorepeat burst becomes
/// one delta, one history entry, and one `parsed_version` bump instead of N.  Applies the same
/// table-pipe escaping as the per-keystroke path.
///
/// Preconditions, enforced by the dispatcher's run-membership predicate: `chars` non-empty,
/// `state.mode != Mode::Preview` (Preview's first keystroke only transitions), `selection` is
/// `None` (a selection-deleting insert ends its own run).
pub fn apply_insert_run(
    state: &mut EditorState,
    chars: &[char],
    viewport_height: usize,
    viewport_width: usize,
) {
    if chars.is_empty() {
        return;
    }
    let in_table = cursor_in_table(state);
    let mut text = String::with_capacity(chars.len());
    for &ch in chars {
        if ch == '|' && in_table {
            text.push_str("\\|");
        } else {
            text.push(ch);
        }
    }
    insert_text(state, &text);

    // Mirror the post-action upkeep from `apply()`.
    if state.mode == Mode::Rendered {
        list_renumber_at_cursor(state);
        clamp_cursor_out_of_marker(state);
    }
    if state.mode != Mode::Raw {
        state.flush_parsed_if_dirty();
    }
    state.ensure_cursor_visible(viewport_height, viewport_width);
}

/// Coalesced delete run: removes `count` graphemes in one delta.  Same preconditions as
/// [`apply_insert_run`], plus `count >= 1`.
///
/// List-marker and task-checkbox erase are deliberately absent — they are one-shot transitions,
/// so the dispatcher routes the first delete through `apply()` (where
/// `list_backspace_consumes_marker` runs) and only later events into this run.
pub fn apply_delete_run(
    state: &mut EditorState,
    count: usize,
    backward: bool,
    viewport_height: usize,
    viewport_width: usize,
) {
    if count == 0 {
        return;
    }
    let buffer_len = state.buffer.len_chars();
    let (start, end) = if backward {
        let mut off = state.cursor.offset;
        for _ in 0..count {
            if off == 0 {
                break;
            }
            off = prev_grapheme_offset(&state.buffer, off);
        }
        (off, state.cursor.offset)
    } else {
        let mut off = state.cursor.offset;
        for _ in 0..count {
            if off >= buffer_len {
                break;
            }
            off = next_grapheme_offset(&state.buffer, off);
        }
        (state.cursor.offset, off)
    };
    if start >= end {
        return;
    }
    let removed = state.buffer.slice_to_string(start, end);
    // `apply_delta` lands the cursor at `start`, correct for both directions — no pre-set needed.
    state.apply_delta(EditDelta {
        offset: start,
        removed,
        inserted: String::new(),
    });

    if state.mode == Mode::Rendered {
        list_renumber_at_cursor(state);
        clamp_cursor_out_of_marker(state);
    }
    if state.mode != Mode::Raw {
        state.flush_parsed_if_dirty();
    }
    state.ensure_cursor_visible(viewport_height, viewport_width);
}

/// Insert `text` at the current cursor position, pushing through history.
fn insert_text(state: &mut EditorState, text: &str) {
    let offset = state.cursor.offset;
    if let Some(sel) = state.selection.take() {
        let (start, end) = sel.range();
        let removed = state
            .buffer
            .slice_to_string(start, end.min(state.buffer.len_chars()));
        state.cursor.offset = start;
        state.apply_delta(EditDelta {
            offset: start,
            removed,
            inserted: text.to_owned(),
        });
    } else {
        state.apply_delta(EditDelta {
            offset,
            removed: String::new(),
            inserted: text.to_owned(),
        });
    }
}

/// Delete the text in `sel` from the buffer.
fn delete_selection(state: &mut EditorState, sel: Selection) {
    delete_selection_text(state, &sel);
}

fn delete_selection_text(state: &mut EditorState, sel: &Selection) {
    let (start, end) = sel.range();
    let end = end.min(state.buffer.len_chars());
    if start < end {
        let removed = state.buffer.slice_to_string(start, end);
        state.cursor.offset = start;
        state.apply_delta(EditDelta {
            offset: start,
            removed,
            inserted: String::new(),
        });
    }
}

/// Wrap the active selection in `marker`, or unwrap it when the selection is already exactly that
/// emphasis (markers inside the selection, or immediately outside it).  Re-selects the inner text
/// so wraps can be chained.  No-op without a non-empty selection, as in Preview.
///
/// Multi-line selections are refused: CommonMark emphasis can't cross a blank line, so wrapping
/// would only emit literal asterisks.  Selections containing other inline formatting are wrapped
/// verbatim — doing better needs an AST-aware transform.
fn toggle_wrap(state: &mut EditorState, marker: &str) {
    let Some(sel) = state.selection else {
        return;
    };
    let (start, end) = sel.range();
    let end = end.min(state.buffer.len_chars());
    if start >= end {
        return;
    }
    let text = state.buffer.slice_to_string(start, end);
    if text.contains('\n') {
        return;
    }

    // Markers are ASCII, so byte length == char count: valid for both rope offsets and slicing.
    let mlen = marker.len();

    let (remove_start, removed, inserted, inner_start, inner_len) =
        if is_marker_wrapped(&text, marker) {
            // Selection includes the markers: `**x**` → `x`.
            let inner = text[mlen..text.len() - mlen].to_string();
            let n = inner.chars().count();
            (start, text, inner, start, n)
        } else if outside_wrapped(&state.buffer, start, end, marker) {
            // Markers sit just outside the selection: `x` within `**x**` → `x`.
            let removed = state.buffer.slice_to_string(start - mlen, end + mlen);
            let n = text.chars().count();
            (start - mlen, removed, text, start - mlen, n)
        } else {
            // Plain wrap: `x` → `**x**`.
            let n = text.chars().count();
            let inserted = format!("{marker}{text}{marker}");
            (start, text, inserted, start + mlen, n)
        };

    state.apply_delta(EditDelta {
        offset: remove_start,
        removed,
        inserted,
    });

    let inner_end = inner_start + inner_len;
    state.selection = Some(Selection {
        anchor: inner_start,
        active: inner_end,
    });
    state.cursor.offset = inner_end;
}

/// True when `text` is *exactly* `marker…marker` with no further `marker` in between.  Italic
/// (`*`) rejects the bold case so toggling italic over bold wraps rather than stripping one bold
/// marker, and the interior check stops `**a** and **b**` from unwrapping into malformed markdown.
fn is_marker_wrapped(text: &str, marker: &str) -> bool {
    let mlen = marker.len();
    if text.len() < 2 * mlen || !text.starts_with(marker) || !text.ends_with(marker) {
        return false;
    }
    if marker == "*" && (text.starts_with("**") || text.ends_with("**")) {
        return false;
    }
    // Reject interior markers — `**x**` unwraps, but `**a** and **b**` must not.
    !text[mlen..text.len() - mlen].contains(marker)
}

/// True when `marker` sits immediately outside `[start, end)` on both sides.  Rejects the bold
/// case for italic, same rule as [`is_marker_wrapped`].
fn outside_wrapped(buf: &Buffer, start: usize, end: usize, marker: &str) -> bool {
    let mlen = marker.len();
    if start < mlen || end + mlen > buf.len_chars() {
        return false;
    }
    if buf.slice_to_string(start - mlen, start) != marker
        || buf.slice_to_string(end, end + mlen) != marker
    {
        return false;
    }
    if marker == "*" {
        // A `*` beyond the candidate marker means the real markers are `**`, not `*`.
        let bold_before = start >= 2 && buf.slice_to_string(start - 2, start - 1) == "*";
        let bold_after = end + 2 <= buf.len_chars() && buf.slice_to_string(end + 1, end + 2) == "*";
        if bold_before || bold_after {
            return false;
        }
    }
    true
}

/// Put `text` in the kill-ring and stage it for the OS clipboard.
///
/// `edit_ops` never touches the OS: the App drains
/// [`EditorState::pending_clipboard_write`] after the action and writes it through its
/// [`crate::clipboard::ClipboardSource`], the single place the OS clipboard is reached.  Empty
/// text is dropped, so copying an empty line never overwrites what another program has put on
/// the clipboard since.
fn copy_to_clipboard(state: &mut EditorState, text: String) {
    if text.is_empty() {
        return;
    }
    state.pending_clipboard_write = Some(text.clone());
    state.kill_ring = text;
}

/// Insert `text` at the cursor (or over the selection) as if pasted.  Every paste lands here: the
/// App reads the clipboard (or takes a bracketed paste's text) and hands the text down, so this
/// module never reaches the OS.
pub fn paste_text(
    state: &mut EditorState,
    text: &str,
    viewport_height: usize,
    viewport_width: usize,
) {
    if text.is_empty() {
        return;
    }
    // Collapse external CRLF so the rope invariant holds and a CRLF save does not double the
    // `\r`.  The kill-ring is already `\n`-only.
    let text = crate::document::buffer::normalize_newlines(text.to_owned());
    let text = text.as_str();
    let buffer_len_before = state.buffer.len_chars();
    let history_depth_before = state.history.undo_depth();

    enter_edit_if_preview(state, viewport_height, viewport_width);
    if let Some(sel) = state.selection.take() {
        let (start, end) = sel.range();
        let removed = state
            .buffer
            .slice_to_string(start, end.min(state.buffer.len_chars()));
        state.cursor.offset = start;
        state.apply_delta(EditDelta {
            offset: start,
            removed,
            inserted: text.to_owned(),
        });
    } else {
        insert_text(state, text);
    }

    let edited = state.buffer.len_chars() != buffer_len_before
        || state.history.undo_depth() != history_depth_before;
    if state.mode == Mode::Rendered && edited {
        list_renumber_at_cursor(state);
    }
    if state.mode == Mode::Rendered {
        clamp_cursor_out_of_marker(state);
    }
    state.ensure_cursor_visible(viewport_height, viewport_width);
}

/// [`table_edit::insert_table`] applied to `EditorState`, landing the cursor in the new table's
/// first header cell.  Inserts unconditionally: the App-level handler runs the location
/// pre-flight before opening the modal.
pub fn insert_table_at_cursor(
    state: &mut EditorState,
    rows: usize,
    cols: usize,
    viewport_height: usize,
    viewport_width: usize,
) {
    enter_edit_if_preview(state, viewport_height, viewport_width);
    let source = state.buffer.contents();
    let cursor_byte = cursor_byte(state);
    // A typing burst defers the re-parse; the item columns come from a fresh one.
    state.flush_parsed_if_dirty();
    let parsed = &state.parsed;
    let indent = table_edit::blank_line_indent(&source, cursor_byte, |above| {
        row_map::item_content_cols(parsed, parsed.byte_to_line(above))
    });
    let (byte_delta, cursor_target) =
        table_edit::insert_table(&source, cursor_byte, rows, cols, indent);
    apply_byte_delta(state, byte_delta, cursor_target);
    state.ensure_cursor_visible(viewport_height, viewport_width);
}

/// Placeholder shared by the image / link snippets, left selected after insert so the user's next
/// keystrokes replace it.
pub const URL_PLACEHOLDER: &str = "file path or URL";

/// True when the block under the cursor can host inline Markdown, i.e. an image or link snippet
/// there parses as markup rather than literal text.
///
/// Classification is by *top-level* block, so a code fence nested in a list item is not detected —
/// the same fidelity as the other location guards (`cursor_line_is_blank`, `cursor_in_table`).
// Library-only: the binary reaches the offset-based guard directly; this wrapper exists for the
// block-classification integration tests.
#[allow(dead_code)]
pub fn cursor_block_allows_inline_markdown(state: &mut EditorState) -> bool {
    let offset = state.cursor.offset;
    block_allows_inline_markdown_at(state, offset)
}

/// Offset-based body of [`cursor_block_allows_inline_markdown`]: a wrapping insert lands at the
/// selection start, not the cursor.
fn block_allows_inline_markdown_at(state: &mut EditorState, char_offset: usize) -> bool {
    use crate::markdown::Block;
    // A typing burst defers the re-parse; flush so classification sees fresh ranges.
    state.flush_parsed_if_dirty();
    let byte = state.buffer.rope().char_to_byte(char_offset);
    // A `<details>` section's tag lines are HTML, however its body is classified.
    if state.parsed.details.iter().any(|d| d.on_tag_line(byte)) {
        return false;
    }
    let Some(block) = state.parsed.real_block_for_byte(byte) else {
        // Blank line or EOF: the snippet becomes its own paragraph, ideal for an image.
        return true;
    };
    !matches!(
        block,
        Block::CodeBlock { .. }
            | Block::Html(..)
            | Block::HtmlComment(..)
            | Block::HorizontalRule { .. }
            | Block::ImageBlock { .. }
            // Frontmatter is YAML / TOML: inline Markdown there is corruption, not emphasis.
            | Block::MetadataBlock { .. }
    )
}

/// Insert an image snippet at the cursor.  See [`insert_inline_snippet`] for the behavior.
pub fn insert_image_at_cursor(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    insert_inline_snippet(
        state,
        "!",
        "alt text",
        SnippetUrl::Placeholder,
        viewport_height,
        viewport_width,
    )
}

/// Insert a link snippet at the cursor.  See [`insert_inline_snippet`] for the behavior.
pub fn insert_link_at_cursor(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    insert_inline_snippet(
        state,
        "",
        "link text",
        SnippetUrl::Placeholder,
        viewport_height,
        viewport_width,
    )
}

/// Insert `![](url)` at the cursor, with the cursor landing in the empty `[]`, ready for alt text.
/// A single-line selection becomes the alt text instead, and the cursor then lands past the
/// reference.  Used by the clipboard paste flow, where the path is already known.
/// Returns `false`, inserting nothing, where [`can_insert_image_reference`] refuses.
///
/// In a top-level paragraph (or on a blank line) the reference is framed as a paragraph of its
/// own (see [`frame_own_paragraph`]), which is what makes it a block image.  Inside a container
/// — a table, list, blockquote or footnote definition — it goes in inline, exactly where the
/// cursor is: the framing's blank lines would end the container (a table cell holds only inline
/// content, and an unindented paragraph after a blank line leaves a list, quote or footnote),
/// while an inline image is valid in all of them.  `url` is written through
/// [`crate::markdown::escape_destination`] — or, in a container,
/// [`crate::markdown::escape_destination_in_table`], so a `|` can't end a cell — so any path is
/// safe to pass.
pub fn insert_image_reference_at_cursor(
    state: &mut EditorState,
    url: &str,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    use crate::markdown::Block;
    if !can_insert_image_reference(state, viewport_height, viewport_width) {
        return false;
    }
    let byte =
        state
            .buffer
            .rope()
            .char_to_byte(snippet_anchor(state, viewport_height, viewport_width));
    let url = match state.parsed.real_block_for_byte(byte) {
        // `real_block_for_byte` names the outermost block, so a list, quote or footnote may hold
        // a table it doesn't show: escape `|` in all of them.  `\|` is a valid escape anywhere.
        Some(
            Block::Table { .. }
            | Block::List { .. }
            | Block::BlockQuote { .. }
            | Block::FootnoteDefinition { .. },
        ) => SnippetUrl::Inline(crate::markdown::escape_destination_in_table(url)),
        _ => SnippetUrl::OwnParagraph(crate::markdown::escape_destination(url)),
    };
    insert_inline_snippet(state, "!", "", url, viewport_height, viewport_width)
}

/// Whether [`insert_image_reference_at_cursor`] would insert here: the paste flow asks before it
/// writes the image, so a refusal leaves no orphan file behind.  Refused wherever an inline
/// snippet is, and in a heading too: CommonMark allows an image there, but a pasted screenshot
/// in a heading is never what the user meant, and framing it as its own paragraph would split
/// the heading in two.
///
/// Moves nothing: in Preview it judges the offset the insert would sync the cursor to.  (`&mut`
/// only to flush a deferred re-parse.)
pub fn can_insert_image_reference(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    let at = snippet_anchor(state, viewport_height, viewport_width);
    if !block_allows_inline_markdown_at(state, at) {
        return false;
    }
    let byte = state.buffer.rope().char_to_byte(at);
    !matches!(
        state.parsed.real_block_for_byte(byte),
        Some(crate::markdown::Block::Heading { .. })
    )
}

/// Where a snippet lands: the start of the selection it wraps, else the cursor — in Preview, where
/// [`sync_cursor_to_scroll`] would move it.
fn snippet_anchor(state: &EditorState, viewport_height: usize, viewport_width: usize) -> usize {
    snippet_wrap(state).map_or_else(
        || {
            if state.mode == Mode::Preview {
                synced_cursor_offset(state, viewport_height, viewport_width)
            } else {
                state.cursor.offset
            }
        },
        |(start, _)| start,
    )
}

/// The single-line selection a snippet wraps, as `(start, text)`.
fn snippet_wrap(state: &EditorState) -> Option<(usize, String)> {
    let sel = state.selection.as_ref()?;
    let (start, end) = sel.range();
    let end = end.min(state.buffer.len_chars());
    if start >= end {
        return None;
    }
    let text = state.buffer.slice_to_string(start, end);
    (!text.contains('\n')).then_some((start, text))
}

/// Frame `reference` as a paragraph of its own, replacing `start..end`: a blank line before it and
/// after it, unless one (or the buffer's edge) is already there.  Returns the text to insert in
/// one delta.
///
/// The parse only promotes an image to a block when it is a paragraph's sole content, so a
/// reference flush against other text — on either side — would stay inline and render as a text
/// placeholder instead of the image.
fn frame_own_paragraph(
    buffer: &crate::document::Buffer,
    start: usize,
    end: usize,
    reference: &str,
) -> String {
    let rope = buffer.rope();
    let len = rope.len_chars();
    let start = start.min(len);
    let end = end.clamp(start, len);
    let at_line_start = start == 0 || rope.char(start - 1) == '\n';
    let above_blank = start < 2 || rope.char(start - 2) == '\n';
    let mut out = String::new();
    if !(at_line_start && above_blank) {
        out.push_str(if at_line_start { "\n" } else { "\n\n" });
    }
    out.push_str(reference);
    if end >= len {
        out.push('\n');
    } else if rope.char(end) != '\n' {
        out.push_str("\n\n");
    } else if end + 1 < len && rope.char(end + 1) != '\n' {
        out.push('\n');
    }
    out
}

/// What an inline snippet puts between its parentheses.
enum SnippetUrl {
    /// [`URL_PLACEHOLDER`], left selected for the user to type over — the image / link snippets.
    Placeholder,
    /// A fixed, already-escaped destination, inserted where the cursor is — the clipboard paste
    /// inside a container block.  The cursor lands in the brackets when they are empty, past the reference
    /// otherwise.
    Inline(String),
    /// As [`Self::Inline`], but framed as a paragraph of its own (see [`frame_own_paragraph`]) so
    /// it parses as a block image — the clipboard paste everywhere else.
    OwnParagraph(String),
}

/// Shared body of the image / link snippet inserts.  Returns `false` — mode, selection and buffer
/// untouched — when the target block can't host inline Markdown (see
/// [`cursor_block_allows_inline_markdown`]); the App-level handler flashes a warning there.
///
/// A single-line selection becomes the visible text and the URL placeholder is left selected;
/// otherwise the whole snippet is inserted with the text placeholder selected.  A multi-line
/// selection is dropped rather than wrapped — link text can't span blocks — so nothing is lost.
///
/// `url` says what goes between the parentheses; see [`SnippetUrl`].
fn insert_inline_snippet(
    state: &mut EditorState,
    prefix: &str,
    text_placeholder: &str,
    url: SnippetUrl,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    // The pre-flight judges where the snippet will land without moving the cursor, so a denied
    // insert leaves the cursor, the mode and the selection alone.
    if !block_allows_inline_markdown_at(
        state,
        snippet_anchor(state, viewport_height, viewport_width),
    ) {
        return false;
    }
    if state.mode == Mode::Preview {
        sync_cursor_to_scroll(state, viewport_height, viewport_width);
    }
    let wrap = snippet_wrap(state);
    state.selection = None;
    enter_edit_if_preview(state, viewport_height, viewport_width);
    // `prefix`, the brackets and the placeholders are ASCII, so byte lengths double as char
    // counts; only the wrapped selection text needs `chars().count()`.
    let (offset, removed, visible_text, select_placeholder_url) = match wrap {
        Some((start, text)) => (start, text.clone(), text, true),
        None => (
            state.cursor.offset,
            String::new(),
            text_placeholder.to_owned(),
            false,
        ),
    };
    let dest = match &url {
        SnippetUrl::Placeholder => URL_PLACEHOLDER,
        SnippetUrl::Inline(url) | SnippetUrl::OwnParagraph(url) => url.as_str(),
    };
    let reference = format!("{prefix}[{visible_text}]({dest})");
    let inserted = if matches!(url, SnippetUrl::OwnParagraph(_)) {
        let end = offset + removed.chars().count();
        frame_own_paragraph(&state.buffer, offset, end, &reference)
    } else {
        reference
    };
    let inserted_len = inserted.chars().count();
    // The framing only ever adds newlines ahead of the reference.
    let lead = inserted.chars().take_while(|&c| c == '\n').count();
    state.cursor.offset = offset;
    state.apply_delta(EditDelta {
        offset,
        removed,
        inserted,
    });
    if matches!(url, SnippetUrl::Placeholder) {
        let (sel_start, sel_len) = if select_placeholder_url {
            (
                offset + prefix.len() + 1 + visible_text.chars().count() + 2,
                URL_PLACEHOLDER.len(),
            )
        } else {
            (offset + prefix.len() + 1, text_placeholder.len())
        };
        let sel_end = sel_start + sel_len;
        state.selection = Some(Selection {
            anchor: sel_start,
            active: sel_end,
        });
        state.cursor.offset = sel_end;
    } else if visible_text.is_empty() {
        state.cursor.offset = offset + lead + prefix.len() + 1;
    } else {
        state.cursor.offset = offset + inserted_len;
    }
    state.cursor.preferred_col = state.cursor.cell_col(&state.buffer);
    state.update_cursor_block();
    state.ensure_cursor_visible(viewport_height, viewport_width);
    true
}

/// Insert an auto-numbered `[^N]` footnote reference at the cursor; the user writes the definition
/// wherever they like.  Until one exists the marker renders as literal text, per CommonMark.
pub fn insert_footnote_at_cursor(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) {
    enter_edit_if_preview(state, viewport_height, viewport_width);
    let source = state.buffer.contents();
    let cursor_byte = cursor_byte(state);
    let (delta, cursor_target) = footnote_edit::insert_footnote(&source, cursor_byte);
    apply_byte_delta(state, delta, cursor_target);
    state.ensure_cursor_visible(viewport_height, viewport_width);
}

/// Re-sequence numeric footnotes into order of first reference, leaving named labels alone.
/// Returns `false` when nothing needed renumbering.
pub fn renumber_footnotes(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    let source = state.buffer.contents();
    let Some(delta) = footnote_edit::renumber_footnotes(&source) else {
        return false;
    };
    let cursor_target = cursor_byte(state);
    apply_byte_delta(state, delta, cursor_target);
    state.ensure_cursor_visible(viewport_height, viewport_width);
    true
}

/// Delete the footnote at the cursor — every reference plus its definition
/// line — and renumber the remainder, as one undoable edit.  Returns
/// `false` when the cursor isn't on a footnote.
pub fn delete_footnote_at_cursor(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> bool {
    let source = state.buffer.contents();
    let cursor_byte = cursor_byte(state);
    let Some(label) = footnote_edit::label_at(&source, cursor_byte) else {
        return false;
    };
    let Some(delta) = footnote_edit::delete_footnote(&source, &label) else {
        return false;
    };
    let cursor_target = delta.offset;
    apply_byte_delta(state, delta, cursor_target);
    state.ensure_cursor_visible(viewport_height, viewport_width);
    true
}

/// Set the cursor to a byte offset, clamped to buffer bounds.
pub(super) fn set_cursor_byte(state: &mut EditorState, target_byte: usize) {
    let source_len = state.buffer.contents().len();
    let clamped = target_byte.min(source_len);
    let char_off = state.buffer.rope().byte_to_char(clamped);
    state.cursor.offset = char_off.min(state.buffer.len_chars());
}

/// The cursor as a byte offset into `buffer.contents()`, for the byte-oriented sibling helpers.
pub(super) fn cursor_byte(state: &EditorState) -> usize {
    state.buffer.rope().char_to_byte(state.cursor.offset)
}

/// One-line vertical move that skips a table's alignment row and hidden blocks, so the cursor
/// never stalls on a structural artifact.  The skip/step logic lives on
/// [`EditorState::move_cursor_line`], shared with vim `j`/`k`.
fn move_line_skipping_alignment(state: &mut EditorState, down: bool, viewport_width: usize) {
    let visual = state.visual_line_nav;
    state.move_cursor_line(down, visual, viewport_width);
}

/// True when the cursor is inside a zero-rendered-line block whose source is an HTML comment, so
/// navigation can skip bytes the user can't see.
///
/// Deliberately narrower than "any zero-own block": suppressed blank lines also have zero own
/// lines but are positions the cursor may legitimately occupy.
pub(super) fn cursor_on_hidden_block(state: &EditorState) -> bool {
    let rope = state.buffer.rope();
    let cursor_byte = rope.char_to_byte(state.cursor.offset);
    let Some(block_idx) = state.parsed.source_map.block_for_byte(cursor_byte) else {
        return false;
    };
    if state.parsed.block_own_line_count(block_idx) > 0 {
        return false;
    }
    let Some(range) = state.parsed.source_map.original_range_for_byte(cursor_byte) else {
        return false;
    };
    let source = state.buffer.contents();
    let end = range.end.min(source.len());
    source[range.start..end].trim_start().starts_with("<!--")
}

/// Walk the cursor forward past hidden (HTML-comment) blocks so rendering can assume its block has
/// at least one rendered line.  Called on the Raw → Rendered transition.
fn snap_cursor_out_of_hidden_block(state: &mut EditorState, viewport_width: usize) {
    let mut safety = 32usize;
    while cursor_on_hidden_block(state) && safety > 0 {
        let prev_offset = state.cursor.offset;
        if state.visual_line_nav && viewport_width > 0 {
            state.move_down_visual(viewport_width);
        } else {
            state.cursor.move_down(&state.buffer);
        }
        if state.cursor.offset == prev_offset {
            // At the buffer's end, nowhere to skip to; the rendered view falls back gracefully.
            break;
        }
        safety -= 1;
    }
}

/// Apply an `EditDelta` whose offsets are **bytes** (as produced by `table_edit` / `list_edit`),
/// converting to rope char offsets.  `cursor_byte_target` is the *post-edit* cursor position and
/// is converted against the mutated rope.
pub(super) fn apply_byte_delta(
    state: &mut EditorState,
    byte_delta: EditDelta,
    cursor_byte_target: usize,
) {
    // Byte → char against the *pre-edit* rope.
    let offset_char = state.buffer.rope().byte_to_char(byte_delta.offset);
    let delta = EditDelta {
        offset: offset_char,
        removed: byte_delta.removed,
        inserted: byte_delta.inserted,
    };
    state.apply_delta(delta);
    let source = state.buffer.contents();
    let clamped_byte = cursor_byte_target.min(source.len());
    let char_off = state.buffer.rope().byte_to_char(clamped_byte);
    state.cursor.offset = char_off.min(state.buffer.len_chars());
    state.cursor.preferred_col = state.cursor.cell_col(&state.buffer);
    state.update_cursor_block();
}

/// [`apply_byte_delta`], but recorded as part of the newest undo entry rather than a step of its
/// own: a follow-up rewrite (list renumbering) that one undo must revert together with the edit
/// that caused it.  `source` is the buffer's current contents, which `byte_delta` is against.
///
/// Falls back to a step of its own when there is no [open](crate::document::History::open_step)
/// entry — none at all, or a barrier recorded since — or when that entry does not describe how
/// `source` came about (its inserted text is not where it says).
fn fold_byte_delta_into_last_step(
    state: &mut EditorState,
    byte_delta: EditDelta,
    source: &str,
    cursor_byte_target: usize,
) {
    if state.readonly {
        return;
    }
    let composed = state.history.open_step().and_then(|last| {
        let rope = state.buffer.rope();
        let offset = rope.try_char_to_byte(last.offset).ok()?;
        if source.get(offset..offset + last.inserted.len()) != Some(last.inserted.as_str()) {
            return None;
        }
        let last_byte = EditDelta {
            offset,
            ..last.clone()
        };
        let composed = EditDelta::compose(&last_byte, &byte_delta, source);
        // Text before the composed span is untouched by both edits, so the offset converts alike.
        Some(EditDelta {
            offset: rope.byte_to_char(composed.offset),
            ..composed
        })
    });
    // Apply the follow-up as a step of its own, then swap the pair for the composed step.
    state.history.break_group();
    apply_byte_delta(state, byte_delta, cursor_byte_target);
    if let Some(composed) = composed {
        state.history.push_composed(composed, state.cursor.offset);
    }
}

// ── List editing helpers ──────────────────────────────────────────────────────
//
// These look up the list at the cursor and route byte-oriented `list_edit` deltas through
// `apply_byte_delta`, mirroring the `table_edit` helpers.

/// Dispatch `Enter` inside a list, returning `true` when the newline was consumed (`false` means
/// the caller inserts a plain newline).  The ladder is the triple-`Enter` list-break gesture:
/// item with content → [`list_edit::continue_item`]; empty item →
/// [`list_edit::space_out_empty_item`]; empty item already preceded by a blank line →
/// [`list_edit::exit_list`], which mid-list completes a two-blank-line break so the parser splits
/// the surviving head and renumbered tail into separate lists.
fn list_handle_newline(state: &mut EditorState) -> bool {
    let Some((source, info)) = current_list(state) else {
        return false;
    };
    let byte = cursor_byte(state);
    let Some(item_idx) = list_edit::cursor_item_idx(&info, byte) else {
        return false;
    };
    let item = &info.items[item_idx];

    // Inside the indent/marker itself: fall through to a plain newline.
    if byte < item.marker_end {
        return false;
    }

    let result = if item.content_is_empty(&source) {
        if list_edit::is_blank_line_above(&source, item.start) {
            list_edit::exit_list(&info, &source, byte)
        } else {
            list_edit::space_out_empty_item(&info, &source, byte)
        }
    } else {
        list_edit::continue_item(&info, &source, byte)
    };

    if let Some(res) = result {
        apply_byte_delta(state, res.delta, res.cursor_byte);
        true
    } else {
        false
    }
}

/// Indent the cursor's list item one level, resetting ordered numbering to 1 and renumbering the
/// outer list.  `true` when handled, so the caller skips the plain-tab fallback.
fn list_indent(state: &mut EditorState) -> bool {
    let Some((source, info)) = current_list(state) else {
        return false;
    };
    let byte = cursor_byte(state);
    // The first item has no sibling to nest under, so extra indent degrades the marker into lazy
    // continuation or a code block.  Swallow the Tab: the plain-space fallback corrupts it too.
    if list_edit::cursor_item_idx(&info, byte) == Some(0) {
        return true;
    }
    let Some(res) = list_edit::indent_item(&info, &source, byte, crate::constants::INDENT_WIDTH)
    else {
        return false;
    };
    apply_byte_delta(state, res.delta, res.cursor_byte);
    true
}

/// Outdent the cursor's list item one level.  `false` when not in a list, or already outermost.
fn list_outdent(state: &mut EditorState) -> bool {
    let Some((source, info)) = current_list(state) else {
        return false;
    };
    let byte = cursor_byte(state);
    let Some(res) = list_edit::outdent_item(&info, &source, byte, crate::constants::INDENT_WIDTH)
    else {
        return false;
    };
    apply_byte_delta(state, res.delta, res.cursor_byte);
    true
}

/// Toggle the checkbox on the cursor's task-list item, if any.
fn list_toggle_checkbox(state: &mut EditorState) {
    let Some((source, info)) = current_list(state) else {
        return;
    };
    let byte = cursor_byte(state);
    let Some(res) = list_edit::toggle_checkbox(&info, &source, byte) else {
        return;
    };
    apply_byte_delta(state, res.delta, res.cursor_byte);
}

/// True when the cursor is on a *task* list item; plain bullets have no checkbox to toggle.  The
/// hint line and `App::normalize_context_action` ask it, so `Ctrl-Space` on a task item inside a
/// `<details>` section toggles the checkbox, not the section.
pub fn cursor_on_task_item(state: &EditorState) -> bool {
    let cursor_byte = state.buffer.rope().char_to_byte(state.cursor.offset);
    let source = state.buffer.contents();
    let Some(list) = crate::editor::list_edit::find_list_at(&source, cursor_byte) else {
        return false;
    };
    list.items
        .iter()
        .find(|it| cursor_byte >= it.start && cursor_byte <= it.end)
        .is_some_and(|it| it.task.is_some())
}

/// Flashed when a counted paste would exceed [`MAX_PASTE_BYTES`](crate::constants::MAX_PASTE_BYTES).
pub const PASTE_TOO_LARGE: &str = "Paste too large";

/// `text` repeated `count` times (at least once), or `None` when the result would exceed
/// [`MAX_PASTE_BYTES`](crate::constants::MAX_PASTE_BYTES) — checked before anything is allocated.
pub fn repeat_for_paste(text: &str, count: usize) -> Option<String> {
    let count = count.max(1);
    text.len()
        .checked_mul(count)
        .filter(|&n| n <= crate::constants::MAX_PASTE_BYTES)
        .map(|_| text.repeat(count))
}

/// Silent post-edit renumber of the ordered list around the cursor.  No-op for bullet lists, in
/// Raw, or outside a list.
///
/// [`list_edit::renumber_list_block`] scans the source without reparsing (cheap enough per
/// keystroke) and renumbers the whole surrounding *block*, spanning loose-list blank gaps because
/// pulldown-cmark renders those as one sequence.  The block walk rather than a flat per-indent
/// pass is what keeps the outer sequence right when a delete lands the cursor on a nested child.
///
/// The renumbering joins the newest undo step, so call this directly after the edit that may
/// have disturbed the numbering; see [`fold_byte_delta_into_last_step`].
pub(crate) fn list_renumber_at_cursor(state: &mut EditorState) {
    // Raw defers to plain text, same bail-out as `current_list`.
    if state.mode == Mode::Raw {
        return;
    }
    let source = state.buffer.contents();
    let byte_before = cursor_byte(state);
    if let Some(delta) = list_edit::renumber_list_block(&source, byte_before) {
        // The renumbering belongs to the edit that disturbed it: one undo restores both.
        fold_byte_delta_into_last_step(state, delta, &source, byte_before);
    }
}

/// Outcome of [`fix_list_numbering`], so the App layer can pick a flash message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixListNumbering {
    /// The cursor is not inside an ordered list (empty, plain text, or a
    /// bullet list).
    NotOrdered,
    /// The cursor's ordered list is already sequential — nothing to do.
    AlreadyCorrect,
    /// The list was renumbered as a single undoable edit.
    Fixed,
}

/// The user-invokable "Fix list numbering" command: one undoable edit that makes the source
/// numbering match what is rendered.  Unlike [`list_renumber_at_cursor`] it reports *why* nothing
/// changed so the caller can flash feedback.
pub fn fix_list_numbering(
    state: &mut EditorState,
    viewport_height: usize,
    viewport_width: usize,
) -> FixListNumbering {
    // Works in Raw too, unlike the automatic paths that defer to plain text there: this is an
    // explicit request to rewrite the source, and Raw is where the user sees it.
    let source = state.buffer.contents();
    let byte = cursor_byte(state);
    // The cursor's *immediate* list: a nested ordered list inside a bullet list still counts.
    match list_edit::find_list_at(&source, byte).map(|info| info.kind) {
        Some(list_edit::MarkerKind::Ordered(_)) => {}
        _ => return FixListNumbering::NotOrdered,
    }
    match list_edit::renumber_list_block(&source, byte) {
        Some(delta) => {
            apply_byte_delta(state, delta, byte);
            state.ensure_cursor_visible(viewport_height, viewport_width);
            FixListNumbering::Fixed
        }
        None => FixListNumbering::AlreadyCorrect,
    }
}

/// The list surrounding the cursor, with the source snapshot so the caller need not re-fetch it.
fn current_list(state: &EditorState) -> Option<(String, ListInfo)> {
    // Every list-aware editing path defers to plain text in Raw (mirroring `current_table`) so the
    // user can edit markers and checkboxes by hand without the engine rewriting them.
    if state.mode == Mode::Raw {
        return None;
    }
    let source = state.buffer.contents();
    let byte = cursor_byte(state);
    list_edit::find_list_at(&source, byte).map(|info| (source, info))
}

/// Backspace at a list item's `content_start` deletes the whole marker prefix, un-bulleting the
/// item in place rather than merging it into the one above.  A second backspace falls through to
/// the plain-text join, so the merge stays reachable but is never the surprising first step.
///
/// Task items erase in two steps — checkbox prefix first, bullet second — because the checkbox is
/// the extra decoration on a bullet, so removing it shouldn't remove the bullet too.
fn list_backspace_consumes_marker(state: &mut EditorState) -> bool {
    let Some((source, info)) = current_list(state) else {
        return false;
    };
    let byte = cursor_byte(state);
    let Some(item_idx) = list_edit::cursor_item_idx(&info, byte) else {
        return false;
    };
    let item = &info.items[item_idx];
    if byte != item.content_start {
        return false;
    }

    // Step 1 of two-step erase for task items.
    if item.task.is_some() {
        let removed = source[item.marker_end..item.content_start].to_owned();
        if removed.is_empty() {
            return false;
        }
        let delta = EditDelta {
            offset: item.marker_end,
            removed,
            inserted: String::new(),
        };
        apply_byte_delta(state, delta, item.marker_end);
        return true;
    }

    // The preceding `\n` is deliberately left alone so the content keeps its own line.
    let delete_start = item.start;
    let removed = source[delete_start..item.content_start].to_owned();
    if removed.is_empty() {
        return false;
    }
    let delta = EditDelta {
        offset: delete_start,
        removed,
        inserted: String::new(),
    };
    apply_byte_delta(state, delta, delete_start);
    true
}

/// Snap a cursor sitting on a list-item marker to the item's `content_start`.
fn clamp_cursor_out_of_marker(state: &mut EditorState) {
    let Some((_, info)) = current_list(state) else {
        return;
    };
    let byte = cursor_byte(state);
    let Some(item_idx) = list_edit::cursor_item_idx(&info, byte) else {
        return;
    };
    let item = &info.items[item_idx];
    if byte >= item.start && byte < item.content_start {
        set_cursor_byte(state, item.content_start);
    }
}

/// Treat list-item markers as non-navigable: horizontal movement stays between `content_start`
/// and `line_end`, hopping to the adjacent item (or out of the list) at the boundaries.
fn list_move_horizontal(state: &mut EditorState, forward: bool) -> bool {
    let Some((source, info)) = current_list(state) else {
        return false;
    };
    let byte = cursor_byte(state);
    let Some(item_idx) = list_edit::cursor_item_idx(&info, byte) else {
        return false;
    };
    let item = &info.items[item_idx];

    // The hopping below is first-line geometry, so a cursor on (or moving onto) a continuation
    // line steps char-by-char like plain text instead.
    let has_continuation = item.end > item.line_end + 1;
    if byte > item.line_end || (byte == item.line_end && has_continuation && forward) {
        return false;
    }

    if forward {
        if byte >= item.line_end {
            if let Some(next) = info.items.get(item_idx + 1) {
                set_cursor_byte(state, next.content_start);
                return true;
            }
            // `info.end` sits just past the final `\n`, where the first post-list line begins.
            set_cursor_byte(state, info.end.min(source.len()));
            return true;
        }
        let new_char = next_grapheme_offset(&state.buffer, state.cursor.offset);
        state.cursor.offset = new_char;
        true
    } else {
        if byte <= item.content_start {
            if item_idx > 0 {
                let prev = &info.items[item_idx - 1];
                set_cursor_byte(state, prev.line_end);
                return true;
            }
            // First item: step out past the list's starting `\n`, if any; else stay put.
            if info.start > 0 {
                set_cursor_byte(state, info.start - 1);
            }
            return true;
        }
        let new_char = prev_grapheme_offset(&state.buffer, state.cursor.offset);
        state.cursor.offset = new_char;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{apply, list_renumber_at_cursor, paste_text, repeat_for_paste};
    use crate::config::{Action, Theme};
    use crate::constants::MAX_PASTE_BYTES;
    use crate::document::Buffer;
    use crate::editor::{EditorState, Mode};

    fn theme() -> &'static Theme {
        Box::leak(Box::new(Theme::default()))
    }

    #[test]
    fn paste_normalizes_crlf_to_lf() {
        let mut state = EditorState::new(Buffer::from_str(""), theme());
        state.mode = Mode::Raw;
        paste_text(&mut state, "one\r\ntwo\r\n", 24, 80);
        let contents = state.buffer.contents();
        assert!(
            !contents.contains('\r'),
            "rope must hold no CR: {contents:?}"
        );
        assert_eq!(contents, "one\ntwo\n");
    }

    #[test]
    fn paste_into_crlf_buffer_does_not_double_cr_on_save() {
        // Without normalization the save widens an already-`\r`-suffixed `\n` into `\r\r\n`.
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("crlf.md");
        std::fs::write(&src, "a\r\nb\r\n").expect("seed");
        let mut state = EditorState::new(Buffer::load_file(&src).expect("load"), theme());
        state.mode = Mode::Raw;
        state.cursor.offset = 0;

        paste_text(&mut state, "X\r\n", 24, 80);
        let out = dir.path().join("out.md");
        state.buffer.save_copy(&out).expect("save");
        assert_eq!(std::fs::read(&out).expect("read"), b"X\r\na\r\nb\r\n");
    }

    #[test]
    fn repeat_for_paste_refuses_past_the_cap_without_allocating() {
        assert_eq!(repeat_for_paste("ab", 3).as_deref(), Some("ababab"));
        assert_eq!(
            repeat_for_paste("ab", 0).as_deref(),
            Some("ab"),
            "count 0 pastes once"
        );
        let unit = "a".repeat(1024);
        assert!(repeat_for_paste(&unit, MAX_PASTE_BYTES / 1024).is_some());
        assert!(repeat_for_paste(&unit, MAX_PASTE_BYTES / 1024 + 1).is_none());
        assert!(
            repeat_for_paste("ab", usize::MAX).is_none(),
            "overflow is refused too"
        );
    }

    fn rendered(text: &str) -> EditorState {
        let mut state = EditorState::new(Buffer::from_str(text), theme());
        state.mode = Mode::Rendered;
        state.update_cursor_block();
        state
    }

    fn selected(state: &EditorState) -> (usize, usize) {
        let sel = state.selection.expect("selection");
        assert_eq!(sel.active, state.cursor.offset, "active end is the cursor");
        (sel.anchor, sel.active)
    }

    #[test]
    fn select_page_extends_from_one_anchor_and_reverses() {
        let text: String = (0..60).map(|i| format!("line {i:02}\n")).collect();
        for mode in [Mode::Raw, Mode::Rendered] {
            let mut state = rendered(&format!("```\n{text}```\n"));
            state.mode = mode;
            state.cursor.offset = state.buffer.line_to_char(5) + 3;
            state.cursor.preferred_col = state.current_visual_col(80);
            state.update_cursor_block();
            let anchor = state.cursor.offset;

            apply(&mut state, Action::SelectPageDown, 10, 80);
            assert_eq!(
                selected(&state),
                (anchor, state.buffer.line_to_char(15) + 3)
            );
            apply(&mut state, Action::SelectPageDown, 10, 80);
            assert_eq!(
                selected(&state),
                (anchor, state.buffer.line_to_char(25) + 3)
            );
            let row = state.cursor_visual_row(80);
            assert!((state.scroll..state.scroll + 10).contains(&row));

            for _ in 0..2 {
                apply(&mut state, Action::SelectPageUp, 10, 80);
            }
            assert_eq!(selected(&state), (anchor, anchor));
        }
    }

    #[test]
    fn select_page_stops_at_the_document_ends() {
        let mut state = rendered("one\n\ntwo\n\nthree");
        apply(&mut state, Action::SelectPageDown, 24, 80);
        assert_eq!(selected(&state), (0, state.buffer.len_chars()));
        apply(&mut state, Action::SelectPageUp, 24, 80);
        assert_eq!(state.cursor.offset, 0);
    }

    #[test]
    fn select_page_measures_wrapped_rows_not_buffer_lines() {
        // Each paragraph wraps to several rows, so ten buffer lines are far more than a page.
        let para = "word ".repeat(30);
        let text = format!("{para}\n\n").repeat(20);
        for visual in [true, false] {
            let mut state = rendered(&text);
            state.visual_line_nav = visual;
            apply(&mut state, Action::SelectPageDown, 10, 40);
            let row = state.cursor_visual_row(40);
            assert!((1..=10).contains(&row), "visual={visual}: moved {row} rows");
        }
    }

    #[test]
    fn select_page_crosses_a_paragraph_taller_than_the_page() {
        let mut state = rendered(&format!("{}\n\nend\n", "word ".repeat(200)));
        state.visual_line_nav = false;
        apply(&mut state, Action::SelectPageDown, 5, 20);
        assert!(
            state.cursor.offset > 0,
            "one long step still makes progress"
        );
    }

    #[test]
    fn select_page_only_scrolls_a_read_only_page() {
        let mut state = rendered(&"para\n\n".repeat(50));
        state.mode = Mode::Preview;
        state.readonly = true;
        apply(&mut state, Action::SelectPageDown, 10, 80);
        assert_eq!((state.mode, state.scroll), (Mode::Preview, 10));
        assert_eq!(state.selection, None);
        apply(&mut state, Action::SelectPageUp, 10, 80);
        assert_eq!(state.scroll, 0);
    }

    #[test]
    fn delete_line_and_its_renumbering_are_one_undo_step() {
        let mut state = EditorState::new(Buffer::from_str("1. a\n2. b\n3. c\n"), theme());
        state.mode = Mode::Rendered;
        state.cursor.offset = state.buffer.line_to_char(1);
        state.update_cursor_block();
        apply(&mut state, Action::DeleteLine, 24, 80);
        assert_eq!(state.buffer.contents(), "1. a\n2. c\n");
        apply(&mut state, Action::Undo, 24, 80);
        assert_eq!(state.buffer.contents(), "1. a\n2. b\n3. c\n");
    }

    #[test]
    fn renumbering_after_a_barrier_does_not_join_the_older_step() {
        // An edit outside the list, then a command that edits nothing (its leading barrier still
        // pending) and renumbers: the renumbering must not fold into the unrelated typing.
        let mut state = EditorState::new(Buffer::from_str("1. a\n5. b\n\nx"), theme());
        state.mode = Mode::Rendered;
        state.cursor.offset = state.buffer.len_chars();
        state.update_cursor_block();
        apply(&mut state, Action::InsertChar('y'), 24, 80);
        state.history.break_group();
        state.cursor.offset = 0;
        state.update_cursor_block();
        list_renumber_at_cursor(&mut state);
        assert_eq!(state.buffer.contents(), "1. a\n2. b\n\nxy");
        assert_eq!(state.history.undo_depth(), 2);
        apply(&mut state, Action::Undo, 24, 80);
        assert_eq!(state.buffer.contents(), "1. a\n5. b\n\nxy");
    }

    #[test]
    fn renumbering_with_no_history_is_its_own_step() {
        let mut state = EditorState::new(Buffer::from_str("1. a\n5. b\n"), theme());
        state.mode = Mode::Rendered;
        list_renumber_at_cursor(&mut state);
        assert_eq!(state.buffer.contents(), "1. a\n2. b\n");
        assert_eq!(state.history.undo_depth(), 1);
    }

    // ── Leaving Preview (issue #110) ──────────────────────────────────────────

    const VW: usize = 80;

    fn preview(src: &str) -> EditorState {
        let mut st = EditorState::new(Buffer::from_str(src), theme());
        st.mode = Mode::Preview;
        st
    }

    /// A list of `n` one-line items, `- item 0` .. `- item {n-1}`, after a heading.
    fn long_list(n: usize) -> String {
        let items: Vec<String> = (0..n).map(|i| format!("- item {i}")).collect();
        format!("# A\n\n{}\n", items.join("\n"))
    }

    /// Scroll so the rendered row showing `needle` is at the top of the viewport.
    fn scroll_to(st: &mut EditorState, src: &str, needle: &str) {
        let saved = st.cursor.offset;
        st.cursor.offset = src.find(needle).unwrap();
        st.scroll = st.cursor_visual_row(VW);
        st.cursor.offset = saved;
    }

    #[test]
    fn leaving_preview_deep_in_a_long_list_lands_on_the_top_item() {
        // The anchor was the start of the block at the top, so with the viewport deep inside a
        // long list the cursor went to `- item 0`, off screen above.
        let src = long_list(60);
        let mut st = preview(&src);
        scroll_to(&mut st, &src, "- item 30\n");
        let top = st.scroll;
        apply(&mut st, Action::EnterEditMode, 10, VW);
        assert_eq!(st.mode, Mode::Rendered);
        assert_eq!(st.buffer.char_to_line(st.cursor.offset), 2 + 30);
        st.ensure_cursor_visible(10, VW);
        assert_eq!(
            st.scroll, top,
            "the first keypress must not scroll the view"
        );
    }

    #[test]
    fn leaving_preview_keeps_a_visible_cursor_inside_a_long_block() {
        // The on-screen test read the cursor's *block's* first row, which lies above the
        // viewport, so a cursor on a visible item of the same list was moved.
        let src = long_list(60);
        let mut st = preview(&src);
        let cursor = src.find("- item 34").unwrap() + 4;
        st.cursor.offset = cursor;
        scroll_to(&mut st, &src, "- item 30\n");
        apply(&mut st, Action::EnterEditMode, 10, VW);
        assert_eq!(st.cursor.offset, cursor);
    }

    #[test]
    fn leaving_preview_deep_in_a_code_block_lands_on_the_top_line() {
        let body: Vec<String> = (0..60).map(|i| format!("line {i}")).collect();
        let src = format!("# A\n\n```\n{}\n```\n", body.join("\n"));
        let mut st = preview(&src);
        scroll_to(&mut st, &src, "line 40\n");
        apply(&mut st, Action::EnterEditMode, 10, VW);
        assert_eq!(st.cursor.offset, src.find("line 40\n").unwrap());
    }

    #[test]
    fn leaving_preview_deep_in_a_long_quote_lands_on_the_top_line() {
        let body: Vec<String> = (0..60).map(|i| format!("> quote {i}")).collect();
        let src = format!("# A\n\n{}\n", body.join("\n>\n"));
        let mut st = preview(&src);
        scroll_to(&mut st, &src, "> quote 40\n");
        apply(&mut st, Action::EnterEditMode, 10, VW);
        let line = src[..src.find("> quote 40\n").unwrap()]
            .matches('\n')
            .count();
        assert_eq!(st.buffer.char_to_line(st.cursor.offset), line);
    }

    #[test]
    fn leaving_preview_deep_in_a_long_table_lands_on_the_top_row() {
        let rows: Vec<String> = (0..60).map(|i| format!("| r{i} | v{i} |")).collect();
        let src = format!("# A\n\n| h | k |\n|---|---|\n{}\n", rows.join("\n"));
        let mut st = preview(&src);
        scroll_to(&mut st, &src, "| r40 |");
        apply(&mut st, Action::EnterEditMode, 10, VW);
        // On the top row's first cell, as a click at its first screen cell lands.
        assert_eq!(st.cursor.offset, src.find("r40 |").unwrap());
    }

    #[test]
    fn scrolling_down_deep_in_a_long_list_pulls_the_cursor_to_the_top_item() {
        // Rendered mode pulls a cursor scrolled off the top onto the top row; the block's start
        // lay above the viewport, so the next keypress scrolled the view back up.
        let src = long_list(60);
        let mut st = EditorState::new(Buffer::from_str(&src), theme());
        st.mode = Mode::Rendered;
        st.viewport_width = VW;
        scroll_to(&mut st, &src, "- item 30\n");
        apply(&mut st, Action::ScrollDown, 10, VW);
        let top = st.scroll;
        assert_eq!(st.buffer.char_to_line(st.cursor.offset), 2 + 31);
        st.ensure_cursor_visible(10, VW);
        assert_eq!(
            st.scroll, top,
            "the view must not jump back to the list's start"
        );
    }

    // ── Typewriter scrolling regressions ──────────────────────────────────────

    fn typewriter_lines(n: usize) -> EditorState {
        let src: String = (0..n).map(|i| format!("line {i:02}\n")).collect();
        let mut st = EditorState::new(Buffer::from_str(&src), theme());
        st.mode = Mode::Rendered;
        st.set_typewriter_mode(true);
        st.viewport_width = VW;
        st.update_cursor_block();
        st.recenter_cursor(10, VW);
        st
    }

    #[test]
    fn entering_edit_after_free_scroll_and_preview_recenters() {
        let mut st = typewriter_lines(30);
        assert_eq!(st.typewriter_top_padding, 5);
        crate::editor::mouse_ops::scroll_by_mouse(&mut st, 10, VW);
        assert!(st.typewriter_manual_scroll);

        apply(&mut st, Action::ExitToPreview, 10, VW);
        apply(&mut st, Action::InsertChar('a'), 10, VW);
        assert_eq!(st.mode, Mode::Rendered);
        assert_eq!(st.cursor_screen_row(VW), 5, "editing re-centers");
        assert!(!st.typewriter_manual_scroll);
        assert_eq!(st.buffer.contents().split('\n').next(), Some("line 00"));
    }

    #[test]
    fn entering_edit_action_after_free_scroll_and_preview_recenters() {
        let mut st = typewriter_lines(30);
        crate::editor::mouse_ops::scroll_by_mouse(&mut st, 10, VW);
        apply(&mut st, Action::ExitToPreview, 10, VW);
        apply(&mut st, Action::EnterEditMode, 10, VW);
        assert_eq!(st.mode, Mode::Rendered);
        assert_eq!(st.cursor_screen_row(VW), 5);
        assert!(!st.typewriter_manual_scroll);
    }

    #[test]
    fn keyboard_scroll_consumes_and_restores_typewriter_padding_smoothly() {
        let mut st = typewriter_lines(30);
        assert_eq!(st.typewriter_top_padding, 5);

        apply(&mut st, Action::ScrollDown, 10, VW);
        assert_eq!(st.typewriter_top_padding, 4, "one row, not the whole pad");
        assert_eq!(st.scroll, 0);
        assert_eq!(st.cursor_screen_row(VW), 4);

        apply(&mut st, Action::ScrollUp, 10, VW);
        assert_eq!(st.typewriter_top_padding, 5, "scroll up restores padding");
        assert_eq!(st.cursor_screen_row(VW), 5);

        crate::editor::mouse_ops::scroll_by_mouse(&mut st, 3, VW);
        assert_eq!(st.typewriter_top_padding, 2);
        apply(&mut st, Action::ScrollToTop, 10, VW);
        assert_eq!(
            st.typewriter_top_padding, 5,
            "scroll-to-top returns to the centered top, not a zero-padding jump"
        );
    }

    #[test]
    fn toggle_raw_mode_preserves_screen_row_with_typewriter_top_padding() {
        let src = "one two\nthree four\nfive six\n\nlast line\n";
        let mut st = EditorState::new(Buffer::from_str(src), theme());
        st.mode = Mode::Rendered;
        st.set_viewport_width(VW);
        st.sync_reflow_for_mode();
        st.set_typewriter_mode(true);
        st.cursor.offset = src.find("three").unwrap();
        st.update_cursor_block();
        // Keep the reflowed paragraph unrevealed so its rendered and raw rows differ.
        st.cursor_block_entered_at = Some(std::time::Instant::now());
        st.cursor_reveal_latched = false;
        assert!(!st.cursor_block_revealed());
        st.recenter_cursor(10, VW);
        assert_eq!(st.cursor_screen_row(VW), 5);
        assert!(st.typewriter_top_padding > 0);
        // Free-scroll at the centered top so the manual viewport must survive the sync.
        crate::editor::mouse_ops::scroll_by_mouse(&mut st, -1, VW);
        assert!(st.typewriter_manual_scroll);
        let row_before = st.cursor_screen_row(VW);

        apply(&mut st, Action::ToggleRawMode, 10, VW);
        assert_eq!(st.mode, Mode::Raw);
        assert_eq!(st.cursor_screen_row(VW), row_before);
        st.typewriter_sync(10, VW);
        assert_eq!(
            st.cursor_screen_row(VW),
            row_before,
            "per-frame sync must not move the cursor row after the toggle"
        );
    }
}
