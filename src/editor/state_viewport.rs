//! Viewport / scroll arithmetic for `EditorState`.  Scroll bounds are visual rows (wrapped
//! at `viewport_width`) in Rendered/Preview and buffer lines in Raw; pass the width and the
//! implementation picks the ruler.

use crate::document::visual_cache::VisualRowCache;
use crate::editor::row_offset;
use crate::editor::state::{line_text_trimmed, raw_cursor_visual_row, rendered_cursor_visual_row};
use crate::editor::{EditorState, Mode};

/// Raw-mode visual-row cache entry: a [`VisualRowCache`] keyed by the `Buffer::version()`
/// it was built from (width invalidation is the cache's own job).
#[derive(Debug, Clone)]
pub(crate) struct RawVisualRowCache {
    buffer_version: u64,
    inner: VisualRowCache,
}

impl EditorState {
    pub fn scroll_up(&mut self, n: usize) {
        self.scroll = self.scroll.saturating_sub(n);
    }

    /// Scroll down by `n` visual rows; the last row may reach the top of the viewport.
    pub fn scroll_down(&mut self, n: usize, _viewport_height: usize) {
        let total = self.total_visual_rows_for_mode(self.viewport_width);
        let max = total.saturating_sub(1);
        self.scroll = (self.scroll + n).min(max);
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll = 0;
    }

    /// Pull `scroll` back inside the document when a rebuild has shrunk the row space under a
    /// reader who is scrolled down.  Without it the viewport sits past the last row and paints
    /// nothing at all — a blank screen for a document that is merely shorter than it was.
    ///
    /// The bound is the one the scroll ops use ([`Self::scroll_down`]: the last row may reach the
    /// top of the viewport), not `scroll_to_bottom`'s tighter one, so this can only ever undo a
    /// scroll the reader could not have asked for.
    pub fn clamp_scroll_to_document(&mut self) {
        let max = self
            .total_visual_rows_for_mode(self.viewport_width)
            .saturating_sub(1);
        self.scroll = self.scroll.min(max);
    }

    /// Scroll so the last document line sits at the bottom of the viewport.
    pub fn scroll_to_bottom(&mut self, viewport_height: usize, viewport_width: usize) {
        let total = self.total_visual_rows_for_mode(viewport_width);
        if total == 0 {
            self.scroll = 0;
        } else {
            self.scroll = total.saturating_sub(viewport_height);
        }
    }

    /// Smallest scroll offset at which rendered line `target_last` still fits on the last
    /// visual row of a `viewport_height`-row viewport wrapped at `viewport_width`.
    #[allow(dead_code)]
    pub(crate) fn scroll_for_last_visible(
        &self,
        target_last: usize,
        viewport_height: usize,
        viewport_width: usize,
    ) -> usize {
        if viewport_height == 0 {
            return target_last;
        }
        let lines = &self.parsed.lines;
        if lines.is_empty() {
            return 0;
        }
        let target_last = target_last.min(lines.len() - 1);

        let mut rows_used = 0usize;
        let mut line_idx = target_last;
        loop {
            let rows = self
                .parsed
                .visual_rows_for_line_at(line_idx, viewport_width);
            if rows_used + rows > viewport_height {
                return line_idx + 1;
            }
            rows_used += rows;
            if line_idx == 0 {
                return 0;
            }
            line_idx -= 1;
        }
    }

    /// Pull a cursor that was scrolled off the top back to the first visible line.
    pub fn clamp_cursor_to_viewport_top(&mut self) {
        if self.mode == Mode::Preview {
            return;
        }

        let cursor_row = self.cursor_visual_row(self.viewport_width);
        if cursor_row < self.scroll {
            self.cursor.offset = self.char_offset_at_visual_row(self.scroll, self.viewport_width);
            self.cursor.preferred_col = self.cursor.cell_col(&self.buffer);
            self.update_cursor_block();
        }
    }

