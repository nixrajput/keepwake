use std::ffi::{CStr, CString, c_char, c_void};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub use super::guard::run_lid_guard;
use super::guard::{
    ERROR_PREFIX, LOCK, MARKER_DIR, READY, RESTORE_TIMEOUT, RESTORED, effective_uid,
};
use super::{O_NOFOLLOW, SIGTSTP, ignore_stop_signals};
use crate::duration::show_path;
use crate::platform::{GUARD_STOPPED, LID_NOT_BACK};

/// `spawn_detached` puts the two guard pipes on these numbers in the detached session.
/// `LidBlock::from_parent` adopts them and makes them close-on-exec again.
/// They are high so that they never replace a pipe that `Command` uses between fork and exec.
pub(super) const GUARD_STDIN_FD: i32 = 50;
pub(super) const GUARD_STDOUT_FD: i32 = 51;

const GUARD_COMMAND: &str = "__lid-guard";
const GUARD_PROCESS: &str = "keepwake";
const SUDO: &str = "/usr/bin/sudo";
const KEEP_AWAKE: Prompt = Prompt {
    sudo: "Password for %p, to keep this Mac awake with the lid closed: ",
    dialog: "keepwake needs to keep this Mac awake with the lid closed.\n\n",
};
const RESTORE: Prompt = Prompt {
    sudo: "Password for %p, to restore the lid setting of this Mac: ",
    dialog: "keepwake needs to restore the lid setting of this Mac.\n\n",
};
const MAX_REPLY: usize = 512;

pub(super) const F_SETFD: i32 = 2;
pub(super) const FD_CLOEXEC: i32 = 1;
const F_DUPFD_CLOEXEC: i32 = 67;
const SHUT_WR: i32 = 1;
const POLLIN: i16 = 1;

const ROOT: u32 = 0;
/// Members of these groups can become root without keepwake.
const ADMIN_GROUPS: [u32; 2] = [0, 80];
const WORLD_WRITE: u32 = 0o002;
const GROUP_WRITE: u32 = 0o020;
const STICKY: u32 = 0o1000;

/// launchd adopts the guard, because its launcher exits at once.
const LAUNCHD: u32 = 1;

const PROC_UID_ONLY: u32 = 4;
const PROC_SHORT_INFO: i32 = 13;
const COMM_LEN: usize = 16;
/// `PROC_FLAG_EXEC` from `sys/proc_info.h`.
const DID_EXEC: u32 = 0x4000;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

/// `struct proc_bsdshortinfo` from `sys/proc_info.h`.
#[repr(C)]
struct ProcShortInfo {
    pid: u32,
    parent: u32,
    group: u32,
    status: u32,
    comm: [u8; COMM_LEN],
    flags: u32,
    owners: [u32; 7],
}

