//! App-level orchestration for the update check: when to spawn one, what to do with the
//! answer, and when an automatic finding may interrupt.  [`super::update_check`] is the pure
//! fetch/parse/policy leaf; this is the plumbing around it.
//!
//! The awkward part is *when* the notice may appear.  Every other startup modal is
//! built synchronously in `App::new`, but this one depends on a network result arriving
//! after that ordering is decided, so a finding is parked in `pending_update_notice` and
//! [`App::tick_update_notice`] pushes it on the first frame the stack is empty.  Gating on
//! "stack is empty" rather than "no welcome modal" means it cannot stomp any other startup
//! modal without needing to know it exists.

use std::time::{Duration, Instant};

use crossterm::event::{Event, MouseEventKind};

use super::modal;
use super::update_check::{self, ReleaseInfo, ReleaseStatus};
use super::App;
use crate::config::{config_writes_allowed, State};

/// How long typing must pause before the notice may open.  A session open since yesterday checks
/// on the day's first input, so its result tends to land just as the user starts typing; the
/// notice's input guard would drop those keys rather than act on them, but they'd still be lost.
const NOTICE_TYPING_PAUSE: Duration = Duration::from_secs(3);

/// Whether a terminal event is someone using the session, and so may re-arm the daily check.
/// Pointer motion, resizes and focus changes also happen to a session nobody is using.
pub(super) fn counts_as_use(event: &Event) -> bool {
    match event {
        Event::Key(_) | Event::Paste(_) => true,
        Event::Mouse(m) => m.kind != MouseEventKind::Moved,
        Event::Resize(..) | Event::FocusGained | Event::FocusLost => false,
    }
}

impl App {
    // ── Spawning ───────────────────────────────────────────────────────────

    /// Run the automatic check, if [`App::new`] or [`Self::rearm_update_check`] decided one was due.
    ///
    /// A `tick_timers` member rather than a one-shot call because it may have to wait: the
    /// first-run welcome modal is where `check_for_updates` is answered, so while it is up
    /// the decision stays parked and the setting is re-read *after* it closes — a first-run
    /// decline is then honored on that same launch.  Only the welcome gates it; it is the
    /// only consent surface for this.  It also waits out an explicit check already in flight,
    /// which is uncounted and so doesn't stand in for the day's automatic one.
    pub(super) fn spawn_automatic_update_check(&mut self) {
        if !self.update_check_due {
            return;
        }
        if self.modal_stack.contains::<modal::WelcomeModal>() {
            return;
        }
        // Re-read: the welcome that just closed may have turned the check off.
        if !self.config.editor.check_for_updates {
            self.update_check_due = false;
            return;
        }
        self.update_check_due = !self.spawn_release_check_tracked(true);
    }

    /// Make the automatic check due again in a session still in use on a later UTC day.  Called on
    /// user input rather than from a timer, so that a session left open but untouched doesn't
    /// count as a use (`docs/dev/usage-stats.md`).
    pub(super) fn rearm_update_check(&mut self, now: u64) {
        let enabled = self.config.editor.check_for_updates;
        if self.update_check_due
            || self.release_check_in_flight
            || !update_check::network_check_due(enabled, self.state.last_update_check, now)
        {
            return;
        }
        // Another session may have made today's check since this one read the file.
        let saved = State::load().last_update_check;
        if update_check::network_check_due(enabled, saved, now) {
            self.update_check_due = true;
        } else {
            self.state.last_update_check = saved;
        }
    }

    /// Spawn a check unless one is in flight; returns whether a worker started.  The
    /// single spawn site, so `release_check_in_flight` and `update_check_is_automatic` can't
    /// disagree about what is running.
    fn spawn_release_check_tracked(&mut self, is_automatic: bool) -> bool {
        if self.release_check_in_flight {
            return false;
        }
        let Some(tx) = self.app_tx.clone() else {
            return false;
        };
        let counted = is_automatic && self.stamp_automatic_check();
        update_check::spawn_release_check(tx, counted);
        self.release_check_in_flight = true;
        self.update_check_is_automatic = is_automatic;
        true
    }

