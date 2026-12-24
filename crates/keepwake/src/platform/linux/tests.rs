use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::ipc::request_as;
use super::power_source::{battery_in, confirmed, overheating_in};
use super::*;
use crate::protocol::MAX_LINE;

const LONG: Duration = Duration::from_secs(10);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("zz-kw-{}-{n}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Other tests start programs, and each one holds copies of all descriptors until its exec.
/// So a closed lock or socket can stay open for a moment.
fn soon(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Runs for a minute. `copy` is a path from `copy_of_this_program`.
fn sleeper(copy: Option<&Path>) -> Child {
    let program = copy.unwrap_or(Path::new("sleep"));
    let mut command = Command::new(program);
    match copy {
        Some(_) => command.args(child_args("child_waits_for_its_end")),
        None => command.arg("60"),
    };
    let child = command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // On a busy machine, `spawn` can return before the kernel sets the new name.
    let name = program.file_name().unwrap().to_str().unwrap();
    let comm = format!("/proc/{}/comm", child.id());
    while !name.starts_with(fs::read_to_string(&comm).unwrap().trim_end()) {
        thread::yield_now();
    }
    child
}

fn end(mut child: Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}

fn is_timeout(event: Event) -> bool {
    matches!(event, Event::Timeout)
}

// State folder and lock.

#[test]
fn state_dir_is_private_and_reused() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("state");
    assert_eq!(private_dir(dir.clone()).unwrap(), dir);
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(private_dir(dir.clone()).unwrap(), dir);
    let error = private_dir(tmp.0.join("no/state")).unwrap_err().to_string();
    assert!(error.contains("no/state"), "{error}");
}

#[test]
#[ignore = "runs as the child of every_environment_has_the_same_state_folder"]
fn child_has_the_fixed_state_folder() {
    assert_eq!(
        state_path(),
        PathBuf::from(format!("/var/tmp/keepwake-{}", uid()))
    );
}

#[test]
fn every_environment_has_the_same_state_folder() {
    let variables: [&[(&str, &str)]; 4] = [
        &[],
        &[("HOME", "/home/a"), ("XDG_RUNTIME_DIR", "/run/user/1")],
        &[("HOME", "/nonexistent"), ("TMPDIR", "/var/tmp")],
        &[("XDG_RUNTIME_DIR", "not a path"), ("XDG_STATE_HOME", "/b")],
    ];
    for list in variables {
        run_child("child_has_the_fixed_state_folder", |command| {
            command.env_clear().envs(list.iter().copied());
        });
    }
    // Only a debug build has the variable of the tests.
    #[cfg(not(debug_assertions))]
    run_child("child_has_the_fixed_state_folder", |command| {
        command.env("KEEPWAKE_TEST_STATE_DIR", "/tmp/zz-other");
    });
}

#[test]
fn state_dir_refuses_unsafe_folders() {
    let tmp = TempDir::new();
    let dir = tmp.0.join("state");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, Permissions::from_mode(0o750)).unwrap();
    assert!(private_dir(dir.clone()).is_err(), "open to the group");

    fs::remove_dir(&dir).unwrap();
    let target = tmp.0.join("target");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, Permissions::from_mode(0o700)).unwrap();
    symlink(&target, &dir).unwrap();
    assert!(private_dir(dir).is_err(), "symlink");

    // /proc belongs to root, and this process may be root.
    let other = if uid() == 0 { "/home/zzuser" } else { "/proc" };
    if Path::new(other).exists() {
        let error = private_dir(other.into()).unwrap_err().to_string();
        assert!(error.contains("not a folder that you own"), "{error}");
    }
}

#[test]
fn a_session_keeps_the_cleaner_of_old_files_out() {
    let tmp = TempDir::new();
    let folder = File::open(&tmp.0).unwrap();
    let held = lock(&tmp.0).unwrap().unwrap();
    // systemd-tmpfiles asks for this lock, and skips the folder without it.
    assert!(folder.try_lock().is_err());
    drop(held);
    soon(|| folder.try_lock().is_ok());
}

const FULL_DIR: &str = "KEEPWAKE_TEST_FULL_DIR";

#[test]
#[ignore = "runs as the child of lock_works_without_room_for_the_number"]
fn child_locks_without_room() {
    let dir = PathBuf::from(std::env::var_os(FULL_DIR).unwrap());
    assert!(fs::write(dir.join("other"), "1").is_err());
    let held = lock(&dir).unwrap();
    assert!(held.is_some() && lock(&dir).unwrap().is_none());
    assert_eq!(lock_holder(&dir), None);
}

