//! Fuzzy-searchable theme picker: an appearance pill (Auto / Dark / Light), and in Auto the
//! theme for each side, over a [`SearchableList`] of built-in and user themes.  UI-only; the
//! adapter in `src/app/modal/theme_picker.rs` turns
//! [`ListEvent`](crate::ui::searchable_list::ListEvent)s into preview / selection.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, Widget},
};
use unicode_width::UnicodeWidthStr;

use crate::config::{AppearanceMode, AppearanceSetting, Theme};
use crate::ui::content_width::max_row_width;
use crate::ui::controls;
use crate::ui::modal_row::{format_modal_row, RowLayout};
use crate::ui::scroll_container::{draw_frame, FrameOpts, ModalKind, VERTICAL_CHROME_ROWS};
use crate::ui::searchable_list::{
    anchor_searchable_modal, FocusPolicy, ListChrome, RowCtx, SearchableList,
};

const PLACEHOLDER: &str = "Type to filter themes…";

const NO_MATCHES_WIDTH: u16 = 12;
const MAX_LIST_ROWS: u16 = 20;
const CURRENT_SUFFIX_W: usize = "current".len();
const APPEARANCE_LABEL: &str = "Appearance ";
const PINNED_HINT: &str = "← →  to change";
const AUTO_HINT: &str = "← →  to change   Tab  dark / light";
const NOT_REPORTED_NOTE: &str = "Not reported by this terminal: using dark";
const SIDE_LABEL_W: usize = 7;

/// The appearance pill's values, in cycling order.
pub const APPEARANCE_SETTINGS: [AppearanceSetting; 3] = [
    AppearanceSetting::Auto,
    AppearanceSetting::Dark,
    AppearanceSetting::Light,
];
const APPEARANCE_LABELS: [&str; 3] = ["Auto", "Dark", "Light"];

/// What the picker shows above its list.
pub struct ThemePickerChrome<'a> {
    pub setting: AppearanceSetting,
    /// In Auto, the theme chosen for each side and which one the list is choosing.
    pub sides: Option<ThemeSides<'a>>,
    /// The theme active when the picker opened, which gets the `current` suffix.
    pub current: &'a str,
}

pub struct ThemeSides<'a> {
    pub dark: &'a str,
    pub light: &'a str,
    pub editing: AppearanceMode,
    /// Whether the terminal reports a color scheme; Auto says so when it doesn't.
    pub scheme_reported: bool,
}

impl ThemePickerChrome<'_> {
    fn hint(&self) -> &'static str {
        if self.sides.is_some() {
            AUTO_HINT
        } else {
            PINNED_HINT
        }
    }

    /// The rows pinned above the list when the modal may be `height` rows tall.  Rows that only
    /// inform give way, note first, so that a list row still fits.
    fn pinned(&self, height: u16) -> PinnedRows {
        let mut rows = PinnedRows {
            hint: true,
            sides: self.sides.is_some(),
            note: self.sides.as_ref().is_some_and(|s| !s.scheme_reported),
            spacer: true,
        };
        let budget = height.saturating_sub(VERTICAL_CHROME_ROWS + 1);
        for drop in [
            |r: &mut PinnedRows| r.note = false,
            |r: &mut PinnedRows| r.hint = false,
            |r: &mut PinnedRows| r.spacer = false,
        ] {
            if rows.total() > budget {
                drop(&mut rows);
            }
        }
        rows
    }

    fn width(&self) -> u16 {
        let sides = self.sides.as_ref().map_or(0, |s| {
            let names = s.dark.width().max(s.light.width());
            let note = if s.scheme_reported {
                0
            } else {
                NOT_REPORTED_NOTE.width()
            };
            (2 + SIDE_LABEL_W + names).max(note)
        });
        (APPEARANCE_LABEL.width() + controls::pill_width(&APPEARANCE_LABELS))
            .max(self.hint().width())
            .max(sides) as u16
    }
}

/// Which optional rows are pinned above the list, in display order.  The pill always comes first,
/// the list's input and divider last.
#[derive(Clone, Copy)]
struct PinnedRows {
    hint: bool,
    /// Auto's two rows.
    sides: bool,
    note: bool,
    spacer: bool,
}

impl PinnedRows {
    /// Rows above the list's input.
    fn above_input(self) -> u16 {
        1 + u16::from(self.hint)
            + 2 * u16::from(self.sides)
            + u16::from(self.note)
            + u16::from(self.spacer)
    }

    fn total(self) -> u16 {
        self.above_input() + 2
    }
}

/// Rects captured during render for click hit-testing.
pub struct ThemePickerLayout {
    pub esc_rect: Option<Rect>,
    pub appearance_rect: Option<Rect>,
    /// Auto's two rows, with the side each one selects.
    pub side_rects: Vec<(Rect, AppearanceMode)>,
}