    /// Total visual rows to use for scroll-bound calculations, based on current mode.
    pub fn total_visual_rows_for_mode(&self, width: usize) -> usize {
        match self.mode {
            Mode::Raw => self.raw_total_visual_rows(width),
            Mode::Diff => self
                .diff
                .as_ref()
                .map(|d| d.total_visual_rows(width))
                .unwrap_or(0),
            // `effective_rows` is the identity unless a reflowed cursor block is revealed, so this
            // equals `parsed.total_visual_rows(width)` everywhere except that reveal.
            _ => self.effective_rows(width).total_visual_rows(),
        }
    }

    /// Top padding actually painted for the current viewport height.  The logical padding is
    /// kept intact so a transiently short resize does not discard the reader's free scroll and
    /// restoring the window restores the view; within a short viewport it is clamped to leave
    /// at least one content row visible.
    pub fn typewriter_padding(&self) -> usize {
        if self.typewriter_top_padding == 0 {
            0
        } else if self.viewport_height == 0 {
            self.typewriter_top_padding
        } else {
            self.typewriter_top_padding
                .min(self.viewport_height.saturating_sub(1))
        }
    }

    /// Signed vertical view offset: positive scrolls the document up, negative is virtual top
    /// padding above document row 0.  Screen row of document visual row `v` is `v - offset`.
    pub fn typewriter_view_offset(&self) -> isize {
        self.scroll as isize - self.typewriter_top_padding as isize
    }

    pub(crate) fn set_typewriter_view_offset(&mut self, offset: isize) {
        if offset >= 0 {
            self.scroll = offset as usize;
            self.typewriter_top_padding = 0;
        } else {
            self.scroll = 0;
            self.typewriter_top_padding = (-offset) as usize;
        }
    }

    /// The view offset at which the cursor sits at the viewport's vertical middle.
    fn typewriter_center_offset(&self, viewport_height: usize, viewport_width: usize) -> isize {
        if !self.typewriter_active() {
            return 0;
        }
        let target = (viewport_height / 2) as isize;
        let cursor_row = self.cursor_visual_row(viewport_width.max(1)) as isize;
        (cursor_row - target).min(0)
    }

    /// Blank rows the centered view keeps above document row 0 (the scrollbar's virtual top
    /// band).  Zero once the cursor is at or below the middle row.
    pub fn typewriter_center_padding(
        &self,
        viewport_height: usize,
        viewport_width: usize,
    ) -> usize {
        (-self.typewriter_center_offset(viewport_height, viewport_width)).max(0) as usize
    }

    /// Total rows the typewriter view scrolls over, including the virtual top padding band.
    pub fn typewriter_scrollbar_total(
        &self,
        viewport_height: usize,
        viewport_width: usize,
    ) -> usize {
        // The view can scroll from the centered top through the last document row at the
        // top of the viewport. Include both virtual bands in the same fixed coordinate
        // space as typewriter_scrollbar_position, independent of cursor location.
        let top_pad = viewport_height / 2;
        let bottom_pad = viewport_height.saturating_sub(1);
        self.total_visual_rows_for_mode(viewport_width)
            .saturating_add(top_pad)
            .saturating_add(bottom_pad)
    }

    /// Total rows used by the scrollbar track for a viewport, accounting for typewriter's
    /// virtual padding when active.
    pub fn scrollbar_total_rows(&self, viewport_height: usize, viewport_width: usize) -> usize {
        if self.typewriter_active() {
            self.typewriter_scrollbar_total(viewport_height, viewport_width)
        } else {
            self.total_visual_rows_for_mode(viewport_width)
        }
    }

    /// Scrollbar position matching [`Self::typewriter_view_offset`] in that virtual coordinate
    /// space, so consuming padding moves the thumb exactly as it moves the view.
    pub fn typewriter_scrollbar_position(
        &self,
        viewport_height: usize,
        _viewport_width: usize,
    ) -> usize {
        let target = (viewport_height / 2) as isize;
        (target + self.typewriter_view_offset()).max(0) as usize
    }

