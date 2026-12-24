//! Theme picker modal: a
//! [`SearchableList<String>`](crate::ui::searchable_list::SearchableList) of theme names under an
//! appearance pill.  In Auto the list chooses the dark or the light theme in turn.  Focus movement
//! live-previews the palette through `config.theme` alone, which is never saved; selecting commits
//! the choice and the appearance.

use std::any::Any;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Position, Rect};
use ratatui::Frame;

use super::types::{Modal, ModalOutcome, ModalRenderCtx};
use crate::app::{theme_fallback, App};
use crate::config::theme::{
    list_theme_names_for_mode, resolve_theme_for_mode_switch, theme_appearance,
};
use crate::config::{AppearanceMode, AppearanceSetting, Config, ThemeChoice};
use crate::terminal::{Capabilities, ColorDepth};
use crate::ui::controls::cycle_index;
use crate::ui::searchable_list::{ListEvent, SearchableList};
use crate::ui::theme_picker::{
    build_theme_list, render_theme_picker, ThemePickerChrome, ThemeSides, APPEARANCE_SETTINGS,
};

/// The theme fields of [`Config`] when the picker opened, for Esc and for telling whether a commit
/// changed anything.
#[derive(Clone)]
struct Original {
    theme_choice: ThemeChoice,
    appearance: AppearanceSetting,
    theme: String,
    active_mode: AppearanceMode,
    theme_downgraded_from: Option<String>,
}

pub struct ThemePickerModal {
    list: SearchableList<String>,
    setting: AppearanceSetting,
    /// The mode whose themes are listed: the pinned one, or the side being chosen in Auto.
    side: AppearanceMode,
    /// The side the picker opened on, which `original.theme` belongs to.
    opened_side: AppearanceMode,
    /// The theme chosen for each side so far; the listed side's is the focused row instead (see
    /// [`Self::side_theme`]).  `None` until there is one, so the default follows the other side.
    dark: Option<String>,
    light: Option<String>,
    original: Original,
    scheme_reported: bool,
    /// Whether a side's default may be a 24-bit theme.
    truecolor: bool,
    esc_button_rect: Option<Rect>,
    appearance_rect: Option<Rect>,
    side_rects: Vec<(Rect, AppearanceMode)>,
}

/// The themes listed for `mode`, plus `chosen` when it belongs to the other one (a hand-edited
/// pair), so opening the picker never moves off the configured theme.
fn themes_for(mode: AppearanceMode, chosen: &str) -> Vec<String> {
    let mut themes = list_theme_names_for_mode(mode);
    if !themes.iter().any(|t| t == chosen) {
        themes.insert(0, chosen.to_owned());
    }
    themes
}

impl ThemePickerModal {
    pub fn new(config: &Config, caps: &Capabilities) -> Self {
        let current = config.theme.clone();
        let (side, setting, mut dark, mut light) = match &config.theme_choice {
            ThemeChoice::Pair { dark, light } => (
                config.active_mode,
                config.appearance,
                Some(dark.clone()),
                Some(light.clone()),
            ),
            // A single theme can disagree with a pinned `appearance` after a hand edit; the theme
            // wins, being what is on screen.
            ThemeChoice::Single(_) => {
                let side = theme_appearance(&current).unwrap_or(config.active_mode);
                let setting = match config.appearance {
                    AppearanceSetting::Auto => AppearanceSetting::Auto,
                    AppearanceSetting::Dark | AppearanceSetting::Light => side.into(),
                };
                (side, setting, None, None)
            }
        };
        match side {
            AppearanceMode::Dark => dark = Some(current.clone()),
            AppearanceMode::Light => light = Some(current.clone()),
        }
        Self {
            list: build_theme_list(themes_for(side, &current), &current),
            setting,
            side,
            opened_side: side,
            dark,
            light,
            original: Original {
                theme_choice: config.theme_choice.clone(),
                appearance: config.appearance,
                theme: current,
                active_mode: config.active_mode,
                theme_downgraded_from: config.theme_downgraded_from.clone(),
            },
            scheme_reported: caps.color_scheme.is_some(),
            truecolor: caps.color_depth == ColorDepth::TrueColor,
            esc_button_rect: None,
            appearance_rect: None,
            side_rects: Vec::new(),
        }
    }