/// Build the theme list, focused on `current`; `PreserveByIdentity` keeps the
/// live preview stable as the query is broadened.
pub fn build_theme_list(themes: Vec<String>, current: &str) -> SearchableList<String> {
    let mut list = SearchableList::new(themes, |s: &String| s.as_str())
        .with_focus_policy(FocusPolicy::PreserveByIdentity);
    let current = current.to_owned();
    list.focus_matching(|t| *t == current);
    list
}

/// Render the theme-picker modal.
pub fn render_theme_picker(
    list: &mut SearchableList<String>,
    area: Rect,
    buf: &mut Buffer,
    theme: &Theme,
    cursor_visible: bool,
    chrome: &ThemePickerChrome<'_>,
) -> ThemePickerLayout {
    let pinned = chrome.pinned(area.height);
    let pinned_top = pinned.total();
    let content_width = theme_picker_content_width(list.items())
        .max(NO_MATCHES_WIDTH)
        .max(chrome.width())
        .max(PLACEHOLDER.chars().count() as u16 + 2);
    let total_rows = list.visible_len() as u16;
    let geom = anchor_searchable_modal(
        area,
        content_width,
        total_rows,
        MAX_LIST_ROWS,
        pinned_top,
        0,
        0,
    );
    let frame = draw_frame(
        geom.modal_area,
        buf,
        FrameOpts {
            title: "Switch theme",
            kind: ModalKind::Normal,
            show_close_hint: true,
            content: geom.content,
            theme,
        },
    );
    let inner = frame.body;
    if inner.height < pinned_top + 1 || inner.width == 0 {
        return ThemePickerLayout {
            esc_rect: frame.esc_hit_rect,
            appearance_rect: None,
            side_rects: Vec::new(),
        };
    }

    let list_top = pinned.above_input();
    for row in 0..list_top {
        fill_row(buf, inner, inner.y + row, theme);
    }
    let muted = Style::default()
        .fg(theme.palette.text_muted)
        .bg(theme.palette.surface_elevated);

    let index = APPEARANCE_SETTINGS
        .iter()
        .position(|s| *s == chrome.setting)
        .unwrap_or(0);
    let mut spans = vec![Span::styled(APPEARANCE_LABEL, theme.modal_item)];
    spans.extend(controls::pill_spans(
        &APPEARANCE_LABELS,
        index,
        false,
        false,
        theme,
    ));
    let row = render_centered(buf, inner, inner.y, Line::from(spans), theme);
    let label_w = APPEARANCE_LABEL.width() as u16;
    let appearance_rect = Some(Rect {
        x: row.x + label_w,
        width: row.width.saturating_sub(label_w),
        ..row
    });

    let mut y = inner.y + 1;
    if pinned.hint {
        let hint = Line::from(Span::styled(chrome.hint(), muted));
        render_centered(buf, inner, y, hint, theme);
        y += 1;
    }

    let mut side_rects = Vec::new();
    if let Some(sides) = &chrome.sides {
        for (label, name, side) in [
            ("Dark", sides.dark, AppearanceMode::Dark),
            ("Light", sides.light, AppearanceMode::Light),
        ] {
            let rect = Rect {
                y,
                height: 1,
                ..inner
            };
            let line = format_modal_row(
                label,
                name,
                side == sides.editing,
                false,
                theme,
                RowLayout::FixedPad(SIDE_LABEL_W),
            );
            Paragraph::new(line).style(theme.modal_bg).render(rect, buf);
            side_rects.push((rect, side));
            y += 1;
        }
        if pinned.note {
            let note = Line::from(Span::styled(NOT_REPORTED_NOTE, muted));
            render_centered(buf, inner, y, note, theme);
        }
    }

    let list_area = Rect {
        x: inner.x,
        y: inner.y + list_top,
        width: inner.width,
        height: inner.height - list_top,
    };
    let current = chrome.current;
    list.render(
        list_area,
        buf,
        ListChrome {
            theme,
            cursor_visible,
            field_focused: true,
            placeholder: PLACEHOLDER,
            empty_text: "(no matches)",
            scrollbar_col: frame.scrollbar_col,
        },
        |ctx| match ctx {
            RowCtx::Item {
                item,
                focused,
                width,
            } => {
                let suffix = if item.as_str() == current {
                    "current"
                } else {
                    ""
                };
                format_modal_row(
                    item,
                    suffix,
                    focused,
                    false,
                    theme,
                    RowLayout::RightAlign(width),
                )
            }
            RowCtx::Header { title, .. } => {
                Line::from(Span::styled(title.to_owned(), theme.modal_item))
            }
        },
    );

    ThemePickerLayout {
        esc_rect: frame.esc_hit_rect,
        appearance_rect,
        side_rects,
    }
}

/// Fill a full modal row with the elevated surface so centered controls read
/// as one continuous chrome strip.
fn fill_row(buf: &mut Buffer, inner: Rect, y: u16, theme: &Theme) {
    Paragraph::new("").style(theme.modal_bg).render(
        Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: 1,
        },
        buf,
    );
}

