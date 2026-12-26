use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int, c_long, c_void};
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

use super::{Event, ProcessTarget, REPLY_TIMEOUT, signals};
use crate::clock;
use crate::duration::{show, show_path};
use crate::protocol::MAX_LINE;

mod cf;
mod guard;
mod lid;
mod notice;
mod power_source;
use cf::{CfRef, Owned};
pub use lid::{LidBlock, lid_changed, lid_left_changed, restore_lid, run_lid_guard};
use notice::{CLOCK_SET, Notice};
pub use power_source::{battery, overheating};

const STATE_DIR: &str = "Library/Application Support/keepwake";
const LOCK_FILE: &str = "lock";
const SOCKET_FILE: &str = "ctl.sock";
/// The size of `sun_path`, which includes the NUL at the end.
const SOCKET_PATH_MAX: usize = 104;
/// The most text in the lock file: a process number and a newline.
const PID_TEXT_MAX: u64 = 16;

/// The most time that a silent client can hold up the session.
const CLIENT_TIMEOUT: Duration = Duration::from_millis(500);

const ASSERTION_NAME: &str = "keepwake: keeping the computer awake";
const NO_SYSTEM_SLEEP: &str = "PreventUserIdleSystemSleep";
const NO_DISPLAY_SLEEP: &str = "PreventUserIdleDisplaySleep";
const ASSERTION_LEVEL_ON: u32 = 255;
const ASSERTION_TIMEOUT: &str = "TimeoutSeconds";

const O_NOFOLLOW: c_int = 0x0100;
const EVFILT_READ: i16 = -1;
const EVFILT_PROC: i16 = -5;
const EVFILT_TIMER: i16 = -7;
const EV_ADD: u16 = 0x0001;
const EV_DELETE: u16 = 0x0002;
const NOTE_EXIT: u32 = 0x8000_0000;
const NOTE_NSECONDS: u32 = 0x0004;
const NOTE_ABSOLUTE: u32 = 0x0008;
const NOTE_MACH_CONTINUOUS_TIME: u32 = 0x0080;
const ESRCH: i32 = 3;
const PROC_PATH_MAX: usize = 4 * 1024;
const PROC_NAME_MAX: usize = 64;
const SIGTSTP: i32 = 18;
const SIGTTIN: i32 = 21;
const SIGTTOU: i32 = 22;
/// `pthread_fchdir_np` takes this to go back to the folder of the process.
const PROCESS_FOLDER: c_int = -1;
const CLOCK_MONOTONIC_RAW: c_int = 4;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: CfRef, level: u32, name: CfRef, id: *mut u32) -> c_int;
    fn IOPMAssertionSetProperty(id: u32, key: CfRef, value: CfRef) -> c_int;
    fn IOPMAssertionRelease(id: u32) -> c_int;
}

#[repr(C)]
struct Kevent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: *mut c_void,
}

#[repr(C)]
struct Timespec {
    seconds: i64,
    nanoseconds: c_long,
}

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

unsafe extern "C" {
    fn getuid() -> u32;
    fn getpeereid(fd: c_int, uid: *mut u32, gid: *mut u32) -> c_int;
    fn setsid() -> c_int;
    fn dup2(from: c_int, to: c_int) -> c_int;
    fn kqueue() -> c_int;
    fn kevent(
        kq: c_int,
        changes: *const Kevent,
        change_count: c_int,
        events: *mut Kevent,
        event_count: c_int,
        timeout: *const Timespec,
    ) -> c_int;
    fn proc_listallpids(buffer: *mut c_void, bytes: c_int) -> c_int;
    fn proc_name(pid: c_int, buffer: *mut c_void, bytes: u32) -> c_int;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, bytes: u32) -> c_int;
    fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    fn clock_gettime_nsec_np(clock: c_int) -> u64;
    fn strftime(buffer: *mut u8, max: usize, format: *const c_char, tm: *const Tm) -> usize;
}

fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

fn cf_string(text: &str) -> Result<Owned, String> {
    Owned::string(text).ok_or_else(|| "macOS could not create a text value. Try again.".into())
}

/// Ctrl+Z would stop the timer of a session, but not what keeps the computer awake.
fn ignore_stop_signals(numbers: &[i32]) {
    for number in numbers {
        // SAFETY: SIG_IGN is a valid handler for each of these signals.
        unsafe { guard::signal(*number, guard::SIG_IGN) };
    }
}

struct Assertion(u32);

