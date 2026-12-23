//! Putting the configured theme into effect on this terminal: its reported color scheme picks the
//! theme, and a terminal without 24-bit color gets an indexed-color substitute.
//!
//! Shared by [`crate::app::App::new`], the external-editor reload in
//! [`crate::app::external_editor`], and [`crate::app::App::set_color_scheme`].  Sharing matters:
//! `Config::load` returns the on-disk theme every time, so a reload that didn't come through here
//! would repaint the session in the unreadable palette.  See
//! [`crate::app::modal::ThemeDowngradeModal`] and `Config::theme_downgraded_from`.

use crate::config::theme::indexed_fallback_theme;
use crate::config::{AppearanceMode, Config, ThemeFile};
use crate::terminal::{Capabilities, ColorDepth, ColorScheme};

/// A substitution that fired: the user's `configured` theme and the indexed-color
/// built-in `substituted` for it.
pub(super) struct Downgrade {
    pub configured: String,
    pub substituted: &'static str,
}

/// The appearance the terminal reports, in config terms.
pub(super) fn reported_mode(caps: &Capabilities) -> Option<AppearanceMode> {
    caps.color_scheme.map(|scheme| match scheme {
        ColorScheme::Dark => AppearanceMode::Dark,
        ColorScheme::Light => AppearanceMode::Light,
    })
}

/// Point `config.theme` at the theme this terminal should show.
pub(super) fn activate(config: &mut Config, caps: &Capabilities) -> Option<Downgrade> {
    config.activate(reported_mode(caps));
    substitute(config, caps)
}

/// [`activate`] for a config fresh from `Config::load`, whose `theme_file` was read before the
/// terminal's scheme was taken into account.  Returns the file for the theme now in effect.  Its
/// loader warnings are dropped: `Config::load` checked both sides of a pair and reported them.
pub(super) fn activate_loaded(
    config: &mut Config,
    theme_file: ThemeFile,
    caps: &Capabilities,
) -> (ThemeFile, Option<Downgrade>) {
    let loaded = config.theme.clone();
    let downgrade = activate(config, caps);
    if config.theme == loaded {
        return (theme_file, downgrade);
    }
    let truecolor = caps.color_depth == ColorDepth::TrueColor;
    let (theme_file, _) = Config::load_theme(&config.theme, config.active_mode, truecolor);
    (theme_file, downgrade)
}

/// Swap `config.theme` for an indexed-color built-in when `caps` lacks 24-bit color.
/// `None` when no swap is needed: truecolor, no color at all, or a theme already in
/// `theme::INDEXED_SAFE_THEMES`.
fn substitute(config: &mut Config, caps: &Capabilities) -> Option<Downgrade> {
    // `NoColor` is handled by `monochrome` in `Theme::from_file`; a swap would change
    // nothing visible, so the modal would be noise.
    if caps.full_color() || caps.color_depth == ColorDepth::NoColor {
        return None;
    }
    let substituted = indexed_fallback_theme(&config.theme, config.active_mode)?;
    let configured = std::mem::replace(&mut config.theme, substituted.to_owned());
    config.theme_downgraded_from = Some(configured.clone());
    Some(Downgrade {
        configured,
        substituted,
    })
}
