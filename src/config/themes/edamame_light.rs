//! Edamame Light — light variant of [`super::edamame`].  The same hues (pod green, walnut, clay)
//! darkened to read as text on a warm cream bg, with the dark theme's walnut as ink.  Every text
//! color clears 4.5:1 on `surface_elevated`, the darkest surface, which modals and the hint line use.

use ratatui::style::{Modifier, Style};

use crate::config::theme::{Palette, Theme};

use super::util::{blend, chrome, rgb};

pub fn palette() -> Palette {
    let bg = rgb(0xfaf5ea);
    let ink = rgb(0x38332c);
    let primary = rgb(0x33680a);
    Palette {
        text: ink,
        text_muted: blend(ink, bg, 0.20),
        bg,
        bg_muted: blend(bg, ink, 0.06),
        surface: chrome(bg, primary, 0.14),
        surface_elevated: chrome(bg, ink, 0.18),

        primary: primary,
        secondary: rgb(0x805125),
        accent: rgb(0x994126),
        link: rgb(0x205f8f),

        success: rgb(0x419100),
        warning: rgb(0x7a5500),
        error: rgb(0xad291a),

        code: rgb(0x77560a),

        diff_add: rgb(0x3f6626),
        diff_delete: rgb(0x944532),

        light: true,
    }
}

pub fn theme() -> Theme {
    let p = palette();
    // The diff colors are dark enough to read as text, so the default fill for changed words would
    // be too dark behind `text`.
    let inline_fill = |hue| {
        Style::default()
            .bg(blend(hue, p.bg, 0.43))
            .add_modifier(Modifier::BOLD)
    };
    Theme {
        diff_add_inline: inline_fill(p.diff_add),
        diff_delete_inline: inline_fill(p.diff_delete),
        ..Theme::from_palette(&p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::themes::util::contrast_ratio;

    const MIN_CONTRAST: f32 = 4.5;

    #[test]
    fn text_colors_are_legible_on_every_surface() {
        let p = palette();
        for (surface, bg) in [
            ("bg", p.bg),
            ("bg_muted", p.bg_muted),
            ("surface", p.surface),
            ("surface_elevated", p.surface_elevated),
        ] {
            for (slot, fg) in [
                ("text", p.text),
                ("text_muted", p.text_muted),
                ("primary", p.primary),
                ("secondary", p.secondary),
                ("accent", p.accent),
                ("link", p.link),
                ("success", p.success),
                ("warning", p.warning),
                ("error", p.error),
                ("code", p.code),
                ("diff_add", p.diff_add),
                ("diff_delete", p.diff_delete),
            ] {
                let ratio = contrast_ratio(fg, bg).unwrap();
                assert!(ratio >= MIN_CONTRAST, "{slot} on {surface}: {ratio:.2}");
            }
        }
    }

    #[test]
    fn text_is_legible_on_colored_fills() {
        let t = theme();
        let text = t.palette.text;
        for (name, style) in [
            ("selection", t.selection),
            ("selection_muted", t.selection_muted),
            ("diff_add_line", t.diff_add_line),
            ("diff_delete_line", t.diff_delete_line),
            ("diff_add_inline", t.diff_add_inline),
            ("diff_delete_inline", t.diff_delete_inline),
            ("status_bar_diff", t.status_bar_diff),
            ("hint_bar_diff", t.hint_bar_diff),
        ] {
            let ratio = contrast_ratio(style.fg.unwrap_or(text), style.bg.unwrap()).unwrap();
            assert!(ratio >= MIN_CONTRAST, "{name}: {ratio:.2}");
        }
    }
}
