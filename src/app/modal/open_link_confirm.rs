//! Confirmation before following a link to an application or a file that might run
//! ([`ConfirmTarget`], issue #120).  Which links ask, why, and the display rules are in
//! `docs/dev/security-invariants.md`.

use std::any::Any;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::PathBuf;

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

/// What a confirmed link hands the OS opener, unchanged from what the document named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmTarget {
    /// A URL that `editor::link::url_opens_without_asking` refused.
    Url(String),
    /// A local file that is neither Markdown nor a raster image.
    File(PathBuf),
}

pub struct OpenLinkConfirmModal {
    target: ConfirmTarget,
    buttons: Vec<ModalButton>,
    chrome: ModalChrome,
}

impl OpenLinkConfirmModal {
    pub fn new(target: ConfirmTarget) -> Self {
        Self {
            target,
            buttons: vec![ModalButton::new("Cancel"), ModalButton::new("Open")],
            chrome: ModalChrome::new(ModalKind::Warning, true)
                .with_max_content_width(PROSE_CONTENT_WIDTH),
        }
    }

    /// What this modal would open.
    pub fn target(&self) -> &ConfirmTarget {
        &self.target
    }

    fn title(&self) -> &'static str {
        match self.target {
            ConfirmTarget::Url(_) => "Open link?",
            ConfirmTarget::File(_) => "Open file?",
        }
    }

    /// An explanation, then the target whole with the part that picks the application
    /// emphasized: a URL's scheme, a file's name.
    fn body(&self, theme: &Theme) -> Vec<Line<'static>> {
        let emphasis = Style::default()
            .fg(theme.palette.accent)
            .add_modifier(Modifier::BOLD);
        let (intro, target) = match &self.target {
            ConfirmTarget::Url(url) => {
                // `LinkTarget::Url` is only built for a URL with a scheme; the fallback is
                // defensive.
                let scheme = url_scheme(url).unwrap_or_default();
                let intro = Line::from(vec![
                    Span::raw("This link opens in whichever application handles "),
                    Span::styled(format!("{scheme}:"), emphasis),
                    Span::raw(" links:"),
                ]);
                let target = Line::from(vec![
                    Span::styled(scheme.to_owned(), emphasis),
                    Span::raw(escaped_for_display(&url[scheme.len()..])),
                ]);
                (intro, target)
            }
            ConfirmTarget::File(path) => {
                let intro = Line::raw(
                    "Your system decides which application opens this file, and may run it \
                     rather than show it:",
                );
                let full = path.to_string_lossy();
                let split = path
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .and_then(|name| {
                        let folder = full.strip_suffix(&*name)?;
                        Some((folder, name))
                    });
                let target = match split {
                    Some((folder, name)) => Line::from(vec![
                        Span::raw(escaped_for_display(folder)),
                        Span::styled(escaped_for_display(&name), emphasis),
                    ]),
                    None => Line::raw(escaped_for_display(&full)),
                };
                (intro, target)
            }
        };
        vec![
            intro,
            Line::raw(""),
            target,
            Line::raw(""),
            Line::raw("Open it only if you trust the document it came from."),
        ]
    }

    /// Shared by the key and click paths so a click behaves exactly like the key.
    fn resolve(&self, response: ModalResponse) -> ModalOutcome {
        match response {
            ModalResponse::ButtonPressed(OPEN) => {
                let target: OsString = match &self.target {
                    ConfirmTarget::Url(url) => url.into(),
                    ConfirmTarget::File(path) => path.into(),
                };
                ModalOutcome::CloseAnd(Box::new(move |app| app.spawn_open_worker(target)))
            }
            ModalResponse::Continue => ModalOutcome::Continue,
            ModalResponse::Cancelled | ModalResponse::ButtonPressed(_) => ModalOutcome::Close,
        }
    }
}

/// `text` with every control, invisible formatting and zero-width character percent-encoded,
/// so nothing in it can hide or reorder what the reader checks.  Display only: the opener gets
/// the target as written.
fn escaped_for_display(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || is_invisible_formatting(c) || c.width().unwrap_or(0) == 0 {
            let mut utf8 = [0; 4];
            for byte in c.encode_utf8(&mut utf8).bytes() {
                let _ = write!(shown, "%{byte:02X}");
            }
        } else {
            shown.push(c);
        }
    }
    shown
}

impl Modal for OpenLinkConfirmModal {
    fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &ModalRenderCtx<'_>) {
        let body = self.body(ctx.theme);
        self.chrome
            .render(frame, area, ctx, self.title(), &body, &self.buttons);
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

    fn url_modal(url: &str) -> OpenLinkConfirmModal {
        OpenLinkConfirmModal::new(ConfirmTarget::Url(url.to_owned()))
    }

    fn body_text(modal: &OpenLinkConfirmModal) -> Vec<String> {
        modal
            .body(&Theme::default())
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn the_body_shows_the_whole_url_with_its_scheme_emphasized() {
        let modal = url_modal("smb://host/share/x");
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
        let modal = OpenLinkConfirmModal::new(ConfirmTarget::Url(url.to_owned()));
        assert_eq!(
            body_text(&modal)[2],
            "x-app:a%E2%80%AEb%1Bc%F3%A0%81%81d%E2%80%A8e"
        );
        assert_eq!(
            modal.target(),
            &ConfirmTarget::Url(url.to_owned()),
            "the URL itself is unchanged"
        );
    }

    #[test]
    fn visible_non_ascii_is_shown_as_written() {
        let modal = url_modal("x-app:café/日本");
        assert_eq!(body_text(&modal)[2], "x-app:café/日本");
    }

    /// Cancel holds the default focus, so an Enter pressed out of habit opens nothing.
    #[test]
    fn enter_on_a_fresh_modal_cancels() {
        let mut modal = url_modal("smb://host/x");
        let enter = KeyEvent::from(crossterm::event::KeyCode::Enter);
        let response = modal.chrome.on_key(&enter, modal.buttons.len());
        assert!(matches!(modal.resolve(response), ModalOutcome::Close));
    }

    /// Driven through `resolve`: the real continuation runs the OS opener, which a test must
    /// not reach.
    #[test]
    fn only_the_open_button_opens() {
        let modal = url_modal("smb://host/x");
        assert!(matches!(
            modal.resolve(ModalResponse::ButtonPressed(OPEN)),
            ModalOutcome::CloseAnd(_)
        ));
        for response in [ModalResponse::ButtonPressed(0), ModalResponse::Cancelled] {
            assert!(matches!(modal.resolve(response), ModalOutcome::Close));
        }
    }

    #[test]
    fn the_body_shows_the_whole_path_with_its_file_name_emphasized() {
        let path = PathBuf::from("/docs/tools/run.desktop");
        let modal = OpenLinkConfirmModal::new(ConfirmTarget::File(path));
        assert_eq!(modal.title(), "Open file?");
        let body = modal.body(&Theme::default());
        let path_line = &body[2];
        assert_eq!(path_line.spans[0].content, "/docs/tools/");
        assert_eq!(path_line.spans[1].content, "run.desktop");
        assert!(path_line.spans[1]
            .style
            .add_modifier
            .contains(Modifier::BOLD));
    }

    /// A right-to-left override in a file name would let `exe.txt` read as `txt.exe`.
    #[test]
    fn a_hiding_character_in_a_file_name_is_shown_percent_encoded() {
        let path = PathBuf::from("/docs/a\u{202E}txt.exe");
        let modal = OpenLinkConfirmModal::new(ConfirmTarget::File(path));
        assert_eq!(body_text(&modal)[2], "/docs/a%E2%80%AEtxt.exe");
    }
}