unsafe extern "C" {
    pub(super) fn fcntl(fd: i32, command: i32, ...) -> i32;
    fn poll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
    fn shutdown(fd: i32, how: i32) -> i32;
    fn proc_listpids(kind: u32, info: u32, buffer: *mut c_void, size: i32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
}

/// Why keepwake asks for the password, as sudo and as the system dialog show it.
struct Prompt {
    sudo: &'static str,
    dialog: &'static str,
}

/// The pipes of a new guard, and the program that started it if somebody must wait for that program.
type NewGuard = (GuardPipes, Option<Child>);

/// Keeps the system awake with the lid closed until it is dropped.
pub struct LidBlock {
    /// `None` only after `into_pipes`, so that Drop then does nothing.
    pipes: Option<GuardPipes>,
}

pub(super) struct GuardPipes {
    /// Write end of the guard's stdin. Closing the last copy ends the guard.
    pub(super) stdin: OwnedFd,
    /// Read end of the guard's stdout. End of file means that the guard exited.
    pub(super) stdout: OwnedFd,
}

/// Copies of the two pipes with other numbers than the detached session uses, so that `dup2` cannot
/// replace one of them. `_taken` keeps those numbers in use, so that no pipe of `Command` gets one.
pub(super) struct MovedPipes {
    stdin: OwnedFd,
    stdout: OwnedFd,
    _taken: (GuardPipes, [OwnedFd; 2]),
}

impl MovedPipes {
    pub(super) fn new(pipes: GuardPipes) -> io::Result<Self> {
        let first = GUARD_STDIN_FD.min(GUARD_STDOUT_FD);
        let fill = [
            copy_from(&pipes.stdout, first)?,
            copy_from(&pipes.stdout, first)?,
        ];
        Ok(Self {
            stdin: pipes.stdin.try_clone()?,
            stdout: pipes.stdout.try_clone()?,
            _taken: (pipes, fill),
        })
    }

    pub(super) fn numbers(&self) -> (i32, i32) {
        (self.stdin.as_raw_fd(), self.stdout.as_raw_fd())
    }
}

/// A close-on-exec copy with the first free number from `lowest` on.
pub(super) fn copy_from(fd: &OwnedFd, lowest: i32) -> io::Result<OwnedFd> {
    // SAFETY: the descriptor is open, and the result is checked below.
    let copy = unsafe { fcntl(fd.as_raw_fd(), F_DUPFD_CLOEXEC, lowest) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `copy` is a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

impl LidBlock {
    pub fn take() -> Result<Self, String> {
        // sudo gets this from its parent. Ctrl+Z at its password prompt then only repeats the prompt.
        ignore_stop_signals(&[SIGTSTP]);
        Self::take_from(start_guard)
    }

    fn take_from(start: impl FnOnce(&Prompt) -> Result<NewGuard, String>) -> Result<Self, String> {
        let (pipes, launcher) = start(&KEEP_AWAKE)?;
        Self::wait_ready(pipes, launcher)
    }

    /// Waits without a limit, because a person may be typing a password.
    pub(super) fn wait_ready(pipes: GuardPipes, launcher: Option<Child>) -> Result<Self, String> {
        let reply = read_line(pipes.stdout.as_fd(), None);
        match reply {
            Ok(Some(line)) if line == READY => {
                reap(launcher);
                Ok(Self { pipes: Some(pipes) })
            }
            reply => Err(problem(reply, launcher)),
        }
    }

    pub fn from_parent() -> Result<Self, String> {
        Ok(Self {
            pipes: Some(GuardPipes {
                stdin: adopt(GUARD_STDIN_FD)?,
                stdout: adopt(GUARD_STDOUT_FD)?,
            }),
        })
    }

    #[cfg(test)]
    pub(super) fn from_pipes(pipes: GuardPipes) -> Self {
        Self { pipes: Some(pipes) }
    }

    /// A thread that plays a guard. It restores the setting, or it dies before that.
    #[cfg(test)]
    pub fn with_fake_guard(restores: bool) -> Self {
        let (mut guard_stdin, stdin) = io::pipe().unwrap();
        let (stdout, mut guard_stdout) = io::pipe().unwrap();
        std::thread::spawn(move || {
            let _ = guard_stdin.read(&mut [0]);
            if restores {
                let _ = writeln!(guard_stdout, "{RESTORED}");
            }
        });
        Self::from_pipes(GuardPipes {
            stdin: stdin.into(),
            stdout: stdout.into(),
        })
    }

    pub fn restore(mut self) -> bool {
        self.end()
    }

    fn end(&mut self) -> bool {
        let Some(pipes) = self.pipes.take() else {
            return true;
        };
        let result = pipes.finish(None, Some(Instant::now() + RESTORE_TIMEOUT));
        if let Err(e) = &result {
            let _ = writeln!(io::stderr(), "keepwake: {LID_NOT_BACK} {e}");
        }
        result.is_ok()
    }

    /// `Waiter` watches this for end of file.
    pub(super) fn guard_stdout(&self) -> Option<BorrowedFd<'_>> {
        self.pipes.as_ref().map(|p| p.stdout.as_fd())
    }

    /// `spawn_detached` moves the pipes into the detached session. The guard continues.
    pub(super) fn into_pipes(mut self) -> Option<GuardPipes> {
        self.pipes.take()
    }
}

impl Drop for LidBlock {
    fn drop(&mut self) {
        self.end();
    }
}

impl GuardPipes {
    /// Ends the guard and waits until it says that the setting is restored.
    pub(super) fn finish(
        self,
        launcher: Option<Child>,
        deadline: Option<Instant>,
    ) -> Result<(), String> {
        // The dialog route has one socket for both directions, so closing one copy sends no end of file.
        // SAFETY: the descriptor is open. On a pipe the call fails and changes nothing.
        unsafe { shutdown(self.stdin.as_raw_fd(), SHUT_WR) };
        drop(self.stdin);
        loop {
            match read_line(self.stdout.as_fd(), deadline) {
                Ok(Some(line)) if line == READY => {}
                Ok(Some(line)) if line == RESTORED => {
                    reap(launcher);
                    return Ok(());
                }
                reply => return Err(problem(reply, launcher)),
            }
        }
    }
}

/// The guard left its launcher before it replied, so this wait is short.
fn reap(launcher: Option<Child>) -> Option<ExitStatus> {
    launcher?.wait().ok()
}

fn problem(reply: io::Result<Option<String>>, launcher: Option<Child>) -> String {
    match reply {
        Ok(Some(line)) => line.strip_prefix(ERROR_PREFIX).map_or_else(
            || "The lid guard sent a reply that is not valid. Try again.".into(),
            str::to_string,
        ),
        Ok(None) if reap(launcher).is_some_and(|status| !status.success()) => {
            "The lid setting needs administrator rights, and sudo did not give them. Try again."
                .into()
        }
        Ok(None) => GUARD_STOPPED.into(),
        Err(e) => format!("Cannot read from the lid guard: {e}."),
    }
}

/// Starts the guard as root. sudo asks for the password if there is a terminal, and macOS asks in its
/// own dialog if there is none. The dialog route has no launcher to wait for.
fn start_guard(prompt: &Prompt) -> Result<NewGuard, String> {
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| format!("Cannot find the keepwake program file: {e}."))?;
    if effective_uid() == ROOT {
        return spawn_guard(Command::new(&exe).arg(GUARD_COMMAND));
    }
    refuse_replaceable(&exe)?;
    if File::open("/dev/tty").is_err() {
        return Ok((dialog::start_guard(&exe, prompt.dialog)?, None));
    }
    // sudo closes every descriptor above stderr and resets the environment.
    spawn_guard(
        Command::new(SUDO)
            .env_clear()
            .args(["-p", prompt.sudo, "--"])
            .arg(&exe)
            .arg(GUARD_COMMAND),
    )
}

fn spawn_guard(command: &mut Command) -> Result<NewGuard, String> {
    let failed = |e: io::Error| format!("Cannot start the lid guard: {e}.");
    let (guard_stdin, stdin) = io::pipe().map_err(failed)?;
    let (stdout, guard_stdout) = io::pipe().map_err(failed)?;
    let child = command
        .stdin(guard_stdin)
        .stdout(guard_stdout)
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(failed)?;
    // The command keeps the guard's pipe ends open, and an open copy would hide the end of file.
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let pipes = GuardPipes {
        stdin: stdin.into(),
        stdout: stdout.into(),
    };
    Ok((pipes, Some(child)))
}

/// True while the lid setting is changed, with or without a guard. Any user can call this and
/// `lid_left_changed`, because they only look for the folder and list processes.
pub fn lid_changed() -> bool {
    fs::symlink_metadata(MARKER_DIR).is_ok()
}

/// True if an earlier session left the lid setting changed: a marker exists and no guard runs.
pub fn lid_left_changed() -> bool {
    left_changed(Path::new(MARKER_DIR), effective_uid() == ROOT)
}

pub(super) fn left_changed(marker_dir: &Path, can_open: bool) -> bool {
    fs::symlink_metadata(marker_dir).is_ok()
        && !if can_open {
            guard_holds_lock(marker_dir)
        } else {
            guard_is_listed()
        }
}

/// Starts a guard whose session has already ended. It restores the saved value and exits.
pub fn restore_lid() -> Result<(), String> {
    restore_from(start_guard)
}

fn restore_from(start: impl FnOnce(&Prompt) -> Result<NewGuard, String>) -> Result<(), String> {
    let (pipes, launcher) = start(&RESTORE)?;
    pipes.finish(launcher, None).map_err(|e| {
        if lid_changed() && !lid_left_changed() {
            format!("{e} The lid guard keeps trying. Run 'keepwake status' to check it.")
        } else {
            e
        }
    })
}

/// The exact answer, but only root can open the folder.
fn guard_holds_lock(marker_dir: &Path) -> bool {
    OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(marker_dir.join(LOCK))
        .is_ok_and(|lock| matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

/// Only root can start a process that belongs to root, so another user cannot fake a live guard.
fn guard_is_listed() -> bool {
    let own_name = program_name(std::env::current_exe());
    let mut pids = vec![0i32; 8192];
    let size = size_of_val(pids.as_slice()) as i32;
    // SAFETY: `size` is the byte size of the buffer.
    let used = unsafe { proc_listpids(PROC_UID_ONLY, ROOT, pids.as_mut_ptr().cast(), size) };
    pids.truncate(used.max(0) as usize / size_of::<i32>());
    pids.into_iter()
        .filter_map(process_info)
        .any(|info| is_guard(&info, &own_name))
}

/// The guard starts from the real file, also if a link started this process.
fn program_name(exe: io::Result<PathBuf>) -> Vec<u8> {
    exe.and_then(fs::canonicalize)
        .ok()
        .and_then(|exe| Some(exe.file_name()?.as_bytes().to_vec()))
        .unwrap_or_else(|| GUARD_PROCESS.into())
}

/// A command that root runs has the same name, but a shell or sudo as its parent. The guard left both.
/// A background session of root did too, but it is a new program, and the guard is only a fork.
fn is_guard(info: &ProcShortInfo, own_name: &[u8]) -> bool {
    let has_name = |name: &[u8]| info.name() == &name[..name.len().min(COMM_LEN - 1)];
    info.pid != std::process::id()
        && info.parent == LAUNCHD
        && info.group == info.pid
        && info.flags & DID_EXEC == 0
        && (has_name(GUARD_PROCESS.as_bytes()) || has_name(own_name))
}

impl ProcShortInfo {
    fn name(&self) -> &[u8] {
        self.comm.split(|b| *b == 0).next().unwrap_or_default()
    }
}

fn process_info(pid: i32) -> Option<ProcShortInfo> {
    let mut info = std::mem::MaybeUninit::<ProcShortInfo>::uninit();
    let size = size_of::<ProcShortInfo>() as i32;
    // SAFETY: `size` is the size of `info`, and `info` is read only if the call filled all of it.
    unsafe {
        if proc_pidinfo(pid, PROC_SHORT_INFO, 0, info.as_mut_ptr().cast(), size) != size {
            return None;
        }
        Some(info.assume_init())
    }
}

fn adopt(fd: i32) -> Result<OwnedFd, String> {
    let missing = || "The session did not receive the lid guard. Start it again.".to_string();
    // SAFETY: ManuallyDrop never closes the descriptor. A closed number only makes the call fail.
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd) });
    let kind = file.metadata().map_err(|_| missing())?.file_type();
    // SAFETY: the descriptor is open.
    if !(kind.is_fifo() || kind.is_socket()) || unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) } < 0 {
        return Err(missing());
    }
    // SAFETY: the parent put this descriptor here for this one owner.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// `None` = end of file before a full line.