#[test]
fn lock_works_without_room_for_the_number() {
    let tmp = TempDir::new();
    // The number of an old session must not count for the new one.
    tmp.file("lock", "4294967295\n");
    // With this limit, every write to a file fails, as on a full disk.
    let script = "trap '' XFSZ; ulimit -f 0; exec \"$0\" \"$@\"";
    let out = Command::new("sh")
        .args(["-c", script])
        .arg(std::env::current_exe().unwrap())
        .args(child_args("child_locks_without_room"))
        .env(FULL_DIR, &tmp.0)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}

#[test]
fn lock_has_one_holder() {
    let tmp = TempDir::new();
    let held = lock(&tmp.0).unwrap();
    assert!(held.is_some());
    assert!(lock(&tmp.0).unwrap().is_none());
    drop(held);
    soon(|| lock(&tmp.0).unwrap().is_some());
}

#[test]
fn lock_does_not_follow_a_symlink() {
    let tmp = TempDir::new();
    symlink(tmp.0.join("elsewhere"), tmp.0.join("lock")).unwrap();
    assert!(lock(&tmp.0).is_err());
    assert!(!tmp.0.join("elsewhere").exists());
}

#[test]
fn lock_holder_is_the_process_that_holds_the_lock() {
    let tmp = TempDir::new();
    let file = tmp.0.join("lock");
    assert_eq!(lock_holder(&tmp.0), None, "no file");
    assert!(lock_is_free(&tmp.0).unwrap() && !file.exists());
    // A longer number from an old session must not leave digits behind.
    tmp.file("lock", "4294967295\n");
    assert_eq!(lock_holder(&tmp.0), None, "old number");
    assert!(lock_is_free(&tmp.0).unwrap());
    assert_eq!(fs::read_to_string(&file).unwrap(), "4294967295\n");
    let mut held = None;
    soon(|| {
        held = lock(&tmp.0).unwrap();
        held.is_some()
    });
    assert!(lock(&tmp.0).unwrap().is_none());
    assert_eq!(lock_holder(&tmp.0), Some(std::process::id()));
    assert!(!lock_is_free(&tmp.0).unwrap());
    tmp.file("lock", "12");
    assert_eq!(lock_holder(&tmp.0), None, "a part of a number");
    drop(held);
    soon(|| lock_holder(&tmp.0).is_none());
}

// Control socket.

#[test]
fn request_without_a_session_is_none() {
    let tmp = TempDir::new();
    assert_eq!(request(&tmp.0, "status\n").unwrap(), None);
    drop(Waiter::bind(&tmp.0, None, None).unwrap());
    assert_eq!(request(&tmp.0, "status\n").unwrap(), None, "ended");
    drop(UnixListener::bind(tmp.0.join("ctl.sock")).unwrap());
    soon(|| {
        request(&tmp.0, "status\n").is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
    });
    drop(lock(&tmp.0).unwrap().unwrap());
    assert_eq!(request(&tmp.0, "status\n").unwrap(), None, "old socket");
}

#[test]
fn request_and_reply_round_trip() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    let dir = tmp.0.clone();
    let client = thread::spawn(move || request(&dir, "status\n").unwrap());
    let Event::Request(mut conn) = waiter.wait(clock::after(LONG)).unwrap() else {
        panic!("no request")
    };
    assert_eq!(conn.read_request().unwrap(), b"status\n");
    conn.reply("ok 1\n").unwrap();
    drop(conn);
    assert_eq!(client.join().unwrap().as_deref(), Some("ok 1\n"));
}

#[test]
fn a_peer_of_another_user_is_refused() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    // To this session, the test process is another user.
    waiter.owner = uid() + 1;
    let mut client = UnixStream::connect(tmp.0.join("ctl.sock")).unwrap();
    assert!(is_timeout(
        waiter
            .wait(clock::after(Duration::from_millis(50)))
            .unwrap()
    ));
    client.set_read_timeout(Some(LONG)).unwrap();
    assert_eq!(client.read(&mut [0]).unwrap(), 0, "not closed");

    let error = request_as(&tmp.0, "stop\n", uid() + 1).unwrap_err();
    assert!(error.to_string().contains("another user"), "{error}");
}

