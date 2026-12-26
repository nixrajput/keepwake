//! The tray process: one event loop for the menu, the slow status refresh and the window process.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Instant;

#[cfg(not(target_os = "linux"))]
use tray_icon::{TrayIconEvent, menu::MenuEvent};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

use keepwake::clock;

use crate::app::{App, Done, NO_WINDOW, Next};
use crate::launch;
#[cfg(target_os = "macos")]
use crate::menu_macos as menu_events;
#[cfg(windows)]
use crate::menu_windows as menu_events;
use crate::model::Action;
use crate::sync;
#[cfg(not(target_os = "linux"))]
use crate::tray::{self, Tray};
#[cfg(target_os = "linux")]
use crate::tray_linux::Tray;
use crate::watch;
use crate::window::{self, Report};

const NO_LOOP: &str = "keepwake could not start the tray. Check that you are in a desktop session.";

enum Signal {
    Menu(Action),
    /// Something changed, or the person looks at the menu.
    Refresh,
    /// The menu opened, and has read the session already.
    #[cfg(any(target_os = "linux", all(test, unix)))]
    Opened,
    /// The session answered after the menu stopped waiting for it.
    Answered,
    Done(Result<(), String>),
    /// A line from the window with this number.
    Window(u32, Report),
    /// That window process ended, cleanly or not.
    WindowExited(u32, bool),
}

/// A window process, by its number and the pipe that keeps it alive.
type WindowPipe = (u32, ChildStdin);

/// What the menu shows, shared with the system's menu events, which arrive outside winit.
struct Panel {
    /// On Linux the menu reads it from the D-Bus thread, which holds the tray meanwhile. So nobody may
    /// hold this lock and wait for the tray.
    app: Arc<Mutex<App>>,
    tray: Option<Tray>,
    /// The menu stays current while it is closed.
    linux: bool,
    next_tick: Instant,
    /// When the menu opened last.
    #[cfg(any(target_os = "linux", all(test, unix)))]
    opened: Option<Instant>,
    clock: Box<dyn Fn() -> Instant>,
    /// Follows the files, or waits for a tick to try again.
    watch: Option<thread::Thread>,
}

fn lock(app: &Mutex<App>) -> MutexGuard<'_, App> {
    app.lock().expect("no holder of this lock panics")
}

impl Panel {
    fn new(app: App) -> Self {
        Self {
            app: Arc::new(Mutex::new(app)),
            tray: None,
            linux: cfg!(target_os = "linux"),
            next_tick: Instant::now(),
            #[cfg(any(target_os = "linux", all(test, unix)))]
            opened: None,
            clock: Box::new(Instant::now),
            watch: None,
        }
    }

    fn app(&self) -> MutexGuard<'_, App> {
        lock(&self.app)
    }

    fn render(&mut self) {
        if let Some(tray) = &mut self.tray {
            tray.show(|| lock(&self.app).view());
        }
    }

    fn sync(&mut self) {
        self.app().refresh();
        self.render();
    }

    fn sleep(&self) -> Instant {
        let now = (self.clock)();
        let app = self.app();
        let behind = app.is_behind();
        #[cfg(any(target_os = "linux", all(test, unix)))]
        if let Some(wake) = self
            .opened
            .and_then(|opened| sync::open_wake(now.saturating_duration_since(opened), behind))
        {
            return now + wake;
        }
        now + sync::next_wake(self.linux, app.session_end(), clock::now(), behind)
    }

    fn tick(&mut self) {
        if (self.clock)() >= self.next_tick {
            self.sync();
            self.next_tick = self.sleep();
            if let Some(watch) = &self.watch {
                watch.unpark();
            }
        }
    }

    /// The signals that need no window and no event loop.
    fn hear(&mut self, signal: Signal) {
        match signal {
            Signal::Refresh => self.app().refresh(),
            Signal::Answered => self.app().show_answer(),
            #[cfg(any(target_os = "linux", all(test, unix)))]
            Signal::Opened => self.opened = Some((self.clock)()),
            _ => {}
        }
    }

    /// Shows what an event changed. A new session can change what the menu shows sooner.
    fn changed(&mut self) {
        self.render();
        self.next_tick = self.next_tick.min(self.sleep());
    }
}

/// Reads when the menu opens, and again while it stays open.
#[cfg(not(target_os = "linux"))]
fn follow_menu(panel: &Rc<RefCell<Panel>>) {
    let panel = panel.clone();
    menu_events::install(move || {
        if let Ok(mut panel) = panel.try_borrow_mut() {
            panel.sync();
        }
    });
}

