//! The `theme` key's value: one theme name, or a dark / light pair.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::sections::AppearanceMode;

const DARK_PREFIX: &str = "dark:";
const LIGHT_PREFIX: &str = "light:";

/// What `config.toml`'s `theme` says, as opposed to `Config::theme`, the one name in effect.
///
/// A plain string on disk, so the pair needs no key of its own.  Parsing never fails: a string
/// that isn't a complete pair is a theme name, and gets the ordinary missing-theme warning — a
/// deserialization error would reset the user's whole config to defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum ThemeChoice {
    /// One theme, whatever the appearance.
    Single(String),
    /// `light:<name>,dark:<name>`: the resolved appearance picks the side.
    Pair { dark: String, light: String },
}

impl ThemeChoice {
    /// The theme to use under `mode`.
    pub fn for_mode(&self, mode: AppearanceMode) -> &str {
        match (self, mode) {
            (Self::Single(name), _) => name,
            (Self::Pair { dark, .. }, AppearanceMode::Dark) => dark,
            (Self::Pair { light, .. }, AppearanceMode::Light) => light,
        }
    }

    /// Replace the theme used under `mode`, leaving a pair's other side alone.
    pub fn set_for_mode(&mut self, mode: AppearanceMode, name: String) {
        match (self, mode) {
            (Self::Single(current), _) => *current = name,
            (Self::Pair { dark, .. }, AppearanceMode::Dark) => *dark = name,
            (Self::Pair { light, .. }, AppearanceMode::Light) => *light = name,
        }
    }

    /// Parse a complete pair, in either order.  The separator is a comma followed by the other
    /// side's prefix, so a theme name may itself contain a comma.
    fn parse_pair(s: &str) -> Option<Self> {
        let s = s.trim();
        let (rest, other_prefix, light_first) = match s.strip_prefix(LIGHT_PREFIX) {
            Some(rest) => (rest, DARK_PREFIX, true),
            None => (s.strip_prefix(DARK_PREFIX)?, LIGHT_PREFIX, false),
        };
        let (first, second) = rest.match_indices(',').find_map(|(i, _)| {
            let second = rest[i + 1..].trim_start().strip_prefix(other_prefix)?;
            Some((rest[..i].trim().to_owned(), second.trim().to_owned()))
        })?;
        if first.is_empty() || second.is_empty() {
            return None;
        }
        let (light, dark) = if light_first {
            (first, second)
        } else {
            (second, first)
        };
        Some(Self::Pair { dark, light })
    }
}

impl From<String> for ThemeChoice {
    fn from(s: String) -> Self {
        Self::parse_pair(&s).unwrap_or(Self::Single(s))
    }
}

impl From<ThemeChoice> for String {
    fn from(choice: ThemeChoice) -> Self {
        choice.to_string()
    }
}

impl fmt::Display for ThemeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Single(name) => f.write_str(name),
            Self::Pair { dark, light } => {
                write!(f, "{LIGHT_PREFIX}{light},{DARK_PREFIX}{dark}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(dark: &str, light: &str) -> ThemeChoice {
        ThemeChoice::Pair {
            dark: dark.to_owned(),
            light: light.to_owned(),
        }
    }

    fn parse(s: &str) -> ThemeChoice {
        ThemeChoice::from(s.to_owned())
    }

    #[test]
    fn parses_a_pair_in_either_order_and_with_spaces() {
        let want = pair("Nord", "GitHub Light");
        assert_eq!(parse("light:GitHub Light,dark:Nord"), want);
        assert_eq!(parse("dark:Nord,light:GitHub Light"), want);
        assert_eq!(parse(" light: GitHub Light , dark: Nord "), want);
    }

    #[test]
    fn a_name_may_contain_commas() {
        assert_eq!(parse("light:a, b,dark:c,d"), pair("c,d", "a, b"));
        assert_eq!(parse("a, b"), ThemeChoice::Single("a, b".into()));
    }

    #[test]
    fn an_incomplete_pair_is_a_plain_name() {
        for s in [
            "Nord",
            "",
            "light:Nord",
            "light:,dark:Nord",
            "light:Nord,dark:",
            "light:a,light:b",
        ] {
            assert_eq!(parse(s), ThemeChoice::Single(s.to_owned()), "{s:?}");
        }
    }

    #[test]
    fn display_round_trips() {
        for choice in [pair("c,d", "a, b"), ThemeChoice::Single("Nord".into())] {
            assert_eq!(parse(&choice.to_string()), choice);
        }
    }

    #[test]
    fn setting_one_side_keeps_the_other() {
        let mut choice = pair("Nord", "GitHub Light");
        choice.set_for_mode(AppearanceMode::Light, "256 Light".into());
        assert_eq!(choice, pair("Nord", "256 Light"));
        assert_eq!(choice.for_mode(AppearanceMode::Dark), "Nord");
    }
}
