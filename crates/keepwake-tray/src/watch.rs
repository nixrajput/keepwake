//! Tells when a session, the command line or a hand edit changed what the tray shows, and when the
//! computer wakes up. It costs nothing while nothing changes.

use std::fs::DirBuilder;
use std::io;
use std::path::{Path, PathBuf};
use std::thread::{self, Thread};

use keepwake::{platform, settings};

#[cfg(target_os = "linux")]
use crate::watch_linux as os;
#[cfg(target_os = "macos")]
use crate::watch_macos as os;
#[cfg(windows)]
use crate::watch_windows as os;

/// If the set changes this often in a row while the watches start, `follow` waits for the next try.
const MAX_TURNS: u32 = 4;

#[derive(PartialEq)]
pub struct Watched {
    pub paths: Vec<PathBuf>,
    /// A killed session changes no file here. On Linux its lock file tells.
    #[cfg(not(target_os = "linux"))]
    pub session: Option<u32>,
}

/// Calls `changed` from its own thread: when the watches start, and then for each batch of changes.
/// If something cannot be watched, or the watched set never settles, the thread waits for an `unpark`
/// to try again.
pub fn start(changed: impl Fn() + Send + 'static) -> Thread {
    // Without this folder, the watch has to follow the busy folder above it.
    if let Some(folder) = settings::path().ok().as_deref().and_then(Path::parent) {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let _ = builder.recursive(true).create(folder);
    }
    follow(watched, changed)
}

fn watched() -> io::Result<Watched> {
    let settings = settings::path().map_err(io::Error::other)?;
    let state = platform::state_dir()?;
    let mut paths: Vec<PathBuf> = settings
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    // The file can be a link into another folder, and its target can be missing.
    let target = settings
        .canonicalize()
        .or_else(|_| Ok::<_, io::Error>(settings.with_file_name(settings.read_link()?)));
    paths.extend(
        target
            .ok()
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf),
    );
    // There an edit in place does not count as a change of the folder.
    if cfg!(target_os = "macos") {
        paths.push(settings);
    }
    #[cfg(not(target_os = "linux"))]
    let session = platform::lock_holder(&state);
    paths.push(state);
    Ok(Watched {
        paths,
        #[cfg(not(target_os = "linux"))]
        session,
    })
}

pub fn follow(
    watched: impl Fn() -> io::Result<Watched> + Send + 'static,
    changed: impl Fn() + Send + 'static,
) -> Thread {
    let thread = thread::spawn(move || {
        let mut turns = 0;
        loop {
            // New watches each time: a folder can be a new one, and a link can point elsewhere.
            // `changed` runs after they start, so that no change falls between two batches.
            let result = watched().and_then(|set| {
                os::wait(&set, || {
                    // A session or a link target from after the first look has no watch yet.
                    if watched()? != set {
                        turns += 1;
                        return Err(match turns {
                            MAX_TURNS.. => io::Error::other("the watched set keeps changing"),
                            _ => io::ErrorKind::Interrupted.into(),
                        });
                    }
                    turns = 0;
                    changed();
                    Ok(())
                })
            });
            match result {
                Ok(()) => {}
                // A signal ended the wait, or the set changed. The next turn counts as a change, so
                // it loses nothing.
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    turns = 0;
                    thread::park();
                }
            }
        }
    });
    thread.thread().clone()
}

