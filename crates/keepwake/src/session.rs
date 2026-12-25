use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use crate::args::HOLD;
use crate::clock;
use crate::duration::{self, show_path};
use crate::early_end::{self, Cause, EarlyEnd};
use crate::platform::{
    self, Battery, Child, Conn, Event, LidBlock, ProcessTarget, ProcessWatch, Waiter,
};
use crate::protocol::{Mode, REPLY_ERROR, REPLY_LOST, REPLY_OK, Request, Status};
#[cfg(test)]
use tests::computer;

/// What a session reads or changes outside its own folder. Tests have their own version.
#[cfg(not(test))]
mod computer {
    pub use crate::platform::{
        battery, catch_end_signals, lid_changed, lid_left_changed, overheating, state_dir,
    };

    pub fn take_lid() -> Result<super::LidBlock, String> {
        super::LidBlock::take()
    }

    pub fn settings() -> Result<crate::settings::Settings, String> {
        crate::settings::Settings::load()
    }
}

/// How often a session with the lid setting on checks the battery and the heat.
const CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// How much later than the session its time limit in the OS ends.
const HANG_MARGIN: Duration = Duration::from_secs(60);
const READY_TIMEOUT: Duration = Duration::from_secs(7);
/// Long enough for the lid guard to restore the setting.
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
/// When `stop` gives up on a session that does not answer.
const SILENCE_LIMIT: Duration = Duration::from_millis(4_500);
/// How long `stop` waits for a lid guard whose first attempt to restore the setting failed.
const LID_TIMEOUT: Duration = Duration::from_secs(5);
/// Other commands hold the lock for a moment to look at it, so a held lock gets a second look.
const LOCK_PATIENCE: Duration = Duration::from_millis(100);
const READY_POLL: Duration = Duration::from_millis(2);
const ASK_ATTEMPTS: u32 = 5;
const ASK_PAUSE: Duration = Duration::from_millis(10);
const EXIT_POLL: Duration = Duration::from_millis(5);
/// The most text to read from a detached session that failed to start.
const MAX_ERROR_TEXT: u64 = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Limit {
    /// Seconds from the start.
    For(u64),
    /// Unix time.
    Until(u64),
    While(ProcessTarget),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartOptions {
    pub limit: Limit,
    pub display: bool,
    pub lid: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// Exit code 1.
    Runtime(String),
    /// Exit code 4. Holds the running session if it answered, and its PID if that is known.
    AlreadyRunning(Option<Status>, Option<u32>),
    /// Exit code 5.
    Lid(String),
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    TimeUp,
    /// By `stop` or Ctrl+C.
    Stopped,
    /// The terminal closed, or another program or the system asked the process to end.
    Terminated,
    ProcessesExited,
    GuardExited,
    LowBattery(u8),
    Overheating,
}

impl StartError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Runtime(_) => 1,
            Self::AlreadyRunning(..) => 4,
            Self::Lid(_) => 5,
        }
    }
}

impl StartOptions {
    fn mode(&self) -> Mode {
        match self.limit {
            Limit::For(_) => Mode::For,
            Limit::Until(_) => Mode::Until,
            Limit::While(_) => Mode::While,
        }
    }

    fn status(&self, pid: u32, start: u64) -> Status {
        Status {
            pid,
            start,
            end: match self.limit {
                Limit::For(secs) => Some(start + secs),
                Limit::Until(end) => Some(end),
                Limit::While(_) => None,
            },
            mode: self.mode(),
            display: self.display,
            lid: self.lid,
        }
    }

    fn watch(&self) -> Result<Option<ProcessWatch>, StartError> {
        match &self.limit {
            Limit::While(target) => ProcessWatch::new(target)
                .map(Some)
                .map_err(StartError::Runtime),
            _ => Ok(None),
        }
    }

    fn to_hold_args(&self) -> Vec<OsString> {
        let flag = |on: bool| if on { "1" } else { "0" }.to_owned();
        let (word, value) = match &self.limit {
            Limit::For(secs) => ("for", secs.to_string()),
            Limit::Until(end) => ("until", end.to_string()),
            Limit::While(ProcessTarget::Pid(pid)) => ("while-pid", pid.to_string()),
            Limit::While(ProcessTarget::Name(name)) => ("while-name", name.clone()),
        };
        [
            HOLD.to_owned(),
            flag(self.display),
            flag(self.lid),
            word.to_owned(),
            value,
        ]
        .map(OsString::from)
        .to_vec()
    }

    /// The arguments cross a process boundary, so they are checked again.
    fn from_hold_args(args: &[OsString]) -> Option<Self> {
        let args: Vec<&str> = args.iter().map(|a| a.to_str()).collect::<Option<_>>()?;
        let [display, lid, word, value] = args[..] else {
            return None;
        };
        let flag = |text| match text {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        let limit = match word {
            "for" => Limit::For(
                value
                    .parse()
                    .ok()
                    .filter(|s| (1..=duration::MAX_SECS).contains(s))?,
            ),
            "until" => Limit::Until(
                value
                    .parse()
                    .ok()
                    .filter(|&end| end <= clock::now() + duration::MAX_SECS)?,
            ),
            "while-pid" => Limit::While(ProcessTarget::Pid(
                value.parse().ok().filter(|&pid| pid > 0)?,
            )),
            "while-name" if !value.is_empty() => {
                Limit::While(ProcessTarget::Name(value.to_owned()))
            }
            _ => return None,
        };
        Some(Self {
            limit,
            display: flag(display)?,
            lid: flag(lid)?,
        })
    }
}

/// Decides when a session ends. A duration counts real time and ignores the wall clock. An end time
/// follows the wall clock, but a clock that is set back cannot extend the session without limit.
struct Timer {
    /// Unix time.
    end: Option<Duration>,
    /// On the clock of `platform::steady_time`.
    latest: Option<Duration>,
}

impl Timer {
    fn new(limit: &Limit, steady: Duration) -> Self {
        let after = |secs| Some(steady + Duration::from_secs(secs));
        let (end, latest) = match limit {
            Limit::For(secs) => (None, after(*secs)),
            Limit::Until(end) => (Some(Duration::from_secs(*end)), after(duration::MAX_SECS)),
            Limit::While(_) => (None, None),
        };
        Self { end, latest }
    }

