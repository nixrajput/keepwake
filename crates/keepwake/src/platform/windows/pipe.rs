use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_WRITE_ATTRIBUTES,
    FILE_WRITE_DATA, FILE_WRITE_EA, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_ANONYMOUS, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateWaitableTimerW, INFINITE, SetEvent, SetWaitableTimer,
    WaitForMultipleObjects, WaitForSingleObject,
};

use super::process::ProcessWatch;
use super::security::{Descriptor, check, own, pipe_belongs_to, user_sid, wide};
use super::{Event, LidBlock, console, pure};
use crate::clock;
use crate::platform::REPLY_TIMEOUT;
use crate::protocol::MAX_LINE;

const IO_TIMEOUT: Duration = Duration::from_millis(500);
/// How long the pipe of a session that just died may stay open.
const BIND_TIMEOUT: Duration = Duration::from_secs(1);
const BIND_RETRY: Duration = Duration::from_millis(10);
/// The second limit of a wait comes this much later than the timer.
const TIMER_FIRST: Duration = Duration::from_millis(1);
/// Read and write, but not FILE_CREATE_PIPE_INSTANCE, which FILE_GENERIC_WRITE contains.
const CLIENT_ACCESS: u32 =
    FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA;

/// Unique for a user and a state folder. The pipe name space is shared by the whole computer.
fn pipe_name(user: &str, dir: &Path) -> io::Result<Vec<u16>> {
    // FNV-1a, because the result must be equal in two different programs.
    let hash = wide(dir.canonicalize()?)
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, &unit| {
            (hash ^ u64::from(unit)).wrapping_mul(0x0100_0000_01b3)
        });
    Ok(wide(format!(r"\\.\pipe\keepwake-{user}-{hash:016x}")))
}

fn milliseconds_until(deadline: Instant) -> u32 {
    let left = deadline.saturating_duration_since(Instant::now());
    // u32::MAX means "no limit" to Windows.
    left.as_millis().min(u128::from(u32::MAX - 1)) as u32
}

/// A timer that stays signalled until it is set again.
fn new_timer() -> io::Result<OwnedHandle> {
    // SAFETY: null pointers mean default security and no name.
    unsafe { own(CreateWaitableTimerW(null(), 1, null())) }
}

/// The time is absolute, so it follows a change of the clock and also counts the time asleep.
fn set_timer(timer: &OwnedHandle, until: Duration) -> io::Result<()> {
    let time = pure::filetime(until);
    // SAFETY: the timer is open, and `time` is valid for the call. The last 0 lets the computer sleep on.
    check(unsafe { SetWaitableTimer(timer.as_raw_handle(), &time, 0, None, null(), 0) })
}

pub fn new_event() -> io::Result<OwnedHandle> {
    // SAFETY: null pointers mean default security and no name. The event is manual-reset.
    unsafe { own(CreateEventW(null(), 1, 0, null())) }
}

/// Runs one overlapped operation and returns the number of bytes. It cancels at the deadline.
fn timed(
    pipe: &OwnedHandle,
    deadline: Instant,
    start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
) -> io::Result<usize> {
    let event = new_event()?;
    let mut overlapped = OVERLAPPED {
        hEvent: event.as_raw_handle(),
        ..Default::default()
    };
    let (pipe, overlapped) = (pipe.as_raw_handle(), &raw mut overlapped);
    if let Err(e) = check(start(pipe, overlapped)) {
        if e.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(e);
        }
        // SAFETY: the event and the pipe are open, and `overlapped` belongs to the pending operation.
        unsafe {
            if WaitForSingleObject(event.as_raw_handle(), milliseconds_until(deadline))
                != WAIT_OBJECT_0
            {
                CancelIoEx(pipe, overlapped);
            }
        }
    }
    let mut bytes = 0;
    // SAFETY: the operation has started. The wait keeps its buffers alive until Windows is done with them.
    match check(unsafe { GetOverlappedResult(pipe, overlapped, &mut bytes, 1) }) {
        Err(e) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the other side did not answer in time",
        )),
        result => result.map(|()| bytes as usize),
    }
}