    /// Record that the automatic check is running.  Returns whether the stamp reached disk, and so
    /// whether the check may be counted as a use: without it (`--no-config`, an unwritable data
    /// directory) every launch would count again.
    ///
    /// Stamped at *spawn*, not on arrival: a hung worker or a process killed before the result
    /// lands would otherwise re-check on every launch.  The cost is that a transient failure waits
    /// for the next UTC day.
    fn stamp_automatic_check(&mut self) -> bool {
        self.state.last_update_check = update_check::now_unix();
        self.save_state_bookkeeping("last-update-check timestamp") && config_writes_allowed()
    }

    // ── Result ─────────────────────────────────────────────────────────────

    /// Route a resolved release check.
    pub(super) fn handle_release_check_result(&mut self, result: Result<ReleaseInfo, String>) {
        self.release_check_in_flight = false;
        let was_automatic = std::mem::take(&mut self.update_check_is_automatic);
        if let Err(msg) = &result {
            tracing::debug!(target: "update_check", %msg, "release check failed");
        }
        let status = ReleaseStatus::from_fetch(result);
        self.latest_release = Some(status.clone());

        // An open modal shows this result live.
        let mut on_screen = false;
        if let Some(open) = self.modal_stack.find_first_mut::<modal::UpdateModal>() {
            open.set_status(status.clone());
            on_screen = true;
        }

        if on_screen {
            // Already told: keeps "at most one notice per version" true for the explicit
            // path too, so a manual check isn't repeated at the next launch.
            self.mark_update_notified(&status);
        } else if was_automatic {
            if let Some(info) = update_check::notice_due(&status, &self.state.update_notified_for) {
                self.pending_update_notice = Some(info.clone());
            }
        }
        self.needs_draw = true;
    }

    /// Push a parked finding once nothing else is on screen and typing has paused for
    /// [`NOTICE_TYPING_PAUSE`].
    pub(super) fn tick_update_notice(&mut self) {
        if self.pending_update_notice.is_none() || !self.modal_stack.is_empty() {
            return;
        }
        if self
            .update_notice_deadline()
            .is_some_and(|due| Instant::now() < due)
        {
            return;
        }
        let Some(info) = self.pending_update_notice.take() else {
            return;
        };
        let status = ReleaseStatus::Available(info);
        self.mark_update_notified(&status);
        self.modal_stack
            .push(Box::new(modal::UpdateModal::new(status)));
        self.needs_draw = true;
    }

    /// When a parked notice held back by typing may open, so the run loop wakes for it.  May be
    /// past; `None` with nothing parked or no editor key pressed yet.
    pub(super) fn update_notice_deadline(&self) -> Option<Instant> {
        self.pending_update_notice.as_ref()?;
        self.last_editor_key_at.map(|t| t + NOTICE_TYPING_PAUSE)
    }

    // ── Explicit check ─────────────────────────────────────────────────────

    /// Open the update modal on demand (About page button, `CheckForUpdates` action).
    ///
    /// Always re-fetches, ignoring the daily throttle — that gate bounds *unattended*
    /// chatter.  A cached positive result (`Inconclusive` included) is shown meanwhile so
    /// the modal isn't blank; a cached *failure* is not, since answering a just-asked
    /// question with a stale "couldn't check" is worse than showing the fetch in progress.
    pub fn open_update_modal(&mut self) {
        if self.modal_stack.contains::<modal::UpdateModal>() {
            return;
        }
        self.spawn_release_check_tracked(false);
        // A queued automatic notice is superseded and must not reappear afterwards.
        self.pending_update_notice = None;

        let status = match self.latest_release.clone() {
            Some(
                cached @ (ReleaseStatus::UpToDate { .. }
                | ReleaseStatus::Available(_)
                | ReleaseStatus::Inconclusive { .. }),
            ) => cached,
            _ => ReleaseStatus::Pending,
        };
        self.mark_update_notified(&status);
        self.modal_stack
            .push(Box::new(modal::UpdateModal::new(status)));
        self.needs_draw = true;
    }

    // ── Bookkeeping ────────────────────────────────────────────────────────

    /// Record that the user has seen this release, so the automatic notice doesn't repeat
    /// it.  A no-op for every status but `Available`.
    fn mark_update_notified(&mut self, status: &ReleaseStatus) {
        let ReleaseStatus::Available(info) = status else {
            return;
        };
        if self.state.update_notified_for == info.tag {
            return;
        }
        self.state.update_notified_for = info.tag.clone();
        self.save_state_bookkeeping("update-notified tag");
    }

