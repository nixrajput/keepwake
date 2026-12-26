use std::future::poll_fn;
use std::os::fd::OwnedFd;
use std::pin::{Pin, pin};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::Poll;
use std::thread;
use std::time::{Duration, Instant};

use zbus::connection::Builder;
// zbus hides this path. If an update removes it, depend on futures-core instead.
use zbus::export::futures_core::Stream;
use zbus::{Connection, Error, Message, MessageStream, Structure, block_on, fdo};

use super::{APP, ignore_stop_signals};

const REASON: &str = "Keeping the computer awake until the session ends";
/// The most time for a lid lock, and for a sleep block, connection included. The first request after a
/// boot also starts polkit, which can take seconds. Keep it below `READY_TIMEOUT` in `session.rs`, so that
/// a background session can still report the real error.
pub(super) const ANSWER_LIMIT: Duration = Duration::from_secs(5);
/// When a background session asked for its lid lock. Its sleep block then shares the time limit, because
/// both must fit into the time that the session has to get ready.
pub(super) static FIRST_REQUEST: OnceLock<Instant> = OnceLock::new();
const TIMING: Timing = Timing {
    limit: ANSWER_LIMIT,
    settle: Duration::from_secs(2),
    retry: Duration::from_secs(60),
};
/// KDE keeps the screen on for an idle lock, so only a session with the display takes one.
const SLEEP: &str = "sleep";
const SLEEP_AND_IDLE: &str = "sleep:idle";

struct Timing {
    /// The most time for one request to the desktop.
    limit: Duration,
    /// The wait after a service started, stopped or restarted. One that restarts is often back by then.
    settle: Duration,
    /// The wait before the next try if there is no bus to tell about a service, or if the try failed.
    retry: Duration,
}

struct Service {
    name: &'static str,
    path: &'static str,
    interface: &'static str,
}

const LOGIND: Service = Service {
    name: "org.freedesktop.login1",
    path: "/org/freedesktop/login1",
    interface: "org.freedesktop.login1.Manager",
};
const BUS: Service = Service {
    name: "org.freedesktop.DBus",
    path: "/org/freedesktop/DBus",
    interface: "org.freedesktop.DBus",
};
/// GNOME, Cinnamon and MATE.
const SESSION_MANAGER: Service = Service {
    name: "org.gnome.SessionManager",
    path: "/org/gnome/SessionManager",
    interface: "org.gnome.SessionManager",
};
/// KDE and Xfce. It stops sleep only.
const POWER_MANAGEMENT: Service = Service {
    name: "org.freedesktop.PowerManagement",
    path: "/org/freedesktop/PowerManagement/Inhibit",
    interface: "org.freedesktop.PowerManagement.Inhibit",
};
/// KDE, Xfce and others. It stops the screen from turning off.
const SCREEN_SAVER: Service = Service {
    name: "org.freedesktop.ScreenSaver",
    path: "/org/freedesktop/ScreenSaver",
    interface: "org.freedesktop.ScreenSaver",
};

const SESSION_SUSPEND: u32 = 4;
const SESSION_IDLE: u32 = 8;
const NO_WINDOW: u32 = 0;

async fn call(
    bus: &Connection,
    to: &Service,
    method: &str,
    arguments: impl Into<Structure<'_>>,
) -> zbus::Result<Message> {
    bus.call_method(
        Some(to.name),
        to.path,
        Some(to.interface),
        method,
        &arguments.into(),
    )
    .await
}

async fn is_running(bus: &Connection, service: &Service) -> zbus::Result<bool> {
    call(bus, &BUS, "NameHasOwner", (service.name,))
        .await?
        .body()
        .deserialize()
}

/// zbus has no time limit for the setup of a connection. Work that is too late is dropped here, which
/// closes its connection. Call this directly in `block_on`, because it wakes only its first caller.
async fn within<T>(
    limit: Duration,
    who: &str,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let start = Instant::now();
    let mut work = pin!(work);
    let mut alarm = None;
    poll_fn(|context| {
        if let Poll::Ready(result) = work.as_mut().poll(context) {
            return Poll::Ready(result);
        }
        if start.elapsed() >= limit {
            return Poll::Ready(Err(format!(
                "{who} did not answer in time. Check that it works, then try again."
            )));
        }
        alarm.get_or_insert_with(|| {
            let waker = context.waker().clone();
            let (cancel, cancelled) = mpsc::channel::<()>();
            thread::spawn(move || {
                if cancelled.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
                    waker.wake();
                }
            });
            cancel
        });
        Poll::Pending
    })
    .await
}