    /// The time left, or `None` for a session with no end time.
    fn left(&self, wall: Duration, steady: Duration) -> Option<Duration> {
        let left = self.latest?.saturating_sub(steady);
        Some(
            self.end
                .map_or(left, |end| left.min(end.saturating_sub(wall))),
        )
    }
}

/// Runs a session in this process. Calls `on_ready` once the computer is kept awake.
pub fn run(
    options: &StartOptions,
    on_ready: impl FnOnce(&Status),
) -> Result<EndReason, StartError> {
    check_lid_power(options)?;
    hold(options, computer::take_lid, on_ready)
}

/// Entry of the hidden `__hold` command: the detached session.
pub fn run_detached(args: &[OsString]) -> Result<EndReason, StartError> {
    let options = StartOptions::from_hold_args(args).ok_or_else(|| {
        StartError::Runtime("The internal arguments are not valid. Use 'keepwake start'.".into())
    })?;
    hold(&options, LidBlock::from_parent, |_| {})
}

fn hold(
    options: &StartOptions,
    lid: fn() -> Result<LidBlock, String>,
    on_ready: impl FnOnce(&Status),
) -> Result<EndReason, StartError> {
    // First, so that a process that exits during the start still ends the session.
    let watch = options.watch()?;
    let dir = state_dir().map_err(StartError::Runtime)?;
    // The end below, and the drop order after an error: the socket goes first, then the blocks, and the
    // lock last.
    let _lock = take_lock(&dir)?;
    let power = if options.lid {
        Some(PowerCheck {
            min_battery: computer::settings()
                .map_err(StartError::Runtime)?
                .lid_min_battery,
            interval: CHECK_INTERVAL,
            read: || (computer::battery(), computer::overheating()),
        })
    } else {
        None
    };
    let lid = options.lid.then(lid).transpose().map_err(StartError::Lid)?;
    // Not earlier, so that Ctrl+C still ends a wait for a password at once.
    computer::catch_end_signals().map_err(|e| {
        StartError::Runtime(format!("Cannot prepare for the end of the session: {e}."))
    })?;
    let block = platform::SleepBlock::take(options.display).map_err(StartError::Runtime)?;
    let mut waiter = Waiter::bind(&dir, watch, lid.as_ref()).map_err(|e| {
        StartError::Runtime(format!(
            "Cannot wait for the end or for commands in {}: {e}.",
            show_path(&dir)
        ))
    })?;

    // Not earlier, so that a start that fails keeps the report. The save below can fail, so it alone
    // would leave an old report in place.
    early_end::delete(&dir).map_err(|e| {
        StartError::Runtime(format!(
            "Cannot delete the report of the last session in {}: {e}.",
            show_path(&dir)
        ))
    })?;
    let mut status = options.status(std::process::id(), clock::now());
    let timer = Timer::new(&options.limit, platform::steady_time());
    // A full disk must not stop the session. The same applies to the report at its end.
    let _ = early_end::save(
        &dir,
        &EarlyEnd {
            at: status.start,
            cause: Cause::Killed,
        },
    );
    on_ready(&status);
    let end = wait_for_end(&mut waiter, &block, &timer, &mut status, power);
    let _ = match early_cause(&end) {
        None => early_end::delete(&dir),
        // The report from the start stays.
        Some(Cause::Killed) => Ok(()),
        Some(cause) => {
            let at = clock::now();
            early_end::save(&dir, &EarlyEnd { at, cause })
        }
    };
    drop((waiter, block));
    // The guard answers for this session. A marker alone can belong to a session that came after it.
    if !lid.is_none_or(LidBlock::restore) && computer::lid_changed() && end.is_ok() {
        let text = lid_not_back(computer::lid_left_changed());
        return Err(StartError::Runtime(text.into()));
    }
    end
}

/// What a session with the lid setting on checks at each interval.
struct PowerCheck<F> {
    min_battery: u8,
    interval: Duration,
    read: F,
}

fn wait_for_end<F: Fn() -> (Option<Battery>, Option<bool>)>(
    waiter: &mut Waiter,
    block: &platform::SleepBlock,
    timer: &Timer,
    status: &mut Status,
    power: Option<PowerCheck<F>>,
) -> Result<EndReason, StartError> {
    let display = status.display;
    // The limit in the OS counts the time awake, and so does `Instant` on macOS.
    let started = Instant::now();
    let mut released_at = Duration::ZERO;
    loop {
        let now = clock::since_epoch();
        let left = timer.left(now, platform::steady_time());
        if left == Some(Duration::ZERO) {
            return Ok(EndReason::TimeUp);
        }
        if let Some(check) = &power {
            let (battery, overheating) = (check.read)();
            if let Some(reason) = power_problem(check.min_battery, battery, overheating) {
                return Ok(reason);
            }
        }
        let awake = started.elapsed();
        if let Some(limit) = left.and_then(|left| new_time_limit(awake, left, released_at)) {
            block.end_after(limit).map_err(StartError::Runtime)?;
            released_at = awake + limit;
        }
        let interval = power.as_ref().map(|check| check.interval);
        match waiter.wait(next_wake(now, left, interval)) {
            Ok(Event::Timeout) => {}
            Ok(Event::ProcessesExited) => return Ok(EndReason::ProcessesExited),
            Ok(Event::GuardExited) => return Ok(EndReason::GuardExited),
            Ok(Event::Interrupted) => return Ok(EndReason::Stopped),
            Ok(Event::Terminated) => return Ok(EndReason::Terminated),
            Ok(Event::Request(mut client)) => {
                let now = clock::since_epoch();
                let left = timer.left(now, platform::steady_time());
                status.end = left.map(|left| (now + left).as_secs());
                let desktop_lost = block.desktop_lost();
                status.display = display && !desktop_lost;
                if serve(&mut client, status, desktop_lost) {
                    return Ok(EndReason::Stopped);
                }
            }
            Err(e) => {
                return Err(StartError::Runtime(format!(
                    "The session ended because waiting failed: {e}. Start it again."
                )));
            }
        }
    }
}

/// The Unix time at which the session must look again. `None` = only an event can end it.
fn next_wake(
    now: Duration,
    left: Option<Duration>,
    interval: Option<Duration>,
) -> Option<Duration> {
    left.into_iter()
        .chain(interval)
        .min()
        .map(|wait| now + wait)
}

/// The new time limit in the OS, or `None` if the present one still fits. `released_at` is the awake time
/// at which the present one ends.
/// Nothing wakes a session after a sleep, so the limit then stays as it was until the next request or
/// check. A session that hangs in that time can keep the block too long, by the length of the sleep.
fn new_time_limit(awake: Duration, left: Duration, released_at: Duration) -> Option<Duration> {
    let limit = left + HANG_MARGIN;
    ((awake + limit).abs_diff(released_at) > HANG_MARGIN).then_some(limit)
}

fn early_cause(end: &Result<EndReason, StartError>) -> Option<Cause> {
    match end {
        Ok(EndReason::TimeUp | EndReason::Stopped | EndReason::ProcessesExited) => None,
        Ok(EndReason::Terminated) => Some(Cause::Killed),
        Ok(EndReason::GuardExited) => Some(Cause::Guard),
        Ok(EndReason::LowBattery(percent)) => Some(Cause::Battery(*percent)),
        Ok(EndReason::Overheating) => Some(Cause::Heat),
        Err(_) => Some(Cause::Error),
    }
}

/// Answers one client. Returns true on `stop`. A client that fails cannot end the session.
fn serve(client: &mut Conn, status: &Status, desktop_lost: bool) -> bool {
    let Ok(line) = client.read_request() else {
        return false;
    };
    let request = Request::parse(&line)
        .filter(|r| !matches!(r, Request::Stop(Some(pid)) if *pid != status.pid));
    let _ = match request {
        Some(Request::Status) => client.reply(&status.to_line()),
        Some(Request::Desktop) if desktop_lost => client.reply(REPLY_LOST),
        Some(Request::Stop(_) | Request::Desktop) => client.reply(REPLY_OK),
        None => client.reply(REPLY_ERROR),
    };
    matches!(request, Some(Request::Stop(_)))
}

fn power_problem(
    min_battery: u8,
    battery: Option<Battery>,
    overheating: Option<bool>,
) -> Option<EndReason> {
    if overheating == Some(true) {
        return Some(EndReason::Overheating);
    }
    battery
        .filter(|b| !b.on_ac && b.percent <= min_battery)
        .map(|b| EndReason::LowBattery(b.percent))
}

/// Why a session with the lid setting on would end at once, or `None`.
pub fn lid_power_problem(min_battery: u8) -> Option<EndReason> {
    power_problem(min_battery, computer::battery(), computer::overheating())
}

/// Refuses a lid session that would end at once, before any password prompt.
fn check_lid_power(options: &StartOptions) -> Result<(), StartError> {
    if !options.lid {
        return Ok(());
    }
    let min = computer::settings()
        .map_err(StartError::Runtime)?
        .lid_min_battery;
    let message = match lid_power_problem(min) {
        Some(EndReason::LowBattery(percent)) => format!(
            "The battery is at {percent}%, and a session with --lid stops at {min}%. \
             Connect the charger, then try again."
        ),
        Some(_) => {
            "The computer is too hot for a session with --lid. Let it cool down, then try again."
                .into()
        }
        None => return Ok(()),
    };
    Err(StartError::Runtime(message))
}

/// Starts a detached session from the `keepwake` binary and waits until it is active. Returns `None` if
/// the session already came to its normal end.
/// It runs the current executable again, so only the CLI may call it. The tray runs `keepwake start -b`.
pub fn start_background(options: &StartOptions) -> Result<Option<Status>, StartError> {
    // The session checks all of this again. Here it comes first, before any password prompt.
    options.watch()?;
    check_lid_power(options)?;
    let dir = state_dir().map_err(StartError::Runtime)?;
    // Only a look: the session takes the lock itself.
    unless_running(&dir, || Ok(platform::lock_is_free(&dir)?.then_some(())))?;
    // On Linux, it stays here until the session has its own or has failed.
    let mut lid = options
        .lid
        .then(computer::take_lid)
        .transpose()
        .map_err(StartError::Lid)?;
    let runtime =
        |e: io::Error| StartError::Runtime(format!("Cannot start the background session: {e}."));
    let mut child = platform::spawn_detached(&options.to_hold_args(), &mut lid).map_err(runtime)?;
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = ask_status(&dir)
            && status.pid == child.id()
        {
            return Ok(Some(status));
        }
        if let Some(exit) = child.try_wait().map_err(runtime)? {
            return ended_early(&dir, child, exit);
        }
        thread::sleep(READY_POLL);
    }
    // A session that nobody knows about must not stay behind.
    let _ = child.kill();
    let _ = child.wait();
    Err(StartError::Runtime(format!(
        "The background session was not ready after {} seconds, so keepwake ended it. Try again.",
        READY_TIMEOUT.as_secs()
    )))
}