    /// Persist background bookkeeping *without* the "Configuration updated" flash: the
    /// user changed no setting.  Writes `state.toml`, not `config.toml` — these fields live on
    /// [`State`].  Under `--no-config`, `State::save` already declines to
    /// write, so no gate is needed here.  `pub(super)` for the other machine-written stamps that
    /// share it: [`super::post_upgrade`]'s `last_version_seen` and [`super::tip_notice`]'s
    /// daily-tip bookkeeping.
    ///
    /// Returns whether [`State::save`] succeeded, which includes a
    /// `--no-config` session's skipped write; see [`Self::stamp_automatic_check`].
    pub(super) fn save_state_bookkeeping(&mut self, what: &str) -> bool {
        let result = self.state.save();
        if let Err(e) = &result {
            tracing::warn!(
                target: "update_check",
                error = %e,
                field = what,
                "failed to persist state bookkeeping",
            );
        }
        result.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_utils::make_app;
    use crate::app::AppEvent;

    /// A `make_app()` plus the config-isolation guard.  Every test here can reach
    /// `Config::save`, which unguarded would leave `update_notified_for = "v999.0.0"` in
    /// the developer's own config and silence the real notice for good.  Returned as a
    /// tuple so the guard outlives the test body.
    fn isolated_app() -> (crate::test_env::ConfigIsolation, App) {
        let iso = crate::test_env::config_isolation();
        let app = make_app();
        (iso, app)
    }

    fn info(tag: &str) -> ReleaseInfo {
        ReleaseInfo {
            tag: tag.to_owned(),
            notes: vec!["- a thing".to_owned()],
        }
    }

    /// A tag no real build will reach, so `is_newer` says yes whatever the version is.
    const NEWER: &str = "v999.0.0";

    #[test]
    fn a_startup_result_with_a_newer_release_queues_a_notice() {
        let (_iso, mut app) = isolated_app();
        app.update_check_is_automatic = true;
        app.handle_release_check_result(Ok(info(NEWER)));
        assert_eq!(app.pending_update_notice, Some(info(NEWER)));
        assert!(!app.modal_stack.contains::<modal::UpdateModal>());
    }

    #[test]
    fn an_explicit_result_never_queues_a_notice() {
        let (_iso, mut app) = isolated_app();
        app.update_check_is_automatic = false;
        app.handle_release_check_result(Ok(info(NEWER)));
        assert_eq!(app.pending_update_notice, None);
        assert!(app.latest_release.is_some(), "still cached for reuse");
    }

    #[test]
    fn an_up_to_date_or_failed_startup_result_stays_silent() {
        let (_iso, mut app) = isolated_app();
        app.update_check_is_automatic = true;
        app.handle_release_check_result(Ok(info("v0.0.1")));
        assert_eq!(app.pending_update_notice, None);

        app.update_check_is_automatic = true;
        app.handle_release_check_result(Err("offline".to_owned()));
        assert_eq!(app.pending_update_notice, None);
    }

    #[test]
    fn a_tag_already_notified_about_does_not_queue_again() {
        let (_iso, mut app) = isolated_app();
        app.state.update_notified_for = NEWER.to_owned();
        app.update_check_is_automatic = true;
        app.handle_release_check_result(Ok(info(NEWER)));
        assert_eq!(app.pending_update_notice, None);
    }

    /// Dismiss whatever `App::new` queued (a default config always shows the welcome) to
    /// reach the "nothing on screen" state the notice waits for.
    fn clear_modals(app: &mut App) {
        while !app.modal_stack.is_empty() {
            app.modal_stack.pop();
        }
    }

    #[test]
    fn the_notice_waits_for_an_empty_modal_stack() {
        let (_iso, mut app) = isolated_app();
        assert!(
            app.modal_stack.contains::<modal::WelcomeModal>(),
            "a default config puts the welcome modal on the stack"
        );
        app.pending_update_notice = Some(info(NEWER));

        app.tick_update_notice();
        assert!(
            !app.modal_stack.contains::<modal::UpdateModal>(),
            "must not stack on top of the welcome modal"
        );
        assert!(app.pending_update_notice.is_some(), "still parked");

        clear_modals(&mut app);
        app.tick_update_notice();
        assert!(app.modal_stack.contains::<modal::UpdateModal>());
        assert_eq!(app.pending_update_notice, None);
    }

    #[test]
    fn the_notice_waits_for_typing_to_pause() {
        let (_iso, mut app) = isolated_app();
        clear_modals(&mut app);
        app.pending_update_notice = Some(info(NEWER));

        app.last_editor_key_at = Some(Instant::now());
        app.tick_update_notice();
        assert!(app.pending_update_notice.is_some(), "held while typing");
        assert!(
            app.update_notice_deadline().is_some(),
            "and the loop wakes for it"
        );

        app.last_editor_key_at = Some(Instant::now() - NOTICE_TYPING_PAUSE);
        app.tick_update_notice();
        assert!(app.modal_stack.contains::<modal::UpdateModal>());
        assert_eq!(app.update_notice_deadline(), None);
    }

    #[test]
    fn pushing_the_notice_records_the_tag_so_it_fires_once() {
        let (_iso, mut app) = isolated_app();
        clear_modals(&mut app);
        app.pending_update_notice = Some(info(NEWER));
        app.tick_update_notice();
        assert_eq!(app.state.update_notified_for, NEWER);
    }

    #[test]
    fn a_result_seen_in_an_open_modal_counts_as_told() {
        let (_iso, mut app) = isolated_app();
        app.open_update_modal();
        assert!(app.modal_stack.contains::<modal::UpdateModal>());
        app.handle_release_check_result(Ok(info(NEWER)));
        assert_eq!(
            app.state.update_notified_for, NEWER,
            "an explicit check the user watched should not re-notify next launch"
        );
        assert_eq!(app.pending_update_notice, None);
    }

    #[test]
    fn opening_the_modal_supersedes_a_queued_notice() {
        let (_iso, mut app) = isolated_app();
        app.pending_update_notice = Some(info(NEWER));
        app.open_update_modal();
        assert_eq!(app.pending_update_notice, None);
        clear_modals(&mut app);
        app.tick_update_notice();
        assert!(!app.modal_stack.contains::<modal::UpdateModal>());
    }

    #[test]
    fn opening_the_modal_twice_does_not_stack_it() {
        let (_iso, mut app) = isolated_app();
        app.open_update_modal();
        app.open_update_modal();
        assert_eq!(app.modal_stack.count::<modal::UpdateModal>(), 1);
    }

    #[test]
    fn a_cached_failure_reopens_as_pending_rather_than_stale() {
        let (_iso, mut app) = isolated_app();
        app.latest_release = Some(ReleaseStatus::Failed);
        app.open_update_modal();
        let m = app
            .modal_stack
            .find_first_mut::<modal::UpdateModal>()
            .expect("modal");
        assert_eq!(m.status(), &ReleaseStatus::Pending);
    }

    #[test]
    fn a_cached_success_renders_while_the_refetch_runs() {
        let (_iso, mut app) = isolated_app();
        let cached = ReleaseStatus::UpToDate {
            tag: "v0.1.0".to_owned(),
        };
        app.latest_release = Some(cached.clone());
        app.open_update_modal();
        let m = app
            .modal_stack
            .find_first_mut::<modal::UpdateModal>()
            .expect("modal");
        assert_eq!(m.status(), &cached);
    }

    #[test]
    fn the_release_event_routes_through_the_handler() {
        let (_iso, mut app) = isolated_app();
        app.handle_async_event(AppEvent::ReleaseCheckResult(Ok(info(NEWER))));
        assert_eq!(
            app.latest_release,
            Some(ReleaseStatus::Available(info(NEWER)))
        );
    }

    #[test]
    fn an_automatic_check_that_is_not_due_never_spawns() {
        let (_iso, mut app) = isolated_app();
        app.update_check_due = false;
        app.spawn_automatic_update_check();
        assert!(!app.release_check_in_flight);
    }

    #[test]
    fn only_deliberate_input_counts_as_use() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent};