/// Takes a block lock from logind. logind frees it when the last copy of the descriptor closes.
pub(super) fn logind_lock(what: &str, limit: Duration) -> Result<OwnedFd, String> {
    let request = ask_logind(Builder::system(), what);
    block_on(within(limit, "systemd-logind", request))
}

async fn ask_logind(system: Builder<'_>, what: &str) -> Result<OwnedFd, String> {
    let take = async {
        let bus = system.build().await?;
        let reply = call(&bus, &LOGIND, "Inhibit", (what, APP, REASON, "block")).await?;
        reply.body().deserialize::<zbus::OwnedFd>()
    };
    take.await.map(OwnedFd::from).map_err(|e| match e {
        Error::FDO(e)
            if matches!(
                *e,
                fdo::Error::AccessDenied(_) | fdo::Error::InteractiveAuthorizationRequired(_)
            ) =>
        {
            format!(
                "Linux does not let this login block \"{what}\". It refuses this over SSH by default. \
                 Run keepwake from a local login, or ask an administrator to allow it in polkit."
            )
        }
        e => format!("Cannot get a \"{what}\" lock from systemd-logind: {e}. Check that it is running, then try again."),
    })
}

/// A connection to the desktop. The desktop holds the request until it closes.
struct Request {
    bus: Connection,
    /// False if the desktop has no service that can take the whole request.
    held: bool,
    /// One for each service that holds the request, or for each that could take it. It yields when the
    /// service starts, stops or restarts.
    owners: Vec<(&'static str, MessageStream)>,
}

impl Request {
    /// Returns when the bus closed the connection or one of the services changed.
    async fn changed(&mut self) {
        poll_fn(|context| {
            let changed =
                |(_, owner): &mut (_, MessageStream)| Pin::new(owner).poll_next(context).is_ready();
            if self.owners.iter_mut().any(changed) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

/// Asks the desktop as well, because some desktops ignore the locks of logind. `None` means that there is
/// no session bus, which is an error only for the display.
async fn desktop_request(session: Builder<'_>, display: bool) -> Result<Option<Request>, String> {
    let bus = match session.build().await {
        Ok(bus) => bus,
        Err(_) if !display => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Cannot keep the display on, because there is no desktop session: {e}. Start again without --display."
            ));
        }
    };
    ask_desktop(bus, display)
        .await
        .map(Some)
        .map_err(|e| format!("The desktop refused the request to stay awake: {e}. Try again."))
}

async fn ask_desktop(bus: Connection, display: bool) -> zbus::Result<Request> {
    let mut owners = vec![];
    // Before the look at what runs, so that a service that starts in between is not missed.
    for service in [&SESSION_MANAGER, &POWER_MANAGEMENT, &SCREEN_SAVER] {
        if service.name == SCREEN_SAVER.name && !display {
            continue;
        }
        let rule = format!(
            "type='signal',sender='{0}',interface='{1}',member='NameOwnerChanged',arg0='{2}'",
            BUS.name, BUS.interface, service.name
        );
        let owner = MessageStream::for_match_rule(rule.as_str(), &bus, None).await?;
        owners.push((service.name, owner));
    }
    let mut services = vec![];
    if is_running(&bus, &SESSION_MANAGER).await? {
        let flags = if display {
            SESSION_SUSPEND | SESSION_IDLE
        } else {
            SESSION_SUSPEND
        };
        let body = (APP, NO_WINDOW, REASON, flags);
        call(&bus, &SESSION_MANAGER, "Inhibit", body).await?;
        services.push(&SESSION_MANAGER);
    } else {
        if is_running(&bus, &POWER_MANAGEMENT).await? {
            services.push(&POWER_MANAGEMENT);
        }
        if display {
            if is_running(&bus, &SCREEN_SAVER).await? {
                services.push(&SCREEN_SAVER);
            } else {
                services.clear();
            }
        }
        for service in &services {
            call(&bus, service, "Inhibit", (APP, REASON)).await?;
        }
    }
    let held = !services.is_empty();
    if held {
        owners.retain(|(name, _)| services.iter().any(|service| service.name == *name));
    }
    Ok(Request { bus, held, owners })
}

enum State {
    Held(Connection),
    /// No service has the request, or at least one forgot it. Holds the connection on which the thread
    /// waits, and one through which another service may still hold a part of a lost request.
    Lost(Vec<Connection>),
    /// The session ended.
    Ended,
}

/// Keeps a desktop request until it is dropped. A thread asks again when a service starts, and after the
/// desktop lost the request.
struct DesktopBlock(Arc<Mutex<State>>);

impl DesktopBlock {
    /// Without a desktop service, this is an error only for the display.
    fn take(
        session: impl Fn() -> Builder<'static> + Send + 'static,
        display: bool,
        first_limit: Duration,
        timing: Timing,
    ) -> Result<Self, String> {
        let ask = move |limit| {
            let request = desktop_request(session(), display);
            block_on(within(limit, "The desktop session", request))
        };
        let mut request = ask(first_limit)?;
        let first = match &request {
            Some(request) if request.held => State::Held(request.bus.clone()),
            _ if display => {
                return Err(
                    "Cannot keep the display on, because this desktop has no service for it. \
                     Start again without --display."
                        .into(),
                );
            }
            _ => State::Lost(request.iter().map(|request| request.bus.clone()).collect()),
        };
        let state = Arc::new(Mutex::new(first));
        let block = Self(Arc::clone(&state));
        thread::spawn(move || {
            let mut lost = None;
            loop {
                let pause = if let Some(request) = &mut request {
                    // Without a change, this waits until the block is dropped and wakes nobody.
                    block_on(request.changed());
                    if request.held {
                        lost = Some(request.bus.clone());
                        if !change(&state, State::Lost(vec![request.bus.clone()])) {
                            return;
                        }
                    }
                    timing.settle
                } else {
                    timing.retry
                };
                thread::sleep(pause);
                if matches!(*locked(&state), State::Ended) {
                    return;
                }
                request = ask(timing.limit).ok().flatten();
                let new = match &request {
                    Some(new) if new.held => {
                        // Only now may the old connection close, with what is left of its request.
                        lost = None;
                        State::Held(new.bus.clone())
                    }
                    new => {
                        let waits = new.iter().map(|new| new.bus.clone());
                        State::Lost(lost.iter().cloned().chain(waits).collect())
                    }
                };
                if !change(&state, new) {
                    return;
                }
            }
        });
        Ok(block)
    }