fn ended_early(
    dir: &Path,
    mut child: Child,
    exit: ExitStatus,
) -> Result<Option<Status>, StartError> {
    if exit.success() {
        return Ok(None);
    }
    let mut message = String::new();
    if let Some(stderr) = child.stderr.take() {
        let _ = stderr.take(MAX_ERROR_TEXT).read_to_string(&mut message);
    }
    let message = match message.trim() {
        "" => format!("The background session failed to start ({exit}). Try again."),
        text => text.to_owned(),
    };
    let code = exit.code().and_then(|code| u8::try_from(code).ok());
    Err(
        if code == Some(StartError::AlreadyRunning(None, None).exit_code()) {
            already_running(dir)
        } else if code == Some(StartError::Lid(String::new()).exit_code()) {
            StartError::Lid(message)
        } else {
            StartError::Runtime(message)
        },
    )
}

fn already_running(dir: &Path) -> StartError {
    let status = ask_status(dir).ok().flatten();
    let pid = status.as_ref().map(|status| status.pid);
    StartError::AlreadyRunning(status, pid.or_else(|| platform::lock_holder(dir)))
}

fn take_lock(dir: &Path) -> Result<platform::Lock, StartError> {
    unless_running(dir, || platform::lock(dir))
}

/// Tries `attempt` for a moment. `None` from it means that the lock is held.
fn unless_running<T>(
    dir: &Path,
    attempt: impl Fn() -> io::Result<Option<T>>,
) -> Result<T, StartError> {
    let deadline = Instant::now() + LOCK_PATIENCE;
    loop {
        let result = attempt().map_err(|e| StartError::Runtime(lock_error(dir, &e)))?;
        if let Some(value) = result {
            return Ok(value);
        }
        let error = already_running(dir);
        if matches!(error, StartError::AlreadyRunning(Some(_), _)) || Instant::now() >= deadline {
            return Err(error);
        }
        thread::sleep(EXIT_POLL);
    }
}

fn state_dir() -> Result<PathBuf, String> {
    computer::state_dir().map_err(|e| format!("Cannot use the state folder: {e}"))
}

fn lock_error(dir: &Path, e: &io::Error) -> String {
    format!("Cannot use the lock file in {}: {e}.", show_path(dir))
}

fn lock_is_free(dir: &Path) -> bool {
    platform::lock_is_free(dir).unwrap_or(false)
}

/// A session closes a connection without a reply when it exits, or when the request came too late.
/// The next attempt tells the two apart.
fn ask(dir: &Path, request: Request) -> io::Result<Option<String>> {
    let mut attempt = 1;
    loop {
        let error = match platform::request(dir, &request.line()) {
            Ok(Some(reply)) if reply.is_empty() => io::ErrorKind::ConnectionReset.into(),
            // Without a session, this is only the old socket of one that died.
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused && lock_is_free(dir) => {
                return Ok(None);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::NotConnected
                ) =>
            {
                e
            }
            result => return result,
        };
        if attempt == ASK_ATTEMPTS {
            return Err(error);
        }
        attempt += 1;
        thread::sleep(ASK_PAUSE);
    }
}

