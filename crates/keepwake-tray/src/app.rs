//! The state that the tray and the window share, and the actions on it.

use std::fs::{File, TryLockError};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use keepwake::early_end::EarlyEnd;
use keepwake::settings::{self, Settings};
use keepwake::{clock, platform, session};

use crate::launch;
use crate::model::{self, Action, Job, Session, View};
use crate::sync::{Answer, Reader, Reading};
use crate::window::Report;

pub const NO_WINDOW: &str = "keepwake could not open the settings window.";
const NO_STATE: &str = "keepwake cannot use its state folder. Check its permissions.";

/// What the event loop does after a menu action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Nothing,
    OpenWindow,
    Quit,
}

/// Holds a lock on a file in the state folder. `None` means that another process holds it.
/// The system frees the lock when the process ends.
pub fn only_one(name: &str) -> Result<Option<File>, String> {
    platform::state_dir()
        .and_then(|dir| lock_file(&dir.join(name)))
        .map_err(|_| NO_STATE.into())
}

/// The same for a state folder that cannot be used.
pub fn only_one_beside_settings(name: &str) -> Result<Option<File>, String> {
    let file = settings::path()?.with_file_name(name);
    let folder = file.parent().ok_or(NO_STATE)?;
    std::fs::create_dir_all(folder)
        .and_then(|()| lock_file(&file))
        .map_err(|_| NO_STATE.into())
}

fn lock_file(path: &Path) -> io::Result<Option<File>> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Runs `keepwake` with these arguments and this time limit.
type Cli = Arc<dyn Fn(&[String], Option<Duration>) -> Result<(), String> + Send + Sync>;

/// How the app looks at the lid setting. Tests have their own.
#[derive(Clone, Copy)]
struct Lid {
    changed: fn() -> bool,
    /// Changed, and no guard is there to restore it.
    left_changed: fn() -> bool,
}

pub struct App {
    pub cli: Cli,
    lid: Lid,
    reader: Reader,
    pub session: Session,
    pub settings: Result<Settings, String>,
    pub busy: Option<Job>,
    pub lid_left: bool,
    desktop_lost: bool,
    /// Why the last session ended before its time.
    early_end: Option<EarlyEnd>,
    /// Why the last action failed, until the next action.
    pub error: Option<String>,
    /// The newest request when that action failed. Only a later one can show that the error is old news.
    failed_at: u64,
    /// The last answer came too late to show, and led to one more read.
    read_again: bool,
    /// The error that a window said it has drawn.
    seen: Option<String>,
    /// The PID of the session, or none, at the last read that knew it.
    known: Option<Option<u32>>,
    /// What the duration field needs.
    pub field_error: Option<String>,
}

/// The result of a job, delivered on the thread that ran it.
pub type Done = Box<dyn FnOnce(Result<(), String>) + Send>;

impl App {
    pub fn new() -> Self {
        Self::told(|| ())
    }

    /// `late` runs on another thread when the core answered later than `refresh` waits.
    /// Then `show_answer` has something new.
    pub fn told(late: impl Fn() + Send + 'static) -> Self {
        Self::with_reader(Reader::new(read_core, late))
    }

    fn with_reader(reader: Reader) -> Self {
        let mut app = Self {
            cli: Arc::new(|args, limit| launch::run(launch::programs()?.cli()?, args, limit)),
            lid: Lid {
                changed: platform::lid_changed,
                left_changed: platform::lid_left_changed,
            },
            reader,
            session: Ok(None),
            settings: load(),
            busy: None,
            lid_left: false,
            desktop_lost: false,
            early_end: None,
            error: None,
            failed_at: 0,
            read_again: false,
            seen: None,
            known: None,
            field_error: None,
        };
        app.refresh();
        app
    }

    /// Reads everything that the menu and the window show. It never waits long for the session.
    pub fn refresh(&mut self) {
        self.settings = load();
        let answer = self.reader.read();
        self.take(answer);
    }

    /// Takes in an answer that came late. If it is too old to show, it asks once more: the session does
    /// answer, and the next tick can be a minute away.
    pub fn show_answer(&mut self) {
        let answer = self.reader.latest();
        if answer.is_none() && !self.read_again {
            self.read_again = true;
            self.refresh();
        } else {
            self.take(answer);
        }
    }