    fn is_lost(&self) -> bool {
        matches!(*locked(&self.0), State::Lost(_))
    }
}

impl Drop for DesktopBlock {
    fn drop(&mut self) {
        let last = std::mem::replace(&mut *locked(&self.0), State::Ended);
        // The thread has a copy of the connection, so a drop alone would not close it.
        let open = match last {
            State::Held(bus) => vec![bus],
            State::Lost(buses) => buses,
            State::Ended => vec![],
        };
        for bus in open {
            let _ = block_on(bus.close());
        }
    }
}

fn locked(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns false if the session ended.
fn change(state: &Mutex<State>, new: State) -> bool {
    let mut state = locked(state);
    let active = !matches!(*state, State::Ended);
    if active {
        *state = new;
    }
    active
}

/// Keeps the system awake until it is dropped.
pub struct SleepBlock {
    _logind: OwnedFd,
    desktop: DesktopBlock,
}

impl SleepBlock {
    /// From here on, this process also ignores the signals with which a terminal stops a program.
    pub fn take(display: bool) -> Result<Self, String> {
        ignore_stop_signals();
        let start = FIRST_REQUEST.get().copied().unwrap_or_else(Instant::now);
        Self::take_from(start, Builder::session, display, logind_lock)
    }

    /// `start` is the time from which `ANSWER_LIMIT` counts.
    fn take_from(
        start: Instant,
        session: impl Fn() -> Builder<'static> + Send + 'static,
        display: bool,
        logind: impl FnOnce(&'static str, Duration) -> Result<OwnedFd, String>,
    ) -> Result<Self, String> {
        let left = || ANSWER_LIMIT.saturating_sub(start.elapsed());
        // The desktop first: a session that fails here must not hold a sleep lock.
        let desktop = DesktopBlock::take(session, display, left(), TIMING)?;
        let what = if display { SLEEP_AND_IDLE } else { SLEEP };
        Ok(Self {
            _logind: logind(what, left())?,
            desktop,
        })
    }

    /// True while the desktop does not have the whole request, for example because no desktop runs. The
    /// display can turn off then. logind still blocks sleep, but systemd 255 lets a program of the
    /// same user suspend the computer in spite of that lock.
    pub fn desktop_lost(&self) -> bool {
        self.desktop.is_lost()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read};
    use std::os::unix::net::UnixListener;
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    const LONG: Duration = Duration::from_secs(10);
    /// logind waits for polkit, and the first request after a boot starts polkit.
    const SLOW_LOGIND: &str =
        "import time; time.sleep(2.5); ret = dbus.types.UnixFd(open('/dev/null'))";
    const MOCK: &str = "org.freedesktop.DBus.Mock";

    fn piped(command: &mut Command) -> (Child, BufReader<ChildStdout>) {
        let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        (child, out)
    }

    fn next_line(out: &mut impl BufRead) -> String {
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        line.trim().to_string()
    }

    /// A private bus on which python3-dbusmock plays the given desktop services.
    struct Desktop {
        address: String,
        bus: Connection,
        mocks: Vec<(Child, BufReader<ChildStdout>)>,
        daemon: Child,
    }

    fn bus_address() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("zz-kw-bus-{}-{n}", std::process::id());
        format!("unix:path={}", std::env::temp_dir().join(name).display())
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    impl Desktop {
        fn new(services: &[Service]) -> Self {
            Self::at(bus_address(), services)
        }

        fn at(address: String, services: &[Service]) -> Self {
            let (daemon, mut out) = piped(
                Command::new("dbus-daemon")
                    .args(["--session", "--nofork", "--print-address"])
                    .args(["--address", &address]),
            );
            next_line(&mut out);
            let bus = block_on(Builder::address(address.as_str()).build()).unwrap();
            let mut desktop = Self {
                address,
                bus,
                mocks: vec![],
                daemon,
            };
            for service in services {
                desktop.start(service);
            }
            desktop
        }

        fn start(&mut self, service: &Service) {
            let mock = piped(
                Command::new("python3")
                    .args(["-u", "-m", "dbusmock", "--session"])
                    .args([service.name, service.path, service.interface])
                    .env("DBUS_SESSION_BUS_ADDRESS", &self.address),
            );
            self.mocks.push(mock);
            while !block_on(is_running(&self.bus, service)).unwrap() {
                std::thread::sleep(Duration::from_millis(20));
            }
            let method = if service.name == SESSION_MANAGER.name {
                ("", "Inhibit", "susu", "u", "ret = 7")
            } else if service.name == LOGIND.name {
                ("", "Inhibit", "ssss", "h", SLOW_LOGIND)
            } else {
                ("", "Inhibit", "ss", "u", "ret = 7")
            };
            let control = Service {
                interface: MOCK,
                ..*service
            };
            block_on(call(&self.bus, &control, "AddMethod", method)).unwrap();
        }

        fn request(&self, display: bool) -> Request {
            let session = Builder::address(self.address.as_str());
            block_on(desktop_request(session, display))
                .unwrap()
                .unwrap()
        }

        fn block(&self, display: bool, limit: Duration) -> Result<DesktopBlock, String> {
            let retry = Duration::from_millis(50);
            self.block_with(
                display,
                Timing {
                    limit,
                    settle: retry,
                    retry,
                },
            )
        }

        fn block_with(&self, display: bool, timing: Timing) -> Result<DesktopBlock, String> {
            let address = self.address.clone();
            let session = move || Builder::address(address.as_str());
            DesktopBlock::take(session, display, timing.limit, timing)
        }

        fn has_client(&self, name: &str) -> bool {
            block_on(async {
                call(&self.bus, &BUS, "NameHasOwner", (name,))
                    .await?
                    .body()
                    .deserialize::<bool>()
            })
            .unwrap()
        }

        /// The connections of all clients, the one of this test included.
        fn clients(&self) -> usize {
            let (name, face) = (Some(BUS.name), Some(BUS.interface));
            let request = self.bus.call_method(name, BUS.path, face, "ListNames", &());
            let names = block_on(request).unwrap();
            let names: Vec<String> = names.body().deserialize().unwrap();
            names.iter().filter(|name| name.starts_with(':')).count()
        }

        fn signal_daemon(&self, signal: &str) {
            let pid = self.daemon.id().to_string();
            let sent = Command::new("kill").args([signal, &pid]).status();
            assert!(sent.unwrap().success());
        }

        fn call_seen_by(&mut self, index: usize) -> String {
            let line = next_line(&mut self.mocks[index].1);
            line.split_once(' ').unwrap().1.to_string()
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            for child in self
                .mocks
                .iter_mut()
                .map(|(child, _)| child)
                .chain([&mut self.daemon])
            {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_gnome_blocks_suspend_and_the_idle_screen_only_on_request() {
        let mut desktop = Desktop::new(&[SESSION_MANAGER, SCREEN_SAVER]);
        for (display, flags) in [(false, 4), (true, 12)] {
            assert!(desktop.request(display).held);
            assert_eq!(
                desktop.call_seen_by(0),
                format!("Inhibit \"keepwake\" 0 \"{REASON}\" {flags}")
            );
        }
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_kde_uses_the_screen_saver_only_for_the_display() {
        let mut desktop = Desktop::new(&[POWER_MANAGEMENT, SCREEN_SAVER]);
        let want = format!("Inhibit \"keepwake\" \"{REASON}\"");
        assert!(desktop.request(false).held);
        assert_eq!(desktop.call_seen_by(0), want);
        assert!(desktop.request(true).held);
        assert_eq!(desktop.call_seen_by(0), want);
        assert_eq!(desktop.call_seen_by(1), want);
        // Only the second request may reach the screen saver.
        desktop.mocks[1].0.kill().unwrap();
        assert_eq!(next_line(&mut desktop.mocks[1].1), "");
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_without_a_display_service_is_an_error_only_for_the_display() {
        let desktop = Desktop::new(&[]);
        assert!(desktop.block(false, LONG).unwrap().is_lost());
        let error = desktop.block(true, LONG).err().unwrap();
        assert!(error.contains("Cannot keep the display on"), "{error}");
    }

    /// Reads the name of the connection that holds the request.
    fn client(block: &DesktopBlock) -> String {
        let State::Held(bus) = &*locked(&block.0) else {
            panic!("no request")
        };
        bus.unique_name().unwrap().to_string()
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_request_ends_with_the_block() {
        let desktop = Desktop::new(&[SESSION_MANAGER]);
        let held = desktop.block(false, LONG).unwrap();
        let name = client(&held);
        assert!(desktop.has_client(&name));
        drop(held);
        wait_until("the desktop still holds the request", || {
            !desktop.has_client(&name)
        });
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_loss_is_in_the_status() {
        use crate::session::tests::desktop_in_status;

        let desktop = Desktop::new(&[SCREEN_SAVER]);
        let address = desktop.address.clone();
        let block = SleepBlock::take_from(
            Instant::now(),
            move || Builder::address(address.as_str()),
            true,
            |_, _| Ok(std::fs::File::open("/dev/null").unwrap().into()),
        )
        .unwrap();
        assert_eq!(desktop_in_status("held", &block), (true, false));
        drop(desktop);
        wait_until("the closed bus was not noticed", || block.desktop_lost());
        assert_eq!(desktop_in_status("lost", &block), (false, true));
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_request_comes_back_after_the_bus_restarts() {
        let desktop = Desktop::new(&[SCREEN_SAVER]);
        let address = desktop.address.clone();
        let held = desktop.block(true, LONG).unwrap();
        assert!(!held.is_lost());
        drop(desktop);
        wait_until("the closed bus was not noticed", || held.is_lost());
        let mut desktop = Desktop::at(address, &[SCREEN_SAVER]);
        wait_until("nobody asked again", || !held.is_lost());
        let want = format!("Inhibit \"keepwake\" \"{REASON}\"");
        assert_eq!(desktop.call_seen_by(0), want);
        let name = client(&held);
        drop(held);
        wait_until("the new request stays", || !desktop.has_client(&name));
    }

    /// Only a service that starts can end the wait in this time.
    const NO_RETRY: Timing = Timing {
        limit: LONG,
        settle: Duration::from_millis(50),
        retry: Duration::from_secs(3_600),
    };

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_service_that_starts_later_is_asked_without_a_retry() {
        for service in [SESSION_MANAGER, POWER_MANAGEMENT] {
            let mut desktop = Desktop::new(&[]);
            let block = desktop.block_with(false, NO_RETRY).unwrap();
            // Not for a session that does not keep the display on.
            desktop.start(&SCREEN_SAVER);
            assert!(block.is_lost());
            desktop.start(&service);
            wait_until("nobody asked the new service", || !block.is_lost());
            assert!(desktop.call_seen_by(1).starts_with("Inhibit \"keepwake\""));
            // It stops, and another one starts after the wait of the first loss.
            desktop.mocks[1].0.kill().unwrap();
            wait_until("the stopped service was not noticed", || block.is_lost());
            thread::sleep(Duration::from_millis(300));
            assert!(block.is_lost());
            desktop.start(&service);
            wait_until("nobody asked the second service", || !block.is_lost());
        }
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_bus_that_starts_later_is_asked() {
        let address = bus_address();
        let session = address.clone();
        let retry = Duration::from_millis(50);
        let timing = Timing {
            retry,
            settle: retry,
            limit: LONG,
        };
        let session = move || Builder::address(session.as_str());
        let block = DesktopBlock::take(session, false, LONG, timing).unwrap();
        assert!(block.is_lost());
        let mut desktop = Desktop::at(address, &[SESSION_MANAGER]);
        wait_until("nobody asked", || !block.is_lost());
        let want = format!("Inhibit \"keepwake\" 0 \"{REASON}\" 4");
        assert_eq!(desktop.call_seen_by(0), want);
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_retry_gives_up_on_a_bus_that_never_answers() {
        let desktop = Desktop::new(&[SCREEN_SAVER]);
        let address = desktop.address.clone();
        let path = address.strip_prefix("unix:path=").unwrap();
        let held = desktop.block(true, Duration::from_secs(1)).unwrap();
        drop(desktop);
        let _ = std::fs::remove_file(path);
        let silent = UnixListener::bind(path).unwrap();
        let (mut client, _) = silent.accept().unwrap();
        client.set_read_timeout(Some(LONG)).unwrap();
        // The end of the stream proves that the late try does not stay behind.
        client.read_to_end(&mut vec![]).unwrap();
        assert!(held.is_lost());
        std::fs::remove_file(path).unwrap();
        let _desktop = Desktop::at(address.clone(), &[SCREEN_SAVER]);
        wait_until("nobody asked again", || !held.is_lost());
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_service_that_runs_on_keeps_its_request_until_the_renewal() {
        let mut desktop = Desktop::new(&[POWER_MANAGEMENT, SCREEN_SAVER]);
        let timing = Timing {
            limit: LONG,
            settle: Duration::from_secs(4),
            retry: Duration::from_secs(60),
        };
        let held = desktop.block_with(true, timing).unwrap();
        let old = client(&held);
        desktop.mocks[1].0.kill().unwrap();
        wait_until("the stopped service was not noticed", || held.is_lost());
        thread::sleep(Duration::from_millis(200));
        assert!(desktop.has_client(&old), "the other service lost it too");
        desktop.start(&SCREEN_SAVER);
        wait_until("nobody asked again", || !held.is_lost());
        assert_ne!(client(&held), old);
        wait_until("the old request stays", || !desktop.has_client(&old));
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_request_ends_with_the_block_while_it_is_lost() {
        let mut desktop = Desktop::new(&[POWER_MANAGEMENT, SCREEN_SAVER]);
        // The next try is far away, so only the drop can close the connection in the time of the test.
        let timing = Timing {
            settle: LONG * 6,
            ..TIMING
        };
        let held = desktop.block_with(true, timing).unwrap();
        let name = client(&held);
        desktop.mocks[1].0.kill().unwrap();
        wait_until("the stopped service was not noticed", || held.is_lost());
        drop(held);
        wait_until("the connection stays", || !desktop.has_client(&name));
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_connection_ends_with_the_block_while_no_service_runs() {
        let mut desktop = Desktop::new(&[]);
        let before = desktop.clients();
        let block = desktop.block_with(false, NO_RETRY).unwrap();
        assert_eq!(desktop.clients(), before + 1);
        drop(block);
        wait_until("the first connection stays", || desktop.clients() == before);

        // The same for the connection that replaced the one of a lost request.
        desktop.start(&POWER_MANAGEMENT);
        let block = desktop.block_with(false, NO_RETRY).unwrap();
        desktop.mocks[0].0.kill().unwrap();
        wait_until("the stopped service was not noticed", || block.is_lost());
        // The lost one stays too, because another service could still hold a part of its request.
        wait_until("nobody asked again", || desktop.clients() == before + 2);
        drop(block);
        wait_until("the second connection stays", || {
            desktop.clients() == before
        });
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_part_of_a_request_stays_while_the_rest_has_no_service() {
        let mut desktop = Desktop::new(&[POWER_MANAGEMENT, SCREEN_SAVER]);
        let block = desktop.block_with(true, NO_RETRY).unwrap();
        let first = client(&block);
        let all = desktop.clients();
        desktop.mocks[1].0.kill().unwrap();
        // The connection of the screen saver goes, and the one that waits for a new one comes.
        wait_until("the stopped service was not noticed", || block.is_lost());
        wait_until("nobody asked again", || desktop.clients() == all);
        assert!(desktop.has_client(&first), "the other service lost it too");
        drop(block);
        wait_until("a connection stays", || desktop.clients() == all - 2);
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_request_is_lost_when_its_service_stops() {
        let mut desktop = Desktop::new(&[POWER_MANAGEMENT, SCREEN_SAVER]);
        let held = desktop.block(true, LONG).unwrap();
        thread::sleep(Duration::from_millis(100));
        assert!(!held.is_lost());
        desktop.mocks[1].0.kill().unwrap();
        wait_until("the stopped service was not noticed", || held.is_lost());
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_that_does_not_answer_is_an_error() {
        let desktop = Desktop::new(&[SESSION_MANAGER]);
        desktop.signal_daemon("-STOP");
        for display in [false, true] {
            let start = Instant::now();
            let error = desktop.block(display, Duration::from_millis(200)).err();
            assert!(error.unwrap().contains("did not answer in time"));
            assert!(start.elapsed() < Duration::from_secs(1));
        }
        desktop.signal_daemon("-CONT");
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_start_waits_for_a_polkit_that_starts() {
        let desktop = Desktop::new(&[LOGIND]);
        let start = Instant::now();
        let request = ask_logind(Builder::address(desktop.address.as_str()), SLEEP);
        let lock = block_on(within(ANSWER_LIMIT, "systemd-logind", request));
        assert!(lock.is_ok(), "{lock:?}");
        assert!(start.elapsed() >= Duration::from_millis(2_400));
    }

    #[test]
    fn a_slow_desktop_leaves_less_time_for_logind() {
        const SLOW: Duration = Duration::from_millis(300);
        let slow = || {
            thread::sleep(SLOW);
            Builder::address("unix:path=/nonexistent/bus")
        };
        let mut asked = None;
        // The lid lock of the same session needed some time before.
        let start = Instant::now().checked_sub(SLOW).unwrap();
        let result = SleepBlock::take_from(start, slow, false, |what, limit| {
            asked = Some((what, limit));
            Err("refused".into())
        });
        assert_eq!(result.err().as_deref(), Some("refused"));
        let (what, limit) = asked.unwrap();
        assert_eq!(what, "sleep");
        assert!(limit <= ANSWER_LIMIT - 2 * SLOW, "{limit:?}");
    }

    #[test]
    #[ignore = "needs dbus-daemon and python3-dbusmock"]
    fn desktop_gets_only_the_time_that_the_lid_lock_left() {
        let desktop = Desktop::new(&[SESSION_MANAGER]);
        desktop.signal_daemon("-STOP");
        let address = desktop.address.clone();
        let session = move || Builder::address(address.as_str());
        let left = Duration::from_millis(300);
        let start = Instant::now().checked_sub(ANSWER_LIMIT - left).unwrap();
        let asked = Instant::now();
        let error = SleepBlock::take_from(start, session, false, |_, _| unreachable!()).err();
        assert!(
            error
                .unwrap()
                .contains("The desktop session did not answer")
        );
        assert!(asked.elapsed() < Duration::from_secs(1));
        desktop.signal_daemon("-CONT");
    }

    #[test]
    fn no_desktop_is_an_error_only_for_the_display() {
        let nowhere = || Builder::address("unix:path=/nonexistent/bus");
        assert!(
            block_on(desktop_request(nowhere(), false))
                .unwrap()
                .is_none()
        );
        let error = block_on(desktop_request(nowhere(), true)).err().unwrap();
        assert!(error.contains("Cannot keep the display on"), "{error}");
    }
}