/// Returns 0 at end of file.
fn read(pipe: &OwnedHandle, buffer: &mut [u8], deadline: Instant) -> io::Result<usize> {
    let result = timed(pipe, deadline, |pipe, overlapped| {
        // SAFETY: `buffer` outlives the operation, because `timed` returns only after it ended.
        unsafe {
            ReadFile(
                pipe,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                overlapped,
            )
        }
    });
    match result {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(0),
        result => result,
    }
}

fn read_line(pipe: &OwnedHandle, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut buffer = [0; MAX_LINE];
    let mut length = 0;
    while length < MAX_LINE && !buffer[..length].contains(&b'\n') {
        match read(pipe, &mut buffer[length..], deadline)? {
            0 => break,
            n => length += n,
        }
    }
    Ok(buffer[..length].to_vec())
}

fn write(pipe: &OwnedHandle, data: &[u8], deadline: Instant) -> io::Result<()> {
    let written = timed(pipe, deadline, |pipe, overlapped| {
        // SAFETY: `data` outlives the operation, because `timed` returns only after it ended.
        unsafe {
            WriteFile(
                pipe,
                data.as_ptr(),
                data.len() as u32,
                std::ptr::null_mut(),
                overlapped,
            )
        }
    })?;
    if written == data.len() {
        Ok(())
    } else {
        Err(io::ErrorKind::WriteZero.into())
    }
}

/// A connected client. The DACL of the pipe lets in only the user of this process.
pub struct Conn {
    pipe: Arc<OwnedHandle>,
}

impl Conn {
    pub fn read_request(&mut self) -> io::Result<Vec<u8>> {
        read_line(&self.pipe, Instant::now() + IO_TIMEOUT)
    }

    pub fn reply(&mut self, line: &str) -> io::Result<()> {
        let deadline = Instant::now() + IO_TIMEOUT;
        write(&self.pipe, line.as_bytes(), deadline)?;
        // A disconnect discards what the client has not read, so wait until the client closes its end.
        // A client that keeps writing never makes `read` wait, so the loop checks the deadline too.
        while Instant::now() < deadline
            && read(&self.pipe, &mut [0; MAX_LINE], deadline).is_ok_and(|n| n > 0)
        {}
        Ok(())
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        // SAFETY: `pipe` is the open server end of a named pipe.
        unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
    }
}

#[derive(PartialEq)]
enum Listen {
    Idle,
    Pending,
    Connected,
}

pub struct Waiter {
    pipe: Arc<OwnedHandle>,
    /// Boxed, because Windows keeps its address while a connect is pending.
    connect: Box<OVERLAPPED>,
    /// The event in `connect`.
    connected: OwnedHandle,
    listen: Listen,
    watch: Option<ProcessWatch>,
    guard: Option<OwnedHandle>,
    timer: OwnedHandle,
}

impl Waiter {
    pub fn bind(
        dir: &Path,
        watch: Option<ProcessWatch>,
        lid: Option<&LidBlock>,
    ) -> io::Result<Self> {
        let guard = lid.map(LidBlock::guard_process).transpose()?;
        let user = user_sid()?;
        let connected = new_event()?;
        let connect = Box::new(OVERLAPPED {
            hEvent: connected.as_raw_handle(),
            ..Default::default()
        });
        let pipe = Arc::new(create_pipe(&pipe_name(&user, dir)?, &user)?);
        Ok(Self {
            pipe,
            connect,
            connected,
            listen: Listen::Idle,
            watch,
            guard,
            timer: new_timer()?,
        })
    }