    /// Move a freely scrolling typewriter view by `delta` rows, consuming/restoring the virtual
    /// top padding before scrolling the document.  Clamped so wheel/keyboard up stops at the
    /// centered top and down at the last visual row.  Returns `false` when typewriter is off.
    pub fn typewriter_scroll_by(
        &mut self,
        delta: isize,
        viewport_height: usize,
        viewport_width: usize,
    ) -> bool {
        if !self.typewriter_active() {
            return false;
        }
        let height = if viewport_height > 0 {
            viewport_height
        } else {
            self.viewport_height
        };
        if height > 0 {
            self.viewport_height = height;
        }
        let total = self.total_visual_rows_for_mode(viewport_width.max(1));
        let max = total.saturating_sub(1) as isize;
        let center = self.typewriter_center_offset(height, viewport_width.max(1));
        let current = self.typewriter_view_offset();
        // If the view already sits above the cursor's centered position (e.g. clicking a row
        // below center while parked at the top), clamping to `center` would reverse an upward
        // scroll.  Allow free movement within the physical padding band instead.
        let min = if current < center {
            -((height.saturating_sub(1)) as isize)
        } else {
            center
        };
        let offset = (current + delta).clamp(min.min(center), max.max(min));
        self.set_typewriter_view_offset(offset);
        self.typewriter_manual_scroll = true;
        true
    }

    /// Scroll freely to the topmost reachable view (the centered top near the document start).
    pub fn typewriter_scroll_to_min(
        &mut self,
        viewport_height: usize,
        viewport_width: usize,
    ) -> bool {
        if !self.typewriter_active() {
            return false;
        }
        let height = if viewport_height > 0 {
            viewport_height
        } else {
            self.viewport_height
        };
        if height > 0 {
            self.viewport_height = height;
        }
        let min = self.typewriter_center_offset(height, viewport_width.max(1));
        self.set_typewriter_view_offset(min);
        self.typewriter_manual_scroll = true;
        true
    }

    /// Scroll freely to the bottom of the document, retaining any top padding that fits.
    pub fn typewriter_scroll_to_bottom(
        &mut self,
        viewport_height: usize,
        viewport_width: usize,
    ) -> bool {
        if !self.typewriter_active() {
            return false;
        }
        let height = if viewport_height > 0 {
            viewport_height
        } else {
            self.viewport_height
        };
        if height > 0 {
            self.viewport_height = height;
        }
        let width = viewport_width.max(1);
        let total = self.total_visual_rows_for_mode(width);
        let min = self.typewriter_center_offset(height, width);
        let max = (total.saturating_sub(1) as isize).max(min);
        let target = total as isize - height as isize;
        self.set_typewriter_view_offset(target.clamp(min, max));
        self.typewriter_manual_scroll = true;
        true
    }

    /// Enable or disable typewriter mode.  Turning it off clears the virtual padding at once;
    /// turning it on arms recentering for the next frame or editing action.
    pub fn set_typewriter_mode(&mut self, on: bool) {
        self.typewriter_mode = on;
        self.typewriter_manual_scroll = false;
        if !on {
            self.typewriter_top_padding = 0;
        }
    }

    /// True when typewriter mode applies to the current presentation (editing modes only).
    pub fn typewriter_active(&self) -> bool {
        self.typewriter_mode && matches!(self.mode, Mode::Rendered | Mode::Raw)
    }

    /// Park the cursor at the viewport's vertical middle, as close as the document allows.
    /// Near the start of the document the shortfall becomes virtual top padding instead of
    /// pinning the cursor to row 0, and near the end the rows below stay blank.
    pub fn recenter_cursor(&mut self, viewport_height: usize, viewport_width: usize) {
        if !self.typewriter_active() || viewport_height == 0 || viewport_width == 0 {
            return;
        }
        self.viewport_height = viewport_height;
        let target = viewport_height / 2;
        let cursor_row = self.cursor_visual_row(viewport_width);
        if cursor_row < target {
            self.scroll = 0;
            self.typewriter_top_padding = target - cursor_row;
        } else {
            self.typewriter_top_padding = 0;
            self.scroll = cursor_row - target;
        }
        self.typewriter_manual_scroll = false;
    }

    /// Map a document-area screen row (including typewriter top padding) to a visual row in
    /// the active mode's coordinate space.  `None` when the row is in the virtual blank band.
    pub fn visual_row_for_screen_row(&self, screen_row: usize) -> Option<usize> {
        Some(self.scroll.saturating_add(self.doc_screen_row(screen_row)?))
    }

