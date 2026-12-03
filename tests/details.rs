//! Collapsible `<details>` sections end to end: rendering, clicking a summary, the keyboard
//! toggles, search reaching into a collapsed body, and the diff review's expanded view.

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use edamame::config::{Action, Theme};
use edamame::document::Buffer;
use edamame::editor::{edit_ops, mouse_ops, EditorState, Mode};
use edamame::input::{MouseAction, MouseDispatcher};
use edamame::markdown::DetailsId;
use edamame::search::SearchState;
use ratatui::layout::Rect;

const VP: usize = 24;
const VW: usize = 80;

const DOC: &str = "\
# Title

<details>
<summary>More</summary>

Hidden **text**.

</details>

after
";

fn theme() -> &'static Theme {
    Box::leak(Box::new(Theme::default()))
}

fn state(text: &str, mode: Mode) -> EditorState {
    let mut st = EditorState::new(Buffer::from_str(text), theme());
    st.mode = mode;
    st
}

fn texts(st: &EditorState) -> Vec<String> {
    st.parsed
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

fn collapsed(st: &EditorState) -> Vec<bool> {
    st.parsed.details.iter().map(|d| d.collapsed).collect()
}

/// The screen row of `st`'s first disclosure row.
fn summary_row(st: &EditorState) -> u16 {
    let line = st.parsed.details[0].summary_row.expect("visible summary");
    st.parsed.visual_rows_before(line, VW) as u16
}

fn click(st: &mut EditorState, col: u16, row: u16) {
    let area = Rect {
        x: 0,
        y: 0,
        width: VW as u16,
        height: VP as u16,
    };
    let event = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let action = MouseDispatcher::new()
        .dispatch(event, area)
        .expect("click dispatched");
    assert!(matches!(action, MouseAction::Click { .. }));
    let mut drag = None;
    mouse_ops::apply(st, action, &mut drag, &[], VP, VW);
}

// ── Rendering ─────────────────────────────────────────────────────────────

#[test]
fn a_section_starts_collapsed_to_its_summary() {
    let st = state(DOC, Mode::Preview);
    let rows = texts(&st);
    assert!(rows.contains(&"▸ More".to_owned()), "{rows:?}");
    assert!(!rows.iter().any(|r| r.contains("Hidden")), "{rows:?}");
}

#[test]
fn an_open_section_starts_expanded() {
    let st = state(&DOC.replace("<details>", "<details open>"), Mode::Preview);
    let rows = texts(&st);
    assert!(rows.contains(&"▾ More".to_owned()), "{rows:?}");
    assert!(rows.contains(&"  Hidden text.".to_owned()), "{rows:?}");
    assert!(rows.contains(&"▴".to_owned()), "{rows:?}");
}

#[test]
fn the_compact_form_still_shows_as_html() {
    let st = state(
        "<details><summary>S</summary>\nbody\n</details>\n",
        Mode::Preview,
    );
    assert!(st.parsed.details.is_empty());
    assert_eq!(texts(&st)[0], "<details><summary>S</summary>");
}

// ── Mouse ─────────────────────────────────────────────────────────────────

#[test]
fn clicking_the_summary_toggles_in_preview() {
    let mut st = state(DOC, Mode::Preview);
    let row = summary_row(&st);
    click(&mut st, 2, row);
    assert_eq!(collapsed(&st), [false]);
    assert_eq!(st.mode, Mode::Preview);
    assert!(
        st.visual_selection.is_none(),
        "a toggle starts no selection"
    );
    click(&mut st, 0, row);
    assert_eq!(collapsed(&st), [true]);
}

#[test]
fn clicking_the_summary_toggles_in_rendered_mode_without_moving_the_cursor() {
    let mut st = state(DOC, Mode::Rendered);
    let before = st.cursor.offset;
    let row = summary_row(&st);
    click(&mut st, 3, row);
    assert_eq!(collapsed(&st), [false]);
    assert_eq!(st.cursor.offset, before);
}

#[test]
fn clicking_the_end_marker_collapses_the_section() {
    let mut st = state(DOC, Mode::Preview);
    st.toggle_details(DetailsId(0));
    let end = st.parsed.details[0]
        .end_row
        .expect("an expanded section's end marker");
    assert_eq!(texts(&st)[end], "▴");
    let row = st.parsed.visual_rows_before(end, VW) as u16;
    click(&mut st, 0, row);
    assert_eq!(collapsed(&st), [true]);
    assert_eq!(st.parsed.details[0].end_row, None);
}

/// With the section's top scrolled away, collapsing it from its end marker brings the summary
/// to the top of the viewport rather than leaving the view wherever the shorter document puts it.
#[test]
fn collapsing_below_a_scrolled_away_summary_brings_the_summary_into_view() {
    let body = "line\n\n".repeat(40);
    let src = format!("<details open>\n<summary>S</summary>\n\n{body}</details>\n\nafter\n");
    let mut st = state(&src, Mode::Preview);
    let end = st.parsed.details[0].end_row.expect("expanded");
    st.scroll = st.parsed.visual_rows_before(end, VW).saturating_sub(5);
    let row = (st.parsed.visual_rows_before(end, VW) - st.scroll) as u16;
    click(&mut st, 0, row);
    assert_eq!(collapsed(&st), [true]);
    let summary = st.parsed.details[0].summary_row.expect("visible");
    assert_eq!(st.scroll, st.parsed.visual_rows_before(summary, VW));
}

#[test]
fn a_click_past_the_summary_text_does_not_toggle() {
    let mut st = state(DOC, Mode::Preview);
    let row = summary_row(&st);
    click(&mut st, 40, row);
    assert_eq!(collapsed(&st), [true]);
}

#[test]
fn raw_mode_clicks_place_the_cursor() {
    let mut st = state(DOC, Mode::Raw);
    click(&mut st, 1, 2);
    assert_eq!(collapsed(&st), [true]);
    assert_eq!(st.buffer.char_to_line(st.cursor.offset), 2);
}

#[test]
fn the_summary_shows_the_click_pointer() {
    let st = state(DOC, Mode::Preview);
    let row = summary_row(&st);
    assert!(mouse_ops::hit_test_clickable_non_link(&st, 1, row, VW, &[]));
    assert!(!mouse_ops::hit_test_clickable_non_link(
        &st,
        40,
        row,
        VW,
        &[]
    ));
}

// ── Keyboard ──────────────────────────────────────────────────────────────

#[test]
fn toggle_details_flips_the_section_under_the_cursor() {
    let mut st = state(DOC, Mode::Rendered);
    st.place_cursor(st.buffer.line_to_char(3));
    edit_ops::apply(&mut st, Action::ToggleDetails, VP, VW);
    assert_eq!(collapsed(&st), [false]);
    edit_ops::apply(&mut st, Action::ToggleDetails, VP, VW);
    assert_eq!(collapsed(&st), [true]);
}

#[test]
fn toggle_details_collapses_from_anywhere_in_the_section() {
    // The body, then the `</details>` line.
    for line in [5, 7] {
        let mut st = state(DOC, Mode::Rendered);
        st.place_cursor(st.buffer.line_to_char(line));
        assert_eq!(collapsed(&st), [false], "entering the body opened it");
        edit_ops::apply(&mut st, Action::ToggleDetails, VP, VW);
        assert_eq!(collapsed(&st), [true], "line {line}");
        assert_eq!(
            st.buffer.char_to_line(st.cursor.offset),
            3,
            "parked on the `<summary>` line"
        );
    }
}

#[test]
fn toggle_details_acts_on_the_innermost_section() {
    let src = "<details open>\n\n<details open>\n\ninner\n\n</details>\n\nouter\n\n</details>\n";
    let mut st = state(src, Mode::Rendered);
    st.place_cursor(st.buffer.line_to_char(4));
    edit_ops::apply(&mut st, Action::ToggleDetails, VP, VW);
    assert_eq!(collapsed(&st), [false, true]);
    st.place_cursor(st.buffer.line_to_char(8));
    edit_ops::apply(&mut st, Action::ToggleDetails, VP, VW);
    assert_eq!(collapsed(&st), [true, true]);
}

#[test]
fn toggle_all_details_works_in_preview_without_entering_edit_mode() {
    let mut st = state(
        &format!("{DOC}\n<details open>\n\nmore\n\n</details>\n"),
        Mode::Preview,
    );
    assert_eq!(collapsed(&st), [true, false]);
    edit_ops::apply(&mut st, Action::ToggleAllDetails, VP, VW);
    assert_eq!(collapsed(&st), [false, false]);
    edit_ops::apply(&mut st, Action::ToggleAllDetails, VP, VW);
    assert_eq!(collapsed(&st), [true, true]);
    assert_eq!(st.mode, Mode::Preview);
}

#[test]
fn arrowing_through_a_collapsed_section_skips_its_body() {
    let mut st = state(DOC, Mode::Rendered);
    st.place_cursor(st.buffer.line_to_char(3));
    edit_ops::apply(&mut st, Action::MoveDown, VP, VW);
    assert_eq!(st.buffer.char_to_line(st.cursor.offset), 8);
    assert_eq!(collapsed(&st), [true]);
    edit_ops::apply(&mut st, Action::MoveUp, VP, VW);
    assert_eq!(st.buffer.char_to_line(st.cursor.offset), 3);
    assert_eq!(collapsed(&st), [true]);
}

#[test]
fn moving_right_off_the_summary_enters_and_expands() {
    let mut st = state(DOC, Mode::Rendered);
    let line_end = st.buffer.line_to_char(4) - 1;
    st.place_cursor(line_end);
    edit_ops::apply(&mut st, Action::MoveRight, VP, VW);
    assert_eq!(collapsed(&st), [false]);
}

#[test]
fn undo_landing_inside_a_collapsed_body_expands_it() {
    let mut st = state(DOC, Mode::Rendered);
    st.place_cursor(st.buffer.line_to_char(3));
    st.toggle_details(DetailsId(0));
    st.place_cursor(st.buffer.line_to_char(5));
    edit_ops::apply(&mut st, Action::InsertChar('x'), VP, VW);
    st.place_cursor(st.buffer.line_to_char(3));
    st.toggle_details(DetailsId(0));
    assert_eq!(collapsed(&st), [true]);
    edit_ops::apply(&mut st, Action::Undo, VP, VW);
    assert_eq!(collapsed(&st), [false]);
    assert!(!st.buffer.contents().contains("xHidden"));
}

// ── Search, diff ──────────────────────────────────────────────────────────

#[test]
fn focusing_a_search_match_in_a_collapsed_body_expands_it() {
    let mut st = state(DOC, Mode::Preview);
    st.enter_search(SearchState::new("Hidden".to_owned(), None).unwrap());
    assert_eq!(st.search.as_ref().unwrap().matches.len(), 1);
    st.sync_cursor_to_search_focus();
    assert_eq!(collapsed(&st), [false]);
    assert!(texts(&st).iter().any(|r| r.contains("Hidden")));
}

#[test]
fn choices_survive_an_edit_elsewhere() {
    let mut st = state(DOC, Mode::Rendered);
    st.toggle_details(DetailsId(0));
    st.place_cursor(st.buffer.line_to_char(0));
    edit_ops::apply(&mut st, Action::MoveLineEnd, VP, VW);
    edit_ops::apply(&mut st, Action::Newline, VP, VW);
    edit_ops::apply(&mut st, Action::InsertChar('z'), VP, VW);
    st.flush_parsed_if_dirty();
    assert_eq!(collapsed(&st), [false]);
}

// ── Edge cases ────────────────────────────────────────────────────────────

/// Sections are top-level only: one inside a list item shows as raw HTML, as it did before
/// sections were grouped.
#[test]
fn a_section_inside_a_list_item_stays_raw_html() {
    let st = state(
        "- <details>\n  <summary>S</summary>\n\n  body\n\n  </details>\n",
        Mode::Preview,
    );
    assert!(st.parsed.details.is_empty());
    assert!(texts(&st).iter().any(|r| r.contains("<details>")));
}

#[test]
fn the_end_of_a_file_closing_a_collapsed_section_is_hidden() {
    let mut st = state("<details>\n\nbody\n\n</details>", Mode::Rendered);
    st.place_cursor(st.buffer.len_chars());
    assert_eq!(
        collapsed(&st),
        [false],
        "the cursor on `</details>` opens it"
    );
}

#[test]
fn headings_inside_a_section_are_anchored() {
    let st = state(
        "<details>\n\n## Inner\n\n</details>\n\n## Inner\n",
        Mode::Preview,
    );
    let hidden = st.parsed.heading_line("inner").expect("anchored");
    assert_eq!(Some(hidden), st.parsed.details[0].summary_row);
    assert!(st.parsed.heading_byte("inner").is_some());
    assert!(
        st.parsed.heading_line("inner-1").is_some(),
        "numbered in document order"
    );
    assert!(st.parsed.heading_byte("inner-1").is_none());
}

#[test]
fn a_document_opening_with_a_section_toggles_in_preview() {
    // Preview's hidden cursor starts on the summary; it must not count as revealed.
    let mut st = state(
        "<details>\n<summary>S</summary>\n\nbody\n\n</details>\n",
        Mode::Preview,
    );
    click(&mut st, 1, 0);
    assert_eq!(collapsed(&st), [false]);
}

// ── Depth limits ──────────────────────────────────────────────────────────

#[test]
fn a_section_nested_past_the_limit_stays_raw_html() {
    let depth = edamame::markdown::details::MAX_DETAILS_DEPTH + 1;
    let src = "<details open>\n\n".repeat(depth) + "core\n\n" + &"</details>\n\n".repeat(depth);
    let st = state(&src, Mode::Preview);
    assert_eq!(st.parsed.details.len(), depth - 1);
    let rows = texts(&st);
    assert!(
        rows.iter().any(|r| r.trim() == "<details open>"),
        "{rows:?}"
    );
    assert!(rows.iter().any(|r| r.trim() == "</details>"), "{rows:?}");
    assert_eq!(
        rows.iter().filter(|r| r.trim() == "▴").count(),
        depth - 1,
        "the raw closer leaves every real one paired: {rows:?}"
    );
}

/// An untrusted document of 20 000 nested sections: past the limit a section stays raw HTML, so
/// the five outermost hide everything else.  Thousands of hidden blocks in a row once cost the
/// source map quadratic time (`build_block_to_rendered_range`).
#[test]
fn deeply_nested_sections_parse_and_render() {
    let src = "<details>\n\n".repeat(20_000) + &"</details>\n\n".repeat(20_000);
    let st = state(&src, Mode::Rendered);
    assert!(!st.parsed.lines.is_empty());
}

// ── Figures inside containers ─────────────────────────────────────────────

const FIGURES: &str = "\
<details open>
<summary>Shots</summary>

![first](a.png)

```mermaid
graph TD; A-->B
```

$$
x^2
$$

</details>
";

/// A section's body is top-level, so a figure in it is a block of its own, with every block-level
/// image rule, painted behind the section's indent.
#[test]
fn figures_inside_a_section_are_top_level_blocks() {
    let st = state(FIGURES, Mode::Preview);
    let images = &st.parsed.image_blocks;
    assert_eq!(images.len(), 3, "{images:?}");
    for (ordinal, (info, line)) in images.iter().zip([3, 5, 9]).enumerate() {
        assert!(!info.nested);
        assert_eq!(info.inset, 2, "behind the section's indent");
        assert_eq!(info.lines.start, line);
        assert!(st.parsed.is_image_block(info.block_idx));
        for row in info.rows.clone() {
            assert_eq!(st.parsed.row_origins()[row].image, Some(ordinal as u32));
        }
    }
    assert!(st.parsed.is_diagram_reveal_block(images[1].block_idx));
    assert!(st.parsed.is_latex_block(images[2].block_idx));
}

/// A collapsed section draws none of its images, but counts them, so the ordinals the renderer
/// tags rows with still match `image_blocks` for every image after it.
#[test]
fn images_in_a_collapsed_section_keep_the_ordinals_after_them() {
    let src = "<details>\n\n![hidden](h.png)\n\n</details>\n\n![shown](s.png)\n";
    let st = state(src, Mode::Preview);
    let images = &st.parsed.image_blocks;
    assert_eq!(images.len(), 2);
    assert!(images[0].rows.is_empty(), "hidden: {:?}", images[0]);
    assert!(!images[1].nested);
    assert!(!images[1].rows.is_empty());
    assert!(images[1]
        .rows
        .clone()
        .all(|r| st.parsed.row_origins()[r].image == Some(1)));
}

/// The cursor on a diagram in a section reveals the whole block, as at the top level, rather than
/// holding it as source line by line.
#[test]
fn a_diagram_in_a_section_reveals_as_a_block() {
    let mut st = state(FIGURES, Mode::Rendered);
    let block = st.parsed.image_blocks[1].block_idx;
    st.place_cursor(st.buffer.line_to_char(6));
    st.cursor_block_entered_at = None;
    assert!(st.sync_image_reveal());
    assert_eq!(st.parsed.held_figure, None);
    assert_eq!(st.parsed.image_blocks.len(), 3);
    assert_eq!(
        st.parsed.source_map.rendered_lines_for_block(block).len(),
        3,
        "one row per source line of the fence"
    );
}

/// A body line revealed for editing paints behind the section's indent, as its rendered row did,
/// and a click on it maps through that indent.
#[test]
fn a_revealed_body_line_keeps_the_section_indent() {
    let src = "<details open>\n<summary>S</summary>\n\nbody text\n\n</details>\n";
    let mut st = state(src, Mode::Rendered);
    let line_start = st.buffer.line_to_char(3);
    st.place_cursor(line_start);
    st.cursor_block_entered_at = None;
    assert!(st.cursor_block_revealed());
    let byte = st.buffer.rope().char_to_byte(line_start);
    let block = st.parsed.source_map.block_for_byte(byte).expect("a block");
    let indent = edamame::document::row_map::revealed_indent(&st.parsed, block, 0);
    assert_eq!((indent.lead, indent.hang), (2, 2));
    let first = st.parsed.source_map.rendered_lines_for_block(block).start;
    let row = st.parsed.visual_rows_before(first, VW) as u16;
    click(&mut st, 4, row);
    assert_eq!(
        st.cursor.offset,
        line_start + 2,
        "the third char, past the indent"
    );
}

/// Rendered headlessly: the revealed body line paints at the section's indent, under the summary
/// text, not flush left.
#[test]
fn a_revealed_body_line_paints_behind_the_section_indent() {
    use edamame::ui::{RenderedView, RenderedViewState};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let src = "<details open>\n<summary>S</summary>\n\n**body** text\n\n</details>\n";
    let mut st = state(src, Mode::Rendered);
    st.set_viewport_width(VW);
    st.place_cursor(st.buffer.line_to_char(3));
    st.cursor_block_entered_at = None;
    let theme = theme();
    let mut terminal = Terminal::new(TestBackend::new(VW as u16, 6)).unwrap();
    terminal
        .draw(|frame| {
            let view = RenderedView {
                cursor_style: theme.status_mode_rendered,
                visual_kind: None,
                drop_indicator: None,
                show_table_buttons: false,
                state: &st,
                theme,
            };
            frame.render_stateful_widget(view, frame.area(), &mut RenderedViewState::default());
        })
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let row = |y: u16| -> String {
        (0..VW as u16)
            .filter_map(|x| buf.cell((x, y)).map(|c| c.symbol().to_string()))
            .collect::<String>()
    };
    let rows: Vec<String> = (0..6).map(row).collect();
    let body = rows
        .iter()
        .find(|r| r.contains("**body**"))
        .unwrap_or_else(|| panic!("the raw line is revealed: {rows:#?}"));
    assert!(body.starts_with("  **body**"), "{body:?}");
}

/// A heading in a section is a top-level block like any other, so the breadcrumb names it.
#[test]
fn the_breadcrumb_names_a_heading_inside_a_section() {
    let src = "# Top\n\n<details open>\n<summary>S</summary>\n\n## Inner\n\nbody\n\n</details>\n";
    let mut st = state(src, Mode::Rendered);
    st.place_cursor(st.buffer.line_to_char(7));
    assert_eq!(st.section_chain(VW), ["Top", "Inner"]);
}

// ── Previews that restore the view ────────────────────────────────────────

/// Two collapsed sections far below the cursor, then a line the viewport is scrolled to.
fn preview_doc() -> String {
    format!(
        "{}<details>\n\nalpha one\n\n</details>\n\n<details>\n\nalpha bravo\n\n</details>\n\n{}target\n",
        "intro\n\n".repeat(5),
        "filler\n\n".repeat(40)
    )
}

/// The rendered line `target` starts on, as visual rows.
fn target_row(st: &EditorState, src: &str) -> usize {
    let byte = src.find("target").unwrap();
    let line = st.parsed.source_map.rendered_lines_for_byte(byte).start;
    st.parsed.visual_rows_before(line, VW)
}

/// Esc out of `/`: the matches it parked on opened their sections, which close again, so the
/// restored scroll shows what it showed before.
#[test]
fn an_aborted_incsearch_closes_the_sections_it_opened() {
    use edamame::editor::vim_ops::incsearch::{end_incsearch, update_incsearch};

    let src = preview_doc();
    let mut st = state(&src, Mode::Rendered);
    st.set_viewport_width(VW);
    st.place_cursor(
        st.buffer
            .line_to_char(st.buffer.byte_to_line(src.find("target").unwrap())),
    );
    st.scroll = 20;
    let before = target_row(&st, &src);
    let mut session = None;
    update_incsearch(&mut st, &mut session, "alpha", true, VP, VW);
    assert_eq!(
        collapsed(&st),
        [false, true],
        "the parked match opened its section"
    );
    end_incsearch(&mut st, &mut session);
    assert_eq!(collapsed(&st), [true, true]);
    assert_eq!((st.scroll, target_row(&st, &src)), (20, before));
}

/// Each keystroke re-parks from the saved view: the section the last one opened closes when the
/// match moves on, leaving no trail.
#[test]
fn incsearch_narrowing_leaves_no_trail_of_open_sections() {
    use edamame::editor::vim_ops::incsearch::{end_incsearch, update_incsearch};

    let src = preview_doc();
    let mut st = state(&src, Mode::Rendered);
    let mut session = None;
    update_incsearch(&mut st, &mut session, "alpha", true, VP, VW);
    assert_eq!(collapsed(&st), [false, true]);
    update_incsearch(&mut st, &mut session, "alpha b", true, VP, VW);
    assert_eq!(collapsed(&st), [true, false]);
    end_incsearch(&mut st, &mut session);
    assert_eq!(collapsed(&st), [true, true]);
}

/// A `:s` preview parks on its first match the same way, and cancelling it closes the section.
#[test]
fn a_cancelled_substitute_preview_closes_the_section_it_opened() {
    use edamame::editor::vim_ops::preview::{clear_substitute_preview, update_substitute_preview};

    let src = preview_doc();
    let mut st = state(&src, Mode::Rendered);
    st.set_viewport_width(VW);
    st.place_cursor(
        st.buffer
            .line_to_char(st.buffer.byte_to_line(src.find("target").unwrap())),
    );
    st.scroll = 20;
    let before = target_row(&st, &src);
    update_substitute_preview(&mut st, "%s/bravo/charlie", None, VP, VW);
    assert_eq!(collapsed(&st), [true, false]);
    // A recompute starts from the saved choices too.
    update_substitute_preview(&mut st, "%s/one/two", None, VP, VW);
    assert_eq!(collapsed(&st), [false, true]);
    assert!(clear_substitute_preview(&mut st, true));
    assert_eq!(collapsed(&st), [true, true]);
    assert_eq!(st.buffer.contents(), src);
    assert_eq!((st.scroll, target_row(&st, &src)), (20, before));
}

/// A choice the user made before the preview survives it, open or closed.
#[test]
fn a_preview_keeps_choices_made_before_it() {
    use edamame::editor::vim_ops::incsearch::{end_incsearch, update_incsearch};

    let src = preview_doc();
    let mut st = state(&src, Mode::Rendered);
    st.toggle_details(DetailsId(1));
    assert_eq!(collapsed(&st), [true, false]);
    let mut session = None;
    update_incsearch(&mut st, &mut session, "one", true, VP, VW);
    assert_eq!(collapsed(&st), [false, false]);
    end_incsearch(&mut st, &mut session);
    assert_eq!(collapsed(&st), [true, false]);
}