#[test]
fn bind_replaces_a_stale_socket() {
    let tmp = TempDir::new();
    drop(UnixListener::bind(tmp.0.join("ctl.sock")).unwrap());
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    let _client = UnixStream::connect(tmp.0.join("ctl.sock")).unwrap();
    assert!(matches!(
        waiter.wait(clock::after(LONG)).unwrap(),
        Event::Request(_)
    ));
}

#[test]
fn a_slow_client_cannot_hold_the_session() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    let mut client = UnixStream::connect(tmp.0.join("ctl.sock")).unwrap();
    let Event::Request(mut conn) = waiter.wait(clock::after(LONG)).unwrap() else {
        panic!("no request")
    };
    let trickle = thread::spawn(move || {
        for _ in 0..20 {
            if client.write_all(b"x").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    let start = Instant::now();
    assert_eq!(
        conn.read_request().unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "{:?}",
        start.elapsed()
    );
    drop(conn);
    trickle.join().unwrap();
}

#[test]
fn a_long_request_is_cut() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    let mut client = UnixStream::connect(tmp.0.join("ctl.sock")).unwrap();
    client.write_all(&[b'x'; 500]).unwrap();
    let Event::Request(mut conn) = waiter.wait(clock::after(LONG)).unwrap() else {
        panic!("no request")
    };
    assert_eq!(conn.read_request().unwrap(), [b'x'; MAX_LINE]);
}

#[test]
fn a_client_that_hangs_up_does_not_stop_the_session() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    drop(UnixStream::connect(tmp.0.join("ctl.sock")).unwrap());
    let Event::Request(mut conn) = waiter.wait(clock::after(LONG)).unwrap() else {
        panic!("no request")
    };
    assert_eq!(conn.read_request().unwrap(), b"");
    assert!(conn.reply("ok\n").is_err());
    assert!(is_timeout(
        waiter.wait(clock::after(Duration::ZERO)).unwrap()
    ));
}

#[test]
fn wait_times_out() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    let start = Instant::now();
    assert!(is_timeout(
        waiter
            .wait(clock::after(Duration::from_millis(100)))
            .unwrap()
    ));
    assert!(start.elapsed() >= Duration::from_millis(90));
}

/// The timer in this process, as the kernel describes it. Other tests have one too, so the end time
/// tells them apart.
fn timer_info(until: Duration) -> Option<String> {
    let seconds = until.as_secs() - clock::now();
    fs::read_dir("/proc/self/fdinfo")
        .unwrap()
        .find_map(|entry| {
            let info = fs::read_to_string(entry.ok()?.path()).ok()?;
            let value = info.split("it_value: (").nth(1)?.split(',').next()?;
            let left: u64 = value.parse().unwrap();
            left.abs_diff(seconds).lt(&3).then_some(info)
        })
}

#[test]
fn the_wait_uses_the_wall_clock_and_notices_a_clock_change() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    let until = clock::since_epoch() + Duration::from_secs(1_234_567);
    let _client = UnixStream::connect(tmp.0.join("ctl.sock")).unwrap();
    assert!(matches!(
        waiter.wait(Some(until)).unwrap(),
        Event::Request(_)
    ));
    let info = timer_info(until).expect("no timer for this time");
    // CLOCK_REALTIME, and both TFD_TIMER_ABSTIME and TFD_TIMER_CANCEL_ON_SET.
    assert!(info.contains("clockid: 0\n"), "{info}");
    assert!(info.contains("settime flags: 03\n"), "{info}");
    // A session with no end time has no timer.
    let _client = UnixStream::connect(tmp.0.join("ctl.sock")).unwrap();
    assert!(matches!(waiter.wait(None).unwrap(), Event::Request(_)));
    assert_eq!(timer_info(until), None);
}

#[test]
fn a_clock_change_before_the_wait_ends_it() {
    let tmp = TempDir::new();
    let mut waiter = Waiter::bind(&tmp.0, None, None).unwrap();
    waiter.alarm.clock_was_set.set(true);
    let start = Instant::now();
    assert!(is_timeout(waiter.wait(clock::after(LONG)).unwrap()));
    assert!(start.elapsed() < LONG / 2);
}

// Process watch.