    pub fn wait(&mut self, until: Option<Duration>) -> io::Result<Event> {
        if Arc::strong_count(&self.pipe) > 1 {
            return Err(io::Error::other("the previous request is still open"));
        }
        if let Some(until) = until {
            set_timer(&self.timer, until)?;
        }
        // A clock that is set back moves the timer, so the wait also ends after this much awake time.
        // shortcut: if the computer then also sleeps, the wait ends late, by the length of the sleep or
        // of the change at most. Watch for the resume of the computer if that matters.
        let deadline =
            until.map(|t| Instant::now() + t.saturating_sub(clock::since_epoch()) + TIMER_FIRST);
        loop {
            self.listen()?;
            // One live process is enough: the session ends when all of them have exited.
            // So the list never has more than 5 handles, for any number of processes.
            let process = match &mut self.watch {
                Some(watch) => match watch.running()? {
                    Some(process) => Some(process),
                    None => return Ok(Event::ProcessesExited),
                },
                None => None,
            };
            let guard = self.guard.as_ref().map(AsRawHandle::as_raw_handle);
            let ended = console::ended();
            let connected = self.connected.as_raw_handle();
            let timer = until.map(|_| self.timer.as_raw_handle());
            // The first signalled handle wins, so requests cannot hide the end of the session.
            let handles: Vec<HANDLE> = guard
                .into_iter()
                .chain(process)
                .chain(ended)
                .chain([connected])
                .chain(timer)
                .collect();
            // SAFETY: the array holds open handles that `self` owns.
            let result = unsafe {
                let count = handles.len() as u32;
                let limit = deadline.map_or(INFINITE, milliseconds_until);
                WaitForMultipleObjects(count, handles.as_ptr(), 0, limit)
            };
            match result {
                WAIT_TIMEOUT => return Ok(Event::Timeout),
                WAIT_FAILED => return Err(io::Error::last_os_error()),
                _ => {}
            }
            let signalled = handles.get((result - WAIT_OBJECT_0) as usize).copied();
            if signalled == Some(connected) && self.accept()? {
                return Ok(Event::Request(Conn {
                    pipe: self.pipe.clone(),
                }));
            }
            if signalled.is_some() && signalled == guard {
                return Ok(Event::GuardExited);
            }
            if signalled.is_some() && signalled == ended {
                return Ok(console::event());
            }
            if signalled.is_some() && signalled == timer {
                return Ok(Event::Timeout);
            }
        }
    }

    /// Starts to wait for a client, unless that is already in progress.
    fn listen(&mut self) -> io::Result<()> {
        while self.listen == Listen::Idle {
            // SAFETY: the pipe is open, and `connect` stays at its address until the operation ends.
            let result =
                check(unsafe { ConnectNamedPipe(self.pipe.as_raw_handle(), &mut *self.connect) });
            let code = result
                .as_ref()
                .err()
                .and_then(io::Error::raw_os_error)
                .map(|code| code as u32);
            match code {
                Some(ERROR_IO_PENDING) => self.listen = Listen::Pending,
                None | Some(ERROR_PIPE_CONNECTED) => {
                    // SAFETY: the event is open.
                    check(unsafe { SetEvent(self.connected.as_raw_handle()) })?;
                    self.listen = Listen::Connected;
                }
                // The client came and left before this call.
                Some(ERROR_NO_DATA) => self.disconnect()?,
                Some(_) => return result,
            }
        }
        Ok(())
    }

    /// Finishes a connect whose event is set. Returns false if the client has already left.
    fn accept(&mut self) -> io::Result<bool> {
        let pending = std::mem::replace(&mut self.listen, Listen::Idle) == Listen::Pending;
        if !pending {
            return Ok(true);
        }
        let mut bytes = 0;
        // SAFETY: `connect` belongs to the operation on this pipe that just ended.
        match check(unsafe {
            GetOverlappedResult(self.pipe.as_raw_handle(), &*self.connect, &mut bytes, 0)
        }) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => self.disconnect().map(|()| false),
            Err(e) => Err(e),
        }
    }

    fn disconnect(&self) -> io::Result<()> {
        // SAFETY: `pipe` is the open server end of a named pipe.
        check(unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) })
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if self.listen == Listen::Pending {
            let mut bytes = 0;
            // SAFETY: the operation is pending. The wait makes sure that Windows no longer uses `connect`.
            unsafe {
                CancelIoEx(self.pipe.as_raw_handle(), &*self.connect);
                GetOverlappedResult(self.pipe.as_raw_handle(), &*self.connect, &mut bytes, 1);
            }
        }
    }
}