struct Shell {
    panel: Rc<RefCell<Panel>>,
    /// The program that opens the window.
    program: fn() -> Result<PathBuf, String>,
    window: Option<WindowPipe>,
    /// Windows that the person closed while their job still ran.
    closing: Vec<WindowPipe>,
    spawned: u32,
    tell: Tell,
    /// The tray ends after this event.
    ends: bool,
    failure: Option<String>,
}

/// Sends a signal to the event loop, from any thread.
type Tell = Arc<dyn Fn(Signal) + Send + Sync>;

pub fn run() -> Result<(), String> {
    let mut builder = EventLoop::<Signal>::with_user_event();
    // No Dock icon: the tray is the whole app.
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
    }
    let event_loop = builder.build().map_err(|_| NO_LOOP.to_string())?;

    #[cfg(not(target_os = "linux"))]
    hear_tray(&event_loop);
    let proxy = event_loop.create_proxy();
    let app = App::told(move || {
        let _ = proxy.send_event(Signal::Answered);
    });
    let proxy = event_loop.create_proxy();
    let tell = Arc::new(move |signal| drop(proxy.send_event(signal)));
    let mut shell = Shell::new(app, tell);
    let proxy = event_loop.create_proxy();
    let watch = watch::start(move || {
        let _ = proxy.send_event(Signal::Refresh);
    });
    shell.panel.borrow_mut().watch = Some(watch);
    event_loop
        .run_app(&mut shell)
        .map_err(|_| NO_LOOP.to_string())?;
    shell.failure.map_or(Ok(()), Err)
}

#[cfg(not(target_os = "linux"))]
fn hear_tray(event_loop: &EventLoop<Signal>) {
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some(action) = tray::action(&event.id) {
            let _ = proxy.send_event(Signal::Menu(action));
        }
    })));
    let proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event| {
        // Windows calls this on the main thread, right before it opens the menu.
        #[cfg(windows)]
        if matches!(event, TrayIconEvent::Click { .. }) {
            menu_events::opened();
        }
        if matches!(
            event,
            // Pointer moves arrive all the time. Entering or clicking means that the menu may open.
            TrayIconEvent::Enter { .. } | TrayIconEvent::Click { .. }
        ) {
            let _ = proxy.send_event(Signal::Refresh);
        }
    }));
}

impl Shell {
    fn new(app: App, tell: Tell) -> Self {
        Self {
            panel: Rc::new(RefCell::new(Panel::new(app))),
            program: || launch::programs()?.tray().map(Into::into),
            window: None,
            closing: Vec::new(),
            spawned: 0,
            tell,
            ends: false,
            failure: None,
        }
    }

    fn start(&mut self) {
        match self.new_tray() {
            Ok(tray) => {
                #[cfg(windows)]
                {
                    let tell = self.tell.clone();
                    tray.follow_colours(move || tell(Signal::Refresh));
                }
                self.panel.borrow_mut().tray = Some(tray);
                #[cfg(not(target_os = "linux"))]
                follow_menu(&self.panel);
            }
            #[cfg(target_os = "linux")]
            Err(_) => {
                // Nothing shows a tray icon here, so the window is the whole app.
                self.open_window(None);
                if self.window.is_none() {
                    self.failure = self.panel.borrow().app().error.take();
                    self.ends = true;
                }
            }
            #[cfg(not(target_os = "linux"))]
            Err(message) => {
                self.failure = Some(message);
                self.ends = true;
            }
        }
        self.panel.borrow_mut().render();
    }

    #[cfg(not(target_os = "linux"))]
    fn new_tray(&self) -> Result<Tray, String> {
        Tray::new()
    }

    #[cfg(target_os = "linux")]
    fn new_tray(&self) -> Result<Tray, ksni::Error> {
        let panel = self.panel.borrow();
        let view = panel.app().view();
        let (app, opened, menu) = (panel.app.clone(), self.tell.clone(), self.tell.clone());
        let look = move || {
            opened(Signal::Opened);
            let mut app = lock(&app);
            app.refresh();
            app.view()
        };
        Tray::new(view, look, move |action| menu(Signal::Menu(action)))
    }

    fn done(&self) -> Done {
        let tell = self.tell.clone();
        Box::new(move |result| tell(Signal::Done(result)))
    }

    fn act(&mut self, action: Action) {
        let done = self.done();
        let next = self.panel.borrow().app().menu(action, done);
        match next {
            Next::Nothing => {}
            Next::OpenWindow => self.open_window(None),
            Next::Quit => self.ends = true,
        }
    }