impl Assertion {
    fn take(kind: &str) -> Result<Self, String> {
        let cf_kind = cf_string(kind)?;
        let cf_name = cf_string(ASSERTION_NAME)?;
        let mut id = 0;
        // SAFETY: both strings live through the call and id is a valid out pointer.
        let code = unsafe {
            IOPMAssertionCreateWithName(cf_kind.raw(), ASSERTION_LEVEL_ON, cf_name.raw(), &mut id)
        };
        if code != 0 {
            return Err(format!(
                "macOS refused the request to stay awake ({kind}, code 0x{code:08x}). Try again."
            ));
        }
        Ok(Self(id))
    }

    /// macOS then turns the assertion off after `limit`, also if this process hangs.
    fn end_after(&self, limit: Duration) -> Result<(), String> {
        let key = cf_string(ASSERTION_TIMEOUT)?;
        let seconds = Owned::number(limit.as_secs() as i64)
            .ok_or("macOS could not create a number. Try again.")?;
        // SAFETY: self.0 is an assertion of this process, and both values live through the call.
        let code = unsafe { IOPMAssertionSetProperty(self.0, key.raw(), seconds.raw()) };
        if code != 0 {
            return Err(format!(
                "macOS refused a time limit for the request to stay awake (code 0x{code:08x}). \
                 Try again."
            ));
        }
        Ok(())
    }
}

impl Drop for Assertion {
    fn drop(&mut self) {
        // SAFETY: self.0 is an assertion that this process created and has not released.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

/// Keeps the system awake until it is dropped. macOS also releases it when the process dies.
pub struct SleepBlock {
    system: Assertion,
    display: Option<Assertion>,
}

impl SleepBlock {
    /// From here on, this process also ignores the signals with which a terminal stops a program.
    pub fn take(display: bool) -> Result<Self, String> {
        ignore_stop_signals(&[SIGTSTP, SIGTTIN, SIGTTOU]);
        Ok(Self {
            system: Assertion::take(NO_SYSTEM_SLEEP)?,
            display: display
                .then(|| Assertion::take(NO_DISPLAY_SLEEP))
                .transpose()?,
        })
    }

    /// A second limit for a session that hangs. A later call replaces it.
    pub fn end_after(&self, limit: Duration) -> Result<(), String> {
        self.system.end_after(limit)?;
        self.display.as_ref().map_or(Ok(()), |d| d.end_after(limit))
    }
}

/// The single-session lock. The OS frees it when the process dies.
pub struct Lock {
    _file: File,
}

/// The state folder. Refuses a link, a folder of another user and a folder that others can open.
pub fn state_dir() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| {
            io::Error::other("HOME is not set to a full path. Set HOME, then try again.")
        })?;
    let dir = home.join(STATE_DIR);
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid() {
        return Err(io::Error::other(format!(
            "{} is not a folder that you own. Move it away, then try again.",
            show_path(&dir)
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "Other users can open {0}. Run: chmod 700 '{0}'",
            show_path(&dir)
        )));
    }
    Ok(dir)
}