#[test]
fn watch_refuses_a_missing_process_and_itself() {
    let mut child = Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    for pid in [0, child.id(), u32::MAX, std::process::id()] {
        assert!(
            ProcessWatch::new(&ProcessTarget::Pid(pid)).is_err(),
            "{pid}"
        );
    }
    assert!(ProcessWatch::new(&ProcessTarget::Name("zz-none".into())).is_err());
}

#[test]
fn watch_refuses_a_zombie() {
    let mut child = Command::new("true").spawn().unwrap();
    let stat = format!("/proc/{}/stat", child.id());
    while !fs::read_to_string(&stat).unwrap().contains(") Z ") {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(ProcessWatch::new(&ProcessTarget::Pid(child.id())).is_err());
    child.wait().unwrap();
}

#[test]
fn watch_reports_the_exit_of_a_pid_once() {
    let tmp = TempDir::new();
    let child = sleeper(None);
    let watch = ProcessWatch::new(&ProcessTarget::Pid(child.id())).unwrap();
    let mut waiter = Waiter::bind(&tmp.0, Some(watch), None).unwrap();
    assert!(is_timeout(
        waiter
            .wait(clock::after(Duration::from_millis(50)))
            .unwrap()
    ));
    end(child);
    assert!(matches!(
        waiter.wait(clock::after(LONG)).unwrap(),
        Event::ProcessesExited
    ));
    assert!(is_timeout(
        waiter
            .wait(clock::after(Duration::from_millis(50)))
            .unwrap()
    ));
}

/// Not a copy of `sleep`: on some systems that is one program for many commands, which only runs under
/// the names that it knows.
fn copy_of_this_program(tmp: &TempDir, name: &str) -> PathBuf {
    let path = tmp.0.join(name);
    // `cp` in a child: a file that this process wrote can fail to run with "text file busy".
    assert!(
        Command::new("cp")
            .arg(std::env::current_exe().unwrap())
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    path
}

#[test]
fn watch_waits_for_every_process_with_the_name() {
    let tmp = TempDir::new();
    // The watch sees every process on this computer, so a second test run needs another name.
    let name = format!("zz-two-{}", std::process::id());
    let exe = copy_of_this_program(&tmp, &name);
    let (first, second) = (sleeper(Some(&exe)), sleeper(Some(&exe)));
    let watch = ProcessWatch::new(&ProcessTarget::Name(name)).unwrap();
    let mut waiter = Waiter::bind(&tmp.0, Some(watch), None).unwrap();
    end(first);
    assert!(is_timeout(
        waiter
            .wait(clock::after(Duration::from_millis(50)))
            .unwrap()
    ));
    // A process that starts later with the same name counts too.
    let third = sleeper(Some(&exe));
    end(second);
    assert!(is_timeout(
        waiter
            .wait(clock::after(Duration::from_millis(50)))
            .unwrap()
    ));
    end(third);
    assert!(matches!(
        waiter.wait(clock::after(LONG)).unwrap(),
        Event::ProcessesExited
    ));
}

#[test]
fn watch_matches_a_long_name_exactly() {
    let tmp = TempDir::new();
    let name = format!("zz-a-name-over-fifteen-{}", std::process::id());
    let exe = copy_of_this_program(&tmp, &name);
    let child = sleeper(Some(&exe));
    let find = |name: &str| ProcessWatch::new(&ProcessTarget::Name(name.into())).is_ok();
    assert!(find(&name));
    assert!(!find(&format!("{name}-bytes")));
    assert!(!find("zz-a-name"));
    // An update can replace the file of a running program.
    fs::remove_file(exe).unwrap();
    assert!(find(&name));
    end(child);
}

#[test]
fn a_long_name_that_is_not_found_explains_the_limit() {
    let error = |name: &str| {
        ProcessWatch::new(&ProcessTarget::Name(name.into()))
            .err()
            .unwrap()
    };
    assert!(error("zz-a-name-that-nobody-has").contains("process number"));
    assert!(!error("zz-nobody").contains("process number"));
}

// Detached start. Each child below is this test binary, limited to one ignored test.

fn child_args(test: &str) -> Vec<OsString> {
    let name = format!("platform::linux::tests::{test}");
    ["--ignored", "--exact", &name].map(OsString::from).to_vec()
}

/// Runs one ignored test in a child and makes sure that it did run.
fn run_child(test: &str, configure: impl FnOnce(&mut Command)) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    configure(command.args(child_args(test)));
    let out = command.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("1 passed"),
        "{test}: {text}"
    );
}