/// A session that hangs also gets a full queue, and then the OS refuses the connection.
fn is_silence(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::ConnectionRefused
    )
}

fn ask_status(dir: &Path) -> Result<Option<Status>, String> {
    ask(dir, Request::Status)
        .map_err(|e| {
            let why = if is_silence(&e) {
                " in time".to_owned()
            } else {
                format!(": {e}")
            };
            match platform::lock_holder(dir) {
                Some(pid) => format!(
                    "The running session (process {pid}) did not answer{why}. Try again, or end it \
                     with '{}'.",
                    kill_command(pid)
                ),
                None => format!("The running session did not answer{why}. Try again."),
            }
        })?
        .map(|reply| Status::parse(&reply))
        .transpose()
}

/// The running session, or `None`.
pub fn status() -> Result<Option<Status>, String> {
    ask_status(&state_dir()?)
}

/// True if the running session says that the desktop does not hold its request.
pub fn desktop_lost() -> bool {
    state_dir().is_ok_and(|dir| ask_desktop_lost(&dir))
}

fn ask_desktop_lost(dir: &Path) -> bool {
    matches!(ask(dir, Request::Desktop), Ok(Some(reply)) if reply == REPLY_LOST)
}

/// How the last session ended, if it ended early. The next session deletes this.
pub fn last_early_end() -> Result<Option<EarlyEnd>, String> {
    let dir = state_dir()?;
    Ok(early_end::load(&dir)
        // The report of a session that still runs is not true yet.
        .filter(|end| end.cause != Cause::Killed || lock_is_free(&dir)))
}

fn kill_command(pid: u32) -> String {
    if cfg!(windows) {
        format!("taskkill /F /PID {pid}")
    } else {
        format!("kill -9 {pid}")
    }
}

/// Stops the running session and waits until it has exited and the lid setting is back. Returns its PID,
/// or `None` if nothing ran. A lid setting without a guard stays changed: check `lid_left_changed` next.
pub fn stop() -> Result<Option<u32>, String> {
    let dir = state_dir()?;
    let started = Instant::now();
    let deadline = started + EXIT_TIMEOUT;
    let (pid, lid) = loop {
        match ask_status(&dir) {
            Ok(Some(status)) => break (Some(status.pid), status.lid),
            // A session that hangs may still read the request later, so it is sent anyway.
            Err(_) => break (platform::lock_holder(&dir), true),
            Ok(None) => {}
        }
        // The lock without a socket: a session starts or ends, or another command looks at the lock.
        if platform::lock_is_free(&dir).map_err(|e| lock_error(&dir, &e))? {
            return Ok(None);
        }
        if Instant::now() >= deadline {
            return Err(still_busy(platform::lock_holder(&dir)));
        }
        thread::sleep(EXIT_POLL);
    };
    let request = ask(&dir, Request::Stop(pid));
    // The session may end by itself at this moment, so the lock decides, not the reply. Another command
    // can take the lock at once, so a new holder also means that the session has ended.
    let has_ended = || {
        lock_is_free(&dir)
            || pid.is_some() && platform::lock_holder(&dir).is_some_and(|now| Some(now) != pid)
    };
    let limit = match &request {
        Err(e) if is_silence(e) => SILENCE_LIMIT.saturating_sub(started.elapsed()),
        _ => EXIT_TIMEOUT,
    };
    if !wait_until(limit, has_ended) {
        let who = pid.map_or(String::new(), |pid| format!(" (process {pid})"));
        let what = match request {
            Err(_) => "does not answer".to_owned(),
            Ok(_) => format!("did not exit within {} seconds", EXIT_TIMEOUT.as_secs()),
        };
        let how = how_to_end(&dir, pid);
        return Err(format!("The session{who} {what}. {how}"));
    }
    let guard_is_done = || !computer::lid_changed() || computer::lid_left_changed();
    if lid
        && !wait_until(LID_TIMEOUT, guard_is_done)
        // A new session can have changed the setting again. Its guard starts only after a restore.
        && !matches!(ask_status(&dir), Ok(Some(status)) if status.lid)
    {
        return Err(lid_not_back(false).into());
    }
    Ok(pid)
}

fn still_busy(pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!(
            "A session (process {pid}) is still starting or ending. Try again, or end it with '{}'.",
            kill_command(pid)
        ),
        None => "A session is still starting or ending. Try again.".into(),
    }
}

/// True if a lid guard runs that the given session of this user does not need.
pub fn other_guard_runs(session: Option<&Status>) -> bool {
    !session.is_some_and(|status| status.lid)
        && computer::lid_changed()
        && !computer::lid_left_changed()
}

/// Names a kill command only for the process that holds the lock now. Another one may have its number.
fn how_to_end(dir: &Path, pid: Option<u32>) -> String {
    match pid {
        Some(pid) if platform::lock_holder(dir) == Some(pid) => {
            format!("End it with '{}'.", kill_command(pid))
        }
        _ => "Try again.".into(),
    }
}

fn wait_until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(EXIT_POLL);
    }
    true
}

