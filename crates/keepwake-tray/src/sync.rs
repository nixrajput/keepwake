//! Keeps what the menu and the window show current. One thread reads the core, one read at a time,
//! so a hung session blocks nothing. `Reader::latest` alone decides whether an answer is still current.

use std::mem;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use keepwake::clock;
use keepwake::early_end::EarlyEnd;

use crate::model::Session;

/// How often an open menu or window reads again.
pub const SYNC: Duration = Duration::from_millis(700);
/// An answer is current for this long after its read started. What is on the screen stays there until
/// the next read ends. In an open menu or window nothing shown is older than 2 seconds: at most
/// `LIMIT + SYNC + WAIT`, or `WAIT + SLOW_SYNC + WAIT` at the slow pace of Linux.
const LIMIT: Duration = Duration::from_secs(1);
/// How long the UI thread waits for an answer. A healthy session answers far sooner.
pub const WAIT: Duration = Duration::from_millis(100);
/// How often the tray wakes while nobody looks at it.
const TICK: Duration = Duration::from_secs(60);
/// Linux tells when a menu opens, but not when it closes. The tray reads at the pace of `SYNC` for
/// this long,
#[cfg(any(target_os = "linux", all(test, unix)))]
pub const OPEN: Duration = Duration::from_secs(60);
/// then at this pace, unless the last read got no answer,
#[cfg(any(target_os = "linux", all(test, unix)))]
pub const SLOW_SYNC: Duration = Duration::from_millis(1_700);
/// and after this time the menu counts as closed.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub const OPEN_LIMIT: Duration = Duration::from_secs(11 * 60);
/// Past the exact moment, so that the wake sees the change.
const MARGIN: Duration = Duration::from_millis(50);

/// What the core says about sessions.
#[derive(Debug, Clone)]
pub struct Reading {
    pub session: Session,
    /// Why the last session ended before its time.
    pub early_end: Option<EarlyEnd>,
    /// An earlier session left the lid setting changed.
    pub lid_left: bool,
    /// The desktop does not hold the request of the running session. Only on Linux.
    pub desktop_lost: bool,
}

/// The wall clock also counts the time that the computer slept, and `Instant` does not. The wall clock
/// can be set back, and `Instant` cannot. So an age is the larger of the two.
#[derive(Clone, Copy)]
struct Moment {
    wall: Duration,
    steady: Instant,
}

impl Moment {
    fn now() -> Self {
        Self {
            wall: clock::since_epoch(),
            steady: Instant::now(),
        }
    }

    fn since(self, earlier: Self) -> Duration {
        let steady = self.steady.saturating_duration_since(earlier.steady);
        self.wall.saturating_sub(earlier.wall).max(steady)
    }
}

type Clock = Arc<dyn Fn() -> Moment + Send + Sync>;

pub struct Reader {
    shared: Arc<Shared>,
    clock: Clock,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// The number of the newest request.
    asked: u64,
    /// When the read that runs now started.
    running: Option<Moment>,
    latest: Option<Answer>,
    /// The UI went on without the answer to its newest request.
    late: bool,
    closed: bool,
}

#[derive(Clone)]
pub struct Answer {
    /// The number of the request that it answers.
    pub request: u64,
    started: Moment,
    pub reading: Reading,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no holder of this lock panics")
    }
}

impl State {
    fn is_waiting(&self) -> bool {
        self.latest
            .as_ref()
            .is_none_or(|answer| answer.request < self.asked)
    }
}

impl Reader {
    /// `late` runs on the reader thread when a session answers after `read` stopped waiting.
    pub fn new(
        core: impl Fn() -> Reading + Send + 'static,
        late: impl Fn() + Send + 'static,
    ) -> Self {
        Self::with_clock(core, late, Arc::new(Moment::now))
    }

    fn with_clock(
        core: impl Fn() -> Reading + Send + 'static,
        late: impl Fn() + Send + 'static,
        clock: Clock,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let (served, time) = (shared.clone(), clock.clone());
        thread::spawn(move || serve(&served, core, late, &time));
        Self { shared, clock }
    }

