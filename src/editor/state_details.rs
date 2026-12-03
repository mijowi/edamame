//! Collapsible `<details>` sections: the session's open / closed choices, toggling them, and
//! the rule that keeps the cursor out of a collapsed body by expanding it.  The parse resolves
//! the choices into each `Block::DetailsOpen`; see `docs/dev/details.md`.

use crate::document::{row_map, ParsedDoc};
use crate::editor::{EditorState, Mode};
use crate::markdown::{DetailsId, DetailsState};

impl EditorState {
    // ── Query ─────────────────────────────────────────────────────────────

    /// The innermost section around the cursor, its tag lines included, outside Raw mode.  Read
    /// by line, so a deferred parse (a typing burst never crosses a line) still answers right.
    pub fn details_at_cursor(&self) -> Option<DetailsId> {
        if self.mode == Mode::Raw {
            return None;
        }
        let line = self.buffer.char_to_line(self.cursor.offset);
        self.parsed.details_at_line(line).map(|d| d.id)
    }

    // ── Toggle ────────────────────────────────────────────────────────────

    /// Expand or collapse section `id`.  Collapsing one the cursor is inside moves the cursor to
    /// its summary, so the cursor never sits on a hidden line; collapsing one whose summary is
    /// scrolled out of view above brings the summary to the top of the viewport, rather than
    /// leaving the viewport wherever the shorter document puts it.
    pub fn set_details_expanded(&mut self, id: DetailsId, expanded: bool) {
        let width = self.viewport_width.max(1);
        let summary_above = |s: &Self| {
            let row = s.parsed.details.get(id.0 as usize)?.summary_row?;
            let top = s.parsed.visual_rows_before(row, width);
            Some(top).filter(|&top| top < s.scroll)
        };
        let scrolled_past = !expanded && summary_above(self).is_some();
        self.details.overrides.insert(id, expanded);
        self.refresh_parsed();
        if expanded {
            return;
        }
        self.park_cursor_outside_collapsed();
        if scrolled_past {
            if let Some(row) = self
                .parsed
                .details
                .get(id.0 as usize)
                .and_then(|d| d.summary_row)
            {
                self.scroll = self.parsed.visual_rows_before(row, width);
            }
        }
    }

    /// Flip section `id`.
    pub fn toggle_details(&mut self, id: DetailsId) {
        let Some(collapsed) = self.parsed.details.get(id.0 as usize).map(|d| d.collapsed) else {
            return;
        };
        self.set_details_expanded(id, collapsed);
    }

    /// Flip the innermost section around the cursor.  `false` when it is in none.
    pub fn toggle_details_at_cursor(&mut self) -> bool {
        let Some(id) = self.details_at_cursor() else {
            return false;
        };
        self.toggle_details(id);
        true
    }

    /// Expand every section if any is collapsed, otherwise collapse them all, keeping the line
    /// at the top of the viewport there (or, now hidden, the section hiding it).
    pub fn toggle_all_details(&mut self, viewport_width: usize) {
        if self.parsed.details.is_empty() {
            return;
        }
        let expand = self.parsed.details.iter().any(|d| d.collapsed);
        let anchor = self.top_source_byte(viewport_width);
        self.details
            .overrides
            .extend(self.parsed.details.iter().map(|d| (d.id, expand)));
        self.refresh_parsed();
        if !expand {
            self.park_cursor_outside_collapsed();
        }
        if let Some(byte) = anchor {
            let line = self.rendered_line_for_byte(byte);
            self.scroll = self.parsed.visual_rows_before(line, viewport_width.max(1));
            self.clamp_scroll_to_document();
        }
    }

    /// Put the section choices back to `saved`, re-parsing only when they differ.  A preview
    /// that parks the cursor on a match (vim's `/`, `?` and `:s`) opens the sections it passes
    /// through; ending or recomputing the preview must close them again, before its saved scroll
    /// is restored against the layout it was taken in.
    pub(crate) fn restore_details(&mut self, saved: &DetailsState) {
        if self.details != *saved {
            self.details = saved.clone();
            self.refresh_parsed();
        }
    }

    // ── Keeping the cursor visible ────────────────────────────────────────