    fn remembered_for(&self, mode: AppearanceMode) -> Option<&str> {
        match mode {
            AppearanceMode::Dark => self.dark.as_deref(),
            AppearanceMode::Light => self.light.as_deref(),
        }
    }

    /// The theme currently driving the live preview (focused row).
    fn current_theme(&self) -> &str {
        self.list
            .focused_item()
            .map(String::as_str)
            .or_else(|| self.remembered_for(self.side))
            .unwrap_or(&self.original.theme)
    }

    /// The theme `mode` would get if the picker committed now.  A side never visited follows the
    /// listed one: its counterpart, else the mode's default.
    fn side_theme(&self, mode: AppearanceMode) -> String {
        if mode == self.side {
            return self.current_theme().to_owned();
        }
        self.remembered_for(mode)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                resolve_theme_for_mode_switch(self.current_theme(), mode, self.truecolor)
            })
    }

    /// List `target`'s themes, remembering the outgoing side's.  Returns the theme to preview.
    fn switch_side(&mut self, target: AppearanceMode) -> String {
        let preview = self.side_theme(target);
        if target == self.side {
            return preview;
        }
        self.remember(self.current_theme().to_owned());
        self.list.set_items(themes_for(target, &preview));
        self.list.focus_matching(|t| *t == preview);
        self.side = target;
        self.remember(preview.clone());
        preview
    }

    /// Record `name` as the listed side's theme, which stands while the filter matches nothing.
    fn remember(&mut self, name: String) {
        match self.side {
            AppearanceMode::Dark => self.dark = Some(name),
            AppearanceMode::Light => self.light = Some(name),
        }
    }

    /// Step the appearance pill.  Auto keeps the listed side; a pinned mode lists its own.
    fn cycle_setting(&mut self, delta: i32) -> String {
        let index = APPEARANCE_SETTINGS
            .iter()
            .position(|s| *s == self.setting)
            .unwrap_or(0);
        self.setting = APPEARANCE_SETTINGS[cycle_index(index, APPEARANCE_SETTINGS.len(), delta)];
        let target = match self.setting {
            AppearanceSetting::Auto => self.side,
            AppearanceSetting::Dark => AppearanceMode::Dark,
            AppearanceSetting::Light => AppearanceMode::Light,
        };
        self.switch_side(target)
    }

    /// Close + restore what was active when the picker opened.
    fn revert_outcome(&self) -> ModalOutcome {
        let original = self.original.clone();
        ModalOutcome::CloseAnd(Box::new(move |app| {
            preview_theme(app, original.theme, original.active_mode);
            app.config.theme_choice = original.theme_choice;
            app.config.appearance = original.appearance;
            app.config.active_mode = original.active_mode;
            app.config.theme_downgraded_from = original.theme_downgraded_from;
            // For a scheme reported while the picker held the preview.
            app.sync_active_theme();
        }))
    }

    /// Close + commit `name` for the listed side and the appearance, persisting if anything
    /// changed.
    fn select_outcome(&self, name: String) -> ModalOutcome {
        let original = self.original.clone();
        let setting = self.setting;
        let side = self.side;
        let mut other = self.side_theme(side.opposite());
        // Enter confirms the listed theme, even one substituted for lack of 24-bit color.  The
        // other side was not confirmed, so a substitute there gives way to the user's own theme.
        if side != self.opened_side && other == original.theme {
            if let Some(configured) = &original.theme_downgraded_from {
                other.clone_from(configured);
            }
        }
        ModalOutcome::CloseAnd(Box::new(move |app| {
            let painted = app.config.theme.clone();
            app.config.appearance = setting;
            if setting == AppearanceSetting::Auto {
                let (dark, light) = match side {
                    AppearanceMode::Dark => (name.clone(), other),
                    AppearanceMode::Light => (other, name.clone()),
                };
                app.config.theme_choice = ThemeChoice::Pair { dark, light };
                theme_fallback::activate(&mut app.config, &app.capabilities);
            } else {
                app.config.active_mode = side;
            }
            // `set_theme` even when the name is unchanged: an explicit pick outranks the
            // indexed-color substitution.
            if app.config.active_mode == side {
                app.config.set_theme(name);
            }
            if app.config.theme != painted {
                app.apply_active_theme();
            }
            // Confirming a substituted theme changes the choice too, so this covers it.
            if app.config.theme_choice != original.theme_choice
                || app.config.appearance != original.appearance
            {
                app.save_config_with_flash("failed to persist theme change");
            }
        }))
    }
}