    /// Asks for a new reading and waits a short time for it. Then the same as `latest`.
    pub fn read(&self) -> Option<Answer> {
        let mut state = self.shared.state();
        state.asked += 1;
        self.shared.changed.notify_all();
        // A read that already takes long means a slow session, so it gets no second wait.
        let start = state.running.unwrap_or_else(|| (self.clock)());
        while state.is_waiting() {
            let waited = (self.clock)()
                .steady
                .saturating_duration_since(start.steady);
            if waited >= WAIT {
                break;
            }
            let waited = self
                .shared
                .changed
                .wait_timeout(state, WAIT - waited)
                .expect("no holder of this lock panics");
            state = waited.0;
        }
        state.late = state.is_waiting();
        drop(state);
        self.latest()
    }

    /// The newest answer, or `None` if it is too old to pass as current.
    pub fn latest(&self) -> Option<Answer> {
        let now = (self.clock)();
        let state = self.shared.state();
        let answer = state.latest.as_ref()?;
        (now.since(answer.started) < LIMIT).then(|| answer.clone())
    }

    /// The number of the newest request.
    pub fn asked(&self) -> u64 {
        self.shared.state().asked
    }

    /// Whether the newest request has no answer yet.
    pub fn is_waiting(&self) -> bool {
        self.shared.state().is_waiting()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.shared.state().closed = true;
        self.shared.changed.notify_all();
    }
}

/// The reader thread. Requests that arrive during a read share the next one.
fn serve(shared: &Shared, core: impl Fn() -> Reading, late: impl Fn(), clock: &Clock) {
    let mut request = 0;
    loop {
        let idle = |state: &mut State| state.asked == request && !state.closed;
        let mut state = shared
            .changed
            .wait_while(shared.state(), idle)
            .expect("no holder of this lock panics");
        if state.closed {
            return;
        }
        request = state.asked;
        let started = clock();
        state.running = Some(started);
        drop(state);

        let reading = core();
        let known = reading.session.is_ok();

        let mut state = shared.state();
        state.running = None;
        state.latest = Some(Answer {
            request,
            started,
            reading,
        });
        let is_late = !state.is_waiting() && mem::take(&mut state.late);
        drop(state);
        shared.changed.notify_all();
        // "Not known" already shows, so an answer that says the same needs no extra wake.
        if is_late && known {
            late();
        }
    }
}

/// How long the tray may sleep after a menu opened that long ago. `None` = the menu counts as closed.
/// `behind` = the menu shows a reading from before the last request.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub fn open_wake(opened_for: Duration, behind: bool) -> Option<Duration> {
    match opened_for {
        time if time >= OPEN_LIMIT => None,
        time if time < OPEN || behind => Some(SYNC),
        _ => Some(SLOW_SYNC),
    }
}

/// How long the tray may sleep with its menu closed. Not every Linux desktop tells that a menu opens,
/// so there the closed menu stays current: the tray also wakes when "1h 20m left" changes, and when a reading
/// that is `behind` the last request gets too old to show.
pub fn next_wake(linux: bool, end: Option<u64>, now: u64, behind: bool) -> Duration {
    if !linux {
        return TICK;
    }
    if behind {
        return LIMIT + MARGIN;
    }
    match end.and_then(|end| end.checked_sub(now)) {
        Some(left @ 1..) => Duration::from_secs((left - 1) % TICK.as_secs() + 1) + MARGIN,
        _ => TICK,
    }
}

#[cfg(test)]
pub mod fake {
    use super::*;

    /// A core and a clock that only the test moves, so no test depends on the machine's speed.
    #[derive(Clone)]
    pub struct FakeCore(Arc<(Mutex<World>, Condvar)>);

    struct World {
        now: Moment,
        reading: Reading,
        hung: bool,
        calls: u32,
    }

