//! Clicking a `<details>` section's disclosure row to expand or collapse it.

use crate::document::wrap;
use crate::editor::{EditorState, Mode};
use crate::markdown::DetailsId;

use super::coord::rendered_line_at_row;

/// The section whose disclosure row or end marker `(col, row)` falls on, within the cells the
/// row paints.  `None` in Raw mode, which shows the tags as text, and on a tag line revealed for
/// editing (the cursor on it, its raw line showing), where a click places the cursor.  The one
/// hitbox the click and the hover pointer share.
pub(super) fn details_at_click(state: &EditorState, col: usize, row: usize) -> Option<DetailsId> {
    if state.mode == Mode::Raw {
        return None;
    }
    let (idx, sub_row) = rendered_line_at_row(state, row)?;
    let section = state.parsed.details_at_row(idx)?;
    let line = &state.parsed.lines[idx];
    let indent = state.parsed.row_indent(idx);
    if col >= wrap::sub_row_end_cell(line, indent, state.viewport_width, sub_row) {
        return None;
    }
    // Only Rendered mode reveals; Preview's cursor is hidden, wherever it sits.
    let revealed = state.mode == Mode::Rendered && state.cursor_block_revealed() && {
        let cursor_line = state.buffer.char_to_line(state.cursor.offset);
        if section.end_row == Some(idx) {
            cursor_line + 1 == section.span_lines.end
        } else {
            section.head_lines.contains(&cursor_line)
        }
    };
    (!revealed).then_some(section.id)
}

/// If `(col, row)` falls on a disclosure row or end marker, flip its section and return `true`;
/// `false` lets the caller fall through to cursor placement.
pub(super) fn toggle_details_at(state: &mut EditorState, col: usize, row: usize) -> bool {
    let Some(id) = details_at_click(state, col, row) else {
        return false;
    };
    state.toggle_details(id);
    true
}

#[cfg(test)]
mod tests {
    use crate::config::Theme;
    use crate::document::Buffer;
    use crate::editor::{EditorState, Mode};
    use crate::markdown::DetailsId;

    use super::details_at_click;

    /// A section on the first row, under the cursor parked on the first line of `intro`.
    fn state(mode: Mode) -> EditorState {
        let theme = Box::leak(Box::new(Theme::default()));
        let src = "intro\n\n<details>\n<summary>Sum</summary>\n\nbody\n\n</details>\n";
        let mut st = EditorState::new(Buffer::from_str(src), theme);
        st.mode = mode;
        st
    }

    fn row(st: &EditorState) -> usize {
        st.parsed.details[0].summary_row.expect("visible")
    }

    #[test]
    fn hits_the_painted_cells_of_the_disclosure_row() {
        let st = state(Mode::Rendered);
        let r = row(&st);
        assert_eq!(details_at_click(&st, 0, r), Some(DetailsId(0)));
        assert_eq!(details_at_click(&st, 4, r), Some(DetailsId(0)));
        assert_eq!(details_at_click(&st, 5, r), None, "past `▸ Sum`");
        assert_eq!(details_at_click(&st, 0, 0), None, "another row");
    }

    #[test]
    fn raw_mode_has_no_disclosure_row() {
        let st = state(Mode::Raw);
        assert_eq!(details_at_click(&st, 0, 2), None);
    }

    #[test]
    fn a_summary_revealed_for_editing_takes_clicks_as_text() {
        let mut st = state(Mode::Rendered);
        st.place_cursor(st.buffer.line_to_char(3));
        st.cursor_block_entered_at = None;
        assert!(st.cursor_block_revealed());
        assert_eq!(details_at_click(&st, 0, row(&st)), None);
        st.mode = Mode::Preview;
        assert_eq!(
            details_at_click(&st, 0, row(&st)),
            Some(DetailsId(0)),
            "Preview reveals nothing"
        );
    }
}
