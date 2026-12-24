//! Putting the configured theme into effect on this terminal: its reported color scheme picks the
//! theme, and a terminal without 24-bit color gets an indexed-color substitute.
//!
//! Shared by [`crate::app::App::new`], the external-editor reload in
//! [`crate::app::external_editor`], and [`crate::app::App::set_color_scheme`].  Sharing matters:
//! `Config::load` returns the on-disk theme every time, so a reload that didn't come through here
//! would repaint the session in the unreadable palette.  See
//! [`crate::app::modal::ThemeDowngradeModal`] and `Config::theme_downgraded_from`.

use crate::config::theme::{indexed_fallback_theme, theme_appearance};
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
///
/// A change of mode alone also re-reads the file: a single theme that can't be read falls back to
/// a built-in of the mode's appearance, and `Config::load` chose it for the wrong one.
///
/// A substitution for a theme that can't be read still happens but isn't returned: the notice would
/// blame the terminal's colors, and the loader has already warned about the real problem.
pub(super) fn activate_loaded(
    config: &mut Config,
    theme_file: ThemeFile,
    caps: &Capabilities,
) -> (ThemeFile, Option<Downgrade>) {
    let loaded_theme = config.theme.clone();
    let loaded_mode = config.active_mode;
    let downgrade = activate(config, caps).filter(|d| theme_appearance(&d.configured).is_some());
    if config.theme == loaded_theme && config.active_mode == loaded_mode {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppearanceSetting, ThemeChoice};
    use crate::test_env::{env_lock, EnvGuard};

    /// Without 24-bit color, only a theme that loads is reported as one the terminal can't show.
    /// A missing one is kept as the choice, as the external-editor reload leaves it.
    #[test]
    fn only_a_readable_theme_is_reported_as_downgraded() {
        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _xdg = EnvGuard::set("XDG_CONFIG_HOME", dir.path());
        let themes = Config::config_dir().unwrap().join("themes");
        std::fs::create_dir_all(&themes).unwrap();
        std::fs::write(themes.join("broken.toml"), "[h1]\nbold = \"oops\"\n").unwrap();
        std::fs::write(themes.join("mine.toml"), "[palette]\nbg = \"#123456\"\n").unwrap();

        let pair = ThemeChoice::Pair {
            dark: "Nord".to_owned(),
            light: "gone".to_owned(),
        };
        let single = |name: &str| ThemeChoice::Single(name.to_owned());
        for (choice, scheme, shown, reported) in [
            (single("gone"), ColorScheme::Dark, "256 Dark", None),
            (single("gone"), ColorScheme::Light, "256 Light", None),
            (single("broken"), ColorScheme::Dark, "256 Dark", None),
            (single("mine"), ColorScheme::Dark, "256 Dark", Some("mine")),
            (pair.clone(), ColorScheme::Dark, "256 Dark", Some("Nord")),
            (pair, ColorScheme::Light, "256 Light", None),
        ] {
            let mut config = Config {
                theme_choice: choice.clone(),
                appearance: AppearanceSetting::Auto,
                ..Config::default()
            };
            config.activate(None);
            let (file, _) = Config::load_theme(&config.theme, config.active_mode, false);
            let caps = Capabilities {
                color_depth: ColorDepth::Ansi256,
                color_scheme: Some(scheme),
                ..Capabilities::minimal()
            };
            let (_, downgrade) = activate_loaded(&mut config, file, &caps);
            assert_eq!(config.theme, shown, "{choice:?}");
            assert_eq!(config.theme_choice, choice, "the choice itself is kept");
            assert_eq!(
                downgrade.map(|d| d.configured).as_deref(),
                reported,
                "{choice:?}"
            );
        }
    }
}