    /// Expand every collapsed section hiding the cursor: entering a section opens it, however
    /// the cursor got there (a motion, a click, a search match, undo).  `true` when one opened.
    /// Raw mode shows every line, so it is left alone.  Run first thing by
    /// [`Self::update_cursor_block`], which every cursor placement ends in.
    pub(crate) fn expand_details_at_cursor(&mut self) -> bool {
        if self.mode == Mode::Raw || self.parsed.details.is_empty() {
            return false;
        }
        // Asked by line, which a deferred parse (a typing burst, never crossing a line) still
        // answers right, so typing never forces a parse per keystroke.  Only a hidden cursor
        // flushes, before the ids are read.
        if self
            .parsed
            .collapsed_covering(self.cursor_line())
            .next()
            .is_none()
        {
            return false;
        }
        self.flush_parsed_if_dirty();
        self.expand_details_at_line(self.cursor_line())
    }

    /// Expand every collapsed section hiding source byte `byte`: a link's target inside one.
    /// `true` when one opened.
    pub fn expand_details_at_byte(&mut self, byte: usize) -> bool {
        self.expand_details_at_line(self.parsed.byte_to_line(byte))
    }

    fn expand_details_at_line(&mut self, line: usize) -> bool {
        let ids: Vec<DetailsId> = self.parsed.collapsed_covering(line).map(|d| d.id).collect();
        if ids.is_empty() {
            return false;
        }
        self.details
            .overrides
            .extend(ids.into_iter().map(|id| (id, true)));
        self.refresh_parsed();
        true
    }

    /// After a vertical move, step over a collapsed body instead of into it: down to the line
    /// after the section, or up onto its summary line.  At the end of the document, where there is
    /// no line after it, back to `from`.
    pub(crate) fn skip_collapsed_details(&mut self, down: bool, from: usize) {
        if self.mode == Mode::Raw || self.parsed.details.is_empty() {
            return;
        }
        self.flush_parsed_if_dirty();
        // The outermost collapsed section hides the rest.
        let Some(section) = self.parsed.collapsed_covering(self.cursor_line()).next() else {
            return;
        };
        let line = if down {
            if section.span_lines.end >= self.buffer.line_count() {
                self.cursor.offset = from;
                return;
            }
            section.span_lines.end
        } else {
            // Its last opening line: the `<summary>` one, when the tags take two.
            section.head_lines.end.saturating_sub(1)
        };
        self.cursor.offset = self.cursor_offset_on_line(line);
    }

    fn cursor_line(&self) -> usize {
        self.buffer.char_to_line(self.cursor.offset)
    }

    /// The char offset on buffer line `line` nearest the preferred column.
    fn cursor_offset_on_line(&self, line: usize) -> usize {
        let start = self.buffer.line_to_char(line);
        let len = crate::editor::state::line_text_trimmed(&self.buffer, line)
            .chars()
            .count();
        start + self.cursor.preferred_col.min(len)
    }

    /// Move the cursor onto the summary of the outermost collapsed section hiding it, if any:
    /// its last opening line, where [`Self::skip_collapsed_details`] lands moving up.
    fn park_cursor_outside_collapsed(&mut self) {
        let Some(line) = self
            .parsed
            .collapsed_covering(self.cursor_line())
            .next()
            .map(|d| d.head_lines.end.saturating_sub(1))
        else {
            return;
        };
        self.place_cursor(self.buffer.line_to_char(line));
    }

    // ── Scroll anchoring ──────────────────────────────────────────────────

    /// The source byte starting the line the top of the viewport shows.
    fn top_source_byte(&self, width: usize) -> Option<usize> {
        if self.mode == Mode::Raw {
            return None;
        }
        let (line, _) = self.parsed.line_at_visual_row(self.scroll, width.max(1));
        let block = self.parsed.source_map.block_for_rendered_line(line)?;
        let first = self.parsed.source_map.rendered_lines_for_block(block).start;
        let start = self
            .parsed
            .source_map
            .original_range_for_block(block)?
            .start;
        let rel = row_map::line_for_row(&self.parsed, block, line.saturating_sub(first));
        Some(
            self.parsed
                .line_start_byte(self.parsed.byte_to_line(start) + rel),
        )
    }