/// Paint `line` centered on row `y`, clipped to `inner`; returns the cells it took.
fn render_centered(buf: &mut Buffer, inner: Rect, y: u16, line: Line<'_>, theme: &Theme) -> Rect {
    let width = (line.width() as u16).min(inner.width);
    let rect = Rect {
        x: inner.x + (inner.width - width) / 2,
        y,
        width,
        height: 1,
    };
    Paragraph::new(line).style(theme.modal_bg).render(rect, buf);
    rect
}

fn theme_picker_content_width(themes: &[String]) -> u16 {
    max_row_width(themes, |name| 2 + name.width() + 1 + CURRENT_SUFFIX_W)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::searchable_list::ListEvent;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn themes() -> Vec<String> {
        vec![
            "256 Dark".to_owned(),
            "256 Light".to_owned(),
            "Ayu".to_owned(),
            "Catppuccin".to_owned(),
            "Dracula".to_owned(),
            "Tokyo Night".to_owned(),
        ]
    }

    /// Every row the picker needs is on screen down to 10 rows, in Auto as in a pinned mode.
    #[test]
    fn a_short_terminal_drops_the_informational_rows_first() {
        let theme = Theme::default();
        let render = |height: u16, auto: bool| {
            let area = Rect::new(0, 0, 60, height);
            let mut buf = Buffer::empty(area);
            let chrome = ThemePickerChrome {
                setting: if auto {
                    AppearanceSetting::Auto
                } else {
                    AppearanceSetting::Dark
                },
                sides: auto.then_some(ThemeSides {
                    dark: "Nord",
                    light: "GitHub Light",
                    editing: AppearanceMode::Dark,
                    scheme_reported: false,
                }),
                current: "Ayu",
            };
            let mut list = build_theme_list(themes(), "Ayu");
            let layout = render_theme_picker(&mut list, area, &mut buf, &theme, true, &chrome);
            let text: String = (0..height)
                .flat_map(|y| (0..60).map(move |x| (x, y)))
                .map(|at| buf[at].symbol())
                .collect();
            (text, layout)
        };
        for (height, note, hint) in [
            (13, true, true),
            (12, false, true),
            (11, false, false),
            (10, false, false),
        ] {
            let (text, layout) = render(height, true);
            assert_eq!(text.contains(NOT_REPORTED_NOTE), note, "{height}");
            assert_eq!(text.contains(AUTO_HINT), hint, "{height}");
            for needle in ["Appearance", "Nord", "GitHub Light", PLACEHOLDER, "Ayu"] {
                assert!(text.contains(needle), "{needle} at {height}: {text}");
            }
            assert_eq!(layout.side_rects.len(), 2);
        }
        let (text, _) = render(10, false);
        assert!(text.contains(PINNED_HINT) && text.contains("Ayu"), "{text}");
    }

    #[test]
    fn opens_focused_on_current_theme() {
        let list = build_theme_list(themes(), "Catppuccin");
        assert_eq!(list.focused_item().map(String::as_str), Some("Catppuccin"));
    }

    #[test]
    fn typing_filters_themes() {
        let mut list = build_theme_list(themes(), "Ayu");
        for c in "drac".chars() {
            list.handle_key(&key(KeyCode::Char(c)));
        }
        assert_eq!(list.match_count(), 1);
        assert_eq!(list.focused_item().map(String::as_str), Some("Dracula"));
    }

    #[test]
    fn enter_submits_focused_theme() {
        let mut list = build_theme_list(themes(), "Ayu");
        for c in "tokyo".chars() {
            list.handle_key(&key(KeyCode::Char(c)));
        }
        match list.handle_key(&key(KeyCode::Enter)) {
            ListEvent::Submitted(i) => assert_eq!(list.items()[i], "Tokyo Night"),
            other => panic!("expected Submitted, got {other:?}"),
        }
    }

    #[test]
    fn down_emits_focus_changed_preview() {
        let mut list = build_theme_list(themes(), "256 Dark");
        assert_eq!(
            list.handle_key(&key(KeyCode::Down)),
            ListEvent::FocusChanged(1)
        );
    }

    #[test]
    fn broadening_query_preserves_focus_identity() {
        let mut list = build_theme_list(themes(), "Ayu");
        for c in "drac".chars() {
            list.handle_key(&key(KeyCode::Char(c)));
        }
        assert_eq!(list.focused_item().map(String::as_str), Some("Dracula"));
        let resp = list.handle_key(&key(KeyCode::Backspace));
        assert_eq!(
            resp,
            ListEvent::Continue,
            "same theme stays focused → no preview"
        );
        assert_eq!(list.focused_item().map(String::as_str), Some("Dracula"));
    }

    #[test]
    fn escape_cancels() {
        let mut list = build_theme_list(themes(), "Ayu");
        assert_eq!(list.handle_key(&key(KeyCode::Esc)), ListEvent::Cancelled);
    }
}