fn create_pipe(name: &[u16], user: &str) -> io::Result<OwnedHandle> {
    let descriptor = Descriptor::new(&format!("O:{user}D:P(A;;{CLIENT_ACCESS:#x};;;{user})"))?;
    let deadline = Instant::now() + BIND_TIMEOUT;
    loop {
        // SAFETY: the name is NUL-terminated, and `descriptor` outlives the call.
        let pipe = unsafe {
            own(CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                MAX_LINE as u32,
                MAX_LINE as u32,
                0,
                &descriptor.attributes(),
            ))
        };
        match pipe {
            // The name exists. The caller holds the session lock, so it is not a live session.
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        e.kind(),
                        "another program uses the control pipe of keepwake. Restart Windows, then try again",
                    ));
                }
                std::thread::sleep(BIND_RETRY);
            }
            result => return result,
        }
    }
}

/// Sends one line to the running session. `None` = no session listens.
pub fn request(dir: &Path, line: &str) -> io::Result<Option<String>> {
    let user = user_sid()?;
    let name = pipe_name(&user, dir)?;
    let deadline = Instant::now() + REPLY_TIMEOUT;
    let Some(pipe) = connect(&name, deadline)? else {
        return Ok(None);
    };
    if !pipe_belongs_to(&pipe, &user)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another user answers on the control pipe of keepwake, so the reply is not used. Restart Windows",
        ));
    }
    write(&pipe, line.as_bytes(), deadline)?;
    let reply = read_line(&pipe, deadline)?;
    String::from_utf8(reply).map(Some).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the running session sent a damaged reply",
        )
    })
}