    /// The rendered line showing source byte `byte`: a hidden line's is the disclosure row of
    /// the section hiding it.
    fn rendered_line_for_byte(&self, byte: usize) -> usize {
        // A hidden block owns no rows: it shows as the outermost collapsed section's summary.
        if let Some(row) = self
            .parsed
            .collapsed_covering(self.parsed.byte_to_line(byte))
            .next()
            .and_then(|d| d.summary_row)
        {
            return row;
        }
        let map = &self.parsed.source_map;
        let Some(block) = map.block_for_byte(byte) else {
            return 0;
        };
        let first = map.rendered_lines_for_block(block).start;
        let start = map.original_range_for_block(block).map_or(0, |r| r.start);
        let rel = self
            .parsed
            .byte_to_line(byte)
            .saturating_sub(self.parsed.byte_to_line(start));
        first + row_map::row_for_line(&self.parsed, block, rel)
    }

    // ── Reconciling across edits ──────────────────────────────────────────

    /// Keep the user's choices on the sections they were made for when an edit adds or removes
    /// sections, shifting every [`DetailsId`] after it.  `old` is the parse the edit replaced.
    ///
    /// Sections are matched by position, not by summary (which repeats: every section without
    /// one shows "Details").  The edit is the span between the old and new sources' common prefix
    /// and suffix.  A choice follows its section when the section's opening lines lie wholly
    /// before that span (same bytes), wholly after it (shifted by the length change), or wholly
    /// around it (a summary being typed: same start), and a section still opens there.  Any other
    /// section the edit touched loses its choice and reverts to its `open` attribute: one edit
    /// can remove a section and add another while keeping the count (a reload, a paste over a
    /// selection), so an unchanged count says nothing about which section is which.  `true` when
    /// a choice moved or was dropped, so the caller must rebuild the parse.
    ///
    /// One edit can change text in several places (`:%s`, replace all, the live `:s` preview, a
    /// reload), and the span then runs from the first change to the last, over sections it never
    /// touched.  Those keep their choices when the sections whose opening lines the span overlaps
    /// are as many before as after it and pair up, in order, with byte-identical opening lines.
    /// Identical opening lines can't say which is which, so an edit that removes one of two
    /// identical sections and adds a third may move a choice to its neighbor.
    ///
    /// In repeated text the span can slide: pasting a section next to an identical one reads
    /// the same before it as after it.  The cursor, which an edit leaves at the end of the text
    /// it inserted, picks the placement; it is only consulted within that window, so a cursor
    /// unrelated to the change (a reload) cannot misplace a choice.
    pub(crate) fn reconcile_details(&mut self, old: &ParsedDoc) -> bool {
        let new = &self.parsed;
        let (old_src, new_src) = (old.source().as_bytes(), new.source().as_bytes());
        let max_prefix = common_prefix(old_src, new_src);
        let min_suffix = common_suffix(&old_src[max_prefix..], &new_src[max_prefix..]);
        // How far left the span can slide: the suffix the whole sources share past `min_suffix`.
        let slack = common_suffix(old_src, new_src) - min_suffix;
        let inserted = new_src.len() - max_prefix - min_suffix;
        let rope = self.buffer.rope();
        let cursor = rope.char_to_byte(self.cursor.offset.min(rope.len_chars()));
        let prefix = cursor
            .saturating_sub(inserted)
            .clamp(max_prefix.saturating_sub(slack), max_prefix);
        let suffix = min_suffix + (max_prefix - prefix);
        let edit_end = old_src.len() - suffix;
        let new_edit_end = new_src.len() - suffix;
        let new_head_at = |start: usize| -> Option<DetailsId> {
            let i = new
                .details
                .binary_search_by_key(&start, |d| d.head_bytes.start)
                .ok()?;
            Some(new.details[i].id)
        };
        let before = std::mem::take(&mut self.details.overrides);
        let mut any_overlapped = false;
        for (id, &expanded) in &before {
            let Some(head) = old.details.get(id.0 as usize).map(|d| &d.head_bytes) else {
                continue;
            };
            let moved = match place(head, prefix, edit_end) {
                Place::Before | Place::Around => new_head_at(head.start),
                Place::After => new_head_at(head.start - edit_end + new_edit_end),
                Place::Overlapped => {
                    any_overlapped = true;
                    None
                }
            };
            if let Some(id) = moved {
                self.details.overrides.insert(id, expanded);
            }
        }
        if any_overlapped {
            let (olds, news) = (
                overlapped_heads(old, prefix, edit_end),
                overlapped_heads(new, prefix, new_edit_end),
            );
            if olds.len() == news.len() {
                for ((old_id, old_head), (new_id, new_head)) in olds.iter().zip(&news) {
                    if let Some(&expanded) = before.get(old_id).filter(|_| old_head == new_head) {
                        self.details.overrides.insert(*new_id, expanded);
                    }
                }
            }
        }
        self.details.overrides != before
    }
}