    fn take(&mut self, answer: Option<Answer>) {
        // The guard that kept trying has restored the setting.
        if self.error.as_deref() == Some(model::LID_NOT_BACK) && !(self.lid.changed)() {
            self.error = None;
        }
        match answer {
            Some(Answer {
                request, reading, ..
            }) => {
                self.read_again = false;
                let is_news = request > self.failed_at;
                if let Ok(session) = &reading.session {
                    // The session answers again, so nobody has to end it by hand.
                    if is_news
                        && self.session.is_err()
                        && self.error.as_deref() == Some(model::STOP_FAILED)
                    {
                        self.error = None;
                    }
                    let pid = session.as_ref().map(|status| status.pid);
                    // A session that started or ended since the action makes its error old news.
                    let changed = self.known.replace(pid).is_some_and(|before| before != pid);
                    if is_news && changed {
                        self.error = None;
                    }
                }
                self.session = reading.session;
                self.early_end = reading.early_end;
                self.lid_left = reading.lid_left;
                self.desktop_lost = reading.desktop_lost;
            }
            // Old data must not pass as current. A lid warning stays until a read says otherwise.
            None => {
                self.session = Err(model::STATUS_UNKNOWN.into());
                self.early_end = None;
            }
        }
    }

    /// Whether the session that shows is from before the newest request.
    pub fn is_behind(&self) -> bool {
        self.session.is_ok() && self.reader.is_waiting()
    }

    /// The end of the running session, if it has one.
    pub fn session_end(&self) -> Option<u64> {
        model::running(&self.session).and_then(|status| status.end)
    }

    pub fn view(&self) -> View {
        let view = model::view(
            &self.session,
            &self.settings,
            self.busy,
            self.lid_left,
            self.early_end.as_ref(),
            self.error.as_deref(),
            clock::now(),
        );
        View {
            desktop_lost: view.running && self.desktop_lost,
            ..view
        }
    }

    /// Does what a menu item says. `done` is used by the items that start a job.
    pub fn menu(&mut self, action: Action, done: Done) -> Next {
        // A check item shows the new value after the click, so this sets the opposite of what was shown.
        let shown = self.view();
        match action {
            Action::Start(duration) => self.start(duration, done),
            Action::Stop => self.stop(done),
            Action::RestoreLid => self.restore(done),
            Action::ToggleDisplay => self.change(|s| s.display = !shown.display),
            Action::ToggleLid => self.change(|s| s.lid = !shown.lid),
            Action::Settings => return Next::OpenWindow,
            Action::Quit => return Next::Quit,
        }
        Next::Nothing
    }

    /// The window process ended. `clean` is false when it failed or never started.
    pub fn window_exited(&mut self, clean: bool) {
        if !clean {
            if self.error.is_none() {
                self.fail(Some(NO_WINDOW.into()));
            }
        } else if self.error == self.seen {
            self.error = None;
        }
        self.seen = None;
    }

    /// What a window says about its job and its errors.
    pub fn heard(&mut self, report: Report) {
        self.refresh();
        match report {
            // Something worked, or a newer failure follows: the old one no longer applies.
            Report::Changed => self.error = None,
            Report::Failed(message) => self.fail(Some(message)),
            Report::Seen(message) => self.seen = Some(message),
            Report::Closed => {}
        }
    }

    /// Starts a session with the text of a duration and the saved switches.
    pub fn start(&mut self, duration: &str, done: Done) {
        let view = self.view();
        if !view.can_start {
            return;
        }
        match model::start_from_text(duration, view.display, view.lid) {
            Err(message) => self.field_error = Some(message),
            Ok(args) => {
                // A lid start can wait for a password, so only a start without a lid has a limit.
                let limit = (!view.lid).then_some(launch::START_LIMIT);
                let cli = self.cli.clone();
                self.run(Job::Start, done, move || cli(&args, limit));
            }
        }
    }

