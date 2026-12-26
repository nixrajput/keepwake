//! Runs the built binary. Every test uses its own state folder.

use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

const BIN: &str = env!("CARGO_BIN_EXE_keepwake");

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// `keepwake stop` restores the real lid setting if an earlier session left it changed. That can
/// ask for a password, and a test must never do it.
fn require_clean_lid() {
    static LEFT_CHANGED: OnceLock<bool> = OnceLock::new();
    refuse_changed_lid(*LEFT_CHANGED.get_or_init(keepwake::platform::lid_left_changed));
}

fn refuse_changed_lid(left_changed: bool) {
    assert!(
        !left_changed,
        "An earlier session left the lid setting of this computer changed. \
         Run 'keepwake stop' to restore it, then run the tests again."
    );
}

#[test]
#[should_panic(expected = "keepwake stop")]
fn the_tests_refuse_a_lid_setting_that_was_left_changed() {
    refuse_changed_lid(true);
}

fn plain(args: &[&str]) -> Output {
    require_clean_lid();
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn completions_print_a_script_for_every_shell() {
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = plain(&["completions", shell]);
        assert_eq!(output.status.code(), Some(0));
        assert!(text(&output.stdout).contains("keepwake"), "{shell}");
    }
}

#[test]
fn help_and_version_exit_with_0() {
    let bare = plain(&[]);
    assert_eq!(bare.status.code(), Some(0));
    assert!(text(&bare.stdout).contains("Usage:"));
    assert_eq!(plain(&["--help"]).stdout, bare.stdout);
    assert_eq!(plain(&["help"]).stdout, bare.stdout);
    for command in ["start", "status", "stop", "tray", "completions"] {
        let help = plain(&["help", command]);
        assert_eq!(help.status.code(), Some(0));
        assert!(text(&help.stdout).contains(&format!("keepwake {command}")));
    }
    let version = plain(&["--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(
        text(&version.stdout),
        format!("keepwake {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn bad_arguments_exit_with_2() {
    for args in [
        &["30m"][..],
        &["start"],
        &["start", "30"],
        &["start", "30m", "--until", "18:00"],
        &["start", "--until", "25:00"],
        &["start", "--while", "0"],
        &["start", "--nope", "1h"],
        &["status", "now"],
        &["stop", "now"],
        &["tray", "now"],
        &["completions", "tcsh"],
        &["help", "nope"],
        &["\u{1b}[2J"],
    ] {
        let out = plain(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
        assert!(!out.stderr.contains(&0x1b), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn the_hidden_command_checks_its_arguments() {
    for args in [
        &["__hold"][..],
        &["__hold", "0", "0", "for", "0"],
        &["__hold", "0", "0", "for", "99999999"],
        &["__hold", "2", "0", "for", "5"],
        &["__hold", "0", "0", "while", "5"],
        &["__hold", "0", "0", "for", "5", "5"],
    ] {
        assert_eq!(plain(args).status.code(), Some(1), "{args:?}");
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    const STATE: &str = "Library/Application Support/keepwake";

    struct Home(PathBuf);

    impl Home {
        fn new() -> Self {
            require_clean_lid();
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            // Short, because a Unix socket path has a limit of 104 bytes.
            let dir = PathBuf::from(format!("/tmp/kwc{}-{id}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn command(&self, args: &[&str]) -> Command {
            let mut command = Command::new(BIN);
            command
                .args(args)
                .env("HOME", &self.0)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            command
        }

        fn run(&self, args: &[&str]) -> (i32, String, String) {
            let out = self.command(args).output().unwrap();
            (
                out.status.code().unwrap(),
                text(&out.stdout),
                text(&out.stderr),
            )
        }

        fn code(&self, args: &[&str]) -> i32 {
            self.run(args).0
        }

        /// Fails with the output of the command, not only with its exit code.
        #[track_caller]
        fn expect(&self, code: i32, args: &[&str]) {
            let (actual, out, err) = self.run(args);
            assert_eq!(actual, code, "{args:?}: {out}{err}");
        }

        fn pid(&self) -> u32 {
            let (code, out, err) = self.run(&["status"]);
            assert_eq!(code, 0, "{out}{err}");
            out.split("(pid ")
                .nth(1)
                .and_then(|s| s.split(')').next())
                .and_then(|s| s.parse().ok())
                .unwrap_or_else(|| panic!("no pid in {out}"))
        }

        fn wait_for(&self, code: i32) {
            until(|| self.code(&["status"]) == code);
        }

        fn write_settings(&self, text: &str) {
            assert_eq!(self.code(&["status"]), 3);
            fs::write(self.0.join(STATE).join("settings"), text).unwrap();
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = self.command(&["stop"]).output();
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn until(mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The assertions of one process, read with `pmset`.
    fn assertions(pid: u32) -> String {
        let out = Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.contains(&format!("pid {pid}(")))
            .collect()
    }

    fn sleeper() -> Child {
        Command::new("/bin/sleep").arg("60").spawn().unwrap()
    }

    fn end(mut child: Child) {
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn signal(pid: u32, name: &str) {
        let kill = Command::new("/bin/kill")
            .args([name, &pid.to_string()])
            .status();
        assert!(kill.unwrap().success());
    }

    /// A frozen session cannot stop by itself, so it is killed if the test fails before `wake`.
    struct Frozen(u32);

    impl Frozen {
        fn new(pid: u32) -> Self {
            signal(pid, "-STOP");
            Self(pid)
        }

        fn wake(self) {
            signal(self.0, "-CONT");
            std::mem::forget(self);
        }
    }

    impl Drop for Frozen {
        fn drop(&mut self) {
            let _ = Command::new("/bin/kill")
                .args(["-KILL", &self.0.to_string()])
                .status();
        }
    }

    #[test]
    fn a_test_that_fails_leaves_no_frozen_session() {
        let failed = std::panic::catch_unwind(|| {
            let home = Home::new();
            home.expect(0, &["start", "1m", "-b"]);
            let frozen = Frozen::new(home.pid());
            std::panic::resume_unwind(Box::new(frozen.0));
        });
        let pid = failed.unwrap_err().downcast::<u32>().unwrap().to_string();
        until(|| {
            let alive = Command::new("/bin/kill").args(["-0", &pid]).output();
            !alive.unwrap().status.success()
        });
    }

    #[test]
    fn terminal_stop_signals_do_not_freeze_a_session() {
        let home = Home::new();
        // Its own group, as in a shell. macOS ignores these signals in a group with no parent.
        let mut command = home.command(&["start", "1h"]);
        let child = command.process_group(0).spawn().unwrap();
        home.wait_for(0);
        for name in ["-TSTP", "-TTIN", "-TTOU"] {
            signal(child.id(), name);
            home.expect(0, &["status"]);
        }
        home.expect(0, &["stop"]);
        assert_eq!(child.wait_with_output().unwrap().status.code(), Some(0));
    }

    #[test]
    fn macos_ends_the_request_of_a_timed_session_by_itself() {
        let home = Home::new();
        home.expect(0, &["start", "1h", "-b", "-d"]);
        let out = Command::new("/usr/bin/pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        let owner = format!("pid {}(", home.pid());
        let lines: Vec<&str> = out.lines().collect();
        let limits: Vec<u64> = lines
            .windows(2)
            .filter(|pair| pair[0].contains(&owner))
            .filter_map(|pair| pair[1].split("fire in ").nth(1)?.split(' ').next())
            .map(|secs| secs.parse().unwrap())
            .collect();
        assert_eq!(limits.len(), 2, "{out}");
        assert!(limits.iter().all(|s| (3_600..3_700).contains(s)), "{out}");
    }

    #[test]
    fn a_frozen_session_is_named_and_ends_when_it_wakes() {
        let home = Home::new();
        home.expect(0, &["start", "1h", "-b"]);
        let pid = home.pid();
        let frozen = Frozen::new(pid);
        let kill = format!("kill -9 {pid}");
        let replies =
            [(&["status"][..], 3), (&["stop"], 5), (&["start", "1h"], 3)].map(|(args, limit)| {
                let started = Instant::now();
                let reply = home.run(args);
                let time = started.elapsed();
                assert!(time <= Duration::from_secs(limit), "{args:?}: {time:?}");
                reply
            });
        frozen.wake();
        for ((actual, _, err), code) in replies.into_iter().zip([1, 1, 4]) {
            assert_eq!(actual, code, "{err}");
            assert!(err.contains(&pid.to_string()), "{err}");
            assert_eq!(err.contains(&kill), code == 1, "{err}");
            assert!(!err.contains("os error"), "{err}");
        }
        home.wait_for(3);
    }

    #[test]
    fn a_session_that_answers_after_a_pause_is_not_frozen() {
        let home = Home::new();
        home.expect(0, &["start", "1h", "-b"]);
        let pid = home.pid();
        for command in ["status", "stop"] {
            let frozen = Frozen::new(pid);
            let asking = home.command(&[command]).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(1_500));
            frozen.wake();
            let out = asking.wait_with_output().unwrap();
            assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        }
        home.expect(3, &["status"]);
    }

    #[test]
    fn a_frozen_session_with_a_full_queue_still_runs() {
        let home = Home::new();
        home.expect(0, &["start", "1h", "-b"]);
        let pid = home.pid();
        let frozen = Frozen::new(pid);
        let socket = home.0.join(STATE).join("ctl.sock");
        let queue: Vec<_> = std::iter::from_fn(|| UnixStream::connect(&socket).ok()).collect();
        let replies = [&["status"][..], &["start", "1h"]].map(|args| home.run(args));
        drop(queue);
        frozen.wake();
        for ((actual, _, err), code) in replies.into_iter().zip([1, 4]) {
            assert_eq!(actual, code, "{err}");
            assert!(err.contains(&pid.to_string()), "{err}");
            assert!(!err.contains("os error"), "{err}");
        }
        until(|| home.code(&["stop"]) == 0);
        home.expect(3, &["status"]);
    }

    #[test]
    fn a_lock_that_is_held_for_a_moment_is_not_a_session() {
        let home = Home::new();
        home.expect(3, &["status"]);
        let dir = home.0.join(STATE);
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let held = keepwake::platform::lock(&dir);
                    std::thread::sleep(Duration::from_millis(20));
                    drop(held);
                    std::thread::sleep(Duration::from_millis(20));
                }
            });
            let codes = [(); 5].map(|()| {
                let code = home.code(&["start", "1h", "-b"]);
                until(|| home.code(&["stop"]) == 3);
                code
            });
            done.store(true, Ordering::Relaxed);
            assert_eq!(codes, [0; 5]);
        });
    }

    #[test]
    fn a_background_session_leaves_the_callers_files_and_terminal() {
        let home = Home::new();
        let script = format!("'{BIN}' start 8s -b 3>&1 9>\"$HOME/held\" >/dev/null");
        let out = Command::new("/bin/sh")
            .args(["-c", &script])
            .env("HOME", &home.0)
            .output()
            .unwrap();
        assert!(out.status.success());
        // `output` waits until nobody holds the pipe. The session must still run then.
        let pid = home.pid().to_string();
        let ps = Command::new("/bin/ps")
            .args(["-o", "pgid=", "-p", &pid])
            .output()
            .unwrap();
        assert_eq!(text(&ps.stdout).trim(), pid);
    }

    #[test]
    fn a_state_folder_that_is_a_link_is_refused() {
        let home = Home::new();
        home.expect(3, &["status"]);
        let (dir, moved) = (home.0.join(STATE), home.0.join("moved"));
        fs::rename(&dir, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &dir).unwrap();
        let (code, _, err) = home.run(&["start", "1h"]);
        assert_eq!(code, 1);
        assert!(err.contains("not a folder that you own"), "{err}");
        assert!(!moved.join("ctl.sock").exists());
    }

    #[test]
    fn a_long_home_path_works() {
        let mut home = Home::new();
        let short = home.0.clone();
        home.0 = short.join("x".repeat(120));
        fs::create_dir(&home.0).unwrap();
        home.expect(3, &["status"]);
        home.expect(0, &["start", "1h", "-b"]);
        assert!(home.0.join(STATE).join("ctl.sock").exists());
        home.expect(0, &["status"]);
        home.expect(0, &["stop"]);
        home.expect(3, &["status"]);
        drop(home);
        fs::remove_dir(short).unwrap();
    }

    #[test]
    fn nothing_running_exits_with_3() {
        let home = Home::new();
        home.expect(3, &["status"]);
        home.expect(3, &["stop"]);
    }

    #[test]
    fn background_session_from_start_to_stop() {
        let home = Home::new();
        let (code, out, err) = home.run(&["start", "1h", "30m", "-b"]);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("1h 30m"), "{out}");
        let pid = home.pid();
        assert!(out.contains(&pid.to_string()), "{out}");
        let held = assertions(pid);
        assert!(held.contains("PreventUserIdleSystemSleep"), "{held}");
        assert!(!held.contains("PreventUserIdleDisplaySleep"), "{held}");

        for args in [&["start", "1h"][..], &["start", "1h", "-b"]] {
            let (code, _, err) = home.run(args);
            assert_eq!(code, 4, "{err}");
            assert!(err.contains(&pid.to_string()), "{err}");
        }
        assert_eq!(home.pid(), pid);

        home.expect(0, &["stop"]);
        assert_eq!(assertions(pid), "");
        home.expect(3, &["status"]);
        assert!(!home.0.join(STATE).join("ctl.sock").exists());
    }

    #[test]
    fn foreground_session_ends_on_time() {
        let home = Home::new();
        let started = Instant::now();
        let child = home.command(&["start", "2s", "-d"]).spawn().unwrap();
        home.wait_for(0);
        assert_eq!(home.pid(), child.id());
        assert!(assertions(child.id()).contains("PreventUserIdleDisplaySleep"));
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        assert!(started.elapsed() >= Duration::from_secs(2));
        assert!(text(&out.stdout).contains("time is up"));
        home.expect(3, &["status"]);
    }

    #[test]
    fn stop_ends_a_foreground_session() {
        let home = Home::new();
        let child = home.command(&["start", "1h"]).spawn().unwrap();
        home.wait_for(0);
        home.expect(0, &["stop"]);
        assert_eq!(child.wait_with_output().unwrap().status.code(), Some(0));
    }

    #[test]
    fn a_killed_session_leaves_nothing_behind() {
        let home = Home::new();
        let mut child = home.command(&["start", "1h"]).spawn().unwrap();
        home.wait_for(0);
        assert_ne!(assertions(child.id()), "");
        child.kill().unwrap();
        child.wait().unwrap();
        until(|| assertions(child.id()).is_empty());
        assert!(home.0.join(STATE).join("ctl.sock").exists());
        home.expect(3, &["status"]);
        home.expect(3, &["stop"]);
        home.expect(0, &["start", "1h", "-b"]);
        home.expect(0, &["stop"]);
    }

    /// Runs in its own group, as in a shell. A signal then reaches only this session.
    fn foreground(home: &Home) -> Child {
        let mut command = home.command(&["start", "1h"]);
        let child = command.process_group(0).spawn().unwrap();
        home.wait_for(0);
        child
    }

    #[test]
    fn ctrl_c_ends_a_session_in_the_normal_way() {
        let home = Home::new();
        let child = foreground(&home);
        signal(child.id(), "-INT");
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        assert!(text(&out.stdout).contains("Stopped."), "{out:?}");
        assert!(!home.0.join(STATE).join("ctl.sock").exists());
        assert_eq!(home.run(&["status"]).1, "Not running.\n");
    }

    #[test]
    fn a_session_that_something_else_ends_is_reported() {
        let home = Home::new();
        for name in ["-TERM", "-HUP"] {
            let child = foreground(&home);
            signal(child.id(), name);
            let out = child.wait_with_output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{name}: {out:?}");
            assert!(text(&out.stderr).contains("ended early"), "{out:?}");
            assert!(!home.0.join(STATE).join("ctl.sock").exists());
        }
        for name in ["-TERM", "-KILL"] {
            home.expect(0, &["start", "1h", "-b"]);
            signal(home.pid(), name);
            home.wait_for(3);
            let out = home.run(&["status"]).1;
            assert!(out.contains("did not end normally"), "{name}: {out}");
        }
    }

    #[test]
    fn a_second_ctrl_c_ends_a_busy_session_at_once() {
        use std::os::unix::process::ExitStatusExt;
        let home = Home::new();
        let mut child = foreground(&home);
        // The session waits for the request of this client, so it cannot look at the first signal yet.
        let _silent = UnixStream::connect(home.0.join(STATE).join("ctl.sock")).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        signal(child.id(), "-INT");
        std::thread::sleep(Duration::from_millis(50));
        signal(child.id(), "-INT");
        assert_eq!(child.wait().unwrap().signal(), Some(2));
    }

    #[test]
    fn a_session_under_nohup_ignores_the_end_of_the_terminal() {
        let home = Home::new();
        let script = format!("trap '' HUP; exec '{BIN}' start 1h");
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script]).env("HOME", &home.0);
        let child = command.stdout(Stdio::null()).spawn().unwrap();
        home.wait_for(0);
        signal(child.id(), "-HUP");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(home.pid(), child.id());
        home.expect(0, &["stop"]);
        assert_eq!(child.wait_with_output().unwrap().status.code(), Some(0));
    }

    #[test]
    fn until_shows_the_end() {
        let home = Home::new();
        let (code, out, err) = home.run(&["start", "--until", "6:30pm", "-b"]);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("6:30:00 PM"), "{out}");
        assert!(home.run(&["status"]).1.contains("6:30:00 PM"));
    }

    #[test]
    fn while_ends_with_the_process() {
        let home = Home::new();
        for background in [true, false] {
            let process = sleeper();
            let pid = process.id().to_string();
            let mut args = vec!["start", "--while", &pid];
            if background {
                args.push("-b");
            }
            let session = home.command(&args).spawn().unwrap();
            home.wait_for(0);
            assert!(!home.run(&["status"]).1.contains("left"));
            end(process);
            home.wait_for(3);
            assert_eq!(session.wait_with_output().unwrap().status.code(), Some(0));
        }
    }

    #[test]
    fn while_accepts_a_name() {
        let home = Home::new();
        // The name is unique, because a session waits for every process with it on this computer.
        let name = format!("kw-{}", std::process::id());
        let program = home.0.join(&name);
        // Another session, because macOS kills copies of its own programs.
        fs::copy(BIN, &program).unwrap();
        let other = Home::new();
        let process = Command::new(&program)
            .args(["start", "1m"])
            .env("HOME", &other.0)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        home.expect(0, &["start", "--while", &name, "-b"]);
        end(process);
        home.wait_for(3);
    }

    #[test]
    fn while_with_no_match_exits_with_1() {
        let home = Home::new();
        let mut gone = Command::new("/usr/bin/true").spawn().unwrap();
        gone.wait().unwrap();
        for target in [&gone.id().to_string(), "zz-no-such-process"] {
            for args in [
                &["start", "--while", target][..],
                &["start", "--while", target, "-b"],
            ] {
                let (code, _, err) = home.run(args);
                assert_eq!(code, 1, "{err}");
                assert!(err.contains(target), "{err}");
            }
        }
    }

    // `start --lid` can ask for a password, so this test uses the detached entry with no guard pipes.
    #[test]
    fn an_unavailable_lid_setting_exits_with_5() {
        let home = Home::new();
        let (code, _, err) = home.run(&["__hold", "0", "1", "for", "5"]);
        assert_eq!(code, 5, "{err}");
        assert!(!err.is_empty());
        home.expect(3, &["status"]);
    }

    #[test]
    fn a_silent_client_does_not_block_others() {
        let home = Home::new();
        home.expect(0, &["start", "1h", "-b"]);
        let socket = home.0.join(STATE).join("ctl.sock");
        let _silent = UnixStream::connect(&socket).unwrap();
        home.expect(0, &["status"]);
        let _silent = UnixStream::connect(&socket).unwrap();
        home.expect(0, &["stop"]);
    }

    /// Stands in for a session that closes the first clients without a reply.
    fn session_that_drops_clients(home: &Home, reply: Option<&'static str>) {
        home.expect(3, &["status"]);
        let socket = home.0.join(STATE).join("ctl.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            drop(listener.accept().unwrap());
            if let Some(reply) = reply {
                let (mut client, _) = listener.accept().unwrap();
                client.read_exact(&mut [0; 7]).unwrap();
                client.write_all(reply.as_bytes()).unwrap();
            }
        });
    }

    #[test]
    fn a_session_that_exits_during_a_request_is_not_running() {
        let home = Home::new();
        session_that_drops_clients(&home, None);
        home.expect(3, &["status"]);
        let home = Home::new();
        session_that_drops_clients(&home, None);
        home.expect(3, &["stop"]);
    }

    #[test]
    fn a_dropped_request_is_sent_again() {
        let home = Home::new();
        session_that_drops_clients(&home, Some("ok 1 77 1798000000 0 while 0 0\n"));
        home.expect(0, &["status"]);
    }

    #[test]
    fn status_reports_an_early_end_until_the_next_start() {
        let home = Home::new();
        home.expect(3, &["status"]);
        let file = home.0.join(STATE).join("early-end");
        fs::write(&file, "1798000000 battery 10\n").unwrap();
        for _ in 0..2 {
            let (code, out, _) = home.run(&["status"]);
            assert_eq!(code, 3);
            assert!(out.starts_with("Not running. The last session"), "{out}");
            assert!(out.contains("the battery reached 10%"), "{out}");
        }
        home.expect(0, &["start", "1h", "-b"]);
        assert!(fs::read_to_string(&file).unwrap().ends_with(" killed\n"));
        assert!(home.run(&["status"]).1.starts_with("Running"));
        home.expect(0, &["stop"]);
        // A normal end leaves no file.
        assert_eq!(home.run(&["status"]).1, "Not running.\n");

        fs::write(&file, "1798000000 battery\n").unwrap();
        assert_eq!(home.run(&["status"]).1, "Not running.\n");
    }

    #[test]
    fn settings_are_used_and_checked() {
        let home = Home::new();
        home.write_settings("display = true\n");
        home.expect(0, &["start", "1h", "-b"]);
        assert!(assertions(home.pid()).contains("PreventUserIdleDisplaySleep"));
        home.expect(0, &["stop"]);

        home.write_settings("display = true\nlid_min_battery = 3\n");
        let (code, _, err) = home.run(&["start", "1h"]);
        assert_eq!(code, 1);
        assert!(err.contains("settings, line 2"), "{err}");
    }

    #[test]
    fn an_open_state_folder_exits_with_1() {
        let home = Home::new();
        home.expect(3, &["status"]);
        let open = fs::Permissions::from_mode(0o755);
        fs::set_permissions(home.0.join(STATE), open).unwrap();
        let (code, _, err) = home.run(&["start", "1h"]);
        assert_eq!(code, 1);
        assert!(err.contains("chmod 700"), "{err}");
    }

    #[test]
    fn output_that_nobody_reads_does_not_end_the_session() {
        let home = Home::new();
        let mut child = home.command(&["start", "1h"]).spawn().unwrap();
        drop(child.stdout.take());
        drop(child.stderr.take());
        home.wait_for(0);
        home.expect(0, &["stop"]);
        assert_eq!(child.wait().unwrap().code(), Some(0));
    }

    #[test]
    fn tray_starts_from_the_same_folder() {
        let home = Home::new();
        let bin = home.0.join("keepwake");
        fs::copy(BIN, &bin).unwrap();
        let tray = || Command::new(&bin).arg("tray").output().unwrap();
        let missing = tray();
        assert_eq!(missing.status.code(), Some(1));
        assert!(text(&missing.stderr).contains("keepwake-tray"));

        let script = home.0.join("keepwake-tray");
        fs::write(&script, "#!/bin/sh\ntouch \"$(dirname \"$0\")/started\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(tray().status.code(), Some(0));
        until(|| home.0.join("started").exists());
    }
}