/// Where a section's opening lines lie relative to an edit's span `prefix..edit_end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Wholly before it: the same bytes.
    Before,
    /// Wholly after it: shifted by the length change.
    After,
    /// Wholly around it: a summary being typed.
    Around,
    /// Partly in it.
    Overlapped,
}

/// See [`Place`].  "After" is tested before "around": text inserted right at a section's start
/// moves it, though the empty-at-the-start span also lies within its opening lines.
fn place(head: &std::ops::Range<usize>, prefix: usize, edit_end: usize) -> Place {
    if head.end <= prefix {
        Place::Before
    } else if head.start >= edit_end {
        Place::After
    } else if head.start <= prefix && edit_end <= head.end {
        Place::Around
    } else {
        Place::Overlapped
    }
}

/// The id and opening-line bytes of every section in `doc` whose opening lines the edit span
/// `prefix..edit_end` overlaps, in document order.
fn overlapped_heads(doc: &ParsedDoc, prefix: usize, edit_end: usize) -> Vec<(DetailsId, &[u8])> {
    let src = doc.source().as_bytes();
    doc.details
        .iter()
        .filter(|d| place(&d.head_bytes, prefix, edit_end) == Place::Overlapped)
        .map(|d| (d.id, &src[d.head_bytes.clone()]))
        .collect()
}

/// The length of the longest common prefix of `a` and `b`.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// The length of the longest common suffix of `a` and `b`.
fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
}

#[cfg(test)]
mod tests {
    use crate::editor::{EditorState, Mode};
    use crate::markdown::DetailsId;

    const DOC: &str = "intro\n\n<details>\n<summary>One</summary>\n\nbody one\n\n</details>\n\nmiddle\n\n<details open>\n<summary>Two</summary>\n\nbody two\n\n</details>\n\nend\n";

    fn state(src: &str) -> EditorState {
        let theme = Box::leak(Box::new(crate::config::Theme::default()));
        let mut s = EditorState::new(crate::document::Buffer::from_str(src), theme);
        s.mode = Mode::Rendered;
        s.refresh_parsed();
        s
    }

    fn collapsed(s: &EditorState) -> Vec<bool> {
        s.parsed.details.iter().map(|d| d.collapsed).collect()
    }

    fn line_of(s: &EditorState) -> usize {
        s.buffer.char_to_line(s.cursor.offset)
    }

    #[test]
    fn defaults_follow_the_open_attribute() {
        assert_eq!(collapsed(&state(DOC)), [true, false]);
    }