    pub fn stop(&mut self, done: Done) {
        if self.view().can_stop {
            let (cli, lid) = (self.cli.clone(), self.lid);
            self.run(Job::Stop, done, move || {
                session::stop()
                    .map_err(|_| model::stop_problem(session_runs(), (lid.changed)()))?;
                // The guard of the session can have died before it restored the setting.
                restore_if(lid.left_changed, lid.changed, &cli)
            });
        }
    }

    /// Has `keepwake stop` restore a lid setting that an earlier session left changed.
    pub fn restore(&mut self, done: Done) {
        if self.view().can_restore {
            let (cli, lid) = (self.cli.clone(), self.lid);
            self.run(Job::Restore, done, move || {
                restore_if(lid.left_changed, lid.changed, &cli)
            });
        }
    }

    pub fn finish(&mut self, result: Result<(), String>) {
        self.busy = None;
        self.refresh();
        self.fail(result.err());
    }

    /// Refresh first: a read that shows what the failed job did must not clear its error.
    pub fn fail(&mut self, error: Option<String>) {
        self.error = error;
        self.failed_at = self.reader.asked();
        self.seen = None;
    }

    /// Changes one saved setting. It does nothing while a session runs.
    pub fn change(&mut self, edit: impl FnOnce(&mut Settings)) {
        if !self.view().can_switch {
            return;
        }
        self.save(edit);
    }

    /// Also used for the battery limit, which applies to the next session and can change at any time.
    pub fn save(&mut self, edit: impl FnOnce(&mut Settings)) {
        // Read again: the tray, the window and a hand edit all write this file.
        let saved = load().and_then(|mut settings| {
            edit(&mut settings);
            settings
                .save()
                .map(|()| settings)
                .map_err(|_| settings_problem())
        });
        match saved {
            Ok(settings) => {
                self.settings = Ok(settings);
                self.error = None;
            }
            Err(message) => self.fail(Some(message)),
        }
    }

    /// Runs off the UI thread: a lid start can wait for a password, and a stop waits for the exit.
    fn run(
        &mut self,
        job: Job,
        done: Done,
        work: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        self.busy = Some(job);
        self.error = None;
        self.field_error = None;
        thread::spawn(move || done(work()));
    }
}

/// Has `keepwake stop` restore the lid setting if a session left it changed.
fn restore_if(
    left_changed: impl Fn() -> bool,
    changed: impl Fn() -> bool,
    cli: &Cli,
) -> Result<(), String> {
    if !left_changed() {
        return Ok(());
    }
    // `keepwake stop` can also fail for another reason, so the setting itself decides.
    cli(&launch::stop_args(), None).or_else(|e| {
        if left_changed() {
            Err(e)
        } else if changed() {
            // The new guard could not restore it yet and keeps trying.
            Err(model::LID_NOT_BACK.into())
        } else {
            Ok(())
        }
    })
}

/// Whether a process holds the session lock. It needs no answer from the session.
pub fn session_runs() -> bool {
    platform::state_dir()
        .and_then(|dir| platform::lock_is_free(&dir))
        .is_ok_and(|free| !free)
}

/// Runs off the UI thread.
fn read_core() -> Reading {
    let session = session::status().map_err(|_| model::STATUS_UNKNOWN.into());
    let runs = model::running(&session).is_some();
    Reading {
        desktop_lost: cfg!(target_os = "linux") && runs && session::desktop_lost(),
        session,
        early_end: early_end(),
        lid_left: platform::lid_left_changed(),
    }
}

fn load() -> Result<Settings, String> {
    Settings::load().map_err(|_| settings_problem())
}

fn settings_problem() -> String {
    model::settings_problem(settings::bad_line())
}

/// A report that cannot be read says nothing: the status line has the session state to show.
fn early_end() -> Option<EarlyEnd> {
    session::last_early_end().ok().flatten()
}

/// Apps for the tests: their clock stands still, so a busy machine cannot make a read late.
#[cfg(all(test, unix))]
pub mod fake {
    use super::*;
    use crate::sync::fake::FakeCore;

    pub fn faked(core: &FakeCore) -> App {
        App::with_reader(core.reader(|| ()))
    }

    pub fn settle(app: &App) {
        app.reader.settle();
    }