    /// A document-area screen row with the virtual typewriter top padding removed; `None` when
    /// the row lies in that blank band.
    pub fn doc_screen_row(&self, screen_row: usize) -> Option<usize> {
        screen_row.checked_sub(self.typewriter_padding())
    }

    /// Mark an explicit/pointer scroll as free: it must not be snapped back by the per-frame
    /// typewriter centering until a cursor or editing action runs.
    pub fn typewriter_free_scroll(&mut self) {
        if self.typewriter_active() {
            self.typewriter_manual_scroll = true;
        }
    }

    /// Reconcile typewriter padding/centering once per frame: keeps the cursor centered across
    /// reflow, reveal and resize changes, while leaving a freely mouse-scrolled view alone until
    /// the next cursor/editing action.
    pub fn typewriter_sync(&mut self, viewport_height: usize, viewport_width: usize) {
        if viewport_height > 0 {
            self.viewport_height = viewport_height;
        }
        if !self.typewriter_active() {
            self.typewriter_top_padding = 0;
            return;
        }
        if self.typewriter_manual_scroll {
            return;
        }
        self.recenter_cursor(viewport_height, viewport_width);
    }

    /// Reconcile a timer-driven layout change while honoring pointer positioning or free scroll.
    pub(crate) fn ensure_cursor_visible_after_reveal(&mut self, height: usize, width: usize) {
        if !self.typewriter_active() || !self.typewriter_manual_scroll {
            self.ensure_cursor_visible(height, width);
        }
    }

    /// Ensure the cursor is visible within the viewport.
    pub fn ensure_cursor_visible(&mut self, viewport_height: usize, viewport_width: usize) {
        if viewport_height == 0 {
            return;
        }
        if self.typewriter_active() {
            self.recenter_cursor(viewport_height, viewport_width);
            return;
        }

        let cursor_row = self.cursor_visual_row(viewport_width);
        if cursor_row < self.scroll {
            self.scroll = cursor_row;
        } else if cursor_row >= self.scroll + viewport_height {
            self.scroll = cursor_row + 1 - viewport_height;
        }
    }

    /// Sum of visual rows for rendered lines `first..=last` wrapped at `width` (test helper).
    #[allow(dead_code)]
    pub(crate) fn visual_rows_between(&self, first: usize, last: usize, width: usize) -> usize {
        self.parsed.visual_rows_between(first, last, width)
    }

    pub fn rendered_line_at_visual_row(&self, visual_row: usize, width: usize) -> (usize, usize) {
        self.parsed.line_at_visual_row(visual_row, width)
    }

    pub fn raw_line_at_visual_row(&self, visual_row: usize, width: usize) -> (usize, usize) {
        self.with_raw_visual_cache(width, |c| c.find_visual_row(visual_row))
    }

    pub fn visual_rows_before_raw_line(&self, line_idx: usize, width: usize) -> usize {
        self.with_raw_visual_cache(width, |c| c.before(line_idx))
    }

    pub(crate) fn raw_total_visual_rows(&self, width: usize) -> usize {
        self.with_raw_visual_cache(width, |c| c.total())
    }

    /// Run `f` against the raw-mode visual-row cache, rebuilding on a buffer-version or width
    /// change.  A small LRU of widths is kept because the editor view queries two distinct
    /// widths per frame (pre- and post-scrollbar-gutter), so a single slot would thrash.
    fn with_raw_visual_cache<R>(&self, width: usize, f: impl FnOnce(&VisualRowCache) -> R) -> R {
        /// Must be ≥ 2 for the two-width-per-frame pattern.
        const LRU_CAP: usize = 2;
        let width = width.max(1);
        let buffer_version = self.buffer.version();
        let mut entries = self.raw_visual_rows.borrow_mut();
        if entries
            .first()
            .is_some_and(|e| e.buffer_version != buffer_version)
        {
            entries.clear();
        }
        if let Some(pos) = entries
            .iter()
            .position(|e| e.buffer_version == buffer_version && e.inner.width() == width)
        {
            let entry = entries.remove(pos);
            entries.insert(0, entry);
        } else {
            let inner = VisualRowCache::build(self.buffer.line_count(), width, |i| {
                let text = line_text_trimmed(&self.buffer, i);
                crate::document::wrap::visual_rows_of_str(&text, width).len()
            });
            entries.insert(
                0,
                RawVisualRowCache {
                    buffer_version,
                    inner,
                },
            );
            entries.truncate(LRU_CAP);
        }
        drop(entries);
        let borrow = self.raw_visual_rows.borrow();
        f(&borrow
            .first()
            .expect("raw visual cache populated above")
            .inner)
    }