        let mouse = |kind| {
            Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert!(counts_as_use(&Event::Key(KeyEvent::from(KeyCode::Char(
            'a'
        )))));
        assert!(counts_as_use(&Event::Paste("x".to_owned())));
        assert!(counts_as_use(&mouse(MouseEventKind::ScrollDown)));
        assert!(!counts_as_use(&mouse(MouseEventKind::Moved)));
        assert!(!counts_as_use(&Event::Resize(80, 24)));
        assert!(!counts_as_use(&Event::FocusGained));
    }

    #[test]
    fn an_automatic_check_waits_for_an_explicit_one_in_flight() {
        let (_iso, mut app) = isolated_app();
        clear_modals(&mut app);
        app.config.editor.check_for_updates = true;
        app.update_check_due = true;
        app.release_check_in_flight = true;

        app.spawn_automatic_update_check();
        assert!(app.update_check_due, "still due");
        assert!(!app.update_check_is_automatic);
    }

    #[test]
    fn an_automatic_check_is_not_counted_under_no_config() {
        let (_iso, mut app) = isolated_app();
        assert!(!app.stamp_automatic_check());
    }

    /// Linux only, where `dirs::data_dir()` honors `XDG_DATA_HOME`.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_automatic_check_is_counted_only_once_its_stamp_is_saved() {
        use crate::test_env::{env_lock, EnvGuard};

        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _config = EnvGuard::set("XDG_CONFIG_HOME", dir.path());
        let file = dir.path().join("not-a-directory");
        std::fs::write(&file, "").unwrap();
        let mut app = make_app();

