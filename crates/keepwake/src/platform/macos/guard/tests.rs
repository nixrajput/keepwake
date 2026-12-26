//! Every guard here is a real process, with a file in place of the machine setting.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::super::lid::{
    GUARD_STDIN_FD, GUARD_STDOUT_FD, GuardPipes, LidBlock, copy_from, left_changed,
};
use super::super::{Event, Waiter, spawn_detached};
use super::*;
use crate::clock;

const SIGKILL: i32 = 9;
const WAIT_LIMIT: Duration = Duration::from_secs(10);

unsafe extern "C" {
    fn _exit(code: i32) -> !;
    fn kill(pid: i32, number: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn pause() -> i32;
}

/// `stored` and `kernel` hold the two values. If `frozen` exists, the kernel ignores a change.
struct FileSetting(PathBuf);

impl FileSetting {
    fn value(&self, name: &str) -> Result<bool, String> {
        match fs::read(self.0.join(name)).map_err(|e| e.to_string())? {
            text if text == ON => Ok(true),
            text if text == OFF => Ok(false),
            _ => Err("a write is in progress".into()),
        }
    }

    /// The rename keeps a reader in another process from seeing an empty file.
    fn put(&self, name: &str, on: bool) {
        let new = self.0.join(format!("{name}.new"));
        fs::write(&new, if on { ON } else { OFF }).unwrap();
        fs::rename(new, self.0.join(name)).unwrap();
    }
}

impl SleepSetting for FileSetting {
    fn saved(&self) -> Result<bool, String> {
        self.value("stored")
    }

    fn active(&self) -> Result<bool, String> {
        self.value("kernel")
    }

    fn set(&self, on: bool) -> Result<(), String> {
        let log = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.0.join("changes"));
        log.unwrap().write_all(if on { ON } else { OFF }).unwrap();
        self.put("stored", on);
        if !self.0.join("frozen").exists() {
            self.put("kernel", on);
        }
        Ok(())
    }
}

