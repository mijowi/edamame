//! Confirmation before following a link that
//! [`crate::editor::link::url_opens_without_asking`] refuses (issue #120).  The reasoning and
//! the display rules are in `docs/dev/security-invariants.md`.

use std::any::Any;

use crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::Frame;
use unicode_width::UnicodeWidthChar;

use super::chrome::ModalChrome;
use super::types::{Modal, ModalKind, ModalOutcome, ModalRenderCtx};
use crate::app::App;
use crate::config::Theme;
use crate::editor::link::url_scheme;
use crate::ui::invisible::is_invisible_formatting;
use crate::ui::{ModalButton, ModalResponse, PROSE_CONTENT_WIDTH};

/// Index of the button that opens the link; Cancel, at 0, holds the default focus.
const OPEN: usize = 1;

pub struct OpenUrlConfirmModal {
    /// The URL as written, handed unchanged to the OS opener on confirmation.
    url: String,
    buttons: Vec<ModalButton>,
    chrome: ModalChrome,
}

impl OpenUrlConfirmModal {
    pub fn new(url: String) -> Self {
        Self {
            url,
            buttons: vec![ModalButton::new("Cancel"), ModalButton::new("Open")],
            chrome: ModalChrome::new(ModalKind::Warning, true)
                .with_max_content_width(PROSE_CONTENT_WIDTH),
        }
    }

    /// The URL this modal would open.
    pub fn url(&self) -> &str {
        &self.url
    }

    fn body(&self, theme: &Theme) -> Vec<Line<'static>> {
        let emphasis = Style::default()
            .fg(theme.palette.accent)
            .add_modifier(Modifier::BOLD);
        // `LinkTarget::Url` is only built for a URL with a scheme; the fallback is defensive.
        let scheme = url_scheme(&self.url).unwrap_or_default();
        let rest = &self.url[scheme.len()..];
        vec![
            Line::from(vec![
                Span::raw("This link opens in whichever application handles "),
                Span::styled(format!("{scheme}:"), emphasis),
                Span::raw(" links:"),
            ]),
            Line::raw(""),
            Line::from(vec![
                Span::styled(scheme.to_owned(), emphasis),
                Span::raw(displayed_url(rest)),
            ]),
            Line::raw(""),
            Line::raw("Open it only if you trust the document it came from."),
        ]
    }

    /// Shared by the key and click paths so a click behaves exactly like the key.
    fn resolve(&self, response: ModalResponse) -> ModalOutcome {
        match response {
            ModalResponse::ButtonPressed(OPEN) => {
                let url = self.url.clone();
                ModalOutcome::CloseAnd(Box::new(move |app| app.spawn_open_worker(url)))
            }
            ModalResponse::Continue => ModalOutcome::Continue,
            ModalResponse::Cancelled | ModalResponse::ButtonPressed(_) => ModalOutcome::Close,
        }
    }
}

/// `url` with every control, invisible formatting and zero-width character percent-encoded,
/// so nothing in it can hide or reorder what the reader checks.  Display only: the opener gets
/// the URL as written.
fn displayed_url(url: &str) -> String {
    let mut shown = String::with_capacity(url.len());
    for c in url.chars() {
        if c.is_control() || is_invisible_formatting(c) || c.width().unwrap_or(0) == 0 {
            let mut utf8 = [0; 4];
            for byte in c.encode_utf8(&mut utf8).bytes() {
                shown.push_str(&format!("%{byte:02X}"));
            }
        } else {
            shown.push(c);
        }
    }
    shown
}

impl Modal for OpenUrlConfirmModal {
    fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &ModalRenderCtx<'_>) {
        let body = self.body(ctx.theme);
        self.chrome
            .render(frame, area, ctx, "Open link?", &body, &self.buttons);
    }

    fn handle_key(
        &mut self,
        key: KeyEvent,
        _app: &mut App,
        _doc_height: usize,
        _doc_width: usize,
    ) -> ModalOutcome {
        let response = self.chrome.on_key(&key, self.buttons.len());
        self.resolve(response)
    }

    fn handle_wheel(&mut self, delta: i32) {
        self.chrome.on_wheel(delta);
    }

    fn handle_click(&mut self, col: u16, row: u16, _app: &mut App) -> ModalOutcome {
        let response = self.chrome.on_click(col, row);
        self.resolve(response)
    }

    fn kind(&self) -> ModalKind {
        self.chrome.kind()
    }

    fn dismissable(&self) -> bool {
        self.chrome.dismissable()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body_text(modal: &OpenUrlConfirmModal) -> Vec<String> {
        modal
            .body(&Theme::default())
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn the_body_shows_the_whole_url_with_its_scheme_emphasized() {
        let modal = OpenUrlConfirmModal::new("smb://host/share/x".to_owned());
        let body = modal.body(&Theme::default());
        let url_line = &body[2];
        assert_eq!(url_line.spans[0].content, "smb");
        assert!(url_line.spans[0]
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert_eq!(url_line.spans[1].content, "://host/share/x");
        assert!(body_text(&modal)[0].contains("handles smb: links"));
    }

    /// A right-to-left override would otherwise let `exe.txt` read as `txt.exe`, an escape
    /// byte would reach the terminal, and a tag character or line separator would paint
    /// nothing while the opener still got it.
    #[test]
    fn hiding_characters_are_shown_percent_encoded() {
        let url = "x-app:a\u{202E}b\u{1b}c\u{E0041}d\u{2028}e";
        let modal = OpenUrlConfirmModal::new(url.to_owned());
        assert_eq!(
            body_text(&modal)[2],
            "x-app:a%E2%80%AEb%1Bc%F3%A0%81%81d%E2%80%A8e"
        );
        assert_eq!(modal.url(), url, "the URL itself is unchanged");
    }

    #[test]
    fn visible_non_ascii_is_shown_as_written() {
        let modal = OpenUrlConfirmModal::new("x-app:café/日本".to_owned());
        assert_eq!(body_text(&modal)[2], "x-app:café/日本");
    }

    /// Cancel holds the default focus, so an Enter pressed out of habit opens nothing.
    #[test]
    fn enter_on_a_fresh_modal_cancels() {
        let mut modal = OpenUrlConfirmModal::new("smb://host/x".to_owned());
        let enter = KeyEvent::from(crossterm::event::KeyCode::Enter);
        let response = modal.chrome.on_key(&enter, modal.buttons.len());
        assert!(matches!(modal.resolve(response), ModalOutcome::Close));
    }

    /// Driven through `resolve`: the real continuation runs the OS opener, which a test must
    /// not reach.
    #[test]
    fn only_the_open_button_opens() {
        let modal = OpenUrlConfirmModal::new("smb://host/x".to_owned());
        assert!(matches!(
            modal.resolve(ModalResponse::ButtonPressed(OPEN)),
            ModalOutcome::CloseAnd(_)
        ));
        for response in [ModalResponse::ButtonPressed(0), ModalResponse::Cancelled] {
            assert!(matches!(modal.resolve(response), ModalOutcome::Close));
        }
    }
}
