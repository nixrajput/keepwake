use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use crate::{platform, settings};

const FILE_NAME: &str = "early-end";
const NEW_FILE: &str = "early-end.new";
const BATTERY: &str = "battery";
const HEAT: &str = "heat";
const GUARD: &str = "guard";
const ERROR: &str = "error";
const KILLED: &str = "killed";

/// Why a session ended before its time, its process or a stop request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The charge in percent at the end.
    Battery(u8),
    Heat,
    Guard,
    Error,
    /// Saved at the start and deleted at a normal end, so it stays if the process dies or is told to end.
    Killed,
}

/// The last session, if it ended early. Its text form is one sentence for people.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EarlyEnd {
    /// Unix time of the end, or of the start for `Killed`.
    pub at: u64,
    pub cause: Cause,
}

impl EarlyEnd {
    fn line(&self) -> String {
        let at = self.at;
        match self.cause {
            Cause::Battery(percent) => format!("{at} {BATTERY} {percent}\n"),
            Cause::Heat => format!("{at} {HEAT}\n"),
            Cause::Guard => format!("{at} {GUARD}\n"),
            Cause::Error => format!("{at} {ERROR}\n"),
            Cause::Killed => format!("{at} {KILLED}\n"),
        }
    }

    fn parse(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.trim_end().split(' ').collect();
        let (at, cause) = match fields[..] {
            [at, BATTERY, percent] => {
                let percent = percent.parse().ok().filter(|&p| p <= 100)?;
                (at, Cause::Battery(percent))
            }
            [at, HEAT] => (at, Cause::Heat),
            [at, GUARD] => (at, Cause::Guard),
            [at, ERROR] => (at, Cause::Error),
            [at, KILLED] => (at, Cause::Killed),
            _ => return None,
        };
        let end = Self {
            at: at.parse().ok()?,
            cause,
        };
        // Only the exact form that `line` writes is accepted.
        (end.line() == line).then_some(end)
    }
}

impl fmt::Display for EarlyEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = platform::local_time(self.at);
        let why = match self.cause {
            Cause::Battery(percent) => format!("the battery reached {percent}%"),
            Cause::Heat => "the computer was too hot".into(),
            Cause::Guard => "the lid guard stopped".into(),
            Cause::Error => "an error occurred".into(),
            Cause::Killed => {
                return write!(
                    f,
                    "The last session started at {at} and did not end normally: the system or \
                     another program ended it, or it crashed."
                );
            }
        };
        write!(f, "The last session ended early at {at}: {why}.")
    }
}

/// Reads the file of the last session. A file that is not exact counts as absent.
pub(crate) fn load(dir: &Path) -> Option<EarlyEnd> {
    EarlyEnd::parse(&settings::read_file(&dir.join(FILE_NAME)).ok()?)
}

pub(crate) fn save(dir: &Path, end: &EarlyEnd) -> io::Result<()> {
    let new = dir.join(NEW_FILE);
    // A failure, for example on a full disk, leaves the old report.
    fs::write(&new, end.line())
        .and_then(|()| fs::rename(&new, dir.join(FILE_NAME)))
        .inspect_err(|_| {
            let _ = fs::remove_file(&new);
        })
}

pub(crate) fn delete(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(FILE_NAME)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: u64 = 1_798_000_000;

    fn all() -> [(EarlyEnd, &'static str); 5] {
        [
            (Cause::Battery(10), "1798000000 battery 10\n"),
            (Cause::Heat, "1798000000 heat\n"),
            (Cause::Guard, "1798000000 guard\n"),
            (Cause::Error, "1798000000 error\n"),
            (Cause::Killed, "1798000000 killed\n"),
        ]
        .map(|(cause, line)| (EarlyEnd { at: AT, cause }, line))
    }

    #[test]
    fn lines_round_trip() {
        for (end, line) in all() {
            assert_eq!(end.line(), line);
            assert_eq!(EarlyEnd::parse(line), Some(end));
        }
    }

    #[test]
    fn rejects_lines_that_are_not_exact() {
        for bad in [
            "",
            "\n",
            "1798000000 heat",
            "1798000000 heat\n\n",
            "1798000000 heat 5\n",
            "1798000000  heat\n",
            "+1798000000 heat\n",
            "01798000000 heat\n",
            "1798000000 Heat\n",
            "1798000000 battery\n",
            "1798000000 battery 101\n",
            "1798000000 battery 010\n",
            "1798000000 battery \u{1b}[2J\n",
            "99999999999999999999 heat\n",
        ] {
            assert_eq!(EarlyEnd::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_text_names_the_time_and_the_cause() {
        let causes = ["10%", "too hot", "lid guard", "error", "another program"];
        for ((end, _), cause) in all().iter().zip(causes) {
            let text = end.to_string();
            assert!(text.contains(&platform::local_time(AT)), "{text}");
            assert!(text.contains(cause), "{text}");
        }
    }

    #[cfg(unix)]
    const TEST_DIR: &str = "KEEPWAKE_TEST_EARLY_END";

    #[cfg(unix)]
    #[test]
    #[ignore = "runs as the child of a_save_without_room_keeps_the_old_report"]
    fn child_saves_without_room() {
        let dir = std::env::var_os(TEST_DIR).unwrap();
        assert!(save(Path::new(&dir), &all()[1].0).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_save_without_room_keeps_the_old_report() {
        let dir = std::env::temp_dir().join(format!("keepwake-no-room-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let old = all()[4].0;
        save(&dir, &old).unwrap();
        // With this limit, every write to a file fails, as on a full disk.
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; ulimit -f 0; exec \"$0\" --ignored --exact \"$1\"",
            ])
            .arg(std::env::current_exe().unwrap())
            .arg("early_end::tests::child_saves_without_room")
            .env(TEST_DIR, &dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        assert_eq!(load(&dir), Some(old));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_is_saved_read_and_deleted() {
        let dir = std::env::temp_dir().join(format!("keepwake-early-end-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        delete(&dir).unwrap();
        assert_eq!(load(&dir), None);
        for (end, _) in all() {
            save(&dir, &end).unwrap();
            assert_eq!(load(&dir), Some(end));
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        delete(&dir).unwrap();
        assert_eq!(load(&dir), None);
        fs::write(dir.join(FILE_NAME), b"\xff\xfe").unwrap();
        assert_eq!(load(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