    /// With the real core.
    pub fn quiet_app() -> App {
        App::with_reader(FakeCore::new().over(read_core, || ()))
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    #[cfg(unix)]
    use super::fake::{faked, quiet_app};
    use super::*;
    #[cfg(unix)]
    use crate::sync::{self, fake::FakeCore};
    #[cfg(unix)]
    use crate::test_home::in_temp_home;

    fn wait(app: &mut App, act: impl FnOnce(&mut App, Done)) {
        let (sender, receiver) = mpsc::channel();
        act(app, Box::new(move |result| sender.send(result).unwrap()));
        let result = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("the action started and finished");
        app.finish(result);
    }

    #[cfg(unix)]
    #[test]
    fn a_bad_settings_file_is_named_without_its_path() {
        if in_temp_home() {
            return;
        }
        Settings::default().save().unwrap();
        std::fs::write(settings::path().unwrap(), "display = true\nlid = maybe\n").unwrap();
        let mut app = quiet_app();
        let expected = "Check line 2 of the keepwake settings file.";
        assert_eq!(app.settings, Err(expected.into()));
        app.save(|s| s.lid_min_battery = 40);
        assert_eq!(app.error.as_deref(), Some(expected));
    }

    /// A done callback that only reports that it ran.
    #[cfg(unix)]
    fn counted(sender: &mpsc::Sender<()>) -> Done {
        let sender = sender.clone();
        Box::new(move |_| sender.send(()).unwrap())
    }

    #[cfg(unix)]
    /// How many jobs reported back. It ends when every callback ran or was dropped.
    fn runs(receiver: mpsc::Receiver<()>) -> usize {
        let mut count = 0;
        while receiver.recv_timeout(Duration::from_secs(30)).is_ok() {
            count += 1;
        }
        count
    }

    #[cfg(unix)]
    pub fn running_session() -> model::Session {
        Ok(Some(keepwake::protocol::Status {
            pid: 42,
            start: 1_000,
            end: Some(u64::from(u32::MAX)),
            mode: keepwake::protocol::Mode::For,
            display: false,
            lid: false,
        }))
    }

    #[cfg(unix)]
    #[test]
    fn each_menu_toggle_saves_its_own_setting() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        let (sender, _) = mpsc::channel();
        app.menu(Action::ToggleDisplay, counted(&sender));
        let saved = Settings::load().unwrap();
        assert_eq!((saved.display, saved.lid), (true, false));
        app.menu(Action::ToggleLid, counted(&sender));
        app.menu(Action::ToggleDisplay, counted(&sender));
        let saved = Settings::load().unwrap();
        assert_eq!((saved.display, saved.lid), (false, true));
        assert_eq!(
            app.menu(Action::Settings, counted(&sender)),
            Next::OpenWindow
        );
        assert_eq!(app.menu(Action::Quit, counted(&sender)), Next::Quit);
    }