fn lid_not_back(guard_is_gone: bool) -> &'static str {
    if guard_is_gone {
        "The session ended, but its lid guard stopped before it restored the lid setting. Run \
         'keepwake stop' to restore it."
    } else {
        "The session ended, but the lid setting is not back yet, so this computer may stay awake \
         with the lid closed. The lid guard keeps trying. A full disk can cause this: free some \
         space, then run 'keepwake status' to check."
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::Settings;

    const START: u64 = 1_798_000_000;

    fn options(limit: Limit) -> StartOptions {
        StartOptions {
            limit,
            display: true,
            lid: false,
        }
    }

    const HOUR: u64 = 3_600;

    /// The three clocks of a computer, in seconds. Only `steady` ignores both a sleep and a change.
    struct Clocks {
        wall: u64,
        steady: u64,
        awake: u64,
    }

    impl Clocks {
        fn new() -> Self {
            Self {
                wall: START,
                steady: 5_000,
                awake: 0,
            }
        }

        fn run(&mut self, secs: u64) {
            self.awake += secs;
            self.sleep(secs);
        }

        fn sleep(&mut self, secs: u64) {
            self.wall += secs;
            self.steady += secs;
        }

        fn set(&mut self, change: i64) {
            self.wall = self.wall.checked_add_signed(change).unwrap();
        }

        fn timer(&self, limit: Limit) -> Timer {
            Timer::new(&limit, Duration::from_secs(self.steady))
        }

        fn left(&self, timer: &Timer) -> Option<u64> {
            timer
                .left(
                    Duration::from_secs(self.wall),
                    Duration::from_secs(self.steady),
                )
                .map(|left| left.as_secs())
        }
    }

    #[test]
    fn a_duration_counts_real_time_and_ignores_the_clock() {
        for change in [
            5 * HOUR as i64,
            -(5 * HOUR as i64),
            -(365 * 24 * HOUR as i64),
        ] {
            let mut clocks = Clocks::new();
            let timer = clocks.timer(Limit::For(8 * HOUR));
            clocks.run(60);
            clocks.set(change);
            assert_eq!(clocks.left(&timer), Some(8 * HOUR - 60), "{change}");
            clocks.sleep(3 * HOUR);
            assert_eq!(clocks.left(&timer), Some(5 * HOUR - 60), "{change}");
            clocks.sleep(6 * HOUR);
            assert_eq!(clocks.left(&timer), Some(0), "{change}");
        }
    }

    #[test]
    fn an_end_time_follows_the_clock_but_never_without_limit() {
        let mut clocks = Clocks::new();
        let timer = clocks.timer(Limit::Until(START + 4 * HOUR));
        clocks.run(HOUR);
        clocks.sleep(HOUR);
        assert_eq!(clocks.left(&timer), Some(2 * HOUR));
        clocks.set(-(HOUR as i64));
        assert_eq!(clocks.left(&timer), Some(3 * HOUR));
        clocks.set(3 * HOUR as i64);
        assert_eq!(clocks.left(&timer), Some(0));
        clocks.set(-(365 * 24 * HOUR as i64));
        clocks.run(duration::MAX_SECS - 2 * HOUR);
        assert_eq!(clocks.left(&timer), Some(0));
    }

    #[test]
    fn a_process_has_no_end_time() {
        let clocks = Clocks::new();
        let timer = clocks.timer(Limit::While(ProcessTarget::Pid(1)));
        assert_eq!(clocks.left(&timer), None);
    }

    #[test]
    fn the_steady_clock_runs() {
        let first = platform::steady_time();
        let started = Instant::now();
        thread::sleep(Duration::from_millis(50));
        let step = platform::steady_time() - first;
        assert!(step >= Duration::from_millis(49), "{step:?}");
        assert!(
            step <= started.elapsed() + Duration::from_millis(5),
            "{step:?}"
        );
    }

    #[test]
    fn only_a_lid_session_wakes_before_its_end() {
        let secs = Duration::from_secs;
        let now = secs(START);
        for (left, interval, expected) in [
            (Some(3_600), None, Some(3_600)),
            (None, None, None),
            (Some(3_600), Some(60), Some(60)),
            (Some(30), Some(60), Some(30)),
            (None, Some(60), Some(60)),
        ] {
            let wake = next_wake(now, left.map(secs), interval.map(secs));
            assert_eq!(wake, expected.map(|wait| now + secs(wait)));
        }
    }

    /// The OS counts its limit in time awake. A session looks at the clocks at its start, after a change
    /// of the clock and, with the lid setting on, each minute.
    #[test]
    fn the_time_limit_in_the_os_follows_the_end_of_the_session() {
        type Step = fn(&mut Clocks);
        let steps: [(Step, bool); 6] = [
            (|c| c.run(600), false),
            (|c| c.set(5 * HOUR as i64), true),
            (|c| c.set(-(9 * HOUR as i64)), true),
            (|c| c.sleep(2 * HOUR), false),
            (|c| c.run(60), true),
            (|c| c.run(HOUR), false),
        ];
        let margin = HANG_MARGIN.as_secs();
        for limit in [Limit::For(12 * HOUR), Limit::Until(START + 12 * HOUR)] {
            let mut clocks = Clocks::new();
            let timer = clocks.timer(limit);
            let mut released_at = 0;
            for (step, looks) in std::iter::once((|_: &mut Clocks| {}) as Step)
                .map(|start| (start, true))
                .chain(steps)
            {
                step(&mut clocks);
                let left = clocks.left(&timer).unwrap();
                if looks {
                    let secs = Duration::from_secs;
                    let new = new_time_limit(secs(clocks.awake), secs(left), secs(released_at));
                    released_at = new.map_or(released_at, |new| clocks.awake + new.as_secs());
                    // A session that hangs from here on ends near its time.
                    assert!(released_at - clocks.awake <= left + 2 * margin);
                }
                // A healthy session is never ended early.
                assert!(released_at - clocks.awake >= left);
            }
        }
    }

    #[test]
    fn the_time_limit_changes_only_when_it_no_longer_fits() {
        let secs = Duration::from_secs;
        let limit = |awake, left, released_at| {
            new_time_limit(secs(awake), secs(left), secs(released_at)).map(|l| l.as_secs())
        };
        assert_eq!(limit(0, 3_600, 0), Some(3_660));
        assert_eq!(limit(600, 3_000, 3_660), None);
        assert_eq!(limit(600, 2_970, 3_660), None);
        assert_eq!(limit(600, 3_030, 3_660), None);
    }

    #[test]
    fn low_battery_and_heat_end_a_lid_session() {
        let battery = |percent, on_ac| Some(Battery { percent, on_ac });
        assert_eq!(power_problem(10, None, None), None);
        assert_eq!(power_problem(10, battery(11, false), Some(false)), None);
        assert_eq!(power_problem(10, battery(3, true), None), None);
        assert_eq!(
            power_problem(10, battery(10, false), None),
            Some(EndReason::LowBattery(10))
        );
        assert_eq!(
            power_problem(10, battery(90, true), Some(true)),
            Some(EndReason::Overheating)
        );
    }

    /// Stands in for the computer. Each test runs in its own thread and sets its own.
    pub(super) mod computer {
        use super::*;
        use std::cell::RefCell;

        #[derive(Clone, Default)]
        pub struct Fake {
            pub dir: PathBuf,
            pub battery: Option<Battery>,
            pub overheating: Option<bool>,
            pub lid_changed: bool,
            pub lid_left_changed: bool,
            #[cfg(target_os = "macos")]
            pub guard_dies: bool,
        }

        thread_local! {
            static FAKE: RefCell<Option<Fake>> = const { RefCell::new(None) };
        }

        pub fn set(fake: Fake) {
            FAKE.set(Some(fake));
        }

        /// Fails if the test set nothing, so that no test reaches the real computer.
        fn fake() -> Fake {
            FAKE.with_borrow(Clone::clone).expect("no fake computer")
        }

        pub fn state_dir() -> io::Result<PathBuf> {
            Ok(fake().dir)
        }

        pub fn settings() -> Result<Settings, String> {
            Ok(Settings::default())
        }

        pub fn battery() -> Option<Battery> {
            fake().battery
        }

        pub fn overheating() -> Option<bool> {
            fake().overheating
        }

        /// The signals of the test program keep their default action.
        pub fn catch_end_signals() -> io::Result<()> {
            Ok(())
        }

        pub fn lid_changed() -> bool {
            fake().lid_changed
        }

        pub fn lid_left_changed() -> bool {
            fake().lid_left_changed
        }

        #[cfg(target_os = "macos")]
        pub fn take_lid() -> Result<LidBlock, String> {
            Ok(LidBlock::with_fake_guard(!fake().guard_dies))
        }

        #[cfg(not(target_os = "macos"))]
        pub fn take_lid() -> Result<LidBlock, String> {
            Err("no lid setting in tests".into())
        }
    }

    /// A real lock and socket in a folder of its own.
    #[cfg(unix)]
    struct TempDir(PathBuf);

    #[cfg(unix)]
    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = PathBuf::from(format!("/tmp/kws{}-{name}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    #[cfg(unix)]
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_running_lid_session_ends_on_low_battery_or_heat() {
        let dir = TempDir::new("power");
        let battery = |percent, on_ac| Some(Battery { percent, on_ac });
        for (power, reason) in [
            ((battery(10, false), None), EndReason::LowBattery(10)),
            ((battery(90, true), Some(true)), EndReason::Overheating),
            ((battery(10, true), Some(false)), EndReason::TimeUp),
        ] {
            let options = options(Limit::For(1));
            let end = wait_for_end(
                &mut Waiter::bind(&dir.0, None, None).unwrap(),
                &platform::SleepBlock::take(false).unwrap(),
                &Timer::new(&options.limit, platform::steady_time()),
                &mut options.status(1, clock::now()),
                Some(PowerCheck {
                    min_battery: 10,
                    interval: CHECK_INTERVAL,
                    read: || power,
                }),
            );
            assert_eq!(end, Ok(reason));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_lid_session_checks_the_power_again_and_again() {
        let dir = TempDir::new("again");
        let calls = std::cell::Cell::new(0);
        let read = || {
            calls.set(calls.get() + 1);
            // The fourth look finds a hot computer.
            (None, Some(calls.get() == 4))
        };
        let options = options(Limit::For(30));
        let started = Instant::now();
        let end = wait_for_end(
            &mut Waiter::bind(&dir.0, None, None).unwrap(),
            &platform::SleepBlock::take(false).unwrap(),
            &Timer::new(&options.limit, platform::steady_time()),
            &mut options.status(1, clock::now()),
            Some(PowerCheck {
                min_battery: 10,
                interval: Duration::from_millis(100),
                read,
            }),
        );
        assert_eq!((end, calls.get()), (Ok(EndReason::Overheating), 4));
        assert!(started.elapsed() >= Duration::from_millis(290));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_session_checks_the_power_and_saves_an_early_end() {
        let low = Some(Battery {
            percent: 5,
            on_ac: false,
        });
        for (name, battery, overheating, cause) in [
            ("low", low, None, Cause::Battery(5)),
            ("hot", None, Some(true), Cause::Heat),
        ] {
            let dir = TempDir::new(name);
            computer::set(computer::Fake {
                dir: dir.0.clone(),
                battery,
                overheating,
                ..Default::default()
            });
            let mut options = options(Limit::For(1));
            options.lid = true;
            let end = hold(&options, computer::take_lid, |_| {});
            assert_eq!(early_cause(&end), Some(cause));
            assert_eq!(early_end::load(&dir.0).map(|end| end.cause), Some(cause));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_start_that_fails_keeps_the_report_of_the_last_session() {
        let dir = TempDir::new("keep");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        let last = EarlyEnd {
            at: START,
            cause: Cause::Heat,
        };
        early_end::save(&dir.0, &last).unwrap();
        let mut options = options(Limit::For(1));
        options.lid = true;
        let end = hold(&options, || Err("cancelled".into()), |_| {});
        assert_eq!(end, Err(StartError::Lid("cancelled".into())));
        assert_eq!(early_end::load(&dir.0), Some(last));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_foreground_session_reports_a_lid_setting_that_is_not_back() {
        let mut options = options(Limit::For(1));
        options.lid = true;
        for (name, lid_changed, guard_dies) in [
            ("run0", false, false),
            // A later session has changed the setting again.
            ("run1", true, false),
            ("run2", true, true),
        ] {
            let dir = TempDir::new(name);
            computer::set(computer::Fake {
                dir: dir.0.clone(),
                lid_changed,
                guard_dies,
                ..Default::default()
            });
            let expected = if guard_dies {
                Err(StartError::Runtime(lid_not_back(false).into()))
            } else {
                Ok(EndReason::TimeUp)
            };
            assert_eq!(run(&options, |_| {}), expected);
        }
    }

    /// No process has this number.
    #[cfg(unix)]
    const NEXT_PID: u32 = 99_999_999;

    /// A session that ends on `stop`. `next` is the lid option of a session that takes the lock at once,
    /// and that session ends with the test.
    #[cfg(unix)]
    fn stop_with(name: &str, lid: bool, next: Option<bool>, lid_changed: bool) -> StopResult {
        let dir = TempDir::new(name);
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            lid_changed,
            ..Default::default()
        });
        let mut lock = Some(platform::lock(&dir.0).unwrap().unwrap());
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let mut first = options(Limit::For(60)).status(std::process::id(), clock::now());
        first.lid = lid;
        let done = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut status = first;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let Ok(Event::Request(mut client)) = waiter.wait(clock::after(EXIT_POLL))
                    else {
                        continue;
                    };
                    if !serve(&mut client, &status, false) {
                        continue;
                    }
                    let Some(lid) = next else {
                        break;
                    };
                    status.pid = NEXT_PID;
                    status.lid = lid;
                    std::fs::write(dir.0.join("lock"), format!("{NEXT_PID}\n")).unwrap();
                }
                drop((waiter, lock.take()));
            });
            let started = Instant::now();
            let result = stop();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            (result, started.elapsed())
        })
    }

    /// What `status` says about the display and the desktop in a session with this block.
    #[cfg(target_os = "linux")]
    pub(crate) fn desktop_in_status(name: &str, block: &platform::SleepBlock) -> (bool, bool) {
        let dir = TempDir::new(name);
        let options = options(Limit::For(60));
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                let mut status = options.status(1, clock::now());
                let timer = Timer::new(&options.limit, platform::steady_time());
                wait_for_end(
                    &mut waiter,
                    block,
                    &timer,
                    &mut status,
                    None::<PowerCheck<fn() -> (Option<Battery>, Option<bool>)>>,
                )
            });
            let status = ask_status(&dir.0).unwrap().unwrap();
            let lost = ask_desktop_lost(&dir.0);
            ask(&dir.0, Request::Stop(None)).unwrap();
            (status.display, lost)
        })
    }

    #[cfg(unix)]
    #[test]
    fn only_a_clear_answer_means_that_the_desktop_request_is_lost() {
        use std::io::Write;

        let dir = TempDir::new("desktop");
        // A session of a version without this request replies with an error.
        for (reply, lost) in [(REPLY_LOST, true), (REPLY_OK, false), (REPLY_ERROR, false)] {
            let socket = dir.0.join("ctl.sock");
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut client, _) = listener.accept().unwrap();
                    let mut line = [0; 8];
                    client.read_exact(&mut line).unwrap();
                    assert_eq!(&line, b"desktop\n");
                    client.write_all(reply.as_bytes()).unwrap();
                });
                assert_eq!(ask_desktop_lost(&dir.0), lost, "{reply}");
            });
            std::fs::remove_file(socket).unwrap();
        }
        assert!(!ask_desktop_lost(&dir.0), "no session");
    }

    #[cfg(unix)]
    type StopResult = (Result<Option<u32>, String>, Duration);

    #[cfg(unix)]
    #[test]
    fn stop_waits_for_the_lid_setting() {
        let stopped = Ok(Some(std::process::id()));
        assert_eq!(stop_with("lid0", true, None, false).0, stopped);
        let not_back = Err(lid_not_back(false).into());
        assert_eq!(stop_with("lid1", true, None, true).0, not_back);
    }

    /// The caller then restores the setting.
    #[cfg(unix)]
    #[test]
    fn stop_does_not_wait_for_a_guard_that_is_gone() {
        let dir = TempDir::new("gone");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            lid_changed: true,
            lid_left_changed: true,
            ..Default::default()
        });
        let lock = platform::lock(&dir.0).unwrap().unwrap();
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let mut running = options(Limit::For(60)).status(std::process::id(), clock::now());
        running.lid = true;
        let session = thread::spawn(move || {
            loop {
                if let Ok(Event::Request(mut client)) = waiter.wait(None)
                    && serve(&mut client, &running, false)
                {
                    break;
                }
            }
            drop((waiter, lock));
        });
        let started = Instant::now();
        assert_eq!(stop(), Ok(Some(std::process::id())));
        assert!(started.elapsed() < LID_TIMEOUT);
        session.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stop_does_not_wait_for_a_session_that_starts_at_once() {
        let stopped = Ok(Some(std::process::id()));
        let (result, time) = stop_with("next0", false, Some(false), false);
        assert_eq!(result, stopped);
        assert!(time < Duration::from_secs(5), "{time:?}");
        // The lid setting of the old session still counts.
        let not_back = Err(lid_not_back(false).into());
        assert_eq!(stop_with("next1", true, Some(false), true).0, not_back);
        // The new session changed the setting again, so nothing is wrong.
        assert_eq!(stop_with("next2", true, Some(true), true).0, stopped);
    }

    /// The first session ends by itself after it answered `status`, and the next one takes its place.
    #[cfg(unix)]
    #[test]
    fn stop_leaves_a_session_alone_that_started_after_the_look() {
        let dir = TempDir::new("race");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        let _lock = platform::lock(&dir.0).unwrap().unwrap();
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let mut status = options(Limit::For(60)).status(std::process::id(), clock::now());
        let done = std::sync::atomic::AtomicBool::new(false);
        thread::scope(|scope| {
            let next = scope.spawn(|| {
                let mut stopped = false;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let Ok(Event::Request(mut client)) = waiter.wait(clock::after(EXIT_POLL))
                    else {
                        continue;
                    };
                    stopped |= serve(&mut client, &status, false);
                    status.pid = NEXT_PID;
                    std::fs::write(dir.0.join("lock"), format!("{NEXT_PID}\n")).unwrap();
                }
                stopped
            });
            let result = stop();
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(result, Ok(Some(std::process::id())));
            assert!(!next.join().unwrap(), "the next session was stopped");
        });
    }

    /// A session empties the lock file before it writes its PID, and a full disk can refuse the PID.
    #[cfg(unix)]
    #[test]
    fn a_held_lock_without_a_pid_is_a_session() {
        let dir = TempDir::new("nopid");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        let lock = platform::lock(&dir.0).unwrap().unwrap();
        std::fs::write(dir.0.join("lock"), "").unwrap();
        early_end::save(
            &dir.0,
            &EarlyEnd {
                at: START,
                cause: Cause::Killed,
            },
        )
        .unwrap();
        assert_eq!(last_early_end(), Ok(None), "the session still runs");
        let error = start_background(&options(Limit::For(1))).unwrap_err();
        assert_eq!(error, StartError::AlreadyRunning(None, None));

        // The session opens its socket only after `stop` has looked.
        let running = options(Limit::For(60)).status(std::process::id(), clock::now());
        let session = thread::spawn({
            let dir = dir.0.clone();
            move || {
                thread::sleep(LOCK_PATIENCE);
                let mut waiter = Waiter::bind(&dir, None, None).unwrap();
                while let Ok(Event::Request(mut client)) = waiter.wait(None) {
                    if serve(&mut client, &running, false) {
                        break;
                    }
                }
                drop((waiter, lock));
            }
        });
        assert_eq!(stop(), Ok(Some(std::process::id())));
        session.join().unwrap();
        assert!(wait_until(LID_TIMEOUT, || stop() == Ok(None)));
        assert!(last_early_end().unwrap().is_some());
    }

    /// A full disk can refuse every change of the lock file, and so do these permissions.
    #[cfg(unix)]
    #[test]
    fn stop_and_status_need_no_change_of_the_lock_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("look");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            lid_changed: true,
            lid_left_changed: true,
            ..Default::default()
        });
        let lock = platform::lock(&dir.0).unwrap().unwrap();
        let file = dir.0.join("lock");
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o400)).unwrap();
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let mut running = options(Limit::For(60)).status(std::process::id(), clock::now());
        running.lid = true;
        let session = thread::spawn(move || {
            while let Ok(Event::Request(mut client)) = waiter.wait(None) {
                if serve(&mut client, &running, false) {
                    break;
                }
            }
            drop((waiter, lock));
        });
        let started = Instant::now();
        // After this answer, the command line restores the lid setting that a dead guard left.
        assert_eq!(stop(), Ok(Some(std::process::id())));
        assert!(started.elapsed() < Duration::from_secs(5));
        session.join().unwrap();
        // The socket of a session that was killed.
        drop(std::os::unix::net::UnixListener::bind(dir.0.join("ctl.sock")).unwrap());
        assert!(wait_until(LID_TIMEOUT, || stop() == Ok(None)));
        assert_eq!(status(), Ok(None));
        let text = std::fs::read_to_string(file).unwrap();
        assert_eq!(text, format!("{}\n", std::process::id()));
    }

    #[cfg(unix)]
    #[test]
    fn only_a_process_that_holds_the_lock_is_named_for_a_kill() {
        let dir = TempDir::new("kill");
        let me = std::process::id();
        assert_eq!(how_to_end(&dir.0, Some(me)), "Try again.");
        let _lock = platform::lock(&dir.0).unwrap();
        assert!(how_to_end(&dir.0, Some(me)).contains(&kill_command(me)));
        assert_eq!(how_to_end(&dir.0, Some(NEXT_PID)), "Try again.");
        assert_eq!(how_to_end(&dir.0, None), "Try again.");
        assert!(still_busy(Some(me)).contains(&kill_command(me)));
        assert!(!still_busy(None).contains("process"));
    }

    #[cfg(unix)]
    #[test]
    fn a_session_with_a_full_queue_does_not_answer() {
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixListener;

        unsafe extern "C" {
            fn listen(fd: std::ffi::c_int, backlog: std::ffi::c_int) -> std::ffi::c_int;
        }

        let dir = TempDir::new("full");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        let lock = platform::lock(&dir.0).unwrap().unwrap();
        // The session starts. It has no socket yet.
        assert_eq!(status(), Ok(None));
        let hung = UnixListener::bind(dir.0.join("ctl.sock")).unwrap();
        // SAFETY: the socket is open. A second call only makes the queue shorter.
        assert_eq!(unsafe { listen(hung.as_raw_fd(), 1) }, 0);
        // Each call leaves a connection in the queue.
        for _ in 0..5 {
            let error = status().unwrap_err();
            assert!(error.contains("did not answer in time"), "{error}");
            assert!(error.contains(&kill_command(std::process::id())), "{error}");
        }
        // The process died, and its socket file stays.
        drop((hung, lock));
        assert!(wait_until(LID_TIMEOUT, || status() == Ok(None)));
    }

    /// A held lock and a socket that never answers.
    #[cfg(unix)]
    #[test]
    fn a_frozen_session_is_reported_soon() {
        let dir = TempDir::new("frozen");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        let _lock = platform::lock(&dir.0).unwrap().unwrap();
        let _frozen = std::os::unix::net::UnixListener::bind(dir.0.join("ctl.sock")).unwrap();
        let kill = kill_command(std::process::id());
        let timed = |limit, ask: &dyn Fn() -> Option<String>| {
            let started = Instant::now();
            let error = ask();
            let time = started.elapsed();
            assert!(time <= Duration::from_secs(limit), "{time:?}: {error:?}");
            error
        };
        assert!(timed(3, &|| status().err()).unwrap().contains(&kill));
        assert!(timed(5, &|| stop().err()).unwrap().contains(&kill));
        timed(3, &|| {
            let error = start_background(&options(Limit::For(1))).unwrap_err();
            let me = Some(std::process::id());
            assert_eq!(error, StartError::AlreadyRunning(None, me));
            None
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_busy_session_is_not_a_frozen_one() {
        const BUSY: Duration = Duration::from_millis(1_500);
        let dir = TempDir::new("busy");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        let lock = platform::lock(&dir.0).unwrap().unwrap();
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let running = options(Limit::For(60)).status(std::process::id(), clock::now());
        let expected = running.clone();
        let session = thread::spawn(move || {
            loop {
                if let Ok(Event::Request(mut client)) = waiter.wait(None) {
                    thread::sleep(BUSY);
                    if serve(&mut client, &running, false) {
                        break;
                    }
                }
            }
            drop((waiter, lock));
        });
        assert_eq!(status(), Ok(Some(expected.clone())));
        let error = start_background(&options(Limit::For(1))).unwrap_err();
        let pid = expected.pid;
        assert_eq!(error, StartError::AlreadyRunning(Some(expected), Some(pid)));
        assert_eq!(stop(), Ok(Some(pid)));
        session.join().unwrap();
    }

    /// A starting session can wait for a password before it replaces the socket.
    #[cfg(unix)]
    #[test]
    fn an_old_socket_is_not_a_session_that_hangs() {
        let dir = TempDir::new("old");
        computer::set(computer::Fake {
            dir: dir.0.clone(),
            ..Default::default()
        });
        drop(std::os::unix::net::UnixListener::bind(dir.0.join("ctl.sock")).unwrap());
        let _starting = platform::lock(&dir.0).unwrap().unwrap();
        assert_eq!(status(), Ok(None));
    }

    #[test]
    fn a_guard_that_no_own_session_needs_is_reported() {
        let status = |lid| Status {
            lid,
            ..options(Limit::For(1)).status(1, START)
        };
        for (changed, left, session, expected) in [
            (true, false, None, true),
            (true, false, Some(false), true),
            (true, false, Some(true), false),
            (true, true, None, false),
            (false, false, None, false),
        ] {
            computer::set(computer::Fake {
                lid_changed: changed,
                lid_left_changed: left,
                ..Default::default()
            });
            assert_eq!(other_guard_runs(session.map(status).as_ref()), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_detached_session_that_ended_is_never_reported_as_running() {
        let run = |script| {
            let mut child = std::process::Command::new("/bin/sh")
                .args(["-c", script])
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let exit = child.wait().unwrap();
            ended_early(Path::new("/"), child, exit)
        };
        assert_eq!(run("exit 0"), Ok(None));
        assert_eq!(
            run("echo too hot >&2; exit 1"),
            Err(StartError::Runtime("too hot".into()))
        );
    }

    #[test]
    fn a_lid_setting_that_is_not_back_has_a_next_step() {
        assert!(lid_not_back(true).contains("'keepwake stop'"));
        let retry = lid_not_back(false);
        assert!(retry.contains("keeps trying") && retry.contains("'keepwake status'"));
    }

    #[test]
    fn a_wait_has_a_limit() {
        assert!(wait_until(Duration::ZERO, || true));
        assert!(!wait_until(EXIT_POLL, || false));
    }

    #[test]
    fn only_an_early_end_has_a_cause() {
        for (end, cause) in [
            (Ok(EndReason::TimeUp), None),
            (Ok(EndReason::Stopped), None),
            (Ok(EndReason::ProcessesExited), None),
            (Ok(EndReason::Terminated), Some(Cause::Killed)),
            (Ok(EndReason::GuardExited), Some(Cause::Guard)),
            (Ok(EndReason::LowBattery(9)), Some(Cause::Battery(9))),
            (Ok(EndReason::Overheating), Some(Cause::Heat)),
            (Err(StartError::Runtime("x".into())), Some(Cause::Error)),
        ] {
            assert_eq!(early_cause(&end), cause, "{end:?}");
        }
    }

    #[test]
    fn hold_arguments_round_trip() {
        for limit in [
            Limit::For(1),
            Limit::For(duration::MAX_SECS),
            Limit::Until(clock::now() + 60),
            Limit::While(ProcessTarget::Pid(77)),
            Limit::While(ProcessTarget::Name("a b 1".into())),
        ] {
            let options = options(limit);
            let args = options.to_hold_args();
            assert_eq!(args[0], HOLD);
            assert_eq!(StartOptions::from_hold_args(&args[1..]), Some(options));
        }
    }
}