    /// A menu has little room for an error, so the window opens and shows it. The error stays
    /// until that window closes, and the menu's status line has it too.
    fn report(&mut self) {
        let error = self.panel.borrow().app().error.clone();
        if let Some(message) = error {
            self.open_window(Some(message));
        }
    }

    /// Opens the window in its own process, so that closing it gives all of its memory back.
    fn open_window(&mut self, error: Option<String>) {
        if self.window.is_none() {
            match self.spawn_window() {
                Ok(window) => self.window = Some(window),
                Err(message) => {
                    let panel = self.panel.borrow();
                    let mut app = panel.app();
                    // The error of a job says more than that no window can show it.
                    if error.is_none() {
                        app.fail(Some(message));
                    }
                    return app.window_exited(false);
                }
            }
        }
        let command = error.map_or(window::Command::Focus, window::Command::Error);
        if let Some((_, stdin)) = &mut self.window {
            // A write fails only while the window closes, and then there is nothing to focus.
            let _ = stdin.write_all(command.line().as_bytes());
        }
    }

    fn spawn_window(&mut self) -> Result<WindowPipe, String> {
        let mut child = Command::new((self.program)()?)
            .arg(window::ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| NO_WINDOW)?;
        let stdin = child.stdin.take().ok_or(NO_WINDOW)?;
        let stdout = child.stdout.take().ok_or(NO_WINDOW)?;
        self.spawned += 1;
        let (number, tell) = (self.spawned, self.tell.clone());
        thread::spawn(move || {
            // One line per report. End of file means that the process ends.
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(report) = Report::parse(&line) {
                    tell(Signal::Window(number, report));
                }
            }
            let clean = child.wait().is_ok_and(|status| status.success());
            tell(Signal::WindowExited(number, clean));
        });
        Ok((number, stdin))
    }

    fn window_report(&mut self, number: u32, report: Report) {
        if report == Report::Closed
            && let Some(pipe) = self.window.take_if(|(open, _)| *open == number)
        {
            self.closing.push(pipe);
        }
        self.panel.borrow().app().heard(report);
    }

    fn window_exited(&mut self, number: u32, clean: bool) {
        self.closing.retain(|(closing, _)| *closing != number);
        self.window.take_if(|(open, _)| *open == number);
        let panel = self.panel.borrow();
        // The read comes first: what the window leaves behind must not be cleared by it.
        panel.app().refresh();
        panel.app().window_exited(clean);
        if panel.tray.is_none() && self.window.is_none() && self.closing.is_empty() {
            self.failure = panel.app().error.take();
            self.ends = true;
        }
    }

    fn handle(&mut self, signal: Signal) {
        match signal {
            Signal::Menu(action) => {
                self.act(action);
                if !self.ends {
                    self.report();
                }
            }
            Signal::Done(result) => {
                self.panel.borrow().app().finish(result);
                self.report();
            }
            Signal::Window(number, report) => self.window_report(number, report),
            Signal::WindowExited(number, clean) => self.window_exited(number, clean),
            signal => self.panel.borrow_mut().hear(signal),
        }
        self.panel.borrow_mut().changed();
    }
}