pub fn lock(dir: &Path) -> io::Result<Option<Lock>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW)
        .open(dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = fs::remove_file(dir.join(SOCKET_FILE));
            // The number of an old session must never count for this one.
            file.set_len(0)?;
            // Only messages use the new number, so a failure here does not matter.
            let _ = writeln!(&file, "{}", std::process::id());
            Ok(Some(Lock { _file: file }))
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// The lock file if a session holds the lock, or `None` if the lock is free.
fn held_lock(dir: &Path) -> io::Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(dir.join(LOCK_FILE))
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => Ok(Some(file)),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

pub fn lock_is_free(dir: &Path) -> io::Result<bool> {
    held_lock(dir).map(|file| file.is_none())
}

/// The PID of the process that holds the lock. `None` if the lock is free or the PID is not readable.
pub fn lock_holder(dir: &Path) -> Option<u32> {
    let file = held_lock(dir).ok()??;
    let mut text = String::new();
    file.take(PID_TEXT_MAX).read_to_string(&mut text).ok()?;
    // Without its line end, the number is not complete.
    text.strip_suffix('\n')?.parse().ok()
}

struct Kqueue(OwnedFd);

impl Kqueue {
    fn new() -> io::Result<Self> {
        // SAFETY: kqueue takes no arguments; the result is checked below.
        let fd = unsafe { kqueue() };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is a new descriptor that nothing else owns.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    fn change(&self, ident: usize, filter: i16, flags: u16, fflags: u32) -> io::Result<()> {
        self.register(Kevent {
            ident,
            filter,
            flags,
            fflags,
            data: 0,
            udata: ptr::null_mut(),
        })
    }

    /// Replaces the last wake time. The timer also counts the time that the computer sleeps, but macOS
    /// works out its end only here. After a change of the clock, it needs a new call.
    // shortcut: small corrections of the clock do not move it either, so 10 ppm over 8 hours is 0.3 s,
    // set it again each hour if that matters.
    fn wake_at(&self, time: Duration) -> io::Result<()> {
        self.register(Kevent {
            ident: 0,
            filter: EVFILT_TIMER,
            flags: EV_ADD,
            fflags: NOTE_ABSOLUTE | NOTE_NSECONDS | NOTE_MACH_CONTINUOUS_TIME,
            data: time.as_nanos() as isize,
            udata: ptr::null_mut(),
        })
    }

    fn register(&self, change: Kevent) -> io::Result<()> {
        // SAFETY: change is one valid entry, and no events are requested.
        let result = unsafe {
            kevent(
                self.0.as_raw_fd(),
                &change,
                1,
                ptr::null_mut(),
                0,
                ptr::null(),
            )
        };
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn watch_read(&self, fd: RawFd) -> io::Result<()> {
        self.change(fd as usize, EVFILT_READ, EV_ADD, 0)
    }

    /// `None` also after a signal. No timeout means no limit.
    fn next(&self, timeout: Option<Duration>) -> io::Result<Option<Kevent>> {
        let timeout = timeout.map(|timeout| Timespec {
            seconds: timeout.as_secs() as i64,
            nanoseconds: timeout.subsec_nanos().into(),
        });
        let mut event = MaybeUninit::<Kevent>::uninit();
        // SAFETY: event has room for the one entry that is requested, and timeout is valid.
        let count = unsafe {
            kevent(
                self.0.as_raw_fd(),
                ptr::null(),
                0,
                event.as_mut_ptr(),
                1,
                timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
            )
        };
        match count {
            // SAFETY: the kernel filled one entry.
            1 => Ok(Some(unsafe { event.assume_init() })),
            0 => Ok(None),
            _ => match io::Error::last_os_error() {
                e if e.kind() == io::ErrorKind::Interrupted => Ok(None),
                e => Err(e),
            },
        }
    }
}

/// Watches processes for their exit. The kernel ties each watch to the process itself, so a new
/// process with a reused number never counts.
pub struct ProcessWatch {
    queue: Kqueue,
    target: ProcessTarget,
    alive: Vec<u32>,
}

impl ProcessWatch {
    pub fn new(target: &ProcessTarget) -> Result<Self, String> {
        if matches!(target, ProcessTarget::Pid(pid) if *pid == std::process::id()) {
            return Err("keepwake cannot wait for its own process. Give another one.".into());
        }
        let fail = |e: io::Error| format!("Cannot watch the process: {e}. Try again.");
        let mut watch = Self {
            queue: Kqueue::new().map_err(fail)?,
            target: target.clone(),
            alive: Vec::new(),
        };
        watch.look_up().map_err(fail)?;
        if watch.alive.is_empty() {
            return Err(match target {
                ProcessTarget::Pid(pid) => {
                    format!("No process has the number {pid}. Check it, then try again.")
                }
                ProcessTarget::Name(name) => format!(
                    "No process has the exact name '{}'. Check it, then try again.",
                    show(name)
                ),
            });
        }
        Ok(watch)
    }

    fn look_up(&mut self) -> io::Result<()> {
        match &self.target {
            ProcessTarget::Pid(pid) => {
                if self.add(*pid)? {
                    self.alive.push(*pid);
                }
            }
            ProcessTarget::Name(name) => {
                for pid in all_pids()? {
                    if pid == std::process::id() || !has_name(pid, name) || !self.add(pid)? {
                        continue;
                    }
                    // The number may belong to another process since the first check.
                    if has_name(pid, name) {
                        self.alive.push(pid);
                    } else {
                        let _ = self
                            .queue
                            .change(pid as usize, EVFILT_PROC, EV_DELETE, NOTE_EXIT);
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns false if the process does not exist.
    fn add(&self, pid: u32) -> io::Result<bool> {
        match self
            .queue
            .change(pid as usize, EVFILT_PROC, EV_ADD, NOTE_EXIT)
        {
            Ok(()) => Ok(true),
            Err(e) if e.raw_os_error() == Some(ESRCH) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Returns true when nothing is left to wait for.
    fn exited(&mut self, pid: u32) -> io::Result<bool> {
        self.alive.retain(|&p| p != pid);
        if self.alive.is_empty() && matches!(self.target, ProcessTarget::Name(_)) {
            self.look_up()?;
        }
        Ok(self.alive.is_empty())
    }
}

fn all_pids() -> io::Result<Vec<u32>> {
    // SAFETY: a null buffer asks only for the number of processes.
    let count = unsafe { proc_listallpids(ptr::null_mut(), 0) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    // Room for processes that start between the two calls.
    let mut pids = vec![0u32; count as usize + 256];
    let bytes = (pids.len() * size_of::<u32>()) as c_int;
    // SAFETY: the buffer has the given size in bytes.
    let count = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(count as usize);
    pids.retain(|&pid| pid != 0);
    Ok(pids)
}

fn has_name(pid: u32, name: &str) -> bool {
    let mut path = [0u8; PROC_PATH_MAX];
    // SAFETY: the buffer has the given size.
    let len = unsafe { proc_pidpath(pid as c_int, path.as_mut_ptr().cast(), PROC_PATH_MAX as u32) };
    let path = OsStr::from_bytes(&path[..len.max(0) as usize]);
    if Path::new(path).file_name() == Some(OsStr::new(name)) {
        return true;
    }
    let mut short = [0u8; PROC_NAME_MAX];
    // SAFETY: the buffer has the given size.
    let len = unsafe {
        proc_name(
            pid as c_int,
            short.as_mut_ptr().cast(),
            PROC_NAME_MAX as u32,
        )
    };
    len > 0 && &short[..len as usize] == name.as_bytes()
}

/// A client whose user is already verified.
pub struct Conn {
    stream: UnixStream,
}

impl Conn {
    pub fn read_request(&mut self) -> io::Result<Vec<u8>> {
        read_line(&mut self.stream, CLIENT_TIMEOUT)
    }

    pub fn reply(&mut self, line: &str) -> io::Result<()> {
        self.stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
        self.stream.write_all(line.as_bytes())
    }
}

/// Reads up to the first newline, `MAX_LINE` bytes or the end. The timeout covers the whole line,
/// so a client that sends one byte at a time cannot hold up the session.
fn read_line(stream: &mut UnixStream, timeout: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut line = Vec::with_capacity(MAX_LINE);
    let mut buffer = [0u8; MAX_LINE];
    while line.len() < MAX_LINE && !line.contains(&b'\n') {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match stream.set_read_timeout(Some(left)) {
            // macOS refuses this once the other side has closed. A read then cannot block.
            Err(e) if e.kind() != io::ErrorKind::InvalidInput => return Err(e),
            _ => {}
        }
        match stream.read(&mut buffer[..MAX_LINE - line.len()]) {
            Ok(0) => break,
            Ok(n) => line.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(line)
}

fn check_peer(stream: &UnixStream) -> io::Result<()> {
    let (mut peer_uid, mut peer_gid) = (u32::MAX, u32::MAX);
    // SAFETY: the descriptor is a live socket and both out pointers are valid.
    check(unsafe { getpeereid(stream.as_raw_fd(), &mut peer_uid, &mut peer_gid) })?;
    if peer_uid != uid() {
        return Err(io::Error::other("the other side belongs to another user"));
    }
    Ok(())
}

/// Runs `open` with a path to the socket that fits the limit for Unix sockets. In a long folder path,
/// only this thread enters the folder for a moment and uses the bare file name.
fn with_socket_path<T>(dir: &Path, open: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    type Chdir = unsafe extern "C" fn(*const c_char) -> c_int;
    type Fchdir = unsafe extern "C" fn(c_int) -> c_int;

    let socket = dir.join(SOCKET_FILE);
    if socket.as_os_str().len() < SOCKET_PATH_MAX {
        return open(&socket);
    }
    let find = |name| {
        guard::symbol(name).ok_or_else(|| {
            io::Error::other("the path of the folder is too long. Set HOME to a shorter path")
        })
    };
    // SAFETY: both types match the declarations in Apple's `pthread/private.h`, and neither is null.
    let (chdir, fchdir) = unsafe {
        (
            std::mem::transmute::<*mut c_void, Chdir>(find(c"pthread_chdir_np")?),
            std::mem::transmute::<*mut c_void, Fchdir>(find(c"pthread_fchdir_np")?),
        )
    };
    let path = CString::new(dir.as_os_str().as_bytes())?;
    // SAFETY: the path ends with a NUL byte.
    check(unsafe { chdir(path.as_ptr()) })?;
    let result = open(Path::new(SOCKET_FILE));
    // SAFETY: the call takes no pointer.
    check(unsafe { fchdir(PROCESS_FOLDER) })?;
    result
}

pub struct Waiter {
    queue: Kqueue,
    listener: UnixListener,
    socket: PathBuf,
    watch: Option<ProcessWatch>,
    clock: Notice,
}

impl Waiter {
    /// Call this only while holding the lock: any socket file left in the folder is then stale.
    pub fn bind(
        dir: &Path,
        watch: Option<ProcessWatch>,
        lid: Option<&LidBlock>,
    ) -> io::Result<Self> {
        Self::bind_with(dir, watch, lid, CLOCK_SET)
    }

    /// `clock_notice` is the notice that says that the clock was set.
    fn bind_with(
        dir: &Path,
        watch: Option<ProcessWatch>,
        lid: Option<&LidBlock>,
        clock_notice: &CStr,
    ) -> io::Result<Self> {
        let socket = dir.join(SOCKET_FILE);
        match fs::remove_file(&socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let queue = Kqueue::new()?;
        if let Some(watch) = &watch {
            queue.watch_read(watch.queue.0.as_raw_fd())?;
        }
        if let Some(stdout) = lid.and_then(LidBlock::guard_stdout) {
            queue.watch_read(stdout.as_raw_fd())?;
        }
        if let Some(signals) = signals::fd() {
            queue.watch_read(signals)?;
        }
        let clock = Notice::new(clock_notice)?;
        queue.watch_read(clock.fd)?;
        let listener = with_socket_path(dir, |path| UnixListener::bind(path))?;
        let waiter = Self {
            queue,
            listener,
            socket,
            watch,
            clock,
        };
        waiter.listener.set_nonblocking(true)?;
        waiter.queue.watch_read(waiter.listener.as_raw_fd())?;
        Ok(waiter)
    }

    pub fn wait(&mut self, until: Option<Duration>) -> io::Result<Event> {
        if let Some(until) = until {
            self.queue.wake_at(until)?;
        }
        let Some(event) = self.queue.next(None)? else {
            return Ok(Event::Timeout);
        };
        if event.filter == EVFILT_TIMER {
            return Ok(Event::Timeout);
        }
        let fd = event.ident as RawFd;
        if fd == self.listener.as_raw_fd() {
            return Ok(self.accept().map_or(Event::Timeout, Event::Request));
        }
        if Some(fd) == signals::fd() {
            return signals::event();
        }
        if fd == self.clock.fd {
            self.clock.take()?;
            return Ok(Event::Timeout);
        }
        if let Some(watch) = &mut self.watch
            && fd == watch.queue.0.as_raw_fd()
        {
            while let Some(exit) = watch.queue.next(Some(Duration::ZERO))? {
                if watch.exited(exit.ident as u32)? {
                    return Ok(Event::ProcessesExited);
                }
            }
            return Ok(Event::Timeout);
        }
        // The guard writes nothing after `ready`, so any event on its stdout means that it is gone.
        Ok(Event::GuardExited)
    }

    fn accept(&self) -> Option<Conn> {
        let (stream, _) = self.listener.accept().ok()?;
        // The stream inherits the non-blocking mode of the listener.
        stream.set_nonblocking(false).ok()?;
        check_peer(&stream).ok()?;
        Some(Conn { stream })
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}

pub fn request(dir: &Path, line: &str) -> io::Result<Option<String>> {
    let mut stream = match with_socket_path(dir, |path| UnixStream::connect(path)) {
        Ok(stream) => stream,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    exchange(&mut stream, line)
        .map(Some)
        .map_err(|e| match e.kind() {
            // macOS refuses socket options with this error once the other side has closed.
            io::ErrorKind::InvalidInput => io::ErrorKind::ConnectionReset.into(),
            _ => e,
        })
}

fn exchange(stream: &mut UnixStream, line: &str) -> io::Result<String> {
    check_peer(stream)?;
    stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
    stream.write_all(line.as_bytes())?;
    let reply = read_line(stream, REPLY_TIMEOUT)?;
    String::from_utf8(reply).map_err(|_| io::Error::other("the reply is not text"))
}

/// Moves the lid pipes into the child and closes this process's copies.
pub fn spawn_detached(args: &[OsString], lid: &mut Option<LidBlock>) -> io::Result<Child> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    let pipes = lid
        .take()
        .and_then(LidBlock::into_pipes)
        .map(lid::MovedPipes::new)
        .transpose()?;
    let fds = pipes.as_ref().map(lid::MovedPipes::numbers);
    let inherited = guard::open_descriptors()?;
    let mut command = Command::new(exe);
    command
        .args(args)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: the closure calls only setsid, fcntl and dup2, which are allowed between fork and exec.
    unsafe {
        command.pre_exec(move || {
            check(setsid())?;
            // A caller that waits for its pipe or its lock must not wait for the whole session.
            for fd in &inherited {
                if *fd > guard::STDERR {
                    // A number that was closed since the list was made only makes the call fail.
                    lid::fcntl(*fd, lid::F_SETFD, lid::FD_CLOEXEC);
                }
            }
            if let Some((stdin, stdout)) = fds {
                // dup2 clears close-on-exec on the copy, so only these two pass through exec.
                check(dup2(stdin, lid::GUARD_STDIN_FD))?;
                check(dup2(stdout, lid::GUARD_STDOUT_FD))?;
            }
            Ok(())
        });
    }
    command.spawn()
}

fn check(result: c_int) -> io::Result<()> {
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn local(epoch: u64) -> Option<Tm> {
    let time = i64::try_from(epoch).ok()?;
    let mut tm = MaybeUninit::<Tm>::uninit();
    // SAFETY: both pointers are valid, and localtime_r fills tm unless it returns null.
    unsafe {
        if localtime_r(&time, tm.as_mut_ptr()).is_null() {
            return None;
        }
        Some(tm.assume_init())
    }
}

/// The same clock as `mach_continuous_time`: it runs on while the computer sleeps.
pub fn steady_time() -> Duration {
    // SAFETY: the call takes a constant and changes nothing.
    Duration::from_nanos(unsafe { clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) })
}

/// Formats a Unix time in the local time zone, for example "2026-12-14 3:20:00 AM IST".
pub fn local_time(epoch: u64) -> String {
    const FORMAT: &CStr = c"%Y-%m-%d %-I:%M:%S %p %Z";
    let Some(tm) = local(epoch) else {
        return format!("@{epoch}");
    };
    let mut buffer = [0u8; 64];
    // SAFETY: the buffer has the given size, FORMAT ends with NUL, and tm is filled.
    let len = unsafe { strftime(buffer.as_mut_ptr(), buffer.len(), FORMAT.as_ptr(), &tm) };
    String::from_utf8_lossy(&buffer[..len]).into_owned()
}

pub fn next_local(hour: u8, minute: u8) -> Result<u64, String> {
    clock::next_match(clock::now(), hour, minute, |t| {
        local(t).map(|tm| (tm.tm_hour * 60 + tm.tm_min) as u32)
    })
    .ok_or_else(|| {
        "macOS could not work out the local time. Check the date and time settings.".into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    unsafe extern "C" {
        fn notify_post(name: *const c_char) -> u32;
    }

    /// Unix socket paths have a limit of 104 bytes, so the folder needs a short path.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = PathBuf::from(format!("/tmp/kwu{}-{name}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sleeper(seconds: &str) -> Child {
        Command::new("/bin/sleep").arg(seconds).spawn().unwrap()
    }

    /// Other tests start programs, and each one holds copies of all descriptors until its exec.
    /// So a closed lock or socket can stay open for a moment.
    fn soon(mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn event(waiter: &mut Waiter, timeout: Duration) -> Event {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match waiter.wait(clock::after(left)).unwrap() {
                Event::Timeout if !left.is_zero() => {}
                event => return event,
            }
        }
    }

    #[test]
    fn the_lock_has_one_holder() {
        let dir = TempDir::new("lock");
        let first = lock(&dir.0).unwrap();
        assert!(first.is_some());
        assert!(lock(&dir.0).unwrap().is_none());
        drop(first);
        soon(|| lock(&dir.0).unwrap().is_some());
    }

    #[test]
    fn the_lock_names_its_holder_only_while_it_is_held() {
        let dir = TempDir::new("holder");
        let file = dir.0.join(LOCK_FILE);
        assert_eq!(lock_holder(&dir.0), None);
        assert!(lock_is_free(&dir.0).unwrap() && !file.exists());
        fs::write(&file, "123456789\n").unwrap();
        assert_eq!(lock_holder(&dir.0), None);
        assert!(lock_is_free(&dir.0).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "123456789\n");
        // A copy of the descriptor from the last look can still hold the file, as `soon` explains.
        let mut held = None;
        soon(|| {
            held = lock(&dir.0).unwrap();
            held.is_some()
        });
        assert_eq!(lock_holder(&dir.0), Some(std::process::id()));
        assert!(!lock_is_free(&dir.0).unwrap());
        fs::write(dir.0.join(LOCK_FILE), "12").unwrap();
        assert_eq!(lock_holder(&dir.0), None, "a part of a number");
        drop(held);
        soon(|| lock_holder(&dir.0).is_none());
    }

    #[test]
    fn a_long_folder_path_leaves_the_folder_of_the_process() {
        let dir = TempDir::new("long");
        let long = dir.0.join("x".repeat(SOCKET_PATH_MAX));
        assert!(request(&long, "status\n").unwrap().is_none());
        fs::create_dir(&long).unwrap();
        let before = std::env::current_dir().unwrap();
        let mut waiter = Waiter::bind(&long, None, None).unwrap();
        assert_eq!(std::env::current_dir().unwrap(), before);
        let client = with_socket_path(&long, |path| UnixStream::connect(path)).unwrap();
        assert!(matches!(
            event(&mut waiter, Duration::from_secs(5)),
            Event::Request(_)
        ));
        drop((client, waiter));
        assert!(!long.join(SOCKET_FILE).exists());
    }

    #[test]
    fn the_end_of_the_guard_is_an_event() {
        let dir = TempDir::new("guard");
        let (_guard_stdin, stdin) = io::pipe().unwrap();
        let (stdout, guard_stdout) = io::pipe().unwrap();
        let block = LidBlock::from_pipes(lid::GuardPipes {
            stdin: stdin.into(),
            stdout: stdout.into(),
        });
        let mut waiter = Waiter::bind(&dir.0, None, Some(&block)).unwrap();
        let short = Duration::from_millis(100);
        assert!(matches!(event(&mut waiter, short), Event::Timeout));
        drop(guard_stdout);
        assert!(matches!(
            event(&mut waiter, Duration::from_secs(5)),
            Event::GuardExited
        ));
    }

    #[test]
    fn a_wait_ends_at_its_time() {
        let dir = TempDir::new("time");
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let until = clock::since_epoch() + Duration::from_millis(300);
        assert!(matches!(
            event(&mut waiter, Duration::from_millis(300)),
            Event::Timeout
        ));
        let late = clock::since_epoch().checked_sub(until).expect("too early");
        assert!(late < Duration::from_secs(5), "{late:?}");
        // A time in the past ends the wait at once.
        assert!(matches!(waiter.wait(Some(until)).unwrap(), Event::Timeout));
    }

    #[test]
    fn a_clock_change_ends_the_wait() {
        let dir = TempDir::new("clock");
        // The real notice would reach every program on this computer.
        let name = CString::new(format!("com.nixrajput.keepwake.{}", std::process::id())).unwrap();
        let mut waiter = Waiter::bind_with(&dir.0, None, None, &name).unwrap();
        for _ in 0..2 {
            // SAFETY: the name ends with a NUL byte.
            assert_eq!(unsafe { notify_post(name.as_ptr()) }, 0);
            let started = Instant::now();
            let hour = clock::after(Duration::from_secs(20));
            assert!(matches!(waiter.wait(hour).unwrap(), Event::Timeout));
            assert!(started.elapsed() < Duration::from_secs(10));
        }
        // Each notice ends one wait only.
        let started = Instant::now();
        let short = Duration::from_millis(300);
        assert!(matches!(
            waiter.wait(clock::after(short)).unwrap(),
            Event::Timeout
        ));
        assert!(started.elapsed() >= Duration::from_millis(290));
    }

    #[test]
    fn the_lock_file_cannot_be_a_link() {
        let dir = TempDir::new("link");
        let target = dir.0.join("target");
        std::os::unix::fs::symlink(&target, dir.0.join(LOCK_FILE)).unwrap();
        assert!(lock(&dir.0).is_err());
        assert!(!target.exists());
    }

    #[test]
    fn a_stale_socket_is_not_a_session_and_is_replaced() {
        let dir = TempDir::new("stale");
        assert!(request(&dir.0, "status\n").unwrap().is_none());
        drop(UnixListener::bind(dir.0.join(SOCKET_FILE)).unwrap());
        assert!(dir.0.join(SOCKET_FILE).exists());
        soon(|| {
            request(&dir.0, "status\n").is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
        });
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let client = UnixStream::connect(dir.0.join(SOCKET_FILE)).unwrap();
        assert!(matches!(
            event(&mut waiter, Duration::from_secs(5)),
            Event::Request(_)
        ));
        drop(client);
        drop(waiter);
        assert!(!dir.0.join(SOCKET_FILE).exists());
    }

    #[test]
    fn a_slow_client_cannot_hold_up_the_session() {
        let (mut client, server) = UnixStream::pair().unwrap();
        let feeder = std::thread::spawn(move || {
            while client.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let started = Instant::now();
        let mut conn = Conn { stream: server };
        assert!(conn.read_request().is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        conn.stream.shutdown(Shutdown::Both).unwrap();
        drop(conn);
        feeder.join().unwrap();
    }

    #[test]
    fn a_reply_is_read_after_the_sender_closed() {
        let (mut sender, mut receiver) = UnixStream::pair().unwrap();
        sender.write_all(b"ok\n").unwrap();
        drop(sender);
        assert_eq!(read_line(&mut receiver, CLIENT_TIMEOUT).unwrap(), b"ok\n");
    }

    #[test]
    fn a_long_request_is_cut() {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(&[b'x'; 500]).unwrap();
        let request = Conn { stream: server }.read_request().unwrap();
        assert_eq!(request.len(), MAX_LINE);
    }

    #[test]
    fn a_process_that_exits_before_the_wait_still_counts() {
        let dir = TempDir::new("exit");
        let mut child = sleeper("60");
        let watch = ProcessWatch::new(&ProcessTarget::Pid(child.id())).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let mut waiter = Waiter::bind(&dir.0, Some(watch), None).unwrap();
        assert!(matches!(
            event(&mut waiter, Duration::from_secs(5)),
            Event::ProcessesExited
        ));
    }

    #[test]
    fn a_process_that_is_gone_cannot_be_watched() {
        let mut child = sleeper("0");
        child.wait().unwrap();
        assert!(ProcessWatch::new(&ProcessTarget::Pid(child.id())).is_err());
        let name = ProcessTarget::Name("zz-no-such-process".into());
        assert!(ProcessWatch::new(&name).is_err());
    }

    #[test]
    fn keepwake_does_not_wait_for_itself() {
        let own = ProcessTarget::Pid(std::process::id());
        let error = ProcessWatch::new(&own).err().expect("a refusal");
        assert!(error.contains("its own process"), "{error}");
    }

    #[test]
    fn a_process_of_another_user_can_be_watched() {
        assert!(ProcessWatch::new(&ProcessTarget::Pid(1)).is_ok());
        assert!(ProcessWatch::new(&ProcessTarget::Name("launchd".into())).is_ok());
    }

    /// Runs in a copy of the test program, because macOS kills copies of its own programs.
    #[test]
    #[ignore = "helper process for a_name_waits_for_every_process_and_for_later_ones"]
    fn helper_that_waits() {
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn a_name_waits_for_every_process_and_for_later_ones() {
        let dir = TempDir::new("name");
        // The watch sees every process on this computer, so a second test run needs another name.
        let name = format!("kw-{}", std::process::id());
        let program = dir.0.join(&name);
        fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        let spawn = || {
            Command::new(&program)
                .args(["--ignored", "helper_that_waits"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        };
        let end = |mut child: Child| {
            child.kill().unwrap();
            child.wait().unwrap();
        };
        let (first, second) = (spawn(), spawn());
        let watch = ProcessWatch::new(&ProcessTarget::Name(name)).unwrap();
        assert_eq!(watch.alive.len(), 2);
        let mut waiter = Waiter::bind(&dir.0, Some(watch), None).unwrap();
        end(first);
        let short = Duration::from_millis(300);
        assert!(matches!(event(&mut waiter, short), Event::Timeout));
        let third = spawn();
        end(second);
        assert!(matches!(event(&mut waiter, short), Event::Timeout));
        end(third);
        assert!(matches!(
            event(&mut waiter, Duration::from_secs(5)),
            Event::ProcessesExited
        ));
    }

    #[test]
    fn local_times_agree() {
        for (hour, minute) in [(0, 0), (6, 30), (12, 0), (23, 59)] {
            let t = next_local(hour, minute).unwrap();
            let now = clock::now();
            assert!(t > now && t <= now + 25 * 3_600);
            let hour12 = if hour % 12 == 0 { 12 } else { hour % 12 };
            let half = if hour < 12 { "AM" } else { "PM" };
            let text = local_time(t);
            assert!(
                text.contains(&format!(" {hour12}:{minute:02}:00 {half} ")),
                "{text}"
            );
        }
    }
}