    pub(crate) fn cursor_visual_row(&self, width: usize) -> usize {
        match self.mode {
            Mode::Raw => raw_cursor_visual_row(self, width),
            _ => rendered_cursor_visual_row(self, width),
        }
    }

    /// Char offset at the top of the viewport: where the reader is in Preview, whose hidden
    /// cursor stays put while the view scrolls.  The one definition shared by the breadcrumb,
    /// the Go to section preselection, and the cursor sync on leaving Preview, so all three
    /// agree.  `width` is the document area width `scroll` was measured at — `scroll` counts
    /// wrapped visual rows, not rendered lines.
    pub fn scroll_anchor_offset(&self, width: usize) -> usize {
        self.char_offset_at_visual_row(self.scroll, width)
    }

    /// Buffer line of [`Self::scroll_anchor_offset`], found without resolving the column.
    pub fn scroll_anchor_line(&self, width: usize) -> usize {
        self.line_at_visual_row(self.scroll, width)
    }

    /// Buffer line of [`Self::char_offset_at_visual_row`]: the same answer, but O(row) for a
    /// rendered row, where the offset is O(block) (see
    /// [`row_offset::rendered_sub_line_to_line`]).  The breadcrumb asks on every Preview redraw.
    pub(crate) fn line_at_visual_row(&self, visual_row: usize, width: usize) -> usize {
        use crate::editor::effective_rows::RowHit;
        if self.mode != Mode::Raw {
            if let RowHit::Rendered { line, sub } = self
                .effective_rows(width.max(1))
                .line_at_visual_row(visual_row)
            {
                return row_offset::rendered_sub_line_to_line(self, line, sub, width.max(1));
            }
        }
        self.buffer
            .char_to_line(self.char_offset_at_visual_row(visual_row, width))
    }