fn connect(name: &[u16], deadline: Instant) -> io::Result<Option<OwnedHandle>> {
    let path = String::from_utf16_lossy(&name[..name.len() - 1]);
    loop {
        // SECURITY_ANONYMOUS stops a false server from acting as this user.
        let pipe = OpenOptions::new()
            .access_mode(FILE_GENERIC_READ | FILE_WRITE_DATA)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_ANONYMOUS)
            .open(&path);
        let e = match pipe {
            Ok(pipe) => return Ok(Some(pipe.into())),
            Err(e) => e,
        };
        match e.raw_os_error().map(|code| code as u32) {
            Some(ERROR_FILE_NOT_FOUND) => return Ok(None),
            Some(ERROR_PIPE_BUSY) if Instant::now() < deadline => {
                // SAFETY: the name is NUL-terminated. The next open reports every failure of this call.
                // 0 would mean the default of the pipe, so wait at least 1 millisecond.
                unsafe { WaitNamedPipeW(name.as_ptr(), milliseconds_until(deadline).max(1)) };
            }
            Some(ERROR_PIPE_BUSY) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the running session is busy. Try again",
                ));
            }
            _ => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::ProcessTarget;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("keepwake-日本-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn serve(waiter: &mut Waiter, reply: &str) -> Vec<u8> {
        let Event::Request(mut conn) = waiter.wait(clock::after(Duration::from_secs(5))).unwrap()
        else {
            panic!("no request")
        };
        let line = conn.read_request().unwrap();
        conn.reply(reply).unwrap();
        line
    }

    #[test]
    fn request_and_reply_cross_the_pipe() {
        let dir = Folder::new("round-trip");
        assert_eq!(request(&dir.0, "status\n").unwrap(), None);
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        for _ in 0..3 {
            let path = dir.0.clone();
            let client = std::thread::spawn(move || request(&path, "status\n"));
            assert_eq!(serve(&mut waiter, "ok\n"), b"status\n");
            assert_eq!(client.join().unwrap().unwrap().as_deref(), Some("ok\n"));
        }
        drop(waiter);
        assert_eq!(request(&dir.0, "status\n").unwrap(), None);
    }

    #[test]
    fn silent_client_times_out_and_the_next_one_works() {
        let dir = Folder::new("silent");
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let name = pipe_name(&user_sid().unwrap(), &dir.0).unwrap();
        let _silent = connect(&name, Instant::now()).unwrap().unwrap();
        let path = dir.0.clone();
        let client = std::thread::spawn(move || request(&path, "stop\n"));
        let Event::Request(mut conn) = waiter.wait(clock::after(Duration::from_secs(5))).unwrap()
        else {
            panic!("no request")
        };
        let start = Instant::now();
        assert_eq!(
            conn.read_request().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(start.elapsed() < IO_TIMEOUT * 2);
        drop(conn);
        assert_eq!(serve(&mut waiter, "ok\n"), b"stop\n");
        assert_eq!(client.join().unwrap().unwrap().as_deref(), Some("ok\n"));
    }

    #[test]
    fn a_session_that_hangs_is_never_absent() {
        let dir = Folder::new("hangs");
        let _hung = Waiter::bind(&dir.0, None, None).unwrap();
        for _ in 0..3 {
            let error = request(&dir.0, "status\n").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        }
    }

    #[test]
    fn client_that_leaves_does_not_end_the_wait() {
        let dir = Folder::new("leaves");
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let name = pipe_name(&user_sid().unwrap(), &dir.0).unwrap();
        drop(connect(&name, Instant::now()).unwrap().unwrap());
        assert!(matches!(
            waiter
                .wait(clock::after(Duration::from_millis(100)))
                .unwrap(),
            Event::Timeout
        ));
        assert!(matches!(
            waiter
                .wait(clock::after(Duration::from_millis(100)))
                .unwrap(),
            Event::Timeout
        ));
    }

    #[test]
    fn second_server_is_refused() {
        let dir = Folder::new("second");
        let _first = Waiter::bind(&dir.0, None, None).unwrap();
        let error = Waiter::bind(&dir.0, None, None).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn long_request_is_cut_at_the_limit() {
        let dir = Folder::new("long");
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let path = dir.0.clone();
        let client = std::thread::spawn(move || request(&path, &"x".repeat(MAX_LINE * 2)));
        assert_eq!(serve(&mut waiter, "error\n").len(), MAX_LINE);
        let _ = client.join().unwrap();
    }

    #[test]
    fn client_that_keeps_writing_cannot_hold_the_session() {
        let dir = Folder::new("noisy");
        let mut waiter = Waiter::bind(&dir.0, None, None).unwrap();
        let name = pipe_name(&user_sid().unwrap(), &dir.0).unwrap();
        let client = std::thread::spawn(move || {
            let pipe = connect(&name, Instant::now()).unwrap().unwrap();
            let end = Instant::now() + IO_TIMEOUT * 6;
            while Instant::now() < end && write(&pipe, b"status\n", end).is_ok() {}
        });
        let start = Instant::now();
        serve(&mut waiter, "ok\n");
        assert!(start.elapsed() < IO_TIMEOUT * 4);
        client.join().unwrap();
    }

    #[test]
    fn more_than_64_processes_are_watched_to_the_last() {
        const COUNT: usize = 70;
        let dir = Folder::new("many");
        // A copy with its own name, so no other process matches, also in a second test run.
        let system = std::env::var_os("SystemRoot").unwrap();
        let name = format!("keepwake-test-{}", std::process::id());
        let program = dir.0.join(format!("{name}.exe"));
        std::fs::copy(PathBuf::from(system).join(r"System32\sort.exe"), &program).unwrap();
        let mut children: Vec<_> = (0..COUNT)
            .map(|_| {
                Command::new(&program)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let watch = ProcessWatch::new(&ProcessTarget::Name(name)).unwrap();
        let mut waiter = Waiter::bind(&dir.0, Some(watch), None).unwrap();
        for child in &mut children[1..] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert!(matches!(
            waiter
                .wait(clock::after(Duration::from_millis(200)))
                .unwrap(),
            Event::Timeout
        ));
        children[0].kill().unwrap();
        children[0].wait().unwrap();
        assert!(matches!(
            waiter.wait(clock::after(Duration::from_secs(5))).unwrap(),
            Event::ProcessesExited
        ));
    }
}