    #[test]
    fn toggling_flips_one_section() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(0));
        assert_eq!(collapsed(&s), [false, false]);
        s.toggle_details(DetailsId(1));
        assert_eq!(collapsed(&s), [false, true]);
    }

    #[test]
    fn toggle_all_expands_then_collapses() {
        let mut s = state(DOC);
        s.toggle_all_details(80);
        assert_eq!(collapsed(&s), [false, false]);
        s.toggle_all_details(80);
        assert_eq!(collapsed(&s), [true, true]);
    }

    /// Collapsing every section while the viewport's top line is in a body leaves that
    /// section's summary at the top: the line is hidden, and owns no row of its own.
    #[test]
    fn collapse_all_anchors_a_hidden_top_line_on_its_summary() {
        let body = "line\n\n".repeat(40);
        let src = format!("intro\n\n<details open>\n<summary>S</summary>\n\n{body}</details>\n");
        let mut s = state(&src);
        s.set_viewport_width(80);
        let summary = s.parsed.details[0].summary_row.unwrap();
        s.scroll = s.parsed.visual_rows_before(summary, 80) + 10;
        s.toggle_all_details(80);
        assert_eq!(collapsed(&s), [true]);
        let summary = s.parsed.details[0].summary_row.unwrap();
        assert_eq!(s.scroll, s.parsed.visual_rows_before(summary, 80));
    }

    #[test]
    fn cursor_entering_a_body_expands_it() {
        let mut s = state(DOC);
        let body = s.buffer.line_to_char(5);
        s.place_cursor(body);
        assert_eq!(collapsed(&s), [false, false]);
        assert_eq!(line_of(&s), 5);
    }

    #[test]
    fn the_cursor_may_rest_on_a_collapsed_summary() {
        let mut s = state(DOC);
        s.place_cursor(s.buffer.line_to_char(3));
        assert_eq!(collapsed(&s), [true, false]);
        assert_eq!(s.details_at_cursor(), Some(DetailsId(0)));
    }

    #[test]
    fn collapsing_around_the_cursor_parks_it_on_the_summary() {
        let mut s = state(DOC);
        s.place_cursor(s.buffer.line_to_char(14));
        s.set_details_expanded(DetailsId(1), false);
        assert_eq!(
            line_of(&s),
            12,
            "the `<summary>` line, not `<details open>`"
        );
        assert_eq!(collapsed(&s), [true, true]);
    }

    #[test]
    fn moving_down_from_a_collapsed_summary_skips_the_body() {
        let mut s = state(DOC);
        s.place_cursor(s.buffer.line_to_char(3));
        s.move_cursor_line(true, false, 80);
        s.update_cursor_block();
        assert_eq!(line_of(&s), 8);
        assert_eq!(collapsed(&s), [true, false]);
    }

    #[test]
    fn moving_up_onto_a_collapsed_section_lands_on_its_summary() {
        let mut s = state(DOC);
        s.place_cursor(s.buffer.line_to_char(8));
        s.move_cursor_line(false, false, 80);
        s.update_cursor_block();
        assert_eq!(line_of(&s), 3);
        assert_eq!(collapsed(&s), [true, false]);
    }

    #[test]
    fn raw_mode_ignores_folds() {
        let mut s = state(DOC);
        s.mode = Mode::Raw;
        s.place_cursor(s.buffer.line_to_char(5));
        assert_eq!(collapsed(&s), [true, false]);
    }

    #[test]
    fn choices_follow_their_sections_when_one_is_inserted_above() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(1));
        assert_eq!(collapsed(&s), [true, true]);
        let new = format!("<details open>\n<summary>Zero</summary>\n\nz\n\n</details>\n\n{DOC}");
        s.buffer = crate::document::Buffer::from_str(&new);
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [false, true, true]);
    }

    /// Summaries repeat (every section without one is "Details"), so matching is by position.
    #[test]
    fn choices_follow_their_sections_when_summaries_repeat() {
        let sec = "<details>\n\nbody\n\n</details>\n\n";
        let doc = sec.repeat(3);
        let mut s = state(&doc);
        s.toggle_details(DetailsId(2));
        assert_eq!(collapsed(&s), [true, true, false]);
        // Pasted above the first: the cursor ends after the pasted copy.
        s.buffer = crate::document::Buffer::from_str(&format!("{sec}{doc}"));
        s.cursor.offset = sec.len();
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true, true, true, false]);
    }

    /// The same text appended instead: the cursor, now at the end, keeps the choice in place.
    #[test]
    fn the_cursor_places_an_edit_within_repeated_text() {
        let sec = "<details>\n\nbody\n\n</details>\n\n";
        let doc = sec.repeat(3);
        let mut s = state(&doc);
        s.toggle_details(DetailsId(2));
        let new = format!("{doc}{sec}");
        s.buffer = crate::document::Buffer::from_str(&new);
        s.cursor.offset = new.len();
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true, true, false, true]);
    }

    #[test]
    fn a_section_added_inside_an_open_body_keeps_the_outer_choice() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(0));
        assert_eq!(collapsed(&s), [false, false]);
        let new = DOC.replace(
            "body one\n",
            "body one\n\n<details>\n\nnested\n\n</details>\n",
        );
        s.buffer = crate::document::Buffer::from_str(&new);
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [false, true, false]);
    }

    #[test]
    fn removing_a_section_drops_only_its_own_choice() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(0));
        s.toggle_details(DetailsId(1));
        assert_eq!(collapsed(&s), [false, true]);
        let start = DOC.find("<details>").unwrap();
        let end = DOC.find("</details>\n").unwrap() + "</details>\n".len();
        s.buffer = crate::document::Buffer::from_str(&format!("{}{}", &DOC[..start], &DOC[end..]));
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true], "section Two keeps its choice");
        assert_eq!(s.details.overrides.len(), 1);
    }

    /// One edit removing a section and adding another keeps the count but shifts every id: a
    /// choice must not land on the section that took its id.
    #[test]
    fn a_count_keeping_edit_does_not_hand_a_choice_to_another_section() {
        let a = "<details>\n<summary>A</summary>\n\na\n\n</details>\n\n";
        let b = "<details>\n<summary>B</summary>\n\nb\n\n</details>\n\n";
        let c = "<details>\n<summary>C</summary>\n\nc\n\n</details>\n";
        let mut s = state(&format!("{a}mid\n\n{b}"));
        s.set_details_expanded(DetailsId(1), true);
        assert_eq!(collapsed(&s), [true, false]);
        // A reload: A gone, C added after B.
        s.buffer = crate::document::Buffer::from_str(&format!("mid\n\n{b}{c}"));
        s.cursor.offset = 0;
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true, true], "C must not inherit B's choice");
    }

    /// One edit changing text above and below the sections (`:%s`, replace all, a reload)
    /// spans all of them; their opening lines are unchanged, so they keep their choices.
    #[test]
    fn an_edit_in_two_places_keeps_the_choices_between_them() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(0));
        assert_eq!(collapsed(&s), [false, false]);
        let new = DOC.replace("intro", "INTRO").replace("end\n", "END\n");
        s.buffer = crate::document::Buffer::from_str(&new);
        s.cursor.offset = 0;
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [false, false]);
    }

    /// The same, where the edit also rewrites one section's summary: that section's opening lines
    /// differ, so it drops its choice; the other keeps its own.
    #[test]
    fn an_edit_in_two_places_drops_the_choice_of_a_summary_it_rewrote() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(0));
        s.toggle_details(DetailsId(1));
        assert_eq!(collapsed(&s), [false, true]);
        let new = DOC
            .replace("intro", "INTRO")
            .replace("One", "Uno")
            .replace("end\n", "END\n");
        s.buffer = crate::document::Buffer::from_str(&new);
        s.cursor.offset = 0;
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true, true]);
    }

    /// Typing in a summary keeps the count and touches the section's opening lines: its choice
    /// stays.
    #[test]
    fn editing_a_summary_keeps_its_choice() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(1));
        assert_eq!(collapsed(&s), [true, true]);
        let new = DOC.replace("<summary>Two</summary>", "<summary>Twofold</summary>");
        s.buffer = crate::document::Buffer::from_str(&new);
        s.cursor.offset = s.buffer.rope().byte_to_char(new.find("fold").unwrap() + 4);
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true, true]);
        assert_eq!(s.details.overrides.get(&DetailsId(1)), Some(&false));
    }

    /// Text inserted right before `<details>` moves the section, and its choice moves with it.
    #[test]
    fn text_inserted_at_a_sections_start_carries_its_choice() {
        let mut s = state(DOC);
        s.toggle_details(DetailsId(1));
        let at = DOC.find("<details open>").unwrap();
        let new = format!(
            "{}<details>\n\nnew\n\n</details>\n\n{}",
            &DOC[..at],
            &DOC[at..]
        );
        s.buffer = crate::document::Buffer::from_str(&new);
        s.cursor.offset = s
            .buffer
            .rope()
            .byte_to_char(at + "<details>\n\nnew\n\n</details>\n\n".len());
        s.refresh_parsed();
        assert_eq!(collapsed(&s), [true, true, true]);
    }

    /// A typing burst defers the re-parse, leaving the parse's byte offsets behind the buffer.
    /// The section lookups read lines, which an in-line edit never moves, so they stay right
    /// and typing on a collapsed summary forces no parse.
    #[test]
    fn section_lookups_survive_a_deferred_parse() {
        let mut s = state(DOC);
        let summary_end = s.buffer.line_to_char(4) - 1;
        s.place_cursor(summary_end);
        s.apply_delta(crate::document::EditDelta {
            offset: summary_end,
            removed: String::new(),
            inserted: "x".repeat(40),
        });
        assert!(s.parsed_dirty, "precondition: the parse is deferred");
        assert_eq!(s.details_at_cursor(), Some(DetailsId(0)));
        assert!(!s.expand_details_at_cursor());
        assert!(s.parsed_dirty, "no parse was forced");
        assert_eq!(collapsed(&s), [true, false]);
    }
}