#[test]
#[ignore = "runs as the child of detached_child_has_its_own_session"]
fn child_reports_its_session() {
    let mut input = Vec::new();
    io::stdin().read_to_end(&mut input).unwrap();
    // Field 6 of /proc/self/stat is the session id. The harness captures eprintln, not stderr itself.
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let session = stat
        .rsplit(") ")
        .next()
        .unwrap()
        .split(' ')
        .nth(3)
        .unwrap()
        .to_string();
    writeln!(io::stderr(), "session {session} input {}", input.len()).unwrap();
}

#[test]
fn detached_child_has_its_own_session() {
    let mut child = spawn_detached(&child_args("child_reports_its_session"), &mut None).unwrap();
    assert!(child.stdin.is_none() && child.stdout.is_none());
    let mut text = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert!(
        text.contains(&format!("session {} input 0", child.id())),
        "{text}"
    );
}

#[test]
#[ignore = "runs as the child of detached_child_does_not_keep_the_descriptors_of_the_caller"]
#[expect(clippy::zombie_processes, reason = "the test ends the child")]
fn child_starts_another_child() {
    let mut child = spawn_detached(&child_args("child_waits_for_its_end"), &mut None).unwrap();
    let mut ready = [0; 6];
    child.stderr.take().unwrap().read_exact(&mut ready).unwrap();
    println!("child {}", child.id());
}