/// Watches the path. If it is gone, the nearest folder above it tells when it comes back.
pub fn nearest<T>(path: &Path, watch: impl Fn(&Path) -> io::Result<T>) -> io::Result<T> {
    'again: loop {
        let mut missing: Option<&Path> = None;
        for path in path.ancestors() {
            match watch(path) {
                // It can come back right before the folder above is watched.
                Ok(_) if missing.is_some_and(Path::exists) => continue 'again,
                Err(e) if e.kind() == io::ErrorKind::NotFound => missing = Some(path),
                result => return result,
            }
        }
        return Err(io::ErrorKind::NotFound.into());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use super::*;
    use crate::app::fake::quiet_app;
    use crate::test_home::in_temp_home;

    const PATIENCE: Duration = Duration::from_secs(30);

    /// The folder of a file, and on macOS the file itself, as `watched` does.
    fn around(file: &Path) -> Vec<PathBuf> {
        let folder = file.parent().unwrap().to_path_buf();
        match cfg!(target_os = "macos") {
            true => vec![folder, file.to_path_buf()],
            false => vec![folder],
        }
    }

    fn of(paths: Vec<PathBuf>) -> io::Result<Watched> {
        Ok(Watched {
            paths,
            #[cfg(not(target_os = "linux"))]
            session: None,
        })
    }

    #[test]
    fn every_kind_of_change_is_told_and_nothing_else() {
        let base = std::env::temp_dir().join(format!("keepwake-watch-{}", std::process::id()));
        let (dir, moved) = (base.join("app"), base.join("moved"));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings");
        fs::write(&file, "a").unwrap();
        let (sender, told) = mpsc::channel();
        let watched = file.clone();
        follow(
            move || of(around(&watched)),
            // The thread outlives the test.
            move || {
                let _ = sender.send(());
            },
        );

        let expect = |what: &str| {
            told.recv_timeout(PATIENCE).expect(what);
            while told.recv_timeout(Duration::from_millis(100)).is_ok() {}
        };
        expect("the start");
        // Reading is not a change.
        fs::read_to_string(&file).unwrap();
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());

        fs::write(&file, "b").unwrap();
        expect("a hand edit in place");
        fs::write(dir.join("new"), "c").unwrap();
        expect("a new file");
        fs::rename(dir.join("new"), &file).unwrap();
        expect("a save by rename");
        let socket = UnixListener::bind(dir.join("ctl.sock")).unwrap();
        expect("a session's socket");
        drop(socket);
        fs::remove_file(dir.join("ctl.sock")).unwrap();
        expect("a session that ends");

        fs::rename(&dir, &moved).unwrap();
        expect("a renamed folder");
        fs::write(moved.join("settings"), "d").unwrap();
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
        fs::create_dir(&dir).unwrap();
        expect("a new folder in its place");
        fs::write(dir.join("settings"), "e").unwrap();
        expect("a file in the new folder");
        fs::remove_dir_all(&dir).unwrap();
        expect("a deleted folder");
        fs::remove_dir_all(&base).unwrap();
    }

    /// A stand-in for a session: `kill -9` leaves its files as they are.
    #[test]
    fn a_killed_session_is_told() {
        let dir = std::env::temp_dir().join(format!("keepwake-kill-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut session = Command::new("/bin/sh")
            .args(["-c", "exec 3>>\"$0\"; echo; exec sleep 30"])
            .arg(dir.join("lock"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0];
        io::Read::read_exact(session.stdout.as_mut().unwrap(), &mut ready).unwrap();
        #[cfg(not(target_os = "linux"))]
        let pid = session.id();
        let (sender, told) = mpsc::channel();
        let folder = dir.clone();
        follow(
            move || {
                Ok(Watched {
                    paths: vec![folder.clone()],
                    #[cfg(not(target_os = "linux"))]
                    session: Some(pid),
                })
            },
            move || {
                let _ = sender.send(());
            },
        );
        told.recv_timeout(PATIENCE).unwrap();
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
        session.kill().unwrap();
        session.wait().unwrap();
        told.recv_timeout(PATIENCE).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_watch_knows_the_process_of_the_session() {
        if in_temp_home() {
            return;
        }
        assert_eq!(watched().unwrap().session, None);
        let lock = platform::lock(&platform::state_dir().unwrap()).unwrap();
        assert!(lock.is_some());
        assert_eq!(watched().unwrap().session, Some(std::process::id()));
    }

    #[test]
    fn a_link_is_followed_to_its_new_target() {
        let base = std::env::temp_dir().join(format!("keepwake-link-{}", std::process::id()));
        for folder in ["app", "one", "two"] {
            fs::create_dir_all(base.join(folder)).unwrap();
            fs::write(base.join(folder).join("settings"), "a").unwrap();
        }
        let link = base.join("app/link");
        symlink(base.join("one/settings"), &link).unwrap();
        let (sender, told) = mpsc::channel();
        let file = link.clone();
        follow(
            move || {
                let mut paths = around(&file);
                paths.extend(around(&file.canonicalize()?));
                of(paths)
            },
            move || {
                let _ = sender.send(());
            },
        );
        let expect = |what: &str| {
            told.recv_timeout(PATIENCE).expect(what);
            while told.recv_timeout(Duration::from_millis(100)).is_ok() {}
        };
        expect("the start");
        fs::write(base.join("one/settings"), "b").unwrap();
        expect("an edit of the target");
        symlink(base.join("two/settings"), base.join("app/new")).unwrap();
        fs::rename(base.join("app/new"), &link).unwrap();
        expect("a new target");
        fs::write(base.join("two/settings"), "b").unwrap();
        expect("an edit of the new target");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_read_of_the_core_is_not_a_change() {
        if in_temp_home() {
            return;
        }
        let dir = keepwake::platform::state_dir().unwrap();
        // The socket of a session that died.
        drop(UnixListener::bind(dir.join("ctl.sock")).unwrap());
        let mut app = quiet_app();
        let (sender, told) = mpsc::channel();
        follow(watched, move || {
            let _ = sender.send(());
        });
        told.recv_timeout(PATIENCE).unwrap();
        for _ in 0..3 {
            app.refresh();
        }
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_signal_does_not_stop_the_watch() {
        unsafe extern "C" {
            fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
            fn pthread_self() -> usize;
            fn pthread_kill(thread: usize, number: i32) -> i32;
        }
        extern "C" fn nothing(_: i32) {}
        // The same number on macOS and Linux, and nothing else here uses it.
        const SIGWINCH: i32 = 28;

        let dir = std::env::temp_dir().join(format!("keepwake-signal-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (sender, told) = mpsc::channel();
        let folder = dir.clone();
        follow(
            move || of(vec![folder.clone()]),
            move || {
                // SAFETY: the call takes nothing and cannot fail.
                let _ = sender.send(unsafe { pthread_self() });
            },
        );
        let watching = told.recv_timeout(PATIENCE).unwrap();
        assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
        // SAFETY: the handler does nothing, and the watching thread never ends.
        unsafe {
            signal(SIGWINCH, nothing);
            assert_eq!(pthread_kill(watching, SIGWINCH), 0);
        }
        while told.recv_timeout(Duration::from_millis(200)).is_ok() {}
        fs::write(dir.join("settings"), "a").unwrap();
        told.recv_timeout(PATIENCE)
            .expect("a change after a signal");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_a_watch_it_tries_again_only_when_told() {
        let base = std::env::temp_dir().join(format!("keepwake-retry-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let (sender, told) = mpsc::channel();
        let (asked, asks) = mpsc::channel();
        let (folder, blocked) = (base.clone(), Arc::new(AtomicBool::new(true)));
        let refuse = blocked.clone();
        let thread = follow(
            move || {
                let _ = asked.send(());
                if refuse.load(Ordering::SeqCst) {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                of(vec![folder.clone()])
            },
            move || {
                let _ = sender.send(());
            },
        );
        asks.recv_timeout(PATIENCE).unwrap();
        assert!(asks.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(told.try_recv().is_err());
        blocked.store(false, Ordering::SeqCst);
        thread.unpark();
        told.recv_timeout(PATIENCE).unwrap();
        fs::write(base.join("settings"), "a").unwrap();
        told.recv_timeout(PATIENCE).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }
}

/// The set changes between the look that builds the watches and their start. Runs on all three systems.
#[cfg(test)]
mod late_changes {
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use super::*;

    const PATIENCE: Duration = Duration::from_secs(30);
    const QUIET: Duration = Duration::from_millis(300);

    fn of(folder: &Path, _session: Option<u32>) -> io::Result<Watched> {
        Ok(Watched {
            paths: vec![folder.to_path_buf()],
            #[cfg(not(target_os = "linux"))]
            session: _session,
        })
    }

    fn folders(test: &str) -> [PathBuf; 2] {
        let base = std::env::temp_dir().join(format!("keepwake-{test}-{}", std::process::id()));
        ["one", "two"].map(|name| {
            let folder = base.join(name);
            fs::create_dir_all(&folder).unwrap();
            folder
        })
    }

    /// Follows what `set` gives for each look, counted from 0. Returns the looks and the changes.
    fn followed(
        set: impl Fn(u32) -> io::Result<Watched> + Send + 'static,
    ) -> (Thread, mpsc::Receiver<u32>, mpsc::Receiver<()>) {
        let (looked, looks) = mpsc::channel();
        let (sender, told) = mpsc::channel();
        let count = AtomicU32::new(0);
        let thread = follow(
            move || {
                let look = count.fetch_add(1, Ordering::SeqCst);
                let _ = looked.send(look);
                set(look)
            },
            move || {
                let _ = sender.send(());
            },
        );
        (thread, looks, told)
    }

    /// The number of looks until there are no more.
    fn settled(looks: &mpsc::Receiver<u32>) -> usize {
        std::iter::from_fn(|| looks.recv_timeout(QUIET).ok()).count()
    }

    #[test]
    fn a_link_with_a_new_target_is_followed() {
        let [one, two] = folders("late-link");
        let target = two.clone();
        let (_, looks, told) =
            followed(move |look| of(if look == 0 { &one } else { &target }, None));
        told.recv_timeout(PATIENCE).unwrap();
        let count = settled(&looks);
        assert!(told.try_recv().is_err());
        fs::write(two.join("settings"), "a").unwrap();
        told.recv_timeout(PATIENCE)
            .expect("an edit of the new target");
        // Two turns with two looks each, and then it waited.
        assert_eq!(count, 4);
        let _ = fs::remove_dir_all(two.parent().unwrap());
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_end_of_a_session_that_just_started_is_told() {
        use std::process::{Command, Stdio};

        let [folder, _] = folders("late-session");
        // It waits for its input, on Windows too.
        let mut session = Command::new("sort")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let (pid, watched) = (session.id(), folder.clone());
        let (_, looks, told) = followed(move |look| of(&watched, (look > 0).then_some(pid)));
        told.recv_timeout(PATIENCE).unwrap();
        let count = settled(&looks);
        assert!(told.try_recv().is_err());
        session.kill().unwrap();
        session.wait().unwrap();
        told.recv_timeout(PATIENCE).expect("the killed session");
        assert_eq!(count, 4);
        let _ = fs::remove_dir_all(folder.parent().unwrap());
    }

    #[test]
    fn a_set_that_never_settles_waits_for_the_next_try() {
        let [one, two] = folders("late-always");
        let base = one.parent().unwrap().to_path_buf();
        let settles_at = Arc::new(AtomicU32::new(u32::MAX));
        let settles = settles_at.clone();
        let (thread, looks, told) = followed(move |look| {
            let is_one = look % 2 == 0 || look >= settles.load(Ordering::SeqCst);
            of(if is_one { &one } else { &two }, None)
        });
        for _ in 0..2 * MAX_TURNS {
            looks.recv_timeout(PATIENCE).expect("a look");
        }
        assert_eq!(settled(&looks), 0);
        assert!(told.try_recv().is_err());
        settles_at.store(0, Ordering::SeqCst);
        thread.unpark();
        told.recv_timeout(PATIENCE).expect("the next try");
        assert_eq!(settled(&looks), 2);
        let _ = fs::remove_dir_all(base);
    }
}