/// Forked children copy every open pipe of this process, so these tests run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Fixture {
    root: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Fixture {
    fn new(name: &str, on: bool) -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("keepwake-guard-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let fixture = Self { root, _turn: turn };
        fixture.setting().put("stored", on);
        fixture.setting().put("kernel", on);
        fixture
    }

    fn setting(&self) -> FileSetting {
        FileSetting(self.root.clone())
    }

    fn marker_dir(&self) -> PathBuf {
        self.root.join("marker")
    }

    fn is_on(&self) -> bool {
        let (saved, active) = (self.setting().saved(), self.setting().active());
        assert_eq!(saved, active);
        saved.unwrap()
    }

    fn leave_marker(&self, text: &[u8]) {
        DirBuilder::new()
            .mode(0o700)
            .create(self.marker_dir())
            .unwrap();
        fs::write(self.marker_dir().join(MARKER), text).unwrap();
    }

    fn start(&self) -> (Result<LidBlock, String>, Process) {
        self.start_with(|| {})
    }

    /// Starts a guard. `before` runs in the guard process, before its own code.
    fn start_with(&self, before: impl FnOnce()) -> (Result<LidBlock, String>, Process) {
        let (pipes, process) = self.launch(before);
        (LidBlock::wait_ready(pipes, None), process)
    }

    fn launch(&self, before: impl FnOnce()) -> (GuardPipes, Process) {
        let (guard_in, session_out) = io::pipe().unwrap();
        let (session_in, guard_out) = io::pipe().unwrap();
        let process = Process::fork(|| {
            // SAFETY: both descriptors are open in this child.
            unsafe {
                dup2(guard_in.as_raw_fd(), STDIN);
                dup2(guard_out.as_raw_fd(), STDOUT);
            }
            before();
            let _ = serve(&self.setting(), &self.marker_dir());
        });
        drop((guard_in, guard_out));
        let pipes = GuardPipes {
            stdin: session_out.into(),
            stdout: session_in.into(),
        };
        (pipes, process)
    }

    fn assert_restored(&self, original: bool) {
        assert_eq!(self.is_on(), original);
        assert!(!self.marker_dir().exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A child of this test. It is killed and reaped at the end of the test.
struct Process(i32);

impl Process {
    fn fork(body: impl FnOnce()) -> Self {
        // A fork while another test makes the first use of libnotify crashes the child. After this call,
        // that first use is over. The real guard has one thread, so it cannot meet this.
        crate::platform::overheating();
        // SAFETY: the child runs only `body` and then exits, so it never returns to the test harness.
        match unsafe { fork() } {
            0 => {
                let _ = catch_unwind(AssertUnwindSafe(body));
                // SAFETY: _exit has no preconditions.
                unsafe { _exit(0) }
            }
            pid => {
                assert!(pid > 0);
                Self(pid)
            }
        }
    }

    fn signal(&self, number: i32) {
        // SAFETY: the process is a child that is not reaped yet, so its number is not reused.
        assert_eq!(unsafe { kill(self.0, number) }, 0);
    }

    fn wait(mut self) {
        self.reap();
    }

    fn reap(&mut self) {
        if self.0 > 0 {
            // SAFETY: a null status is allowed.
            unsafe { waitpid(self.0, std::ptr::null_mut(), 0) };
            self.0 = 0;
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0 > 0 {
            self.signal(SIGKILL);
            self.reap();
        }
    }
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT_LIMIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(CONFIRM_POLL);
    }
}

/// Moves the block into a new process, as `spawn_detached` does, and waits there until a signal.
fn detached_session(block: LidBlock, body: impl FnOnce()) -> Process {
    let pipes = block.into_pipes().unwrap();
    Process::fork(|| {
        // SAFETY: both sources are open, and this child owns all of its descriptors.
        unsafe {
            dup2(pipes.stdin.as_raw_fd(), GUARD_STDIN_FD);
            dup2(pipes.stdout.as_raw_fd(), GUARD_STDOUT_FD);
        }
        drop(pipes);
        let _block = LidBlock::from_parent().unwrap();
        body();
        // SAFETY: pause has no preconditions.
        unsafe { pause() };
    })
}

/// Runs in a detached copy of the test program. The last argument is its folder.
#[test]
#[ignore = "helper process for the tests of spawn_detached"]
fn helper_detached_session() {
    let dir = PathBuf::from(std::env::args_os().next_back().unwrap());
    let block = LidBlock::from_parent().unwrap();
    let mut waiter = Waiter::bind(&dir, None, Some(&block)).unwrap();
    fs::write(dir.join("up"), "").unwrap();
    let mut result = "still waiting".to_owned();
    let deadline = Instant::now() + WAIT_LIMIT;
    while Instant::now() < deadline {
        match waiter.wait(clock::after(CONFIRM_POLL)).unwrap() {
            Event::GuardExited => {
                result = "guard exited".into();
                break;
            }
            _ if dir.join("end").exists() => {
                let end = block.into_pipes().unwrap().finish(None, Some(deadline));
                result = format!("{end:?}");
                break;
            }
            _ => {}
        }
    }
    fs::write(dir.join("result.new"), result).unwrap();
    fs::rename(dir.join("result.new"), dir.join("result")).unwrap();
}

/// Uses the real `spawn_detached`. Returns what the session saw after `act`.
fn detached_result(f: &Fixture, block: LidBlock, act: impl FnOnce()) -> String {
    let args = [
        "--ignored",
        "--exact",
        "platform::macos::guard::tests::helper_detached_session",
    ];
    let mut args: Vec<_> = args.map(std::ffi::OsString::from).to_vec();
    args.push(f.root.clone().into());
    let mut session = spawn_detached(&args, &mut Some(block)).unwrap();
    wait_until("the session is up", || f.root.join("up").exists());
    act();
    wait_until("the session ends", || f.root.join("result").exists());
    session.wait().unwrap();
    fs::read_to_string(f.root.join("result")).unwrap()
}

#[test]
fn a_detached_session_ends_its_guard() {
    let f = Fixture::new("detached", false);
    let (block, _guard) = f.start();
    let result = detached_result(&f, block.unwrap(), || {
        assert!(f.is_on());
        fs::write(f.root.join("end"), "").unwrap();
    });
    assert_eq!(result, "Ok(())");
    f.assert_restored(false);
}

#[test]
fn a_detached_session_sees_the_end_of_its_guard() {
    let f = Fixture::new("detached-guard", false);
    let (block, guard) = f.start();
    let result = detached_result(&f, block.unwrap(), || guard.signal(SIGKILL));
    assert_eq!(result, "guard exited");
}

/// A caller that leaves many files open gives the pipes such numbers.
#[test]
fn pipes_that_already_have_the_final_numbers_are_kept() {
    let f = Fixture::new("detached-numbers", false);
    let (block, _guard) = f.start();
    let pipes = block.unwrap().into_pipes().unwrap();
    // Crossed, so that one `dup2` would replace the source of the other.
    let stdout = copy_from(&pipes.stdout, GUARD_STDIN_FD).unwrap();
    let stdin = copy_from(&pipes.stdin, GUARD_STDOUT_FD).unwrap();
    drop(pipes);
    let block = LidBlock::from_pipes(GuardPipes { stdin, stdout });
    let result = detached_result(&f, block, || {
        fs::write(f.root.join("end"), "").unwrap();
    });
    assert_eq!(result, "Ok(())");
    f.assert_restored(false);
}

/// The password dialog gives one socket for both directions.
#[test]
fn a_guard_on_one_socket_restores_the_value() {
    let f = Fixture::new("socket", false);
    let (session, guard_end) = std::os::unix::net::UnixStream::pair().unwrap();
    let _guard = Process::fork(|| {
        // SAFETY: the descriptor is open in this child.
        unsafe {
            dup2(guard_end.as_raw_fd(), STDIN);
            dup2(guard_end.as_raw_fd(), STDOUT);
        }
        let _ = serve(&f.setting(), &f.marker_dir());
    });
    drop(guard_end);
    let pipes = GuardPipes {
        stdin: session.try_clone().unwrap().into(),
        stdout: session.into(),
    };
    let pipes = LidBlock::wait_ready(pipes, None)
        .unwrap()
        .into_pipes()
        .unwrap();
    assert!(f.is_on());
    let deadline = Instant::now() + RESTORE_TIMEOUT;
    assert_eq!(pipes.finish(None, Some(deadline)), Ok(()));
    f.assert_restored(false);
}

#[test]
fn a_setting_counts_as_left_changed_only_without_its_guard() {
    let f = Fixture::new("left-changed", false);
    let (block, guard) = f.start();
    let block = block.unwrap();
    assert!(!left_changed(&f.marker_dir(), true));
    guard.signal(SIGKILL);
    guard.wait();
    assert!(left_changed(&f.marker_dir(), true));
    drop(block);
}

#[test]
fn normal_end_restores_the_value() {
    let f = Fixture::new("normal", false);
    let (block, guard) = f.start();
    let block = block.unwrap();
    assert!(f.is_on());
    assert_eq!(fs::read(f.marker_dir().join(MARKER)).unwrap(), OFF);
    drop(block);
    f.assert_restored(false);
    guard.wait();
}

#[test]
fn a_value_that_was_on_stays_on() {
    let f = Fixture::new("already-on", true);
    let (block, _guard) = f.start();
    drop(block.unwrap());
    f.assert_restored(true);
}

#[test]
fn killed_session_restores_the_value() {
    let f = Fixture::new("killed-session", false);
    let (block, _guard) = f.start();
    let session = detached_session(block.unwrap(), || {});
    std::thread::sleep(CONFIRM_TIMEOUT);
    assert!(f.is_on());
    session.signal(SIGKILL);
    wait_until("the guard restores", || !f.marker_dir().exists());
    f.assert_restored(false);
}

#[test]
fn a_pipe_copy_in_the_guard_does_not_hide_the_end() {
    let f = Fixture::new("copy-in-guard", false);
    // The guard is forked without exec, so it starts with a copy of both session ends.
    let (block, _guard) = f.start_with(|| {
        let pipes = fs::read_dir("/dev/fd")
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().to_str()?.parse::<i32>().ok())
            .filter(|fd| *fd > STDERR && is_pipe(*fd))
            .count();
        assert!(pipes >= 2);
    });
    drop(block.unwrap());
    f.assert_restored(false);
}

#[test]
fn the_guard_keeps_no_file_of_its_caller() {
    let f = Fixture::new("files", false);
    let path = f.root.join("held");
    let held = File::create(&path).unwrap();
    held.lock().unwrap();
    let (block, _guard) = f.start();
    // The lock ends only when the last copy of the file closes.
    drop(held);
    wait_until("the guard closed the file", || {
        File::open(&path).unwrap().try_lock().is_ok()
    });
    drop(block);
}

#[test]
fn a_program_started_by_the_session_gets_no_pipe_copy() {
    let f = Fixture::new("copy-in-child", false);
    let (block, _guard) = f.start();
    let block = block.unwrap();
    let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    drop(block);
    let restored = !f.marker_dir().exists();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(restored);
    f.assert_restored(false);
}

#[test]
fn a_program_started_by_a_detached_session_gets_no_pipe_copy() {
    let f = Fixture::new("copy-in-detached-child", false);
    let (block, _guard) = f.start();
    let session = detached_session(block.unwrap(), || {
        let mut child = Command::new("/bin/sleep").arg("5").spawn().unwrap();
        fs::write(f.root.join("child"), child.id().to_string()).unwrap();
        child.wait().unwrap();
    });
    wait_until("the session starts a child", || {
        fs::read(f.root.join("child")).is_ok_and(|t| !t.is_empty())
    });
    session.signal(SIGKILL);
    let killed = Instant::now();
    wait_until("the guard restores", || !f.marker_dir().exists());
    assert!(killed.elapsed() < Duration::from_secs(4));
    f.assert_restored(false);
}

#[test]
fn a_second_guard_fails_and_changes_nothing() {
    let f = Fixture::new("second", false);
    let (first, _guard) = f.start();
    let first = first.unwrap();
    let (second, _second_guard) = f.start();
    let error = second.err().unwrap();
    assert_eq!(error, GUARD_BUSY);
    assert!(f.is_on());
    assert!(f.marker_dir().join(MARKER).exists());
    drop(first);
    f.assert_restored(false);
}

#[test]
fn a_marker_left_behind_wins_over_the_current_value() {
    let f = Fixture::new("left-behind", true);
    f.leave_marker(OFF);
    let (block, _guard) = f.start();
    drop(block.unwrap());
    f.assert_restored(false);
}

/// `restore_lid` closes the pipe at once.
#[test]
fn a_guard_without_a_session_restores_and_never_turns_the_setting_on() {
    let f = Fixture::new("restore", true);
    f.leave_marker(OFF);
    let go = f.root.join("go");
    let (pipes, guard) = f.launch(|| {
        // The session end must be closed before the guard looks.
        wait_until("the session ends", || go.exists());
    });
    drop(pipes.stdin);
    fs::write(&go, "").unwrap();
    let mut reply = String::new();
    io::Read::read_to_string(&mut File::from(pipes.stdout), &mut reply).unwrap();
    guard.wait();
    assert_eq!(reply, "restored\n");
    assert_eq!(fs::read(f.root.join("changes")).unwrap(), OFF);
    f.assert_restored(false);
}

#[test]
fn a_setting_that_the_user_turned_off_stays_off() {
    let f = Fixture::new("user-change", true);
    let (block, _guard) = f.start();
    let block = block.unwrap();
    f.setting().put("stored", false);
    f.setting().put("kernel", false);
    drop(block);
    f.assert_restored(false);
    assert_eq!(fs::read(f.root.join("changes")).unwrap(), ON);
}

#[test]
fn a_restore_after_a_crash_keeps_a_setting_that_is_already_off() {
    let f = Fixture::new("crash-then-off", false);
    f.leave_marker(ON);
    let go = f.root.join("go");
    let (pipes, guard) = f.launch(|| wait_until("the session ends", || go.exists()));
    drop(pipes.stdin);
    fs::write(&go, "").unwrap();
    let mut reply = String::new();
    io::Read::read_to_string(&mut File::from(pipes.stdout), &mut reply).unwrap();
    guard.wait();
    assert_eq!(reply, "restored\n");
    f.assert_restored(false);
    assert!(!f.root.join("changes").exists());
}

#[test]
fn a_new_session_ignores_a_marker_if_the_setting_is_already_off() {
    let f = Fixture::new("stale-marker", false);
    f.leave_marker(ON);
    let (block, _guard) = f.start();
    let block = block.unwrap();
    assert!(f.is_on());
    drop(block);
    f.assert_restored(false);
}

#[test]
fn finish_accepts_a_guard_that_was_already_ready() {
    let f = Fixture::new("finish", false);
    let (pipes, _guard) = f.launch(|| {});
    wait_until("the setting is on", || f.setting().active() == Ok(true));
    assert_eq!(pipes.finish(None, None), Ok(()));
    f.assert_restored(false);
}

#[test]
fn a_killed_guard_ends_the_session_and_the_next_one_repairs() {
    let f = Fixture::new("killed-guard", false);
    let (block, guard) = f.start();
    let block = block.unwrap();
    guard.signal(SIGKILL);
    guard.wait();
    let mut end = Vec::new();
    let stdout = block.guard_stdout().unwrap().try_clone_to_owned().unwrap();
    io::Read::read_to_end(&mut File::from(stdout), &mut end).unwrap();
    assert!(end.is_empty());
    drop(block);
    assert!(f.is_on());
    assert!(f.marker_dir().join(MARKER).exists());

    let (block, _guard) = f.start();
    drop(block.unwrap());
    f.assert_restored(false);
}

#[test]
fn terminal_signals_are_ignored_and_sigterm_restores() {
    let f = Fixture::new("signals", false);
    let (block, guard) = f.start();
    let block = block.unwrap();
    for number in [SIGHUP, SIGINT, SIGQUIT, SIGPIPE] {
        guard.signal(number);
    }
    std::thread::sleep(CONFIRM_TIMEOUT);
    assert!(f.is_on());
    guard.signal(SIGTERM);
    guard.wait();
    f.assert_restored(false);
    drop(block);
}

#[test]
fn a_change_that_the_kernel_ignores_is_an_error() {
    let f = Fixture::new("frozen", false);
    fs::write(f.root.join("frozen"), "").unwrap();
    let (block, _guard) = f.start();
    let error = block.err().unwrap();
    assert!(error.contains("did not apply it"), "{error}");
    f.assert_restored(false);
}

#[test]
fn a_failed_restore_is_reported_and_tried_until_it_works() {
    let f = Fixture::new("failed-restore", false);
    let (block, guard) = f.start();
    let pipes = block.unwrap().into_pipes().unwrap();
    fs::write(f.root.join("frozen"), "").unwrap();
    let deadline = Instant::now() + RESTORE_TIMEOUT;
    let error = pipes.finish(None, Some(deadline)).unwrap_err();
    assert!(error.contains("did not apply it"), "{error}");
    wait_until("the guard tries again and again", || {
        fs::read(f.root.join("changes")).unwrap().len() >= ON.len() + 6 * OFF.len()
    });
    assert_eq!(fs::read(f.marker_dir().join(MARKER)).unwrap(), OFF);
    assert!(!left_changed(&f.marker_dir(), true));
    fs::remove_file(f.root.join("frozen")).unwrap();
    guard.wait();
    f.assert_restored(false);
}

#[test]
fn an_unsaved_change_by_another_program_is_refused() {
    let f = Fixture::new("mismatch", false);
    f.setting().put("kernel", true);
    let (block, _guard) = f.start();
    let error = block.err().unwrap();
    assert!(error.contains("Another program"), "{error}");
    assert_eq!(f.setting().active(), Ok(true));
    assert!(!f.marker_dir().exists());
}

#[test]
fn a_damaged_marker_is_refused_and_kept() {
    let f = Fixture::new("damaged", true);
    f.leave_marker(b"");
    let (block, _guard) = f.start();
    let error = block.err().unwrap();
    assert!(error.contains("damaged"), "{error}");
    assert!(f.marker_dir().join(MARKER).exists());
    assert!(f.is_on());
}

#[test]
fn unsafe_marker_folders_are_refused() {
    let f = Fixture::new("unsafe-folder", false);
    let elsewhere = f.root.join("elsewhere");
    DirBuilder::new().mode(0o700).create(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, f.marker_dir()).unwrap();
    assert!(f.start().0.err().unwrap().contains("refuses"));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    fs::remove_file(f.marker_dir()).unwrap();

    DirBuilder::new()
        .mode(0o755)
        .create(f.marker_dir())
        .unwrap();
    assert!(f.start().0.err().unwrap().contains("refuses"));
    assert!(!f.is_on());
}

#[test]
fn symlinks_inside_the_marker_folder_are_not_followed() {
    for name in [LOCK, MARKER, MARKER_NEW] {
        let f = Fixture::new("symlink", false);
        DirBuilder::new()
            .mode(0o700)
            .create(f.marker_dir())
            .unwrap();
        let victim = f.root.join("victim");
        fs::write(&victim, "keep").unwrap();
        std::os::unix::fs::symlink(&victim, f.marker_dir().join(name)).unwrap();
        assert!(f.start().0.is_err(), "{name}");
        assert_eq!(fs::read(&victim).unwrap(), b"keep", "{name}");
        assert!(!f.is_on());
    }
}

#[test]
fn a_guard_without_root_refuses() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    assert_ne!(effective_uid(), ROOT, "never run these tests as root");
    let (guard_in, session_out) = io::pipe().unwrap();
    let (session_in, guard_out) = io::pipe().unwrap();
    let _process = Process::fork(|| {
        // SAFETY: both descriptors are open in this child.
        unsafe {
            dup2(guard_in.as_raw_fd(), STDIN);
            dup2(guard_out.as_raw_fd(), STDOUT);
        }
        let _ = run_lid_guard();
    });
    drop((guard_in, guard_out));
    let pipes = GuardPipes {
        stdin: session_out.into(),
        stdout: session_in.into(),
    };
    let error = LidBlock::wait_ready(pipes, None).err().unwrap();
    assert!(error.contains("administrator"), "{error}");
}

/// Reads only. It proves that the private symbols exist and that both reads agree on this Mac.
#[test]
fn the_real_setting_is_readable() {
    let setting = PowerSetting::load().unwrap();
    assert_eq!(setting.saved().unwrap(), setting.active().unwrap());
}

#[test]
fn a_missing_private_symbol_is_a_clear_error() {
    let error = private_symbol(c"IOPMNoSuchFunction").unwrap_err();
    assert!(error.contains("IOPMNoSuchFunction") && error.contains("without --lid"));
}