/// Show `name` without choosing it, as the theme for `side`.
fn preview_theme(app: &mut App, name: String, side: AppearanceMode) {
    if app.config.theme != name {
        app.config.theme = name;
        app.apply_theme_as(side);
    }
}

impl Modal for ThemePickerModal {
    fn render(&mut self, frame: &mut Frame<'_>, area: Rect, ctx: &ModalRenderCtx<'_>) {
        let dark = self.side_theme(AppearanceMode::Dark);
        let light = self.side_theme(AppearanceMode::Light);
        let sides = (self.setting == AppearanceSetting::Auto).then_some(ThemeSides {
            dark: &dark,
            light: &light,
            editing: self.side,
            scheme_reported: self.scheme_reported,
        });
        let layout = render_theme_picker(
            &mut self.list,
            area,
            frame.buffer_mut(),
            ctx.theme,
            ctx.cursor_visible,
            &ThemePickerChrome {
                setting: self.setting,
                sides,
                current: &self.original.theme,
            },
        );
        self.esc_button_rect = layout.esc_rect;
        self.appearance_rect = layout.appearance_rect;
        self.side_rects = layout.side_rects;
    }

    fn handle_key(
        &mut self,
        key: KeyEvent,
        app: &mut App,
        _doc_height: usize,
        _doc_width: usize,
    ) -> ModalOutcome {
        match key.code {
            KeyCode::Left | KeyCode::Right => {
                let delta = if key.code == KeyCode::Left { -1 } else { 1 };
                let preview = self.cycle_setting(delta);
                preview_theme(app, preview, self.side);
                return ModalOutcome::Continue;
            }
            // Inert unless there are two sides to move between.
            KeyCode::Tab | KeyCode::BackTab => {
                if self.setting == AppearanceSetting::Auto {
                    let preview = self.switch_side(self.side.opposite());
                    preview_theme(app, preview, self.side);
                }
                return ModalOutcome::Continue;
            }
            _ => {}
        }

        match self.list.handle_key(&key) {
            ListEvent::Continue => ModalOutcome::Continue,
            ListEvent::FocusChanged(i) => {
                let name = self.list.items()[i].clone();
                self.remember(name.clone());
                preview_theme(app, name, self.side);
                ModalOutcome::Continue
            }
            ListEvent::Cancelled => self.revert_outcome(),
            ListEvent::Submitted(i) => {
                let name = self.list.items()[i].clone();
                self.select_outcome(name)
            }
        }
    }

    fn handle_paste(&mut self, text: &str) -> ModalOutcome {
        if let ListEvent::FocusChanged(i) = self.list.paste(text) {
            let name = self.list.items()[i].clone();
            let side = self.side;
            self.remember(name.clone());
            return ModalOutcome::ContinueAnd(Box::new(move |app| preview_theme(app, name, side)));
        }
        ModalOutcome::Continue
    }

    fn handle_wheel(&mut self, delta: i32) {
        self.list.scroll_by(delta);
    }