    #[cfg(unix)]
    #[test]
    fn a_second_start_does_nothing_while_the_first_runs() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        let (sender, receiver) = mpsc::channel();
        app.start("1s", counted(&sender));
        app.start("1s", counted(&sender));
        drop(sender);
        assert_eq!(runs(receiver), 1);
    }

    #[test]
    fn a_lid_setting_that_a_stop_left_changed_is_restored() {
        let (sender, asked) = mpsc::channel();
        let answer = |result: Result<(), String>| -> Cli {
            let sender = sender.clone();
            Arc::new(move |args, _| {
                sender.send(args.to_vec()).unwrap();
                result.clone()
            })
        };
        let no = || Err("no".to_owned());
        assert_eq!(restore_if(|| false, || false, &answer(no())), Ok(()));
        assert!(asked.try_recv().is_err());
        assert_eq!(restore_if(|| true, || true, &answer(Ok(()))), Ok(()));
        assert_eq!(asked.try_recv(), Ok(launch::stop_args()));
        assert_eq!(restore_if(|| true, || true, &answer(no())), no());
        // The restore failed, and its guard keeps trying. Or something else restored the setting.
        for (changed, expected) in [(true, Err(model::LID_NOT_BACK.into())), (false, Ok(()))] {
            let looks = std::cell::Cell::new(0);
            let first_only = || looks.replace(looks.get() + 1) == 0;
            let result = restore_if(first_only, || changed, &answer(no()));
            assert_eq!(result, expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_also_restores_a_lid_setting_that_the_session_left_changed() {
        if in_temp_home() {
            return;
        }
        for (look, expected) in [
            ((|| false) as fn() -> bool, vec![]),
            (|| true, vec![launch::stop_args()]),
        ] {
            let core = FakeCore::new();
            core.set(|reading| reading.session = running_session());
            let mut app = faked(&core);
            app.lid = Lid {
                changed: look,
                left_changed: look,
            };
            let (sender, asked) = mpsc::channel();
            app.cli = Arc::new(move |args, _| {
                sender.send(args.to_vec()).unwrap();
                Ok(())
            });
            wait(&mut app, App::stop);
            assert_eq!(asked.try_iter().collect::<Vec<_>>(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_lid_setting_that_is_back_takes_its_error_away() {
        if in_temp_home() {
            return;
        }
        let mut app = faked(&FakeCore::new());
        for (error, stays) in [(model::LID_NOT_BACK, false), ("The start failed.", true)] {
            app.lid.changed = || true;
            app.finish(Err(error.into()));
            app.refresh();
            assert_eq!(app.error.as_deref(), Some(error));
            app.lid.changed = || false;
            app.refresh();
            assert_eq!(app.error.is_some(), stays, "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_and_restore_do_nothing_while_a_job_runs() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        app.session = running_session();
        app.busy = Some(Job::Start);
        app.lid_left = true;
        let (sender, receiver) = mpsc::channel();
        app.stop(counted(&sender));
        app.menu(Action::Stop, counted(&sender));
        app.restore(counted(&sender));
        drop(sender);
        assert_eq!(runs(receiver), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_job_error_shows_in_the_menu_until_a_window_showed_it() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        app.finish(Err("The start failed.".into()));
        assert_eq!(app.error.as_deref(), Some("The start failed."));
        assert_eq!(app.view().menu, "The start failed.");

        // The window could not start, or ended with an error.
        app.window_exited(false);
        assert_eq!(app.view().menu, "The start failed.");

        app.heard(Report::Seen("The start failed.".into()));
        app.window_exited(true);
        assert_eq!(app.error, None);

        app.window_exited(false);
        assert_eq!(app.view().menu, NO_WINDOW);
    }

    #[cfg(unix)]
    #[test]
    fn an_error_that_no_window_showed_stays_for_the_menu() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        app.finish(Err("The start failed.".into()));
        // The window that got the message was closing, and ended cleanly without drawing it.
        app.window_exited(true);
        assert_eq!(app.view().menu, "The start failed.");
        // It drew an older message, not this one.
        app.heard(Report::Seen("An older error.".into()));
        app.window_exited(true);
        assert_eq!(app.view().menu, "The start failed.");
    }

    #[cfg(unix)]
    #[test]
    fn a_new_failure_with_the_text_of_a_seen_one_stays_for_the_menu() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        app.finish(Err("The start failed.".into()));
        app.heard(Report::Seen("The start failed.".into()));
        app.finish(Err("The start failed.".into()));
        app.window_exited(true);
        assert_eq!(app.view().menu, "The start failed.");
    }

    #[cfg(unix)]
    #[test]
    fn a_success_in_the_window_clears_the_old_error_and_a_later_failure_stays() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        app.finish(Err("The menu start failed.".into()));
        app.heard(Report::Changed);
        assert_eq!(app.error, None);
        app.heard(Report::Failed("The window start failed.".into()));
        assert_eq!(app.view().menu, "The window start failed.");
    }

    #[cfg(unix)]
    #[test]
    fn an_error_that_no_longer_applies_goes_with_the_next_read() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut app = faked(&core);
        app.finish(Err("The start failed.".into()));
        app.refresh();
        assert_eq!(app.error.as_deref(), Some("The start failed."));

        // Someone started a session: the failed start is old news.
        core.set(|reading| reading.session = running_session());
        app.refresh();
        assert_eq!(app.error, None);

        app.finish(Err("The stop failed.".into()));
        app.refresh();
        assert_eq!(app.error.as_deref(), Some("The stop failed."));
        core.set(|reading| reading.session = Ok(None));
        app.refresh();
        assert_eq!(app.error, None);
    }

    #[cfg(unix)]
    #[test]
    fn only_a_start_without_a_lid_has_a_time_limit() {
        if in_temp_home() {
            return;
        }
        for (lid, limit) in [(false, Some(launch::START_LIMIT)), (true, None)] {
            Settings {
                lid,
                ..Settings::default()
            }
            .save()
            .unwrap();
            let mut app = quiet_app();
            let (sender, receiver) = mpsc::channel();
            app.cli = Arc::new(move |args, limit| {
                sender.send((args.to_vec(), limit)).unwrap();
                Ok(())
            });
            wait(&mut app, |app, done| app.start("1h", done));
            let (args, given) = receiver.recv().unwrap();
            assert_eq!(args.contains(&"--lid".to_string()), lid);
            assert_eq!(given, limit);
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_one_holder_of_a_name_at_a_time() {
        if in_temp_home() {
            return;
        }
        let first = only_one("test.lock").unwrap();
        assert!(first.is_some());
        assert!(only_one("test.lock").unwrap().is_none());
        drop(first);
        assert!(only_one("test.lock").unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_refresh_shows_what_others_changed() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut app = faked(&core);
        assert!(app.view().can_start);

        // `keepwake start` in a terminal.
        core.set(|reading| reading.session = running_session());
        app.refresh();
        let view = app.view();
        assert!(view.running && view.can_stop && !view.can_start && !view.can_switch);
        assert!(view.ends.is_some() && view.menu.contains("left, ends "));

        // The session ends by itself, early, and the lid setting stays changed.
        core.set(|reading| {
            reading.session = Ok(None);
            reading.early_end = Some(EarlyEnd {
                at: 5_000,
                cause: keepwake::early_end::Cause::Battery(9),
            });
            reading.lid_left = true;
        });
        // A settings file that was edited by hand.
        Settings {
            display: true,
            lid: true,
            lid_min_battery: 33,
        }
        .save()
        .unwrap();
        app.refresh();
        let view = app.view();
        assert!(!view.running && view.can_start && view.lid_left && view.can_restore);
        assert!(view.display && view.lid);
        assert_eq!(view.menu, "Ended early: battery at 9%");
        assert_eq!(app.settings.as_ref().unwrap().lid_min_battery, 33);
    }

    #[cfg(unix)]
    #[test]
    fn a_session_that_does_not_answer_shows_as_not_known_until_it_does() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.session = running_session());
        let mut app = faked(&core);
        assert!(app.view().running);

        core.hang();
        core.pass(sync::SYNC);
        app.refresh();
        assert!(app.view().running && app.is_behind());
        core.pass(sync::SYNC);
        app.refresh();
        let view = app.view();
        assert_eq!(view.menu, model::STATUS_UNKNOWN);
        assert_eq!(view.status, model::STATUS_UNKNOWN);
        assert!(!view.running && !view.can_start && !view.can_stop && view.ends.is_none());
        assert!(!app.is_behind(), "nothing old shows");

        core.resume();
        app.reader.settle();
        app.refresh();
        assert!(app.view().running);
    }

    #[cfg(unix)]
    #[test]
    fn a_job_error_outlives_the_change_that_its_own_job_made() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut app = faked(&core);
        core.set(|reading| reading.session = running_session());
        app.finish(Err("The start failed.".into()));
        app.refresh();
        assert_eq!(app.error.as_deref(), Some("The start failed."));

        // The same with an answer that comes after the error.
        core.hang();
        core.set(|reading| reading.session = Ok(None));
        app.finish(Err("The stop failed.".into()));
        core.resume();
        app.reader.settle();
        app.show_answer();
        assert!(app.view().can_start);
        assert_eq!(app.error.as_deref(), Some("The stop failed."));
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_session_keeps_its_error_until_it_answers() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.session = running_session());
        let mut app = faked(&core);
        core.set(|reading| reading.session = Err(model::STATUS_UNKNOWN.into()));
        app.finish(Err(model::STOP_FAILED.into()));
        app.refresh();
        core.pass(sync::SYNC * 2);
        core.hang();
        app.refresh();
        assert_eq!(app.error.as_deref(), Some(model::STOP_FAILED));

        core.set(|reading| reading.session = running_session());
        core.resume();
        app.reader.settle();
        app.refresh();
        assert_eq!(app.error, None);
        assert!(app.view().can_stop);
    }

    #[cfg(unix)]
    #[test]
    fn the_answer_to_the_stop_itself_does_not_clear_the_stuck_error() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.session = running_session());
        let mut app = faked(&core);
        // The session ignores the stop, and answers late.
        core.pass(sync::SYNC * 2);
        core.hang();
        app.finish(Err(model::STOP_FAILED.into()));
        assert_eq!(app.view().status, model::STATUS_UNKNOWN);
        core.resume();
        app.reader.settle();
        app.show_answer();
        assert!(app.view().running);
        assert_eq!(app.error.as_deref(), Some(model::STOP_FAILED));
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_that_is_too_old_leads_to_one_more_read() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        core.set(|reading| reading.session = running_session());
        let mut app = faked(&core);
        let slow_read = |app: &mut App, act: fn(&mut App)| {
            core.hang();
            act(app);
            core.pass(sync::SYNC * 2);
            core.resume();
            app.reader.settle();
        };
        slow_read(&mut app, App::refresh);
        app.show_answer();
        assert!(app.view().running, "the session is healthy");

        // A session that is always slow gets one more read, not an endless row of them.
        core.pass(sync::SYNC * 2);
        slow_read(&mut app, App::refresh);
        let calls = core.calls();
        slow_read(&mut app, App::show_answer);
        assert_eq!(core.calls(), calls + 1);
        app.show_answer();
        assert_eq!(core.calls(), calls + 1);
        assert!(!app.view().running);
    }

    #[cfg(unix)]
    #[test]
    fn a_save_keeps_what_another_writer_changed() {
        if in_temp_home() {
            return;
        }
        let mut app = quiet_app();
        // The tray or a hand edit writes after this process last read the file.
        Settings {
            display: true,
            ..Settings::default()
        }
        .save()
        .unwrap();
        app.save(|s| s.lid_min_battery = 40);
        let saved = Settings::load().unwrap();
        assert_eq!((saved.display, saved.lid_min_battery), (true, 40));
    }

    #[cfg(unix)]
    #[test]
    fn a_held_lock_without_a_number_is_a_session() {
        if in_temp_home() {
            return;
        }
        assert!(!session_runs());
        let dir = platform::state_dir().unwrap();
        let _lock = platform::lock(&dir).unwrap().unwrap();
        assert!(session_runs());
        std::fs::write(dir.join("lock"), "").unwrap();
        assert!(session_runs());
    }

    #[test]
    #[ignore = "real run: put `keepwake` beside the test binary and set HOME to an empty folder"]
    fn real_start_status_and_stop() {
        let mut app = App::new();
        assert_eq!(
            app.session,
            Ok(None),
            "a session already runs, so leave it alone"
        );

        app.change(|settings| settings.display = true);
        assert_eq!(app.error, None);
        assert!(Settings::load().expect("saved settings").display);
        wait(&mut app, |app, done| app.start("2m", done));
        assert_eq!(app.error, None);
        let view = app.view();
        println!("after start: {view:?}");
        assert!(view.running && view.can_stop && !view.can_start);
        let status = model::running(&app.session).expect("status").clone();
        println!("session: {status:?}");
        assert!(status.display && !status.lid);
        print_assertions(status.pid);

        wait(&mut app, App::stop);
        assert_eq!(app.error, None);
        let view = app.view();
        println!("after stop: {view:?}");
        assert!(!view.running && view.can_start);
        print_assertions(status.pid);
    }

    fn print_assertions(pid: u32) {
        if cfg!(target_os = "macos") {
            let output = std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "assertions"])
                .output()
                .expect("pmset reads the assertions");
            let needle = format!("pid {pid}(");
            let text = String::from_utf8_lossy(&output.stdout);
            let mine: Vec<&str> = text.lines().filter(|l| l.contains(&needle)).collect();
            println!("assertions of pid {pid}: {mine:#?}");
        }
    }
}