    impl FakeCore {
        pub fn new() -> Self {
            let world = World {
                now: Moment::now(),
                reading: Reading {
                    session: Ok(None),
                    early_end: None,
                    lid_left: false,
                    desktop_lost: false,
                },
                hung: false,
                calls: 0,
            };
            Self(Arc::new((Mutex::new(world), Condvar::new())))
        }

        fn world(&self) -> MutexGuard<'_, World> {
            self.0.0.lock().unwrap()
        }

        pub fn set(&self, change: impl FnOnce(&mut Reading)) {
            change(&mut self.world().reading);
        }

        pub fn pass(&self, time: Duration) {
            let mut world = self.world();
            world.now.wall += time;
            world.now.steady += time;
        }

        #[cfg(unix)]
        pub fn instant(&self) -> Instant {
            self.world().now.steady
        }

        /// The computer sleeps, and only the wall clock goes on.
        pub fn sleep(&self, time: Duration) {
            self.world().now.wall += time;
        }

        /// Someone sets the wall clock back.
        pub fn set_back(&self, time: Duration) {
            self.world().now.wall -= time;
        }

        /// From now on a read gets no answer until `resume`.
        pub fn hang(&self) {
            self.world().hung = true;
        }

        pub fn resume(&self) {
            self.world().hung = false;
            self.0.1.notify_all();
        }

        pub fn calls(&self) -> u32 {
            self.world().calls
        }

        /// The session answers with its state at the start of the read.
        fn answer(&self) -> Reading {
            let mut world = self.world();
            world.calls += 1;
            let reading = world.reading.clone();
            if world.hung {
                // The patience of the UI runs out only now, when the read is known to hang.
                world.now.steady += WAIT;
                world.now.wall += WAIT;
                drop(self.0.1.wait_while(world, |world| world.hung).unwrap());
            }
            reading
        }

        pub fn reader(&self, late: impl Fn() + Send + 'static) -> Reader {
            let core = self.clone();
            self.over(move || core.answer(), late)
        }