    fn handle_click(&mut self, col: u16, row: u16, app: &mut App) -> ModalOutcome {
        let at = Position::new(col, row);
        if self.appearance_rect.is_some_and(|r| r.contains(at)) {
            let preview = self.cycle_setting(1);
            preview_theme(app, preview, self.side);
            return ModalOutcome::Continue;
        }
        if let Some(&(_, side)) = self.side_rects.iter().find(|(r, _)| r.contains(at)) {
            let preview = self.switch_side(side);
            preview_theme(app, preview, self.side);
            return ModalOutcome::Continue;
        }
        if super::types::esc_rect_hit(self.esc_button_rect, col, row) {
            return self.revert_outcome();
        }
        match self.list.handle_click(col, row) {
            ListEvent::Submitted(i) => {
                let name = self.list.items()[i].clone();
                self.select_outcome(name)
            }
            _ => ModalOutcome::Continue,
        }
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
    use crate::app::test_utils::make_app;
    use crate::terminal::ColorScheme;
    use crossterm::event::KeyModifiers;
    use ratatui::{backend::TestBackend, Terminal};

    fn pair(dark: &str, light: &str) -> ThemeChoice {
        ThemeChoice::Pair {
            dark: dark.to_owned(),
            light: light.to_owned(),
        }
    }

    /// An app with this theme configuration in effect and only the picker open.
    fn app_with(
        choice: ThemeChoice,
        appearance: AppearanceSetting,
        scheme: Option<ColorScheme>,
        depth: ColorDepth,
    ) -> App {
        let mut app = make_app();
        crate::app::test_utils::close_startup_modals(&mut app);
        app.capabilities.color_scheme = scheme;
        app.capabilities.color_depth = depth;
        app.config.theme_choice = choice;
        app.config.appearance = appearance;
        theme_fallback::activate(&mut app.config, &app.capabilities);
        app.apply_active_theme();
        app.open_theme_picker();
        app
    }

    fn single(name: &str) -> ThemeChoice {
        ThemeChoice::Single(name.to_owned())
    }

    fn press(app: &mut App, codes: &[KeyCode]) {
        for code in codes {
            app.dispatch_modal_key(KeyEvent::new(*code, KeyModifiers::NONE), 24, 80);
        }
    }

    /// Type to focus the theme `name`.
    fn search(app: &mut App, name: &str) {
        for c in name.chars() {
            press(app, &[KeyCode::Char(c)]);
        }
        assert_eq!(app.config.theme, name, "the search focused another theme");
    }

    #[test]
    fn switching_modes_and_back_restores_the_theme() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            single("Edamame"),
            AppearanceSetting::Dark,
            None,
            ColorDepth::TrueColor,
        );
        search(&mut app, "Dracula");
        press(&mut app, &[KeyCode::Right]);
        assert_eq!(app.config.theme, "Edamame Light");
        press(&mut app, &[KeyCode::Left]);
        assert_eq!(app.config.theme, "Dracula");
    }

    /// A 24-bit default would be unreadable there.
    #[test]
    fn switching_modes_without_truecolor_defaults_to_an_indexed_theme() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            single("Monochrome Dark"),
            AppearanceSetting::Dark,
            None,
            ColorDepth::Ansi256,
        );
        press(&mut app, &[KeyCode::Right]);
        assert_eq!(app.config.theme, "256 Light");
    }

    #[test]
    fn a_pinned_pick_from_a_single_theme_stays_single() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            single("Solarized Dark"),
            AppearanceSetting::Dark,
            None,
            ColorDepth::TrueColor,
        );
        press(&mut app, &[KeyCode::Right, KeyCode::Enter]);
        assert_eq!(app.config.theme_choice, single("Solarized Light"));
        assert_eq!(app.config.appearance, AppearanceSetting::Light);
        assert!(!app.modal_stack.contains::<ThemePickerModal>());
    }

    #[test]
    fn a_pinned_pick_changes_only_that_side_of_a_pair() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            pair("Nord", "GitHub Light"),
            AppearanceSetting::Dark,
            None,
            ColorDepth::TrueColor,
        );
        search(&mut app, "Dracula");
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.config.theme_choice, pair("Dracula", "GitHub Light"));
    }

    /// The two sides are independent, and committing shows the side the terminal is in, whichever
    /// one was being edited.
    #[test]
    fn auto_saves_both_sides_and_activates_the_reported_one() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            single("Edamame"),
            AppearanceSetting::Dark,
            Some(ColorScheme::Light),
            ColorDepth::TrueColor,
        );
        press(&mut app, &[KeyCode::Left, KeyCode::Tab]);
        search(&mut app, "GitHub Light");
        press(&mut app, &[KeyCode::Tab]);
        search(&mut app, "Dracula");
        press(&mut app, &[KeyCode::Enter]);

        assert_eq!(app.config.theme_choice, pair("Dracula", "GitHub Light"));
        assert_eq!(app.config.appearance, AppearanceSetting::Auto);
        assert_eq!(app.config.theme, "GitHub Light");
        assert_eq!(app.config.active_mode, AppearanceMode::Light);
    }

    /// A side showing its default must not take the other side's theme.
    #[test]
    fn a_filter_without_matches_keeps_a_defaulted_side() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            single("Nord"),
            AppearanceSetting::Dark,
            None,
            ColorDepth::TrueColor,
        );
        press(&mut app, &[KeyCode::Left, KeyCode::Tab]);
        assert_eq!(app.config.theme, "Edamame Light");
        press(
            &mut app,
            &[KeyCode::Char('#'), KeyCode::Tab, KeyCode::Enter],
        );
        assert_eq!(app.config.theme_choice, pair("Nord", "Edamame Light"));
    }

    /// The last preview stays on screen, so it is also what the side keeps, typed or pasted.
    #[test]
    fn a_filter_without_matches_keeps_the_last_preview() {
        let _iso = crate::test_env::config_isolation();
        for pasted in [false, true] {
            let mut app = app_with(
                pair("Nord", "GitHub Light"),
                AppearanceSetting::Auto,
                None,
                ColorDepth::TrueColor,
            );
            if pasted {
                app.dispatch_modal_paste("Dracula");
            } else {
                search(&mut app, "Dracula");
            }
            press(&mut app, &[KeyCode::Char('#')]);
            assert_eq!(app.config.theme, "Dracula");
            press(&mut app, &[KeyCode::Tab, KeyCode::Enter]);
            assert_eq!(app.config.theme_choice, pair("Dracula", "GitHub Light"));
        }
    }

    #[test]
    fn tab_is_inert_when_pinned() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            pair("Nord", "GitHub Light"),
            AppearanceSetting::Dark,
            None,
            ColorDepth::TrueColor,
        );
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!(app.config.theme, "Nord");
    }

    #[test]
    fn esc_restores_the_choice_and_the_substitution() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            pair("Dracula", "GitHub Light"),
            AppearanceSetting::Auto,
            None,
            ColorDepth::Ansi256,
        );
        assert_eq!(app.config.theme, "256 Dark");
        press(
            &mut app,
            &[KeyCode::Tab, KeyCode::Down, KeyCode::Right, KeyCode::Esc],
        );
        assert_eq!(app.config.theme, "256 Dark");
        assert_eq!(app.config.theme_downgraded_from.as_deref(), Some("Dracula"));
        assert_eq!(app.config.theme_choice, pair("Dracula", "GitHub Light"));
        assert_eq!(app.config.appearance, AppearanceSetting::Auto);
    }

    /// Editing the light theme on a 256-color terminal must not save the dark side's stand-in.
    #[test]
    fn a_substituted_theme_is_saved_only_when_it_is_the_one_confirmed() {
        let _iso = crate::test_env::config_isolation();
        let open = || {
            app_with(
                pair("Dracula", "GitHub Light"),
                AppearanceSetting::Auto,
                None,
                ColorDepth::Ansi256,
            )
        };
        let mut app = open();
        press(&mut app, &[KeyCode::Tab]);
        search(&mut app, "256 Light");
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.config.theme_choice, pair("Dracula", "256 Light"));
        assert_eq!(app.config.theme, "256 Dark", "still substituted on screen");

        let mut app = open();
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.config.theme_choice, pair("256 Dark", "GitHub Light"));
    }

    /// A hand-edited pair may put a dark theme on the light side.
    #[test]
    fn confirming_a_theme_of_the_other_appearance_keeps_it() {
        let _iso = crate::test_env::config_isolation();
        let choice = pair("Nord", "Dracula");
        let mut app = app_with(
            choice.clone(),
            AppearanceSetting::Light,
            None,
            ColorDepth::TrueColor,
        );
        press(&mut app, &[KeyCode::Enter]);
        assert_eq!(app.config.theme_choice, choice);
    }

    #[test]
    fn a_scheme_reported_while_open_applies_on_close() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            pair("Nord", "GitHub Light"),
            AppearanceSetting::Auto,
            Some(ColorScheme::Dark),
            ColorDepth::TrueColor,
        );
        app.set_color_scheme(ColorScheme::Light);
        assert_eq!(app.config.theme, "Nord", "the preview is left alone");
        press(&mut app, &[KeyCode::Esc]);
        assert_eq!(app.config.theme, "GitHub Light");
    }

    /// Previewing the side that isn't in effect still falls back to that side's appearance.
    #[test]
    fn previewing_an_unreadable_light_theme_stays_light() {
        let _iso = crate::test_env::config_isolation();
        let mut app = app_with(
            pair("Nord", "no-such-theme"),
            AppearanceSetting::Auto,
            None,
            ColorDepth::TrueColor,
        );
        press(&mut app, &[KeyCode::Tab]);
        assert_eq!(app.config.theme, "no-such-theme");
        assert_eq!(app.config.active_mode, AppearanceMode::Dark);
        let want = crate::config::Theme::builtin("Edamame Light").unwrap();
        assert_eq!(app.theme.palette.bg, want.palette.bg);
    }

    fn rendered(modal: &mut ThemePickerModal, config: &Config) -> Vec<String> {
        let theme = crate::config::Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(80, 40)).unwrap();
        terminal
            .draw(|f| {
                let ctx = ModalRenderCtx {
                    theme: &theme,
                    config,
                    cursor_visible: true,
                };
                modal.render(f, f.area(), &ctx);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..40)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn auto_shows_both_sides_and_says_when_nothing_is_reported() {
        let _lock = crate::test_env::env_lock();
        let mut config = Config {
            theme_choice: pair("Nord", "GitHub Light"),
            appearance: AppearanceSetting::Auto,
            ..Config::default()
        };
        config.activate(None);
        for reported in [true, false] {
            let caps = Capabilities {
                color_scheme: reported.then_some(ColorScheme::Dark),
                ..Capabilities::minimal()
            };
            let mut modal = ThemePickerModal::new(&config, &caps);
            let rows = rendered(&mut modal, &config);
            let has = |needle: &str| rows.iter().any(|r| r.contains(needle));
            assert!(has("Appearance ‹ Auto  ›"), "{rows:#?}");
            assert!(has("› Dark   Nord"), "{rows:#?}");
            assert!(has("  Light  GitHub Light"), "{rows:#?}");
            assert_eq!(has("Not reported by this terminal"), !reported);
            // The click targets sit on the rows they name.
            for (rect, side) in &modal.side_rects {
                let label = format!("{side:?}");
                assert!(rows[rect.y as usize].contains(&label), "{side:?}");
            }
        }
    }

    #[test]
    fn a_pinned_mode_shows_no_sides() {
        let _lock = crate::test_env::env_lock();
        let config = Config::default();
        let mut modal = ThemePickerModal::new(&config, &Capabilities::minimal());
        let rows = rendered(&mut modal, &config);
        assert!(rows.iter().any(|r| r.contains("‹ Dark  ›")), "{rows:#?}");
        assert!(modal.side_rects.is_empty());
        assert!(!rows.iter().any(|r| r.contains("Not reported")));
    }
}