fn read_line(fd: BorrowedFd, deadline: Option<Instant>) -> io::Result<Option<String>> {
    // SAFETY: ManuallyDrop never closes the borrowed descriptor.
    let mut file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd.as_raw_fd()) });
    let mut line = Vec::new();
    let mut byte = [0u8];
    while line.len() < MAX_REPLY {
        if let Some(deadline) = deadline {
            wait_readable(fd, deadline)?;
        }
        match file.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) if byte[0] == b'\n' => {
                return String::from_utf8(line)
                    .map(Some)
                    .map_err(|_| io::Error::other("the reply is not text"));
            }
            Ok(_) => line.push(byte[0]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("the reply is too long"))
}

fn wait_readable(fd: BorrowedFd, deadline: Instant) -> io::Result<()> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left == Duration::ZERO {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut entry = PollFd {
            fd: fd.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        // SAFETY: `entry` is one valid pollfd for the length of the call.
        let count = unsafe { poll(&mut entry, 1, left.as_millis() as i32 + 1) };
        if count > 0 {
            return Ok(());
        }
        if count < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
}

/// Root is about to run this file. Refuses it if a different user who is not an administrator could
/// replace it, or any folder above it.
fn refuse_replaceable(exe: &Path) -> Result<(), String> {
    for path in exe.ancestors() {
        let meta = fs::symlink_metadata(path)
            .map_err(|e| format!("Cannot check {}: {e}.", show_path(path)))?;
        let mode = meta.mode();
        let writable = mode & WORLD_WRITE != 0
            || mode & GROUP_WRITE != 0 && !ADMIN_GROUPS.contains(&meta.gid());
        // In a sticky folder, only the owner of an entry can replace it.
        let protected = meta.is_dir() && mode & STICKY != 0;
        if ![ROOT, effective_uid()].contains(&meta.uid()) || writable && !protected {
            return Err(format!(
                "keepwake does not run as root from {}, because another user can change {}. \
                 Move keepwake to a folder that only you can change.",
                show_path(exe),
                show_path(path)
            ));
        }
    }
    Ok(())
}

/// The system password dialog, for a start with no terminal. The function is deprecated, but it is the
/// only one that needs no installed root service, shows Apple's own dialog and returns a pipe.
mod dialog {
    use super::*;

    const SECURITY: &CStr = c"/System/Library/Frameworks/Security.framework/Security";
    const RTLD_LAZY: i32 = 1;
    const RIGHT_EXECUTE: &CStr = c"system.privilege.admin";
    const ENVIRONMENT_PROMPT: &CStr = c"prompt";
    const FLAG_DEFAULTS: u32 = 0;
    const FLAG_INTERACTION: u32 = 1;
    const FLAG_EXTEND: u32 = 2;
    const FLAG_PREAUTHORIZE: u32 = 16;
    const FLAG_DESTROY: u32 = 8;
    const ERR_CANCELED: i32 = -60006;
    const ERR_NO_INTERACTION: i32 = -60007;

    #[repr(C)]
    struct Item {
        name: *const c_char,
        length: usize,
        value: *const c_void,
        flags: u32,
    }

    #[repr(C)]
    struct ItemSet {
        count: u32,
        items: *const Item,
    }

    type Auth = *const c_void;
    type Create = unsafe extern "C" fn(*const ItemSet, *const ItemSet, u32, *mut Auth) -> i32;
    type CopyRights =
        unsafe extern "C" fn(Auth, *const ItemSet, *const ItemSet, u32, *mut *mut ItemSet) -> i32;
    type Execute = unsafe extern "C" fn(
        Auth,
        *const c_char,
        u32,
        *const *const c_char,
        *mut *mut c_void,
    ) -> i32;
    type Free = unsafe extern "C" fn(Auth, u32) -> i32;

    unsafe extern "C" {
        fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
        fn fileno(file: *mut c_void) -> i32;
        fn fclose(file: *mut c_void) -> i32;
    }

    pub(super) struct Api {
        create: Create,
        copy_rights: CopyRights,
        execute: Execute,
        free: Free,
    }

    impl Api {
        pub(super) fn load() -> Result<Self, String> {
            // SAFETY: the path ends with a NUL byte.
            let security = unsafe { dlopen(SECURITY.as_ptr(), RTLD_LAZY) };
            let find = |name: &CStr| {
                // SAFETY: the handle is checked first, and the name ends with a NUL byte.
                let symbol = if security.is_null() {
                    security
                } else {
                    unsafe { dlsym(security, name.as_ptr()) }
                };
                if symbol.is_null() {
                    return Err(format!(
                        "This macOS version has no {}, so keepwake cannot show the password \
                         dialog. Start it from a terminal.",
                        name.to_string_lossy()
                    ));
                }
                Ok(symbol)
            };
            // SAFETY: each type matches the declaration in Authorization.h, and no symbol is null.
            unsafe {
                Ok(Self {
                    create: std::mem::transmute::<*mut c_void, Create>(find(
                        c"AuthorizationCreate",
                    )?),
                    copy_rights: std::mem::transmute::<*mut c_void, CopyRights>(find(
                        c"AuthorizationCopyRights",
                    )?),
                    execute: std::mem::transmute::<*mut c_void, Execute>(find(
                        c"AuthorizationExecuteWithPrivileges",
                    )?),
                    free: std::mem::transmute::<*mut c_void, Free>(find(c"AuthorizationFree")?),
                })
            }
        }
    }

    fn check(code: i32) -> Result<(), String> {
        match code {
            0 => Ok(()),
            ERR_CANCELED => {
                Err("The password dialog was cancelled, so keepwake changed nothing.".into())
            }
            ERR_NO_INTERACTION => Err("macOS cannot show the password dialog here. \
                 Start keepwake from a terminal."
                .into()),
            _ => Err(format!(
                "macOS did not give administrator rights (error {code}). Try again."
            )),
        }
    }

    pub(super) fn start_guard(exe: &Path, prompt: &str) -> Result<GuardPipes, String> {
        let api = Api::load()?;
        let path = CString::new(exe.as_os_str().as_bytes())
            .map_err(|_| "The path of keepwake is not valid.")?;
        let mut auth: Auth = std::ptr::null();
        // SAFETY: null sets are allowed, and `auth` is a valid out pointer.
        check(unsafe {
            (api.create)(std::ptr::null(), std::ptr::null(), FLAG_DEFAULTS, &mut auth)
        })?;
        let pipes = ask_and_run(&api, auth, &path, prompt);
        // SAFETY: `auth` came from create and is freed once. The flag also drops the admin right.
        unsafe { (api.free)(auth, FLAG_DESTROY) };
        pipes
    }

    fn ask_and_run(api: &Api, auth: Auth, path: &CStr, prompt: &str) -> Result<GuardPipes, String> {
        let right = Item {
            name: RIGHT_EXECUTE.as_ptr(),
            length: path.count_bytes(),
            value: path.as_ptr().cast(),
            flags: 0,
        };
        let prompt = Item {
            name: ENVIRONMENT_PROMPT.as_ptr(),
            length: prompt.len(),
            value: prompt.as_ptr().cast(),
            flags: 0,
        };
        let rights = ItemSet {
            count: 1,
            items: &right,
        };
        let environment = ItemSet {
            count: 1,
            items: &prompt,
        };
        // SAFETY: both sets and everything they point to live until the call returns.
        check(unsafe {
            (api.copy_rights)(
                auth,
                &rights,
                &environment,
                FLAG_INTERACTION | FLAG_EXTEND | FLAG_PREAUTHORIZE,
                std::ptr::null_mut(),
            )
        })?;
        let command = CString::new(GUARD_COMMAND).map_err(|e| e.to_string())?;
        let arguments = [command.as_ptr(), std::ptr::null()];
        let mut stream = std::ptr::null_mut();
        // SAFETY: `arguments` ends with a null pointer, and `stream` is a valid out pointer.
        check(unsafe {
            (api.execute)(
                auth,
                path.as_ptr(),
                FLAG_DEFAULTS,
                arguments.as_ptr(),
                &mut stream,
            )
        })?;
        if stream.is_null() {
            return Err(
                "macOS started the lid guard without a pipe. Start keepwake from a terminal."
                    .into(),
            );
        }
        // SAFETY: `stream` is open until fclose, and the clones are close-on-exec copies.
        let (stdin, stdout) = unsafe {
            let socket = BorrowedFd::borrow_raw(fileno(stream));
            let copies = (socket.try_clone_to_owned(), socket.try_clone_to_owned());
            fclose(stream);
            copies
        };
        let failed = |e: io::Error| format!("Cannot keep the lid guard's pipe: {e}.");
        Ok(GuardPipes {
            stdin: stdin.map_err(failed)?,
            stdout: stdout.map_err(failed)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_program_that_others_can_replace_is_refused() {
        let root = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("keepwake-exe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let exe = root.join("keepwake");
        fs::write(&exe, "").unwrap();
        set_mode(&root, 0o755);
        set_mode(&exe, 0o755);
        assert_eq!(refuse_replaceable(&exe), Ok(()));

        for (path, mode) in [(&exe, 0o757), (&root, 0o777)] {
            set_mode(path, mode);
            let error = refuse_replaceable(&exe).unwrap_err();
            assert!(error.contains(&*path.to_string_lossy()), "{error}");
            set_mode(path, 0o755);
        }
        // Only the owner can replace a file in a sticky folder. A sticky bit on a file means nothing.
        set_mode(&root, 0o1777);
        assert_eq!(refuse_replaceable(&exe), Ok(()));
        set_mode(&exe, 0o1757);
        assert!(refuse_replaceable(&exe).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_restore_does_not_ask_to_keep_the_mac_awake() {
        let mut asked = vec![];
        let mut refuse = |prompt: &Prompt| {
            asked.push([prompt.sudo, prompt.dialog]);
            Err("no".to_owned())
        };
        assert!(LidBlock::take_from(&mut refuse).is_err());
        assert!(restore_from(&mut refuse).is_err());
        for (texts, purpose) in asked.into_iter().zip([
            "keep this Mac awake with the lid closed",
            "restore the lid setting of this Mac",
        ]) {
            assert!(texts.iter().all(|text| text.contains(purpose)), "{texts:?}");
        }
    }

    #[test]
    fn the_password_dialog_functions_exist() {
        assert!(dialog::Api::load().is_ok());
    }

    #[test]
    fn processes_of_root_are_readable() {
        let launchd = process_info(1).unwrap();
        assert_eq!((launchd.pid, launchd.name()), (1, &b"launchd"[..]));
    }

    #[test]
    fn only_a_process_like_the_guard_counts_as_one() {
        let info = |pid, parent, group, name: &str, flags| {
            let mut comm = [0; COMM_LEN];
            comm[..name.len()].copy_from_slice(name.as_bytes());
            ProcShortInfo {
                pid,
                parent,
                group,
                status: 0,
                comm,
                flags,
                owners: [0; 7],
            }
        };
        let own = std::process::id();
        let other = own + 1;
        let long = b"keepwake-with-a-long-name";
        for (info, expected) in [
            (info(other, LAUNCHD, other, "keepwake", 0), true),
            (info(other, LAUNCHD, other, "keepwake-with-a", 0), true),
            (info(own, LAUNCHD, own, "keepwake", 0), false),
            (info(other, own, other, "keepwake", 0), false),
            (info(other, LAUNCHD, own, "keepwake", 0), false),
            (info(other, LAUNCHD, other, "launchd", 0), false),
            // A background session of root.
            (info(other, LAUNCHD, other, "keepwake", DID_EXEC), false),
        ] {
            assert_eq!(is_guard(&info, long), expected);
        }
    }

    /// The guard is a fork that runs no other program, and a background session is a new program.
    #[test]
    fn macos_tells_a_fork_from_a_new_program() {
        unsafe extern "C" {
            fn fork() -> i32;
            fn pause() -> i32;
            fn kill(pid: i32, signal: i32) -> i32;
            fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        }
        let did_exec = |pid| process_info(pid).unwrap().flags & DID_EXEC != 0;
        assert!(did_exec(std::process::id() as i32));
        // SAFETY: the child calls only `pause`, which is safe after a fork of a program with threads.
        let child = unsafe { fork() };
        if child == 0 {
            loop {
                // SAFETY: as above.
                unsafe { pause() };
            }
        }
        assert!(child > 0);
        let result = did_exec(child);
        // SAFETY: `child` is a process of this test, and nothing else waits for it.
        unsafe {
            kill(child, 9);
            waitpid(child, std::ptr::null_mut(), 0);
        }
        assert!(!result);
    }

    #[test]
    fn a_link_does_not_hide_the_name_of_the_program() {
        let dir = std::env::temp_dir().join(format!("keepwake-name-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (program, link) = (dir.join("keepwake-1.2"), dir.join("kw"));
        fs::write(&program, "").unwrap();
        std::os::unix::fs::symlink(&program, &link).unwrap();
        assert_eq!(program_name(Ok(link)), b"keepwake-1.2");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(program_name(Ok(program)), GUARD_PROCESS.as_bytes());
    }

    #[test]
    fn a_folder_with_no_guard_is_a_setting_that_was_left_changed() {
        let dir = std::env::temp_dir().join(format!("keepwake-left-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for can_open in [true, false] {
            assert!(!left_changed(&dir, can_open));
            fs::create_dir(&dir).unwrap();
            assert!(left_changed(&dir, can_open));
            fs::remove_dir(&dir).unwrap();
        }
    }

    #[test]
    fn a_reply_needs_a_full_line_and_a_limit() {
        let read = |bytes: &[u8], deadline| {
            let (reader, mut writer) = io::pipe().unwrap();
            io::Write::write_all(&mut writer, bytes).unwrap();
            drop(writer);
            read_line(reader.as_fd(), deadline)
        };
        assert_eq!(read(b"ready\nmore", None).unwrap().as_deref(), Some(READY));
        assert_eq!(read(b"ready", None).unwrap(), None);
        assert!(read(&[b'x'; MAX_REPLY + 1], None).is_err());

        let (reader, _writer) = io::pipe().unwrap();
        let soon = Instant::now() + Duration::from_millis(20);
        let error = read_line(reader.as_fd(), Some(soon)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