    pub(crate) fn char_offset_at_visual_row(&self, visual_row: usize, width: usize) -> usize {
        match self.mode {
            Mode::Raw => {
                let (line, sub) = self.raw_line_at_visual_row(visual_row, width);
                if line >= self.buffer.line_count() {
                    return self.buffer.len_chars();
                }
                let text = line_text_trimmed(&self.buffer, line);
                let rows = crate::document::wrap::visual_rows_of_str(&text, width.max(1));
                let raw_col = rows.get(sub).map(|r| r.0).unwrap_or(0);
                self.buffer.line_to_char(line) + raw_col
            }
            _ => {
                use crate::editor::effective_rows::RowHit;
                match self
                    .effective_rows(width.max(1))
                    .line_at_visual_row(visual_row)
                {
                    RowHit::Raw { raw_line, .. } => {
                        // Inside a revealed reflowed paragraph: snap to that raw source line's
                        // start (`raw_line` is block-relative).
                        let cursor_byte = self.buffer.rope().char_to_byte(self.cursor.offset);
                        let Some(range) =
                            self.parsed.source_map.original_range_for_byte(cursor_byte)
                        else {
                            return self.buffer.len_chars();
                        };
                        let first_line = self.buffer.rope().byte_to_line(range.start);
                        let target =
                            (first_line + raw_line).min(self.buffer.line_count().saturating_sub(1));
                        self.buffer
                            .line_to_char(target)
                            .min(self.buffer.len_chars())
                    }
                    // Where a click at the row's first cell lands, so a row deep inside a long
                    // list, quote, table, code block or reflowed paragraph resolves to its own
                    // line, not to the start of the block it belongs to.
                    RowHit::Rendered { line, sub } => {
                        row_offset::rendered_sub_line_to_offset(self, line, sub, 0, width.max(1))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Theme;
    use crate::document::Buffer;

    fn theme() -> &'static Theme {
        Box::leak(Box::new(Theme::default()))
    }

    #[test]
    fn typewriter_centers_cursor_at_empty_document_start() {
        let mut state = EditorState::new(Buffer::from_str(""), theme());
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.recenter_cursor(10, 20);
        assert_eq!(state.cursor_screen_row(20), 5);
        assert_eq!(state.buffer.contents(), "");
    }

    #[test]
    fn typewriter_mouse_wheel_scrolls_freely_until_editing_resumes() {
        let mut state = EditorState::new(
            Buffer::from_str("hello\nworld\nmore\nlines\nhere\nthere\n"),
            theme(),
        );
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.set_viewport_width(20);
        state.recenter_cursor(10, 20);
        assert_eq!(state.typewriter_top_padding, 5);

        crate::editor::mouse_ops::scroll_by_mouse(&mut state, 3, 20);
        assert_eq!(
            state.typewriter_top_padding, 2,
            "wheel consumes top padding first"
        );
        assert_eq!(state.scroll, 0);
        assert!(state.typewriter_manual_scroll);

        crate::editor::mouse_ops::scroll_by_mouse(&mut state, 4, 20);
        assert_eq!(state.typewriter_top_padding, 0);
        assert_eq!(state.scroll, 2);

        state.ensure_cursor_visible(10, 20);
        assert_eq!(state.typewriter_top_padding, 5, "editing re-centers");
        assert_eq!(state.scroll, 0);
        assert!(!state.typewriter_manual_scroll);
    }

    #[test]
    fn typewriter_click_maps_through_top_padding() {
        let mut state = EditorState::new(Buffer::from_str("hello\n"), theme());
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.set_viewport_width(20);
        state.recenter_cursor(10, 20);
        let mut drag = None;
        crate::editor::mouse_ops::apply(
            &mut state,
            crate::input::MouseAction::Click {
                col: 0,
                row: 5,
                modifiers: crossterm::event::KeyModifiers::NONE,
            },
            &mut drag,
            &[],
            10,
            20,
        );
        assert_eq!(state.cursor.offset, 0);
    }

    #[test]
    fn typewriter_move_doc_start_recenters_with_top_padding() {
        let src = (0..20).map(|i| format!("line {i}\n")).collect::<String>();
        let mut state = EditorState::new(Buffer::from_str(&src), theme());
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.set_viewport_width(20);
        state.cursor.offset = state.buffer.line_to_char(10);
        state.update_cursor_block();
        state.recenter_cursor(10, 20);
        assert_eq!(state.typewriter_top_padding, 0);

        crate::editor::edit_ops::apply(&mut state, crate::config::Action::MoveDocStart, 10, 20);
        assert_eq!(state.cursor_screen_row(20), 5);
        assert_eq!(state.typewriter_top_padding, 5);
    }

    #[test]
    fn typewriter_centers_cursor_at_document_end() {
        let src = "\n".repeat(40);
        let mut state = EditorState::new(Buffer::from_str(&src), theme());
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.cursor.move_doc_end(&state.buffer);
        state.update_cursor_block();
        state.recenter_cursor(10, 20);
        assert_eq!(state.cursor_screen_row(20), 5);
        assert_eq!(state.typewriter_top_padding, 0);
        assert!(state.scroll > 0);
    }

    #[test]
    fn typewriter_end_shows_last_row_of_short_document() {
        for mode in [Mode::Raw, Mode::Rendered] {
            let mut state = EditorState::new(Buffer::from_str("a\nb\nc\nd\ne\nf\ng\nh"), theme());
            state.mode = mode;
            state.set_typewriter_mode(true);
            state.recenter_cursor(10, 20);
            assert_eq!(state.total_visual_rows_for_mode(20), 8);
            assert_eq!(state.typewriter_view_offset(), -5);

            crate::editor::edit_ops::apply(
                &mut state,
                crate::config::Action::ScrollToBottom,
                10,
                20,
            );
            assert_eq!(state.visual_row_for_screen_row(9), Some(7), "{mode:?}");
            assert_eq!(state.cursor.offset, 0);
        }
    }

    fn long_doc(lines: usize) -> EditorState {
        let src = (0..lines)
            .map(|i| format!("line {i:02}\n"))
            .collect::<String>();
        let mut state = EditorState::new(Buffer::from_str(&src), theme());
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.set_viewport_width(20);
        state.update_cursor_block();
        state.recenter_cursor(10, 20);
        state
    }

    #[test]
    fn typewriter_wheel_up_restores_top_padding() {
        let mut state = long_doc(30);
        assert_eq!(state.typewriter_top_padding, 5);

        crate::editor::mouse_ops::scroll_by_mouse(&mut state, 3, 20);
        assert_eq!(state.typewriter_top_padding, 2);
        assert_eq!(state.scroll, 0);

        crate::editor::mouse_ops::scroll_by_mouse(&mut state, -3, 20);
        assert_eq!(state.typewriter_top_padding, 5, "wheel up restores padding");
        assert_eq!(state.scroll, 0);
        assert_eq!(state.cursor_screen_row(20), 5);
        assert!(state.typewriter_manual_scroll);

        crate::editor::mouse_ops::scroll_by_mouse(&mut state, -2, 20);
        assert_eq!(
            state.typewriter_top_padding, 5,
            "wheel up clamps at the centered top"
        );
    }

    #[test]
    fn typewriter_free_scroll_padding_clamps_for_small_viewport_and_restores() {
        let src = (0..60)
            .map(|i| format!("line {i:02}\n"))
            .collect::<String>();
        let mut state = EditorState::new(Buffer::from_str(&src), theme());
        state.mode = Mode::Rendered;
        state.set_typewriter_mode(true);
        state.set_viewport_width(20);
        state.update_cursor_block();
        state.recenter_cursor(18, 20);
        assert_eq!(state.typewriter_top_padding, 9);

        crate::editor::mouse_ops::scroll_by_mouse(&mut state, 3, 20);
        assert_eq!(state.typewriter_top_padding, 6);
        state.typewriter_sync(4, 20);
        assert!(
            state.cursor_screen_row(20) < 4,
            "small resize must keep the cursor/content visible, got {}",
            state.cursor_screen_row(20)
        );
        assert_eq!(state.doc_screen_row(3), Some(0));

        state.typewriter_sync(18, 20);
        assert_eq!(state.cursor_screen_row(20), 6);
        assert_eq!(state.typewriter_top_padding, 6);
    }

    #[test]
    fn typewriter_scrollbar_absolute_maps_through_virtual_padding() {
        let src = (0..40)
            .map(|i| format!("line {i:02}\n"))
            .collect::<String>();
        let mut state = EditorState::new(Buffer::from_str(&src), theme());
        state.mode = Mode::Raw;
        state.set_typewriter_mode(true);
        state.set_viewport_width(20);
        state.update_cursor_block();
        state.recenter_cursor(10, 20);
        assert_eq!(state.typewriter_top_padding, 5);
        // The 10-row viewport over the document plus 5 virtual top rows scrolls over total-10+5.
        crate::editor::mouse_ops::set_scroll_absolute(&mut state, 0, 20, 10);
        assert_eq!(state.typewriter_top_padding, 5);
        assert_eq!(state.cursor_screen_row(20), 5);
        crate::editor::mouse_ops::set_scroll_absolute(&mut state, 2, 20, 10);
        assert_eq!(state.typewriter_top_padding, 3);
        assert_eq!(state.scroll, 0);
        crate::editor::mouse_ops::set_scroll_absolute(&mut state, 10, 20, 10);
        assert_eq!(state.typewriter_top_padding, 0);
        assert_eq!(state.scroll, 5);
        let total = state.total_visual_rows_for_mode(20);
        let max_scroll = total.saturating_sub(10);
        crate::editor::mouse_ops::set_scroll_absolute(&mut state, max_scroll + 5, 20, 10);
        assert_eq!(state.scroll, max_scroll);
        assert_eq!(state.typewriter_top_padding, 0);
    }
}
