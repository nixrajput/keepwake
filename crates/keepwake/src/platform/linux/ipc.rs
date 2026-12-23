use std::ffi::{c_int, c_ulong, c_void};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::alarm::Alarm;
use super::{Event, LidBlock, ProcessWatch, uid};
use crate::platform::{REPLY_TIMEOUT, signals};
use crate::protocol::MAX_LINE;

pub(super) const SOCKET: &str = "ctl.sock";
const READ_TIMEOUT: Duration = Duration::from_millis(500);

const POLLIN: i16 = 1;
const NO_LIMIT: c_int = -1;
const AF_UNIX: u16 = 1;
const SOCK_STREAM: c_int = 1;
const SOCK_NONBLOCK: c_int = 0o4000;
const SOCK_CLOEXEC: c_int = 0o2000000;
const SOL_SOCKET: c_int = 1;
const SO_PEERCRED: c_int = 17;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[repr(C)]
struct SockaddrUn {
    family: u16,
    path: [u8; 108],
}

#[repr(C)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: c_ulong, timeout_ms: c_int) -> c_int;
    fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int;
    #[link_name = "connect"]
    fn connect_to(fd: c_int, address: *const SockaddrUn, len: u32) -> c_int;
    fn getsockopt(fd: c_int, level: c_int, name: c_int, value: *mut c_void, len: *mut u32)
    -> c_int;
}

/// Says which of `fds` are readable, with one flag for each. With `wait`, at least one is.
pub(super) fn poll_readable(fds: &[RawFd], wait: bool) -> io::Result<Vec<bool>> {
    let mut list: Vec<PollFd> = fds
        .iter()
        .map(|&fd| PollFd {
            fd,
            events: POLLIN,
            revents: 0,
        })
        .collect();
    let ms = if wait { NO_LIMIT } else { 0 };
    // SAFETY: list holds list.len() valid entries for the whole call.
    if unsafe { poll(list.as_mut_ptr(), list.len() as c_ulong, ms) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(list.iter().map(|p| p.revents != 0).collect())
}

fn peer_is(stream: &UnixStream, owner: u32) -> bool {
    let mut cred = Ucred {
        pid: 0,
        uid: u32::MAX,
        gid: 0,
    };
    let mut len = size_of::<Ucred>() as u32;
    // SAFETY: the socket is open, and cred and len are valid for writes of the given size.
    let result = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    result == 0 && cred.uid == owner
}

/// Reads up to the first newline, the size limit or the end of the stream. The limit is for the whole read.
fn read_line(stream: &mut UnixStream, limit: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + limit;
    let mut buf = [0u8; MAX_LINE];
    let mut len = 0;
    while len < MAX_LINE && !buf[..len].contains(&b'\n') {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(e) => return Err(e),
        }
    }
    Ok(buf[..len].to_vec())
}

/// A client whose user is already verified.
pub struct Conn {
    stream: UnixStream,
}

impl Conn {
    pub fn read_request(&mut self) -> io::Result<Vec<u8>> {
        read_line(&mut self.stream, READ_TIMEOUT)
    }

    pub fn reply(&mut self, line: &str) -> io::Result<()> {
        self.stream.set_write_timeout(Some(READ_TIMEOUT))?;
        self.stream.write_all(line.as_bytes())
    }
}

pub struct Waiter {
    listener: UnixListener,
    socket: PathBuf,
    watch: Option<ProcessWatch>,
    pub(super) alarm: Alarm,
    /// The only user whose requests count.
    pub(super) owner: u32,
}

impl Waiter {
    // logind frees the lid lock by itself, so there is no guard to watch.
    pub fn bind(
        dir: &Path,
        watch: Option<ProcessWatch>,
        _lid: Option<&LidBlock>,
    ) -> io::Result<Self> {
        let socket = dir.join(SOCKET);
        match fs::remove_file(&socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            socket,
            watch,
            alarm: Alarm::new()?,
            owner: uid(),
        })
    }

    pub fn wait(&mut self, until: Option<Duration>) -> io::Result<Event> {
        if !self.alarm.set(until)? {
            return Ok(Event::Timeout);
        }
        loop {
            // `poll` skips a negative number.
            let signal = signals::fd().unwrap_or(-1);
            let mut fds = vec![self.listener.as_raw_fd(), self.alarm.fd(), signal];
            fds.extend(self.watch.iter().flat_map(ProcessWatch::fds));
            let ready = match poll_readable(&fds, true) {
                Ok(ready) => ready,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if ready[2] {
                return signals::event();
            }
            if let Some(watch) = &mut self.watch
                && watch.all_exited(&ready[3..])?
            {
                self.watch = None;
                return Ok(Event::ProcessesExited);
            }
            if ready[0] {
                match self.listener.accept() {
                    Ok((stream, _)) if peer_is(&stream, self.owner) => {
                        return Ok(Event::Request(Conn { stream }));
                    }
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e),
                }
            }
            if ready[1] {
                return Ok(Event::Timeout);
            }
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}

/// `UnixStream::connect` would wait without a limit while the queue of a session that hangs is full.
fn connect(path: &Path) -> io::Result<UnixStream> {
    let bytes = path.as_os_str().as_bytes();
    let mut address = SockaddrUn {
        family: AF_UNIX,
        path: [0; 108],
    };
    // The path ends with a NUL byte.
    if bytes.len() >= address.path.len() {
        return Err(io::Error::other("the path of the state folder is too long"));
    }
    address.path[..bytes.len()].copy_from_slice(bytes);
    let kind = SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC;
    // SAFETY: the call takes three integers and returns a new descriptor or -1.
    let fd = unsafe { socket(AF_UNIX.into(), kind, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a new descriptor that nothing else owns.
    let stream = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    // SAFETY: the socket is open, and `address` is valid for the given size.
    if unsafe { connect_to(fd, &address, size_of::<SockaddrUn>() as u32) } < 0 {
        return Err(io::Error::last_os_error());
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

pub fn request(dir: &Path, line: &str) -> io::Result<Option<String>> {
    request_as(dir, line, uid())
}

pub(super) fn request_as(dir: &Path, line: &str, owner: u32) -> io::Result<Option<String>> {
    let mut stream = match connect(&dir.join(SOCKET)) {
        Ok(stream) => stream,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !peer_is(&stream, owner) {
        return Err(io::Error::other("the session belongs to another user"));
    }
    stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
    stream.write_all(line.as_bytes())?;
    let reply = read_line(&mut stream, REPLY_TIMEOUT)?;
    String::from_utf8(reply)
        .map(Some)
        .map_err(|_| io::Error::other("the reply is not text"))
}