        /// The fake clock with another core.
        pub fn over(
            &self,
            core: impl Fn() -> Reading + Send + 'static,
            late: impl Fn() + Send + 'static,
        ) -> Reader {
            let time = self.clone();
            Reader::with_clock(core, late, Arc::new(move || time.world().now))
        }
    }

    impl Reader {
        /// Returns when every request has its answer.
        pub fn settle(&self) {
            let state = self.shared.state();
            let waiting = |state: &mut State| state.is_waiting();
            drop(self.shared.changed.wait_while(state, waiting).unwrap());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::fake::FakeCore;
    use super::*;

    const LONG: Duration = Duration::from_secs(5);

    fn lid_left(answer: Option<Answer>) -> Option<bool> {
        answer.map(|answer| answer.reading.lid_left)
    }

    #[test]
    fn each_read_sees_the_core_as_it_is_now() {
        let core = FakeCore::new();
        let reader = core.reader(|| ());
        assert_eq!(lid_left(reader.read()), Some(false));
        core.set(|reading| reading.lid_left = true);
        assert_eq!(lid_left(reader.read()), Some(true));
    }

    #[test]
    fn one_slow_read_does_not_hold_back_the_next_ones() {
        let core = FakeCore::new();
        let reader = core.reader(|| ());
        core.hang();
        assert!(reader.read().is_none());
        core.pass(WAIT);
        core.resume();
        reader.settle();
        for turn in 0..20 {
            let left = turn % 2 == 0;
            core.set(|reading| reading.lid_left = left);
            assert_eq!(lid_left(reader.read()), Some(left), "read {turn}");
            assert!(!reader.is_waiting());
        }
    }

    #[test]
    fn answers_never_go_back_in_time() {
        let core = FakeCore::new();
        let reader = core.reader(|| ());
        core.hang();
        reader.read();
        core.set(|reading| reading.lid_left = true);
        // Two more requests during the slow read share one read after it.
        reader.read();
        reader.read();
        assert_eq!(core.calls(), 1);
        core.resume();
        reader.settle();
        assert_eq!(lid_left(reader.latest()), Some(true));
        assert_eq!(core.calls(), 2);
    }

    #[test]
    fn a_session_that_hangs_while_the_tray_is_idle_is_not_known_at_the_first_look() {
        let core = FakeCore::new();
        let reader = core.reader(|| ());
        assert!(reader.read().is_some());
        core.pass(LONG);
        core.hang();
        assert!(reader.read().is_none());
        core.resume();
        reader.settle();
        assert!(reader.read().is_some(), "it recovers");
    }

    #[test]
    fn a_session_that_hangs_while_a_menu_is_open_is_soon_not_known() {
        let core = FakeCore::new();
        let reader = core.reader(|| ());
        assert!(reader.read().is_some());
        core.hang();
        core.pass(SYNC);
        assert!(reader.read().is_some(), "this answer is still current");
        for _ in 0..5 {
            core.pass(SYNC);
            assert!(reader.read().is_none());
        }
        assert!(reader.is_waiting());
        assert_eq!(core.calls(), 2, "a hung session gets no pile of requests");
        core.resume();
        reader.settle();
        assert!(reader.read().is_some(), "it recovers");
    }

    #[test]
    fn an_event_while_a_read_runs_is_told_once_it_is_known() {
        let core = FakeCore::new();
        let (sender, told) = mpsc::channel();
        let reader = core.reader(move || sender.send(()).unwrap());
        reader.read();
        core.hang();
        reader.read();
        core.set(|reading| reading.lid_left = true);
        assert_eq!(lid_left(reader.read()), Some(false));
        assert!(reader.is_waiting(), "the shown answer is behind the event");
        core.resume();
        told.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(lid_left(reader.latest()), Some(true));
        drop(reader);
        assert!(told.recv().is_err(), "it is told once");
    }

    #[test]
    fn a_session_that_still_does_not_answer_causes_no_extra_wake() {
        let core = FakeCore::new();
        let (sender, told) = mpsc::channel();
        let reader = core.reader(move || sender.send(()).unwrap());
        core.set(|reading| reading.session = Err("no answer".into()));
        core.hang();
        reader.read();
        core.resume();
        reader.settle();
        drop(reader);
        assert!(told.recv().is_err());
    }

    #[test]
    fn an_answer_is_current_only_until_its_limit() {
        let core = FakeCore::new();
        let reader = core.reader(|| ());
        reader.read();
        core.pass(LIMIT - Duration::from_millis(1));
        assert!(reader.latest().is_some());
        core.pass(Duration::from_millis(1));
        assert!(reader.latest().is_none());

        // An answer from before a sleep is old after it.
        reader.read();
        core.sleep(LIMIT);
        assert!(reader.latest().is_none());

        // An old answer stays old when the clock is set back.
        reader.read();
        core.pass(LIMIT);
        core.set_back(LIMIT - Duration::from_millis(1));
        assert!(reader.latest().is_none());
        // And a new one is current whatever the clock says.
        assert!(reader.read().is_some());
        core.set_back(LONG);
        assert!(reader.latest().is_some());
        assert!(LIMIT + SYNC + WAIT < Duration::from_secs(2));
        // An answer that waited for one slow read is still current at the next one.
        assert!(SYNC + WAIT < LIMIT);
    }

    #[test]
    fn a_closed_tray_wakes_at_most_once_a_minute_without_a_session() {
        for linux in [false, true] {
            assert_eq!(next_wake(linux, None, 1_000, false), TICK);
        }
        // macOS and Windows read when the menu opens.
        assert_eq!(next_wake(false, Some(1_090), 1_000, true), TICK);
        // Linux wakes when the minutes left change: at 60 s left, then at the end.
        assert_eq!(
            next_wake(true, Some(1_090), 1_000, false),
            Duration::from_secs(30) + MARGIN
        );
        assert_eq!(
            next_wake(true, Some(1_060), 1_000, false),
            Duration::from_secs(60) + MARGIN
        );
        assert_eq!(next_wake(true, Some(900), 1_000, false), TICK);
        assert_eq!(next_wake(true, Some(1_090), 1_000, true), LIMIT + MARGIN);
    }
}