impl ApplicationHandler<Signal> for Shell {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init {
            self.start();
            if self.ends {
                event_loop.exit();
            }
        }
    }

    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, signal: Signal) {
        self.handle(signal);
        if self.ends {
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let mut panel = self.panel.borrow_mut();
        panel.tick();
        event_loop.set_control_flow(ControlFlow::WaitUntil(panel.next_tick));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::app::fake::{faked, settle};
    use crate::app::tests::running_session;
    use crate::sync::fake::FakeCore;
    use crate::test_home::in_temp_home;

    const PATIENCE: Duration = Duration::from_secs(30);

    fn sleeps_at_most(panel: &Panel, time: Duration) -> bool {
        panel.next_tick <= Instant::now() + time
    }

    #[test]
    fn an_event_brings_the_next_wake_forward() {
        if in_temp_home() {
            return;
        }
        const SOON: Duration = Duration::from_secs(31);
        let core = FakeCore::new();
        let mut panel = Panel::new(faked(&core));
        panel.linux = true;
        panel.tick();
        assert!(!sleeps_at_most(&panel, SOON));

        // A session starts, and in 30 s it has a minute less.
        core.set(|reading| {
            reading.session = running_session();
            if let Ok(Some(status)) = &mut reading.session {
                status.end = Some(clock::now() + 90);
            }
        });
        panel.app().refresh();
        panel.changed();
        assert!(sleeps_at_most(&panel, SOON));
        // A later event does not put the wake off.
        core.set(|reading| reading.session = Ok(None));
        panel.app().refresh();
        panel.changed();
        assert!(sleeps_at_most(&panel, SOON));
    }

    #[test]
    fn a_reading_from_before_an_event_does_not_stay_in_a_closed_menu() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut panel = Panel::new(faked(&core));
        panel.linux = true;
        panel.tick();
        core.hang();
        panel.app().refresh();
        panel.changed();
        assert!(panel.app().is_behind());
        assert!(sleeps_at_most(&panel, sync::SYNC * 2));

        // A hung session then costs no more wakes than an idle tray.
        core.pass(sync::SYNC * 2);
        panel.next_tick = Instant::now();
        panel.tick();
        assert!(!sleeps_at_most(&panel, sync::SYNC * 2));
        core.resume();
    }

    #[test]
    fn a_late_answer_shows_without_a_new_read() {
        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let mut panel = Panel::new(faked(&core));
        core.hang();
        core.set(|reading| reading.session = running_session());
        panel.hear(Signal::Refresh);
        assert!(!panel.app().view().running);
        core.resume();
        settle(&panel.app());
        let calls = core.calls();
        panel.hear(Signal::Answered);
        assert!(panel.app().view().running);
        assert_eq!(core.calls(), calls);
    }

    #[test]
    fn an_opened_menu_reads_often_then_slower_then_as_a_closed_one() {
        if in_temp_home() {
            return;
        }
        const SECOND: Duration = Duration::from_secs(1);
        let core = FakeCore::new();
        let mut panel = Panel::new(faked(&core));
        panel.linux = true;
        let time = core.clone();
        panel.clock = Box::new(move || time.instant());
        panel.next_tick = core.instant();
        panel.tick();
        assert_eq!(panel.next_tick, core.instant() + 60 * SECOND);

        panel.hear(Signal::Opened);
        panel.changed();
        let opened = core.instant();
        let calls = core.calls();
        let mut reads = Vec::new();
        while core.instant() < opened + 15 * 60 * SECOND {
            let sleep = panel.next_tick - core.instant();
            reads.push((core.instant() - opened, sleep));
            core.pass(sleep);
            panel.tick();
        }
        assert_eq!(core.calls() - calls, reads.len() as u32);
        for (at, sleep) in reads {
            let expected = match at {
                at if at < 60 * SECOND => sync::SYNC,
                at if at < 11 * 60 * SECOND => sync::SLOW_SYNC,
                _ => 60 * SECOND,
            };
            assert_eq!(sleep, expected, "{at:?} after the menu opened");
        }

        // The next open starts again.
        panel.hear(Signal::Opened);
        panel.changed();
        assert_eq!(panel.next_tick, core.instant() + sync::SYNC);
    }

    #[test]
    fn an_open_menu_shows_nothing_older_than_two_seconds() {
        if in_temp_home() {
            return;
        }
        const MAX_AGE: Duration = Duration::from_secs(2);
        const STEP: Duration = Duration::from_millis(250);
        // Around the change of the pace, and long after it.
        for hangs_from in [59, 300].map(Duration::from_secs) {
            for step in 0..8 {
                let core = FakeCore::new();
                core.set(|reading| reading.session = running_session());
                let mut panel = Panel::new(faked(&core));
                panel.linux = true;
                let time = core.clone();
                panel.clock = Box::new(move || time.instant());
                panel.hear(Signal::Opened);
                panel.next_tick = core.instant();
                let end = core.instant() + hangs_from + step * STEP;
                let mut answered = core.instant();
                while core.instant() < end {
                    answered = core.instant();
                    panel.tick();
                    core.pass((panel.next_tick - core.instant()).min(end - core.instant()));
                }
                // Every second time, an event reads right before the session hangs.
                if step % 2 == 0 {
                    answered = core.instant();
                    panel.hear(Signal::Refresh);
                    panel.changed();
                }
                core.hang();
                while panel.app().view().running {
                    core.pass(panel.next_tick - core.instant());
                    panel.tick();
                }
                let age = core.instant() - answered;
                assert!(age < MAX_AGE, "{age:?}, {hangs_from:?} and {step} steps");
                core.resume();
            }
        }
        // The answer and the wait at the next read can each take this long.
        assert!(sync::WAIT + sync::SLOW_SYNC + sync::WAIT < MAX_AGE);
    }

    #[test]
    fn each_tick_lets_a_failed_file_watch_try_again() {
        if in_temp_home() {
            return;
        }
        let mut panel = Panel::new(faked(&FakeCore::new()));
        let (sender, tries) = mpsc::channel();
        panel.watch = Some(watch::follow(
            move || {
                let _ = sender.send(());
                Err(std::io::ErrorKind::PermissionDenied.into())
            },
            || (),
        ));
        for _ in 0..3 {
            tries.recv_timeout(PATIENCE).expect("a try");
            panel.next_tick = Instant::now();
            panel.tick();
        }
    }

    /// A shell whose window is this script. HOME is the folder of the test.
    fn with_window(script: &str) -> (Shell, mpsc::Receiver<Signal>) {
        use std::os::unix::fs::PermissionsExt;

        // The same first use of libnotify as in the tests of `launch`.
        keepwake::platform::local_time(0);
        let file = stand_in().unwrap();
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (sender, signals) = mpsc::channel();
        let sender = Mutex::new(sender);
        let tell = Arc::new(move |signal| drop(sender.lock().unwrap().send(signal)));
        let mut shell = Shell::new(faked(&FakeCore::new()), tell);
        shell.program = stand_in;
        (shell, signals)
    }

    fn stand_in() -> Result<PathBuf, String> {
        Ok(std::env::home_dir().unwrap().join("window"))
    }

    #[test]
    fn a_failed_menu_job_opens_a_window_that_gets_the_error() {
        if in_temp_home() {
            return;
        }
        let (mut shell, signals) = with_window("echo $1 > \"$0.told\"; exec cat >> \"$0.told\"");
        shell.handle(Signal::Done(Err("It failed.".into())));
        assert_eq!(shell.window.take().expect("a window").0, 1);
        let ended = signals.recv_timeout(PATIENCE).unwrap();
        assert!(matches!(ended, Signal::WindowExited(1, true)));
        let told = std::fs::read_to_string(stand_in().unwrap().with_extension("told"));
        assert_eq!(told.unwrap(), "--settings\nerror It failed.\n");
    }

    #[test]
    fn a_window_that_closes_during_its_job_lives_until_the_job_ends() {
        if in_temp_home() {
            return;
        }
        // It ends when its pipe closes, as the real window does.
        let (mut shell, signals) = with_window("echo closed; exec cat > /dev/null");
        shell.handle(Signal::Menu(Action::Settings));
        let closed = signals.recv_timeout(PATIENCE).unwrap();
        assert!(matches!(closed, Signal::Window(1, Report::Closed)));
        shell.handle(closed);
        assert!(shell.window.is_none(), "the next click opens a new window");
        assert!(signals.recv_timeout(Duration::from_millis(500)).is_err());

        shell.handle(Signal::Window(1, Report::Failed("It failed.".into())));
        assert_eq!(
            shell.panel.borrow().app().error.as_deref(),
            Some("It failed.")
        );
        shell.closing.clear();
        let ended = signals.recv_timeout(PATIENCE).unwrap();
        assert!(matches!(ended, Signal::WindowExited(1, true)));
    }

    #[test]
    fn a_window_that_cannot_open_tells_why_in_the_menu() {
        if in_temp_home() {
            return;
        }
        let (mut shell, _signals) = with_window("");
        shell.program = || Err("The reason.".into());
        let menu = |shell: &Shell| shell.panel.borrow().app().view().menu;
        shell.handle(Signal::Done(Err("It failed.".into())));
        assert_eq!(menu(&shell), "It failed.");
        shell.handle(Signal::Menu(Action::Settings));
        assert!(shell.window.is_none());
        assert_eq!(menu(&shell), "The reason.");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_menu_reads_when_it_opens_and_only_while_it_is_open() {
        use crate::menu_macos::fake;

        if in_temp_home() {
            return;
        }
        let core = FakeCore::new();
        let panel = Rc::new(RefCell::new(Panel::new(faked(&core))));
        follow_menu(&panel);
        assert!(!fake::run_loop_has_timer());

        core.set(|reading| reading.session = running_session());
        fake::open_menu();
        assert!(panel.borrow().app().view().running);

        core.set(|reading| reading.session = Ok(None));
        while panel.borrow().app().view().running {
            assert!(
                fake::run_loop_has_timer(),
                "a timer runs while the menu is open"
            );
        }

        fake::close_menu();
        let calls = core.calls();
        assert!(!fake::run_loop_has_timer(), "the timer ends with the menu");
        assert_eq!(core.calls(), calls);

        // The computer slept, and the session started before that.
        core.set(|reading| reading.session = running_session());
        fake::wake_up();
        assert!(panel.borrow().app().view().running);
    }
}