#[test]
#[ignore = "runs as the child of other tests"]
fn child_waits_for_its_end() {
    writeln!(io::stderr(), "ready").unwrap();
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn detached_child_does_not_keep_the_descriptors_of_the_caller() {
    let tmp = TempDir::new();
    // The shell opens descriptor 9 without close-on-exec, as a script does.
    let mut starter = Command::new("sh");
    starter
        .args(["-c", "exec 9>\"$0\"; exec \"$@\""])
        .arg(tmp.0.join("inherited"))
        .arg(std::env::current_exe().unwrap())
        .args(child_args("child_starts_another_child"))
        .arg("--nocapture");
    let out = String::from_utf8(starter.output().unwrap().stdout).unwrap();
    let pid = out.split("child ").nth(1).unwrap().lines().next().unwrap();
    let open: Vec<PathBuf> = fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .filter_map(|entry| fs::read_link(entry.unwrap().path()).ok())
        .collect();
    assert!(Command::new("kill").arg(pid).status().unwrap().success());
    assert!(!open.contains(&tmp.0.join("inherited")), "{open:?}");
}

#[test]
fn there_is_no_lid_guard() {
    assert_eq!(
        format!("{:?}", run_lid_guard()),
        format!("{:?}", std::process::ExitCode::from(2))
    );
}

// Battery and heat.

fn supply(tmp: &TempDir, name: &str, files: &[(&str, &str)]) {
    for (file, text) in files {
        tmp.file(&format!("{name}/{file}"), &format!("{text}\n"));
    }
}

#[test]
fn battery_on_a_desktop_is_none() {
    let tmp = TempDir::new();
    assert_eq!(battery_in(&tmp.0), None);
    assert_eq!(battery_in(&tmp.0.join("missing")), None);
    supply(&tmp, "AC", &[("type", "Mains"), ("online", "1")]);
    supply(
        &tmp,
        "mouse",
        &[("type", "Battery"), ("scope", "Device"), ("capacity", "3")],
    );
    supply(
        &tmp,
        "BAT1",
        &[("type", "Battery"), ("present", "0"), ("capacity", "0")],
    );
    assert_eq!(battery_in(&tmp.0), None);
}

#[test]
fn battery_reads_charge_and_power() {
    for (status, online, on_ac) in [
        ("Discharging", "0", false),
        ("Charging", "1", true),
        ("Not charging", "1", true),
        ("Full", "0", true),
        ("Unknown", "1", true),
        ("Unknown", "0", false),
        // A charger that is too weak still drains the battery.
        ("Discharging", "1", false),
    ] {
        let tmp = TempDir::new();
        supply(&tmp, "AC", &[("type", "Mains"), ("online", online)]);
        supply(
            &tmp,
            "BAT0",
            &[("type", "Battery"), ("capacity", "42"), ("status", status)],
        );
        let want = Some(Battery { percent: 42, on_ac });
        assert_eq!(battery_in(&tmp.0), want, "{status} {online}");
    }
}

#[test]
fn two_batteries_count_by_size() {
    let tmp = TempDir::new();
    let bat = |name, capacity, full| {
        supply(
            &tmp,
            name,
            &[
                ("type", "Battery"),
                ("capacity", capacity),
                ("energy_full", full),
                ("status", "Unknown"),
            ],
        );
    };
    bat("BAT0", "0", "24000000");
    bat("BAT1", "20", "72000000");
    assert_eq!(
        battery_in(&tmp.0),
        Some(Battery {
            percent: 15,
            on_ac: false
        })
    );
    fs::remove_file(tmp.0.join("BAT0/energy_full")).unwrap();
    let equal = Some(Battery {
        percent: 10,
        on_ac: false,
    });
    assert_eq!(battery_in(&tmp.0), equal);
    // One size in microampere-hours and one in microwatt-hours cannot be compared.
    tmp.file("BAT0/charge_full", "2000000\n");
    assert_eq!(battery_in(&tmp.0), equal);
}

fn zone(tmp: &TempDir, name: &str, temp: &str, kind: &str, trip: &str) {
    supply(
        tmp,
        name,
        &[
            ("temp", temp),
            ("trip_point_0_type", kind),
            ("trip_point_0_temp", trip),
        ],
    );
}

#[test]
fn heat_without_a_usable_limit_is_unknown() {
    let tmp = TempDir::new();
    assert_eq!(overheating_in(&tmp.0), None);
    supply(&tmp, "thermal_zone0", &[("temp", "99000")]);
    zone(&tmp, "thermal_zone1", "99000", "passive", "90000");
    // Some boards set `hot` to 90 C, which a long build can reach.
    zone(&tmp, "thermal_zone4", "99000", "hot", "90000");
    for (index, limit) in ["-273200", "0", "150001"].iter().enumerate() {
        let name = format!("thermal_zone2{index}");
        zone(&tmp, &name, "149000", "critical", limit);
    }
    zone(&tmp, "thermal_zone3", "99000", "critical", "100000");
    supply(&tmp, "thermal_zone3", &[("mode", "disabled")]);
    zone(&tmp, "cooling_device0", "99000", "critical", "100000");
    assert_eq!(overheating_in(&tmp.0), None);
}

#[test]
fn heat_compares_each_zone_with_its_limit() {
    // The kernel shuts down at the limit, so the session ends 5 C before it.
    for (temp, hot) in [("94999", false), ("95000", true)] {
        let tmp = TempDir::new();
        zone(&tmp, "thermal_zone0", "30000", "critical", "110000");
        zone(&tmp, "thermal_zone1", temp, "critical", "100000");
        assert_eq!(overheating_in(&tmp.0), Some(hot), "{temp}");
    }
}

#[test]
fn heat_needs_two_readings_in_a_row() {
    let result = |readings: &[Option<bool>]| {
        let mut readings = readings.iter().copied();
        let result = confirmed(|| readings.next().unwrap(), Duration::ZERO);
        assert_eq!(readings.next(), None, "a reading was not used");
        result
    };
    assert_eq!(result(&[Some(true), Some(true)]), Some(true));
    assert_eq!(result(&[Some(true), Some(false)]), Some(false));
    assert_eq!(result(&[Some(false)]), Some(false));
    assert_eq!(result(&[None]), None);
}

// Local time. The zone comes from TZ, so each case runs in a child with its own TZ.

#[test]
#[ignore = "runs as the child of local_time_uses_the_zone"]
fn child_formats_in_india() {
    assert_eq!(local_time(1_798_000_000), "2026-12-23 9:56:40 AM IST");
}

#[test]
#[ignore = "runs as the child of local_time_uses_the_zone"]
fn child_crosses_dst_in_new_york() {
    // The clock moves from 2 AM to 3 AM on 2026-03-08.
    assert_eq!(local_time(1_772_953_199), "2026-03-08 1:59:59 AM EST");
    assert_eq!(local_time(1_772_953_200), "2026-03-08 3:00:00 AM EDT");
}

#[test]
fn local_time_uses_the_zone() {
    run_child("child_formats_in_india", |command| {
        command.env("TZ", "IST-5:30");
    });
    run_child("child_crosses_dst_in_new_york", |command| {
        command.env("TZ", "EST5EDT,M3.2.0,M11.1.0");
    });
}

#[test]
fn next_local_is_in_the_future() {
    let now = crate::clock::now();
    for (hour, minute) in [(0, 0), (12, 30), (23, 59)] {
        let at = next_local(hour, minute).unwrap();
        assert!(at > now && at <= now + 25 * 3600, "{hour}:{minute} -> {at}");
        assert!(local_time(at).contains(&format!("{}:{minute:02}:00", (hour + 11) % 12 + 1)));
    }
}

// These need a real systemd-logind and a local login session.

fn inhibitors() -> String {
    let out = Command::new("systemd-inhibit")
        .args(["--list", "--no-pager"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn wait_for(what: &str, held: bool) {
    let deadline = Instant::now() + LONG;
    while inhibitors().contains(what) != held {
        assert!(
            Instant::now() < deadline,
            "{what} held={held}: {}",
            inhibitors()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs systemd-logind and a local session"]
fn logind_sleep_lock_lives_as_long_as_the_block() {
    let block = SleepBlock::take(false).unwrap();
    wait_for(" sleep ", true);
    // Ctrl+Z would stop the timer, but logind would keep the lock.
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let ignored = status.split("SigIgn:").nth(1).unwrap();
    let ignored = u64::from_str_radix(ignored.lines().next().unwrap().trim(), 16).unwrap();
    for signal in STOP_SIGNALS {
        assert_ne!(ignored & (1 << (signal - 1)), 0, "signal {signal}");
    }
    // An idle lock would keep the screen of KDE on.
    assert!(!inhibitors().contains("idle"), "{}", inhibitors());
    // A child must not inherit the lock.
    let child = sleeper(None);
    drop(block);
    wait_for(" sleep ", false);
    end(child);
}

/// The child keeps its lock until the test creates this file.
fn go_file(child: u32) -> PathBuf {
    std::env::temp_dir().join(format!("zz-kw-go-{child}"))
}

#[test]
#[ignore = "runs as the child of logind_lid_lock_belongs_to_the_detached_session"]
fn child_holds_the_lid_lock() {
    let block = LidBlock::from_parent().unwrap();
    writeln!(io::stderr(), "held").unwrap();
    let go = go_file(std::process::id());
    while !go.exists() {
        thread::sleep(Duration::from_millis(20));
    }
    drop(block);
    writeln!(io::stderr(), "dropped").unwrap();
    thread::sleep(Duration::from_secs(60));
}

#[test]
#[ignore = "needs systemd-logind and a local session"]
fn logind_lid_lock_of_the_caller_covers_a_slow_start() {
    let mut block = Some(LidBlock::take().unwrap());
    // This child never takes a lock of its own.
    let child = spawn_detached(&child_args("child_waits_for_its_end"), &mut block).unwrap();
    thread::sleep(Duration::from_millis(500));
    wait_for("handle-lid-switch", true);
    drop(block);
    wait_for("handle-lid-switch", false);
    end(child);
}

#[test]
#[ignore = "needs systemd-logind and a local session"]
fn logind_lid_lock_belongs_to_the_detached_session() {
    let block = LidBlock::take().unwrap();
    wait_for("handle-lid-switch", true);
    let mut block = Some(block);
    let mut child = spawn_detached(&child_args("child_holds_the_lid_lock"), &mut block).unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut said = |word: &str| {
        let mut buf = vec![0; word.len() + 1];
        stderr.read_exact(&mut buf).unwrap();
        assert_eq!(buf, format!("{word}\n").as_bytes());
    };
    said("held");
    drop(block);
    // logind frees the lock of this process a moment after it closed, so look until only one is left.
    let pid = child.id().to_string();
    let only_the_child = || {
        let list = inhibitors();
        let mut locks = list.lines().filter(|l| l.contains("handle-lid-switch"));
        let first = locks.next().unwrap_or_default();
        first.split_whitespace().any(|word| word == pid) && locks.next().is_none()
    };
    let deadline = Instant::now() + LONG;
    while !only_the_child() {
        assert!(Instant::now() < deadline, "{}", inhibitors());
        thread::sleep(Duration::from_millis(20));
    }
    let go = go_file(child.id());
    fs::write(&go, "").unwrap();
    said("dropped");
    fs::remove_file(go).unwrap();
    // The child still runs, so only its drop can have released the lock.
    wait_for("handle-lid-switch", false);
    end(child);
}