        {
            let _data = EnvGuard::set("XDG_DATA_HOME", &file);
            assert!(!app.stamp_automatic_check(), "nowhere to save the stamp");
        }
        let _data = EnvGuard::set("XDG_DATA_HOME", dir.path());
        assert!(app.stamp_automatic_check());
        assert_eq!(State::load().last_update_check, app.state.last_update_check);
    }

    #[test]
    fn input_on_a_later_utc_day_makes_the_check_due_again() {
        const DAY: u64 = 24 * 60 * 60;
        let (_iso, mut app) = isolated_app();
        app.config.editor.check_for_updates = true;
        app.update_check_due = false;
        app.state.last_update_check = DAY * 10;

        app.rearm_update_check(DAY * 11 - 1);
        assert!(!app.update_check_due, "same day");

        app.config.editor.check_for_updates = false;
        app.rearm_update_check(DAY * 11);
        assert!(!app.update_check_due, "turned off");

        app.config.editor.check_for_updates = true;
        app.release_check_in_flight = true;
        app.rearm_update_check(DAY * 11);
        assert!(!app.update_check_due, "one already running");

        app.release_check_in_flight = false;
        app.rearm_update_check(DAY * 11);
        assert!(app.update_check_due);
    }

    /// Linux only, where `dirs::data_dir()` honors `XDG_DATA_HOME`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_check_another_session_made_today_is_not_repeated() {
        use crate::test_env::{env_lock, EnvGuard};

        let _lock = env_lock();
        let dir = tempfile::tempdir().unwrap();
        let _config = EnvGuard::set("XDG_CONFIG_HOME", dir.path());
        let _data = EnvGuard::set("XDG_DATA_HOME", dir.path());
        let mut app = make_app();
        app.config.editor.check_for_updates = true;
        app.update_check_due = false;

        let now = update_check::now_unix();
        app.state.last_update_check = now - 2 * 24 * 60 * 60;
        let other = State {
            last_update_check: now,
            ..State::default()
        };
        other.save().unwrap();

        app.rearm_update_check(now);
        assert!(!app.update_check_due);
        assert_eq!(app.state.last_update_check, now, "and is remembered");
    }

    #[test]
    fn the_startup_check_waits_for_the_first_run_welcome() {
        let (_iso, mut app) = isolated_app();
        assert!(app.modal_stack.contains::<modal::WelcomeModal>());
        app.update_check_due = true;

        app.spawn_automatic_update_check();
        assert!(app.update_check_due, "still parked behind the welcome");
        assert!(!app.release_check_in_flight);
    }

    #[test]
    fn declining_on_the_welcome_cancels_the_startup_check() {
        // The answer is read *after* the modal closes, so a first-run decline is honored.
        let (_iso, mut app) = isolated_app();
        app.update_check_due = true;
        clear_modals(&mut app);
        app.config.editor.check_for_updates = false;

        app.spawn_automatic_update_check();
        assert!(!app.update_check_due, "decision consumed");
        assert!(!app.release_check_in_flight, "and nothing was requested");
        assert_eq!(
            app.state.last_update_check, 0,
            "an un-run check stamps no clock"
        );
    }
}
